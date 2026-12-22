# Files

People attach files to a channel's chat with a caption. Everyone who can read the channel can open and save them, find them again in the channel's drawer or a search over all channels, and see images right in the chat.

## Sub-features

- `file-upload` posts a file, with or without a caption.
- `file-image` shows an image in the chat.
- `file-save` downloads a file, unchanged.
- `file-drawer` lists the channel's files beside the chat.
- `file-search` finds a file in any channel you can read.
- `file-delete` removes a file for everyone, and from the server's disk.

## How to get to it (user POV)

- The + left of the message field, or the + in the header.
- Click a posted file → Save file…
- **Files** in the header for the drawer, **All files** for the search.
- Hover a file in the chat for its pencil and bin, or right-click it.

## Driving it with t7ctl

Preconditions: a new run from `t up vera bruno`, both in Lobby, with no files.

- **Choose a file.** It waits above the message field, and bruno has nothing yet.
  ```sh
  seq 1 5000 > $STATE/plan.txt
  t pick vera chat-attach $STATE/plan.txt
  t wait vera text=plan.txt --in staged-0
  t snap vera staged
  t wait bruno label=plan.txt --gone
  ```
- **Send it with a caption.** bruno sees both.
  ```sh
  t tap vera chat-composer
  t type vera "The plan"
  t tap vera chat-send
  t wait bruno label=plan.txt --in chat-log
  t wait bruno "text=The plan" --in chat-log
  t snap bruno received
  ```
- **Save it.** What bruno saves is what vera sent.
  ```sh
  t tap bruno label=plan.txt --in chat-log
  t pick bruno file-detail-save $STATE/saved.txt
  t snap bruno saved
  until cmp $STATE/plan.txt $STATE/saved.txt; do sleep 0.2; done
  t key bruno Escape
  t wait bruno dialog-file-detail-dialog --gone
  ```
- **Image.** The chat shows the picture itself.
  ```sh
  cp $STATE/../evidence/*-staged.png $STATE/photo.png
  t pick vera files-attach $STATE/photo.png
  t wait vera text=photo.png --in staged-0
  t tap vera chat-send
  t wait bruno label=photo.png --in chat-log
  t snap bruno image
  ```
- **Drawer.** Both files are in it.
  ```sh
  t tap bruno files-drawer-toggle
  t wait bruno label=plan.txt --in files-drawer
  t wait bruno label=photo.png --in files-drawer
  t tap bruno files-drawer-close
  t wait bruno files-drawer --gone
  ```
- **Search.** From another channel, by part of the name.
  ```sh
  t tap bruno channel-2 --double
  t wait bruno "label=Message #Hangout"
  t tap bruno files-all
  t fill bruno files-search pla
  t wait bruno label=photo.png --gone
  t wait bruno label=plan.txt
  t snap bruno search
  t tap bruno files-back
  ```
- **Delete.** The bin asks first. It goes for bruno, and its contents go from the server.
  ```sh
  grep -rl plan.txt $STATE/server/files
  t hover vera label=plan.txt --in chat-log
  t tap vera "label=Delete file" --in "$(t look vera --in chat-log | grep -m1 plan.txt | cut -d' ' -f1)"
  t tap vera dialog-delete-post-submit
  t wait vera label=plan.txt --gone
  ! grep -rl plan.txt $STATE/server/files
  t tap bruno channel-1 --double
  t wait bruno label=photo.png --in chat-log
  t wait bruno label=plan.txt --gone
  ```

## Gotchas

- `t pick` presses the button and answers the system's file dialog, which shows on the person's screen for a moment. Any other `tap` on such a button leaves that dialog open.
- Files have long keys, `file-<channel>-<id>`. Find them by `label=<file name>`, with `--in chat-log` or `--in files-drawer`, as both can show the same file.
- Uploading and saving go on after the command returns. Wait for the file to show, or compare contents until they match.
