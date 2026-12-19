//! Turns a `BuiltinTool` into the `Tool` of `sisifus-core`. This is the only code that parses
//! arguments, and the last guard on the size of a result.

use std::sync::Arc;

use futures::future::BoxFuture;
use schemars::generate::SchemaSettings;
use sisifus_core::{Tool, ToolSpec};

use crate::contract::{BuiltinTool, Shared, ToolContext, ToolError};

/// A built-in tool with its spec, generated once, and the context of its level.
pub(crate) struct Registered<T: BuiltinTool> {
    tool: T,
    spec: ToolSpec,
    context: ToolContext<T::Level>,
}

impl<T: BuiltinTool> Registered<T> {
    pub(crate) fn new(tool: T, shared: Arc<Shared>) -> Self {
        let spec = ToolSpec {
            name: T::NAME.into(),
            description: T::DESCRIPTION.into(),
            input_schema: schema_for::<T::Arguments>(),
        };
        Self {
            tool,
            spec,
            context: ToolContext::new(shared),
        }
    }
}

impl<T: BuiltinTool> Tool for Registered<T> {
    fn spec(&self) -> ToolSpec {
        self.spec.clone()
    }

    fn execute(&self, arguments: serde_json::Value) -> BoxFuture<'_, Result<String, ToolError>> {
        Box::pin(async move {
            let arguments = parse::<T::Arguments>(arguments)?;
            let output = self.tool.run(arguments, &self.context).await?;
            Ok(cut(output, self.context.limits().max_output_bytes))
        })
    }
}

/// Parses the arguments of a call, for running the tool and for proposing its change.
pub(crate) fn parse<A: serde::de::DeserializeOwned>(
    arguments: serde_json::Value,
) -> Result<A, ToolError> {
    // The schema promises an object. Without this check, `serde` would also build the
    // arguments from an array, such as `[]` for a struct whose fields are optional.
    if !arguments.is_object() {
        return Err(ToolError::InvalidArguments(
            "the arguments must be a JSON object".into(),
        ));
    }
    serde_json::from_value::<A>(arguments)
        .map_err(|error| ToolError::InvalidArguments(error.to_string()))
}

/// The JSON Schema of the arguments, as the model receives it.
///
/// Subschemas are inlined, because some services do not resolve `$ref`. The `$schema` and
/// `title` keys are left out: they tell the model nothing. Descriptions come from doc
/// comments, wrapped to fit the source; their lines are joined, so that the model reads
/// sentences, not the width of our editor.
fn schema_for<A: schemars::JsonSchema>() -> serde_json::Value {
    let mut schema = SchemaSettings::draft2020_12()
        .with(|settings| {
            settings.inline_subschemas = true;
            settings.meta_schema = None;
        })
        .into_generator()
        .into_root_schema_for::<A>();
    schema.remove("title");
    let mut value = schema.to_value();
    unwrap_descriptions(&mut value);
    value
}

/// Joins the lines of every description, keeping blank lines between paragraphs.
fn unwrap_descriptions(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                match child {
                    serde_json::Value::String(text) if key == "description" => {
                        *text = text
                            .split("\n\n")
                            .map(|paragraph| {
                                paragraph.split_whitespace().collect::<Vec<_>>().join(" ")
                            })
                            .collect::<Vec<_>>()
                            .join("\n\n");
                    }
                    _ => unwrap_descriptions(child),
                }
            }
        }
        serde_json::Value::Array(items) => items.iter_mut().for_each(unwrap_descriptions),
        _ => {}
    }
}

/// Cuts `output` so that it fits in `max_bytes`, note included, at a character boundary.
fn cut(mut output: String, max_bytes: usize) -> String {
    if output.len() <= max_bytes {
        return output;
    }
    let note = if max_bytes.is_multiple_of(1024) {
        format!("\n(output cut at {} KiB)", max_bytes / 1024)
    } else {
        format!("\n(output cut at {max_bytes} bytes)")
    };
    let end = output.floor_char_boundary(max_bytes.saturating_sub(note.len()));
    output.truncate(end);
    output.push_str(&note);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descriptions_are_unwrapped_but_keep_paragraphs() {
        let mut value = serde_json::json!({
            "description": "One line\nwrapped.\n\nA second\n  paragraph.",
            "properties": {"a": {"description": "x\ny"}},
        });
        unwrap_descriptions(&mut value);
        assert_eq!(
            value,
            serde_json::json!({
                "description": "One line wrapped.\n\nA second paragraph.",
                "properties": {"a": {"description": "x y"}},
            })
        );
    }

    #[test]
    fn short_output_is_unchanged() {
        assert_eq!(cut("hi".into(), 1024), "hi");
        assert_eq!(cut("x".repeat(1024), 1024), "x".repeat(1024));
    }

    #[test]
    fn long_output_is_cut_with_a_note_and_fits() {
        let output = cut("x".repeat(5000), 2048);
        assert_eq!(output.len(), 2048);
        assert!(output.ends_with("\n(output cut at 2 KiB)"));

        let output = cut("x".repeat(500), 100);
        assert!(output.len() <= 100);
        assert!(output.ends_with("\n(output cut at 100 bytes)"));
    }

    #[test]
    fn cuts_at_a_character_boundary() {
        // "é" is two bytes, so an odd limit falls inside a character.
        let output = cut("é".repeat(100), 101);
        assert!(output.len() <= 101);
        assert!(output.starts_with('é'));
    }
}
