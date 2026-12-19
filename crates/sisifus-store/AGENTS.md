# sisifus-store

Writes and reads sessions as append-only logs, with one JSON object per line. The format and its
reasons are in `docs/adr/0004-session-event-log.md`.

## Dependencies

- **May use:** `sisifus-core`, and `sisifus-platform`, although nothing needs it yet: the caller
  chooses the directory.
- **Must not use:** providers, tools or the binaries.

## Patterns

- Never change or remove a line that was written.
- `SessionLog::create` writes the first record, `session_started`, with the project root and the
  instructions of the session, exactly as sent to the model. It takes both as text, so that this crate
  needs neither `sisifus-platform` nor `sisifus-tools`.
- Until Sisifus 1.0, the format may change without a new version: see
  `docs/adr/0008-unstable-log-format.md`. After that, if the format changes, increment
  `SCHEMA_VERSION` and add a step to `src/migrations.rs`. Keep a test that reads a record of the old
  version.
- Report damaged and unknown records as errors. Never skip them: the reader would not notice that
  something is missing.
- File access here is synchronous and short. `sisifus-ui` calls it from a tokio thread, never from
  the UI thread.

## Tests

`tests/session_log.rs` uses real files, in the directory that Cargo provides for tests.
