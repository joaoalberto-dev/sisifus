use std::{collections::BTreeMap, sync::Arc};

use sisifus_core::{Tool, ToolSet, ToolSpec};

use crate::{
    ToolboxError,
    adapter::Registered,
    contract::{Access, BuiltinTool, Level, Shared},
};

/// The longest name a tool may have. Chat Completions services accept 64 characters.
const MAX_NAME_LEN: usize = 64;

/// A registered tool, with what the policy and the conformance tests need to know about it.
pub(crate) struct Entry {
    pub(crate) tool: Arc<dyn Tool>,
    pub(crate) access: Access,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "only the conformance tests run the examples")
    )]
    pub(crate) examples: &'static [&'static str],
}

/// The tools of a session, by name.
///
/// Being registered makes a tool visible to the model. It does not allow it to run: that
/// is up to the permission policy.
pub(crate) struct ToolRegistry {
    /// What every tool shares. Each tool receives a context of its own level on it.
    shared: Arc<Shared>,
    entries: BTreeMap<String, Entry>,
}

impl ToolRegistry {
    pub(crate) fn new(shared: Shared) -> Self {
        Self {
            shared: Arc::new(shared),
            entries: BTreeMap::new(),
        }
    }

    /// Adds a built-in tool.
    ///
    /// Fails if the name is not valid, if the schema is not an object, or if the name is
    /// taken: replacing a tool silently would let the new one inherit the permissions
    /// granted to the old one.
    pub(crate) fn add<T: BuiltinTool>(&mut self, tool: T) -> Result<(), ToolboxError> {
        if !is_valid_name(T::NAME) {
            return Err(ToolboxError::InvalidName(T::NAME.into()));
        }
        // A tool that could only fail is not offered to the model.
        let access = <T::Level as Level>::ACCESS;
        if access == Access::ReadProject && !self.shared.has_project() {
            return Ok(());
        }
        let tool = Registered::new(tool, Arc::clone(&self.shared));
        let schema = tool.spec().input_schema;
        if schema.get("type").and_then(serde_json::Value::as_str) != Some("object") {
            return Err(ToolboxError::InvalidSchema {
                tool: T::NAME.into(),
                reason: "the arguments must be an object".into(),
            });
        }
        if self.entries.contains_key(T::NAME) {
            return Err(ToolboxError::DuplicateName(T::NAME.into()));
        }
        self.entries.insert(
            T::NAME.into(),
            Entry {
                tool: Arc::new(tool),
                access,
                examples: T::EXAMPLES,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn shared(&self) -> &Shared {
        &self.shared
    }

    pub(crate) fn entries(&self) -> impl Iterator<Item = (&str, &Entry)> {
        self.entries
            .iter()
            .map(|(name, entry)| (name.as_str(), entry))
    }
}

impl ToolSet for ToolRegistry {
    fn specs(&self) -> Vec<ToolSpec> {
        self.entries
            .values()
            .map(|entry| entry.tool.spec())
            .collect()
    }

    fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.entries.get(name).map(|entry| Arc::clone(&entry.tool))
    }
}

/// Lowercase ASCII letters, digits and `_`, from 1 to 64 bytes.
fn is_valid_name(name: &str) -> bool {
    (1..=MAX_NAME_LEN).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use schemars::JsonSchema;
    use serde::Deserialize;

    use super::*;
    use crate::contract::{Pure, ToolContext, ToolError};

    /// A tool whose name and arguments the tests choose.
    struct Named<const N: usize>;

    #[derive(Deserialize, JsonSchema)]
    #[serde(deny_unknown_fields)]
    struct NoArguments {}

    macro_rules! named_tool {
        ($n:literal, $name:literal) => {
            impl BuiltinTool for Named<$n> {
                const NAME: &'static str = $name;
                const DESCRIPTION: &'static str = "A tool for tests.";
                type Level = Pure;
                type Arguments = NoArguments;
                const EXAMPLES: &'static [&'static str] = &["{}"];

                async fn run(
                    &self,
                    _: NoArguments,
                    _: &ToolContext<Pure>,
                ) -> Result<String, ToolError> {
                    Ok(String::new())
                }
            }
        };
    }

    named_tool!(0, "tool");
    named_tool!(1, "tool");
    named_tool!(2, "Tool");
    named_tool!(3, "a tool");
    named_tool!(4, "");

    /// A tool whose arguments are not an object.
    struct Scalar;

    impl BuiltinTool for Scalar {
        const NAME: &'static str = "scalar";
        const DESCRIPTION: &'static str = "A tool for tests.";
        type Level = Pure;
        type Arguments = String;
        const EXAMPLES: &'static [&'static str] = &[r#""x""#];

        async fn run(&self, _: String, _: &ToolContext<Pure>) -> Result<String, ToolError> {
            Ok(String::new())
        }
    }

    fn registry() -> ToolRegistry {
        ToolRegistry::new(Shared::default())
    }

    #[test]
    fn finds_registered_tools_and_rejects_duplicates() {
        let mut registry = registry();
        registry.add(Named::<0>).unwrap();

        assert!(registry.get("tool").is_some());
        assert!(registry.get("other").is_none());
        assert_eq!(registry.specs().len(), 1);
        assert!(matches!(
            registry.add(Named::<1>),
            Err(ToolboxError::DuplicateName(name)) if name == "tool"
        ));
    }

    #[test]
    fn rejects_invalid_names() {
        let mut registry = registry();
        assert!(matches!(
            registry.add(Named::<2>),
            Err(ToolboxError::InvalidName(_))
        ));
        assert!(matches!(
            registry.add(Named::<3>),
            Err(ToolboxError::InvalidName(_))
        ));
        assert!(matches!(
            registry.add(Named::<4>),
            Err(ToolboxError::InvalidName(_))
        ));
        assert!(is_valid_name(&"a".repeat(MAX_NAME_LEN)));
        assert!(!is_valid_name(&"a".repeat(MAX_NAME_LEN + 1)));
        assert!(is_valid_name("read_file2"));
        assert!(!is_valid_name("read-file"));
    }

    #[test]
    fn rejects_arguments_that_are_not_an_object() {
        assert!(matches!(
            registry().add(Scalar),
            Err(ToolboxError::InvalidSchema { tool, .. }) if tool == "scalar"
        ));
    }
}
