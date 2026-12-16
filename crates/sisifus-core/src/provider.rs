use futures::stream::BoxStream;

use crate::{Message, ToolCall, ToolSpec};

/// The reply of a provider as it arrives.
pub type ProviderStream = BoxStream<'static, Result<ProviderEvent, ProviderError>>;

/// What the turn loop asks a provider to answer.
#[derive(Clone, Debug, PartialEq)]
pub struct ProviderRequest {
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
    /// A complete request to run a tool.
    ToolCall(ToolCall),
    /// The reply is complete. Nothing follows this.
    ///
    /// A stream that ends without this was cut short, and the loop treats it as an error.
    Completed,
}

/// Why a provider could not answer.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ProviderError {
    /// The provider could not be reached or refused the request.
    #[error("provider unavailable: {0}")]
    Unavailable(String),
    /// The provider answered with something that could not be understood.
    #[error("invalid provider response: {0}")]
    InvalidResponse(String),
    /// The stream ended before [`ProviderEvent::Completed`].
    #[error("provider stream ended before the reply was complete")]
    IncompleteStream,
}

/// Talks to an LLM.
pub trait Provider: Send + Sync {
    /// Starts a reply. Dropping the stream must abort the request.
    fn stream(&self, request: ProviderRequest) -> ProviderStream;
}
