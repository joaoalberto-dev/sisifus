# sisifus-core

The domain: messages, session events, the turn loop (`src/session.rs`) and the traits that connect
it to the outside.

## Dependencies

- **May use:** general-purpose libraries without I/O, such as `serde` and `futures`.
- **Must not use:** any other crate of this workspace (not even as a dev dependency), GPUI, the
  file system, the network, processes, or conditions on the operating system. The loop decides
  what runs on the user's machine, so it must be possible to test it completely and alone.
  `cargo xtask check-arch` checks the dependencies. Reviewers check the use of `std`.
- `tokio-util` is here for `CancellationToken`, which needs no tokio runtime.

## Patterns

- No type here may be specific to one provider. Providers translate.
- Every wait in the loop must end on cancellation, and every tool call must get one outcome.
- Emit an event before acting on it. If the sink fails, stop.
- `SessionEvent::SessionStarted` has no turn: the store writes it when a log is created, and the
  loop never emits it. Code that matches events must still handle it. It records the instructions,
  so that a log shows everything the model was told.
- `SessionEvent`, and every type inside it, is written to disk. Changing how they serialize changes
  the file format: see `docs/adr/0004-session-event-log.md` and, before version 1.0,
  `docs/adr/0008-unstable-log-format.md`.
- A field added to a type that is logged takes `#[serde(default)]`, so that logs written before it
  existed still read. `PermissionDecision`'s `by` is the example: a decision without it reads as
  `by: policy`.
- Traits return boxed futures and streams, because sessions hold them as `dyn` objects.
- A session's instructions go into every `ProviderRequest`, apart from the history. They are not a
  `Message`: nothing that walks the history has to know about them. See
  `docs/adr/0014-tell-the-model-the-project-name.md`.

## Tests

Tests of the types are here. Tests of the loop are in
`crates/sisifus-providers/tests/turn_loop.rs`, because they need a provider.
