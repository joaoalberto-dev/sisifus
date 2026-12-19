//! The Unix mode of a file, for tests of other crates, which may not contain conditions on
//! the operating system. Built only for tests and with the feature `test-support`.

use std::{io, path::Path};

/// Sets the permission bits of a file on Unix, such as `0o751`. Does nothing elsewhere,
/// where files have no mode.
///
/// # Errors
///
/// Fails if the permissions cannot be set.
pub fn set_unix_mode(path: &Path, mode: u32) -> io::Result<()> {
    system_set_mode(path, mode)
}

/// The permission bits of a file on Unix, such as `0o644`, or `None` elsewhere.
///
/// # Errors
///
/// Fails if the file cannot be read.
pub fn unix_mode(path: &Path) -> io::Result<Option<u32>> {
    system_mode(path)
}

#[cfg(unix)]
fn system_set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(unix)]
fn system_mode(path: &Path) -> io::Result<Option<u32>> {
    use std::os::unix::fs::PermissionsExt;

    Ok(Some(std::fs::metadata(path)?.permissions().mode() & 0o7777))
}

#[cfg(not(unix))]
fn system_set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

#[cfg(not(unix))]
fn system_mode(path: &Path) -> io::Result<Option<u32>> {
    // Read it anyway, so that a missing file fails on every system.
    std::fs::metadata(path).map(|_| None)
}
