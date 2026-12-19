use serde::{Deserialize, Serialize};

use crate::{Notice, PermissionDecision, ToolCall, ToolCallId, ToolOutcome, TurnId};

/// Something that happened in a session.
///
/// Events are what the turn loop produces, what the store persists and what the
/// interfaces display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionEvent {
    /// The session started. This is the first record of a session log, written by the
    /// store when the log is created. The turn loop never emits it.
    SessionStarted {
        /// The canonical path of the project root, or `None` when the session has none.
        project_root: Option<String>,
        /// The instructions the model reads before the conversation, exactly as sent. Empty
        /// in logs written before they existed. See ADR 0014.
        #[serde(default)]
        instructions: String,
    },
    /// The user sent a message. This starts a turn.
    UserMessage {
        /// The turn being started.
        turn_id: TurnId,
        /// The text of the message.
        text: String,
    },
    /// The model started to reason before answering. What it thought is not recorded.
    ReasoningStarted {
        /// The current turn.
        turn_id: TurnId,
    },
    /// Something the user should know happened. The turn goes on.
    Notice {
        /// The current turn.
        turn_id: TurnId,
        /// What happened.
        notice: Notice,
    },
    /// A fragment of the reply arrived.
    AssistantDelta {
        /// The current turn.
        turn_id: TurnId,
        /// The fragment.
        text: String,
    },
    /// A reply completed. Its text is the concatenation of the deltas before it.
    AssistantMessage {
        /// The current turn.
        turn_id: TurnId,
        /// The whole text. Empty when the model only requested tools.
        text: String,
    },
    /// The model asked to run a tool.
    ToolCallRequested {
        /// The current turn.
        turn_id: TurnId,
        /// The request.
        call: ToolCall,
    },
    /// The permission policy decided about a tool call.
    ToolCallDecision {
        /// The current turn.
        turn_id: TurnId,
        /// The call the decision is about.
        call_id: ToolCallId,
        /// The decision.
        decision: PermissionDecision,
    },
    /// A tool call got its outcome.
    ToolResult {
        /// The current turn.
        turn_id: TurnId,
        /// The call that got the outcome.
        call_id: ToolCallId,
        /// The outcome.
        outcome: ToolOutcome,
    },
    /// The turn ended. This is always the last event of a turn.
    TurnFinished {
        /// The turn that ended.
        turn_id: TurnId,
        /// How it ended.
        outcome: TurnOutcome,
    },
    /// Something prevented the turn from completing.
    Error {
        /// The current turn.
        turn_id: TurnId,
        /// A description of the problem.
        message: String,
    },
}

/// How a turn ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnOutcome {
    /// The model gave its final reply.
    Completed,
    /// The turn was cancelled.
    Cancelled,
    /// The provider failed.
    Failed,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DecidedBy;

    #[test]
    fn events_survive_json() {
        let call_id = ToolCallId::new("call-1");
        let turn_id = TurnId::FIRST;
        let events = [
            SessionEvent::SessionStarted {
                project_root: Some("/home/ana/code/app".into()),
                instructions: "You are working on a project named \"app\".\n".into(),
            },
            SessionEvent::SessionStarted {
                project_root: None,
                instructions: String::new(),
            },
            SessionEvent::UserMessage {
                turn_id,
                text: "olá 👋\n".into(),
            },
            SessionEvent::ReasoningStarted { turn_id },
            SessionEvent::Notice {
                turn_id,
                notice: Notice::ToolsNotOffered,
            },
            SessionEvent::ToolCallRequested {
                turn_id,
                call: ToolCall {
                    id: call_id.clone(),
                    name: "echo".into(),
                    arguments: serde_json::json!({"text": "hi"}),
                },
            },
            SessionEvent::ToolCallDecision {
                turn_id,
                call_id: call_id.clone(),
                decision: PermissionDecision::Allow {
                    by: DecidedBy::Policy,
                },
            },
            SessionEvent::ToolCallDecision {
                turn_id,
                call_id: call_id.clone(),
                decision: PermissionDecision::Allow {
                    by: DecidedBy::User,
                },
            },
            SessionEvent::ToolCallDecision {
                turn_id,
                call_id: call_id.clone(),
                decision: PermissionDecision::Deny {
                    reason: "no".into(),
                    by: DecidedBy::Policy,
                },
            },
            SessionEvent::ToolCallDecision {
                turn_id,
                call_id: call_id.clone(),
                decision: PermissionDecision::Deny {
                    reason: "refused".into(),
                    by: DecidedBy::User,
                },
            },
            SessionEvent::ToolResult {
                turn_id,
                call_id,
                outcome: ToolOutcome::Cancelled,
            },
            SessionEvent::TurnFinished {
                turn_id,
                outcome: TurnOutcome::Cancelled,
            },
        ];

        for event in events {
            let json = serde_json::to_string(&event).unwrap();
            assert_eq!(serde_json::from_str::<SessionEvent>(&json).unwrap(), event);
        }
    }

    #[test]
    fn events_are_tagged_by_type() {
        let event = SessionEvent::TurnFinished {
            turn_id: TurnId::FIRST.next(),
            outcome: TurnOutcome::Completed,
        };

        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({"type": "turn_finished", "turn_id": 2, "outcome": "completed"})
        );
    }

    #[test]
    fn a_session_without_a_root_records_null() {
        let event = SessionEvent::SessionStarted {
            project_root: None,
            instructions: "text".into(),
        };

        assert_eq!(
            serde_json::to_value(event).unwrap(),
            serde_json::json!({"type": "session_started", "project_root": null, "instructions": "text"})
        );
    }

    #[test]
    fn a_log_written_before_instructions_is_still_read() {
        let event: SessionEvent = serde_json::from_value(
            serde_json::json!({"type": "session_started", "project_root": "/home/ana/app"}),
        )
        .unwrap();

        assert_eq!(
            event,
            SessionEvent::SessionStarted {
                project_root: Some("/home/ana/app".into()),
                instructions: String::new(),
            }
        );
    }

    #[test]
    fn a_log_written_before_decided_by_is_still_read() {
        let allow: SessionEvent = serde_json::from_value(serde_json::json!({
            "type": "tool_call_decision",
            "turn_id": 1,
            "call_id": "call-1",
            "decision": {"decision": "allow"},
        }))
        .unwrap();
        let deny: SessionEvent = serde_json::from_value(serde_json::json!({
            "type": "tool_call_decision",
            "turn_id": 1,
            "call_id": "call-1",
            "decision": {"decision": "deny", "reason": "no"},
        }))
        .unwrap();

        assert_eq!(
            allow,
            SessionEvent::ToolCallDecision {
                turn_id: TurnId::FIRST,
                call_id: ToolCallId::new("call-1"),
                decision: PermissionDecision::Allow {
                    by: DecidedBy::Policy,
                },
            }
        );
        assert_eq!(
            deny,
            SessionEvent::ToolCallDecision {
                turn_id: TurnId::FIRST,
                call_id: ToolCallId::new("call-1"),
                decision: PermissionDecision::Deny {
                    reason: "no".into(),
                    by: DecidedBy::Policy,
                },
            }
        );
    }

    #[test]
    fn a_notice_is_tagged_by_kind() {
        let event = SessionEvent::Notice {
            turn_id: TurnId::FIRST,
            notice: Notice::Retrying {
                attempt: 2,
                max_attempts: 5,
                delay_ms: 1000,
                reason: "busy".into(),
            },
        };
        let json = serde_json::json!({
            "type": "notice",
            "turn_id": 1,
            "notice": {
                "kind": "retrying",
                "attempt": 2,
                "max_attempts": 5,
                "delay_ms": 1000,
                "reason": "busy",
            },
        });

        assert_eq!(serde_json::to_value(&event).unwrap(), json);
        assert_eq!(serde_json::from_value::<SessionEvent>(json).unwrap(), event);
    }
}
