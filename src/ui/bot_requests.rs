//! Bot buttons that ask for something first: coordinates typed in by hand,
//! people or a chat to share, the 2-Step Verification password, or a chat to
//! continue an inline query in. Each dialog belongs to one open chat and one
//! account, and nothing reaches the bot until its own button is pressed.

use std::{collections::HashSet, sync::Arc};

use crate::theme::px;
use gpui::{
    AnyElement, App, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight, MouseButton, SharedString, Stateful,
    Subscription, Window, deferred, div, prelude::*,
};
use serde_json::{Value, json};

use super::{Hotline, widgets::avatar};
use crate::{
    input::{InputEvent, TextInput},
    store::{Chat, ChatKind, Group, ListKey, Membership, Sender, User},
    td::Td,
    theme,
};

/// Telegram's cap on people shared from one button.
const MAX_USERS: i64 = 10;
/// Rows drawn at once in a picker; searching narrows the rest.
const MAX_ROWS: usize = 200;

fn restriction(kind: &Value, restrict: &str, value: &str) -> Option<bool> {
    (kind[restrict] == true).then(|| kind[value] == true)
}

fn button_id(kind: &Value) -> Option<i32> {
    kind["id"].as_i64().and_then(|id| i32::try_from(id).ok())
}

/// `keyboardButtonTypeRequestUsers`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct UsersRule {
    id: i32,
    bot: Option<bool>,
    premium: Option<bool>,
    max: usize,
    name: bool,
    username: bool,
    photo: bool,
}

impl UsersRule {
    pub(super) fn parse(kind: &Value) -> Option<Self> {
        if kind["@type"] != "keyboardButtonTypeRequestUsers" {
            return None;
        }
        Some(UsersRule {
            id: button_id(kind)?,
            bot: restriction(kind, "restrict_user_is_bot", "user_is_bot"),
            premium: restriction(kind, "restrict_user_is_premium", "user_is_premium"),
            max: kind["max_quantity"].as_i64().unwrap_or(1).clamp(1, MAX_USERS) as usize,
            name: kind["request_name"] == true,
            username: kind["request_username"] == true,
            photo: kind["request_photo"] == true,
        })
    }

    fn allows(&self, me: i64, id: i64, user: &User) -> bool {
        !user.is_deleted && self.allows_traits(me, id, user.is_bot, user.premium)
    }

    fn allows_traits(&self, me: i64, id: i64, is_bot: bool, premium: bool) -> bool {
        id != me && self.bot.is_none_or(|bot| is_bot == bot) && self.premium.is_none_or(|p| premium == p)
    }
}

/// `keyboardButtonTypeRequestChat`. What can't be seen locally (forum,
/// exact admin rights) is left for TDLib to refuse.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ChatRule {
    id: i32,
    channel: bool,
    forum: Option<bool>,
    username: Option<bool>,
    created: bool,
    user_admin: bool,
    bot_admin: bool,
    bot_member: bool,
    title: bool,
    link: bool,
    photo: bool,
}

impl ChatRule {
    pub(super) fn parse(kind: &Value) -> Option<Self> {
        if kind["@type"] != "keyboardButtonTypeRequestChat" {
            return None;
        }
        Some(ChatRule {
            id: button_id(kind)?,
            channel: kind["chat_is_channel"] == true,
            forum: restriction(kind, "restrict_chat_is_forum", "chat_is_forum"),
            username: restriction(kind, "restrict_chat_has_username", "chat_has_username"),
            created: kind["chat_is_created"] == true,
            user_admin: kind["user_administrator_rights"].is_object(),
            bot_admin: kind["bot_administrator_rights"].is_object(),
            bot_member: kind["bot_is_member"] == true,
            title: kind["request_title"] == true,
            link: kind["request_username"] == true,
            photo: kind["request_photo"] == true,
        })
    }

    fn allows(&self, chat: &Chat, group: Option<&Group>) -> bool {
        let basic = match chat.kind {
            ChatKind::Channel { .. } if self.channel => false,
            ChatKind::Supergroup { .. } if !self.channel => false,
            ChatKind::BasicGroup { .. } if !self.channel => true,
            _ => return false,
        };
        // Basic groups are never forums and never public.
        if basic && (self.forum == Some(true) || self.username == Some(true)) {
            return false;
        }
        let Some(group) = group else {
            return !self.created && !self.user_admin;
        };
        let status = group.status;
        group.active
            && !matches!(
                status,
                Membership::Left
                    | Membership::Banned { .. }
                    | Membership::Restricted { is_member: false, .. }
                    | Membership::Creator { is_member: false }
            )
            && (!self.created || matches!(status, Membership::Creator { .. }))
            && (!self.user_admin || matches!(status, Membership::Creator { .. } | Membership::Admin { .. }))
            && self.username.is_none_or(|public| group.public == public)
    }
}

/// `targetChatChosen` of a switch-inline button.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct TargetTypes {
    users: bool,
    bots: bool,
    groups: bool,
    channels: bool,
}

impl TargetTypes {
    pub(super) fn parse(target: &Value) -> Option<Self> {
        if target["@type"] != "targetChatChosen" {
            return None;
        }
        let types = &target["types"];
        let parsed = TargetTypes {
            users: types["allow_user_chats"] == true,
            bots: types["allow_bot_chats"] == true,
            groups: types["allow_group_chats"] == true,
            channels: types["allow_channel_chats"] == true,
        };
        (parsed.users || parsed.bots || parsed.groups || parsed.channels).then_some(parsed)
    }

    fn allows(&self, chat: &Chat, user: Option<&User>, group: Option<&Group>, can_post: bool) -> bool {
        match chat.kind {
            ChatKind::Private { .. } => {
                user.is_some_and(|u| !u.is_deleted && if u.is_bot { self.bots } else { self.users })
            }
            ChatKind::Secret { .. } => false,
            ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. } => {
                self.groups
                    && group.is_none_or(|g| {
                        g.active
                            && !matches!(
                                g.status,
                                Membership::Left | Membership::Banned { .. } | Membership::Restricted { can_send: false, .. }
                            )
                    })
            }
            ChatKind::Channel { .. } => self.channels && can_post,
        }
    }
}

fn source(chat_id: i64, message_id: i64) -> Value {
    json!({"@type": "keyboardButtonSourceMessage", "chat_id": chat_id, "message_id": message_id})
}

fn share_users_request(chat_id: i64, message_id: i64, button: i32, users: &[i64]) -> Value {
    json!({
        "@type": "shareUsersWithBot", "source": source(chat_id, message_id),
        "button_id": button, "shared_user_ids": users, "only_check": false
    })
}

fn share_chat_request(chat_id: i64, message_id: i64, button: i32, shared: i64) -> Value {
    json!({
        "@type": "shareChatWithBot", "source": source(chat_id, message_id),
        "button_id": button, "shared_chat_id": shared, "only_check": false
    })
}

/// Our own contact card, for `keyboardButtonTypeRequestPhoneNumber`.
pub(super) fn contact_content(me: i64, user: &User) -> Value {
    contact_card(me, &user.phone, &user.first_name, &user.last_name)
}

fn contact_card(me: i64, phone: &str, first_name: &str, last_name: &str) -> Value {
    json!({
        "@type": "inputMessageContact", "contact": {
            "@type": "contact", "phone_number": phone, "first_name": first_name,
            "last_name": last_name, "vcard": "", "user_id": me
        }
    })
}

fn location_content(latitude: f64, longitude: f64) -> Value {
    json!({
        "@type": "inputMessageLocation",
        "location": {"@type": "location", "latitude": latitude, "longitude": longitude, "horizontal_accuracy": 0.0}
    })
}

/// Decimal degrees. "51.5, -0.12" pasted into the first field also works.
fn parse_coordinates(latitude: &str, longitude: &str) -> Result<(f64, f64), &'static str> {
    let (latitude, longitude) = match (longitude.trim().is_empty(), latitude.split_once(',')) {
        (true, Some(pair)) => pair,
        _ => (latitude, longitude),
    };
    let parse = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    let (Some(lat), Some(lon)) = (parse(latitude), parse(longitude)) else {
        return Err("Enter a latitude and a longitude in decimal degrees.");
    };
    if !(-90.0..=90.0).contains(&lat) {
        return Err("Latitude must be between -90 and 90.");
    }
    if !(-180.0..=180.0).contains(&lon) {
        return Err("Longitude must be between -180 and 180.");
    }
    Ok((lat, lon))
}

/// What every asynchronous bot step rechecks before it prompts, sends or
/// opens a page: this account is in front, App Lock is off, the TDLib
/// client is the one that started it, and the same chat window is open.
pub(super) fn bot_action_allowed(account_active: bool, locked: bool, same_td: bool, same_window: bool) -> bool {
    account_active && !locked && same_td && same_window
}

/// Overwrites a secret's bytes before freeing them.
fn wipe(secret: String) {
    let mut bytes = secret.into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

fn toggle(chosen: &mut Vec<i64>, id: i64, max: usize) {
    if let Some(ix) = chosen.iter().position(|&c| c == id) {
        chosen.remove(ix);
    } else if max <= 1 {
        chosen.clear();
        chosen.push(id);
    } else if chosen.len() < max {
        chosen.push(id);
    }
}

fn matches_query(name: &str, query: &str) -> bool {
    let query = query.trim();
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

/// The bot behind a message: the one it was sent via, else its sender.
pub(super) fn inline_bot(message: &Value) -> Option<i64> {
    message["via_bot_user_id"].as_i64().filter(|&id| id > 0).or_else(|| {
        (message["sender_id"]["@type"] == "messageSenderUser")
            .then(|| message["sender_id"]["user_id"].as_i64())
            .flatten()
            .filter(|&id| id > 0)
    })
}

pub(super) fn game_name(message: &Value) -> Option<&str> {
    let content = &message["content"];
    (content["@type"] == "messageGame")
        .then(|| content["game"]["short_name"].as_str())
        .flatten()
        .filter(|s| !s.is_empty())
}

fn list_words(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

fn users_consent(bot: &str, rule: &UsersRule) -> String {
    let parts: Vec<&str> = [(rule.name, "name"), (rule.username, "username"), (rule.photo, "photo")]
        .into_iter()
        .filter_map(|(on, part)| on.then_some(part))
        .collect();
    let who = if rule.max == 1 { "the person you choose".to_owned() } else { format!("up to {} people you choose", rule.max) };
    let with = if parts.is_empty() { String::new() } else { format!(", with their {}", list_words(&parts)) };
    format!("{bot} will receive the Telegram ID of {who}{with}.")
}

fn chat_consent(bot: &str, rule: &ChatRule) -> String {
    let parts: Vec<&str> = [(rule.title, "title"), (rule.link, "username"), (rule.photo, "photo")]
        .into_iter()
        .filter_map(|(on, part)| on.then_some(part))
        .collect();
    let what = if rule.channel { "channel" } else { "group" };
    let with = if parts.is_empty() { String::new() } else { format!(", with its {}", list_words(&parts)) };
    let joins = if rule.bot_admin {
        " The bot will be added there as an administrator."
    } else if rule.bot_member {
        " The bot will be added there as a member."
    } else {
        ""
    };
    format!("{bot} will receive the ID of the {what} you choose{with}.{joins}")
}

struct Origin {
    chat_id: i64,
    epoch: u64,
    td: Arc<Td>,
}

enum Kind {
    Location { message_id: i64, button: Value },
    Users { message_id: i64, button: Value, rule: UsersRule, chosen: Vec<i64> },
    Chat { message_id: i64, button: Value, rule: ChatRule, chosen: Option<i64> },
    Password { message_id: i64, data: String },
    Target { bot_id: i64, query: String, chosen: Option<i64> },
}

#[derive(Clone, Copy)]
enum Step {
    Location,
    Users,
    Chat,
    Password,
    Target,
}

struct Session {
    origin: Origin,
    kind: Kind,
    bot: SharedString,
    /// Chat ids that may be picked, in chat list order.
    candidates: Vec<i64>,
    busy: bool,
    error: Option<SharedString>,
}

pub(super) struct State {
    session: Option<Session>,
    /// Bumped on open and close so a late reply is ignored.
    seq: u64,
    focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    focus_field: bool,
    latitude: Entity<TextInput>,
    longitude: Entity<TextInput>,
    password: Entity<TextInput>,
    search: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let latitude = cx.new(|cx| TextInput::new(cx, "Latitude, e.g. 51.5074"));
        let longitude = cx.new(|cx| TextInput::new(cx, "Longitude, e.g. -0.1278"));
        let password = cx.new(|cx| TextInput::new(cx, "Password").masked());
        let search = cx.new(|cx| TextInput::new(cx, "Search"));
        let mut subscriptions = Vec::new();
        for entity in [&latitude, &longitude, &password, &search] {
            subscriptions.push(cx.subscribe_in(entity, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    if let Some(session) = &mut this.bot_requests.session {
                        session.error = None;
                    }
                    cx.notify();
                }
                InputEvent::Submit => this.confirm_bot_request(window, cx),
                InputEvent::Escape => this.close_bot_request(cx),
                InputEvent::UpWhenEmpty => {}
            }));
        }
        State {
            session: None,
            seq: 0,
            focus: cx.focus_handle(),
            return_focus: None,
            focus_field: false,
            latitude,
            longitude,
            password,
            search,
            _subscriptions: subscriptions,
        }
    }
}

fn field(input: &Entity<TextInput>, window: &Window, cx: &App) -> Div {
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    div()
        .h(px(38.))
        .w_full()
        .px(px(12.))
        .rounded(px(theme::RADIUS_FIELD))
        .bg(theme::field())
        .border_1()
        .border_color(if focused { theme::focus_ring(0.7) } else { theme::border() })
        .flex()
        .items_center()
        .text_size(px(14.))
        .child(input.clone())
}

fn action_row(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .map(super::widgets::tab_button)
        .h(px(40.))
        .px(px(14.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .bg(theme::overlay(0.05))
        .hover(|style| style.bg(theme::overlay(0.09)))
        .child(label.into())
}

impl Hotline {
    pub(super) fn bot_request_open(&self) -> bool {
        self.bot_requests.session.is_some()
    }

    pub(super) fn close_bot_request(&mut self, cx: &mut Context<Self>) {
        if self.bot_requests.session.take().is_some() {
            self.bot_requests.seq += 1;
            let inputs = [
                self.bot_requests.latitude.clone(),
                self.bot_requests.longitude.clone(),
                self.bot_requests.password.clone(),
                self.bot_requests.search.clone(),
            ];
            for input in inputs {
                input.update(cx, |input, cx| input.clear(cx));
            }
            cx.notify();
        }
    }

    /// The bot a keyboard belongs to, for consent text.
    pub(super) fn bot_label(&self, chat_id: i64, message_id: i64) -> SharedString {
        let bot = |id: i64| self.store.users.get(&id).filter(|u| u.is_bot).map(|u| u.name.clone());
        self.store
            .chats
            .get(&chat_id)
            .and_then(|c| match c.kind {
                ChatKind::Private { user_id } => bot(user_id),
                _ => None,
            })
            .or_else(|| {
                self.store
                    .find_message(message_id)
                    .filter(|m| m.chat_id == chat_id)
                    .and_then(|m| match m.sender {
                        Sender::User(id) => bot(id),
                        Sender::Chat(_) => None,
                    })
            })
            .unwrap_or_else(|| "The bot".into())
    }

    fn bot_request_chats(&mut self) -> Vec<i64> {
        let mut ids = self.store.chat_list(ListKey::Main).to_vec();
        let mut seen: HashSet<i64> = ids.iter().copied().collect();
        let archive = self.store.chat_list(ListKey::Archive).to_vec();
        ids.extend(archive.into_iter().filter(|id| seen.insert(*id)));
        ids
    }

    fn open_bot_request(&mut self, chat_id: i64, bot: SharedString, kind: Kind, candidates: Vec<i64>, cx: &mut Context<Self>) {
        let Some(epoch) = self.store.open.as_ref().filter(|o| o.chat_id == chat_id).map(|o| o.epoch) else {
            return;
        };
        if !self.bot_foreground() {
            return;
        }
        self.close_bot_request(cx);
        self.menu = None;
        self.bot_requests.seq += 1;
        self.bot_requests.session = Some(Session {
            origin: Origin { chat_id, epoch, td: self.store.td.clone() },
            kind,
            bot,
            candidates,
            busy: false,
            error: None,
        });
        self.bot_requests.return_focus = None;
        self.bot_requests.focus_field = true;
        cx.notify();
    }

    pub(super) fn request_bot_location(&mut self, chat_id: i64, message_id: i64, button: Value, cx: &mut Context<Self>) {
        let bot = self.bot_label(chat_id, message_id);
        self.open_bot_request(chat_id, bot, Kind::Location { message_id, button }, Vec::new(), cx);
    }

    pub(super) fn request_bot_users(&mut self, chat_id: i64, message_id: i64, button: Value, rule: UsersRule, cx: &mut Context<Self>) {
        let bot = self.bot_label(chat_id, message_id);
        let me = self.store.me;
        let candidates = self
            .bot_request_chats()
            .into_iter()
            .filter(|id| {
                let Some(ChatKind::Private { user_id }) = self.store.chats.get(id).map(|c| c.kind) else {
                    return false;
                };
                self.store.users.get(&user_id).is_some_and(|u| rule.allows(me, user_id, u))
            })
            .collect();
        let kind = Kind::Users { message_id, button, rule, chosen: Vec::new() };
        self.open_bot_request(chat_id, bot, kind, candidates, cx);
    }

    pub(super) fn request_bot_chat(&mut self, chat_id: i64, message_id: i64, button: Value, rule: ChatRule, cx: &mut Context<Self>) {
        let bot = self.bot_label(chat_id, message_id);
        let candidates = self
            .bot_request_chats()
            .into_iter()
            .filter(|id| self.store.chats.get(id).is_some_and(|c| rule.allows(c, self.store.group(c))))
            .collect();
        let kind = Kind::Chat { message_id, button, rule, chosen: None };
        self.open_bot_request(chat_id, bot, kind, candidates, cx);
    }

    pub(super) fn request_callback_password(&mut self, chat_id: i64, message_id: i64, data: String, cx: &mut Context<Self>) {
        let bot = self.bot_label(chat_id, message_id);
        self.open_bot_request(chat_id, bot, Kind::Password { message_id, data }, Vec::new(), cx);
    }

    pub(super) fn choose_inline_target(&mut self, chat_id: i64, bot_id: i64, query: String, types: TargetTypes, cx: &mut Context<Self>) {
        let bot = self
            .store
            .users
            .get(&bot_id)
            .map(|u| u.name.clone())
            .unwrap_or_else(|| "the bot".into());
        let candidates = self
            .bot_request_chats()
            .into_iter()
            .filter(|id| {
                let Some(chat) = self.store.chats.get(id) else { return false };
                let user = chat.user_id().and_then(|u| self.store.users.get(&u));
                let can_post = match chat.kind {
                    ChatKind::Channel { id } => self.store.can_post.get(&id).copied().unwrap_or(false),
                    _ => false,
                };
                types.allows(chat, user, self.store.group(chat), can_post)
            })
            .collect();
        self.open_bot_request(chat_id, bot, Kind::Target { bot_id, query, chosen: None }, candidates, cx);
    }

    /// This account is in front and unlocked: bot prompts, sends and pages may appear.
    pub(super) fn bot_foreground(&self) -> bool {
        self.account_active && !self.app_lock.locked
    }

    /// A bot action started for `chat_id`'s window `epoch` on `td` may still go on.
    pub(super) fn bot_still(&self, td: &Arc<Td>, chat_id: i64, epoch: u64) -> bool {
        bot_action_allowed(
            self.account_active,
            self.app_lock.locked,
            Arc::ptr_eq(td, &self.store.td),
            self.store.window_is(chat_id, epoch),
        )
    }

    /// Belongs to the chat window and account it was opened for.
    fn bot_request_current(&self) -> bool {
        self.bot_requests
            .session
            .as_ref()
            .is_none_or(|s| self.bot_still(&s.origin.td, s.origin.chat_id, s.origin.epoch))
    }

    fn bot_request_error(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.bot_requests.session {
            session.busy = false;
            session.error = Some(error.into());
            cx.notify();
        }
    }

    fn bot_request_gone(&mut self, cx: &mut Context<Self>) {
        self.close_bot_request(cx);
        self.show_notice("This bot button is no longer available.", cx);
    }

    fn pick_bot_request(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(session) = &mut self.bot_requests.session else { return };
        if session.busy {
            return;
        }
        match &mut session.kind {
            Kind::Users { rule, chosen, .. } => toggle(chosen, id, rule.max),
            Kind::Chat { chosen, .. } | Kind::Target { chosen, .. } => {
                *chosen = (*chosen != Some(id)).then_some(id);
            }
            Kind::Location { .. } | Kind::Password { .. } => return,
        }
        session.error = None;
        cx.notify();
    }

    pub(super) fn confirm_bot_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = &self.bot_requests.session else { return };
        if session.busy {
            return;
        }
        let step = match session.kind {
            Kind::Location { .. } => Step::Location,
            Kind::Users { .. } => Step::Users,
            Kind::Chat { .. } => Step::Chat,
            Kind::Password { .. } => Step::Password,
            Kind::Target { .. } => Step::Target,
        };
        if !self.bot_request_current() {
            self.close_bot_request(cx);
            return;
        }
        match step {
            Step::Location => self.send_bot_location(cx),
            Step::Users | Step::Chat => self.share_with_bot(cx),
            Step::Password => self.send_bot_password(window, cx),
            Step::Target => self.open_inline_target(window, cx),
        }
    }

    fn send_bot_location(&mut self, cx: &mut Context<Self>) {
        let Some(Session { origin, kind: Kind::Location { message_id, button }, .. }) = &self.bot_requests.session else {
            return;
        };
        let (chat_id, message_id, button) = (origin.chat_id, *message_id, button.clone());
        let latitude = self.bot_requests.latitude.read(cx).text().to_string();
        let longitude = self.bot_requests.longitude.read(cx).text().to_string();
        let (latitude, longitude) = match parse_coordinates(&latitude, &longitude) {
            Ok(point) => point,
            Err(error) => return self.bot_request_error(error, cx),
        };
        if !self.bot_key_live(chat_id, message_id, &button) {
            return self.bot_request_gone(cx);
        }
        self.close_bot_request(cx);
        self.send_bot_key(chat_id, message_id, location_content(latitude, longitude), cx);
    }

    fn share_with_bot(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.bot_requests.session else { return };
        let chat_id = session.origin.chat_id;
        let td = session.origin.td.clone();
        let (message_id, button, request) = match &session.kind {
            Kind::Users { message_id, button, rule, chosen } => {
                let users: Vec<i64> = chosen
                    .iter()
                    .filter_map(|id| self.store.chats.get(id).and_then(Chat::user_id))
                    .collect();
                if users.is_empty() {
                    return self.bot_request_error("Choose someone to share.", cx);
                }
                (*message_id, button.clone(), share_users_request(chat_id, *message_id, rule.id, &users))
            }
            Kind::Chat { message_id, button, rule, chosen } => {
                let Some(shared) = chosen.filter(|id| self.store.chats.contains_key(id)) else {
                    return self.bot_request_error("Choose a chat to share.", cx);
                };
                (*message_id, button.clone(), share_chat_request(chat_id, *message_id, rule.id, shared))
            }
            _ => return,
        };
        if !self.bot_key_live(chat_id, message_id, &button) {
            return self.bot_request_gone(cx);
        }
        if let Some(session) = &mut self.bot_requests.session {
            session.busy = true;
            session.error = None;
        }
        cx.notify();
        let seq = self.bot_requests.seq;
        let response = td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // Closing (lock, account switch, chat switch) bumps `seq`.
                if this.bot_requests.seq != seq || !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                match result {
                    Ok(_) => {
                        this.close_bot_request(cx);
                        this.bot_key_used(chat_id, message_id, cx);
                    }
                    Err(_) if !this.bot_request_current() => this.close_bot_request(cx),
                    Err(error) => this.bot_request_error(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn send_bot_password(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Session { origin, kind: Kind::Password { message_id, data }, .. }) = &self.bot_requests.session else {
            return;
        };
        let (chat_id, epoch, message_id, td) = (origin.chat_id, origin.epoch, *message_id, origin.td.clone());
        let password = self.bot_requests.password.read(cx).text().to_string();
        if password.is_empty() {
            return self.bot_request_error("Enter your password.", cx);
        }
        let request = super::inline::password_callback(chat_id, message_id, &password, data);
        wipe(password);
        // Never kept on screen or in the field while Telegram checks it; a wrong one is typed again.
        self.bot_requests.password.update(cx, |input, cx| input.clear(cx));
        if let Some(session) = &mut self.bot_requests.session {
            session.busy = true;
            session.error = None;
        }
        cx.notify();
        let seq = self.bot_requests.seq;
        let handle = window.window_handle();
        let response = td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if this.bot_requests.seq != seq || !Arc::ptr_eq(&td, &this.store.td) {
                            return;
                        }
                        // Locked, another account in front, or another chat: drop the answer.
                        if !this.bot_still(&td, chat_id, epoch) {
                            this.close_bot_request(cx);
                            return;
                        }
                        match result {
                            Ok(answer) => {
                                this.close_bot_request(cx);
                                this.show_callback_answer(&answer, window, cx);
                            }
                            Err(error) => this.bot_request_error(error.to_string(), cx),
                        }
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    fn open_inline_target(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Session { kind: Kind::Target { bot_id, query, chosen }, .. }) = &self.bot_requests.session else {
            return;
        };
        let (bot_id, query) = (*bot_id, query.clone());
        let Some(target) = chosen.filter(|id| self.store.chats.contains_key(id)) else {
            return self.bot_request_error("Choose a chat.", cx);
        };
        self.close_bot_request(cx);
        self.select_chat(target, window, cx);
        let ready = self
            .store
            .open
            .as_ref()
            .is_some_and(|o| o.chat_id == target && o.thread.is_none() && !o.topic_list);
        if ready {
            self.switch_inline_bot(bot_id, query, cx);
        } else {
            self.show_notice("Open a topic, then use the bot there.", cx);
        }
    }

    pub(super) fn render_bot_request(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.bot_request_current() {
            self.close_bot_request(cx);
        }
        if self.bot_requests.session.is_none() {
            if let Some(handle) = self.bot_requests.return_focus.take().filter(|h| h.is_rendered(window)) {
                window.focus(&handle, cx);
            }
            return None;
        }
        if self.bot_requests.return_focus.is_none() {
            self.bot_requests.return_focus = window.focused(cx);
        }
        if std::mem::take(&mut self.bot_requests.focus_field) {
            let input = match self.bot_requests.session.as_ref().map(|s| &s.kind) {
                Some(Kind::Location { .. }) => &self.bot_requests.latitude,
                Some(Kind::Password { .. }) => &self.bot_requests.password,
                _ => &self.bot_requests.search,
            };
            let handle = input.read(cx).focus_handle(cx);
            cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
        }
        let seq = self.bot_requests.seq;
        let (title, body) = self.bot_request_body(window, cx);
        let panel = div()
            .id("bot-request")
            .occlude()
            .w(px(380.))
            .max_h(px(560.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::edge())
            .shadow_2xl()
            .track_focus(&self.bot_requests.focus)
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if this.bot_requests.seq != seq {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.close_bot_request(cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.confirm_bot_request(window, cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(body);
        let scrim = div()
            .id("bot-request-scrim")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::hexa(0x000000, 0.62))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_bot_request(cx)))
            .child(panel);
        Some(deferred(scrim).with_priority(2).into_any_element())
    }

    fn bot_request_list(&self, selected: &[i64], cx: &mut Context<Self>) -> AnyElement {
        let Some(session) = &self.bot_requests.session else {
            return div().into_any_element();
        };
        let query = self.bot_requests.search.read(cx).text().to_string();
        let rows: Vec<AnyElement> = session
            .candidates
            .iter()
            .filter_map(|id| self.store.chats.get(id))
            .filter(|chat| matches_query(&chat.title, &query))
            .take(MAX_ROWS)
            .map(|chat| {
                let id = chat.id;
                let on = selected.contains(&id);
                div()
                    .id(("bot-request-chat", id as u64))
                    .map(super::widgets::tab_button)
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(40.))
                    .px(px(8.))
                    .rounded(px(theme::RADIUS_MENU_ITEM))
                    .cursor_pointer()
                    .when(on, |row| row.bg(theme::accent_soft()))
                    .hover(|s| s.bg(theme::field()))
                    .child(avatar(&self.store, chat.photo, chat.accent, &chat.title, 28.))
                    .child(div().flex_1().min_w_0().truncate().child(chat.title.clone()))
                    .when(on, |row| row.child(div().text_color(theme::accent()).child("✓")))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_bot_request(id, cx)))
                    .into_any_element()
            })
            .collect();
        if rows.is_empty() {
            return div()
                .py(px(12.))
                .text_color(theme::text_dim())
                .child(if query.trim().is_empty() { "No eligible chats." } else { "No matching chats." })
                .into_any_element();
        }
        div()
            .id("bot-request-list")
            .flex()
            .flex_col()
            .gap(px(2.))
            .max_h(px(260.))
            .overflow_y_scroll()
            .children(rows)
            .into_any_element()
    }

    fn bot_request_body(&self, window: &Window, cx: &mut Context<Self>) -> (SharedString, AnyElement) {
        let Some(session) = &self.bot_requests.session else {
            return ("".into(), div().into_any_element());
        };
        let bot = session.bot.as_ref();
        let note = |text: String| div().text_color(theme::text_dim()).child(text);
        let column = div().flex().flex_col().gap(px(8.)).text_size(px(13.));
        let (title, column, label): (&str, Div, SharedString) = match &session.kind {
            Kind::Location { .. } => (
                "Send Location",
                column
                    .child(note(format!(
                        "{bot} asked for a location. Enter coordinates in decimal degrees. Nothing is sent until you confirm."
                    )))
                    .child(field(&self.bot_requests.latitude, window, cx))
                    .child(field(&self.bot_requests.longitude, window, cx)),
                "Send Location".into(),
            ),
            Kind::Password { .. } => (
                "Confirm with Password",
                column
                    .child(note(format!(
                        "{bot} asked you to confirm this action with your 2-Step Verification password. Telegram checks it and Hotline doesn’t keep it."
                    )))
                    .child(field(&self.bot_requests.password, window, cx)),
                "Confirm".into(),
            ),
            Kind::Users { rule, chosen, .. } => (
                "Share People",
                column
                    .child(note(users_consent(bot, rule)))
                    .child(field(&self.bot_requests.search, window, cx))
                    .child(self.bot_request_list(chosen, cx)),
                if chosen.len() > 1 { format!("Share {}", chosen.len()).into() } else { "Share".into() },
            ),
            Kind::Chat { rule, chosen, .. } => (
                if rule.channel { "Share Channel" } else { "Share Group" },
                column
                    .child(note(chat_consent(bot, rule)))
                    .child(field(&self.bot_requests.search, window, cx))
                    .child(self.bot_request_list(&chosen.iter().copied().collect::<Vec<i64>>(), cx)),
                "Share".into(),
            ),
            Kind::Target { chosen, .. } => (
                "Choose Chat",
                column
                    .child(note(format!("Choose a chat to use {bot} in. Nothing is sent until you pick a result there.")))
                    .child(field(&self.bot_requests.search, window, cx))
                    .child(self.bot_request_list(&chosen.iter().copied().collect::<Vec<i64>>(), cx)),
                "Open Chat".into(),
            ),
        };
        let label = if session.busy { "Sending…".into() } else { label };
        let column = column
            .children(
                session
                    .error
                    .clone()
                    .map(|error| div().text_size(px(12.)).text_color(theme::danger()).child(error)),
            )
            .child(
                action_row("bot-request-confirm", label)
                    .when(session.busy, |row| row.opacity(0.6))
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_bot_request(window, cx))),
            )
            .child(action_row("bot-request-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| this.close_bot_request(cx))));
        (title.into(), column.into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_rule_respects_restrictions_and_caps_quantity() {
        let rule = UsersRule::parse(&json!({
            "@type":"keyboardButtonTypeRequestUsers","id":7,"restrict_user_is_bot":true,"user_is_bot":false,
            "restrict_user_is_premium":false,"user_is_premium":true,"max_quantity":99,"request_name":true
        }))
        .unwrap();
        assert_eq!(rule.id, 7);
        assert_eq!(rule.max, 10);
        assert!(rule.allows_traits(1, 2, false, false));
        assert!(rule.allows_traits(1, 2, false, true));
        assert!(!rule.allows_traits(1, 2, true, false));
        assert!(!rule.allows_traits(2, 2, false, false), "never ourselves");
        assert!(UsersRule::parse(&json!({"@type":"keyboardButtonTypeRequestChat","id":1})).is_none());
        assert!(UsersRule::parse(&json!({"@type":"keyboardButtonTypeRequestUsers","id":5_000_000_000_i64})).is_none());
    }

    #[test]
    fn share_requests_name_the_keyboard_message_and_button() {
        let users = share_users_request(-5, 42, 3, &[10, 11]);
        assert_eq!(users["@type"], "shareUsersWithBot");
        assert_eq!(users["source"], json!({"@type":"keyboardButtonSourceMessage","chat_id":-5,"message_id":42}));
        assert_eq!(users["button_id"], 3);
        assert_eq!(users["shared_user_ids"], json!([10, 11]));
        assert_eq!(users["only_check"], false);
        let chat = share_chat_request(7, 9, 4, -100);
        assert_eq!(chat["@type"], "shareChatWithBot");
        assert_eq!(chat["shared_chat_id"], -100);
        assert_eq!(chat["source"]["message_id"], 9);
    }

    #[test]
    fn contact_is_our_own_card() {
        let content = contact_card(99, "15550100", "Ada", "L");
        assert_eq!(content["@type"], "inputMessageContact");
        assert_eq!(content["contact"]["phone_number"], "15550100");
        assert_eq!(content["contact"]["first_name"], "Ada");
        assert_eq!(content["contact"]["user_id"], 99);
    }

    #[test]
    fn coordinates_are_validated() {
        assert_eq!(parse_coordinates("51.5", "-0.12"), Ok((51.5, -0.12)));
        assert_eq!(parse_coordinates(" 51.5, -0.12 ", ""), Ok((51.5, -0.12)));
        for (lat, lon) in [("", ""), ("91", "0"), ("0", "181"), ("NaN", "0"), ("inf", "0"), ("a", "b"), ("1", "")] {
            assert!(parse_coordinates(lat, lon).is_err(), "{lat} {lon}");
        }
        let content = location_content(1.5, 2.5);
        assert_eq!(content["@type"], "inputMessageLocation");
        assert_eq!(content["location"]["latitude"], 1.5);
        assert_eq!(content["location"]["longitude"], 2.5);
    }

    #[test]
    fn toggling_respects_the_limit() {
        let mut chosen = Vec::new();
        toggle(&mut chosen, 1, 1);
        toggle(&mut chosen, 2, 1);
        assert_eq!(chosen, [2]);
        toggle(&mut chosen, 2, 1);
        assert!(chosen.is_empty());
        for id in 1..=4 {
            toggle(&mut chosen, id, 3);
        }
        assert_eq!(chosen, [1, 2, 3]);
        toggle(&mut chosen, 2, 3);
        assert_eq!(chosen, [1, 3]);
    }

    #[test]
    fn inline_bot_prefers_via_bot_then_user_sender() {
        assert_eq!(inline_bot(&json!({"via_bot_user_id":5,"sender_id":{"@type":"messageSenderUser","user_id":6}})), Some(5));
        assert_eq!(inline_bot(&json!({"via_bot_user_id":0,"sender_id":{"@type":"messageSenderUser","user_id":6}})), Some(6));
        assert_eq!(inline_bot(&json!({"sender_id":{"@type":"messageSenderChat","chat_id":-6}})), None);
        assert_eq!(game_name(&json!({"content":{"@type":"messageGame","game":{"short_name":"tetris"}}})), Some("tetris"));
        assert_eq!(game_name(&json!({"content":{"@type":"messageText"}})), None);
    }

    #[test]
    fn target_types_need_at_least_one_kind() {
        assert!(TargetTypes::parse(&json!({"@type":"targetChatCurrent"})).is_none());
        assert!(TargetTypes::parse(&json!({"@type":"targetChatChosen","types":{}})).is_none());
        let types = TargetTypes::parse(&json!({"@type":"targetChatChosen","types":{"allow_bot_chats":true}})).unwrap();
        assert!(types.bots && !types.users && !types.groups && !types.channels);
    }

    #[test]
    fn consent_names_what_is_shared() {
        let rule = UsersRule::parse(&json!({"@type":"keyboardButtonTypeRequestUsers","id":1,"max_quantity":3,"request_name":true,"request_photo":true})).unwrap();
        assert_eq!(
            users_consent("Bot", &rule),
            "Bot will receive the Telegram ID of up to 3 people you choose, with their name and photo."
        );
        let chat = ChatRule::parse(&json!({"@type":"keyboardButtonTypeRequestChat","id":1,"chat_is_channel":true,"bot_administrator_rights":{}})).unwrap();
        assert!(chat_consent("Bot", &chat).ends_with("channel you choose. The bot will be added there as an administrator."));
    }

    #[test]
    fn async_bot_steps_need_the_same_unlocked_account_and_window() {
        assert!(bot_action_allowed(true, false, true, true));
        assert!(!bot_action_allowed(false, false, true, true), "another account is in front");
        assert!(!bot_action_allowed(true, true, true, true), "App Lock is on");
        assert!(!bot_action_allowed(true, false, false, true), "the TDLib client changed");
        assert!(!bot_action_allowed(true, false, true, false), "another chat or window epoch");
    }

    #[test]
    fn wiping_a_secret_consumes_it() {
        // Compiles only because `wipe` takes ownership: no copy can outlive the call.
        let secret = String::from("hunter2");
        wipe(secret);
    }

    #[test]
    fn search_is_case_insensitive() {
        assert!(matches_query("Hotline Team", " team"));
        assert!(matches_query("Anything", ""));
        assert!(!matches_query("Hotline", "x"));
    }
}
