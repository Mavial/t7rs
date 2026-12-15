//! The messages that can still be edited and deleted: who wrote each, where,
//! and who got it.

use std::collections::{HashMap, VecDeque};

use t7_proto::perms::{Scope, Subject};
use t7_proto::{ClientId, MessageId};

/// Older messages can no longer be changed.
const KEPT: usize = 2048;

pub struct Sent {
    pub author: Subject,
    /// `None` for a private message.
    pub scope: Option<Scope>,
    /// Those who got it with its id.
    pub recipients: Box<[ClientId]>,
}

#[derive(Default)]
pub struct Messages {
    last: MessageId,
    sent: HashMap<MessageId, Sent>,
    order: VecDeque<MessageId>,
}

impl Messages {
    pub fn remember(&mut self, sent: Sent) -> MessageId {
        self.last += 1;
        if self.order.len() == KEPT
            && let Some(oldest) = self.order.pop_front()
        {
            self.sent.remove(&oldest);
        }
        self.order.push_back(self.last);
        self.sent.insert(self.last, sent);
        self.last
    }

    /// A message `recipient` got, if it can still be changed.
    pub fn get(&self, id: MessageId, recipient: ClientId) -> Option<&Sent> {
        self.sent.get(&id).filter(|sent| sent.recipients.contains(&recipient))
    }

    pub fn forget(&mut self, id: MessageId) {
        self.sent.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use t7_proto::Identity;

    use super::*;

    fn to(recipients: &[ClientId]) -> Sent {
        let author = Subject { client: 1, identity: Identity([1; 32]) };
        Sent { author, scope: Some(Scope::Server), recipients: recipients.into() }
    }

    #[test]
    fn only_recipients_find_the_newest_messages() {
        let mut messages = Messages::default();
        let first = messages.remember(to(&[1, 2]));
        assert!(messages.get(first, 2).is_some());
        assert!(messages.get(first, 3).is_none(), "3 never got it");
        for _ in 1..KEPT {
            messages.remember(to(&[1]));
        }
        assert!(messages.get(first, 1).is_some(), "still among the newest");
        let newest = messages.remember(to(&[1]));
        assert!(messages.get(first, 1).is_none(), "too old now");
        messages.forget(newest);
        assert!(messages.get(newest, 1).is_none());
        assert_eq!(messages.sent.len(), KEPT - 1);
    }
}
