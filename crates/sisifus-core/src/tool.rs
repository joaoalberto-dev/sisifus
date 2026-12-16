use std::sync::Arc;

use futures::future::BoxFuture;

/// Describes a tool to the model.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolSpec {
    /// The name the model uses to request the tool.
    pub name: String,
    /// What the tool does, written for the model.
    pub description: String,
    /// A JSON Schema for the arguments.
    pub input_schema: serde_json::Value,
}

/// Why a tool failed. The model sees the message.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ToolError {
    /// The arguments do not match the tool's schema.
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    /// The tool started and failed.
    #[error("{0}")]
    ExecutionFailed(String),
}

/// An operation the model can request.
pub trait Tool: Send + Sync {
    /// Describes the tool.
    fn spec(&self) -> ToolSpec;

    /// Runs the tool. The turn loop cancels it by dropping the future, so the
    /// implementation must release its resources, including child processes, on drop.
    fn execute(&self, arguments: serde_json::Value) -> BoxFuture<'_, Result<String, ToolError>>;
}

/// The tools available to a session.
pub trait ToolSet: Send + Sync {
    /// Describes every tool, in a stable order.
    fn specs(&self) -> Vec<ToolSpec>;

    /// Finds a tool by name.
    fn get(&self, name: &str) -> Option<Arc<dyn Tool>>;
}
