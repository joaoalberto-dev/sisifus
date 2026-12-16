//! Reads the configuration file and connects to the chosen provider.
//!
//! The file says which environment variable may hold a key, and never holds the key. People
//! still paste keys into it, so no error here repeats anything that was rejected.

mod error;
mod file;

use std::{
    ffi::OsString,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

use secrecy::SecretString;
use sisifus_core::Provider;
use sisifus_providers::{OpenAiCompatible, SettingsError};

pub use error::ConfigError;

const FILE_NAME: &str = "config.toml";
/// What a new file contains.
const TEMPLATE: &str = include_str!("template.toml");

/// A configuration file that was found to be valid.
pub struct Config {
    path: PathBuf,
    file: file::File,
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

/// Reads `config.toml` from a directory. If there is none, creates it with comments that
/// explain each field.
///
/// # Errors
///
/// Fails if the file cannot be created or read, or if anything in it is not valid, even in
/// a provider that is not used.
pub fn load(directory: &Path) -> Result<Config, ConfigError> {
    let path = directory.join(FILE_NAME);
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
    Ok(Config { path, file })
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
        let provider = self
            .file
            .providers
            .iter()
            .find(|provider| provider.id == *id)
            .ok_or_else(|| ConfigError::UnknownProvider {
                path: self.path.clone(),
                available: self.file.providers.iter().map(|p| p.id.clone()).collect(),
            })?;

        let model = selection
            .model
            .as_ref()
            .or(provider.default_model.as_ref())
            .filter(|model| !model.is_empty())
            .ok_or_else(|| ConfigError::NoModel {
                path: self.path.clone(),
                provider: provider.id.clone(),
            });
        let key = find_key(provider, environment);
        // On a first start both are missing, and two attempts to find that out would be
        // annoying.
        let (model, key) = match (model, key) {
            (Ok(model), Ok(key)) => (model, key),
            (Err(model), Err(key)) => {
                return Err(ConfigError::Both(Box::new(model), Box::new(key)));
            }
            (Err(error), Ok(_)) | (Ok(_), Err(error)) => return Err(error),
        };

        let connected = OpenAiCompatible::new(provider.settings(model, key)).map_err(|reason| {
            match (reason, &provider.api_key) {
                (SettingsError::Key, Some(api_key)) => ConfigError::InvalidKey {
                    provider: provider.id.clone(),
                    variable: api_key.env.clone(),
                },
                (reason, _) => ConfigError::Connect {
                    provider: provider.id.clone(),
                    reason,
                },
            }
        })?;
        Ok(Connection {
            provider: Arc::new(connected),
            provider_id: provider.id.clone(),
            model: model.clone(),
        })
    }
}

/// Returns the key of a provider, or `None` if it does not use one.
fn find_key(
    provider: &file::Provider,
    environment: impl Fn(&str) -> Option<OsString>,
) -> Result<Option<SecretString>, ConfigError> {
    let Some(api_key) = &provider.api_key else {
        return Ok(None);
    };
    let value = environment(&api_key.env).unwrap_or_default();
    let key = value.to_str().ok_or_else(|| ConfigError::InvalidKey {
        provider: provider.id.clone(),
        variable: api_key.env.clone(),
    })?;
    // Copying a key often copies a line break too.
    let key = key.trim();
    if key.is_empty() {
        return Err(ConfigError::MissingKey {
            provider: provider.id.clone(),
            variable: api_key.env.clone(),
        });
    }
    Ok(Some(key.into()))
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
