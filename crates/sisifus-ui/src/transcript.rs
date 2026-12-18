//! What the transcript shows, derived from session events. Contains no GPUI code.

use sisifus_core::{SessionEvent, ToolCallId, ToolOutcome, TurnOutcome};

/// One row of the transcript.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Item {
    User(String),
    Assistant(String),
    Tool {
        call_id: ToolCallId,
        name: String,
        /// `None` while the call is in progress.
        outcome: Option<ToolOutcome>,
    },
    Notice(String),
    Error(String),
}

/// The rows of the transcript, oldest first.
#[derive(Default)]
pub(crate) struct Transcript {
    items: Vec<Item>,
    /// The row that receives deltas, while a reply is streaming.
    streaming: Option<usize>,
}

impl Transcript {
    pub(crate) fn items(&self) -> &[Item] {
        &self.items
    }

    /// Applies an event. Returns the index of the row it added or changed, if any.
    pub(crate) fn apply(&mut self, event: SessionEvent) -> Option<usize> {
        match event {
            // Written by the store before any turn; the window shows the root when it
            // connects instead.
            SessionEvent::SessionStarted { .. } => None,
            SessionEvent::UserMessage { text, .. } => Some(self.push(Item::User(text))),
            SessionEvent::Notice { notice, .. } => {
                Some(self.push(Item::Notice(notice.to_string())))
            }
            // Shown below the message field, while it lasts.
            SessionEvent::ReasoningStarted { .. } => None,
            SessionEvent::AssistantDelta { text, .. } => {
                if let Some(index) = self.streaming
                    && let Some(Item::Assistant(current)) = self.items.get_mut(index)
                {
                    current.push_str(&text);
                    return Some(index);
                }
                let index = self.push(Item::Assistant(text));
                self.streaming = Some(index);
                Some(index)
            }
            SessionEvent::AssistantMessage { text, .. } => {
                // The deltas already showed the text. Without any, the reply is either
                // empty, because it only requests tools, or it arrived all at once.
                if self.streaming.take().is_none() && !text.is_empty() {
                    return Some(self.push(Item::Assistant(text)));
                }
                None
            }
            SessionEvent::ToolCallRequested { call, .. } => Some(self.push(Item::Tool {
                call_id: call.id,
                name: call.name,
                outcome: None,
            })),
            // The result that follows says whether the call was denied.
            SessionEvent::ToolCallDecision { .. } => None,
            SessionEvent::ToolResult {
                call_id, outcome, ..
            } => {
                let index = self.items.iter().rposition(
                    |item| matches!(item, Item::Tool { call_id: id, .. } if *id == call_id),
                )?;
                if let Item::Tool { outcome: slot, .. } = &mut self.items[index] {
                    *slot = Some(outcome);
                }
                Some(index)
            }
            SessionEvent::Error { message, .. } => Some(self.push_error(message)),
            SessionEvent::TurnFinished { outcome, .. } => {
                self.streaming = None;
                (outcome == TurnOutcome::Cancelled)
                    .then(|| self.push(Item::Notice("Cancelled".into())))
            }
        }
    }

    /// Adds a problem that is not part of the session. Returns its index.
    pub(crate) fn push_notice(&mut self, message: String) -> usize {
        self.push(Item::Notice(message))
    }

    pub(crate) fn push_error(&mut self, message: String) -> usize {
        self.push(Item::Error(message))
    }

    fn push(&mut self, item: Item) -> usize {
        self.items.push(item);
        self.items.len() - 1
    }
}

#[cfg(test)]
mod tests {
    use sisifus_core::{Notice, ToolCall, TurnId};

    use super::*;

    const TURN: TurnId = TurnId::FIRST;

    fn delta(text: &str) -> SessionEvent {
        SessionEvent::AssistantDelta {
            turn_id: TURN,
            text: text.into(),
        }
    }

    fn message(text: &str) -> SessionEvent {
        SessionEvent::AssistantMessage {
            turn_id: TURN,
            text: text.into(),
        }
    }

    #[test]
    fn deltas_of_one_reply_share_a_row() {
        let mut transcript = Transcript::default();

        assert_eq!(transcript.apply(delta("a")), Some(0));
        assert_eq!(transcript.apply(delta("b")), Some(0));
        assert_eq!(transcript.apply(message("ab")), None);
        assert_eq!(transcript.apply(delta("c")), Some(1));

        assert_eq!(
            transcript.items(),
            [Item::Assistant("ab".into()), Item::Assistant("c".into())]
        );
    }

    #[test]
    fn a_notice_gets_a_row_and_reasoning_does_not() {
        let mut transcript = Transcript::default();

        let reasoning = SessionEvent::ReasoningStarted { turn_id: TURN };
        assert_eq!(transcript.apply(reasoning), None);
        let notice = SessionEvent::Notice {
            turn_id: TURN,
            notice: Notice::ReplyTruncated,
        };
        assert_eq!(transcript.apply(notice), Some(0));

        assert_eq!(
            transcript.items(),
            [Item::Notice(Notice::ReplyTruncated.to_string())]
        );
    }

    #[test]
    fn a_reply_without_deltas_is_shown_unless_empty() {
        let mut transcript = Transcript::default();

        assert_eq!(transcript.apply(message("")), None);
        assert_eq!(transcript.apply(message("whole")), Some(0));
    }

    #[test]
    fn a_result_completes_the_row_of_its_call() {
        let mut transcript = Transcript::default();
        for id in ["1", "2"] {
            transcript.apply(SessionEvent::ToolCallRequested {
                turn_id: TURN,
                call: ToolCall {
                    id: ToolCallId::new(id),
                    name: "echo".into(),
                    arguments: ().into(),
                },
            });
        }

        let changed = transcript.apply(SessionEvent::ToolResult {
            turn_id: TURN,
            call_id: ToolCallId::new("1"),
            outcome: ToolOutcome::Cancelled,
        });

        assert_eq!(changed, Some(0));
        assert!(matches!(
            transcript.items(),
            [
                Item::Tool {
                    outcome: Some(ToolOutcome::Cancelled),
                    ..
                },
                Item::Tool { outcome: None, .. }
            ]
        ));
    }

    #[test]
    fn cancelling_closes_the_streaming_row() {
        let mut transcript = Transcript::default();
        transcript.apply(delta("half"));
        transcript.apply(SessionEvent::TurnFinished {
            turn_id: TURN,
            outcome: TurnOutcome::Cancelled,
        });

        assert_eq!(transcript.apply(delta("new")), Some(2));
    }
}
