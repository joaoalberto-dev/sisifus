use futures::future::BoxFuture;
use serde::Deserialize;
use sisifus_core::{Tool, ToolError, ToolSpec};

/// A tool without side effects that returns its input. It exists to exercise the turn loop.
pub struct Echo;

impl Echo {
    /// The name the model uses to request this tool.
    pub const NAME: &str = "echo";
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Arguments {
    text: String,
}

impl Tool for Echo {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: Self::NAME.into(),
            description: "Returns the given text unchanged.".into(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {"text": {"type": "string"}},
                "required": ["text"],
                "additionalProperties": false
            }),
        }
    }

    fn execute(&self, arguments: serde_json::Value) -> BoxFuture<'_, Result<String, ToolError>> {
        Box::pin(async move {
            serde_json::from_value::<Arguments>(arguments)
                .map(|arguments| arguments.text)
                .map_err(|error| ToolError::InvalidArguments(error.to_string()))
        })
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    #[test]
    fn returns_the_text() {
        let result = block_on(Echo.execute(serde_json::json!({"text": "hi"})));
        assert_eq!(result, Ok("hi".into()));
    }

    #[test]
    fn rejects_arguments_outside_the_schema() {
        for arguments in [
            serde_json::json!({}),
            serde_json::json!({"text": 1}),
            serde_json::json!({"text": "hi", "extra": true}),
        ] {
            let result = block_on(Echo.execute(arguments));
            assert!(matches!(result, Err(ToolError::InvalidArguments(_))));
        }
    }
}
