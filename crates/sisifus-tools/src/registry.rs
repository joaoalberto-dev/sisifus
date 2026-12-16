use std::{collections::BTreeMap, sync::Arc};

use sisifus_core::{Tool, ToolSet, ToolSpec};

/// The tools of a session, by name.
///
/// Being registered makes a tool visible to the model. It does not allow it to run: that
/// is up to the permission policy.
#[derive(Default)]
pub struct ToolRegistry(BTreeMap<String, Arc<dyn Tool>>);

/// Two tools have the same name.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
#[error("a tool named `{0}` is already registered")]
pub struct DuplicateToolError(String);

impl ToolRegistry {
    /// Adds a tool.
    ///
    /// # Errors
    ///
    /// Fails if the name is taken. Replacing a tool silently would let the new one
    /// inherit the permissions granted to the old one.
    pub fn register(&mut self, tool: impl Tool + 'static) -> Result<(), DuplicateToolError> {
        let name = tool.spec().name;
        if self.0.contains_key(&name) {
            return Err(DuplicateToolError(name));
        }
        self.0.insert(name, Arc::new(tool));
        Ok(())
    }
}

impl ToolSet for ToolRegistry {
    fn specs(&self) -> Vec<ToolSpec> {
        self.0.values().map(|tool| tool.spec()).collect()
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.0.get(name).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Echo;

    #[test]
    fn finds_registered_tools_and_rejects_duplicates() {
        let mut registry = ToolRegistry::default();
        registry.register(Echo).unwrap();

        assert!(registry.get("echo").is_some());
        assert!(registry.get("other").is_none());
        assert_eq!(registry.specs().len(), 1);
        assert_eq!(
            registry.register(Echo),
            Err(DuplicateToolError("echo".into()))
        );
    }
}
