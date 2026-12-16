use std::error::Error;

use crate::SessionEvent;

/// Receives the events of a session in the order they happen.
///
/// The turn loop waits for `emit` to return before it goes on, so an event is recorded
/// before its consequences start. Implementations may do short blocking work, such as
/// appending a line to a file, and must not wait for anything slower.
pub trait EventSink: Send {
    /// Records one event. An error aborts the turn.
    fn emit(&mut self, event: &SessionEvent) -> Result<(), SinkError>;
}

/// An event could not be recorded.
#[derive(Debug, thiserror::Error)]
#[error("could not record a session event")]
pub struct SinkError(#[source] Box<dyn Error + Send + Sync>);

impl SinkError {
    /// Wraps the underlying cause.
    pub fn new(source: impl Into<Box<dyn Error + Send + Sync>>) -> Self {
        Self(source.into())
    }
}

impl EventSink for Vec<SessionEvent> {
    fn emit(&mut self, event: &SessionEvent) -> Result<(), SinkError> {
        self.push(event.clone());
        Ok(())
    }
}
