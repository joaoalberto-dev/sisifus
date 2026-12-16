use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use futures::{StreamExt, stream};
use sisifus_core::{
    Provider, ProviderError, ProviderEvent, ProviderRequest, ProviderStream, ToolCall, ToolCallId,
};

/// One step of a scripted reply.
#[derive(Clone, Debug, PartialEq)]
pub enum FakeStep {
    /// Streams a fragment of text.
    Delta(String),
    /// Requests a tool. The provider numbers the calls: `call-1`, `call-2` and so on.
    ToolCall {
        /// The name of the tool.
        name: String,
        /// The arguments.
        arguments: serde_json::Value,
    },
    /// Fails the reply. Later steps are not played.
    Fail(ProviderError),
    /// Ends the stream without completing the reply, like a dropped connection.
    CutShort,
    /// Never produces anything again, like a stalled connection.
    Hang,
}

/// A deterministic provider that plays back scripted replies, one per request.
///
/// A reply completes by itself after its last step, unless a step ends it earlier.
pub struct FakeProvider {
    replies: Vec<Vec<FakeStep>>,
    repeat: bool,
    delay: Duration,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    requests: Vec<ProviderRequest>,
    tool_calls: usize,
}

impl FakeProvider {
    /// Plays each reply once. Requests beyond the script fail with
    /// [`ProviderError::ProviderUnavailable`].
    pub fn new(replies: Vec<Vec<FakeStep>>) -> Self {
        Self {
            replies,
            repeat: false,
            delay: Duration::ZERO,
            state: Mutex::default(),
        }
    }

    /// The script both binaries run: each turn requests the `echo` tool and then replies.
    /// It starts over after that, so a session can have any number of turns.
    pub fn demo() -> Self {
        let deltas = |text: &str| {
            text.split_inclusive(' ')
                .map(|word| FakeStep::Delta(word.into()))
                .collect::<Vec<_>>()
        };
        let mut first = deltas("Let me call a tool. ");
        first.push(FakeStep::ToolCall {
            name: "echo".into(),
            arguments: serde_json::json!({"text": "hello from the echo tool"}),
        });
        let second = deltas("The tool answered, so this scripted turn is complete.");

        Self {
            repeat: true,
            ..Self::new(vec![first, second])
        }
    }

    /// Waits before each step, to make streaming visible to a person.
    ///
    /// A delay other than zero requires a tokio runtime with time enabled.
    #[must_use]
    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// Returns every request received so far.
    pub fn requests(&self) -> Vec<ProviderRequest> {
        self.lock().requests.clone()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // The state is valid after every statement that changes it, so a panic elsewhere
        // cannot have left it half updated.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn next_reply(&self, request: ProviderRequest) -> Vec<Playback> {
        let mut state = self.lock();
        let mut index = state.requests.len();
        state.requests.push(request);
        if self.repeat && !self.replies.is_empty() {
            index %= self.replies.len();
        }
        let Some(reply) = self.replies.get(index) else {
            return vec![Playback::Item(Err(ProviderError::ProviderUnavailable(
                "the fake provider has no scripted reply left".into(),
            )))];
        };

        let mut playback = Vec::new();
        for step in reply {
            playback.push(match step {
                FakeStep::Delta(text) => Playback::Item(Ok(ProviderEvent::TextDelta(text.clone()))),
                FakeStep::ToolCall { name, arguments } => {
                    state.tool_calls += 1;
                    Playback::Item(Ok(ProviderEvent::ToolCall(ToolCall {
                        id: ToolCallId::new(format!("call-{}", state.tool_calls)),
                        name: name.clone(),
                        arguments: arguments.clone(),
                    })))
                }
                FakeStep::Fail(error) => {
                    playback.push(Playback::Item(Err(error.clone())));
                    return playback;
                }
                FakeStep::CutShort => return playback,
                FakeStep::Hang => {
                    playback.push(Playback::Hang);
                    return playback;
                }
            });
        }
        playback.push(Playback::Item(Ok(ProviderEvent::Completed)));
        playback
    }
}

enum Playback {
    Item(Result<ProviderEvent, ProviderError>),
    Hang,
}

impl Provider for FakeProvider {
    fn stream(&self, request: ProviderRequest) -> ProviderStream {
        let delay = self.delay;
        stream::iter(self.next_reply(request))
            .then(move |playback| async move {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                match playback {
                    Playback::Item(item) => item,
                    Playback::Hang => std::future::pending().await,
                }
            })
            .boxed()
    }
}
