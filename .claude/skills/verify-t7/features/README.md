# T7 verification map

The maintained source for verifying what people do in T7. Find the feature here, then follow its file.

## Baseline preconditions

- Each file starts from a new run: `t7ctl RUN up vera bruno`, or as its preconditions say. The run's server is empty and nobody owns it.
- `t7ctl RUN doctor` passes.
- The blocks use these. Set them at the top of every shell call, from the repo root:
  ```sh
  RUN=my-check
  t() { .claude/skills/verify-t7/scripts/t7ctl $RUN "$@"; }
  STATE=target/verify-t7/$RUN/state
  ADDR=127.0.0.1:12345   # the server's address, as `up` printed it
  TOKEN=abc              # the claim token, as `up` printed it
  ```

## Driving conventions

- Follow a file from the top: each step starts where the one before it ended.
- The blocks are literal and were run as written. Under `set -e`, a block that finishes has shown its result.
- When a step fails, `look` and `snap` before anything else, and report the step as failed. If T7 changed, correct the step so it proves the same thing.
- Element keys come from `.key("…")` in `crates/client/src/app/`.

## Proof and skip reporting

- Name the feature, the sub-feature IDs and the entry points you drove, with their evidence files.
- An entry point you didn't drive is unverified, even if another one reached the same place.
- Report what couldn't be reached with the command you tried and the unmet precondition.

## Feature entry contract

One file per feature: an H1, a paragraph on what people see, then four H2s in this order.

1. `Sub-features`: a short ID and one line for each behavior.
2. `How to get to it (user POV)`: every way in.
3. `Driving it with t7ctl`: `Preconditions:`, then labeled bullets, each with the action, its result and a block that ends by checking it.
4. `Gotchas`: traps that waste or falsify a run.

## Features

- [Connect to a server](connect.md): first start, rejoining, lost connections, passwords, changed certificates.
- [Channels](channels.md): moving around, temporary rooms, locked channels, lasting channels.
- [Chat](chat.md): channel, server and private messages, editing, deleting, pokes, history.
- [Files](files.md): attaching, saving, images, the drawer, search, deleting.
- [Voice and presence](voice.md): mute, sound off, away, who is talking, volume per person.
- [Ownership, roles and moderation](moderation.md): claiming, roles, mute, move, kick, ban.

## Not mapped yet

- **Screen sharing:** Windows only.
- **Settings:** devices, sound cleanup, key bindings, notifications, updates and What's new.
