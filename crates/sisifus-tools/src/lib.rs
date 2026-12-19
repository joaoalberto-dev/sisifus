//! The tools a session can use and the policy that decides whether they may run.
//!
//! [`toolbox`] builds every built-in tool together with a policy, from the same list, so that
//! the two cannot disagree. A call runs if the access level its tool declared is granted. A
//! call to a tool that writes is shown to the user through the [`Approver`] of the binary, and
//! runs only if the user allows it. [`DenyAll`] refuses everything. See
//! `docs/adr/0012-tool-contract.md` and `docs/adr/0015-ask-before-writing.md`.
//!
//! [`instructions`] writes what the model reads before the conversation, which describes
//! the world of the tools. See `docs/adr/0014-tell-the-model-the-project-name.md`.

mod adapter;
mod approval;
#[cfg(test)]
mod conformance;
mod contract;
mod files;
#[cfg(test)]
mod fixture;
mod instructions;
mod limits;
mod policy;
mod registry;
mod tools;

use std::{fmt, path::PathBuf, sync::Arc};

pub use approval::{Approval, Approver, Proposal, ProposalLine};
use sisifus_core::{PermissionPolicy, ToolSet};
use sisifus_platform::ProjectRoot;

pub use instructions::{Date, instructions};
pub use policy::DenyAll;

use crate::{
    contract::Shared, files::ProjectFiles, limits::Limits, policy::ToolPolicy,
    registry::ToolRegistry,
};

/// What the binary knows and the tools need.
///
/// The default has no project and no approver: the tools that read files and the tools that
/// write them are then not registered.
pub struct ToolEnvironment {
    project: Option<ProjectRoot>,
    protected: Vec<PathBuf>,
    /// Whether the user's global Git ignore file applies. Off only in tests.
    global_ignore: bool,
    limits: Limits,
    /// Who answers before a tool writes. Without one, no tool writes.
    approver: Option<Arc<dyn Approver>>,
}

impl fmt::Debug for ToolEnvironment {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ToolEnvironment")
            .field("project", &self.project)
            .field("protected", &self.protected)
            .field("global_ignore", &self.global_ignore)
            .field("limits", &self.limits)
            .field("approver", &self.approver.is_some())
            .finish()
    }
}

impl ToolEnvironment {
    /// `project` is `None` when no root was chosen or it was refused. `protected` lists the
    /// directories of Sisifus itself, its configuration and its data: no tool reads inside
    /// them, even if a project would contain them.
    pub fn new(project: Option<ProjectRoot>, protected: Vec<PathBuf>) -> Self {
        Self {
            project,
            protected,
            global_ignore: true,
            limits: Limits::default(),
            approver: None,
        }
    }

    /// Lets the tools that write be offered, asking `approver` before each call to them. Only
    /// a binary that can show a change to the user and wait for the answer passes one.
    #[must_use]
    pub fn with_approver(mut self, approver: Arc<dyn Approver>) -> Self {
        self.approver = Some(approver);
        self
    }
}

impl Default for ToolEnvironment {
    fn default() -> Self {
        Self::new(None, Vec::new())
    }
}

/// The tools of a session and the policy that guards them, built together so that they
/// cannot disagree.
pub struct Toolbox {
    /// Every built-in tool.
    pub tools: Arc<dyn ToolSet>,
    /// Allows a call when the access level of its tool is granted, and asks the user about a
    /// call to a tool that writes.
    pub policy: Arc<dyn PermissionPolicy>,
}

/// Why the tools could not be assembled. Each case is a mistake in this crate, which a test
/// of the built-in tools finds before it reaches a user.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ToolboxError {
    /// Two tools have the same name.
    #[error("a tool named `{0}` is already registered")]
    DuplicateName(String),
    /// A name has characters other than lowercase ASCII letters, digits and `_`, or is
    /// empty or longer than 64 bytes.
    #[error("`{0}` is not a valid tool name")]
    InvalidName(String),
    /// The schema generated for the arguments of a tool cannot be sent to a model.
    #[error("the schema of `{tool}` is not valid: {reason}")]
    InvalidSchema {
        /// The name of the tool.
        tool: String,
        /// What is wrong with the schema.
        reason: String,
    },
    /// A tool that writes was registered without the description of its change that the user
    /// is shown.
    #[error("the tool `{0}` writes, so it must describe its change to the user")]
    NoProposal(String),
}

/// Builds every built-in tool, and a policy that grants the access levels allowed by
/// default and asks the approver of the environment before a tool writes.
///
/// # Errors
///
/// Fails if a built-in tool has an invalid or duplicate name, or a schema that is not an
/// object. The tests of this crate make sure none does.
pub fn toolbox(environment: ToolEnvironment) -> Result<Toolbox, ToolboxError> {
    let approver = environment.approver.clone();
    let registry = registry(environment)?;
    let policy = build_policy(&registry, approver);
    Ok(Toolbox {
        tools: Arc::new(registry),
        policy: Arc::new(policy),
    })
}

/// The policy for the tools of `registry`.
fn build_policy(registry: &ToolRegistry, approver: Option<Arc<dyn Approver>>) -> ToolPolicy {
    ToolPolicy::new(registry.entries().map(|(name, entry)| (name, entry.access))).asking(
        registry
            .entries()
            .filter_map(|(name, entry)| Some((name, entry.propose.clone()?))),
        approver,
    )
}

fn registry(environment: ToolEnvironment) -> Result<ToolRegistry, ToolboxError> {
    let files = environment.project.map(|root| {
        ProjectFiles::new(
            root,
            &environment.protected,
            environment.global_ignore,
            environment.limits.clone(),
        )
    });
    let can_ask = environment.approver.is_some();
    let mut registry = ToolRegistry::new(Shared::new(environment.limits, files), can_ask);
    tools::register_all(&mut registry)?;
    Ok(registry)
}
