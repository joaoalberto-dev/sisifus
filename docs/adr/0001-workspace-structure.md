# 0001. Split the workspace into layers around a pure core

- Status: Accepted
- Date: 2026-12-15

## Context

Sisifus is an AI harness: a loop in which a language model (reached through a *provider*)
requests operations (*tools*), and the program runs them and returns the results. The loop
has to work the same in a desktop window and in a terminal, on three operating systems and
with any provider. It is also the part where a mistake does the most damage, because it
decides what runs on the user's machine.

Boundaries that exist only in a document erode. Rust crates are boundaries that the compiler
understands, and `cargo metadata` exposes them to a script.

## Decision

Eight crates in `crates/`, plus `xtask` for automation. An arrow means "may depend on":

| Crate               | May depend on                  |
| ------------------- | ------------------------------ |
| `sisifus-core`      | no internal crate              |
| `sisifus-platform`  | no internal crate              |
| `sisifus-providers` | core                           |
| `sisifus-tools`     | core, platform                 |
| `sisifus-store`     | core, platform                 |
| `sisifus-config`    | core, platform, providers      |
| `sisifus-cli`       | all of the above               |
| `sisifus-ui`        | all of the above               |

`cargo xtask check-arch` enforces this table, for normal, dev and build dependencies alike.
It also fails if `sisifus-core` reaches GPUI or an internal crate indirectly, or enables the
tokio features that do I/O. The table in `xtask/src/arch.rs` and the one above must match.

`sisifus-core` does no I/O. What it needs from outside arrives through four traits:
`Provider`, `ToolSet`, `PermissionPolicy` and `EventSink`.

Tests of the turn loop need a provider, and the fake one lives in `sisifus-providers`. A dev
dependency from core to providers would break the rule above, so these tests live in
`crates/sisifus-providers/tests/turn_loop.rs`.

Every crate has an `AGENTS.md` that states its responsibility and limits, enforced by
`cargo xtask check-docs`.

## Alternatives considered

- **One crate with modules.** Simpler, but nothing stops a module from importing another, and
  the loop could not be compiled without GPUI.
- **Core with a dev dependency on providers.** Cargo allows the cycle, but it compiles core
  twice, and types of one copy do not match the other in unit tests.
- **A shared crate for what `cli` and `ui` have in common.** They share about ten lines that
  assemble a session. That does not justify a crate yet.
  [ADR 0010](0010-configuration-file.md) adds one for the configuration, which is much more than that.

## Consequences

- The loop is tested without a window, a network or a disk.
- A new crate fails the check until someone decides where it belongs.
- `sisifus-store` and `sisifus-tools` may use platform but do not need it yet, so they do not
  declare it.
