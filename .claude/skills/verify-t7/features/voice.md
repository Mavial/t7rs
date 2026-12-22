# Voice and presence

People in a channel hear each other. Everyone sees who is talking, who is muted, who has the sound off and who is away.

## Sub-features

- `voice-sound` turns the other people off and on.
- `voice-mic` mutes and unmutes the microphone.
- `voice-away` marks you away.
- `voice-hear` plays whoever is talking and rings their avatar.
- `voice-volume` sets one person's volume, for you only.

## How to get to it (user POV)

- The microphone and headphones buttons at the bottom left, or Cmd+Shift+M and Cmd+Shift+D (Ctrl on others).
- Your name at the bottom left → Away, or Cmd+Shift+A.
- Right-click someone for their volume.
- Your name → Settings… → Voice for devices, push to talk and sensitivity.

## Driving it with t7ctl

Preconditions: a new run from `t up vera bruno`, both in Lobby, muted and with the sound off, as every client here starts.

- **Sound on.** vera's status line changes, and bruno no longer sees the crossed-out headphones next to her.
  ```sh
  t snap bruno before
  t tap vera sound
  t wait vera "text=Microphone muted" --in your-menu
  t snap bruno vera-sound-on
  ```
- **Unmute.** By shortcut. The crossed-out microphone goes too.
  ```sh
  t key vera m --cmd --shift
  t wait vera "text=In Lobby" --in your-menu
  t snap bruno vera-unmuted
  ```
- **Hear someone.** ToneBot talks for 8 seconds. vera, who has the sound on, sees a green ring around its avatar, and a halo that swells with each note.
  ```sh
  t voicebot tone 8
  t wait vera text=ToneBot --in channel-tree
  sleep 1
  t snap vera tonebot-talking
  ```
- **Their volume.** The menu has a slider for ToneBot, and Reset once it's moved.
  ```sh
  t tap vera text=ToneBot --in channel-tree --right
  t tap vera menu-user-volume
  t key vera Left
  t wait vera text=99% --in menu-user-menu
  t snap vera volume
  t tap vera menu-user-volume-reset
  t wait vera text=100% --in menu-user-menu
  t key vera Escape
  ```
- **Away.** bruno sees a moon next to vera.
  ```sh
  t key vera a --cmd --shift
  t wait vera text=Away --in your-menu
  t snap bruno vera-away
  t key vera a --cmd --shift
  ```
- **Mute again.**
  ```sh
  t tap vera mic
  t wait vera "text=Microphone muted" --in your-menu
  t tap vera sound
  t wait vera "text=Sound off" --in your-menu
  ```

## Gotchas

- Muted, sound-off, away and talking are icons and rings. `look` doesn't list them on other people, so the proof is a `snap` of someone else's window.
- `t7ctl` clients are silent on purpose: speakers at 0%, no chimes, push to talk with no key. Unmuting changes the status and sends nothing. For a change to capture or encoding, use the tests in `crates/client/src/audio.rs`, and ask the person before sending sound from their microphone.
- With the sound off, nobody gets a ring.
- `t voicebot listen 5` logs what a listener receives to `evidence/`.
- Clients open the Mac's built-in microphone and speakers while connected, so macOS shows its microphone indicator.
