use serde::{Deserialize, Serialize};

use crate::ToolCallId;

/// One entry of the conversation history, in a provider-neutral format.
///
/// Each provider implementation translates this to and from its own wire format.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    /// Text typed by the user.
    User {
        /// The text.
        text: String,
    },
    /// A complete reply from the model.
    Assistant {
        /// The text of the reply. Empty when the model only requested tools.
        text: String,
        /// The tools the model asked to run, in order.
        tool_calls: Vec<ToolCall>,
    },
    /// What happened to one tool call.
    Tool {
        /// The call this answers.
        call_id: ToolCallId,
        /// The outcome.
        outcome: ToolOutcome,
    },
}

/// A request from the model to run a tool.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Links the call to its result.
    pub id: ToolCallId,
    /// The name of the requested tool. It comes from the model, so it may not exist.
    pub name: String,
    /// The arguments, not yet validated against the tool's schema.
    pub arguments: serde_json::Value,
}

/// What happened to a tool call. Every call gets exactly one outcome.
///
/// Text in here is data for the model to read. It is never interpreted as an instruction
/// by this program.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ToolOutcome {
    /// The tool ran to completion.
    Success {
        /// What the tool returned.
        output: String,
    },
    /// The tool does not exist or returned an error.
    Failed {
        /// Why it failed.
        message: String,
    },
    /// The permission policy refused the call, so the tool did not run.
    Denied {
        /// Why it was refused.
        reason: String,
    },
    /// The turn was cancelled before the tool finished.
    Cancelled,
}
