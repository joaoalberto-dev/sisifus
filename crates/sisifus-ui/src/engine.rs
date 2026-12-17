//! The tokio side of the application: owns the session and runs its turns.

use std::{path::PathBuf, sync::Arc};

use sisifus_config::Connection;
use sisifus_core::{EventSink, Session, SessionEvent, SinkError};
use sisifus_store::SessionLog;
use sisifus_tools::{AllowList, Echo, ToolRegistry};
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
    Connected { provider_id: String, model: String },
    /// Something happened in the session. It is already on disk.
    Event(SessionEvent),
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
/// `connect` chooses the provider. It may read files: it runs on a thread of its own.
pub(crate) fn start(
    runtime: &Runtime,
    sessions: PathBuf,
    connect: impl FnOnce() -> anyhow::Result<Connection> + Send + 'static,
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
            connect,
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
    connect: impl FnOnce() -> anyhow::Result<Connection> + Send + 'static,
    mut turns: mpsc::UnboundedReceiver<TurnRequest>,
    shutdown: CancellationToken,
    messages: mpsc::UnboundedSender<EngineMessage>,
) -> anyhow::Result<()> {
    let connecting = tokio::task::spawn_blocking(connect);
    let Some(connection) = shutdown.run_until_cancelled(connecting).await else {
        return Ok(());
    };
    // Before the log is created, so that a mistake in the configuration leaves no empty one.
    let Connection {
        provider,
        provider_id,
        model,
    } = connection??;

    let log = SessionLog::create(&sessions)?;
    tracing::info!(provider_id, model, path = %log.path().display(), "session started");

    let mut tools = ToolRegistry::default();
    tools.register(Echo)?;
    let mut session = Session::new(
        log.id().clone(),
        provider,
        Arc::new(tools),
        Arc::new(AllowList::new([Echo::NAME])),
    );

    // Fails only if the window is gone, and then the loop below ends too.
    let _ = messages.send(EngineMessage::Connected { provider_id, model });
    let mut sink = InterfaceSink { log, messages };
    while let Some(Some(turn)) = shutdown.run_until_cancelled(turns.recv()).await {
        session
            .run_turn(turn.input, &turn.cancel, &mut sink)
            .await?;
    }
    Ok(())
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
    use std::{fs, sync::mpsc::channel, time::Duration};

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

    #[test]
    fn shutting_down_cancels_the_turn_and_completes_the_log() {
        let directory = TempDir::new().unwrap();
        let runtime = Runtime::new().unwrap();
        let mut engine = start(&runtime, directory.path().into(), connect);

        runtime.block_on(async {
            assert!(matches!(
                engine.messages.recv().await,
                Some(EngineMessage::Connected { provider_id, model })
                    if provider_id == "fake" && model == "script"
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
            events.last(),
            Some(SessionEvent::TurnFinished {
                outcome: TurnOutcome::Cancelled,
                ..
            })
        ));
    }

    #[test]
    fn a_mistake_in_the_configuration_is_reported_and_leaves_no_log() {
        let directory = TempDir::new().unwrap();
        let sessions = directory.path().join("sessions");
        let runtime = Runtime::new().unwrap();
        let mut engine = start(&runtime, sessions.clone(), || anyhow::bail!("no model"));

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

    #[test]
    fn the_window_can_close_while_the_engine_is_connecting() {
        let directory = TempDir::new().unwrap();
        let runtime = Runtime::new().unwrap();
        let (release, blocked) = channel::<()>();
        let engine = start(&runtime, directory.path().into(), move || {
            // Ends when the test does.
            let _ = blocked.recv();
            connect()
        });

        engine.handle.shutdown.cancel();

        assert!(runtime.block_on(engine.finished).is_err());
        drop(release);
    }
}
