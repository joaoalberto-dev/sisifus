use std::ops::ControlFlow;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    contract::{Access, BuiltinTool, ToolContext, ToolError},
    files::{Glob, Output},
};

/// Finds files of the project by a glob pattern.
pub(crate) struct FindFiles;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// A glob. Without `/` it matches the file name at any depth, such as `*.rs`. With `/` it
    /// matches the path from `path`, such as `src/**/test_*.py`. `*` stays within one
    /// directory; `**` crosses them. Case matters.
    pattern: String,
    /// The directory to search, relative to the project root. Default: the root.
    #[serde(default)]
    path: Option<String>,
}

impl BuiltinTool for FindFiles {
    const NAME: &'static str = "find_files";
    const DESCRIPTION: &'static str = "Finds files whose path matches a glob pattern, such as \
        `*.rs` or `src/**/test_*.py`. Skips files ignored by .gitignore.";
    const ACCESS: Access = Access::ReadProject;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] = &[
        r#"{"pattern": "*.rs"}"#,
        r#"{"pattern": "**/*.md", "path": "docs"}"#,
    ];

    async fn run(&self, arguments: Arguments, context: &ToolContext) -> Result<String, ToolError> {
        let limits = context.limits().clone();
        let glob = Glob::new(&arguments.pattern)?;
        let path = arguments.path.unwrap_or_default();
        context
            .blocking(move |files, cancel| {
                let mut output = Output::new(&limits);
                let mut shown = 0;
                let mut more = false;
                let end = files.walk(&path, cancel, |file| {
                    if !glob.matches(file) {
                        return Ok(ControlFlow::Continue(()));
                    }
                    if shown == limits.find_results || !output.push(file.relative) {
                        more = true;
                        return Ok(ControlFlow::Break(()));
                    }
                    shown += 1;
                    Ok(ControlFlow::Continue(()))
                })?;

                let mut notes = Vec::new();
                if more {
                    notes.push(format!(
                        "({shown} shown; more matched. Use a narrower pattern or path.)"
                    ));
                }
                if end.stopped {
                    notes.push(format!(
                        "(the search stopped after {} seconds; some files may be missing. Use a \
                         narrower pattern or path.)",
                        limits.walk_time.as_secs()
                    ));
                }
                if shown == 0 && notes.is_empty() {
                    notes.push("(no files matched)".to_owned());
                }
                Ok(output.finish(&notes))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};
    use sisifus_core::ToolSet;

    use super::*;
    use crate::{fixture::Fixture, limits::Limits};

    fn find_with(fixture: &Fixture, limits: Limits, arguments: Value) -> Result<String, ToolError> {
        let registry = crate::registry(fixture.environment(limits).unwrap()).unwrap();
        let tool = registry.get(FindFiles::NAME).unwrap();
        crate::conformance::block_on(tool.execute(arguments))
    }

    fn find(fixture: &Fixture, arguments: Value) -> Result<String, ToolError> {
        find_with(fixture, Limits::default(), arguments)
    }

    fn tree() -> Fixture {
        let fixture = Fixture::new().unwrap();
        for path in [
            "src/tools/mod.rs",
            "src/tools/test_read.py",
            "tests/test_main.py",
            "tests/deep/test_more.py",
            "notes/UPPER.MD",
        ] {
            fixture.write(path, b"x").unwrap();
        }
        fixture
    }

    #[test]
    fn a_pattern_without_a_slash_matches_names_at_any_depth() {
        let fixture = tree();
        assert_eq!(
            find(&fixture, json!({"pattern": "*.rs"})).unwrap(),
            "src/lib.rs\nsrc/main.rs\nsrc/tools/mod.rs"
        );
        assert_eq!(
            find(&fixture, json!({"pattern": "test_*.py", "path": "tests"})).unwrap(),
            "tests/deep/test_more.py\ntests/test_main.py"
        );
    }

    #[test]
    fn a_pattern_with_a_slash_matches_the_path_from_path() {
        let fixture = tree();
        assert_eq!(
            find(&fixture, json!({"pattern": "src/**/test_*.py"})).unwrap(),
            "src/tools/test_read.py"
        );
        assert_eq!(
            find(&fixture, json!({"pattern": "tools/*.rs", "path": "src"})).unwrap(),
            "src/tools/mod.rs"
        );
        // `*` stays in one directory; `**` crosses them.
        assert_eq!(
            find(&fixture, json!({"pattern": "src/*.rs"})).unwrap(),
            "src/lib.rs\nsrc/main.rs"
        );
        assert_eq!(
            find(&fixture, json!({"pattern": "src/**/*.rs"})).unwrap(),
            "src/lib.rs\nsrc/main.rs\nsrc/tools/mod.rs"
        );
    }

    #[test]
    fn case_matters() {
        // `notes/` shares no name with another directory of the fixture: on macOS and Windows,
        // `Docs/` would be the existing `docs/`.
        let fixture = tree();
        assert_eq!(
            find(&fixture, json!({"pattern": "*.md"})).unwrap(),
            "README.md\ndocs/guide.md"
        );
        assert_eq!(
            find(&fixture, json!({"pattern": "*.MD"})).unwrap(),
            "notes/UPPER.MD"
        );
    }

    #[test]
    fn sensitive_ignored_and_outside_files_are_never_found() {
        let fixture = tree();
        let output = find(&fixture, json!({"pattern": "**"})).unwrap();
        for hidden in [
            ".env",
            "credentials.json",
            ".git/",
            "local/",
            "link-",
            "secret",
        ] {
            assert!(!output.contains(hidden), "{hidden}: {output}");
        }
        assert!(output.contains("src/main.rs"));
        assert_eq!(
            find(&fixture, json!({"pattern": "*", "path": "link-outside"}))
                .map_err(|e| e.to_string()),
            Err(
                r#""link-outside" is outside the project. Tools can only read inside it."#
                    .to_owned()
            )
        );
    }

    #[test]
    fn a_path_that_is_a_file_finds_itself_by_name() {
        let fixture = tree();
        assert_eq!(
            find(&fixture, json!({"pattern": "*.rs", "path": "src/lib.rs"})).unwrap(),
            "src/lib.rs"
        );
    }

    #[test]
    fn nothing_found_says_so() {
        let fixture = tree();
        assert_eq!(
            find(&fixture, json!({"pattern": "*.java"})).unwrap(),
            "(no files matched)"
        );
    }

    #[test]
    fn an_invalid_pattern_is_explained() {
        let fixture = tree();
        for pattern in ["src/[a-", ""] {
            match find(&fixture, json!({"pattern": pattern})) {
                Err(ToolError::InvalidArguments(message)) => {
                    assert!(message.contains("pattern"), "{message}");
                }
                other => panic!("{pattern}: {other:?}"),
            }
        }
    }

    #[test]
    fn at_most_the_limit_with_a_note() {
        let fixture = tree();
        let limits = Limits {
            find_results: 2,
            ..Limits::default()
        };
        assert_eq!(
            find_with(&fixture, limits, json!({"pattern": "*.py"})).unwrap(),
            "src/tools/test_read.py\ntests/deep/test_more.py\n\
             (2 shown; more matched. Use a narrower pattern or path.)"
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
            find_with(&fixture, limits, json!({"pattern": "*"})).unwrap(),
            "(the search stopped after 0 seconds; some files may be missing. Use a narrower \
             pattern or path.)"
        );
    }
}
