//! Links for tests of other crates, which may not contain conditions on the operating system.
//! Built only for tests and with the feature `test-support`.

use std::{io, path::Path};

/// Makes `link` point to the directory `target`: a symbolic link on Linux and macOS, a
/// junction on Windows, which needs no privilege.
///
/// # Errors
///
/// Fails if the link cannot be created. Callers should fail too, never skip a test.
pub fn link_directory(target: &Path, link: &Path) -> io::Result<()> {
    system_link_directory(target, link)
}

/// Makes `link` point to the file `target`, with a symbolic link.
///
/// # Errors
///
/// Fails if the link cannot be created. On Windows this needs the privilege to create
/// symbolic links, or developer mode.
pub fn link_file(target: &Path, link: &Path) -> io::Result<()> {
    system_link_file(target, link)
}

#[cfg(unix)]
fn system_link_directory(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(unix)]
fn system_link_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn system_link_directory(target: &Path, link: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    // `mklink` is built into cmd. With `/S`, cmd strips exactly the outer quotes and takes
    // the rest literally. Paths cannot contain `"` on Windows.
    let output = std::process::Command::new("cmd")
        .args(["/D", "/S", "/C"])
        .raw_arg(format!(
            "\"mklink /J \"{}\" \"{}\"\"",
            link.display(),
            target.display()
        ))
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "mklink /J failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

#[cfg(windows)]
fn system_link_file(target: &Path, link: &Path) -> io::Result<()> {
    std::os::windows::fs::symlink_file(target, link)
}
