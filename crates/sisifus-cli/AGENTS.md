# sisifus-cli

A binary without a window. It runs one turn with the configured provider, writes the session log and
logs each event. It also saves and removes keys. It proves that the core works without the UI, and it is
the quickest way to try a change in the loop.

## Dependencies

- **May use:** every library crate of the workspace, and `anyhow` for errors.
- **Must not use:** GPUI or `sisifus-ui`.

## Patterns

- Keep logic out of this crate. If `sisifus-ui` would need it too, it belongs in a library crate.
- `src/arguments.rs` reads the arguments. Its errors never repeat one that was not understood, because it
  may be a key. A key is never an argument: other programs can see arguments, and shells save them.
- Open the project root and connect before creating the session log, so that a refused root or a
  mistake in the configuration leaves no file. `--root` chooses the root; without it, the current
  directory.
- Output goes through `tracing`. Printing is denied by a lint. The one exception is the approval
  prompt of `src/approver.rs`, a question to the user rather than a log: it writes to stderr with
  `writeln!`. It exists only when stdin and stderr are terminals; otherwise the model is offered
  no tool that changes files.

## Tests

The snapshot test in `src/main.rs` records the log of a complete session. If it changes, the file
format or the order of events changed: check whether that was intended, and whether it requires a new
schema version.

Another test goes from the configuration file and a saved key to the reply, with a server inside the
test. To try a real service without touching your own files, set `XDG_CONFIG_HOME` and `XDG_DATA_HOME`
to temporary directories. This works only on Linux.
