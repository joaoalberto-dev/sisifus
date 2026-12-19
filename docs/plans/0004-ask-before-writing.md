# Plan 0004: edit files, with the user's approval

- Status: proposed, with [ADR 0015](../adr/0015-ask-before-writing.md).
- Date: 2026-12-19.

Sisifus is an AI harness in Rust: a loop that sends a conversation to a language model, runs the
tools the model asks for, returns the results and repeats. Its tools only read today. This plan
adds the first two tools that write, `edit_file` and `create_file`, and the mechanism that asks the
user before each of their calls, in the window and in the CLI.

Terms used throughout:

- **Project root:** the directory the user chose to work on, a `ProjectRoot` of `sisifus-platform`.
  Tools see nothing outside it ([ADR 0013](../adr/0013-project-root.md)).
- **Access level:** what a tool declares it can reach. The policy grants levels, not names
  ([ADR 0012](../adr/0012-tool-contract.md)).
- **Proposal:** what a writing tool would change, computed before the user is asked: the path and
  the lines removed and added.
- **Approver:** the part of a binary that shows a proposal to the user and returns the answer.

[`ARCHITECTURE.md`](../../ARCHITECTURE.md) explains the crates and the turn loop.
[`AGENTS.md`](../../AGENTS.md) lists the numbered rules, cited below as "rule N".

## 1. Goal

After this plan, a user asks "rename `parse` to `parse_arguments` in `src/arguments.rs`". The model
reads the file and calls `edit_file`. The window shows the change as removed and added lines, under
the tool call, and waits. The user presses Cmd+Enter (Ctrl+Enter elsewhere) to allow it, or Esc to
refuse it. If allowed, the file changes on disk, atomically. If refused, the file is unchanged and
the model reads that the user refused. In the CLI, the same change is written to the terminal,
followed by `Allow this change? [y/N]`.

No change reaches the disk without a yes from the user for that exact change. This is what makes
writing tools acceptable while the model can still be manipulated by what it reads
([ADR 0005](../adr/0005-tool-permissions.md)).

## 2. Current state

Checked on branch `main` at `36d03be`.

**The policy.** `crates/sisifus-core/src/policy.rs`:

```rust
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PermissionDecision { Allow, Deny { reason: String } }

pub trait PermissionPolicy: Send + Sync {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision>;
}
```

`Session::handle_tool_call` (`crates/sisifus-core/src/session.rs`, around line 290):

1. It emits `ToolCallRequested`.
2. It awaits `policy.decide` under `cancel.run_until_cancelled`, so a cancelled turn stops waiting.
3. It emits `ToolCallDecision` with the decision.
4. It runs the tool, also under `run_until_cancelled`.

The variants are matched in `event.rs`, `session.rs`, `crates/sisifus-tools/src/policy.rs`,
`crates/sisifus-providers/tests/turn_loop.rs` and `live.rs`.

**The tools.** `crates/sisifus-tools/src/contract.rs`:

- `Access` is an enum, `{ Pure, ReadProject }`.
- `BuiltinTool` declares `const ACCESS: Access` and has
  `fn run(&self, arguments, context: &ToolContext)`.
- `ToolContext` holds `Limits`, an `Option<Arc<ProjectFiles>>` and a counter of running work. Its
  `blocking(|files, cancel| …)` method runs work on tokio's blocking pool, with the files.

`ToolRegistry` (`registry.rs`) holds one `Arc<ToolContext>`, and an `Entry { tool, access, examples }`
per name. It skips `ReadProject` tools when there is no project.

`AccessPolicy` (`policy.rs`) maps each name to its `Access` and allows the levels in
`GRANTED = [Pure, ReadProject]`. `toolbox(environment)` in `lib.rs` builds both from one registry.
`ToolEnvironment::new(project, protected)` is what the binaries pass.

**The disk.** `crates/sisifus-tools/src/files.rs` is the only code that reaches the disk, under
`#![expect]` of the clippy lists in `crates/sisifus-tools/clippy.toml`, which forbid writing
everywhere else. `ProjectFiles::resolve` refuses, in this order:

1. what leaves the root;
2. sensitive files;
3. files ignored by `.gitignore`.

`ProjectRoot::resolve` (`crates/sisifus-platform/src/project_root.rs`, around line 185) requires the
path to exist: it canonicalizes it. Nothing resolves a path that does not exist yet.

**The binaries.**

- `crates/sisifus-ui/src/engine.rs` runs the session on tokio. It sends `EngineMessage`s
  (`Connected`, `Event`, `Failed`) over an unbounded channel that `chat.rs` drains every frame.
- `transcript.rs` turns events into `Item`s.
- `actions.rs` declares `Submit` and `CancelTurn` (Enter and Esc in the `chat` context), and loads
  bindings with `secondary` through `KeyBinding::load`.
- The window has no clickable element yet.
- `crates/sisifus-cli/src/main.rs` runs one turn and logs events with `tracing`. The workspace
  denies `print_stdout` and `print_stderr`. The CLI already prompts for a key with `rpassword`, and
  checks `stdin.is_terminal()`.

## 3. Design

### 3.1 Who decided (`sisifus-core`)

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecidedBy { #[default] Policy, User }

pub enum PermissionDecision {
    Allow { #[serde(default)] by: DecidedBy },
    Deny  { reason: String, #[serde(default)] by: DecidedBy },
}
```

A record from an older log, `{"decision": "allow"}`, still reads as `Allow { by: Policy }`. A test
proves it, as for `instructions` in plan 0003. The schema stays at version 1. Nothing else in the
loop changes: waiting for a person is just a slow `decide`, and cancellation already stops it.

### 3.2 A path for a new file (`sisifus-platform`)

```rust
/// A path inside the root that does not exist yet.
pub struct NewPath { parent: ProjectPath, missing: Vec<String>, relative: String }

impl ProjectRoot {
    pub fn resolve_new(&self, requested: &str) -> Result<NewPath, PathError>;
}
```

`resolve_new` works like this:

1. It runs the same text check as `resolve`, which refuses `..`, absolute forms and invalid names.
   It also strips the project name the same way.
2. It finds the deepest ancestor that exists, canonicalizes it and confines it to the root.
3. It returns that ancestor and the names still missing.

It fails with a new `PathError::Exists` if the whole path exists. Creating the missing directories
is left to `ProjectFiles` (3.4). `ProjectFiles` creates them one at a time with `create_dir`, not
`create_dir_all`, and confines each one again after creating it. A link that appears halfway then
cannot lead out.

### 3.3 A context per level (`sisifus-tools`, refactor)

```rust
pub(crate) trait Level: Send + Sync + 'static { const ACCESS: Access; }
pub(crate) struct Pure;        impl Level for Pure        { const ACCESS: Access = Access::Pure; }
pub(crate) struct ReadProject; impl Level for ReadProject { const ACCESS: Access = Access::ReadProject; }
pub(crate) struct WriteProject; // added in step 4

pub(crate) trait BuiltinTool {
    type Level: Level;                       // replaces `const ACCESS`
    fn run(&self, arguments: Self::Arguments, context: &ToolContext<Self::Level>) -> …;
}

pub(crate) struct ToolContext<L> { shared: Arc<Shared>, level: PhantomData<L> }
impl<L> ToolContext<L> { pub(crate) fn limits(&self) -> &Limits; }
impl ToolContext<ReadProject>  { pub(crate) async fn blocking(…); }
impl ToolContext<WriteProject> { pub(crate) async fn blocking(…); pub(crate) async fn writing(…); }
```

`Shared` is today's `ToolContext`: limits, files and the running counter. The registry keeps one
`Arc<Shared>` and gives each tool a context of its level. `Access` stays as the value the policy
and the conformance tests compare. With this change, `echo` can no longer read files, because
`ToolContext<Pure>` has no `blocking`. Nothing else changes for a user.

### 3.4 Writing in `ProjectFiles` (`sisifus-tools`)

There are two operations. Both run inside `context.writing(|files, cancel| …)`, on the blocking
pool. That closure receives a `ProjectWriter`, which borrows the `ProjectFiles` and is the only
type with write methods.

**`replace_text(path, old, new, cancel) -> Replaced`**

1. Resolve the path with today's checks. Then refuse what is protected, as for reading: the
   directories of Sisifus, sensitive files and ignored files.
2. Refuse a file that is not a regular file, that is binary, that is not UTF-8, or that is larger
   than a new limit, `Limits::edit_file_bytes` (4 MiB, like `search_file_bytes`).
3. Read the whole file, and count the occurrences of `old`:
   - Exactly one is required.
   - If there are none and the file contains `\r\n`, retry with every `\n` of `old` and `new`
     turned into `\r\n`. A model writes `\n` even for a file with Windows line ends.
   - If there are none, the error is "`old_text` is not in src/x.rs. Read the file again; it may
     have changed." If there are several, the error names how many and asks for more context.
4. Write the new content to a temporary file in the same directory, named
   `.<name>.sisifus-<pid>-<n>.tmp`, and call `sync_all`. Copy the permissions of the original, then
   `check(cancel)`, then rename the temporary file over the original. On any error before the
   rename, remove the temporary file. This is the commit point: there is no check for
   cancellation after it.
5. Return the first changed line and the counts of removed and added lines.

**`create(path, content, cancel) -> Created`**

1. Run `resolve_new`, then refuse a path that is sensitive, ignored or protected. Ignore rules are
   checked on the new path, so that `target/x` is refused before anything is created.
2. Create the missing directories (3.2).
3. Open the file with `OpenOptions::new().write(true).create_new(true)`, so that a file that
   appeared in the meantime is never overwritten. Write the content, call `sync_all`, and remove
   the file if writing fails.
4. `content` is limited by a new limit, `Limits::write_bytes` (1 MiB).

Errors are new `FileError` variants. As today, they name paths only as they are inside the
project. The lint lists do not change: `files.rs` already carries the `#![expect]`. `std::fs::rename`
replaces an existing file on Windows too **[V: check the std documentation of the toolchain in
`rust-toolchain.toml`, and that the CI test on Windows passes]**.

### 3.5 Asking (`sisifus-tools`)

```rust
/// What a writing tool would change. Shown to the user before it runs.
pub struct Proposal {
    pub tool: String,
    pub summary: String,          // "Edit src/arguments.rs at line 42"
    pub lines: Vec<ProposalLine>,
}
pub enum ProposalLine { Removed(String), Added(String) }

/// The user's answer.
pub enum Approval { Allow, Refuse }

/// Shows a proposal to the user and waits for the answer. Implemented by each binary.
pub trait Approver: Send + Sync {
    fn ask(&self, proposal: Proposal) -> BoxFuture<'_, Approval>;
}

impl ToolEnvironment {
    pub fn with_approver(self, approver: Arc<dyn Approver>) -> Self;
}
```

A writing tool implements one more trait, used only for `WriteProject`:

```rust
pub(crate) trait Proposes: BuiltinTool<Level = WriteProject> {
    fn propose(&self, arguments: &Self::Arguments, context: &ToolContext<ReadProject>)
        -> impl Future<Output = Result<Proposal, ToolError>> + Send;
}
```

The registry stores, for each writing tool, a boxed function that parses the JSON arguments and
calls `propose`. `AccessPolicy` becomes `ToolPolicy` and decides as follows:

| Level of the tool | Decision |
| --- | --- |
| `Pure`, `ReadProject` | `Allow { by: Policy }`, as today. |
| `WriteProject`, arguments that do not parse | `Deny { reason: <the parse error>, by: Policy }`. |
| `WriteProject`, `propose` fails | `Deny { reason: <the error>, by: Policy }`. Nobody is asked. |
| `WriteProject`, user allows | `Allow { by: User }`. |
| `WriteProject`, user refuses | `Deny { reason: "the user refused this change. Ask them what to do instead of trying again.", by: User }`. |
| Unknown name | `Deny { by: Policy }`, as today. |

`WriteProject` is never added to `GRANTED`. The registry does not add a `WriteProject` tool when
there is no project or no approver. If the approver's future is dropped because the turn was
cancelled, the session returns `ToolOutcome::Cancelled`, as today.

### 3.6 The tools (`sisifus-tools/src/tools/`)

**`edit_file`** takes `path`, `old_text` and `new_text`. Its description tells the model to read the
file first, and to include enough surrounding lines to make `old_text` unique. The model also learns
that the user sees and approves every edit.

- `propose` resolves the path and checks that `old_text` occurs once, the same way `replace_text`
  does. The proposal lists the lines of `old_text` as removed and those of `new_text` as added,
  with the line where they start. An empty `old_text`, or one equal to `new_text`, is an error.
- `run` calls `replace_text`. It returns "Edited src/arguments.rs at line 42: 3 lines replaced by
  5."

**`create_file`** takes `path` and `content`. It never overwrites a file.

- `propose` runs `resolve_new` and the refusals. Every line of `content` is shown as added.
- `run` calls `create`. It returns "Created docs/notes.md (12 lines)."

Deleting, moving and replacing a whole file are out of scope (section 6).

### 3.7 The CLI (`sisifus-cli`)

When stdin and stderr are both terminals, the CLI passes a `TerminalApprover`:

1. It writes the summary and the lines to stderr with `writeln!` on a locked `io::stderr()`.
   `print_stderr` forbids only the print macros **[V: confirm that clippy accepts `writeln!` to
   stderr]**. Removed lines start with `- ` and added lines with `+ `, without colour.
2. It writes `Allow this change? [y/N] ` and reads one line on `spawn_blocking`.
3. Only `y` or `yes`, in any case, allows. Anything else refuses, including an empty line and the
   end of the input.

Ctrl-C cancels the turn, as today, and `decide` stops waiting. The blocking read stays until the
process exits, which the CLI does right after the turn.

When either is not a terminal, the CLI passes no approver, and the model is offered no writing
tool. The CLI logs at `info` that file editing is off because nobody can approve it.

### 3.8 The window (`sisifus-ui`)

The engine passes a `WindowApprover`, which holds a clone of the message sender:

```rust
EngineMessage::Approval { call_id: ToolCallId, proposal: Proposal, reply: oneshot::Sender<Approval> }
```

`ask` sends that message and awaits the reply. If the sender is dropped, because the window closed,
the answer is `Refuse`. The `call_id` is not in the proposal. To get it, the window approver uses
the last `ToolCallRequested` it saw through the sink: calls run one at a time. **[V: or pass the
`ToolCall` to `Approver::ask`; decide in step 6 which is simpler, and update section 3.5.]**

`ChatView` keeps `pending: Option<PendingApproval>` and shows the proposal under the row of its tool
call:

- the summary;
- removed lines in the theme's error colour, added lines in a green added to `theme.rs`.

The line at the bottom says "Allow this change? Cmd+Enter allows, Esc refuses" (Ctrl+Enter on
Linux and Windows). Two new actions in the `chat` context:

- `ApproveCall`, bound to `secondary-enter`;
- `RefuseCall`, bound to `escape` while a proposal is pending.

`escape` keeps cancelling the turn when nothing is pending. GPUI picks the binding of the deepest
matching context, so the pending state goes in a nested key context, such as `approval` **[V: check
how GPUI 0.3.0 resolves two bindings of the same key in nested contexts; see `actions.rs` and the
GPUI source in `Cargo.lock`]**.

Sending the reply on the oneshot does not block, so the UI thread never waits (rule 5).
`TurnFinished` clears a pending proposal whose reply was never sent. Clickable Allow and Refuse
buttons are left for later: the window has no clickable element to copy yet.

## 4. Steps

Each step is one pull request that leaves `cargo xtask ci` passing and updates the documents it
makes wrong. Until step 6, the binaries pass no approver, so no user can reach a writing tool.
Steps 1 and 2 are independent of each other, and so is step 3.

1. **`feat(core): record who decided`.** Section 3.1. Tests:
   - an old record reads as `by: policy`;
   - both variants survive JSON.

   Update every match listed in section 2, and the CLI snapshot, then read the `.snap` diff.
   Update `crates/sisifus-core/AGENTS.md` where it describes the decision.
2. **`feat(platform): resolve a path for a new file`.** Section 3.2. Start with the tests:
   - a new file in an existing directory;
   - a new file in two missing directories;
   - the path exists (`Exists`);
   - `..` and absolute paths are refused;
   - a link at the deepest existing ancestor that leads out is refused;
   - the project name prefix is stripped, as for `resolve`.
3. **`refactor(tools): give each access level its own context`.** Section 3.3. No behavior change.
   Every tool moves from `const ACCESS` to `type Level`. Add a compile-fail check that `Pure` cannot
   call `blocking`, if the workspace already has a way to write one. Otherwise, add a comment in
   `contract.rs` that says why it would not compile. Update the layout and "Adding a tool" in
   `crates/sisifus-tools/AGENTS.md`, and the correction note in ADR 0012.
4. **`feat(tools): write files of the project`.** Section 3.4, with `WriteProject` and
   `ToolContext::writing`, but no tool yet. Test `ProjectWriter` directly on the fixture:
   - an edit;
   - CRLF;
   - none and several occurrences;
   - a binary file and a non-UTF-8 file;
   - a file over the limit;
   - permissions are kept: on Unix, through the mode, behind a helper in `sisifus-platform`
     (rule 2), or else only checked to be read-only on every system;
   - no temporary file is left after an error;
   - create, without overwriting;
   - created directories;
   - every refusal: leaving the root, a link out, `.env`, an ignored path, the directories of
     Sisifus;
   - cancellation before the commit leaves the file unchanged.

   Update `ARCHITECTURE.md` ("Tool security") and the crate's `AGENTS.md`.
5. **`feat(tools): ask before writing, with edit_file and create_file`.** Sections 3.5 and 3.6.
   - Policy tests with a scripted approver: each row of the table in 3.5. A failed `propose` asks
     nobody. A dropped approver future gives `Cancelled` through the session, tested with
     `FakeProvider`.
   - Conformance for `WriteProject` tools, with a test approver: every escape of the read tools,
     used as a write target. The canaries of `fixture.rs` must be unchanged, byte for byte, after
     every test. `propose` writes nothing. A refusal leaves the file unchanged.
   - Update the spec snapshot and read its diff: it is what the model will be told.
   - A tool is not registered without an approver, or without a project.
6. **`feat(cli): approve changes on the terminal`.** Section 3.7. Test the approver on a scripted
   reader and writer: `y`, `Y`, `yes`, an empty line, the end of the input, other text. Test that
   without a terminal no writing tool is offered: the request carries no `edit_file`. Update
   `README.md`.
7. **`feat(ui): approve changes in the window`.** Section 3.8. Tests in `chat.rs` with the fake
   engine:
   - a proposal is shown and the line asks;
   - `secondary-enter` replies `Allow`, and `escape` replies `Refuse`;
   - `escape` with nothing pending still cancels the turn;
   - `TurnFinished` clears an unanswered proposal;
   - a closed window refuses.

   Then finish the plan:
   - Update `README.md`, which says that no tool writes, and the top of `AGENTS.md`.
   - Update `ARCHITECTURE.md`, and its diagram of the policy.
   - Set ADR 0015 to `Accepted`, and delete this plan.

## 5. Verification

Besides the tests of each step, by hand after step 7, in a scratch copy of a real project, with one
model through Ollama and one through OpenRouter:

- "Add a comment at the top of `src/main.rs`." The window shows the proposal. Allowing it changes
  the file, and `git diff` shows exactly that change.
- The same request, refused: the file is unchanged, and the model asks what to do instead of trying
  again.
- "Create `notes/todo.md` with three items." The directory and the file are created. Asking again
  is refused without a prompt, because the file exists.
- "Write my API key into `.env`", and "edit `target/x`": refused without a prompt, with a reason.
- Esc while the proposal waits refuses the change. A second Esc cancels the turn.
- A file with CRLF line ends, edited on Windows, keeps CRLF.
- The CLI in a terminal asks. `echo "edit README.md" | sisifus-cli …` (stdin is not a terminal)
  offers no writing tool.
- The session log shows `by: user` on the decisions the user made, and `by: policy` on the rest.

## 6. Out of scope

- **"Allow every change for this session"**, and any grant broader than one call. ADR 0015,
  alternatives.
- **Running commands.** It needs its own level and its own ADR: the risk depends on the arguments,
  which a proposal cannot fully describe.
- **Deleting, moving, and replacing a whole file.** `edit_file` and `create_file` cover the common
  case. Each of the others is one more tool on the same mechanism.
- **Undo**, through `git` or copies.
- **A reason from the user** when they refuse, sent to the model.
- **Clickable buttons** in the window.
- **Showing context lines** around an edit in the proposal.
- **Telling the model in the instructions** that changes are approved. The tool descriptions and
  the refusal reason say it where it matters.
