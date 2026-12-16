//! The file with the saved keys.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use sisifus_platform::write_private;

use crate::ConfigError;

const FILE_NAME: &str = "credentials.json";
const SCHEMA_VERSION: i64 = 1;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Format<Key> {
    schema_version: i64,
    /// From the id of a provider to its key.
    keys: BTreeMap<String, Key>,
}

/// Where the saved keys are. Reads the file again for each operation, because another
/// program may have changed it.
pub(crate) struct Credentials {
    path: PathBuf,
}

impl Credentials {
    pub(crate) fn new(directory: &Path) -> Self {
        Self {
            path: directory.join(FILE_NAME),
        }
    }

    pub(crate) fn get(&self, provider: &str) -> Result<Option<SecretString>, ConfigError> {
        Ok(self.read()?.remove(provider))
    }

    pub(crate) fn set(&self, provider: &str, key: SecretString) -> Result<(), ConfigError> {
        let mut keys = self.read()?;
        keys.insert(provider.into(), key);
        self.write(&keys)
    }

    /// Returns whether there was a key to remove.
    pub(crate) fn remove(&self, provider: &str) -> Result<bool, ConfigError> {
        let mut keys = self.read()?;
        let removed = keys.remove(provider).is_some();
        if removed {
            self.write(&keys)?;
        }
        Ok(removed)
    }

    fn read(&self) -> Result<BTreeMap<String, SecretString>, ConfigError> {
        let content = match fs::read(&self.path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
            Err(reason) => {
                return Err(ConfigError::Read {
                    path: self.path.clone(),
                    reason,
                });
            }
        };
        // The error of the parser is dropped, because it can quote a key.
        serde_json::from_slice::<Format<String>>(&content)
            .ok()
            .filter(|file| file.schema_version == SCHEMA_VERSION)
            .map(|file| {
                let keys = file.keys.into_iter();
                keys.map(|(id, key)| (id, key.into())).collect()
            })
            .ok_or_else(|| ConfigError::Credentials {
                path: self.path.clone(),
            })
    }

    fn write(&self, keys: &BTreeMap<String, SecretString>) -> Result<(), ConfigError> {
        let file = Format {
            schema_version: SCHEMA_VERSION,
            keys: keys
                .iter()
                .map(|(id, key)| (id.clone(), key.expose_secret()))
                .collect(),
        };
        serde_json::to_vec(&file)
            .map_err(io::Error::from)
            .and_then(|content| write_private(&self.path, &content))
            .map_err(|reason| ConfigError::Write {
                path: self.path.clone(),
                reason,
            })
    }
}
