//! Reaction choices are scoped to one message. Never infer a reaction from
//! the glyph drawn for a custom emoji or a paid Star.
use super::*;
use crate::store::{ReactionKind as Kind, Sending};
use crate::theme::px;
use gpui::{AnyElement, Div, ObjectFit, img};
use std::sync::{Arc, LazyLock};
use widgets::{badge, ic, icon, icon_button, tab_button, tip};

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

// Render the full-color image once. A text glyph or SVG mask can inherit the chip's count color.
fn reaction_image(text: &str) -> Option<Arc<gpui::RenderImage>> {
    static HEART: LazyLock<Arc<gpui::RenderImage>> = LazyLock::new(|| {
        gpui::SvgRenderer::new(Arc::new(()))
            .render_single_frame(include_bytes!("reaction-heart.svg"), 1.)
            .expect("valid embedded heart")
    });
    matches!(text, "❤" | "❤️").then(|| HEART.clone())
}

#[derive(Default)]
pub(super) struct Choices {
    target: Option<(i64, i64)>,
    items: Vec<Kind>,
    allow_custom: bool,
    expanded: bool,
}

impl Choices {
    fn parse(answer: &Value, premium: bool) -> Self {
        if !answer["unavailability_reason"].is_null() {
            return Self::default();
        }
        let mut seen = HashSet::new();
        let items = ["top_reactions", "recent_reactions", "popular_reactions"]
            .into_iter()
            .flat_map(|key| answer[key].as_array().into_iter().flatten())
            .filter(|r| premium || r["needs_premium"] != true)
            .filter_map(|r| Kind::parse(&r["type"]))
            .filter(|kind| *kind != Kind::Paid && seen.insert(kind.clone()))
            .collect();
        Self { items, allow_custom: premium && answer["allow_custom_emoji"] == true, ..Self::default() }
    }

    fn permits(&self, kind: &Kind) -> bool {
        self.items.contains(kind) || (self.allow_custom && matches!(kind, Kind::Custom(_)))
    }
}

fn available(chat: i64, id: i64) -> Value {
    json!({"@type":"getMessageAvailableReactions", "chat_id":chat, "message_id":id, "row_size":6})
}

fn reaction_type(kind: &Kind) -> Option<Value> {
    Some(match kind {
        Kind::Emoji(text) => json!({"@type":"reactionTypeEmoji","emoji":text.as_ref()}),
        Kind::Custom(id) => json!({"@type":"reactionTypeCustomEmoji","custom_emoji_id":id.to_string()}),
        Kind::Paid => return None,
    })
}

fn request(chat: i64, id: i64, kind: &Kind, remove: bool) -> Option<Value> {
    let reaction = reaction_type(kind)?;
    let action = if remove { "removeMessageReaction" } else { "addMessageReaction" };
    let mut req = json!({"@type":action, "chat_id":chat, "message_id":id, "reaction_type":reaction});
    if !remove {
        req["is_big"] = json!(false);
        req["update_recent_reactions"] = json!(true);
    }
    Some(req)
}

/// Reaction state that outlives one message menu.
#[derive(Default)]
pub(super) struct Local {
    /// The quick reaction choices are open in Settings.
    picking: bool,
    /// Custom emoji a Premium account may pick as its quick reaction.
    custom: Vec<i64>,
    custom_loading: bool,
    /// Unread reaction search in flight: (chat, forum topic or 0).
    jump: Option<(i64, i32)>,
}

/// `setDefaultReactionType`. Custom emoji need Premium; Stars are never a default.
fn default_request(kind: &Kind, premium: bool) -> Option<Value> {
    if matches!(kind, Kind::Custom(_)) && !premium {
        return None;
    }
    Some(json!({"@type":"setDefaultReactionType", "reaction_type":reaction_type(kind)?}))
}

/// Telegram's active emoji, then custom emoji for Premium. The current choice
/// stays listed (first) even when it is no longer offered.
fn quick_choices(active: &[SharedString], custom: &[i64], premium: bool, current: Option<&Kind>) -> Vec<Kind> {
    let offered = active.iter().cloned().map(Kind::Emoji).chain(custom.iter().filter(|_| premium).map(|id| Kind::Custom(*id)));
    let mut out: Vec<Kind> = Vec::new();
    for kind in offered {
        if !out.contains(&kind) {
            out.push(kind);
        }
    }
    if let Some(kind) = current.filter(|k| **k != Kind::Paid && !out.contains(k)) {
        out.insert(0, kind.clone());
    }
    out
}

fn custom_ids(found: &Value) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::new();
    for id in found["stickers"].as_array().into_iter().flatten().map(|s| int(&s["full_type"]["custom_emoji_id"])) {
        if id != 0 && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

/// What a double-click on a message does.
#[derive(Debug, PartialEq)]
pub(super) enum DoubleClick {
    Reply,
    React(Kind),
    Nothing,
}

/// Replying is the default. Opting in sends the quick reaction instead, never
/// a reply when reacting isn't possible. A drag that selected text is neither.
fn double_click(reacts: bool, default: Option<&Kind>, selecting: bool, can_reply: bool, can_react: bool) -> DoubleClick {
    match default.filter(|kind| reacts && **kind != Kind::Paid) {
        _ if selecting => DoubleClick::Nothing,
        Some(kind) if can_react => DoubleClick::React(kind.clone()),
        Some(_) => DoubleClick::Nothing,
        None if can_reply => DoubleClick::Reply,
        None => DoubleClick::Nothing,
    }
}

const UNREAD_ICON: &str = "icons/heart.svg";

fn forum_topic(topic: i32) -> Value {
    json!({"@type":"messageTopicForum", "forum_topic_id":topic})
}

/// Our messages with unseen reactions, in a chat or one forum topic.
fn unread_search(chat: i64, topic: Option<i32>) -> Value {
    let mut req = json!({"@type":"searchChatMessages", "chat_id":chat, "query":"", "from_message_id":0,
        "offset":0, "limit":100, "filter":{"@type":"searchMessagesFilterUnreadReaction"}});
    if let Some(topic) = topic {
        req["topic_id"] = forum_topic(topic);
    }
    req
}

/// Seen from the open history; never forced, so only what is on screen is read.
fn view_request(chat: i64, id: i64, topic: Option<i32>) -> Value {
    let source = if topic.is_some() { "messageSourceForumTopicHistory" } else { "messageSourceChatHistory" };
    json!({"@type":"viewMessages", "chat_id":chat, "message_ids":[id], "source":{"@type":source}, "force_read":false})
}

const NOTHING_UNREAD: &str = "No unread reactions here.";
/// How long to wait for a jump to show its message before giving up (×100 ms).
const ACK_POLLS: u32 = 80;

/// Where an unread-reaction search was asked: the chat or topic and its open window.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Asked {
    chat: i64,
    topic: Option<i32>,
    epoch: u64,
}

/// An answer counts only for the same account, still in front, in the same open window.
fn still_asked(asked: Asked, now: Option<Asked>, same_account: bool, in_front: bool) -> bool {
    same_account && in_front && now == Some(asked)
}

/// What a search answer leads to. Nothing here can read every reaction.
#[derive(Debug, PartialEq)]
enum Next {
    Jump(i64),
    Notice(String),
}

fn next_step(result: Result<Value, impl std::fmt::Display>, topic: Option<i32>) -> Next {
    match result {
        Ok(found) => oldest_unread(&found, topic).map_or_else(|| Next::Notice(NOTHING_UNREAD.into()), Next::Jump),
        Err(error) => Next::Notice(error.to_string()),
    }
}

/// The oldest match that really belongs where it was asked for. Messages
/// without a forum topic are General's (1).
fn oldest_unread(found: &Value, topic: Option<i32>) -> Option<i64> {
    let in_topic = |m: &Value| match (topic, m["topic_id"]["@type"].as_str()) {
        (None, _) => true,
        (Some(t), Some("messageTopicForum")) => int(&m["topic_id"]["forum_topic_id"]) == t as i64,
        (Some(t), _) => t == 1,
    };
    found["messages"].as_array()?.iter().filter(|&m| in_topic(m)).map(|m| int(&m["id"])).filter(|id| *id != 0).min()
}

impl Hotline {
    /// Double-click on a message bubble: reply, or the quick reaction when chosen in Settings.
    pub(super) fn message_double_clicked(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.store.find_message(id) else { return };
        let Some(chat) = self.store.chats.get(&message.chat_id) else { return };
        let chat_id = chat.id;
        let can_reply = self.bottom_bar(chat) == convo::BottomBar::Composer && self.message_props(message).reply;
        let can_react = message.sending == Sending::Sent
            && !message.is_service()
            && self.secret_allows(chat.kind, secret::Feature::React);
        let selecting = self.selection.as_ref().is_some_and(|s| s.id == id);
        match double_click(self.prefs.double_click_reacts, self.store.default_reaction.as_ref(), selecting, can_reply, can_react) {
            // Reacting leaves focus, the selection and any reply being written alone.
            DoubleClick::React(kind) => self.tap_reaction(chat_id, id, kind, cx),
            DoubleClick::Reply => self.start_reply(id, window, cx),
            DoubleClick::Nothing => {}
        }
    }

    /// The conversation on screen that counts its own unread reactions: a
    /// chat's history or one forum topic, not comments nor the topic list.
    fn reaction_scope(&self) -> Option<(i64, Option<i32>)> {
        let open = self.store.open.as_ref().filter(|o| !o.topic_list)?;
        match &open.thread {
            None => Some((open.chat_id, None)),
            Some(_) => self.shown_topic().map(|topic| (open.chat_id, Some(topic))),
        }
    }

    fn unread_reaction_count(&self) -> i32 {
        match self.reaction_scope() {
            Some((chat, None)) => self.store.chats.get(&chat).map_or(0, |c| c.unread_reactions),
            Some((chat, Some(topic))) => self.topic(chat, topic).map_or(0, |t| t.reactions),
            None => 0,
        }
    }

    fn reaction_asked(&self) -> Option<Asked> {
        let (chat, topic) = self.reaction_scope()?;
        Some(Asked { chat, topic, epoch: self.store.open.as_ref()?.epoch })
    }

    /// Go to the oldest of our messages with an unseen reaction here, and mark
    /// only that one seen once the jump has shown it.
    pub(super) fn jump_to_reaction(&mut self, cx: &mut Context<Self>) {
        let Some(asked) = self.reaction_asked() else { return };
        let (chat, topic) = (asked.chat, asked.topic);
        let key = (chat, topic.unwrap_or(0));
        if self.reaction_local.jump == Some(key) {
            return;
        }
        self.reaction_local.jump = Some(key);
        let td = self.store.td.clone();
        let answer = td.request(unread_search(chat, topic));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            let jumped = this.update(cx, |this, cx| {
                if this.reaction_local.jump == Some(key) {
                    this.reaction_local.jump = None;
                }
                // Only for the window it was asked in, while that account is in front.
                let front = this.account_active && !this.app_lock.locked;
                if !still_asked(asked, this.reaction_asked(), Arc::ptr_eq(&td, &this.store.td), front) {
                    return None;
                }
                match next_step(result, topic) {
                    Next::Jump(id) => {
                        this.jump_in_open(id, cx);
                        Some(id)
                    }
                    Next::Notice(text) => {
                        this.show_notice(text, cx);
                        None
                    }
                }
            });
            let Ok(Some(id)) = jumped else { return };
            // The jump may still be loading history, which renews the window's epoch, so from here
            // the chat or topic must stay put and the message must be shown. A miss or leaving reads nothing.
            for _ in 0..ACK_POLLS {
                let shown = this.update(cx, |this, _| {
                    let front = Arc::ptr_eq(&td, &this.store.td) && this.account_active && !this.app_lock.locked;
                    (front && this.reaction_scope() == Some((chat, topic))).then(|| {
                        this.convo.highlight == Some(id) && this.store.open.as_ref().is_some_and(|o| o.index_of(id).is_some())
                    })
                });
                match shown {
                    Ok(Some(true)) => {
                        td.send(view_request(chat, id, topic));
                        return;
                    }
                    Ok(Some(false)) => cx.background_executor().timer(Duration::from_millis(100)).await,
                    _ => return,
                }
            }
        })
        .detach();
    }

    /// The heart above jump-to-bottom: the next unseen reaction to our messages.
    pub(super) fn render_reaction_button(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let count = self.unread_reaction_count();
        if count <= 0 {
            return None;
        }
        let button = div()
            .relative()
            .child(
                div()
                    .id("jump-reaction")
                    .map(tab_button)
                    .tooltip(tip("Next Reaction"))
                    .size(px(40.))
                    .rounded_full()
                    .bg(theme::raised())
                    .border_1()
                    .border_color(theme::edge())
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::badge_muted()))
                    .active(|s| s.opacity(0.75))
                    .child(icon(UNREAD_ICON, 18., theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.jump_to_reaction(cx))),
            )
            .child(div().absolute().top(px(-8.)).right(px(-4.)).child(badge(count, false)));
        Some(motion::appear(button, "reaction-jump-in", motion::FAST, 10.))
    }

    // -- quick reaction in Settings -------------------------------------------

    pub(super) fn quick_reaction_picking(&self) -> bool {
        self.reaction_local.picking
    }

    pub(super) fn quick_reaction_art(&self) -> Option<AnyElement> {
        self.store.default_reaction.as_ref().map(|kind| self.reaction_art(kind, 22., false))
    }

    pub(super) fn toggle_quick_reaction_picker(&mut self, cx: &mut Context<Self>) {
        self.reaction_local.picking = !self.reaction_local.picking;
        cx.notify();
        let local = &self.reaction_local;
        if !local.picking || local.custom_loading || !local.custom.is_empty() || !(self.premium() || self.demo) {
            return;
        }
        self.reaction_local.custom_loading = true;
        let td = self.store.td.clone();
        let answer = td.request(json!({"@type":"getStickers", "sticker_type":{"@type":"stickerTypeCustomEmoji"},
            "query":"", "limit":60, "chat_id":0}));
        cx.spawn(async move |this, cx| {
            let answer = answer.await;
            this.update(cx, |this, cx| {
                this.reaction_local.custom_loading = false;
                let Ok(found) = answer else { return };
                if !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                this.store.note_custom_emoji(&found);
                this.reaction_local.custom = custom_ids(&found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Choices for the account's quick reaction, the current one highlighted.
    pub(super) fn quick_reaction_grid(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.reaction_local.picking {
            return None;
        }
        let current = self.store.default_reaction.as_ref();
        let premium = self.premium() || self.demo;
        let mut grid = div().id("quick-reaction-choices").flex().flex_wrap().w_full().max_h(px(196.)).overflow_y_scroll().px(px(10.)).py(px(6.));
        let mut any = false;
        for (ix, kind) in quick_choices(&self.store.active_reactions, &self.reaction_local.custom, premium, current).into_iter().enumerate() {
            // Never a stand-in for custom emoji art that hasn't loaded.
            if let Kind::Custom(id) = kind
                && self.store.custom_emoji_path(id).is_none()
                && self.store.custom_emoji_animated(id).is_none()
            {
                continue;
            }
            any = true;
            let art = self.reaction_art(&kind, 24., true);
            grid = grid.child(
                div()
                    .id(("quick-reaction-choice", ix))
                    .map(tab_button)
                    .size(px(38.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(20.))
                    .cursor_pointer()
                    .when(current == Some(&kind), |d| d.bg(theme::accent_soft()))
                    .hover(|s| s.bg(theme::overlay(0.1)))
                    .child(art)
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_quick_reaction(kind.clone(), cx))),
            );
        }
        any.then(|| grid.into_any_element())
    }

    fn choose_quick_reaction(&mut self, kind: Kind, cx: &mut Context<Self>) {
        self.reaction_local.picking = false;
        cx.notify();
        if self.store.default_reaction.as_ref() == Some(&kind) {
            return;
        }
        // TDLib confirms with `updateDefaultReactionType`.
        if let Some(request) = default_request(&kind, self.premium() || self.demo) {
            self.request_logged(request, cx);
        }
    }
    fn reaction_menu_open(&self, chat: i64, id: i64) -> bool {
        self.menu.is_some_and(|m| m.target == MenuTarget::Message(id))
            && self.store.find_message(id).is_some_and(|m| m.chat_id == chat)
    }

    pub(super) fn quick_reactions(&self, chat: i64, id: i64) -> impl Future<Output = Option<Vec<(&'static str, SharedString)>>> + use<> {
        let allowed = self.store.find_message(id).is_some_and(|m| m.sending == Sending::Sent)
            && self.store.chats.get(&chat).is_some_and(|c| self.secret_allows(c.kind, secret::Feature::React));
        let answer = allowed.then(|| self.store.td.request(available(chat, id)));
        let premium = self.premium() || self.demo;
        async move {
            let Some(answer) = answer else { return Some(Vec::new()) };
            let choices = Choices::parse(&answer.await.ok()?, premium);
            let has_custom = choices.allow_custom || choices.items.iter().any(|k| matches!(k, Kind::Custom(_)));
            let mut emoji = choices.items.into_iter().filter_map(|kind| match kind {
                Kind::Emoji(text) => Some(text),
                _ => None,
            });
            let quick: Vec<_> = ["r0", "r1", "r2", "r3", "r4", "r5"].into_iter().zip(&mut emoji).collect();
            // A custom-only picker needs the existing animated grid.
            if quick.is_empty() && has_custom { None } else { Some(quick) }
        }
    }

    pub(super) fn load_reactions(&mut self, id: i64, expanded: bool, cx: &mut Context<Self>) {
        self.reactions = Choices::default();
        let Some(message) = self.store.find_message(id).filter(|m| m.sending == Sending::Sent) else { return };
        let chat = message.chat_id;
        if !self.store.chats.get(&chat).is_some_and(|c| self.secret_allows(c.kind, secret::Feature::React)) {
            return;
        }
        let td = self.store.td.clone();
        let answer = td.request(available(chat, id));
        cx.spawn(async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.reaction_menu_open(chat, id) {
                    return;
                }
                let mut choices = Choices::parse(&answer, this.premium() || this.demo);
                choices.target = Some((chat, id));
                choices.expanded = expanded;
                for kind in &choices.items {
                    if let Kind::Custom(id) = kind {
                        this.store.want_emoji_id(*id);
                    }
                }
                this.fetch_custom_emoji(cx);
                if choices.allow_custom {
                    this.reaction_stickers(chat, id, cx);
                }
                this.reactions = choices;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn add_reaction_stickers(&mut self, chat: i64, id: i64, ids: Vec<i64>, cx: &mut Context<Self>) {
        if !self.reaction_menu_open(chat, id) || self.reactions.target != Some((chat, id)) || !self.reactions.allow_custom {
            return;
        }
        for id in ids {
            let kind = Kind::Custom(id);
            if !self.reactions.items.contains(&kind) {
                self.reactions.items.push(kind);
            }
        }
        cx.notify();
    }

    pub(super) fn tap_reaction(&mut self, chat: i64, id: i64, kind: Kind, cx: &mut Context<Self>) {
        let Some(message) = self.store.find_message(id).filter(|m| m.chat_id == chat && m.sending == Sending::Sent) else {
            return;
        };
        let chosen = message.reactions.iter().any(|r| r.chosen && r.kind == kind);
        let Some(req) = request(chat, id, &kind, chosen) else { return };
        let from_menu = self.reaction_menu_open(chat, id) && self.reactions.target == Some((chat, id));
        self.menu = None;
        cx.notify();
        if chosen || (from_menu && self.reactions.permits(&kind)) {
            self.request_logged(req, cx);
            return;
        }
        // A visible reaction count doesn't imply that this account can add it.
        let Some(open) = &self.store.open else { return };
        let epoch = open.epoch;
        let td = self.store.td.clone();
        let answer = td.request(available(chat, id));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.store.window_is(chat, epoch) {
                    return;
                }
                let Some(current) = this.store.find_message(id) else { return };
                if current.reactions.iter().any(|r| r.chosen && r.kind == kind) {
                    return;
                }
                match result {
                    Ok(answer) if Choices::parse(&answer, this.premium() || this.demo).permits(&kind) => {
                        this.request_logged(req, cx)
                    }
                    Ok(_) => this.show_notice("You can’t add this reaction to this message.", cx),
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn reaction_art(&self, kind: &Kind, size: f32, hover: bool) -> AnyElement {
        match kind {
            Kind::Emoji(text) => match reaction_image(text) {
                Some(image) => img(image).size(px(size)).flex_none().into_any_element(),
                None => div().font_family("Apple Color Emoji").child(text.clone()).into_any_element(),
            },
            Kind::Paid => div().child("⭐").into_any_element(),
            Kind::Custom(id) => {
                let still = match self.store.custom_emoji_path(*id) {
                    Some(path) => {
                        img(PathBuf::from(path.as_ref())).size(px(size)).object_fit(ObjectFit::Contain).into_any_element()
                    }
                    None => div().child("✨").into_any_element(),
                };
                match self.store.custom_emoji_animated(*id) {
                    Some(anim) => stickers::sticker_icon(&self.store, anim, still, size, hover),
                    None => still,
                }
            }
        }
    }

    pub(super) fn reaction_menu(&self, chat: i64, id: i64, cx: &mut Context<Self>) -> Option<Div> {
        let choices = &self.reactions;
        if choices.target != Some((chat, id)) {
            return None;
        }
        // Never offer a row of identical stand-ins for unloaded custom emoji.
        let items: Vec<_> = choices
            .items
            .iter()
            .filter(|kind| match kind {
                Kind::Custom(id) => {
                    self.store.custom_emoji_path(*id).is_some() || self.store.custom_emoji_animated(*id).is_some()
                }
                _ => true,
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        let more = items.len() > 6;
        let limit = if more && !choices.expanded { 5 } else { items.len() };
        let mut grid = div().id("reaction-options").flex().flex_wrap().w_full().max_h(px(140.)).overflow_y_scroll();
        for (ix, kind) in items.into_iter().take(limit).enumerate() {
            let art = self.reaction_art(kind, 23., true);
            let kind = kind.clone();
            grid = grid.child(
                div()
                    .id(("quick-reaction", ix))
                    .map(tab_button)
                    .size(px(35.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(19.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::overlay(0.1)))
                    .child(art)
                    .on_click(cx.listener(move |this, _, _, cx| this.tap_reaction(chat, id, kind.clone(), cx))),
            );
        }
        if more && !choices.expanded {
            grid = grid.child(icon_button("more-reactions", ic::CHEVRON_DOWN, 35.).on_click(cx.listener(|this, _, _, cx| {
                this.reactions.expanded = true;
                cx.notify();
            })));
        }
        Some(div().pb(px(4.)).child(grid).child(div().h(px(1.)).mt(px(4.)).bg(theme::edge())))
    }

    /// Count, or one or two overlapping faces when `pill_reactors` accepts them.
    /// `ring` matches the chip fill so the overlap stays readable on every pill color.
    pub(super) fn reaction_pill_tail(&self, chat: &crate::store::Chat, reaction: &crate::store::Reaction, ring: gpui::Rgba) -> AnyElement {
        use crate::store::Sender;
        let known = |sender| !self.store.sender_name(sender).is_empty();
        // Only a two-person private or secret chat is unambiguous when Telegram omits recent senders.
        let me = self.store.me;
        let direct = (me > 0).then(|| chat.user_id()).flatten().filter(|peer| *peer > 0).map(|peer| (Sender::User(me), Sender::User(peer)));
        match pill_reactors(&reaction.kind, reaction.count, reaction.chosen, &reaction.recent, direct, known) {
            Some(senders) => {
                let mut row = div().flex().items_center().h(px(18.)).line_height(px(18.));
                for (ix, sender) in senders.into_iter().enumerate() {
                    let (photo, accent) = self.store.sender_photo(sender);
                    let name = self.store.sender_name(sender);
                    row = row.child(
                        super::widgets::avatar(&self.store, photo, accent, &name, 18.)
                            .when(ix > 0, |face| face.ml(px(-7.)))
                            .border_1()
                            .border_color(ring),
                    );
                }
                row.into_any_element()
            }
            None => div()
                .h(px(18.))
                .flex()
                .items_center()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(13.))
                .line_height(px(18.))
                .child(gpui::SharedString::from(crate::util::compact_count(reaction.count)))
                .into_any_element(),
        }
    }
}

/// Faces for a reaction pill. Unique real `recent` senders when they match `count`
/// and every one is `known`. When `recent` is empty, `direct` is `(self, peer)` of
/// a two-person private or secret chat: chosen self, the peer, or both — only if
/// that assignment is unambiguous. Groups, channels, paid, hidden, anonymous and
/// incomplete identities keep the count. Never fetches identities.
pub(super) fn pill_reactors(
    kind: &Kind,
    count: i32,
    chosen: bool,
    recent: &[crate::store::Sender],
    direct: Option<(crate::store::Sender, crate::store::Sender)>,
    mut known: impl FnMut(crate::store::Sender) -> bool,
) -> Option<Vec<crate::store::Sender>> {
    use crate::store::Sender;
    if matches!(kind, Kind::Paid) || !(1..=2).contains(&count) {
        return None;
    }
    let mut unique = Vec::new();
    for sender in recent {
        let real = match *sender {
            Sender::User(id) if id > 0 => true,
            Sender::Chat(id) if id != 0 => true,
            _ => false,
        };
        if real && !unique.contains(sender) {
            unique.push(*sender);
        }
    }
    if recent.is_empty() {
        let (me, peer) = direct?;
        return match count {
            1 if chosen && known(me) => Some(vec![me]),
            1 if !chosen && me != peer && known(peer) => Some(vec![peer]),
            2 if chosen && me != peer && known(me) && known(peer) => Some(vec![me, peer]),
            _ => None,
        };
    }
    (unique.len() == count as usize && unique.iter().all(|sender| known(*sender))).then_some(unique)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emoji(s: &'static str) -> Value {
        json!({"type":{"@type":"reactionTypeEmoji","emoji":s}})
    }

    #[test]
    fn heart_presentation_keeps_telegram_identity() {
        for wire in ["❤", "❤️"] {
            let text = SharedString::from(wire);
            let image = reaction_image(&text).unwrap();
            // GPUI stores straight-alpha BGRA pixels.
            let bytes = image.as_bytes(0).unwrap();
            assert_eq!(bytes[3], 0);
            let red = bytes.chunks_exact(4).filter(|p| p[3] == 255 && p[2] > 190 && p[1] < 110 && p[0] < 110);
            assert!(red.count() > bytes.len() / 10);
            let kind = Kind::Emoji(text);
            assert_eq!(request(3, 17, &kind, false).unwrap()["reaction_type"]["emoji"], wire);
        }
        for other in ["🤍", "❤️‍🔥", "🔥"] {
            assert!(reaction_image(other).is_none());
        }
    }

    #[test]
    fn only_exact_available_emoji_are_offered_in_telegram_order() {
        let answer = json!({"top_reactions":[emoji("❤"),emoji("🔥")],
            "recent_reactions":[emoji("❤"),emoji("👏")],
            "popular_reactions":[emoji("🎉"),{"type":{"@type":"reactionTypePaid"}}]});
        let choices = Choices::parse(&answer, false);
        assert_eq!(choices.items, ["❤", "🔥", "👏", "🎉"].map(|s| Kind::Emoji(s.into())));
        assert!(!choices.permits(&Kind::Emoji("❤️".into())));
        assert_eq!(request(3, 17, &choices.items[0], false).unwrap()["reaction_type"]["emoji"], "❤");
        assert!(request(3, 17, &Kind::Paid, false).is_none());
    }

    #[test]
    fn custom_sticker_ids_survive_add_and_remove_without_using_the_display_glyph() {
        let raw = json!({"@type":"reactionTypeCustomEmoji", "custom_emoji_id":"5481812745104381123"});
        let kind = Kind::parse(&raw).unwrap();
        for remove in [true, false] {
            let req = request(-5, 41, &kind, remove).unwrap();
            assert_eq!(req["chat_id"], -5);
            assert_eq!(req["message_id"], 41);
            assert_eq!(req["reaction_type"], raw);
            assert_eq!(req["@type"], if remove { "removeMessageReaction" } else { "addMessageReaction" });
        }
        assert_ne!(kind, Kind::Custom(123));
        assert!(Kind::parse(&json!({"@type":"reactionTypeCustomEmoji"})).is_none());
    }

    #[test]
    fn premium_and_restrictions_are_per_message() {
        let mut answer = json!({"allow_custom_emoji":true, "top_reactions":[
            {"type":{"@type":"reactionTypeCustomEmoji","custom_emoji_id":"9"},"needs_premium":true},
            {"type":{"@type":"reactionTypeCustomEmoji","custom_emoji_id":"7"},"needs_premium":false}]});
        let basic = Choices::parse(&answer, false);
        assert!(basic.permits(&Kind::Custom(7)));
        assert!(!basic.permits(&Kind::Custom(9)));
        assert!(!basic.permits(&Kind::Custom(10)));
        assert!(Choices::parse(&answer, true).permits(&Kind::Custom(10)));
        answer["allow_custom_emoji"] = json!(false);
        assert!(!Choices::parse(&answer, true).permits(&Kind::Custom(10)));
        answer["unavailability_reason"] = json!({"@type":"reactionUnavailabilityReasonRestricted"});
        assert!(Choices::parse(&answer, true).items.is_empty());
        assert!(!Choices::parse(&Value::Null, true).permits(&Kind::Custom(7)));
    }

    #[test]
    fn double_click_replies_by_default_and_reacts_only_when_chosen_and_allowed() {
        let thumbs = Kind::Emoji("👍".into());
        let d = |reacts, default: Option<&Kind>, selecting, reply, react| double_click(reacts, default, selecting, reply, react);
        assert_eq!(d(false, Some(&thumbs), false, true, true), DoubleClick::Reply);
        assert_eq!(d(false, Some(&thumbs), false, false, true), DoubleClick::Nothing);
        assert_eq!(d(true, Some(&thumbs), false, true, true), DoubleClick::React(thumbs.clone()));
        assert_eq!(d(true, Some(&Kind::Custom(9)), false, false, true), DoubleClick::React(Kind::Custom(9)));
        // Opting in never turns into a reply where reacting isn't allowed.
        assert_eq!(d(true, Some(&thumbs), false, true, false), DoubleClick::Nothing);
        // Telegram hasn't said which reaction is ours yet: keep replying.
        assert_eq!(d(true, None, false, true, true), DoubleClick::Reply);
        assert_eq!(d(true, Some(&Kind::Paid), false, true, true), DoubleClick::Reply);
        // A drag that selected text keeps it, whichever action is chosen.
        assert_eq!(d(false, None, true, true, true), DoubleClick::Nothing);
        assert_eq!(d(true, Some(&thumbs), true, true, true), DoubleClick::Nothing);
    }

    #[test]
    fn quick_reaction_choices_offer_custom_emoji_only_with_premium() {
        let active = ["👍", "❤", "🔥", "👍"].map(SharedString::from);
        let emoji = |s: &'static str| Kind::Emoji(s.into());
        assert_eq!(quick_choices(&active, &[7, 7, 8], false, Some(&emoji("❤"))), vec![emoji("👍"), emoji("❤"), emoji("🔥")]);
        let premium = quick_choices(&active, &[7, 8], true, Some(&Kind::Custom(8)));
        assert_eq!(premium, vec![emoji("👍"), emoji("❤"), emoji("🔥"), Kind::Custom(7), Kind::Custom(8)]);
        // A choice Telegram no longer offers still shows as the current one.
        assert_eq!(quick_choices(&active, &[], false, Some(&Kind::Custom(5)))[0], Kind::Custom(5));
        assert_eq!(quick_choices(&active, &[], false, Some(&Kind::Paid)).len(), 3);
        assert!(quick_choices(&[], &[], true, None).is_empty());

        let set = default_request(&emoji("🔥"), false).unwrap();
        assert_eq!(set, json!({"@type":"setDefaultReactionType", "reaction_type":{"@type":"reactionTypeEmoji","emoji":"🔥"}}));
        assert!(default_request(&Kind::Custom(7), false).is_none());
        let custom = default_request(&Kind::Custom(5368324170671202286), true).unwrap();
        assert_eq!(custom["reaction_type"]["custom_emoji_id"], "5368324170671202286");
        assert!(default_request(&Kind::Paid, true).is_none());

        let found = json!({"stickers":[{"full_type":{"custom_emoji_id":"7"}}, {"full_type":{"custom_emoji_id":"7"}},
            {"full_type":{"@type":"stickerFullTypeRegular"}}, {"full_type":{"custom_emoji_id":"8"}}]});
        assert_eq!(custom_ids(&found), vec![7, 8]);
    }

    #[test]
    fn unread_reactions_stay_in_their_chat_or_topic() {
        let whole = unread_search(-5, None);
        assert_eq!((whole["chat_id"].as_i64(), whole["filter"]["@type"].as_str()), (Some(-5), Some("searchMessagesFilterUnreadReaction")));
        assert!(whole["topic_id"].is_null());
        assert_eq!(unread_search(-5, Some(7))["topic_id"], json!({"@type":"messageTopicForum", "forum_topic_id":7}));
        // Only the matched message, from the history on screen, never forced.
        for (topic, source) in [(None, "messageSourceChatHistory"), (Some(7), "messageSourceForumTopicHistory")] {
            let view = view_request(-5, 40, topic);
            assert_eq!((view["message_ids"].clone(), view["force_read"].clone()), (json!([40]), json!(false)));
            assert_eq!(view["source"]["@type"], source);
        }

        let forum = |id: i64, topic: i64| json!({"id": id, "topic_id": {"@type":"messageTopicForum", "forum_topic_id": topic}});
        let found = json!({"messages":[forum(90, 7), forum(30, 3), json!({"id": 20}), forum(60, 7), json!({"id": 0})]});
        assert_eq!(oldest_unread(&found, None), Some(20));
        assert_eq!(oldest_unread(&found, Some(7)), Some(60));
        assert_eq!(oldest_unread(&found, Some(1)), Some(20));
        assert_eq!(oldest_unread(&found, Some(4)), None);
        assert_eq!(oldest_unread(&json!({"messages":[]}), None), None);
        assert_eq!(oldest_unread(&Value::Null, None), None);

        use gpui::AssetSource;
        assert!(crate::assets::Assets.load(UNREAD_ICON).unwrap().is_some());
    }

    #[test]
    fn empty_or_wrong_topic_results_only_show_a_notice() {
        let forum = |id: i64, topic: i64| json!({"id": id, "topic_id": {"@type":"messageTopicForum", "forum_topic_id": topic}});
        let ok = |found: Value| Ok::<_, String>(found);
        let nothing = Next::Notice(NOTHING_UNREAD.into());
        // A stale counter, another topic's matches or a garbled answer never read anything.
        assert_eq!(next_step(ok(json!({"messages":[]})), None), nothing);
        assert_eq!(next_step(ok(json!({"messages":[forum(30, 3), forum(31, 9)]})), Some(7)), nothing);
        assert_eq!(next_step(ok(Value::Null), Some(7)), nothing);
        assert_eq!(next_step(ok(json!({"messages":[forum(50, 7), forum(30, 3)]})), Some(7)), Next::Jump(50));
        assert_eq!(next_step(Err::<Value, _>("FLOOD_WAIT"), None), Next::Notice("FLOOD_WAIT".into()));

        // Late answers count only for the same account in front and the same open window.
        let asked = Asked { chat: -5, topic: Some(7), epoch: 4 };
        assert!(still_asked(asked, Some(asked), true, true));
        assert!(!still_asked(asked, Some(Asked { epoch: 5, ..asked }), true, true));
        assert!(!still_asked(asked, Some(Asked { topic: Some(8), ..asked }), true, true));
        assert!(!still_asked(asked, Some(Asked { topic: None, ..asked }), true, true));
        assert!(!still_asked(asked, None, true, true));
        assert!(!still_asked(asked, Some(asked), false, true));
        assert!(!still_asked(asked, Some(asked), true, false));
    }

    #[test]
    fn pill_faces_follow_count_and_skip_hidden_or_duplicate_gaps() {
        use crate::store::Sender;
        let (me, ada, bo) = (Sender::User(1), Sender::User(3), Sender::User(4));
        let known = |sender: Sender| matches!(sender, Sender::User(id) if matches!(id, 1 | 3 | 4));
        let emoji = Kind::Emoji("🔥".into());
        let custom = Kind::Custom(9);

        let faces = |count, chosen, recent: &[Sender], direct| pill_reactors(&emoji, count, chosen, recent, direct, known);
        assert_eq!(faces(1, false, &[ada], None).unwrap(), vec![ada]);
        assert_eq!(pill_reactors(&custom, 2, false, &[ada, bo], None, known).unwrap(), vec![ada, bo]);
        assert_eq!(faces(2, true, &[ada, me], None).unwrap(), vec![ada, me]);

        assert!(faces(3, true, &[ada, bo, me], None).is_none());
        assert!(faces(4, false, &[ada], None).is_none());
        assert!(faces(0, true, &[], Some((me, ada))).is_none());
        assert!(pill_reactors(&Kind::Paid, 1, true, &[], Some((me, ada)), known).is_none());

        assert_eq!(faces(1, false, &[ada, ada], None).unwrap(), vec![ada]);
        assert_eq!(faces(2, false, &[ada, ada, bo, ada], None).unwrap(), vec![ada, bo]);
        assert!(faces(2, false, &[ada, ada], None).is_none());

        assert!(faces(1, true, &[Sender::User(9)], Some((me, ada))).is_none());
        assert!(faces(2, true, &[ada, Sender::User(9)], Some((me, ada))).is_none());
        assert!(faces(2, true, &[ada], Some((me, ada))).is_none());
        assert!(faces(1, true, &[Sender::User(0)], None).is_none());
        assert!(faces(1, false, &[Sender::Chat(0)], None).is_none());
        assert!(faces(1, true, &[], None).is_none());

        let direct = Some((me, ada));
        assert_eq!(faces(1, true, &[], direct).unwrap(), vec![me]);
        assert_eq!(faces(1, false, &[], direct).unwrap(), vec![ada]);
        assert_eq!(faces(2, true, &[], direct).unwrap(), vec![me, ada]);
        assert!(faces(2, false, &[], direct).is_none());
        assert!(faces(1, false, &[], Some((me, Sender::User(9)))).is_none());
        assert!(faces(1, true, &[], Some((Sender::User(9), ada))).is_none());
        assert!(faces(2, true, &[], Some((me, me))).is_none());
        assert!(faces(1, true, &[Sender::User(0)], direct).is_none());
    }
}
