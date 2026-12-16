# sisifus-tools

The tools a session can use, the registry that finds them by name, and the policies that decide
whether they may run. Today the only tool is `echo`.

## Dependencies

- **May use:** `sisifus-core`, and `sisifus-platform` for anything that depends on the system.
- **Must not use:** providers, store or the binaries. A tool must not know who called it or where
  the session is saved.

## Patterns

- Arguments come from a model that may be manipulated by what it reads. Parse them into a struct
  with `#[serde(deny_unknown_fields)]`, and validate them before acting.
- A tool does not check permission itself. The session asks the policy first. See
  `docs/adr/0005-tool-permissions.md`.
- A tool is cancelled by dropping its future, so it must release everything on drop, including child
  processes.
- Return errors that help the model correct its request, without secrets in them.
- A policy denies when in doubt.

## Tests

Test each tool with invalid arguments. Test each policy with names that almost match.
