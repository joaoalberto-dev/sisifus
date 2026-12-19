//! Every built-in tool, one per file. See `AGENTS.md` of this crate for how to add one.

mod create_file;
mod echo;
mod edit_file;
mod find_files;
mod list_directory;
mod read_file;
mod search_text;

use crate::{ToolboxError, registry::ToolRegistry};

/// Every built-in tool. Adding a tool adds its `mod` line above and one line here.
pub(crate) fn register_all(registry: &mut ToolRegistry) -> Result<(), ToolboxError> {
    registry.add(echo::Echo)?;
    registry.add(read_file::ReadFile)?;
    registry.add(list_directory::ListDirectory)?;
    registry.add(find_files::FindFiles)?;
    registry.add(search_text::SearchText)?;
    registry.add_writing(edit_file::EditFile)?;
    registry.add_writing(create_file::CreateFile)?;
    Ok(())
}
