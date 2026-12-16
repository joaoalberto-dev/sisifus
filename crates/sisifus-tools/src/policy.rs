use std::collections::BTreeSet;

use futures::future::BoxFuture;
use sisifus_core::{PermissionDecision, PermissionPolicy, ToolCall};

/// Refuses every tool call. This is the policy to use when nothing else was configured.
#[derive(Clone, Copy, Debug, Default)]
pub struct DenyAll;

impl PermissionPolicy for DenyAll {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move { deny(call) })
    }
}

/// Allows the listed tools, with any arguments, and refuses all others.
#[derive(Clone, Debug, Default)]
pub struct AllowList(BTreeSet<String>);

impl AllowList {
    /// Allows the tools with these exact names.
    pub fn new<T: Into<String>>(names: impl IntoIterator<Item = T>) -> Self {
        Self(names.into_iter().map(Into::into).collect())
    }
}

impl PermissionPolicy for AllowList {
    fn decide<'a>(&'a self, call: &'a ToolCall) -> BoxFuture<'a, PermissionDecision> {
        Box::pin(async move {
            if self.0.contains(&call.name) {
                PermissionDecision::Allow
            } else {
                deny(call)
            }
        })
    }
}

fn deny(call: &ToolCall) -> PermissionDecision {
    PermissionDecision::Deny {
        reason: format!("the tool `{}` is not allowed in this session", call.name),
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use sisifus_core::ToolCallId;

    use super::*;

    fn allows(policy: &dyn PermissionPolicy, name: &str) -> bool {
        let call = ToolCall {
            id: ToolCallId::new("1"),
            name: name.into(),
            arguments: serde_json::Value::Null,
        };
        block_on(policy.decide(&call)) == PermissionDecision::Allow
    }

    #[test]
    fn deny_all_refuses_everything() {
        assert!(!allows(&DenyAll, "echo"));
    }

    #[test]
    fn allow_list_matches_exact_names_only() {
        let policy = AllowList::new(["echo"]);
        assert!(allows(&policy, "echo"));
        assert!(!allows(&policy, "Echo"));
        assert!(!allows(&policy, "echo "));
        assert!(!allows(&policy, "shell"));
        assert!(!allows(&AllowList::default(), "echo"));
    }
}
