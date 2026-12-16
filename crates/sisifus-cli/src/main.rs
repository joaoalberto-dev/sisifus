//! Runs one turn against the fake provider and logs every event.
//!
//! Usage: `sisifus-cli [MESSAGE]...`. `RUST_LOG` selects what is logged.

use std::{path::Path, sync::Arc};

use anyhow::Context;
use sisifus_core::{EventSink, Session, SessionEvent, SinkError, TurnOutcome};
use sisifus_platform::AppDirs;
use sisifus_providers::FakeProvider;
use sisifus_store::SessionLog;
use sisifus_tools::{AllowList, Echo, ToolRegistry};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let message = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    let message = if message.is_empty() {
        "Hello!".into()
    } else {
        message
    };

    let cancel = CancellationToken::new();
    let cancel_on_interrupt = cancel.clone();
    // Lives until the process exits: there is nothing to clean up in waiting for a signal.
    tokio::spawn(async move {
        match tokio::signal::ctrl_c().await {
            Ok(()) => cancel_on_interrupt.cancel(),
            Err(error) => tracing::warn!(%error, "Ctrl-C will not cancel the turn cleanly"),
        }
    });

    let sessions = AppDirs::discover()?.data().join("sessions");
    let (outcome, log) = run(&sessions, message, &cancel).await?;
    tracing::info!(path = %log.path().display(), "session saved");
    anyhow::ensure!(outcome != TurnOutcome::Failed, "the turn failed");
    Ok(())
}

async fn run(
    sessions: &Path,
    message: String,
    cancel: &CancellationToken,
) -> anyhow::Result<(TurnOutcome, SessionLog)> {
    let log = SessionLog::create(sessions).context("could not create the session log")?;
    let mut tools = ToolRegistry::default();
    tools.register(Echo)?;
    let mut session = Session::new(
        log.id().clone(),
        Arc::new(FakeProvider::demo()),
        Arc::new(tools),
        Arc::new(AllowList::new([Echo::NAME])),
    );

    let mut sink = LoggingSink(log);
    let outcome = session.run_turn(message, cancel, &mut sink).await?;
    Ok((outcome, sink.0))
}

/// Persists each event and then logs it, so nothing is shown that was not recorded.
struct LoggingSink(SessionLog);

impl EventSink for LoggingSink {
    fn emit(&mut self, event: &SessionEvent) -> Result<(), SinkError> {
        self.0.emit(event)?;
        tracing::info!(?event);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_complete_session_is_persisted() {
        let directory = std::env::temp_dir().join(format!("sisifus-cli-{}", std::process::id()));

        let (outcome, log) = run(&directory, "Hello!".into(), &CancellationToken::new())
            .await
            .unwrap();

        assert_eq!(outcome, TurnOutcome::Completed);
        insta::assert_snapshot!(std::fs::read_to_string(log.path()).unwrap());
        std::fs::remove_dir_all(directory).unwrap();
    }
}
