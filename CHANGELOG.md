# Changelog

What changed in each version of T7, newest first. T7 shows a version's notes once after it updates to it. Find them again in Settings → About.

## 0.12.0 (2026-12-16)

### New

- **Chat stays on the server.** Channel chat, server chat and private messages are kept until someone deletes them. Joining a channel or opening a private chat shows its latest messages, and **Load earlier messages** goes further back.
- **Edit and delete.** Hover a message and click the pencil to edit it right where it is: Enter saves and Escape cancels. Up in an empty message box edits your last message. The bin, or a right-click, deletes it. Files and images work the same way. You can change your own, and members with Manage messages can change those of people ranked below them.
- **Sealed private messages.** T7 seals a private message on your computer before sending it. The server keeps it but can't read it.
- **What's new.** These notes, shown once after each update.

### Changed

- Everyone needs T7 0.12 to connect. When a server needs a newer T7, T7 finds the update and offers **Restart and connect**.
- Only you can read `settings.toml`. If T7 can't read it, T7 sets it aside as `settings.toml.broken` instead of overwriting it, and keeps your identity when it can.
