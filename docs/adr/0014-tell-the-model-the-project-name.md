# 0014. Tell the model the name of the project, the system and the date, through instructions

- Status: Accepted
- Date: 2026-12-18

Implemented by plan 0003, deleted when it was done; its last version is
`git show 27d1c2a:docs/plans/0003-instructions.md`. Its step 3 takes the name of the project rather
than the `ProjectRoot`, so that tests can try names no file system allows.

Changes two points of [ADR 0013](0013-project-root.md). The model now sees the last name of the root,
never the rest of its path, where 0013 says "the model never sees the root". And a path may start with
that name, which 0013 would refuse as a missing directory. Everything else in 0013 stands.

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

Other harnesses close it before the first call, with a block of context at the start of the
conversation. Claude Code puts the absolute working directory, the platform, the version of the
system, the date and a snapshot of `git status` in its system prompt, and its tools take absolute
paths. Gemini CLI sends a first user message with the date, the operating system and, when enabled,
the workspace directories and their folder structure; its `read_file` resolves relative paths
against the workspace and refuses paths outside it. Codex sends the workspace roots and the
permissions that apply to them. Zed is the closest to Sisifus: its tools refuse absolute paths, and
every path starts with the name of a root directory of the project, such as `directory1/file.txt`.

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

**The text also gives the operating system and the date**, in UTC, when the session started. Every
harness above sends both. The date is in UTC because a local date needs the time zone database of each
system, which would be a dependency; the text says "UTC" so that the model does not take it for the
local date. They cost a few tokens and prevent common mistakes: commands for another system,
and a model that believes it lives in the year its training ended. The operating system comes from
`sisifus-platform` ([ADR 0007](0007-cross-platform-strategy.md)). The text gives no username, no
absolute path and no folder structure: the model can call `list_directory`.

**A path may start with the name of the project**, as in Zed: `sisifus/README.md` means
`README.md`. A model that has just read the name tends to write it. `ProjectRoot` removes that first
component only when the root holds no entry with that name, so a path that works today keeps its
meaning, and a real `sisifus/` directory inside the project wins. The name alone means the root.
Results keep showing paths without the name, as they do now.

**`sisifus-tools` builds the text**, from the `ProjectRoot`, next to `toolbox()`, because it
describes the world of the tools. Both binaries pass it to `Session::new`. `sisifus-core` only carries
a string, and its loop tests can pass any text.

**The log records the text**, as a field `instructions` of `session_started`, so that a session shows
everything the model was told. Before 1.0 the schema stays at version 1
([ADR 0008](0008-unstable-log-format.md)).

**The absolute path stays private.** Paths in results and errors stay relative, and absolute paths
written by the model stay refused, as 0013 decided.

## Alternatives considered

- **Show the absolute path of the root**, as Claude Code does. It would answer every question about
  location, but sends the name of the user and the layout of their disk to the service of the model in
  every request, and invites the model to write absolute paths, which 0013 refuses for good reasons.
  It can come later, with a decision to accept absolute paths inside the root.
- **Require the name of the project in every path**, as Zed does. Zed needs it because a project
  there can have several roots. Sisifus has one, and requiring the name would break every relative
  path the model writes today.
- **Send the folder structure**, as Gemini CLI can. It grows with the project, and it is sent in
  every request; `list_directory` and `find_files` give the same, when needed.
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
- The date in the text is when the session started, in UTC. A session left open past midnight UTC
  keeps the old date, and near midnight the date may differ from the user's.
- A path that starts with the name of the project is resolved in two ways depending on whether a
  directory of that name exists at the root. Creating one changes what such paths mean; tests must
  cover both cases, on the three systems. The name is compared exactly on every system, so that the
  rule is the same everywhere; only the check for an existing entry follows the case rules of the
  file system.
- Every request is a little longer, by a few dozen tokens.
- The instructions become part of what a provider adapter must send. A future adapter for a service
  without a system role must decide where they go.
- The text is part of behavior: a change to it changes what models do. Keep it in one function, under
  a snapshot test, so that a change shows up in review.
- When this is accepted, add a correction note to 0013 that points here.
