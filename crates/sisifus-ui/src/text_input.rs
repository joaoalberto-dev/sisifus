//! A single-line text field with selection, clipboard and input method support.
//!
//! Adapted from `crates/gpui/examples/input.rs` in GPUI 0.3.0
//! (<https://github.com/zed-industries/gpui>), Copyright Zed Industries, Inc., licensed
//! under the Apache License 2.0. Changes: colors and sizes come from the theme, long text
//! scrolls to keep the cursor visible, and painting never panics.

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, FocusHandle, Focusable, GlobalElementId, InteractiveElement,
    IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    ParentElement, Pixels, Point, Render, ShapedLine, SharedString, Style, Styled, TextAlign,
    TextRun, UTF16Selection, UnderlineStyle, Window, div, fill, point, px, relative, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    actions::{
        Backspace, Copy, Cut, Delete, End, Home, Left, Paste, Right, SelectAll, SelectLeft,
        SelectRight, TEXT_INPUT_CONTEXT,
    },
    theme::Theme,
};

pub(crate) struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    placeholder: SharedString,
    /// Byte offsets into `content`, always on character boundaries.
    selected_range: Range<usize>,
    selection_reversed: bool,
    /// The text an input method is still composing.
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    /// Where the text was painted. Starts left of the field when the text is scrolled.
    last_bounds: Option<Bounds<Pixels>>,
    is_selecting: bool,
}

impl TextInput {
    pub(crate) fn new(placeholder: impl Into<SharedString>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            is_selecting: false,
        }
    }

    pub(crate) fn text(&self) -> &str {
        &self.content
    }

    /// Empties the field and returns what it contained.
    pub(crate) fn take(&mut self, window: &Window, cx: &mut Context<Self>) -> String {
        let text = std::mem::take(&mut self.content).to_string();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.is_selecting = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
        text
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.selected_range.is_empty() {
            self.previous_boundary(self.cursor_offset())
        } else {
            self.selected_range.start
        };
        self.move_to(target, window, cx);
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        let target = if self.selected_range.is_empty() {
            self.next_boundary(self.cursor_offset())
        } else {
            self.selected_range.end
        };
        self.move_to(target, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx);
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.content.len(), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
        }
        self.replace_selection("", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
        }
        self.replace_selection("", window, cx);
    }

    fn replace_selection(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() && text.is_empty() {
            window.play_system_bell();
        } else {
            self.replace_text_in_range(None, text, window, cx);
        }
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let single_line = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            self.replace_text_in_range(None, &single_line, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        self.copy_selection(cx);
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if self.copy_selection(cx) {
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    /// Returns whether there was anything to copy.
    fn copy_selection(&self, cx: &mut Context<Self>) -> bool {
        if self.selected_range.is_empty() {
            return false;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(
            self.content[self.selected_range.clone()].to_string(),
        ));
        true
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        let target = self.index_for_mouse_position(event.position);
        if event.modifiers.shift {
            self.select_to(target, window, cx);
        } else {
            self.move_to(target, window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        // With an empty field, the last layout is the one of the placeholder.
        if self.content.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds, self.last_layout.as_ref()) else {
            return 0;
        };
        if position.y < bounds.top() {
            0
        } else if position.y > bounds.bottom() {
            self.content.len()
        } else {
            line.closest_index_for_x(position.x - bounds.left())
                .min(self.content.len())
        }
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf16_count = 0;
        self.content
            .char_indices()
            .find_map(|(index, character)| {
                let reached = utf16_count >= offset;
                utf16_count += character.len_utf16();
                reached.then_some(index)
            })
            .unwrap_or(self.content.len())
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.content
            .char_indices()
            .take_while(|(index, _)| *index < offset)
            .map(|(_, character)| character.len_utf16())
            .sum()
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        let start = self.offset_from_utf16(range.start);
        start..self.offset_from_utf16(range.end).max(start)
    }

    /// Moves by graphemes, so that an accented letter or an emoji counts as one step.
    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(index, _)| (index < offset).then_some(index))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(index, _)| (index > offset).then_some(index))
            .unwrap_or(self.content.len())
    }

    /// Replaces the given range, else the composed text, else the selection. Returns
    /// where the new text starts.
    fn splice(&mut self, range_utf16: Option<&Range<usize>>, new_text: &str) -> usize {
        let range = range_utf16
            .map(|range| self.range_from_utf16(range))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        self.content = format!(
            "{}{new_text}{}",
            &self.content[..range.start],
            &self.content[range.end..]
        )
        .into();
        self.selection_reversed = false;
        range.start
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let end = self.splice(range_utf16.as_ref(), new_text) + new_text.len();
        self.selected_range = end..end;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let start = self.splice(range_utf16.as_ref(), new_text);
        let end = start + new_text.len();
        self.marked_range = (!new_text.is_empty()).then_some(start..end);
        self.selected_range = match new_selected_range_utf16 {
            // Relative to the new text.
            Some(selected) => {
                let start_utf16 = self.offset_to_utf16(start);
                let length_utf16 = new_text.encode_utf16().count();
                self.range_from_utf16(
                    &(start_utf16 + selected.start.min(length_utf16)
                        ..start_utf16 + selected.end.min(length_utf16)),
                )
            }
            None => end..end,
        };
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.last_layout.as_ref()?;
        if layout.text != self.content {
            return None;
        }
        let range = self.range_from_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx)
            .into_iter()
            .collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.last_bounds?.localize(&point)?;
        let layout = self.last_layout.as_ref()?;
        if layout.text != self.content {
            return None;
        }
        Some(self.offset_to_utf16(layout.closest_index_for_x(local.x)))
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        div()
            .key_context(TEXT_INPUT_CONTEXT)
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .p(theme.gap_small)
            .bg(theme.surface)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .child(
                // Clips text that is longer than the field.
                div()
                    .w_full()
                    .overflow_hidden()
                    .child(TextElement { input: cx.entity() }),
            )
    }
}

/// Paints the text, the cursor and the selection of a [`TextInput`].
struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    line: ShapedLine,
    text_bounds: Bounds<Pixels>,
    /// The cursor, or the selection if there is one.
    highlight: PaintQuad,
    highlight_is_cursor: bool,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let theme = Theme::get(cx);
        let style = window.text_style();

        let (text, color) = if input.content.is_empty() {
            (input.placeholder.clone(), theme.text_muted)
        } else {
            (input.content.clone(), style.color)
        };
        let run = |len, underline| TextRun {
            len,
            font: style.font(),
            color,
            background_color: None,
            underline,
            strikethrough: None,
        };
        let runs = match &input.marked_range {
            Some(marked) => vec![
                run(marked.start, None),
                run(
                    marked.len(),
                    Some(UnderlineStyle {
                        color: Some(color),
                        thickness: theme.composition_underline,
                        wavy: false,
                    }),
                ),
                run(text.len() - marked.end, None),
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect(),
            None => vec![run(text.len(), None)],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(text, font_size, &runs, None);

        let cursor_x = line.x_for_index(input.cursor_offset());
        let overflow = (cursor_x + theme.cursor_width - bounds.size.width).max(px(0.));
        let text_bounds = Bounds::new(point(bounds.left() - overflow, bounds.top()), bounds.size);

        let selection = &input.selected_range;
        let highlight = if selection.is_empty() {
            fill(
                Bounds::new(
                    point(text_bounds.left() + cursor_x, bounds.top()),
                    size(theme.cursor_width, bounds.size.height),
                ),
                theme.cursor,
            )
        } else {
            fill(
                Bounds::from_corners(
                    point(
                        text_bounds.left() + line.x_for_index(selection.start),
                        bounds.top(),
                    ),
                    point(
                        text_bounds.left() + line.x_for_index(selection.end),
                        bounds.bottom(),
                    ),
                ),
                theme.selection,
            )
        };
        PrepaintState {
            line,
            text_bounds,
            highlight,
            highlight_is_cursor: selection.is_empty(),
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(state.text_bounds, self.input.clone()),
            cx,
        );

        if !state.highlight_is_cursor {
            window.paint_quad(state.highlight.clone());
        }
        if let Err(error) = state.line.paint(
            state.text_bounds.origin,
            window.line_height(),
            TextAlign::Left,
            None,
            window,
            cx,
        ) {
            tracing::warn!(%error, "could not paint the text field");
        }
        if state.highlight_is_cursor && focus_handle.is_focused(window) {
            window.paint_quad(state.highlight.clone());
        }

        let (line, bounds) = (state.line.clone(), state.text_bounds);
        self.input.update(cx, |input, _| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
        });
    }
}

#[cfg(test)]
mod tests {
    use gpui::{TestAppContext, VisualTestContext};

    use super::*;
    use crate::app;

    fn open<'a>(
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (Entity<TextInput>, &'a mut VisualTestContext) {
        cx.update(|cx| app::init(cx).unwrap());
        let (input, cx) = cx.add_window_view(|_, cx| TextInput::new("", cx));
        cx.update(|window, cx| {
            window.focus(&input.focus_handle(cx), cx);
            input.update(cx, |input, cx| {
                input.replace_text_in_range(None, text, window, cx);
            });
        });
        (input, cx)
    }

    fn text(input: &Entity<TextInput>, cx: &mut VisualTestContext) -> String {
        input.read_with(cx, |input, _| input.text().to_owned())
    }

    #[gpui::test]
    fn editing_respects_graphemes(cx: &mut TestAppContext) {
        // A family emoji made of three code points joined together, and an `e` followed by
        // a combining accent.
        let (input, cx) = open("a👨‍👩‍👧e\u{301}", cx);

        cx.simulate_keystrokes("backspace");
        assert_eq!(text(&input, cx), "a👨‍👩‍👧");
        cx.simulate_keystrokes("left backspace");
        assert_eq!(text(&input, cx), "👨‍👩‍👧");
        cx.simulate_keystrokes("delete");
        assert_eq!(text(&input, cx), "");
        cx.simulate_keystrokes("delete backspace left right");
        assert_eq!(text(&input, cx), "");
    }

    #[gpui::test]
    fn cut_and_paste_use_the_platform_modifier(cx: &mut TestAppContext) {
        let (input, cx) = open("one", cx);

        cx.simulate_keystrokes("secondary-a secondary-x");
        assert_eq!(text(&input, cx), "");
        cx.simulate_keystrokes("secondary-v secondary-v");
        assert_eq!(text(&input, cx), "oneone");
    }

    #[gpui::test]
    fn pasted_line_breaks_become_spaces(cx: &mut TestAppContext) {
        let (input, cx) = open("", cx);

        cx.write_to_clipboard(ClipboardItem::new_string("a\r\nb\nc".into()));
        cx.simulate_keystrokes("secondary-v");
        assert_eq!(text(&input, cx), "a b c");
    }

    #[gpui::test]
    fn input_methods_see_utf16_offsets(cx: &mut TestAppContext) {
        let (input, cx) = open("e🙂漢", cx);

        cx.update(|window, cx| {
            input.update(cx, |input, cx| {
                assert_eq!(input.text_length_utf16(window, cx), Some(4));
                input.set_selected_text_range(1..3, window, cx);
                assert_eq!(input.selected_range, 1..5);
                // Composing replaces the selection, and committing replaces the composition.
                input.replace_and_mark_text_in_range(None, "か", None, window, cx);
                assert_eq!(input.marked_text_range(window, cx), Some(1..2));
                input.replace_text_in_range(None, "蚊", window, cx);
                assert_eq!(input.text(), "e蚊漢");
                assert_eq!(input.marked_text_range(window, cx), None);
            });
        });
    }
}
