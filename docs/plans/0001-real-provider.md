# Plan 0001: a real model provider (OpenRouter and Ollama)

- Status: draft, reviewed once. Nothing here is implemented.
- Date: 2026-12-15. Updated on 2026-12-16 with the results of the review with saved keys, and with
  the first real replies from both services.

Sisifus is an AI harness in Rust: a loop that sends a conversation to a language model, runs the
tools the model asks for, returns the results and repeats. Today the model is fake. This plan
connects a real one.

Terms used throughout:

- **Service:** something that runs language models and answers over HTTP.
  [OpenRouter](https://openrouter.ai) is a paid gateway to hundreds of models, some of them free.
  [Ollama](https://ollama.com) runs models on the user's own machine.
- **Provider:** an entry in the configuration file, which names a service and how to reach it. In
  code, an instance of the `Provider` trait of `sisifus-core`: one model at one address.
- **Adapter:** an implementation of that trait.
- **Chat Completions:** the HTTP API that OpenAI introduced and that both services imitate.
- **SSE (server-sent events):** the text format in which a streamed reply arrives. Each event is a
  `data: ...` line followed by an empty line. Lines that start with `:` are comments.
- **Turn:** everything from one user message to the end of the reply, including tool calls.
- **Free model:** an OpenRouter model whose identifier ends in `:free`. It costs nothing and has
  request limits.
- **Catalog:** the list of models that a service publishes, with what each one supports.

[`ARCHITECTURE.md`](../../ARCHITECTURE.md) explains the crates, the turn loop and the session events
that this plan mentions.

Claims about external software are marked **[V]** when they were read in a source or observed, as listed
in [Sources](#sources), and **[A]** when they are assumptions. Real replies from both services were
recorded on 2026-12-16 (section 10). Section 11 lists what is still open.

## 1. Summary and goal

Sisifus cannot do anything useful until it talks to a real model, and the parts that a fake one
never exercises (slow networks, limits, broken replies, secrets) are the ones most likely to be
wrong. OpenRouter comes first because its free models let anyone try Sisifus without paying.

When this is done, a user can:

1. Start Sisifus for the first time and find a commented configuration file to edit.
2. Save an OpenRouter key once, with a command that does not show it, and have both programs find it
   afterwards, however they are started.
3. Hold a conversation in the window, with text appearing as it is generated, or send one message per
   run from the terminal. This works on Windows, macOS and Linux.
4. Use a local Ollama server, without a key, by changing `default_provider` and that provider's
   `default_model`.
5. See a message for every failure that Sisifus can detect. Where the user can fix the cause, the
   message or the README says how.

**OpenRouter is the priority.** The same adapter serves Ollama and accepts its formats, but no feature
is built for Ollama alone. Where it reports less than OpenRouter, the limitation is documented.

## 2. Scope

**In scope:** one adapter for Chat Completions with streaming, the configuration file, saving and
reading keys, the error taxonomy, model capabilities, retries, timeouts, and the changes to both
binaries.

**Out of scope**, on purpose:

- SQLite and any new way to persist or reopen sessions.
- Real tools. `echo`, which returns its input, remains the only one.
- Native adapters, such as Anthropic Messages or OpenAI Responses.
- A settings screen, including a field for the key. The key is entered in the terminal.
- The system keychain. It is missing on headless Linux and on WSL, so the file of section 4.3 would be
  needed anyway. The keychain can be added later as a second place to save keys.
- Several turns in one run of the CLI. An interactive terminal is a feature of its own.
- Cost accounting. The `usage` data of a reply is ignored.
- Showing the model's reasoning, sending images, a system prompt, and shortening a conversation that
  became too long.

`FakeProvider` stays, and is used only by tests.

## 3. Current state

| File | Today | Change |
| --- | --- | --- |
| `crates/sisifus-core/src/provider.rs` | `Provider::stream(&self, ProviderRequest) -> ProviderStream`. `ProviderEvent` is `TextDelta`, `ToolCall` or `Completed`. `ProviderError` is `Unavailable`, `InvalidResponse` or `IncompleteStream`. | More error variants, two more events, `ModelCapabilities`, `Provider::capabilities`. |
| `crates/sisifus-core/src/session.rs` | `receive_reply` always sends `self.tools.specs()`. The loop of a turn has no limit. | Asks for the capabilities, emits notices, and limits the requests per turn. |
| `crates/sisifus-core/src/event.rs` | `SessionEvent` has eight variants. All are written to the session log. | Two more: `Notice` and `ReasoningStarted`. |
| `crates/sisifus-providers/src/fake.rs` | `FakeProvider`, which plays a script. | Capabilities and notices that a test can choose. |
| `crates/sisifus-providers/src/` | Nothing else. | New module `openai_compatible`. |
| `crates/sisifus-platform/src/` | `AppDirs` has `config()`, which no production code calls, and `data()`. | New function `write_private`. `AppDirs` is unchanged. |
| `crates/sisifus-cli/src/main.rs` | `run` builds `FakeProvider::demo()`. All arguments form the message. Without any, it sends "Hello!". | `run` receives the provider. Two flags, and the command `auth`. |
| `crates/sisifus-ui/src/engine.rs` | The engine is the background task that owns the session. It builds a fake provider. An error ends it and shows `EngineMessage::Failed`. | `start` receives a function that builds the provider. |
| `crates/sisifus-ui/src/chat.rs` | After the engine stops, pressing Enter discards the typed text. | Keeps the text and shows the state of the engine. |
| `crates/sisifus-ui/src/transcript.rs` | Turns each session event into a row. | Two more arms. |
| `crates/sisifus-store/src/migrations.rs` | `SCHEMA_VERSION` is 1. A comment says to increment it on any change. | The number stays. The comment follows ADR 0008 (section 7). |
| `xtask/src/arch.rs` | `ALLOWED` and `BINARY_DEPENDENCIES` list the permitted dependencies between crates. | `sisifus-config` in both. |

Behavior that already exists and that this plan relies on:

- Cancelling drops the provider's stream. The partial reply leaves the history and stays in the log.
- After a failed turn, the user's message stays in the history, so the next request can contain two
  user messages in a row.
- Both binaries write each event to disk before showing it.

## 4. Design

Alternatives that were rejected are in sections 6 (crates) and 7 (decisions).

### 4.1 Where each part lives

```text
sisifus-cli, sisifus-ui     choose the directories, ask for a key, show the result
        │
sisifus-config (new)        reads the file, finds and saves keys, builds the provider
        │            │
sisifus-providers    │      openai_compatible: HTTP, SSE, translation, retries
        │     sisifus-platform    writes a file that only the user can read
        │
sisifus-core                traits, errors, capabilities, events
```

`sisifus-config` may depend on `sisifus-core`, `sisifus-platform` and `sisifus-providers`. ADR 0001
rejected a crate shared by the binaries, because they had only about ten lines in common. Now both need
the same loading, validation and key handling, which is much more than that and must not differ between
them. It cannot live in `sisifus-providers`, because an adapter should receive settings without knowing
where they came from.

The contract between the two crates:

```rust
pub struct OpenAiCompatibleSettings {
    pub base_url: String,
    pub model: String,
    pub api_key: Option<SecretString>,
    pub headers: BTreeMap<String, String>,
    pub idle_timeout: Duration,
    /// Wait before the first retry. Tests use milliseconds.
    pub first_retry_delay: Duration,
    /// What the file says. `Unknown` and `None` mean that it says nothing.
    pub capabilities: ModelCapabilities,
}

impl OpenAiCompatibleSettings {
    /// Fills everything else with the defaults of sections 4.9 and 4.10.
    pub fn new(base_url: String, model: String) -> Self;
    pub fn validate(&self) -> Result<(), SettingsError>;
}

impl OpenAiCompatible {
    /// Validates the settings and builds the HTTP client. Contacts nobody.
    pub fn new(settings: OpenAiCompatibleSettings) -> Result<Self, SettingsError>;
}

pub enum SettingsError {
    BaseUrl(&'static str),
    Header(&'static str),
    IdleTimeout,
    Key,
    UnencryptedKey,
    Client(String),
}
```

Validation is here because it needs the URL and header types of the HTTP library. No variant carries a
configured value: the text only states the rule that was broken.

### 4.2 Configuration file

The name is `config.toml`, in the directory that `AppDirs::config()` returns:

| System | Path |
| --- | --- |
| Linux | `~/.config/sisifus/config.toml`, or under `$XDG_CONFIG_HOME` |
| macOS | `~/Library/Application Support/sisifus/config.toml` |
| Windows | `%APPDATA%\sisifus\config\config.toml` |

The user edits this file and Sisifus never changes it. It is created on first use with exactly this
content:

```toml
# Version of this file's format. Required.
schema_version = 1

# The provider used when no other is chosen. Must be the id of one below.
default_provider = "openrouter"

[[providers]]
# A name of your choice: up to 32 lowercase letters, digits, "-" and "_".
id = "openrouter"
# How to talk to it. The only kind so far.
kind = "openai_compatible"
# Everything before "/chat/completions".
base_url = "https://openrouter.ai/api/v1"
# This provider needs a key. Save it with: sisifus-cli auth set openrouter
# If this environment variable exists, it is used instead. Never write the key here.
api_key = { env = "OPENROUTER_API_KEY" }
# The model to use. Free ones: https://openrouter.ai/models?q=free
default_model = ""

# Extra HTTP headers. Do not put secrets here.
# headers = { "X-OpenRouter-Title" = "Sisifus" }
# How long to wait without receiving anything.
# idle_timeout_seconds = 120

# Corrects what the service says about a model. Only id is required.
# [[providers.models]]
# id = "vendor/model"
# Set to false if the service answers that the model does not support tools.
# tools = true
# Set to false only if the service cannot return tool calls while streaming.
# tool_call_streaming = true
# vision = false
# context_window = 32768

[[providers]]
id = "ollama"
kind = "openai_compatible"
base_url = "http://127.0.0.1:11434/v1"
# No api_key: a local Ollama does not need one.
# See the installed models with: ollama list
default_model = ""
# Loading a model into memory can take minutes before the first byte.
idle_timeout_seconds = 300
```

Reasons for the less obvious choices:

- **`default_model` belongs to each provider.** A model name means nothing to another provider, so a
  single global one would be wrong as soon as `--provider` is used.
- **The template has no model name.** No model identifier may be fixed in the code, and free models
  come and go. The cost is that the first start always asks the user to edit the file.
- **`api_key` is a table.** It says that the provider needs a key, so a missing one is found at
  startup, and it makes a pasted key a type error. A later keychain needs no change here.
- **`127.0.0.1` instead of `localhost`.** Ollama listens on that address by default **[V]**, and
  `localhost` can resolve to IPv6 first.
- **The retry count and the connection timeout are not settings.** Nothing shows a need to change
  them. Adding a field later is easy, and removing one breaks files.

**Creation.** If the file does not exist, `sisifus-config` creates the directory and the file with
`create_new`, so that it never overwrites one that appeared in between. Startup then continues and
reports what is missing.

**Validation.** The whole file is checked at startup, including providers that are not selected, so
that a mistake is found when it is made. These are errors: an unknown field, because a misspelled
optional one would otherwise be ignored; an unknown `schema_version`; no providers; repeated provider
or model ids; an invalid id; a `default_provider` that does not exist; an `env` that is not made of
uppercase letters, digits and `_`, or that starts with a digit; a `base_url` that is not `http` or
`https`, or that has a user name, query or fragment; a timeout of zero; an invalid header name or
value; and the headers that the adapter owns (`authorization`, `host`, `accept`, `content-type`,
`content-length`).

A provider that uses a key must have an `https` address, unless it is on this machine, meaning
`localhost`, `127.0.0.0/8` or `::1`. Otherwise the key would travel unencrypted. This is checked again
when a saved key is found for a provider without `api_key`.

An empty `default_model` counts as absent. It is only an error when that provider is selected without
another model.

**Messages.** `<path>` is the full path of the file:

| `ConfigError` | Message |
| --- | --- |
| `Create`, `Read` | `could not create <path>: <reason of the system>`, and the same with `read` |
| `Syntax` | `<path>, line 12: not valid. Check the field name and the type of its value. A key does not go in this file: save it with "sisifus-cli auth set".` |
| `Version` | `<path> uses schema version 2, but this program only understands version 1.` |
| `Field` | `<path>, provider 2: base_url must start with http:// or https://.` The provider is given by its position, and the rest is a fixed text for each rule. |
| `UnknownProvider` | `<path> has no provider with that id. Available: openrouter, ollama.` |
| `NoModel` | `No model selected for provider "openrouter". Set default_model in <path>.` |
| `MissingKey`, `InvalidKey` | section 4.3 |

If both the model and the key are missing, as on a first start, both are reported together.

**A key in the wrong place must not be printed.** People paste keys into `api_key` and into
`api_key.env`. The `toml` crate prints the offending line **[V]**, and its type errors quote the value,
so its text is never used: only the line number is taken from it, and the original error is not kept as
a `source`, because error chains are printed too. A rejected value is never repeated. The promise covers
a key pasted as `api_key`, as `api_key.env`, or anywhere that makes the file unreadable. It does not
cover `id` and `default_model`, which are displayed by design, although an OpenRouter key is longer
than an id may be **[A]**.

### 4.3 Saved keys

Keys are in `credentials.json`, in the directory that `AppDirs::data()` returns, which is the one for
files that the program writes:

| System | Path |
| --- | --- |
| Linux | `~/.local/share/sisifus/credentials.json`, or under `$XDG_DATA_HOME` |
| macOS | `~/Library/Application Support/sisifus/credentials.json` |
| Windows | `%APPDATA%\sisifus\data\credentials.json` |

```json
{"schema_version":1,"keys":{"openrouter":"<key>"}}
```

It is separate from `config.toml` because that file is edited, shared and shown, and this one must not
be. It is not encrypted: a program that can decrypt it without asking for a password has to keep the
password somewhere too. The protection is that other users of the computer cannot read it. Other tools
made the same choice: Claude Code uses such a file on Linux and Windows, Codex can use one instead of
the keychain, and OpenCode keeps keys in its database, also readable only by the user **[V]**.

**Writing.** A new function in `sisifus-platform`, the only crate where code may depend on the system:

```rust
/// Replaces the file at once, so that a crash leaves the old content or the new one.
///
/// On Linux and macOS only the current user can read the file (mode 0600). On Windows
/// it gets the permissions of the directory, which for a user profile excludes others.
pub fn write_private(path: &Path, content: &[u8]) -> io::Result<()>;
```

It creates the directory, writes a temporary file beside the target, syncs it to disk and renames it.
The `tempfile` crate creates such files with mode 0600 **[V]**, so the key is never readable by others,
not even for a moment.

**Interface of `sisifus-config`:**

```rust
pub struct Directories { pub config: PathBuf, pub data: PathBuf }

pub fn load(directories: Directories) -> Result<Config, ConfigError>;

impl Config {
    /// Saves a key for a provider of the file, replacing the old one.
    pub fn save_key(&self, provider: &str, key: SecretString) -> Result<(), ConfigError>;
    /// Returns whether there was a key to remove.
    pub fn remove_key(&self, provider: &str) -> Result<bool, ConfigError>;
    pub fn connect(&self, selection: &Selection) -> Result<Connection, ConfigError>;
}

pub struct Selection { pub provider: Option<String>, pub model: Option<String> }

pub struct Connection {
    pub provider: Arc<dyn Provider>,
    pub provider_id: String,
    pub model: String,
}
```

`save_key` accepts only providers in `config.toml`, so that a typing mistake does not save a key that
nothing uses. `remove_key` also accepts others, because the provider may have left the file. Both read
the file, change one entry and write all of it. Two commands at the same moment could lose one change.
That is accepted, because a person types them.

**Finding the key.** `connect` looks in this order:

1. The environment variable named by `api_key.env`, if it exists and is not empty. It comes first so
   that a script or CI can choose a key without touching saved ones. `credentials.json` is then not
   read.
2. The saved key with the id of the provider.
3. None. If the provider has `api_key`, this is the error `MissingKey`. Otherwise requests carry no
   `Authorization` header.

| Problem | Message |
| --- | --- |
| `MissingKey` | `Provider "openrouter" needs a key. Save it with "sisifus-cli auth set openrouter", or set the environment variable OPENROUTER_API_KEY.` |
| `InvalidKey` | `The key of provider "openrouter" is not valid: it has characters that cannot be sent.` It also says whether the key came from the variable or was saved. |
| `credentials.json` is damaged or has an unknown version | `<path> cannot be read. Delete it and save the keys again.` The parser's text is not shown, because it can quote the content. |

Whitespace around a key is removed.

**In memory** the key is a `secrecy::SecretString` from the moment it is read. Its `Debug` hides the
content **[V]**, and reading it requires an explicit `expose_secret()`, which is called only to validate
the key, to build the header, to write the file and to redact text. Further protections, in the adapter:

- The `Authorization` header and all configured headers are marked as sensitive, so that the HTTP
  library hides them in its own `Debug` output.
- Request headers and bodies are never logged.
- Redirects are not followed. A redirect could send configured headers to another server.
- Text that comes from the server is cleaned before it enters a `ProviderError`: the key is replaced
  with `[redacted]` if the server echoed it, control characters, which could manipulate a terminal, are
  removed, and the text is cut at 500 characters.
- Errors of the HTTP library are converted without their URL.

### 4.4 Changes in `sisifus-core`

```rust
pub trait Provider: Send + Sync {
    fn stream(&self, request: ProviderRequest) -> ProviderStream;

    /// Describes the model. What cannot be found out is `Unknown` or `None`.
    /// Dropping the future must abort the lookup.
    fn capabilities(&self) -> BoxFuture<'_, ModelCapabilities>;
}

pub enum ProviderEvent {
    // TextDelta, ToolCall and Completed, as today, and:
    /// The model started to reason. Sent once per reply, without the content.
    ReasoningStarted,
    Notice(Notice),
}

pub enum Support { Supported, Unsupported, Unknown }

pub struct ModelCapabilities {
    pub tools: Support,
    /// Whether tool calls can be returned while streaming. Calls that arrive whole are fine.
    pub tool_call_streaming: Support,
    pub vision: Support,
    /// In tokens.
    pub context_window: Option<u64>,
}

/// Something the user should know that does not stop the turn.
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Notice {
    ToolsNotOffered,
    Retrying { attempt: u32, max_attempts: u32, delay_ms: u64, reason: String },
    ReplyTruncated,
    ReplyFiltered,
}
```

`ProviderEvent::Notice(Notice)` carries it from the adapter to the loop, and
`SessionEvent::Notice { turn_id, notice }` records it. `Display` gives the text that the window shows:

| Notice | Text |
| --- | --- |
| `ToolsNotOffered` | `This model does not support tools, so none were offered.` |
| `Retrying` | `Trying again in 12 s (attempt 2 of 5): <reason>` `attempt` is the one about to start. |
| `ReplyTruncated` | `The reply reached the length limit and was cut.` |
| `ReplyFiltered` | `The provider's content filter stopped the reply.` |

**Reasoning.** Many models reason before they answer, and Sisifus discards that text. Without a sign of it,
the window would look frozen: on the owner's machine, a small model in Ollama reasoned for almost four
minutes before calling a tool, and a free model in OpenRouter took 19 seconds to say hello **[V]**. The
inactivity limit does not help, because data keeps arriving. `ProviderEvent::ReasoningStarted` becomes
`SessionEvent::ReasoningStarted { turn_id }`, and the window shows `Thinking... Press Esc to cancel.` until the
next event.

`ProviderRequest` gets no model field, because an instance of `Provider` is one model at one address.
Changing models means creating another instance.

`Support` has three values because "the service did not say" is neither yes nor no. Ollama's
`/v1/models` returns only `id`, `object`, `created` and `owned_by` **[V]**, so everything about its
models is unknown unless the file says otherwise.

**In the loop.** In the first turn that has tools to offer, after `UserMessage`, `Session` asks for the
capabilities, in a wait that cancellation can end. It keeps the answer, so this happens once per session.
A lookup that was cancelled is repeated in the next turn.

- If `tools` or `tool_call_streaming` is `Unsupported`, requests carry no tools, and the loop emits
  `Notice::ToolsNotOffered` once.
- If both are `Supported` or `Unknown`, tools are offered. Refusing on `Unknown` would disable tools on
  every Ollama model.
- If a request with tools fails with `InvalidRequest` and the support for tools is `Unknown`, the loop adds
  a line to the error: `If this model does not support tools, set tools = false for it in config.toml.` Ollama only says
  that the model "does not support tools" **[V]**, not what to do. This does not depend on Ollama's text, so
  it also appears for other causes, which is why it starts with "if".

`vision` and `context_window` have no effect yet: no message contains images, and Sisifus has no way to
count tokens.

**Limit of requests.** A model that keeps asking for tools would send requests until someone cancels,
which now costs quota or money. After 20 requests in one turn, the loop emits `Error` with
`the turn reached the limit of 20 model requests` and ends as `failed`. The number is a constant.

**`FakeProvider`** reports `Supported` for tools by default, so existing tests do not change. It gets
`with_capabilities(ModelCapabilities)`, `with_hanging_capabilities()`, `FakeStep::ReasoningStarted` and
`FakeStep::Notice(Notice)`.

### 4.5 Model catalog

The adapter calls `GET {base_url}/models`, with the same headers as any request, and looks for the entry
whose `id` is the chosen model. The OpenRouter fields, all **[V]** in its API specification and in a real
response:

| Field | Becomes |
| --- | --- |
| `supported_parameters` contains `"tools"` | `tools` |
| `architecture.input_modalities` contains `"image"` | `vision` |
| the smaller of `context_length` and `top_provider.context_length`, ignoring nulls | `context_window` |
| no field exists | `tool_call_streaming`: `Unknown` |

A field that is absent gives `Unknown`, which is different from a list that is present and lacks the
value. A model that is not in the list is also `Unknown`, not an error: the list omits models with other
kinds of output, and only the actual request can tell whether a name is valid.

Values in `[[providers.models]]` replace those of the catalog. If the file sets `tools`, nothing is
requested, since no other field has an effect.

The response is large (945 kB for 473 models on 2026-12-15), so it has a total limit of 10 seconds and
only the fields above are parsed. Nothing is saved on disk. The CLI pays this cost on every run, because
each run is a session, and setting `tools` in the file avoids it.

**If it fails**, everything the file does not say is `Unknown`, and the reason goes to the program's log
as a warning. The user gets no notice, because nothing changes for them: tools are offered anyway.

The catalog can be read without a key **[V]**, so a successful lookup says nothing about the key.

### 4.6 Request

`POST {base_url}/chat/completions`:

| In Sisifus | In the request |
| --- | --- |
| the model of the provider | `model` |
| always | `stream: true` |
| `Message::User` | `{"role":"user","content":text}` |
| `Message::Assistant` | `{"role":"assistant","content":text,"tool_calls":[...]}`. Without calls, the field is left out. With calls and no text, `content` is `null`. |
| `ToolCall` | `{"id":...,"type":"function","function":{"name":...,"arguments":"<JSON as text>"}}`. Arguments that are not an object are sent as `{}` (section 4.7). |
| `Message::Tool` | `{"role":"tool","tool_call_id":...,"content":...}` |
| `ToolSpec` | `{"type":"function","function":{"name":...,"description":...,"parameters":input_schema}}`. With no tools, the field is left out. |

- The content of a tool message is the output itself for `Success`, and `Error: <message>`,
  `Denied: <reason>` or `Cancelled before it finished.` for the others.
- Assistant messages with neither text nor calls are left out. A reply can be empty, and a service that
  rejects such a message would reject every later turn.
- Consecutive user messages are then joined with an empty line between them. They appear after a failed
  or cancelled turn, and some models reject them **[A]**.
- `tool_choice` is not sent, because Ollama does not support it **[V]** and its default, letting the model
  decide, is the right one. `max_tokens` and sampling parameters are not sent either.

### 4.7 Response

The adapter reads each SSE event as follows:

1. Comments, and events without `data`, are skipped. OpenRouter sends `: OPENROUTER PROCESSING` to keep
   the connection open **[V]**.
2. `[DONE]` ends the stream. Any other event is parsed as JSON. If that fails, or the text is not UTF-8,
   the reply fails with `InvalidResponse`. Skipping it, as some examples do, would silently lose text.
3. An `error` object, with or without `choices`, fails the reply (section 4.8).
4. `choices[0].delta.content`, when not empty, becomes `TextDelta`. Everything in `choices` after the
   first is ignored, since only one reply is requested. An empty or missing `choices` is valid.
5. `delta.reasoning` and `delta.reasoning_details` are discarded. The first one that is not empty
   becomes `ReasoningStarted`. They count as received content for the retry rule.
6. `delta.tool_calls` fragments are collected, as described below.
7. The first `finish_reason` is remembered. OpenRouter repeats it in an extra final event with `usage`
   **[V]**, so it cannot mean "stop reading".

**Reasoning and tools.** OpenRouter's documentation says that the reasoning of some models, such as
Claude, must be sent back with the result of a tool **[V]**. Two models accepted a result without it and
answered correctly: Nemotron in OpenRouter and Qwen 3 in Ollama **[V]**. Sisifus therefore does not send
it, and the README says that some models may refuse tools or use them worse. If a model that matters
rejects the request, `Message::Assistant` needs a field with data that only the adapter understands.

**Tool calls.** The first fragment of a call has its `index`, `id` and `function.name`. The following ones
have the same `index` and more pieces of `function.arguments`, which is JSON cut at arbitrary points. A
fragment belongs to the latest call with its `index`, unless it brings a different non-empty `id`, in
which case it starts a new call. Ollama sends each call whole, in one event **[V]**, which is the same
case with a single fragment.

Nothing is emitted before the reply ends, because half a call is of no use and must never run. Then, in
order of appearance:

- A call without `id` or name fails the reply with `InvalidResponse`.
- Empty arguments become `{}`, for tools without parameters **[A]**.
- Arguments that are not a JSON object are the model's mistake, and the model can correct it. If they are
  valid JSON, they are passed on as they are. If not, they are passed on as a JSON string with the raw
  text. `echo` rejects both, and the loop returns that error to the model. When such a call is sent back
  as history, its arguments are replaced with `{}`, because Ollama rejects a request whose history has
  arguments that are not an object **[V]**. The tool message that follows still explains the failure.

**The end:**

| `finish_reason` | Result |
| --- | --- |
| `stop`, `tool_calls` | the tool calls, then `Completed` |
| `length`, without calls | `Notice::ReplyTruncated`, then `Completed` |
| `length`, with calls | `InvalidResponse`: a call may be cut off, so none runs |
| `content_filter` | `Notice::ReplyFiltered`, then `Completed`, without calls |
| `error`, without an error object | `ProviderUnavailable` |
| any other | a warning in the program's log, then as `stop` |

After a `finish_reason`, a closed connection or a server that falls silent counts as the end, even
without `[DONE]`. A stream that ends without a `finish_reason` is `StreamInterrupted`.

If the status is 200 but the content type is not `text/event-stream`, the body is read as an error object,
or else the result is `InvalidResponse`. At most 64 KiB of such a body, or of any error body, is read.

### 4.8 Errors

`ProviderError` in `sisifus-core` becomes:

| Variant | Message shown |
| --- | --- |
| `RateLimited { retry_after: Option<Duration>, detail: String }` | `rate limit reached, try again in 7 h 12 min: <detail>`, or `rate limit reached: <detail>` without a time |
| `QuotaExceeded(String)` | `the account has no credit or budget left: <detail>` |
| `Auth(String)` | `the provider did not accept the API key: <detail>` |
| `ContextLengthExceeded(String)` | `the conversation is too long for this model. Start a new session or choose a model with a larger context: <detail>` |
| `ModelNotFound(String)` | `the provider cannot serve this model: <detail>` |
| `ProviderUnavailable(String)` | `provider unavailable: <detail>` |
| `InvalidRequest(String)` | `the provider rejected the request: <detail>` |
| `InvalidResponse(String)` | `invalid provider response: <detail>` |
| `StreamInterrupted(String)` | `the reply was interrupted: <detail>` |

`ProviderUnavailable` and `StreamInterrupted` replace `Unavailable` and `IncompleteStream`. When the loop
itself finds that a stream ended early, the detail is `the stream ended before the reply was complete`.
`QuotaExceeded` is separate because waiting does not help, unlike `RateLimited`, and the key is fine,
unlike `Auth`. No status code or JSON reaches core: `detail` is text for a person, already cleaned as
section 4.3 describes. Durations show the two largest units: `45 s`, `12 min 5 s`,
`7 h 12 min`, `1 d 3 h`. The last one is rounded up, because someone who comes back too early is refused again.

**Errors that the server reports.** OpenRouter sends
`{"error":{"code":429,"message":"...","metadata":{...}}}` **[V]**. Ollama sends
`{"error":{"message":"...","type":"...","code":null}}`, and in some cases `{"error":"text"}` **[V]**. All
are accepted. If `metadata.error_type` is one of these, it decides:

| `error_type` | Error |
| --- | --- |
| `context_length_exceeded` | `ContextLengthExceeded` |
| `rate_limit_exceeded` | `RateLimited` |
| `authentication` | `Auth` |
| `payment_required`, `token_limit_exceeded` | `QuotaExceeded` |
| `not_found` | `ModelNotFound` |
| `provider_overloaded`, `provider_unavailable`, `server`, `timeout` | `ProviderUnavailable` |

Otherwise, the status decides:

| Status | Error |
| --- | --- |
| 401 | `Auth` |
| 402 | `QuotaExceeded` |
| 404 with an error object | `ModelNotFound` |
| 404 without one | `InvalidRequest`, suggesting to check `base_url` |
| 429 | `RateLimited` |
| 408, 499 or any 5xx | `ProviderUnavailable` |
| any other, including redirects | `InvalidRequest` |

**The detail** is `error.message`, except when `metadata.raw` is a text that is not empty. For a failure of
the company that runs the model, OpenRouter's message is only "Provider returned error", and the explanation
("temporarily rate-limited upstream") is in `raw` **[V]**. `metadata.limit_source` is ignored: it also
appears in such temporary failures **[V]**, so it does not mean that a budget is spent.

In the middle of a stream the status is always 200, so `error.code` takes its place if it is a number. If
it is not, the error is `ProviderUnavailable`.

The text of a message is never used to decide. Errors that happen before a model starts have no
`error_type`. In OpenRouter, an unknown model and a context that is too long are both a 400 **[V]**, so they
appear as `InvalidRequest`. Their messages are clear ("... is not a valid model ID", "maximum context length is
100000 tokens. However, you requested about 162500"), so no rule based on text is needed.

**Errors without an answer from the server:**

| Problem | Error | Detail |
| --- | --- | --- |
| The connection could not be opened: refused, name not found, TLS, or no answer in time | `ProviderUnavailable` | `could not connect to 127.0.0.1:11434: <cause>` |
| The connection was lost, or nothing arrived in time, before the response started | `ProviderUnavailable` | the cause, or `no answer for 120 s` |
| The same, after it started | `StreamInterrupted` | the cause, or `nothing received for 120 s` |

The adapter builds these texts from the address and the chain of causes, because `reqwest` by itself only
says "error sending request" **[V]**.

**`retry_after`** comes from the `Retry-After` header, in seconds. If it is missing, it is the time until
`X-RateLimit-Reset`, which OpenRouter sends when a free limit is hit **[V]**. The unit, milliseconds since
1970, is documented only for another limit **[A]**. A value in the past or more than 48 hours ahead is
ignored. The function that computes it receives the current time, so that recorded responses can be tested.

### 4.9 Retries

A failed request is repeated with exponential backoff, a fixed number of times, and then the turn fails.

- **When:** only if the server itself reported `RateLimited` or `ProviderUnavailable`, with a status or an
  error object, and no text, reasoning or tool call has arrived. The stream may already have started:
  OpenRouter can report a failure in a 200 response before any content **[V]**.
- **When not:** after content, because the user would see it twice. Without an answer from the server
  (the last table of section 4.8), because a stopped server does not start within seconds, a user who
  already waited for the whole inactivity limit should not wait again, and a request that was lost may
  have been counted.
- **How often:** 4 times, so 5 attempts.
- **Delay:** 1, 2, 4 and 8 seconds. If `retry_after` is longer, it is used instead. If it is longer than 60
  seconds, there is no retry and the error tells how long to wait. If the server gives a usable time, this
  also covers the daily limit.
- **Visible:** each wait emits `Notice::Retrying` first.

Free models are often overloaded, so trying again matters: one of them refused four requests within about a
minute **[V]**. More attempts are affordable, because requests that OpenRouter refused did not count towards
the daily limit, which is 50 requests for accounts that bought less than 10 credits **[V]**. Five refusals for
overload and two invalid requests left the counter unchanged. If a model stays overloaded, the user has to
choose another.

`retry(reqwest::retry::never())` is set from the start. Without HTTP/2 it changes nothing **[V]**, but it
keeps the number above true if HTTP/2 is ever enabled.

### 4.10 Timeouts and connections

- **Connection:** 10 seconds (`connect_timeout`).
- **Inactivity:** `idle_timeout_seconds`, 120 by default (`read_timeout`). It covers the wait for the first
  byte and restarts with each read **[V]**.
- **Total:** none. A long reply is not a failure.

OpenRouter's comments count as activity. A model that stays silent while they arrive never reaches the
limit. That is intended, since the service is saying that it is still working, and the user can cancel.

**Connections are not reused** (`pool_max_idle_per_host(0)`). The server may close an idle one while the
user is typing, and the next request would then fail. The cost is one more handshake per request.

**Proxies.** `reqwest` uses `HTTP_PROXY` and similar variables without any extra feature, and makes no
exception for the local machine **[V]**. Requests to Ollama, with the conversation in them, would go to the
proxy. The adapter therefore calls `no_proxy()` when the address is on this machine, as defined in section
4.2. Proxies from the settings of Windows and macOS need another feature and are not supported yet.

### 4.11 Cancellation

Cancelling already drops the `ProviderStream`. The adapter keeps everything that belongs to a request
inside the stream: the pending connection, the response, the wait before a retry and the tool calls being
assembled. It starts no separate task. Dropping the stream therefore releases all of it.

The HTTP/2 support of `reqwest` is not enabled. With HTTP/1.1, dropping an unfinished response closes its
connection, which is easy to observe in a test, and one request at a time gains nothing from HTTP/2.
OpenRouter stops generating when the connection closes, if the company that runs the model supports it.
Some do not, including Google and Groq **[V]**, and then generation continues unseen.

### 4.12 Binaries

`load` and `connect` (section 4.3) contact nobody. Network problems appear in the first turn. Both binaries
call them **before** `SessionLog::create`, so that a mistake in the configuration leaves no empty log.

**CLI:**

| Command | Effect |
| --- | --- |
| `sisifus-cli [--provider ID] [--model MODEL] [--] MESSAGE...` | Runs one turn |
| `sisifus-cli auth set ID` | Asks for a key and saves it |
| `sisifus-cli auth remove ID` | Removes a saved key, and says if there was none |

- Flags come before the message, in the form `--flag value`. An unknown or repeated flag, a flag without a
  value, or no message is an error that shows the usage. `--model` alone applies to `default_provider`.
- `auth` as the first word is always the command. `--` before the message avoids that, and also allows a
  message that starts with a dash. So few arguments do not justify a parsing library.
- In a terminal, `auth set` asks for the key without showing it. If the input is not a terminal, it reads one
  line, so that a password manager can provide it. The key is never an argument, because arguments stay in the
  history of the shell and are visible to other programs.
- `auth set` does not test the key, because that would need a request that only OpenRouter understands.
- A turn still logs one line per event, so streaming is visible as a sequence of lines. The exit code remains
  different from zero when it fails.

**UI.** It uses `default_provider` and `default_model`, and a change in the file takes effect at the next
start. `engine::start` receives `connect: impl FnOnce() -> anyhow::Result<Connection> + Send + 'static` and
calls it with `spawn_blocking`, because it reads files. Tests pass a fake provider. The line below the message
field shows one of three states:

| State | Line | Enter |
| --- | --- | --- |
| Connecting, until `connect` returns | `Starting...` | keeps the text |
| Ready, after the new `EngineMessage::Connected { provider_id, model }` | `Ready · <provider> · <model>` | sends |
| Stopped, after `EngineMessage::Failed` | `Stopped. Fix the problem above and start Sisifus again.` | keeps the text |

While a turn runs, the line is the one of today, or `Thinking... Press Esc to cancel.` after `ReasoningStarted` and until the next
event. The text leaves the field only after `start_turn` succeeds. A configuration error appears in the transcript,
like any other that stops the engine. `SessionEvent::Notice` is shown as the existing `Item::Notice`.

## 5. Behavior on failure

"Failed" means `Error` followed by `TurnFinished { outcome: failed }`, and the session accepts another
message. Every turn starts with `UserMessage`. "Does not start" means that the CLI exits with an error and the
window opens and shows it. Full messages are in sections 4.2, 4.3, 4.4 and 4.8.

| Scenario | Behavior | Events | What the user sees |
| --- | --- | --- | --- |
| Configuration file not valid | Does not start. | none | The file, the line or provider, and the rule |
| Key missing, or no model chosen | Does not start. | none | The command that saves a key, and the file to edit |
| `credentials.json` damaged | Does not start, unless the environment variable is set. | none | Which file to delete |
| Key wrong | 401 becomes `Auth`. No retry. | Failed | The provider did not accept the key |
| 429, per minute | Waits and retries, up to 4 times, if the wait is at most 60 s. | `Notice` (retrying) each time, then the reply or Failed | "Trying again in 12 s (attempt 2 of 5)" |
| 429, daily free limit | The wait exceeds 60 s: no retry. If the server does not say how long, as the row above. | Failed | Try again in 7 h 12 min |
| 5xx, or the model is overloaded (429 or 5xx) | As 429 per minute. | `Notice` (retrying) each time, then the reply or Failed | The same |
| No credit | 402 becomes `QuotaExceeded`. No retry. OpenRouter can do this even for free models when the balance is negative **[V]**. | Failed | The account has no credit |
| Model cannot be used | 404 becomes `ModelNotFound`, 400 becomes `InvalidRequest`. No retry. | Failed | What the server said |
| Model without tools, known | Tools are left out of every request. | `Notice` (tools not offered) once per session, then the reply | A notice, then a normal conversation |
| Model without tools, not known (Ollama) | Tools are offered, and Ollama answers 400. | Failed | Ollama's "does not support tools", and the hint to set `tools = false` |
| Catalog unavailable | Goes on with what the file says. | the reply | Nothing. A warning in the log. |
| Ollama not running | Connection refused. No retry. | Failed | Could not connect to 127.0.0.1:11434 |
| Nothing arrives for the whole limit | `ProviderUnavailable` or `StreamInterrupted`. No retry. | any `AssistantDelta`, Failed | No answer for 120 s |
| Connection lost in the middle | `StreamInterrupted`. The partial text leaves the history and stays on screen and in the log. | any `AssistantDelta`, Failed | The partial text, then the error |
| Malformed JSON in the stream | `InvalidResponse`. The connection is closed. | any `AssistantDelta`, Failed | Invalid provider response |
| Reply cut by length or by a filter | The text is kept. | `AssistantDelta`..., `Notice`, then `TurnFinished` (completed) | The text, then a notice |
| Cancelled while a tool call is arriving | The connection is closed and the incomplete call is discarded. No tool runs. | any `AssistantDelta`, `TurnFinished` (cancelled). No `ToolCallRequested`. | "Cancelled" |
| Cancelled while waiting to retry | The wait ends and nothing is sent. | `Notice` (retrying), `TurnFinished` (cancelled) | "Cancelled" |
| The model never stops calling tools | The turn ends after 20 requests. | the tool calls, Failed | The limit that was reached |
| Context exceeded, OpenRouter | `InvalidRequest`, or `ContextLengthExceeded` if there is an `error_type`. Later turns also fail, because the history does not shrink. | Failed | The size of the context and of the request |
| Context exceeded, Ollama | Ollama drops the oldest messages and answers anyway **[V]**. Sisifus cannot detect it. | the reply | Nothing. Documented in the README. |

For models with a context of 8,192 tokens or less, OpenRouter removes text from the middle of the conversation
by default instead of failing **[V]**. Turning that off needs a field that only OpenRouter understands, so it is
left as it is. No free model was that small on 2026-12-15 **[V]**. The README mentions it for paid ones.

## 6. New dependencies

Versions and dates were checked on crates.io on 2026-12-15 and 2026-12-16. All are declared in the root
`Cargo.toml`. `cargo deny check` passes with all of them and everything they bring, without new exceptions
**[V]**.

| Crate | Version | Used by | Reason | Rejected |
| --- | --- | --- | --- | --- |
| `reqwest` | 0.13.5 (2026-09-08), without default features, with `rustls` and `stream` | providers | HTTP with connection and inactivity timeouts, and TLS without the system's OpenSSL | `hyper` alone: we would write connection handling, TLS and timeouts. `ureq`: blocking, so it cannot be cancelled by dropping a future. |
| `sse-stream` | 0.3.0 (2026-09-18) | providers | Splits the response into events, with any division of the bytes | `eventsource-stream`: no release since 2022. `reqwest-eventsource`: none since March 2024, and it reconnects by itself, which would repeat a paid request. Our own parser, about 60 lines: the choice if this crate fails `deny.toml` or the test that cuts replies at every byte. |
| `secrecy` | 0.10.3 (2024-10-09) | providers, config, cli | A text type that does not print itself and is erased from memory | Our own newtype: would work, but would have to be written and reviewed. |
| `toml` | 1.2.3 (2026-11-25) | config | Reads the format chosen for the file. Already in `Cargo.lock`, through GPUI. | `toml_edit`: preserves formatting when writing, and Sisifus never rewrites the file. |
| `tempfile` | 3.27.0 (2026-03-11) | platform | Creates a private file and replaces the target with it. Already in `Cargo.lock`. | Our own code: needs separate versions for Unix and Windows, and mistakes here expose a key. |
| `rpassword` | 7.5.5 (2026-11-10) | cli | Reads a line from the terminal without showing it, on the three systems | Our own code: needs `unsafe` calls to each system, which this workspace denies. |

**Ready-made clients** would replace `reqwest` and `sse-stream` but not the work. `async-openai` 0.43.0 has no
field for the `metadata` of an OpenRouter error **[V]**, which says what went wrong. `genai` 0.7.7 has one
adapter per service and depends on the AWS libraries **[V]**. Both would also decide about retries and
unexpected fields for us.

Existing dependencies that more crates will use: `serde`, `serde_json`, `thiserror` and `tracing`; `insta`, and
the tokio features `net` and `io-util`, in the tests of `sisifus-providers`.

## 7. Architecture decision records

These are condensed drafts. Each becomes a file in the pull request that implements it (section 10), expanded to
the sections of `docs/adr/0000-template.md`. They are numbered in the order in which they arrive.

### ADR 0008: The log format is not stable before version 1.0

- **Context:** ADR 0004 requires a new schema version for every change that older programs cannot read. Sisifus has
  no released version, so each migration would serve files of developers only, and would have to be maintained.
- **Decision:** `SCHEMA_VERSION` stays at 1 until Sisifus 1.0, and the format may change without migrations.
  Reading remains strict: a record that no longer fits is an error and never skipped. Version 1.0 uses a number
  that was never used before, so that its logs cannot be confused with those of development. From then on, the rule
  of ADR 0004 applies.
- **Alternatives considered:** following ADR 0004 from now on (safe, but adds migrations before the first release).
  Skipping unknown records (hides that something is missing).
- **Consequences:** a log from a development version may become unreadable. The change in this plan only adds
  events: existing logs stay readable, and an older program fails on new ones.

ADR 0004 gets a link to this record. Rule 10 of `AGENTS.md`, which says to change the log format only with a new
schema version, `crates/sisifus-store/AGENTS.md` and the comment in `migrations.rs` get the same exception.

### ADR 0009: One adapter for Chat Completions, with capabilities as data

- **Context:** many services imitate Chat Completions, with differences in what they support and report.
- **Decision:** one adapter, `openai_compatible`, without branches per service. Differences are data: what the
  catalog reports, corrected by the file. `Unknown` is a value. The core decides whether to offer tools, and says
  so when it does not. Errors are translated into a fixed taxonomy, and no status or JSON reaches core. Retries
  happen in the adapter, before any content, a fixed number of times. Adds `reqwest`, `sse-stream` and `secrecy`.
- **Alternatives considered:** one adapter per service (duplicates the handling of the stream). A table of models in
  the code (needs an update whenever models change). Ollama's native API (reports capabilities, but is a second
  protocol). A ready-made client (section 6).
- **Consequences:** a service that follows the same format can be added by configuration. One that deviates may need
  a change in the adapter. Features that only one service has are not available.

### ADR 0010: Configuration in a TOML file, read by its own crate

- **Context:** both binaries must know which provider and model to use, on three systems. People edit, share and show
  such a file, so a key must not be in it.
- **Decision:** one strict, versioned `config.toml` in the configuration directory of the system, which Sisifus
  creates and never changes. It says whether a provider needs a key and which environment variable may hold it. The
  new crate `sisifus-config` reads it and builds the provider. Its errors never repeat a rejected value. Adds `toml`.
- **Alternatives considered:** the key in the file (leaks through backups and screenshots). JSON (no comments). Code
  in each binary (two versions of the rules that protect a key).
- **Consequences:** the first start always needs an edit. Error messages are less specific than those of the parser.

ADR 0001 gets `sisifus-config` in its table, and a note that this record revisits the rejected crate shared by the
binaries. The old sentence stays, so that its reason remains readable.

### ADR 0011: Keys are saved in a file that only the user can read

- **Context:** a program opened from the macOS Finder or a Linux menu may not see the variables of a shell, so
  environment variables alone do not work for the window. The system keychain is missing on headless Linux and on WSL.
- **Decision:** `sisifus-cli auth set` saves a key in `credentials.json`, in the data directory, unencrypted, with
  mode 0600 on Linux and macOS and the permissions of the user's profile on Windows. The file is replaced at once. An
  environment variable named in `config.toml` takes precedence. Adds `tempfile` and `rpassword`.
- **Alternatives considered:** environment variables only (above). The keychain only (above). The keychain with this
  file as a fallback, as Claude Code does on macOS and Codex can do (better protection where it exists, but a second
  mechanism to test on three systems; it can be added later). SQLite, as OpenCode uses (a large dependency for a few
  keys). Encrypting with a key kept by the program (hides the content without protecting it).
- **Consequences:** any program of the same user can read the keys, and so can whoever gets an unencrypted disk or
  backup. Deleting the file removes all of them.

## 8. Tests

No test that runs by default leaves the machine. Tests of the HTTP part use a small server inside the test,
listening on `127.0.0.1` with a port chosen by the system. It can pause, close the connection and report that the
client closed it. Replacing `reqwest` with a fake would leave timeouts and cancellation, the parts most likely to be
wrong, untested. `wiremock` was not chosen because it cannot cut a response in the middle **[A]**.

### 8.1 Automated tests by crate

**`sisifus-core`:** `Notice` survives JSON; the text of each notice and error; each form of a duration.

**`sisifus-platform`:** `write_private` creates directories, replaces a file and leaves no temporary one. On Linux and
macOS, the file has mode 0600, even when it replaces one with other permissions.

**`sisifus-providers`, `tests/turn_loop.rs`** (the loop, with `FakeProvider`):

- tools are offered for `Supported` and `Unknown`, and not for `Unsupported` in either field;
- the lookup and its notice happen once in two turns, and not at all without tools; cancelling during it ends the turn;
- notices and `ReasoningStarted` reach the sink in order; the turn ends after 20 requests;
- the hint about `tools = false` appears only for `InvalidRequest`, with tools and `Unknown`.

**`sisifus-providers`, adapter:**

- each recorded reply gives the expected events, and the same ones when cut into pieces at every byte;
- comments, events without data, `\r\n`, characters split between pieces, text that is not UTF-8, the repeated
  `finish_reason`, and each kind of end in section 4.7;
- tool calls: in fragments, whole, two interleaved, two with the same `index` and different `id`, empty arguments,
  arguments that are not an object, cut by `length`;
- reasoning gives one `ReasoningStarted` and none of its content;
- each row of the error tables, in both formats, before and during the stream;
- the request body for every kind of message, as a snapshot, including joined and omitted messages;
- retries: number and minimum delay, `retry_after` under and over 60 seconds, none after the first content, none without
  an answer, and the server receives exactly 5 requests;
- inactivity before and during the reply, with limits of milliseconds; comments restart the limit;
- dropping the stream closes the connection: while waiting for headers, during text, and during a tool call;
- two requests use two connections; an address on this machine ignores a proxy;
- catalog: each field present, absent and null; a model not listed; a failure; no request when the file sets `tools`;
- the key and the configured headers appear in no `Debug`, error or log, even if the server echoes the key;
- each rule of `validate`.

**`sisifus-config`:** the template is valid, also with its commented options enabled; creating it does not overwrite a
file; each validation rule; a key pasted as `api_key`, as `api_key.env` and in a file with a syntax error never appears
in the error or its sources; saving, replacing and removing a key; a damaged `credentials.json`; the order of section
4.3, with a function in place of the environment, because changing real variables is unsafe.

**`sisifus-cli`:** each row and rule of the command line; `auth set` from an input that is not a terminal; the existing
snapshot of a session, still with the fake provider.

**`sisifus-ui`:** a notice becomes a row; `Thinking...` appears and goes away; Enter keeps the text while starting and after `Failed`; the line of each state;
an error in `connect` reaches the window and creates no log. The test
`shutting_down_cancels_the_turn_and_completes_the_log` changes on purpose, because `Connected` is now the first message.

### 8.2 Recorded responses

They are in `crates/sisifus-providers/tests/fixtures/openrouter/` and `.../ollama/`, one file per response with the
status line, headers and body. A `README.md` there has the command and the request for each, in the form:

```sh
curl -sN -i --http1.1 "$BASE_URL/chat/completions" \
  -H "Authorization: Bearer $OPENROUTER_API_KEY" -H "Content-Type: application/json" \
  -d @text.request.json > text.http
```

`curl` decodes the transfer but keeps the header that announces it. The test server therefore leaves out
`Transfer-Encoding` and `Content-Length`, and ends a body by closing the connection.

| Response | From | Used in step |
| --- | --- | --- |
| plain text, with reasoning; unknown model | both | 3 |
| invalid key; context too long; overloaded model, with and without `Retry-After` | OpenRouter | 3 |
| one tool call; the reply after its result | both | 4 |
| two tool calls in one reply | OpenRouter | 4 |
| a model without tools; history with arguments that are not an object | Ollama | 4 |
| the catalog, reduced to a few entries | both | 9 |

Before committing, remove cookies and the identifiers of the account and of
the request, including `user_id`, which OpenRouter adds beside `error` **[V]**, and check that the key is absent. Responses that
cannot be provoked on demand, such as an error in the middle of a reply, or that would spend the
quota, such as the limits per minute and per day, are written by hand from the
documentation, and their names start with `synthetic-`. Rules at the end of `.gitattributes`, where the last match wins,
and in `.editorconfig` keep tools from changing the bytes of these files.

### 8.3 Live test

`crates/sisifus-providers/tests/live.rs` holds a short conversation with a real service, including a call to `echo`. It
is marked `#[ignore]`, so CI lists it as skipped, and it fails if its variables are missing, so it cannot pass without
testing anything:

```sh
SISIFUS_LIVE_BASE_URL=https://openrouter.ai/api/v1 SISIFUS_LIVE_MODEL=<model> \
  cargo nextest run -p sisifus-providers --run-ignored only
```

The key comes from `SISIFUS_LIVE_API_KEY`, which is left out for Ollama.

### 8.4 By hand

On each of the three systems: first start, saving a key, starting the window from the desktop and not from a terminal, a
reply in both binaries, cancelling, a wrong key, and stopping the network in the middle of a reply.

## 9. Platforms

| Topic | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Protection of saved keys | permissions of the user's profile | mode 0600 | mode 0600 |
| Environment variables | `setx` affects only programs started afterwards | a program opened from Finder does not see those of the shell | a program opened from a menu may not see those of the shell |
| Trusted TLS certificates | from the system | from the system | from the system's certificate files |
| Building TLS | a C compiler | a C compiler | a C compiler |

The paths are in sections 4.2 and 4.3. `reqwest` with `rustls` uses the library AWS-LC, which is written in C, and the
crate `rustls-platform-verifier`, which checks certificates with the rules of the system **[V]**. A build on Linux worked
without CMake **[V]**. On Windows, AWS-LC normally needs the assembler NASM, but `rustls` enables objects that are already
built **[V]**. GPUI already requires a C compiler on all three systems.

Only `write_private` differs between systems, and it is in `sisifus-platform`, as ADR 0007 requires.

## 10. Implementation steps

### Preparation, before step 1

It produces no pull request, only corrections to this plan.

1. **Done on 2026-12-16:** real replies of both services. OpenRouter was used with free models only, and Ollama
   0.40.22 with `qwen3:4b`, which supports tools, and `dolphin-llama3:8b`, which does not. They are recorded again
   in steps 3, 4 and 9, with the commands of section 8.2.
2. **Done on 2026-12-16:** `cargo deny check` with all the crates of section 6, in a copy of the repository. It passes
   without exceptions.
3. **Done on 2026-12-16:** `cargo xtask ci` with the new crates on Windows, macOS and Linux, in CI, on a branch that was
   then deleted. Two temporary tests also passed on the three: one built an HTTPS client, and the other replaced a file
   as section 4.3 describes.

### Pull requests

Each one leaves `cargo xtask ci` passing and updates the documents it makes outdated. Besides what "Done when" says, the
tests of section 8.1 for its part must pass. Nothing changes for the user before step 7, which is the first one with a
real reply.

1. **`refactor(core): describe why a provider failed`.** The variants and messages of section 4.8.
   *Files:* `provider.rs` and `session.rs` of core; `fake.rs` and `tests/turn_loop.rs` of providers. Two existing
   variants get new names, so tests that mention them change, but not what they check.
   *Done when* each message has a test.
2. **`feat(core): add capabilities, notices and a request limit`.** Section 4.4 and ADR 0008.
   *Files:* `provider.rs`, `event.rs`, `session.rs` and `lib.rs` of core; `fake.rs` and `tests/turn_loop.rs` of providers;
   `transcript.rs` of ui; and the documents that section 7 lists.
   *Done when* logs without the new events can still be read.
3. **`feat(providers): stream text from Chat Completions`.** The contract of section 4.1, the protections for the adapter in
   section 4.3, sections 4.6 to 4.8, 4.10 and 4.11 without tool calls, the test server and ADR 0009. `capabilities` returns
   only what the settings say.
   *Files:* `src/openai_compatible/`, `tests/fixtures/`, `lib.rs`, `Cargo.toml` and `AGENTS.md` of providers; the root
   `Cargo.toml`, `.gitattributes` and `.editorconfig`.
   *Done when* the recorded replies of both services pass the same tests, and cancelling closes the connection.
4. **`feat(providers): stream tool calls`.** The rest of sections 4.6 and 4.7, and the live test.
   *Files:* `src/openai_compatible/`, `tests/live.rs` and fixtures of providers.
   *Done when* the live test, started by hand, passes against OpenRouter and Ollama.
5. **`feat(config): read providers from a file`.** Section 4.2, `load` and `connect`, the key from the environment, and
   ADR 0010.
   *Files:* the new crate with its `AGENTS.md`; `xtask/src/arch.rs`; the root `Cargo.toml` and `AGENTS.md`;
   `ARCHITECTURE.md`; ADR 0001.
   *Done when* the tests that paste a key in the wrong place pass.
6. **`feat(config): save keys in a private file`.** The rest of section 4.3, and ADR 0011.
   *Files:* a new module `private_file.rs` and `Cargo.toml` of platform; a new module `credentials.rs` of config.
   *Done when* the test of mode 0600 passes on Linux and macOS.
7. **`feat(cli): use the configured provider`.** The CLI part of section 4.12.
   *Files:* `main.rs`, `Cargo.toml` and `AGENTS.md` of cli; `README.md`; `ARCHITECTURE.md`. The README explains the two
   files, the `auth` command, that conversations are sent to the service, `tools = false`, and the contexts that OpenRouter
   and Ollama shorten by themselves, with `OLLAMA_CONTEXT_LENGTH`.
   *Done when* a real reply arrives on the three systems, with a saved key.
8. **`feat(providers): retry before the reply starts`.** Section 4.9.
   *Files:* `src/openai_compatible/` of providers.
   *Done when* the server of the test receives exactly 5 requests.
9. **`feat(providers): read the model catalog`.** Section 4.5.
   *Files:* `src/openai_compatible/` and fixtures of providers.
   *Done when* a model without tools gives the notice, by hand, against OpenRouter.
10. **`feat(ui): use the configured provider`.** The UI part of section 4.12.
    *Files:* `main.rs`, `engine.rs`, `chat.rs`, `transcript.rs`, `Cargo.toml` and `AGENTS.md` of ui; `README.md`;
    `ARCHITECTURE.md`.
    *Done when* the checks of section 8.4 pass on the three systems.

Steps 8, 9 and 10 can be done in any order after step 7. The last of them deletes this plan and its mention in
`docs/plans/README.md`.

## 11. Risks and open questions

| Question | Where | Consequence |
| --- | --- | --- |
| Does a free 429 of the account bring `X-RateLimit-Reset` in milliseconds? Does the daily limit do the same? | when it first happens | If there is no usable time, the daily limit costs 4 useless attempts, 15 seconds in all, and the message cannot say how long to wait. |
| Do models such as Claude or GLM refuse a tool result without the earlier reasoning? Claude is paid, and GLM was overloaded. | when someone uses one | If they do, the extra field of section 4.7. |

The other assumptions are not tested on purpose, because the design works even if they are wrong.

**Known risks**

- **Keys are stored unencrypted.** Section 4.3 and ADR 0011 describe the protection and its limits. On Windows, a company
  can configure profiles to be copied to a server, and the file would go with them.
- **Free models change and are often overloaded.** Retries last about 15 seconds, which may not be enough. A configured model can disappear. The error shows what the server said,
  and the template has the link to the list.
- **Privacy.** Everything in the conversation, including tool output, is sent to the service. Today only `echo` produces tool
  output. What is sent must be reviewed before adding real tools.
- **Ollama forgets silently.** Its default context can be as small as 4,096 tokens, depending on video memory **[V]**.

**Decided by the project owner**

- The CLI keeps one turn per run.
- Keys are saved in a file, so that the window finds them however it is started. The keychain can come later.
- The log version does not change before version 1.0.

## Sources

Consulted on 2026-12-15 and 2026-12-16.

| Source | What was verified |
| --- | --- |
| <https://openrouter.ai/docs/api_reference/streaming.md> | Comments, repeated `finish_reason`, errors inside a stream, cancellation and who supports it |
| <https://openrouter.ai/docs/api_reference/errors-and-debugging.md> | Error format, status codes, `error_type` values, `Retry-After` |
| <https://openrouter.ai/docs/api_reference/limits.md> | Free limits, `X-RateLimit-*`, the fields of `GET /api/v1/key`, 402 with a negative balance |
| <https://openrouter.ai/openapi.json> | Types of the streamed chunks, tool call fragments and catalog entries |
| <https://openrouter.ai/api/v1/models> | A real catalog: 473 models. The 14 free ones all list `tools` and have a context of at least 100,000 tokens. No key needed. |
| <https://openrouter.ai/docs/guides/best-practices/reasoning-tokens.md> | Reasoning must be kept during tool use |
| <https://openrouter.ai/docs/guides/features/message-transforms.md> | Compression for models with 8,192 tokens or less |
| <https://openrouter.ai/docs/guides/features/tool-calling.md> | Format of tools and tool results |
| <https://openrouter.ai/docs/app-attribution.md> | `X-OpenRouter-Title` |
| Thirteen requests to OpenRouter's free models (Nemotron, LFM, GLM, Gemma and a ScaleDown model), and its counter in `GET /api/v1/key` | Streaming over HTTP/1.1, repeated `finish_reason`, comments, tool calls in fragments and two in one reply, errors 400, 401 and 429, `metadata.raw`, `Retry-After` of 5 s, what counts towards the daily limit |
| Nine requests to Ollama 0.40.22 | Streaming, whole tool calls, `finish_reason` followed by `[DONE]`, errors 400 and 404, the fields of `/v1/models` |
| One request to each of `/api/v1/key` and `/api/v1/chat/completions` without a key | Status 401, and a body without `error_type` |
| <https://docs.ollama.com/api/openai-compatibility.md> | Supported fields, no `tool_choice`, no way to set the context size |
| <https://docs.ollama.com/api/errors.md>, <https://docs.ollama.com/context-length.md>, <https://docs.ollama.com/faq.md> | Status codes, both error formats, default context sizes, address |
| Ollama's source, branch `main`: `openai/openai.go`, `middleware/openai.go`, `server/routes.go`, `server/prompt.go` | Fields of `/v1/models`, whole tool calls, errors inside a stream, arguments must be an object, oldest messages dropped, "does not support tools" |
| <https://code.claude.com/docs/en/authentication.md> | Where Claude Code stores credentials on each system |
| <https://developers.openai.com/codex/auth.md> | Where Codex stores credentials, and its setting to choose |
| OpenCode's source, branch `dev` of <https://github.com/anomalyco/opencode>: `packages/core/src/credential/sql.ts`, `packages/core/src/database/database.ts` | Keys in a SQLite table, in a file with mode 0600 |
| crates.io, and the source of `reqwest` 0.13.5, `hyper-util` 0.1.22, `rustls` 0.23.49, `aws-lc-sys` 0.48.0, `sse-stream` 0.3.0, `secrecy` 0.10.3, `toml` 1.2.3, `tempfile` 3.27.0, `rpassword` 7.5.5, `async-openai` 0.43.0 and `genai` 0.7.7 | Versions, licenses, features, timeouts, proxies, automatic retries, prebuilt objects, file modes, what errors and `Debug` show |
| `cargo deny check` 0.22.3 on a copy of the repository with the new crates | Advisories, licenses, sources and banned crates pass |
| One run of the project's CI with the new crates, on Windows, macOS and Linux | They build, link and start on the three systems |
| A build of a small program with `reqwest`, `sse-stream`, `secrecy` and `toml`, on Linux under WSL | It needs a C compiler and not CMake |
