//! Secret chats: end-to-end encrypted one-to-one chats that live on this
//! device only. TDLib does the cryptography; this area tracks their state,
//! starts and ends them, sets their self-destruct timer, shows the key both
//! sides can compare, and keeps out what a secret chat must not do.
//!
//! `logic` holds the rules and request builders, `view` the drawing.

mod logic;
mod view;

use std::{collections::HashMap, path::PathBuf, time::Duration};

use gpui::Context;
use serde_json::Value;

pub(super) use logic::Feature;
use logic::{Bar, Phase, SecretChat};
pub(super) use view::GREEN;

use super::{Hotline, convo::Props};
use crate::store::{Chat, ChatKind};

/// A sheet over the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sheet {
    /// The encryption key picture of a chat.
    Key(i64),
    /// Choosing the self-destruct timer of a chat.
    Timer(i64),
}

pub struct State {
    /// Secret chat id -> what TDLib last said about it.
    chats: HashMap<i32, SecretChat>,
    /// Chat id -> secret chat id.
    by_chat: HashMap<i64, i32>,
    /// Chat id -> self-destruct time in seconds (absent or 0: off).
    timers: HashMap<i64, i32>,
    pub(super) sheet: Option<Sheet>,
    /// Bumped whenever a sheet opens, for its entrance.
    sheet_seq: u64,
    /// Person a secret chat is being started with.
    starting: Option<i64>,
    /// "Delete chat" under an ended chat was clicked once and waits for the
    /// confirming click.
    delete_armed: Option<i64>,
    delete_seq: u64,
    deleting: Option<i64>,
    /// The user allows link previews in secret chats (off unless chosen).
    link_previews: bool,
    /// Bumped when the account changes, so late answers are dropped.
    account: u64,
    /// Which signed-in slot these preferences belong to.
    slot: u32,
}

fn prefs_path(account_id: u32) -> PathBuf {
    super::accounts::account_dir(account_id).join("secret-chats.json")
}

impl State {
    pub fn new(account_id: u32) -> Self {
        let link_previews = std::fs::read(prefs_path(account_id)).map(|bytes| logic::parse_prefs(&bytes)).unwrap_or(false);
        State {
            chats: HashMap::new(),
            by_chat: HashMap::new(),
            timers: HashMap::new(),
            sheet: None,
            sheet_seq: 0,
            starting: None,
            delete_armed: None,
            delete_seq: 0,
            deleting: None,
            link_previews,
            account: 0,
            slot: account_id,
        }
    }

    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.chats.clear();
        self.by_chat.clear();
        self.timers.clear();
        self.sheet = None;
        self.starting = None;
        self.delete_armed = None;
        self.delete_seq += 1;
        self.deleting = None;
        self.account += 1;
    }

    fn of(&self, chat_id: i64) -> Option<&SecretChat> {
        self.chats.get(self.by_chat.get(&chat_id)?)
    }

    fn timer(&self, chat_id: i64) -> i32 {
        self.timers.get(&chat_id).copied().unwrap_or(0)
    }
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

impl Hotline {
    // -- state ---------------------------------------------------------------

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn secret_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        match update["@type"].as_str().unwrap_or("") {
            "updateSecretChat" => {
                let Some(chat) = SecretChat::parse(&update["secret_chat"]) else { return };
                if self.secret.chats.get(&chat.id) != Some(&chat) {
                    // Ended while the key sheet was up: nothing left to compare.
                    if chat.phase == Phase::Closed {
                        if let Some(Sheet::Key(chat_id) | Sheet::Timer(chat_id)) = self.secret.sheet {
                            if self.secret.by_chat.get(&chat_id) == Some(&chat.id) {
                                self.secret.sheet = None;
                            }
                        }
                    }
                    self.secret.chats.insert(chat.id, chat);
                    cx.notify();
                }
            }
            "updateNewChat" => {
                let chat = &update["chat"];
                if let Some(secret_id) = logic::secret_chat_id(chat) {
                    let chat_id = int(&chat["id"]);
                    self.secret.by_chat.insert(chat_id, secret_id);
                    self.secret.timers.insert(chat_id, int(&chat["message_auto_delete_time"]) as i32);
                }
            }
            "updateChatMessageAutoDeleteTime" => {
                let chat_id = int(&update["chat_id"]);
                if self.secret.by_chat.contains_key(&chat_id) {
                    self.secret.timers.insert(chat_id, int(&update["message_auto_delete_time"]) as i32);
                    cx.notify();
                }
            }
            _ => {}
        }
    }

    fn secret_bar(&self, chat: &Chat) -> Bar {
        let first = chat.user_id().and_then(|id| self.store.users.get(&id)).map(|u| u.first_name.to_string()).unwrap_or_default();
        logic::bar(self.secret.of(chat.id), &first)
    }

    /// A secret chat that can't be written to yet, or any more.
    pub(super) fn secret_blocks_composer(&self, chat: &Chat) -> bool {
        logic::is_secret(chat.kind) && self.secret_bar(chat) != Bar::Composer
    }

    /// Whether the conversation may offer `feature` in a chat.
    pub(super) fn secret_allows(&self, kind: ChatKind, feature: Feature) -> bool {
        logic::allows(kind, feature, self.secret.link_previews)
    }

    /// Narrow what a message's menu offers to what its chat supports.
    pub(super) fn secret_props(&self, chat_id: i64, mut props: Props) -> Props {
        let Some(kind) = self.store.chats.get(&chat_id).map(|c| c.kind) else { return props };
        props.forward &= self.secret_allows(kind, Feature::Forward);
        props.edit &= self.secret_allows(kind, Feature::Edit);
        props.pin &= self.secret_allows(kind, Feature::Pin);
        props
    }

    /// Final touches to a message being sent: no link preview in a secret
    /// chat unless the user allows them.
    pub(super) fn secret_decorate_send(&self, request: &mut Value) {
        let chat_id = int(&request["chat_id"]);
        if let Some(chat) = self.store.chats.get(&chat_id) {
            logic::decorate_send(chat.kind, self.secret.link_previews, request);
        }
    }

    /// Escape: close the sheet if one is up. True if something closed.
    pub(super) fn secret_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.secret.sheet.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }

    // -- actions -------------------------------------------------------------

    /// Start a new secret chat with someone and open it.
    pub(super) fn start_secret_chat(&mut self, user_id: i64, cx: &mut Context<Self>) {
        if self.secret.starting.is_some() {
            return;
        }
        self.menu = None;
        self.secret.starting = Some(user_id);
        let account = self.secret.account;
        let response = self.store.td.request(logic::create_request(user_id));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.secret.account != account {
                    return;
                }
                this.secret.starting = None;
                match result {
                    Ok(chat) => {
                        let chat_id = int(&chat["id"]);
                        if let Some(secret_id) = logic::secret_chat_id(&chat) {
                            this.secret.by_chat.insert(chat_id, secret_id);
                        }
                        this.open_chat_when_known(chat_id, None, cx);
                    }
                    Err(error) => this.show_notice(start_error(&error.message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The request that starts a secret chat (for the new-chat dialog).
    pub(super) fn new_secret_chat_request(user_id: i64) -> Value {
        logic::create_request(user_id)
    }

    pub(super) fn secret_starting(&self, user_id: i64) -> bool {
        self.secret.starting == Some(user_id)
    }

    /// "Delete chat" under an ended secret chat: the first click arms the
    /// button, which disarms by itself after a few seconds; the second deletes.
    pub(super) fn secret_delete_clicked(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.secret.deleting.is_some() {
            return;
        }
        if self.secret.delete_armed != Some(chat_id) {
            self.secret.delete_seq += 1;
            let seq = self.secret.delete_seq;
            self.secret.delete_armed = Some(chat_id);
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                this.update(cx, |this, cx| {
                    if this.secret.delete_seq == seq && this.secret.delete_armed.take().is_some() {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        self.secret.delete_armed = None;
        self.delete_secret_chat(chat_id, cx);
    }

    /// End a secret chat (if it is still running) and remove it from this
    /// device. The caller has already asked for confirmation.
    pub(super) fn delete_secret_chat(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.secret.deleting.is_some() {
            return;
        }
        self.secret.deleting = Some(chat_id);
        let account = self.secret.account;
        // Closing first tells the other side the chat is over; a chat that
        // already ended needs no closing.
        let known = self.secret.of(chat_id).is_some();
        let close = self
            .secret
            .of(chat_id)
            .filter(|chat| chat.phase != Phase::Closed)
            .map(|chat| self.store.td.request(logic::close_request(chat.id)));
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let closed = match close {
                Some(close) => close.await.map(|_| ()),
                // Its state never came in: find the secret chat behind the
                // chat and close it if it is still running.
                None if !known => close_unknown(&td, chat_id).await,
                None => Ok(()),
            };
            let result = match closed {
                Ok(()) => td.request(logic::delete_request(chat_id)).await,
                Err(error) => Err(error),
            };
            this.update(cx, |this, cx| {
                if this.secret.account != account {
                    return;
                }
                this.secret.deleting = None;
                match result {
                    Ok(_) => {
                        if this.store.open.as_ref().is_some_and(|open| open.chat_id == chat_id) {
                            this.close_chat(cx);
                        }
                        if this.info.open == Some(chat_id) {
                            this.close_info(cx);
                        }
                        if matches!(this.secret.sheet, Some(Sheet::Key(id) | Sheet::Timer(id)) if id == chat_id) {
                            this.secret.sheet = None;
                        }
                        this.show_notice("Secret chat deleted", cx);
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

    pub(super) fn open_secret_sheet(&mut self, sheet: Sheet, cx: &mut Context<Self>) {
        self.menu = None;
        self.secret.sheet = Some(sheet);
        self.secret.sheet_seq += 1;
        cx.notify();
    }

    pub(super) fn close_secret_sheet(&mut self, cx: &mut Context<Self>) {
        self.secret.sheet = None;
        cx.notify();
    }

    /// Set the self-destruct timer; Telegram posts the service line.
    pub(super) fn set_secret_timer(&mut self, chat_id: i64, seconds: i32, cx: &mut Context<Self>) {
        self.secret.sheet = None;
        if self.secret.timer(chat_id) != seconds {
            self.request_logged(logic::timer_request(chat_id, seconds), cx);
        }
        cx.notify();
    }

    pub(super) fn toggle_secret_link_previews(&mut self, cx: &mut Context<Self>) {
        self.secret.link_previews = !self.secret.link_previews;
        let path = prefs_path(self.secret.slot);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, logic::prefs_json(self.secret.link_previews));
        // Turned off: drop the bar and any preview in hand for this chat.
        self.compose_links_refresh(cx);
        cx.notify();
    }
}

/// Close the secret chat behind `chat_id` when this area never heard its
/// state: its id comes from the chat's type, its state from TDLib.
async fn close_unknown(td: &crate::td::Td, chat_id: i64) -> Result<(), crate::td::TdError> {
    let chat = td.request(serde_json::json!({"@type": "getChat", "chat_id": chat_id})).await?;
    let Some(secret_id) = logic::secret_chat_id(&chat) else { return Ok(()) };
    let secret = td.request(serde_json::json!({"@type": "getSecretChat", "secret_chat_id": secret_id})).await?;
    if SecretChat::parse(&secret).is_some_and(|s| s.phase == Phase::Closed) {
        return Ok(());
    }
    td.request(logic::close_request(secret_id)).await.map(|_| ())
}

/// Why a secret chat couldn't be started, in words.
fn start_error(message: &str) -> String {
    if message.contains("PRIVACY") {
        "They don't accept secret chats.".into()
    } else if message.contains("USER_IS_BOT") || message.contains("bot") {
        "Secret chats can't be started with bots.".into()
    } else {
        crate::td::humanize_error(message)
    }
}
