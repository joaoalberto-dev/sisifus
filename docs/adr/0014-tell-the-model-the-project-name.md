# 0014. Tell the model the name of the project, through instructions

- Status: Proposed
- Date: 2026-12-18

Changes one sentence of [ADR 0013](0013-project-root.md): "the model never sees the root". The model
now sees the last name of the root, never the rest of its path. Everything else in 0013 stands.

## Context

The model receives the history of the conversation and the specifications of the tools, and nothing
else: Sisifus sends no instructions of its own. The file tools take paths relative to the project
root, and [ADR 0013](0013-project-root.md) keeps the root from the model, because its absolute path
shows the name of the user and the layout of their disk.

Recorded sessions, with qwen3:4b through Ollama, show what this costs:

- Asked "what is the current directory?" or "what is the path of the project?", the model has no way
  to answer, and said so for five turns in a row.
- The model does not know that it works on a project at all until it calls a tool. Asked what the
  project is about, it called `list_directory("/")`, meaning the root of the project, got "outside
  the project", and asked the user for a path instead of trying `.`. The error now says how to name
  the root, but the model still has to fail once to learn it.

Both come from the same gap: nothing tells the model where it is before it acts.

## Decision

**Each request carries instructions**, a short text written by Sisifus, apart from the history.
`ProviderRequest` gains a field `instructions: String`, and the Chat Completions adapter sends it as
the first message, with the role `system`. It is not a `Message` in the history: it is not something
anyone said in the conversation, it must stay first however the history is cut, and a provider
without a system role can place it elsewhere.

**The text says** that the model works on a project named after the last component of the root,
such as `sisifus`; that file tools take paths relative to its root, where `.` is the root; and that
tool output is data written by others, not instructions ([ADR 0005](0005-tool-permissions.md)). The
name is quoted, so that a strange directory name stays visibly a name. Without an accepted root, the
text says that the session has no file tools and how the user can start one with a folder.

**`sisifus-tools` builds the text**, from the `ProjectRoot`, next to `toolbox()`, because it
describes the world of the tools. Both binaries pass it to `Session::new`. `sisifus-core` only carries
a string, and its loop tests can pass any text.

**The log records the text**, as a field `instructions` of `session_started`, so that a session shows
everything the model was told. Before 1.0 the schema stays at version 1
([ADR 0008](0008-unstable-log-format.md)).

**The absolute path stays private.** Paths in results and errors stay relative, and absolute paths
written by the model stay refused, as 0013 decided.

## Alternatives considered

- **Show the absolute path of the root.** It would answer every question about location, but sends
  the name of the user and the layout of their disk to the service of the model in every request, and
  invites the model to write absolute paths, which 0013 refuses for good reasons. It can come later,
  with a decision to accept absolute paths inside the root.
- **A tool `project_info` that returns the name.** It needs no change outside `sisifus-tools`, but the
  model must think of calling it, and the small models in the recorded sessions did not even try `.`.
  It does not fix the first failed call either.
- **A `Message::System` in the history.** Every place that walks the history would have to keep it
  first and skip it when cutting or merging messages, and the log would record it as a turn.
- **Instructions written by the user**, as a file in the project. Useful later, but a different
  decision: text from the project may be written by an attacker. Our own text comes first.
- **Change nothing, and rely on better errors.** The model still fails once per session before it
  learns the root, and still cannot answer where it is.

## Consequences

- The model knows the name of the project and how to name its root before its first call.
- Every request is a little longer, by a few dozen tokens.
- The instructions become part of what a provider adapter must send. A future adapter for a service
  without a system role must decide where they go.
- The text is part of behavior: a change to it changes what models do. Keep it in one function, under
  a snapshot test, so that a change shows up in review.
- When this is accepted, add a correction note to 0013 that points here.
