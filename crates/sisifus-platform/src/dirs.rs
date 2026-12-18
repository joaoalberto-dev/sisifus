use std::path::{Path, PathBuf};

use directories::{BaseDirs, ProjectDirs};

/// Where the application keeps its files, following the conventions of the system.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppDirs {
    config: PathBuf,
    data: PathBuf,
}

/// The system did not report a home directory for the current user.
#[derive(Debug, thiserror::Error)]
#[error("could not determine the home directory of the current user")]
pub struct NoHomeDirectoryError;

impl AppDirs {
    /// Finds the directories. Does not create them.
    ///
    /// # Errors
    ///
    /// Fails if the current user has no home directory.
    pub fn discover() -> Result<Self, NoHomeDirectoryError> {
        let dirs = ProjectDirs::from("", "", "sisifus").ok_or(NoHomeDirectoryError)?;
        Ok(Self {
            config: dirs.config_dir().into(),
            data: dirs.data_dir().into(),
        })
    }

    /// Returns the directory for files the user edits.
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// Returns the directory for files the application writes, such as session logs.
    pub fn data(&self) -> &Path {
        &self.data
    }
}

/// The home directory of the current user, or `None` if the system reports none.
pub fn home_dir() -> Option<PathBuf> {
    BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directories_are_absolute_and_belong_to_the_application() {
        let dirs = AppDirs::discover().unwrap();
        for dir in [dirs.config(), dirs.data()] {
            assert!(dir.is_absolute());
            assert!(dir.to_string_lossy().contains("sisifus"));
        }
    }
}
