//! Every built-in tool, one per file. See `AGENTS.md` of this crate for how to add one.

mod echo;
mod read_file;

use crate::{ToolboxError, registry::ToolRegistry};

/// Every built-in tool. Adding a tool adds its `mod` line above and one line here.
pub(crate) fn register_all(registry: &mut ToolRegistry) -> Result<(), ToolboxError> {
    registry.add(echo::Echo)?;
    registry.add(read_file::ReadFile)?;
    Ok(())
}
