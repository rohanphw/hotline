//! Sidebar multi-select: range clicks, a visible toolbar, and confirmed removal.
//!
//! Clear History and Delete Chat are different requests. `revoke` is sent only
//! when that button was pressed, and only for chats whose TDLib flags allow it.
//! Groups are never left and never passed to `deleteChat`.

use gpui::{AnyElement, Context, SharedString, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{Hotline, widgets::*};
use crate::{
    store::{Auth, ListKey},
    theme::{self, px},
};

const CAP: usize = 100;

#[derive(Clone, Debug)]
pub struct State {
    pub active: bool,
    pub ids: Vec<i64>,
    pub anchor: Option<i64>,
    pub list: ListKey,
    pub searching: bool,
    pub generation: u64,
    pub confirm: Option<Confirm>,
    /// Non-zero while a bundled fanout is in flight. A second submit is ignored.
    pub busy: u64,
}

impl Default for State {
    fn default() -> Self {
        Self {
            active: false,
            ids: Vec::new(),
            anchor: None,
            list: ListKey::Main,
            searching: false,
            generation: 0,
            confirm: None,
            busy: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plane {
    Clear,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Confirm {
    pub plane: Plane,
    pub generation: u64,
    pub list: ListKey,
    pub searching: bool,
    pub snapshot: Vec<i64>,
    /// `deleteChatHistory` with `revoke: false`.
    pub self_ids: Vec<i64>,
    /// Explicit everyone scope. Clear uses history revoke; delete uses `deleteChat`.
    pub all_ids: Vec<i64>,
    pub skipped: Vec<i64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    Open,
    Start,
    Toggle,
    Range,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Mine,
    Everyone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rights {
    pub id: i64,
    pub only_self: bool,
    pub for_all: bool,
    /// Basic group, supergroup, or channel. Never `leaveChat` or `deleteChat`.
    pub group: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadBits {
    pub id: i64,
    pub unread: i32,
    pub marked: bool,
    pub last: Option<i64>,
}

pub fn click_kind(active: bool, platform: bool, shift: bool) -> Click {
    if !active {
        if platform || shift { Click::Start } else { Click::Open }
    } else if shift {
        Click::Range
    } else {
        Click::Toggle
    }
}

pub fn toggle_id(ids: &mut Vec<i64>, id: i64) {
    if let Some(ix) = ids.iter().position(|item| *item == id) {
        ids.remove(ix);
    } else {
        ids.push(id);
    }
}

/// Inclusive range in list order. Unknown endpoints select only the target.
pub fn range_ids(order: &[i64], anchor: i64, target: i64) -> Vec<i64> {
    let Some(a) = order.iter().position(|id| *id == anchor) else { return vec![target] };
    let Some(b) = order.iter().position(|id| *id == target) else { return vec![target] };
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    order[lo..=hi].to_vec()
}

pub fn cap_ids(ids: Vec<i64>) -> (Vec<i64>, bool) {
    if ids.len() <= CAP {
        (ids, false)
    } else {
        (ids.into_iter().take(CAP).collect(), true)
    }
}

pub fn same_set(a: &[i64], b: &[i64]) -> bool {
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort_unstable();
    b.sort_unstable();
    a.dedup();
    b.dedup();
    a == b
}

pub fn pin_moves(pinned: &[i64], id: i64) -> (bool, bool) {
    match pinned.iter().position(|item| *item == id) {
        Some(ix) if pinned.len() > 1 => (ix > 0, ix + 1 < pinned.len()),
        _ => (false, false),
    }
}

pub fn scope_matches(active: bool, list: ListKey, searching: bool, now_list: ListKey, now_searching: bool) -> bool {
    active && list == now_list && searching == now_searching
}

pub fn rights_from_chat(v: &Value) -> Option<Rights> {
    if v["@type"] != "chat" {
        return None;
    }
    let kind = v["type"]["@type"].as_str().unwrap_or("");
    Some(Rights {
        id: v["id"].as_i64().unwrap_or(0),
        only_self: v["can_be_deleted_only_for_self"].as_bool().unwrap_or(false),
        for_all: v["can_be_deleted_for_all_users"].as_bool().unwrap_or(false),
        group: matches!(kind, "chatTypeBasicGroup" | "chatTypeSupergroup"),
    })
}

pub fn allows(plane: Plane, scope: Scope, rights: &Rights) -> bool {
    match (plane, scope) {
        (Plane::Clear, Scope::Mine) => rights.only_self,
        // Revoke is never offered for a basic group, supergroup, or channel.
        (Plane::Clear, Scope::Everyone) => rights.for_all && !rights.group,
        (Plane::Delete, Scope::Mine) => rights.only_self,
        (Plane::Delete, Scope::Everyone) => rights.for_all && !rights.group,
    }
}

pub fn removal_request(plane: Plane, scope: Scope, id: i64) -> Value {
    match (plane, scope) {
        (Plane::Clear, Scope::Mine) => json!({
            "@type": "deleteChatHistory", "chat_id": id, "remove_from_chat_list": false, "revoke": false,
        }),
        (Plane::Clear, Scope::Everyone) => json!({
            "@type": "deleteChatHistory", "chat_id": id, "remove_from_chat_list": false, "revoke": true,
        }),
        (Plane::Delete, Scope::Mine) => json!({
            "@type": "deleteChatHistory", "chat_id": id, "remove_from_chat_list": true, "revoke": false,
        }),
        (Plane::Delete, Scope::Everyone) => json!({"@type": "deleteChat", "chat_id": id}),
    }
}

pub fn archive_request(id: i64, unarchive: bool) -> Value {
    let list = if unarchive { ListKey::Main } else { ListKey::Archive };
    json!({"@type": "addChatToList", "chat_id": id, "chat_list": list.to_json()})
}

/// Mark read only. An already-read chat produces nothing, never an unread toggle.
pub fn read_requests(bits: &ReadBits) -> Vec<Value> {
    let mut out = Vec::new();
    if bits.marked {
        out.push(json!({"@type": "toggleChatIsMarkedAsUnread", "chat_id": bits.id, "is_marked_as_unread": false}));
    }
    if bits.unread > 0 && let Some(last) = bits.last {
        out.push(json!({
            "@type": "viewMessages", "chat_id": bits.id, "message_ids": [last], "force_read": true,
        }));
    }
    out
}

/// One entry per chat. A marked-unread chat that also has unread messages keeps both requests together.
pub fn read_jobs(chats: &[ReadBits]) -> Vec<(i64, Vec<Value>)> {
    chats
        .iter()
        .filter_map(|bits| {
            let requests = read_requests(bits);
            if requests.is_empty() { None } else { Some((bits.id, requests)) }
        })
        .collect()
}

/// Send order stays grouped by chat. Counts are chats, and a chat fails if any of its requests fail.
pub fn chat_results(ok_flags: &[bool]) -> (Vec<usize>, usize, usize) {
    let ok_ix: Vec<usize> = ok_flags.iter().enumerate().filter(|(_, ok)| **ok).map(|(ix, _)| ix).collect();
    let fail = ok_flags.len() - ok_ix.len();
    let ok = ok_ix.len();
    (ok_ix, ok, fail)
}

pub fn split_rights(plane: Plane, rights: &[Rights], failed: &[i64]) -> (Vec<i64>, Vec<i64>, Vec<i64>) {
    let mut mine = Vec::new();
    let mut everyone = Vec::new();
    let mut skipped = failed.to_vec();
    for item in rights {
        let self_ok = allows(plane, Scope::Mine, item);
        let all_ok = allows(plane, Scope::Everyone, item);
        if self_ok {
            mine.push(item.id);
        }
        if all_ok {
            everyone.push(item.id);
        }
        if !self_ok && !all_ok {
            skipped.push(item.id);
        }
    }
    (mine, everyone, skipped)
}

pub fn partial_note(ok: usize, fail: usize, done: &str, failed: &str) -> String {
    if ok == 0 {
        format!("Couldn’t {failed}.")
    } else {
        format!("{done} {ok} of {}. {fail} failed.", ok + fail)
    }
}

const NAME_CAP: usize = 40;
const UNKNOWN_CHAT: &str = "Unknown chat";

/// Visible title. Blank and missing chats stay explicit; long titles stay bounded.
pub fn chat_label(title: Option<&str>) -> String {
    let Some(title) = title.map(str::trim).filter(|text| !text.is_empty()) else {
        return UNKNOWN_CHAT.to_string();
    };
    let mut chars = title.chars();
    let head: String = chars.by_ref().take(NAME_CAP).collect();
    if chars.next().is_some() { format!("{head}…") } else { head }
}

/// Everyone only when the confirmed selection is exactly one private or secret chat,
/// and that chat is the entire everyone set. A mixed selection fails even if `all_ids` has one entry.
pub fn everyone_ready(snapshot: &[i64], all_ids: &[i64], private_chat: impl Fn(i64) -> bool) -> bool {
    snapshot.len() == 1 && all_ids == snapshot && private_chat(snapshot[0])
}

/// Chats that must not be revoked: groups, channels, unknowns, and any bulk everyone set.
/// Chats already listed for the local scope stay there so each count matches that list.
pub fn blocked_ids(
    snapshot: &[i64],
    self_ids: &[i64],
    all_ids: &[i64],
    skipped: &[i64],
    private_chat: impl Fn(i64) -> bool,
) -> Vec<i64> {
    let mut out = Vec::new();
    if !everyone_ready(snapshot, all_ids, &private_chat) {
        for id in all_ids {
            if !self_ids.contains(id) { out.push(*id); }
        }
    }
    for id in skipped {
        if !out.contains(id) { out.push(*id); }
    }
    out
}

pub fn scope_heading(action: &str, count: usize) -> String {
    format!("{action} ({count})")
}

impl Hotline {
    fn selection_live(&self) -> bool {
        self.account_active
            && !self.app_lock.locked
            && self.store.auth == Auth::Ready
            && scope_matches(
                self.chat_selection.active,
                self.chat_selection.list,
                self.chat_selection.searching,
                self.list_key,
                self.results.is_some(),
            )
    }

    pub(super) fn chat_picked(&self, id: i64) -> bool {
        self.selection_live() && self.chat_selection.ids.contains(&id)
    }

    pub(super) fn note_selection_scope(&mut self) {
        if self.chat_selection.active
            && (self.chat_selection.list != self.list_key || self.chat_selection.searching != self.results.is_some())
        {
            self.drop_chat_selection();
        }
    }

    pub(super) fn drop_chat_selection(&mut self) {
        let generation = self.chat_selection.generation.wrapping_add(1);
        let busy = self.chat_selection.busy;
        self.chat_selection = State { generation, busy, ..State::default() };
    }

    pub(super) fn selection_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.chat_selection.confirm.take().is_some() {
            cx.notify();
            return true;
        }
        if self.chat_selection.active {
            self.drop_chat_selection();
            cx.notify();
            return true;
        }
        false
    }

    /// Cmd-click, shift-range, or a plain click while selecting. `true` consumes the click.
    pub(super) fn chat_row_click(&mut self, id: i64, platform: bool, shift: bool, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.account_active || self.app_lock.locked || self.store.auth != Auth::Ready {
            return false;
        }
        self.note_selection_scope();
        match click_kind(self.chat_selection.active, platform, shift) {
            Click::Open => false,
            Click::Start => {
                self.begin_selection(id, cx);
                true
            }
            Click::Toggle => {
                self.selection_toggle(id, cx);
                true
            }
            Click::Range => {
                self.selection_range(id, cx);
                true
            }
        }
    }

    pub(super) fn begin_selection(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.account_active || self.app_lock.locked || self.store.auth != Auth::Ready {
            return;
        }
        if !self.store.chats.contains_key(&id) {
            return;
        }
        self.menu = None;
        self.chat_selection.generation = self.chat_selection.generation.wrapping_add(1);
        self.chat_selection.active = true;
        self.chat_selection.ids = vec![id];
        self.chat_selection.anchor = Some(id);
        self.chat_selection.list = self.list_key;
        self.chat_selection.searching = self.results.is_some();
        self.chat_selection.confirm = None;
        cx.notify();
    }

    pub(super) fn selection_toggle(&mut self, id: i64, cx: &mut Context<Self>) {
        self.note_selection_scope();
        if !self.selection_live() || !self.store.chats.contains_key(&id) {
            return;
        }
        toggle_id(&mut self.chat_selection.ids, id);
        self.chat_selection.anchor = Some(id);
        self.chat_selection.confirm = None;
        if self.chat_selection.ids.is_empty() {
            self.drop_chat_selection();
        }
        cx.notify();
    }

    pub(super) fn selection_range(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.selection_live() {
            return;
        }
        let anchor = self.chat_selection.anchor.unwrap_or(id);
        let order = self.visible_chats().to_vec();
        let (ids, trimmed) = cap_ids(range_ids(&order, anchor, id));
        let ids: Vec<i64> = ids.into_iter().filter(|item| self.store.chats.contains_key(item)).collect();
        if ids.is_empty() {
            return;
        }
        self.chat_selection.ids = ids;
        self.chat_selection.confirm = None;
        if trimmed {
            self.show_notice("Only 100 chats can be selected.", cx);
        }
        cx.notify();
    }

    pub(super) fn pinned_moves(&mut self, id: i64) -> (bool, bool) {
        if self.results.is_some() {
            return (false, false);
        }
        let key = self.list_key;
        let listed = self.store.chat_list(key).to_vec();
        let pinned: Vec<i64> = listed
            .into_iter()
            .filter(|chat_id| self.store.chats.get(chat_id).is_some_and(|chat| chat.is_pinned(key)))
            .collect();
        pin_moves(&pinned, id)
    }

    pub(super) fn selection_archive(&mut self, cx: &mut Context<Self>) {
        let unarchive = self.list_key == ListKey::Archive;
        let ids = self.live_ids();
        if ids.is_empty() {
            return;
        }
        let jobs = ids.iter().copied().map(|id| (id, vec![archive_request(id, unarchive)])).collect();
        let (done, failed) = if unarchive {
            ("Unarchived", "unarchive these chats")
        } else {
            ("Archived", "archive these chats")
        };
        self.fanout(jobs, done, failed, false, cx);
    }

    pub(super) fn selection_mute(&mut self, cx: &mut Context<Self>) {
        let ids = self.live_ids();
        if ids.is_empty() {
            return;
        }
        self.open_chat_alerts(ids, cx);
    }

    pub(super) fn selection_mark_read(&mut self, cx: &mut Context<Self>) {
        let ids = self.live_ids();
        if ids.is_empty() {
            return;
        }
        let bits: Vec<ReadBits> = ids
            .iter()
            .filter_map(|id| {
                let chat = self.store.chats.get(id)?;
                Some(ReadBits {
                    id: *id,
                    unread: chat.unread,
                    marked: chat.marked_unread,
                    last: chat.last.as_ref().map(|message| message.id),
                })
            })
            .collect();
        let jobs = read_jobs(&bits);
        if jobs.is_empty() {
            self.show_notice("Those chats are already read.", cx);
            return;
        }
        self.fanout(jobs, "Marked read", "mark these chats read", false, cx);
    }

    pub(super) fn selection_prepare(&mut self, plane: Plane, cx: &mut Context<Self>) {
        let ids = self.live_ids();
        if ids.is_empty() {
            return;
        }
        let generation = self.chat_selection.generation;
        let list = self.list_key;
        let searching = self.results.is_some();
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut rights = Vec::new();
            let mut failed = Vec::new();
            for id in ids {
                match td.request(json!({"@type": "getChat", "chat_id": id})).await {
                    Ok(value) => match rights_from_chat(&value) {
                        Some(item) if item.id == id => rights.push(item),
                        _ => failed.push(id),
                    },
                    Err(_) => failed.push(id),
                }
            }
            this.update(cx, |this, cx| {
                if !this.account_active || this.app_lock.locked || this.chat_selection.generation != generation {
                    return;
                }
                if this.list_key != list || this.results.is_some() != searching || !same_set(&this.chat_selection.ids, &{
                    let mut all = rights.iter().map(|item| item.id).collect::<Vec<_>>();
                    all.extend(failed.iter().copied());
                    all
                }) {
                    this.show_notice("Selection changed.", cx);
                    return;
                }
                let (self_ids, all_ids, skipped) = split_rights(plane, &rights, &failed);
                if self_ids.is_empty() && all_ids.is_empty() {
                    let verb = if plane == Plane::Clear { "cleared" } else { "deleted" };
                    this.show_notice(format!("Nothing here can be {verb}."), cx);
                    return;
                }
                this.chat_selection.confirm = Some(Confirm {
                    plane,
                    generation,
                    list,
                    searching,
                    snapshot: this.chat_selection.ids.clone(),
                    self_ids,
                    all_ids,
                    skipped,
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn selection_commit(&mut self, scope: Scope, cx: &mut Context<Self>) {
        let Some(confirm) = self.chat_selection.confirm.clone() else { return };
        if !self.account_active || self.app_lock.locked || self.chat_selection.generation != confirm.generation {
            self.chat_selection.confirm = None;
            self.show_notice("Selection is out of date.", cx);
            return;
        }
        if self.list_key != confirm.list || self.results.is_some() != confirm.searching || !same_set(&self.chat_selection.ids, &confirm.snapshot) {
            self.chat_selection.confirm = None;
            self.show_notice("Selection changed.", cx);
            return;
        }
        let ids = match scope {
            Scope::Mine => confirm.self_ids.clone(),
            Scope::Everyone => {
                let private_chat = |id: i64| {
                    self.store.chats.get(&id).is_some_and(|chat| !chat.is_group() && !chat.is_channel())
                };
                if !everyone_ready(&confirm.snapshot, &confirm.all_ids, private_chat) {
                    self.chat_selection.confirm = None;
                    self.show_notice("That scope doesn’t apply to these chats.", cx);
                    return;
                }
                confirm.all_ids.clone()
            }
        };
        if ids.is_empty() {
            self.chat_selection.confirm = None;
            self.show_notice("That scope doesn’t apply to these chats.", cx);
            return;
        }
        let jobs = ids.iter().copied().map(|id| (id, vec![removal_request(confirm.plane, scope, id)])).collect();
        let (done, failed) = match (confirm.plane, scope) {
            (Plane::Clear, Scope::Mine) => ("Cleared for you", "clear these chats for you"),
            (Plane::Clear, Scope::Everyone) => ("Cleared for everyone", "clear these chats for everyone"),
            (Plane::Delete, Scope::Mine) => ("Deleted for you", "delete these chats for you"),
            (Plane::Delete, Scope::Everyone) => ("Deleted for everyone", "delete these chats for everyone"),
        };
        self.chat_selection.confirm = None;
        self.fanout(jobs, done, failed, confirm.plane == Plane::Delete, cx);
    }

    fn live_ids(&mut self) -> Vec<i64> {
        self.note_selection_scope();
        if !self.selection_live() {
            return Vec::new();
        }
        self.chat_selection.ids.iter().copied().filter(|id| self.store.chats.contains_key(id)).collect()
    }

    fn scope_block(slot: u64, action: &str, ids: &[i64], title: &impl Fn(i64) -> Option<String>) -> gpui::Div {
        let heading: SharedString = scope_heading(action, ids.len()).into();
        let mut lines = div().min_w_0().flex().flex_col().gap(px(2.));
        lines = lines.child(div().font_weight(gpui::FontWeight::MEDIUM).text_color(theme::TEXT).child(heading));
        for (ix, id) in ids.iter().copied().enumerate() {
            let name: SharedString = chat_label(title(id).as_deref()).into();
            lines = lines.child(
                div()
                    .id(SharedString::from(format!("sel-confirm-name-{slot}-{ix}")))
                    .min_w_0()
                    .w_full()
                    .whitespace_normal()
                    .child(name),
            );
        }
        lines
    }

    fn fanout(
        &mut self,
        jobs: Vec<(i64, Vec<Value>)>,
        done: &'static str,
        failed: &'static str,
        close_open: bool,
        cx: &mut Context<Self>,
    ) {
        if jobs.is_empty() || self.chat_selection.busy != 0 {
            return;
        }
        self.chat_selection.busy = self.chat_selection.busy.wrapping_add(1).max(1);
        let token = self.chat_selection.busy;
        let generation = self.chat_selection.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut ok_flags = Vec::with_capacity(jobs.len());
            let mut ids = Vec::with_capacity(jobs.len());
            for (id, requests) in jobs {
                let mut chat_ok = true;
                for request in requests {
                    if td.request(request).await.is_err() {
                        chat_ok = false;
                    }
                }
                ids.push(id);
                ok_flags.push(chat_ok);
            }
            let (ok_ix, ok, fail) = chat_results(&ok_flags);
            let ok_ids: Vec<i64> = ok_ix.iter().map(|ix| ids[*ix]).collect();
            this.update(cx, |this, cx| {
                let still = this.chat_selection.busy == token;
                if still {
                    this.chat_selection.busy = 0;
                }
                if !this.account_active || this.app_lock.locked {
                    return;
                }
                if fail > 0 {
                    this.show_notice(partial_note(ok, fail, done, failed), cx);
                }
                if still && this.chat_selection.generation == generation {
                    this.chat_selection.ids.retain(|id| !ok_ids.contains(id));
                    this.chat_selection.confirm = None;
                    if this.chat_selection.ids.is_empty() {
                        this.drop_chat_selection();
                    }
                }
                if close_open && this.store.open.as_ref().is_some_and(|open| ok_ids.contains(&open.chat_id)) {
                    this.close_chat(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_selection_bar(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.selection_live() || self.chat_selection.ids.is_empty() {
            return None;
        }
        let count = self.chat_selection.ids.len();
        let unarchive = self.list_key == ListKey::Archive;
        let archive: SharedString = if unarchive { "Unarchive".into() } else { "Archive".into() };
        let label: SharedString = format!("{count} selected").into();
        let tool = |id, text: SharedString| {
            div()
                .id(id)
                .h(px(26.))
                .px(px(8.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .bg(theme::hexa(0xffffff, 0.06))
                .hover(|s| s.bg(theme::HOVER))
                .child(text)
        };
        Some(
            div()
                .w_full()
                .px(px(12.))
                .pb(px(8.))
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(div().flex_none().text_size(px(12.)).text_color(theme::TEXT_DIM).child(label))
                .child(tool("sel-archive", archive).on_click(cx.listener(|this, _, _, cx| this.selection_archive(cx))))
                .child(tool("sel-mute", "Mute".into()).on_click(cx.listener(|this, _, _, cx| this.selection_mute(cx))))
                .child(tool("sel-read", "Mark Read".into()).on_click(cx.listener(|this, _, _, cx| this.selection_mark_read(cx))))
                .child(tool("sel-clear", "Clear History".into()).on_click(cx.listener(|this, _, _, cx| this.selection_prepare(Plane::Clear, cx))))
                .child(
                    tool("sel-delete", "Delete".into())
                        .text_color(theme::DANGER)
                        .on_click(cx.listener(|this, _, _, cx| this.selection_prepare(Plane::Delete, cx))),
                )
                .child(tool("sel-done", "Done".into()).on_click(cx.listener(|this, _, _, cx| {
                    this.drop_chat_selection();
                    cx.notify();
                })))
                .into_any_element(),
        )
    }

    pub(super) fn render_selection_confirm(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.chat_selection.confirm.clone()?;
        if !self.account_active || self.app_lock.locked || self.chat_selection.generation != confirm.generation {
            self.chat_selection.confirm = None;
            return None;
        }
        let noun = if confirm.plane == Plane::Clear { "Clear history" } else { "Delete chat" };
        let title: SharedString = format!("{noun}?").into();
        let title_of = |id: i64| -> Option<String> {
            self.store.chats.get(&id).map(|chat| chat.title.to_string())
        };
        // Channels count as groups here: deleteChat / revoke is only for one private or secret chat.
        let private_chat = |id: i64| -> bool {
            self.store.chats.get(&id).is_some_and(|chat| !chat.is_group() && !chat.is_channel())
        };
        let everyone = everyone_ready(&confirm.snapshot, &confirm.all_ids, &private_chat);
        let blocked = blocked_ids(&confirm.snapshot, &confirm.self_ids, &confirm.all_ids, &confirm.skipped, &private_chat);
        if confirm.self_ids.is_empty() && !everyone && blocked.is_empty() {
            self.chat_selection.confirm = None;
            return None;
        }
        let mine_action = if confirm.plane == Plane::Clear {
            "Clear for you · history stays for others"
        } else {
            "Delete for you · leaves your list, groups stay joined"
        };
        let all_action = if confirm.plane == Plane::Clear { "Clear for everyone" } else { "Delete for everyone" };
        let mut body = div()
            .id("sel-confirm-body")
            .mt(px(8.))
            .w_full()
            .min_w_0()
            .max_h(px(200.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.))
            .text_size(px(13.))
            .text_color(theme::TEXT_DIM);
        if !confirm.self_ids.is_empty() {
            body = body.child(Self::scope_block(0, mine_action, &confirm.self_ids, &title_of));
        }
        if everyone {
            body = body.child(Self::scope_block(1, all_action, &confirm.all_ids, &title_of));
        }
        if !blocked.is_empty() {
            body = body.child(Self::scope_block(2, "Not allowed", &blocked, &title_of));
        }
        let mut actions = div().mt(px(14.)).w_full().flex().flex_col().gap(px(8.));
        if !confirm.self_ids.is_empty() {
            let label: SharedString = if confirm.plane == Plane::Clear { "Clear for me".into() } else { "Delete for me".into() };
            actions = actions.child(
                primary_button("sel-confirm-me", label, false)
                    .on_click(cx.listener(|this, _, _, cx| this.selection_commit(Scope::Mine, cx))),
            );
        }
        // Destructive scope is a separate control, never the accent primary and never implied by Clear/Delete.
        if everyone {
            let label: SharedString = if confirm.plane == Plane::Clear {
                "Clear for everyone".into()
            } else {
                "Delete for everyone".into()
            };
            actions = actions.child(
                div()
                    .id("sel-confirm-all")
                    .h(px(36.))
                    .w_full()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(theme::DANGER)
                    .border_1()
                    .border_color(theme::EDGE)
                    .hover(|s| s.bg(theme::hexa(0xffffff, 0.06)))
                    .child(label)
                    .on_click(cx.listener(|this, _, _, cx| this.selection_commit(Scope::Everyone, cx))),
            );
        }
        actions = actions.child(
            div()
                .id("sel-confirm-cancel")
                .h(px(36.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(theme::TEXT_DIM)
                .hover(|s| s.bg(theme::hexa(0xffffff, 0.06)))
                .child("Cancel")
                .on_click(cx.listener(|this, _, _, cx| {
                    this.chat_selection.confirm = None;
                    cx.notify();
                })),
        );
        let card = div()
            .w(px(340.))
            .p(px(20.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::RAISED)
            .border_1()
            .border_color(theme::EDGE)
            .shadow_xl()
            .flex()
            .flex_col()
            .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(body)
            .child(actions)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            gpui::deferred(
                div()
                    .absolute()
                    .size_full()
                    .top_0()
                    .left_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::hexa(0x000000, 0.35))
                    .child(card)
                    .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                        this.chat_selection.confirm = None;
                        cx.notify();
                    })),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rights(id: i64, only_self: bool, for_all: bool, group: bool) -> Rights {
        Rights { id, only_self, for_all, group }
    }

    #[test]
    fn clicks_start_toggle_and_range() {
        assert_eq!(click_kind(false, false, false), Click::Open);
        assert_eq!(click_kind(false, true, false), Click::Start);
        assert_eq!(click_kind(false, false, true), Click::Start);
        assert_eq!(click_kind(true, true, false), Click::Toggle);
        assert_eq!(click_kind(true, false, true), Click::Range);
        let mut ids = vec![1, 2];
        toggle_id(&mut ids, 2);
        toggle_id(&mut ids, 3);
        assert_eq!(ids, vec![1, 3]);
        assert_eq!(range_ids(&[10, 20, 30, 40], 40, 20), vec![20, 30, 40]);
        assert_eq!(range_ids(&[10], 99, 10), vec![10]);
        let (capped, trimmed) = cap_ids((0..150).collect());
        assert!(trimmed && capped.len() == 100);
    }

    #[test]
    fn list_switch_drops_a_stale_selection() {
        assert!(scope_matches(true, ListKey::Main, false, ListKey::Main, false));
        assert!(!scope_matches(true, ListKey::Main, false, ListKey::Archive, false));
        assert!(!scope_matches(true, ListKey::Folder(2), false, ListKey::Folder(2), true));
        assert!(!scope_matches(false, ListKey::Main, false, ListKey::Main, false));
    }

    #[test]
    fn flags_split_clear_from_delete_and_never_revoke_implicitly() {
        let private = rights_from_chat(&json!({
            "@type": "chat", "id": 5,
            "type": {"@type": "chatTypePrivate", "user_id": 9},
            "can_be_deleted_only_for_self": true,
            "can_be_deleted_for_all_users": true,
        }))
        .unwrap();
        let group = rights_from_chat(&json!({
            "@type": "chat", "id": 8,
            "type": {"@type": "chatTypeSupergroup", "supergroup_id": 3, "is_channel": false},
            "can_be_deleted_only_for_self": false,
            "can_be_deleted_for_all_users": true,
        }))
        .unwrap();
        assert!(!private.group && group.group);
        assert!(allows(Plane::Delete, Scope::Everyone, &private));
        assert!(!allows(Plane::Delete, Scope::Everyone, &group));
        assert!(allows(Plane::Clear, Scope::Everyone, &private));
        assert!(!allows(Plane::Clear, Scope::Everyone, &group));
        assert!(!allows(Plane::Clear, Scope::Mine, &group));
        let (mine, all, skipped) = split_rights(Plane::Delete, &[private, group], &[4]);
        assert_eq!(mine, vec![5]);
        assert_eq!(all, vec![5]);
        assert_eq!(skipped, vec![4, 8]);
        assert_eq!(removal_request(Plane::Clear, Scope::Mine, 5)["revoke"], false);
        assert_eq!(removal_request(Plane::Clear, Scope::Everyone, 5)["revoke"], true);
        assert_eq!(removal_request(Plane::Clear, Scope::Mine, 5)["remove_from_chat_list"], false);
        assert_eq!(removal_request(Plane::Delete, Scope::Mine, 5)["@type"], "deleteChatHistory");
        assert_eq!(removal_request(Plane::Delete, Scope::Mine, 5)["revoke"], false);
        assert_eq!(removal_request(Plane::Delete, Scope::Mine, 5)["remove_from_chat_list"], true);
        assert_eq!(removal_request(Plane::Delete, Scope::Everyone, 5)["@type"], "deleteChat");
        assert_ne!(removal_request(Plane::Delete, Scope::Mine, 8)["@type"], "leaveChat");
        assert!(rights_from_chat(&json!({"@type": "error"})).is_none());
    }

    #[test]
    fn mark_read_never_sets_unread_and_archive_picks_a_list() {
        let quiet = ReadBits { id: 1, unread: 0, marked: false, last: Some(9) };
        assert!(read_requests(&quiet).is_empty());
        let marked = read_requests(&ReadBits { id: 2, unread: 0, marked: true, last: None });
        assert_eq!(marked.len(), 1);
        assert_eq!(marked[0]["is_marked_as_unread"], false);
        let unread = read_requests(&ReadBits { id: 3, unread: 4, marked: true, last: Some(11) });
        assert_eq!(unread.len(), 2);
        assert!(unread.iter().all(|item| item["@type"] != "toggleChatIsMarkedAsUnread" || item["is_marked_as_unread"] == false));
        assert_eq!(archive_request(7, false)["chat_list"]["@type"], "chatListArchive");
        assert_eq!(archive_request(7, true)["chat_list"]["@type"], "chatListMain");
        assert_eq!(pin_moves(&[4, 5, 6], 4), (false, true));
        assert_eq!(pin_moves(&[4, 5, 6], 6), (true, false));
        assert_eq!(pin_moves(&[4], 4), (false, false));
        let both = [
            ReadBits { id: 3, unread: 4, marked: true, last: Some(11) },
            ReadBits { id: 4, unread: 1, marked: false, last: Some(20) },
        ];
        let jobs = read_jobs(&both);
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].0, 3);
        assert_eq!(jobs[0].1.len(), 2);
        assert_eq!(jobs[0].1[0]["chat_id"], 3);
        assert_eq!(jobs[0].1[1]["chat_id"], 3);
        assert_eq!(jobs[1].0, 4);
        assert_eq!(jobs[1].1.len(), 1);
        assert_eq!(jobs[1].1[0]["chat_id"], 4);
        let (kept, ok, fail) = chat_results(&[false, true]);
        assert_eq!(kept, vec![1]);
        assert_eq!((ok, fail), (1, 1));
        assert_eq!(partial_note(ok, fail, "Marked read", "mark these chats read"), "Marked read 1 of 2. 1 failed.");
        assert_eq!(partial_note(0, 2, "Archived", "archive these chats"), "Couldn’t archive these chats.");
        assert_eq!(partial_note(1, 1, "Archived", "archive these chats"), "Archived 1 of 2. 1 failed.");
        assert!(same_set(&[2, 1, 1], &[1, 2]));
        assert!(!same_set(&[1], &[1, 2]));
    }

    #[test]
    fn mixed_selection_never_offers_everyone() {
        assert_eq!(chat_label(Some("Ada")), "Ada");
        assert_eq!(chat_label(Some("  ")), "Unknown chat");
        assert_eq!(chat_label(None), "Unknown chat");
        let bounded = chat_label(Some("A very long chat title that must stay inside the confirmation card"));
        assert!(bounded.chars().count() <= 41 && bounded.ends_with('…'));
        assert_eq!(scope_heading("Clear for you · history stays for others", 2), "Clear for you · history stays for others (2)");

        let private = rights(5, true, true, false);
        let group = rights(8, false, true, true);
        let (mine, all, skipped) = split_rights(Plane::Clear, &[private, group], &[]);
        assert_eq!(mine, vec![5]);
        assert_eq!(all, vec![5]);
        assert_eq!(skipped, vec![8]);
        let snapshot = [5, 8];
        let known_private = |id: i64| id == 5;
        assert!(!everyone_ready(&snapshot, &all, known_private));
        assert!(everyone_ready(&[5], &[5], known_private));
        assert!(!everyone_ready(&[5], &[5, 5], known_private));
        assert!(!everyone_ready(&[8], &[8], known_private));
        assert_eq!(blocked_ids(&snapshot, &mine, &all, &skipped, known_private), vec![8]);
        assert!(blocked_ids(&[5], &[5], &[5], &[], known_private).is_empty());
    }
}
