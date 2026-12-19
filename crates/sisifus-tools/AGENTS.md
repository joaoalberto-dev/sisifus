# sisifus-tools

The tools a session can use, and the policy that decides whether they may run. Today they are
`echo`, `read_file`, `list_directory`, `find_files` and `search_text`, which read, and
`edit_file` and `create_file`, which write after the user approves each call. The binaries call `toolbox()`, which builds every tool and the policy from
one list, and never name a tool. The decisions are in `docs/adr/0012-tool-contract.md` and, for
files, `docs/adr/0013-project-root.md`.

## Dependencies

- **May use:** `sisifus-core`, and `sisifus-platform` for anything that depends on the system.
- **Must not use:** providers, store or the binaries. A tool must not know who called it or where
  the session is saved.

## Layout

| File | What it holds |
| --- | --- |
| `contract.rs` | `BuiltinTool`, what a tool declares; `Access`, its level, and `Level`, the same as a marker type (`Pure`, `ReadProject`, `WriteProject`); `Proposes`, what a writing tool adds; `ToolContext<Level>`, all it receives. |
| `adapter.rs` | Turns a `BuiltinTool` into the core `Tool`: generates the schema, parses the arguments, cuts the result. |
| `registry.rs` | `ToolRegistry`: checks names and schemas, rejects duplicates. |
| `approval.rs` | `Proposal`, what a writing tool would change, made safe to display; `Approver`, which each binary implements to ask the user. |
| `policy.rs` | `ToolPolicy`: allows the levels in `GRANTED`, and asks the approver about each call to a `WriteProject` tool. `DenyAll`. |
| `files.rs` | `ProjectFiles`, the only code that reaches the disk: the root, sensitive and ignored files, `TextFile`, and `Output`, which bounds every result. `ProjectWriter`, the only code that writes, and `find_edit`, which finds an edit for both the proposal and the write. |
| `instructions.rs` | `instructions`, the text the model reads before the conversation (ADR 0014), and `Date`, a day in UTC. Its snapshots show the exact text. |
| `limits.rs` | `Limits`: fixed sizes, smaller in tests. |
| `tools/` | One file per tool, and `register_all` in `mod.rs`. |
| `conformance.rs` | Tests that run over every registered tool. |
| `fixture.rs` | A project on disk for tests, with canaries that no tool may reveal, `snapshot`, every file and its bytes, and `AllowAll`, an approver that allows every change. |

## Adding a tool

1. Create `src/tools/<name>.rs` with a unit struct that implements `BuiltinTool`, with
   `type Level` set to the marker of what it does (`Pure` or `ReadProject`), and an arguments
   struct with `#[derive(Deserialize, JsonSchema)]`, `#[serde(deny_unknown_fields)]` and a doc
   comment on every field: the comment is what the model reads. Wrap it freely: the adapter joins
   its lines, and keeps blank lines between paragraphs. `tools/echo.rs` is the smallest example.
2. In `src/tools/mod.rs`, add `mod <name>;` and one `registry.add(...)?;` line in `register_all`.

A tool that writes has `type Level = WriteProject`, derives `Clone`, and also implements
`Proposes`: `propose` computes, without writing, what a call would change, and the user sees it
before `run` is called. It reads through `ToolContext<ReadProject>`, with the same checks that
`run` applies, so that the user is only asked about a change that can be made. Register it with
`registry.add_writing(...)?`; `registry.add` refuses it.
3. Run `INSTA_UPDATE=always cargo nextest run -p sisifus-tools`, then read the diff of
   `src/snapshots/sisifus_tools__conformance__specs.snap`. It shows exactly what the model will be
   told.

That is all: no binary, no policy and no document changes. A tool of level `WriteProject` is
registered only when the session has a project and an approver, and each call to it is asked of
the user. Granting a new level is a separate decision, in review.

## Rules

- Arguments come from a model that may be manipulated by what it reads. Their type is their
  schema, so validate in the type where you can, and check the rest at the start of `run`.
- Do not use `deserialize_with` or other `serde` attributes that `schemars` does not understand in
  arguments: the schema would no longer describe what is accepted.
- A tool does not check permission itself. The session asks the policy first. See
  `docs/adr/0005-tool-permissions.md`.
- A tool reaches nothing except through its `ToolContext`. Files come from
  `context.blocking(|files, cancel| …)`, which only `ToolContext<ReadProject>` has. It runs off
  tokio's worker threads and cancels the work when the call is dropped. `clippy.toml` in this crate forbids the file system, processes, the
  network and temporary files; CI fails if code here uses them directly. Only `files.rs` and
  `fixture.rs` carry an `#[expect]` for those lints. If a tool needs something `ProjectFiles` does
  not offer, add it there, with its tests. A tool of level `WriteProject` writes only through the
  `ProjectWriter` that `context.writing(|writer, cancel| …)` gives it.
- Build every result with `Output`, so that it stays within the limits and its last line tells the
  model how to get the rest.
- Check the `CancellationToken` in every loop over files or lines.
- A tool is cancelled by dropping its future, so it must release everything on drop.
- Return errors that help the model correct its request, without secrets or absolute paths in
  them.
- `Level` is a promise checked by the types and in review: declare the level of what the tool
  actually does. A lower level gets a context without the methods it would need. No test checks that
  such a tool does not compile, as `contract.rs` explains, so review the `type Level` of every new
  tool.

## Tests

`conformance.rs` already tests every tool for valid names, descriptions, closed schemas, its
examples, invalid and extra arguments, the size of its output and its permission. For tools that
read the project it also tries escapes (`..`, absolute paths, links out, `.env`, ignored files),
runs them on the whole root, and checks that a dropped call leaves no work running; none may
reveal a canary of `fixture.rs`. Tools that write get the same escapes, as every string argument
and as the `path` of their examples, and after each refusal `Fixture::snapshot` must show that no
file, inside or outside the project, was changed, added or removed. The fixture's environment has
`AllowAll`, so that writing tools are registered. It also checks that a path that starts with the
name of the project, `project/` in the fixture, gives the same result as without it. A tool's own tests cover only its behavior, on the fixture. Test
the policy with names that almost match.
