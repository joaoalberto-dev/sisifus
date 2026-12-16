# 0008. Change the log format without migrations before version 1.0

- Status: Accepted
- Date: 2026-12-16

## Context

[ADR 0004](0004-session-event-log.md) requires a new schema version and a migration for every
change to the session log that older programs cannot read. Sisifus has no released version, and its
format still changes often: the first real provider alone adds two events. Each migration would
serve only the logs of people who work on Sisifus, and would have to be kept and tested for good.

## Decision

Until Sisifus 1.0, `SCHEMA_VERSION` stays at 1 and the format may change without migrations.

Reading stays strict. A record that no longer fits is an error, and is never skipped.

Version 1.0 will use a number that was never used before, so that its logs cannot be confused with
those of development. From then on, the rule of ADR 0004 applies to every change.

Nothing enforces this automatically. Whoever releases 1.0 has to change the number.

## Alternatives considered

- **Following ADR 0004 from now on.** Safe, but it adds migrations that no user needs before the
  first release.
- **Skipping records that cannot be read.** Old logs would always open, but the reader would not
  notice that something is missing.

## Consequences

- A log from a development version may become unreadable, and the version in it does not say so in
  advance.
- A change that only adds an event keeps old logs readable. Older programs reject the new ones.
- Changing the format is cheap now, which makes it the right time to correct it.
