//! Permission prompts and custom methods for the Mini App on screen.
//!
//! A page may ask for write access or for the account's phone number. Hotline
//! asks in the Mini App window itself, naming the bot of the session (never
//! anything the page supplies), and only an explicit click on Hotline's own
//! approve button grants anything. Dismissing the prompt, closing the window,
//! App Lock, signing out or switching accounts all answer "cancelled".
//! A shared phone number is the account's contact card, sent as a message to
//! the session's bot in the private chat with it; "sent" waits for delivery.
//!
//! Prompts share the window's popup sheet with the page's own popups, one at a
//! time, and their buttons carry unguessable ids, so a page popup can never be
//! mistaken for an approval.
//!
//! `web_app_invoke_custom_method` is forwarded to the bot with TDLib's
//! `sendWebAppCustomRequest`, with bounded arguments. The bot's answer is
//! handed to the page as parsed JSON data only.

use std::{
    collections::{VecDeque, hash_map::RandomState},
    hash::{BuildHasher, Hasher},
    sync::Arc,
};

use gpui::Context;
use serde_json::{Value, json};

use super::{Hotline, Popup, PopupButton, Request};
use crate::{store::User, ui::bot_requests::contact_content};

const MAX_REQ_ID: usize = 64;
const MAX_METHOD: usize = 64;
/// Serialized `params` of one custom method call.
const MAX_PARAMS: usize = 16 * 1024;
/// A bot's serialized answer to one custom method call.
const MAX_RESULT: usize = 64 * 1024;
/// Custom method calls one session may have in flight.
const MAX_CUSTOM: usize = 8;
const MAX_NAME: usize = 64;

/// An ability the page asks the person for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    WriteAccess,
    Phone,
}

impl Kind {
    fn event(self) -> &'static str {
        match self {
            Kind::WriteAccess => "write_access_requested",
            Kind::Phone => "phone_requested",
        }
    }

    fn reply(self, granted: bool) -> Value {
        let status = match (self, granted) {
            (_, false) => "cancelled",
            (Kind::WriteAccess, true) => "allowed",
            (Kind::Phone, true) => "sent",
        };
        json!({"status": status})
    }
}

/// TDLib's `canBotSendMessages` and `allowBotToSendMessages` both answer `ok`
/// or an error, never a boolean.
fn can_send_request(bot: i64) -> Value {
    json!({"@type": "canBotSendMessages", "bot_user_id": bot})
}

fn allow_send_request(bot: i64) -> Value {
    json!({"@type": "allowBotToSendMessages", "bot_user_id": bot})
}

/// `web_app_request_phone` sends the account's contact card to the bot as a
/// message in the private chat with it, as Telegram does. (`sharePhoneNumber`
/// is for mutual contacts only.) `None` unless the receiver is a known,
/// live bot other than this account and the account has a phone number.
fn phone_card(me: i64, own: Option<&User>, bot_id: i64, bot: Option<&User>) -> Option<Value> {
    let bot_ok = bot.is_some_and(|b| b.is_bot && !b.is_deleted);
    let own = own.filter(|u| !u.phone.trim().is_empty() && !u.is_bot)?;
    (me > 0 && bot_id > 0 && me != bot_id && bot_ok).then(|| contact_content(me, own))
}

fn private_chat_request(bot: i64) -> Value {
    json!({"@type": "createPrivateChat", "user_id": bot, "force": false})
}

#[derive(Debug, PartialEq)]
enum ChatCheck {
    Ready(i64),
    /// Never unblocked on the page's behalf.
    Blocked,
    Wrong,
}

/// The chat `createPrivateChat` returned must be the private chat with `bot`.
fn bot_chat(chat: &Value, bot: i64) -> ChatCheck {
    let private = chat["@type"] == "chat"
        && chat["type"]["@type"] == "chatTypePrivate"
        && chat["type"]["user_id"].as_i64() == Some(bot)
        && chat["id"].as_i64() == Some(bot);
    match (private, chat["block_list"].is_null()) {
        (true, true) => ChatCheck::Ready(bot),
        (true, false) => ChatCheck::Blocked,
        _ => ChatCheck::Wrong,
    }
}

fn send_contact_request(chat: i64, content: Value) -> Value {
    json!({
        "@type": "sendMessage", "chat_id": chat, "topic_id": null, "reply_to": null,
        "options": null, "reply_markup": null, "input_message_content": content,
    })
}

#[derive(Debug, PartialEq)]
enum Sending {
    Done,
    Pending(i64),
    Failed,
}

/// The message `sendMessage` returned. Only a delivered message counts as sent.
fn sending(message: &Value, chat: i64) -> Sending {
    if message["@type"] != "message" || message["chat_id"].as_i64() != Some(chat) {
        return Sending::Failed;
    }
    match message["sending_state"]["@type"].as_str() {
        None => Sending::Done,
        Some("messageSendingStatePending") => message["id"].as_i64().map_or(Sending::Failed, Sending::Pending),
        Some(_) => Sending::Failed,
    }
}

/// `updateMessageSendSucceeded` or `updateMessageSendFailed`: chat, old
/// message id and whether it arrived.
fn send_outcome(update: &Value) -> Option<(i64, i64, bool)> {
    let ok = match update["@type"].as_str()? {
        "updateMessageSendSucceeded" => true,
        "updateMessageSendFailed" => false,
        _ => return None,
    };
    Some((update["message"]["chat_id"].as_i64()?, update["old_message_id"].as_i64()?, ok))
}

/// The contact card on its way to the bot.
struct PhoneSend {
    chat: Option<i64>,
    message: Option<i64>,
    /// Outcomes seen in the chat before `sendMessage` answered.
    early: Vec<(i64, bool)>,
}

/// The bot's name as the person knows it, with its username when known.
fn identity(name: &str, username: &str) -> String {
    let name: String = name.trim().chars().take(MAX_NAME).collect();
    let name = if name.is_empty() { "This bot".to_owned() } else { name };
    let username = username.trim();
    if username.is_empty() { name } else { format!("{name} (@{username})") }
}

/// The prompt's title and sheet. Declining comes first so a stray Return
/// can't approve.
fn prompt(kind: Kind, who: &str, allow: String, deny: String) -> (String, Popup) {
    let (title, message, yes, no) = match kind {
        Kind::WriteAccess => (
            "Allow Messages",
            format!("{who} asks for permission to send you messages."),
            "Allow",
            "Don’t Allow",
        ),
        Kind::Phone => (
            "Share Phone Number",
            format!(
                "{who} asks for your phone number. If you share it, Hotline sends your contact card with your name and phone number to the bot as a message."
            ),
            "Share",
            "Cancel",
        ),
    };
    let buttons = vec![
        PopupButton { id: deny, label: no.to_owned(), destructive: false },
        PopupButton { id: allow, label: yes.to_owned(), destructive: false },
    ];
    (title.to_owned(), Popup { title: title.to_owned(), message, buttons })
}

struct Shown {
    kind: Kind,
    bot: i64,
    allow: String,
}

/// Whether a page popup may open now.
#[derive(Debug, PartialEq)]
pub(super) enum Gate {
    Open,
    /// The page's own popup is still open: the page already waits for it.
    Busy,
    /// A permission prompt is open: the page's popup closes unanswered.
    Refuse,
}

#[derive(Debug, PartialEq)]
enum Closed {
    Page,
    Answer { kind: Kind, bot: i64, granted: bool },
}

/// Prompt and custom method state of one session, reset when a new one opens.
#[derive(Default)]
pub(super) struct Permissions {
    session: u64,
    /// Asked for and not yet answered, including while TDLib works.
    pending: Vec<Kind>,
    /// Waiting for the popup sheet.
    queue: VecDeque<Kind>,
    shown: Option<Shown>,
    page_popup: bool,
    custom: usize,
    prompts: u64,
    phone: Option<PhoneSend>,
}

impl Permissions {
    fn for_session(&mut self, seq: u64) -> &mut Self {
        if self.session != seq {
            *self = Permissions { session: seq, ..Default::default() };
        }
        self
    }

    /// False when the same ability is already pending: its answer serves both.
    fn ask(&mut self, kind: Kind) -> bool {
        if self.pending.contains(&kind) {
            return false;
        }
        self.pending.push(kind);
        true
    }

    fn enqueue(&mut self, kind: Kind) {
        if self.pending.contains(&kind) && !self.queue.contains(&kind) && self.shown.as_ref().is_none_or(|s| s.kind != kind) {
            self.queue.push_back(kind);
        }
    }

    fn next(&mut self) -> Option<Kind> {
        if self.shown.is_some() || self.page_popup {
            return None;
        }
        self.queue.pop_front()
    }

    /// Fresh, unguessable ids for one prompt's buttons.
    fn button_ids(&mut self) -> (String, String) {
        self.prompts += 1;
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u64(self.prompts);
        let nonce = hasher.finish();
        (format!("hotline-{nonce:016x}-allow"), format!("hotline-{nonce:016x}-deny"))
    }

    /// The sheet closed. Only Hotline's own approve button grants.
    fn closed(&mut self, id: Option<&str>) -> Closed {
        match self.shown.take() {
            Some(shown) => Closed::Answer { kind: shown.kind, bot: shown.bot, granted: id == Some(shown.allow.as_str()) },
            None => {
                self.page_popup = false;
                Closed::Page
            }
        }
    }

    fn gate(&self) -> Gate {
        if self.shown.is_some() {
            Gate::Refuse
        } else if self.page_popup {
            Gate::Busy
        } else {
            Gate::Open
        }
    }

    /// True when `kind` was still pending, so the page hears exactly one answer.
    fn finish(&mut self, kind: Kind) -> bool {
        let pending = self.pending.contains(&kind);
        self.pending.retain(|k| *k != kind);
        self.queue.retain(|k| *k != kind);
        if kind == Kind::Phone {
            self.phone = None;
        }
        pending
    }

    /// The contact card's chat is known; outcomes there are watched from now.
    fn phone_chat(&mut self, chat: i64) -> bool {
        match &mut self.phone {
            Some(send) if send.chat.is_none() => {
                send.chat = Some(chat);
                true
            }
            _ => false,
        }
    }

    /// `sendMessage` answered. `Some` once the outcome is known.
    fn phone_sending(&mut self, state: Sending) -> Option<bool> {
        let send = self.phone.as_mut().filter(|s| s.chat.is_some() && s.message.is_none())?;
        match state {
            Sending::Done => Some(true),
            Sending::Failed => Some(false),
            Sending::Pending(id) => match send.early.iter().find(|(old, _)| *old == id) {
                Some(&(_, ok)) => Some(ok),
                None => {
                    send.message = Some(id);
                    send.early.clear();
                    None
                }
            },
        }
    }

    /// A send in some chat finished. `Some` when it was the contact card.
    fn phone_outcome(&mut self, chat: i64, old: i64, ok: bool) -> Option<bool> {
        let send = self.phone.as_mut().filter(|s| s.chat == Some(chat))?;
        match send.message {
            Some(id) => (id == old).then_some(ok),
            None => {
                if send.early.len() < 16 {
                    send.early.push((old, ok));
                }
                None
            }
        }
    }
}

#[derive(Debug, PartialEq)]
pub(super) struct Custom {
    req_id: String,
    method: String,
    params: String,
}

/// `web_app_invoke_custom_method`: `{req_id, method, params}`.
pub(super) fn custom_request(data: &Value) -> Request {
    let Some(req_id) = data["req_id"].as_str().filter(|id| !id.is_empty() && id.len() <= MAX_REQ_ID) else {
        return Request::Ignore;
    };
    let method = data["method"]
        .as_str()
        .filter(|m| (1..=MAX_METHOD).contains(&m.len()) && m.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
    let params = match &data["params"] {
        Value::Null => Some("{}".to_owned()),
        params @ Value::Object(_) => serde_json::to_string(params).ok().filter(|p| p.len() <= MAX_PARAMS),
        _ => None,
    };
    match (method, params) {
        (Some(method), Some(params)) => Request::Custom(Custom { req_id: req_id.to_owned(), method: method.to_owned(), params }),
        _ => Request::Reply("custom_method_invoked", json!({"req_id": req_id, "error": "INVALID_PARAMS"})),
    }
}

/// `custom_method_invoked` for TDLib's answer: JSON data or an error code.
fn custom_reply(req_id: &str, answer: Result<&Value, &str>) -> Value {
    match answer {
        Ok(answer) => {
            let result = answer["result"]
                .as_str()
                .filter(|r| answer["@type"] == "customRequestResult" && r.len() <= MAX_RESULT)
                .and_then(|r| serde_json::from_str::<Value>(r).ok());
            match result {
                Some(result) => json!({"req_id": req_id, "result": result}),
                None => json!({"req_id": req_id, "error": "INVALID_RESPONSE"}),
            }
        }
        Err(message) => {
            let code = (1..=64).contains(&message.len()) && message.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            json!({"req_id": req_id, "error": if code { message } else { "SERVER_ERROR" }})
        }
    }
}

impl Hotline {
    /// The session on screen and its bot, while this account may use it.
    fn mini_app_live(&self) -> Option<(u64, i64)> {
        let session = self.mini_app.session.as_ref()?;
        self.mini_app_allowed().then_some((session.seq, session.bot))
    }

    /// An answer from TDLib still belongs to the session and account on screen.
    fn mini_app_still(&self, td: &Arc<crate::td::Td>, seq: u64, bot: i64) -> bool {
        Arc::ptr_eq(td, &self.store.td) && self.mini_app_live() == Some((seq, bot))
    }

    /// `web_app_request_write_access` or `web_app_request_phone`.
    pub(super) fn mini_app_permission(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let Some((seq, bot)) = self.mini_app_live() else { return };
        if !self.mini_app.permissions.for_session(seq).ask(kind) {
            return;
        }
        if kind == Kind::Phone {
            // Never answered silently: the person always decides. Nothing to
            // ask about when there is no card to send or no bot to send it to.
            if self.mini_app_phone_card(bot).is_none() {
                self.mini_app_answer(seq, kind, false);
                return;
            }
            self.mini_app.permissions.enqueue(kind);
            self.mini_app_pump();
            return;
        }
        let td = self.store.td.clone();
        let response = td.request(can_send_request(bot));
        cx.spawn(async move |this, cx| {
            // `ok` when the bot may already write; an error otherwise.
            let allowed = response.await.is_ok();
            this.update(cx, |this, _| {
                if !this.mini_app_still(&td, seq, bot) {
                    return;
                }
                if allowed {
                    this.mini_app_answer(seq, kind, true);
                } else {
                    this.mini_app.permissions.for_session(seq).enqueue(kind);
                    this.mini_app_pump();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Show the next waiting prompt if the popup sheet is free.
    fn mini_app_pump(&mut self) {
        loop {
            let Some((seq, bot)) = self.mini_app_live() else { return };
            let Some(kind) = self.mini_app.permissions.for_session(seq).next() else { return };
            let user = self.store.users.get(&bot);
            let name = user.map(|u| u.name.to_string()).filter(|n| !n.trim().is_empty());
            let name = name.or_else(|| self.mini_app.session.as_ref().map(|s| s.title.clone())).unwrap_or_default();
            let who = identity(&name, user.map_or("", |u| &*u.username));
            let (allow, deny) = self.mini_app.permissions.button_ids();
            let (title, popup) = prompt(kind, &who, allow.clone(), deny);
            if self.mini_app.session.as_ref().is_some_and(|s| s.native.popup(&title, &popup)) {
                self.mini_app.permissions.shown = Some(Shown { kind, bot, allow });
                return;
            }
            self.mini_app_answer(seq, kind, false);
        }
    }

    fn mini_app_answer(&mut self, seq: u64, kind: Kind, granted: bool) {
        if self.mini_app.permissions.session != seq || !self.mini_app.permissions.finish(kind) {
            return;
        }
        if self.mini_app.session.as_ref().is_some_and(|s| s.seq == seq) {
            self.mini_app_emit(kind.event(), &kind.reply(granted));
        }
    }

    /// The window's popup sheet closed. True when it was a permission prompt;
    /// false leaves the page's own popup for the caller to answer.
    pub(super) fn mini_app_permission_closed(&mut self, id: Option<&str>, cx: &mut Context<Self>) -> bool {
        let Some(seq) = self.mini_app.session.as_ref().map(|s| s.seq) else { return false };
        let closed = self.mini_app.permissions.for_session(seq).closed(id);
        let Closed::Answer { kind, bot, granted } = closed else {
            self.mini_app_pump();
            return false;
        };
        self.mini_app_decide(seq, kind, bot, granted, cx);
        self.mini_app_pump();
        true
    }

    fn mini_app_decide(&mut self, seq: u64, kind: Kind, bot: i64, granted: bool, cx: &mut Context<Self>) {
        if !granted || self.mini_app_live() != Some((seq, bot)) {
            self.mini_app_answer(seq, kind, false);
            return;
        }
        if kind == Kind::Phone {
            self.mini_app_share_phone(seq, bot, cx);
            return;
        }
        let td = self.store.td.clone();
        let response = td.request(allow_send_request(bot));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !this.mini_app_still(&td, seq, bot) {
                    return;
                }
                if let Err(error) = &result {
                    this.show_notice(error.to_string(), cx);
                }
                this.mini_app_answer(seq, kind, result.is_ok());
            })
            .ok();
        })
        .detach();
    }

    /// The account's contact card for `bot`, if it may receive one.
    fn mini_app_phone_card(&self, bot: i64) -> Option<Value> {
        let me = self.store.me;
        phone_card(me, self.store.users.get(&me), bot, self.store.users.get(&bot))
    }

    /// Approved: send the contact card into the private chat with the
    /// session's bot, never into the chat the app was opened from.
    fn mini_app_share_phone(&mut self, seq: u64, bot: i64, cx: &mut Context<Self>) {
        if self.mini_app_phone_card(bot).is_none() {
            self.mini_app_phone_failed(seq, cx);
            return;
        }
        self.mini_app.permissions.phone = Some(PhoneSend { chat: None, message: None, early: Vec::new() });
        let td = self.store.td.clone();
        let response = td.request(private_chat_request(bot));
        cx.spawn(async move |this, cx| {
            let chat = response.await;
            this.update(cx, |this, cx| {
                if !this.mini_app_still(&td, seq, bot) {
                    return;
                }
                match chat.as_ref().map_or(ChatCheck::Wrong, |chat| bot_chat(chat, bot)) {
                    ChatCheck::Ready(chat) => this.mini_app_send_contact(seq, bot, chat, cx),
                    ChatCheck::Blocked => {
                        this.show_notice("Unblock this bot to share your phone number with it.", cx);
                        this.mini_app_answer(seq, Kind::Phone, false);
                    }
                    ChatCheck::Wrong => this.mini_app_phone_failed(seq, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn mini_app_send_contact(&mut self, seq: u64, bot: i64, chat: i64, cx: &mut Context<Self>) {
        // Checked again: the bot or the account's number may have changed.
        let Some(card) = self.mini_app_phone_card(bot) else { return self.mini_app_phone_failed(seq, cx) };
        if !self.mini_app.permissions.phone_chat(chat) {
            return;
        }
        let td = self.store.td.clone();
        let response = td.request(send_contact_request(chat, card));
        cx.spawn(async move |this, cx| {
            let message = response.await;
            this.update(cx, |this, cx| {
                if !this.mini_app_still(&td, seq, bot) {
                    return;
                }
                let state = message.as_ref().map_or(Sending::Failed, |m| sending(m, chat));
                // A pending message waits for `updateMessageSendSucceeded`.
                match this.mini_app.permissions.phone_sending(state) {
                    Some(true) => this.mini_app_answer(seq, Kind::Phone, true),
                    Some(false) => this.mini_app_phone_failed(seq, cx),
                    None => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn mini_app_phone_failed(&mut self, seq: u64, cx: &mut Context<Self>) {
        let permissions = &self.mini_app.permissions;
        if permissions.session == seq && permissions.pending.contains(&Kind::Phone) {
            self.show_notice("Hotline couldn’t share your phone number.", cx);
        }
        self.mini_app_answer(seq, Kind::Phone, false);
    }

    /// Every update passes here: the contact card's delivery or failure.
    pub(super) fn mini_app_permission_update(&mut self, update: &Value) {
        let Some((chat, old, ok)) = send_outcome(update) else { return };
        let Some((seq, _)) = self.mini_app_live() else { return };
        if self.mini_app.permissions.session != seq {
            return;
        }
        if let Some(ok) = self.mini_app.permissions.phone_outcome(chat, old, ok) {
            self.mini_app_answer(seq, Kind::Phone, ok);
        }
    }

    /// Whether the page may open its own popup now.
    pub(super) fn mini_app_popup_gate(&mut self) -> Gate {
        match self.mini_app.session.as_ref().map(|s| s.seq) {
            Some(seq) => self.mini_app.permissions.for_session(seq).gate(),
            None => Gate::Refuse,
        }
    }

    pub(super) fn mini_app_page_popup_opened(&mut self) {
        if let Some(seq) = self.mini_app.session.as_ref().map(|s| s.seq) {
            self.mini_app.permissions.for_session(seq).page_popup = true;
        }
    }

    /// `web_app_invoke_custom_method`, sent to the session's bot.
    pub(super) fn mini_app_custom(&mut self, call: Custom, cx: &mut Context<Self>) {
        let Some((seq, bot)) = self.mini_app_live() else { return };
        if self.mini_app.permissions.for_session(seq).custom >= MAX_CUSTOM {
            self.mini_app_emit("custom_method_invoked", &json!({"req_id": call.req_id, "error": "TOO_MANY_REQUESTS"}));
            return;
        }
        self.mini_app.permissions.custom += 1;
        let td = self.store.td.clone();
        let response = td.request(json!({
            "@type": "sendWebAppCustomRequest", "bot_user_id": bot, "method": call.method, "parameters": call.params,
        }));
        cx.spawn(async move |this, cx| {
            let answer = response.await;
            this.update(cx, |this, _| {
                if !this.mini_app_still(&td, seq, bot) {
                    return;
                }
                let permissions = this.mini_app.permissions.for_session(seq);
                permissions.custom = permissions.custom.saturating_sub(1);
                let reply = custom_reply(&call.req_id, answer.as_ref().map_err(|e| e.message.as_str()));
                this.mini_app_emit("custom_method_invoked", &reply);
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_follow_telegram_events() {
        assert_eq!(Kind::WriteAccess.event(), "write_access_requested");
        assert_eq!(Kind::WriteAccess.reply(true), json!({"status": "allowed"}));
        assert_eq!(Kind::Phone.event(), "phone_requested");
        assert_eq!(Kind::Phone.reply(true), json!({"status": "sent"}));
        assert_eq!(Kind::Phone.reply(false), json!({"status": "cancelled"}));
        // Both answer `ok` or an error (td_api: ReturnType = ok), never a Bool.
        assert_eq!(can_send_request(42), json!({"@type": "canBotSendMessages", "bot_user_id": 42}));
        assert_eq!(allow_send_request(42), json!({"@type": "allowBotToSendMessages", "bot_user_id": 42}));
    }

    fn user(phone: &str, is_bot: bool) -> User {
        User {
            first_name: "Ada".into(),
            last_name: "L".into(),
            name: "Ada L".into(),
            username: "".into(),
            phone: phone.into(),
            photo: None,
            accent: 0,
            status: crate::store::Status::Unknown,
            is_bot,
            is_contact: false,
            is_deleted: false,
            premium: false,
            verified: false,
            emoji_status: Default::default(),
        }
    }

    #[test]
    fn phone_is_a_contact_card_for_a_real_bot_only() {
        let (me, bot) = (user("15550100", false), user("", true));
        let card = phone_card(1, Some(&me), 9, Some(&bot)).unwrap();
        assert_eq!(card["@type"], "inputMessageContact");
        assert_eq!(card["contact"]["phone_number"], "15550100");
        assert_eq!(card["contact"]["user_id"], 1);
        // Never sharePhoneNumber, which is for mutual contacts.
        assert!(!card.to_string().contains("sharePhoneNumber"));
        // No number, no bot, a person, a deleted bot, ourselves: nothing to send.
        assert_eq!(phone_card(1, Some(&user("  ", false)), 9, Some(&bot)), None);
        assert_eq!(phone_card(1, None, 9, Some(&bot)), None);
        assert_eq!(phone_card(1, Some(&me), 9, None), None);
        assert_eq!(phone_card(1, Some(&me), 9, Some(&user("1", false))), None);
        let mut gone = user("", true);
        gone.is_deleted = true;
        assert_eq!(phone_card(1, Some(&me), 9, Some(&gone)), None);
        assert_eq!(phone_card(9, Some(&me), 9, Some(&bot)), None);
        assert_eq!(phone_card(0, Some(&me), 9, Some(&bot)), None);
    }

    #[test]
    fn contact_goes_only_to_the_private_chat_with_the_bot() {
        assert_eq!(private_chat_request(9), json!({"@type": "createPrivateChat", "user_id": 9, "force": false}));
        let chat = |id: i64, kind: Value, blocked: Value| json!({"@type": "chat", "id": id, "type": kind, "block_list": blocked});
        let private = |user: i64| json!({"@type": "chatTypePrivate", "user_id": user});
        assert_eq!(bot_chat(&chat(9, private(9), Value::Null), 9), ChatCheck::Ready(9));
        // Blocked bots are never unblocked on the page's behalf.
        assert_eq!(bot_chat(&chat(9, private(9), json!({"@type": "blockListMain"})), 9), ChatCheck::Blocked);
        assert_eq!(bot_chat(&chat(8, private(8), Value::Null), 9), ChatCheck::Wrong);
        assert_eq!(bot_chat(&chat(-100, json!({"@type": "chatTypeSupergroup", "supergroup_id": 100}), Value::Null), 9), ChatCheck::Wrong);
        assert_eq!(bot_chat(&json!({"@type": "error"}), 9), ChatCheck::Wrong);
        let send = send_contact_request(9, json!({"@type": "inputMessageContact"}));
        assert_eq!((send["@type"].as_str(), send["chat_id"].as_i64()), (Some("sendMessage"), Some(9)));
        assert!(send["topic_id"].is_null() && send["reply_to"].is_null());
    }

    #[test]
    fn only_a_delivered_card_counts_as_sent() {
        let pending = json!({"@type": "message", "id": 5, "chat_id": 9, "sending_state": {"@type": "messageSendingStatePending"}});
        assert_eq!(sending(&pending, 9), Sending::Pending(5));
        assert_eq!(sending(&pending, 8), Sending::Failed);
        assert_eq!(sending(&json!({"@type": "message", "id": 6, "chat_id": 9}), 9), Sending::Done);
        let failed = json!({"@type": "message", "id": 5, "chat_id": 9, "sending_state": {"@type": "messageSendingStateFailed"}});
        assert_eq!(sending(&failed, 9), Sending::Failed);
        let ok = json!({"@type": "updateMessageSendSucceeded", "message": {"chat_id": 9, "id": 77}, "old_message_id": 5});
        assert_eq!(send_outcome(&ok), Some((9, 5, true)));
        let bad = json!({"@type": "updateMessageSendFailed", "message": {"chat_id": 9}, "old_message_id": 5, "error": {}});
        assert_eq!(send_outcome(&bad), Some((9, 5, false)));
        assert_eq!(send_outcome(&json!({"@type": "updateNewMessage"})), None);

        let mut p = Permissions::default();
        p.for_session(1);
        p.ask(Kind::Phone);
        p.phone = Some(PhoneSend { chat: None, message: None, early: Vec::new() });
        // Nothing is watched before the chat is known.
        assert_eq!(p.phone_outcome(9, 5, true), None);
        assert!(p.phone_chat(9));
        assert!(!p.phone_chat(9));
        assert_eq!(p.phone_sending(Sending::Pending(5)), None);
        // Other messages, other chats: still waiting.
        assert_eq!(p.phone_outcome(9, 4, true), None);
        assert_eq!(p.phone_outcome(8, 5, true), None);
        assert_eq!(p.phone_outcome(9, 5, false), Some(false));
        assert!(p.finish(Kind::Phone));
        assert!(p.phone.is_none());
        assert_eq!(p.phone_outcome(9, 5, true), None);
    }

    #[test]
    fn an_outcome_before_the_send_answer_is_kept() {
        let mut p = Permissions::default();
        p.for_session(1);
        p.ask(Kind::Phone);
        p.phone = Some(PhoneSend { chat: None, message: None, early: Vec::new() });
        p.phone_chat(9);
        assert_eq!(p.phone_outcome(9, 3, false), None);
        assert_eq!(p.phone_outcome(9, 5, true), None);
        assert_eq!(p.phone_sending(Sending::Pending(5)), Some(true));
        // A failed send never reads as sent; nothing answers twice.
        let mut q = Permissions::default();
        q.for_session(2);
        q.phone = Some(PhoneSend { chat: Some(9), message: None, early: Vec::new() });
        assert_eq!(q.phone_sending(Sending::Failed), Some(false));
        q.phone = None;
        assert_eq!(q.phone_sending(Sending::Done), None);
        // A new session drops a send in flight.
        let mut r = Permissions::default();
        r.for_session(3).phone = Some(PhoneSend { chat: Some(9), message: Some(5), early: Vec::new() });
        assert_eq!(r.for_session(4).phone_outcome(9, 5, true), None);
    }

    #[test]
    fn prompts_name_the_bot_and_decline_first() {
        assert_eq!(identity("Shop Bot", "shopbot"), "Shop Bot (@shopbot)");
        assert_eq!(identity("  ", ""), "This bot");
        assert_eq!(identity(&"x".repeat(200), "b").chars().count(), MAX_NAME + " (@b)".len());
        let (title, popup) = prompt(Kind::Phone, "Shop Bot (@shopbot)", "a".into(), "d".into());
        assert_eq!(title, "Share Phone Number");
        assert!(popup.message.contains("Shop Bot (@shopbot)"));
        assert!(popup.message.contains("contact card") && popup.message.contains("as a message"));
        assert_eq!(popup.buttons[0], PopupButton { id: "d".into(), label: "Cancel".into(), destructive: false });
        assert_eq!(popup.buttons[1].id, "a");
        let (_, popup) = prompt(Kind::WriteAccess, "Shop Bot", "a".into(), "d".into());
        assert_eq!((popup.buttons[0].label.as_str(), popup.buttons[1].label.as_str()), ("Don’t Allow", "Allow"));
    }

    #[test]
    fn button_ids_are_fresh_for_every_prompt() {
        let mut p = Permissions::default();
        let (allow, deny) = p.button_ids();
        let (again, _) = p.button_ids();
        assert_ne!(allow, deny);
        assert_ne!(allow, again);
        assert!(allow.len() <= 64 && allow.starts_with("hotline-"));
    }

    fn showing(p: &mut Permissions, kind: Kind) -> String {
        assert_eq!(p.next(), Some(kind));
        let (allow, _) = p.button_ids();
        p.shown = Some(Shown { kind, bot: 7, allow: allow.clone() });
        allow
    }

    #[test]
    fn only_the_approve_button_grants() {
        let mut p = Permissions::default();
        p.for_session(1);
        for id in [None, Some(""), Some("ok"), Some("hotline-allow")] {
            assert!(p.ask(Kind::Phone));
            p.enqueue(Kind::Phone);
            showing(&mut p, Kind::Phone);
            assert_eq!(p.closed(id), Closed::Answer { kind: Kind::Phone, bot: 7, granted: false }, "{id:?}");
            assert!(p.finish(Kind::Phone));
        }
        assert!(p.ask(Kind::WriteAccess));
        p.enqueue(Kind::WriteAccess);
        let allow = showing(&mut p, Kind::WriteAccess);
        assert_eq!(p.closed(Some(&allow)), Closed::Answer { kind: Kind::WriteAccess, bot: 7, granted: true });
        // A later sheet is the page's, never an answer.
        assert_eq!(p.closed(Some(&allow)), Closed::Page);
    }

    #[test]
    fn concurrent_requests_share_one_prompt_and_one_answer() {
        let mut p = Permissions::default();
        p.for_session(3);
        assert!(p.ask(Kind::Phone));
        assert!(!p.ask(Kind::Phone));
        assert!(p.ask(Kind::WriteAccess));
        p.enqueue(Kind::Phone);
        p.enqueue(Kind::Phone);
        p.enqueue(Kind::WriteAccess);
        showing(&mut p, Kind::Phone);
        p.enqueue(Kind::Phone);
        // One sheet at a time.
        assert_eq!(p.next(), None);
        assert!(matches!(p.closed(None), Closed::Answer { granted: false, .. }));
        assert!(p.finish(Kind::Phone));
        assert!(!p.finish(Kind::Phone));
        assert_eq!(p.next(), Some(Kind::WriteAccess));
        assert_eq!(p.next(), None);
        // Unrequested abilities are never queued.
        let mut fresh = Permissions::default();
        fresh.enqueue(Kind::Phone);
        assert_eq!(fresh.next(), None);
    }

    #[test]
    fn page_popups_and_prompts_take_turns() {
        let mut p = Permissions::default();
        p.for_session(2);
        assert_eq!(p.gate(), Gate::Open);
        p.page_popup = true;
        assert_eq!(p.gate(), Gate::Busy);
        p.ask(Kind::Phone);
        p.enqueue(Kind::Phone);
        assert_eq!(p.next(), None);
        assert_eq!(p.closed(Some("hotline-0000000000000000-allow")), Closed::Page);
        showing(&mut p, Kind::Phone);
        assert_eq!(p.gate(), Gate::Refuse);
    }

    #[test]
    fn a_new_session_forgets_everything() {
        let mut p = Permissions::default();
        p.for_session(4);
        p.ask(Kind::Phone);
        p.enqueue(Kind::Phone);
        showing(&mut p, Kind::Phone);
        p.page_popup = true;
        p.custom = MAX_CUSTOM;
        let p = p.for_session(5);
        assert!(p.pending.is_empty() && p.queue.is_empty() && p.shown.is_none() && !p.page_popup && p.custom == 0);
        assert_eq!(p.closed(None), Closed::Page);
        assert!(!p.finish(Kind::Phone));
    }

    #[test]
    fn custom_methods_are_bounded() {
        let call = custom_request(&json!({"req_id": "r1", "method": "getStorageValues", "params": {"keys": ["a"]}}));
        assert_eq!(
            call,
            Request::Custom(Custom { req_id: "r1".into(), method: "getStorageValues".into(), params: r#"{"keys":["a"]}"#.into() })
        );
        let Request::Custom(empty) = custom_request(&json!({"req_id": "r2", "method": "m"})) else { panic!() };
        assert_eq!(empty.params, "{}");
        let invalid = |id: &str| Request::Reply("custom_method_invoked", json!({"req_id": id, "error": "INVALID_PARAMS"}));
        for data in [
            json!({"req_id": "r", "method": "", "params": {}}),
            json!({"req_id": "r", "method": "a.b", "params": {}}),
            json!({"req_id": "r", "method": "x".repeat(MAX_METHOD + 1), "params": {}}),
            json!({"req_id": "r", "method": "m", "params": "{}"}),
            json!({"req_id": "r", "method": "m", "params": [1]}),
            json!({"req_id": "r", "method": "m", "params": {"v": "x".repeat(MAX_PARAMS)}}),
        ] {
            assert_eq!(custom_request(&data), invalid("r"), "{data}");
        }
        for id in [json!(null), json!(""), json!(5), json!("x".repeat(MAX_REQ_ID + 1))] {
            assert_eq!(custom_request(&json!({"req_id": id, "method": "m", "params": {}})), Request::Ignore);
        }
    }

    #[test]
    fn custom_answers_are_data_or_an_error_code() {
        let ok = json!({"@type": "customRequestResult", "result": r#"{"a":[1,"<script>"]}"#});
        assert_eq!(custom_reply("r", Ok(&ok)), json!({"req_id": "r", "result": {"a": [1, "<script>"]}}));
        let bad = json!({"@type": "customRequestResult", "result": "not json"});
        assert_eq!(custom_reply("r", Ok(&bad))["error"], "INVALID_RESPONSE");
        assert_eq!(custom_reply("r", Ok(&json!({"@type": "ok"})))["error"], "INVALID_RESPONSE");
        let huge = json!({"@type": "customRequestResult", "result": format!("\"{}\"", "x".repeat(MAX_RESULT))});
        assert_eq!(custom_reply("r", Ok(&huge))["error"], "INVALID_RESPONSE");
        assert_eq!(custom_reply("r", Err("METHOD_INVALID")), json!({"req_id": "r", "error": "METHOD_INVALID"}));
        assert_eq!(custom_reply("r", Err("Request aborted: no connection"))["error"], "SERVER_ERROR");
    }
}
