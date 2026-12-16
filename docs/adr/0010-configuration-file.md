# 0010. Read the configuration from a TOML file, in its own crate

- Status: Accepted
- Date: 2026-12-16

## Context

Both binaries need to know which providers exist, how to reach them and which model to use, on
three operating systems. This information comes from the user, who edits it by hand, and who may
also share it or show it to others. It must therefore not contain keys. People paste keys in the
wrong place anyway, and a program that prints the rejected line has then leaked one.

## Decision

There is one file, `config.toml`, in the configuration directory of the system.

- **Sisifus creates it and never changes it.** The first version is
  `crates/sisifus-config/src/template.toml`, whose comments explain each field.
- **It is strict.** An unknown field is an error, because a misspelled one would otherwise have no
  effect without anyone knowing. Every provider is checked, even those that are not used.
- **It has a version.** `schema_version` is read before anything else, so that a file for another
  version gives a clear error.
- **It has no keys.** `api_key` names the environment variable that may hold the key.
- **Errors never repeat a rejected value.** They give the line or the position of the provider, and
  a fixed text for the rule. The error of the TOML parser is discarded, because it quotes the file.

A new crate, `sisifus-config`, reads the file and builds the provider. The dependency table in
[ADR 0001](0001-workspace-structure.md) says what it may use.

This adds the dependency `toml`, which was already compiled as part of GPUI.

## Alternatives considered

- **The key in the file.** Simple, but it leaks through backups, screenshots and shared files.
- **JSON.** It has no comments, and the file has to explain itself.
- **The code in each binary.** The rules that protect a key would exist twice and could diverge.
  ADR 0001 rejected a crate shared by the binaries when they had ten lines in common. This is much
  more than that.
- **The code in `sisifus-providers`.** An adapter should receive its settings without knowing where
  they came from.
- **Showing the message of the parser.** It is more precise, but it can contain a key.

## Consequences

- The first start always needs an edit, because no model is chosen in advance. Models come and go,
  so a name in the code would become wrong.
- The message for a mistake in the format gives the line, but not which field is wrong.
- `id` and `default_model` are shown by design, so a key pasted there can appear on the screen.
