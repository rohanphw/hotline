//! Use GPUI tab stops for controls. The virtual chat list has one stop and
//! keeps its selection by id so a live reorder cannot change what Enter opens.
use super::*;

// ⌘↑ / ⌘↓ reply to the previous / next message (see `Hotline::step_reply`).
actions!(hotline, [ReplyPrevious, ReplyNext]);

pub(super) struct Navigation {
    pub call: FocusHandle,
    pub dialog: FocusHandle,
    call_return: Option<FocusHandle>,
    dialog_return: Option<FocusHandle>,
    pub list: FocusHandle,
    pub cursor: Option<i64>,
    pub popup: FocusHandle,
    pub viewer_return: Option<FocusHandle>,
    pub popup_return: Option<FocusHandle>,
    pub settings_return: Option<FocusHandle>,
    pub create_return: Option<FocusHandle>,
    /// The message row a trackpad scroll was last over, and the part of it
    /// on screen: a swipe to the left there replies to it.
    pub reply_row: Option<(i64, gpui::Bounds<Pixels>)>,
    /// The row a swipe just replied to, nudged once to show it.
    pub reply_nudge: Option<(i64, u64)>,
    reply_nudge_seq: u64,
}

/// What ⌘↑ / ⌘↓ do to the reply being written.
#[derive(Debug, PartialEq)]
enum ReplyStep {
    To(i64),
    Clear,
    Stay,
}

/// One stop for reply navigation: a message, or an album as a whole, and
/// the message that is replied to for it.
struct ReplyStop {
    target: i64,
    members: Vec<i64>,
}

/// ⌘↑ starts at the newest message and walks older; ⌘↓ walks newer and,
/// past the newest, drops the reply. A reply to something no longer loaded
/// is left alone by ⌘↓, never silently replaced or lost.
fn reply_step(stops: &[ReplyStop], current: Option<i64>, older: bool) -> ReplyStep {
    let at = current.and_then(|id| stops.iter().position(|s| s.members.contains(&id)));
    match (at, older) {
        (Some(0), true) => ReplyStep::Stay,
        (Some(ix), true) => ReplyStep::To(stops[ix - 1].target),
        (None, true) => stops.last().map_or(ReplyStep::Stay, |s| ReplyStep::To(s.target)),
        (Some(ix), false) => stops.get(ix + 1).map_or(ReplyStep::Clear, |s| ReplyStep::To(s.target)),
        (None, false) => ReplyStep::Stay,
    }
}

impl Navigation {
    pub fn new(cx: &mut App) -> Self {
        Self {
            call: cx.focus_handle(),
            dialog: cx.focus_handle(),
            call_return: None,
            dialog_return: None,
            list: cx.focus_handle().tab_stop(true),
            cursor: None,
            popup: cx.focus_handle(),
            viewer_return: None,
            popup_return: None,
            settings_return: None,
            create_return: None,
            reply_row: None,
            reply_nudge: None,
            reply_nudge_seq: 0,
        }
    }
}

fn row(ids: &[i64], cursor: Option<i64>, step: isize) -> Option<usize> {
    if ids.is_empty() {
        return None;
    }
    Some(match cursor.and_then(|id| ids.iter().position(|v| *v == id)) {
        Some(ix) => ix.saturating_add_signed(step).min(ids.len() - 1),
        None if step < 0 => ids.len() - 1,
        None => 0,
    })
}

impl Hotline {
    pub(super) fn sync_modal_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let call = self.call_in_front();
        let dialog = self.attachments.is_some() || self.secret.sheet.is_some() || self.convo_overlay_open() || self.topics_overlay_open() || self.polls_open() || self.sharing_open() || self.schedule_open() || self.chat_alerts_open() || self.payments_open() || self.call_history_open() || self.colour_picker_open();
        let keys = &mut self.keyboard;
        for (visible, handle, saved) in [
            (call, &keys.call, &mut keys.call_return),
            (dialog, &keys.dialog, &mut keys.dialog_return),
        ] {
            if visible {
                if saved.is_none() {
                    *saved = Some(window.focused(cx).unwrap_or_else(|| self.focus.clone()));
                    // A forward or topic editor can already have focused its field.
                    if call || saved.as_ref().is_some_and(|h| h.is_rendered(window)) {
                        window.focus(handle, cx);
                    }
                }
                break;
            }
            if let Some(previous) = saved.take() {
                if handle.contains_focused(window, cx) {
                    window.focus(
                        if previous.is_rendered(window) {
                            &previous
                        } else {
                            &self.focus
                        },
                        cx,
                    );
                }
            }
        }
    }

    pub(super) fn call_in_front(&self) -> bool {
        (self.store.call.is_some() && !self.call.minimized) || self.group_call_in_front()
    }

    pub(super) fn navigation_blocked(&self) -> bool {
        self.app_lock.locked
            || self.store.auth != Auth::Ready
            || self.call_in_front()
            || self.stories.viewer.is_some()
            || self.stories.composer.is_some()
            || self.viewer.is_some()
            || self.menu.is_some()
            || self.attachments.is_some()
            || self.secret.sheet.is_some()
            || self.create.open
            || self.convo_overlay_open()
            || self.message_tools_open()
            || self.bot_request_open()
            || self.sharing_open()
            || self.topics_overlay_open()
            || self.polls_open()
            || self.saved_open()
            || self.schedule_open()
            || self.chat_alerts_open()
            || self.payments_open()
            || self.call_history_open()
            || self.colour_picker_open()
            || self.picker_is_open()
    }

    pub(super) fn focus_chats(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation_blocked() {
            return;
        }
        if self.settings.open {
            self.close_settings(cx);
        }
        let current = self
            .keyboard
            .cursor
            .or_else(|| self.store.open.as_ref().filter(|_| self.results.is_none()).map(|o| o.chat_id));
        let chats = self.visible_chats();
        if let Some(ix) = row(chats, current, 0) {
            self.keyboard.cursor = Some(chats[ix]);
            self.chats_scroll.scroll_to_item(ix, ScrollStrategy::Center);
        }
        window.focus(&self.keyboard.list, cx);
        cx.notify();
    }

    pub(super) fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation_blocked() {
            return;
        }
        if self.settings.open {
            self.close_settings(cx);
        }
        let covered = (self.manage.open.is_some() || self.info.open.is_some())
            && window.viewport_size().width < crate::theme::px(theme::THREE_COLUMN_MIN);
        if !covered && self.store.open.as_ref().is_some_and(|o| o.topic_list) {
            self.topics_focus(window, cx);
        } else if !covered
            && !self.recorder_busy()
            && self
                .store
                .open
                .as_ref()
                .and_then(|o| self.store.chats.get(&o.chat_id))
                .is_some_and(|chat| self.bottom_bar(chat) == convo::BottomBar::Composer)
        {
            window.focus(&self.composer.focus_handle(cx), cx);
        } else {
            self.focus_chats(window, cx);
        }
        cx.notify();
    }

    pub(super) fn selected_row(&mut self) -> Option<i64> {
        let cursor = self.keyboard.cursor;
        let chats = self.visible_chats();
        row(chats, cursor, 0).map(|ix| chats[ix])
    }

    pub(super) fn step_folder(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation_blocked() || self.recorder_busy() {
            return;
        }
        let mut keys = vec![ListKey::Main];
        keys.extend(self.store.folders.iter().map(|f| ListKey::Folder(f.id)));
        keys.push(ListKey::Archive);
        let current = keys.iter().position(|key| *key == self.list_key).unwrap_or(0);
        if let Some(key) = current
            .checked_add_signed(if back { -1 } else { 1 })
            .and_then(|ix| keys.get(ix))
        {
            self.clear_search(cx);
            self.select_list(*key, cx);
            self.focus_chats(window, cx);
        }
    }

    pub(super) fn chat_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation_blocked() || self.settings.open {
            return;
        }
        let selected = if self.keyboard.list.is_focused(window) || self.search.focus_handle(cx).is_focused(window) {
            self.selected_row()
        } else {
            self.store.open.as_ref().map(|o| o.chat_id)
        };
        if let Some(id) = selected {
            self.menu = Some(Menu {
                position: gpui::point(crate::theme::px(theme::RAIL_WIDTH), crate::theme::px(96.)),
                target: MenuTarget::Chat(id),
            });
            cx.notify();
        }
    }

    pub(super) fn restore_popup_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.keyboard.popup_return.take().filter(|h| h.is_rendered(window)) {
            window.focus(&handle, cx);
        } else {
            window.focus(&self.focus, cx);
        }
    }

    pub(super) fn restore_settings_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self
            .keyboard
            .settings_return
            .take()
            .unwrap_or_else(|| self.keyboard.list.clone());
        window.focus(&handle, cx);
    }

    pub(super) fn navigate(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let stroke = &event.keystroke;
        let mods = stroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function {
            return;
        }
        let key = stroke.key.as_str();
        if key != "tab" && mods.shift {
            return;
        }
        let list = self.keyboard.list.is_focused(window);
        if list && !self.navigation_blocked() {
            match key {
                "up" | "down" => {
                    let cursor = self.keyboard.cursor;
                    let chats = self.visible_chats();
                    if let Some(ix) = row(chats, cursor, if key == "up" { -1 } else { 1 }) {
                        self.keyboard.cursor = Some(chats[ix]);
                        self.chats_scroll.scroll_to_item(ix, ScrollStrategy::Center);
                    }
                }
                "enter" => {
                    if self.chat_selection.active {
                        if let Some(id) = self.keyboard.cursor {
                            self.selection_toggle(id, cx);
                        }
                    } else {
                        self.open_result(window, cx);
                    }
                },
                "tab" => self.move_focus(mods.shift, window, cx),
                _ => return,
            }
        } else if key == "tab"
            || matches!(key, "up" | "down")
                && (self.settings.open
                    || self.chat_alerts_open()
                    || self.call_history_open()
                    || self.payments_open()
                    || self.menu.is_some()
                    || self.picker_is_open()
                    || self.topics_overlay_open()
                    || self.polls_open()
                    || self.sharing_open()
                    || self.saved_open()
                    || self.convo_overlay_open()
                    || self.attachments.is_some()
                    || self.secret.sheet.is_some())
        {
            self.move_focus(key == "up" || mods.shift, window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// A reply can be started in the conversation on screen: a chat, thread
    /// or topic (not the topic list) that takes messages, not covered by a
    /// side panel, with nothing in front or in progress to disturb.
    fn reply_allowed(&self, window: &Window) -> bool {
        if self.navigation_blocked() || self.settings.open || self.recorder_busy() || self.bulk_live() {
            return false;
        }
        let covered = (self.manage.open.is_some() || self.info.open.is_some())
            && window.viewport_size().width < crate::theme::px(theme::THREE_COLUMN_MIN);
        let Some(open) = self.store.open.as_ref().filter(|o| !o.topic_list && !covered) else { return false };
        self.store.chats.get(&open.chat_id).is_some_and(|chat| self.bottom_bar(chat) == convo::BottomBar::Composer)
    }

    /// ⌘↑ / ⌘↓: reply to the previous or next message on screen. Only from
    /// the composer or the conversation, never from another field, and not
    /// while an edit holds the composer.
    pub(super) fn step_reply(&mut self, older: bool, window: &mut Window, cx: &mut Context<Self>) {
        let composer = self.composer.focus_handle(cx);
        if window.focused(cx).is_some_and(|f| f != composer && f != self.focus) {
            return;
        }
        if self.editing.is_some() || !self.reply_allowed(window) {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let mut stops = Vec::new();
        let mut ix = 0;
        while ix < open.messages.len() {
            let range = super::chat::album_range(&open.messages, ix);
            let album = &open.messages[range.clone()];
            // The album is replied to through the message that speaks for it.
            let speaker = album.iter().find(|m| !m.copy_text().is_empty()).unwrap_or(&album[0]);
            if self.message_props(speaker).reply {
                stops.push(ReplyStop { target: speaker.id, members: album.iter().map(|m| m.id).collect() });
            }
            ix = range.end.max(ix + 1);
        }
        match reply_step(&stops, self.reply_to, older) {
            ReplyStep::To(id) => {
                self.start_reply(id, window, cx);
                self.jump_in_open(id, cx);
            }
            ReplyStep::Clear => {
                self.reply_to = None;
                self.reply_quote = None;
                cx.notify();
            }
            ReplyStep::Stay => {}
        }
    }

    /// A swipe to the left over a message row replies to it, as a double
    /// click can. Returns whether the swipe was used.
    pub(super) fn swipe_reply(&mut self, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((id, _)) = self.keyboard.reply_row.take().filter(|(_, bounds)| bounds.contains(&at)) else { return false };
        if !self.reply_allowed(window) {
            return false;
        }
        // Only a message in the window on screen, so never another chat's or topic's.
        if !self.store.find_message(id).is_some_and(|m| self.message_props(m).reply) {
            return false;
        }
        self.keyboard.reply_nudge_seq += 1;
        self.keyboard.reply_nudge = Some((id, self.keyboard.reply_nudge_seq));
        self.start_reply(id, window, cx);
        true
    }

    pub(super) fn move_focus(&self, backward: bool, window: &mut Window, cx: &mut App) {
        let group = [&self.keyboard.call, &self.keyboard.dialog, &self.keyboard.popup, &self.stories.focus]
            .into_iter()
            .chain(self.player.focus.as_ref())
            .find(|handle| handle.contains_focused(window, cx));
        let previous = window.focused(cx);
        if backward {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        if group.is_some_and(|handle| !handle.contains_focused(window, cx)) {
            if let Some(previous) = previous {
                window.focus(&previous, cx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ReplyStep, ReplyStop, reply_step, row};

    fn stops() -> Vec<ReplyStop> {
        vec![
            ReplyStop { target: 10, members: vec![10] },
            // An album of three, replied to through its captioned item.
            ReplyStop { target: 12, members: vec![11, 12, 13] },
            ReplyStop { target: 20, members: vec![20] },
        ]
    }

    #[test]
    fn reply_shortcuts_walk_messages_and_albums() {
        let stops = stops();
        // ⌘↑ with no reply starts at the newest; ⌘↓ does nothing.
        assert_eq!(reply_step(&stops, None, true), ReplyStep::To(20));
        assert_eq!(reply_step(&stops, None, false), ReplyStep::Stay);
        // An album is one stop, whichever item the reply points at.
        assert_eq!(reply_step(&stops, Some(20), true), ReplyStep::To(12));
        assert_eq!(reply_step(&stops, Some(13), true), ReplyStep::To(10));
        assert_eq!(reply_step(&stops, Some(11), false), ReplyStep::To(20));
        // The oldest loaded stays put; past the newest the reply is dropped.
        assert_eq!(reply_step(&stops, Some(10), true), ReplyStep::Stay);
        assert_eq!(reply_step(&stops, Some(20), false), ReplyStep::Clear);
    }

    #[test]
    fn reply_shortcuts_keep_a_reply_that_is_not_loaded() {
        let stops = stops();
        assert_eq!(reply_step(&stops, Some(5), false), ReplyStep::Stay);
        assert_eq!(reply_step(&stops, Some(5), true), ReplyStep::To(20));
        assert_eq!(reply_step(&[], None, true), ReplyStep::Stay);
        assert_eq!(reply_step(&[], Some(5), false), ReplyStep::Stay);
    }

    #[test]
    fn list_arrows_clamp_and_follow_chat_after_reordering() {
        assert_eq!(row(&[], None, 1), None);
        assert_eq!(row(&[1, 2, 3], None, 1), Some(0));
        assert_eq!(row(&[1, 2, 3], None, -1), Some(2));
        assert_eq!(row(&[3, 1, 2], Some(1), 1), Some(2));
        assert_eq!(row(&[3, 1, 2], Some(2), 1), Some(2));
        assert_eq!(row(&[3, 1, 2], Some(3), -1), Some(0));
        assert_eq!(row(&[3, 1, 2], Some(4), 0), Some(0));
    }
}
