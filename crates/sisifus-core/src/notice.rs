use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::duration::describe;

/// Something the user should know that does not stop the turn.
///
/// Its `Display` form is the text for the user.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Notice {
    /// There were tools, but the model does not support them.
    ToolsNotOffered,
    /// A request failed and will be repeated after a wait.
    Retrying {
        /// The number of the attempt about to start. The first request was number 1.
        attempt: u32,
        /// How many attempts there are in total.
        max_attempts: u32,
        /// How long the wait is, in milliseconds.
        delay_ms: u64,
        /// Why the last attempt failed.
        reason: String,
    },
    /// The reply reached the length limit of the model or the provider.
    ReplyTruncated,
    /// The provider stopped the reply because of its content.
    ReplyFiltered,
}

impl std::fmt::Display for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ToolsNotOffered => {
                f.write_str("This model does not support tools, so none were offered.")
            }
            Self::Retrying {
                attempt,
                max_attempts,
                delay_ms,
                reason,
            } => write!(
                f,
                "Trying again in {} (attempt {attempt} of {max_attempts}): {reason}",
                describe(Duration::from_millis(*delay_ms))
            ),
            Self::ReplyTruncated => f.write_str("The reply reached the length limit and was cut."),
            Self::ReplyFiltered => f.write_str("The provider's content filter stopped the reply."),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_notice_has_a_text_for_the_user() {
        let cases = [
            (
                Notice::ToolsNotOffered,
                "This model does not support tools, so none were offered.",
            ),
            (
                Notice::Retrying {
                    attempt: 2,
                    max_attempts: 5,
                    delay_ms: 12_000,
                    reason: "rate limit reached: busy".into(),
                },
                "Trying again in 12 s (attempt 2 of 5): rate limit reached: busy",
            ),
            (
                Notice::ReplyTruncated,
                "The reply reached the length limit and was cut.",
            ),
            (
                Notice::ReplyFiltered,
                "The provider's content filter stopped the reply.",
            ),
        ];

        for (notice, text) in cases {
            assert_eq!(notice.to_string(), text);
        }
    }
}
