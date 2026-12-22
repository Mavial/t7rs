# Chat

Chat reaches the people in a channel, everyone on the server, or one person in private. Messages can be formatted, edited and deleted, and they're there again after a reconnect. A poke gets someone's attention wherever they are in T7.

## Sub-features

- `chat-channel` sends to the channel you're in.
- `chat-format` shows Markdown.
- `chat-edit` changes a message in place.
- `chat-delete` removes a message for everyone.
- `chat-server` sends to everyone on the server.
- `chat-private` opens a sealed chat with one person.
- `chat-poke` puts a card on someone's window.
- `chat-history` brings messages back after reconnecting.

## How to get to it (user POV)

- Write in the field at the bottom, then Enter or the ↑ button. The tabs at the top right choose who reads it.
- Hover a message for its pencil and bin, or right-click it. Up in an empty field edits your last message.
- Double-click someone, or right-click them → Send private message.
- Right-click someone → Poke…

## Driving it with t7ctl

Preconditions: a new run from `t up vera bruno`, both in Lobby, with no messages. The first message is then `message-1`, the second `message-2`, and so on.

- **Send.** bruno sees it.
  ```sh
  t tap vera chat-composer
  t type vera "Hello from vera"
  t snap vera draft
  t key vera Enter
  t wait bruno "text=Hello from vera" --in message-1
  ```
- **Edit.** With the pencil. bruno sees the new text, marked as edited.
  ```sh
  t hover vera message-1
  t tap vera message-1-edit
  t fill vera post-editor-box "Hello, edited"
  t key vera Enter
  t wait bruno "text=Hello, edited" --in message-1
  t wait bruno text=edited --in message-1
  t snap bruno edited
  ```
- **Edit with Up.** Escape leaves the message as it was.
  ```sh
  t tap vera chat-composer
  t key vera Up
  t wait vera post-editor
  t key vera Escape
  t wait vera post-editor --gone
  ```
- **Format.** Enter in a code block adds a line, so send with the button. The snapshot shows the bold word and the block.
  ```sh
  t tap vera chat-composer
  t type vera "**bold** and plain"
  t tap vera chat-send
  t wait bruno "text=bold and plain" --in message-2
  t snap bruno formatted
  ```
- **Delete.** The bin asks first. It goes for bruno too.
  ```sh
  t hover vera message-2
  t tap vera message-2-delete
  t wait vera dialog-delete-post-preview
  t tap vera dialog-delete-post-submit
  t wait bruno message-2 --gone
  ```
- **Whole server.** From the Server tab it reaches bruno's Server tab, wherever he is.
  ```sh
  t tap bruno channel-2 --double
  t wait bruno "label=Message #Hangout"
  t tap vera tab-0
  t tap vera chat-composer
  t type vera "Everyone, listen"
  t key vera Enter
  t tap bruno tab-0
  t wait bruno "text=Everyone, listen"
  ```
- **Private.** Double-click bruno. He gets a tab with a count on it.
  ```sh
  t tap vera text=bruno --in channel-tree --double
  t wait vera "label=Message bruno"
  t type vera "Just for you"
  t key vera Enter
  t wait bruno text=1 --in tab-2
  t tap bruno tab-2
  t wait bruno "text=Just for you" --in chat-log
  t snap bruno private
  ```
- **Poke.** The card stays until bruno closes it.
  ```sh
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-poke
  t fill vera dialog-poke-message "Over here"
  t tap vera dialog-poke-submit
  t wait bruno "text=Over here" --in poke-card
  t snap bruno poked
  t tap bruno poke-dismiss
  t wait bruno poke-card --gone
  ```
- **History.** Restart the server and come back. The first message is there and the deleted one isn't.
  ```sh
  t server restart
  t tap bruno banner-action
  t wait bruno "help=Connected to"
  t tap bruno tab-1
  t wait bruno "text=Hello, edited" --in message-1
  t wait bruno message-2 --gone
  t snap bruno history
  ```

## Gotchas

- `look` lists the open tab's messages only. Tap the tab before you wait for text in it.
- `chat-log` also holds lines such as "bruno joined the channel". `message-N` is a real message, and N is the server's number for it across all tabs.
- Formatted text comes back without its marks. `snap` shows how it's drawn.
- Cmd+V would paste the person's own clipboard. Paste with `t rpc vera input '{"events":[{"type":"paste","text":"…"}]}'`.
