//! Use GPUI tab stops for controls. The virtual chat list has one stop and
//! keeps its selection by id so a live reorder cannot change what Enter opens.
use super::*;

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
        let dialog = self.attachments.is_some() || self.secret.sheet.is_some() || self.convo_overlay_open() || self.topics_overlay_open() || self.polls_open() || self.schedule_open() || self.chat_alerts_open() || self.payments_open() || self.call_history_open() || self.colour_picker_open();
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
    use super::row;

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
