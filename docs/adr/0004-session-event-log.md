# 0004. Persist a session as a versioned, append-only event log

- Status: Accepted
- Date: 2026-12-15

## Context

A session must survive a crash, and it must be possible to find out later what a model asked
for and what was allowed to run. Sessions will outlive the version of the program that wrote
them.

## Decision

A session is one file, `<data directory>/sessions/<session id>.jsonl`, with one JSON object
per line:

```json
{"schema_version":1,"event":{"type":"user_message","turn_id":1,"text":"Hello!"}}
```

- **Append-only.** Lines are never changed or removed.
- **Recorded before shown.** The turn loop gives each event to an `EventSink` and waits. The
  binaries write it to the file first and display it afterwards. If the write fails, the turn
  stops, so nothing happens that was not recorded.
- **Versioned per record.** `schema_version` describes the content of `event`. A file can hold
  several versions, because a newer program may append to an older file.
- **Strict reading.** A damaged line or an unknown version is an error. Skipping it would hide
  that something is missing.
- **Migrated on reading.** `crates/sisifus-store/src/migrations.rs` converts old records in
  memory. It has nothing to convert yet.

A change that old programs cannot read, or that gives a field a new meaning, increments
`SCHEMA_VERSION` and adds a migration. [ADR 0008](0008-unstable-log-format.md) suspends this rule
until Sisifus 1.0.

Deltas are recorded too, so the log shows what arrived before a turn was cut short. The text
of an `assistant_message` repeats its deltas, which lets a reader ignore them.

## Alternatives considered

- **Saving the conversation as one document.** Every change rewrites the file, and a crash
  during the write can lose everything. It also loses the order of events.
- **SQLite.** Better for searching many sessions, which nothing does yet. A text file needs no
  library and can be read with any tool.
- **One version per file.** Then a file could not be continued by a newer program without
  rewriting it.

## Consequences

- The log is the source of truth. Other views of a session can be derived from it.
- Files contain everything the user and the tools said, unencrypted.
- A record survives a crash of the program, but the last ones may be lost in a power failure,
  because the file is not synced to the disk after each line.
- After a crash during a write, the last line may be incomplete, and reading the file then
  fails with the number of that line.
