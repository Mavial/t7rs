# Working on T7

## Tests

Prefer end-to-end, state, and verification tests. Every test checks behavior someone relies on:

- **End to end:** real servers and clients, or the built programs (`crates/server/tests/e2e`).
- **State:** the whole app headless (`crates/client/src/app/harness.rs`), or a whole state machine driven by its events.
- **Verification:** a rule checked over a whole range of inputs against an independent reference (`crates/proto/tests`).
- **Unit:** allowed only for narrow boundary, fault-handling, or security rules (such as wire or input limits, non-public IP blocking, malformed peer streams, cursor or deadline edges, and parsing or text boundaries) when no higher-level test covers the regression and reaching it from above would be slower, flakier, or impractical. Test through the unit's interface against independent expected values, and never assert private state, call order, constants, or library and type guarantees.

`t7-client` is only a binary, so its tests live in `src/` under `#[cfg(test)]`. The same rule holds there.

## Checks

Run the checks under "Development" in `README.md` before you commit.

Screen capture and background shortcuts compile only on Windows, where CI lints but runs no tests. Say so when you change them.
