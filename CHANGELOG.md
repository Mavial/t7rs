# Changelog

What changed in each version of T7, newest first. T7 shows a version's notes once after it updates to it. Find them again in Settings → About.

## 0.13.0 (2026-12-22)

### New

- **A new look.** T7 has new colours and icons, and what you read sits on a card beside the sidebar. In the chat, a person's name has the colour of their avatar.
- **See how loud people talk.** The green ring around someone who talks now has a halo, which grows and brightens with their voice. With your system's Reduce Motion setting on, there is only the ring.
- **Hide the sidebar.** Press `Ctrl+Shift+B` (`Cmd+Shift+B` on a Mac), or click the button at the left of the chat's header. While it's hidden, point at the window's left edge to look at it.

### Changed

- **T7 moves.** People slide to their new channel, joins and leaves fade, and dialogs, menus and banners open and close smoothly, also when the change comes from someone else.
- On macOS you can attach several files at once. On Linux, file dialogs come from your desktop, so Zenity isn't needed.
- Settings open faster: T7 opens your microphone and speakers in the background.
- On a Mac, a middle or side mouse button set as the push-to-talk key works while another app has focus.

### Known issues

- On Linux, a mouse button can't be the push-to-talk key.

## 0.12.0 (2026-12-16)

### New

- **Chat stays on the server.** Channel chat, server chat and private messages are kept until someone deletes them. Joining a channel or opening a private chat shows its latest messages, and **Load earlier messages** goes further back.
- **Edit and delete.** Hover a message and click the pencil to edit it right where it is: Enter saves and Escape cancels. Up in an empty message box edits your last message. The bin, or a right-click, deletes it. Files and images work the same way. You can change your own, and members with Manage messages can change those of people ranked below them.
- **Sealed private messages.** T7 seals a private message on your computer before sending it. The server keeps it but can't read it.
- **What's new.** These notes, shown once after each update.

### Changed

- Everyone needs T7 0.12 to connect. When a server needs a newer T7, T7 finds the update and offers **Restart and connect**.
- Only you can read `settings.toml`. If T7 can't read it, T7 sets it aside as `settings.toml.broken` instead of overwriting it, and keeps your identity when it can.
