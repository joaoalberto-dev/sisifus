//! The tokio side of the application: owns the session and runs its turns.

use std::{future::Future, path::PathBuf, pin::Pin, sync::Arc};

use sisifus_config::Connection;
use sisifus_core::{EventSink, Session, SessionEvent, SinkError, ToolCall, ToolCallId};
use sisifus_platform::{ProjectRoot, system_name};
use sisifus_store::SessionLog;
use sisifus_tools::{Approval, Approver, Date, Proposal, ToolEnvironment};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

/// The ends of the channels that the interface uses to talk to the engine.
pub(crate) struct Engine {
    pub(crate) handle: EngineHandle,
    pub(crate) messages: mpsc::UnboundedReceiver<EngineMessage>,
    /// Closes when the engine has stopped and everything is on disk.
    pub(crate) finished: oneshot::Receiver<()>,
}

/// Starts turns.
pub(crate) struct EngineHandle {
    pub(crate) turns: mpsc::UnboundedSender<TurnRequest>,
    pub(crate) shutdown: CancellationToken,
}

/// Asks the engine to run one turn.
pub(crate) struct TurnRequest {
    pub(crate) input: String,
    pub(crate) cancel: CancellationToken,
}

/// What the engine reports to the interface.
#[derive(Debug)]
pub(crate) enum EngineMessage {
    /// The engine is ready for turns. This is the first message, unless it fails.
    Connected {
        provider_id: String,
        model: String,
        /// The canonical project root, or why the session has none.
        project: Result<String, String>,
    },
    /// Something happened in the session. It is already on disk.
    Event(SessionEvent),
    /// A tool wants to change a file. The turn waits for the answer on `reply`. Dropping it
    /// without an answer refuses the change.
    Approval {
        /// The call, whose row the proposal goes under.
        call_id: ToolCallId,
        proposal: Proposal,
        reply: oneshot::Sender<Approval>,
    },
    /// The engine cannot go on. No message follows.
    Failed(String),
}

impl EngineHandle {
    /// Queues a turn. Returns what cancels it, or `None` if the engine has stopped.
    pub(crate) fn start_turn(&self, input: String) -> Option<CancellationToken> {
        let cancel = self.shutdown.child_token();
        let request = TurnRequest {
            input,
            cancel: cancel.clone(),
        };
        self.turns.send(request).ok().map(|()| cancel)
    }
}

/// Starts the engine on `runtime`. Returns at once.
///
/// `connect` chooses the provider, and `open_project` the project root, or says why there is
/// none. Both may read files: they run on a thread of their own. No tool reads inside
/// `protected`, the directories of Sisifus.
pub(crate) fn start(
    runtime: &Runtime,
    sessions: PathBuf,
    protected: Vec<PathBuf>,
    connect: impl FnOnce() -> anyhow::Result<Connection> + Send + 'static,
    open_project: impl FnOnce() -> Result<ProjectRoot, String> + Send + 'static,
) -> Engine {
    let (turns, turn_requests) = mpsc::unbounded_channel();
    // Unbounded because `EventSink::emit` cannot wait. The interface drains it every
    // frame, so it never holds more than a few events.
    let (message_sender, messages) = mpsc::unbounded_channel();
    let (finished_sender, finished) = oneshot::channel();
    let shutdown = CancellationToken::new();

    let engine_shutdown = shutdown.clone();
    runtime.spawn(async move {
        let result = run(
            sessions,
            protected,
            connect,
            open_project,
            turn_requests,
            engine_shutdown,
            message_sender.clone(),
        )
        .await;
        if let Err(error) = result {
            let message = format!("{error:#}");
            tracing::error!(error = %message, "the engine stopped");
            // Fails only if the window is gone, and then nobody needs the message.
            let _ = message_sender.send(EngineMessage::Failed(message));
        }
        drop(finished_sender);
    });

    Engine {
        handle: EngineHandle { turns, shutdown },
        messages,
        finished,
    }
}

async fn run(
    sessions: PathBuf,
    protected: Vec<PathBuf>,
    connect: impl FnOnce() -> anyhow::Result<Connection> + Send + 'static,
    open_project: impl FnOnce() -> Result<ProjectRoot, String> + Send + 'static,
    mut turns: mpsc::UnboundedReceiver<TurnRequest>,
    shutdown: CancellationToken,
    messages: mpsc::UnboundedSender<EngineMessage>,
) -> anyhow::Result<()> {
    let connecting = tokio::task::spawn_blocking(|| (connect(), open_project()));
    let Some(setup) = shutdown.run_until_cancelled(connecting).await else {
        return Ok(());
    };
    let (connection, project) = setup?;
    // Before the log is created, so that a mistake in the configuration leaves no empty one.
    let Connection {
        provider,
        provider_id,
        model,
    } = connection?;
    // A refused root is no reason to stop: the session goes on without file tools.
    match &project {
        Ok(root) => tracing::info!(root = root.as_str(), "project root"),
        Err(reason) => tracing::warn!(reason, "no project root"),
    }
    let instructions = sisifus_tools::instructions(
        project.as_ref().ok().map(ProjectRoot::name),
        system_name(),
        Date::today(),
    );
    let log = SessionLog::create(
        &sessions,
        project.as_ref().ok().map(ProjectRoot::as_str),
        &instructions,
    )?;
    let approver = WindowApprover {
        messages: messages.clone(),
    };
    let environment = ToolEnvironment::new(project.as_ref().ok().cloned(), protected)
        .with_approver(Arc::new(approver));
    let project = project.map(|root| root.as_str().to_owned());
    tracing::info!(provider_id, model, path = %log.path().display(), "session started");

    let toolbox = sisifus_tools::toolbox(environment)?;
    let mut session = Session::new(
        log.id().clone(),
        provider,
        toolbox.tools,
        toolbox.policy,
        instructions,
    );

    // Fails only if the window is gone, and then the loop below ends too.
    let _ = messages.send(EngineMessage::Connected {
        provider_id,
        model,
        project,
    });
    let mut sink = InterfaceSink { log, messages };
    while let Some(Some(turn)) = shutdown.run_until_cancelled(turns.recv()).await {
        session
            .run_turn(turn.input, &turn.cancel, &mut sink)
            .await?;
    }
    Ok(())
}

/// Asks the window before a tool changes a file.
struct WindowApprover {
    messages: mpsc::UnboundedSender<EngineMessage>,
}

impl Approver for WindowApprover {
    fn ask<'a>(
        &'a self,
        call: &'a ToolCall,
        proposal: Proposal,
    ) -> Pin<Box<dyn Future<Output = Approval> + Send + 'a>> {
        let (reply, answer) = oneshot::channel();
        let message = EngineMessage::Approval {
            call_id: call.id.clone(),
            proposal,
            reply,
        };
        // If the window is gone, nobody can allow the change.
        let sent = self.messages.send(message).is_ok();
        Box::pin(async move {
            if !sent {
                return Approval::Refuse;
            }
            // The window dropped the question without an answer: it closed, or the turn ended.
            answer.await.unwrap_or(Approval::Refuse)
        })
    }
}

/// Persists each event before the interface hears of it.
struct InterfaceSink {
    log: SessionLog,
    messages: mpsc::UnboundedSender<EngineMessage>,
}

impl EventSink for InterfaceSink {
    fn emit(&mut self, event: &SessionEvent) -> Result<(), SinkError> {
        self.log.emit(event)?;
        // Fails only if the window is gone. The turn still has to end properly on disk.
        let _ = self.messages.send(EngineMessage::Event(event.clone()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, sync::Arc, sync::mpsc::channel, time::Duration};

    use sisifus_core::TurnOutcome;
    use sisifus_providers::FakeProvider;
    use tempfile::TempDir;

    use super::*;

    /// A scripted provider that is slow enough to be cancelled.
    fn connect() -> anyhow::Result<Connection> {
        Ok(Connection {
            provider: Arc::new(FakeProvider::demo().with_delay(Duration::from_millis(60))),
            provider_id: "fake".into(),
            model: "script".into(),
        })
    }

    fn no_project() -> Result<ProjectRoot, String> {
        Err("the project root is your home directory".into())
    }

    #[test]
    fn shutting_down_cancels_the_turn_and_completes_the_log() {
        let directory = TempDir::new().unwrap();
        let project = TempDir::new().unwrap();
        let root = ProjectRoot::new(project.path()).unwrap();
        let expected_root = root.as_str().to_owned();
        let runtime = Runtime::new().unwrap();
        let mut engine = start(
            &runtime,
            directory.path().into(),
            Vec::new(),
            connect,
            move || Ok(root),
        );

        runtime.block_on(async {
            assert!(matches!(
                engine.messages.recv().await,
                Some(EngineMessage::Connected { provider_id, model, project: Ok(root) })
                    if provider_id == "fake" && model == "script" && root == expected_root
            ));
            engine.handle.start_turn("hi".into()).unwrap();
            assert!(matches!(
                engine.messages.recv().await,
                Some(EngineMessage::Event(SessionEvent::UserMessage { .. }))
            ));
            engine.handle.shutdown.cancel();
            assert!(engine.finished.await.is_err());
        });

        let log = fs::read_dir(&directory).unwrap().next().unwrap().unwrap();
        let events = sisifus_store::read_events(&log.path()).unwrap();
        assert!(matches!(
            events.first(),
            Some(SessionEvent::SessionStarted { project_root: Some(root), instructions })
                if *root == expected_root && instructions.contains("a project named")
        ));
        assert!(matches!(
            events.last(),
            Some(SessionEvent::TurnFinished {
                outcome: TurnOutcome::Cancelled,
                ..
            })
        ));
    }

    #[test]
    fn a_refused_root_still_opens_a_session_without_a_project() {
        let directory = TempDir::new().unwrap();
        let runtime = Runtime::new().unwrap();
        let mut engine = start(
            &runtime,
            directory.path().into(),
            Vec::new(),
            connect,
            no_project,
        );

        runtime.block_on(async {
            assert!(matches!(
                engine.messages.recv().await,
                Some(EngineMessage::Connected { project: Err(reason), .. })
                    if reason.contains("home directory")
            ));
            engine.handle.shutdown.cancel();
            assert!(engine.finished.await.is_err());
        });

        let log = fs::read_dir(&directory).unwrap().next().unwrap().unwrap();
        let events = sisifus_store::read_events(&log.path()).unwrap();
        assert!(matches!(
            events.as_slice(),
            [SessionEvent::SessionStarted { project_root: None, instructions }]
                if instructions.contains("This session has no project")
        ));
    }

    #[test]
    fn a_mistake_in_the_configuration_is_reported_and_leaves_no_log() {
        let directory = TempDir::new().unwrap();
        let sessions = directory.path().join("sessions");
        let runtime = Runtime::new().unwrap();
        let mut engine = start(
            &runtime,
            sessions.clone(),
            Vec::new(),
            || anyhow::bail!("no model"),
            no_project,
        );

        runtime.block_on(async {
            assert!(matches!(
                engine.messages.recv().await,
                Some(EngineMessage::Failed(message)) if message == "no model"
            ));
            assert!(engine.messages.recv().await.is_none());
        });

        assert!(engine.handle.start_turn("hi".into()).is_none());
        assert!(!sessions.exists());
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
            path: "a.txt".into(),
            summary: "Create a.txt".into(),
            lines: Vec::new(),
        }
    }

    #[test]
    fn the_window_answers_through_the_reply() {
        let runtime = Runtime::new().unwrap();
        let (messages, mut received) = mpsc::unbounded_channel();
        let approver = WindowApprover { messages };
        let call = call();

        let answer = runtime.block_on(async {
            let asking = approver.ask(&call, proposal());
            let Some(EngineMessage::Approval {
                call_id,
                proposal,
                reply,
            }) = received.recv().await
            else {
                panic!("no question");
            };
            assert_eq!(call_id, ToolCallId::new("call-1"));
            assert_eq!(proposal.summary, "Create a.txt");
            reply.send(Approval::Allow).unwrap();
            asking.await
        });
        assert_eq!(answer, Approval::Allow);
    }

    #[test]
    fn a_question_dropped_without_an_answer_refuses() {
        let runtime = Runtime::new().unwrap();
        let (messages, mut received) = mpsc::unbounded_channel();
        let approver = WindowApprover { messages };
        let call = call();

        let answer = runtime.block_on(async {
            let asking = approver.ask(&call, proposal());
            // The window takes the question, then closes.
            drop(received.recv().await);
            asking.await
        });
        assert_eq!(answer, Approval::Refuse);

        // The window is already gone.
        drop(received);
        let answer = runtime.block_on(approver.ask(&call, proposal()));
        assert_eq!(answer, Approval::Refuse);
    }

    #[test]
    fn the_window_can_close_while_the_engine_is_connecting() {
        let directory = TempDir::new().unwrap();
        let runtime = Runtime::new().unwrap();
        let (release, blocked) = channel::<()>();
        let engine = start(
            &runtime,
            directory.path().into(),
            Vec::new(),
            move || {
                // Ends when the test does.
                let _ = blocked.recv();
                connect()
            },
            no_project,
        );

        engine.handle.shutdown.cancel();

        assert!(runtime.block_on(engine.finished).is_err());
        drop(release);
    }
}
