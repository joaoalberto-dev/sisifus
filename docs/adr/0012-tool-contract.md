# 0012. Define tools by a typed contract, assembled in one place

- Status: Proposed
- Date: 2026-12-17

Draft from [plan 0002](../plans/0002-read-files.md). It becomes Accepted in the first step of that plan.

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
sees shows in review.

This adds the dependency `schemars` 1.2.3 (MIT), which GPUI already compiles. Writing schemas by hand
needs a JSON Schema validator to be checked properly, and our own macro to declare both would be a
small language to maintain.

**One adapter** turns a `BuiltinTool` into the `Tool` of `sisifus-core`. It is the only code that
parses arguments, converts their errors and bounds the size of a result. The core is unchanged.

**One function assembles everything.** `sisifus_tools::toolbox(environment)` registers every tool
listed in `tools/mod.rs` and builds the policy from the same list. Both binaries call it and name no
tool. Adding a tool is one new file and one line of registration.

**Permission is granted by access level**, refining [ADR 0005](0005-tool-permissions.md). Each tool
declares an `Access`: `Pure` (computes from its arguments) or `ReadProject` (reads inside the project
root). `AccessPolicy` allows a call only if its tool's level is in `GRANTED`, which lists `Pure` and
`ReadProject`. An unknown name is denied, and a new level is denied until it is added to `GRANTED` on
purpose. The rest of ADR 0005 stands: deny is the default, every call goes through the loop, and
registering a tool grants nothing that was not granted to its level.

**The level is a promise the code keeps.** `ToolContext` offers only what the granted levels need:
today, reading through `ProjectFiles`. `cargo xtask check-tools` fails if a file in `tools/` mentions
`std::fs`, `tokio::fs`, `File::`, `std::process`, `Command`, `std::net` or `tokio::net`. A tool that
declares `ReadProject` therefore cannot do more than read the project, whatever its code says.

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
- **A macro that also declares the module**, to have exactly one line. Plain Rust, with the `mod` line
  next to the registration, is easier to read, and the `dead_code` lint catches a forgotten
  registration.

## Consequences

- A new tool of an existing level runs as soon as it is registered. Review of its file and of the
  snapshot is what decides whether it should exist.
- A tool that needs to write or run processes needs a new level, a new capability in `ToolContext`
  and a change to `GRANTED`, which a reviewer will see.
- `check-tools` searches text. It catches mistakes, not someone determined to evade it, for example
  through a helper module outside `tools/`.
- A `serde` attribute that `schemars` does not understand, such as `deserialize_with`, could make the
  schema differ from the parser. `AGENTS.md` forbids such attributes in arguments, and the examples
  of each tool are parsed by the tests.
