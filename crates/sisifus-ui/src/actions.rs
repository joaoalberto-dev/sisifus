//! The actions of the application and the keys bound to them.

use std::rc::Rc;

use gpui::{App, InvalidKeystrokeError, KeyBinding, KeyBindingContextPredicate, actions};

actions!(app, [Quit]);

actions!(chat, [Submit, CancelTurn, ApproveCall, RefuseCall]);

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        Cut,
        Copy,
    ]
);

/// The key context of the chat view.
pub(crate) const CHAT_CONTEXT: &str = "Chat";
/// The key context set between the chat view and the text field while a proposed change waits
/// for an answer. GPUI prefers the binding of the deepest context, so its `escape` refuses the
/// change instead of cancelling the turn.
pub(crate) const APPROVAL_CONTEXT: &str = "Approval";
/// The key context of a focused text field.
pub(crate) const TEXT_INPUT_CONTEXT: &str = "TextInput";

/// Binds the default keys.
///
/// `secondary` is Cmd on macOS and Ctrl elsewhere. Only `KeyBinding::load` understands it:
/// in GPUI 0.3.0, `KeyBinding::new` panics on it.
pub(crate) fn bind_keys(cx: &mut App) -> Result<(), InvalidKeystrokeError> {
    let chat = Some(context(CHAT_CONTEXT));
    let approval = Some(context(APPROVAL_CONTEXT));
    let input = Some(context(TEXT_INPUT_CONTEXT));

    macro_rules! bindings {
        ($(($keys:literal, $action:expr, $context:expr)),* $(,)?) => {
            [$(KeyBinding::load($keys, Box::new($action), $context, false, None, cx)?),*]
        };
    }
    let bindings = bindings![
        ("secondary-q", Quit, None),
        ("enter", Submit, chat.clone()),
        ("escape", CancelTurn, chat.clone()),
        ("secondary-enter", ApproveCall, approval.clone()),
        ("escape", RefuseCall, approval.clone()),
        ("backspace", Backspace, input.clone()),
        ("delete", Delete, input.clone()),
        ("left", Left, input.clone()),
        ("right", Right, input.clone()),
        ("shift-left", SelectLeft, input.clone()),
        ("shift-right", SelectRight, input.clone()),
        ("home", Home, input.clone()),
        ("end", End, input.clone()),
        ("secondary-a", SelectAll, input.clone()),
        ("secondary-v", Paste, input.clone()),
        ("secondary-c", Copy, input.clone()),
        ("secondary-x", Cut, input.clone()),
    ];
    cx.bind_keys(bindings);
    Ok(())
}

fn context(name: &'static str) -> Rc<KeyBindingContextPredicate> {
    Rc::new(KeyBindingContextPredicate::Identifier(name.into()))
}
