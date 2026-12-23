//! Multi-message selection. Quote text selection stays on `Hotline::selection`.
//! An album is one unit: picking any photo or video picks the whole run.
//!
//! Sent messages are acted on only after `getMessageProperties` answers.
//! `forwardMessages` accepts at most 100 ids, so the selection stops there.

use gpui::{AnyElement, Context, FontWeight, SharedString, Window, deferred, div, prelude::*};
use serde_json::json;

use super::{Hotline, Menu, MenuTarget, widgets::*};
use crate::{
    store::{Message, Sending},
    theme::{self, px},
};

/// `forwardMessages` takes at most 100 ids. Delete uses the same cap.
pub(super) const SELECTION_LIMIT: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Bulk {
    chat_id: i64,
    topic: i32,
    epoch: u64,
    anchor: i64,
    ids: Vec<i64>,
    /// Bumped whenever the id set changes, so an older answer cannot land.
    generation: u64,
    known: Vec<Answer>,
    pending: Vec<i64>,
    /// Plan the confirm dialog is showing. Commit cannot grow past it.
    confirm: Option<DeletePlan>,
}

/// Telegram's answer, before the chat's protection is applied again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Answer {
    pub id: i64,
    pub copy: bool,
    pub forward: bool,
    pub delete_all: bool,
    pub delete_self: bool,
}

/// What the open chat allows for one message, after a fresh read.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gate {
    pub id: i64,
    pub unsent: bool,
    pub copy: bool,
    pub forward: bool,
    pub delete_all: bool,
    pub delete_self: bool,
    pub text: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Readiness {
    Ready,
    Pending,
    Failed,
}

/// Delete confirmation. `revoke` is set only when every sent message agrees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum DeletePlan {
    /// One button. `revoke` is the only legal scope.
    One { revoke: bool, ids: Vec<i64>, unsent: Vec<i64> },
    /// Every sent message allows both scopes.
    Choice { ids: Vec<i64>, unsent: Vec<i64> },
    /// Each sent message keeps the scope it actually allows.
    Mixed { for_all: Vec<i64>, for_self: Vec<i64>, unsent: Vec<i64> },
    Empty,
}

impl DeletePlan {
    fn count(&self) -> usize {
        match self {
            DeletePlan::One { ids, unsent, .. } | DeletePlan::Choice { ids, unsent } => ids.len() + unsent.len(),
            DeletePlan::Mixed { for_all, for_self, unsent } => for_all.len() + for_self.len() + unsent.len(),
            DeletePlan::Empty => 0,
        }
    }
}

fn selectable(message: &Message) -> bool {
    !message.is_service()
}

fn same_album(group: &Message, message: &Message) -> bool {
    message.album == group.album
        && message.chat_id == group.chat_id
        && matches!(message.content, crate::store::Content::Photo { .. } | crate::store::Content::Video { gif: false, .. })
}

/// Ids selected together with `id`: the album run, or the message alone.
pub(super) fn group_ids(messages: &[Message], id: i64) -> Vec<i64> {
    let Some(ix) = messages.iter().position(|m| m.id == id) else { return Vec::new() };
    let message = &messages[ix];
    if !selectable(message) {
        return Vec::new();
    }
    if message.album == 0 || !same_album(message, message) {
        return vec![id];
    }
    let start = messages[..ix].iter().rposition(|m| !same_album(message, m)).map_or(0, |i| i + 1);
    let end = messages[ix..].iter().position(|m| !same_album(message, m)).map_or(messages.len(), |i| ix + i);
    messages[start..end].iter().filter(|m| selectable(m)).map(|m| m.id).collect()
}

pub(super) fn toggle_ids(ids: &mut Vec<i64>, messages: &[Message], id: i64) {
    let group = group_ids(messages, id);
    if group.is_empty() {
        return;
    }
    if group.iter().any(|id| ids.contains(id)) {
        ids.retain(|id| !group.contains(id));
    } else {
        for id in group {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
}

/// Messages from the anchor through `id`, with any album that touches that span.
pub(super) fn range_ids(messages: &[Message], anchor: i64, id: i64) -> Vec<i64> {
    let Some(a) = messages.iter().position(|m| m.id == anchor) else { return group_ids(messages, id) };
    let Some(b) = messages.iter().position(|m| m.id == id) else { return Vec::new() };
    let (lo, hi) = (a.min(b), a.max(b));
    let mut ids = Vec::new();
    for message in &messages[lo..=hi] {
        for id in group_ids(messages, message.id) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids.sort_by_key(|id| messages.iter().position(|m| m.id == *id).unwrap_or(usize::MAX));
    ids
}

/// Keep whole albums, and stop at [`SELECTION_LIMIT`].
pub(super) fn cap_ids(ids: &[i64], mut group_of: impl FnMut(i64) -> Vec<i64>) -> Vec<i64> {
    let mut out = Vec::new();
    for id in ids {
        let group = group_of(*id);
        if group.is_empty() || group.iter().any(|member| out.contains(member)) {
            continue;
        }
        if out.len() + group.len() > SELECTION_LIMIT {
            break;
        }
        out.extend(group);
    }
    out
}

/// Sent ids that still need a request. Known and in-flight ids are skipped.
pub(super) fn ids_to_fetch(sent: &[i64], known: &[i64], pending: &[i64]) -> Vec<i64> {
    sent.iter().copied().filter(|id| !known.contains(id) && !pending.contains(id)).collect()
}

pub(super) fn readiness(sent: &[i64], known: &[i64], pending: &[i64]) -> Readiness {
    if sent.iter().any(|id| pending.contains(id)) {
        return Readiness::Pending;
    }
    if sent.iter().any(|id| !known.contains(id)) {
        return Readiness::Failed;
    }
    Readiness::Ready
}

/// Clipboard body in history order. Protected chats copy nothing.
pub(super) fn join_copy<'a>(protected: bool, parts: impl Iterator<Item = &'a str>) -> Option<String> {
    if protected {
        return None;
    }
    let lines: Vec<&str> = parts.filter(|line| !line.is_empty()).collect();
    if lines.is_empty() { None } else { Some(lines.join("\n")) }
}

pub(super) fn delete_plan(gates: &[Gate]) -> DeletePlan {
    let mut unsent = Vec::new();
    let mut sent = Vec::new();
    for gate in gates {
        if gate.unsent {
            unsent.push(gate.id);
        } else if gate.delete_all || gate.delete_self {
            sent.push(*gate);
        }
    }
    if sent.is_empty() && unsent.is_empty() {
        return DeletePlan::Empty;
    }
    if sent.is_empty() {
        return DeletePlan::One { revoke: true, ids: Vec::new(), unsent };
    }
    let all_both = sent.iter().all(|g| g.delete_all && g.delete_self);
    if all_both {
        return DeletePlan::Choice { ids: sent.iter().map(|g| g.id).collect(), unsent };
    }
    let all_everyone = sent.iter().all(|g| g.delete_all);
    let all_self = sent.iter().all(|g| g.delete_self && !g.delete_all);
    if all_everyone {
        return DeletePlan::One { revoke: true, ids: sent.iter().map(|g| g.id).collect(), unsent };
    }
    if all_self {
        return DeletePlan::One { revoke: false, ids: sent.iter().map(|g| g.id).collect(), unsent };
    }
    let mut for_all = Vec::new();
    let mut for_self = Vec::new();
    for gate in sent {
        if gate.delete_all {
            for_all.push(gate.id);
        } else {
            for_self.push(gate.id);
        }
    }
    DeletePlan::Mixed { for_all, for_self, unsent }
}

struct Scope {
    for_all: Vec<i64>,
    for_self: Vec<i64>,
    both: Vec<i64>,
    unsent: Vec<i64>,
}

fn scope_of(plan: &DeletePlan) -> Scope {
    match plan {
        DeletePlan::One { revoke: true, ids, unsent } => Scope { for_all: ids.clone(), for_self: Vec::new(), both: Vec::new(), unsent: unsent.clone() },
        DeletePlan::One { revoke: false, ids, unsent } => Scope { for_all: Vec::new(), for_self: ids.clone(), both: Vec::new(), unsent: unsent.clone() },
        DeletePlan::Choice { ids, unsent } => Scope { for_all: Vec::new(), for_self: Vec::new(), both: ids.clone(), unsent: unsent.clone() },
        DeletePlan::Mixed { for_all, for_self, unsent } => {
            Scope { for_all: for_all.clone(), for_self: for_self.clone(), both: Vec::new(), unsent: unsent.clone() }
        }
        DeletePlan::Empty => Scope { for_all: Vec::new(), for_self: Vec::new(), both: Vec::new(), unsent: Vec::new() },
    }
}

fn still(now: &[Gate], id: i64, for_everyone: bool) -> bool {
    now.iter().any(|gate| gate.id == id && !gate.unsent && if for_everyone { gate.delete_all } else { gate.delete_self })
}

/// Ids the dialog offered that still have that exact scope. A message that gains the other scope stays where the user put it.
pub(super) fn batches_within(shown: &DeletePlan, now: &[Gate], revoke: Option<bool>) -> Option<Vec<(bool, Vec<i64>)>> {
    let shown = scope_of(shown);
    let keep = |ids: &[i64], for_everyone: bool| ids.iter().copied().filter(|id| still(now, *id, for_everyone)).collect::<Vec<_>>();
    let mut batches = Vec::new();
    match revoke {
        Some(true) => {
            if shown.for_all.is_empty() && shown.both.is_empty() {
                return None;
            }
            let ids = keep(&shown.for_all.iter().chain(shown.both.iter()).copied().collect::<Vec<_>>(), true);
            if !ids.is_empty() {
                batches.push((true, ids));
            }
        }
        Some(false) => {
            if shown.for_self.is_empty() && shown.both.is_empty() {
                return None;
            }
            let ids = keep(&shown.for_self.iter().chain(shown.both.iter()).copied().collect::<Vec<_>>(), false);
            if !ids.is_empty() {
                batches.push((false, ids));
            }
        }
        None => {
            if !shown.both.is_empty() || (shown.for_all.is_empty() && shown.for_self.is_empty()) {
                return None;
            }
            let all = keep(&shown.for_all, true);
            let me = keep(&shown.for_self, false);
            if !all.is_empty() {
                batches.push((true, all));
            }
            if !me.is_empty() {
                batches.push((false, me));
            }
        }
    }
    let unsent: Vec<i64> = shown.unsent.iter().copied().filter(|id| now.iter().any(|gate| gate.id == *id && gate.unsent)).collect();
    if !unsent.is_empty() {
        batches.push((true, unsent));
    }
    (!batches.is_empty()).then_some(batches)
}

fn place(open: &crate::store::OpenChat) -> (i64, i32, u64) {
    (open.chat_id, open.thread.as_ref().map(|t| t.topic).unwrap_or(0), open.epoch)
}

fn held(open: &crate::store::OpenChat, message: &Message) -> bool {
    open.chat_id == message.chat_id && open.thread.as_ref().is_none_or(|t| t.holds(message))
}

/// Ids still on screen. `None` when the chat, topic, or history window moved, or nothing is left.
pub(super) fn live_ids(bulk: &Bulk, chat: i64, topic: i32, epoch: u64, present: impl Fn(i64) -> bool) -> Option<Vec<i64>> {
    if bulk.chat_id != chat || bulk.topic != topic || bulk.epoch != epoch {
        return None;
    }
    let ids: Vec<i64> = bulk.ids.iter().copied().filter(|id| present(*id)).collect();
    (!ids.is_empty()).then_some(ids)
}

impl Hotline {
    fn bulk_ref(&self) -> Option<&Bulk> {
        let bulk = self.bulk.as_ref()?;
        let open = self.store.open.as_ref()?;
        let (chat, topic, epoch) = place(open);
        (bulk.chat_id == chat && bulk.topic == topic && bulk.epoch == epoch).then_some(bulk)
    }

    pub(super) fn bulk_live(&self) -> bool {
        self.bulk_ref().is_some_and(|b| !b.ids.is_empty())
    }

    pub(super) fn bulk_has(&self, id: i64) -> bool {
        self.bulk_ref().is_some_and(|b| b.ids.contains(&id))
    }

    /// Drop a selection that belongs to another chat, topic, or history window.
    pub(super) fn bulk_sync(&mut self) {
        let Some(mut bulk) = self.bulk.clone() else { return };
        let Some(open) = &self.store.open else {
            self.bulk = None;
            return;
        };
        let (chat, topic, epoch) = place(open);
        let Some(ids) = live_ids(&bulk, chat, topic, epoch, |id| {
            open.messages.iter().any(|m| m.id == id && held(open, m) && selectable(m))
        }) else {
            self.bulk = None;
            return;
        };
        if ids != bulk.ids {
            bulk.ids = ids;
            bulk.confirm = None;
            bulk.known.retain(|answer| bulk.ids.contains(&answer.id));
            bulk.pending.retain(|id| bulk.ids.contains(id));
            self.bulk = Some(bulk);
        }
    }

    pub(super) fn bulk_escape(&mut self) -> bool {
        let Some(bulk) = self.bulk.as_mut() else { return false };
        if bulk.confirm.take().is_some() {
            return true;
        }
        self.bulk = None;
        true
    }

    fn bulk_apply_ids(&mut self, messages: &[Message], ids: Vec<i64>) -> bool {
        let capped = cap_ids(&ids, |id| group_ids(messages, id));
        let trimmed = capped.len() < ids.len();
        let Some(bulk) = self.bulk.as_mut() else { return trimmed };
        if bulk.ids != capped {
            let removed = bulk.ids.iter().any(|id| !capped.contains(id));
            bulk.ids = capped;
            bulk.confirm = None;
            bulk.known.retain(|answer| bulk.ids.contains(&answer.id));
            if removed {
                bulk.generation += 1;
                bulk.pending.clear();
            } else {
                bulk.pending.retain(|id| bulk.ids.contains(id));
            }
        }
        trimmed
    }

    pub(super) fn bulk_begin(&mut self, id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        self.selection = None;
        let Some(open) = &self.store.open else { return };
        let ids = cap_ids(&group_ids(&open.messages, id), |member| group_ids(&open.messages, member));
        if ids.is_empty() {
            return;
        }
        let (chat_id, topic, epoch) = place(open);
        let anchor = ids[0];
        self.bulk = Some(Bulk {
            chat_id,
            topic,
            epoch,
            anchor,
            ids,
            generation: 1,
            known: Vec::new(),
            pending: Vec::new(),
            confirm: None,
        });
        self.bulk_fetch(cx);
        cx.notify();
    }

    /// Click, command-click, or shift-click. Returns whether the click was selection.
    pub(super) fn bulk_click(&mut self, id: i64, platform: bool, shift: bool, cx: &mut Context<Self>) -> bool {
        if !self.bulk_live() {
            if !platform && !shift {
                return false;
            }
            let before = self.bulk.is_some();
            self.bulk_begin(id, cx);
            return self.bulk.is_some() || before;
        }
        let Some(open) = &self.store.open else { return false };
        let messages = open.messages.clone();
        let Some(anchor) = self.bulk.as_ref().map(|b| b.anchor) else { return false };
        let mut ids = self.bulk.as_ref().map(|b| b.ids.clone()).unwrap_or_default();
        if shift {
            ids = range_ids(&messages, anchor, id);
        } else {
            toggle_ids(&mut ids, &messages, id);
        }
        if ids.is_empty() {
            self.bulk = None;
            cx.notify();
            return true;
        }
        let trimmed = self.bulk_apply_ids(&messages, ids);
        self.bulk_fetch(cx);
        if trimmed {
            self.show_notice("Only 100 messages can be selected.", cx);
        }
        cx.notify();
        true
    }

    /// Right-click while selecting adds the message (and its album) and opens the action menu.
    pub(super) fn present_bulk_menu(
        &mut self,
        id: i64,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.bulk_live() {
            return false;
        }
        let Some(open) = &self.store.open else { return false };
        let (chat, epoch) = (open.chat_id, open.epoch);
        let messages = open.messages.clone();
        if self.bulk.as_ref().is_some_and(|bulk| !bulk.ids.contains(&id)) {
            let mut ids = self.bulk.as_ref().map(|b| b.ids.clone()).unwrap_or_default();
            toggle_ids(&mut ids, &messages, id);
            let trimmed = self.bulk_apply_ids(&messages, ids);
            if trimmed {
                self.show_notice("Only 100 messages can be selected.", cx);
            }
        }
        self.bulk_fetch(cx);
        if !self.bulk_has(id) {
            return false;
        }
        let actions = self.bulk_action_rows();
        let fallback = Menu { position, target: MenuTarget::Message(id) };
        use super::native_menu::{self, Item};
        let mut items = Vec::new();
        for (key, title, symbol, _) in &actions {
            let mut item = Item::new(key, *title, symbol);
            if *key == "copy" {
                item = item.shortcut("c");
            }
            if *key == "delete" {
                items.push(Item::separator());
                item = item.destructive();
            }
            items.push(item);
        }
        if !native_menu::popup(window, cx, items, move |this, key, window, cx| {
            if !this.store.window_is(chat, epoch) || !this.bulk_has(id) {
                return;
            }
            this.bulk_dispatch(key, window, cx);
        }) {
            self.menu = Some(fallback);
            cx.notify();
        }
        true
    }

    fn bulk_fetch(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        let (chat, epoch) = (open.chat_id, open.epoch);
        let Some(bulk) = self.bulk.as_ref() else { return };
        if bulk.chat_id != chat || bulk.epoch != epoch {
            return;
        }
        let generation = bulk.generation;
        let sent: Vec<i64> = open
            .messages
            .iter()
            .filter(|m| bulk.ids.contains(&m.id) && held(open, m) && m.sending == Sending::Sent)
            .map(|m| m.id)
            .collect();
        let known: Vec<i64> = bulk.known.iter().map(|answer| answer.id).collect();
        let need = ids_to_fetch(&sent, &known, &bulk.pending);
        if need.is_empty() {
            return;
        }
        if let Some(bulk) = self.bulk.as_mut() {
            bulk.pending.extend(need.iter().copied());
        }
        for id in need {
            let response = self.store.td.request(json!({
                "@type": "getMessageProperties", "chat_id": chat, "message_id": id,
            }));
            cx.spawn(async move |this, cx| {
                let found = response.await.ok();
                this.update(cx, |this, cx| {
                    let answer = found.as_ref().and_then(|found| {
                        let message = this.store.find_message(id).filter(|m| m.chat_id == chat && m.sending == Sending::Sent)?;
                        let props = this.secret_props(chat, this.props_from(found, message));
                        Some(Answer {
                            id,
                            copy: props.copy,
                            forward: props.forward,
                            delete_all: props.delete_all,
                            delete_self: props.delete_self,
                        })
                    });
                    let Some(bulk) = this.bulk.as_mut() else { return };
                    if bulk.chat_id != chat || bulk.epoch != epoch || bulk.generation != generation || !bulk.ids.contains(&id) {
                        return;
                    }
                    bulk.pending.retain(|pending| *pending != id);
                    if let Some(answer) = answer {
                        bulk.known.retain(|known| known.id != id);
                        bulk.known.push(answer);
                    }
                    if this.menu.is_some() || this.bulk.as_ref().is_some_and(|b| b.confirm.is_some()) {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
        }
    }

    fn bulk_readiness(&self) -> Readiness {
        let Some(bulk) = self.bulk_ref() else { return Readiness::Failed };
        let Some(open) = &self.store.open else { return Readiness::Failed };
        let sent: Vec<i64> = open
            .messages
            .iter()
            .filter(|m| bulk.ids.contains(&m.id) && held(open, m) && m.sending == Sending::Sent)
            .map(|m| m.id)
            .collect();
        let known: Vec<i64> = bulk.known.iter().map(|answer| answer.id).collect();
        readiness(&sent, &known, &bulk.pending)
    }

    pub(super) fn bulk_action_rows(&self) -> Vec<(&'static str, &'static str, &'static str, &'static str)> {
        let cancel = ("clear-selection", "Cancel", "xmark.circle", ic::CLOSE);
        let row = match self.bulk_readiness() {
            Readiness::Pending => vec![("pending", "Checking permissions…", "clock", ic::CLOCK), cancel],
            Readiness::Failed => vec![("pending", "Permissions unavailable", "exclamationmark.circle", ic::ALERT), cancel],
            Readiness::Ready => {
                let gates = self.bulk_gates();
                let protected = self.bulk_protected();
                let copy = !protected && gates.iter().any(|g| g.copy && g.text);
                let forward = gates.iter().any(|g| g.forward);
                let delete = delete_plan(&gates) != DeletePlan::Empty;
                let mut rows = Vec::new();
                if copy {
                    rows.push(("copy", "Copy", "doc.on.doc", ic::COPY));
                }
                if forward {
                    rows.push(("forward", "Forward", "arrowshape.turn.up.right", ic::FORWARD));
                }
                if delete {
                    rows.push(("delete", "Delete", "trash", ic::TRASH));
                }
                rows.push(cancel);
                rows
            }
        };
        row
    }

    pub(super) fn bulk_dispatch(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.bulk_action_rows().iter().any(|row| row.0 == key) {
            return;
        }
        self.menu = None;
        match key {
            "copy" => self.bulk_copy(cx),
            "forward" => self.bulk_forward(window, cx),
            "delete" => self.bulk_ask_delete(cx),
            "clear-selection" => {
                self.bulk = None;
                cx.notify();
            }
            _ => cx.notify(),
        }
    }

    /// ⌘C while messages are selected and no quote range is active.
    pub(super) fn bulk_copy_key(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.bulk_live() {
            return false;
        }
        self.bulk_copy(cx);
        true
    }

    fn bulk_protected(&self) -> bool {
        let Some(bulk) = self.bulk_ref() else { return true };
        self.store.chats.get(&bulk.chat_id).is_some_and(|c| c.protected)
    }

    fn bulk_refuse_until_known(&mut self, cx: &mut Context<Self>) -> bool {
        match self.bulk_readiness() {
            Readiness::Ready => false,
            Readiness::Pending => {
                self.show_notice("Still checking what these messages allow.", cx);
                true
            }
            Readiness::Failed => {
                self.show_notice("Couldn’t check what these messages allow.", cx);
                true
            }
        }
    }

    /// Gates for messages whose properties have arrived. Missing answers are omitted.
    fn bulk_gates(&self) -> Vec<Gate> {
        let Some(bulk) = self.bulk_ref() else { return Vec::new() };
        let Some(open) = &self.store.open else { return Vec::new() };
        let protected = self.store.chats.get(&open.chat_id).is_some_and(|c| c.protected);
        let mut gates = Vec::new();
        for message in &open.messages {
            if !bulk.ids.contains(&message.id) || !held(open, message) {
                continue;
            }
            if message.sending != Sending::Sent {
                gates.push(Gate {
                    id: message.id,
                    unsent: true,
                    copy: false,
                    forward: false,
                    delete_all: true,
                    delete_self: false,
                    text: !message.copy_text().is_empty(),
                });
                continue;
            }
            let Some(answer) = bulk.known.iter().find(|answer| answer.id == message.id) else { continue };
            let saved = message.can_be_saved && !protected;
            gates.push(Gate {
                id: message.id,
                unsent: false,
                copy: answer.copy && saved,
                forward: answer.forward && saved,
                delete_all: answer.delete_all,
                delete_self: answer.delete_self,
                text: !message.copy_text().is_empty(),
            });
        }
        gates
    }

    fn bulk_copy(&mut self, cx: &mut Context<Self>) {
        self.bulk_sync();
        if self.bulk_refuse_until_known(cx) {
            return;
        }
        let protected = self.bulk_protected();
        let Some(open) = &self.store.open else { return };
        let chat_ok = self.bulk_ref().is_some_and(|b| b.chat_id == open.chat_id && b.epoch == open.epoch);
        if !chat_ok {
            self.show_notice("Selection is out of date.", cx);
            return;
        }
        let gates = self.bulk_gates();
        let lines: Vec<String> = open
            .messages
            .iter()
            .filter(|m| gates.iter().any(|g| g.id == m.id && g.copy && g.text))
            .map(|m| m.copy_text().to_string())
            .filter(|line| !line.is_empty())
            .collect();
        match join_copy(protected, lines.iter().map(String::as_str)) {
            Some(text) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                self.menu = None;
                cx.notify();
            }
            None => self.show_notice(if protected { "This chat’s messages can’t be copied." } else { "Nothing here can be copied." }, cx),
        }
    }

    fn bulk_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bulk_sync();
        if self.bulk_refuse_until_known(cx) {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let Some(bulk) = self.bulk_ref() else {
            self.show_notice("Selection is out of date.", cx);
            return;
        };
        if bulk.chat_id != open.chat_id || bulk.epoch != open.epoch {
            self.show_notice("Selection is out of date.", cx);
            return;
        }
        let ids: Vec<i64> = self.bulk_gates().into_iter().filter(|g| g.forward).map(|g| g.id).collect();
        if ids.is_empty() {
            self.show_notice("Nothing here can be forwarded.", cx);
            return;
        }
        self.menu = None;
        self.start_forward_many(ids, window, cx);
    }

    fn bulk_ask_delete(&mut self, cx: &mut Context<Self>) {
        self.bulk_sync();
        if self.bulk_refuse_until_known(cx) {
            return;
        }
        let plan = delete_plan(&self.bulk_gates());
        if plan == DeletePlan::Empty {
            self.show_notice("Those messages can’t be deleted.", cx);
            return;
        }
        if let Some(bulk) = self.bulk.as_mut() {
            bulk.confirm = Some(plan);
        }
        self.menu = None;
        cx.notify();
    }

    /// The button the user pressed. `revoke` is `None` for a mixed-scope confirm.
    fn bulk_commit_delete(&mut self, revoke: Option<bool>, cx: &mut Context<Self>) {
        self.bulk_sync();
        if self.bulk_refuse_until_known(cx) {
            if let Some(bulk) = self.bulk.as_mut() {
                bulk.confirm = None;
            }
            return;
        }
        let Some(open) = &self.store.open else { return };
        let Some(bulk) = self.bulk_ref() else {
            self.show_notice("Selection is out of date.", cx);
            return;
        };
        if !self.store.window_is(bulk.chat_id, bulk.epoch) || bulk.topic != place(open).1 {
            self.bulk = None;
            self.show_notice("Selection is out of date.", cx);
            return;
        }
        let Some(shown) = bulk.confirm.clone() else { return };
        let now = self.bulk_gates();
        let chat_id = bulk.chat_id;
        let Some(batches) = batches_within(&shown, &now, revoke) else {
            if let Some(bulk) = self.bulk.as_mut() {
                bulk.confirm = None;
            }
            self.show_notice("Those messages can’t be deleted.", cx);
            return;
        };
        for (revoke, ids) in batches {
            self.request_logged(
                json!({"@type": "deleteMessages", "chat_id": chat_id, "message_ids": ids, "revoke": revoke}),
                cx,
            );
        }
        self.bulk = None;
        cx.notify();
    }

    pub(super) fn render_bulk_confirm(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let plan = self.bulk_ref().and_then(|b| b.confirm.clone())?;
        if plan == DeletePlan::Empty {
            self.bulk.as_mut().map(|b| b.confirm = None);
            return None;
        }
        let n = plan.count();
        let title: SharedString = if n == 1 { "Delete message?".into() } else { format!("Delete {n} messages?").into() };
        let mut actions = div().mt(px(16.)).w_full().flex().flex_col().gap(px(8.));
        match &plan {
            DeletePlan::Choice { .. } => {
                actions = actions
                    .child(
                        primary_button("bulk-delete-me", "Delete for me", false)
                            .on_click(cx.listener(|this, _, _, cx| this.bulk_commit_delete(Some(false), cx))),
                    )
                    .child(
                        primary_button("bulk-delete-all", "Delete for everyone", false)
                            .on_click(cx.listener(|this, _, _, cx| this.bulk_commit_delete(Some(true), cx))),
                    );
            }
            DeletePlan::One { revoke, .. } => {
                let revoke = *revoke;
                let label: SharedString = if revoke { "Delete for everyone".into() } else { "Delete for me".into() };
                actions = actions.child(
                    primary_button("bulk-delete-one", label, false)
                        .on_click(cx.listener(move |this, _, _, cx| this.bulk_commit_delete(Some(revoke), cx))),
                );
            }
            DeletePlan::Mixed { .. } => {
                actions = actions.child(
                    primary_button("bulk-delete-mixed", "Delete", false)
                        .on_click(cx.listener(|this, _, _, cx| this.bulk_commit_delete(None, cx))),
                );
            }
            DeletePlan::Empty => {}
        }
        actions = actions.child(
            div()
                .id("bulk-delete-cancel")
                .h(px(36.))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(theme::text_dim())
                .hover(|s| s.bg(theme::overlay(0.06)))
                .child("Cancel")
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(bulk) = this.bulk.as_mut() {
                        bulk.confirm = None;
                    }
                    cx.notify();
                })),
        );
        let detail: SharedString = match &plan {
            DeletePlan::Mixed { .. } => "Each message is deleted only where you’re allowed to.".into(),
            DeletePlan::One { revoke: false, .. } => "This only removes them for you.".into(),
            _ => "This can’t be undone.".into(),
        };
        let card = div()
            .w(px(320.))
            .p(px(20.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .flex()
            .flex_col()
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().mt(px(6.)).text_size(px(13.)).text_color(theme::text_dim()).child(detail))
            .child(actions)
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation());
        Some(
            deferred(
                div()
                    .absolute()
                    .size_full()
                    .top_0()
                    .left_0()
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(theme::scrim())
                    .child(card),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn messages(rows: &[(i64, &str, &str)]) -> Vec<Message> {
        let mut store = crate::store::Store::new(crate::td::Td::start_demo().0);
        rows.iter()
            .map(|(id, album, kind)| {
                store.parse_message(&json!({
                    "id": id, "chat_id": 5, "media_album_id": album,
                    "content": {"@type": kind, "text": {"text": "hi"}, "photo": {"sizes": []}},
                }))
            })
            .collect()
    }

    fn sample() -> Bulk {
        Bulk {
            chat_id: 5,
            topic: 1,
            epoch: 3,
            anchor: 1,
            ids: vec![1, 2],
            generation: 1,
            known: Vec::new(),
            pending: Vec::new(),
            confirm: None,
        }
    }

    #[test]
    fn album_toggles_as_one_unit() {
        let album = messages(&[(1, "0", "messageText"), (2, "9", "messagePhoto"), (3, "9", "messageVideo"), (4, "9", "messagePhoto"), (5, "0", "messageText")]);
        assert_eq!(group_ids(&album, 3), vec![2, 3, 4]);
        let mut ids = vec![1];
        toggle_ids(&mut ids, &album, 4);
        assert_eq!(ids, vec![1, 2, 3, 4]);
        toggle_ids(&mut ids, &album, 2);
        assert_eq!(ids, vec![1]);
        let docs = messages(&[(1, "9", "messageDocument"), (2, "9", "messageDocument")]);
        assert_eq!(group_ids(&docs, 1), vec![1]);
    }

    #[test]
    fn shift_range_pulls_in_a_touching_album() {
        let messages = messages(&[(1, "4", "messagePhoto"), (2, "4", "messagePhoto"), (3, "0", "messageText"), (4, "0", "messageText")]);
        assert_eq!(range_ids(&messages, 4, 3), vec![3, 4]);
        assert_eq!(range_ids(&messages, 4, 2), vec![1, 2, 3, 4]);
    }

    #[test]
    fn selection_stops_at_the_forward_limit_without_splitting_an_album() {
        let mut rows = Vec::new();
        for id in 1..=102 {
            rows.push((id, "0", "messageText"));
        }
        let messages = messages(&rows);
        let ids: Vec<i64> = (1..=102).collect();
        let capped = cap_ids(&ids, |id| group_ids(&messages, id));
        assert_eq!(capped.len(), SELECTION_LIMIT);
        assert_eq!(capped[0], 1);
        assert_eq!(*capped.last().unwrap(), 100);
        let mut with_album: Vec<i64> = (10..10 + SELECTION_LIMIT as i64 - 1).collect();
        with_album.push(1);
        let capped = cap_ids(&with_album, |id| if id == 1 { vec![1, 2] } else { vec![id] });
        assert_eq!(capped.len(), SELECTION_LIMIT - 1);
        assert!(!capped.contains(&1) && !capped.contains(&2));
    }

    #[test]
    fn fetch_is_deduped_and_actions_wait_until_every_answer() {
        assert_eq!(ids_to_fetch(&[1, 2, 3], &[1], &[2]), vec![3]);
        assert!(ids_to_fetch(&[1], &[1], &[]).is_empty());
        assert_eq!(readiness(&[1, 2], &[1], &[2]), Readiness::Pending);
        assert_eq!(readiness(&[1, 2], &[1], &[]), Readiness::Failed);
        assert_eq!(readiness(&[1, 2], &[2, 1], &[]), Readiness::Ready);
        assert_eq!(readiness(&[], &[], &[]), Readiness::Ready);
    }

    #[test]
    fn protected_chat_copies_nothing() {
        assert_eq!(join_copy(true, ["secret"].into_iter()), None);
        assert_eq!(join_copy(false, ["", "a", "b"].into_iter()).as_deref(), Some("a\nb"));
        assert_eq!(join_copy(false, [""].into_iter()), None);
    }

    #[test]
    fn delete_plan_keeps_the_allowed_scope() {
        let gate = |id, unsent, all, self_| Gate { id, unsent, copy: true, forward: true, delete_all: all, delete_self: self_, text: true };
        assert!(matches!(delete_plan(&[gate(1, false, true, true), gate(2, false, true, true)]), DeletePlan::Choice { .. }));
        assert_eq!(delete_plan(&[gate(1, false, false, true)]), DeletePlan::One { revoke: false, ids: vec![1], unsent: vec![] });
        assert_eq!(
            delete_plan(&[gate(1, false, true, false), gate(2, true, false, false)]),
            DeletePlan::One { revoke: true, ids: vec![1], unsent: vec![2] }
        );
        match delete_plan(&[gate(1, false, true, false), gate(2, false, false, true), gate(3, false, false, false)]) {
            DeletePlan::Mixed { for_all, for_self, unsent } => {
                assert_eq!(for_all, vec![1]);
                assert_eq!(for_self, vec![2]);
                assert!(unsent.is_empty());
            }
            other => panic!("mixed, got {other:?}"),
        }
        assert_eq!(delete_plan(&[gate(1, false, false, false)]), DeletePlan::Empty);
    }

    #[test]
    fn confirm_does_not_grow_after_it_is_shown() {
        let gate = |id, all, self_| Gate { id, unsent: false, copy: false, forward: false, delete_all: all, delete_self: self_, text: false };
        let shown = delete_plan(&[gate(1, true, false), gate(2, false, true)]);
        let wider = [gate(1, true, false), gate(2, true, true), gate(3, true, true)];
        let batches = batches_within(&shown, &wider, None).unwrap();
        assert_eq!(batches, vec![(true, vec![1]), (false, vec![2])]);
        let choice = delete_plan(&[gate(1, true, true), gate(2, true, true)]);
        let only_all = [gate(1, true, false), gate(2, true, false)];
        assert!(batches_within(&choice, &only_all, Some(false)).is_none());
        assert_eq!(batches_within(&choice, &only_all, Some(true)).unwrap(), vec![(true, vec![1, 2])]);
        let lost = [gate(1, true, false), gate(2, true, false)];
        assert_eq!(batches_within(&shown, &lost, None).unwrap(), vec![(true, vec![1])]);
    }

    #[test]
    fn stale_selection_clears_when_the_window_moves() {
        let bulk = sample();
        assert!(live_ids(&bulk, 5, 1, 4, |_| true).is_none());
        assert!(live_ids(&bulk, 9, 1, 3, |_| true).is_none());
        assert!(live_ids(&bulk, 5, 2, 3, |_| true).is_none());
        assert_eq!(live_ids(&bulk, 5, 1, 3, |id| id == 2).as_deref(), Some(&[2][..]));
        assert!(live_ids(&bulk, 5, 1, 3, |_| false).is_none());
    }
}
