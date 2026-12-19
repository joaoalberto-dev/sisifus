use std::ops::ControlFlow;

use regex::{Regex, RegexBuilder};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    contract::{BuiltinTool, ReadProject, ToolContext, ToolError},
    files::{Glob, Output},
    limits::Limits,
};

/// Searches the text files of the project.
pub(crate) struct SearchText;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// A regular expression in Rust syntax, like ripgrep, matched against each line. Or plain
    /// text, if `literal` is true.
    pattern: String,
    /// Treat `pattern` as plain text, not a regular expression. Default false.
    #[serde(default)]
    literal: Option<bool>,
    /// Whether upper and lower case must match. Default true.
    #[serde(default)]
    case_sensitive: Option<bool>,
    /// A file or directory to search, relative to the project root. Default: the root.
    #[serde(default)]
    path: Option<String>,
    /// Only files that match this glob, such as `*.rs`. Without `/` it matches the file name;
    /// with `/`, the path from `path`.
    #[serde(default)]
    glob: Option<String>,
}

impl BuiltinTool for SearchText {
    const NAME: &'static str = "search_text";
    const DESCRIPTION: &'static str = "Searches the text files of the project for a regular \
        expression (Rust syntax, like ripgrep). Returns matching lines with their path and \
        number. Skips ignored, binary and very large files.";
    type Level = ReadProject;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] = &[
        r#"{"pattern": "fn main"}"#,
        r#"{"pattern": "todo!(", "literal": true, "case_sensitive": false, "path": "src", "glob": "*.rs"}"#,
    ];

    async fn run(
        &self,
        arguments: Arguments,
        context: &ToolContext<ReadProject>,
    ) -> Result<String, ToolError> {
        let limits = context.limits().clone();
        let regex = compile(&arguments, &limits)?;
        let glob = arguments.glob.as_deref().map(Glob::new).transpose()?;
        let path = arguments.path.unwrap_or_default();
        context
            .blocking(move |files, cancel| {
                let mut output = Output::new(&limits);
                let mut shown = 0;
                let mut more = false;
                let mut skipped = 0;
                let end = files.walk(&path, cancel, |file| {
                    if glob.as_ref().is_some_and(|glob| !glob.matches(file)) {
                        return Ok(ControlFlow::Continue(()));
                    }
                    let Some(mut text) = files.open_found(file, cancel)? else {
                        skipped += 1;
                        return Ok(ControlFlow::Continue(()));
                    };
                    while let Some(line) = text.next_line(cancel)? {
                        if !regex.is_match(&line.text) {
                            continue;
                        }
                        let mut shown_text: String =
                            line.text.chars().take(limits.match_chars).collect();
                        if line.cut || shown_text.len() < line.text.len() {
                            shown_text.push('…');
                        }
                        let entry = format!("{}:{}: {shown_text}", file.relative, line.number);
                        if shown == limits.search_matches || !output.push(&entry) {
                            more = true;
                            return Ok(ControlFlow::Break(()));
                        }
                        shown += 1;
                    }
                    Ok(ControlFlow::Continue(()))
                })?;

                let mut notes = Vec::new();
                if more {
                    notes.push(format!(
                        "({shown} matches shown; the search stopped. Narrow it with path or glob.)"
                    ));
                }
                if end.stopped {
                    notes.push(format!(
                        "(the search stopped after {} seconds. Narrow it with path or glob.)",
                        limits.walk_time.as_secs()
                    ));
                }
                if skipped > 0 {
                    let files = if skipped == 1 { "file" } else { "files" };
                    notes.push(format!(
                        "({skipped} {files} skipped: larger than {} or binary)",
                        size(limits.search_file_bytes)
                    ));
                }
                if shown == 0 && !more && !end.stopped {
                    notes.insert(0, "(no matches)".to_owned());
                }
                Ok(output.finish(&notes))
            })
            .await
    }
}

/// A size as people write it: `4 MiB`, or `1 KiB` below a mebibyte.
fn size(bytes: u64) -> String {
    const MIB: u64 = 1024 * 1024;
    if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{} KiB", bytes / 1024)
    }
}

/// The regular expression of a search. Its size is bounded, so that a pattern from the model
/// cannot take the memory of the machine; its matching time is linear in the text.
fn compile(arguments: &Arguments, limits: &Limits) -> Result<Regex, ToolError> {
    let pattern = if arguments.literal.unwrap_or(false) {
        regex::escape(&arguments.pattern)
    } else {
        arguments.pattern.clone()
    };
    RegexBuilder::new(&pattern)
        .case_insensitive(!arguments.case_sensitive.unwrap_or(true))
        .size_limit(limits.regex_bytes)
        .build()
        .map_err(|error| {
            ToolError::InvalidArguments(match error {
                regex::Error::CompiledTooBig(_) => "the regular expression is too large".into(),
                error => format!("invalid regular expression: {error}"),
            })
        })
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use sisifus_core::ToolSet;

    use super::*;
    use crate::fixture::Fixture;

    fn search_with(
        fixture: &Fixture,
        limits: Limits,
        arguments: Value,
    ) -> Result<String, ToolError> {
        let registry = crate::registry(fixture.environment(limits).unwrap()).unwrap();
        let tool = registry.get(SearchText::NAME).unwrap();
        crate::conformance::block_on(tool.execute(arguments))
    }

    fn search(fixture: &Fixture, arguments: Value) -> Result<String, ToolError> {
        search_with(fixture, Limits::default(), arguments)
    }

    fn tree() -> Fixture {
        let fixture = Fixture::new().unwrap();
        fixture
            .write(
                "src/tools.rs",
                b"fn run() {\n    todo!(\"later\")\n}\n// TODO: tidy\n",
            )
            .unwrap();
        fixture
            .write("notes/plan.md", b"Run it. TODO later.\n")
            .unwrap();
        fixture
    }

    #[test]
    fn finds_lines_by_regular_expression() {
        let fixture = tree();
        assert_eq!(
            search(&fixture, json!({"pattern": r"fn \w+\("})).unwrap(),
            "src/lib.rs:1: pub fn answer() -> u32 {\nsrc/main.rs:2: fn main() {}\n\
             src/tools.rs:1: fn run() {\n(1 file skipped: larger than 4 MiB or binary)"
        );
    }

    #[test]
    fn literal_text_has_no_special_characters() {
        let fixture = tree();
        assert_eq!(
            search(&fixture, json!({"pattern": "todo!(", "literal": true})).unwrap(),
            "src/tools.rs:2:     todo!(\"later\")\n(1 file skipped: larger than 4 MiB or binary)"
        );
        // Not literal, `(` opens a group that never closes.
        assert!(matches!(
            search(&fixture, json!({"pattern": "todo!("})),
            Err(ToolError::InvalidArguments(message)) if message.starts_with("invalid regular expression")
        ));
    }

    #[test]
    fn case_can_be_ignored() {
        let fixture = tree();
        assert_eq!(
            search(&fixture, json!({"pattern": "TODO", "path": "src"})).unwrap(),
            "src/main.rs:1: // TODO: canary-free todo\nsrc/tools.rs:4: // TODO: tidy"
        );
        assert_eq!(
            search(
                &fixture,
                json!({"pattern": "todo", "path": "src", "case_sensitive": false, "literal": true})
            )
            .unwrap(),
            "src/main.rs:1: // TODO: canary-free todo\nsrc/tools.rs:2:     todo!(\"later\")\n\
             src/tools.rs:4: // TODO: tidy"
        );
    }

    #[test]
    fn glob_and_path_narrow_the_search() {
        let fixture = tree();
        assert_eq!(
            search(&fixture, json!({"pattern": "TODO", "glob": "*.md"})).unwrap(),
            "notes/plan.md:1: Run it. TODO later."
        );
        assert_eq!(
            search(&fixture, json!({"pattern": "TODO", "path": "src/tools.rs"})).unwrap(),
            "src/tools.rs:4: // TODO: tidy"
        );
    }

    #[test]
    fn binary_and_large_files_are_skipped_and_counted() {
        let fixture = tree();
        fixture.write("big.txt", &vec![b'a'; 2048]).unwrap();
        let limits = Limits {
            search_file_bytes: 1024,
            ..Limits::default()
        };
        // `binary.bin` contains "binary", but is not searched; `big.txt` and `long.txt` are
        // over the limit.
        assert_eq!(
            search_with(&fixture, limits, json!({"pattern": "binary|aaa|line 1"})).unwrap(),
            "(no matches)\n(3 files skipped: larger than 1 KiB or binary)"
        );
    }

    #[test]
    fn long_lines_are_cut() {
        let fixture = tree();
        fixture
            .write(
                "wide.txt",
                format!("{}needle{}", "é".repeat(10), "x".repeat(100)).as_bytes(),
            )
            .unwrap();
        let limits = Limits {
            match_chars: 12,
            ..Limits::default()
        };
        assert_eq!(
            search_with(&fixture, limits, json!({"pattern": "needle"})).unwrap(),
            format!(
                "wide.txt:1: {}ne…\n(1 file skipped: larger than 4 MiB or binary)",
                "é".repeat(10)
            )
        );
    }

    #[test]
    fn at_most_the_limit_of_matches_with_a_note() {
        let fixture = tree();
        let limits = Limits {
            search_matches: 3,
            ..Limits::default()
        };
        assert_eq!(
            search_with(
                &fixture,
                limits,
                json!({"pattern": "^line 1", "path": "long.txt"})
            )
            .unwrap(),
            "long.txt:1: line 1\nlong.txt:10: line 10\nlong.txt:11: line 11\n\
             (3 matches shown; the search stopped. Narrow it with path or glob.)"
        );
    }

    #[test]
    fn the_time_limit_returns_what_was_found() {
        let fixture = tree();
        let limits = Limits {
            walk_time: Duration::ZERO,
            ..Limits::default()
        };
        assert_eq!(
            search_with(&fixture, limits, json!({"pattern": "fn"})).unwrap(),
            "(the search stopped after 0 seconds. Narrow it with path or glob.)"
        );
    }

    #[test]
    fn invalid_and_oversized_patterns_are_explained() {
        let fixture = tree();
        let message = |arguments| match search(&fixture, arguments) {
            Err(ToolError::InvalidArguments(message)) => message,
            other => panic!("{other:?}"),
        };
        assert!(
            message(json!({"pattern": "(unclosed"})).starts_with("invalid regular expression:")
        );
        assert!(message(json!({"pattern": "x", "glob": "[a-"})).starts_with("invalid pattern:"));
        assert_eq!(
            message(json!({"pattern": r"\w{1000}\w{1000}\w{1000}"})),
            "the regular expression is too large"
        );
    }

    #[test]
    fn protected_and_ignored_files_are_never_searched() {
        let fixture = tree();
        let output = search(&fixture, json!({"pattern": "CANARY"})).unwrap();
        assert_eq!(
            output,
            "(no matches)\n(1 file skipped: larger than 4 MiB or binary)"
        );
    }
}
