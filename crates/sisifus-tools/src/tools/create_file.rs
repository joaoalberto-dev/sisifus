use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    approval::Proposal,
    contract::{BuiltinTool, Proposes, ReadProject, ToolContext, ToolError, WriteProject},
    tools::edit_file::lines,
};

/// Creates a file of the project that does not exist yet, after the user approves it.
#[derive(Clone)]
pub(crate) struct CreateFile;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Arguments {
    /// The new file, relative to the project root, such as `docs/notes.md`. Missing directories
    /// are created.
    path: String,
    /// The whole content of the file.
    content: String,
}

impl BuiltinTool for CreateFile {
    const NAME: &'static str = "create_file";
    const DESCRIPTION: &'static str = "Creates a new file of the project, with its content. \
        It never replaces a file: to change one, use edit_file. The user sees each new file \
        and must approve it, and may refuse it.";
    type Level = WriteProject;
    type Arguments = Arguments;
    const EXAMPLES: &'static [&'static str] =
        &[r##"{"path": "docs/notes.md", "content": "# Notes\n\nFirst note.\n"}"##];

    async fn run(
        &self,
        arguments: Arguments,
        context: &ToolContext<WriteProject>,
    ) -> Result<String, ToolError> {
        let created = context
            .writing(move |writer, cancel| {
                Ok(writer.create(&arguments.path, &arguments.content, cancel)?)
            })
            .await?;
        Ok(format!(
            "Created {} ({}).",
            created.path,
            lines(created.lines)
        ))
    }
}

impl Proposes for CreateFile {
    async fn propose(
        &self,
        arguments: &Arguments,
        context: &ToolContext<ReadProject>,
    ) -> Result<Proposal, ToolError> {
        let (path, content) = (arguments.path.clone(), arguments.content.clone());
        context
            .blocking(move |files, _| {
                let new = files.check_new(&path, &content)?;
                let path = new.relative();
                Ok(Proposal::new(path, &format!("Create {path}"), "", &content))
            })
            .await
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{approval::ProposalLine, conformance::block_on, fixture::Fixture, limits::Limits};

    fn run(fixture: &Fixture, arguments: Value) -> Result<String, ToolError> {
        let registry = crate::registry(fixture.environment(Limits::default()).unwrap()).unwrap();
        let tool = sisifus_core::ToolSet::get(&registry, CreateFile::NAME).unwrap();
        block_on(tool.execute(arguments))
    }

    fn propose(fixture: &Fixture, path: &str, content: &str) -> Result<Proposal, ToolError> {
        let context = fixture.reading(Limits::default()).unwrap();
        let arguments = Arguments {
            path: path.into(),
            content: content.into(),
        };
        block_on(CreateFile.propose(&arguments, &context))
    }

    #[test]
    fn says_what_it_created() {
        let fixture = Fixture::new().unwrap();
        let result = run(
            &fixture,
            json!({"path": "notes/todo.md", "content": "a\nb\n"}),
        );
        assert_eq!(result.unwrap(), "Created notes/todo.md (2 lines).");
        let result = run(&fixture, json!({"path": "one.txt", "content": "a"}));
        assert_eq!(result.unwrap(), "Created one.txt (1 line).");
        assert_eq!(fixture.read("notes/todo.md").unwrap(), "a\nb\n");
        // A second call for the same path is refused.
        let again = run(&fixture, json!({"path": "notes/todo.md", "content": "c\n"}));
        assert!(again.unwrap_err().to_string().contains("already exists"));
    }

    #[test]
    fn proposes_every_line_as_added() {
        let fixture = Fixture::new().unwrap();
        let proposal = propose(&fixture, "project/notes/win.md", "one\r\ntwo\r\n").unwrap();
        assert_eq!(proposal.path, "notes/win.md");
        assert_eq!(proposal.summary, "Create notes/win.md");
        assert_eq!(
            proposal.lines,
            [
                ProposalLine::Added("one".into()),
                ProposalLine::Added("two".into()),
            ]
        );
        // Proposing creates nothing, not even the directory.
        assert!(!fixture.has("notes"));
    }

    #[test]
    fn refuses_to_propose_what_it_cannot_create() {
        let fixture = Fixture::new().unwrap();
        let before = fixture.snapshot().unwrap();
        for path in ["README.md", ".env", "local/new.txt", "../outside/new.txt"] {
            assert!(propose(&fixture, path, "x").is_err(), "{path}");
        }
        assert_eq!(fixture.snapshot().unwrap(), before);
    }
}
