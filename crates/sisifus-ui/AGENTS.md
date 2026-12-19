# sisifus-ui

The desktop interface: a window with the transcript of one session and a message field.

Before writing UI code, read the documents of GPUI for the version we use. GPUI changes between
releases, so what you remember about it may be wrong:

- [AGENTS.md](https://github.com/zed-industries/gpui/blob/v0.3.0/AGENTS.md)
- [Skills](https://github.com/zed-industries/gpui/tree/v0.3.0/.agents/skills), mainly `gpui-test`
- [Guide](https://github.com/zed-industries/gpui/tree/v0.3.0/docs/src) and
  [examples](https://github.com/zed-industries/gpui/tree/v0.3.0/crates/gpui/examples)

## Files

| File             | Content                                                                |
| ---------------- | ---------------------------------------------------------------------- |
| `main.rs`        | Creates the tokio runtime and the GPUI application.                    |
| `app.rs`         | Startup, the window and shutdown.                                      |
| `engine.rs`      | The tokio side: owns the session. No GPUI here.                        |
| `chat.rs`        | The main view, and the task that receives events from the engine.      |
| `transcript.rs`  | Turns events into rows. No GPUI here.                                  |
| `text_input.rs`  | The text field, adapted from a GPUI example.                           |
| `actions.rs`     | Actions and the keys bound to them.                                    |
| `theme.rs`       | Every color and size.                                                  |

## Dependencies

- **May use:** every library crate of the workspace, GPUI, and `anyhow` for errors.
- **Must not use:** `sisifus-cli`.

## Patterns

- Follow the rules for threads and tasks in `docs/adr/0003-tokio-and-gpui-executors.md`. In short:
  never block the main thread, hold a `WeakEntity` in tasks, store tasks in the entity that owns
  them, and justify each `.detach()`.
- Take colors and sizes from `Theme`. A literal in a view cannot follow a change of theme.
- Give every command an action in `actions.rs`, and bind keys there. Do not handle key events in
  views.
- Write `secondary-` for Cmd or Ctrl, with `KeyBinding::load`. `KeyBinding::new` panics on it.
- Tell `ListState` which rows changed, with `splice` and `remeasure_items`. It caches their heights.
- Connect and open the project root before creating the session log, and off the main thread: both
  read files. `engine.rs` does it. A refused root does not stop the window: `Connected` carries the
  reason, and the transcript shows it as a notice.
- Take the text out of the field only when a turn has started, so that nothing the user wrote is lost.
- A tool that writes sends `EngineMessage::Approval`, and the turn waits. `ChatView` shows the
  proposal under the row of its call, and while it waits, the panel of the message field sets the
  key context `"Approval"` (`APPROVAL_CONTEXT`), between `"Chat"` and `"TextInput"`. GPUI prefers
  the binding of the deepest context, so `escape` refuses the change there, and cancels the turn
  everywhere else. Answer by sending on the oneshot reply, which never blocks. Dropping it, as
  `TurnFinished` does, refuses.
- Put logic that does not need GPUI in a file without GPUI, where it is easy to test.

## Tests

Use `#[gpui::test]`. Nothing is drawn, so the tests need no display. A test must not start the tokio
runtime together with a view: GPUI's scheduler rejects other threads. Play the engine through its
channels, as the tests in `chat.rs` do, and move time with `cx.executor().advance_clock(..)`.
