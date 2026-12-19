use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::ToolCall;

/// Who made a [`PermissionDecision`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecidedBy {
    /// The policy decided alone, by its rules. Logs written before this field existed read as
    /// this value.
    #[default]
    Policy,
    /// The policy asked the user, and this is the user's answer.
    User,
}

/// Whether a tool call may run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum PermissionDecision {
    /// The tool may run.
    Allow {
        /// Who decided.
        #[serde(default)]
        by: DecidedBy,
    },
    /// The tool must not run.
    Deny {
        /// Why. The model sees this text.
        reason: String,
        /// Who decided.
        #[serde(default)]
        by: DecidedBy,
    },
}

/// Decides whether a tool call may run. The turn loop asks before every call.
///
/// The decision is asynchronous so that an implementation can wait for a person.
pub trait PermissionPolicy: Send + Sync {
    /// Decides about one call.
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision>;
}
