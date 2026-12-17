# 0011. Save keys in a file that only the user can read

- Status: Accepted
- Date: 2026-12-16

## Context

Services such as OpenRouter need a key, and `config.toml` must not contain it
([ADR 0010](0010-configuration-file.md)). An environment variable is enough for a terminal. A program
opened from the macOS Finder or from a Linux menu, however, may not see the variables of the shell, so
the window would not find the key.

Every system has a keychain, but on Linux it is a separate service. Headless machines and WSL usually
do not have one.

## Decision

Keys are saved in `credentials.json`, in the data directory of the system:

```json
{"schema_version":1,"keys":{"openrouter":"<key>"}}
```

- **The file is not encrypted.** Other users of the computer cannot read it: its mode is 0600 on Linux
  and macOS, and on Windows it has the permissions of the user's profile.
- **It is replaced at once**, so that a crash cannot leave half a file.
  `sisifus_platform::write_private` does this, and creates the file with its final permissions.
- **The environment variable named in `config.toml` comes first.** A script can then choose a key
  without changing the saved one. The file is not even read in that case.
- **It is strict.** A damaged file, or one of another version, is an error that asks the user to
  delete it. It is never overwritten, because it may still have keys that the user wants.

This adds the dependency `tempfile`, which was already in `Cargo.lock`. Creating a private file and
replacing another with it needs different code on each system, and a mistake there exposes a key.

`sisifus-cli auth set` asks for the key. It never accepts one as an argument, because other programs
can see arguments and shells save them. This adds the dependency `rpassword`, which reads a line from
the terminal without showing it. Our own code would need `unsafe` calls to each system, which this
workspace denies.

## Alternatives considered

- **Only environment variables.** They do not work for a window that was not opened from a shell.
- **Only the keychain.** It is missing on headless Linux and on WSL.
- **The keychain, with this file where there is none.** It protects better where it exists, but is a
  second mechanism to test on three systems. It can be added later without changing `config.toml`.
- **SQLite.** A large dependency for a few keys.
- **Encrypting the file.** Without asking for a password each time, the program would have to keep the
  password next to the file. That hides the keys without protecting them.

## Consequences

- Any program that the same user runs can read the keys. So can anyone who gets the disk or a backup,
  if they are not encrypted.
- On Windows, a company can configure profiles to be copied to a server. The file goes with them.
- Two commands that save keys at the same moment can lose one of the changes. A person types these
  commands, so this is accepted.
- Deleting the file removes all keys.
