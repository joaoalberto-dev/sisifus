use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use tempfile::NamedTempFile;

/// Replaces a file that other users must not read, creating its directory if needed.
///
/// The file is replaced at once, so that a crash leaves the old content or the new one, and
/// never a part of it.
///
/// On Linux and macOS only the current user can read and write the file (mode 0600), even
/// if the old one had other permissions. On Windows it gets the permissions of its
/// directory, which inside the profile of the user exclude other users.
///
/// # Errors
///
/// Fails if the directory cannot be created, or if the file cannot be written or replaced.
/// The old file is then unchanged.
pub fn write_private(path: &Path, content: &[u8]) -> io::Result<()> {
    let directory = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(directory)?;
    // In the same directory, because a file can only be renamed within a disk. It is private
    // from the start, so there is no moment in which others could open it. If anything
    // below fails, it is removed.
    let mut file = NamedTempFile::new_in(directory)?;
    file.write_all(content)?;
    // Otherwise the new name could reach the disk before the content does.
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use tempfile::TempDir;

    use super::*;

    fn files_in(directory: &Path) -> Vec<PathBuf> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect()
    }

    #[test]
    fn creates_the_directory_and_replaces_the_file() {
        let scratch = TempDir::new().unwrap();
        let directory = scratch.path().join("missing").join("directories");
        let path = directory.join("secret");

        write_private(&path, b"a long first version").unwrap();
        write_private(&path, b"second").unwrap();

        assert_eq!(fs::read(&path).unwrap(), b"second");
        assert_eq!(files_in(&directory), [path]);
    }

    #[test]
    fn a_failure_leaves_nothing_behind() {
        let scratch = TempDir::new().unwrap();
        // A directory cannot be replaced by a file.
        let path = scratch.path().join("secret");
        fs::create_dir_all(path.join("content")).unwrap();

        write_private(&path, b"new").unwrap_err();

        assert_eq!(files_in(scratch.path()), [path]);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let scratch = TempDir::new().unwrap();
        let path = scratch.path().join("secret");
        let mode = || fs::metadata(&path).unwrap().permissions().mode() & 0o777;

        write_private(&path, b"new").unwrap();
        assert_eq!(mode(), 0o600);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        write_private(&path, b"replaced").unwrap();
        assert_eq!(mode(), 0o600);
    }
}
