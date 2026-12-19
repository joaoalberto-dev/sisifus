# sisifus-platform

Everything that differs between Windows, macOS and Linux: the directories of the application,
files that only the user can read, running a command in the system shell, the name of the system
(`system.rs`), and the project root,
which turns a path written by a model into a path on disk only if it stays inside the root
(`project_root.rs`, `docs/adr/0013-project-root.md`).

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
- `ProjectRoot::resolve` takes text from a model. Its checks on the text are the same on every
  system, so that a test on Linux proves the Windows rules too. Never index that text by bytes: a
  model can send any character. Never look up a network path (`\\server\share`): on Windows,
  only looking it up may send the credentials of the user to the server.
- `ProjectRoot::resolve_new` resolves a path that does not exist yet, for a file to create. It
  confines only the deepest ancestor that exists, and returns the missing names as a `NewPath`.
  That is true only when it returns, so whoever creates the missing directories confines each
  one again after creating it.
- A path may start with `ProjectRoot::name`, which a model is told (ADR 0014). It stands for the root
  only when the root holds no entry with that name, so that a path that worked keeps its meaning.
- Error messages for a model never contain an absolute path it did not write.
- The feature `test-support` exports helpers for the tests of other crates, such as
  `link_directory`, because those crates may not contain conditions on the system. Enable it
  only in `[dev-dependencies]`.

## Tests

The tests run on the three systems in CI. Before pushing, check that the others compile:

```sh
rustup target add x86_64-pc-windows-msvc aarch64-apple-darwin
cargo clippy -p sisifus-platform --all-targets --all-features --target x86_64-pc-windows-msvc
cargo clippy -p sisifus-platform --all-targets --all-features --target aarch64-apple-darwin
```
