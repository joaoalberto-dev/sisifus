# Recorded responses

Real responses of OpenRouter and Ollama, replayed by the tests. Each file has the status line, the
headers and the body.

## How they were recorded

On 2026-12-16, with free models of OpenRouter and with Ollama 0.40.22:

```sh
curl -sN -i --http1.1 "$BASE_URL/chat/completions" \
  -H @headers.txt -H "Content-Type: application/json" -d @request.json > text.http
```

`headers.txt` holds `Authorization: Bearer <key>`, so that the key does not appear in the command.
Leave it out for Ollama.

| File                               | Request                                                                    |
| ---------------------------------- | -------------------------------------------------------------------------- |
| `openrouter/text.http`             | `nvidia/nemotron-3.5-lightning:free`, "Say hello in one short sentence."   |
| `openrouter/invalid_key.http`      | any model, with the key `sk-or-v1-invalid`                                 |
| `openrouter/unknown_model.http`    | the model `nobody/does-not-exist:free`                                     |
| `openrouter/context_too_long.http` | `scaledown/toolcall-fast:free`, with the word "word" 130,000 times         |
| `openrouter/overloaded.http`       | `google/gemma-4-31b-it:free`, when it was overloaded                       |
| `openrouter/overloaded_with_wait.http` | `z-ai/glm-5.3:free`, when it was overloaded                            |
| `openrouter/tool_call.http`        | `nvidia/nemotron-3.5-lightning:free`, two calls of `echo` requested, one made |
| `openrouter/two_tool_calls.http`   | `liquid/lfm-3-1.7b:free`, two calls of `echo`                              |
| `openrouter/reply_to_tool_result.http` | the same as `tool_call.http`, with two calls and their results in the history |
| `ollama/tool_call.http`            | `qwen3:4b`, one call of `echo`                                             |
| `ollama/reply_to_tool_result.http` | the same, with the call and its result in the history                      |
| `ollama/no_tools.http`             | `dolphin-llama3:8b`, which does not support tools, with the tool `echo`    |
| `ollama/invalid_arguments.http`    | a history with a tool call whose arguments are not an object               |
| `openrouter/models.http`           | `GET $BASE_URL/models`                                                     |
| `ollama/models.http`               | `GET $BASE_URL/models`                                                     |
| `ollama/text.http`                 | `qwen3:4b`, "Say hello in one short sentence."                             |
| `ollama/unknown_model.http`        | the model `does-not-exist`                                                 |

Every request of a conversation has `"stream": true` and, unless the table says otherwise, only one user message.

A first message with the role `system`, which carries the instructions of a session, was checked on
2026-12-18 with `qwen3:4b` on Ollama, without a recording: the reply followed it. The responses do not
depend on it, so no file holds one.

## What was changed

- Only the headers that matter to the adapter were kept. Cookies and identifiers were removed.
- `id` was replaced, and `user_id`, which OpenRouter adds to errors, was removed.
- Most of the events with reasoning were removed from the replies, because there were hundreds.
- The catalog of OpenRouter has 473 models. Three were kept, with only some of their fields. Only the
  body of that response was recorded, so its status line and header were written by hand.
- `curl` decodes the body but keeps `Transfer-Encoding`. The test server removes that header and
  closes the connection at the end of the body.

Before committing a new one, check that it has no key, cookie or identifier of an account. These
files must keep their bytes, so `.gitattributes` and `.editorconfig` exclude them from formatting.
