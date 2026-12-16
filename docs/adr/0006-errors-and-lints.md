# 0006. Enforce error handling and code quality with lints

- Status: Accepted
- Date: 2026-12-15

## Context

A panic in the turn loop loses the user's work. Rust makes panicking easy (`unwrap`) and
ignoring errors easy. Much of the code will be written by AI agents, each starting without
memory of earlier conventions. Rules that a tool checks work for everybody. Rules that live in
someone's head do not.

## Decision

**Errors**

- Library crates define their errors with `thiserror`, so that callers can tell them apart.
- `sisifus-cli`, `sisifus-ui` and `xtask` use `anyhow`, because they only report errors.
- A failure that the user should see as part of the conversation, such as a provider error, is
  an event and not an `Err`.

**Lints**, configured once in the root `Cargo.toml`:

- `unsafe`, `unwrap`, `panic!`, `todo!`, `unimplemented!`, `dbg!`, `println!`, `eprintln!` and
  holding a lock across an `await` are denied.
- `expect` is a warning, and CI turns warnings into errors.
- Public items need documentation (`missing_docs`), and items that are not reachable from
  outside must not be `pub` (`unreachable_pub`).
- An exception needs a reason in the attribute:
  `#[expect(clippy::expect_used, reason = "...")]`. `allow_attributes_without_reason` enforces
  it. Prefer `expect` to `allow`: it warns when the exception is no longer needed.
- Tests may use `unwrap`, `expect` and `panic!`, through `clippy.toml`. Clippy does not
  recognize helper functions in `tests/`, so those files declare the exception themselves.

**Output** goes through `tracing`, with a span for each turn (which names the session) and each
tool call. This is why the printing macros are denied.

**Toolchain.** `rust-toolchain.toml` pins one version of Rust, and `rust-version` declares the
same one as the minimum, because it is the only version that is tested.

**Dependencies** are declared in the root `Cargo.toml` and checked by `cargo deny`:

- Vulnerabilities, yanked versions and sources other than crates.io fail.
- Licenses must be in the list in `deny.toml`. Three crates under MPL-2.0 are accepted by name.
- Unmaintained crates fail only if a crate of this workspace depends on them directly. GPUI
  0.3.0 brings in five (`paste`, `ttf-parser`, `zbus_names`, `zvariant`, `zvariant_derive`)
  that cannot be replaced from here.
- Duplicate versions fail only for crates whose types cross our interfaces. GPUI's tree has
  many harmless duplicates.

A new dependency needs a justification in an ADR.

## Alternatives considered

- **Warnings without failing CI.** They accumulate until nobody reads them.
- **All pedantic lints of clippy.** Many are a matter of taste, and their exceptions would hide
  the important ones.
- **`anyhow` everywhere.** Callers could then not react to a specific error.

## Consequences

- Some code is longer, because it has to say what happens on failure.
- A new version of Rust can bring new lints, so upgrading it may require changes.
