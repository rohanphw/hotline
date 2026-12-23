//! Recent calls: the account's one-to-one call records, newest first, with a
//! missed-only filter, calling back, and clearing them after a confirmation.
//!
//! Replies carry an epoch and the TDLib client they were asked of, and are
//! dropped when the sheet, filter, account or lock state has moved on.

use std::sync::Arc;

use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*};
use serde_json::{Value, json};

use super::Hotline;
use super::convo::overlay::dialog_row;
use super::widgets::{avatar, ic, icon, icon_button, tab_button};
use crate::{
    store::{Auth, ChatKind, Sender},
    theme::{self, px},
    util,
};

/// Call records fetched per request.
const PAGE: i32 = 50;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Screen {
    #[default]
    Closed,
    List,
    /// "Clear call history?" over the list.
    Confirm,
}

/// How a call went, from our side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Outgoing,
    Incoming,
    /// Incoming, never answered.
    Missed,
    /// Incoming, turned down.
    Declined,
    /// Outgoing, never answered.
    Cancelled,
}

impl Outcome {
    fn label(self, video: bool) -> &'static str {
        match (self, video) {
            (Outcome::Outgoing, false) => "Outgoing call",
            (Outcome::Outgoing, true) => "Outgoing video call",
            (Outcome::Incoming, false) => "Incoming call",
            (Outcome::Incoming, true) => "Incoming video call",
            (Outcome::Missed, false) => "Missed call",
            (Outcome::Missed, true) => "Missed video call",
            (Outcome::Declined, false) => "Declined call",
            (Outcome::Declined, true) => "Declined video call",
            (Outcome::Cancelled, false) => "Cancelled call",
            (Outcome::Cancelled, true) => "Cancelled video call",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Entry {
    pub chat_id: i64,
    pub message_id: i64,
    pub date: i64,
    pub outcome: Outcome,
    pub video: bool,
    /// Seconds; 0 when it never connected.
    pub duration: i32,
}

impl Entry {
    /// "Missed call" or "Outgoing video call, 3:12".
    pub(super) fn summary(&self) -> String {
        let label = self.outcome.label(self.video);
        if self.duration > 0 { format!("{label}, {}", util::duration(self.duration)) } else { label.to_string() }
    }
}

fn int(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

/// A call record from a `messageCall` message; anything else is `None`.
pub(super) fn parse_entry(message: &Value) -> Option<Entry> {
    let content = &message["content"];
    if content["@type"] != "messageCall" {
        return None;
    }
    let (chat_id, message_id) = (int(&message["chat_id"]), int(&message["id"]));
    if chat_id == 0 || message_id == 0 {
        return None;
    }
    let outgoing = message["is_outgoing"].as_bool().unwrap_or(false);
    let reason = content["discard_reason"]["@type"].as_str().unwrap_or("");
    let outcome = match (outgoing, reason) {
        (true, "callDiscardReasonMissed") => Outcome::Cancelled,
        (true, _) => Outcome::Outgoing,
        (false, "callDiscardReasonMissed") => Outcome::Missed,
        (false, "callDiscardReasonDeclined") => Outcome::Declined,
        (false, _) => Outcome::Incoming,
    };
    Some(Entry {
        chat_id,
        message_id,
        date: int(&message["date"]),
        outcome,
        video: content["is_video"].as_bool().unwrap_or(false),
        duration: int(&content["duration"]).clamp(0, i32::MAX as i64) as i32,
    })
}

/// One page of `foundMessages`: its call records and where the next page
/// starts (`None` at the end).
pub(super) fn parse_page(found: &Value) -> (Vec<Entry>, Option<String>) {
    let entries = found["messages"].as_array().into_iter().flatten().filter_map(parse_entry).collect();
    let next = found["next_offset"].as_str().filter(|offset| !offset.is_empty()).map(str::to_string);
    (entries, next)
}

/// Add a page, skipping records already listed.
pub(super) fn merge(list: &mut Vec<Entry>, page: Vec<Entry>) {
    for entry in page {
        if !list.iter().any(|e| e.chat_id == entry.chat_id && e.message_id == entry.message_id) {
            list.push(entry);
        }
    }
}

pub(super) fn search_request(offset: &str, missed_only: bool) -> Value {
    json!({"@type": "searchCallMessages", "offset": offset, "limit": PAGE, "only_missed": missed_only})
}

pub(super) fn clear_request(revoke: bool) -> Value {
    json!({"@type": "deleteAllCallMessages", "revoke": revoke})
}

#[derive(Default)]
pub(super) struct State {
    screen: Screen,
    missed_only: bool,
    entries: Vec<Entry>,
    /// Where the next page starts: `Some("")` before the first, `None` once all are in.
    next: Option<String>,
    loading: bool,
    error: Option<SharedString>,
    /// Bumped whenever earlier replies stop mattering.
    epoch: u64,
    /// Also delete the records for the other party.
    revoke: bool,
    clearing: bool,
    /// The account and TDLib client the open sheet belongs to.
    owner: Option<Owner>,
}

/// An account id and the address of its TDLib client.
type Owner = (u32, usize);

/// What a reply to a request sent at some epoch may do now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fate {
    /// Still current: use it.
    Apply,
    /// Something newer owns the sheet's flags; ignore it entirely.
    Drop,
    /// The sheet is still the one that asked, but the account changed, locked
    /// or signed out: close it so nothing private stays behind.
    Close,
}

pub(super) fn reply_fate(sent: u64, current: u64, open: bool, same_owner: bool, allowed: bool) -> Fate {
    if sent != current || !open {
        Fate::Drop
    } else if !same_owner || !allowed {
        Fate::Close
    } else {
        Fate::Apply
    }
}

impl State {
    /// Forget everything shown; earlier replies stop mattering.
    fn close(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.screen = Screen::Closed;
        self.entries.clear();
        self.next = None;
        self.loading = false;
        self.clearing = false;
        self.error = None;
        self.owner = None;
    }

    /// Drop the list and its in-flight replies, ready to load the first page.
    fn restart(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.entries.clear();
        self.next = Some(String::new());
        self.loading = false;
        self.clearing = false;
        self.error = None;
    }

    /// Mark a page as underway: its offset and epoch, unless one already is or all are in.
    fn begin_load(&mut self) -> Option<(String, u64)> {
        if self.loading || self.screen == Screen::Closed {
            return None;
        }
        let offset = self.next.clone()?;
        self.loading = true;
        self.error = None;
        Some((offset, self.epoch))
    }

    /// A page arrived for the current epoch.
    fn finish_load(&mut self, result: Result<Value, String>) {
        self.loading = false;
        match result {
            Ok(found) => {
                let (page, next) = parse_page(&found);
                merge(&mut self.entries, page);
                self.next = next;
            }
            Err(error) => self.error = Some(error.into()),
        }
    }
}

impl Hotline {
    fn call_history_allowed(&self) -> bool {
        self.account_active && !self.app_lock.locked && self.store.auth == Auth::Ready
    }

    fn call_history_owner(&self) -> Owner {
        (self.account_id, Arc::as_ptr(&self.store.td) as usize)
    }

    pub(super) fn call_history_open(&self) -> bool {
        self.call_history.screen != Screen::Closed
    }

    pub(super) fn open_call_history(&mut self, cx: &mut Context<Self>) {
        if !self.call_history_allowed() {
            return;
        }
        if self.call_history_open() {
            self.close_call_history();
            cx.notify();
            return;
        }
        self.call_history.screen = Screen::List;
        self.call_history.missed_only = false;
        self.call_history.revoke = false;
        self.call_history.owner = Some(self.call_history_owner());
        self.restart_call_history(cx);
    }

    /// Also called when the app locks, the account goes to the background or signs out.
    pub(super) fn close_call_history(&mut self) {
        self.call_history.close();
    }

    /// How a reply sent at `epoch` by `owner` fits the sheet now.
    fn call_history_fate(&self, epoch: u64, owner: Owner) -> Fate {
        let current = self.call_history_owner();
        reply_fate(
            epoch,
            self.call_history.epoch,
            self.call_history_open(),
            owner == current && self.call_history.owner == Some(current),
            self.call_history_allowed(),
        )
    }

    /// Escape: leave the confirmation, then close. Returns whether it handled the key.
    pub(super) fn call_history_escape(&mut self, cx: &mut Context<Self>) -> bool {
        match self.call_history.screen {
            Screen::Closed => return false,
            Screen::Confirm if !self.call_history.clearing => self.call_history.screen = Screen::List,
            Screen::Confirm => {}
            Screen::List => self.close_call_history(),
        }
        cx.notify();
        true
    }

    /// Drop what is listed and load the first page again.
    fn restart_call_history(&mut self, cx: &mut Context<Self>) {
        self.call_history.restart();
        self.load_call_history(cx);
    }

    fn load_call_history(&mut self, cx: &mut Context<Self>) {
        // Never ask on behalf of a locked, backgrounded or different account:
        // close instead of leaving an empty "No recent calls" or a spinner.
        if self.call_history_open()
            && (!self.call_history_allowed() || self.call_history.owner != Some(self.call_history_owner()))
        {
            self.close_call_history();
            cx.notify();
            return;
        }
        let Some((offset, epoch)) = self.call_history.begin_load() else { return };
        let owner = self.call_history_owner();
        let response = self.store.td.request(search_request(&offset, self.call_history.missed_only));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                match this.call_history_fate(epoch, owner) {
                    Fate::Drop => return,
                    Fate::Close => this.close_call_history(),
                    Fate::Apply => this.call_history.finish_load(result.map_err(|error| error.to_string())),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn set_call_filter(&mut self, missed_only: bool, cx: &mut Context<Self>) {
        if self.call_history.missed_only == missed_only {
            return;
        }
        self.call_history.missed_only = missed_only;
        self.restart_call_history(cx);
    }

    fn clear_call_history(&mut self, cx: &mut Context<Self>) {
        if self.call_history.clearing || self.call_history.screen != Screen::Confirm {
            return;
        }
        if !self.call_history_allowed() || self.call_history.owner != Some(self.call_history_owner()) {
            self.close_call_history();
            cx.notify();
            return;
        }
        self.call_history.clearing = true;
        let epoch = self.call_history.epoch;
        let owner = self.call_history_owner();
        let response = self.store.td.request(clear_request(self.call_history.revoke));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                match this.call_history_fate(epoch, owner) {
                    Fate::Drop => return,
                    // The records may be gone already; the next open lists what is left.
                    Fate::Close => {
                        this.close_call_history();
                        cx.notify();
                        return;
                    }
                    Fate::Apply => this.call_history.clearing = false,
                }
                match result {
                    Ok(_) => {
                        this.call_history.screen = Screen::List;
                        this.restart_call_history(cx);
                        this.show_notice("Call history cleared.", cx);
                    }
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The other side of a one-to-one call record.
    fn call_partner(&self, chat_id: i64) -> Option<i64> {
        match &self.store.chats.get(&chat_id)?.kind {
            ChatKind::Private { user_id } => Some(*user_id),
            _ => None,
        }
    }

    fn call_back(&mut self, chat_id: i64, video: bool, cx: &mut Context<Self>) {
        let Some(user_id) = self.call_partner(chat_id).filter(|id| self.can_call(*id)) else {
            self.show_notice("Calls to this user aren't available.", cx);
            return;
        };
        self.close_call_history();
        self.start_call(user_id, video, cx);
        cx.notify();
    }

    fn open_call_chat(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.close_call_history();
        self.close_settings(cx);
        self.open_chat_when_known(chat_id, None, cx);
        cx.notify();
    }

    pub(super) fn render_call_history(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.call_history_allowed() {
            return None;
        }
        // Another account's records never show: the TDLib client was replaced.
        if self.call_history_open() && self.call_history.owner != Some(self.call_history_owner()) {
            self.close_call_history();
            return None;
        }
        match self.call_history.screen {
            Screen::Closed => None,
            Screen::List => Some(self.call_history_list(cx)),
            Screen::Confirm => Some(self.call_history_confirm(cx)),
        }
    }

    fn call_history_list(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.call_history;
        let missed_only = state.missed_only;
        let filter = |id: &'static str, label: &'static str, on: bool| {
            div()
                .id(id)
                .map(tab_button)
                .h(px(28.))
                .px(px(12.))
                .rounded_full()
                .flex()
                .items_center()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .cursor_pointer()
                .map(|pill| if on { pill.bg(theme::accent_soft()).text_color(theme::accent()) } else { pill.text_color(theme::text_dim()) })
                .hover(|s| s.bg(theme::overlay(0.07)))
                .child(label)
        };
        let header = div()
            .px(px(10.))
            .pt(px(6.))
            .pb(px(8.))
            .flex()
            .items_center()
            .gap(px(4.))
            .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("Recent Calls"))
            .child(filter("call-history-all", "All", !missed_only).on_click(cx.listener(|this, _, _, cx| this.set_call_filter(false, cx))))
            .child(filter("call-history-missed", "Missed", missed_only).on_click(cx.listener(|this, _, _, cx| this.set_call_filter(true, cx))));

        let note = |text: SharedString, color: gpui::Rgba| {
            div().px(px(12.)).py(px(14.)).text_size(px(13.)).text_color(color).child(text).into_any_element()
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        for (ix, entry) in state.entries.iter().enumerate() {
            rows.push(self.call_history_row(ix, entry, cx));
        }
        if let Some(error) = state.error.clone() {
            rows.push(note(error, theme::danger()));
            rows.push(
                dialog_row("call-history-retry", "Try again", false)
                    .on_click(cx.listener(|this, _, _, cx| this.load_call_history(cx)))
                    .into_any_element(),
            );
        } else if state.loading {
            rows.push(note("Loading…".into(), theme::text_faint()));
        } else if state.entries.is_empty() {
            rows.push(note(if missed_only { "No missed calls." } else { "No recent calls." }.into(), theme::text_dim()));
        } else if state.next.is_some() {
            rows.push(
                dialog_row("call-history-more", "Show more", false)
                    .on_click(cx.listener(|this, _, _, cx| this.load_call_history(cx)))
                    .into_any_element(),
            );
        }
        let can_clear = !state.entries.is_empty() && !missed_only;
        let card = div()
            .w(px(380.))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(header)
            .child(div().id("call-history-list").max_h(px(420.)).overflow_y_scroll().flex().flex_col().gap(px(2.)).children(rows))
            .when(can_clear, |card| {
                card.child(div().h(px(6.))).child(
                    dialog_row("call-history-clear", "Clear Call History", true).on_click(cx.listener(|this, _, _, cx| {
                        this.call_history.screen = Screen::Confirm;
                        cx.notify();
                    })),
                )
            });
        self.dialog("call-history", card, |this, _, cx| {
            this.close_call_history();
            cx.notify();
        }, cx)
    }

    fn call_history_row(&self, ix: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let (name, photo, accent) = self.store.participant_face(Sender::Chat(entry.chat_id));
        let missed = entry.outcome == Outcome::Missed;
        let chat_id = entry.chat_id;
        let video = entry.video;
        let callable = self.call_partner(chat_id).is_some_and(|user| self.can_call(user));
        div()
            .id(("call-history-row", ix))
            .map(tab_button)
            .h(px(52.))
            .px(px(8.))
            .rounded(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.06)))
            .child(avatar(&self.store, photo, accent, &name, 36.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(13.5))
                            .when(missed, |name| name.text_color(theme::danger()))
                            .child(name),
                    )
                    .child(div().truncate().text_size(px(12.)).text_color(theme::text_dim()).child(entry.summary())),
            )
            .child(div().flex_none().text_size(px(12.)).text_color(theme::text_faint()).child(util::list_time(entry.date)))
            .when(callable, |row| {
                row.child(
                    icon_button(("call-history-back", ix), if video { ic::VIDEO } else { ic::PHONE }, 30.)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.call_back(chat_id, video, cx);
                        })),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| this.open_call_chat(chat_id, cx)))
            .into_any_element()
    }

    fn call_history_confirm(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let revoke = self.call_history.revoke;
        let clearing = self.call_history.clearing;
        let check = div()
            .id("call-history-revoke")
            .map(tab_button)
            .h(px(36.))
            .px(px(4.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .child(
                div()
                    .flex_none()
                    .size(px(18.))
                    .rounded(px(5.))
                    .border_1()
                    .border_color(if revoke { theme::accent() } else { theme::text_dim() })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(revoke, |mark| mark.bg(theme::accent()).child(icon(ic::CHECK, 12., theme::hex(0xffffff)))),
            )
            .child(div().text_size(px(13.)).child("Also delete for the other party"))
            .when(!clearing, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.call_history.revoke = !this.call_history.revoke;
                    cx.notify();
                }))
            });
        let card = div()
            .w(px(320.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child("Clear call history?"))
            .child(
                div()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme::text_dim())
                    .child("All call records will be deleted from your chats. This can't be undone."),
            )
            .child(check)
            .child(
                dialog_row("call-history-clear-go", if clearing { "Clearing…" } else { "Clear" }, true)
                    .when(clearing, |row| row.opacity(0.6))
                    .when(!clearing, |row| row.on_click(cx.listener(|this, _, _, cx| this.clear_call_history(cx)))),
            )
            .child(dialog_row("call-history-clear-cancel", "Cancel", false).when(!clearing, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.call_history.screen = Screen::List;
                    cx.notify();
                }))
            }));
        self.dialog("call-history-confirm", card, |this, _, cx| {
            if !this.call_history.clearing {
                this.call_history.screen = Screen::List;
                cx.notify();
            }
        }, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(id: i64, chat: i64, outgoing: bool, reason: &str, video: bool, duration: i64) -> Value {
        json!({"@type": "message", "id": id, "chat_id": chat, "date": 1_700_000_000 + id, "is_outgoing": outgoing,
            "content": {"@type": "messageCall", "is_video": video, "duration": duration,
                "discard_reason": {"@type": reason}}})
    }

    #[test]
    fn call_records_are_read_from_their_side() {
        let missed = parse_entry(&call(5, 40, false, "callDiscardReasonMissed", false, 0)).unwrap();
        assert_eq!((missed.outcome, missed.summary()), (Outcome::Missed, "Missed call".to_string()));
        let declined = parse_entry(&call(6, 40, false, "callDiscardReasonDeclined", true, 0)).unwrap();
        assert_eq!(declined.summary(), "Declined video call");
        let cancelled = parse_entry(&call(7, 40, true, "callDiscardReasonMissed", false, 0)).unwrap();
        assert_eq!(cancelled.outcome, Outcome::Cancelled);
        let talked = parse_entry(&call(8, 41, true, "callDiscardReasonHungUp", true, 192)).unwrap();
        assert_eq!((talked.outcome, talked.summary()), (Outcome::Outgoing, "Outgoing video call, 3:12".to_string()));
        let incoming = parse_entry(&call(9, 41, false, "callDiscardReasonHungUp", false, 3725)).unwrap();
        assert_eq!(incoming.summary(), "Incoming call, 1:02:05");
        assert_eq!((incoming.chat_id, incoming.message_id, incoming.date), (41, 9, 1_700_000_009));

        // Not a call, or missing its identity.
        assert!(parse_entry(&json!({"id": 3, "chat_id": 4, "content": {"@type": "messageText"}})).is_none());
        assert!(parse_entry(&json!({"id": 0, "chat_id": 4, "content": {"@type": "messageCall"}})).is_none());
    }

    #[test]
    fn pages_continue_from_the_offset_and_skip_repeats() {
        let first = json!({"@type": "foundMessages", "total_count": 3, "next_offset": "abc", "messages": [
            call(9, 41, false, "callDiscardReasonHungUp", false, 10),
            {"id": 8, "chat_id": 41, "content": {"@type": "messageText"}},
            call(7, 40, true, "callDiscardReasonMissed", false, 0),
        ]});
        let (page, next) = parse_page(&first);
        assert_eq!(page.len(), 2);
        assert_eq!(next.as_deref(), Some("abc"));
        let mut list = Vec::new();
        merge(&mut list, page.clone());
        merge(&mut list, page);
        assert_eq!(list.len(), 2);
        let last = json!({"@type": "foundMessages", "next_offset": "", "messages": [call(7, 40, true, "x", false, 0), call(2, 40, false, "x", false, 0)]});
        let (page, next) = parse_page(&last);
        assert_eq!(next, None);
        merge(&mut list, page);
        assert_eq!(list.iter().map(|e| e.message_id).collect::<Vec<_>>(), [9, 7, 2]);

        let search = search_request("abc", true);
        assert_eq!((search["@type"].as_str(), search["offset"].as_str(), search["only_missed"].as_bool()), (Some("searchCallMessages"), Some("abc"), Some(true)));
        assert_eq!(search["limit"], PAGE);
        assert_eq!(clear_request(true), json!({"@type": "deleteAllCallMessages", "revoke": true}));
        assert_eq!(clear_request(false)["revoke"], false);
    }

    #[test]
    fn replies_apply_only_to_the_sheet_account_and_epoch_that_asked() {
        assert_eq!(reply_fate(3, 3, true, true, true), Fate::Apply);
        // A newer load, filter or close owns the flags: leave them alone.
        assert_eq!(reply_fate(2, 3, true, true, true), Fate::Drop);
        assert_eq!(reply_fate(3, 3, false, true, true), Fate::Drop);
        assert_eq!(reply_fate(2, 3, true, false, false), Fate::Drop);
        // Same sheet, but locked, backgrounded or another client: close it.
        assert_eq!(reply_fate(3, 3, true, true, false), Fate::Close);
        assert_eq!(reply_fate(3, 3, true, false, true), Fate::Close);
    }

    fn open_state() -> State {
        let mut state = State { screen: Screen::List, owner: Some((1, 7)), ..State::default() };
        state.restart();
        state
    }

    #[test]
    fn loading_never_sticks_and_closing_forgets_everything() {
        let mut state = open_state();
        let (offset, epoch) = state.begin_load().unwrap();
        assert_eq!(offset, "");
        assert!(state.loading);
        // One page at a time.
        assert_eq!(state.begin_load(), None);
        state.finish_load(Ok(json!({"next_offset": "n2", "messages": [call(4, 40, false, "callDiscardReasonMissed", false, 0)]})));
        assert!(!state.loading);
        assert_eq!(state.entries.len(), 1);
        assert_eq!(state.begin_load().map(|(offset, e)| (offset, e == epoch)), Some(("n2".to_string(), true)));
        state.finish_load(Err("Network".into()));
        assert!(!state.loading);
        assert_eq!(state.error.as_deref(), Some("Network"));
        // The error's retry continues from the same place.
        assert_eq!(state.begin_load().map(|(offset, _)| offset), Some("n2".to_string()));

        // Locking or switching away mid-request: everything goes, flags reset,
        // and the old epoch can't match any more.
        state.clearing = true;
        state.close();
        assert!(!state.loading && !state.clearing);
        assert!(state.entries.is_empty() && state.error.is_none() && state.owner.is_none());
        assert_eq!(state.screen, Screen::Closed);
        assert_ne!(state.epoch, epoch);
        assert_eq!(reply_fate(epoch, state.epoch, false, true, true), Fate::Drop);
        // Nothing loads for a closed sheet.
        assert_eq!(state.begin_load(), None);

        // A restart (filter change, after clearing) drops an in-flight page.
        let mut state = open_state();
        let (_, first) = state.begin_load().unwrap();
        state.restart();
        assert!(!state.loading);
        assert_eq!(reply_fate(first, state.epoch, true, true, true), Fate::Drop);
        assert!(state.begin_load().is_some());
        // The last page ends paging.
        state.finish_load(Ok(json!({"next_offset": "", "messages": []})));
        assert_eq!(state.begin_load(), None);
    }

    #[test]
    fn the_demo_lists_and_clears_call_records() {
        let demo = crate::demo::Demo::new();
        let (found, _) = demo.handle(&search_request("", false));
        let (entries, next) = parse_page(&found);
        assert!(!entries.is_empty(), "{found}");
        assert_eq!(next, None);
        assert!(entries.windows(2).all(|pair| pair[0].date >= pair[1].date));
        // The canned call was answered: nothing is missed.
        let (missed, _) = demo.handle(&search_request("", true));
        assert!(parse_page(&missed).0.iter().all(|entry| entry.outcome == Outcome::Missed));

        let (answer, updates) = demo.handle(&clear_request(false));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.iter().all(|update| update["@type"] == "updateDeleteMessages"));
        assert!(!updates.is_empty());
        let (found, _) = demo.handle(&search_request("", false));
        assert!(parse_page(&found).0.is_empty());
    }
}
