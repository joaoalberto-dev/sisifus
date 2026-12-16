# sisifus-cli

A binary without a window. It runs one turn against the fake provider, writes the session log and
logs each event. It proves that the core works without the UI, and it is the quickest way to try a
change in the loop.

## Dependencies

- **May use:** every library crate of the workspace, and `anyhow` for errors.
- **Must not use:** GPUI or `sisifus-ui`.

## Patterns

- Keep logic out of this crate. If `sisifus-ui` would need it too, it belongs in a library crate.
- Output goes through `tracing`. Printing is denied by a lint.

## Tests

The snapshot test in `src/main.rs` records the log of a complete session. If it changes, the file
format or the order of events changed: check whether that was intended, and whether it requires a new
schema version.
