//! Everything that differs between operating systems.
//!
//! This is the only crate where `cfg(target_os)`, `cfg(unix)` and `cfg(windows)` may
//! appear; `cargo xtask check-cfg` enforces it. Other crates call the functions here and
//! stay identical on every system.

mod dirs;
#[cfg(any(test, feature = "test-support"))]
mod link;
#[cfg(any(test, feature = "test-support"))]
mod mode;
mod private_file;
mod project_root;
mod shell;
mod system;

pub use dirs::{AppDirs, NoHomeDirectoryError, home_dir};
#[cfg(any(test, feature = "test-support"))]
pub use link::{link_directory, link_file};
#[cfg(any(test, feature = "test-support"))]
pub use mode::{set_unix_mode, unix_mode};
pub use private_file::write_private;
pub use project_root::{
    NewPath, PathError, ProjectPath, ProjectRoot, RefusedRoot, RootError, canonical_or_given,
    check_root,
};
pub use shell::shell_command;
pub use system::system_name;
