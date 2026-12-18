//! 基于 GPUI `examples/input.rs` 的文本输入，支持输入法组合文本。

mod history;
mod multiline;

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, Element, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, GlobalElementId, Hsla, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad, Pixels, Point, ScrollEvent,
    ShapedLine, SharedString, Style, Subscription, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, fill, point, prelude::*, px, relative,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::design::{ACCENT, BG, LINE, MUTED, TEXT, theme_color};

use crate::actions::{
    Backspace, Copy, Cut, Delete, End, Home, InsertNewline, Left, MoveTextDown, MoveTextUp, Paste,
    RedoScript, Right, SelectAll, SelectLeft, SelectRight, SelectTextDown, SelectTextUp,
    UndoScript,
};

struct EditSnapshot {
    content: SharedString,
    selection: Range<usize>,
    reversed: bool,
}

pub struct TextField {
    focus_handle: FocusHandle,
    element_id: SharedString,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_x: Pixels,
    is_selecting: bool,
    multiline: Option<multiline::Viewport>,
    composition: Option<EditSnapshot>,
    history: Option<history::History>,
    blur_subscription: Option<Subscription>,
}

impl TextField {
    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>) -> Self {
        Self {
            focus_handle: cx.focus_handle().tab_index(0).tab_stop(true),
            element_id: "text-field".into(),
            content: SharedString::default(),
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: px(0.),
            is_selecting: false,
            multiline: None,
            composition: None,
            history: None,
            blur_subscription: None,
        }
    }

    pub fn multiline(cx: &mut Context<Self>, placeholder: impl Into<SharedString>) -> Self {
        let mut field = Self::new(cx, placeholder);
        field.element_id = "speech-script-area".into();
        field.multiline = Some(multiline::Viewport::default());
        field.history = Some(history::History::default());
        field
    }

    pub fn with_element_id(mut self, id: impl Into<SharedString>) -> Self {
        self.element_id = id.into();
        self
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        let placeholder = placeholder.into();
        if self.placeholder != placeholder {
            self.placeholder = placeholder;
            cx.notify();
        }
    }

    pub fn text(&self) -> &str {
        &self.content
    }

    pub fn set_text(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        let text = self.normalize(&text.into());
        self.content = text.into();
        self.selected_range = self.content.len()..self.content.len();
        self.selection_reversed = false;
        self.marked_range = None;
        self.composition = None;
        if let Some(history) = &mut self.history {
            *history = history::History::default();
        }
        if let Some(viewport) = &mut self.multiline {
            *viewport = multiline::Viewport::default();
        }
        cx.notify();
    }

    pub fn cancel_composition(&mut self, cx: &mut Context<Self>) {
        if let Some(composition) = self.composition.take() {
            self.content = composition.content;
            self.selected_range = composition.selection;
            self.selection_reversed = composition.reversed;
            self.marked_range = None;
            self.reveal_caret();
            cx.notify();
        }
    }

    fn normalize(&self, text: &str) -> String {
        if self.multiline.is_some() {
            text.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            text.replace(['\n', '\r'], "")
        }
    }

    fn text_runs(&self, text: &str, font: &gpui::Font, color: Hsla) -> Vec<TextRun> {
        let run = TextRun {
            len: text.len(),
            font: font.clone(),
            color: color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        if let Some(marked_range) = self.marked_range.as_ref() {
            vec![
                TextRun {
                    len: marked_range.start,
                    ..run.clone()
                },
                TextRun {
                    len: marked_range.end - marked_range.start,
                    underline: Some(UnderlineStyle {
                        color: Some(run.color),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    ..run.clone()
                },
                TextRun {
                    len: text.len() - marked_range.end,
                    ..run
                },
            ]
            .into_iter()
            .filter(|run| run.len > 0)
            .collect()
        } else {
            vec![run]
        }
    }

    fn reveal_caret(&mut self) {
        if let Some(viewport) = &mut self.multiline {
            viewport.reveal_caret();
        }
    }

    fn snapshot(&self) -> EditSnapshot {
        EditSnapshot {
            content: self.content.clone(),
            selection: self.selected_range.clone(),
            reversed: self.selection_reversed,
        }
    }

    fn record_edit(&mut self, before: Option<EditSnapshot>) {
        if let (Some(history), Some(before)) = (&mut self.history, before) {
            history.record(
                before,
                &self.content,
                self.selected_range.clone(),
                self.selection_reversed,
            );
        }
    }

    fn undo(&mut self, _: &UndoScript, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_history(true, cx);
    }

    fn redo(&mut self, _: &RedoScript, _: &mut Window, cx: &mut Context<Self>) {
        self.apply_history(false, cx);
    }

    fn apply_history(&mut self, undo: bool, cx: &mut Context<Self>) {
        if !self.has_marked_text()
            && let Some((content, selection, reversed)) = self
                .history
                .as_mut()
                .and_then(|history| history.apply(&self.content, undo))
        {
            self.content = content;
            self.selected_range = selection;
            self.selection_reversed = reversed;
            self.reveal_caret();
            cx.notify();
        }
    }

    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_marked_text() {
            self.replace_text_in_range(None, "\n", window, cx);
        }
    }

    fn vertical(&mut self, step: f32, extend: bool, cx: &mut Context<Self>) {
        let Some((offset, column)) = self
            .multiline
            .as_ref()
            .and_then(|viewport| viewport.step_vertical(self.cursor_offset(), step, &self.content))
        else {
            return;
        };
        if extend {
            self.select_to(offset, cx);
        } else {
            self.move_to(offset, cx);
        }
        if let Some(viewport) = &mut self.multiline {
            viewport.preferred_x = Some(column);
        }
    }

    fn up(&mut self, _: &MoveTextUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1., false, cx);
    }

    fn down(&mut self, _: &MoveTextDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1., false, cx);
    }

    fn select_up(&mut self, _: &SelectTextUp, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(-1., true, cx);
    }

    fn select_down(&mut self, _: &SelectTextDown, _: &mut Window, cx: &mut Context<Self>) {
        self.vertical(1., true, cx);
    }

    fn scroll(&mut self, event: &ScrollEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let (Some(bounds), Some(viewport)) = (self.last_bounds, &mut self.multiline)
            && viewport.scroll(event, bounds)
        {
            cx.stop_propagation();
            cx.notify();
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), cx);
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), cx);
    }

    pub fn select_entire_text(&mut self, cx: &mut Context<Self>) {
        self.move_to(0, cx);
        self.select_to(self.content.len(), cx);
    }

    pub fn has_marked_text(&self) -> bool {
        self.marked_range.is_some()
    }

    fn select_all(&mut self, _: &SelectAll, _: &mut Window, cx: &mut Context<Self>) {
        self.select_entire_text(cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Self>) {
        let start = self
            .multiline
            .as_ref()
            .and_then(|_| {
                self.content[..self.cursor_offset()]
                    .rfind('\n')
                    .map(|offset| offset + 1)
            })
            .unwrap_or(0);
        self.move_to(start, cx);
    }

    fn end(&mut self, _: &End, _: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let end = self
            .multiline
            .as_ref()
            .and_then(|_| {
                self.content[cursor..]
                    .find('\n')
                    .map(|offset| offset + cursor)
            })
            .unwrap_or(self.content.len());
        self.move_to(end, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.previous_boundary(self.cursor_offset()), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.select_to(self.next_boundary(self.selected_range.end), cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            self.replace_text_in_range(None, &text, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.multiline.is_some() {
            window.focus(&self.focus_handle, cx);
        }
        self.is_selecting = true;
        if event.click_count >= 3 {
            self.selected_range = 0..self.content.len();
            self.selection_reversed = false;
            cx.notify();
        } else if event.click_count == 2 {
            let index = self.index_for_mouse_position(event.position);
            self.select_word_at(index, cx);
        } else if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn select_word_at(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            return;
        }
        let is_word_char = |c: char| c.is_alphanumeric() || c == '_' || c == '-';
        let clamped = index.min(self.content.len());
        let mut start = clamped;
        while start > 0 {
            let prev = self.previous_boundary(start);
            if let Some(c) = self.content[prev..start].chars().next()
                && is_word_char(c)
            {
                start = prev;
            } else {
                break;
            }
        }
        let mut end = clamped;
        while end < self.content.len() {
            let next = self.next_boundary(end);
            if let Some(c) = self.content[end..next].chars().next()
                && is_word_char(c)
            {
                end = next;
            } else {
                break;
            }
        }
        if start == end && clamped < self.content.len() {
            end = self.next_boundary(clamped);
        }
        self.selected_range = start..end;
        self.selection_reversed = false;
        cx.notify();
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), cx);
        }
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.reveal_caret();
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
        if self.content.is_empty() {
            return 0;
        }
        if let (Some(viewport), Some(bounds)) = (&self.multiline, self.last_bounds) {
            return viewport
                .index_at(position, bounds, &self.content)
                .unwrap_or(self.cursor_offset())
                .min(self.content.len());
        }
        let (Some(bounds), Some(line)) = (self.last_bounds.as_ref(), self.last_layout.as_ref())
        else {
            return 0;
        };
        if position.y < bounds.top() {
            return 0;
        }
        if position.y > bounds.bottom() {
            return self.content.len();
        }
        line.closest_index_for_x(position.x - bounds.left() + self.scroll_x)
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset;
        } else {
            self.selected_range.end = offset;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.reveal_caret();
        cx.notify();
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        utf8_offset_from_utf16(&self.content, offset)
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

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
}

fn utf8_offset_from_utf16(text: &str, offset: usize) -> usize {
    let mut utf8_offset = 0;
    let mut utf16_offset = 0;
    for ch in text.chars() {
        if utf16_offset >= offset {
            break;
        }
        utf16_offset += ch.len_utf16();
        utf8_offset += ch.len_utf8();
    }
    utf8_offset
}

/// macOS 的 marked-selection 范围相对于 new_text；返回文档中的 UTF-8 选区。
fn marked_selection(
    replacement_start: usize,
    new_text: &str,
    selection_utf16: Range<usize>,
) -> Range<usize> {
    let start = replacement_start + utf8_offset_from_utf16(new_text, selection_utf16.start);
    let end = replacement_start + utf8_offset_from_utf16(new_text, selection_utf16.end);
    start..end
}

impl EntityInputHandler for TextField {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let before = self.composition.take();
        if self.marked_range.take().is_some() {
            self.record_edit(before);
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self
            .composition
            .take()
            .or_else(|| self.history.as_ref().map(|_| self.snapshot()));
        let new_text = self.normalize(new_text);
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content =
            (self.content[0..range.start].to_owned() + &new_text + &self.content[range.end..])
                .into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.marked_range = None;
        self.selection_reversed = false;
        self.record_edit(before);
        self.reveal_caret();
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_text = self.normalize(new_text);
        if self.multiline.is_some() {
            if new_text.is_empty() && self.composition.is_some() {
                self.cancel_composition(cx);
                return;
            }
            if self.composition.is_none() && !new_text.is_empty() {
                self.composition = Some(self.snapshot());
            }
        }
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.content =
            (self.content[0..range.start].to_owned() + &new_text + &self.content[range.end..])
                .into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        self.selected_range = new_selected_range_utf16
            .map(|selection| marked_selection(range.start, &new_text, selection))
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        self.reveal_caret();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        if let Some(viewport) = &self.multiline {
            return viewport.ime_bounds(range, bounds);
        }
        let last_layout = self.last_layout.as_ref()?;
        Some(Bounds::from_corners(
            point(
                (bounds.left() + last_layout.x_for_index(range.start) - self.scroll_x)
                    .clamp(bounds.left(), bounds.right()),
                bounds.top(),
            ),
            point(
                (bounds.left() + last_layout.x_for_index(range.end) - self.scroll_x)
                    .clamp(bounds.left(), bounds.right()),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let bounds = self.last_bounds?;
        let line_point = bounds.localize(&point)?;
        if let Some(viewport) = &self.multiline {
            return viewport
                .index_at(point, bounds, &self.content)
                .map(|index| self.offset_to_utf16(index));
        }
        let last_layout = self.last_layout.as_ref()?;
        if last_layout.text != self.content {
            return Some(0);
        }
        let utf8_index = last_layout.index_for_x(line_point.x + self.scroll_x)?;
        Some(self.offset_to_utf16(utf8_index))
    }
}

struct TextElement {
    input: Entity<TextField>,
}

struct PrepaintState {
    line: Option<ShapedLine>,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    scroll_x: Pixels,
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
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
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let content = input.content.clone();
        let selected_range = input.selected_range.clone();
        let cursor = input.cursor_offset();
        let style = window.text_style();
        let (display_text, text_color) = if content.is_empty() {
            (
                input.placeholder.clone(),
                Hsla::from(crate::design::theme_color(crate::design::FAINT)),
            )
        } else {
            (content, style.color)
        };
        let runs = input.text_runs(&display_text, &style.font(), text_color);
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line = window
            .text_system()
            .shape_line(display_text, font_size, &runs, None);
        let cursor_pos = line.x_for_index(cursor);
        let max_x = (bounds.size.width - px(2.)).max(px(0.));
        let scroll_x = if input.content.is_empty() || !input.focus_handle.is_focused(window) {
            px(0.)
        } else {
            input
                .scroll_x
                .clamp((cursor_pos - max_x).max(px(0.)), cursor_pos)
                .min((line.width - max_x).max(px(0.)))
        };
        let origin_x = bounds.left() - scroll_x;
        let (selection, cursor) = if selected_range.is_empty() {
            (
                None,
                Some(fill(
                    Bounds::new(
                        point(origin_x + cursor_pos, bounds.top()),
                        gpui::size(px(1.5), bounds.bottom() - bounds.top()),
                    ),
                    crate::design::theme_color(crate::design::ACCENT),
                )),
            )
        } else {
            (
                Some(fill(
                    Bounds::from_corners(
                        point(
                            origin_x + line.x_for_index(selected_range.start),
                            bounds.top(),
                        ),
                        point(
                            origin_x + line.x_for_index(selected_range.end),
                            bounds.bottom(),
                        ),
                    ),
                    Hsla::from(crate::design::theme_color(crate::design::ACCENT)).opacity(0.20),
                )),
                None,
            )
        };
        PrepaintState {
            line: Some(line),
            cursor,
            selection,
            scroll_x,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(selection) = prepaint.selection.take() {
            window.paint_quad(selection);
        }
        let line = prepaint.line.take().unwrap();
        line.paint(
            point(bounds.left() - prepaint.scroll_x, bounds.top()),
            window.line_height(),
            TextAlign::default(),
            None,
            window,
            cx,
        )
        .ok();
        if focus_handle.is_focused(window)
            && let Some(cursor) = prepaint.cursor.take()
        {
            window.paint_quad(cursor);
        }
        self.input.update(cx, |input, _cx| {
            input.last_layout = Some(line);
            input.last_bounds = Some(bounds);
            input.scroll_x = prepaint.scroll_x;
        });
    }
}

impl gpui::Render for TextField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl gpui::IntoElement {
        let multiline = self.multiline.is_some();
        if multiline && self.blur_subscription.is_none() {
            self.blur_subscription = Some(cx.on_blur(&self.focus_handle, window, |this, _, cx| {
                this.cancel_composition(cx)
            }));
        }
        gpui::div()
            .id(self.element_id.clone())
            .w_full()
            .min_w(px(0.))
            .key_context(if multiline {
                "TextInput ScriptInput"
            } else {
                "TextInput"
            })
            .track_focus(&self.focus_handle)
            .tab_index(0)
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
            .line_height(px(22.))
            .text_size(px(14.))
            .when(multiline, |field| {
                field
                    .px_4()
                    .py_3()
                    .rounded_md()
                    .border_1()
                    .border_color(theme_color(LINE))
                    .bg(theme_color(BG))
                    .text_color(theme_color(TEXT))
                    .hover(|style| style.border_color(theme_color(MUTED)))
                    .focus(|style| style.border_color(theme_color(ACCENT)))
                    .on_action(cx.listener(Self::insert_newline))
                    .on_action(cx.listener(Self::undo))
                    .on_action(cx.listener(Self::redo))
                    .on_action(cx.listener(Self::up))
                    .on_action(cx.listener(Self::down))
                    .on_action(cx.listener(Self::select_up))
                    .on_action(cx.listener(Self::select_down))
                    .on_scroll(cx.listener(Self::scroll))
                    .child(multiline::element(cx.entity()))
            })
            .when(!multiline, |field| {
                field.child(
                    gpui::div()
                        .h(px(28.))
                        .w_full()
                        .flex()
                        .items_center()
                        .overflow_hidden()
                        .child(TextElement { input: cx.entity() }),
                )
            })
    }
}

impl Focusable for TextField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marked_selection_is_relative_to_inserted_text() {
        let selection = marked_selection(3, "中", 1..1);
        assert_eq!(selection, 6..6);
        assert!("abc中".is_char_boundary(selection.start));
    }

    #[test]
    fn marked_selection_handles_surrogate_pairs() {
        let selection = marked_selection(2, "a🙂中", 4..4);
        assert_eq!(selection, 10..10);
        assert_eq!(utf8_offset_from_utf16("🙂", 1), 4);
    }
}
