//! 多行文本的软换行、命中测试与滚动视口。

use std::rc::Rc;

use gpui::{ContentMask, Font, ScrollWheelEvent, TextAlign, WrappedLine, canvas, size};

use super::*;
use crate::design::{ACCENT, FAINT, theme_color};

pub(super) const HEIGHT: f32 = 132.;
const GUTTER: f32 = 7.;

#[derive(Default)]
pub(super) struct Viewport {
    layout: Option<Rc<Layout>>,
    offset: Pixels,
    follow_caret: bool,
    pub(super) preferred_x: Option<Pixels>,
}

impl Viewport {
    pub(super) fn reveal_caret(&mut self) {
        self.follow_caret = true;
        self.preferred_x = None;
    }

    pub(super) fn scroll(&mut self, event: &ScrollWheelEvent, bounds: Bounds<Pixels>) -> bool {
        let Some(layout) = &self.layout else {
            return false;
        };
        let old = self.offset;
        let delta = event.delta.pixel_delta(layout.line_height).y;
        self.offset = (self.offset - delta).clamp(px(0.), layout.max_offset(bounds));
        self.follow_caret = false;
        self.offset != old
    }

    pub(super) fn index_at(
        &self,
        at: Point<Pixels>,
        bounds: Bounds<Pixels>,
        text: &SharedString,
    ) -> Option<usize> {
        let layout = self
            .layout
            .as_ref()
            .filter(|layout| &layout.document == text)?;
        Some(layout.index_at(at - bounds.origin + point(px(0.), self.offset)))
    }

    pub(super) fn step_vertical(
        &self,
        cursor: usize,
        step: f32,
        text: &SharedString,
    ) -> Option<(usize, Pixels)> {
        let layout = self
            .layout
            .as_ref()
            .filter(|layout| &layout.document == text)?;
        let mut at = layout.position(cursor);
        at.x = self.preferred_x.unwrap_or(at.x);
        at.y += layout.line_height * (step + 0.5);
        Some((layout.index_at(at), at.x))
    }

    pub(super) fn ime_bounds(
        &self,
        range: Range<usize>,
        bounds: Bounds<Pixels>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let start = layout.position(range.start);
        let end = layout.position(range.end);
        let x = bounds.left() + start.x;
        let y = (bounds.top() + start.y - self.offset).clamp(
            bounds.top(),
            (bounds.bottom() - layout.line_height).max(bounds.top()),
        );
        let width = if start.y == end.y {
            (end.x - start.x).abs()
        } else {
            px(1.)
        };
        Some(Bounds::new(
            point(x, y),
            size(width.max(px(1.)), layout.line_height),
        ))
    }
}

struct Paragraph {
    start: usize,
    top: Pixels,
    line: WrappedLine,
}

struct Layout {
    document: SharedString,
    marked: Option<Range<usize>>,
    font: Font,
    font_size: Pixels,
    color: Hsla,
    width: Pixels,
    line_height: Pixels,
    paragraphs: Vec<Paragraph>,
    height: Pixels,
}

impl Layout {
    fn prepare(input: &TextField, bounds: Bounds<Pixels>, window: &Window) -> Rc<Self> {
        let style = window.text_style();
        let font = style.font();
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.line_height();
        let width = (bounds.size.width - px(GUTTER)).max(px(1.));
        let color = if input.content.is_empty() {
            theme_color(FAINT).into()
        } else {
            style.color
        };
        if let Some(layout) = input
            .multiline
            .as_ref()
            .and_then(|viewport| viewport.layout.as_ref())
            && layout.document == input.content
            && layout.marked == input.marked_range
            && layout.font == font
            && layout.font_size == font_size
            && layout.line_height == line_height
            && layout.width == width
            && layout.color == color
        {
            return layout.clone();
        }
        let text = if input.content.is_empty() {
            input.placeholder.clone()
        } else {
            input.content.clone()
        };
        let runs = input.text_runs(&text, &font, color);
        let shaped = window
            .text_system()
            .shape_text(text, font_size, &runs, Some(width), None)
            .unwrap_or_default();
        let mut height = px(0.);
        let mut start = 0;
        let paragraphs = shaped
            .into_iter()
            .map(|line| {
                let top = height;
                height += line.size(line_height).height;
                let paragraph = Paragraph { start, top, line };
                start += paragraph.line.text.len() + 1;
                paragraph
            })
            .collect();
        Rc::new(Self {
            document: input.content.clone(),
            marked: input.marked_range.clone(),
            font,
            font_size,
            color,
            width,
            line_height,
            paragraphs,
            height,
        })
    }

    fn max_offset(&self, bounds: Bounds<Pixels>) -> Pixels {
        (self.height - bounds.size.height).max(px(0.))
    }

    fn position(&self, index: usize) -> Point<Pixels> {
        let index = index.min(self.document.len());
        let paragraph = self.paragraphs.partition_point(|p| p.start <= index);
        let Some(paragraph) = paragraph
            .checked_sub(1)
            .and_then(|i| self.paragraphs.get(i))
        else {
            return point(px(0.), px(0.));
        };
        paragraph
            .line
            .position_for_index(index - paragraph.start, self.line_height)
            .unwrap_or_default()
            + point(px(0.), paragraph.top)
    }

    fn index_at(&self, at: Point<Pixels>) -> usize {
        if at.y < px(0.) {
            return 0;
        }
        if at.y >= self.height {
            return self.document.len();
        }
        let index = self
            .paragraphs
            .partition_point(|p| p.top <= at.y)
            .saturating_sub(1);
        let Some(p) = self.paragraphs.get(index) else {
            return 0;
        };
        (p.start + self.row_index(p, at.x, at.y - p.top)).min(self.document.len())
    }

    fn row_index(&self, p: &Paragraph, x: Pixels, local_y: Pixels) -> usize {
        p.line
            .closest_index_for_position(point(x, local_y), self.line_height)
            .unwrap_or_else(|nearest| nearest)
    }

    fn selection(
        &self,
        p: &Paragraph,
        selected: &Range<usize>,
        origin: Point<Pixels>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
    ) {
        if selected.is_empty() {
            return;
        }
        let end = p.start + p.line.text.len();
        if selected.end <= p.start || selected.start > end {
            return;
        }
        for row in 0..=p.line.wrap_boundaries().len() {
            let y = self.line_height * row as f32;
            let top = origin.y + y;
            if top + self.line_height <= bounds.top() || top >= bounds.bottom() {
                continue;
            }
            let start = self.row_index(p, px(-1.), y + self.line_height * 0.5);
            let end_of_row = self.row_index(p, self.width + px(1.), y + self.line_height * 0.5);
            let left = selected.start.saturating_sub(p.start).max(start);
            let right = selected.end.saturating_sub(p.start).min(end_of_row);
            let newline = row == p.line.wrap_boundaries().len()
                && selected.start <= end
                && selected.end > end;
            if left < right || newline {
                let x = |index| {
                    if index == start {
                        px(0.)
                    } else {
                        p.line
                            .position_for_index(index, self.line_height)
                            .unwrap_or_default()
                            .x
                    }
                };
                let a = x(left);
                let b = x(right) + if newline { px(5.) } else { px(0.) };
                window.paint_quad(fill(
                    Bounds::new(
                        point(origin.x + a.min(b), top),
                        size((b - a).abs(), self.line_height),
                    ),
                    Hsla::from(theme_color(ACCENT)).opacity(0.24),
                ));
            }
        }
    }

    fn paint(
        &self,
        selected_range: Range<usize>,
        caret: Option<usize>,
        offset: Pixels,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let first = self
            .paragraphs
            .partition_point(|p| p.top + p.line.size(self.line_height).height <= offset);
        for p in &self.paragraphs[first..] {
            let origin = bounds.origin + point(px(0.), p.top - offset);
            if origin.y >= bounds.bottom() {
                break;
            }
            self.selection(p, &selected_range, origin, bounds, window);
            let _ = p
                .line
                .paint(origin, self.line_height, TextAlign::Left, None, window, cx);
        }
        if let Some(caret) = caret {
            let start = bounds.origin + self.position(caret) - point(px(0.), offset);
            window.paint_quad(fill(
                Bounds::new(start, size(px(1.5), self.line_height)),
                theme_color(ACCENT),
            ));
        }
        if self.height > bounds.size.height {
            let thumb = (bounds.size.height * (bounds.size.height / self.height)).max(px(18.));
            let travel = bounds.size.height - thumb;
            let top = bounds.top() + travel * (offset / self.max_offset(bounds));
            window.paint_quad(fill(
                Bounds::new(point(bounds.right() - px(3.), top), size(px(2.), thumb)),
                Hsla::from(theme_color(FAINT)).opacity(0.55),
            ));
        }
    }
}

pub(super) fn element(editor: Entity<TextField>) -> impl IntoElement {
    let input = editor.clone();
    canvas(
        move |bounds, window, cx| {
            let input = input.read(cx);
            let viewport = input.multiline.as_ref().unwrap();
            let layout = Layout::prepare(input, bounds, window);
            let mut offset = viewport.offset;
            if viewport.follow_caret {
                let caret_y = layout.position(input.cursor_offset()).y;
                offset = offset.clamp(
                    (caret_y - (bounds.size.height - layout.line_height).max(px(0.))).max(px(0.)),
                    caret_y,
                );
            }
            (offset.clamp(px(0.), layout.max_offset(bounds)), layout)
        },
        move |bounds, (offset, layout), window, cx| {
            let input = editor.read(cx);
            let selected = input.selected_range.clone();
            let caret = (input.focus_handle.is_focused(window) && selected.is_empty())
                .then(|| input.cursor_offset());
            let focus = input.focus_handle.clone();
            window.handle_input(&focus, ElementInputHandler::new(bounds, editor.clone()), cx);
            window.with_content_mask(Some(ContentMask { bounds }), |window| {
                layout.paint(selected, caret, offset, bounds, window, cx);
            });
            editor.update(cx, |input, _| {
                input.last_bounds = Some(bounds);
                let viewport = input.multiline.as_mut().unwrap();
                viewport.layout = Some(layout);
                viewport.offset = offset;
                viewport.follow_caret = false;
            });
        },
    )
    .w_full()
    .h(px(HEIGHT))
}
