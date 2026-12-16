use std::{io, path::PathBuf};

/// A session log could not be written or read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StoreError {
    /// The file system refused an operation.
    #[error("could not access {path}")]
    Io {
        /// The file or directory.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// An event could not be turned into JSON.
    #[error("could not serialize an event")]
    Serialize(#[source] serde_json::Error),
    /// A line is not a valid record.
    #[error("invalid record at {path}:{line}")]
    InvalidRecord {
        /// The log.
        path: PathBuf,
        /// The line, counted from 1.
        line: usize,
        /// The cause.
        source: serde_json::Error,
    },
    /// A record was written with a schema this version does not know.
    #[error(
        "{path}:{line} uses schema version {found}, but this program only understands versions up to {}",
        crate::SCHEMA_VERSION
    )]
    UnsupportedSchema {
        /// The log.
        path: PathBuf,
        /// The line, counted from 1.
        line: usize,
        /// The version found.
        found: u32,
    },
    /// An earlier write failed, so the last line may be incomplete and nothing can
    /// safely follow it.
    #[error("{path} is closed because an earlier write failed")]
    Closed {
        /// The log.
        path: PathBuf,
    },
}
