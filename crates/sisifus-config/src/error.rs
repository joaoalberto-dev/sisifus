use std::{io, path::PathBuf};

use sisifus_providers::SettingsError;

/// Why the configuration cannot be used.
///
/// The messages are for the user, and say what to do. They never contain a rejected value,
/// because it may be a key in the wrong place. For the same reason, the error of the TOML
/// parser, which quotes the file, is not kept.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// The file did not exist and could not be created.
    #[error("could not create {}: {reason}", path.display())]
    Create {
        /// The file.
        path: PathBuf,
        /// What the system said.
        reason: io::Error,
    },
    /// The file could not be read.
    #[error("could not read {}: {reason}", path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// What the system said.
        reason: io::Error,
    },
    /// A file could not be written.
    #[error("could not write {}: {reason}", path.display())]
    Write {
        /// The file.
        path: PathBuf,
        /// What the system said.
        reason: io::Error,
    },
    /// The file with the saved keys is damaged or belongs to another version.
    #[error("{} cannot be read. Delete it and save the keys again.", path.display())]
    Credentials {
        /// The file.
        path: PathBuf,
    },
    /// The file is not TOML, or a field is missing, unknown or of the wrong type.
    #[error(
        "{}, line {line}: not valid. Check that no field is missing or misspelled, and the type \
         of each value. A key does not go in this file: save it with \"sisifus-cli auth set\".",
        path.display()
    )]
    Syntax {
        /// The file.
        path: PathBuf,
        /// The line where the problem was noticed, starting at 1.
        line: usize,
    },
    /// The file was written for another version of this program.
    #[error(
        "{} uses schema version {found}, but this program only understands version {}.",
        path.display(),
        crate::file::SCHEMA_VERSION
    )]
    Version {
        /// The file.
        path: PathBuf,
        /// The version in the file.
        found: i64,
    },
    /// A value breaks a rule that concerns the whole file.
    #[error("{}: {rule}.", path.display())]
    File {
        /// The file.
        path: PathBuf,
        /// The rule.
        rule: &'static str,
    },
    /// A value of one provider breaks a rule.
    #[error("{}, provider {position}: {rule}.", path.display())]
    Provider {
        /// The file.
        path: PathBuf,
        /// The position of the provider in the file, starting at 1. Its id may be what is
        /// wrong.
        position: usize,
        /// The rule.
        rule: String,
    },
    /// The selected provider is not in the file.
    #[error("{} has no provider with that id. Available: {}.", path.display(), available.join(", "))]
    UnknownProvider {
        /// The file.
        path: PathBuf,
        /// The ids in the file.
        available: Vec<String>,
    },
    /// Neither the user nor the file chose a model.
    #[error(
        "No model selected for provider \"{provider}\". Set default_model in {}.",
        path.display()
    )]
    NoModel {
        /// The file.
        path: PathBuf,
        /// The id of the provider.
        provider: String,
    },
    /// The provider needs a key and there is none.
    #[error(
        "Provider \"{provider}\" needs a key. Save it with \"sisifus-cli auth set {provider}\", \
         or set the environment variable {variable}."
    )]
    MissingKey {
        /// The id of the provider.
        provider: String,
        /// The environment variable that may hold the key.
        variable: String,
    },
    /// There is a key, but it cannot be sent.
    #[error(
        "The key of provider \"{provider}\" is not valid: it is empty or has characters that \
         cannot be sent.{origin}"
    )]
    InvalidKey {
        /// The id of the provider.
        provider: String,
        /// Where the key came from.
        origin: KeyOrigin,
    },
    /// Both the model and the key are missing, as on a first start.
    #[error("{0}\n{1}")]
    Both(Box<ConfigError>, Box<ConfigError>),
    /// The provider could not be prepared, although its settings are valid.
    #[error("could not prepare provider \"{provider}\": {reason}")]
    Connect {
        /// The id of the provider.
        provider: String,
        /// What went wrong.
        reason: SettingsError,
    },
}

/// Where a key came from, so that the user knows what to correct.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyOrigin {
    /// The environment variable with this name.
    Environment(String),
    /// The file with the saved keys.
    Saved,
    /// The user has just entered it.
    Entered,
}

impl std::fmt::Display for KeyOrigin {
    /// Writes a sentence that continues the message of the error.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Environment(name) => {
                write!(f, " It came from the environment variable {name}.")
            }
            Self::Saved => f.write_str(" It is a saved key."),
            Self::Entered => Ok(()),
        }
    }
}
