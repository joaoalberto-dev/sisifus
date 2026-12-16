//! Everything that differs between operating systems.
//!
//! This is the only crate where `cfg(target_os)`, `cfg(unix)` and `cfg(windows)` may
//! appear; `cargo xtask check-cfg` enforces it. Other crates call the functions here and
//! stay identical on every system.

mod dirs;
mod shell;

pub use dirs::{AppDirs, NoHomeDirectoryError};
pub use shell::shell_command;
