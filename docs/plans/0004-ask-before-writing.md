# Plan 0004: edit files, with the user's approval

- Status: proposed, with [ADR 0015](../adr/0015-ask-before-writing.md).
- Date: 2026-12-19.

Sisifus is an AI harness in Rust: a loop that sends a conversation to a language model, runs the
tools the model asks for, returns the results and repeats. Its tools only read today. This plan
adds the first two tools that write, `edit_file` and `create_file`, and the mechanism that asks the
user before each call to them, in the window and in the CLI.

Terms used throughout:

- **Project root:** the directory the user chose to work on, a `ProjectRoot` of `sisifus-platform`.
  Tools see nothing outside it ([ADR 0013](../adr/0013-project-root.md)).
- **Access level:** what a tool declares it can reach. The policy grants levels, not names
  ([ADR 0012](../adr/0012-tool-contract.md)).
- **Protected directories:** the directories where Sisifus keeps its own data, passed by each
  binary to `ToolEnvironment::new`. Tools may neither read nor write inside them.
- **Sensitive files:** files that may hold keys, such as `.env`, or that belong to version
  control, such as `.git`, recognized by name in `files.rs`.
- **Proposal:** what a writing tool would change, computed before the user is asked: the path
  inside the project, a one-line summary, and the lines removed and added.
- **Approver:** the part of a binary that shows a proposal to the user and returns the answer.
- **[V: …]:** a fact to verify in the step named, with what to do if it turns out false.

[`ARCHITECTURE.md`](../../ARCHITECTURE.md) explains the crates and the turn loop.
[`AGENTS.md`](../../AGENTS.md) lists the numbered rules. The ones cited here are rule 2 (code that
depends on the operating system stays in `sisifus-platform`), rule 5 (never block the UI thread)
and rule 8 (`pub` items are documented).

## 1. Goal

After this plan, a user asks "rename `parse` to `parse_arguments` in `src/arguments.rs`". The model
reads the file and calls `edit_file`. The window shows the lines that change, as removed and added
lines, under the tool call, and waits. The user presses Cmd+Enter (Ctrl+Enter on Linux and
Windows) to allow the change, or Esc to refuse it. If allowed, the file changes on disk,
atomically. If refused, the file is unchanged and the model reads that the user refused. In the
CLI, the same change is written to the terminal, followed by `Allow this change? [y/N]`.

No tool writes until the user has allowed the change it proposed, and every write stays inside the
project root. The change that runs is computed again from the file as it is then, with the same
code that built the proposal. If another program changes the file while the user decides, the
edit can fail, or land on text that moved (section 3.9). This is what makes writing tools
acceptable while the model can still be manipulated by what it reads
([ADR 0005](../adr/0005-tool-permissions.md)).

The alternatives to asking at every call, such as granting writes for a session or asking in the
core, are in ADR 0015, "Alternatives considered".

## 2. Current state

Checked on branch `main` at `337ef3f`.

**The policy.** `crates/sisifus-core/src/policy.rs`:

```rust
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PermissionDecision { Allow, Deny { reason: String } }

pub trait PermissionPolicy: Send + Sync {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision>;
}
```

`Session::handle_tool_call`, in `crates/sisifus-core/src/session.rs`, handles one call at a time:

1. It emits `ToolCallRequested`.
2. It awaits `policy.decide` under `cancel.run_until_cancelled`, so a cancelled turn stops waiting.
3. It emits `ToolCallDecision` with the decision.
4. It runs the tool, also under `run_until_cancelled`, and a cancelled call ends as
   `ToolOutcome::Cancelled`.

The variants of `PermissionDecision` are matched in these files, which must change when
section 3.1 adds a field:

- `crates/sisifus-core/src/event.rs`;
- `crates/sisifus-core/src/session.rs`;
- `crates/sisifus-tools/src/policy.rs`;
- `crates/sisifus-providers/tests/turn_loop.rs`;
- `crates/sisifus-providers/tests/live.rs`.

**The tools.** `crates/sisifus-tools/src/contract.rs`:

- `Access` is an enum, `{ Pure, ReadProject }`.
- `BuiltinTool` declares `const ACCESS: Access` and has
  `fn run(&self, arguments, context: &ToolContext)`.
- `ToolContext` holds `Limits`, an `Option<Arc<ProjectFiles>>` and a counter of running work. Its
  `blocking(|files, cancel| …)` method runs work on tokio's blocking pool, with the files.

`ToolRegistry` (`crates/sisifus-tools/src/registry.rs`) holds one `Arc<ToolContext>`, and an
`Entry { tool, access, examples }` per name. It skips `ReadProject` tools when there is no project.

`AccessPolicy` (`crates/sisifus-tools/src/policy.rs`) maps each name to its `Access` and allows the
levels in `GRANTED = [Pure, ReadProject]`. `toolbox(environment)` in
`crates/sisifus-tools/src/lib.rs` builds both from one registry. The binaries pass
`ToolEnvironment::new(project, protected)`. A `ToolEnvironment` also holds whether to read the
user's global ignore file, and the limits.

**The conformance tests.** `crates/sisifus-tools/src/conformance.rs` runs over every registered
tool: names, schemas, examples, invalid arguments, output size and cancellation. For tools of
level `ReadProject`, it also tries escapes: `..`, absolute paths, links out of the project, `.env`
and ignored files. `crates/sisifus-tools/src/fixture.rs` builds the project these tests use. Its
canaries are strings placed in files that no tool may return. `Fixture::environment` builds the
`ToolEnvironment` of the tests.

**The disk.** `crates/sisifus-tools/src/files.rs` is the only code of `sisifus-tools` that reaches
the disk. It carries an `#![expect]` of the lints that `crates/sisifus-tools/clippy.toml`
configures, which forbid the file system, processes and the network in every other file of the
crate. `ProjectFiles::resolve` refuses, in this order:

1. paths that leave the root;
2. paths under a protected directory, and sensitive files (`check_sensitive`);
3. files ignored by `.gitignore`, `.ignore`, `.git/info/exclude` or the global ignore file
   (`is_visible`).

`is_visible` walks the disk from the root with the `ignore` crate, and reports whether the walk
reaches the path. A path that does not exist is never reached. `ProjectFiles::new` canonicalizes
each protected directory only if it exists.

`sisifus-platform` exports two functions that act on the system and that the lint lists of
`sisifus-tools` do not name: `write_private`, which writes a file atomically through
`tempfile::NamedTempFile`, and `shell_command`, which builds a process. A tool could call either
without clippy noticing.

`ProjectRoot::resolve` (`crates/sisifus-platform/src/project_root.rs`) requires the path to exist:
it canonicalizes it. It also removes a leading `<name of the root>/`, because models often write
paths that start with the project's name. Nothing resolves a path that does not exist yet, but the
private `canonical_or_given` canonicalizes the deepest existing ancestor of a path and appends the
rest.

**The binaries.**

- `crates/sisifus-ui/src/engine.rs` runs the session on tokio. It builds the toolbox, then the
  session's sink, and sends `EngineMessage`s (`Connected`, `Event`, `Failed`) over an unbounded
  channel that `chat.rs` drains every frame.
- `transcript.rs` turns events into `Item`s.
- `actions.rs` declares `Submit` and `CancelTurn` in the `chat` namespace, bound to Enter and Esc
  in the `"Chat"` key context (`CHAT_CONTEXT`). Focus is on the `TextInput` inside it. Bindings
  load through `KeyBinding::load`, which understands `secondary-` (Cmd on macOS, Ctrl elsewhere).
- The window has no clickable element yet.
- `crates/sisifus-cli/src/main.rs` runs one turn under `#[tokio::main]`. It logs every event with
  `tracing`, and writes events to the terminal escaped: the test
  `tool_output_reaches_the_terminal_escaped` checks that no escape sequence reaches it. The
  workspace denies `print_stdout` and `print_stderr`. The CLI already prompts for a key with
  `rpassword` and checks `stdin.is_terminal()`.

## 3. Design

### 3.1 Who decided (`sisifus-core`)

```rust
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecidedBy { #[default] Policy, User }

#[serde(tag = "decision", rename_all = "snake_case")]   // unchanged
pub enum PermissionDecision {
    Allow { #[serde(default)] by: DecidedBy },
    Deny  { reason: String, #[serde(default)] by: DecidedBy },
}
```

A record from an older log, `{"decision": "allow"}`, still reads as `Allow { by: Policy }`. A new
test checks it, as commit `0a6f1f6` did for `instructions`. The session log stays at schema
version 1 ([ADR 0008](../adr/0008-unstable-log-format.md)). Nothing else in the loop changes:
waiting for a person is a slow `decide`, and cancellation already stops it.

### 3.2 A path for a new file (`sisifus-platform`)

```rust
/// A path inside the root that does not exist yet.
pub struct NewPath { parent: ProjectPath, missing: Vec<String>, relative: String }

impl NewPath {
    pub fn parent(&self) -> &ProjectPath;   // the deepest ancestor that exists
    pub fn missing(&self) -> &[String];     // the names after it, the last one is the file
    pub fn relative(&self) -> &str;         // the whole path, as inside the project
}

impl ProjectRoot {
    pub fn resolve_new(&self, requested: &str) -> Result<NewPath, PathError>;
}

/// The canonical form of `path`, or of its deepest existing ancestor followed by the rest.
pub fn canonical_or_given(path: &Path) -> PathBuf;   // made public, unchanged
```

`resolve_new` works like this:

1. It runs the same text check as `resolve`, which refuses `..`, absolute forms and invalid names,
   and removes the project's name the same way.
2. It finds the deepest ancestor that exists, canonicalizes it and confines it to the root. That
   ancestor must be a directory.
3. It returns that ancestor and the names still missing.

It fails with a new `PathError::Exists` if the whole path exists.

`ProjectFiles` creates the missing directories (3.4), one at a time with `create_dir`, not
`create_dir_all`, and confines each one again after creating it. A symbolic link created by
another program between two of these steps then cannot lead out of the root.

A simpler rule, that the parent directory must already exist, was rejected. Other harnesses create
missing directories, so models expect it, and Sisifus has no tool to create a directory: a model
asked for `notes/todo.md` would be refused and could not recover. Other harnesses rely on a sandbox
of the system to stay inside the project, and Sisifus has none, which is why each directory is
confined as it is created. If writing the file fails, the directories already created stay. They
are empty and inside the project, and this is an accepted limit.

`ProjectFiles::new` uses `canonical_or_given` for the protected directories, so that a protected
directory that does not exist yet still compares equal to the canonical paths it must refuse. On
macOS, temporary directories are under `/var`, a link to `/private/var`, so this matters in tests.

The message of `PathError::Outside` says "Tools can only read inside it". It becomes "Tools work
only inside it".

### 3.3 A context per level (`sisifus-tools`)

```rust
pub(crate) trait Level: Send + Sync + 'static { const ACCESS: Access; }
pub(crate) struct Pure;        impl Level for Pure        { const ACCESS: Access = Access::Pure; }
pub(crate) struct ReadProject; impl Level for ReadProject { const ACCESS: Access = Access::ReadProject; }

pub(crate) trait BuiltinTool {
    type Level: Level;                       // replaces `const ACCESS`
    fn run(&self, arguments: Self::Arguments, context: &ToolContext<Self::Level>) -> …;
}

pub(crate) struct ToolContext<L> { shared: Arc<Shared>, level: PhantomData<L> }
impl<L> ToolContext<L> { pub(crate) fn limits(&self) -> &Limits; }
impl ToolContext<ReadProject> { pub(crate) async fn blocking(…); }
```

`Shared` is today's `ToolContext`: limits, files and the running counter. It keeps `running()`, so
the tests that wait for work to end keep working. The registry keeps one `Arc<Shared>` and gives
each tool a context of its level. `Access` stays as the value the policy and the conformance tests
compare. With this change, `echo` loses `blocking`, which it never called: nothing changes for a
user or for the model.

Section 3.4 adds the third level: `Access::WriteProject`, `struct WriteProject` with its
`impl Level`, and `ToolContext<WriteProject>`, which has `blocking` and `writing`.

The workspace has no way to test that code does not compile. A `compile_fail` doctest cannot
reach `pub(crate)` items, so it would fail for the wrong reason and always pass. Adding `trybuild`
would need an ADR. The guarantee that "a tool that writes but declares a lower level does not
compile" (ADR 0015) therefore rests on the types and on review, and a comment in `contract.rs`
says so.

### 3.4 Writing in `ProjectFiles` (`sisifus-tools`)

**The level.** `Access` gains `WriteProject`. `ToolContext<WriteProject>::writing(|writer, cancel|
…)` runs on the blocking pool, like `blocking`, and counts as running work. Its closure receives a
`ProjectWriter`, which borrows the `ProjectFiles` and is the only type with write methods.

**The temporary file.** Both operations write through `tempfile::NamedTempFile` (tempfile 3.27.0),
created in the directory of the target. It gets a random name, it is removed if it is dropped
before it is persisted, and `persist` replaces the target on Windows too (`MoveFileExW` with
`MOVEFILE_REPLACE_EXISTING`). `persist_noclobber` never replaces an existing file. `tempfile`
moves from the dev-dependencies of `sisifus-tools` to its dependencies. It is already a dependency
of the workspace, used by `sisifus-platform`, so no new code enters the build.

**The lint lists change.** `crates/sisifus-tools/clippy.toml` adds `tempfile::NamedTempFile` and
`tempfile::tempfile` to the forbidden types and functions, so that only `files.rs`, under its
`#![expect]`, can use them. Step 1 also adds the two functions of `sisifus-platform` described in
section 2.

**One function finds the edit.** `find_edit(content, old, new) -> Result<Edit, EditError>` is a
pure function, used both by `propose` (3.5) and by `replace_text`, so that the two cannot disagree:

- Exactly one occurrence of `old` is required, counting matches that overlap: `aa` occurs twice in
  `aaa`.
- If there is none and the file contains `\r\n`, it retries with every `\n` of `old` and `new`
  turned into `\r\n`. Models often write `\n` even for a file with Windows line endings.
- If there is still none, the error tells the model that `old_text` is not in the file, and to
  read the file again. If there are several, the error says how many and asks for more
  surrounding text.
- `Edit` holds the new content, the first and last lines touched, before and after, and whether
  the file uses `\r\n`.

**`replace_text(path, old, new, cancel) -> Replaced`**

1. Resolve the path with `resolve`, which refuses what leaves the root, protected directories,
   sensitive files and ignored files.
2. Refuse a file that:
   - is not a regular file;
   - is binary or not UTF-8;
   - is larger than `Limits::edit_file_bytes` (4 MiB, like `search_file_bytes`);
   - is read-only (`Permissions::readonly`). On Unix a rename would replace it anyway, and on
     Windows it would fail, so one rule keeps both systems the same.
3. Read the whole file and call `find_edit`. Refuse a result larger than `edit_file_bytes`.
4. Write the new content to a `NamedTempFile` in the same directory and give it the permissions of
   the original (`set_permissions`, which carries the mode on Unix and the read-only flag on
   Windows), then `sync_all`.
5. Resolve the parent directory again and check that it is the one resolved in step 1. Then
   `check(cancel)`, the check for cancellation that the read tools already use, and `persist`
   over the original. This is the commit point: there is no check for cancellation after it.
6. Return the first changed line and the numbers of removed and added lines.

**`create(path, content, cancel) -> Created`**

1. Refuse `content` larger than `Limits::proposal_bytes` (3.5): every line of it is shown to the
   user.
2. Run `resolve_new`, then refuse a path under a protected directory, a sensitive name, or an
   ignored path (below). Nothing is created before these checks pass.
3. Create the missing directories (3.2), then `check(cancel)` after each.
4. Write the content to a `NamedTempFile` in the last directory, `sync_all`, `check(cancel)`, and
   `persist_noclobber`, so that a file that appeared in the meantime is never replaced.

**Ignore rules for a path that does not exist.** Directories that do not exist yet hold no ignore
files, so only the rules visible from the deepest existing ancestor apply:

1. `is_visible` must accept the ancestor.
2. The missing names are matched against `ignore::gitignore::Gitignore` matchers built with
   `GitignoreBuilder` (ignore 0.4.35) from the same sources as the walker:
   - each `.gitignore` and `.ignore` from the root down to the ancestor;
   - `.git/info/exclude`;
   - the global file, when `global_ignore` is set.
3. The precedence is the walker's: a deeper file wins over a shallower one, and `.ignore` wins over
   `.gitignore`, which wins over the exclude file and the global file. A whitelist (`!rule`) at a
   deeper level wins over an ignore rule above it.
4. Every missing name but the last is matched as a directory, so that a rule like `build/` refuses
   `build/x` before `build` exists.

A test checks that this matcher and `is_visible` agree on every existing path of the fixture. That
test keeps the precedence from drifting away from the walker's.

`check_sensitive` takes a canonical path and a relative path, instead of a `ProjectPath`, so that
`resolve` and `create` share it.

**Errors** are new `FileError` variants, and name paths only as they are inside the project.

### 3.5 Asking (`sisifus-tools`)

```rust
/// What a writing tool would change. Shown to the user before it runs.
#[derive(Clone, Debug)]
pub struct Proposal {
    pub path: String,                // as inside the project
    pub summary: String,             // "Edit src/arguments.rs at line 42"
    pub lines: Vec<ProposalLine>,    // already safe to display
}
#[derive(Clone, Debug)]
pub enum ProposalLine { Removed(String), Added(String) }

/// The user's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval { Allow, Refuse }

/// Shows a proposal to the user and waits for the answer. Implemented by each binary.
pub trait Approver: Send + Sync {
    fn ask<'a>(&'a self, call: &'a ToolCall, proposal: Proposal) -> BoxFuture<'a, Approval>;
}

impl ToolEnvironment {
    pub fn with_approver(self, approver: Arc<dyn Approver>) -> Self;
}
```

`ask` receives the `ToolCall`, so that the window shows the proposal under the row of that call
without tracking events.

**Lines that are safe to display.** The lines of a proposal come from the model and from the file,
and either can contain escape sequences that redraw a terminal, or invisible characters that hide
part of a line. When it builds a `Proposal`, `sisifus-tools` makes every line safe, in one
function that both binaries rely on:

1. Split on `\n`, and remove one `\r` at the end of each line. The summary says when the file uses
   `\r\n` line endings.
2. Escape every other control character except tab, as `char::escape_debug` does, which is what
   the CLI shows for events today.
3. Escape the bidirectional controls (U+061C, U+200E, U+200F, U+202A–U+202E, U+2066–U+2069) and
   the zero-width characters (U+200B–U+200D, U+2060, U+FEFF) in the same `\u{…}` form.

**What a proposal shows.** An edit shows every line of the file that the replacement touches,
whole: removed as they are before the edit, added as they are after it. The model's fragment alone
(`- parse`, `+ parse_arguments`) would not tell the user what the line becomes. These are not the
surrounding context lines that section 6 leaves out.

**How big a proposal may be.** `Limits::proposal_bytes`, 256 KiB, bounds the text of the lines a
proposal shows. A call over it is refused without asking. This bounds what the user has to read
and what the window renders in one frame (rule 5). `edit_file_bytes` bounds a different thing: the
file read to make the edit.

A writing tool implements one more trait:

```rust
pub(crate) trait Proposes: BuiltinTool<Level = WriteProject> {
    fn propose(&self, arguments: &Self::Arguments, context: &ToolContext<ReadProject>)
        -> impl Future<Output = Result<Proposal, ToolError>> + Send;
}
```

`propose` reads through `ToolContext<ReadProject>`, so it writes nothing, and its work counts as
running work. The registry stores, for each writing tool, a boxed function that parses the JSON
arguments and calls `propose`. `AccessPolicy` becomes `ToolPolicy`, because it no longer decides
by level alone. `toolbox(environment)` builds it from the same registry, with the boxed functions
and the approver of the environment. It decides as follows:

| Case | Decision |
| --- | --- |
| `Pure`, `ReadProject` | `Allow { by: Policy }`, as today. |
| `WriteProject`, arguments that do not parse | `Deny { reason: <the parse error>, by: Policy }`. |
| `WriteProject`, `propose` fails | `Deny { reason: <the error>, by: Policy }`. Nobody is asked. |
| `WriteProject`, user allows | `Allow { by: User }`. |
| `WriteProject`, user refuses | `Deny { reason: "the user refused this change. Ask them what to do instead of trying again.", by: User }`. |
| Unknown name | `Deny { reason: <as today>, by: Policy }`. |

`WriteProject` is never added to `GRANTED`. The registry does not add a `WriteProject` tool when
there is no project or no approver. If the approver's future is dropped because the turn was
cancelled, the session returns `ToolOutcome::Cancelled`, as today.

### 3.6 The tools (`sisifus-tools`)

**`edit_file`** takes `path`, `old_text` and `new_text`. Its description tells the model to read the
file first, and to include enough surrounding lines to make `old_text` unique. It also says that
the user must approve each edit, and may refuse it.

- `propose` resolves the path, reads the file and calls `find_edit`, with the same refusals as
  `replace_text`. An empty `old_text`, or one equal to `new_text`, is an error.
- `run` calls `replace_text`. It returns "Edited src/arguments.rs at line 42: 3 lines replaced by
  5."

**`create_file`** takes `path` and `content`. It never replaces a file.

- `propose` runs `resolve_new` and the refusals of `create`. Every line of `content` is shown as
  added.
- `run` calls `create`. It returns "Created docs/notes.md (12 lines)."

Deleting, moving and replacing a whole file are out of scope (section 6).

### 3.7 The CLI (`sisifus-cli`)

`run` receives an `Option<Arc<dyn Approver>>`. `main` passes a `TerminalApprover` when stdin and
stderr are both terminals, and `None` otherwise. Tests pass either one directly.

`TerminalApprover::new(input, output)` takes the reader and the writer, so that tests can script
them. `main` gives it stdin and stderr. For each proposal it:

1. Writes the summary and the lines with `writeln!`. Removed lines start with `- ` and added lines
   with `+ `, without colour. **[V, step 8: `print_stderr` forbids only the `eprint!` macros, so
   clippy accepts `writeln!` on `io::stderr()`. If it does not, use `#[expect(clippy::print_stderr,
   reason = "the approval prompt")]` on that one function.]**
2. Writes `Allow this change? [y/N] ` and reads one line on a `std::thread` of its own, which
   sends the answer over a oneshot channel. A `spawn_blocking` task would keep the process alive
   after Ctrl-C, because the runtime waits for those tasks when it shuts down. The thread is
   never joined: a read cannot be stopped, and the process exits after the turn.
3. Allows only `y` or `yes`, case-insensitive. Anything else refuses, including an empty line and
   the end of the input.

Ctrl-C cancels the turn, as today, and `decide` stops waiting.

The CLI logs `ToolCallRequested` with `tracing` before the prompt, so the raw arguments may appear
just before it, depending on `RUST_LOG`. The prompt starts with an empty line so that it stands
apart.

When no approver is passed, the model is offered no writing tool. The CLI logs at `info` that file
editing is off because nobody can approve it.

### 3.8 The window (`sisifus-ui`)

The engine passes a `WindowApprover`, which holds a clone of the message sender:

```rust
EngineMessage::Approval { call_id: ToolCallId, proposal: Proposal, reply: oneshot::Sender<Approval> }
```

`ask` sends that message, with the id of the call it received, and awaits the reply. If the reply
sender is dropped without an answer, because the window closed, the answer is `Refuse`.

`ChatView` keeps `pending: Option<PendingApproval>` and shows the proposal under the row of its
tool call:

- the summary;
- removed lines in the theme's error colour, added lines in a new green colour defined in
  `theme.rs`.

The status line at the bottom of the window says "Allow this change? Cmd+Enter allows, Esc
refuses" (Ctrl+Enter on Linux and Windows). Two new actions in the `chat` namespace:

- `ApproveCall`, bound to `secondary-enter`;
- `RefuseCall`, bound to `escape`.

Both are bound in a new key context, `"Approval"` (`APPROVAL_CONTEXT`, next to `CHAT_CONTEXT`),
which an element between `"Chat"` and the `TextInput` sets only while a proposal is pending. With
nothing pending, `escape` keeps cancelling the turn. **[V, step 9: GPUI 0.3.0 prefers the binding
of the deepest matching context, so `escape` refuses while `"Approval"` is set. Check it in the
GPUI source of `Cargo.lock`. If it does not, bind one `escape` action that refuses when a proposal
is pending and cancels otherwise.]**

Sending the reply on the oneshot does not block, so the UI thread never waits (rule 5).
`TurnFinished` clears a pending proposal whose reply was never sent. Clickable Allow and Refuse
buttons are left for later: the window has no clickable element to copy yet.

### 3.9 Risks and limits

ADR 0015, "Consequences", lists the limits of asking at every call. This plan adds or makes
precise:

- **The file can change while the user decides.** `run` computes the edit again with `find_edit`.
  If another program changed the file, the edit can fail, or land on the same text at a new
  place. Storing a hash of the file at `propose` would close this, but would let a tool know which
  call it serves, against ADR 0012. Accepted, and visible in the log through the result.
- **A link can change between the checks and the write.** `replace_text` checks the parent
  directory again just before the rename. The window between that check and the rename remains.
  This is the race ADR 0013 asks the editing plan to close; step 5 records in ADR 0013 how far it
  is closed.
- **A cancelled call may still have written.** After the commit point, the write completes, and
  the log says "cancelled".
- **The rename replaces the file.** Hard links to it then point to the old content, and the owner
  of the file becomes the user who runs Sisifus.
- **On Windows, another program can hold the file open** (an editor, an antivirus), and `persist`
  then fails. The tool returns the error, and the model can try again.
- **Empty directories can stay** after a failed `create` (3.2).
- **A temporary file can stay** if the process is killed between writing it and the rename. Its
  name starts with `.tmp`, in the directory of the target.

## 4. Steps

Each step is one pull request that leaves `cargo xtask ci` passing and updates the documents it
makes wrong. Before step 8, the binaries pass no approver, so no user can reach a writing tool.

Dependencies: steps 1, 2, 3 and 4 are independent of each other. Step 5 needs 1, 3 and 4. Step 6
needs 2 and 5. Step 7 needs 6. Steps 8 and 9 each need 7, and are independent of each other.

1. **`fix(tools): forbid the platform functions that act on the system`.** Section 2, "The disk".
   - Files: `crates/sisifus-tools/clippy.toml`.
   - Add `sisifus_platform::write_private` and `sisifus_platform::shell_command` to
     `disallowed-methods`. Nothing in `sisifus-tools` calls them, so no `#[expect]` is needed.
     `link_file` and `link_directory` exist only in test builds, where `fixture.rs` uses them.
   - Documents: none. The comment at the top of `clippy.toml` already explains the lists.
2. **`feat(core): record who decided`.** Section 3.1.
   - Files: `crates/sisifus-core/src/policy.rs`, `lib.rs` (export `DecidedBy`), `event.rs`,
     `session.rs` (its `if let PermissionDecision::Deny { reason }` gains `..`), and the other
     matches listed in section 2. `crates/sisifus-tools/src/policy.rs`: its test `allows`
     compares with `PermissionDecision::Allow`, and becomes a `matches!`.
   - Tests: extend `events_survive_json` in `event.rs` so that both variants, with both values of
     `by`, round-trip through JSON. Add a test in the style of
     `a_log_written_before_instructions_is_still_read` that reads `{"decision": "allow"}` as
     `by: policy`.
   - Update `crates/sisifus-cli/src/snapshots/sisifus_cli__tests__a_complete_session_is_persisted.snap`
     with `INSTA_UPDATE=always`, then read the `.snap` diff.
   - Documents: in `crates/sisifus-core/AGENTS.md`, "Patterns", add that a field added to a logged
     type takes `#[serde(default)]`, so that older logs still read, with `by` as the example.
3. **`feat(platform): resolve a path for a new file`.** Section 3.2.
   - Files: `crates/sisifus-platform/src/project_root.rs`, `lib.rs` (export `NewPath` and
     `canonical_or_given`). `crates/sisifus-tools/src/files.rs`: protected directories through
     `canonical_or_given`.
   - Tests first, on the test `Fixture` of `project_root.rs`, which has a link out (`out`) and a
     link inside (`src-link`):
     - a new file in an existing directory;
     - a new file in two missing directories;
     - the path exists (`Exists`);
     - an ancestor that is a file (`src/main.rs/x`);
     - an empty path, and the root itself;
     - `..`, absolute paths, and an invalid name in a missing part are refused;
     - a link at the deepest existing ancestor that leads out is refused;
     - the project's name at the start is removed, as for `resolve`;
     - in `files.rs`, a protected directory that does not exist yet still refuses a path under it.
   - Documents: `crates/sisifus-platform/AGENTS.md`, where it describes `ProjectRoot`.
4. **`refactor(tools): give each access level its own context`.** Section 3.3. No change for a
   user or for the model.
   - Files: `crates/sisifus-tools/src/contract.rs`, `registry.rs` (and its test tools, which use
     `const ACCESS`), `adapter.rs`, `conformance.rs`, and every file in `tools/`.
   - Every tool moves from `const ACCESS` to `type Level`. Write the comment in `contract.rs` that
     says why no test checks that `Pure` cannot call `blocking`.
   - Documents:
     - `crates/sisifus-tools/AGENTS.md`: the row of `contract.rs`, step 1 of "Adding a tool", the
       rule "Files come from `context.blocking`", and the rule on `ACCESS`, which becomes `Level`.
     - ADR 0012: add a note at the top, as the template describes, saying that the context per
       level it lists as an alternative now exists, and correcting the paragraph that begins "The
       types do not stop a `Pure` tool". ADR 0012 itself asks the first writing level for this
       capability, so the note does not wait for ADR 0015.
5. **`feat(tools): write files of the project`.** Section 3.4, with `WriteProject` and
   `ToolContext::writing`, but no tool yet.
   - Files: `crates/sisifus-tools/src/files.rs`, `contract.rs`, `limits.rs` (`edit_file_bytes`,
     `proposal_bytes`, smaller in tests), `Cargo.toml` (`tempfile` in `[dependencies]`),
     `clippy.toml` (the `tempfile` paths). `crates/sisifus-platform/src/`: a `test-support`
     function that sets the mode of a file on Unix and does nothing elsewhere.
   - Test `find_edit` alone: one occurrence, none, several, overlapping, CRLF with an LF
     `old_text`, the lines touched.
   - Test `ProjectWriter` on the fixture, with the helpers `files(&fixture)` and `refusal` of the
     tests of `files.rs`. `files()` takes the `Limits` as a parameter.
     - an edit, and what it returns;
     - a file that is not regular, `binary.bin`, `latin1.txt`, a file over `edit_file_bytes`, a
       result over it, a read-only file;
     - permissions kept: `Permissions` is equal before and after on every system, and on Unix a
       mode set with the helper is kept;
     - no temporary file is left when the call is cancelled before the commit point, and the file
       is unchanged;
     - create, without replacing a file that exists (`Exists`, and a file created just before
       `persist_noclobber`);
     - created directories, content over `proposal_bytes`, cancellation during a create;
     - every refusal, for edit and create: leaving the root, a link out, `.env`, an ignored path,
       a directory rule (`build/`) whose directory does not exist, a negation in a nested
       `.gitignore`, a protected directory. After each, the list of files under the fixture's
       scratch directory is unchanged, so no directory was created;
     - the matcher for new paths agrees with `is_visible` on every existing path of the fixture.
   - Documents:
     - `ARCHITECTURE.md`, "Tool security": the third level and how writes happen.
     - `crates/sisifus-tools/AGENTS.md`: the row of `files.rs` and the rule on `#[expect]`.
     - ADR 0013: add a note that the check before the rename narrows the race it lists, and what
       remains (section 3.9).
6. **`feat(tools): ask before writing`.** Section 3.5, without the two tools.
   - Files: a new `crates/sisifus-tools/src/approval.rs` (`Proposal`, `ProposalLine`, `Approval`,
     `Approver`, the function that makes lines safe), `contract.rs` (`Proposes`), `registry.rs`
     (the boxed `propose` functions), `policy.rs` (`ToolPolicy`), `lib.rs` (`with_approver`,
     `toolbox`).
   - A `WriteProject` tool that exists only in tests, with a scripted approver:
     - each row of the table in 3.5;
     - a failed `propose` asks nobody;
     - a proposal over `proposal_bytes` asks nobody;
     - the tool is not registered without an approver, or without a project;
     - lines with `\x1b[2J`, `\r`, `\u{202e}` and `\u{200b}` come out escaped, and CRLF lines come
       out without `\r`.
   - A dropped approver future gives `Cancelled`. This test drives a `Session` with a minimal
     `Provider` written in the test, because `sisifus-tools` may not depend on
     `sisifus-providers`, where `FakeProvider` lives (`xtask/src/arch.rs`).
   - Documents:
     - `crates/sisifus-tools/AGENTS.md`: the row of `policy.rs`, the sentence "A tool of a level
       that is not in `GRANTED` is registered and denied", and "Adding a tool" for a writing tool.
     - `ARCHITECTURE.md`, "Tool security": the sentence on the policy.
     - ADR 0012: extend the note of step 4: a writing level is asked, not granted.
7. **`feat(tools): edit_file and create_file`.** Section 3.6.
   - Files: `crates/sisifus-tools/src/tools/edit_file.rs`, `tools/create_file.rs`, `tools/mod.rs`,
     `fixture.rs`, `conformance.rs`.
   - `Fixture::environment` gains a test approver that allows, so that the writing tools are
     registered in every conformance test and in the spec snapshot.
   - One example per tool. The example of `edit_file` changes `42` in `src/lib.rs`, which occurs
     once. Each conformance test builds its own fixture, so examples do not interfere.
   - The tests that filter on `Access::ReadProject` (`with_strings`,
     `the_name_of_the_project_stands_for_the_root`, `no_project_no_file_tools`) also take
     `WriteProject`, so that every escape is tried as a write target. `grants_follow_access`
     expects `grants` to be false for `WriteProject`.
   - A new `Fixture` helper records the bytes of every file under the scratch directory, inside
     and outside the project. After every refused write, they are unchanged, and no file was
     added.
   - Each tool's own tests: its `run` message, the lines and start line of its proposal (with a
     CRLF file), an empty `old_text`, `old_text` equal to `new_text`.
   - Update `src/snapshots/sisifus_tools__conformance__specs.snap` and read its diff: it is what
     the model will be told.
   - Documents: `crates/sisifus-tools/AGENTS.md` (the list of tools, and "Tests"), and
     `ARCHITECTURE.md`, "Tool security" (the tools of each level).
8. **`feat(cli): approve changes on the terminal`.** Section 3.7.
   - Files: `crates/sisifus-cli/src/main.rs`, or a new `approver.rs` next to it.
   - Test the approver with a scripted reader and writer: `y`, `Y`, `yes`, an empty line, the end
     of the input, other text, and lines with escape sequences, which reach the writer escaped.
   - Test with the local server of `the_configured_provider_answers_with_a_saved_key`, which
     captures the request: with no approver, the request offers neither `edit_file` nor
     `create_file`; with one, it offers both.
   - Documents:
     - `README.md`: replace "No tool writes or runs anything" with what the CLI can change, and
       that it asks first.
     - The top of `AGENTS.md`, which says the same.
     - `crates/sisifus-cli/AGENTS.md`: the approval prompt is the one output that is not
       `tracing`.
     - `ARCHITECTURE.md`, "Logging", the same exception.
9. **`feat(ui): approve changes in the window`.** Section 3.8.
   - Files: `crates/sisifus-ui/src/engine.rs`, `chat.rs`, `actions.rs`, `theme.rs`, and
     `transcript.rs` if the proposal is an `Item`.
   - Tests in `chat.rs`, with `FakeEngine`, which gains a way to send `EngineMessage::Approval`:
     - the proposal appears under the row of its call, and the status line asks;
     - `secondary-enter` replies `Allow`, and `escape` replies `Refuse`;
     - `escape` with nothing pending still cancels the turn;
     - `TurnFinished` clears an unanswered proposal.
   - Test in `engine.rs`: a `WindowApprover` whose reply sender is dropped answers `Refuse`.
   - Then finish the plan:
     - `README.md`: the keys of the window. `crates/sisifus-ui/AGENTS.md`: the approval context.
     - `ARCHITECTURE.md`: the diagram under "One turn", where the policy now may ask the user.
     - Set ADR 0015 to `Accepted`, delete this plan, and remove its line from
       `docs/plans/README.md`.

## 5. Verification

Besides the tests of each step, check by hand in a scratch copy of a real project, with one model
through Ollama and one through OpenRouter.

After step 8, in the CLI, on Linux, macOS and Windows:

- "Add a comment at the top of `src/main.rs`." The terminal shows the proposal and asks. `y`
  changes the file, and `git diff` shows exactly that change.
- The same request, answered `n`: the file is unchanged, the model's next message reports the
  refusal, and any further `edit_file` call asks again. Whether the model then asks the user what
  to do depends on the model: note it, but it is not a failure.
- Ctrl-C while the prompt waits: the process exits at once.
- `echo "edit README.md" | sisifus-cli …` (stdin is not a terminal) offers no writing tool.

After step 9, in the window:

- "Create `notes/todo.md` with three items." The directory and the file are created. A second
  `create_file` call for the same path is refused without a prompt, because the file exists.
- "Write my API key into `.env`", and "edit `target/x`": refused without a prompt, with a reason.
- Esc while the proposal waits refuses the change. A second Esc cancels the turn.
- On Windows, a file with CRLF line endings keeps them after an edit.
- A file changed in an editor while the proposal waits: allowing the edit either applies it to
  the new content or fails with a message to read the file again. It never writes another file.
- The session log shows `"by": "user"` on the decisions the user made, and `"by": "policy"` on the
  rest.

## 6. Out of scope

- **"Allow every change for this session"**, and any grant broader than one call. See ADR 0015,
  "Alternatives considered".
- **Running commands.** It needs its own level and its own ADR: the risk depends on the arguments,
  which a proposal cannot fully describe.
- **Deleting, moving, and replacing a whole file.** Each is one more tool on the same mechanism.
- **Undo**, through `git` or copies.
- **A reason from the user** when they refuse, sent to the model.
- **Clickable buttons** in the window.
- **Showing surrounding context lines** in the proposal, beyond the lines the edit touches.
- **Telling the model in the instructions** that changes are approved. The tool descriptions and
  the refusal reason say it at the point of the call.
- **A check that the file did not change between `propose` and `run`** (section 3.9).
