# Porting the T7 client from egui to Rune

Branch `rune-ui`. Decision log: `.audit/rune-port.tsv`.

## Done means

1. `cargo tree -p t7-client` lists no `egui*`, `softbuffer` or `hdrshot-egui-backend` crate, and no client source names `egui`.
2. `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings` and `cargo test --workspace --locked` pass on macOS and in CI on Linux. The client also passes clippy on Windows in CI.
3. Every one of the 90 egui scenes has a Rune scene of the same name. Each Rune scene shows every string its egui baseline showed (`target/rune-port/baseline-egui/<scene>.txt`), apart from a listed set of intended changes. Each pair was looked at side by side.
4. The 20 UI behaviour tests in `app/snapshot.rs` exist as Rune headless tests that check the same behaviour.
5. On this Mac, two release clients connect to a local `t7-server`, join a channel and exchange a chat message, edit it and delete it.

Not provable here: Windows-only behaviour at runtime (screen sharing, global hotkeys, push-to-talk polling). CI compiles it; nobody runs it until a Windows tester does.

## Shape

- `App` stays the state. Its `ui()` splits in two. `poll(&mut App, t, &mut Tx) -> bool` runs today's pumps (network, file workers, shelf, audio, screens, hotkeys). `view(&App, &mut Cx<App>) -> El` builds the window from `rune-kit` components. Handlers mutate `App`.
- Background threads wake the UI through Rune's `Waker` (from `AppSpec::setup`), wrapped as the `Wake = Arc<dyn Fn() + Send + Sync>` that `watch.rs` already uses.
- Dialogs are `Option<…>` fields as now, drawn into `rune_kit::root`'s overlay layer.
- Editable fields hold `rune::TextEdit` instead of `String`.
- Key bindings keep their own key type and egui's key names on disk, so saved settings still load.
- The Screens window becomes a Rune shared window over `App`. Pictures reach it as pixel buffers.
- Windows global hotkeys move to a thread with its own message loop, since Rune owns the UI thread's loop.
- Clipboard text and images go through Rune (`Tx::read_clipboard` reads images), so `arboard` goes too.

## Units, in order

| # | Unit | Check |
| --- | --- | --- |
| U0 | Baseline: egui PNGs and text dumps for 90 scenes, test counts | done |
| U1 | Cut non-UI code loose from egui: wake callback, own key type, own RGBA image type | existing 136 client tests green; settings written by today's code load unchanged |
| U2 | Foundation: Rune dependency, `poll`/`view` shell, theme, headless scene harness that writes PNG and text, parity script, Windows CI job, porting guide for workers. egui UI deleted; surfaces render as labelled stubs | app opens on macOS; harness renders every scene name; `cargo tree` has no egui |
| U3–U9 | Surfaces, in parallel worktrees: sidebar and tree; chat, posts, markdown and composer; files; connect, certificate, outdated and what's new; settings and key bindings; channel, server settings and moderation; shelf, sharing, share picker, poke card and the Screens window | each surface's scenes pass the parity script; its behaviour tests are ported and green |
| U10 | Integrate, delete leftovers, README and CHANGELOG, live two-client run, CI | the five "Done means" checks |
