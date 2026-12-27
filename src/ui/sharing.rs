//! Sharing a contact or a location from the composer, and live locations.
//!
//! Like the poll composer, each dialog settles where it sends (chat, topic
//! or thread, reply) and which TDLib client sends it when it opens; nothing
//! behind it can redirect what is sent. A contact's phone number is shown in
//! full and goes out only after a second, explicit confirmation. Positions
//! come from CoreLocation (`crate::location`), never a guess, and macOS asks
//! for consent the first time.
//!
//! A live location belongs to the client, chat and message it started in.
//! Every update goes to that message through that client, never to the chat
//! on screen. Updates pause while App Lock is on (in any account), stop at
//! the chosen time, and end when the message is deleted, fails to send, or
//! is stopped on another device. Signing out or quitting forgets them; their
//! bubbles still offer Stop Sharing while Telegram says they are live, and
//! nothing resumes moving them.

use std::{
    collections::{HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};

use crate::theme::px;
use gpui::{AnyElement, App, Div, Entity, Focusable, FontWeight, SharedString, Stateful, Subscription, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{Hotline, app_lock, convo, native_menu, widgets::*};
use crate::{
    input::{InputEvent, TextInput},
    location::{self, Access, Fix, LIVE_PERIODS, Place, Watch},
    store::{Auth, ChatKind, Message, Sending},
    td::Td,
    theme, util,
};

/// Rows drawn at once in the contact picker; searching narrows the rest.
const MAX_ROWS: usize = 200;
/// How often live locations and the dialog's position are looked at.
const TICK: Duration = Duration::from_secs(2);
/// Sent and failed messages remembered for a reply that arrives late.
const SETTLED_MAX: usize = 64;
const LOCATION_SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_LocationServices";

// ---------------------------------------------------------------------------
// Rules (pure, tested)
// ---------------------------------------------------------------------------

/// Live locations aren't offered in secret chats or channels.
fn live_allowed(kind: ChatKind) -> bool {
    !matches!(kind, ChatKind::Secret { .. } | ChatKind::Channel { .. })
}

/// Who may appear in the contact picker: ourselves and our contacts.
fn shareable(me: i64, id: i64, contact: bool, deleted: bool, bot: bool) -> bool {
    !deleted && !bot && (id == me || contact)
}

/// Ourselves first, then by name; each person once.
fn order_contacts(me: i64, mut named: Vec<(i64, String)>) -> Vec<i64> {
    named.sort_by_cached_key(|(id, name)| (*id != me, name.to_lowercase(), *id));
    let mut seen = HashSet::new();
    named.into_iter().map(|(id, _)| id).filter(|id| seen.insert(*id)).collect()
}

fn matches_query(name: &str, phone: &str, query: &str) -> bool {
    let query = query.trim();
    if query.is_empty() || name.to_lowercase().contains(&query.to_lowercase()) {
        return true;
    }
    let digits: String = query.chars().filter(char::is_ascii_digit).collect();
    !digits.is_empty() && digits.len() == query.chars().filter(|c| !c.is_whitespace() && *c != '+').count() && phone.contains(&digits)
}

/// `sendMessage`'s answer: chat, message id, and whether it is still on its way.
fn started(message: &Value) -> Option<(i64, i64, bool)> {
    let chat_id = message["chat_id"].as_i64()?;
    let id = message["id"].as_i64().filter(|id| *id != 0)?;
    Some((chat_id, id, message["sending_state"]["@type"] == "messageSendingStatePending"))
}

fn expired(deadline: Option<i64>, now: i64) -> bool {
    deadline.is_some_and(|d| now >= d)
}

/// A live location stopped elsewhere arrives with nothing left.
fn ended_elsewhere(content: &Value) -> bool {
    location::live_ended(content)
}

/// Whether our bubble offers Stop Sharing: our own live location, still
/// running by Telegram's word, whether or not Hotline is moving it (a
/// restart or a failed stop forgets that). A message still on its way can
/// only be stopped once it has its real id, which a tracked share waits for.
fn stoppable(outgoing: bool, forwarded: bool, sending: Sending, tracked: bool, place: &Place, now: i64) -> bool {
    outgoing
        && !forwarded
        && place.live_now(now)
        && match sending {
            Sending::Sent => true,
            Sending::Pending => tracked,
            Sending::Failed => false,
        }
}

/// Stop requests on their way, by (chat, message): one at a time per
/// message, and each answer settles only its own message.
#[derive(Default)]
struct Stops(HashSet<(i64, i64)>);

impl Stops {
    /// False when this message is already being stopped.
    fn begin(&mut self, chat_id: i64, message_id: i64) -> bool {
        self.0.insert((chat_id, message_id))
    }

    fn end(&mut self, chat_id: i64, message_id: i64) {
        self.0.remove(&(chat_id, message_id));
    }

    fn contains(&self, chat_id: i64, message_id: i64) -> bool {
        self.0.contains(&(chat_id, message_id))
    }
}

/// Messages that finished sending, by (chat, temporary id). TDLib's reply to
/// `sendMessage` and `updateMessageSendSucceeded` can arrive in either order.
#[derive(Default)]
struct Settled(VecDeque<(i64, i64, Option<i64>)>);

impl Settled {
    fn note(&mut self, chat_id: i64, old: i64, new: Option<i64>) {
        if self.0.len() == SETTLED_MAX {
            self.0.pop_front();
        }
        self.0.push_back((chat_id, old, new));
    }

    /// `Some(Some(id))` sent with its real id, `Some(None)` failed, `None` not yet known.
    fn get(&self, chat_id: i64, old: i64) -> Option<Option<i64>> {
        self.0.iter().rev().find(|(c, o, _)| *c == chat_id && *o == old).map(|(_, _, new)| *new)
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Location,
    Contact,
}

struct Dialog {
    seq: u64,
    kind: Kind,
    chat_id: i64,
    td: Arc<Td>,
    /// `sendMessage` without its content: chat, topic or thread, reply.
    base: Value,
    reply_to: Option<i64>,
    title: SharedString,
    live_ok: bool,
    /// The contact whose card waits for confirmation.
    chosen: Option<i64>,
    /// `getContacts`, once it answers.
    contacts: Vec<i64>,
    /// Index into `LIVE_PERIODS`.
    period: usize,
    busy: bool,
    error: Option<SharedString>,
}

struct Live {
    td: Arc<Td>,
    chat_id: i64,
    /// Temporary until `confirmed`.
    message_id: i64,
    confirmed: bool,
    /// `None` while shared until stopped.
    deadline: Option<i64>,
    last: Option<Fix>,
    sent_at: i64,
    in_flight: bool,
    /// Stop once the message has its real id.
    stopping: bool,
}

pub(super) struct State {
    dialog: Option<Dialog>,
    lives: Vec<Live>,
    /// Stops sent and not yet answered, tracked or not.
    stops: Stops,
    watch: Option<Watch>,
    settled: Settled,
    seq: u64,
    /// Bumped on sign-out so late answers are dropped.
    account: u64,
    ticking: bool,
    search: Entity<TextInput>,
    manual: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn new(window: &mut Window, cx: &mut gpui::Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search contacts"));
        let manual = cx.new(|cx| TextInput::new(cx, "51.5074, -0.1278"));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.sharing_edited(cx),
                InputEvent::Submit => this.sharing_pick_only(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&manual, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.sharing_edited(cx),
                InputEvent::Submit => this.sharing_send_typed(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
        ];
        State {
            dialog: None,
            lives: Vec::new(),
            stops: Stops::default(),
            watch: None,
            settled: Settled::default(),
            seq: 0,
            account: 0,
            ticking: false,
            search,
            manual,
            _subscriptions: subscriptions,
        }
    }
}

// ---------------------------------------------------------------------------
// Behaviour
// ---------------------------------------------------------------------------

type Cx<'a> = gpui::Context<'a, Hotline>;

impl Hotline {
    pub(super) fn sharing_open(&self) -> bool {
        self.sharing.dialog.is_some()
    }

    /// Closes the dialog (Escape, lock, another account in front). Live
    /// locations go on.
    pub(super) fn close_sharing(&mut self, cx: &mut Cx) {
        if self.sharing.dialog.take().is_some() {
            self.sharing.seq += 1;
            for input in [self.sharing.search.clone(), self.sharing.manual.clone()] {
                input.update(cx, |input, cx| input.clear(cx));
            }
            self.sharing_sync_watch();
            cx.notify();
        }
    }

    /// Signed out: forget the dialog and every live location.
    pub(super) fn sharing_reset(&mut self, cx: &mut Cx) {
        self.close_sharing(cx);
        self.sharing.lives.clear();
        self.sharing.stops = Stops::default();
        self.sharing.settled = Settled::default();
        self.sharing.account += 1;
        self.sharing_sync_watch();
    }

    /// CoreLocation runs only while the location dialog is open or a live
    /// location is shared. The demo never asks macOS.
    fn sharing_sync_watch(&mut self) {
        let dialog = self.sharing.dialog.as_ref().is_some_and(|d| d.kind == Kind::Location);
        let need = !self.demo && (dialog || !self.sharing.lives.is_empty());
        if need && self.sharing.watch.is_none() {
            self.sharing.watch = Some(Watch::start());
        } else if !need {
            self.sharing.watch = None;
        }
    }

    fn sharing_fix(&self) -> Option<Fix> {
        if self.demo {
            return Some(location::demo_fix(util::now()));
        }
        self.sharing.watch.as_ref().and_then(|w| w.latest())
    }

    /// App Lock in this account or, as the window last published it, in the
    /// account on screen: a background account reads the shared state.
    fn sharing_locked(&self) -> bool {
        self.app_lock.locked || app_lock::session_locked()
    }

    /// This client's live location in `chat_id`.
    fn sharing_live_in(&self, chat_id: i64) -> Option<&Live> {
        self.sharing.lives.iter().find(|l| l.chat_id == chat_id && Arc::ptr_eq(&l.td, &self.store.td))
    }

    /// This client's tracked live location sent as exactly this message.
    fn sharing_live_at(&self, chat_id: i64, message_id: i64) -> Option<usize> {
        let td = &self.store.td;
        self.sharing.lives.iter().position(|l| l.chat_id == chat_id && l.message_id == message_id && Arc::ptr_eq(&l.td, td))
    }

    /// The paperclip: files as before, or a location or contact.
    pub(super) fn sharing_attach_menu(&mut self, window: &mut Window, cx: &mut Cx) {
        if self.navigation_blocked() {
            return;
        }
        let mut items = vec![
            native_menu::Item::new("files", "Photo or File…", "paperclip"),
            native_menu::Item::new("location", "Location…", "location"),
            native_menu::Item::new("contact", "Contact…", "person.crop.circle"),
        ];
        // Buttons a narrow composer has no room for (see `render_composer`).
        let open = self.store.open.as_ref().map(|o| (o.chat_id, o.epoch));
        if self.compact(window)
            && let Some(chat) = open.and_then(|(id, _)| self.store.chats.get(&id))
        {
            if self.polls_can_create(chat) {
                items.push(native_menu::Item::new("poll", "Poll…", "chart.bar"));
            }
            if !matches!(chat.kind, ChatKind::Secret { .. }) {
                let reminders = super::schedule::saved_messages(self.store.me, chat.kind);
                items.push(native_menu::Item::separator());
                items.push(native_menu::Item::new("scheduled", super::schedule::queue_copy(reminders).title, "clock"));
            }
        }
        let shown = native_menu::popup(window, cx, items, move |this, id, window, cx| {
            let still_open = open.is_some_and(|(chat_id, epoch)| this.store.window_is(chat_id, epoch));
            match id {
                "files" => this.pick_files(cx),
                "location" => this.sharing_open_dialog(Kind::Location, window, cx),
                "contact" => this.sharing_open_dialog(Kind::Contact, window, cx),
                "poll" if still_open => this.polls_open_composer(window, cx),
                "scheduled" if still_open => this.open_schedule_queue(cx),
                _ => {}
            }
        });
        if !shown {
            self.pick_files(cx);
        }
    }

    fn sharing_open_dialog(&mut self, kind: Kind, window: &mut Window, cx: &mut Cx) {
        self.close_picker(window, cx);
        if self.navigation_blocked() || self.sharing_open() || !self.account_active || self.editing.is_some() {
            return;
        }
        let Some(open) = self.store.open.as_ref() else { return };
        // Comments take text only, and a forum's topic list has no composer.
        if open.topic_list || open.thread.as_ref().is_some_and(|t| t.topic == 0) {
            return;
        }
        let Some(chat) = self.store.chats.get(&open.chat_id) else { return };
        let (chat_id, title, live_ok) = (chat.id, chat.title.clone(), live_allowed(chat.kind));
        // Where it goes is settled now; nothing behind the dialog changes it.
        let mut base = json!({"@type": "sendMessage", "chat_id": chat_id});
        let reply_to = self.reply_to;
        if let Some(reply) = reply_to {
            base["reply_to"] = super::reply_target(reply, self.reply_quote.as_ref());
        }
        self.convo_decorate_send(&mut base);
        self.menu = None;
        self.sharing.seq += 1;
        let (seq, td) = (self.sharing.seq, self.store.td.clone());
        self.sharing.dialog = Some(Dialog {
            seq,
            kind,
            chat_id,
            td: td.clone(),
            base,
            reply_to,
            title,
            live_ok,
            chosen: None,
            contacts: Vec::new(),
            period: 1,
            busy: false,
            error: None,
        });
        if kind == Kind::Contact {
            let handle = self.sharing.search.read(cx).focus_handle(cx);
            window.focus(&handle, cx);
            self.sharing_load_contacts(seq, td, cx);
        }
        self.sharing_sync_watch();
        self.sharing_tick_start(cx);
        cx.notify();
    }

    fn sharing_load_contacts(&mut self, seq: u64, td: Arc<Td>, cx: &mut Cx) {
        let response = td.request(json!({"@type": "getContacts"}));
        cx.spawn(async move |this, cx| {
            let Ok(users) = response.await else { return };
            this.update(cx, |this, cx| {
                let Some(dialog) = this.sharing.dialog.as_mut().filter(|d| d.seq == seq && Arc::ptr_eq(&d.td, &td)) else {
                    return;
                };
                dialog.contacts = users["user_ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sharing_close_if_idle(&mut self, cx: &mut Cx) {
        if self.sharing.dialog.as_ref().is_some_and(|d| !d.busy) {
            self.close_sharing(cx);
        }
    }

    fn sharing_cancel(&mut self, window: &mut Window, cx: &mut Cx) {
        if self.sharing.dialog.as_ref().is_some_and(|d| !d.busy) {
            self.close_sharing(cx);
            self.focus_composer(window, cx);
        }
    }

    fn sharing_error(&mut self, error: impl Into<SharedString>, cx: &mut Cx) {
        if let Some(dialog) = self.sharing.dialog.as_mut() {
            dialog.busy = false;
            dialog.error = Some(error.into());
            cx.notify();
        }
    }

    fn sharing_edited(&mut self, cx: &mut Cx) {
        if let Some(dialog) = self.sharing.dialog.as_mut() {
            dialog.error = None;
        }
        cx.notify();
    }

    fn sharing_pick_period(&mut self, ix: usize, cx: &mut Cx) {
        if let Some(dialog) = self.sharing.dialog.as_mut().filter(|d| !d.busy && ix < LIVE_PERIODS.len()) {
            dialog.period = ix;
            dialog.error = None;
            cx.notify();
        }
    }

    // -- contacts -------------------------------------------------------------

    /// Ourselves and our contacts matching the search, ourselves first.
    fn sharing_contacts(&self, dialog: &Dialog, query: &str) -> Vec<i64> {
        let me = self.store.me;
        let listed: HashSet<i64> = dialog.contacts.iter().copied().collect();
        let named: Vec<(i64, String)> = self
            .store
            .users
            .iter()
            .filter(|(id, user)| shareable(me, **id, user.is_contact || listed.contains(*id), user.is_deleted, user.is_bot))
            .filter(|(_, user)| matches_query(&user.name, &user.phone, query))
            .map(|(id, user)| (*id, user.name.to_string()))
            .collect();
        order_contacts(me, named)
    }

    fn sharing_pick_contact(&mut self, id: i64, cx: &mut Cx) {
        let has_phone = self.store.users.get(&id).is_some_and(|u| !u.phone.trim().is_empty());
        let Some(dialog) = self.sharing.dialog.as_mut().filter(|d| !d.busy && d.kind == Kind::Contact) else { return };
        if has_phone {
            dialog.chosen = Some(id);
            dialog.error = None;
        } else {
            dialog.error = Some("Telegram doesn’t show this person’s phone number, so it can’t be shared.".into());
        }
        cx.notify();
    }

    /// Return in the search field picks the only match.
    fn sharing_pick_only(&mut self, cx: &mut Cx) {
        let Some(dialog) = self.sharing.dialog.as_ref().filter(|d| d.kind == Kind::Contact) else { return };
        if dialog.chosen.is_some() {
            return self.sharing_send_contact(cx);
        }
        let query = self.sharing.search.read(cx).text().to_string();
        if let [only] = self.sharing_contacts(dialog, &query).as_slice() {
            let only = *only;
            self.sharing_pick_contact(only, cx);
        }
    }

    fn sharing_back(&mut self, cx: &mut Cx) {
        if let Some(dialog) = self.sharing.dialog.as_mut().filter(|d| !d.busy) {
            dialog.chosen = None;
            dialog.error = None;
            cx.notify();
        }
    }

    /// The confirmed card: the phone number exactly as it was shown.
    fn sharing_send_contact(&mut self, cx: &mut Cx) {
        let Some(id) = self.sharing.dialog.as_ref().filter(|d| !d.busy).and_then(|d| d.chosen) else { return };
        let Some(user) = self.store.users.get(&id).filter(|u| !u.is_deleted && !u.phone.trim().is_empty()) else {
            return self.sharing_error("This contact can no longer be shared.", cx);
        };
        let content = location::input_contact(id, user.phone.trim(), &user.first_name, &user.last_name);
        self.sharing_send(content, None, cx);
    }

    // -- locations ------------------------------------------------------------

    fn sharing_send_current(&mut self, cx: &mut Cx) {
        let now = util::now();
        match self.sharing_fix().filter(|f| f.fresh(now)) {
            Some(fix) => self.sharing_send(location::input_location(&fix, 0), None, cx),
            None => self.sharing_error("Your current location isn’t available yet.", cx),
        }
    }

    fn sharing_send_typed(&mut self, cx: &mut Cx) {
        if !self.sharing.dialog.as_ref().is_some_and(|d| d.kind == Kind::Location) {
            return;
        }
        let text = self.sharing.manual.read(cx).text().to_string();
        match location::parse_pair(&text) {
            Ok((latitude, longitude)) => self.sharing_send(location::input_point(latitude, longitude), None, cx),
            Err(error) => self.sharing_error(error, cx),
        }
    }

    fn sharing_start_live(&mut self, cx: &mut Cx) {
        let Some(dialog) = self.sharing.dialog.as_ref().filter(|d| !d.busy && d.kind == Kind::Location) else { return };
        if !dialog.live_ok {
            return;
        }
        if self.sharing_live_in(dialog.chat_id).is_some() {
            return self.sharing_error("You’re already sharing your live location here.", cx);
        }
        let period = LIVE_PERIODS.get(dialog.period).map_or(LIVE_PERIODS[1].0, |p| p.0);
        let now = util::now();
        let Some(fix) = self.sharing_fix().filter(|f| f.fresh(now)) else {
            return self.sharing_error("Your current location isn’t available yet.", cx);
        };
        self.sharing_send(location::input_location(&fix, period), Some((period, fix)), cx);
    }

    /// Sends `content` where the dialog was opened for, through the client it
    /// was opened with.
    fn sharing_send(&mut self, content: Value, live: Option<(i32, Fix)>, cx: &mut Cx) {
        let current = self.sharing.dialog.as_ref().is_some_and(|d| !d.busy && Arc::ptr_eq(&d.td, &self.store.td));
        if !current || !self.account_active || self.sharing_locked() {
            return;
        }
        let account = self.sharing.account;
        let Some(dialog) = self.sharing.dialog.as_mut() else { return };
        dialog.busy = true;
        dialog.error = None;
        let mut request = dialog.base.clone();
        request["input_message_content"] = content;
        let (seq, chat_id, reply_to, td) = (dialog.seq, dialog.chat_id, dialog.reply_to, dialog.td.clone());
        let response = td.request(request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td) || this.sharing.account != account {
                    return;
                }
                let current = this.sharing.dialog.as_ref().is_some_and(|d| d.seq == seq);
                match result {
                    Ok(message) => {
                        // Tracked even if the dialog closed meanwhile: it is live now.
                        if let Some((period, fix)) = live {
                            this.sharing_live_started(&td, chat_id, &message, period, fix, cx);
                        }
                        if current {
                            this.close_sharing(cx);
                        }
                        let here = this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id);
                        // The reply went with it, if it is still the one set.
                        if reply_to.is_some() && this.reply_to == reply_to && here {
                            this.reply_to = None;
                            this.reply_quote = None;
                        }
                        if here {
                            this.scroll_to_bottom(cx);
                        }
                        if current {
                            this.in_window(cx, |this, window, cx| {
                                if !this.sharing_open() {
                                    this.focus_composer(window, cx);
                                }
                            });
                        }
                    }
                    Err(error) => match this.sharing.dialog.as_mut().filter(|d| d.seq == seq) {
                        Some(dialog) => {
                            dialog.busy = false;
                            dialog.error = Some(error.to_string().into());
                        }
                        None => this.show_notice(error.to_string(), cx),
                    },
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sharing_live_started(&mut self, td: &Arc<Td>, chat_id: i64, message: &Value, period: i32, fix: Fix, cx: &mut Cx) {
        let Some((chat, id, pending)) = started(message).filter(|(chat, ..)| *chat == chat_id) else { return };
        let (message_id, confirmed) = match self.sharing.settled.get(chat, id) {
            Some(Some(real)) => (real, true),
            Some(None) => {
                self.show_notice("Couldn’t share your live location.", cx);
                return;
            }
            None => (id, !pending),
        };
        let now = util::now();
        self.sharing.lives.push(Live {
            td: td.clone(),
            chat_id: chat,
            message_id,
            confirmed,
            deadline: location::live_deadline(now, period),
            last: Some(fix),
            sent_at: now,
            in_flight: false,
            stopping: false,
        });
        self.sharing_sync_watch();
        self.sharing_tick_start(cx);
    }

    /// The dialog's Stop: the share tracked in its chat, named by message as
    /// it is now so nothing later can redirect it.
    fn sharing_stop_here(&mut self, cx: &mut Cx) {
        let Some(chat_id) = self.sharing.dialog.as_ref().map(|d| d.chat_id) else { return };
        if let Some(message_id) = self.sharing_live_in(chat_id).map(|l| l.message_id) {
            self.sharing_stop_message(chat_id, message_id, cx);
        }
    }

    /// Stops our live location sent as `message_id` in `chat_id`, whether or
    /// not Hotline is still moving it. It is never moved again, even if the
    /// stop fails: the bubble keeps offering Stop until Telegram says it ended.
    pub(super) fn sharing_stop_message(&mut self, chat_id: i64, message_id: i64, cx: &mut Cx) {
        if !self.account_active || self.sharing_locked() {
            return;
        }
        if let Some(ix) = self.sharing_live_at(chat_id, message_id) {
            if !self.sharing.lives[ix].confirmed {
                // Stopped as soon as Telegram gives the message its real id.
                self.sharing.lives[ix].stopping = true;
                cx.notify();
                return;
            }
            self.sharing.lives.remove(ix);
            self.sharing_sync_watch();
        }
        let td = self.store.td.clone();
        self.sharing_send_stop(td, chat_id, message_id, cx);
        cx.notify();
    }

    /// `editMessageLiveLocation` with no location, through the client that
    /// sent the message, with its real id.
    fn sharing_send_stop(&mut self, td: Arc<Td>, chat_id: i64, message_id: i64, cx: &mut Cx) {
        if !self.sharing.stops.begin(chat_id, message_id) {
            return;
        }
        let response = td.request(location::edit_live(chat_id, message_id, None));
        let account = self.sharing.account;
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // Only this message's stop settles here; a reset forgot it.
                if !Arc::ptr_eq(&td, &this.store.td) || this.sharing.account != account {
                    return;
                }
                this.sharing.stops.end(chat_id, message_id);
                if let Err(error) = result {
                    this.show_notice(format!("Couldn’t stop sharing your location: {error}"), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn sharing_tick_start(&mut self, cx: &mut Cx) {
        if self.sharing.ticking {
            return;
        }
        self.sharing.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                let more = this.update(cx, |this, cx| {
                    let more = this.sharing_tick(cx);
                    if !more {
                        this.sharing.ticking = false;
                    }
                    more
                });
                if !matches!(more, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Lapses live locations, moves the ones due, and refreshes the dialog.
    /// False once there is nothing left to watch.
    fn sharing_tick(&mut self, cx: &mut Cx) -> bool {
        let now = util::now();
        let td = self.store.td.clone();
        let signed_in = self.store.auth == Auth::Ready;
        let before = self.sharing.lives.len();
        self.sharing.lives.retain(|l| signed_in && Arc::ptr_eq(&l.td, &td) && !expired(l.deadline, now));
        let changed = before != self.sharing.lives.len();
        // Nothing moves behind App Lock, whichever account is on screen.
        if !self.sharing_locked() && let Some(fix) = self.sharing_fix() {
            let due: Vec<usize> = self
                .sharing
                .lives
                .iter()
                .enumerate()
                .filter(|(_, l)| l.confirmed && !l.in_flight && !l.stopping && location::should_send(l.last.as_ref(), l.sent_at, &fix, now))
                .map(|(ix, _)| ix)
                .collect();
            for ix in due {
                self.sharing_send_move(ix, fix, now, cx);
            }
        }
        self.sharing_sync_watch();
        let dialog = self.sharing.dialog.as_ref().is_some_and(|d| d.kind == Kind::Location);
        if changed || dialog {
            cx.notify();
        }
        dialog || !self.sharing.lives.is_empty()
    }

    fn sharing_send_move(&mut self, ix: usize, fix: Fix, now: i64, cx: &mut Cx) {
        if self.sharing_locked() {
            return;
        }
        let account = self.sharing.account;
        let Some(live) = self.sharing.lives.get_mut(ix).filter(|l| l.confirmed && !l.stopping) else { return };
        live.in_flight = true;
        let (td, chat_id, message_id) = (live.td.clone(), live.chat_id, live.message_id);
        let response = td.request(location::edit_live(chat_id, message_id, Some(&fix)));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.sharing.account != account {
                    return;
                }
                let Some(ix) = this
                    .sharing
                    .lives
                    .iter()
                    .position(|l| Arc::ptr_eq(&l.td, &td) && l.chat_id == chat_id && l.message_id == message_id)
                else {
                    return;
                };
                match result {
                    Err(error) if error.code == 400 && !error.message.contains("NOT_MODIFIED") => {
                        // Gone, expired or no longer editable: nothing more to send.
                        this.sharing.lives.remove(ix);
                        this.sharing_sync_watch();
                        this.show_notice(format!("Live location stopped: {error}"), cx);
                    }
                    result => {
                        let live = &mut this.sharing.lives[ix];
                        live.in_flight = false;
                        // A failure waits for the next turn, like a success.
                        live.sent_at = now;
                        if result.is_ok() {
                            live.last = Some(fix);
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn sharing_update(&mut self, update: &Value, cx: &mut Cx) {
        let td = self.store.td.clone();
        let int = |v: &Value| v.as_i64().unwrap_or(0);
        match update["@type"].as_str().unwrap_or("") {
            kind @ ("updateMessageSendSucceeded" | "updateMessageSendFailed") => {
                let ok = kind == "updateMessageSendSucceeded";
                let (chat_id, old, new) = (int(&update["message"]["chat_id"]), int(&update["old_message_id"]), int(&update["message"]["id"]));
                self.sharing.settled.note(chat_id, old, ok.then_some(new));
                let Some(ix) = self
                    .sharing
                    .lives
                    .iter()
                    .position(|l| Arc::ptr_eq(&l.td, &td) && l.chat_id == chat_id && l.message_id == old)
                else {
                    return;
                };
                if ok {
                    let live = &mut self.sharing.lives[ix];
                    live.message_id = new;
                    live.confirmed = true;
                    if live.stopping {
                        let live = self.sharing.lives.remove(ix);
                        self.sharing_send_stop(live.td, live.chat_id, live.message_id, cx);
                    }
                } else {
                    self.sharing.lives.remove(ix);
                    self.show_notice("Couldn’t share your live location.", cx);
                }
                self.sharing_sync_watch();
                cx.notify();
            }
            "updateDeleteMessages" if update["is_permanent"] == true => {
                let chat_id = int(&update["chat_id"]);
                let ids: Vec<i64> = update["message_ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
                let before = self.sharing.lives.len();
                self.sharing
                    .lives
                    .retain(|l| !(Arc::ptr_eq(&l.td, &td) && l.chat_id == chat_id && ids.contains(&l.message_id)));
                if before != self.sharing.lives.len() {
                    self.sharing_sync_watch();
                    cx.notify();
                }
            }
            "updateMessageContent" if ended_elsewhere(&update["new_content"]) => {
                let (chat_id, message_id) = (int(&update["chat_id"]), int(&update["message_id"]));
                let before = self.sharing.lives.len();
                self.sharing
                    .lives
                    .retain(|l| !(Arc::ptr_eq(&l.td, &td) && l.chat_id == chat_id && l.message_id == message_id));
                if before != self.sharing.lives.len() {
                    self.sharing_sync_watch();
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn sharing_open_url(&mut self, url: &str, cx: &mut Cx) {
        if self.account_active && !self.sharing_locked() {
            cx.open_url(url);
        }
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

fn field(input: &Entity<TextInput>, window: &Window, cx: &App) -> Div {
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    div()
        .flex_1()
        .min_w_0()
        .h(px(38.))
        .px(px(12.))
        .rounded(px(theme::RADIUS_FIELD))
        .bg(theme::overlay(0.05))
        .border_1()
        .border_color(if focused { theme::focus_ring(0.6) } else { theme::overlay(0.05) })
        .text_size(px(14.))
        .flex()
        .items_center()
        .child(div().flex_1().min_w_0().child(input.clone()))
}

fn note(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.5)).text_color(theme::text_dim()).child(text.into())
}

fn section(label: &'static str) -> Div {
    div().pt(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::text_dim()).child(label)
}

fn link(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .map(super::widgets::tab_button)
        .flex_none()
        .px(px(6.))
        .py(px(2.))
        .rounded(px(theme::RADIUS_MENU_ITEM))
        .text_size(px(12.5))
        .text_color(theme::accent())
        .cursor_pointer()
        .hover(|s| s.bg(theme::overlay(0.06)))
        .child(label)
}

fn chip(ix: usize, label: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(("share-live-period", ix))
        .map(super::widgets::tab_button)
        .flex_1()
        .h(px(30.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(12.5))
        .cursor_pointer()
        .bg(if on { theme::accent_soft() } else { theme::overlay(0.05) })
        .text_color(if on { theme::accent() } else { theme::text() })
        .hover(|s| s.bg(theme::overlay(0.09)))
        .child(label)
}

/// The round mark of a location bubble, like the contact and call rows.
fn badge(outgoing: bool) -> Div {
    div()
        .size(px(40.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .map(|c| if outgoing { c.bg(theme::hex(0xffffff)) } else { c.bg(theme::accent()) })
        .child(icon(ic::LOCATION, 20., if outgoing { super::appearance::current().out() } else { theme::hex(0xffffff) }))
}

impl Hotline {
    /// A location or venue in a bubble: opens Apple Maps, and offers to stop
    /// our own live location while Telegram says it is still live, including
    /// one Hotline forgot on restart or failed to stop.
    pub(super) fn sharing_location_row(&self, place: &Place, message: &Message, outgoing: bool, cx: &mut Cx) -> AnyElement {
        let now = util::now();
        let (chat_id, message_id) = (message.chat_id, message.id);
        let tracked = self.sharing_live_at(chat_id, message_id).map(|ix| &self.sharing.lives[ix]);
        let stopping = tracked.is_some_and(|l| l.stopping) || self.sharing.stops.contains(chat_id, message_id);
        let ours = stoppable(message.outgoing, !message.forwarded_from.is_empty(), message.sending, tracked.is_some(), place, now);
        let moving = ours && tracked.is_some() && !stopping;
        let title: SharedString = if place.title.is_empty() { place.kind_label().into() } else { place.title.clone() };
        let detail: SharedString = if moving { format!("You’re sharing · {}", place.detail(now)).into() } else { place.detail(now).into() };
        let dim = if outgoing { theme::out_dim() } else { theme::text_dim() };
        let openable = location::valid(place.latitude, place.longitude);
        let url = place.maps_url();
        let row = div()
            .id(("location-open", message_id as u64))
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(2.))
            .child(badge(outgoing))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().text_size(px(12.5)).text_color(dim).child(detail))
                    .when(openable, |col| col.child(div().text_size(px(12.)).text_color(dim).child("Open in Maps"))),
            )
            .when(openable, |row| {
                row.cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .active(|s| s.opacity(0.7))
                    .on_click(cx.listener(move |this, _, _, cx| this.sharing_open_url(&url, cx)))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(row)
            .when(ours, |col| {
                col.child(
                    div()
                        .id(("location-stop", message_id as u64))
                        .map(super::widgets::tab_button)
                        .px(px(10.))
                        .py(px(4.))
                        .rounded(px(theme::RADIUS_INSET))
                        .bg(theme::overlay(0.08))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if outgoing { theme::hex(0xffffff) } else { theme::danger() })
                        .when(stopping, |button| button.opacity(0.6).child("Stopping…"))
                        .when(!stopping, |button| {
                            button.cursor_pointer().hover(|s| s.opacity(0.85)).child("Stop Sharing").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.sharing_stop_message(chat_id, message_id, cx);
                                },
                            ))
                        }),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_sharing(&mut self, window: &mut Window, cx: &mut Cx) -> Option<AnyElement> {
        // Never over the lock screen, for another account, or another client.
        let stale = self.sharing.dialog.as_ref().is_some_and(|d| !Arc::ptr_eq(&d.td, &self.store.td));
        if self.sharing.dialog.is_some() && (stale || !self.account_active || self.sharing_locked()) {
            self.close_sharing(cx);
        }
        let kind = self.sharing.dialog.as_ref()?.kind;
        let card = match kind {
            Kind::Location => self.render_share_location(window, cx),
            Kind::Contact => self.render_share_contact(window, cx),
        };
        Some(self.dialog("share-dialog", card, |this, _, cx| this.sharing_close_if_idle(cx), cx))
    }

    fn render_share_location(&self, window: &Window, cx: &mut Cx) -> Div {
        let Some(dialog) = self.sharing.dialog.as_ref() else { return div() };
        let now = util::now();
        let fix = self.sharing_fix();
        let fresh = fix.filter(|f| f.fresh(now));
        let access = if self.demo { Access::Allowed } else { self.sharing.watch.as_ref().map(|w| w.access()).unwrap_or_default() };
        let unavailable = self.sharing.watch.as_ref().is_some_and(|w| w.unavailable());
        let (title, busy) = (dialog.title.clone(), dialog.busy);

        let status = match (access, fresh) {
            (_, Some(fix)) => {
                let url = location::maps_url(fix.latitude, fix.longitude, "My Location");
                let accuracy: SharedString =
                    if self.demo { "Demo location".into() } else { format!("Accurate to about {} m", fix.accuracy.round() as i64).into() };
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(ic::LOCATION, 18., theme::accent()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().font_weight(FontWeight::MEDIUM).child(location::coordinates(fix.latitude, fix.longitude)))
                            .child(note(accuracy)),
                    )
                    .child(link("share-open-maps", "Open in Maps").on_click(cx.listener(move |this, _, _, cx| this.sharing_open_url(&url, cx))))
            }
            (Access::Denied | Access::Restricted, None) => div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(6.))
                .child(note(
                    "Hotline can’t use your location. Allow it in System Settings › Privacy & Security › Location Services, or enter coordinates below.",
                ))
                .when(access == Access::Denied, |col| {
                    col.child(
                        link("share-location-settings", "Open Location Settings")
                            .on_click(cx.listener(|this, _, _, cx| this.sharing_open_url(LOCATION_SETTINGS, cx))),
                    )
                }),
            (Access::Undetermined, None) => note("macOS will ask whether Hotline may use your location."),
            (Access::Allowed, None) if unavailable => note("Hotline couldn’t find your location. Try again in a moment, or enter coordinates below."),
            (Access::Allowed, None) if fix.is_some() => note("Waiting for an up-to-date position…"),
            (Access::Allowed, None) => note("Finding your location…"),
        };

        let send = convo::dialog_row("share-location-send", if busy { "Sending…" } else { "Send My Current Location" }, false)
            .text_color(theme::accent())
            .when(fresh.is_none() || busy, |row| row.opacity(0.5))
            .on_click(cx.listener(|this, _, _, cx| this.sharing_send_current(cx)));

        let live = dialog.live_ok.then(|| {
            let column = div().flex().flex_col().gap(px(8.)).child(section("LIVE LOCATION"));
            match self.sharing_live_in(dialog.chat_id) {
                Some(live) => column
                    .child(note(match live.deadline {
                        Some(deadline) => format!("You’re sharing your live location in {title} for {} more.", location::remaining(deadline - now)),
                        None => format!("You’re sharing your live location in {title} until you stop."),
                    }))
                    .child(
                        convo::dialog_row("share-live-stop", "Stop Sharing Live Location", true)
                            .on_click(cx.listener(|this, _, _, cx| this.sharing_stop_here(cx))),
                    ),
                None => column
                    .child(note(format!(
                        "People in {title} see your position as it changes while Hotline is running, until you stop or the time runs out. Updates pause while Hotline is locked."
                    )))
                    .child(div().flex().gap(px(6.)).children(LIVE_PERIODS.iter().enumerate().map(|(ix, (_, label))| {
                        chip(ix, *label, ix == dialog.period).on_click(cx.listener(move |this, _, _, cx| this.sharing_pick_period(ix, cx)))
                    })))
                    .child(
                        convo::dialog_row("share-live-start", "Share Live Location", false)
                            .text_color(theme::accent())
                            .when(fresh.is_none() || busy, |row| row.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.sharing_start_live(cx))),
                    ),
            }
        });

        let typed = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(section("COORDINATES"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(field(&self.sharing.manual, window, cx))
                    .child(
                        convo::dialog_row("share-location-typed", "Send", false)
                            .flex_none()
                            .w(px(72.))
                            .when(busy, |row| row.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.sharing_send_typed(cx))),
                    ),
            );

        div()
            .w(px(400.))
            .max_h(window.viewport_size().height - px(80.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Share Location"))
            .child(note(format!("Sends to {title}.")))
            .child(
                div()
                    .id("share-location-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(status)
                    .child(send)
                    .children(live)
                    .child(typed),
            )
            .children(dialog.error.clone().map(|error| div().text_size(px(13.)).text_color(theme::danger()).child(error)))
            .child(convo::dialog_row("share-cancel", "Cancel", false).on_click(cx.listener(|this, _, window, cx| this.sharing_cancel(window, cx))))
    }

    fn render_share_contact(&self, window: &Window, cx: &mut Cx) -> Div {
        let Some(dialog) = self.sharing.dialog.as_ref() else { return div() };
        let me = self.store.me;
        let card = div().w(px(380.)).max_h(window.viewport_size().height - px(80.)).p(px(18.)).flex().flex_col().gap(px(10.));
        if let Some(id) = dialog.chosen {
            return self.render_contact_confirm(card, dialog, id, cx);
        }
        let query = self.sharing.search.read(cx).text().to_string();
        let rows: Vec<AnyElement> = self
            .sharing_contacts(dialog, &query)
            .into_iter()
            .take(MAX_ROWS)
            .filter_map(|id| {
                let user = self.store.users.get(&id)?;
                let phone = user.phone.trim();
                let name: SharedString = if id == me { "My Contact Card".into() } else { user.name.clone() };
                let detail: SharedString = if phone.is_empty() { "No phone number".into() } else { crate::td::format_phone(phone).into() };
                Some(
                    div()
                        .id(("share-contact", id as u64))
                        .map(super::widgets::tab_button)
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(44.))
                        .px(px(8.))
                        .rounded(px(theme::RADIUS_MENU_ITEM))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme::overlay(0.06)))
                        .when(phone.is_empty(), |row| row.opacity(0.5))
                        .child(avatar(&self.store, user.photo, user.accent, &user.name, 30.))
                        .child(div().flex_1().min_w_0().flex().flex_col().child(div().truncate().child(name)).child(note(detail)))
                        .on_click(cx.listener(move |this, _, _, cx| this.sharing_pick_contact(id, cx)))
                        .into_any_element(),
                )
            })
            .collect();
        let list = if rows.is_empty() {
            note(if query.trim().is_empty() { "No contacts yet." } else { "No matching contacts." }).py(px(12.)).into_any_element()
        } else {
            div().id("share-contact-list").flex().flex_col().gap(px(2.)).max_h(px(320.)).overflow_y_scroll().children(rows).into_any_element()
        };
        card.child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Share Contact"))
            .child(note(format!("Choose a card to send to {}. You’ll see the phone number before it’s sent.", dialog.title)))
            .child(div().flex().child(field(&self.sharing.search, window, cx)))
            .child(list)
            .children(dialog.error.clone().map(|error| div().text_size(px(13.)).text_color(theme::danger()).child(error)))
            .child(convo::dialog_row("share-cancel", "Cancel", false).on_click(cx.listener(|this, _, window, cx| this.sharing_cancel(window, cx))))
    }

    /// The second step: the exact number, and who will receive it.
    fn render_contact_confirm(&self, card: Div, dialog: &Dialog, id: i64, cx: &mut Cx) -> Div {
        let me = self.store.me;
        let Some(user) = self.store.users.get(&id) else { return card.child(note("This contact is no longer available.")) };
        let phone = crate::td::format_phone(user.phone.trim());
        let consent = if id == me {
            format!("{} will receive your phone number.", dialog.title)
        } else {
            format!("{} will receive {}’s phone number.", dialog.title, user.name)
        };
        card.child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Share Phone Number?"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(4.))
                    .child(avatar(&self.store, user.photo, user.accent, &user.name, 44.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(user.name.clone()))
                            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(phone)),
                    ),
            )
            .child(note(consent))
            .children(dialog.error.clone().map(|error| div().text_size(px(13.)).text_color(theme::danger()).child(error)))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(convo::dialog_row("share-contact-back", "Back", false).flex_1().on_click(cx.listener(|this, _, _, cx| this.sharing_back(cx))))
                    .child(
                        convo::dialog_row("share-contact-send", if dialog.busy { "Sending…" } else { "Share Contact" }, false)
                            .flex_1()
                            .text_color(theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.sharing_send_contact(cx))),
                    ),
            )
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_locations_skip_secret_chats_and_channels() {
        assert!(live_allowed(ChatKind::Private { user_id: 1 }));
        assert!(live_allowed(ChatKind::BasicGroup { id: 1 }));
        assert!(live_allowed(ChatKind::Supergroup { id: 1 }));
        assert!(!live_allowed(ChatKind::Secret { user_id: 1 }));
        assert!(!live_allowed(ChatKind::Channel { id: 1 }));
    }

    #[test]
    fn only_ourselves_and_contacts_can_be_shared() {
        assert!(shareable(1, 1, false, false, false), "our own card");
        assert!(shareable(1, 2, true, false, false));
        assert!(!shareable(1, 2, false, false, false), "not a contact");
        assert!(!shareable(1, 2, true, true, false), "deleted");
        assert!(!shareable(1, 2, true, false, true), "bot");
    }

    #[test]
    fn contacts_list_ourselves_first_then_by_name_once() {
        let named = vec![(5, "zoe".into()), (9, "Me".into()), (3, "Adam".into()), (5, "zoe".into()), (4, "bea".into())];
        assert_eq!(order_contacts(9, named), [9, 3, 4, 5]);
    }

    #[test]
    fn search_matches_names_or_phone_digits() {
        assert!(matches_query("Ada Lovelace", "15550100", ""));
        assert!(matches_query("Ada Lovelace", "15550100", "love"));
        assert!(matches_query("Ada Lovelace", "15550100", "+1 555"));
        assert!(!matches_query("Ada Lovelace", "15550100", "999"));
        assert!(!matches_query("Ada Lovelace", "15550100", "x1"));
    }

    #[test]
    fn send_answers_name_the_message_and_whether_it_is_pending() {
        let pending = json!({"chat_id": 7, "id": 42, "sending_state": {"@type": "messageSendingStatePending"}});
        assert_eq!(started(&pending), Some((7, 42, true)));
        assert_eq!(started(&json!({"chat_id": 7, "id": 43})), Some((7, 43, false)));
        assert_eq!(started(&json!({"chat_id": 7, "id": 0})), None);
        assert_eq!(started(&json!({"@type": "error"})), None);
    }

    #[test]
    fn settled_sends_are_found_whichever_order_they_arrive_in() {
        let mut settled = Settled::default();
        assert_eq!(settled.get(7, 42), None);
        settled.note(7, 42, Some(1042));
        settled.note(8, 42, None);
        assert_eq!(settled.get(7, 42), Some(Some(1042)));
        assert_eq!(settled.get(8, 42), Some(None), "failed");
        assert_eq!(settled.get(9, 42), None, "another chat");
        for ix in 0..SETTLED_MAX as i64 {
            settled.note(1, ix, Some(ix));
        }
        assert_eq!(settled.get(7, 42), None, "old entries fall away");
        assert_eq!(settled.0.len(), SETTLED_MAX);
    }

    #[test]
    fn live_locations_lapse_and_notice_being_stopped_elsewhere() {
        assert!(!expired(None, i64::MAX));
        assert!(!expired(Some(100), 99));
        assert!(expired(Some(100), 100));
        // TDLib 1.8.71: a messageLiveLocation nesting a liveLocation, expires_in top-level.
        assert!(ended_elsewhere(&live_content(900, 0)));
        assert!(!ended_elsewhere(&live_content(900, 30)));
        assert!(!ended_elsewhere(&json!({"@type": "messageLocation", "location": {"@type": "location"}})), "a still location");
        assert!(!ended_elsewhere(&json!({"@type": "messageLocation", "live_period": 900, "expires_in": 0})), "flat schema is gone");
        assert!(!ended_elsewhere(&json!({"@type": "messageLiveLocation"})));
    }

    /// An incoming `messageLiveLocation` exactly as TDLib 1.8.71 sends it.
    fn live_content(period: i32, expires_in: i64) -> Value {
        json!({"@type": "messageLiveLocation",
               "location": {"@type": "liveLocation",
                            "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0, "horizontal_accuracy": 0.0},
                            "live_period": period, "heading": 0, "proximity_alert_radius": 0},
               "expires_in": expires_in})
    }

    fn place(content: Value, now: i64) -> Place {
        Place::parse(&content, now)
    }

    #[test]
    fn our_running_live_locations_can_be_stopped_after_a_restart_or_failed_stop() {
        let live = place(live_content(900, 600), 1000);
        assert_eq!((live.latitude, live.longitude), (1.0, 2.0), "the point nested in the liveLocation");
        // Untracked (Hotline restarted, or the last stop failed) but still live.
        assert!(stoppable(true, false, Sending::Sent, false, &live, 1000));
        assert!(stoppable(true, false, Sending::Sent, true, &live, 1000));
        // Someone else's, forwarded, or not live any more.
        assert!(!stoppable(false, false, Sending::Sent, false, &live, 1000));
        assert!(!stoppable(true, true, Sending::Sent, false, &live, 1000));
        assert!(!stoppable(true, false, Sending::Sent, false, &live, 1600), "lapsed");
        let ended = place(live_content(900, 0), 1000);
        assert!(!stoppable(true, false, Sending::Sent, false, &ended, 1000), "stopped");
        let still = place(json!({"@type": "messageLocation", "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0}}), 1000);
        assert!(!stoppable(true, false, Sending::Sent, false, &still, 1000));
        // A temporary id can't be edited: only a tracked share waits for the real one.
        assert!(stoppable(true, false, Sending::Pending, true, &live, 1000));
        assert!(!stoppable(true, false, Sending::Pending, false, &live, 1000));
        assert!(!stoppable(true, false, Sending::Failed, true, &live, 1000));
    }

    #[test]
    fn stops_are_one_per_message_and_settle_only_their_own() {
        let mut stops = Stops::default();
        assert!(stops.begin(7, 42));
        assert!(!stops.begin(7, 42), "already on its way");
        assert!(stops.begin(7, 43), "another live message in the same chat");
        // A late answer for 42 leaves 43's stop alone.
        stops.end(7, 42);
        assert!(!stops.contains(7, 42) && stops.contains(7, 43));
        // A failed stop can be tried again.
        assert!(stops.begin(7, 42));
    }

    #[test]
    fn stop_requests_name_the_message_with_a_null_location() {
        let stop = location::edit_live(7, 42, None);
        assert_eq!(stop["@type"], "editMessageLiveLocation");
        assert_eq!((stop["chat_id"].as_i64(), stop["message_id"].as_i64()), (Some(7), Some(42)));
        assert!(stop.get("location").is_some_and(Value::is_null), "an explicit null stops sharing");
        assert!(stop.get("live_period").is_none() && stop.get("heading").is_none(), "no flat fields");
    }
}
