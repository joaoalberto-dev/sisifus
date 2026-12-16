//! Joins the fragments of tool calls.

use serde::Deserialize;
use serde_json::{Value, json};
use sisifus_core::{ProviderError, ProviderEvent, ToolCall, ToolCallId};

/// A piece of a call. The first one has the id and the name, and the others continue the
/// arguments.
#[derive(Deserialize)]
pub(super) struct Fragment {
    index: Option<u64>,
    id: Option<String>,
    function: Option<Function>,
}

#[derive(Default, Deserialize)]
struct Function {
    name: Option<String>,
    arguments: Option<String>,
}

/// A call whose fragments are still arriving.
pub(super) struct PartialCall {
    index: u64,
    id: String,
    name: String,
    /// JSON cut at any point, so it can only be read when it is complete.
    arguments: String,
}

/// Adds a fragment to the call it belongs to, or starts a new one.
pub(super) fn add(calls: &mut Vec<PartialCall>, fragment: Fragment) {
    let index = fragment.index.unwrap_or_default();
    let id = fragment.id.unwrap_or_default();
    let function = fragment.function.unwrap_or_default();
    let name = function.name.unwrap_or_default();
    let arguments = function.arguments.unwrap_or_default();

    // Some services give the same index to every call, so a different id starts a new one.
    let call = calls
        .iter_mut()
        .rfind(|call| call.index == index)
        .filter(|call| id.is_empty() || call.id.is_empty() || call.id == id);
    if let Some(call) = call {
        if call.id.is_empty() {
            call.id = id;
        }
        if call.name.is_empty() {
            call.name = name;
        }
        call.arguments.push_str(&arguments);
    } else {
        calls.push(PartialCall {
            index,
            id,
            name,
            arguments,
        });
    }
}

/// Turns complete calls into events, in the order in which they started. One bad call fails
/// all of them, because the model may have meant them to run together.
pub(super) fn finish(calls: Vec<PartialCall>) -> Result<Vec<ProviderEvent>, ProviderError> {
    calls
        .into_iter()
        .map(|call| {
            if call.id.is_empty() || call.name.is_empty() {
                return Err(ProviderError::InvalidResponse(
                    "a tool call has no id or no name".into(),
                ));
            }
            Ok(ProviderEvent::ToolCall(ToolCall {
                id: ToolCallId::new(call.id),
                name: call.name,
                arguments: parse(call.arguments),
            }))
        })
        .collect()
}

/// Reads the arguments. Invalid ones are passed on as text: the tool refuses them, and the
/// model sees why and can try again.
fn parse(arguments: String) -> Value {
    if arguments.trim().is_empty() {
        // Some models send nothing for a tool without parameters.
        return json!({});
    }
    serde_json::from_str(&arguments).unwrap_or(Value::String(arguments))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(fragments: Value) -> Result<Vec<ProviderEvent>, ProviderError> {
        let mut calls = Vec::new();
        for fragment in serde_json::from_value::<Vec<Fragment>>(fragments).unwrap() {
            add(&mut calls, fragment);
        }
        finish(calls)
    }

    fn start(index: u64, id: &str, arguments: &str) -> Value {
        json!({"index": index, "id": id, "function": {"name": "echo", "arguments": arguments}})
    }

    fn more(index: u64, arguments: &str) -> Value {
        json!({"index": index, "function": {"arguments": arguments}})
    }

    fn call(id: &str, arguments: Value) -> ProviderEvent {
        ProviderEvent::ToolCall(ToolCall {
            id: ToolCallId::new(id),
            name: "echo".into(),
            arguments,
        })
    }

    #[test]
    fn fragments_reach_their_call() {
        let expected = [call("a", json!({"n": 1})), call("b", json!({"n": 2}))];

        let interleaved = json!([
            start(0, "a", ""),
            start(1, "b", "{\"n\""),
            more(0, "{\"n\":"),
            more(1, ":2}"),
            more(0, "1}"),
        ]);
        let same_index = json!([
            start(0, "a", "{\"n\":"),
            more(0, "1}"),
            start(0, "b", "{\"n\":"),
            more(0, "2}"),
        ]);
        let no_index = json!([
            {"id": "a", "function": {"name": "echo", "arguments": "{\"n\":1}"}},
            {"id": "b", "function": {"name": "echo", "arguments": "{\"n\":2}"}},
        ]);

        for fragments in [interleaved, same_index, no_index] {
            assert_eq!(join(fragments).unwrap(), expected);
        }
    }

    #[test]
    fn a_repeated_or_late_id_and_name_do_not_start_a_call() {
        let repeated = json!([start(0, "a", "{\"n\":"), start(0, "a", "1}")]);
        let late = json!([{"index": 0}, start(0, "a", "{\"n\":1}")]);
        let empty = json!([start(0, "a", "{\"n\":"), start(0, "", "1}")]);

        for fragments in [repeated, late, empty] {
            assert_eq!(join(fragments).unwrap(), [call("a", json!({"n": 1}))]);
        }
    }

    #[test]
    fn strange_arguments_are_left_to_the_tool() {
        let cases = [
            ("", json!({})),
            (" \n", json!({})),
            ("[1]", json!([1])),
            ("null", json!(null)),
            ("{\"n\":", json!("{\"n\":")),
        ];

        for (arguments, expected) in cases {
            assert_eq!(
                join(json!([start(0, "a", arguments)])).unwrap(),
                [call("a", expected)]
            );
        }
    }

    #[test]
    fn a_call_needs_an_id_and_a_name() {
        for fragment in [
            json!({"index": 0, "function": {"name": "echo", "arguments": "{}"}}),
            json!({"index": 0, "id": "a", "function": {"arguments": "{}"}}),
            json!({"index": 0, "id": "a"}),
        ] {
            let error = join(json!([start(1, "b", "{}"), fragment])).unwrap_err();
            assert!(matches!(error, ProviderError::InvalidResponse(_)));
        }
    }
}
