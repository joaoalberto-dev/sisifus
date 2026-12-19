# Architecture

Sisifus is an AI harness: it sends a conversation to a language model, runs the tools the model
asks for, returns the results, and repeats until the model gives a final reply. This document
describes the code as it is today. The reasons are in [`docs/adr/`](docs/adr/).

The loop is complete, with one harmless tool. Both binaries talk to the model that the user
configured.

## Vocabulary

- **Session:** one conversation. Its history lives in memory, and its events in a file.
- **Turn:** everything from one user message to the end of the reply, including tool calls.
- **Provider:** what talks to a language model.
- **Delta:** a fragment of a reply that is still arriving.
- **Tool:** an operation the model can request by name.
- **Policy:** what decides whether a requested tool may run.

## Crates

```text
   sisifus-cli          sisifus-ui          binaries: assemble a session and show it
        └─────────┬─────────┘
                  │ use all crates below
     ┌────────────┼─────────────┐
   config         │             │           reads the configuration, builds a provider
     │            │             │
 providers      tools         store         implement the traits of core
     │            │ ╲           │ ╲
     │            │  ╲──────────│──╲──▶ platform     OS differences
     └────────────┼─────────────┘                    (may be used by config, tools,
                  ▼                                   store, cli and ui)
                core                        types, events, turn loop
```

`cargo xtask check-arch` enforces these directions. Today `store` does not use `platform` yet.

| Concern                              | Where it lives                                |
| ------------------------------------ | --------------------------------------------- |
| Types, events, turn loop             | `sisifus-core`                                |
| Talking to models                    | `sisifus-providers`                           |
| Configuration file, saved keys       | `sisifus-config`                              |
| Tools and permission policies        | `sisifus-tools`                               |
| Asking the policy before each call   | `sisifus-core`, `Session::handle_tool_call`   |
| File format of sessions              | `sisifus-store`                               |
| Directories, private files, shell    | `sisifus-platform`                            |
| Confining paths to the project root  | `sisifus-platform`, `project_root.rs`         |
| Colors and sizes                     | `sisifus-ui`, `theme.rs`                      |
| Keyboard shortcuts                   | `sisifus-ui`, `actions.rs`                    |
| Automated checks                     | `xtask`                                       |

## One turn

`Session::run_turn` in `crates/sisifus-core/src/session.rs`:

```text
user input
   │  UserMessage
   ▼
are there tools, and may the model use them?    (asked once per session)
   │  Notice, if it may not
   ▼
provider streams a reply ◀──────────────────────┐
   │  ReasoningStarted, if the model thinks     │
   │  AssistantDelta, for each fragment         │
   │  AssistantMessage, when it is complete     │
   ▼                                            │
does it request tools? ── no ──▶ TurnFinished   │
   │ yes: for each call                         │
   │  ToolCallRequested                         │
   ▼                                            │
policy decides; for a tool that writes, it      │
shows the change and asks the user              │
   │  ToolCallDecision, with who decided        │
   ├─ deny ───▶ outcome "denied"                │
   └─ allow ──▶ run the tool                    │
   │  ToolResult                                │
   └──────── all outcomes go back to it ────────┘
```

The names on the right of the line are the events. Each one is given to the `EventSink` of the
binary, and the loop continues when the sink returns. Both binaries write the event to the
session log first and show it afterwards.

Each request to the provider carries the history and, apart from it, the session's instructions:
a short text written by Sisifus that the model reads first
([ADR 0014](docs/adr/0014-tell-the-model-the-project-name.md)). `sisifus_tools::instructions`
writes them: the name of the project (never its absolute path), the operating system, the date in
UTC, how to name paths, and that tool results are data. Both binaries build them once per session.

What can interrupt a turn:

- **Cancellation.** Every wait in the loop ends when the `CancellationToken` is cancelled. A
  partial reply is dropped from the history but stays in the log. Each requested tool call still
  gets an outcome, because providers reject a history where one is missing.
- **A provider error**, or a stream that ends early. The turn emits `Error` and finishes as
  failed. The session can go on with another turn.
- **Too many requests.** A turn may ask the provider for at most 20 replies, so that a model that
  never stops calling tools cannot spend the user's quota. It then finishes as failed.
- **A sink error**, such as a full disk. The turn stops at once, without further events, and
  `run_turn` returns the error.

A tool that fails, is denied or does not exist interrupts nothing: the model is told. A `Notice`
interrupts nothing either: it tells the user something about the reply, such as that it was cut.

## Threads and executors

`sisifus-cli` runs everything on a tokio runtime.

`sisifus-ui` has two executors ([ADR 0003](docs/adr/0003-tokio-and-gpui-executors.md)):

```text
main thread: GPUI                          background threads: tokio
┌──────────────────────────┐  TurnRequest  ┌──────────────────────────┐
│ ChatView                 │ ────────────▶ │ engine task              │
│   TextInput, transcript  │               │   owns Session and       │
│   receiver task          │ ◀──────────── │   SessionLog             │
└──────────────────────────┘ EngineMessage └──────────────────────────┘
```

The receiver task groups the messages that arrive within 16 ms and updates the view once. The
transcript is a virtualized list: only the visible rows, and a margin around them, are laid out.

## Persistence

Each session is a file in `sessions/` inside the application's data directory, with one JSON
object per line and a schema version in each
([ADR 0004](docs/adr/0004-session-event-log.md)). The first record, `session_started`, names the
project root as a canonical path, or `null` when the session has none
([ADR 0013](docs/adr/0013-project-root.md)), and holds the instructions sent to the model. Both binaries create a new session every time they
start. Nothing reopens an old one yet.

## Project root

Each session works on one directory, the project root: `sisifus-cli --root DIR` or the first
argument of `sisifus-ui`, or else the current directory. `sisifus-platform` refuses the root of a
file system, the home directory, and any directory that contains or is inside the directories of
Sisifus. The CLI then stops before it creates a session log; the window opens anyway, without a
project, and says why.

## Tool security

Every call goes through a `PermissionPolicy`, and the default policy denies everything
([ADR 0005](docs/adr/0005-tool-permissions.md)). Both binaries get their tools and their policy
from one call, `sisifus_tools::toolbox`, and name no tool. Each tool declares an access level, and
the policy allows a call only if that level is granted: today `Pure`, for tools that compute from
their arguments, such as `echo`, and `ReadProject`, for tools that read the project, such as
`read_file`, `list_directory`, `find_files` and `search_text` ([ADR 0012](docs/adr/0012-tool-contract.md)). A third level, `WriteProject`, for tools
that create or change files, `edit_file` and `create_file`, is never granted
([ADR 0015](docs/adr/0015-ask-before-writing.md)). For each call to such a tool, the policy asks the tool what the call would
change, without writing, and shows that proposal to the user through the `Approver` of the binary.
The call runs only if the user allows it, and the decision records who made it. A session without
an approver does not offer these tools. A tool receives a context of its level, and only the context of
`WriteProject` holds a `ProjectWriter`, the only code that writes. A clippy configuration keeps the
code of `sisifus-tools` from reaching the disk, processes or the network except through
`ProjectFiles`, which works only inside the project root and refuses sensitive files, such as
`.env` and keys, and files that `.gitignore` excludes ([ADR 0013](docs/adr/0013-project-root.md)).
`ProjectWriter` writes with the same refusals: it edits only UTF-8 text files that are not
read-only, writes each change to a temporary file in the same directory and renames it over the
target, so that a crash leaves the old file or the new one, and creates a file only where no file
has that name. A session without a project root gets no file tools.

## Logging

All output uses `tracing`. `RUST_LOG` selects what is shown. The one exception is the prompt
with which the CLI asks the user to approve a change: it is a question, not a log, and is written
to stderr. A `turn` span carries the session
and turn identifiers, and a `tool_call` span the call identifier and the name of the tool.
