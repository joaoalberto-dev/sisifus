# sisifus-providers

Implementations of the `Provider` trait of `sisifus-core`:

- `OpenAiCompatible` talks to services that imitate the Chat Completions API of OpenAI, such as
  OpenRouter and Ollama. Only `sisifus-cli` uses it so far.
- `FakeProvider` plays back a script and makes sessions deterministic.

## Dependencies

- **May use:** `sisifus-core` and what is needed to talk to a model.
- **Must not use:** other internal crates. A provider that knows about tools or storage cannot be
  replaced by another.

## Patterns

- Translate between the format of the API and the types of core here. Core never sees the format of
  an API.
- End a complete reply with `ProviderEvent::Completed`. The loop treats a stream that ends without
  it as cut short.
- Say in `capabilities` only what is known about the model. `catalog.rs` asks the service, and what the
  user wrote wins. `Support::Unknown` is a valid answer, and
  the loop then offers tools.
- Dropping the stream must abort the request: that is how a turn is cancelled.
- Send tool results in the field that the API reserves for them, never as text from the user. See
  `docs/adr/0005-tool-permissions.md`.

## Patterns of `OpenAiCompatible`

- Never ask which service is on the other side. See `docs/adr/0009-one-chat-completions-adapter.md`.
- The instructions of a request are its first message, with the role `system`, and only when they
  are not empty.
- Build every `ProviderError` that contains text from outside in `error.rs`, through
  `Reporter::clean`. It removes the key and control characters.
- Never log a request. It contains the key and the conversation.
- Deliver tool calls only when the reply ended well. Half a call must never run.
- Repeat a request only if the server refused it before any part of the reply arrived. `retry.rs` decides,
  and `response.rs` says whether something arrived.
- Never skip what cannot be read. A part of the reply would be missing without anyone knowing.

## Tests

`tests/openai_compatible.rs` tests the adapter against a small server inside the test. It listens
only on this machine: no test may use the network. The recorded responses in `tests/fixtures/` are
explained in the `README.md` there.

`tests/live.rs` talks to a real service, so CI skips it. Run it after changing the adapter:

```sh
SISIFUS_LIVE_BASE_URL=http://localhost:11434/v1 SISIFUS_LIVE_MODEL=qwen3:4b \
  cargo nextest run -p sisifus-providers --run-ignored only
```

For a service that needs a key, put it in `SISIFUS_LIVE_API_KEY`.

`tests/turn_loop.rs` tests the turn loop of core. Use `FakeStep::Hang` to test cancellation and
`FakeStep::CutShort` for a lost connection, instead of relying on time.
