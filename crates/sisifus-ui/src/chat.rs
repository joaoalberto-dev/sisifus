//! The main view: the transcript and the message field.

use std::time::Duration;

use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, FollowMode,
    InteractiveElement, IntoElement, ListAlignment, ListState, ParentElement, Render, SharedString,
    Styled, Task, Window, div, list, prelude::FluentBuilder,
};
use sisifus_core::{SessionEvent, ToolCallId, ToolOutcome};
use sisifus_tools::{Approval, Proposal, ProposalLine};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::{
    actions::{APPROVAL_CONTEXT, ApproveCall, CHAT_CONTEXT, CancelTurn, RefuseCall, Submit},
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

/// A change that a tool proposed, waiting for the user's answer.
struct PendingApproval {
    call_id: ToolCallId,
    proposal: Proposal,
    /// Sending does not block, so answering never makes the window wait.
    reply: oneshot::Sender<Approval>,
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
    /// The change waiting for an answer, shown under the row of its call.
    pending: Option<PendingApproval>,
    /// How the status line names the key that allows a change.
    approve_key: &'static str,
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
            pending: None,
            approve_key: approve_key(cx),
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
                        // The turn no longer waits for it, if it ever did.
                        if let Some(index) = self.clear_pending() {
                            first_changed = first_changed.min(index);
                        }
                    }
                    self.transcript.apply(event)
                }
                EngineMessage::Approval {
                    call_id,
                    proposal,
                    reply,
                } => {
                    // One question at a time: an older one is refused by being dropped.
                    if let Some(index) = self.clear_pending() {
                        first_changed = first_changed.min(index);
                    }
                    self.thinking = false;
                    self.pending = Some(PendingApproval {
                        call_id,
                        proposal,
                        reply,
                    });
                    self.pending_row()
                }
                EngineMessage::Failed(message) => {
                    self.state = State::Stopped;
                    self.turn = None;
                    self.thinking = false;
                    if let Some(index) = self.clear_pending() {
                        first_changed = first_changed.min(index);
                    }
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

    /// The row of the call whose change waits for an answer.
    fn pending_row(&self) -> Option<usize> {
        let pending = self.pending.as_ref()?;
        self.transcript.items().iter().rposition(
            |item| matches!(item, Item::Tool { call_id, .. } if *call_id == pending.call_id),
        )
    }

    /// Forgets the pending change without answering, which refuses it if anyone still waits.
    /// Returns the row that showed it.
    fn clear_pending(&mut self) -> Option<usize> {
        let row = self.pending_row();
        self.pending = None;
        row
    }

    /// Sends the answer about the pending change, and stops showing it.
    fn answer(&mut self, approval: Approval, cx: &mut Context<Self>) {
        let row = self.pending_row();
        let Some(pending) = self.pending.take() else {
            return;
        };
        // Fails only if the turn no longer waits, and then there is nobody to tell.
        let _ = pending.reply.send(approval);
        if let Some(row) = row {
            self.list.remeasure_items(row..row + 1);
        }
        cx.notify();
    }

    fn approve_call(&mut self, _: &ApproveCall, _: &mut Window, cx: &mut Context<Self>) {
        self.answer(Approval::Allow, cx);
    }

    fn refuse_call(&mut self, _: &RefuseCall, _: &mut Window, cx: &mut Context<Self>) {
        self.answer(Approval::Refuse, cx);
    }

    /// The turn stays marked as running until the engine confirms that it ended.
    fn cancel_turn(&mut self, _: &CancelTurn, _: &mut Window, _: &mut Context<Self>) {
        if let Some(turn) = &self.turn {
            turn.cancel();
        }
    }

    /// Returns the line below the message field.
    fn hint(&self) -> SharedString {
        if self.pending.is_some() {
            return format!(
                "Allow this change? {} allows, Esc refuses.",
                self.approve_key
            )
            .into();
        }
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
        let proposal = self
            .pending
            .as_ref()
            .filter(
                |pending| matches!(item, Item::Tool { call_id, .. } if *call_id == pending.call_id),
            )
            .map(|pending| render_proposal(&pending.proposal, theme));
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
            .children(proposal)
            .into_any_element()
    }
}

/// The summary and the lines of a proposed change. They are already safe to display.
fn render_proposal(proposal: &Proposal, theme: &Theme) -> AnyElement {
    let lines = proposal.lines.iter().map(|line| {
        let (text, color) = match line {
            ProposalLine::Removed(text) => (format!("- {text}"), theme.error),
            ProposalLine::Added(text) => (format!("+ {text}"), theme.added),
        };
        div().text_color(color).child(text)
    });
    div()
        .mt(theme.gap_small)
        .p(theme.gap_small)
        .rounded(theme.radius)
        .bg(theme.surface)
        .child(div().text_color(theme.text).child(proposal.summary.clone()))
        .children(lines)
        .into_any_element()
}

/// How to name the key that allows a change, read from its binding in the keymap: `secondary`
/// is Cmd on macOS and Ctrl elsewhere, and GPUI resolves it when the keys are bound.
fn approve_key(cx: &App) -> &'static str {
    let keymap = cx.key_bindings();
    let keymap = keymap.borrow();
    let platform = keymap
        .bindings_for_action(&ApproveCall)
        .last()
        .and_then(|binding| binding.keystrokes().first())
        .is_some_and(|keystroke| keystroke.modifiers().platform);
    if platform { "Cmd+Enter" } else { "Ctrl+Enter" }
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
            .on_action(cx.listener(Self::approve_call))
            .on_action(cx.listener(Self::refuse_call))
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
                    // Between "Chat" and the text field, so that its keys win while it is set.
                    .when(self.pending.is_some(), |panel| {
                        panel.key_context(APPROVAL_CONTEXT)
                    })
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
    use sisifus_core::{ToolCall, TurnId, TurnOutcome};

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

        /// Requests a call to `edit_file`, as the session does before it decides.
        fn request(&self, id: &str) {
            self.send(SessionEvent::ToolCallRequested {
                turn_id: TURN,
                call: ToolCall {
                    id: ToolCallId::new(id),
                    name: "edit_file".into(),
                    arguments: Default::default(),
                },
            });
        }

        /// Asks about a change to the call `id`, as `WindowApprover` does. Returns where the
        /// answer arrives.
        fn ask(&self, id: &str) -> oneshot::Receiver<Approval> {
            let (reply, answer) = oneshot::channel();
            self.messages
                .send(EngineMessage::Approval {
                    call_id: ToolCallId::new(id),
                    proposal: Proposal {
                        path: "src/lib.rs".into(),
                        summary: "Edit src/lib.rs at line 2".into(),
                        lines: vec![
                            ProposalLine::Removed("    42".into()),
                            ProposalLine::Added("    43".into()),
                        ],
                    },
                    reply,
                })
                .unwrap();
            answer
        }
    }

    /// Starts a turn whose model asks to change a file, and returns the turn and the answer.
    fn ask_in_a_turn(
        engine: &mut FakeEngine,
        cx: &mut VisualTestContext,
    ) -> (TurnRequest, oneshot::Receiver<Approval>) {
        cx.simulate_input("edit it");
        cx.simulate_keystrokes("enter");
        let turn = engine.turns.try_recv().unwrap();
        engine.request("call-1");
        let answer = engine.ask("call-1");
        settle(cx);
        (turn, answer)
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

    #[gpui::test]
    fn a_proposal_appears_under_its_call_and_the_line_asks(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open(cx);
        engine.request("call-0");
        settle(cx);
        let (_turn, _answer) = ask_in_a_turn(&mut engine, cx);

        chat.read_with(cx, |chat, _| {
            // The row of `call-1`, not the one of `call-0` before it.
            assert_eq!(chat.pending_row(), Some(1));
            let pending = chat.pending.as_ref().unwrap();
            assert_eq!(pending.call_id, ToolCallId::new("call-1"));
            assert_eq!(pending.proposal.summary, "Edit src/lib.rs at line 2");
            let hint = chat.hint();
            assert!(hint.starts_with("Allow this change? "), "{hint}");
            assert!(hint.ends_with("+Enter allows, Esc refuses."), "{hint}");
        });
    }

    #[gpui::test]
    fn secondary_enter_allows_the_change(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open(cx);
        let (turn, mut answer) = ask_in_a_turn(&mut engine, cx);

        cx.simulate_keystrokes("secondary-enter");

        assert_eq!(answer.try_recv(), Ok(Approval::Allow));
        assert!(!turn.cancel.is_cancelled());
        chat.read_with(cx, |chat, _| {
            assert!(chat.pending.is_none());
            assert_eq!(chat.hint(), "Running. Press Esc to cancel.");
        });
    }

    #[gpui::test]
    fn escape_refuses_the_change_and_a_second_escape_cancels_the_turn(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open(cx);
        let (turn, mut answer) = ask_in_a_turn(&mut engine, cx);

        cx.simulate_keystrokes("escape");
        assert_eq!(answer.try_recv(), Ok(Approval::Refuse));
        assert!(!turn.cancel.is_cancelled());
        chat.read_with(cx, |chat, _| assert!(chat.pending.is_none()));

        // With nothing pending, escape cancels the turn, as before.
        cx.simulate_keystrokes("escape");
        assert!(turn.cancel.is_cancelled());
    }

    #[gpui::test]
    fn the_end_of_the_turn_clears_an_unanswered_proposal(cx: &mut TestAppContext) {
        let (chat, mut engine, cx) = open(cx);
        let (_turn, mut answer) = ask_in_a_turn(&mut engine, cx);

        engine.send(SessionEvent::TurnFinished {
            turn_id: TURN,
            outcome: TurnOutcome::Cancelled,
        });
        settle(cx);

        chat.read_with(cx, |chat, _| {
            assert!(chat.pending.is_none());
            assert!(chat.hint().starts_with("Ready"), "{}", chat.hint());
        });
        // Dropped without an answer, which the approver reads as a refusal.
        assert_eq!(answer.try_recv(), Err(oneshot::error::TryRecvError::Closed));
        // The keys of the proposal are gone with it.
        cx.simulate_keystrokes("secondary-enter");
        chat.read_with(cx, |chat, _| assert!(chat.pending.is_none()));
    }
}
