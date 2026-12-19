//! What a built-in tool declares and what it receives. See `AGENTS.md` of this crate and
//! `docs/adr/0012-tool-contract.md`.

use std::{
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

pub(crate) use sisifus_core::ToolError;
use tokio_util::sync::CancellationToken;

use crate::{
    approval::Proposal,
    files::{ProjectFiles, ProjectWriter},
    limits::Limits,
};

/// What a tool can reach. The policy grants access levels, not names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Access {
    /// Computes from its arguments only, such as `echo`.
    Pure,
    /// Reads files inside the project root, through `ProjectFiles`.
    ReadProject,
    /// Creates and changes files inside the project root, through `ProjectWriter`. Never
    /// granted: every call is asked of the user (ADR 0015).
    WriteProject,
}

/// An access level as a type, so that a tool receives a [`ToolContext`] that can reach only
/// what its level allows. Each level has a marker type, and the methods of the context exist
/// only for the levels that may use them.
///
/// No test checks that a tool of a lower level cannot call what a higher level offers, such
/// as `blocking` from a `Pure` tool: the workspace has no way to test that code does not
/// compile. A `compile_fail` doctest cannot reach these `pub(crate)` items, so it would fail
/// for that reason and always pass, and `trybuild` would be a new dependency. The guarantee
/// rests on the types, and on review of the `type Level` that each tool declares.
pub(crate) trait Level: Send + Sync + 'static {
    /// The level, as the policy and the conformance tests compare it.
    const ACCESS: Access;
}

/// The level of a tool that computes from its arguments only.
pub(crate) struct Pure;

impl Level for Pure {
    const ACCESS: Access = Access::Pure;
}

/// The level of a tool that reads files of the project.
pub(crate) struct ReadProject;

impl Level for ReadProject {
    const ACCESS: Access = Access::ReadProject;
}

/// The level of a tool that creates or changes files of the project.
///
/// Its field is private, so only this module can make a value of it, and `ProjectWriter::new`
/// requires one: a tool of another level cannot build a writer from the files it reads.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
pub(crate) struct WriteProject(());

impl Level for WriteProject {
    const ACCESS: Access = Access::WriteProject;
}

#[cfg(test)]
impl WriteProject {
    /// The capability to write, for tests of `ProjectWriter`.
    pub(crate) fn for_tests() -> Self {
        Self(())
    }
}

/// A tool written in this crate. One implementation per file in `src/tools/`.
pub(crate) trait BuiltinTool: Send + Sync + 'static {
    /// The name the model uses: lowercase ASCII letters, digits and `_`, at most 64 bytes.
    const NAME: &'static str;
    /// What the tool does and when to use it, for the model.
    const DESCRIPTION: &'static str;
    /// What the tool can reach: a marker type such as [`Pure`] or [`ReadProject`]. It
    /// decides which [`ToolContext`] the tool receives.
    type Level: Level;
    /// The arguments. Their JSON Schema is generated from this type, so the two cannot
    /// differ. It must have `#[serde(deny_unknown_fields)]` and a doc comment on every
    /// field: the conformance tests check both.
    type Arguments: serde::de::DeserializeOwned + schemars::JsonSchema + Send;
    /// Valid arguments, as JSON. The conformance tests run the tool with each one.
    const EXAMPLES: &'static [&'static str];

    /// Runs the tool. Receives arguments that already match the schema.
    fn run(
        &self,
        arguments: Self::Arguments,
        context: &ToolContext<Self::Level>,
    ) -> impl Future<Output = Result<String, ToolError>> + Send;
}

/// A tool of level `WriteProject` describes the change a call would make, before the user is
/// asked about it (ADR 0015). The policy calls `propose` and shows the result; `run` is called
/// only if the user allows the call.
///
/// `propose` receives a context of level `ReadProject`, so it can read the files but never
/// write them, and its work counts as running work.
pub(crate) trait Proposes: BuiltinTool<Level = WriteProject> {
    /// What a call with `arguments` would change, computed from the files as they are now. An
    /// error refuses the call without asking anyone, and the model reads it.
    fn propose(
        &self,
        arguments: &Self::Arguments,
        context: &ToolContext<ReadProject>,
    ) -> impl Future<Output = Result<Proposal, ToolError>> + Send;
}

/// What the tools of one session share: the limits, the files of the project and the count of
/// work still running. Tools never see it whole: each gets a [`ToolContext`] of its level.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    limits: Limits,
    files: Option<Arc<ProjectFiles>>,
    /// Blocking work that has not ended yet. Tests wait for it to reach zero.
    running: Arc<AtomicUsize>,
}

impl Shared {
    pub(crate) fn new(limits: Limits, files: Option<ProjectFiles>) -> Self {
        Self {
            limits,
            files: files.map(Arc::new),
            running: Arc::default(),
        }
    }

    /// Whether the session has a project root. Without one, tools that read the project are
    /// not registered.
    pub(crate) fn has_project(&self) -> bool {
        self.files.is_some()
    }

    #[cfg(test)]
    pub(crate) fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
    }

    /// Runs `work` on tokio's blocking pool, with the files of the project and a token that
    /// is cancelled when the returned future is dropped, as the turn loop does when a turn
    /// is cancelled. The work checks the token and stops at its next check.
    async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ProjectFiles, &CancellationToken) -> Result<T, ToolError> + Send + 'static,
    ) -> Result<T, ToolError> {
        let files = self
            .files
            .clone()
            .ok_or_else(|| ToolError::ExecutionFailed("this session has no project".into()))?;
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let running = Running::start(&self.running);
        let task = tokio::task::spawn_blocking(move || {
            let _running = running;
            work(&files, &cancel)
        });
        task.await
            .map_err(|_| ToolError::ExecutionFailed("the tool stopped unexpectedly".into()))?
    }
}

/// Everything a tool of level `L` may use. A tool gets nothing else: not the session, not the
/// log, not the provider, not who asked.
pub(crate) struct ToolContext<L> {
    shared: Arc<Shared>,
    level: PhantomData<L>,
}

impl<L: Level> ToolContext<L> {
    /// A context of level `L` on what the session shares. Only the registry builds one, for
    /// the level its tool declared.
    pub(crate) fn new(shared: Arc<Shared>) -> Self {
        Self {
            shared,
            level: PhantomData,
        }
    }

    /// The limits every tool keeps to. Tests build a context with smaller ones.
    pub(crate) fn limits(&self) -> &Limits {
        &self.shared.limits
    }
}

impl ToolContext<ReadProject> {
    /// Runs `work` on tokio's blocking pool, with the files of the project and a token that
    /// is cancelled when the returned future is dropped, as the turn loop does when a turn
    /// is cancelled. The work checks the token and stops at its next check.
    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ProjectFiles, &CancellationToken) -> Result<T, ToolError> + Send + 'static,
    ) -> Result<T, ToolError> {
        self.shared.blocking(work).await
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
impl ToolContext<WriteProject> {
    /// Like [`ToolContext::<ReadProject>::blocking`]: reads the files of the project.
    pub(crate) async fn blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ProjectFiles, &CancellationToken) -> Result<T, ToolError> + Send + 'static,
    ) -> Result<T, ToolError> {
        self.shared.blocking(work).await
    }

    /// Runs `work` like `blocking`, with a `ProjectWriter`, the only type that changes files.
    /// The work counts as running, and is cancelled when the returned future is dropped,
    /// until the writer reaches the point where a change is committed.
    pub(crate) async fn writing<T: Send + 'static>(
        &self,
        work: impl FnOnce(&ProjectWriter<'_>, &CancellationToken) -> Result<T, ToolError>
        + Send
        + 'static,
    ) -> Result<T, ToolError> {
        self.shared
            .blocking(move |files, cancel| {
                work(&ProjectWriter::new(files, WriteProject(())), cancel)
            })
            .await
    }
}

/// Counts one piece of blocking work until it is dropped.
struct Running(Arc<AtomicUsize>);

impl Running {
    fn start(counter: &Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::SeqCst);
        Self(Arc::clone(counter))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{conformance::block_on, fixture::Fixture};

    #[test]
    fn a_writing_context_reads_and_writes_as_running_work() {
        let fixture = Fixture::new().unwrap();
        let environment = fixture.environment(Limits::default()).unwrap();
        let files = ProjectFiles::new(
            environment.project.unwrap(),
            &environment.protected,
            false,
            Limits::default(),
        );
        let shared = Arc::new(Shared::new(Limits::default(), Some(files)));
        let context = ToolContext::<WriteProject>::new(Arc::clone(&shared));
        assert_eq!(<WriteProject as Level>::ACCESS, Access::WriteProject);

        let created = block_on(
            context.writing(|writer, cancel| Ok(writer.create("notes.md", "hello\n", cancel)?)),
        )
        .unwrap();
        assert_eq!(created.lines, 1);
        let line = block_on(context.blocking(|files, cancel| {
            let mut file = files.open_text("notes.md", cancel)?;
            Ok(file.next_line(cancel)?.map(|line| line.text))
        }))
        .unwrap();
        assert_eq!(line.as_deref(), Some("hello"));
        assert_eq!(shared.running(), 0);
    }
}
