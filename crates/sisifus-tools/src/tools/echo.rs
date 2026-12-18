use schemars::JsonSchema;
use serde::Deserialize;

use crate::contract::{Access, BuiltinTool, ToolContext, ToolError};

/// A tool without side effects that returns its input. It exists to exercise the turn loop.
pub(crate) struct Echo;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// The text to return.
    text: String,
}

impl BuiltinTool for Echo {
    const NAME: &'static str = "echo";
    const DESCRIPTION: &'static str = "Returns the given text unchanged.";
    const ACCESS: Access = Access::Pure;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] = &[r#"{"text": "hi"}"#];

    async fn run(&self, arguments: Arguments, _: &ToolContext) -> Result<String, ToolError> {
        Ok(arguments.text)
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;

    use super::*;

    #[test]
    fn returns_the_text() {
        let arguments = Arguments { text: "hi".into() };
        let result = block_on(Echo.run(arguments, &ToolContext::default()));
        assert_eq!(result, Ok("hi".into()));
    }
}
