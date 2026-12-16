# Sisifus

An AI harness in Rust: a loop that talks to a language model and runs the tools it requests, with
a desktop interface built on [GPUI](https://gpui.rs). It targets Windows, macOS and Linux.

This is the skeleton of the project. The loop, the interface, the session log and the permission
checks work, but the model is fake: it plays back a fixed script. Nothing connects to the network.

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
cargo run -p sisifus-cli -- "Hello there"  # runs one turn and logs its events
```

In the window, Enter sends the message and Esc cancels the reply. Cmd+Q (macOS) or Ctrl+Q quits.
`RUST_LOG` selects what is logged, for example `RUST_LOG=debug`.

Each run creates a file with everything that happened in the session:

| System  | Directory                                                |
| ------- | -------------------------------------------------------- |
| Linux   | `~/.local/share/sisifus/sessions`                        |
| macOS   | `~/Library/Application Support/sisifus/sessions`         |
| Windows | `%APPDATA%\sisifus\data\sessions`                        |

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
