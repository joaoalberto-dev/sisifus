use std::ops::Range;

use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    approval::Proposal,
    contract::{BuiltinTool, Proposes, ReadProject, ToolContext, ToolError, WriteProject},
    files::PreparedEdit,
};

/// Replaces one piece of text in a file of the project, after the user approves it.
#[derive(Clone)]
pub(crate) struct EditFile;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// The file, relative to the project root, such as `src/main.rs`.
    path: String,
    /// The text to replace, copied exactly from the file as it is now: never shortened, and
    /// never abbreviated with `...`. Keep it short: only the lines you change, and a line
    /// around them only if it is needed to make the text occur exactly once.
    old_text: String,
    /// The text to put in its place.
    new_text: String,
}

impl BuiltinTool for EditFile {
    const NAME: &'static str = "edit_file";
    const DESCRIPTION: &'static str = "Replaces one piece of text in a file of the project. \
        Read the file first. Copy `old_text` exactly from it, and keep it to the few lines you \
        change. To add lines, use as `old_text` the line next to where they go, and repeat it in \
        `new_text`. The user sees each edit and must approve it, and may refuse it.";
    type Level = WriteProject;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] =
        &[r#"{"path": "src/lib.rs", "old_text": "42", "new_text": "43"}"#];

    async fn run(
        &self,
        arguments: Arguments,
        context: &ToolContext<WriteProject>,
    ) -> Result<String, ToolError> {
        let replaced = context
            .writing(move |writer, cancel| {
                Ok(writer.replace_text(
                    &arguments.path,
                    &arguments.old_text,
                    &arguments.new_text,
                    cancel,
                )?)
            })
            .await?;
        Ok(format!(
            "Edited {} at line {}: {} replaced by {}.",
            replaced.path,
            replaced.first_line,
            lines(replaced.removed),
            replaced.added
        ))
    }
}

impl Proposes for EditFile {
    async fn propose(
        &self,
        arguments: &Arguments,
        context: &ToolContext<ReadProject>,
    ) -> Result<Proposal, ToolError> {
        let (path, old, new) = (
            arguments.path.clone(),
            arguments.old_text.clone(),
            arguments.new_text.clone(),
        );
        context
            .blocking(move |files, _| Ok(proposal(&files.prepare_edit(&path, &old, &new)?)))
            .await
    }
}

/// Every line the edit touches, whole: as it is before the edit, and as it will be after it.
fn proposal(prepared: &PreparedEdit) -> Proposal {
    let edit = &prepared.edit;
    let path = prepared.path.relative();
    let endings = if edit.crlf {
        " (the file uses CRLF line endings, which are kept)"
    } else {
        ""
    };
    Proposal::new(
        path,
        &format!("Edit {path} at line {}{endings}", edit.before.start),
        &text_of(&prepared.before, &edit.before),
        &text_of(&edit.content, &edit.after),
    )
}

/// The lines `range` of `content`, numbered from 1, with their line endings.
fn text_of(content: &str, range: &Range<usize>) -> String {
    content
        .split_inclusive('\n')
        .skip(range.start.saturating_sub(1))
        .take(range.len())
        .collect()
}

/// "1 line" or "3 lines".
pub(crate) fn lines(count: usize) -> String {
    if count == 1 {
        "1 line".to_owned()
    } else {
        format!("{count} lines")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{approval::ProposalLine, conformance::block_on, fixture::Fixture, limits::Limits};

    fn run(fixture: &Fixture, arguments: Value) -> Result<String, ToolError> {
        let registry = crate::registry(fixture.environment(Limits::default()).unwrap()).unwrap();
        let tool = sisifus_core::ToolSet::get(&registry, EditFile::NAME).unwrap();
        block_on(tool.execute(arguments))
    }

    fn propose(fixture: &Fixture, path: &str, old: &str, new: &str) -> Result<Proposal, ToolError> {
        let context = fixture.reading(Limits::default()).unwrap();
        let arguments = Arguments {
            path: path.into(),
            old_text: old.into(),
            new_text: new.into(),
        };
        block_on(EditFile.propose(&arguments, &context))
    }

    fn failure(result: Result<impl std::fmt::Debug, ToolError>) -> String {
        match result {
            Err(ToolError::ExecutionFailed(message)) => message,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn says_what_it_changed() {
        let fixture = Fixture::new().unwrap();
        fixture.write("a.txt", b"one\ntwo\nthree\n").unwrap();
        let result = run(
            &fixture,
            json!({"path": "a.txt", "old_text": "two\n", "new_text": "2\n2.5\n"}),
        );
        assert_eq!(
            result.unwrap(),
            "Edited a.txt at line 2: 1 line replaced by 2."
        );
        let result = run(
            &fixture,
            json!({"path": "a.txt", "old_text": "one\n2\n", "new_text": "1\n"}),
        );
        assert_eq!(
            result.unwrap(),
            "Edited a.txt at line 1: 2 lines replaced by 1."
        );
        assert_eq!(fixture.read("a.txt").unwrap(), "1\n2.5\nthree\n");
    }

    #[test]
    fn proposes_the_whole_lines_it_touches() {
        let fixture = Fixture::new().unwrap();
        let proposal = propose(&fixture, "src/lib.rs", "42", "43").unwrap();
        assert_eq!(proposal.path, "src/lib.rs");
        assert_eq!(proposal.summary, "Edit src/lib.rs at line 2");
        assert_eq!(
            proposal.lines,
            [
                ProposalLine::Removed("    42".into()),
                ProposalLine::Added("    43".into()),
            ]
        );
        // Proposing writes nothing.
        assert_eq!(
            fixture.read("src/lib.rs").unwrap(),
            "pub fn answer() -> u32 {\n    42\n}\n"
        );
    }

    #[test]
    fn proposes_lines_of_a_crlf_file_without_their_endings() {
        let fixture = Fixture::new().unwrap();
        fixture
            .write("win.txt", b"first\r\nsecond\r\nthird\r\n")
            .unwrap();
        let proposal = propose(&fixture, "win.txt", "second\nthird", "2nd\n3rd").unwrap();
        assert_eq!(
            proposal.summary,
            "Edit win.txt at line 2 (the file uses CRLF line endings, which are kept)"
        );
        assert_eq!(
            proposal.lines,
            [
                ProposalLine::Removed("second".into()),
                ProposalLine::Removed("third".into()),
                ProposalLine::Added("2nd".into()),
                ProposalLine::Added("3rd".into()),
            ]
        );
    }

    #[test]
    fn refuses_an_empty_or_unchanged_text() {
        let fixture = Fixture::new().unwrap();
        let empty = failure(propose(&fixture, "src/lib.rs", "", "x"));
        assert!(empty.contains("old_text"), "{empty}");
        let same = failure(propose(&fixture, "src/lib.rs", "42", "42"));
        assert!(same.contains("same"), "{same}");
        for arguments in [
            json!({"path": "src/lib.rs", "old_text": "", "new_text": "x"}),
            json!({"path": "src/lib.rs", "old_text": "42", "new_text": "42"}),
        ] {
            assert!(run(&fixture, arguments).is_err());
        }
        assert_eq!(
            fixture.read("src/lib.rs").unwrap(),
            "pub fn answer() -> u32 {\n    42\n}\n"
        );
    }
}
