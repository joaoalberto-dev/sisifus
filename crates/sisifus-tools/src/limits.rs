//! The limits every tool keeps to. They are fixed in code, not configuration: the binaries
//! never change them, and tests use smaller ones.

use std::time::Duration;

/// Sizes and times that bound what a tool reads and returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Limits {
    /// The largest result a tool may return, in bytes. About 8,000 tokens at the default,
    /// so that one result cannot fill the context window of a model. The adapter cuts
    /// anything longer, as a last guard.
    pub(crate) max_output_bytes: usize,
    /// Where `Output` stops adding lines, in bytes, leaving the rest of `max_output_bytes`
    /// for the final note.
    pub(crate) output_bytes: usize,
    /// The most lines `read_file` returns in one call.
    pub(crate) read_lines: u32,
    /// The longest line returned, in characters. Longer ones are cut, with a note.
    pub(crate) line_chars: usize,
    /// How much of a file is read to decide whether it is binary.
    pub(crate) binary_probe_bytes: usize,
    /// The most paths `find_files` returns.
    pub(crate) find_results: usize,
    /// The most matching lines `search_text` returns.
    pub(crate) search_matches: usize,
    /// The longest matching line `search_text` shows, in characters.
    pub(crate) match_chars: usize,
    /// The largest file `search_text` reads, in bytes. Larger files are skipped and
    /// counted, so that one file cannot take the whole time of a search.
    pub(crate) search_file_bytes: u64,
    /// The most memory a regular expression from the model may compile to, in bytes.
    pub(crate) regex_bytes: usize,
    /// The most entries `list_directory` returns.
    pub(crate) list_entries: usize,
    /// How long a walk over the project may take. A walk that reaches it returns what it
    /// found, with a note.
    pub(crate) walk_time: Duration,
    /// The largest file an edit reads, in bytes, and the largest it may make the file. The
    /// whole file is read and written again, so this bounds the memory and the time of one
    /// edit.
    pub(crate) edit_file_bytes: usize,
    /// The most text the lines of a proposal may hold, in bytes. Every line of it is shown to
    /// the user, who must read it, and drawn by the window in one frame. A call that would
    /// show more is refused without asking.
    pub(crate) proposal_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_output_bytes: 32 * 1024,
            output_bytes: 28 * 1024,
            read_lines: 2000,
            line_chars: 2000,
            binary_probe_bytes: 8 * 1024,
            find_results: 200,
            search_matches: 100,
            match_chars: 300,
            search_file_bytes: 4 * 1024 * 1024,
            regex_bytes: 1024 * 1024,
            list_entries: 500,
            walk_time: Duration::from_secs(30),
            edit_file_bytes: 4 * 1024 * 1024,
            proposal_bytes: 256 * 1024,
        }
    }
}
