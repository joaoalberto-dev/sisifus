//! The main view: the transcript and the message field.

use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, FollowMode,
    InteractiveElement, IntoElement, ListAlignment, ListState, ParentElement, Render, SharedString,
    Styled, Task, Window, div, list,
};
use sisifus_core::{SessionEvent, ToolOutcome};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::{
    actions::{CHAT_CONTEXT, CancelTurn, Submit},
    engine::{EngineHandle, EngineMessage},
    text_input::TextInput,
    theme::Theme,
    transcript::{Item, Transcript},
};

/// How long messages accumulate before the view updates: about one frame at 60 Hz. A
/// provider can stream hundreds of deltas per second, and each update costs a layout.
const BATCH_WINDOW: Duration = Duration::from_millis(16);

/// Whether messages can be sent.
enum State {
    /// The engine is still connecting.
    Starting,
    Ready {
        provider_id: String,
        model: String,
    },
    /// The engine failed and does not come back.
    Stopped,
}

pub(crate) struct ChatView {
    engine: EngineHandle,
    transcript: Transcript,
    list: ListState,
    input: Entity<TextInput>,
    state: State,
    /// Cancels the running turn. `None` when the engine is idle.
    turn: Option<CancellationToken>,
    /// Whether the last thing the model did was to start reasoning.
    thinking: bool,
    /// Receives engine messages. Dropping the view drops the task, which stops it.
    _receiver: Task<()>,
}

impl ChatView {
    pub(crate) fn new(
        engine: EngineHandle,
        mut messages: mpsc::UnboundedReceiver<EngineMessage>,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = ListState::new(0, ListAlignment::Top, Theme::get(cx).list_overdraw);
        list.set_follow_mode(FollowMode::Tail);

        // Waiting for a tokio channel is independent of the tokio runtime, so it works on
        // GPUI's executor. `this` is a `WeakEntity`: the task must not keep the view alive.
        let receiver = cx.spawn(async move |this, cx| {
            while let Some(first) = messages.recv().await {
                cx.background_executor().timer(BATCH_WINDOW).await;
                let mut batch = vec![first];
                while let Ok(message) = messages.try_recv() {
                    batch.push(message);
                }
                if this.update(cx, |this, cx| this.receive(batch, cx)).is_err() {
                    return;
                }
            }
        });

        Self {
            engine,
            transcript: Transcript::default(),
            list,
            input: cx.new(|cx| TextInput::new("Write a message and press Enter", cx)),
            state: State::Starting,
            turn: None,
            thinking: false,
            _receiver: receiver,
        }
    }

    /// Applies a batch of messages with a single notification.
    fn receive(&mut self, batch: Vec<EngineMessage>, cx: &mut Context<Self>) {
        let old_count = self.transcript.items().len();
        let mut first_changed = old_count;

        for message in batch {
            let changed = match message {
                EngineMessage::Connected {
                    provider_id,
                    model,
                    project,
                } => {
                    self.state = State::Ready { provider_id, model };
                    project
                        .err()
                        .map(|reason| self.transcript.push_notice(no_project_notice(&reason)))
                }
                EngineMessage::Event(event) => {
                    self.thinking = matches!(event, SessionEvent::ReasoningStarted { .. });
                    if matches!(event, SessionEvent::TurnFinished { .. }) {
                        self.turn = None;
                    }
                    self.transcript.apply(event)
                }
                EngineMessage::Failed(message) => {
                    self.state = State::Stopped;
                    self.turn = None;
                    self.thinking = false;
                    Some(self.transcript.push_error(message))
                }
            };
            if let Some(index) = changed {
                first_changed = first_changed.min(index);
            }
        }

        // The list caches row heights, so it has to know which rows changed.
        self.list.remeasure_items(first_changed..old_count);
        let added = self.transcript.items().len() - old_count;
        self.list.splice(old_count..old_count, added);
        cx.notify();
    }

    fn submit(&mut self, _: &Submit, window: &mut Window, cx: &mut Context<Self>) {
        // Keeps the text, so that it can be sent when the engine is ready for it.
        if !matches!(self.state, State::Ready { .. }) || self.turn.is_some() {
            return;
        }
        let text = self.input.read(cx).text().to_owned();
        if text.trim().is_empty() {
            return;
        }
        // Fails if the engine has just stopped. The message that says so is on its way.
        let Some(turn) = self.engine.start_turn(text) else {
            return;
        };
        self.turn = Some(turn);
        self.input.update(cx, |input, cx| input.take(window, cx));
        self.list.scroll_to_end();
        cx.notify();
    }

    /// The turn stays marked as running until the engine confirms that it ended.
    fn cancel_turn(&mut self, _: &CancelTurn, _: &mut Window, _: &mut Context<Self>) {
        if let Some(turn) = &self.turn {
            turn.cancel();
        }
    }

    /// Returns the line below the message field.
    fn hint(&self) -> SharedString {
        match (&self.state, &self.turn) {
            (State::Starting, _) => "Starting...".into(),
            (State::Stopped, _) => "Stopped. Fix the problem above and start Sisifus again.".into(),
            (State::Ready { .. }, Some(_)) if self.thinking => {
                "Thinking... Press Esc to cancel.".into()
            }
            (State::Ready { .. }, Some(_)) => "Running. Press Esc to cancel.".into(),
            (State::Ready { provider_id, model }, None) => {
                format!("Ready · {provider_id} · {model}").into()
            }
        }
    }

    fn render_item(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let Some(item) = self.transcript.items().get(index) else {
            return div().into_any_element();
        };
        let (label, text, color) = match item {
            Item::User(text) => ("You", text.clone(), theme.text),
            Item::Assistant(text) => ("Assistant", text.clone(), theme.text),
            Item::Tool { name, outcome, .. } => {
                ("Tool", describe(name, outcome.as_ref()), theme.text_muted)
            }
            Item::Notice(text) => ("Session", text.clone(), theme.text_muted),
            Item::Error(text) => ("Error", text.clone(), theme.error),
        };
        div()
            .w_full()
            .px(theme.gap)
            .py(theme.gap_small)
            .child(
                div()
                    .text_size(theme.text_size_small)
                    .text_color(theme.accent)
                    .child(label),
            )
            .child(div().text_color(color).child(text))
            .into_any_element()
    }
}

/// What the window says when the session has no project root.
fn no_project_notice(reason: &str) -> String {
    format!(
        "No project: {reason}. File tools are off. Start Sisifus with a folder: \
         sisifus-ui ~/code/app"
    )
}

fn describe(name: &str, outcome: Option<&ToolOutcome>) -> String {
    match outcome {
        None => format!("{name}: running"),
        Some(ToolOutcome::Success { output }) => format!("{name}: {output}"),
        Some(ToolOutcome::Failed { message }) => format!("{name} failed: {message}"),
        Some(ToolOutcome::Denied { reason }) => format!("{name} denied: {reason}"),
        Some(ToolOutcome::Cancelled) => format!("{name}: cancelled"),
    }
}

impl Focusable for ChatView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.input.focus_handle(cx)
    }
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let hint = self.hint();
        div()
            .key_context(CHAT_CONTEXT)
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel_turn))
            .size_full()
            .flex()
            .flex_col()
            .bg(theme.background)
            .text_color(theme.text)
            .text_size(theme.text_size)
            .line_height(theme.line_height)
            .child(
                list(self.list.clone(), cx.processor(Self::render_item))
                    .flex_1()
                    .w_full(),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(theme.gap_small)
                    .p(theme.gap)
                    .border_t_1()
                    .border_color(theme.border)
                    .child(self.input.clone())
                    .child(
                        div()
                            .text_size(theme.text_size_small)
                            .text_color(theme.text_muted)
                            .child(hint),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc};

    use gpui::{TestAppContext, VisualTestContext};
    use sisifus_core::{TurnId, TurnOutcome};

    use super::*;
    use crate::{app, engine::TurnRequest};

    const TURN: TurnId = TurnId::FIRST;

    /// The engine's ends of the channels. The tests play the engine themselves, because
    /// GPUI's test scheduler does not allow work on threads it does not control.
    struct FakeEngine {
        turns: mpsc::UnboundedReceiver<TurnRequest>,
        messages: mpsc::UnboundedSender<EngineMessage>,
    }

    impl FakeEngine {
        fn connect(&self) {
            self.connect_with(Ok("/home/ana/code/app".into()));
        }

        fn connect_with(&self, project: Result<String, String>) {
            let message = EngineMessage::Connected {
                provider_id: "openrouter".into(),
                model: "vendor/model".into(),
                project,
            };
            self.messages.send(message).unwrap();
        }

        fn fail(&self, message: &str) {
            let message = EngineMessage::Failed(message.into());
            self.messages.send(message).unwrap();
        }

        fn send(&self, event: SessionEvent) {
            self.messages.send(EngineMessage::Event(event)).unwrap();
        }
    }

    /// Lets the view receive what the engine sent.
    fn settle(cx: &mut VisualTestContext) {
        cx.executor().advance_clock(BATCH_WINDOW);
        cx.run_until_parked();
    }

    /// Opens a window whose engine is ready.
    fn open(cx: &mut TestAppContext) -> (Entity<ChatView>, FakeEngine, &mut VisualTestContext) {
        let (chat, engine, cx) = open_starting(cx);
        engine.connect();
        settle(cx);
        (chat, engine, cx)
    }

    /// Opens a window whose engine is still connecting.
    fn open_starting(
        cx: &mut TestAppContext,
    ) -> (Entity<ChatView>, FakeEngine, &mut VisualTestContext) {
        cx.update(|cx| app::init(cx).unwrap());
        let (turns, turn_requests) = mpsc::unbounded_channel();
        let (message_sender, messages) = mpsc::unbounded_channel();
        let handle = EngineHandle {
            turns,
            shutdown: CancellationToken::new(),
        };
        let (chat, cx) = cx.add_window_view(|_, cx| ChatView::new(handle, messages, cx));
        cx.update(|window, cx| window.focus(&chat.focus_handle(cx), cx));
        let engine = FakeEngine {
            turns: turn_requests,
            messages: message_sender,
        };
        (chat, engine, cx)
    }

    #[gpui::test]
    fn a_burst_of_deltas_notifies_once(cx: &mut TestAppContext) {
        let (chat, engine, cx) = open(cx);
        let notifications = Rc::new(Cell::new(0));
        let counter = notifications.clone();
        cx.update(|_, cx| {
            cx.observe(&chat, move |_, _| counter.set(counter.get() + 1))
                .detach();
        });

        for _ in 0..500 {
            engine.send(SessionEvent::AssistantDelta {
                turn_id: TURN,
                text: "x".into(),
            });
        }
        cx.executor().advance_clock(BATCH_WINDOW);
        cx.run_until_parked();

        assert_eq!(notifications.get(), 1);
        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.transcript.items(), [Item::Assistant("x".repeat(500))]);
            assert_eq!(chat.list.item_count(), 1);
        });
    }

    #[gpui::test]
    fn enter_sends_the_message_and_escape_cancels_the_turn(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open(cx);

        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");

        let turn = engine.turns.try_recv().unwrap();
        assert_eq!(turn.input, "hello");
        chat.read_with(cx, |chat, cx| assert_eq!(chat.input.read(cx).text(), ""));

        assert!(!turn.cancel.is_cancelled());
        cx.simulate_keystrokes("escape");
        assert!(turn.cancel.is_cancelled());
    }

    #[gpui::test]
    fn a_message_waits_until_the_running_turn_ends(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open(cx);
        cx.simulate_input("a");
        cx.simulate_keystrokes("enter");
        engine.turns.try_recv().unwrap();

        cx.simulate_input("b");
        cx.simulate_keystrokes("enter");
        assert!(engine.turns.try_recv().is_err());
        chat.read_with(cx, |chat, cx| assert_eq!(chat.input.read(cx).text(), "b"));

        engine.send(SessionEvent::TurnFinished {
            turn_id: TURN,
            outcome: TurnOutcome::Completed,
        });
        cx.executor().advance_clock(BATCH_WINDOW);
        cx.run_until_parked();
        cx.simulate_keystrokes("enter");
        assert_eq!(engine.turns.try_recv().unwrap().input, "b");
    }

    #[gpui::test]
    fn the_line_says_that_the_model_is_thinking_until_something_arrives(cx: &mut TestAppContext) {
        let (chat, engine, cx) = open(cx);
        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");
        let hint_after = |event| {
            engine.send(event);
            cx.executor().advance_clock(BATCH_WINDOW);
            cx.run_until_parked();
            chat.read_with(cx, |chat, _| chat.hint())
        };

        let thinking = hint_after(SessionEvent::ReasoningStarted { turn_id: TURN });
        let answering = hint_after(SessionEvent::AssistantDelta {
            turn_id: TURN,
            text: "hi".into(),
        });

        assert_eq!(thinking, "Thinking... Press Esc to cancel.");
        assert_eq!(answering, "Running. Press Esc to cancel.");
    }

    #[gpui::test]
    fn blank_messages_are_not_sent(cx: &mut TestAppContext) {
        let (_, mut engine, cx) = open(cx);
        cx.simulate_keystrokes("enter");
        assert!(engine.turns.try_recv().is_err());
    }

    #[gpui::test]
    fn a_session_without_a_project_says_why_and_how_to_open_one(cx: &mut TestAppContext) {
        let (chat, engine, cx) = open_starting(cx);
        engine.connect_with(Err("the project root is your home directory".into()));
        settle(cx);

        chat.read_with(cx, |chat, _| {
            let [Item::Notice(notice)] = chat.transcript.items() else {
                panic!("{:?}", chat.transcript.items());
            };
            assert!(notice.starts_with("No project: the project root is your home directory."));
            assert!(notice.contains("sisifus-ui ~/code/app"));
            assert!(matches!(chat.state, State::Ready { .. }));
        });
    }

    #[gpui::test]
    fn a_session_with_a_project_shows_no_notice(cx: &mut TestAppContext) {
        let (chat, _engine, cx) = open(cx);
        chat.read_with(cx, |chat, _| assert!(chat.transcript.items().is_empty()));
    }

    #[gpui::test]
    fn an_engine_failure_is_shown(cx: &mut TestAppContext) {
        let (chat, engine, cx) = open(cx);
        engine.fail("disk full");
        settle(cx);

        chat.read_with(cx, |chat, _| {
            assert_eq!(chat.transcript.items(), [Item::Error("disk full".into())]);
        });
    }

    #[gpui::test]
    fn the_line_shows_the_state_of_the_engine(cx: &mut TestAppContext) {
        let (chat, engine, cx) = open_starting(cx);
        let hint = |cx: &mut VisualTestContext| {
            settle(cx);
            chat.read_with(cx, |chat, _| chat.hint())
        };

        assert_eq!(hint(cx), "Starting...");
        engine.connect();
        assert_eq!(hint(cx), "Ready · openrouter · vendor/model");
        engine.fail("disk full");
        assert_eq!(
            hint(cx),
            "Stopped. Fix the problem above and start Sisifus again."
        );
    }

    #[gpui::test]
    fn the_text_is_kept_until_it_can_be_sent(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open_starting(cx);
        let text = |cx: &mut VisualTestContext| {
            chat.read_with(cx, |chat, cx| chat.input.read(cx).text().to_owned())
        };

        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");
        assert!(engine.turns.try_recv().is_err());
        assert_eq!(text(cx), "hello");

        engine.connect();
        settle(cx);
        cx.simulate_keystrokes("enter");
        assert_eq!(engine.turns.try_recv().unwrap().input, "hello");
        assert_eq!(text(cx), "");

        // The engine fails during the turn, and the next message has nowhere to go.
        engine.fail("disk full");
        settle(cx);
        cx.simulate_input("again");
        cx.simulate_keystrokes("enter");
        assert!(engine.turns.try_recv().is_err());
        assert_eq!(text(cx), "again");
    }

    #[gpui::test]
    fn the_text_is_kept_if_the_engine_has_just_stopped(cx: &mut TestAppContext) {
        let (chat, engine, cx) = open(cx);
        // Nothing has told the view yet.
        drop(engine.turns);

        cx.simulate_input("hello");
        cx.simulate_keystrokes("enter");

        chat.read_with(cx, |chat, cx| {
            assert_eq!(chat.input.read(cx).text(), "hello");
            assert!(chat.turn.is_none());
        });
    }
}
