use std::{collections::BTreeMap, net::IpAddr, time::Duration};

use reqwest::{
    Client, Url,
    header::{
        ACCEPT, AUTHORIZATION, CONTENT_LENGTH, CONTENT_TYPE, HOST, HeaderMap, HeaderName,
        HeaderValue,
    },
    redirect, retry,
};
use secrecy::{ExposeSecret, SecretString};
use sisifus_core::ModelCapabilities;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IDLE_TIMEOUT: Duration = Duration::from_secs(120);
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(1);

/// How to reach one model of a service.
pub struct OpenAiCompatibleSettings {
    /// Everything before `/chat/completions`.
    pub base_url: String,
    /// The name of the model, as the service knows it.
    pub model: String,
    /// The key, if the service needs one.
    pub api_key: Option<SecretString>,
    /// Extra headers for every request.
    pub headers: BTreeMap<String, String>,
    /// How long to wait without receiving anything.
    pub idle_timeout: Duration,
    /// How long to wait before repeating a refused request for the first time. Each further
    /// wait is twice as long. Tests use milliseconds.
    pub first_retry_delay: Duration,
    /// What the user knows about the model. It wins over what the service says.
    pub capabilities: ModelCapabilities,
}

/// Why settings cannot be used.
///
/// The messages never contain a value, because people paste keys in the wrong place.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SettingsError {
    /// The address has a problem, which the text describes.
    #[error("base_url {0}")]
    BaseUrl(&'static str),
    /// A header has a problem, which the text describes.
    #[error("headers {0}")]
    Header(&'static str),
    /// The inactivity limit is zero, so every request would fail.
    #[error("the inactivity limit must be longer than zero")]
    IdleTimeout,
    /// The key is empty or cannot be sent in a header.
    #[error("the key is empty or has characters that cannot be sent")]
    Key,
    /// The key would travel unencrypted to another computer.
    #[error("base_url must start with https:// to send a key to another computer")]
    UnencryptedKey,
    /// The HTTP client could not be prepared.
    #[error("could not prepare the HTTP client: {0}")]
    Client(String),
}

/// Settings that were found to be valid, in the types of the HTTP library.
pub(super) struct Checked {
    pub(super) chat: Url,
    pub(super) models: Url,
    headers: HeaderMap,
    local: bool,
}

impl OpenAiCompatibleSettings {
    /// Creates settings without a key or headers, with the default waits and nothing
    /// known about the model.
    pub fn new(base_url: String, model: String) -> Self {
        Self {
            base_url,
            model,
            api_key: None,
            headers: BTreeMap::new(),
            idle_timeout: IDLE_TIMEOUT,
            first_retry_delay: FIRST_RETRY_DELAY,
            capabilities: ModelCapabilities::default(),
        }
    }

    /// Checks the settings without using them.
    ///
    /// # Errors
    ///
    /// Returns the first problem found.
    pub fn validate(&self) -> Result<(), SettingsError> {
        self.check().map(|_| ())
    }

    pub(super) fn check(&self) -> Result<Checked, SettingsError> {
        let (base, local) = self.check_url()?;
        if self.idle_timeout.is_zero() {
            return Err(SettingsError::IdleTimeout);
        }
        let mut headers = self.check_headers()?;
        if let Some(key) = &self.api_key {
            if base.scheme() != "https" && !local {
                return Err(SettingsError::UnencryptedKey);
            }
            headers.insert(AUTHORIZATION, authorization(key)?);
        }
        // The HTTP library then leaves the values out of its own debug output.
        for value in headers.values_mut() {
            value.set_sensitive(true);
        }
        Ok(Checked {
            chat: below(&base, "chat/completions"),
            models: below(&base, "models"),
            headers,
            local,
        })
    }

    /// Returns the base address, and whether it is on this machine.
    fn check_url(&self) -> Result<(Url, bool), SettingsError> {
        let invalid = SettingsError::BaseUrl;
        let url = Url::parse(&self.base_url).map_err(|_| invalid("is not a complete address"))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(invalid("must start with http:// or https://"));
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(invalid("must not contain a user name or password"));
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err(invalid("must not contain ? or #"));
        }
        let local = url.host_str().is_some_and(is_this_machine);
        Ok((url, local))
    }

    fn check_headers(&self) -> Result<HeaderMap, SettingsError> {
        let invalid = SettingsError::Header;
        let mut headers = HeaderMap::new();
        for (name, value) in &self.headers {
            let name = HeaderName::try_from(name)
                .map_err(|_| invalid("has a name with characters that are not allowed"))?;
            if [AUTHORIZATION, HOST, ACCEPT, CONTENT_TYPE, CONTENT_LENGTH].contains(&name) {
                return Err(invalid(
                    "must not set authorization, host, accept, content-type or content-length",
                ));
            }
            let value = HeaderValue::try_from(value)
                .map_err(|_| invalid("has a value with characters that are not allowed"))?;
            headers.insert(name, value);
        }
        Ok(headers)
    }
}

impl std::fmt::Debug for OpenAiCompatibleSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Says which headers there are, but not their values: some services use them for
        // secrets.
        f.debug_struct("OpenAiCompatibleSettings")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key)
            .field("headers", &self.headers.keys())
            .field("idle_timeout", &self.idle_timeout)
            .field("first_retry_delay", &self.first_retry_delay)
            .field("capabilities", &self.capabilities)
            .finish()
    }
}

impl Checked {
    pub(super) fn client(&self, idle_timeout: Duration) -> Result<Client, SettingsError> {
        let mut builder = Client::builder()
            .default_headers(self.headers.clone())
            .connect_timeout(CONNECT_TIMEOUT)
            .read_timeout(idle_timeout)
            // The server may close an idle connection just before the next message.
            .pool_max_idle_per_host(0)
            // A redirect could send the conversation and the headers to another server.
            .redirect(redirect::Policy::none())
            // Repeating a request can cost money, so it must never happen silently.
            .retry(retry::never());
        if self.local {
            // Variables such as HTTP_PROXY also apply to this machine by default, and the
            // conversation would leave it.
            builder = builder.no_proxy();
        }
        builder
            .build()
            .map_err(|error| SettingsError::Client(error.without_url().to_string()))
    }
}

/// Extends an address, whether or not it ends with a slash.
fn below(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}/{path}", base.path().trim_end_matches('/')));
    url
}

fn authorization(key: &SecretString) -> Result<HeaderValue, SettingsError> {
    let key = key.expose_secret();
    if key.is_empty() {
        return Err(SettingsError::Key);
    }
    HeaderValue::try_from(format!("Bearer {key}")).map_err(|_| SettingsError::Key)
}

fn is_this_machine(host: &str) -> bool {
    let address = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost"
        || address
            .parse::<IpAddr>()
            .is_ok_and(|address| address.is_loopback())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "sk-very-secret";

    fn settings(base_url: &str) -> OpenAiCompatibleSettings {
        OpenAiCompatibleSettings::new(base_url.into(), "model".into())
    }

    fn with_header(name: &str, value: &str) -> OpenAiCompatibleSettings {
        let mut settings = settings("https://example.com/v1");
        settings.headers.insert(name.into(), value.into());
        settings
    }

    fn with_key(base_url: &str, key: &str) -> OpenAiCompatibleSettings {
        let mut settings = settings(base_url);
        settings.api_key = Some(key.into());
        settings
    }

    #[test]
    fn the_addresses_extend_the_base() {
        for base in ["https://example.com/api/v1", "https://example.com/api/v1/"] {
            let checked = settings(base).check().unwrap();
            assert_eq!(
                checked.chat.as_str(),
                "https://example.com/api/v1/chat/completions"
            );
            assert_eq!(checked.models.as_str(), "https://example.com/api/v1/models");
        }
    }

    #[test]
    fn invalid_settings_are_refused_without_repeating_them() {
        let secret_in = |before: &str, after: &str| settings(&format!("{before}{SECRET}{after}"));
        let cases = [
            secret_in("", ""),
            secret_in("ftp://", ""),
            secret_in("https://", "@example.com"),
            secret_in("https://user:", "@example.com"),
            secret_in("https://example.com/?key=", ""),
            secret_in("https://example.com/#", ""),
            with_header("bad name", SECRET),
            with_header("x-title", &format!("{SECRET}\n")),
            with_header("Authorization", SECRET),
            with_header("host", SECRET),
            with_key("https://example.com", &format!("{SECRET}\n")),
            with_key("https://example.com", ""),
            with_key("http://example.com", SECRET),
        ];

        for settings in cases {
            let error = settings.validate().unwrap_err();
            assert!(!format!("{error} {error:?}").contains(SECRET), "{error}");
        }
        let mut no_time = settings("https://example.com");
        no_time.idle_timeout = Duration::ZERO;
        assert_eq!(no_time.validate(), Err(SettingsError::IdleTimeout));
    }

    #[test]
    fn a_key_may_be_sent_unencrypted_only_to_this_machine() {
        for host in ["localhost", "127.0.0.1", "127.9.9.9", "[::1]"] {
            let settings = with_key(&format!("http://{host}:11434/v1"), SECRET);
            assert_eq!(settings.validate(), Ok(()), "{host}");
        }
        for host in ["192.168.0.2", "localhost.example.com", "[::2]"] {
            let settings = with_key(&format!("http://{host}/v1"), SECRET);
            assert_eq!(
                settings.validate(),
                Err(SettingsError::UnencryptedKey),
                "{host}"
            );
        }
    }

    #[test]
    fn secrets_do_not_appear_in_debug_output() {
        let mut settings = with_header("x-token", SECRET);
        settings.api_key = Some(SECRET.into());
        let client = settings
            .check()
            .unwrap()
            .client(Duration::from_secs(1))
            .unwrap();

        let output = format!("{settings:?} {client:?}");

        assert!(!output.contains(SECRET), "{output}");
        assert!(output.contains("x-token"));
    }
}
