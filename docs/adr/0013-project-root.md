# 0013. Confine file tools to the project root

- Status: Proposed
- Date: 2026-12-17

Draft from [plan 0002](../plans/0002-read-files.md). It becomes Accepted in the steps of that plan that
implement each part.

## Context

Tools that read files let the model answer questions about a project. The model chooses the paths,
and its choices can be steered by what it reads ([ADR 0005](0005-tool-permissions.md)). A path can
leave a directory in many ways: `..`, an absolute path, a symbolic link, a Windows junction, a UNC
path, a drive-relative path such as `C:x`, an alternate data stream such as `file.txt:hidden`, or a
device name such as `CON`. Some of these exist only on one system, and code for another system is
not compiled on yours ([ADR 0007](0007-cross-platform-strategy.md)).

Inside a project there are also files that must never reach a model: `.env`, private keys, and the
keys and session logs of Sisifus itself.

## Decision

**A project root**, chosen by the user: `--root` in the CLI, the first argument of the window, or the
current directory. The root of a file system, the home directory, and any directory that contains or
is inside the configuration or data directory of Sisifus are refused.

**`ProjectRoot` in `sisifus-platform`** is the only code that turns a path written by the model into
a path on disk. It refuses, on every system, empty paths, NUL bytes, absolute and drive-relative
forms, UNC and `\\?\` prefixes, `..`, components with `:` and Windows device names. It then
canonicalizes the path, which resolves links, junctions and the case of names, and requires the
result to be inside the canonical root. Its tests run on the three systems in CI. Paths are shown to
the model only relative to the root, with `/`.

**`ProjectFiles` in `sisifus-tools`** is the only way tools reach the disk, and it applies everything
every read tool needs: the root, the sensitive files, ignored files, limits and cancellation.
[ADR 0012](0012-tool-contract.md) explains how tools are kept from going around it.

**Sensitive files are refused**, from a fixed list: anything inside the directories of Sisifus,
`credentials.json`, `.env` and `.env.*` without exceptions,
`.git/`, the credential directories and files of common tools (`.ssh/`, `.gnupg/`, `.aws/`, `.azure/`,
`.kube/`, `.docker/config.json`, `.netrc`, `.npmrc`, `.pypirc`), private SSH keys, and `*.pem`, `*.key`,
`*.p12`, `*.pfx`, `*.jks`, `*.keystore`. Matching uses the canonical path, ignores ASCII case and
trailing dots and spaces. Reading one fails with a message that names the rule; listings and searches
leave them out and say how many.

**Ignored files are refused like sensitive ones**, to err on the side of safety: what a user keeps out
of their repository is where local secrets usually are. Reading one fails; listings and searches leave
them out and count them. The rules are `.gitignore` at every level, `.git/info/exclude`, `.ignore`
and the user's global Git ignore file, and they apply even without Git. Tests turn off the global
file. Links are not followed while walking.

The checks run in a fixed order: the limit of the root, the sensitive list, the ignore rules.

**The root is recorded** as the first record of the session log, `session_started`, with its
canonical path, or `null` when it was refused. A root that is not valid UTF-8 is refused. The log
stays private to the user and already holds what tools read, and the model never sees the root.

**Limits:** at most 32 KiB per result; binary files, detected by a NUL byte in the first 8 KiB, are
refused; text is read as UTF-8, with invalid bytes replaced and a note; searches skip files over
4 MiB and stop after 30 seconds. Blocking work runs off tokio's worker threads and stops soon after
the turn is cancelled.

This adds the dependencies `ignore` and `globset` (Unlicense OR MIT), from ripgrep, because Git's
ignore rules are too subtle to copy partly, and `regex` (MIT OR Apache-2.0), already compiled by GPUI,
whose searches take linear time, so a pattern from the model cannot hang a search.

## Alternatives considered

- **Check paths in each tool.** One forgotten check is enough to leak a file.
- **Check paths in the policy.** The policy and the tool would resolve the path separately and could
  disagree.
- **Only text checks, without canonicalizing.** Links and junctions would escape.
- **Accept absolute paths inside the root.** They bring UNC paths and drive letters into play, and
  tools never show one, so the model has no reason to write them.
- **Let the user write the sensitive list.** Protects only those who write it. A configurable list can
  later add to the fixed one, never remove from it.
- **Hide sensitive files as if they did not exist.** The model would guess, or insist.
- **Our own `.gitignore` parser.** It would show files the user excluded, or hide files they did not.

## Consequences

- A link inside the project that points outside it cannot be followed, even when the user meant it.
- A hard link inside the project to a file outside cannot be detected. Creating one needs write
  access to the project.
- A link could change between the check and the opening of a file. Only another program can do this
  while tools only read. The plan that adds editing must close it.
- The sensitive list protects conventions, not secrets in arbitrary files.
- Generated code and build output, usually ignored, cannot be read even when they are the answer.
- With the global ignore file, the same project can show different files on two machines.
- Everything a tool reads goes to the service that runs the model, and into the session log.
