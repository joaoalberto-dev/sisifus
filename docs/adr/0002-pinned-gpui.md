# 0002. Pin GPUI exactly and upgrade it deliberately

- Status: Accepted
- Date: 2026-12-15

## Context

GPUI is the UI framework of the Zed editor. Zed publishes it to crates.io from
<https://github.com/zed-industries/gpui>. It has not reached 1.0, and its releases contain
breaking changes. Much of what is written about it online describes older versions.

Version 0.3.0 is split in two: `gpui` has the UI types, and `gpui_platform` connects them to
the operating system. An application needs both to open a window.

GPUI has no text field. Its repository has an example of one.

## Decision

- `gpui` and `gpui_platform` are pinned to the same exact version (`=0.3.0`) in the root
  `Cargo.toml`. Forks are not used.
- `gpui_platform` enables `font-kit` (without it, macOS draws no text), `wayland` and `x11`
  (without one of them, Linux opens no window).
- The text field in `crates/sisifus-ui/src/text_input.rs` is adapted from the example
  `input.rs` of the pinned version. The file keeps the attribution that its license, Apache
  2.0, requires.
- `unicode-segmentation` is a dependency of `sisifus-ui`, so that the cursor moves over whole
  characters as people see them, such as an accented letter or an emoji. The GPUI example
  uses it for the same purpose, and GPUI already depends on it.

To upgrade, in a pull request that does nothing else:

1. Read the release notes of every version in between.
2. Change both versions together.
3. Compare `text_input.rs` with the example of the new version.
4. Read the `AGENTS.md` and the skills of the GPUI repository at the new tag.
5. Run `cargo xtask ci`, and open the window on every system you can.

## Alternatives considered

- **A version range.** `cargo update` could then break the build or, worse, the behavior.
- **A Git dependency on the main branch.** More recent, but every commit can break, and
  `deny.toml` only accepts crates.io.
- **Community forks.** They move on their own schedule and may diverge from the official API.
- **A component library.** It would add a large dependency, tied to its own choice of GPUI
  version, for a single text field.

## Consequences

- Fixes in GPUI arrive only when someone upgrades.
- The documentation that matters is the one of the pinned version: use the tag `v0.3.0` in
  the repository and `docs.rs/gpui/0.3.0`.
- We maintain a text field. It has one line and no undo.
