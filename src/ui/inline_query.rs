//! Inline bots in the composer: typing "@bot query" asks that bot for
//! results while the query is typed, shown in a list (or a grid, for
//! pictures) above the field. Picking one sends it into the conversation on
//! screen, as a reply if one is being written.
//!
//! The list follows one conversation (chat, comment thread or forum topic)
//! and one composer text. Answers are dropped once either moved on, or the
//! account changed.

use std::{collections::HashMap, path::PathBuf, sync::Arc, time::Duration};

use crate::theme::px;
use gpui::{AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, ObjectFit, SharedString, div, img, prelude::*};
use serde_json::{Value, json};

use super::{Hotline, motion};
use crate::{
    store::{ChatKind, Store},
    theme,
};

/// Wait this long after the last keystroke before asking the bot.
const DEBOUNCE: Duration = Duration::from_millis(350);
/// Telegram usernames are at most 32 characters.
const MAX_USERNAME: usize = 32;
/// Columns of the picture grid.
const GRID_COLUMNS: usize = 4;
const CELL: f32 = 84.;
const THUMB: f32 = 40.;

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// A 64-bit id in TDLib's string form, whichever way it arrived.
fn long_id(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => int(other).to_string(),
    }
}

/// The bot username and query of a composer text of the form
/// "@username query". The space after the username is what starts a query;
/// everything after it, even nothing, is the query.
pub fn inline_query(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix('@')?;
    let end = rest.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(rest.len());
    let (name, after) = rest.split_at(end);
    if name.is_empty() || name.len() > MAX_USERNAME || name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    Some((name, after.strip_prefix(' ')?))
}

/// Whether "@bot query" may reach a bot from this chat. Never from a secret
/// chat, whose text must not leave it, nor from a chat not known yet.
pub fn inline_allowed(kind: Option<ChatKind>) -> bool {
    match kind {
        Some(ChatKind::Private { .. } | ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. } | ChatKind::Channel { .. }) => true,
        Some(ChatKind::Secret { .. }) | None => false,
    }
}

/// Where a query was typed: results are sent there and nowhere else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub chat_id: i64,
    /// Comment thread or topic root, 0 for the chat's own history.
    pub thread_id: i64,
    /// Forum topic, 0 outside forums.
    pub topic: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bot {
    pub user_id: i64,
    pub username: SharedString,
    pub placeholder: SharedString,
}

fn first_username(user: &Value) -> &str {
    match st(&user["usernames"]["editable_username"]) {
        "" => st(&user["usernames"]["active_usernames"][0]),
        editable => editable,
    }
}

/// The bot a `user` answers inline queries as, if it does.
pub fn parse_bot(user: &Value) -> Option<Bot> {
    let kind = &user["type"];
    if st(&kind["@type"]) != "userTypeBot" || kind["is_inline"].as_bool() != Some(true) {
        return None;
    }
    Some(Bot {
        user_id: int(&user["id"]),
        username: first_username(user).to_string().into(),
        placeholder: st(&kind["inline_query_placeholder"]).to_string().into(),
    })
}

/// Pictures go in a grid; everything else in a list with a title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Picture,
    Row,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    /// The answer this result came in: later pages have their own.
    pub query_id: String,
    pub id: String,
    pub shape: Shape,
    pub title: SharedString,
    pub description: SharedString,
    /// A still picture GPUI can draw, or 0.
    pub thumb: i32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub items: Vec<Item>,
    /// Offset for the next page; empty when there are no more.
    pub next_offset: String,
    /// The bot's "start me" button: its label and start parameter.
    pub start: Option<(SharedString, String)>,
}

impl Page {
    /// All pictures: shown as a grid.
    pub fn grid(&self) -> bool {
        !self.items.is_empty() && self.items.iter().all(|item| item.shape == Shape::Picture)
    }
}

/// A thumbnail GPUI can decode, as a file id; 0 if there is none.
fn still(store: &mut Store, thumbnail: &Value) -> i32 {
    let raster = matches!(
        st(&thumbnail["format"]["@type"]),
        "thumbnailFormatJpeg" | "thumbnailFormatPng" | "thumbnailFormatWebp" | "thumbnailFormatGif"
    );
    if raster { store.register_file(&thumbnail["file"]) } else { 0 }
}

/// The smallest size of a photo that still fills a grid cell.
fn photo_size(store: &mut Store, photo: &Value) -> i32 {
    let sizes = photo["sizes"].as_array().map(Vec::as_slice).unwrap_or_default();
    let fitting = sizes.iter().find(|size| int(&size["width"]).max(int(&size["height"])) >= 160).or(sizes.last());
    fitting.map(|size| store.register_file(&size["photo"])).unwrap_or(0)
}

fn parse_item(store: &mut Store, query_id: &str, v: &Value) -> Option<Item> {
    let text = |value: &Value| SharedString::from(st(value).to_string());
    let (shape, title, description, thumb): (Shape, SharedString, SharedString, i32) = match st(&v["@type"]) {
        "inlineQueryResultArticle" => (Shape::Row, text(&v["title"]), text(&v["description"]), still(store, &v["thumbnail"])),
        "inlineQueryResultContact" => {
            let contact = &v["contact"];
            let name = format!("{} {}", st(&contact["first_name"]), st(&contact["last_name"]));
            (Shape::Row, name.trim().to_string().into(), text(&contact["phone_number"]), still(store, &v["thumbnail"]))
        }
        "inlineQueryResultLocation" => {
            let location = &v["location"];
            let at = format!("{:.5}, {:.5}", location["latitude"].as_f64().unwrap_or(0.), location["longitude"].as_f64().unwrap_or(0.));
            (Shape::Row, text(&v["title"]), at.into(), still(store, &v["thumbnail"]))
        }
        "inlineQueryResultVenue" => {
            let venue = &v["venue"];
            (Shape::Row, text(&venue["title"]), text(&venue["address"]), still(store, &v["thumbnail"]))
        }
        "inlineQueryResultGame" => {
            let game = &v["game"];
            (Shape::Row, text(&game["title"]), text(&game["description"]), photo_size(store, &game["photo"]))
        }
        "inlineQueryResultAnimation" => (Shape::Picture, text(&v["title"]), "GIF".into(), still(store, &v["animation"]["thumbnail"])),
        "inlineQueryResultPhoto" => (Shape::Picture, text(&v["title"]), text(&v["description"]), photo_size(store, &v["photo"])),
        "inlineQueryResultSticker" => {
            let sticker = &v["sticker"];
            let thumb = if st(&sticker["format"]["@type"]) == "stickerFormatWebp" {
                store.register_file(&sticker["sticker"])
            } else {
                still(store, &sticker["thumbnail"])
            };
            (Shape::Picture, text(&sticker["emoji"]), "Sticker".into(), thumb)
        }
        "inlineQueryResultAudio" => {
            let audio = &v["audio"];
            let title = match st(&audio["title"]) {
                "" => text(&audio["file_name"]),
                title => title.to_string().into(),
            };
            (Shape::Row, title, text(&audio["performer"]), still(store, &audio["album_cover_thumbnail"]))
        }
        "inlineQueryResultDocument" => (Shape::Row, text(&v["title"]), text(&v["description"]), still(store, &v["document"]["thumbnail"])),
        "inlineQueryResultVideo" => (Shape::Row, text(&v["title"]), text(&v["description"]), still(store, &v["video"]["thumbnail"])),
        "inlineQueryResultVoiceNote" => (Shape::Row, text(&v["title"]), "Voice message".into(), 0),
        _ => return None,
    };
    let id = st(&v["id"]).to_string();
    if id.is_empty() {
        return None;
    }
    let title = if title.trim().is_empty() && shape == Shape::Row { description.clone() } else { title };
    Some(Item { query_id: query_id.to_string(), id, shape, title, description, thumb })
}

/// One answer of `getInlineQueryResults`.
pub fn parse_results(store: &mut Store, v: &Value) -> Page {
    let query_id = long_id(&v["inline_query_id"]);
    let items = v["results"].as_array().into_iter().flatten().filter_map(|r| parse_item(store, &query_id, r)).collect();
    let button = &v["button"];
    // Web app buttons need a web view, which Hotline doesn't have.
    let start = (st(&button["type"]["@type"]) == "inlineQueryResultsButtonTypeStartBot")
        .then(|| (SharedString::from(st(&button["text"]).to_string()), st(&button["type"]["parameter"]).to_string()))
        .filter(|(text, _)| !text.is_empty());
    Page { items, next_offset: st(&v["next_offset"]).to_string(), start }
}

pub fn results_request(bot_id: i64, chat_id: i64, query: &str, offset: &str) -> Value {
    json!({
        "@type": "getInlineQueryResults", "bot_user_id": bot_id, "chat_id": chat_id,
        "query": query, "offset": offset,
    })
}

pub fn send_request(chat_id: i64, item: &Item) -> Value {
    json!({
        "@type": "sendInlineQueryResultMessage", "chat_id": chat_id,
        "query_id": item.query_id, "result_id": item.id, "hide_via_bot": false,
    })
}

/// Arrow keys over the results: `None` is the text itself. Moving up from
/// the first row gives the keys back to the text; down never runs off the end.
pub fn step(selected: Option<usize>, delta: isize, len: usize, columns: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    match selected {
        None => (delta > 0).then_some(0),
        Some(ix) => {
            let next = ix as isize + delta * columns.max(1) as isize;
            if next < 0 { None } else { Some((next as usize).min(len - 1)) }
        }
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct Active {
    target: Target,
    /// The composer text the list follows; hidden once the text differs.
    text: String,
    /// As typed.
    username: String,
    query: String,
    bot: Option<Bot>,
    /// `None` until the first answer to the current query.
    page: Option<Page>,
    /// The query sequence `page` answers; only that query may page further
    /// or have its results picked.
    page_seq: u64,
    selected: Option<usize>,
    loading_more: bool,
}

#[derive(Default)]
pub struct State {
    active: Option<Active>,
    /// Usernames looked up so far (lowercased): the bot, or `None` for a
    /// name that isn't an inline bot.
    bots: HashMap<String, Option<Bot>>,
    /// Bumped by every new query and every close: older answers, pages and
    /// clicks are dropped.
    seq: u64,
    /// Escape closed the list over this composer text: it stays closed
    /// until the text changes.
    dismissed: Option<String>,
    /// Bumped by every "switch inline" press: only the latest may fill the
    /// composer once its bot's username arrives.
    switch_seq: u64,
}

impl State {
    /// Forget everything that belongs to the signed-in account.
    pub fn reset(&mut self) {
        *self = State { seq: self.seq + 1, switch_seq: self.switch_seq + 1, ..State::default() };
    }

    /// The composer holds `@username query` in `target`. Returns the sequence
    /// to look the query up under, or `None` if there is nothing new to ask.
    fn begin(&mut self, target: Target, text: String, username: String, query: String) -> Option<u64> {
        if self.dismissed.as_deref() == Some(text.as_str()) {
            return None;
        }
        self.dismissed = None;
        if let Some(active) = self.active.as_mut()
            && active.target == target
            && active.username.eq_ignore_ascii_case(&username)
        {
            active.text = text;
            if active.query == query {
                return None;
            }
            // The results and their next-page offset belong to the old
            // query: neither may be picked or paged once it changed.
            active.query = query;
            active.page = None;
            active.page_seq = 0;
            active.selected = None;
            active.loading_more = false;
        } else {
            self.active = Some(Active {
                target,
                text,
                username,
                query,
                bot: None,
                page: None,
                page_seq: 0,
                selected: None,
                loading_more: false,
            });
        }
        self.seq += 1;
        Some(self.seq)
    }

    /// Drop the list and outdate everything in flight. True if one was open.
    fn close(&mut self) -> bool {
        self.seq += 1;
        self.active.take().is_some()
    }

    /// An answer to query `seq` (a next page if `more`) arrived. False if it
    /// is stale and was dropped.
    fn accept(&mut self, seq: u64, target: Target, query: &str, page: Option<Page>, more: bool) -> bool {
        if self.seq != seq {
            return false;
        }
        let Some(active) = self.active.as_mut().filter(|a| a.target == target && a.query == query) else { return false };
        if more && active.page_seq != seq {
            return false;
        }
        active.loading_more = false;
        match (page, more) {
            (Some(page), true) => {
                if let Some(shown) = active.page.as_mut() {
                    shown.items.extend(page.items);
                    shown.next_offset = page.next_offset;
                }
            }
            // Nothing more to show for a failed next page.
            (None, true) => {
                if let Some(shown) = active.page.as_mut() {
                    shown.next_offset.clear();
                }
            }
            (page, false) => {
                active.page = Some(page.unwrap_or_default());
                active.page_seq = seq;
                active.selected = None;
            }
        }
        true
    }

    /// The next page to ask for, for the current query only: its sequence,
    /// bot and offset. Marks the page as loading.
    fn next_page(&mut self) -> Option<(u64, Bot, String)> {
        let seq = self.seq;
        let active = self.active.as_mut().filter(|a| !a.loading_more && a.page_seq == seq)?;
        let offset = active.page.as_ref().map(|p| p.next_offset.clone()).filter(|o| !o.is_empty())?;
        let bot = active.bot.clone()?;
        active.loading_more = true;
        Some((seq, bot, offset))
    }

    /// The result a click or Enter on the list of query `seq` means, if that
    /// list is still the one showing.
    fn pick(&self, seq: u64, ix: usize) -> Option<(Target, &Item)> {
        let active = self.active.as_ref().filter(|a| self.seq == seq && a.page_seq == seq)?;
        Some((active.target, active.page.as_ref()?.items.get(ix)?))
    }
}

/// A "switch inline" lookup finished: it may fill the composer only if it is
/// still the latest press and nothing was typed since.
pub fn switch_applies(ticket: u64, latest: u64, before: &str, now: &str) -> bool {
    ticket == latest && before == now
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

impl Hotline {
    /// The conversation whose composer is on screen.
    /// Every lookup, answer, click and switch goes through here: no target
    /// means no request at all.
    fn iq_target(&self) -> Option<Target> {
        let open = self.store.open.as_ref().filter(|o| !o.topic_list)?;
        if !inline_allowed(self.store.chats.get(&open.chat_id).map(|chat| chat.kind)) {
            return None;
        }
        let (thread_id, topic) = open.thread.as_ref().map(|t| (t.thread_id, t.topic)).unwrap_or((0, 0));
        Some(Target { chat_id: open.chat_id, thread_id, topic })
    }

    /// This account is in the window and unlocked.
    fn iq_in_front(&self) -> bool {
        self.account_active && !self.app_lock.locked
    }

    /// Queries may run, show and send: in front, and not editing.
    fn iq_usable(&self) -> bool {
        self.iq_in_front() && self.editing.is_none()
    }

    /// The list, if it belongs to what is on screen now.
    fn iq_visible(&self, cx: &gpui::App) -> Option<&Active> {
        let active = self.inline_query.active.as_ref()?;
        let current = self.iq_usable()
            && Some(active.target) == self.iq_target()
            && self.composer.read(cx).text().as_ref() == active.text;
        current.then_some(active)
    }

    fn iq_close(&mut self, cx: &mut Context<Self>) {
        if self.inline_query.close() {
            cx.notify();
        }
    }

    /// The composer text changed: start, update or end a query.
    pub(super) fn inline_bot_refresh(&mut self, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text().to_string();
        let usable = self.iq_usable();
        let parsed = inline_query(&text).filter(|_| usable).map(|(name, query)| (name.to_string(), query.to_string()));
        let (Some((username, query)), Some(target)) = (parsed, self.iq_target()) else {
            self.inline_query.dismissed = None;
            self.iq_close(cx);
            return;
        };
        let Some(seq) = self.inline_query.begin(target, text, username, query) else { return };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(DEBOUNCE).await;
            this.update(cx, |this, cx| this.iq_resolve(seq, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// The query settled: find the bot (once per username), then ask it.
    fn iq_resolve(&mut self, seq: u64, cx: &mut Context<Self>) {
        if self.inline_query.seq != seq {
            return;
        }
        let Some(active) = self.inline_query.active.as_ref() else { return };
        if Some(active.target) != self.iq_target() || !self.iq_usable() {
            self.iq_close(cx);
            return;
        }
        let key = active.username.to_ascii_lowercase();
        match self.inline_query.bots.get(&key).cloned() {
            Some(Some(bot)) => self.iq_fetch(seq, bot, String::new(), cx),
            Some(None) => self.iq_close(cx),
            None => {
                let td = self.store.td.clone();
                let username = active.username.clone();
                cx.spawn(async move |this, cx| {
                    let chat = td.request(json!({"@type": "searchPublicChat", "username": username})).await;
                    // `None`: unknown for now (a network error); not remembered.
                    let resolved = match chat {
                        Err(_) => None,
                        Ok(chat) if st(&chat["type"]["@type"]) != "chatTypePrivate" => Some(None),
                        Ok(chat) => {
                            let user = td.request(json!({"@type": "getUser", "user_id": int(&chat["type"]["user_id"])})).await;
                            user.ok().map(|user| parse_bot(&user))
                        }
                    };
                    this.update(cx, |this, cx| {
                        if !Arc::ptr_eq(&td, &this.store.td) {
                            return;
                        }
                        if let Some(found) = resolved.clone() {
                            if this.inline_query.bots.len() >= 256 {
                                this.inline_query.bots.clear();
                            }
                            this.inline_query.bots.insert(key, found);
                        }
                        if this.inline_query.seq != seq {
                            return;
                        }
                        match resolved.flatten() {
                            Some(bot) => this.iq_fetch(seq, bot, String::new(), cx),
                            None => this.iq_close(cx),
                        }
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// Ask the bot for a page of results: the first one for an empty
    /// `offset`, else the next one, added to those showing.
    fn iq_fetch(&mut self, seq: u64, bot: Bot, offset: String, cx: &mut Context<Self>) {
        let target = self.iq_target();
        if self.inline_query.seq != seq || !self.iq_usable() || self.inline_query.active.as_ref().map(|a| a.target) != target {
            self.iq_close(cx);
            return;
        }
        let Some(active) = self.inline_query.active.as_mut() else { return };
        active.bot = Some(bot.clone());
        let (target, query) = (active.target, active.query.clone());
        let more = !offset.is_empty();
        let td = self.store.td.clone();
        let response = td.request(results_request(bot.user_id, target.chat_id, &query, &offset));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td) || this.inline_query.seq != seq {
                    return;
                }
                // Locked or moved to another account while asking: drop it.
                if !this.iq_usable() {
                    this.iq_close(cx);
                    return;
                }
                let page = result.ok().map(|found| parse_results(&mut this.store, &found));
                if this.inline_query.accept(seq, target, &query, page, more) {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn iq_more(&mut self, cx: &mut Context<Self>) {
        if !self.iq_usable() {
            return;
        }
        let Some((seq, bot, offset)) = self.inline_query.next_page() else { return };
        self.iq_fetch(seq, bot, offset, cx);
        cx.notify();
    }

    /// Arrow keys in the composer while results are showing. False if the
    /// key is the text's.
    pub(super) fn inline_bot_move(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(page) = self.iq_visible(cx).and_then(|a| a.page.as_ref()).filter(|p| !p.items.is_empty()) else {
            return false;
        };
        let (len, columns, more) = (page.items.len(), if page.grid() { GRID_COLUMNS } else { 1 }, !page.next_offset.is_empty());
        let Some(active) = self.inline_query.active.as_mut() else { return false };
        if active.selected.is_none() && delta < 0 {
            return false;
        }
        active.selected = step(active.selected, delta, len, columns);
        let at_end = active.selected.is_some_and(|ix| ix + columns >= len);
        if at_end && more {
            self.iq_more(cx);
        }
        cx.notify();
        true
    }

    /// Enter in the composer: true if it sent the highlighted result.
    pub(super) fn inline_bot_submit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(ix) = self.iq_visible(cx).and_then(|a| a.selected) else { return false };
        let seq = self.inline_query.seq;
        self.iq_send(seq, ix, cx);
        true
    }

    /// Escape: close the list until the text changes. True if it was showing.
    pub(super) fn inline_bot_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let showing = self.iq_visible(cx).and_then(|a| a.page.as_ref()).is_some_and(|p| !p.items.is_empty() || p.start.is_some());
        if !showing {
            return false;
        }
        self.inline_query.dismissed = self.inline_query.active.as_ref().map(|a| a.text.clone());
        self.iq_close(cx);
        true
    }

    /// Send one result into the conversation it was found for, which is the
    /// one on screen: the target and reply are taken now, as the click lands.
    ///
    /// `seq` is the query the clicked list showed: a click on results of an
    /// older query (or after a close) sends nothing.
    fn iq_send(&mut self, seq: u64, ix: usize, cx: &mut Context<Self>) {
        if self.iq_visible(cx).is_none() {
            self.iq_close(cx);
            return;
        }
        let Some((target, item)) = self.inline_query.pick(seq, ix).map(|(target, item)| (target, item.clone())) else { return };
        if Some(target) != self.iq_target() {
            self.iq_close(cx);
            return;
        }
        let mut request = send_request(target.chat_id, &item);
        if let Some(reply) = self.reply_to.take() {
            request["reply_to"] = super::reply_target(reply, self.reply_quote.take().as_ref());
        }
        self.convo_decorate_send(&mut request);
        self.request_logged(request, cx);
        self.inline_query.dismissed = None;
        self.iq_close(cx);
        let _ = self.convo_take_mentions();
        self.last_typing_sent = None;
        self.composer.update(cx, |input, cx| input.clear(cx));
        // The "@bot query" may have been saved as the draft (on leaving the
        // chat, or by another device): the now empty composer replaces it.
        self.save_draft(cx);
        self.scroll_to_bottom(cx);
    }

    /// The bot's "start me" button: open its chat and start it with the
    /// parameter it asked for.
    fn iq_start_bot(&mut self, seq: u64, cx: &mut Context<Self>) {
        let Some(active) = self.iq_visible(cx).filter(|a| self.inline_query.seq == seq && a.page_seq == seq) else { return };
        let Some(((_, parameter), bot)) = active.page.as_ref().and_then(|p| p.start.clone()).zip(active.bot.clone()) else {
            return;
        };
        self.iq_close(cx);
        let td = self.store.td.clone();
        let response = td.request(json!({"@type": "createPrivateChat", "user_id": bot.user_id, "force": false}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // Nothing is started for a locked or replaced account.
                if !Arc::ptr_eq(&td, &this.store.td) || !this.iq_in_front() {
                    return;
                }
                match result {
                    Ok(chat) => {
                        let chat_id = int(&chat["id"]);
                        this.request_logged(
                            json!({"@type": "sendBotStartMessage", "bot_user_id": bot.user_id, "chat_id": chat_id, "parameter": parameter}),
                            cx,
                        );
                        this.in_window(cx, move |this, window, cx| this.select_chat(chat_id, window, cx));
                    }
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Put "@bot query" in the composer of the conversation on screen and
    /// show that bot's results, as a "switch inline" button asks.
    pub(super) fn switch_inline_bot(&mut self, bot_id: i64, query: String, cx: &mut Context<Self>) {
        let Some(target) = self.iq_target().filter(|_| self.iq_in_front()) else { return };
        if self.editing.is_some() {
            self.show_notice("Finish editing the message first.", cx);
            return;
        }
        // A newer press, even one filled at once, outdates one still waiting.
        self.inline_query.switch_seq += 1;
        let ticket = self.inline_query.switch_seq;
        if let Some(name) = self.store.users.get(&bot_id).map(|u| u.username.to_string()).filter(|n| !n.is_empty()) {
            self.iq_insert(&name, &query, cx);
            return;
        }
        let before = self.composer.read(cx).text().to_string();
        let td = self.store.td.clone();
        let response = td.request(json!({"@type": "getUser", "user_id": bot_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // Only into the conversation the button was pressed in, and
                // never over anything written since.
                let now = this.composer.read(cx).text().to_string();
                if !Arc::ptr_eq(&td, &this.store.td)
                    || !this.iq_usable()
                    || this.iq_target() != Some(target)
                    || !switch_applies(ticket, this.inline_query.switch_seq, &before, &now)
                {
                    return;
                }
                match result.ok().map(|user| first_username(&user).to_string()).filter(|n| !n.is_empty()) {
                    Some(name) => this.iq_insert(&name, &query, cx),
                    None => this.show_notice("This bot can't be used inline.", cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn iq_insert(&mut self, username: &str, query: &str, cx: &mut Context<Self>) {
        let text = format!("@{username} {query}");
        let _ = self.convo_take_mentions();
        self.inline_query.dismissed = None;
        self.composer.update(cx, |input, cx| input.set_text(text, cx));
        self.inline_bot_refresh(cx);
        self.in_window(cx, |this, window, cx| this.focus_composer(window, cx));
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

impl Hotline {
    fn iq_picture(&self, file: i32, size: f32, fallback: &SharedString) -> AnyElement {
        // Asking for the path starts the download; the cell fills in later.
        match self.store.file_path(file) {
            Some(path) => img(PathBuf::from(path.as_ref()))
                .size(px(size))
                .rounded(px(theme::RADIUS_INSET))
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(px(size))
                .flex_none()
                .rounded(px(theme::RADIUS_INSET))
                .bg(theme::overlay(0.06))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_dim())
                .font_weight(FontWeight::MEDIUM)
                .child(SharedString::from(fallback.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()))
                .into_any_element(),
        }
    }

    /// Results of the inline query being typed, above the composer.
    pub(super) fn render_inline_bot(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.iq_visible(cx)?;
        // Clicks name the query they were drawn for, so a list replaced
        // before the click lands sends nothing.
        let seq = self.inline_query.seq;
        let page = active.page.as_ref().filter(|_| active.page_seq == seq)?;
        let bot = active.bot.as_ref()?;
        if page.items.is_empty() && page.start.is_none() {
            return None;
        }
        let selected = active.selected;
        let header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .h(px(28.))
            .text_size(px(12.5))
            .child(div().flex_none().font_weight(FontWeight::MEDIUM).text_color(theme::text_dim()).child(SharedString::from(format!("@{}", bot.username))))
            .when(active.query.is_empty() && !bot.placeholder.is_empty(), |row| {
                row.child(div().min_w_0().truncate().text_color(theme::text_dim()).child(bot.placeholder.clone()))
            })
            .child(div().flex_1())
            .when_some(page.start.as_ref(), |row, (label, _)| {
                row.child(
                    div()
                        .id("inline-start-bot")
                        .flex_none()
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(theme::RADIUS_MENU_ITEM))
                        .cursor_pointer()
                        .text_color(theme::accent())
                        .font_weight(FontWeight::MEDIUM)
                        .hover(|s| s.bg(theme::overlay(0.09)))
                        .child(label.clone())
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                window.prevent_default();
                                this.iq_start_bot(seq, cx);
                            }),
                        ),
                )
            });

        let pick = |ix: usize| {
            // Keep the caret in the composer: act on press, not on click.
            cx.listener(move |this: &mut Self, _: &MouseDownEvent, window: &mut gpui::Window, cx: &mut Context<Self>| {
                cx.stop_propagation();
                window.prevent_default();
                this.iq_send(seq, ix, cx);
            })
        };
        let body = if page.grid() {
            div().flex().flex_wrap().gap(px(4.)).children(page.items.iter().enumerate().map(|(ix, item)| {
                div()
                    .id(("inline-result", ix))
                    .size(px(CELL))
                    .p(px(2.))
                    .rounded(px(theme::RADIUS_MENU_ITEM))
                    .cursor_pointer()
                    .when(selected == Some(ix), |cell| cell.bg(theme::overlay(0.12)))
                    .hover(|s| s.bg(theme::overlay(0.09)))
                    .active(|s| s.opacity(0.7))
                    .child(self.iq_picture(item.thumb, CELL - 4., &item.title))
                    .on_mouse_down(MouseButton::Left, pick(ix))
            }))
        } else {
            div().flex().flex_col().children(page.items.iter().enumerate().map(|(ix, item)| {
                div()
                    .id(("inline-result", ix))
                    .min_h(px(48.))
                    .px(px(8.))
                    .py(px(4.))
                    .gap(px(10.))
                    .rounded(px(theme::RADIUS_MENU_ITEM))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(selected == Some(ix), |row| row.bg(theme::overlay(0.09)))
                    .hover(|s| s.bg(theme::overlay(0.09)))
                    .active(|s| s.bg(theme::overlay(0.13)))
                    .child(self.iq_picture(item.thumb, THUMB, &item.title))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(item.title.clone()))
                            .when(!item.description.is_empty(), |text| {
                                text.child(
                                    div().truncate().text_size(px(13.)).text_color(theme::text_dim()).child(item.description.clone()),
                                )
                            }),
                    )
                    .on_mouse_down(MouseButton::Left, pick(ix))
            }))
        };
        let more = (!page.next_offset.is_empty()).then(|| {
            div()
                .id("inline-more")
                .h(px(30.))
                .px(px(8.))
                .rounded(px(theme::RADIUS_MENU_ITEM))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(theme::accent())
                .hover(|s| s.bg(theme::overlay(0.09)))
                .child(if active.loading_more { "Loading…" } else { "Show more" })
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.iq_more(cx);
                    }),
                )
        });
        let list = div()
            .mb(px(8.))
            .p(px(4.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_lg()
            .flex()
            .flex_col()
            .child(header)
            .child(div().id("inline-results").max_h(px(300.)).overflow_y_scroll().child(body).children(more));
        Some(motion::appear(list, "inline-bot-popup", motion::FAST, 8.))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::new(crate::td::Td::start_demo().0)
    }

    fn file(id: i32) -> Value {
        json!({"id": id, "local": {"is_downloading_completed": false, "path": ""}})
    }

    #[test]
    fn a_query_starts_after_the_bot_name_and_a_space() {
        assert_eq!(inline_query("@gif cats"), Some(("gif", "cats")));
        assert_eq!(inline_query("@gif "), Some(("gif", "")));
        assert_eq!(inline_query("@my_bot  two  spaces "), Some(("my_bot", " two  spaces ")));
        assert_eq!(inline_query("@gif"), None);
        assert_eq!(inline_query("@gif\ncats"), None);
        assert_eq!(inline_query("hi @gif cats"), None);
        assert_eq!(inline_query("@ cats"), None);
        assert_eq!(inline_query("@1bot cats"), None);
        assert_eq!(inline_query(&format!("@{} q", "a".repeat(33))), None);
        // Non-ASCII queries and a non-ASCII byte right after the name.
        assert_eq!(inline_query("@wiki Zürich 🇨🇭"), Some(("wiki", "Zürich 🇨🇭")));
        assert_eq!(inline_query("@wikié q"), None);
    }

    #[test]
    fn only_inline_bots_answer_queries() {
        let bot = json!({"id": 140, "usernames": {"active_usernames": ["gif"], "editable_username": ""},
            "type": {"@type": "userTypeBot", "is_inline": true, "inline_query_placeholder": "Search GIFs"}});
        assert_eq!(
            parse_bot(&bot),
            Some(Bot { user_id: 140, username: "gif".into(), placeholder: "Search GIFs".into() })
        );
        let plain = json!({"id": 141, "type": {"@type": "userTypeBot", "is_inline": false}});
        assert_eq!(parse_bot(&plain), None);
        let person = json!({"id": 142, "type": {"@type": "userTypeRegular"}});
        assert_eq!(parse_bot(&person), None);
    }

    #[test]
    fn results_keep_their_query_and_choose_a_layout() {
        let mut store = store();
        let answer = json!({
            "inline_query_id": "9007199254740993",
            "next_offset": "20",
            "button": {"text": "Sign in", "type": {"@type": "inlineQueryResultsButtonTypeStartBot", "parameter": "login"}},
            "results": [
                {"@type": "inlineQueryResultArticle", "id": "a1", "title": "Rust", "description": "A language",
                    "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "file": file(5)}},
                {"@type": "inlineQueryResultPhoto", "id": "p1", "title": "", "description": "",
                    "photo": {"sizes": [{"width": 90, "height": 90, "photo": file(6)}, {"width": 320, "height": 240, "photo": file(7)}]}},
                {"@type": "inlineQueryResultSomethingNew", "id": "x"},
                {"@type": "inlineQueryResultArticle", "title": "No id"},
            ],
        });
        let page = parse_results(&mut store, &answer);
        assert_eq!(page.items.len(), 2);
        assert!(page.items.iter().all(|item| item.query_id == "9007199254740993"));
        assert_eq!((page.items[0].shape, page.items[0].title.as_ref(), page.items[0].thumb), (Shape::Row, "Rust", 5));
        assert_eq!((page.items[1].shape, page.items[1].thumb), (Shape::Picture, 7));
        assert!(!page.grid());
        assert_eq!(page.next_offset, "20");
        assert_eq!(page.start, Some(("Sign in".into(), "login".to_string())));

        let pictures = json!({"inline_query_id": 12, "results": [
            {"@type": "inlineQueryResultAnimation", "id": "g", "title": "",
                "animation": {"thumbnail": {"format": {"@type": "thumbnailFormatMpeg4"}, "file": file(8)}}},
            {"@type": "inlineQueryResultSticker", "id": "s",
                "sticker": {"emoji": "😀", "format": {"@type": "stickerFormatWebp"}, "sticker": file(9)}},
        ], "button": {"text": "Open", "type": {"@type": "inlineQueryResultsButtonTypeWebApp", "url": "https://example.org"}}});
        let page = parse_results(&mut store, &pictures);
        assert!(page.grid());
        assert_eq!(page.items[0].query_id, "12");
        // A video thumbnail can't be drawn as a still; a WebP sticker can.
        assert_eq!((page.items[0].thumb, page.items[1].thumb), (0, 9));
        // Web app buttons aren't offered.
        assert_eq!(page.start, None);
        assert!(!Page::default().grid());
    }

    #[test]
    fn rows_without_a_title_use_their_description() {
        let mut store = store();
        let answer = json!({"inline_query_id": "1", "results": [
            {"@type": "inlineQueryResultContact", "id": "c", "contact": {"first_name": "Ada", "last_name": "", "phone_number": "+44 20"}},
            {"@type": "inlineQueryResultArticle", "id": "a", "title": " ", "description": "Only this"},
        ]});
        let page = parse_results(&mut store, &answer);
        assert_eq!(page.items[0].title.as_ref(), "Ada");
        assert_eq!(page.items[0].description.as_ref(), "+44 20");
        assert_eq!(page.items[1].title.as_ref(), "Only this");
    }

    #[test]
    fn requests_name_the_bot_chat_and_result() {
        let request = results_request(140, -100, "cats", "");
        assert_eq!(request["@type"], "getInlineQueryResults");
        assert_eq!((request["bot_user_id"].as_i64(), request["chat_id"].as_i64()), (Some(140), Some(-100)));
        assert_eq!((request["query"].as_str(), request["offset"].as_str()), (Some("cats"), Some("")));

        let item = Item {
            query_id: "9007199254740993".into(),
            id: "r7".into(),
            shape: Shape::Row,
            title: "t".into(),
            description: "".into(),
            thumb: 0,
        };
        let mut send = send_request(-100, &item);
        assert_eq!(send["@type"], "sendInlineQueryResultMessage");
        // 64-bit ids stay strings, so none of their digits are lost.
        assert_eq!(send["query_id"], "9007199254740993");
        assert_eq!((send["result_id"].as_str(), send["hide_via_bot"].as_bool()), (Some("r7"), Some(false)));

        // In a forum topic the result goes to the topic, keeping the reply.
        send["reply_to"] = json!({"@type": "inputMessageReplyToMessage", "message_id": 55});
        crate::ui::convo::logic::decorate_thread_send(&mut send, 3 << 20, 3);
        assert!(send["topic_id"].is_object());
        assert_eq!(send["reply_to"]["message_id"], 55);
        // In a comment thread it answers the post unless it is a reply.
        let mut comment = send_request(-100, &item);
        crate::ui::convo::logic::decorate_thread_send(&mut comment, 77, 0);
        assert_eq!(comment["reply_to"]["message_id"], 77);
    }

    #[test]
    fn arrows_move_through_results_and_back_to_the_text() {
        // Down enters the list; up from the text is the text's.
        assert_eq!(step(None, 1, 5, 1), Some(0));
        assert_eq!(step(None, -1, 5, 1), None);
        assert_eq!(step(Some(0), -1, 5, 1), None);
        assert_eq!(step(Some(3), 1, 5, 1), Some(4));
        assert_eq!(step(Some(4), 1, 5, 1), Some(4));
        // A grid moves a row at a time, stopping at the last cell.
        assert_eq!(step(Some(1), 1, 10, 4), Some(5));
        assert_eq!(step(Some(7), 1, 10, 4), Some(9));
        assert_eq!(step(Some(5), -1, 10, 4), Some(1));
        assert_eq!(step(Some(2), -1, 10, 4), None);
        assert_eq!(step(Some(0), 1, 0, 1), None);
    }

    #[test]
    fn targets_tell_conversations_apart() {
        let chat = Target { chat_id: -100, thread_id: 0, topic: 0 };
        let topic = Target { chat_id: -100, thread_id: 3 << 20, topic: 3 };
        let other_topic = Target { chat_id: -100, thread_id: 4 << 20, topic: 4 };
        assert_ne!(chat, topic);
        assert_ne!(topic, other_topic);
        assert_eq!(topic, Target { chat_id: -100, thread_id: 3 << 20, topic: 3 });
    }

    #[test]
    fn reset_forgets_the_account_and_outdates_answers() {
        let mut state = State::default();
        state.bots.insert("gif".into(), None);
        state.dismissed = Some("@gif ".into());
        state.seq = 4;
        state.switch_seq = 2;
        state.reset();
        assert!(state.bots.is_empty() && state.dismissed.is_none() && state.active.is_none());
        assert_eq!((state.seq, state.switch_seq), (5, 3));
    }

    const HERE: Target = Target { chat_id: -100, thread_id: 0, topic: 0 };

    fn gif_bot() -> Bot {
        Bot { user_id: 140, username: "gif".into(), placeholder: "".into() }
    }

    fn page_of(query_id: &str, ids: &[&str], next_offset: &str) -> Page {
        Page {
            items: ids
                .iter()
                .map(|id| Item {
                    query_id: query_id.into(),
                    id: id.to_string(),
                    shape: Shape::Row,
                    title: "t".into(),
                    description: "".into(),
                    thumb: 0,
                })
                .collect(),
            next_offset: next_offset.into(),
            start: None,
        }
    }

    /// Type `@gif query` and get `page` back for it; returns the query's sequence.
    fn answered(state: &mut State, query: &str, page: Page) -> u64 {
        let seq = state.begin(HERE, format!("@gif {query}"), "gif".into(), query.into()).expect("a new query");
        state.active.as_mut().unwrap().bot = Some(gif_bot());
        assert!(state.accept(seq, HERE, query, Some(page), false));
        seq
    }

    #[test]
    fn a_changed_query_drops_the_old_results_and_their_offset() {
        let mut state = State::default();
        let cats = answered(&mut state, "cats", page_of("1", &["c1", "c2"], "c-next"));
        assert!(state.pick(cats, 1).is_some());

        let dogs = state.begin(HERE, "@gif dogs".into(), "gif".into(), "dogs".into()).unwrap();
        assert_ne!(cats, dogs);
        let active = state.active.as_ref().unwrap();
        assert!(active.page.is_none() && active.selected.is_none());
        // A click on the cats list, still on screen a moment ago, sends nothing.
        assert!(state.pick(cats, 1).is_none());
        assert!(state.pick(dogs, 0).is_none());
        // The cats offset is never asked for with the dogs query.
        assert_eq!(state.next_page(), None);

        // A late cats answer, first page or next, is dropped.
        assert!(!state.accept(cats, HERE, "cats", Some(page_of("1", &["c3"], "")), true));
        assert!(!state.accept(cats, HERE, "cats", Some(page_of("1", &["c1"], "")), false));
        assert!(state.active.as_ref().unwrap().page.is_none());

        assert!(state.accept(dogs, HERE, "dogs", Some(page_of("2", &["d1"], "d-next")), false));
        let (target, item) = state.pick(dogs, 0).unwrap();
        assert_eq!((target, item.query_id.as_str(), item.id.as_str()), (HERE, "2", "d1"));
        assert_eq!(state.next_page().map(|(seq, _, offset)| (seq, offset)), Some((dogs, "d-next".into())));
    }

    #[test]
    fn next_pages_extend_only_their_own_query() {
        let mut state = State::default();
        let seq = answered(&mut state, "cats", page_of("1", &["c1"], "20"));
        let (more_seq, bot, offset) = state.next_page().unwrap();
        assert_eq!((more_seq, bot.user_id, offset.as_str()), (seq, 140, "20"));
        // One page at a time.
        assert_eq!(state.next_page(), None);
        assert!(state.accept(seq, HERE, "cats", Some(page_of("9", &["c2"], "")), true));
        let page = state.active.as_ref().unwrap().page.as_ref().unwrap();
        assert_eq!(page.items.iter().map(|i| (i.query_id.as_str(), i.id.as_str())).collect::<Vec<_>>(), [("1", "c1"), ("9", "c2")]);
        // Picking the added result still works: paging keeps the sequence.
        assert_eq!(state.pick(seq, 1).map(|(_, item)| item.id.as_str()), Some("c2"));
        assert_eq!(state.next_page(), None);

        // An answer for another conversation or text never lands.
        assert!(!state.accept(seq, Target { topic: 3, ..HERE }, "cats", Some(page_of("1", &[], "")), false));
        assert!(!state.accept(seq, HERE, "dogs", Some(page_of("1", &[], "")), false));
    }

    #[test]
    fn closing_outdates_clicks_and_answers() {
        let mut state = State::default();
        let seq = answered(&mut state, "cats", page_of("1", &["c1"], "20"));
        assert!(state.close());
        assert!(state.pick(seq, 0).is_none());
        assert!(!state.accept(seq, HERE, "cats", Some(page_of("1", &["c1"], "")), false));
        assert_eq!(state.next_page(), None);
        assert!(!state.close());
    }

    #[test]
    fn a_failed_first_page_shows_nothing_and_a_failed_next_page_stops_paging() {
        let mut state = State::default();
        let seq = state.begin(HERE, "@gif x".into(), "gif".into(), "x".into()).unwrap();
        assert!(state.accept(seq, HERE, "x", None, false));
        assert_eq!(state.active.as_ref().unwrap().page, Some(Page::default()));

        let mut state = State::default();
        let seq = answered(&mut state, "cats", page_of("1", &["c1"], "20"));
        state.next_page().unwrap();
        assert!(state.accept(seq, HERE, "cats", None, true));
        assert_eq!(state.next_page(), None);
        assert_eq!(state.pick(seq, 0).map(|(_, item)| item.id.as_str()), Some("c1"));
    }

    #[test]
    fn the_same_query_or_a_dismissed_text_asks_nothing() {
        let mut state = State::default();
        answered(&mut state, "cats", page_of("1", &["c1"], ""));
        assert_eq!(state.begin(HERE, "@GIF cats".into(), "GIF".into(), "cats".into()), None);
        state.dismissed = Some("@gif cats!".into());
        assert_eq!(state.begin(HERE, "@gif cats!".into(), "gif".into(), "cats!".into()), None);
        assert!(state.begin(HERE, "@gif cats!!".into(), "gif".into(), "cats!!".into()).is_some());
        assert_eq!(state.dismissed, None);
    }

    #[test]
    fn secret_and_unknown_chats_never_reach_a_bot() {
        assert!(!inline_allowed(Some(ChatKind::Secret { user_id: 7 })));
        assert!(!inline_allowed(None));
        assert!(inline_allowed(Some(ChatKind::Private { user_id: 7 })));
        assert!(inline_allowed(Some(ChatKind::BasicGroup { id: 1 })));
        assert!(inline_allowed(Some(ChatKind::Supergroup { id: 2 })));
        assert!(inline_allowed(Some(ChatKind::Channel { id: 3 })));
    }

    #[test]
    fn a_late_switch_inline_lookup_never_overwrites_new_text() {
        assert!(switch_applies(3, 3, "", ""));
        assert!(switch_applies(3, 3, "draft", "draft"));
        // Typed meanwhile, or a newer button was pressed.
        assert!(!switch_applies(3, 3, "", "hello"));
        assert!(!switch_applies(3, 4, "", ""));
    }

    #[test]
    fn an_empty_composer_clears_the_saved_draft() {
        // `save_draft` after sending sends this for the emptied composer.
        let request = crate::ui::topics::logic::draft_request(-100, 0, json!({"@type": "formattedText", "text": ""}), 0);
        assert_eq!(request["@type"], "setChatDraftMessage");
        assert!(request["draft_message"].is_null());
        let topic = crate::ui::topics::logic::draft_request(-100, 3, json!({"@type": "formattedText", "text": ""}), 0);
        assert_eq!(topic["topic_id"]["forum_topic_id"], 3);
    }
}
