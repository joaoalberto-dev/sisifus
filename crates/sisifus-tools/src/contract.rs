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

use crate::{files::ProjectFiles, limits::Limits};

/// What a tool can reach. The policy grants access levels, not names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Access {
    /// Computes from its arguments only, such as `echo`.
    Pure,
    /// Reads files inside the project root, through `ProjectFiles`.
    ReadProject,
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
        let files = self
            .shared
            .files
            .clone()
            .ok_or_else(|| ToolError::ExecutionFailed("this session has no project".into()))?;
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        let running = Running::start(&self.shared.running);
        let task = tokio::task::spawn_blocking(move || {
            let _running = running;
            work(&files, &cancel)
        });
        task.await
            .map_err(|_| ToolError::ExecutionFailed("the tool stopped unexpectedly".into()))?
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
