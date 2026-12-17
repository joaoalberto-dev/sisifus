# sisifus-config

Reads `config.toml`, saves keys in `credentials.json`, and builds the chosen provider with its key. The
reasons are in `docs/adr/0010-configuration-file.md` and `docs/adr/0011-saved-keys.md`. Only
`sisifus-cli` uses this crate so far.

## Dependencies

- **May use:** `sisifus-core`, `sisifus-providers` and `sisifus-platform`. The caller chooses the
  directories.
- **Must not use:** tools, the store or the binaries.

## Patterns

- Never put a rejected value in an error, and never keep the error of a parser: both may
  contain a key. State the rule that was broken. `src/tests.rs` pastes a key in many places and checks
  this. Add a case there for each new field.
- Rules about what can be sent, such as addresses and headers, belong to
  `OpenAiCompatibleSettings::validate`. Rules about the file belong in `src/file.rs`.
- Never change a `config.toml` that exists. The user owns it.
- Write `credentials.json` only with `write_private`, and never when it cannot be read: it may have keys
  that the user still wants.
- Keep a key in a `SecretString`. Call `expose_secret` only to check it or to write the file.
- If you add a field, explain it in `src/template.toml`. Optional fields appear there as comments, and
  a test enables them.
- Reading the environment is an argument of the functions inside the crate, because tests cannot
  change the real one safely.

## Tests

`src/tests.rs` covers the rules, and what needs a false environment. `tests/config_file.rs` uses only what
is public, with real files.
