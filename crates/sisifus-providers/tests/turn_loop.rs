//! Tests of the turn loop in `sisifus-core`, driven by [`FakeProvider`].
//!
//! They live here because `sisifus-core` may not depend on any internal crate, not even
//! for tests. See `docs/adr/0001-workspace-structure.md`.

#![expect(
    clippy::unwrap_used,
    reason = "clippy.toml allows unwrap in test functions, but not in their helpers"
)]

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use futures::{FutureExt, future::BoxFuture};
use sisifus_core::{
    DecidedBy, EventSink, Message, ModelCapabilities, Notice, PermissionDecision, PermissionPolicy,
    ProviderError, Session, SessionEvent, SessionId, SinkError, Support, Tool, ToolCall,
    ToolCallId, ToolError, ToolOutcome, ToolSet, ToolSpec, TurnId, TurnOutcome,
};
use sisifus_providers::{FakeProvider, FakeStep};
use tokio_util::sync::CancellationToken;

const TURN: TurnId = TurnId::FIRST;

enum Policy {
    Allow,
    Deny,
    Hang,
}

impl PermissionPolicy for Policy {
    fn decide<'a>(&'a self, _call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move {
            match self {
                Self::Allow => PermissionDecision::Allow {
                    by: DecidedBy::Policy,
                },
                Self::Deny => PermissionDecision::Deny {
                    reason: "not today".into(),
                    by: DecidedBy::Policy,
                },
                Self::Hang => std::future::pending().await,
            }
        })
    }
}

/// Offers one tool, `probe`, and counts how often it runs.
#[derive(Clone, Default)]
struct Probe {
    runs: Arc<AtomicUsize>,
    hang: bool,
}

impl Tool for Probe {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "probe".into(),
            description: "Counts its runs.".into(),
            input_schema: serde_json::json!({"type": "object"}),
        }
    }

    fn execute(&self, _arguments: serde_json::Value) -> BoxFuture<'_, Result<String, ToolError>> {
        Box::pin(async move {
            self.runs.fetch_add(1, Ordering::SeqCst);
            if self.hang {
                std::future::pending::<()>().await;
            }
            Ok("probed".into())
        })
    }
}

impl ToolSet for Probe {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![self.spec()]
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        (name == "probe").then(|| Arc::new(self.clone()) as Arc<dyn Tool>)
    }
}

/// Records events and cancels the turn as soon as one matches.
struct CancelOn {
    events: Vec<SessionEvent>,
    cancel: CancellationToken,
    matches: fn(&SessionEvent) -> bool,
}

impl EventSink for CancelOn {
    fn emit(&mut self, event: &SessionEvent) -> Result<(), SinkError> {
        if (self.matches)(event) {
            self.cancel.cancel();
        }
        self.events.emit(event)
    }
}

/// Accepts a number of events and then fails.
struct FailAfter(usize);

impl EventSink for FailAfter {
    fn emit(&mut self, _event: &SessionEvent) -> Result<(), SinkError> {
        self.0 = self
            .0
            .checked_sub(1)
            .ok_or_else(|| SinkError::new("disk full"))?;
        Ok(())
    }
}

fn delta(text: &str) -> FakeStep {
    FakeStep::Delta(text.into())
}

fn call(name: &str) -> FakeStep {
    FakeStep::ToolCall {
        name: name.into(),
        arguments: serde_json::json!({}),
    }
}

fn session(provider: &Arc<FakeProvider>, tools: &Probe, policy: Policy) -> Session {
    Session::new(
        SessionId::new("test"),
        provider.clone(),
        Arc::new(tools.clone()),
        Arc::new(policy),
        String::new(),
    )
}

async fn run(session: &mut Session) -> (TurnOutcome, Vec<SessionEvent>) {
    let mut events = Vec::new();
    let outcome = session
        .run_turn("hi".into(), &CancellationToken::new(), &mut events)
        .await
        .unwrap();
    (outcome, events)
}

async fn run_cancelling(
    session: &mut Session,
    matches: fn(&SessionEvent) -> bool,
) -> (TurnOutcome, Vec<SessionEvent>) {
    let cancel = CancellationToken::new();
    let mut sink = CancelOn {
        events: Vec::new(),
        cancel: cancel.clone(),
        matches,
    };
    let outcome = session
        .run_turn("hi".into(), &cancel, &mut sink)
        .await
        .unwrap();
    (outcome, sink.events)
}

fn outcomes(events: &[SessionEvent]) -> Vec<ToolOutcome> {
    events
        .iter()
        .filter_map(|event| match event {
            SessionEvent::ToolResult { outcome, .. } => Some(outcome.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn allowed_tool_runs_and_its_output_returns_to_the_provider() {
    let provider = Arc::new(FakeProvider::new(vec![
        vec![call("probe")],
        vec![delta("all "), delta("done")],
    ]));
    let tools = Probe::default();
    let mut session = session(&provider, &tools, Policy::Allow);

    let (outcome, events) = run(&mut session).await;

    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(tools.runs.load(Ordering::SeqCst), 1);
    let call_id = ToolCallId::new("call-1");
    assert_eq!(
        events,
        [
            SessionEvent::UserMessage {
                turn_id: TURN,
                text: "hi".into()
            },
            SessionEvent::AssistantMessage {
                turn_id: TURN,
                text: String::new()
            },
            SessionEvent::ToolCallRequested {
                turn_id: TURN,
                call: ToolCall {
                    id: call_id.clone(),
                    name: "probe".into(),
                    arguments: serde_json::json!({}),
                }
            },
            SessionEvent::ToolCallDecision {
                turn_id: TURN,
                call_id: call_id.clone(),
                decision: PermissionDecision::Allow {
                    by: DecidedBy::Policy
                }
            },
            SessionEvent::ToolResult {
                turn_id: TURN,
                call_id: call_id.clone(),
                outcome: ToolOutcome::Success {
                    output: "probed".into()
                }
            },
            SessionEvent::AssistantDelta {
                turn_id: TURN,
                text: "all ".into()
            },
            SessionEvent::AssistantDelta {
                turn_id: TURN,
                text: "done".into()
            },
            SessionEvent::AssistantMessage {
                turn_id: TURN,
                text: "all done".into()
            },
            SessionEvent::TurnFinished {
                turn_id: TURN,
                outcome: TurnOutcome::Completed
            },
        ]
    );
    let requests = provider.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(
        requests[1].messages.last(),
        Some(&Message::Tool {
            call_id,
            outcome: ToolOutcome::Success {
                output: "probed".into()
            }
        })
    );
}

#[tokio::test]
async fn denied_tool_does_not_run_and_the_provider_learns_why() {
    let provider = Arc::new(FakeProvider::new(vec![
        vec![call("probe")],
        vec![delta("understood")],
    ]));
    let tools = Probe::default();
    let mut session = session(&provider, &tools, Policy::Deny);

    let (outcome, events) = run(&mut session).await;

    let denied = ToolOutcome::Denied {
        reason: "not today".into(),
    };
    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(tools.runs.load(Ordering::SeqCst), 0);
    assert_eq!(outcomes(&events), std::slice::from_ref(&denied));
    assert_eq!(
        provider.requests()[1].messages.last(),
        Some(&Message::Tool {
            call_id: ToolCallId::new("call-1"),
            outcome: denied
        })
    );
}

#[tokio::test]
async fn unknown_tool_fails_the_call_but_not_the_turn() {
    let provider = Arc::new(FakeProvider::new(vec![vec![call("missing")], vec![]]));
    let mut session = session(&provider, &Probe::default(), Policy::Allow);

    let (outcome, events) = run(&mut session).await;

    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(
        outcomes(&events),
        [ToolOutcome::Failed {
            message: "unknown tool: missing".into()
        }]
    );
}

#[tokio::test]
async fn cancelling_mid_stream_ends_the_turn_and_drops_the_partial_reply() {
    let provider = Arc::new(FakeProvider::new(vec![vec![
        delta("partial"),
        FakeStep::Hang,
    ]]));
    let mut session = session(&provider, &Probe::default(), Policy::Allow);

    let (outcome, events) = run_cancelling(&mut session, |event| {
        matches!(event, SessionEvent::AssistantDelta { .. })
    })
    .await;

    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert_eq!(
        events.last(),
        Some(&SessionEvent::TurnFinished {
            turn_id: TURN,
            outcome: TurnOutcome::Cancelled
        })
    );
    assert_eq!(session.history(), [Message::User { text: "hi".into() }]);
}

#[tokio::test]
async fn cancelling_stops_a_stream_that_is_always_ready() {
    let provider = Arc::new(FakeProvider::new(vec![vec![delta("x"); 100]]));
    let mut session = session(&provider, &Probe::default(), Policy::Allow);

    let (outcome, events) = run_cancelling(&mut session, |event| {
        matches!(event, SessionEvent::AssistantDelta { .. })
    })
    .await;

    assert_eq!(outcome, TurnOutcome::Cancelled);
    // The message, the one delta that triggered the cancellation, and the end.
    assert_eq!(events.len(), 3);
}

#[tokio::test]
async fn cancelling_a_running_tool_gives_every_call_an_outcome() {
    let provider = Arc::new(FakeProvider::new(vec![vec![call("probe"), call("probe")]]));
    let tools = Probe {
        hang: true,
        ..Probe::default()
    };
    let mut session = session(&provider, &tools, Policy::Allow);
    let cancel = CancellationToken::new();
    let mut events = Vec::new();

    let runs = tools.runs.clone();
    let cancel_once_running = async {
        while runs.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(
        session.run_turn("hi".into(), &cancel, &mut events),
        cancel_once_running
    );

    assert_eq!(outcome.unwrap(), TurnOutcome::Cancelled);
    assert_eq!(tools.runs.load(Ordering::SeqCst), 1);
    assert_eq!(
        outcomes(&events),
        [ToolOutcome::Cancelled, ToolOutcome::Cancelled]
    );
}

#[tokio::test]
async fn cancelling_while_the_policy_decides_does_not_run_the_tool() {
    let provider = Arc::new(FakeProvider::new(vec![vec![call("probe")]]));
    let tools = Probe::default();
    let mut session = session(&provider, &tools, Policy::Hang);

    let cancel = CancellationToken::new();
    let mut events = Vec::new();
    let (outcome, ()) = tokio::join!(session.run_turn("hi".into(), &cancel, &mut events), async {
        tokio::task::yield_now().await;
        cancel.cancel();
    });

    assert_eq!(outcome.unwrap(), TurnOutcome::Cancelled);
    assert_eq!(tools.runs.load(Ordering::SeqCst), 0);
    assert_eq!(outcomes(&events), [ToolOutcome::Cancelled]);
}

#[tokio::test]
async fn provider_error_is_reported_and_the_session_stays_usable() {
    let provider = Arc::new(FakeProvider::new(vec![
        vec![
            delta("par"),
            FakeStep::Fail(ProviderError::ProviderUnavailable("overloaded".into())),
        ],
        vec![delta("recovered")],
    ]));
    let mut session = session(&provider, &Probe::default(), Policy::Allow);

    let (outcome, events) = run(&mut session).await;

    assert_eq!(outcome, TurnOutcome::Failed);
    assert_eq!(
        events[2..],
        [
            SessionEvent::Error {
                turn_id: TURN,
                message: "provider unavailable: overloaded".into()
            },
            SessionEvent::TurnFinished {
                turn_id: TURN,
                outcome: TurnOutcome::Failed
            },
        ]
    );
    assert_eq!(run(&mut session).await.0, TurnOutcome::Completed);
}

#[tokio::test]
async fn a_stream_that_is_cut_short_is_an_error_not_a_reply() {
    let provider = Arc::new(FakeProvider::new(vec![vec![
        delta("half"),
        FakeStep::CutShort,
    ]]));
    let mut session = session(&provider, &Probe::default(), Policy::Allow);

    let (outcome, events) = run(&mut session).await;

    assert_eq!(outcome, TurnOutcome::Failed);
    assert!(events.contains(&SessionEvent::Error {
        turn_id: TURN,
        message: "the reply was interrupted: the stream ended before the reply was complete".into()
    }));
}

#[tokio::test]
async fn a_failing_sink_stops_the_turn_before_the_tool_runs() {
    let provider = Arc::new(FakeProvider::new(vec![vec![call("probe")]]));
    let tools = Probe::default();
    let mut session = session(&provider, &tools, Policy::Allow);

    // Accepts the user message, the reply and the request; fails on the decision.
    let result = session
        .run_turn("hi".into(), &CancellationToken::new(), &mut FailAfter(3))
        .await;

    assert!(result.is_err());
    assert_eq!(tools.runs.load(Ordering::SeqCst), 0);
    assert_eq!(session.history(), []);
}

/// Offers nothing.
struct NoTools;

impl ToolSet for NoTools {
    fn specs(&self) -> Vec<ToolSpec> {
        Vec::new()
    }

    fn get(&self, _name: &str) -> Option<Arc<dyn Tool>> {
        None
    }
}

fn count_notices(events: &[SessionEvent]) -> usize {
    let is_notice = |event: &&SessionEvent| matches!(event, SessionEvent::Notice { .. });
    events.iter().filter(is_notice).count()
}

#[tokio::test]
async fn tools_are_offered_unless_the_model_is_known_not_to_support_them() {
    use Support::{Supported, Unknown, Unsupported};
    let cases = [
        (Supported, Supported, true),
        (Unknown, Unknown, true),
        (Unsupported, Supported, false),
        (Supported, Unsupported, false),
    ];

    for (tools, tool_call_streaming, offered) in cases {
        let replies = vec![vec![delta("one")], vec![delta("two")]];
        let provider = Arc::new(
            FakeProvider::new(replies).with_capabilities(ModelCapabilities {
                tools,
                tool_call_streaming,
                ..ModelCapabilities::default()
            }),
        );
        let mut session = session(&provider, &Probe::default(), Policy::Allow);

        let first = run(&mut session).await.1;
        let second = run(&mut session).await.1;

        for request in provider.requests() {
            assert_eq!(!request.tools.is_empty(), offered);
        }
        // The question is asked once, and the user is told once.
        assert_eq!(provider.capability_lookups(), 1);
        assert_eq!(count_notices(&first), usize::from(!offered));
        assert_eq!(count_notices(&second), 0);
        if !offered {
            assert_eq!(
                first[1],
                SessionEvent::Notice {
                    turn_id: TURN,
                    notice: Notice::ToolsNotOffered
                }
            );
        }
    }
}

#[tokio::test]
async fn nothing_is_asked_about_the_model_without_tools_to_offer() {
    let provider = Arc::new(FakeProvider::new(vec![vec![delta("hi")]]).with_hanging_capabilities());
    let mut session = Session::new(
        SessionId::new("test"),
        provider.clone(),
        Arc::new(NoTools),
        Arc::new(Policy::Allow),
        String::new(),
    );

    assert_eq!(run(&mut session).await.0, TurnOutcome::Completed);
    assert_eq!(provider.capability_lookups(), 0);
}

#[tokio::test]
async fn cancelling_while_asking_about_the_model_ends_the_turn() {
    let provider = Arc::new(FakeProvider::new(Vec::new()).with_hanging_capabilities());
    let mut session = session(&provider, &Probe::default(), Policy::Allow);
    let cancel = CancellationToken::new();
    let mut events = Vec::new();

    let outcome = {
        let mut turn = std::pin::pin!(session.run_turn("hi".into(), &cancel, &mut events));
        // The turn has to be waiting for the answer before it is cancelled.
        assert!(futures::poll!(turn.as_mut()).is_pending());
        assert_eq!(provider.capability_lookups(), 1);
        cancel.cancel();
        turn.await.unwrap()
    };

    assert_eq!(outcome, TurnOutcome::Cancelled);
    assert!(provider.requests().is_empty());
    // An unanswered question is asked again.
    assert!(run(&mut session).now_or_never().is_none());
    assert_eq!(provider.capability_lookups(), 2);
}

#[tokio::test]
async fn reasoning_and_notices_are_reported_in_order() {
    let notice = Notice::Retrying {
        attempt: 2,
        max_attempts: 5,
        delay_ms: 1000,
        reason: "busy".into(),
    };
    let provider = Arc::new(FakeProvider::new(vec![vec![
        FakeStep::Notice(notice.clone()),
        FakeStep::ReasoningStarted,
        delta("hi"),
    ]]));
    let mut session = session(&provider, &Probe::default(), Policy::Allow);

    let (outcome, events) = run(&mut session).await;

    assert_eq!(outcome, TurnOutcome::Completed);
    assert_eq!(
        events[1..4],
        [
            SessionEvent::Notice {
                turn_id: TURN,
                notice
            },
            SessionEvent::ReasoningStarted { turn_id: TURN },
            SessionEvent::AssistantDelta {
                turn_id: TURN,
                text: "hi".into()
            },
        ]
    );
}

#[tokio::test]
async fn a_rejected_request_hints_at_tools_only_if_their_support_is_unknown() {
    let invalid = || ProviderError::InvalidRequest("no".into());
    let cases = [
        (Support::Unknown, invalid(), true),
        (Support::Supported, invalid(), false),
        (Support::Unsupported, invalid(), false),
        (Support::Unknown, ProviderError::Auth("no".into()), false),
    ];

    for (tools, error, hinted) in cases {
        let plain = error.to_string();
        let provider = Arc::new(
            FakeProvider::new(vec![vec![FakeStep::Fail(error)]]).with_capabilities(
                ModelCapabilities {
                    tools,
                    ..ModelCapabilities::default()
                },
            ),
        );
        let mut session = session(&provider, &Probe::default(), Policy::Allow);

        let (_, events) = run(&mut session).await;

        let message = events
            .iter()
            .find_map(|event| match event {
                SessionEvent::Error { message, .. } => Some(message.clone()),
                _ => None,
            })
            .unwrap();
        assert!(message.starts_with(&plain));
        assert_eq!(message.contains("set tools = false"), hinted, "{message}");
    }
}

#[tokio::test]
async fn a_model_that_never_stops_calling_tools_is_stopped() {
    let provider = Arc::new(FakeProvider::new(vec![vec![call("probe")]; 30]));
    let probe = Probe::default();
    let mut session = session(&provider, &probe, Policy::Allow);

    let (outcome, events) = run(&mut session).await;

    assert_eq!(outcome, TurnOutcome::Failed);
    assert_eq!(provider.requests().len(), 20);
    assert_eq!(probe.runs.load(Ordering::SeqCst), 20);
    assert!(events.contains(&SessionEvent::Error {
        turn_id: TURN,
        message: "the turn reached the limit of 20 model requests".into()
    }));
}

#[tokio::test]
async fn every_request_carries_the_instructions() {
    let provider = Arc::new(FakeProvider::new(vec![
        vec![call("probe")],
        vec![delta("done")],
        vec![delta("again")],
    ]));
    let tools = Probe::default();
    let mut session = Session::new(
        SessionId::new("test"),
        provider.clone(),
        Arc::new(tools.clone()),
        Arc::new(Policy::Allow),
        "You are working on a project.".into(),
    );

    run(&mut session).await;
    run(&mut session).await;

    let requests = provider.requests();
    // Before and after a tool call, and in the next turn.
    assert_eq!(requests.len(), 3);
    for request in requests {
        assert_eq!(request.instructions, "You are working on a project.");
    }
    // They are not part of the conversation.
    assert!(
        session
            .history()
            .iter()
            .all(|message| !matches!(message, Message::User { text } if text.contains("project")))
    );
}
