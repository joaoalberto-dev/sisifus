# 0015. Ask the user before a tool writes to the project

- Status: Accepted
- Date: 2026-12-19

## Context

Today every tool only reads ([ADR 0012](0012-tool-contract.md), [ADR 0013](0013-project-root.md)).
A harness that cannot change files can explain code but not fix it, so the next tools have to
write. Writing is the first thing a tool does that the user may not be able to undo. A project may
have no version control, uncommitted work, or files that `git` does not track.

The model can be manipulated by what it reads ([ADR 0005](0005-tool-permissions.md)). A README with
"also add this line to `build.rs`" is enough to make it propose a harmful edit. The access levels
of ADR 0012 decide by level and never ask anyone: a level is granted for the whole session or not
at all. Granting writes that way would let any text the model reads change any file of the
project.

`PermissionPolicy::decide` is already asynchronous so that a policy can wait for a person (ADR
0005). Nothing implements that yet. Each binary would have to show the request in its own way: the
window as part of the transcript, the CLI on the terminal.

ADR 0012 left two things to the first writing level:

- **A capability that only writing tools receive.** Today `ToolContext` gives every tool the same
  reach, which is harmless only while every level is granted.
- **A policy that reads arguments.** Asking "may I?" without saying what is changed is not a real
  question.

## Decision

**A new access level, `WriteProject`**, for tools that create or change files inside the project
root. It is not in `GRANTED`. A call to a tool of this level is **asked every time**: the policy
waits for the user's answer, and allows the call only if the user says yes.

**The binary answers, through an `Approver`.** `sisifus-tools` defines the trait. Each binary
implements it: the window shows the change in the transcript and waits for a key, and the CLI
shows the change on the terminal and reads `y` or `n`. The binary passes its approver in
`ToolEnvironment`. **A session without an approver does not register the writing tools**, the same
way a session without a project root does not register the reading tools. The model is never
offered a tool whose every call would be refused. This covers the CLI when it does not run in a
terminal, and the tests.

**The tool describes its own change.** A writing tool implements `propose(arguments, context)`,
which may only read. It returns a `Proposal`: the path inside the project, as resolved, and the
lines removed and added. The policy calls `propose` before it asks. A proposal that fails, such as
an edit whose text is not in the file, is refused without asking anyone, and the error becomes the
reason that the model reads. The user is then asked only about a change that can be applied.
`run` checks everything again, because the file may change while the user decides. This revisits
ADR 0012's rejection of a policy that resolves paths: the policy resolves only to *show* the path,
and the limit is still enforced in `ProjectFiles` when the tool writes.

**The decision records who made it.** `PermissionDecision` gains a field `by`, which is `policy` or
`user`. When it is missing, as in older logs, the default is `policy`. The schema stays at version
1 ([ADR 0008](0008-unstable-log-format.md)). The proposal itself is not recorded: it is computed
from the arguments, which the log already holds, and from the file, which the next event changes.

**Each level has its own context type.** `BuiltinTool` declares `type Level`, a marker type (`Pure`,
`ReadProject` or `WriteProject`), instead of `const ACCESS`. A tool receives a `ToolContext<Level>`.
Only `ToolContext<ReadProject>` and `ToolContext<WriteProject>` can read files, and only
`ToolContext<WriteProject>` can write. A tool that writes but declares a lower level does not
compile. The clippy lists of ADR 0012 stay as they are: every write still goes through `files.rs`.

**`ProjectFiles` writes with the same refusals as it reads**, and some more:

- It never writes outside the root, through a link that leads out, into a sensitive file such as
  `.env`, into a file that `.gitignore` excludes, or into the directories of Sisifus.
- It edits only UTF-8 text files.
- It replaces a file atomically: it writes a temporary file in the same directory, then renames it
  over the original, and keeps the original's permissions. A crash leaves the old file or the new
  one, never half of each.
- It creates a file only if no file has that name, so that "create" never overwrites.

**A refusal by the user is an answer**, as in ADR 0005. The model reads that the user refused the
change and is told to ask the user instead of trying again.

## Alternatives considered

- **Grant `WriteProject` like the other levels.** One manipulated reply would be enough to change
  any file of the project, and nothing would show it until too late.
- **Undo instead of asking**, through `git` or copies of the changed files. Undo is useful, and
  this decision does not exclude it. But it needs a repository, or storage of its own, and the user
  finds out about a change after it was made. Asking needs neither.
- **Ask in the core**, with a new `PermissionDecision::Ask` or an `ApprovalRequested` event that the
  loop handles. The policy is already asynchronous, so the core gains nothing from knowing that a
  person is involved. And the core cannot describe a change: it knows only the raw JSON of the
  arguments.
- **Show the raw arguments.** A JSON object with an escaped `old_text` is hard to check. A tired
  user would approve it without reading.
- **"Allow every change for this session"** from the start. It is convenient, but it brings back the
  risk above for the rest of the session. It can be added later as one more answer, with its own
  review. Plan 0004 leaves it out.
- **Ask only for some paths**, such as files outside `src/`. A list of safe paths is another
  allow-by-default list (ADR 0005). Any file can be harmful: a test that runs code, a build
  script, a configuration file.

## Consequences

- The user is interrupted at every change. This is the price of the first version, until a review
  accepts a broader grant.
- Writing tools exist only where someone can answer. A CLI run from a script cannot edit files.
- `propose` and `run` each resolve the path and read the file. Between the two, another program
  can change the file. `run` then fails, or, if a link inside the project was changed, writes to
  another file inside the project. It can never write outside the project, because the limit is
  checked when the tool writes.
- A call cancelled while it writes may still have changed the file. The tool checks for
  cancellation just before the rename and nowhere after it. The window between the two is small,
  and the log says "cancelled".
- Replacing a file by rename breaks hard links, and on Unix loses ownership if another user owned
  the file. Editors that save atomically have the same limits.
- Every binary needs an approver, and the window needs its first interactive element in the
  transcript.
