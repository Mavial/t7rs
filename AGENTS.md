# Working on T7

## Tests

No unit tests. Every test checks behavior someone relies on, in one of three ways:

- **End to end:** real servers and clients, or the built programs (`crates/server/tests/e2e`).
- **State:** the whole app headless (`crates/client/src/app/harness.rs`), or a whole state machine driven by its events.
- **Verification:** a rule checked over a whole range of inputs against an independent reference (`crates/proto/tests`).

`t7-client` is only a binary, so its tests live in `src/` under `#[cfg(test)]`. The same rule holds there.

## Checks

Run the checks under "Development" in `README.md` before you commit.

Screen capture and background shortcuts compile only on Windows, where CI lints but runs no tests. Say so when you change them.
