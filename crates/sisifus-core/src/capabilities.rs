/// Whether a model can do something.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Support {
    /// It can.
    Supported,
    /// It cannot.
    Unsupported,
    /// Nobody said. This is neither yes nor no: many services do not describe their models.
    #[default]
    Unknown,
}

/// What is known about a model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelCapabilities {
    /// Whether the model can request tools.
    pub tools: Support,
    /// Whether tool calls can be returned while streaming. Calls that arrive whole are fine.
    pub tool_call_streaming: Support,
    /// Whether the model accepts images.
    pub vision: Support,
    /// The largest conversation that fits, in tokens.
    pub context_window: Option<u64>,
}

impl ModelCapabilities {
    /// Whether to offer tools. An unknown answer counts as yes, because otherwise tools
    /// would never work with a service that does not describe its models.
    pub(crate) fn allow_tools(&self) -> bool {
        self.tools != Support::Unsupported && self.tool_call_streaming != Support::Unsupported
    }
}
