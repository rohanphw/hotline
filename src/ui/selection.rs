//! A drag selects part of one message. GPUI text layouts and entity ranges
//! both use UTF-8 bytes, including the newlines between paragraphs.

use std::ops::Range;

use gpui::{
    AnyElement, CursorStyle, DispatchPhase, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, SharedString, TextLayout, WeakEntity, canvas, div, prelude::*,
};
use unicode_segmentation::UnicodeSegmentation;

use super::Hotline;

pub(super) struct Selection {
    pub(super) id: i64,
    chat_id: i64,
    text: SharedString,
    anchor: usize,
    head: usize,
    dragging: bool,
}

impl Selection {
    fn range(&self) -> Option<Range<usize>> {
        let range = self.anchor.min(self.head)..self.anchor.max(self.head);
        (!range.is_empty()).then_some(range)
    }
}

impl Hotline {
    pub(super) fn selected_range(&self, id: i64) -> Option<Range<usize>> {
        let selection = self.selection.as_ref().filter(|s| s.id == id)?;
        let message = self.store.find_message(id)?;
        if message.chat_id != selection.chat_id
            || self.store.chats.get(&message.chat_id)?.protected
            || !self.message_props(message).copy
            || message.copy_text() != selection.text
        {
            return None;
        }
        selection.range()
    }
}

fn boundary(text: &str, index: usize) -> usize {
    text.grapheme_indices(true)
        .map(|(i, _)| i)
        .chain([text.len()])
        .take_while(|&i| i <= index)
        .last()
        .unwrap_or(0)
}

fn caret(layout: &TextLayout, text: &str, position: Point<Pixels>) -> usize {
    let index = match layout.index_for_position(position) {
        Ok(i) => i,
        // Outside the glyphs GPUI returns the closest edge of the wrapped row.
        Err(i) => return boundary(text, i),
    };
    let start = boundary(text, index);
    let Some(glyph) = text[start..].graphemes(true).next() else { return start };
    let end = start + glyph.len();
    if let (Some(a), Some(b)) = (layout.position_for_index(start), layout.position_for_index(end))
        && a.y == b.y && position.x > (a.x + b.x) / 2.
    {
        return end;
    }
    start
}

pub(super) fn selectable(
    view: WeakEntity<Hotline>,
    id: i64,
    text: SharedString,
    layout: TextLayout,
    child: AnyElement,
    active: bool,
) -> AnyElement {
    let down_layout = layout.clone();
    let down_view = view.clone();
    let block = div()
        .relative()
        .cursor(CursorStyle::IBeam)
        .child(child)
        .on_mouse_down(MouseButton::Left, move |event, _, cx| {
            let anchor = caret(&down_layout, &text, event.position);
            down_view.update(cx, |this, cx| {
                let Some(open) = &this.store.open else { return };
                this.selection = Some(Selection {
                    id, chat_id: open.chat_id, text: text.clone(), anchor, head: anchor, dragging: true,
                });
                cx.notify();
            }).ok();
        });
    if !active {
        return block.into_any_element();
    }

    // Listen across the window so a drag can end beyond the text bounds.
    block.child(canvas(|_, _, _| (), move |_, _, window, _| {
        let right_view = view.clone();
        let right_layout = layout.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Right {
                return;
            }
            right_view.update(cx, |this, cx| {
                let hit = right_layout.index_for_position(event.position);
                if !this.selected_range(id).is_some_and(|range| hit.is_ok_and(|i| range.contains(&i))) {
                    this.selection = None;
                    cx.notify();
                }
            }).ok();
        });
        let move_view = view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture || event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            move_view.update(cx, |this, cx| {
                let Some(s) = this.selection.as_mut().filter(|s| s.id == id && s.dragging) else { return };
                let head = caret(&layout, &s.text, event.position);
                if s.head != head {
                    s.head = head;
                    window.focus(&this.focus, cx);
                    cx.notify();
                }
            }).ok();
        });
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                view.update(cx, |this, cx| {
                    if let Some(s) = this.selection.as_mut().filter(|s| s.id == id && s.dragging) {
                        s.dragging = false;
                        if s.range().is_none() {
                            this.selection = None;
                        }
                        cx.notify();
                    }
                }).ok();
            }
        });
    }).absolute().size_full()).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backward_drag_across_lines_keeps_whole_graphemes() {
        let text = "a👩‍💻\ne\u{301}!";
        let mut s = Selection {
            id: 1, chat_id: 2, text: text.into(), anchor: text.len() - 1,
            head: boundary(text, "a👩".len()), dragging: true,
        };
        assert_eq!(&text[s.range().unwrap()], "👩‍💻\ne\u{301}");
        assert_eq!(boundary(text, text.len() - 3), text.find('e').unwrap());
        s.head = s.anchor;
        assert!(s.range().is_none());
    }
}
