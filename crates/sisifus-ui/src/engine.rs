//! The tokio side of the application: owns the session and runs its turns.

use std::{path::PathBuf, sync::Arc, time::Duration};

use sisifus_core::{EventSink, Session, SessionEvent, SinkError};
use sisifus_providers::FakeProvider;
use sisifus_store::SessionLog;
use sisifus_tools::{AllowList, Echo, ToolRegistry};
use tokio::{
    runtime::Runtime,
    sync::{mpsc, oneshot},
};
use tokio_util::sync::CancellationToken;

/// Makes the scripted replies slow enough to watch and to cancel.
const FAKE_DELAY: Duration = Duration::from_millis(60);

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
pub(crate) fn start(runtime: &Runtime, sessions: PathBuf) -> Engine {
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
    mut turns: mpsc::UnboundedReceiver<TurnRequest>,
    shutdown: CancellationToken,
    messages: mpsc::UnboundedSender<EngineMessage>,
) -> anyhow::Result<()> {
    let log = SessionLog::create(&sessions)?;
    tracing::info!(path = %log.path().display(), "session started");

    let mut tools = ToolRegistry::default();
    tools.register(Echo)?;
    let mut session = Session::new(
        log.id().clone(),
        Arc::new(FakeProvider::demo().with_delay(FAKE_DELAY)),
        Arc::new(tools),
        Arc::new(AllowList::new([Echo::NAME])),
    );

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
    use std::fs;

    use sisifus_core::TurnOutcome;

    use super::*;

    #[test]
    fn shutting_down_cancels_the_turn_and_completes_the_log() {
        let directory = std::env::temp_dir().join(format!("sisifus-ui-{}", std::process::id()));
        let runtime = Runtime::new().unwrap();
        let mut engine = start(&runtime, directory.clone());

        runtime.block_on(async {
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
        fs::remove_dir_all(directory).unwrap();
    }
}
