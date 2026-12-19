use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    contract::{BuiltinTool, ReadProject, ToolContext, ToolError},
    files::{EntryKind, Output},
};

/// Lists one directory of the project.
pub(crate) struct ListDirectory;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// The directory, relative to the project root, such as `src`. Default: the root.
    #[serde(default)]
    path: Option<String>,
}

impl BuiltinTool for ListDirectory {
    const NAME: &'static str = "list_directory";
    const DESCRIPTION: &'static str = "Lists one directory of the project, without descending \
        into subdirectories. Directories end with `/`. Skips files ignored by .gitignore.";
    type Level = ReadProject;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] = &[r#"{}"#, r#"{"path": "src"}"#];

    async fn run(
        &self,
        arguments: Arguments,
        context: &ToolContext<ReadProject>,
    ) -> Result<String, ToolError> {
        let limits = context.limits().clone();
        let path = arguments.path.unwrap_or_default();
        context
            .blocking(move |files, cancel| {
                let listing = files.list(&path, cancel)?;
                let mut output = Output::new(&limits);
                let mut shown = 0;
                for entry in listing.entries.iter().take(limits.list_entries) {
                    let line = match entry.kind {
                        EntryKind::Directory => format!("{}/", entry.name),
                        EntryKind::File => entry.name.clone(),
                        EntryKind::Link => format!("{} (link)", entry.name),
                    };
                    if !output.push(&line) {
                        break;
                    }
                    shown += 1;
                }

                let mut notes = Vec::new();
                let total = listing.entries.len();
                if shown < total {
                    notes.push(format!("({shown} of {total} entries shown)"));
                }
                notes.extend(listing.hidden.note());
                if listing.stopped {
                    notes.push(format!(
                        "(the listing stopped after {} seconds; some entries are missing)",
                        limits.walk_time.as_secs()
                    ));
                }
                if total == 0 && notes.is_empty() {
                    notes.push("(empty directory)".to_owned());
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

    fn list_with(fixture: &Fixture, limits: Limits, arguments: Value) -> Result<String, ToolError> {
        let registry = crate::registry(fixture.environment(limits).unwrap()).unwrap();
        let tool = registry.get(ListDirectory::NAME).unwrap();
        crate::conformance::block_on(tool.execute(arguments))
    }

    fn list(fixture: &Fixture, arguments: Value) -> Result<String, ToolError> {
        list_with(fixture, Limits::default(), arguments)
    }

    #[test]
    fn lists_directories_first_then_files_and_links_by_name() {
        let fixture = Fixture::new().unwrap();
        let output = list(&fixture, json!({})).unwrap();
        assert_eq!(
            output,
            "docs/\nsrc/\n.gitignore\nREADME.md\nbinary.bin\nlatin1.txt\n\
             link-ignored (link)\nlink-outside (link)\nlong.txt\n\
             (4 entries hidden: 1 ignored by .gitignore, 3 protected)"
        );
        assert_eq!(output, list(&fixture, json!({"path": "."})).unwrap());
    }

    #[test]
    fn lists_a_subdirectory_without_descending() {
        let fixture = Fixture::new().unwrap();
        fixture.write("src/nested/deep.rs", b"x").unwrap();
        fixture.write("src/.env.local", b"KEY=1").unwrap();
        let output = list(&fixture, json!({"path": "src"})).unwrap();
        assert_eq!(
            output,
            "nested/\nlib.rs\nmain.rs\n(1 entry hidden: 1 protected)"
        );
    }

    #[test]
    fn rules_of_a_parent_apply_in_a_subdirectory() {
        let fixture = Fixture::new().unwrap();
        fixture.write(".gitignore", b"local/\n*.log\n").unwrap();
        fixture.write("docs/build.log", b"x").unwrap();
        fixture.write("docs/.gitignore", b"draft.md\n").unwrap();
        fixture.write("docs/draft.md", b"x").unwrap();
        let output = list(&fixture, json!({"path": "docs"})).unwrap();
        assert_eq!(
            output,
            ".gitignore\nguide.md\n(2 entries hidden: 2 ignored by .gitignore)"
        );
    }

    #[test]
    fn an_empty_directory_says_so() {
        let fixture = Fixture::new().unwrap();
        fixture.write("empty/.gitignore", b"*\n").unwrap();
        // Every entry is hidden: the note says so, not that the directory is empty.
        assert_eq!(
            list(&fixture, json!({"path": "empty"})).unwrap(),
            "(1 entry hidden: 1 ignored by .gitignore)"
        );
        fixture.create_dir("void").unwrap();
        assert_eq!(
            list(&fixture, json!({"path": "void"})).unwrap(),
            "(empty directory)"
        );
    }

    #[test]
    fn at_most_the_limit_of_entries_with_a_note() {
        let fixture = Fixture::new().unwrap();
        for n in 0..12 {
            fixture.write(&format!("many/{n:02}.txt"), b"").unwrap();
        }
        let limits = Limits {
            list_entries: 5,
            ..Limits::default()
        };
        let output = list_with(&fixture, limits, json!({"path": "many"})).unwrap();
        assert_eq!(
            output,
            "00.txt\n01.txt\n02.txt\n03.txt\n04.txt\n(5 of 12 entries shown)"
        );

        // The byte budget ends the list the same way.
        let limits = Limits {
            output_bytes: 20,
            ..Limits::default()
        };
        let output = list_with(&fixture, limits, json!({"path": "many"})).unwrap();
        assert_eq!(output, "00.txt\n01.txt\n02.txt\n(3 of 12 entries shown)");
    }

    #[test]
    fn the_time_limit_returns_what_was_found() {
        let fixture = Fixture::new().unwrap();
        let limits = Limits {
            walk_time: Duration::ZERO,
            ..Limits::default()
        };
        let output = list_with(&fixture, limits, json!({})).unwrap();
        assert_eq!(
            output,
            "(the listing stopped after 0 seconds; some entries are missing)"
        );
    }

    #[test]
    fn explains_what_cannot_be_listed() {
        let fixture = Fixture::new().unwrap();
        let cases = [
            ("README.md", r#""README.md" is a file. Use read_file."#),
            ("missing", r#""missing" does not exist"#),
            ("local", r#""local" is ignored by .gitignore"#),
            (".git", r#"".git" is protected"#),
            ("link-outside", "is outside the project"),
            ("..", "is outside the project"),
        ];
        for (path, expected) in cases {
            let message = match list(&fixture, json!({"path": path})) {
                Err(ToolError::ExecutionFailed(message)) => message,
                other => panic!("{path}: {other:?}"),
            };
            assert!(message.contains(expected), "{path}: {message}");
        }
    }

    #[test]
    fn hidden_notes_name_each_reason() {
        use crate::files::Hidden;
        assert_eq!(Hidden::default().note(), None);
        let hidden = Hidden {
            ignored: 12,
            protected: 1,
            not_utf8: 1,
        };
        assert_eq!(
            hidden.note().unwrap(),
            "(14 entries hidden: 12 ignored by .gitignore, 1 protected, 1 with a name that is \
             not UTF-8)"
        );
    }
}
