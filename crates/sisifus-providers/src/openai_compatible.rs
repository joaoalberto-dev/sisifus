//! The adapter for services that imitate the Chat Completions API of OpenAI, such as
//! OpenRouter and Ollama.
//!
//! It has no branches per service. See `docs/adr/0009-one-chat-completions-adapter.md`.

mod catalog;
mod error;
mod request;
mod response;
mod retry;
mod settings;
mod tool_calls;

use std::{
    sync::Arc,
    time::{Duration, SystemTime},
};

use futures::{FutureExt, StreamExt, TryStreamExt, future::BoxFuture, stream};
use reqwest::{
    Client, Response, Url,
    header::{CONTENT_TYPE, HeaderValue},
};
use sisifus_core::{
    ModelCapabilities, Provider, ProviderError, ProviderRequest, ProviderStream, Support,
};

pub use settings::{OpenAiCompatibleSettings, SettingsError};

use error::{Failure, Reporter};
use retry::{Problem, with_retries};

/// How much of a body that is not a stream is read. Errors are short, and a server could
/// send any amount.
const MAX_BODY: usize = 64 * 1024;

/// One model of a service that imitates Chat Completions.
///
/// Dropping a stream closes its connection: nothing runs outside the stream.
pub struct OpenAiCompatible {
    connection: Arc<Connection>,
    first_retry_delay: Duration,
    model: String,
    /// What the user said. The catalog of the service completes it.
    capabilities: ModelCapabilities,
}

/// What a stream needs after the provider may be gone.
struct Connection {
    client: Client,
    chat: Url,
    models: Url,
    reporter: Arc<Reporter>,
}

impl OpenAiCompatible {
    /// Checks the settings and prepares the HTTP client. Contacts nobody.
    ///
    /// # Errors
    ///
    /// Fails if a setting is not valid, or if TLS cannot be initialized.
    pub fn new(settings: OpenAiCompatibleSettings) -> Result<Self, SettingsError> {
        let checked = settings.check()?;
        Ok(Self {
            connection: Arc::new(Connection {
                client: checked.client(settings.idle_timeout)?,
                chat: checked.chat,
                models: checked.models,
                reporter: Arc::new(Reporter::new(settings.api_key, settings.idle_timeout)),
            }),
            first_retry_delay: settings.first_retry_delay,
            model: settings.model,
            capabilities: settings.capabilities,
        })
    }
}

impl Provider for OpenAiCompatible {
    fn stream(&self, request: ProviderRequest) -> ProviderStream {
        let connection = self.connection.clone();
        let body = request::body(&self.model, &request).to_string();

        with_retries(self.first_retry_delay, move || {
            let connection = connection.clone();
            let body = body.clone();
            stream::once(async move {
                let response = connection.send(body).await?;
                Ok::<_, Problem>(response::events(
                    response.bytes_stream().boxed(),
                    connection.reporter.clone(),
                ))
            })
            .try_flatten()
            .boxed()
        })
        .boxed()
    }

    fn capabilities(&self) -> BoxFuture<'_, ModelCapabilities> {
        async move {
            // Only the support for tools has an effect so far, so if the user decided it,
            // there is nothing to ask.
            if self.capabilities.tools != Support::Unknown {
                return self.capabilities.clone();
            }
            let connection = &self.connection;
            let catalog = catalog::look_up(
                &connection.client,
                &connection.models,
                &self.model,
                catalog::TIME_LIMIT,
                &connection.reporter,
            )
            .await;
            match catalog {
                Ok(catalog) => catalog::merge(&self.capabilities, &catalog),
                Err(reason) => {
                    // Not a notice, because nothing changes for the user: tools are offered.
                    tracing::warn!(reason, "the catalog of models could not be read");
                    self.capabilities.clone()
                }
            }
        }
        .boxed()
    }
}

impl Connection {
    /// Sends the request and returns the response if it is a stream of events.
    async fn send(&self, body: String) -> Result<Response, Problem> {
        let response = self
            .client
            .post(self.chat.clone())
            .header(CONTENT_TYPE, HeaderValue::from_static("application/json"))
            .body(body)
            .send()
            .await
            .map_err(|error| self.reporter.no_response(&error, &self.chat))?;

        let status = response.status();
        let is_stream = response
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().starts_with("text/event-stream"));
        if status.is_success() && is_stream {
            return Ok(response);
        }

        let retry_after = error::retry_after(response.headers(), SystemTime::now());
        let body = read_limited(response).await;
        let failure = serde_json::from_slice(&body)
            .ok()
            .and_then(|body: serde_json::Value| Failure::from_body(&body));
        let error = match failure {
            Some(failure) if status.is_success() => self.reporter.in_reply(&failure),
            None if status.is_success() => ProviderError::InvalidResponse(
                "the server did not answer with a stream of events".into(),
            ),
            failure => self.reporter.status(status, failure.as_ref(), retry_after),
        };
        Err(Problem::refused(error, retry_after))
    }
}

/// Reads the start of a body. Stops early if the connection is lost, because an incomplete
/// explanation is better than none.
async fn read_limited(mut response: Response) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < MAX_BODY
        && let Ok(Some(chunk)) = response.chunk().await
    {
        body.extend_from_slice(&chunk);
    }
    body.truncate(MAX_BODY);
    body
}
