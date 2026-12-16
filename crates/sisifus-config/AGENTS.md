# sisifus-config

Reads `config.toml`, finds the key of the chosen provider and builds it. The reasons for the format are
in `docs/adr/0010-configuration-file.md`. The binaries do not use this crate yet.

## Dependencies

- **May use:** `sisifus-core`, `sisifus-providers`, and `sisifus-platform`, although nothing needs it
  yet: the caller chooses the directory.
- **Must not use:** tools, the store or the binaries.

## Patterns

- Never put a rejected value in an error, and never keep the error of the TOML parser: both may
  contain a key. State the rule that was broken. `src/tests.rs` pastes a key in many places and checks
  this. Add a case there for each new field.
- Rules about what can be sent, such as addresses and headers, belong to
  `OpenAiCompatibleSettings::validate`. Rules about the file belong in `src/file.rs`.
- Never write to a file that exists. The user owns it.
- If you add a field, explain it in `src/template.toml`. Optional fields appear there as comments, and
  a test enables them.
- Reading the environment is an argument of the functions inside the crate, because tests cannot
  change the real one safely.

## Tests

`src/tests.rs` covers the rules without a disk. `tests/config_file.rs` uses real files, in the directory
that Cargo provides for tests.
