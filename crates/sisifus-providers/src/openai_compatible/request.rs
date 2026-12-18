use serde_json::{Value, json};
use sisifus_core::{Message, ProviderRequest, ToolCall, ToolOutcome, ToolSpec};

/// Translates a request to the JSON of Chat Completions.
///
/// Leaves out everything optional, such as `max_tokens`, so that the defaults of the
/// service apply.
pub(super) fn body(model: &str, request: &ProviderRequest) -> Value {
    let mut body = json!({
        "model": model,
        "stream": true,
        "messages": messages(&request.instructions, &request.messages),
    });
    if !request.tools.is_empty() {
        body["tools"] = request.tools.iter().map(tool).collect();
    }
    body
}

fn messages(instructions: &str, history: &[Message]) -> Vec<Value> {
    let mut messages = Vec::new();
    // Some services refuse a system message without content.
    if !instructions.is_empty() {
        messages.push(json!({"role": "system", "content": instructions}));
    }
    // The text of the user messages that were not added yet.
    let mut user: Option<String> = None;

    for message in history {
        let translated = match message {
            Message::User { text } => {
                // A failed turn leaves its message without a reply, and some models refuse
                // two messages of the user in a row.
                user = Some(match user.take() {
                    Some(previous) => format!("{previous}\n\n{text}"),
                    None => text.clone(),
                });
                continue;
            }
            // A service that refuses a message without content would refuse every later
            // turn too.
            Message::Assistant { text, tool_calls } if text.is_empty() && tool_calls.is_empty() => {
                continue;
            }
            Message::Assistant { text, tool_calls } => assistant(text, tool_calls),
            Message::Tool { call_id, outcome } => json!({
                "role": "tool",
                "tool_call_id": call_id,
                "content": describe(outcome),
            }),
        };
        messages.extend(user.take().map(user_message));
        messages.push(translated);
    }
    messages.extend(user.map(user_message));
    messages
}

fn user_message(text: String) -> Value {
    json!({"role": "user", "content": text})
}

fn assistant(text: &str, tool_calls: &[ToolCall]) -> Value {
    if tool_calls.is_empty() {
        return json!({"role": "assistant", "content": text});
    }
    let calls = tool_calls.iter().map(|call| {
        // Ollama refuses a history with arguments that are not an object. The result of
        // the call, which follows, already tells the model what was wrong with them.
        let arguments = if call.arguments.is_object() {
            call.arguments.to_string()
        } else {
            "{}".into()
        };
        json!({
            "id": call.id,
            "type": "function",
            "function": {"name": call.name, "arguments": arguments},
        })
    });
    json!({
        "role": "assistant",
        "content": (!text.is_empty()).then_some(text),
        "tool_calls": calls.collect::<Vec<_>>(),
    })
}

fn describe(outcome: &ToolOutcome) -> String {
    match outcome {
        ToolOutcome::Success { output } => output.clone(),
        ToolOutcome::Failed { message } => format!("Error: {message}"),
        ToolOutcome::Denied { reason } => format!("Denied: {reason}"),
        ToolOutcome::Cancelled => "Cancelled before it finished.".into(),
    }
}

fn tool(spec: &ToolSpec) -> Value {
    json!({
        "type": "function",
        "function": {
            "name": spec.name,
            "description": spec.description,
            "parameters": spec.input_schema,
        },
    })
}

#[cfg(test)]
mod tests {
    use sisifus_core::ToolCallId;

    use super::*;

    fn user(text: &str) -> Message {
        Message::User { text: text.into() }
    }

    fn reply(text: &str, calls: &[(&str, Value)]) -> Message {
        let tool_calls = calls.iter().map(|(id, arguments)| ToolCall {
            id: ToolCallId::new(*id),
            name: "echo".into(),
            arguments: arguments.clone(),
        });
        Message::Assistant {
            text: text.into(),
            tool_calls: tool_calls.collect(),
        }
    }

    fn result(id: &str, outcome: ToolOutcome) -> Message {
        Message::Tool {
            call_id: ToolCallId::new(id),
            outcome,
        }
    }

    #[test]
    fn every_kind_of_message_is_translated() {
        let request = ProviderRequest {
            instructions: String::new(),
            messages: vec![
                user("this turn failed"),
                user("second try"),
                reply(
                    "",
                    &[("1", json!({"text": "a"})), ("2", json!("not an object"))],
                ),
                result("1", ToolOutcome::Success { output: "a".into() }),
                result(
                    "2",
                    ToolOutcome::Failed {
                        message: "invalid arguments".into(),
                    },
                ),
                reply("more", &[("3", json!({})), ("4", json!({}))]),
                result(
                    "3",
                    ToolOutcome::Denied {
                        reason: "not allowed".into(),
                    },
                ),
                result("4", ToolOutcome::Cancelled),
                reply("done", &[]),
                user("the reply to this was empty"),
                reply("", &[]),
                user("last"),
            ],
            tools: vec![ToolSpec {
                name: "echo".into(),
                description: "Returns its input.".into(),
                input_schema: json!({"type": "object"}),
            }],
        };

        let call = |id, arguments| {
            json!({
                "id": id,
                "type": "function",
                "function": {"name": "echo", "arguments": arguments},
            })
        };
        // Compared as values, because the order of fields depends on the features of
        // `serde_json` that other crates of the workspace enable.
        assert_eq!(
            body("vendor/model", &request),
            json!({
                "model": "vendor/model",
                "stream": true,
                "messages": [
                    {"role": "user", "content": "this turn failed\n\nsecond try"},
                    {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [call("1", r#"{"text":"a"}"#), call("2", "{}")],
                    },
                    {"role": "tool", "tool_call_id": "1", "content": "a"},
                    {"role": "tool", "tool_call_id": "2", "content": "Error: invalid arguments"},
                    {
                        "role": "assistant",
                        "content": "more",
                        "tool_calls": [call("3", "{}"), call("4", "{}")],
                    },
                    {"role": "tool", "tool_call_id": "3", "content": "Denied: not allowed"},
                    {
                        "role": "tool",
                        "tool_call_id": "4",
                        "content": "Cancelled before it finished.",
                    },
                    {"role": "assistant", "content": "done"},
                    {"role": "user", "content": "the reply to this was empty\n\nlast"},
                ],
                "tools": [{
                    "type": "function",
                    "function": {
                        "name": "echo",
                        "description": "Returns its input.",
                        "parameters": {"type": "object"},
                    },
                }],
            })
        );
    }

    #[test]
    fn instructions_come_first_as_a_system_message() {
        let request = ProviderRequest {
            instructions: "You are working on a project.".into(),
            messages: vec![user("hi"), reply("hello", &[]), user("bye")],
            tools: Vec::new(),
        };

        assert_eq!(
            body("m", &request)["messages"],
            json!([
                {"role": "system", "content": "You are working on a project."},
                {"role": "user", "content": "hi"},
                {"role": "assistant", "content": "hello"},
                {"role": "user", "content": "bye"},
            ])
        );
    }

    /// Also shows that empty instructions add no system message.
    #[test]
    fn no_tools_means_no_field() {
        let request = ProviderRequest {
            instructions: String::new(),
            messages: vec![user("hi")],
            tools: Vec::new(),
        };

        assert_eq!(
            body("m", &request),
            json!({"model": "m", "stream": true, "messages": [{"role": "user", "content": "hi"}]})
        );
    }
}
