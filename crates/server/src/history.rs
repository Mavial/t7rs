//! The messages the server keeps, in SQLite, until someone deletes them or
//! their channel goes: server and channel chat as text, private messages
//! sealed so that only their two people can read them.
//!
//! What is deleted or edited away leaves the disk at once: SQLite zeroes it
//! (`secure_delete`), and a checkpoint empties the write-ahead log, which
//! would otherwise hold old copies until its next checkpoint.

use std::collections::HashSet;
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, params};
use t7_proto::{Content, Edited, Identity, Message, MessageId};

/// Most messages in one page of history.
pub const PAGE: usize = 50;
/// Most bytes of content in one page, well inside a frame.
const PAGE_BYTES: usize = 128 * 1024;

/// Which conversation a message belongs to. Channels go by their stable key:
/// their ids change when the server restarts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kept {
    Server,
    Channel(String),
    /// Between these two, lower first.
    Private(Identity, Identity),
}

impl Kept {
    pub fn private(a: Identity, b: Identity) -> Self {
        if a <= b { Self::Private(a, b) } else { Self::Private(b, a) }
    }

    fn key(&self) -> String {
        match self {
            Self::Server => "server".to_owned(),
            Self::Channel(key) => format!("channel:{key}"),
            Self::Private(a, b) => format!("private:{}:{}", a.to_hex(), b.to_hex()),
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        if key == "server" {
            return Some(Self::Server);
        }
        if let Some(channel) = key.strip_prefix("channel:") {
            return Some(Self::Channel(channel.to_owned()));
        }
        let (a, b) = key.strip_prefix("private:")?.split_once(':')?;
        Some(Self::Private(a.parse().ok()?, b.parse().ok()?))
    }
}

/// What deciding who may change or read a kept message takes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Stored {
    pub kept: Kept,
    pub author: Identity,
    /// For server chat sent from a channel that not every member views, that
    /// channel's key. Only those who may view the channel read the message,
    /// and it goes when the channel does. Everyone reads server chat without one.
    pub from_channel: Option<String>,
}

pub struct History {
    db: Connection,
}

impl History {
    /// The history in `data_dir`, or in memory without one, less the chat of
    /// channels that are no longer among `channels`, and the server chat sent
    /// from them.
    pub fn open(data_dir: Option<&Path>, channels: &HashSet<&str>) -> rusqlite::Result<Self> {
        let db = match data_dir {
            Some(dir) => Connection::open(dir.join("chat.sqlite3"))?,
            None => Connection::open_in_memory()?,
        };
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS messages (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 chat TEXT NOT NULL,
                 from_channel TEXT,
                 author BLOB NOT NULL,
                 nickname TEXT NOT NULL,
                 sent_ms INTEGER NOT NULL,
                 text TEXT,
                 sealed BLOB,
                 edited INTEGER NOT NULL DEFAULT 0,
                 edited_by TEXT
             ) STRICT;
             CREATE INDEX IF NOT EXISTS messages_by_chat ON messages (chat, id);
             CREATE INDEX IF NOT EXISTS messages_by_from_channel ON messages (from_channel)
                 WHERE from_channel IS NOT NULL;",
        )?;
        let mut history = Self { db };
        let gone = history.channel_keys()?.into_iter().filter(|key| !channels.contains(key.as_str())).collect();
        history.drop_channels(&gone)?;
        Ok(history)
    }

    /// The keys of the channels that messages belong to or were sent from.
    fn channel_keys(&self) -> rusqlite::Result<HashSet<String>> {
        let mut query = self.db.prepare("SELECT DISTINCT chat, from_channel FROM messages")?;
        let rows = query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))?;
        let mut keys = HashSet::new();
        for row in rows {
            let (chat, from_channel) = row?;
            if let Some(Kept::Channel(key)) = Kept::from_key(&chat) {
                keys.insert(key);
            }
            keys.extend(from_channel);
        }
        Ok(keys)
    }

    /// Keeps a new message and returns it with its id.
    pub fn add(
        &mut self,
        kept: &Kept,
        from_channel: Option<&str>,
        author: Identity,
        nickname: &str,
        content: Content,
    ) -> rusqlite::Result<Message> {
        let sent_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        let (text, sealed) = split(&content);
        self.db.execute(
            "INSERT INTO messages (chat, from_channel, author, nickname, sent_ms, text, sealed)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![kept.key(), from_channel, author.0, nickname, sent_ms.cast_signed(), text, sealed],
        )?;
        let id = self.db.last_insert_rowid().cast_unsigned();
        Ok(Message { id, author, nickname: nickname.to_owned(), sent_ms, content, edited: Edited::Never })
    }

    pub fn get(&self, id: MessageId) -> rusqlite::Result<Option<Stored>> {
        self.db
            .query_row("SELECT chat, author, from_channel FROM messages WHERE id = ?1", [id.cast_signed()], |row| {
                Ok((row.get::<_, String>(0)?, identity(row, 1)?, row.get(2)?))
            })
            .optional()
            .map(|found| {
                found.and_then(|(key, author, from_channel)| {
                    Some(Stored { kept: Kept::from_key(&key)?, author, from_channel })
                })
            })
    }

    pub fn edit(&mut self, id: MessageId, content: &Content, edited: &Edited) -> rusqlite::Result<()> {
        let (text, sealed) = split(content);
        let (mark, by) = match edited {
            Edited::Never => (0, None),
            Edited::ByAuthor => (1, None),
            Edited::By(nickname) => (2, Some(nickname.as_str())),
        };
        self.db.execute(
            "UPDATE messages SET text = ?2, sealed = ?3, edited = ?4, edited_by = ?5 WHERE id = ?1",
            params![id.cast_signed(), text, sealed, mark, by],
        )?;
        self.erase_old_copies()
    }

    pub fn delete(&mut self, id: MessageId) -> rusqlite::Result<()> {
        self.db.execute("DELETE FROM messages WHERE id = ?1", [id.cast_signed()])?;
        self.erase_old_copies()
    }

    fn erase_old_copies(&self) -> rusqlite::Result<()> {
        self.db.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
    }

    /// Removes the chat of these channels, and the server chat sent from them.
    pub fn drop_channels(&mut self, keys: &HashSet<String>) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        for key in keys {
            tx.execute("DELETE FROM messages WHERE chat = ?1", [Kept::Channel(key.clone()).key()])?;
            tx.execute("DELETE FROM messages WHERE from_channel = ?1", [key])?;
        }
        tx.commit()?;
        self.erase_old_copies()
    }

    /// The newest messages of `kept` before `before` that pass `readable`
    /// (given a server chat message's `from_channel`), oldest first, and
    /// whether older ones may remain.
    pub fn page(
        &self,
        kept: &Kept,
        before: Option<MessageId>,
        readable: impl Fn(Option<&str>) -> bool,
    ) -> rusqlite::Result<(Vec<Message>, bool)> {
        const BATCH: usize = PAGE + 14;
        let mut query = self.db.prepare_cached(
            "SELECT id, author, nickname, sent_ms, text, sealed, edited, edited_by, from_channel FROM messages
             WHERE chat = ?1 AND id < ?2 ORDER BY id DESC LIMIT ?3",
        )?;
        let (key, mut cursor) = (kept.key(), before.map_or(i64::MAX, u64::cast_signed));
        let (mut page, mut bytes) = (Vec::new(), 0);
        loop {
            let batch = query
                .query_map(params![key, cursor, BATCH as i64], |row| {
                    Ok((message(row)?, row.get::<_, Option<String>>(8)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let ended = batch.len() < BATCH;
            for (message, from_channel) in batch {
                cursor = message.id.cast_signed();
                if !readable(from_channel.as_deref()) {
                    continue;
                }
                bytes += size(&message.content);
                if page.len() == PAGE || bytes > PAGE_BYTES {
                    page.reverse();
                    return Ok((page, true));
                }
                page.push(message);
            }
            if ended {
                page.reverse();
                return Ok((page, false));
            }
        }
    }
}

fn split(content: &Content) -> (Option<&str>, Option<&[u8]>) {
    match content {
        Content::Text(text) => (Some(text), None),
        Content::Sealed(sealed) => (None, Some(sealed)),
    }
}

fn size(content: &Content) -> usize {
    match content {
        Content::Text(text) => text.len(),
        Content::Sealed(sealed) => sealed.len(),
    }
}

fn identity(row: &Row<'_>, column: usize) -> rusqlite::Result<Identity> {
    let bytes: Vec<u8> = row.get(column)?;
    bytes.try_into().map(Identity).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(column, 0))
}

fn message(row: &Row<'_>) -> rusqlite::Result<Message> {
    let content = match (row.get::<_, Option<String>>(4)?, row.get::<_, Option<Vec<u8>>>(5)?) {
        (_, Some(sealed)) => Content::Sealed(sealed),
        (text, None) => Content::Text(text.unwrap_or_default()),
    };
    let edited = match (row.get::<_, i64>(6)?, row.get::<_, Option<String>>(7)?) {
        (0, _) => Edited::Never,
        (2, Some(by)) => Edited::By(by),
        _ => Edited::ByAuthor,
    };
    Ok(Message {
        id: row.get::<_, i64>(0)?.cast_unsigned(),
        author: identity(row, 1)?,
        nickname: row.get(2)?,
        sent_ms: row.get::<_, i64>(3)?.cast_unsigned(),
        content,
        edited,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Content {
        Content::Text(t.into())
    }

    #[test]
    fn pages_go_back_from_the_newest_and_skip_what_the_reader_cant_see() {
        let mut history = History::open(None, &HashSet::new()).unwrap();
        let alice = Identity([1; 32]);
        let mut ids = Vec::new();
        for n in 0..PAGE + 5 {
            let from = if n % 2 == 0 { "open" } else { "hidden" };
            ids.push(history.add(&Kept::Server, Some(from), alice, "alice", text(&n.to_string())).unwrap().id);
        }
        history.add(&Kept::Channel("lobby".into()), None, alice, "alice", text("elsewhere")).unwrap();

        let (all, more) = history.page(&Kept::Server, None, |_| true).unwrap();
        assert_eq!((all.len(), more), (PAGE, true));
        assert_eq!(all.last().unwrap().id, *ids.last().unwrap(), "newest last");
        let (rest, more) = history.page(&Kept::Server, Some(all[0].id), |_| true).unwrap();
        assert_eq!((rest.len(), more), (5, false));

        let open_only = |from: Option<&str>| from == Some("open");
        let (seen, more) = history.page(&Kept::Server, None, open_only).unwrap();
        assert_eq!((seen.len(), more), ((0..PAGE + 5).filter(|n| n % 2 == 0).count(), false));
        assert!(seen.iter().all(|m| matches!(&m.content, Content::Text(t) if t.parse::<usize>().unwrap() % 2 == 0)));
    }

    #[test]
    fn edits_deletes_and_gone_channels_last() {
        let dir = tempfile::tempdir().unwrap();
        let (alice, bob) = (Identity([1; 32]), Identity([2; 32]));
        let channels = HashSet::from(["lobby", "games"]);
        let mut history = History::open(Some(dir.path()), &channels).unwrap();
        let private = Kept::private(bob, alice);
        let secret = history.add(&private, None, alice, "alice", Content::Sealed(vec![1, 2, 3])).unwrap();
        let hi = history.add(&Kept::Channel("lobby".into()), None, alice, "alice", text("hi")).unwrap();
        let gg = history.add(&Kept::Channel("games".into()), None, bob, "bob", text("gg")).unwrap();
        let from_lobby = history.add(&Kept::Server, Some("lobby"), alice, "alice", text("staff only")).unwrap();
        let for_all = history.add(&Kept::Server, None, alice, "alice", text("hi all")).unwrap();
        history.edit(hi.id, &text("hello"), &Edited::By("mod".into())).unwrap();
        history.delete(gg.id).unwrap();
        let (lobby, _) = history.page(&Kept::Channel("lobby".into()), None, |_| true).unwrap();
        assert_eq!((&lobby[0].content, &lobby[0].edited), (&text("hello"), &Edited::By("mod".into())));
        assert_eq!(
            history.get(secret.id).unwrap(),
            Some(Stored { kept: Kept::Private(alice, bob), author: alice, from_channel: None })
        );
        drop(history);

        let history = History::open(Some(dir.path()), &HashSet::from(["games"])).unwrap();
        assert_eq!(history.get(hi.id).unwrap(), None, "the lobby is gone, and its chat with it");
        assert_eq!(history.get(from_lobby.id).unwrap(), None, "and the server chat sent from it");
        assert_eq!(history.get(gg.id).unwrap(), None);
        let (with_bob, _) = history.page(&Kept::private(alice, bob), None, |_| true).unwrap();
        assert_eq!(with_bob, [secret]);
        assert_eq!(history.page(&Kept::Server, None, |_| true).unwrap().0, [for_all]);
    }

    #[test]
    fn ids_are_never_reused() {
        let mut history = History::open(None, &HashSet::new()).unwrap();
        let first = history.add(&Kept::Server, None, Identity([1; 32]), "a", text("a")).unwrap().id;
        history.delete(first).unwrap();
        assert!(history.add(&Kept::Server, None, Identity([1; 32]), "a", text("b")).unwrap().id > first);
    }
}
