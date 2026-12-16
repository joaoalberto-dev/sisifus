//! Application startup and shutdown.

use gpui::{
    App, AppContext, Bounds, Focusable, TaskExt, TitlebarOptions, WindowBounds, WindowOptions, size,
};

use crate::{
    actions::{self, Quit},
    chat::ChatView,
    engine::Engine,
    theme::Theme,
};

/// Sets up what every view relies on: the theme and the keys.
pub(crate) fn init(cx: &mut App) -> anyhow::Result<()> {
    cx.set_global(Theme::dark());
    actions::bind_keys(cx)?;
    cx.on_action(|_: &Quit, cx| cx.quit());
    Ok(())
}

/// Opens the main window. Quits if that is impossible.
pub(crate) fn open(engine: Engine, cx: &mut App) {
    if let Err(error) = init(cx) {
        tracing::error!(%error, "could not initialize the application");
        cx.quit();
        return;
    }

    let Engine {
        handle,
        messages,
        finished,
    } = engine;

    let shutdown = handle.shutdown.clone();
    let mut finished = Some(finished);
    cx.on_app_quit(move |_| {
        shutdown.cancel();
        let finished = finished.take();
        async move {
            if let Some(finished) = finished {
                // Resolves with an error when the engine drops its end, which is the
                // signal. GPUI gives up waiting after a short timeout.
                let _ = finished.await;
            }
        }
    })
    // Detached: the callback must stay registered until the process ends, and no entity
    // lives that long.
    .detach();

    let theme = Theme::get(cx);
    let window_size = size(theme.window_width, theme.window_height);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            window_size,
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some("Sisifus".into()),
            ..TitlebarOptions::default()
        }),
        ..WindowOptions::default()
    };
    let opening = cx.open_window(options, |window, cx| {
        let chat = cx.new(|cx| ChatView::new(handle, messages, cx));
        window.focus(&chat.focus_handle(cx), cx);
        chat
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opening.await {
            // Without a window the user has no way to end the process.
            cx.update(|cx| cx.quit());
            return Err(error.context("could not open the window"));
        }
        Ok(())
    })
    // Detached: it ends as soon as the window is open, and there is no entity yet that
    // could own it. Failures are logged.
    .detach_and_log_err(cx);
    cx.activate(true);
}
