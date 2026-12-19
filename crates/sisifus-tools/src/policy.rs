use std::collections::BTreeMap;

use futures::future::BoxFuture;
use sisifus_core::{DecidedBy, PermissionDecision, PermissionPolicy, ToolCall};

use crate::contract::Access;

/// The access levels granted by default. Writing and running processes are not, so a tool
/// that needs them is denied until a level for them is granted here on purpose.
const GRANTED: &[Access] = &[Access::Pure, Access::ReadProject];

/// Refuses every tool call. This is the policy to use when nothing else was configured.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAll;

impl PermissionPolicy for DenyAll {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move { deny(call) })
    }
}

/// Allows a call when the access level its tool declared is granted, and refuses every
/// other call, including one to a name it does not know.
///
/// It is built from the same registry as the tools, so the two cannot disagree.
#[derive(Clone, Debug)]
pub(crate) struct AccessPolicy {
    levels: BTreeMap<String, Access>,
    granted: &'static [Access],
}

impl AccessPolicy {
    /// The level of each tool, by name, with the levels granted by default.
    pub(crate) fn new<'a>(levels: impl IntoIterator<Item = (&'a str, Access)>) -> Self {
        Self::with_grants(levels, GRANTED)
    }

    fn with_grants<'a>(
        levels: impl IntoIterator<Item = (&'a str, Access)>,
        granted: &'static [Access],
    ) -> Self {
        Self {
            levels: levels
                .into_iter()
                .map(|(name, access)| (name.to_owned(), access))
                .collect(),
            granted,
        }
    }

    /// Whether a tool of this level may run.
    pub(crate) fn grants(&self, access: Access) -> bool {
        self.granted.contains(&access)
    }
}

impl PermissionPolicy for AccessPolicy {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move {
            match self.levels.get(&call.name) {
                Some(&access) if self.grants(access) => PermissionDecision::Allow {
                    by: DecidedBy::Policy,
                },
                _ => deny(call),
            }
        })
    }
}

fn deny(call: &ToolCall) -> PermissionDecision {
    PermissionDecision::Deny {
        reason: format!("the tool `{}` is not allowed in this session", call.name),
        by: DecidedBy::Policy,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use futures::executor::block_on;
    use sisifus_core::ToolCallId;

    use super::*;

    pub(crate) fn allows(policy: &dyn PermissionPolicy, name: &str) -> bool {
        let call = ToolCall {
            id: ToolCallId::new("1"),
            name: name.into(),
            arguments: serde_json::Value::Null,
        };
        matches!(
            block_on(policy.decide(&call)),
            PermissionDecision::Allow { .. }
        )
    }

    #[test]
    fn deny_all_refuses_everything() {
        assert!(!allows(&DenyAll, "echo"));
    }

    #[test]
    fn allows_granted_levels_by_exact_name_only() {
        let policy = AccessPolicy::with_grants([("echo", Access::Pure)], &[Access::Pure]);
        assert!(allows(&policy, "echo"));
        assert!(!allows(&policy, "Echo"));
        assert!(!allows(&policy, "echo "));
        assert!(!allows(&policy, ""));
        assert!(!allows(&policy, "shell"));
    }

    #[test]
    fn denies_a_level_that_is_not_granted() {
        let levels = [("echo", Access::Pure), ("read_file", Access::ReadProject)];
        let policy = AccessPolicy::with_grants(levels, &[Access::Pure]);
        assert!(allows(&policy, "echo"));
        assert!(!allows(&policy, "read_file"));
        assert!(!allows(&AccessPolicy::with_grants(levels, &[]), "echo"));
    }

    #[test]
    fn grants_pure_and_reading_the_project_by_default() {
        let policy = AccessPolicy::new([]);
        assert!(policy.grants(Access::Pure));
        assert!(policy.grants(Access::ReadProject));
    }
}
