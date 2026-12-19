use std::sync::Arc;

use futures::StreamExt;
use tokio_util::sync::CancellationToken;
use tracing::Instrument;

use crate::{
    EventSink, Message, ModelCapabilities, Notice, PermissionDecision, PermissionPolicy, Provider,
    ProviderError, ProviderEvent, ProviderRequest, SessionEvent, SessionId, SinkError, Support,
    ToolCall, ToolOutcome, ToolSet, ToolSpec, TurnId, TurnOutcome,
};

/// How many replies one turn may ask for. A model that never stops calling tools would
/// otherwise spend the user's quota or money until someone noticed.
const MAX_REQUESTS_PER_TURN: usize = 20;

/// A conversation, and the loop that advances it one turn at a time.
pub struct Session {
    id: SessionId,
    /// Sent before the history in every request.
    instructions: String,
    history: Vec<Message>,
    next_turn: TurnId,
    provider: Arc<dyn Provider>,
    tools: Arc<dyn ToolSet>,
    policy: Arc<dyn PermissionPolicy>,
    /// What the provider said about the model. `None` until there are tools to offer,
    /// because nothing else depends on it.
    capabilities: Option<ModelCapabilities>,
}

/// A complete reply, or the reason there is none.
enum Reply {
    Complete {
        text: String,
        tool_calls: Vec<ToolCall>,
    },
    Cancelled,
    Failed(ProviderError),
}

impl Session {
    /// Starts an empty session. `instructions` go before the history in every request;
    /// pass an empty string for none.
    pub fn new(
        id: SessionId,
        provider: Arc<dyn Provider>,
        tools: Arc<dyn ToolSet>,
        policy: Arc<dyn PermissionPolicy>,
        instructions: String,
    ) -> Self {
        Self {
            id,
            instructions,
            history: Vec::new(),
            next_turn: TurnId::FIRST,
            provider,
            tools,
            policy,
            capabilities: None,
        }
    }

    /// Returns the identifier of the session.
    pub fn id(&self) -> &SessionId {
        &self.id
    }

    /// Returns the conversation so far, oldest message first.
    pub fn history(&self) -> &[Message] {
        &self.history
    }

    /// Runs one turn: sends `input` to the provider and runs the tools it requests, until
    /// the model gives a reply that requests none.
    ///
    /// Provider failures and cancellation are normal outcomes, reported as events and in
    /// the return value. A reply that was cut short by either is not added to the history.
    ///
    /// # Errors
    ///
    /// Fails only when `sink` fails. The turn then stops at once and leaves no trace in
    /// the history, because continuing would produce effects that nothing recorded.
    pub async fn run_turn(
        &mut self,
        input: String,
        cancel: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<TurnOutcome, SinkError> {
        let turn_id = self.next_turn;
        self.next_turn = turn_id.next();
        let history_before = self.history.len();

        let span = tracing::info_span!("turn", session_id = %self.id, %turn_id);
        let result = self
            .run_turn_inner(turn_id, input, cancel, sink)
            .instrument(span)
            .await;

        if result.is_err() {
            self.history.truncate(history_before);
        }
        result
    }

    async fn run_turn_inner(
        &mut self,
        turn_id: TurnId,
        input: String,
        cancel: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<TurnOutcome, SinkError> {
        sink.emit(&SessionEvent::UserMessage {
            turn_id,
            text: input.clone(),
        })?;
        self.history.push(Message::User { text: input });

        let mut requests = 0;
        let outcome = loop {
            if requests == MAX_REQUESTS_PER_TURN {
                tracing::warn!(requests, "the turn reached the limit of model requests");
                sink.emit(&SessionEvent::Error {
                    turn_id,
                    message: format!(
                        "the turn reached the limit of {MAX_REQUESTS_PER_TURN} model requests"
                    ),
                })?;
                break TurnOutcome::Failed;
            }
            requests += 1;

            let (text, tool_calls) = match self.receive_reply(turn_id, cancel, sink).await? {
                Reply::Complete { text, tool_calls } => (text, tool_calls),
                Reply::Cancelled => break TurnOutcome::Cancelled,
                Reply::Failed(error) => {
                    tracing::warn!(%error, "provider failed");
                    sink.emit(&SessionEvent::Error {
                        turn_id,
                        message: self.explain(&error),
                    })?;
                    break TurnOutcome::Failed;
                }
            };

            sink.emit(&SessionEvent::AssistantMessage {
                turn_id,
                text: text.clone(),
            })?;
            self.history.push(Message::Assistant {
                text,
                tool_calls: tool_calls.clone(),
            });
            if tool_calls.is_empty() {
                break TurnOutcome::Completed;
            }

            // Runs through every call even after a cancellation, so that each request in
            // the history has an outcome. Providers reject a history where one is missing.
            for call in tool_calls {
                let call_id = call.id.clone();
                let span = tracing::info_span!("tool_call", %call_id, tool = %call.name);
                let outcome = self
                    .handle_tool_call(turn_id, call, cancel, sink)
                    .instrument(span)
                    .await?;
                sink.emit(&SessionEvent::ToolResult {
                    turn_id,
                    call_id: call_id.clone(),
                    outcome: outcome.clone(),
                })?;
                self.history.push(Message::Tool { call_id, outcome });
            }
            if cancel.is_cancelled() {
                break TurnOutcome::Cancelled;
            }
        };

        sink.emit(&SessionEvent::TurnFinished { turn_id, outcome })?;
        Ok(outcome)
    }

    /// Describes a provider failure to the user.
    fn explain(&self, error: &ProviderError) -> String {
        let tools_may_be_the_cause = matches!(error, ProviderError::InvalidRequest(_))
            && self.capabilities.as_ref().is_some_and(|capabilities| {
                capabilities.tools == Support::Unknown && capabilities.allow_tools()
            });
        if tools_may_be_the_cause {
            // The provider may say that tools are the problem, but not how to solve it.
            format!(
                "{error}\nIf this model does not support tools, set tools = false for it in \
                 config.toml."
            )
        } else {
            error.to_string()
        }
    }

    /// Returns the tools to offer to the model, or `None` if the turn was cancelled.
    async fn offered_tools(
        &mut self,
        turn_id: TurnId,
        cancel: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<Option<Vec<ToolSpec>>, SinkError> {
        let specs = self.tools.specs();
        if specs.is_empty() {
            return Ok(Some(specs));
        }

        let allowed = if let Some(capabilities) = &self.capabilities {
            capabilities.allow_tools()
        } else {
            let lookup = self.provider.capabilities();
            let Some(capabilities) = cancel.run_until_cancelled(lookup).await else {
                return Ok(None);
            };
            tracing::debug!(?capabilities, "the provider described the model");
            let allowed = capabilities.allow_tools();
            if !allowed {
                sink.emit(&SessionEvent::Notice {
                    turn_id,
                    notice: Notice::ToolsNotOffered,
                })?;
            }
            self.capabilities = Some(capabilities);
            allowed
        };
        Ok(Some(if allowed { specs } else { Vec::new() }))
    }

    async fn receive_reply(
        &mut self,
        turn_id: TurnId,
        cancel: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<Reply, SinkError> {
        if cancel.is_cancelled() {
            return Ok(Reply::Cancelled);
        }
        let Some(tools) = self.offered_tools(turn_id, cancel, sink).await? else {
            return Ok(Reply::Cancelled);
        };

        let mut stream = self.provider.stream(ProviderRequest {
            instructions: self.instructions.clone(),
            messages: self.history.clone(),
            tools,
        });
        let mut text = String::new();
        let mut tool_calls = Vec::new();

        loop {
            // Checked explicitly so that a stream that is always ready cannot outrun a
            // cancellation.
            let next = if cancel.is_cancelled() {
                None
            } else {
                cancel.run_until_cancelled(stream.next()).await
            };
            match next {
                None => return Ok(Reply::Cancelled),
                Some(None) => {
                    return Ok(Reply::Failed(ProviderError::StreamInterrupted(
                        "the stream ended before the reply was complete".into(),
                    )));
                }
                Some(Some(Err(error))) => return Ok(Reply::Failed(error)),
                Some(Some(Ok(ProviderEvent::TextDelta(delta)))) => {
                    text.push_str(&delta);
                    sink.emit(&SessionEvent::AssistantDelta {
                        turn_id,
                        text: delta,
                    })?;
                }
                Some(Some(Ok(ProviderEvent::ReasoningStarted))) => {
                    sink.emit(&SessionEvent::ReasoningStarted { turn_id })?;
                }
                Some(Some(Ok(ProviderEvent::Notice(notice)))) => {
                    sink.emit(&SessionEvent::Notice { turn_id, notice })?;
                }
                Some(Some(Ok(ProviderEvent::ToolCall(call)))) => tool_calls.push(call),
                Some(Some(Ok(ProviderEvent::Completed))) => {
                    return Ok(Reply::Complete { text, tool_calls });
                }
            }
        }
    }

    async fn handle_tool_call(
        &self,
        turn_id: TurnId,
        call: ToolCall,
        cancel: &CancellationToken,
        sink: &mut dyn EventSink,
    ) -> Result<ToolOutcome, SinkError> {
        sink.emit(&SessionEvent::ToolCallRequested {
            turn_id,
            call: call.clone(),
        })?;

        if cancel.is_cancelled() {
            return Ok(ToolOutcome::Cancelled);
        }
        let Some(decision) = cancel.run_until_cancelled(self.policy.decide(&call)).await else {
            return Ok(ToolOutcome::Cancelled);
        };
        sink.emit(&SessionEvent::ToolCallDecision {
            turn_id,
            call_id: call.id.clone(),
            decision: decision.clone(),
        })?;
        if let PermissionDecision::Deny { reason, .. } = decision {
            tracing::info!(%reason, "tool call denied");
            return Ok(ToolOutcome::Denied { reason });
        }

        let Some(tool) = self.tools.get(&call.name) else {
            return Ok(ToolOutcome::Failed {
                message: format!("unknown tool: {}", call.name),
            });
        };
        if cancel.is_cancelled() {
            return Ok(ToolOutcome::Cancelled);
        }
        let result = cancel
            .run_until_cancelled(tool.execute(call.arguments))
            .await;
        Ok(match result {
            None => ToolOutcome::Cancelled,
            Some(Ok(output)) => ToolOutcome::Success { output },
            Some(Err(error)) => ToolOutcome::Failed {
                message: error.to_string(),
            },
        })
    }
}
