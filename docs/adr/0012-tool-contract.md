# 0012. Define tools by a typed contract, assembled in one place

- Status: Accepted
- Date: 2026-12-18

Note, 2026-12-19: the context type per access level, listed below as an alternative for later, now
exists (plan 0004, step 4). A tool declares `type Level`, a marker type such as `Pure` or
`ReadProject`, instead of `const ACCESS`, and receives a `ToolContext<Level>`. Only
`ToolContext<ReadProject>` can read files. The paragraph on how the level is kept is corrected
below. Since plan 0004, step 6, the policy is `ToolPolicy`, and a writing level is asked, not
granted: for each call to a `WriteProject` tool, the policy computes what the call would change
and asks the user ([ADR 0015](0015-ask-before-writing.md)). `GRANTED` never lists it.

## Context

Sisifus will gain many tools: reading files first, then editing them and running commands. Each one
is written, often by an agent without context, and reviewed by a person who must see quickly what
the tool does and what it can reach.

With `echo`, the only tool so far, adding a tool meant editing five places: the tool, its
hand-written JSON Schema, the parsing of its arguments, and the registry and allow list of each of
the two binaries. The schema and the type that parses the arguments could differ without any test
noticing, and the model would then be told one thing while the tool expected another. Nothing
prevented a tool from opening files or processes directly, around any limit meant for it.

## Decision

**A tool is one file in `crates/sisifus-tools/src/tools/`** that implements the trait `BuiltinTool`:
a name, a description for the model, an access level, a type for its arguments, examples of those
arguments, and an `async fn run(arguments, context)`. The tool receives only its parsed arguments and
a `ToolContext`. It does not know who called it, where the session is saved, or which model asked.

**The schema is generated from the arguments type**, with `schemars`. The struct has
`#[serde(deny_unknown_fields)]` and a doc comment on every field, which become
`additionalProperties: false` and the descriptions. The schema and the parser come from the same
type, so they cannot differ. A snapshot records the specs of all tools, so a change to what the model
sees shows in review. The snapshot sorts the keys of every object, because GPUI turns on the
`preserve_order` feature of `serde_json`, and the order would otherwise depend on which crates are
built together.

This adds the dependency `schemars` 1.2.3 (MIT), which GPUI already compiles. Writing schemas by hand
needs a JSON Schema validator to be checked properly, and our own macro to declare both would be a
small language to maintain.

**One adapter** turns a `BuiltinTool` into the `Tool` of `sisifus-core`. It is the only code that
parses arguments, converts their errors and bounds the size of a result. The core contract (`Tool`,
`ToolSet`, `PermissionPolicy`) is unchanged.

**One function assembles everything.** `sisifus_tools::toolbox(environment)` registers every tool
listed in `tools/mod.rs` and builds the policy from the same list. Both binaries call it and name no
tool. Adding a tool is one new file, two adjacent lines in `tools/mod.rs` (the module and its
registration) and the updated snapshot. A session without a project root does not register the tools
that read the project, so the model is never offered a tool that could only fail.

**Permission is granted by access level**, refining [ADR 0005](0005-tool-permissions.md). Each tool
declares an `Access`: `Pure` (computes from its arguments) or `ReadProject` (reads inside the project
root). `AccessPolicy` allows a call only if its tool's level is in `GRANTED`, which lists both
levels. An unknown name is denied, and a new level is denied until it is added to `GRANTED` on
purpose. The rest of ADR 0005 stands: deny is the default, every call goes through the loop, and
registering a tool grants nothing that was not granted to its level.

**The level is declared, and kept by the types, review and a lint.** A tool receives a
`ToolContext` of the level it declares, and only `ToolContext<ReadProject>` reads, through
`ProjectFiles`. Nothing in it writes. `crates/sisifus-tools/clippy.toml` lists in
`disallowed-types` and `disallowed-methods` the types and functions of `std::fs`, `tokio::fs`,
processes, the network and `ignore`'s walkers, so that CI fails if code in the crate reaches the disk
any other way. Only `files.rs` and the test fixture carry an `#![expect]` for these lints. Clippy
resolves paths, so imports such as `use std::{fs}` and re-exports are caught. A `Pure` tool cannot
read through its context, because `ToolContext<Pure>` has no method for it. No test checks that this
does not compile: a `compile_fail` doctest cannot reach the crate's private items, and `trybuild`
would be a new dependency. What a tool declares as its level is checked in review. The plan that adds
writing must give the writer only to tools of a writing level.

**Every tool gets the same tests.** `conformance.rs` runs over every registered tool: valid and unique
names, closed schemas with descriptions, examples that parse and run, invalid and extra arguments,
attempts to leave the project, cancellation, and the size of the output. A tool's own tests cover only
its behavior.

## Alternatives considered

- **Keep `AllowList` by name, next to the registration.** Two lines per tool, which can disagree. All
  tools of one level have the same reach, so a name adds a step and no protection.
- **A policy that reads the arguments, such as paths.** The path would be resolved twice, by the
  policy and by the tool, and the two could disagree. The limit lives in `ProjectFiles` instead. A
  policy that reads arguments will be needed to ask the user before edits and commands.
- **Each binary registers its own tools.** The way it was, and the reason the two could drift.
- **The contract in `sisifus-core`.** The core needs only `Tool` and `ToolSet`. The typed contract,
  `schemars` and the context belong to the crate that writes tools.
- **A text search in `xtask` for `std::fs` and the like.** Misses `use std::{fs}`, aliases and helper
  modules, and would forbid the tools' own tests from writing their files.
- **A context type per access level**, so that a `Pure` tool cannot reach files. Protects nothing
  while every level is granted; it comes with the first writing level.
- **A macro that also declares the module**, to have exactly one line. Plain Rust, with the `mod` line
  next to the registration, is easier to read, and the `dead_code` lint catches a forgotten
  registration.

## Consequences

- A new tool of an existing level runs as soon as it is registered. Review of its file and of the
  snapshot is what decides whether it should exist.
- A tool that needs to write or run processes needs a new level, a capability given only to that
  level, and a change to `GRANTED`, which a reviewer will see.
- The lint matches only the exact paths it lists. A function it misses, or a new dependency with its
  own way to the disk, passes. The lists are reviewed when a dependency of `sisifus-tools` changes.
- A crate's `clippy.toml` replaces the root one, so the crate's file repeats the root's settings for
  tests.
- Schemas generated by `schemars` use constructs such as `"type": ["string", "null"]`. Each provider in
  use is checked with a real turn; a service that rejects them needs a small transform in the adapter.
  The schema of `echo` was accepted by Ollama (`qwen3:4b`) and OpenRouter (`z-ai/glm-5.3:free`), and
  so was that of `read_file`, whose optional integers have a type array, a `format` and bounds. No
  transform was needed.
- `serde` builds a struct from a JSON array too, so the adapter refuses arguments that are not an
  object before parsing them.
- A `serde` attribute that `schemars` does not understand, such as `deserialize_with`, could make the
  schema differ from the parser. `AGENTS.md` forbids such attributes in arguments, and the examples
  of each tool are parsed by the tests.
