use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use sisifus_core::{EventSink, SessionEvent, SessionId, SinkError};

use crate::{
    StoreError,
    migrations::{SCHEMA_VERSION, migrate},
};

#[derive(Serialize)]
struct RecordRef<'a> {
    schema_version: u32,
    event: &'a SessionEvent,
}

/// The envelope is the same in every schema version; only `event` may change.
#[derive(Deserialize)]
struct Record {
    schema_version: u32,
    event: serde_json::Value,
}

/// The log of one session, open for appending.
pub struct SessionLog {
    id: SessionId,
    path: PathBuf,
    file: File,
    write_failed: bool,
}

impl SessionLog {
    /// Creates a log with a new identifier in `directory`, which is created if necessary.
    /// Its first record is [`SessionEvent::SessionStarted`], with `project_root` and the
    /// `instructions` of the session, so that every log says which project it was about and
    /// everything the model was told.
    ///
    /// # Errors
    ///
    /// Fails if the directory or the file cannot be created, or the first record cannot be
    /// written.
    pub fn create(
        directory: &Path,
        project_root: Option<&str>,
        instructions: &str,
    ) -> Result<Self, StoreError> {
        let mut log = Self::create_empty(directory)?;
        log.append(&SessionEvent::SessionStarted {
            project_root: project_root.map(str::to_owned),
            instructions: instructions.to_owned(),
        })?;
        Ok(log)
    }

    fn create_empty(directory: &Path) -> Result<Self, StoreError> {
        fs::create_dir_all(directory).map_err(|source| StoreError::Io {
            path: directory.into(),
            source,
        })?;
        // A clock before 1970 is no reason to fail: the number only has to be unique, and
        // `create_new` below guarantees that even between processes.
        let mut number = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        loop {
            let id = SessionId::new(format!("session-{number}"));
            let path = directory.join(format!("{id}.jsonl"));
            match OpenOptions::new().append(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        id,
                        path,
                        file,
                        write_failed: false,
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => number += 1,
                Err(source) => return Err(StoreError::Io { path, source }),
            }
        }
    }

    /// Returns the identifier of the session.
    pub fn id(&self) -> &SessionId {
        &self.id
    }

    /// Returns the location of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one event.
    ///
    /// The record is handed to the operating system before this returns, so it survives a
    /// crash of this program. It may not survive a power failure.
    ///
    /// # Errors
    ///
    /// Fails if the write fails, and on every call after that.
    pub fn append(&mut self, event: &SessionEvent) -> Result<(), StoreError> {
        if self.write_failed {
            return Err(StoreError::Closed {
                path: self.path.clone(),
            });
        }
        let mut line = serde_json::to_vec(&RecordRef {
            schema_version: SCHEMA_VERSION,
            event,
        })
        .map_err(StoreError::Serialize)?;
        line.push(b'\n');
        self.file.write_all(&line).map_err(|source| {
            self.write_failed = true;
            StoreError::Io {
                path: self.path.clone(),
                source,
            }
        })
    }
}

impl EventSink for SessionLog {
    fn emit(&mut self, event: &SessionEvent) -> Result<(), SinkError> {
        self.append(event).map_err(SinkError::new)
    }
}

/// Reads every event of a log, oldest first.
///
/// # Errors
///
/// Fails if the file cannot be read, if a line is not a valid record, or if a record has
/// an unknown schema version. A damaged log is never read partially: the caller would not
/// notice what is missing.
pub fn read_events(path: &Path) -> Result<Vec<SessionEvent>, StoreError> {
    let io_error = |source| StoreError::Io {
        path: path.into(),
        source,
    };
    let file = File::open(path).map_err(io_error)?;

    let mut events = Vec::new();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line_number = index + 1;
        let invalid = |source| StoreError::InvalidRecord {
            path: path.into(),
            line: line_number,
            source,
        };
        let record: Record = serde_json::from_str(&line.map_err(io_error)?).map_err(invalid)?;
        let event = migrate(record.schema_version, record.event).ok_or_else(|| {
            StoreError::UnsupportedSchema {
                path: path.into(),
                line: line_number,
                found: record.schema_version,
            }
        })?;
        events.push(serde_json::from_value(event).map_err(invalid)?);
    }
    Ok(events)
}
