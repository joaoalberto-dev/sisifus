//! Asking the user before a tool writes: what a writing tool would change, and the trait that
//! each binary implements to show it and return the answer. See
//! `docs/adr/0015-ask-before-writing.md`.

use futures::future::BoxFuture;
use sisifus_core::ToolCall;

/// What a writing tool would change. Shown to the user before it runs.
///
/// `sisifus-tools` makes the path, the summary and every line safe to display when it builds a
/// proposal: they come from the model and from the file, and either may hold escape sequences
/// that redraw a terminal, or invisible characters that hide part of a line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proposal {
    /// The file, as inside the project.
    pub path: String,
    /// One line that says what changes, such as `Edit src/arguments.rs at line 42`.
    pub summary: String,
    /// The lines removed and added, in order, without line endings.
    pub lines: Vec<ProposalLine>,
}

/// One line of a [`Proposal`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProposalLine {
    /// A line as it is before the change.
    Removed(String),
    /// A line as it is after the change.
    Added(String),
}

/// The user's answer to a [`Proposal`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approval {
    /// The change may be made.
    Allow,
    /// The change must not be made.
    Refuse,
}

/// Shows a proposal to the user and waits for the answer. Implemented by each binary: the
/// window shows it under the row of the call, the CLI on the terminal.
///
/// The future is dropped if the turn is cancelled while it waits; the call then ends as
/// cancelled.
pub trait Approver: Send + Sync {
    /// Asks about one call. `call` identifies the call that the proposal describes.
    fn ask<'a>(&'a self, call: &'a ToolCall, proposal: Proposal) -> BoxFuture<'a, Approval>;
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "the first writing tool comes with plan 0004, step 7"
    )
)]
impl Proposal {
    /// Builds a proposal from raw text. `removed` and `added` are whole lines, each ending in
    /// `\n` except perhaps the last; either may be empty. Everything is made safe to display.
    pub(crate) fn new(path: &str, summary: &str, removed: &str, added: &str) -> Self {
        let lines = split_lines(removed)
            .map(|line| ProposalLine::Removed(displayable(line)))
            .chain(split_lines(added).map(|line| ProposalLine::Added(displayable(line))))
            .collect();
        Self {
            path: displayable(path),
            summary: displayable(summary),
            lines,
        }
    }

    /// The bytes of text its lines hold, which `Limits::proposal_bytes` bounds.
    pub(crate) fn text_bytes(&self) -> usize {
        self.lines
            .iter()
            .map(|line| match line {
                ProposalLine::Removed(text) | ProposalLine::Added(text) => text.len(),
            })
            .sum()
    }
}

/// The lines of `text`, split on `\n`, each without one `\r` at its end. A last `\n` ends the
/// last line rather than starting an empty one, and empty text has no lines.
fn split_lines(text: &str) -> impl Iterator<Item = &str> {
    (!text.is_empty())
        .then(|| text.strip_suffix('\n').unwrap_or(text).split('\n'))
        .into_iter()
        .flatten()
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

/// `text` with every character that could change how other text looks escaped in the
/// `\u{…}` form of `char::escape_debug`: control characters except tab, the bidirectional
/// controls and the zero-width characters.
fn displayable(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    for character in text.chars() {
        if character.is_control() && character != '\t' {
            shown.extend(character.escape_debug());
        } else if is_invisible(character) {
            shown.push_str(&format!("\\u{{{:x}}}", u32::from(character)));
        } else {
            shown.push(character);
        }
    }
    shown
}

/// The bidirectional controls, which reorder text, and the zero-width characters, which hide
/// in it.
fn is_invisible(character: char) -> bool {
    matches!(
        character,
        '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200b}'..='\u{200d}'
            | '\u{2060}'
            | '\u{feff}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_split_and_made_safe_to_display() {
        let proposal = Proposal::new(
            "notes/a\u{1b}b.md",
            "Edit\u{202e} it",
            "old\r\n\u{1b}[2J clear\n",
            "x\u{202e}y\r\nz\u{200b}\u{feff}\ta\rb",
        );
        assert_eq!(proposal.path, r"notes/a\u{1b}b.md");
        assert_eq!(proposal.summary, r"Edit\u{202e} it");
        assert_eq!(
            proposal.lines,
            [
                ProposalLine::Removed("old".into()),
                ProposalLine::Removed(r"\u{1b}[2J clear".into()),
                ProposalLine::Added(r"x\u{202e}y".into()),
                // A tab stays; a `\r` inside a line does not.
                ProposalLine::Added("z\\u{200b}\\u{feff}\ta\\rb".into()),
            ]
        );
    }

    #[test]
    fn empty_text_has_no_lines_and_a_newline_is_one_empty_line() {
        let proposal = Proposal::new("a", "s", "", "\n");
        assert_eq!(proposal.lines, [ProposalLine::Added(String::new())]);
        assert_eq!(Proposal::new("a", "s", "", "").lines, []);
        assert_eq!(
            Proposal::new("a", "s", "x\n\ny", "").lines,
            [
                ProposalLine::Removed("x".into()),
                ProposalLine::Removed(String::new()),
                ProposalLine::Removed("y".into()),
            ]
        );
    }

    #[test]
    fn every_invisible_character_is_escaped() {
        for character in [
            '\u{061c}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{200e}', '\u{200f}', '\u{202a}',
            '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2060}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}', '\u{feff}', '\u{0}', '\u{7f}', '\u{85}', '\u{9b}',
        ] {
            // As `char::escape_debug` writes them: `\u{…}`, or a short form such as `\0`.
            let shown = displayable(&character.to_string());
            assert!(
                shown.starts_with('\\') && shown.chars().all(|c| c.is_ascii_graphic()),
                "{character:?}: {shown}"
            );
        }
        assert_eq!(displayable("é 中 🙂\t"), "é 中 🙂\t");
    }

    #[test]
    fn the_size_is_the_text_of_the_lines() {
        let proposal = Proposal::new("path", "summary", "ab\n", "cde\n");
        assert_eq!(proposal.text_bytes(), 5);
    }
}
