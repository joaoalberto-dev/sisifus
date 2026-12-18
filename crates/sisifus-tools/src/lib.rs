//! The tools a session can use and the policy that decides whether they may run.
//!
//! [`toolbox`] builds every built-in tool together with an access policy, from the same
//! list, so that the two cannot disagree. A call runs only if the access level its tool
//! declared is granted. [`DenyAll`] refuses everything. See
//! `docs/adr/0012-tool-contract.md`.
//!
//! [`instructions`] writes what the model reads before the conversation, which describes
//! the world of the tools. See `docs/adr/0014-tell-the-model-the-project-name.md`.

mod adapter;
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

use std::{path::PathBuf, sync::Arc};

use sisifus_core::{PermissionPolicy, ToolSet};
use sisifus_platform::ProjectRoot;

pub use instructions::{Date, instructions};
pub use policy::DenyAll;

use crate::{
    contract::ToolContext, files::ProjectFiles, limits::Limits, policy::AccessPolicy,
    registry::ToolRegistry,
};

/// What the binary knows and the tools need.
///
/// The default has no project: the tools that read files are then not registered.
#[derive(Debug)]
pub struct ToolEnvironment {
    project: Option<ProjectRoot>,
    protected: Vec<PathBuf>,
    /// Whether the user's global Git ignore file applies. Off only in tests.
    global_ignore: bool,
    limits: Limits,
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
        }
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
    /// Allows a call when the access level of its tool is granted.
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
}

/// Builds every built-in tool, and a policy that grants the access levels allowed by
/// default.
///
/// # Errors
///
/// Fails if a built-in tool has an invalid or duplicate name, or a schema that is not an
/// object. The tests of this crate make sure none does.
pub fn toolbox(environment: ToolEnvironment) -> Result<Toolbox, ToolboxError> {
    let registry = registry(environment)?;
    let policy = AccessPolicy::new(registry.entries().map(|(name, entry)| (name, entry.access)));
    Ok(Toolbox {
        tools: Arc::new(registry),
        policy: Arc::new(policy),
    })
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
    let mut registry = ToolRegistry::new(ToolContext::new(environment.limits, files));
    tools::register_all(&mut registry)?;
    Ok(registry)
}
