# 0007. Keep all OS-specific code in one crate

- Status: Accepted
- Date: 2026-12-15

## Context

Sisifus runs on Windows, macOS and Linux. Code behind `#[cfg(target_os = "...")]` is not even
compiled on the other systems, so a developer on one of them can break it without noticing.
The more places contain such code, the more often that happens.

## Decision

- `sisifus-platform` is the only crate that may contain conditions on the operating system. It
  offers functions that behave the same everywhere: the application directories (through the
  `directories` crate) and running a command in the system shell (`sh` or `cmd`).
- `cargo xtask check-cfg` searches the other crates for `cfg`, `cfg!`, `cfg_attr` and
  `cfg_select!` that mention the system, and for target-specific tables in `Cargo.toml`. It
  searches text and includes comments, because a false alarm is cheaper than a missed
  condition.
- Keyboard shortcuts use GPUI's `secondary` modifier, which is Cmd on macOS and Ctrl on the
  others. GPUI resolves it while the program runs, so it needs no condition. It only works with
  `KeyBinding::load`. In GPUI 0.3.0, `KeyBinding::new` panics on it.
- CI runs every check and test on the three systems, for every push and pull request.
- Files have the same bytes everywhere: `.gitattributes` normalizes line endings to LF.

## Alternatives considered

- **Conditions where they are needed.** Shorter at first, but the differences spread and no
  single place shows them.
- **One crate per system.** Too much structure for two functions.

## Consequences

- A change that is not in `sisifus-platform` can normally be developed on one system.
- A change in `sisifus-platform` needs to be tested on all three. `cargo clippy --target` finds
  compilation errors without leaving your system. It does not work for `sisifus-ui`, because GPUI
  needs the shader and resource compilers of the target system.
- `xtask` is not searched: it is a development tool, and its tests contain the forbidden text.
- The shells differ in syntax, so a script for `shell_command` must be valid in both, or be
  chosen by a function in `sisifus-platform`.
