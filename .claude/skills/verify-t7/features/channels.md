# Channels

The sidebar lists the server's channels and who is in each. People move between them, open rooms of their own that disappear afterwards, and, if their role allows it, change the lasting ones.

## Sub-features

- `channel-join` moves you into a channel.
- `channel-room` opens a temporary room you own.
- `channel-create` makes a temporary channel, with a password if you like.
- `channel-locked` asks for a channel's password.
- `channel-manage` creates, edits and deletes lasting channels.

## How to get to it (user POV)

- Double-click a channel, drag yourself onto it, or right-click it → Join channel.
- Hover a channel and click its ⋯ for the same menu.
- Double-click **Create a room**.
- ⋯ next to the server's name → Create temporary channel…, or a channel's menu → Create sub-channel…

## Driving it with t7ctl

Preconditions: a new run from `t up vera bruno`, both in Lobby. The starting channels are `channel-1` Lobby, `channel-2` Hangout, `channel-3` Gaming with `channel-4` Squad 1 and `channel-5` Squad 2 in it, `channel-6` Create a room and `channel-7` AFK.

- **Join by double-click.** vera's chat moves with her, and bruno sees one person in Hangout.
  ```sh
  t tap vera channel-2 --double
  t wait vera "label=Message #Hangout"
  t wait bruno text=1 --in channel-2
  ```
- **Join from the menu.** Right-click, then the ⋯ that shows on hover.
  ```sh
  t tap vera channel-3 --right
  t tap vera menu-channel-join
  t wait vera "label=Message #Gaming"
  t hover vera channel-2
  t tap vera channel-2-more
  t tap vera menu-channel-join
  t wait vera "label=Message #Hangout"
  ```
- **Join by dragging yourself.**
  ```sh
  t drag vera text=you channel-4
  t wait vera "label=Message #Squad 1"
  t wait bruno text=1/5 --in channel-4
  t snap bruno vera-in-squad-1
  ```
- **A room of your own.** It's named after vera and marked temporary, and she owns it.
  ```sh
  t tap vera channel-6 --double
  t wait vera "label=Message #vera's room"
  t wait bruno "text=vera's room" --in channel-tree
  t wait bruno "help=Owns this room"
  t snap bruno room
  ```
- **A locked channel.** vera makes Den and lands in it. Her room, now empty, goes.
  ```sh
  t tap vera server-menu
  t tap vera menu-server-create
  t fill vera channel-name Den
  t fill vera channel-password sesame
  t tap vera dialog-channel-submit
  t wait vera "label=Message #Den"
  t wait bruno "text=vera's room" --gone --in channel-tree
  ```
- **Wrong password.** bruno stays in Lobby and reads why in its chat, which has no messages.
  ```sh
  t wait bruno chat-empty-channel
  t tap bruno text=Den --in channel-tree --double
  t fill bruno dialog-channel-password nope
  t tap bruno dialog-channel-submit
  t wait bruno "text=wrong channel password" --in chat-log
  t snap bruno wrong-password
  ```
- **Right password.**
  ```sh
  t tap bruno text=Den --in channel-tree --double
  t fill bruno dialog-channel-password sesame
  t tap bruno dialog-channel-submit
  t wait bruno "label=Message #Den"
  t snap bruno in-den
  ```
- **It's temporary.** Once both have left, Den is gone.
  ```sh
  t tap vera channel-1 --double
  t tap bruno channel-1 --double
  t wait bruno text=Den --gone --in channel-tree
  ```
- **Lasting channels.** As the owner, vera creates one, renames it and deletes it. bruno sees each step, and `channels.toml` holds the channel only while it exists.
  ```sh
  t tap vera server-menu
  t tap vera menu-server-claim
  t fill vera dialog-channel-token $TOKEN
  t tap vera dialog-channel-submit
  t wait vera help=Owner --in channel-tree
  t tap vera server-menu
  t tap vera menu-server-create
  t fill vera channel-name Workshop
  t tap vera dialog-channel-submit
  t wait bruno text=Workshop --in channel-tree
  t tap vera text=Workshop --in channel-tree --right
  t tap vera menu-channel-edit
  t fill vera channel-name Studio
  t tap vera dialog-channel-submit
  t wait bruno text=Studio --in channel-tree
  grep 'name = "Studio"' $STATE/server/channels.toml
  t tap vera text=Studio --in channel-tree --right
  t tap vera menu-channel-delete
  t snap vera delete-channel
  t tap vera dialog-channel-submit
  t wait bruno text=Studio --gone --in channel-tree
  ! grep 'name = "Studio"' $STATE/server/channels.toml
  ```

## Gotchas

- A refusal, such as a wrong channel password, is a red line in the chat of the tab that's open at that moment.
- Ids of new channels keep counting up. Find them by name: `text=Den --in channel-tree`.
- `text=you` is your own row.
- Joining a channel you're in does nothing, and its menu item is disabled.
