//! Desktop interface: a window with the transcript of one session and a message field.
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

use gpui::QuitMode;
use sisifus_config::{Directories, Selection};
use sisifus_platform::AppDirs;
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
    let engine = engine::start(&runtime, sessions, move || {
        Ok(sisifus_config::load(&directories)?.connect(&Selection::default())?)
    });

    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx| app::open(engine, cx));

    // `app::open` already gave the engine time to finish. Whatever is left must not keep
    // the process alive.
    runtime.shutdown_background();
    Ok(())
}
