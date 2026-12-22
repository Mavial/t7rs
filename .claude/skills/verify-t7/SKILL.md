---
name: verify-t7
description: Verify T7 in the real app. Starts a throwaway server and real desktop clients, drives their windows by element key, and keeps screenshots and logs as evidence. Use to prove a change to the client or server works for the people using it, to reproduce a reported bug, or to get screenshots of a running T7.
---

# Verify T7

T7 is a voice-chat server (`t7-server`) and a desktop client (`t7-client`). `scripts/t7ctl` runs both, isolated from any T7 on this computer, and drives the client windows as a person would: pointer and keyboard events into the real window, without the system's own pointer or focus.

1. `up` a run, and read the feature's file in [`features/`](features/README.md).
2. Drive every step of it that the change could touch.
3. Report what you saw, with the evidence paths, then `down`.

This doesn't replace the checks under "Development" in `README.md`.

## Launch

From the repo root:

```sh
.claude/skills/verify-t7/scripts/t7ctl my-check up vera bruno
```

`my-check` names the run: pick one for each verification. `up` builds the checkout, starts a server from an empty folder on a free port, and joins one client per name. It returns when every client is on the server, and prints the server's address, its claim token and the paths. That takes seconds, plus the build.

- `--no-join` leaves the clients on the form a first start shows.
- After a code change, `down` and `up` again: a run keeps the programs it was built with.
- Several runs can be up at once, also from other agents. Drive only your own.

macOS is what this was proved on. Linux should work and hasn't been tried. Windows can't run `t7ctl`, so screen sharing, which is Windows-only, can't be verified here: say so.

## Doctor

```sh
.claude/skills/verify-t7/scripts/t7ctl my-check doctor
```

Read-only. It checks that the server and clients run, the port belongs to this run's server, the build matches the checkout, and every window answers. It also shows where each client is connected. Run it first when anything looks off. `FAIL  built from this checkout` means you'd be verifying old code.

## Drive

```sh
t() { .claude/skills/verify-t7/scripts/t7ctl my-check "$@"; }   # again in every shell call
t look vera                                       # what the window shows, and the keys
t tap vera channel-2 --double
t wait bruno text=1 --in channel-2                # the other person sees it
t tap bruno channel-2 --double
t fill vera chat-composer "Hello"
t key vera Enter
t wait bruno text=Hello --in chat-log
t snap bruno hello-received
```

- **Find a key** with `look`: the first column is the nearest key, such as `channel-2`. Where one repeats, add `--in`, or use `text=…` or `label=…`.
- **Assert** with `wait`, which exits 1 if the thing never shows. `tap` succeeding says only that the press was delivered.
- **Two clients** prove anything one person does to another.
- `look` leaves out what is only drawn: icons, rings, colours, whether a switch is on. `snap`, and open the PNG.
- Pressing a menu item or a dialog's button is the real path. `rpc` is for input the other commands lack, such as pasting.

## Evidence

`snap` writes a PNG and the window's text to `target/verify-t7/my-check/evidence/`. `steps.log` there records every command and its result, and `down` adds the server's and clients' logs.

A proof has all of these:

- the state before, the action, and the state after, from a real client's window;
- the other side: what bruno's window shows, or what the server wrote in `state/server/` (`channels.toml`, `roles.toml`, `bans.toml`) or its log;
- the PNGs opened and looked at, not only taken;
- each step that was skipped or couldn't be reached, with the reason.

The server, network, encryption and storage are all real, and there is nothing to mock. The one thing changed is sound: clients start muted, at 0% volume, and never send from the microphone.

## Cleanup

```sh
.claude/skills/verify-t7/scripts/t7ctl my-check down
```

It quits this run's clients, stops its server and bots, and removes `state/`. It stops only processes it started, by id and start time. Run it after a failed attempt too. `evidence/` stays until someone deletes it, or runs `cargo clean`.

## Helpers

`scripts/t7ctl` is the only one, in Python with nothing to install. `t7ctl --help` lists every command.
