//! Sidebar pin order and which folders a chat belongs to.
//!
//! `setPinnedChats` replaces the whole pin list for one chat list, so a move
//! waits until that list's pins are loaded and then sends every pin. Folder
//! checks edit the folder Telegram already has: name, icon, color, flags and
//! the other chats stay, and a chat that only matches a rule is excluded
//! instead of being dropped from a list it was never written into.

use std::sync::Arc;

use crate::theme::px;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, prelude::*};
use serde_json::{Value, json};

use crate::{
    store::ListKey,
    theme,
    ui::{Hotline, widgets::*},
};

const PIN_LOAD_LIMIT: u8 = 8;

/// What a chat is, for a folder's include and exclude rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatClass {
    pub contact: bool,
    pub non_contact: bool,
    pub bot: bool,
    pub group: bool,
    pub channel: bool,
    pub muted: bool,
    pub read: bool,
    pub archived: bool,
}

#[derive(Clone, Debug)]
struct PinWait {
    ticket: u64,
    id: i64,
    up: bool,
    key: ListKey,
    tries: u8,
}

#[derive(Clone, Debug)]
struct Row {
    id: i32,
    name: SharedString,
    /// Full `chatFolder` once `getChatFolder` has answered.
    folder: Option<Value>,
    on: bool,
    /// Bumped on each save so a late error cannot undo a newer toggle.
    save: u64,
}

/// Pin-reorder ticket and the folder chooser. Another worker stores this on `Hotline`.
#[derive(Default)]
pub struct State {
    pin_ticket: u64,
    pin_wait: Option<PinWait>,
    chat: Option<i64>,
    ticket: u64,
    rows: Vec<Row>,
    error: Option<SharedString>,
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

fn contains(v: &Value, id: i64) -> bool {
    v.as_array().is_some_and(|list| list.iter().any(|item| item.as_i64() == Some(id)))
}

fn flag(folder: &Value, field: &str) -> bool {
    folder[field].as_bool().unwrap_or(false)
}

/// Pins are a prefix of a chat list. `None` while the prefix may still be incomplete.
pub fn loaded_pins(list: &[i64], pinned: &[bool], exhausted: bool) -> Option<Vec<i64>> {
    let mut pins = Vec::new();
    for (id, is_pinned) in list.iter().zip(pinned) {
        if *is_pinned {
            pins.push(*id);
        } else {
            return Some(pins);
        }
    }
    exhausted.then_some(pins)
}

/// Swap `id` with the pin above (`up`) or below it. The other ids stay in order.
pub fn move_among(pins: &[i64], id: i64, up: bool) -> Option<Vec<i64>> {
    let index = pins.iter().position(|chat| *chat == id)?;
    let target = if up {
        index.checked_sub(1)?
    } else {
        index.checked_add(1).filter(|target| *target < pins.len())?
    };
    let mut next = pins.to_vec();
    next.swap(index, target);
    Some(next)
}

pub fn set_pinned_request(chat_list: Value, chat_ids: &[i64]) -> Value {
    json!({"@type": "setPinnedChats", "chat_list": chat_list, "chat_ids": chat_ids})
}

/// True when the folder's type rules would add this chat before explicit lists.
pub fn rule_includes(folder: &Value, class: ChatClass) -> bool {
    let wanted = (flag(folder, "include_contacts") && class.contact)
        || (flag(folder, "include_non_contacts") && class.non_contact)
        || (flag(folder, "include_bots") && class.bot)
        || (flag(folder, "include_groups") && class.group)
        || (flag(folder, "include_channels") && class.channel);
    wanted
        && !(flag(folder, "exclude_muted") && class.muted)
        && !(flag(folder, "exclude_read") && class.read)
        && !(flag(folder, "exclude_archived") && class.archived)
}

pub fn is_member(chat_id: i64, folder: &Value, class: ChatClass) -> bool {
    if contains(&folder["pinned_chat_ids"], chat_id) || contains(&folder["included_chat_ids"], chat_id) {
        return true;
    }
    if contains(&folder["excluded_chat_ids"], chat_id) {
        return false;
    }
    rule_includes(folder, class)
}

/// Folder object for `editChatFolder` after flipping one chat's membership.
pub fn toggled_folder(chat_id: i64, folder: &Value, class: ChatClass) -> Value {
    let mut folder = if folder.is_object() { folder.clone() } else { json!({}) };
    folder["@type"] = json!("chatFolder");
    let member = is_member(chat_id, &folder, class);
    let rules = rule_includes(&folder, class);
    let mut pinned = ids(&folder["pinned_chat_ids"]);
    let mut included = ids(&folder["included_chat_ids"]);
    let mut excluded = ids(&folder["excluded_chat_ids"]);
    if member {
        pinned.retain(|id| *id != chat_id);
        included.retain(|id| *id != chat_id);
        if rules {
            if !excluded.contains(&chat_id) {
                excluded.push(chat_id);
            }
        } else {
            excluded.retain(|id| *id != chat_id);
        }
    } else {
        excluded.retain(|id| *id != chat_id);
        if !rules && !pinned.contains(&chat_id) && !included.contains(&chat_id) {
            included.push(chat_id);
        }
    }
    folder["pinned_chat_ids"] = json!(pinned);
    folder["included_chat_ids"] = json!(included);
    folder["excluded_chat_ids"] = json!(excluded);
    folder
}

pub fn edit_folder_request(folder_id: i32, folder: &Value) -> Value {
    json!({"@type": "editChatFolder", "chat_folder_id": folder_id, "folder": folder})
}

impl Hotline {
    /// Same account, client, chooser and an unlocked window.
    fn organize_current(&self, account: u32, td: &Arc<crate::td::Td>, ticket: u64, chat_id: i64) -> bool {
        self.account_id == account
            && Arc::ptr_eq(td, &self.store.td)
            && !self.app_lock.locked
            && self.organize.ticket == ticket
            && self.organize.chat == Some(chat_id)
    }

    /// Contact and non-contact come from `user.is_contact`. Archive is the chat's own position.
    fn chat_class(&self, id: i64) -> Option<ChatClass> {
        let chat = self.store.chats.get(&id)?;
        let user = chat.user_id().and_then(|user_id| self.store.users.get(&user_id));
        let bot = user.is_some_and(|user| user.is_bot);
        let person = user.filter(|user| !user.is_bot);
        Some(ChatClass {
            contact: person.is_some_and(|user| user.is_contact),
            non_contact: person.is_some_and(|user| !user.is_contact),
            bot,
            group: chat.is_group(),
            channel: chat.is_channel(),
            muted: self.store.is_muted(chat),
            read: chat.unread == 0 && !chat.marked_unread,
            archived: chat.in_list(ListKey::Archive),
        })
    }

    fn finish_pin_move(&mut self, cx: &mut Context<Self>) {
        if self.app_lock.locked {
            self.organize.pin_wait = None;
            return;
        }
        let Some(wait) = self.organize.pin_wait.clone() else { return };
        if wait.ticket != self.organize.pin_ticket || self.list_key != wait.key {
            return;
        }
        if !self.store.chats.get(&wait.id).is_some_and(|chat| chat.is_pinned(wait.key)) {
            self.organize.pin_wait = None;
            return;
        }
        let list = self.store.chat_list(wait.key).to_vec();
        let pinned: Vec<bool> = list
            .iter()
            .map(|id| self.store.chats.get(id).is_some_and(|chat| chat.is_pinned(wait.key)))
            .collect();
        let exhausted = self.exhausted_lists.contains(&wait.key);
        if let Some(pins) = loaded_pins(&list, &pinned, exhausted) {
            self.organize.pin_wait = None;
            if let Some(next) = move_among(&pins, wait.id, wait.up) {
                self.request_logged(set_pinned_request(wait.key.to_json(), &next), cx);
            }
            return;
        }
        if wait.tries >= PIN_LOAD_LIMIT {
            self.organize.pin_wait = None;
            self.show_notice("Couldn’t load every pinned chat.", cx);
            return;
        }
        if let Some(pending) = self.organize.pin_wait.as_mut() {
            pending.tries += 1;
        }
        let account = self.account_id;
        let td = self.store.td.clone();
        let response = self.store.td.request(json!({
            "@type": "loadChats", "chat_list": wait.key.to_json(), "limit": 50,
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) || this.app_lock.locked || this.organize.pin_ticket != wait.ticket {
                    return;
                }
                // 404 is TDLib's "this list has nothing left to load".
                if result.as_ref().is_err_and(|error| error.code == 404) {
                    this.exhausted_lists.insert(wait.key);
                } else if result.is_err() {
                    this.organize.pin_wait = None;
                    this.show_notice("Couldn’t load every pinned chat.", cx);
                    return;
                }
                this.finish_pin_move(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Move one pinned chat up or down inside the open list, including a folder.
    pub(super) fn move_pin(&mut self, id: i64, up: bool, cx: &mut Context<Self>) {
        self.menu = None;
        let key = self.list_key;
        if !self.store.chats.get(&id).is_some_and(|chat| chat.is_pinned(key)) {
            return;
        }
        self.organize.pin_ticket += 1;
        let ticket = self.organize.pin_ticket;
        self.organize.pin_wait = Some(PinWait { ticket, id, up, key, tries: 0 });
        self.finish_pin_move(cx);
    }

    pub(super) fn folders_open(&self) -> bool {
        self.organize.chat.is_some()
    }

    pub(super) fn close_folders(&mut self, cx: &mut Context<Self>) {
        if self.organize.chat.take().is_none() {
            return;
        }
        self.organize.ticket += 1;
        self.organize.rows.clear();
        self.organize.error = None;
        cx.notify();
    }

    /// Chooser for one chat. Each folder is loaded whole before it can be toggled.
    pub(super) fn open_folders(&mut self, id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        if !self.store.chats.contains_key(&id) {
            return;
        }
        self.organize.ticket += 1;
        let ticket = self.organize.ticket;
        self.organize.chat = Some(id);
        self.organize.error = None;
        self.organize.rows = self
            .store
            .folders
            .iter()
            .map(|folder| Row { id: folder.id, name: folder.name.clone(), folder: None, on: false, save: 0 })
            .collect();
        let account = self.account_id;
        let td = self.store.td.clone();
        for folder_id in self.organize.rows.iter().map(|row| row.id).collect::<Vec<_>>() {
            let td = td.clone();
            let response = td.request(json!({"@type": "getChatFolder", "chat_folder_id": folder_id}));
            cx.spawn(async move |this, cx| {
                let result = response.await;
                this.update(cx, |this, cx| {
                    if !this.organize_current(account, &td, ticket, id) {
                        return;
                    }
                    match result {
                        Ok(folder) => {
                            let on = this.chat_class(id).is_some_and(|class| is_member(id, &folder, class));
                            if let Some(row) = this.organize.rows.iter_mut().find(|row| row.id == folder_id) {
                                row.on = on;
                                row.folder = Some(folder);
                            }
                        }
                        Err(error) => this.organize.error = Some(error.to_string().into()),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    fn toggle_folder_row(&mut self, folder_id: i32, cx: &mut Context<Self>) {
        if self.app_lock.locked {
            return;
        }
        let Some(chat_id) = self.organize.chat else { return };
        let ticket = self.organize.ticket;
        let Some(row) = self.organize.rows.iter_mut().find(|row| row.id == folder_id && row.folder.is_some()) else {
            return;
        };
        row.save += 1;
        let save = row.save;
        let account = self.account_id;
        let td = self.store.td.clone();
        // Read the folder again so a change made elsewhere is not overwritten.
        let loaded = td.request(json!({"@type": "getChatFolder", "chat_folder_id": folder_id}));
        cx.spawn(async move |this, cx| {
            let loaded = loaded.await;
            let edit = this
                .update(cx, |this, cx| {
                    if !this.organize_current(account, &td, ticket, chat_id) {
                        return None;
                    }
                    let fresh = match loaded {
                        Ok(folder) => folder,
                        Err(error) => {
                            this.show_notice(error.to_string(), cx);
                            return None;
                        }
                    };
                    let Some(class) = this.chat_class(chat_id) else { return None };
                    let next = toggled_folder(chat_id, &fresh, class);
                    let Some(row) = this.organize.rows.iter_mut().find(|row| row.id == folder_id && row.save == save) else {
                        return None;
                    };
                    row.folder = Some(next.clone());
                    row.on = is_member(chat_id, &next, class);
                    cx.notify();
                    Some((fresh, td.request(edit_folder_request(folder_id, &next))))
                })
                .ok()
                .flatten();
            let Some((fresh, edit)) = edit else { return };
            let result = edit.await;
            this.update(cx, |this, cx| {
                if !this.organize_current(account, &td, ticket, chat_id) {
                    return;
                }
                if let Err(error) = result {
                    let on = this.chat_class(chat_id).is_some_and(|class| is_member(chat_id, &fresh, class));
                    if let Some(row) = this.organize.rows.iter_mut().find(|row| row.id == folder_id && row.save == save) {
                        row.folder = Some(fresh);
                        row.on = on;
                    }
                    this.show_notice(error.to_string(), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_folders(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat_id = self.organize.chat?;
        let title = self
            .store
            .chats
            .get(&chat_id)
            .map(|chat| chat.title.clone())
            .unwrap_or_else(|| "Chat".into());
        let error = self.organize.error.clone();
        let empty = self.organize.rows.is_empty();
        let rows: Vec<AnyElement> = self
            .organize
            .rows
            .iter()
            .map(|row| {
                let id = row.id;
                let ready = row.folder.is_some();
                let on = row.on;
                div()
                    .id(ElementId::NamedInteger("folder-member".into(), id as u64))
                    .map(tab_button)
                    .h(px(40.))
                    .px(px(10.))
                    .rounded(px(theme::RADIUS_INSET))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .cursor_pointer()
                    .hover(|style| style.bg(theme::hexa(0xffffff, 0.06)))
                    .when(ready, |row| {
                        row.on_click(cx.listener(move |this, _, _, cx| this.toggle_folder_row(id, cx)))
                    })
                    .child(icon(ic::FOLDER, 16., theme::TEXT_DIM))
                    .child(div().flex_1().min_w_0().text_size(px(14.)).child(row.name.clone()))
                    .when(on, |row| row.child(icon(ic::CHECK, 16., theme::ACCENT)))
                    .when(!ready, |row| row.child(div().text_size(px(12.)).text_color(theme::TEXT_FAINT).child("…")))
                    .into_any_element()
            })
            .collect();
        let card = div()
            .w(px(320.))
            .max_h(px(480.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Folders"))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme::TEXT_DIM)
                    .overflow_hidden()
                    .child(title),
            )
            .when_some(error, |card, error| {
                card.child(div().text_size(px(12.5)).text_color(theme::DANGER).child(error))
            })
            .child(if empty {
                div().py(px(12.)).text_size(px(13.5)).text_color(theme::TEXT_DIM).child("No folders yet.").into_any_element()
            } else {
                div()
                    .id("folder-members")
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .max_h(px(320.))
                    .overflow_y_scroll()
                    .children(rows)
                    .into_any_element()
            })
            .child(
                div()
                    .id("folder-members-close")
                    .map(tab_button)
                    .h(px(36.))
                    .mt(px(4.))
                    .rounded(px(theme::RADIUS_INSET))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(px(14.))
                    .bg(theme::hexa(0xffffff, 0.05))
                    .hover(|style| style.bg(theme::hexa(0xffffff, 0.09)))
                    .child("Done")
                    .on_click(cx.listener(|this, _, _, cx| this.close_folders(cx))),
            );
        Some(self.dialog("folder-members", card, |this, _, cx| this.close_folders(cx), cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class() -> ChatClass {
        ChatClass {
            contact: false,
            non_contact: false,
            bot: false,
            group: true,
            channel: false,
            muted: false,
            read: true,
            archived: false,
        }
    }

    fn sample() -> Value {
        json!({
            "@type": "chatFolder",
            "name": {"@type": "chatFolderName", "text": {"@type": "formattedText", "text": "Work", "entities": []}, "animate_custom_emoji": true},
            "icon": {"@type": "chatFolderIcon", "name": "Work"},
            "color_id": 5,
            "is_shareable": true,
            "pinned_chat_ids": [1, 2],
            "included_chat_ids": [3],
            "excluded_chat_ids": [9],
            "include_contacts": false,
            "include_non_contacts": false,
            "include_bots": false,
            "include_groups": true,
            "include_channels": false,
            "exclude_muted": true,
            "exclude_read": false,
            "exclude_archived": true
        })
    }

    #[test]
    fn pins_stay_unknown_until_an_unpinned_chat_or_the_end() {
        assert_eq!(loaded_pins(&[1, 2], &[true, true], false), None);
        assert_eq!(loaded_pins(&[1, 2], &[true, true], true), Some(vec![1, 2]));
        assert_eq!(loaded_pins(&[1, 2, 3], &[true, true, false], false), Some(vec![1, 2]));
        assert_eq!(loaded_pins(&[], &[], false), None);
        assert_eq!(loaded_pins(&[], &[], true), Some(vec![]));
    }

    #[test]
    fn pin_move_swaps_one_step_and_keeps_the_rest() {
        assert_eq!(move_among(&[10, 20, 30], 20, true), Some(vec![20, 10, 30]));
        assert_eq!(move_among(&[10, 20, 30], 20, false), Some(vec![10, 30, 20]));
        assert_eq!(move_among(&[10, 20], 10, true), None);
        assert_eq!(move_among(&[10, 20], 20, false), None);
        assert_eq!(move_among(&[10], 99, true), None);
    }

    #[test]
    fn pinned_request_keeps_the_folder_list_and_every_id() {
        let list = json!({"@type": "chatListFolder", "chat_folder_id": 4});
        let request = set_pinned_request(list, &[8, 2, 5]);
        assert_eq!(request["@type"], "setPinnedChats");
        assert_eq!(request["chat_list"]["chat_folder_id"], 4);
        assert_eq!(request["chat_ids"], json!([8, 2, 5]));
    }

    #[test]
    fn membership_follows_pins_includes_rules_and_excludes() {
        let folder = sample();
        let mut group = class();
        assert!(is_member(1, &folder, group));
        assert!(is_member(3, &folder, group));
        assert!(!is_member(9, &folder, group));
        assert!(is_member(4, &folder, group));
        group.muted = true;
        assert!(!is_member(4, &folder, group));
        group.muted = false;
        group.archived = true;
        assert!(!is_member(4, &folder, group));
        let mut channel = class();
        channel.group = false;
        channel.channel = true;
        assert!(!is_member(4, &folder, channel));
    }

    #[test]
    fn leaving_a_ruled_chat_excludes_it_and_keeps_every_other_field() {
        let next = toggled_folder(4, &sample(), class());
        assert_eq!(next["name"]["text"]["text"], "Work");
        assert_eq!(next["icon"]["name"], "Work");
        assert_eq!(next["color_id"], 5);
        assert_eq!(next["is_shareable"], true);
        assert_eq!(next["animate_custom_emoji"], Value::Null);
        assert_eq!(next["name"]["animate_custom_emoji"], true);
        assert_eq!(next["include_groups"], true);
        assert_eq!(next["exclude_muted"], true);
        assert_eq!(next["pinned_chat_ids"], json!([1, 2]));
        assert_eq!(next["included_chat_ids"], json!([3]));
        assert_eq!(next["excluded_chat_ids"], json!([9, 4]));
        assert!(!is_member(4, &next, class()));
    }

    #[test]
    fn leaving_a_pin_drops_only_that_pin_unless_a_rule_still_matches() {
        let next = toggled_folder(1, &sample(), class());
        assert_eq!(next["pinned_chat_ids"], json!([2]));
        assert_eq!(next["included_chat_ids"], json!([3]));
        assert!(next["excluded_chat_ids"].as_array().unwrap().contains(&json!(1)));
        let mut quiet = class();
        quiet.group = false;
        let next = toggled_folder(2, &sample(), quiet);
        assert_eq!(next["pinned_chat_ids"], json!([1]));
        assert_eq!(next["excluded_chat_ids"], json!([9]));
        assert!(!is_member(2, &next, quiet));
    }

    #[test]
    fn clearing_an_exclude_restores_a_rule_without_a_duplicate_include() {
        let mut folder = sample();
        folder["excluded_chat_ids"] = json!([4, 9]);
        let next = toggled_folder(4, &folder, class());
        assert_eq!(next["excluded_chat_ids"], json!([9]));
        assert_eq!(next["included_chat_ids"], json!([3]));
        assert!(is_member(4, &next, class()));
        let request = edit_folder_request(7, &next);
        assert_eq!(request["@type"], "editChatFolder");
        assert_eq!(request["chat_folder_id"], 7);
        assert_eq!(request["folder"]["pinned_chat_ids"], json!([1, 2]));
    }

    fn person(contact: bool) -> ChatClass {
        ChatClass {
            contact,
            non_contact: !contact,
            bot: false,
            group: false,
            channel: false,
            muted: false,
            read: true,
            archived: false,
        }
    }

    #[test]
    fn contacts_and_non_contacts_use_different_rules() {
        let mut folder = sample();
        folder["include_groups"] = json!(false);
        folder["include_contacts"] = json!(true);
        let friend = person(true);
        let stranger = person(false);
        assert!(is_member(8, &folder, friend));
        assert!(!is_member(8, &folder, stranger));
        assert_eq!(toggled_folder(8, &folder, friend)["excluded_chat_ids"], json!([9, 8]));
        folder["include_contacts"] = json!(false);
        folder["include_non_contacts"] = json!(true);
        assert!(!is_member(8, &folder, friend));
        assert!(is_member(8, &folder, stranger));
        let left = toggled_folder(8, &folder, stranger);
        assert_eq!(left["excluded_chat_ids"], json!([9, 8]));
        assert_eq!(left["included_chat_ids"], json!([3]));
        assert_eq!(left["include_non_contacts"], true);
        let added = toggled_folder(8, &folder, friend);
        assert_eq!(added["included_chat_ids"], json!([3, 8]));
        assert!(is_member(8, &added, friend));
        let mut archived = stranger;
        archived.archived = true;
        folder["exclude_archived"] = json!(true);
        assert!(!is_member(8, &folder, archived));
        assert!(is_member(8, &folder, stranger));
    }

    #[test]
    fn adding_outside_the_rules_appends_an_include() {
        let mut person = class();
        person.group = false;
        let next = toggled_folder(11, &sample(), person);
        assert_eq!(next["included_chat_ids"], json!([3, 11]));
        assert_eq!(next["pinned_chat_ids"], json!([1, 2]));
        assert!(is_member(11, &next, person));
    }
}
