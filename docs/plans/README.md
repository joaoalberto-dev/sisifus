# Feature plans

A feature that takes more than one small pull request starts as a plan in this directory,
written and reviewed before the code. Finding a wrong assumption in a page of text is cheaper
than finding it in an implementation.

| Plan | Status |
| --- | --- |
| [0002. Read files of the project, and a contract for every tool](0002-read-files.md) | In progress: steps 1 and 2 of 8 done |

The next one is number 0003.

## Writing a plan

Create `docs/plans/NNNN-short-title.md`, with the next free number. Whoever implements it may be
a person or an agent with no other context, so the plan must be complete on its own. It contains:

- **Goal:** what a user can do afterwards, and why it matters.
- **Current state:** the files and types involved, as they are now.
- **Design:** the types, the flow, and which crate each part belongs to.
- **Steps:** a list of small pull requests, each of which leaves `cargo xtask ci` passing.
- **Verification:** the tests to write and what to try by hand.
- **Out of scope:** what the plan leaves out on purpose.

## Plans and other documents

- A decision that will outlive the feature goes into an ADR in `docs/adr/`.
- `ARCHITECTURE.md` and the `AGENTS.md` files describe the code as it is. This directory is the
  only place for intentions.
- Delete a plan when it is done. Git keeps it, and an old plan can be mistaken for a
  description of the code.
