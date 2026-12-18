//! What a built-in tool declares and what it receives. See `AGENTS.md` of this crate and
//! `docs/adr/0012-tool-contract.md`.

use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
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

/// A tool written in this crate. One implementation per file in `src/tools/`.
pub(crate) trait BuiltinTool: Send + Sync + 'static {
    /// The name the model uses: lowercase ASCII letters, digits and `_`, at most 64 bytes.
    const NAME: &'static str;
    /// What the tool does and when to use it, for the model.
    const DESCRIPTION: &'static str;
    /// What the tool can reach.
    const ACCESS: Access;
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
        context: &ToolContext,
    ) -> impl Future<Output = Result<String, ToolError>> + Send;
}

/// Everything a tool may use. A tool gets nothing else: not the session, not the log, not
/// the provider, not who asked.
#[derive(Debug, Default)]
pub(crate) struct ToolContext {
    limits: Limits,
    files: Option<Arc<ProjectFiles>>,
    /// Blocking work that has not ended yet. Tests wait for it to reach zero.
    running: Arc<AtomicUsize>,
}

impl ToolContext {
    pub(crate) fn new(limits: Limits, files: Option<ProjectFiles>) -> Self {
        Self {
            limits,
            files: files.map(Arc::new),
            running: Arc::default(),
        }
    }

    /// The limits every tool keeps to. Tests build a context with smaller ones.
    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Whether the session has a project root. Without one, tools that read the project are
    /// not registered.
    pub(crate) fn has_project(&self) -> bool {
        self.files.is_some()
    }

    /// Runs `work` on tokio's blocking pool, with the files of the project and a token that
    /// is cancelled when the returned future is dropped, as the turn loop does when a turn
    /// is cancelled. The work checks the token and stops at its next check.
    pub(crate) async fn blocking<T: Send + 'static>(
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

    #[cfg(test)]
    pub(crate) fn running(&self) -> usize {
        self.running.load(Ordering::SeqCst)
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
