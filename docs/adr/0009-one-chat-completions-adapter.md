# 0009. Use one adapter for Chat Completions, with capabilities as data

- Status: Accepted
- Date: 2026-12-16

## Context

Sisifus has to talk to real models, first through OpenRouter and through Ollama on the user's
machine. Both imitate the Chat Completions API of OpenAI, as many other services do. They differ in
what their models support and in how they report errors: for an unknown model, Ollama answers with
404 and OpenRouter with 400.

The turn loop in `sisifus-core` must not know any of this, because it has to work with every
provider ([ADR 0001](0001-workspace-structure.md)).

## Decision

`sisifus-providers` has one adapter, `OpenAiCompatible`, for every service that imitates Chat
Completions.

- **No branches per service.** The adapter never asks which service it talks to. Where services
  differ in format, it accepts every known format from all of them.
- **Capabilities are data.** What a model supports arrives as `ModelCapabilities`. `Unknown` is a
  valid value. The loop decides whether to offer tools, and tells the user when it does not.
  They come from the list of models that the service offers, read once per session, and the user can
  correct them in `config.toml`. If the list cannot be read, the model stays unknown and the
  conversation goes on.
- **Errors have fixed kinds.** The adapter translates every failure into a `ProviderError`. The text
  for the user is cleaned first: the key is removed, and so are control characters. The text is never
  used to decide the kind, because services change it.
- **Nothing is repeated or redirected by the HTTP library.** A repeated request can cost money, and
  a redirect can send the conversation to another server.
- **The adapter repeats a request only when that is safe.** The server must have said that it is
  overloaded or unavailable, before any part of the reply arrived. After that, the user would see the
  text twice. Without an answer, the request may have been counted. There are at most 5 attempts, with
  waits of 1, 2, 4 and 8 seconds, or longer if the server asks for up to a minute. Each wait is
  announced by a `Notice`.
- **Nothing runs outside the stream.** Dropping it closes the connection, which is how a turn is
  cancelled. HTTP/2 is not enabled, because there a connection stays open after a request is
  dropped.

This adds three dependencies:

| Crate        | Reason                                                                             |
| ------------ | ---------------------------------------------------------------------------------- |
| `reqwest`    | HTTP with limits for connecting and for silence, and TLS without OpenSSL           |
| `sse-stream` | Divides the response into events, wherever the network cuts it                     |
| `secrecy`    | A text type for the key that does not print itself and is erased from memory       |

## Alternatives considered

- **One adapter per service.** Each would repeat the hardest part, which is reading the stream.
- **A table of models in the code.** It would be outdated whenever a service adds a model.
- **The native API of Ollama.** It reports more about a model, but is a second protocol to maintain.
- **A ready-made client.** `async-openai` 0.43.0 has no field for the metadata of OpenRouter errors,
  which says what went wrong. `genai` 0.7.7 depends on the AWS libraries. Both would also decide for
  us what to do with retries and unexpected fields.
- **`hyper` instead of `reqwest`.** We would write the handling of connections, TLS and timeouts.
- **`eventsource-stream` or `reqwest-eventsource` instead of `sse-stream`.** Neither has had a
  release since 2024. The second also reconnects by itself, which would repeat a paid request.

## Consequences

- A service that follows the same format needs settings, not code.
- A service that deviates may need a change that affects all of them. The recorded responses in
  `crates/sisifus-providers/tests/fixtures/` show whether the others still work.
- What only one service offers is not available.
- Each request opens a new connection. That costs a handshake, and avoids failures when the server
  has closed an idle one.
