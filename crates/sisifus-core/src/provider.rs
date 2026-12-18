use std::time::Duration;

use futures::{future::BoxFuture, stream::BoxStream};

use crate::{Message, ModelCapabilities, Notice, ToolCall, ToolSpec, duration::describe};

/// The reply of a provider as it arrives.
pub type ProviderStream = BoxStream<'static, Result<ProviderEvent, ProviderError>>;

/// What the turn loop asks a provider to answer.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderRequest {
    /// Text written by Sisifus that the model reads before the conversation, such as the
    /// name of the project. Empty when there is none. See ADR 0014.
    pub instructions: String,
    /// The conversation so far, oldest first.
    pub messages: Vec<Message>,
    /// The tools the model may request.
    pub tools: Vec<ToolSpec>,
}

/// One piece of a streamed reply.
#[derive(Clone, Debug, PartialEq)]
pub enum ProviderEvent {
    /// More text.
    TextDelta(String),
    /// The model started to reason before answering. Sent at most once per reply, without
    /// what the model thought. It shows that a silent provider is working.
    ReasoningStarted,
    /// A complete request to run a tool.
    ToolCall(ToolCall),
    /// Something the user should know. The reply goes on.
    Notice(Notice),
    /// The reply is complete. Nothing follows this.
    ///
    /// A stream that ends without this was cut short, and the loop treats it as an error.
    Completed,
}

/// Why a provider could not answer.
///
/// Each variant is a situation that calls for a different reaction, from the user or from
/// the program. Its text explains the details to a person. Providers write that text, and
/// must remove secrets and control characters from what a server said.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProviderError {
    /// Too many requests. Waiting helps.
    #[error("rate limit reached{}: {detail}", try_again(*.retry_after))]
    RateLimited {
        /// How long to wait, if the provider said so.
        retry_after: Option<Duration>,
        /// What the provider said.
        detail: String,
    },
    /// The account has nothing left to spend. Waiting does not help.
    #[error("the account has no credit or budget left: {0}")]
    QuotaExceeded(String),
    /// The API key is missing, wrong or not allowed to do this.
    #[error("the provider did not accept the API key: {0}")]
    Auth(String),
    /// The conversation does not fit in the model.
    #[error(
        "the conversation is too long for this model. Start a new session or choose a model \
         with a larger context: {0}"
    )]
    ContextLengthExceeded(String),
    /// The model does not exist, or is not available to this account.
    #[error("the provider cannot serve this model: {0}")]
    ModelNotFound(String),
    /// The provider could not be reached, or has a problem of its own.
    #[error("provider unavailable: {0}")]
    ProviderUnavailable(String),
    /// The provider refused the request for a reason that no other variant describes.
    #[error("the provider rejected the request: {0}")]
    InvalidRequest(String),
    /// The provider answered with something that could not be understood.
    #[error("invalid provider response: {0}")]
    InvalidResponse(String),
    /// The reply started but ended before [`ProviderEvent::Completed`].
    #[error("the reply was interrupted: {0}")]
    StreamInterrupted(String),
}

/// Returns the part of the message about the wait. Empty if it is not known.
fn try_again(wait: Option<Duration>) -> String {
    wait.map(|wait| format!(", try again in {}", describe(wait)))
        .unwrap_or_default()
}

/// Talks to an LLM. One instance is one model at one address.
pub trait Provider: Send + Sync {
    /// Starts a reply. Dropping the stream must abort the request.
    fn stream(&self, request: ProviderRequest) -> ProviderStream;

    /// Describes the model. Whatever cannot be found out stays unknown, so this never fails.
    ///
    /// Dropping the future must abort the lookup.
    fn capabilities(&self) -> BoxFuture<'_, ModelCapabilities>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_error_explains_what_happened() {
        let rate_limited = |retry_after| ProviderError::RateLimited {
            retry_after,
            detail: "why".into(),
        };
        let cases = [
            (rate_limited(None), "rate limit reached: why"),
            (
                rate_limited(Some(Duration::from_secs(25_920))),
                "rate limit reached, try again in 7 h 12 min: why",
            ),
            (
                ProviderError::QuotaExceeded("why".into()),
                "the account has no credit or budget left: why",
            ),
            (
                ProviderError::Auth("why".into()),
                "the provider did not accept the API key: why",
            ),
            (
                ProviderError::ContextLengthExceeded("why".into()),
                "the conversation is too long for this model. Start a new session or choose a \
                 model with a larger context: why",
            ),
            (
                ProviderError::ModelNotFound("why".into()),
                "the provider cannot serve this model: why",
            ),
            (
                ProviderError::ProviderUnavailable("why".into()),
                "provider unavailable: why",
            ),
            (
                ProviderError::InvalidRequest("why".into()),
                "the provider rejected the request: why",
            ),
            (
                ProviderError::InvalidResponse("why".into()),
                "invalid provider response: why",
            ),
            (
                ProviderError::StreamInterrupted("why".into()),
                "the reply was interrupted: why",
            ),
        ];

        for (error, message) in cases {
            assert_eq!(error.to_string(), message);
        }
    }
}
