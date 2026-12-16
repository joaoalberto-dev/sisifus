# sisifus-platform

Everything that differs between Windows, macOS and Linux: the directories of the application,
files that only the user can read, and running a command in the system shell.

## Dependencies

- **May use:** libraries that deal with operating systems.
- **Must not use:** any other crate of this workspace. It is at the bottom of the graph, so that
  every layer can use it.

## Patterns

- This is the only crate where `cfg(target_os)`, `cfg(unix)` and `cfg(windows)` may appear. See
  `docs/adr/0007-cross-platform-strategy.md`.
- Public functions have the same signature and meaning on every system. If a difference cannot be
  hidden, document it on the function.
- Keep each condition on a small private function, with the shared code outside it.
- `shell_command` interprets its text. Never build that text from untrusted input.

## Tests

The tests run on the three systems in CI. Before pushing, check that the others compile:

```sh
rustup target add x86_64-pc-windows-msvc aarch64-apple-darwin
cargo clippy -p sisifus-platform --all-targets --target x86_64-pc-windows-msvc
cargo clippy -p sisifus-platform --all-targets --target aarch64-apple-darwin
```
