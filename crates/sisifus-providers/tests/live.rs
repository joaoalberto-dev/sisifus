//! A conversation with a real service, through the real turn loop.
//!
//! Ignored by default, because tests may not use the network. `AGENTS.md` of this crate says
//! how to run it.

#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "clippy.toml allows them in test functions, but not in their helpers"
)]

use std::{env, sync::Arc, time::Duration};

use futures::future::BoxFuture;
use sisifus_core::{
    DecidedBy, PermissionDecision, PermissionPolicy, Session, SessionEvent, SessionId, Tool,
    ToolCall, ToolError, ToolSet, ToolSpec, TurnOutcome,
};
use sisifus_providers::{OpenAiCompatible, OpenAiCompatibleSettings};
use tokio_util::sync::CancellationToken;

/// Reports a number that the model cannot guess, so that an answer with it proves that the
/// result of the tool arrived.
struct Thermometer;

const NAME: &str = "read_thermometer";
const READING: &str = "38.64";

impl Tool for Thermometer {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: NAME.into(),
            description: "Returns the temperature of a room, in degrees Celsius.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"room": {"type": "string"}},
                "required": ["room"],
            }),
        }
    }

    fn execute(&self, arguments: serde_json::Value) -> BoxFuture<'_, Result<String, ToolError>> {
        Box::pin(async move {
            match arguments.get("room").and_then(|room| room.as_str()) {
                Some(_) => Ok(READING.into()),
                None => Err(ToolError::InvalidArguments("room is missing".into())),
            }
        })
    }
}

struct Tools;

impl ToolSet for Tools {
    fn specs(&self) -> Vec<ToolSpec> {
        vec![Thermometer.spec()]
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        (name == NAME).then(|| Arc::new(Thermometer) as Arc<dyn Tool>)
    }
}

struct AllowAll;

impl PermissionPolicy for AllowAll {
    fn decide<'a>(&'a self, _call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(std::future::ready(PermissionDecision::Allow {
            by: DecidedBy::Policy,
        }))
    }
}

fn variable(name: &str) -> String {
    env::var(name).unwrap_or_else(|_| panic!("this test needs the variable {name}"))
}

async fn ask(session: &mut Session, text: &str) -> Vec<SessionEvent> {
    let mut events = Vec::new();
    let outcome = session
        .run_turn(text.into(), &CancellationToken::new(), &mut events)
        .await
        .unwrap();
    assert_eq!(outcome, TurnOutcome::Completed, "{events:#?}");
    events
}

/// The last complete message of the model.
fn answer(events: &[SessionEvent]) -> &str {
    events
        .iter()
        .rev()
        .find_map(|event| match event {
            SessionEvent::AssistantMessage { text, .. } => Some(text),
            _ => None,
        })
        .expect("the model did not answer")
}

#[tokio::test]
#[ignore = "talks to a real service"]
async fn a_model_uses_a_tool_and_remembers_the_conversation() {
    let mut settings = OpenAiCompatibleSettings::new(
        variable("SISIFUS_LIVE_BASE_URL"),
        variable("SISIFUS_LIVE_MODEL"),
    );
    settings.api_key = env::var("SISIFUS_LIVE_API_KEY").ok().map(Into::into);
    // Loading a local model can take minutes.
    settings.idle_timeout = Duration::from_secs(600);
    let mut session = Session::new(
        SessionId::new("live"),
        Arc::new(OpenAiCompatible::new(settings).unwrap()),
        Arc::new(Tools),
        Arc::new(AllowAll),
        String::new(),
    );

    let events = ask(
        &mut session,
        "Use the tool to read the temperature of the kitchen, and tell me the exact number.",
    )
    .await;
    assert!(
        events
            .iter()
            .any(|event| matches!(event, SessionEvent::ToolResult { .. })),
        "{events:#?}"
    );
    assert!(answer(&events).contains(READING), "{events:#?}");

    // The second turn sends the tool call and its result back as history.
    let events = ask(
        &mut session,
        "Without using the tool again: which number did it return?",
    )
    .await;
    assert!(answer(&events).contains(READING), "{events:#?}");
}
