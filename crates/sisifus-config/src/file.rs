//! The format of `config.toml` and its rules.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::Duration,
};

use secrecy::SecretString;
use serde::{Deserialize, de::DeserializeOwned};
use sisifus_core::{ModelCapabilities, Support};
use sisifus_providers::OpenAiCompatibleSettings;

use crate::ConfigError;

pub(crate) const SCHEMA_VERSION: i64 = 1;

/// The only field that every version of the format has.
#[derive(Deserialize)]
struct AnyVersion {
    schema_version: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    #[serde(rename = "schema_version")]
    _schema_version: i64,
    pub(crate) default_provider: String,
    #[serde(default)]
    pub(crate) providers: Vec<Provider>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Provider {
    pub(crate) id: String,
    #[serde(rename = "kind")]
    _kind: Kind,
    base_url: String,
    pub(crate) api_key: Option<ApiKey>,
    pub(crate) default_model: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
    idle_timeout_seconds: Option<u64>,
    #[serde(default)]
    models: Vec<Model>,
}

/// How to talk to a provider. An unknown kind is an error because of this type.
#[derive(Deserialize)]
enum Kind {
    #[serde(rename = "openai_compatible")]
    OpenAiCompatible,
}

/// Where the key is. A table, so that a key pasted here is a type error.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ApiKey {
    pub(crate) env: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Model {
    id: String,
    tools: Option<bool>,
    tool_call_streaming: Option<bool>,
    vision: Option<bool>,
    context_window: Option<u64>,
}

/// Reads the text of a file and checks every rule.
pub(crate) fn parse(text: &str, path: &Path) -> Result<File, ConfigError> {
    // First, because a file of another version may have fields that are unknown here.
    let AnyVersion { schema_version } = deserialize(text, path)?;
    if schema_version != SCHEMA_VERSION {
        return Err(ConfigError::Version {
            path: path.into(),
            found: schema_version,
        });
    }
    let file: File = deserialize(text, path)?;

    let broken = |rule| ConfigError::File {
        path: path.into(),
        rule,
    };
    if file.providers.is_empty() {
        return Err(broken("there must be at least one [[providers]]"));
    }
    let mut ids = BTreeSet::new();
    for (index, provider) in file.providers.iter().enumerate() {
        let rule = if ids.insert(&provider.id) {
            provider.check()
        } else {
            Err("another provider has the same id".into())
        };
        rule.map_err(|rule| ConfigError::Provider {
            path: path.into(),
            position: index + 1,
            rule,
        })?;
    }
    if !ids.contains(&file.default_provider) {
        return Err(broken(
            "default_provider must be the id of one of the providers",
        ));
    }
    Ok(file)
}

fn deserialize<T: DeserializeOwned>(text: &str, path: &Path) -> Result<T, ConfigError> {
    toml::from_str(text).map_err(|error| {
        // Only the position is used. The message and the error quote the file, which may
        // contain a key.
        let start = error.span().map_or(0, |span| span.start);
        let before = text.as_bytes().iter().take(start);
        ConfigError::Syntax {
            path: path.into(),
            line: before.filter(|byte| **byte == b'\n').count() + 1,
        }
    })
}

impl Provider {
    /// Returns the rule that is broken, without the value that breaks it.
    fn check(&self) -> Result<(), String> {
        if !is_valid_id(&self.id) {
            return Err(
                "id must have 1 to 32 characters: lowercase letters, digits, \"-\" and \"_\""
                    .into(),
            );
        }
        if let Some(api_key) = &self.api_key
            && !is_variable_name(&api_key.env)
        {
            return Err(
                "api_key.env must be the name of an environment variable, made of uppercase \
                 letters, digits and \"_\". It is not the place for the key itself"
                    .into(),
            );
        }
        if self.idle_timeout_seconds == Some(0) {
            return Err("idle_timeout_seconds must be greater than zero".into());
        }
        let mut models = BTreeSet::new();
        for model in &self.models {
            if model.id.is_empty() {
                return Err("the id of a model must not be empty".into());
            }
            if !models.insert(&model.id) {
                return Err("two models have the same id".into());
            }
        }
        // The adapter knows its own rules. The real key is not known yet, but its existence
        // matters: it may only be sent encrypted.
        let key = self.api_key.as_ref().map(|_| "placeholder".into());
        self.settings("", key)
            .validate()
            .map_err(|error| error.to_string())
    }

    /// Returns the settings of the adapter for one model.
    pub(crate) fn settings(
        &self,
        model: &str,
        key: Option<SecretString>,
    ) -> OpenAiCompatibleSettings {
        let mut settings = OpenAiCompatibleSettings::new(self.base_url.clone(), model.into());
        settings.api_key = key;
        settings.headers = self.headers.clone();
        if let Some(seconds) = self.idle_timeout_seconds {
            settings.idle_timeout = Duration::from_secs(seconds);
        }
        if let Some(known) = self.models.iter().find(|known| known.id == model) {
            settings.capabilities = known.capabilities();
        }
        settings
    }
}

impl Model {
    fn capabilities(&self) -> ModelCapabilities {
        let support = |value| match value {
            Some(true) => Support::Supported,
            Some(false) => Support::Unsupported,
            None => Support::Unknown,
        };
        ModelCapabilities {
            tools: support(self.tools),
            tool_call_streaming: support(self.tool_call_streaming),
            vision: support(self.vision),
            context_window: self.context_window,
        }
    }
}

fn is_valid_id(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'))
}

fn is_variable_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|first: char| first.is_ascii_digit())
        && name
            .bytes()
            .all(|byte| matches!(byte, b'A'..=b'Z' | b'0'..=b'9' | b'_'))
}
