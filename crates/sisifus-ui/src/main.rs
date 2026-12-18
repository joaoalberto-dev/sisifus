//! Desktop interface: a window with the transcript of one session and a message field.
//!
//! `sisifus-ui [DIR]` works on the project in `DIR`, or else in the current directory.
//!
//! Two executors share this process. GPUI owns the main thread and everything on screen.
//! A tokio runtime on background threads owns the session. They only exchange messages
//! through channels: see `docs/adr/0003-tokio-and-gpui-executors.md`.

mod actions;
mod app;
mod chat;
mod engine;
mod text_input;
mod theme;
mod transcript;

use std::path::{Path, PathBuf};

use gpui::QuitMode;
use sisifus_config::{Directories, Selection};
use sisifus_platform::{AppDirs, ProjectRoot, check_root, home_dir};
use tracing_subscriber::EnvFilter;

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let dirs = AppDirs::discover()?;
    let sessions = dirs.data().join("sessions");
    let directories = Directories {
        config: dirs.config().into(),
        data: dirs.data().into(),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_name("engine")
        .build()?;
    let directory = match std::env::args_os().nth(1) {
        Some(directory) => Ok(PathBuf::from(directory)),
        None => std::env::current_dir()
            .map_err(|error| format!("could not read the current directory: {error}")),
    };
    let app_dirs = [dirs.config().to_path_buf(), dirs.data().to_path_buf()];
    let engine = engine::start(
        &runtime,
        sessions,
        app_dirs.to_vec(),
        move || Ok(sisifus_config::load(&directories)?.connect(&Selection::default())?),
        move || open_project(&directory?, &app_dirs),
    );

    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| app::open(engine, cx));

    // `app::open` already gave the engine time to finish. Whatever is left must not keep
    // the process alive.
    runtime.shutdown_background();
    Ok(())
}

/// Opens the project root and checks that it is not a directory that holds far more than a
/// project, such as the home directory. The error says why, for the window to show.
fn open_project(directory: &Path, app_dirs: &[PathBuf]) -> Result<ProjectRoot, String> {
    let root = ProjectRoot::new(directory).map_err(|error| error.to_string())?;
    let app_dirs: Vec<&Path> = app_dirs.iter().map(PathBuf::as_path).collect();
    check_root(&root, home_dir().as_deref(), &app_dirs).map_err(|reason| reason.to_string())?;
    Ok(root)
}
