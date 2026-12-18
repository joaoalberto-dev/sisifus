//! What a built-in tool declares and what it receives. See `AGENTS.md` of this crate and
//! `docs/adr/0012-tool-contract.md`.

pub(crate) use sisifus_core::ToolError;

use crate::limits::Limits;

/// What a tool can reach. The policy grants access levels, not names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Access {
    /// Computes from its arguments only, such as `echo`.
    Pure,
    /// Reads files inside the project root.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "no tool reads the project yet; the policy tests use this level to prove \
                      that a level outside `GRANTED` is denied"
        )
    )]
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
}

impl ToolContext {
    pub(crate) fn new(limits: Limits) -> Self {
        Self { limits }
    }

    /// The limits every tool keeps to. Tests build a context with smaller ones.
    pub(crate) fn limits(&self) -> &Limits {
        &self.limits
    }
}
