# 0013. Confine file tools to the project root

- Status: Accepted
- Date: 2026-12-18

From plan 0002, deleted when it was done; its last version is
`git show a3cb086:docs/plans/0002-read-files.md`. Accepted with its step 2, which built `ProjectRoot`.
Its last steps built the four file tools, and CI confirmed them on Windows, macOS and Linux.

Note, 2026-12-19 (plan 0004, step 5): `ProjectWriter` narrows the race listed under
"Consequences", where a link changes between the check and the use of a path. Just before it
renames a temporary file over its target, it resolves the directory of the target again and stops
if the result changed. It creates missing directories one at a time and checks each one the same
way. The short window between that last check and the rename remains.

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
is inside the configuration or data directory of Sisifus are refused. Without an accepted root the
session has no file tools: the CLI fails before it creates a session log, and the window opens with a
notice that says why and how to start it with a folder.

**`ProjectRoot` in `sisifus-platform`** is the only code that turns a path written by the model into
a path on disk. It refuses, on every system, NUL bytes, absolute and drive-relative forms, UNC and
`\\?\` prefixes, `..`, components with `:`, components that end with a dot or a space, and Windows
device names. `""` and `"."` name the root. It then canonicalizes the path, which resolves links,
junctions, 8.3 short names and the case of names, and requires the result to be inside the
canonical root. Its tests run on the three systems in CI, which showed that canonicalization gives the
case of the names on disk on macOS and Windows, and that the Windows runner can create file links.
Paths are shown to the model only relative to the root, with `/`, and an error never shows an
absolute path the model did not write. A network path is refused from its text, never looked up,
because on Windows looking it up may send the user's credentials to the server.

Correction, from [ADR 0014](0014-tell-the-model-the-project-name.md): a path may also start with the
last name of the root, such as `sisifus/README.md`, when the root holds no entry with that name. The
name is removed before the checks above, which apply to the rest unchanged.

**`ProjectFiles` in `sisifus-tools`** is the only way tools reach the disk, and it applies everything
every read tool needs: the root, the sensitive files, ignored files, limits and cancellation.
[ADR 0012](0012-tool-contract.md) explains how tools are kept from going around it.

**Sensitive files are refused**, from a fixed list, at any depth: anything inside the directories of
Sisifus (defense in depth, since refused roots already keep them out), `credentials.json`, `.env`,
`.env.*` and `.envrc` without exceptions, `.git/` and `.git-credentials`, the credential directories
and files of common tools (`.ssh/`, `.gnupg/`, `.aws/`, `.azure/`, `.kube/`, `.docker/config.json`,
`.netrc`, `.npmrc`, `.pypirc`, `.pgpass`, `.htpasswd`, `.vault-token`, `.terraformrc`, `*.tfvars`),
private SSH keys, and `*.pem`, `*.key`, `*.p12`, `*.pfx`, `*.jks`, `*.keystore`, `*.kdbx`. Matching uses
the canonical path and ignores ASCII case. Reading one fails with a message that names the rule;
listings and searches leave them out and say how many.

**Ignored files are refused like sensitive ones**, to err on the side of safety: what a user keeps out
of their repository is where local secrets usually are. Reading one fails; listings and searches leave
them out and count them. The rules are `.gitignore` at every level, `.git/info/exclude`, `.ignore`
and the user's global Git ignore file, and they apply even without Git. Tests turn off the global
file. Links are not followed while walking. To decide whether one path is ignored, `read_file` asks the
same walker, restricted to the path's ancestors, so that precedence and the case of names on disk are
handled in one place, and a path the walker does not yield is refused. `list_directory`, `find_files`
and `search_text` start the same walker at the root, so a file is listed, found or searched exactly
when `read_file` accepts it; tests check this in both directions.

The checks run in a fixed order: the limit of the root, the sensitive list, the ignore rules.

**The root is recorded** as the first record of the session log, `session_started`, with its
canonical path, or `null` when it was refused. A root that is not valid UTF-8 is refused. The log
stays private to the user and already holds what tools read, and the model never sees the root.
Correction, from [ADR 0014](0014-tell-the-model-the-project-name.md): the model is told the last
name of the root, never the rest of its path.

**Limits:** at most 32 KiB per result; binary files, detected by a NUL byte in the first 8 KiB, are
refused; text is read as UTF-8, with invalid bytes replaced and a note; searches skip files over
4 MiB, and every walk stops after 30 seconds. Blocking work runs off tokio's worker threads and stops
at its next check of a `CancellationToken` after the turn is cancelled. The limit is per result, so
models with a context window under about 16,000 tokens are not supported by these tools.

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
- Generated code, build output and dependencies, usually ignored (`target/`, `node_modules/`,
  `dist/`, vendored sources), cannot be read even when they are the answer.
- Names that Windows reserves for devices, such as `aux.c` or `con.go`, are refused on every system,
  so that the behavior is the same and testable everywhere.
- With the global ignore file, the same project can show different files on two machines.
- Everything a tool reads goes to the service that runs the model, and into the session log.
