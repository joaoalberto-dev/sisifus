use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    contract::{BuiltinTool, ReadProject, ToolContext, ToolError},
    files::Output,
};

/// Reads a text file of the project, as numbered lines.
pub(crate) struct ReadFile;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// The file, relative to the project root, such as `src/main.rs`.
    path: String,
    /// The first line to return, counted from 1. Default 1.
    #[serde(default)]
    #[schemars(range(min = 1))]
    offset: Option<u32>,
    /// How many lines to return, from 1 to 2000. Default 2000.
    #[serde(default)]
    #[schemars(range(min = 1, max = 2000))]
    limit: Option<u32>,
}

impl BuiltinTool for ReadFile {
    const NAME: &'static str = "read_file";
    const DESCRIPTION: &'static str = "Reads a text file of the project. Returns numbered lines. \
        For a long file, read it in parts with `offset` and `limit`.";
    type Level = ReadProject;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] = &[
        r#"{"path": "README.md"}"#,
        r#"{"path": "src/main.rs", "offset": 1, "limit": 10}"#,
    ];

    async fn run(
        &self,
        arguments: Arguments,
        context: &ToolContext<ReadProject>,
    ) -> Result<String, ToolError> {
        let limits = context.limits().clone();
        let first = arguments.offset.unwrap_or(1);
        let count = arguments.limit.unwrap_or(limits.read_lines);
        if first == 0 {
            return Err(ToolError::InvalidArguments(
                "offset must be 1 or more".into(),
            ));
        }
        if count == 0 || count > limits.read_lines {
            return Err(ToolError::InvalidArguments(format!(
                "limit must be from 1 to {}",
                limits.read_lines
            )));
        }

        context
            .blocking(move |files, cancel| {
                let mut file = files.open_text(&arguments.path, cancel)?;
                let mut output = Output::new(&limits);
                let mut last = None;
                let mut more = false;
                while let Some(line) = file.next_line(cancel)? {
                    if line.number < first {
                        continue;
                    }
                    let cut = if line.cut {
                        format!("… (line cut at {} characters)", limits.line_chars)
                    } else {
                        String::new()
                    };
                    let fits = line.number - first < count
                        && output.push(&format!("{:>6}\t{}{cut}", line.number, line.text));
                    if !fits {
                        more = true;
                        break;
                    }
                    last = Some(line.number);
                }

                let mut notes = Vec::new();
                match last {
                    None if file.lines_read() == 0 => notes.push("(empty file)".to_owned()),
                    None if !more => {
                        return Err(ToolError::ExecutionFailed(format!(
                            "offset {first} is past the end: the file has {} lines",
                            file.lines_read()
                        )));
                    }
                    None => {
                        return Err(ToolError::ExecutionFailed(format!(
                            "line {first} of {:?} is too long to return",
                            file.path()
                        )));
                    }
                    Some(last) if more => notes.push(format!(
                        "(lines {first}-{last}. More follows: continue with offset {}.)",
                        last + 1
                    )),
                    Some(_) => {}
                }
                if file.invalid_utf8() {
                    notes.push(
                        "(the file is not valid UTF-8; invalid bytes were replaced)".to_owned(),
                    );
                }
                Ok(output.finish(&notes))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;
    use serde_json::{Value, json};
    use sisifus_core::ToolSet;

    use super::*;
    use crate::{fixture::Fixture, limits::Limits, registry::ToolRegistry};

    fn registry(fixture: &Fixture, limits: Limits) -> ToolRegistry {
        crate::registry(fixture.environment(limits).unwrap()).unwrap()
    }

    fn read_with(fixture: &Fixture, limits: Limits, arguments: Value) -> Result<String, ToolError> {
        let registry = registry(fixture, limits);
        let tool = registry.get(ReadFile::NAME).unwrap();
        crate::conformance::block_on(tool.execute(arguments))
    }

    fn read(fixture: &Fixture, arguments: Value) -> Result<String, ToolError> {
        read_with(fixture, Limits::default(), arguments)
    }

    fn failure(result: Result<String, ToolError>) -> String {
        match result {
            Err(ToolError::ExecutionFailed(message)) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn returns_numbered_lines() {
        let fixture = Fixture::new().unwrap();
        let output = read(&fixture, json!({"path": "src/lib.rs"})).unwrap();
        assert_eq!(
            output,
            "     1\tpub fn answer() -> u32 {\n     2\t    42\n     3\t}"
        );
    }

    #[test]
    fn pages_through_a_long_file() {
        let fixture = Fixture::new().unwrap();
        // A budget large enough that the limit of lines, not of bytes, ends the result.
        let wide = Limits {
            max_output_bytes: 1 << 20,
            output_bytes: 1 << 19,
            ..Limits::default()
        };
        let output = read_with(&fixture, wide, json!({"path": "long.txt"})).unwrap();
        assert!(output.starts_with("     1\tline 1\n"));
        assert!(
            output.ends_with(
                "  2000\tline 2000\n(lines 1-2000. More follows: continue with offset 2001.)"
            ),
            "{}",
            &output[output.len() - 200..]
        );

        let output = read(&fixture, json!({"path": "long.txt", "offset": 4999})).unwrap();
        assert_eq!(output, "  4999\tline 4999\n  5000\tline 5000");

        let output = read(
            &fixture,
            json!({"path": "long.txt", "offset": 10, "limit": 2}),
        )
        .unwrap();
        assert_eq!(
            output,
            "    10\tline 10\n    11\tline 11\n(lines 10-11. More follows: continue with offset 12.)"
        );
    }

    #[test]
    fn the_byte_budget_ends_at_a_whole_line_with_its_note() {
        let fixture = Fixture::new().unwrap();
        let limits = Limits {
            output_bytes: 100,
            ..Limits::default()
        };
        let output = read_with(&fixture, limits, json!({"path": "long.txt"})).unwrap();
        let (lines, note) = output.rsplit_once('\n').unwrap();
        assert!(lines.len() <= 100);
        let last: u32 = lines
            .lines()
            .last()
            .unwrap()
            .trim()
            .split('\t')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(
            note,
            format!(
                "(lines 1-{last}. More follows: continue with offset {}.)",
                last + 1
            )
        );
    }

    #[test]
    fn long_lines_are_cut() {
        let fixture = Fixture::new().unwrap();
        fixture
            .write("wide.txt", "é".repeat(5000).as_bytes())
            .unwrap();
        let limits = Limits {
            line_chars: 10,
            ..Limits::default()
        };
        let output = read_with(&fixture, limits, json!({"path": "wide.txt"})).unwrap();
        assert_eq!(
            output,
            format!("     1\t{}… (line cut at 10 characters)", "é".repeat(10))
        );
    }

    #[test]
    fn line_endings_and_byte_order_marks_are_dropped() {
        let fixture = Fixture::new().unwrap();
        fixture
            .write("windows.txt", b"\xef\xbb\xbfa\r\nb\r\n")
            .unwrap();
        let output = read(&fixture, json!({"path": "windows.txt"})).unwrap();
        assert_eq!(output, "     1\ta\n     2\tb");
    }

    #[test]
    fn invalid_utf8_is_replaced_with_a_note() {
        let fixture = Fixture::new().unwrap();
        let output = read(&fixture, json!({"path": "latin1.txt"})).unwrap();
        assert_eq!(
            output,
            "     1\tcaf\u{fffd}\n(the file is not valid UTF-8; invalid bytes were replaced)"
        );
    }

    #[test]
    fn an_empty_file_says_so() {
        let fixture = Fixture::new().unwrap();
        fixture.write("empty.txt", b"").unwrap();
        assert_eq!(
            read(&fixture, json!({"path": "empty.txt"})).unwrap(),
            "(empty file)"
        );
    }

    #[test]
    fn explains_what_cannot_be_read() {
        let fixture = Fixture::new().unwrap();
        let cases = [
            ("src", r#""src" is a directory. Use list_directory."#),
            (
                "binary.bin",
                r#""binary.bin" looks binary and cannot be read as text"#,
            ),
            ("missing.rs", r#""missing.rs" does not exist"#),
            (
                ".env",
                r#"".env" is protected: it may contain keys or passwords"#,
            ),
            (
                "local/secret.txt",
                r#""local/secret.txt" is ignored by .gitignore"#,
            ),
            ("../outside/secret.txt", "is outside the project"),
        ];
        for (path, expected) in cases {
            let message = failure(read(&fixture, json!({"path": path})));
            assert!(message.contains(expected), "{path}: {message}");
        }

        let message = failure(read(&fixture, json!({"path": "src/lib.rs", "offset": 9})));
        assert_eq!(message, "offset 9 is past the end: the file has 3 lines");
    }

    #[test]
    fn offset_and_limit_are_bounded() {
        let fixture = Fixture::new().unwrap();
        for arguments in [
            json!({"path": "README.md", "offset": 0}),
            json!({"path": "README.md", "limit": 0}),
            json!({"path": "README.md", "limit": 2001}),
            json!({"path": "README.md", "offset": -1}),
        ] {
            assert!(
                matches!(
                    read(&fixture, arguments.clone()),
                    Err(ToolError::InvalidArguments(_))
                ),
                "{arguments}"
            );
        }
    }

    #[test]
    fn the_schema_shows_the_bounds() {
        let fixture = Fixture::new().unwrap();
        let registry = registry(&fixture, Limits::default());
        let schema = registry.get(ReadFile::NAME).unwrap().spec().input_schema;
        assert_eq!(schema["properties"]["offset"]["minimum"], 1);
        assert_eq!(schema["properties"]["limit"]["maximum"], 2000);
        assert_eq!(schema["required"], json!(["path"]));
    }

    #[test]
    fn a_read_that_is_dropped_stops() {
        let fixture = Fixture::new().unwrap();
        let registry = registry(&fixture, Limits::default());
        let tool = registry.get(ReadFile::NAME).unwrap();
        let runtime = crate::conformance::runtime();
        runtime.block_on(async {
            let mut call = tool.execute(json!({"path": "long.txt"}));
            // Starts the blocking work, then drops it as the turn loop does on Esc.
            let _ = (&mut call).now_or_never();
            drop(call);
        });
        crate::conformance::wait_until_idle(&registry);
    }
}
