# Ownership, roles and moderation

Whoever claims a server owns it. The owner hands out roles, and roles decide who may mute, move, kick and ban. The person affected is told who did it and why.

## Sub-features

- `mod-claim` makes you the owner with the token from the server's log.
- `mod-role` gives and takes roles.
- `mod-mute` mutes someone for everybody.
- `mod-move` moves someone to another channel.
- `mod-kick` removes someone from the channel or the server.
- `mod-ban` keeps someone out, and lifts it again.

## How to get to it (user POV)

- ⋯ next to the server's name → Claim ownership…
- Right-click someone. The menu shows what your role allows.
- Drag someone onto a channel.
- ⋯ next to the server's name → Server settings…, for Roles and Bans.

## Driving it with t7ctl

Preconditions: a new run from `t up vera bruno`, both in Lobby, with the server unclaimed.

- **Before.** bruno's menu for vera has no moderation in it.
  ```sh
  t tap bruno text=vera --in channel-tree --right
  t wait bruno menu-user-poke
  t wait bruno menu-user-ban --gone
  t key bruno Escape
  ```
- **Claim.** vera is the owner, and the server's log and `roles.toml` agree.
  ```sh
  t tap vera server-menu
  t tap vera menu-server-claim
  t fill vera dialog-channel-token $TOKEN
  t tap vera dialog-channel-submit
  t wait vera help=Owner --in channel-tree
  grep "server claimed.*nickname=vera" $STATE/server.log
  grep "^owner" $STATE/server/roles.toml
  ```
- **Role.** bruno becomes a Moderator.
  ```sh
  t tap vera text=bruno --in channel-tree --right
  t snap vera user-menu
  t tap vera menu-user-roles
  t tap vera menu-user-role-2
  t wait bruno help=Moderator --in channel-tree
  t key vera Escape
  t key vera Escape
  t wait vera menu-user-menu --gone
  ```
- **Mute.** bruno's own status says so. Then lift it.
  ```sh
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-server-mute
  t wait bruno "text=Muted on the server" --in your-menu
  t snap bruno server-muted
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-server-mute
  t wait bruno "text=Sound off" --in your-menu
  ```
- **Move.** Drag bruno to Hangout.
  ```sh
  t drag vera text=bruno channel-2
  t wait bruno "label=Message #Hangout"
  ```
- **Kick from the channel.** bruno lands in Lobby, still connected.
  ```sh
  t tap vera channel-2 --double
  t wait vera "label=Message #Hangout"
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-kick-channel
  t tap vera dialog-moderation-submit
  t wait bruno "label=Message #Lobby"
  ```
- **Kick from the server.** bruno sees who and why, and can come back.
  ```sh
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-kick-server
  t fill vera dialog-moderation-reason "be nice"
  t tap vera dialog-moderation-submit
  t wait bruno "text=Kicked from the server" --in banner
  t snap bruno kicked
  t tap bruno banner-action
  t wait bruno "help=Connected to"
  ```
- **Refused ban.** With the IP address, which bruno shares with vera. She reads why, and bruno stays.
  ```sh
  t wait vera chat-empty-channel
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-ban
  t tap vera dialog-moderation-submit
  t wait vera "text=bruno connects from your IP address" --in chat-log
  t snap vera ban-refused
  t wait vera text=bruno --in channel-tree
  ```
- **Ban.** Without the IP address. bruno is out, and reconnecting is refused.
  ```sh
  t tap vera text=bruno --in channel-tree --right
  t tap vera menu-user-ban
  t fill vera dialog-moderation-reason spam
  t tap vera dialog-moderation-ip-switch
  t snap vera ban-dialog
  t tap vera dialog-moderation-submit
  t wait bruno banner
  t snap bruno banned
  grep "ban added" $STATE/server.log
  t tap bruno banner-action
  t wait bruno text=banned
  t snap bruno refused
  ```
- **Unban.** From the Bans tab. bruno gets in again.
  ```sh
  t tap vera server-menu
  t tap vera menu-server-settings
  t tap vera label=Bans
  t snap vera ban-list
  t tap vera ban-1-unban
  t wait vera "text=Nobody is banned."
  t tap vera dialog-server-settings-done
  t tap bruno dialog-connect-submit
  t wait bruno "help=Connected to"
  t wait vera text=bruno --in channel-tree
  ```

## Gotchas

- **Also ban their IP address** starts on, and the server refuses that for someone at your own address, which here is everyone.
- `look` doesn't show whether a switch, checkbox or radio button is on. `snap` does.
- The claim token works once per run. For an unclaimed server, start a new run.
- Another role's number is in `$STATE/server/roles.toml`. The starting ones are 1 Admin and 2 Moderator.
