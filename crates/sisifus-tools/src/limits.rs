//! The limits every tool keeps to. They are fixed in code, not configuration: the binaries
//! never change them, and tests use smaller ones.

/// Sizes and times that bound what a tool returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    /// The largest result a tool may return, in bytes. About 8,000 tokens at the default,
    /// so that one result cannot fill the context window of a model.
    pub(crate) max_output_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_output_bytes: 32 * 1024,
        }
    }
}
