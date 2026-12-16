# sisifus-providers

Implementations of the `Provider` trait of `sisifus-core`. Today there is only `FakeProvider`,
which plays back a script and makes sessions deterministic.

## Dependencies

- **May use:** `sisifus-core` and what is needed to talk to a model.
- **Must not use:** other internal crates. A provider that knows about tools or storage cannot be
  replaced by another.

## Patterns

- Translate between the format of the API and the types of core here. Core never sees the format of
  an API.
- End a complete reply with `ProviderEvent::Completed`. The loop treats a stream that ends without
  it as cut short.
- Say in `capabilities` only what is known about the model. `Support::Unknown` is a valid answer, and
  the loop then offers tools.
- Dropping the stream must abort the request: that is how a turn is cancelled.
- Send tool results in the field that the API reserves for them, never as text from the user. See
  `docs/adr/0005-tool-permissions.md`.

## Tests

`tests/turn_loop.rs` tests the turn loop of core. Use `FakeStep::Hang` to test cancellation and
`FakeStep::CutShort` for a lost connection, instead of relying on time.
