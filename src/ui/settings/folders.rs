//! Chat folders: the list (reorder, delete) and the editor (name, chat
//! types, always-included and never-included chats).

use crate::theme::px;
use gpui::{AnyElement, Context, Entity, Focusable, SharedString, Subscription, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{
    Confirm, Page, model,
    view::{Pill, icon_tile, pill, row, section, status_row, switch, titled},
};
use crate::{
    input::{InputEvent, TextInput},
    store::ListKey,
    theme,
    ui::{Hotline, widgets::*},
};

// ---------------------------------------------------------------------------
// Pure logic
// ---------------------------------------------------------------------------

/// Telegram's limit on folder names.
pub const NAME_LIMIT: usize = 12;

/// Chat types a folder can take in or leave out: field, label. The first
/// five add chats, the last three remove them again.
pub const FLAGS: [(&str, &str); 8] = [
    ("include_contacts", "Contacts"),
    ("include_non_contacts", "Non-contacts"),
    ("include_groups", "Groups"),
    ("include_channels", "Channels"),
    ("include_bots", "Bots"),
    ("exclude_muted", "Muted chats"),
    ("exclude_read", "Read chats"),
    ("exclude_archived", "Archived chats"),
];
pub const INCLUDE_FLAGS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Included,
    Excluded,
}

/// A folder being created or edited.
#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    /// `None` for a folder that doesn't exist yet.
    pub id: Option<i32>,
    /// The folder as Telegram sent it, so fields this screen doesn't edit
    /// (icon, color, sharing) survive a save.
    pub base: Value,
    pub flags: [bool; 8],
    /// Pinned chats are always included too; kept apart to preserve pinning.
    pub pinned: Vec<i64>,
    pub included: Vec<i64>,
    pub excluded: Vec<i64>,
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

impl Draft {
    pub fn blank() -> Draft {
        Draft { id: None, base: Value::Null, flags: [false; 8], pinned: Vec::new(), included: Vec::new(), excluded: Vec::new() }
    }

    pub fn parse(id: i32, folder: &Value) -> Draft {
        let mut flags = [false; 8];
        for (ix, (field, _)) in FLAGS.iter().enumerate() {
            flags[ix] = folder[*field].as_bool().unwrap_or(false);
        }
        Draft {
            id: Some(id),
            base: folder.clone(),
            flags,
            pinned: ids(&folder["pinned_chat_ids"]),
            included: ids(&folder["included_chat_ids"]),
            excluded: ids(&folder["excluded_chat_ids"]),
        }
    }

    pub fn name(&self) -> &str {
        self.base["name"]["text"]["text"].as_str().unwrap_or("")
    }

    /// Every chat that is always in the folder, pinned ones first.
    pub fn always(&self) -> Vec<i64> {
        self.pinned.iter().chain(&self.included).copied().collect()
    }

    pub fn chats(&self, side: Side) -> Vec<i64> {
        match side {
            Side::Included => self.always(),
            Side::Excluded => self.excluded.clone(),
        }
    }

    /// Put a chat on one side; it can't be on both.
    pub fn add(&mut self, side: Side, chat_id: i64) {
        self.remove(chat_id);
        match side {
            Side::Included => self.included.push(chat_id),
            Side::Excluded => self.excluded.push(chat_id),
        }
    }

    pub fn remove(&mut self, chat_id: i64) {
        for list in [&mut self.pinned, &mut self.included, &mut self.excluded] {
            list.retain(|id| *id != chat_id);
        }
    }

    pub fn to_json(&self, name: &str) -> Value {
        let mut folder = if self.base.is_object() { self.base.clone() } else { json!({"is_shareable": false, "color_id": -1}) };
        folder["@type"] = json!("chatFolder");
        folder["name"] = json!({
            "@type": "chatFolderName",
            "text": {"@type": "formattedText", "text": name.trim(), "entities": []},
            "animate_custom_emoji": self.base["name"]["animate_custom_emoji"].as_bool().unwrap_or(false),
        });
        for (ix, (field, _)) in FLAGS.iter().enumerate() {
            folder[*field] = json!(self.flags[ix]);
        }
        folder["pinned_chat_ids"] = json!(self.pinned);
        folder["included_chat_ids"] = json!(self.included);
        folder["excluded_chat_ids"] = json!(self.excluded);
        folder
    }

    /// What stops this folder from being saved, if anything.
    pub fn problem(&self, name: &str) -> Option<&'static str> {
        let name = name.trim();
        if name.is_empty() {
            return Some("Give the folder a name.");
        }
        if name.chars().count() > NAME_LIMIT {
            return Some("Folder names can be at most 12 characters.");
        }
        let any_type = self.flags[..INCLUDE_FLAGS].iter().any(|on| *on);
        if !any_type && self.pinned.is_empty() && self.included.is_empty() {
            return Some("Add at least one chat or chat type.");
        }
        None
    }

    pub fn save_request(&self, name: &str) -> Value {
        match self.id {
            Some(id) => json!({"@type": "editChatFolder", "chat_folder_id": id, "folder": self.to_json(name)}),
            None => json!({"@type": "createChatFolder", "folder": self.to_json(name)}),
        }
    }
}

/// Folder ids after moving the one at `ix` up (-1) or down (+1).
pub fn moved(order: &[i32], ix: usize, delta: isize) -> Option<Vec<i32>> {
    let target = ix.checked_add_signed(delta).filter(|target| *target < order.len())?;
    let mut out = order.to_vec();
    out.swap(ix, target);
    Some(out)
}

pub fn reorder_request(order: &[i32]) -> Value {
    // "All Chats" stays first; moving it is a Premium feature.
    json!({"@type": "reorderChatFolders", "chat_folder_ids": order, "main_chat_list_position": 0})
}

pub fn delete_request(id: i32) -> Value {
    json!({"@type": "deleteChatFolder", "chat_folder_id": id, "leave_chat_ids": []})
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub(super) struct State {
    name: Entity<TextInput>,
    search: Entity<TextInput>,
    draft: Option<Draft>,
    /// The draft as it was opened, to tell whether anything changed.
    opened: Option<(Draft, String)>,
    loading: bool,
    load_error: Option<SharedString>,
    busy: bool,
    error: Option<SharedString>,
    /// Which list the chat picker is adding to, while it is open.
    picking: Option<Side>,
    results: Option<Vec<i64>>,
    search_seq: u64,
    /// A reorder or delete is on its way to Telegram.
    changing: bool,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let name = cx.new(|cx| TextInput::new(cx, "Folder name"));
        let search = cx.new(|cx| TextInput::new(cx, "Search chats"));
        let subscriptions = vec![
            cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    this.settings.folders.error = None;
                    cx.notify();
                }
                InputEvent::Submit => this.save_folder(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.search_folder_chats(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                _ => {}
            }),
        ];
        State {
            name,
            search,
            draft: None,
            opened: None,
            loading: false,
            load_error: None,
            busy: false,
            error: None,
            picking: None,
            results: None,
            search_seq: 0,
            changing: false,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn reset(&mut self) {
        self.draft = None;
        self.opened = None;
        self.loading = false;
        self.load_error = None;
        self.busy = false;
        self.error = None;
        self.picking = None;
        self.results = None;
        self.search_seq += 1;
        self.changing = false;
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

impl Hotline {
    /// Open the editor on a folder, or on a new one.
    pub(in crate::ui) fn edit_folder(&mut self, id: Option<i32>, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        self.select_settings_page(Page::FolderEdit, cx);
        let folders = &mut self.settings.folders;
        folders.reset();
        folders.name.update(cx, |input, cx| input.clear(cx));
        folders.search.update(cx, |input, cx| input.clear(cx));
        match id {
            None => {
                folders.draft = Some(Draft::blank());
                folders.opened = Some((Draft::blank(), String::new()));
                window.focus(&folders.name.focus_handle(cx), cx);
            }
            Some(id) => {
                folders.loading = true;
                self.settings_request(json!({"@type": "getChatFolder", "chat_folder_id": id}), cx, move |this, result, cx| {
                    let folders = &mut this.settings.folders;
                    folders.loading = false;
                    match result {
                        Ok(folder) => {
                            let draft = Draft::parse(id, &folder);
                            let name = draft.name().to_string();
                            folders.name.update(cx, |input, cx| input.set_text(name.clone(), cx));
                            folders.opened = Some((draft.clone(), name));
                            folders.draft = Some(draft);
                        }
                        Err(error) => folders.load_error = Some(model::friendly_error(&error).into()),
                    }
                });
            }
        }
        cx.notify();
    }

    fn folder_dirty(&self, cx: &Context<Self>) -> bool {
        let folders = &self.settings.folders;
        match (&folders.draft, &folders.opened) {
            (Some(draft), Some((opened, name))) => draft != opened || folders.name.read(cx).text().trim() != name.trim(),
            _ => false,
        }
    }

    fn save_folder(&mut self, cx: &mut Context<Self>) {
        let folders = &mut self.settings.folders;
        if folders.busy {
            return;
        }
        let Some(draft) = folders.draft.clone() else { return };
        let name = folders.name.read(cx).text().to_string();
        if let Some(problem) = draft.problem(&name) {
            folders.error = Some(problem.into());
            cx.notify();
            return;
        }
        folders.busy = true;
        folders.error = None;
        cx.notify();
        let created = draft.id.is_none();
        self.settings_request(draft.save_request(&name), cx, move |this, result, cx| {
            this.settings.folders.busy = false;
            match result {
                Ok(_) => {
                    this.settings.folders.reset();
                    this.select_settings_page(Page::Folders, cx);
                    this.show_notice(if created { "Folder created" } else { "Folder saved" }, cx);
                }
                Err(error) => this.settings.folders.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    fn move_folder(&mut self, ix: usize, delta: isize, cx: &mut Context<Self>) {
        if self.settings.folders.changing {
            return;
        }
        let order: Vec<i32> = self.store.folders.iter().map(|f| f.id).collect();
        let Some(order) = moved(&order, ix, delta) else { return };
        self.settings.folders.changing = true;
        cx.notify();
        self.settings_request(reorder_request(&order), cx, |this, result, cx| {
            this.settings.folders.changing = false;
            if let Err(error) = result {
                this.show_notice(model::friendly_error(&error), cx);
            }
        });
    }

    fn delete_folder(&mut self, id: i32, cx: &mut Context<Self>) {
        if self.settings.folders.changing || !self.confirmed(Confirm::Folder(id), cx) {
            return;
        }
        self.settings.folders.changing = true;
        cx.notify();
        self.settings_request(delete_request(id), cx, move |this, result, cx| {
            this.settings.folders.changing = false;
            match result {
                Ok(_) => {
                    // Don't leave the chat list showing a folder that is gone.
                    if this.list_key == ListKey::Folder(id) {
                        this.select_list(ListKey::Main, cx);
                    }
                    this.show_notice("Folder deleted. Its chats are still in All Chats.", cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    fn toggle_folder_picker(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let folders = &mut self.settings.folders;
        folders.search_seq += 1;
        folders.results = None;
        folders.search.update(cx, |input, cx| input.clear(cx));
        if folders.picking == Some(side) {
            folders.picking = None;
        } else {
            folders.picking = Some(side);
            window.focus(&folders.search.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// Close the chat picker, if open. Returns whether it was.
    pub(super) fn close_folder_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let folders = &mut self.settings.folders;
        if folders.picking.take().is_none() {
            return false;
        }
        folders.search_seq += 1;
        folders.results = None;
        cx.notify();
        true
    }

    fn search_folder_chats(&mut self, cx: &mut Context<Self>) {
        let folders = &mut self.settings.folders;
        let query = folders.search.read(cx).text().trim().to_string();
        folders.search_seq += 1;
        let seq = folders.search_seq;
        cx.notify();
        if query.is_empty() {
            folders.results = None;
            return;
        }
        self.settings_request(json!({"@type": "searchChats", "query": query, "limit": 30}), cx, move |this, result, _| {
            let folders = &mut this.settings.folders;
            if folders.search_seq == seq {
                folders.results = Some(result.map(|found| ids(&found["chat_ids"])).unwrap_or_default());
            }
        });
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

impl Hotline {
    pub(super) fn folders_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let changing = self.settings.folders.changing;
        let count = self.store.folders.len();
        let rows: Vec<AnyElement> = if count == 0 {
            vec![row().text_color(theme::text_dim()).child("You have no folders yet.").into_any_element()]
        } else {
            self.store
                .folders
                .iter()
                .enumerate()
                .map(|(ix, folder)| {
                    let id = folder.id;
                    let armed = self.settings.confirm == Some(Confirm::Folder(id));
                    let arrow = |tag: &'static str, glyph: &'static str, delta: isize, enabled: bool, cx: &mut Context<Self>| {
                        icon_button((tag, ix), glyph, 30.)
                            .when(!enabled, |button| button.opacity(0.3))
                            .when(enabled, |button| button.on_click(cx.listener(move |this, _, _, cx| this.move_folder(ix, delta, cx))))
                    };
                    row()
                        .py(px(9.))
                        .child(icon_tile(ic::FOLDER, theme::accent(), 30.))
                        .child(titled(folder.name.clone(), None))
                        .child(arrow("folder-up", "icons/chevron-up.svg", -1, ix > 0 && !changing, cx))
                        .child(arrow("folder-down", ic::CHEVRON_DOWN, 1, ix + 1 < count && !changing, cx))
                        .child(pill(
                            ("folder-edit", ix),
                            "Edit",
                            Pill::Neutral,
                            true,
                            cx.listener(move |this, _, window, cx| this.edit_folder(Some(id), window, cx)),
                        ))
                        .child(pill(
                            ("folder-delete", ix),
                            if armed { "Confirm" } else { "Delete" },
                            if armed { Pill::DangerSolid } else { Pill::Danger },
                            !changing,
                            cx.listener(move |this, _, _, cx| this.delete_folder(id, cx)),
                        ))
                        .into_any_element()
                })
                .collect()
        };
        vec![
            section(
                Some("Your folders"),
                rows,
                Some("Folders sit in the strip on the left, in this order. Deleting a folder doesn't delete its chats.".into()),
            ),
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(
                    pill("folder-new", "New folder", Pill::Accent, true, cx.listener(|this, _, window, cx| this.edit_folder(None, window, cx)))
                        .h(px(34.))
                        .px(px(18.)),
                )
                .into_any_element(),
        ]
    }

    pub(super) fn folder_edit_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let me = self.store.me;
        // With nothing typed the picker offers the chat list itself.
        let recent: Vec<i64> = self.store.chat_list(ListKey::Main).iter().copied().take(40).collect();
        let dirty = self.folder_dirty(cx);
        let store = &self.store;
        let folders = &self.settings.folders;
        let Some(draft) = &folders.draft else {
            let status = status_row(
                "folder-retry",
                folders.loading,
                folders.load_error.clone(),
                cx.listener(|this, _, _, cx| this.select_settings_page(Page::Folders, cx)),
            )
            .unwrap_or_else(|| row().into_any_element());
            return vec![section(Some("Folder"), vec![status], None)];
        };
        let busy = folders.busy;

        let chat_row = |chat_id: i64, button: AnyElement| -> AnyElement {
            let chat = store.chats.get(&chat_id);
            let title: SharedString = match chat {
                _ if chat_id == me => "Saved Messages".into(),
                Some(chat) => chat.title.clone(),
                None => "Unknown chat".into(),
            };
            let picture = if chat_id == me {
                saved_avatar(32.)
            } else {
                avatar(store, chat.and_then(|c| c.photo), chat.map(|c| c.accent).unwrap_or(0), &title, 32.)
            };
            row().py(px(8.)).child(picture).child(titled(title, None)).child(button).into_any_element()
        };

        let left = NAME_LIMIT as i64 - folders.name.read(cx).text().trim().chars().count() as i64;
        let name = section(
            Some("Name"),
            vec![
                row()
                    .child(div().flex_1().min_w_0().child(folders.name.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(if left < 0 { theme::danger() } else { theme::text_faint() })
                            .child(left.to_string()),
                    )
                    .into_any_element(),
            ],
            None,
        );

        let mut out = vec![name];
        let sides = [
            (Side::Included, "Chats in this folder", 0..INCLUDE_FLAGS, "Add chats", "Chat types and chats that always appear in the folder."),
            (Side::Excluded, "Leave out", INCLUDE_FLAGS..FLAGS.len(), "Add chats to leave out", "These never appear in the folder, even when a chat type above would include them."),
        ];
        for (side, label, flags, add_label, note) in sides {
            let side_ix = side as usize;
            let mut rows: Vec<AnyElement> = flags
                .map(|ix| {
                    row()
                        .id(("folder-flag", ix))
                        .map(crate::ui::widgets::tab_button)
                        .cursor_pointer()
                        .child(titled(FLAGS[ix].1, None))
                        .child(switch(draft.flags[ix], None))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let folders = &mut this.settings.folders;
                            if let Some(draft) = folders.draft.as_mut() {
                                draft.flags[ix] = !draft.flags[ix];
                                folders.error = None;
                                cx.notify();
                            }
                        }))
                        .into_any_element()
                })
                .collect();
            let chosen = draft.chats(side);
            for (ix, chat_id) in chosen.iter().copied().enumerate() {
                let remove = pill(
                    ("folder-remove", side_ix * 10_000 + ix),
                    "Remove",
                    Pill::Neutral,
                    true,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(draft) = this.settings.folders.draft.as_mut() {
                            draft.remove(chat_id);
                            cx.notify();
                        }
                    }),
                );
                rows.push(chat_row(chat_id, remove.into_any_element()));
            }
            let picking = folders.picking == Some(side);
            rows.push(
                row()
                    .child(titled(add_label, None).text_color(theme::accent()))
                    .child(pill(
                        ("folder-pick", side_ix),
                        if picking { "Done" } else { "Add" },
                        if picking { Pill::Accent } else { Pill::Neutral },
                        true,
                        cx.listener(move |this, _, window, cx| this.toggle_folder_picker(side, window, cx)),
                    ))
                    .into_any_element(),
            );
            if picking {
                rows.push(
                    row()
                        .child(icon(ic::SEARCH, 15., theme::text_faint()))
                        .child(div().flex_1().min_w_0().child(folders.search.clone()))
                        .into_any_element(),
                );
                let candidates: Vec<i64> = folders
                    .results
                    .clone()
                    .unwrap_or_else(|| recent.clone())
                    .into_iter()
                    .filter(|id| !chosen.contains(id) && store.chats.contains_key(id))
                    .take(12)
                    .collect();
                if candidates.is_empty() {
                    rows.push(row().text_size(px(13.)).text_color(theme::text_faint()).child("No chats to add").into_any_element());
                }
                for (ix, chat_id) in candidates.into_iter().enumerate() {
                    let add = pill(
                        ("folder-add", side_ix * 10_000 + ix),
                        "Add",
                        Pill::Accent,
                        true,
                        cx.listener(move |this, _, _, cx| {
                            let folders = &mut this.settings.folders;
                            if let Some(draft) = folders.draft.as_mut() {
                                draft.add(side, chat_id);
                                folders.error = None;
                                cx.notify();
                            }
                        }),
                    );
                    rows.push(chat_row(chat_id, add.into_any_element()));
                }
            }
            out.push(section(Some(label), rows, Some(note.into())));
        }

        let label = match (busy, draft.id) {
            (true, _) => "Saving…",
            (false, None) => "Create folder",
            (false, Some(_)) => "Save",
        };
        out.push(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(16.))
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(theme::danger())
                        .children(folders.error.clone()),
                )
                .child(pill("folder-cancel", "Cancel", Pill::Neutral, !busy, cx.listener(|this, _, _, cx| {
                    this.settings.folders.reset();
                    this.select_settings_page(Page::Folders, cx);
                })))
                .child(pill("folder-save", label, Pill::Accent, dirty && !busy, cx.listener(|this, _, _, cx| this.save_folder(cx))))
                .into_any_element(),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn work() -> Value {
        json!({
            "@type": "chatFolder",
            "name": {"@type": "chatFolderName", "text": {"@type": "formattedText", "text": "Work", "entities": []}, "animate_custom_emoji": true},
            "icon": {"@type": "chatFolderIcon", "name": "Work"}, "color_id": 3, "is_shareable": true,
            "pinned_chat_ids": [10], "included_chat_ids": [20, 30], "excluded_chat_ids": [40],
            "exclude_muted": true, "exclude_read": false, "exclude_archived": false,
            "include_contacts": false, "include_non_contacts": false, "include_bots": true,
            "include_groups": false, "include_channels": false,
        })
    }

    #[test]
    fn draft_round_trips_and_keeps_what_it_does_not_edit() {
        let draft = Draft::parse(2, &work());
        assert_eq!(draft.name(), "Work");
        assert_eq!(draft.always(), [10, 20, 30]);
        assert_eq!(draft.excluded, [40]);
        assert!(draft.flags[4] && draft.flags[5] && !draft.flags[0]);
        assert_eq!(draft.to_json("Work"), work());

        let renamed = draft.to_json("  Office ");
        assert_eq!(renamed["name"]["text"]["text"], "Office");
        assert_eq!(renamed["icon"]["name"], "Work");
        assert_eq!(renamed["color_id"], 3);
        assert_eq!(renamed["is_shareable"], true);
        assert_eq!(renamed["name"]["animate_custom_emoji"], true);
    }

    #[test]
    fn a_chat_is_on_one_side_only() {
        let mut draft = Draft::parse(2, &work());
        draft.add(Side::Excluded, 10);
        assert_eq!(draft.pinned, Vec::<i64>::new());
        assert_eq!(draft.excluded, [40, 10]);
        draft.add(Side::Included, 40);
        assert_eq!(draft.included, [20, 30, 40]);
        assert_eq!(draft.excluded, [10]);
        draft.remove(20);
        assert_eq!(draft.chats(Side::Included), [30, 40]);
    }

    #[test]
    fn folders_need_a_name_and_something_in_them() {
        let mut draft = Draft::blank();
        assert!(draft.problem("").is_some());
        assert!(draft.problem("Friends").is_some());
        assert!(draft.problem("A name that is too long").is_some());
        draft.flags[2] = true;
        assert_eq!(draft.problem("Friends"), None);
        // Only "leave out" rules is still an empty folder.
        let mut draft = Draft::blank();
        draft.flags[5] = true;
        draft.add(Side::Excluded, 7);
        assert!(draft.problem("Friends").is_some());
        draft.add(Side::Included, 8);
        assert_eq!(draft.problem("Friends"), None);

        let create = draft.save_request("Friends");
        assert_eq!(create["@type"], "createChatFolder");
        assert_eq!(create["folder"]["included_chat_ids"], json!([8]));
        assert_eq!(create["folder"]["@type"], "chatFolder");
        let edit = Draft::parse(5, &work()).save_request("Work");
        assert_eq!(edit["@type"], "editChatFolder");
        assert_eq!(edit["chat_folder_id"], 5);
    }

    #[test]
    fn reordering_swaps_neighbours() {
        assert_eq!(moved(&[2, 3, 4], 0, 1), Some(vec![3, 2, 4]));
        assert_eq!(moved(&[2, 3, 4], 2, -1), Some(vec![2, 4, 3]));
        assert_eq!(moved(&[2, 3, 4], 0, -1), None);
        assert_eq!(moved(&[2, 3, 4], 2, 1), None);
        assert_eq!(reorder_request(&[3, 2])["chat_folder_ids"], json!([3, 2]));
    }

    /// The offline backend keeps folders, their order and their chats.
    #[test]
    fn demo_backend_round_trips() {
        let demo = crate::demo::Demo::new();
        let names = |updates: &[Value]| -> Vec<String> {
            let update = updates.iter().find(|u| u["@type"] == "updateChatFolders").expect("folder list update");
            update["chat_folders"].as_array().unwrap().iter().map(|f| f["name"]["text"]["text"].as_str().unwrap().to_string()).collect()
        };
        let position = |updates: &[Value], chat: i64, folder: i64| -> Option<bool> {
            updates
                .iter()
                .find(|u| u["@type"] == "updateChatPosition" && u["chat_id"] == chat && u["position"]["list"]["chat_folder_id"] == folder)
                .map(|u| u["position"]["order"] != "0")
        };

        let (folder, _) = demo.handle(&json!({"@type": "getChatFolder", "chat_folder_id": 2}));
        let mut draft = Draft::parse(2, &folder);
        assert_eq!(draft.name(), "Work");
        assert_eq!(draft.always(), [10, 20, 30]);

        // Rename, drop one chat, take in another.
        draft.remove(30);
        draft.add(Side::Included, 40);
        let (info, updates) = demo.handle(&draft.save_request("Office"));
        assert_eq!(info["id"], 2);
        assert_eq!(names(&updates), ["Office", "Personal"]);
        assert_eq!(position(&updates, 30, 2), Some(false));
        assert_eq!(position(&updates, 40, 2), Some(true));
        let (folder, _) = demo.handle(&json!({"@type": "getChatFolder", "chat_folder_id": 2}));
        assert_eq!(Draft::parse(2, &folder).always(), [10, 20, 40]);

        let mut new = Draft::blank();
        new.add(Side::Included, 50);
        let (info, updates) = demo.handle(&new.save_request("Home"));
        let id = info["id"].as_i64().unwrap();
        assert!(id > 3);
        assert_eq!(names(&updates), ["Office", "Personal", "Home"]);
        assert_eq!(position(&updates, 50, id), Some(true));

        let (_, updates) = demo.handle(&reorder_request(&[id as i32, 2, 3]));
        assert_eq!(names(&updates), ["Home", "Office", "Personal"]);

        let (answer, updates) = demo.handle(&delete_request(2));
        assert_eq!(answer["@type"], "ok");
        assert_eq!(names(&updates), ["Home", "Personal"]);
        assert_eq!(position(&updates, 10, 2), Some(false));
        assert_eq!(demo.handle(&json!({"@type": "getChatFolder", "chat_folder_id": 2})).0["@type"], "error");
    }
}
