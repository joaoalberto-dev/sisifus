//! Asks on the terminal before a tool changes a file.

use std::{
    future::Future,
    io::{self, BufRead, Write},
    pin::Pin,
    sync::{Arc, Mutex},
};

use sisifus_core::ToolCall;
use sisifus_tools::{Approval, Approver, Proposal, ProposalLine};
use tokio::sync::oneshot;

/// The reader of the answers. Shared with the thread that reads each one.
type Input = Arc<Mutex<Box<dyn BufRead + Send>>>;

/// Shows each proposal on `output` and reads the answer from `input`. Only `y` or `yes`, in
/// any case, allows the change. Anything else refuses it, including an empty line and the end
/// of the input.
///
/// This is the one output of the CLI that does not go through `tracing`: it is a question to
/// the user, not a log.
pub(crate) struct TerminalApprover {
    input: Input,
    output: Mutex<Box<dyn Write + Send>>,
}

impl TerminalApprover {
    /// `main` passes stdin and stderr. Tests pass a script and a buffer.
    pub(crate) fn new(
        input: impl BufRead + Send + 'static,
        output: impl Write + Send + 'static,
    ) -> Self {
        Self {
            input: Arc::new(Mutex::new(Box::new(input))),
            output: Mutex::new(Box::new(output)),
        }
    }

    /// Writes the proposal and the question.
    fn show(&self, proposal: &Proposal) -> io::Result<()> {
        let mut output = self
            .output
            .lock()
            .map_err(|_| io::Error::other("the output was poisoned"))?;
        // The lines of a proposal are already safe to display (`sisifus_tools::Proposal`).
        // The empty line sets the prompt apart from the log above it.
        writeln!(output)?;
        writeln!(output, "{}", proposal.summary)?;
        for line in &proposal.lines {
            match line {
                ProposalLine::Removed(text) => writeln!(output, "- {text}")?,
                ProposalLine::Added(text) => writeln!(output, "+ {text}")?,
            }
        }
        write!(output, "Allow this change? [y/N] ")?;
        output.flush()
    }
}

impl Approver for TerminalApprover {
    fn ask<'a>(
        &'a self,
        call: &'a ToolCall,
        proposal: Proposal,
    ) -> Pin<Box<dyn Future<Output = Approval> + Send + 'a>> {
        if let Err(error) = self.show(&proposal) {
            tracing::warn!(%error, call_id = %call.id, "could not ask; the change is refused");
            return Box::pin(std::future::ready(Approval::Refuse));
        }
        let (sender, receiver) = oneshot::channel();
        let input = Arc::clone(&self.input);
        // A thread of its own, not `spawn_blocking`: the runtime waits for blocking tasks when
        // it shuts down, so a read that never ends would keep the process alive after Ctrl-C.
        // The thread is never joined, because a read cannot be stopped; the process exits
        // after the turn.
        let spawned = std::thread::Builder::new()
            .name("approval".into())
            .spawn(move || {
                // The receiver is gone if the turn was cancelled: nobody waits for the answer.
                let _ = sender.send(read_answer(&input));
            });
        if let Err(error) = spawned {
            tracing::warn!(%error, call_id = %call.id, "could not read the answer; the change is refused");
            return Box::pin(std::future::ready(Approval::Refuse));
        }
        Box::pin(async move { receiver.await.unwrap_or(Approval::Refuse) })
    }
}

/// Reads one line, and allows only `y` or `yes`.
fn read_answer(input: &Input) -> Approval {
    let Ok(mut input) = input.lock() else {
        return Approval::Refuse;
    };
    let mut line = String::new();
    match input.read_line(&mut line) {
        Ok(0) | Err(_) => Approval::Refuse,
        Ok(_) => match line.trim().to_lowercase().as_str() {
            "y" | "yes" => Approval::Allow,
            _ => Approval::Refuse,
        },
    }
}

#[cfg(test)]
mod tests {
    use sisifus_core::{SessionEvent, ToolCallId, TurnOutcome};
    use sisifus_platform::ProjectRoot;
    use sisifus_providers::{FakeProvider, FakeStep};
    use sisifus_tools::ToolEnvironment;
    use tempfile::TempDir;
    use tokio_util::sync::CancellationToken;

    use super::*;

    /// A writer whose bytes the test can read after the approver is done with it.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    fn call() -> ToolCall {
        ToolCall {
            id: ToolCallId::new("call-1"),
            name: "edit_file".into(),
            arguments: Default::default(),
        }
    }

    fn proposal() -> Proposal {
        Proposal {
            path: "src/lib.rs".into(),
            summary: "Edit src/lib.rs at line 2".into(),
            lines: vec![
                ProposalLine::Removed("    42".into()),
                ProposalLine::Added("    43".into()),
            ],
        }
    }

    async fn answer(input: &'static str) -> (Approval, String) {
        let output = Shared::default();
        let approver = TerminalApprover::new(input.as_bytes(), output.clone());
        let approval = approver.ask(&call(), proposal()).await;
        (approval, output.text())
    }

    #[tokio::test]
    async fn only_yes_allows() {
        for input in ["y\n", "Y\n", "yes\n", "YES\r\n", " y \n"] {
            assert_eq!(answer(input).await.0, Approval::Allow, "{input:?}");
        }
        for input in ["\n", "", "n\n", "no\n", "yes please\n", "sure\n", "yy\n"] {
            assert_eq!(answer(input).await.0, Approval::Refuse, "{input:?}");
        }
    }

    #[tokio::test]
    async fn shows_the_proposal_and_asks() {
        let (_, shown) = answer("n\n").await;
        assert_eq!(
            shown,
            "\nEdit src/lib.rs at line 2\n-     42\n+     43\nAllow this change? [y/N] "
        );
    }

    #[tokio::test]
    async fn each_question_reads_the_next_line() {
        let output = Shared::default();
        let approver = TerminalApprover::new("y\nn\n".as_bytes(), output);
        assert_eq!(approver.ask(&call(), proposal()).await, Approval::Allow);
        assert_eq!(approver.ask(&call(), proposal()).await, Approval::Refuse);
        // The end of the input refuses.
        assert_eq!(approver.ask(&call(), proposal()).await, Approval::Refuse);
    }

    /// A file read by a tool, or text written by the model, must not be able to redraw the
    /// terminal through the prompt.
    #[tokio::test]
    async fn a_real_proposal_reaches_the_terminal_escaped() {
        let scratch = TempDir::new().unwrap();
        let project = scratch.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let root = ProjectRoot::new(&project).unwrap();
        let provider = FakeProvider::new(vec![
            vec![FakeStep::ToolCall {
                name: "create_file".into(),
                arguments: serde_json::json!({
                    "path": "notes.md",
                    "content": "\u{1b}[2J\u{1b}]0;title\u{7}\r\nok\u{202e}\n",
                }),
            }],
            vec![FakeStep::Delta("Refused.".into())],
        ]);
        let output = Shared::default();
        let approver: Arc<dyn Approver> =
            Arc::new(TerminalApprover::new("n\n".as_bytes(), output.clone()));

        let (outcome, log) = crate::run(
            &scratch.path().join("sessions"),
            Some(root.as_str()),
            String::new(),
            ToolEnvironment::new(Some(root.clone()), Vec::new()),
            Some(approver),
            Arc::new(provider),
            "write".into(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(outcome, TurnOutcome::Completed);
        let shown = output.text();
        for control in ['\u{1b}', '\u{7}', '\r', '\u{202e}'] {
            assert!(!shown.contains(control), "{shown:?}");
        }
        assert!(
            shown.contains("\n+ \\u{1b}[2J\\u{1b}]0;title\\u{7}\n+ ok\\u{202e}\n"),
            "{shown}"
        );
        assert!(!project.join("notes.md").exists());
        let events = sisifus_store::read_events(log.path()).unwrap();
        assert!(events.iter().any(|event| matches!(
            event,
            SessionEvent::ToolCallDecision {
                decision: sisifus_core::PermissionDecision::Deny {
                    by: sisifus_core::DecidedBy::User,
                    ..
                },
                ..
            }
        )));
    }
}
