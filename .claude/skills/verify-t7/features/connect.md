# Connect to a server

Connecting takes a person from a fresh install to a server's channels: a form the first time, a click afterwards, and a clear reason with a way forward when the server is gone, wants a password or shows a different certificate.

## Sub-features

- `connect-first` joins from the form a fresh install opens on.
- `connect-again` rejoins a server from the list.
- `connect-dialog` opens the same form as a dialog.
- `connect-leave` disconnects and returns to the list.
- `connect-lost` says the connection dropped and reconnects on request.
- `connect-password` asks for the server's password after a refusal.
- `connect-certificate` stops at a changed certificate until the person decides.

## How to get to it (user POV)

- Start T7 for the first time: it opens on the form.
- Click a server in the sidebar or on the start page.
- The + at the top of the sidebar, **Connect to a server** on the start page, or Cmd+S (Ctrl+S).
- **Reconnect** in the banner after a drop or a kick, or ⋯ next to the server's name.
- Start `t7-client ADDRESS --nick NAME` in a terminal. `t7ctl up` and `client` join this way.

## Driving it with t7ctl

Preconditions: a new run from `t up vera --no-join`, so that vera has never connected.

- **First connection.** Fill in the form and connect. The channels appear.
  ```sh
  t fill vera first-run-nickname Vera
  t fill vera first-run-address $ADDR
  t snap vera form-filled
  t tap vera first-run-submit
  t wait vera "help=Connected to $ADDR"
  t wait vera text=Vera --in channel-tree
  t snap vera connected
  ```
- **Side effects.** The server logs who joined, and vera's settings hold the server and its certificate.
  ```sh
  grep "client joined.*nickname=Vera" $STATE/server.log
  grep -A9 "^\[\[recent\]\]" "$STATE/clients/vera/home/Library/Application Support/T7/settings.toml"
  ```
- **Disconnect.** ⋯ → Disconnect. The channels go and the server is in the list.
  ```sh
  t tap vera server-menu
  t tap vera menu-server-disconnect
  t wait vera channel-tree --gone
  t wait vera "text=T7 Server" --in server-0
  ```
- **Dialog.** Cmd+S opens it, Escape closes it.
  ```sh
  t key vera s --cmd
  t wait vera dialog-connect-address
  t key vera Escape
  t wait vera dialog-connect-dialog --gone
  ```
- **Rejoin.** Click the server in the sidebar.
  ```sh
  t tap vera server-0
  t wait vera "help=Connected to $ADDR"
  ```
- **Lost connection.** Stop the server. The channels stay, dimmed, under a banner. Start it again and press Reconnect.
  ```sh
  t server stop
  t wait vera "text=Connection to the server was lost"
  t snap vera connection-lost
  t server start
  t tap vera banner-action
  t wait vera "help=Connected to $ADDR"
  ```
- **Password.** Give the server a password. Reconnecting is refused with the reason, and the right password gets in.
  ```sh
  t server stop
  perl -pi -e 's/^password = ""/password = "hunter2"/' $STATE/server/t7-server.toml
  t server start
  t tap vera banner-action
  t wait vera "text=wrong server password" --in dialog-connect-dialog
  t snap vera password-refused
  t fill vera dialog-connect-password hunter2
  t tap vera dialog-connect-submit
  t wait vera "help=Connected to $ADDR"
  ```
- **Changed certificate.** Have the server make a new one. T7 shows both fingerprints. **Don't connect** stays out.
  ```sh
  t server stop
  rm $STATE/server/tls_cert.der $STATE/server/tls_key.der
  t server start
  t tap vera banner-action
  t wait vera dialog-cert-change-dialog
  t snap vera certificate-changed
  t tap vera dialog-cert-change-cancel
  t wait vera dialog-cert-change-dialog --gone
  t wait vera channel-tree --gone
  ```
- **Trust it.** The server's new fingerprint is the one under NEW, and trusting it moves on to the password.
  ```sh
  t tap vera server-0
  t wait vera dialog-cert-change-dialog
  t look vera --in cert-new
  grep "fingerprint" $STATE/server.log | tail -1
  t tap vera dialog-cert-change-submit
  t fill vera dialog-connect-password hunter2
  t tap vera dialog-connect-submit
  t wait vera "help=Connected to $ADDR"
  ```

## Gotchas

- T7 never reconnects by itself: after `server start`, press **Reconnect**.
- A dropped client still shows the old channels, so `channel-tree` doesn't prove a connection. `help=Connected to` does.
- The server reads `t7-server.toml` only when it starts.
