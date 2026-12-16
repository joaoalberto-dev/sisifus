//! Reads the configuration file and connects to the chosen provider.
//!
//! The configuration never holds a key. A key comes from an environment variable that the
//! file names, or from a second file that only the user can read. People still paste keys
//! in the wrong place, so no error here repeats anything that was rejected.

mod credentials;
mod error;
mod file;

use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use secrecy::{ExposeSecret, SecretString};
use sisifus_core::Provider;
use sisifus_providers::{OpenAiCompatible, SettingsError};

pub use error::{ConfigError, KeyOrigin};

use credentials::Credentials;

const FILE_NAME: &str = "config.toml";
/// What a new file contains.
const TEMPLATE: &str = include_str!("template.toml");

/// Where the files are. Neither directory needs to exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Directories {
    /// Has `config.toml`, which the user edits.
    pub config: PathBuf,
    /// Has `credentials.json`, which this crate writes.
    pub data: PathBuf,
}

/// A configuration file that was found to be valid, and the keys saved for it.
pub struct Config {
    path: PathBuf,
    file: file::File,
    credentials: Credentials,
}

/// What to use instead of the defaults of the file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// The id of a provider. `None` means `default_provider`.
    pub provider: Option<String>,
    /// A model. `None` means the `default_model` of the provider.
    pub model: Option<String>,
}

/// A provider that is ready to answer.
pub struct Connection {
    /// Talks to the model.
    pub provider: Arc<dyn Provider>,
    /// The id of the provider in the file.
    pub provider_id: String,
    /// The model that answers.
    pub model: String,
}

/// Reads `config.toml`. If there is none, creates it with comments that explain each field.
/// Saved keys are only read when they are needed.
///
/// # Errors
///
/// Fails if the file cannot be created or read, or if anything in it is not valid, even in
/// a provider that is not used.
pub fn load(directories: &Directories) -> Result<Config, ConfigError> {
    let path = directories.config.join(FILE_NAME);
    let text = match fs::read_to_string(&path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            create(&path).map_err(|reason| ConfigError::Create {
                path: path.clone(),
                reason,
            })?;
            fs::read_to_string(&path)
        }
        result => result,
    };
    let text = text.map_err(|reason| ConfigError::Read {
        path: path.clone(),
        reason,
    })?;
    let file = file::parse(&text, &path)?;
    Ok(Config {
        path,
        file,
        credentials: Credentials::new(&directories.data),
    })
}

/// Writes the template, unless a file appeared in the meantime.
fn create(path: &Path) -> io::Result<()> {
    if let Some(directory) = path.parent() {
        fs::create_dir_all(directory)?;
    }
    match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(mut file) => file.write_all(TEMPLATE.as_bytes()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

impl Config {
    /// Saves the key of a provider, replacing the one it had.
    ///
    /// The provider must be in the file, so that a typing mistake does not save a key that
    /// nothing uses.
    ///
    /// # Errors
    ///
    /// Fails if the provider is not in the file, if the key cannot be sent to it, or if the
    /// keys cannot be read or written.
    pub fn save_key(&self, provider: &str, key: &SecretString) -> Result<(), ConfigError> {
        let provider = self.provider(provider)?;
        let key: SecretString = key.expose_secret().trim().into();
        provider
            .settings("", Some(key.clone()))
            .validate()
            .map_err(|reason| cannot_use(provider, reason, Some(KeyOrigin::Entered)))?;
        self.credentials.set(&provider.id, key)
    }

    /// Removes the saved key of a provider, and returns whether there was one.
    ///
    /// The provider does not need to be in the file, because it may have been removed from
    /// there first.
    ///
    /// # Errors
    ///
    /// Fails if the keys cannot be read or written.
    pub fn remove_key(&self, provider: &str) -> Result<bool, ConfigError> {
        self.credentials.remove(provider)
    }

    /// Prepares the selected provider. Contacts nobody.
    ///
    /// # Errors
    ///
    /// Fails if the provider is not in the file, if no model was chosen, or if the provider
    /// needs a key and there is none.
    pub fn connect(&self, selection: &Selection) -> Result<Connection, ConfigError> {
        self.connect_with(selection, |name| std::env::var_os(name))
    }

    /// The environment is an argument because tests cannot change the real one safely.
    fn connect_with(
        &self,
        selection: &Selection,
        environment: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Connection, ConfigError> {
        let id = selection
            .provider
            .as_ref()
            .unwrap_or(&self.file.default_provider);
        let provider = self.provider(id)?;

        let model = selection
            .model
            .as_ref()
            .or(provider.default_model.as_ref())
            .filter(|model| !model.is_empty())
            .ok_or_else(|| ConfigError::NoModel {
                path: self.path.clone(),
                provider: provider.id.clone(),
            });
        let key = self.find_key(provider, environment);
        // On a first start both are missing, and two attempts to find that out would be
        // annoying.
        let (model, key) = match (model, key) {
            (Ok(model), Ok(key)) => (model, key),
            (Err(model), Err(key)) => {
                return Err(ConfigError::Both(Box::new(model), Box::new(key)));
            }
            (Err(error), Ok(_)) | (Ok(_), Err(error)) => return Err(error),
        };

        let (key, origin) = key.unzip();
        let connected = OpenAiCompatible::new(provider.settings(model, key))
            .map_err(|reason| cannot_use(provider, reason, origin))?;
        Ok(Connection {
            provider: Arc::new(connected),
            provider_id: provider.id.clone(),
            model: model.clone(),
        })
    }

    fn provider(&self, id: &str) -> Result<&file::Provider, ConfigError> {
        let mut providers = self.file.providers.iter();
        providers
            .find(|provider| provider.id == id)
            .ok_or_else(|| ConfigError::UnknownProvider {
                path: self.path.clone(),
                available: self.file.providers.iter().map(|p| p.id.clone()).collect(),
            })
    }

    /// Returns the key of a provider, or `None` if it does not need one and has none.
    fn find_key(
        &self,
        provider: &file::Provider,
        environment: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Option<(SecretString, KeyOrigin)>, ConfigError> {
        // The variable comes first, so that a script can choose a key without changing the
        // saved one.
        if let Some(file::ApiKey { env }) = &provider.api_key {
            let origin = KeyOrigin::Environment(env.clone());
            let value = environment(env).unwrap_or_default();
            let Some(key) = value.to_str() else {
                return Err(cannot_use(provider, SettingsError::Key, Some(origin)));
            };
            // Copying a key often copies a line break too.
            let key = key.trim();
            if !key.is_empty() {
                return Ok(Some((key.into(), origin)));
            }
        }
        match (self.credentials.get(&provider.id)?, &provider.api_key) {
            (Some(key), _) => Ok(Some((key, KeyOrigin::Saved))),
            (None, None) => Ok(None),
            (None, Some(api_key)) => Err(ConfigError::MissingKey {
                provider: provider.id.clone(),
                variable: api_key.env.clone(),
            }),
        }
    }
}

/// Explains why the adapter refused its settings.
fn cannot_use(
    provider: &file::Provider,
    reason: SettingsError,
    origin: Option<KeyOrigin>,
) -> ConfigError {
    let provider = provider.id.clone();
    match (reason, origin) {
        (SettingsError::Key, Some(origin)) => ConfigError::InvalidKey { provider, origin },
        (reason, _) => ConfigError::Connect { provider, reason },
    }
}

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Not the whole file, because headers may contain secrets despite the warning.
        f.debug_struct("Config")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests;
