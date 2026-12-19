
<p align="center">
  <img width="280" height="280" alt="An AI harness" src="https://github.com/user-attachments/assets/681c6118-0c39-44b1-b9d4-e034f061083c" />
</p>

# Sisifus

An AI harness in Rust: a loop that talks to a language model and runs the tools it requests, with
a desktop interface built on [GPUI](https://gpui.rs). It targets Windows, macOS and Linux.

This is an early version. It talks to real models through [OpenRouter](https://openrouter.ai) or
through [Ollama](https://ollama.com) on your machine. Its tools read the files of the project, never
outside it, and skip what `.gitignore` excludes and files that may hold keys, such as `.env`. The
model can also edit a file or create a new one, with the same limits: each change is shown first,
in the window or in the terminal, and is made only if you allow it. No tool runs anything.

## Requirements

Install [rustup](https://rustup.rs). It reads `rust-toolchain.toml` and installs the right version
of Rust on the first build. Then install what GPUI needs on your system.

**Linux** (Debian and Ubuntu; for Fedora and Arch, see the
[GPUI documentation](https://github.com/zed-industries/gpui/blob/v0.3.0/docs/src/platforms/linux.md)):

```sh
sudo apt update
sudo apt install build-essential pkg-config libfontconfig-dev \
  libwayland-dev libxkbcommon-dev libxcb1-dev libxkbcommon-x11-dev libvulkan1
```

The window also needs a Vulkan or OpenGL driver. `mesa-vulkan-drivers` includes one that works
without a GPU.

**macOS:** install the full [Xcode](https://developer.apple.com/xcode/), not only the command line
tools, because GPUI compiles Metal shaders during the build. Select it and check that the compiler
is available:

```sh
sudo xcode-select --switch /Applications/Xcode.app/Contents/Developer
xcrun --sdk macosx metal --version
```

If the last command fails, run `xcodebuild -downloadComponent MetalToolchain`.

**Windows:** install "Desktop development with C++" from the
[Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/), including
a Windows 10 or 11 SDK.

## Run

The commands are the same on every system.

```sh
cargo run -p sisifus-ui                    # opens the window
cargo run -p sisifus-cli -- "Hello there"  # sends one message and logs what happens
```

Both need a model first: see the next section.

The tools read one project, its root. By default it is the current directory; choose another with
`--root DIR` in the CLI, or as the argument of the window: `sisifus-ui DIR`. Your home directory,
the root of a disk and the directories of Sisifus are refused, so as not to expose everything. The
window then still opens, without file tools, and says why; the CLI stops.

In the window, Enter sends the message and Esc cancels the reply. When the model wants to change a
file, the change appears under its tool call: Cmd+Enter (macOS) or Ctrl+Enter allows it, and Esc
refuses it. Cmd+Q (macOS) or Ctrl+Q quits.

`sisifus-cli` asks on the terminal, and only `y` or `yes` allows the change. When its input or its
error output is not a terminal, nobody can answer, so the model is not offered the tools that write.
`RUST_LOG` selects what is logged, for example `RUST_LOG=debug`.

Each run creates a file with everything that happened in the session:

| System  | Directory                                                |
| ------- | -------------------------------------------------------- |
| Linux   | `~/.local/share/sisifus/sessions`                        |
| macOS   | `~/Library/Application Support/sisifus/sessions`         |
| Windows | `%APPDATA%\sisifus\data\sessions`                        |

## Install

To use Sisifus outside this repository, install both binaries with `make`:

```sh
make install    # installs sisifus-cli and sisifus-ui; run it again to update
make uninstall  # removes them, but keeps settings, keys and sessions
```

They go to Cargo's `bin` directory, usually `~/.cargo/bin`, which rustup adds to the `PATH`. Without
`make`, run the `cargo install` commands in the [`Makefile`](Makefile).

## Choose a model

The first run creates `config.toml` and says where it is. Its comments explain every
field. It already has OpenRouter and Ollama, but no model, because you have to choose one.

| System  | Configuration                                         | Saved keys                                                 |
| ------- | ----------------------------------------------------- | ---------------------------------------------------------- |
| Linux   | `~/.config/sisifus/config.toml`                       | `~/.local/share/sisifus/credentials.json`                  |
| macOS   | `~/Library/Application Support/sisifus/config.toml`   | `~/Library/Application Support/sisifus/credentials.json`   |
| Windows | `%APPDATA%\sisifus\config\config.toml`                | `%APPDATA%\sisifus\data\credentials.json`                  |

**OpenRouter** needs a [key](https://openrouter.ai/settings/keys), and has
[free models](https://openrouter.ai/models?q=free). Put the name of a model in `default_model`, and
save the key:

```sh
cargo run -p sisifus-cli -- auth set openrouter     # asks for the key without showing it
cargo run -p sisifus-cli -- auth remove openrouter  # removes it
```

The key is saved without encryption, in a file that other users of the computer cannot read. If the
environment variable `OPENROUTER_API_KEY` exists, it is used instead. Never write the key in
`config.toml`.

**Ollama** needs no key. `ollama list` shows the models that you have.

The window reads the configuration when it opens, so open it again after a change. It always uses the
default provider and model. In the terminal, options choose others for one message:

```sh
cargo run -p sisifus-cli -- --provider ollama --model qwen3:4b "Hello there"
```

### Good to know

- **Privacy:** the whole conversation, including what tools return, is sent to the provider. With
  Ollama on your machine, it stays there. Before the conversation, Sisifus also sends a short text with
  the name of the project folder (not its full path), your operating system and the date.
- **Busy models:** free models are often overloaded. Sisifus tries up to 5 times and says so each time.
  If that is not enough, choose another model.
- **Models without tools:** OpenRouter says which models support tools, and Sisifus then offers none
  to the others. Ollama does not say it, and refuses the request. Set `tools = false` for that model
  in `config.toml`.
- **First message:** Sisifus reads the list of models of the service before it, which can take a moment.
  If the file sets `tools` for the model, this is skipped.
- **Models that reason:** Sisifus does not send the earlier reasoning back with the result of a tool.
  Some models may refuse tools because of that, or use them worse.
- **Long conversations:** Ollama forgets the oldest messages without saying so when the conversation
  does not fit. Its limit can be as low as 4,096 tokens. The environment variable
  `OLLAMA_CONTEXT_LENGTH` of the Ollama server changes it. OpenRouter removes text from the middle for
  models with a limit of 8,192 tokens or less, and reports an error for the others.

## Development tools

`cargo xtask ci` runs everything that CI runs. It needs
[cargo-nextest](https://nexte.st) and [cargo-deny](https://embarkstudios.github.io/cargo-deny/):

```sh
cargo install --locked cargo-nextest@0.9.154 cargo-deny@0.22.3
```

With [mise](https://mise.jdx.dev), `mise install` installs both, and Rust, in the right versions.

## Learn more

- [`ARCHITECTURE.md`](ARCHITECTURE.md): how the program works.
- [`AGENTS.md`](AGENTS.md): the rules for changing it, for people and agents.
- [`docs/adr/`](docs/adr/): why it is the way it is.

## License

[Apache License 2.0](LICENSE). `crates/sisifus-ui/src/text_input.rs` is adapted from an example in
GPUI, which has the same license.
