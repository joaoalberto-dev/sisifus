//! Runs one turn and logs every event, or manages the saved keys.
//!
//! `arguments.rs` has the usage. `RUST_LOG` selects what is logged. When stdin and stderr are
//! terminals, `approver.rs` asks before a tool changes a file.

mod approver;
mod arguments;

use std::{
    ffi::OsString,
    io::{self, BufRead, BufReader, IsTerminal},
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::Context;
use secrecy::SecretString;
use sisifus_config::{Directories, Selection};
use sisifus_core::{EventSink, Provider, Session, SessionEvent, SinkError, TurnOutcome};
use sisifus_platform::{AppDirs, ProjectRoot, check_root, home_dir, system_name};
use sisifus_store::SessionLog;
use sisifus_tools::{Approver, Date, ToolEnvironment};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::EnvFilter;

use approver::TerminalApprover;
use arguments::Command;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let arguments = std::env::args_os()
        .skip(1)
        .map(OsString::into_string)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| anyhow::anyhow!("an argument is not valid text"))?;
    let command = arguments::parse(&arguments)?;
    let dirs = AppDirs::discover()?;
    let directories = Directories {
        config: dirs.config().into(),
        data: dirs.data().into(),
    };

    match command {
        Command::Turn {
            selection,
            root,
            message,
        } => {
            let directory = match root {
                Some(directory) => PathBuf::from(directory),
                None => std::env::current_dir().context("could not read the current directory")?,
            };
            let cancel = cancel_on_interrupt();
            let (outcome, log) = run_turn(
                &directories,
                &selection,
                &directory,
                message,
                terminal_approver(),
                &cancel,
            )
            .await?;
            tracing::info!(path = %log.path().display(), "session saved");
            anyhow::ensure!(outcome != TurnOutcome::Failed, "the turn failed");
        }
        Command::SaveKey { provider } => {
            let config = sisifus_config::load(&directories)?;
            config.save_key(&provider, &ask_for_key()?)?;
            tracing::info!(provider, "key saved");
        }
        Command::RemoveKey { provider } => {
            let config = sisifus_config::load(&directories)?;
            if config.remove_key(&provider)? {
                tracing::info!(provider, "key removed");
            } else {
                tracing::info!(provider, "there was no saved key");
            }
        }
    }
    Ok(())
}

fn cancel_on_interrupt() -> CancellationToken {
    let cancel = CancellationToken::new();
    let cancel_on_interrupt = cancel.clone();
    // Lives until the process exits: there is nothing to clean up in waiting for a signal.
    tokio::spawn(async move {
        match tokio::signal::ctrl_c().await {
            Ok(()) => cancel_on_interrupt.cancel(),
            Err(error) => tracing::warn!(%error, "Ctrl-C will not cancel the turn cleanly"),
        }
    });
    cancel
}

/// Asks on the terminal before a change, if there is someone there to answer: only when both
/// stdin and stderr are terminals.
fn terminal_approver() -> Option<Arc<dyn Approver>> {
    if !(io::stdin().is_terminal() && io::stderr().is_terminal()) {
        return None;
    }
    Some(Arc::new(TerminalApprover::new(
        BufReader::new(io::stdin()),
        io::stderr(),
    )))
}

/// Asks for a key without showing it. If the input is not a terminal, reads its first line,
/// so that a password manager can provide the key.
fn ask_for_key() -> anyhow::Result<SecretString> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        rpassword::prompt_password("Key (it will not be shown): ")
            .map(Into::into)
            .context("could not read the key")
    } else {
        read_line(stdin.lock())
    }
}

fn read_line(mut input: impl BufRead) -> anyhow::Result<SecretString> {
    let mut line = String::new();
    input
        .read_line(&mut line)
        .context("could not read the key")?;
    Ok(line.into())
}

/// Opens the project root and checks that it is not a directory that holds far more than a
/// project, such as the home directory.
fn open_project(directory: &Path, directories: &Directories) -> anyhow::Result<ProjectRoot> {
    let root = ProjectRoot::new(directory).context("could not open the project root")?;
    let app_dirs = [directories.config.as_path(), directories.data.as_path()];
    check_root(&root, home_dir().as_deref(), &app_dirs).map_err(|reason| {
        anyhow::anyhow!(
            "{reason}. Run sisifus-cli inside a project, or choose one with --root, for \
             example: sisifus-cli --root ~/code/app \"…\""
        )
    })?;
    Ok(root)
}

/// Opens the project, connects to the selected provider and runs one turn. A refused root
/// or a mistake in the configuration leaves no session log, because nothing happened yet.
async fn run_turn(
    directories: &Directories,
    selection: &Selection,
    directory: &Path,
    message: String,
    approver: Option<Arc<dyn Approver>>,
    cancel: &CancellationToken,
) -> anyhow::Result<(TurnOutcome, SessionLog)> {
    let root = open_project(directory, directories)?;
    tracing::info!(root = root.as_str(), "project root");
    let connection = sisifus_config::load(directories)?.connect(selection)?;
    tracing::info!(
        provider = connection.provider_id,
        model = connection.model,
        "provider selected"
    );
    let sessions = directories.data.join("sessions");
    let protected = vec![directories.config.clone(), directories.data.clone()];
    let instructions = sisifus_tools::instructions(Some(root.name()), system_name(), Date::today());
    let environment = ToolEnvironment::new(Some(root.clone()), protected);
    run(
        &sessions,
        Some(root.as_str()),
        instructions,
        environment,
        approver,
        connection.provider,
        message,
        cancel,
    )
    .await
}

/// Runs one turn. Without an approver, the model is offered no tool that changes files.
#[expect(
    clippy::too_many_arguments,
    reason = "each argument is a separate input of the turn, and tests pass each one"
)]
async fn run(
    sessions: &Path,
    project_root: Option<&str>,
    instructions: String,
    environment: ToolEnvironment,
    approver: Option<Arc<dyn Approver>>,
    provider: Arc<dyn Provider>,
    message: String,
    cancel: &CancellationToken,
) -> anyhow::Result<(TurnOutcome, SessionLog)> {
    let log = SessionLog::create(sessions, project_root, &instructions)
        .context("could not create the session log")?;
    let environment = match approver {
        Some(approver) => environment.with_approver(approver),
        None => {
            tracing::info!("file editing is off, because nobody can approve a change here");
            environment
        }
    };
    let toolbox = sisifus_tools::toolbox(environment)?;
    let mut session = Session::new(
        log.id().clone(),
        provider,
        toolbox.tools,
        toolbox.policy,
        instructions,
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
    use std::fs;

    use secrecy::ExposeSecret;
    use sisifus_providers::FakeProvider;
    use tempfile::TempDir;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    #[tokio::test]
    async fn a_complete_session_is_persisted() {
        let directory = TempDir::new().unwrap();

        let (outcome, log) = run(
            directory.path(),
            None,
            "Demo instructions.".into(),
            ToolEnvironment::default(),
            None,
            Arc::new(FakeProvider::demo()),
            "Hello!".into(),
            &CancellationToken::new(),
        )
        .await
        .unwrap();

        assert_eq!(outcome, TurnOutcome::Completed);
        insta::assert_snapshot!(fs::read_to_string(log.path()).unwrap());
    }

    fn directories(scratch: &TempDir) -> Directories {
        Directories {
            config: scratch.path().join("config"),
            data: scratch.path().join("data"),
        }
    }

    /// A project directory next to the directories of the application.
    fn project(scratch: &TempDir) -> PathBuf {
        let project = scratch.path().join("project");
        fs::create_dir_all(&project).unwrap();
        project
    }

    #[tokio::test]
    async fn a_refused_root_leaves_no_session() {
        let scratch = TempDir::new().unwrap();
        let directories = directories(&scratch);

        // The scratch directory holds the configuration and data directories.
        let error = run_turn(
            &directories,
            &Selection::default(),
            scratch.path(),
            "hi".into(),
            None,
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap()
        .to_string();

        assert!(error.contains("settings, keys or session logs"), "{error}");
        assert!(error.contains("--root"), "{error}");
        assert!(!directories.config.exists());
        assert!(!directories.data.exists());

        let error = run_turn(
            &directories,
            &Selection::default(),
            &scratch.path().join("missing"),
            "hi".into(),
            None,
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert!(format!("{error:#}").contains("does not exist"), "{error:#}");
        assert!(!directories.data.exists());
    }

    #[tokio::test]
    async fn a_mistake_in_the_configuration_leaves_no_session() {
        let scratch = TempDir::new().unwrap();
        let directories = directories(&scratch);

        // A new configuration file has no model and no key yet.
        let error = run_turn(
            &directories,
            &Selection::default(),
            &project(&scratch),
            "hi".into(),
            None,
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap()
        .to_string();

        assert!(error.contains("default_model"), "{error}");
        assert!(error.contains("sisifus-cli auth set openrouter"), "{error}");
        assert!(directories.config.join("config.toml").exists());
        assert!(!directories.data.exists());
    }

    /// A configuration whose provider is a server inside the test, with a saved key.
    async fn configure_local(scratch: &TempDir) -> (Directories, TcpListener) {
        let directories = directories(scratch);
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        fs::create_dir_all(&directories.config).unwrap();
        fs::write(
            directories.config.join("config.toml"),
            format!(
                "schema_version = 1\n\
                 default_provider = \"local\"\n\
                 [[providers]]\n\
                 id = \"local\"\n\
                 kind = \"openai_compatible\"\n\
                 base_url = \"http://{}/v1\"\n\
                 default_model = \"model\"\n\
                 [[providers.models]]\n\
                 id = \"model\"\n\
                 tools = true\n",
                server.local_addr().unwrap()
            ),
        )
        .unwrap();
        let key = read_line("the-key\r\nsomething else\n".as_bytes()).unwrap();
        sisifus_config::load(&directories)
            .unwrap()
            .save_key("local", &key)
            .unwrap();
        (directories, server)
    }

    /// Answers one request with `Hello!`, and returns the request.
    async fn answer_once(server: &TcpListener) -> String {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"}") {
            assert_ne!(socket.read_buf(&mut request).await.unwrap(), 0);
        }
        let response = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n\
            data: {\"choices\":[{\"delta\":{\"content\":\"Hello!\"},\
            \"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
        socket.write_all(response.as_bytes()).await.unwrap();
        String::from_utf8(request).unwrap()
    }

    /// From the configuration file and a saved key to the reply in the log, with a server
    /// inside the test.
    #[tokio::test]
    async fn the_configured_provider_answers_with_a_saved_key() {
        let scratch = TempDir::new().unwrap();
        let (directories, server) = configure_local(&scratch).await;
        let cancel = CancellationToken::new();
        let selection = Selection::default();
        let project = project(&scratch);
        let turn = run_turn(
            &directories,
            &selection,
            &project,
            "hi".into(),
            None,
            &cancel,
        );
        let (request, result) = tokio::join!(answer_once(&server), turn);
        let (outcome, log) = result.unwrap();

        assert!(
            request.contains("authorization: Bearer the-key\r\n"),
            "{request}"
        );
        assert_eq!(outcome, TurnOutcome::Completed);
        let log_path = log.path().to_path_buf();
        let log = fs::read_to_string(log.path()).unwrap();
        assert!(
            log.contains("\"assistant_message\",\"turn_id\":1,\"text\":\"Hello!\""),
            "{log}"
        );
        assert!(!log.contains("the-key"));
        let root = ProjectRoot::new(&project).unwrap();
        let events = sisifus_store::read_events(&log_path).unwrap();
        // The model is told the name of the project, never its absolute path.
        let Some(SessionEvent::SessionStarted {
            project_root,
            instructions,
        }) = events.first()
        else {
            panic!("{events:?}");
        };
        assert_eq!(project_root.as_deref(), Some(root.as_str()));
        assert!(
            instructions.starts_with(r#"You are working on a project named "project""#),
            "{instructions}"
        );
        // Checked in parts: the order of the fields depends on the features of `serde_json`.
        assert!(request.contains(r#""role":"system""#), "{request}");
        assert!(
            request.contains(r#"You are working on a project named \"project\""#),
            "{request}"
        );
        assert!(!request.contains(root.as_str()), "{request}");
    }

    /// The model is offered the tools that change files only when someone can approve each
    /// change.
    #[tokio::test]
    async fn writing_tools_are_offered_only_with_an_approver() {
        let approver: Arc<dyn Approver> = Arc::new(TerminalApprover::new(&b""[..], io::sink()));
        for (approver, offered) in [(None, false), (Some(approver), true)] {
            let scratch = TempDir::new().unwrap();
            let (directories, server) = configure_local(&scratch).await;
            let project = project(&scratch);
            let cancel = CancellationToken::new();
            let selection = Selection::default();
            let turn = run_turn(
                &directories,
                &selection,
                &project,
                "hi".into(),
                approver,
                &cancel,
            );
            let (request, result) = tokio::join!(answer_once(&server), turn);
            assert_eq!(result.unwrap().0, TurnOutcome::Completed);
            assert!(request.contains(r#""name":"read_file""#), "{request}");
            for tool in ["edit_file", "create_file"] {
                assert_eq!(
                    request.contains(&format!(r#""name":"{tool}""#)),
                    offered,
                    "{tool}: {request}"
                );
            }
        }
    }

    /// The CLI shows events with `Debug`. A file read by a tool must not be able to send
    /// escape sequences to the terminal, such as one that rewrites the screen.
    #[test]
    fn tool_output_reaches_the_terminal_escaped() {
        let event = SessionEvent::ToolResult {
            turn_id: sisifus_core::TurnId::FIRST,
            call_id: sisifus_core::ToolCallId::new("1"),
            outcome: sisifus_core::ToolOutcome::Success {
                output: "\u{1b}[2J\u{1b}]0;title\u{7}\r\u{9b}31m".into(),
            },
        };
        let shown = format!("{event:?}");
        for control in ['\u{1b}', '\u{7}', '\r', '\u{9b}'] {
            assert!(!shown.contains(control), "{shown}");
        }
        assert!(shown.contains(r"\u{1b}[2J"), "{shown}");
    }

    #[test]
    fn only_the_first_line_of_the_input_is_the_key() {
        // `save_key` removes the spaces and refuses an empty key.
        for (input, expected) in [("key\nmore\n", "key\n"), ("key", "key"), ("", "")] {
            let key = read_line(input.as_bytes()).unwrap();
            assert_eq!(key.expose_secret(), expected);
        }
    }
}
