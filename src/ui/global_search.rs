//! Global message search (`searchMessages`) beside chat and username results.
//!
//! Pages are keyed by a generation and the offset that was requested. A reply
//! for an older query, or for an offset that is no longer in flight, is dropped.

use gpui::{Context, ScrollStrategy, Window};
use serde_json::{Value, json};

use super::Hotline;

/// One page. TDLib allows up to 100; a short page keeps the sidebar responsive.
pub(super) const PAGE: i32 = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Hit {
    pub chat_id: i64,
    pub message_id: i64,
    pub topic: i32,
    pub date: i64,
    pub sender_user: i64,
    pub sender_chat: i64,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Ticket {
    pub generation: u64,
    pub offset: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Outcome {
    Applied,
    Failed,
    Stale,
}

/// What an arrow key should do while the chat list is focused during search.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arrow {
    /// Existing chat and username controls handle it.
    Passthrough,
    /// Leave the message highlight and land back on the chat cursor.
    ToChats,
    Move(usize),
    Open(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct State {
    pub hits: Vec<Hit>,
    pub cursor: Option<usize>,
    pub failed: bool,
    pub loading: bool,
    pub exhausted: bool,
    pub query: String,
    generation: u64,
    next_offset: String,
    inflight: Option<String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            hits: Vec::new(),
            cursor: None,
            failed: false,
            loading: false,
            exhausted: false,
            query: String::new(),
            generation: 0,
            next_offset: String::new(),
            inflight: None,
        }
    }
}

impl State {
    /// Forget every hit. `query` empty means message search is off.
    pub(super) fn reset(&mut self, query: &str) {
        let generation = self.generation.wrapping_add(1);
        *self = Self { generation, query: query.to_string(), ..Self::default() };
    }

    pub(super) fn status(&self) -> Option<&'static str> {
        if self.query.is_empty() {
            return None;
        }
        if self.failed {
            return Some(if self.hits.is_empty() { "Couldn't search messages" } else { "Couldn't load more messages" });
        }
        if self.loading && self.hits.is_empty() {
            return Some("Searching messages…");
        }
        if self.exhausted && self.hits.is_empty() {
            return Some("No messages");
        }
        None
    }

    pub(super) fn retry(&mut self) -> bool {
        if !self.failed || self.query.is_empty() {
            return false;
        }
        self.failed = false;
        true
    }

    /// Start the next page, or `None` when a request is already running,
    /// the query is empty, the search failed, or there is nothing further.
    pub(super) fn begin(&mut self) -> Option<Ticket> {
        if self.query.is_empty() || self.loading || self.exhausted || self.failed {
            return None;
        }
        if !self.hits.is_empty() && self.next_offset.is_empty() {
            self.exhausted = true;
            return None;
        }
        let offset = if self.hits.is_empty() { String::new() } else { self.next_offset.clone() };
        self.loading = true;
        self.inflight = Some(offset.clone());
        Some(Ticket { generation: self.generation, offset })
    }

    /// Fold one `foundMessages` page into `hits`. Mismatched generation or
    /// offset (a query change, a reset, or a duplicated reply) is `Stale`
    /// and does not touch the hits.
    pub(super) fn apply(&mut self, ticket: &Ticket, result: Result<&Value, ()>) -> Outcome {
        if ticket.generation != self.generation || self.inflight.as_deref() != Some(ticket.offset.as_str()) {
            return Outcome::Stale;
        }
        self.loading = false;
        self.inflight = None;
        let value = match result {
            Ok(value) => value,
            Err(()) => {
                self.failed = true;
                return Outcome::Failed;
            }
        };
        let (page, next_offset) = parse_page(value);
        let before = self.hits.len();
        for hit in page {
            if self.hits.iter().any(|have| have.chat_id == hit.chat_id && have.message_id == hit.message_id) {
                continue;
            }
            self.hits.push(hit);
        }
        let repeated = !next_offset.is_empty() && next_offset == ticket.offset;
        self.next_offset = if repeated { String::new() } else { next_offset };
        if self.next_offset.is_empty() || self.hits.len() == before || repeated {
            self.exhausted = true;
        }
        Outcome::Applied
    }

    /// Drop hits deleted in `chat_id`. The same message id in another chat stays.
    /// Returns whether the list changed. `from_cache` is not a deletion.
    pub(super) fn apply_delete(&mut self, update: &Value) -> bool {
        if update["@type"] != "updateDeleteMessages" || update["from_cache"].as_bool().unwrap_or(false) {
            return false;
        }
        let chat_id = int(&update["chat_id"]);
        let ids: Vec<i64> = update["message_ids"].as_array().into_iter().flatten().map(int).collect();
        if ids.is_empty() || chat_id == 0 {
            return false;
        }
        let current = self.cursor.and_then(|ix| self.hits.get(ix)).map(|hit| (hit.chat_id, hit.message_id));
        let before = self.hits.len();
        self.hits.retain(|hit| hit.chat_id != chat_id || !ids.contains(&hit.message_id));
        if self.hits.len() == before {
            return false;
        }
        self.cursor = match current {
            Some(key) => self.hits.iter().position(|hit| (hit.chat_id, hit.message_id) == key),
            None => None,
        };
        if self.cursor.is_none() && current.is_some() && !self.hits.is_empty() {
            self.cursor = Some(0);
        }
        true
    }
}

/// Chat rows kept on screen while a narrower query waits for TDLib, so typing
/// doesn't blank the list. Only drawn and clicked: the keyboard, Enter and
/// range selection read `Hotline::results`, which stays TDLib's own answer.
#[derive(Debug, Default)]
pub(super) struct Held {
    ids: Vec<i64>,
    waiting: usize,
}

impl Held {
    /// Rows for `query`, out of those on screen for `previous`. Nothing is held
    /// unless the query only got longer. `replies` is how many answers are due.
    pub(super) fn narrow<'t>(
        &self,
        results: &[i64],
        previous: &str,
        query: &str,
        replies: usize,
        title: impl Fn(i64) -> Option<&'t str>,
    ) -> Self {
        let mut ids = Vec::new();
        if !previous.is_empty() && query.to_lowercase().starts_with(&previous.to_lowercase()) {
            ids.extend(self.shown(results).iter().copied().filter(|id| title(*id).is_some_and(|title| title_matches(title, query))));
        }
        Self { ids, waiting: replies }
    }

    /// The chat rows to draw: TDLib's as soon as there are any.
    pub(super) fn shown<'a>(&'a self, results: &'a [i64]) -> &'a [i64] {
        if results.is_empty() { &self.ids } else { results }
    }

    pub(super) fn active(&self) -> bool {
        !self.ids.is_empty()
    }

    /// One answer (or failure) arrived. Held rows go once there are real ones,
    /// or once every search has come back without any.
    pub(super) fn settle(&mut self, found: bool) {
        self.waiting = self.waiting.saturating_sub(1);
        if found || self.waiting == 0 {
            self.ids.clear();
        }
    }
}

/// Every word of `query` starts a word of `title`, ignoring case.
fn title_matches(title: &str, query: &str) -> bool {
    let title = title.to_lowercase();
    query.to_lowercase().split_whitespace().all(|word| {
        title.match_indices(word).any(|(at, _)| !title[..at].chars().next_back().is_some_and(char::is_alphanumeric))
    })
}

pub(super) fn request(query: &str, offset: &str) -> Value {
    json!({
        "@type": "searchMessages",
        "chat_list": null,
        "query": query,
        "offset": offset,
        "limit": PAGE,
        "filter": null,
        "chat_type_filter": null,
        "min_date": 0,
        "max_date": 0,
    })
}

/// `chat_index` is the highlighted chat, if the keyboard cursor is one of them.
pub(super) fn arrow(chat_count: usize, chat_index: Option<usize>, hits: usize, cursor: Option<usize>, key: &str) -> Arrow {
    if hits == 0 || !matches!(key, "up" | "down" | "enter") {
        return Arrow::Passthrough;
    }
    if let Some(ix) = cursor {
        return match key {
            "enter" => Arrow::Open(ix.min(hits - 1)),
            "down" => Arrow::Move((ix + 1).min(hits - 1)),
            "up" if ix > 0 => Arrow::Move(ix - 1),
            "up" if chat_count > 0 => Arrow::ToChats,
            "up" => Arrow::Move(0),
            _ => Arrow::Passthrough,
        };
    }
    match key {
        "down" if chat_count > 0 && chat_index == Some(chat_count - 1) => Arrow::Move(0),
        "down" if chat_count == 0 => Arrow::Move(0),
        "enter" if chat_count == 0 => Arrow::Open(0),
        _ => Arrow::Passthrough,
    }
}

fn parse_page(value: &Value) -> (Vec<Hit>, String) {
    let next_offset = value["next_offset"].as_str().unwrap_or("").to_string();
    let hits = value["messages"].as_array().map(|list| list.iter().filter_map(parse_hit).collect()).unwrap_or_default();
    (hits, next_offset)
}

fn parse_hit(message: &Value) -> Option<Hit> {
    let chat_id = int(&message["chat_id"]);
    let message_id = int(&message["id"]);
    if chat_id == 0 || message_id == 0 {
        return None;
    }
    let topic = match message["topic_id"]["@type"].as_str() {
        Some("messageTopicForum") => int(&message["topic_id"]["forum_topic_id"]) as i32,
        _ => 0,
    };
    let sender = &message["sender_id"];
    let (sender_user, sender_chat) = match sender["@type"].as_str() {
        Some("messageSenderChat") => (0, int(&sender["chat_id"])),
        _ => (int(&sender["user_id"]), 0),
    };
    Some(Hit {
        chat_id,
        message_id,
        topic,
        date: int(&message["date"]),
        sender_user,
        sender_chat,
        text: snippet(&message["content"], crate::store::telegram_service_message(message)),
    })
}

fn snippet(content: &Value, telegram_service: bool) -> String {
    let caption = crate::store::formatted_preview(&content["caption"], telegram_service);
    let kind = content["@type"].as_str().unwrap_or("");
    let raw = match kind {
        "messageText" => crate::store::formatted_preview(&content["text"], telegram_service),
        "messagePhoto" => with_caption("Photo", &caption),
        "messageVideo" => with_caption("Video", &caption),
        "messageAnimation" => with_caption("GIF", &caption),
        "messageDocument" => with_caption(content["document"]["file_name"].as_str().unwrap_or("File"), &caption),
        "messageAudio" => with_caption(
            content["audio"]["title"].as_str().filter(|title| !title.is_empty()).unwrap_or("Audio"),
            &caption,
        ),
        "messageVoiceNote" => with_caption("Voice message", &caption),
        "messageVideoNote" => "Video message".to_string(),
        "messageSticker" => {
            let emoji = content["sticker"]["emoji"].as_str().unwrap_or("");
            format!("{emoji} Sticker").trim().to_string()
        }
        "messageAnimatedEmoji" => content["emoji"].as_str().unwrap_or("Emoji").to_string(),
        "messagePoll" => format!("Poll: {}", crate::store::formatted_preview(&content["poll"]["question"], telegram_service)),
        "messageLocation" | "messageLiveLocation" | "messageVenue" => crate::location::label(content).to_string(),
        "messageContact" => format!(
            "Contact: {} {}",
            content["contact"]["first_name"].as_str().unwrap_or(""),
            content["contact"]["last_name"].as_str().unwrap_or("")
        ),
        "messagePinMessage" => "Pinned message".to_string(),
        _ => crate::store::formatted_preview(&content["text"], telegram_service),
    };
    one_line(&raw)
}

fn with_caption(label: &str, caption: &str) -> String {
    if caption.is_empty() { label.to_string() } else { format!("{label}, {caption}") }
}

fn one_line(text: &str) -> String {
    let mut out = String::new();
    for (n, ch) in text.chars().enumerate() {
        if n == 160 {
            break;
        }
        out.push(if ch == '\n' || ch == '\r' || ch == '\t' { ' ' } else { ch });
    }
    out
}

fn int(value: &Value) -> i64 {
    match value {
        Value::Number(number) => number.as_i64().unwrap_or(0),
        Value::String(text) => text.parse().unwrap_or(0),
        _ => 0,
    }
}

impl Hotline {
    pub(super) fn global_load(&mut self, cx: &mut Context<Self>) {
        let Some(ticket) = self.global.begin() else { return };
        let request = request(&self.global.query, &ticket.offset);
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let outcome = this.global.apply(&ticket, result.as_ref().map_err(|_| ()));
                if outcome != Outcome::Stale {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn global_retry(&mut self, cx: &mut Context<Self>) {
        if self.global.retry() {
            self.global_load(cx);
            cx.notify();
        }
    }

    /// Open the message that search found. Forums go through `jump_to_message`
    /// when the chat is already known as one; otherwise the topic on the hit
    /// is opened so the message is not dropped onto the topic list.
    pub(super) fn open_global_hit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.global.hits.get(index).cloned() else { return };
        self.global.cursor = Some(index);
        // jump_to_message stays in the open chat and does not dismiss Settings
        // or a profile panel that covers it in a narrow window.
        if self.store.open.as_ref().is_some_and(|open| open.chat_id == hit.chat_id) {
            self.uncover_open_chat(window, cx);
        }
        if !self.store.chats.contains_key(&hit.chat_id) {
            self.show_notice("That chat isn't available yet.", cx);
            return;
        }
        if hit.topic != 0 && !self.is_forum(hit.chat_id) {
            self.open_topic(hit.chat_id, hit.topic, window, cx);
            let opened = self.store.open.as_ref().is_some_and(|open| {
                open.chat_id == hit.chat_id && open.thread.as_ref().is_some_and(|thread| thread.topic == hit.topic)
            });
            if opened {
                self.jump_in_open(hit.message_id, cx);
            }
            return;
        }
        self.jump_to_message(hit.chat_id, hit.message_id, cx);
    }

    /// Settings, or a profile panel in a narrow window, hides the open chat.
    pub(super) fn uncover_open_chat(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.settings.open {
            self.close_settings(cx);
        }
        let narrow = window.viewport_size().width < crate::theme::px(crate::theme::THREE_COLUMN_MIN);
        if !narrow {
            return;
        }
        if self.info.open.is_some() {
            self.close_info(cx);
        }
        if self.manage.open.is_some() {
            self.close_manage_fully(cx);
        }
    }

    /// Message rows sit after chat rows. Arrow keys keep moving through chats
    /// until the last one, then through messages. Unmodified keys only.
    pub(super) fn global_search_key(&mut self, event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.results.is_none() || self.navigation_blocked() || !self.keyboard.list.is_focused(window) {
            return false;
        }
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function || mods.shift {
            return false;
        }
        let key = event.keystroke.key.as_str();
        if !matches!(key, "up" | "down" | "enter") {
            return false;
        }
        // Held rows can't be picked, and must not be skipped over into the
        // messages below them either. Wait for the real ones.
        if self.held.active() && self.global.cursor.is_none() {
            return false;
        }
        let chat_count = self.results.as_ref().map(|ids| ids.len()).unwrap_or(0);
        let shown_count = self.held.shown(self.results.as_deref().unwrap_or_default()).len();
        let chat_index = self.keyboard.cursor.and_then(|id| self.results.as_ref().and_then(|ids| ids.iter().position(|chat| *chat == id)));
        match arrow(chat_count, chat_index, self.global.hits.len(), self.global.cursor, key) {
            Arrow::Passthrough => false,
            Arrow::ToChats => {
                self.global.cursor = None;
                if let Some(ix) = chat_index {
                    self.chats_scroll.scroll_to_item(ix, ScrollStrategy::Center);
                }
                cx.stop_propagation();
                cx.notify();
                true
            }
            Arrow::Move(ix) => {
                self.global.cursor = Some(ix);
                self.chats_scroll.scroll_to_item(shown_count + ix,ScrollStrategy::Center);
                cx.stop_propagation();
                cx.notify();
                true
            }
            Arrow::Open(ix) => {
                self.open_global_hit(ix, window, cx);
                cx.stop_propagation();
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_message(chat: i64, id: i64, topic: i32, text: &str) -> Value {
        let mut message = json!({
            "@type": "message",
            "id": id,
            "chat_id": chat,
            "date": 1_700_000_000,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messageText", "text": {"text": text}},
        });
        if topic != 0 {
            message["topic_id"] = json!({"@type": "messageTopicForum", "forum_topic_id": topic});
        }
        message
    }

    #[test]
    fn live_locations_are_labelled_live() {
        let live = json!({"@type": "messageLiveLocation",
                          "location": {"@type": "liveLocation", "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0},
                                       "live_period": 900, "heading": 0, "proximity_alert_radius": 0},
                          "expires_in": 600});
        assert_eq!(snippet(&live, false), "Live Location");
        assert_eq!(snippet(&json!({"@type": "messageLocation", "location": {"@type": "location"}}), false), "Location");
        let flat = json!({"@type": "messageLocation", "location": {}, "live_period": 900, "expires_in": 600});
        assert_eq!(snippet(&flat, false), "Location", "messageLocation is still only");
        assert_eq!(snippet(&json!({"@type": "messageVenue", "venue": {}}), false), "Location");
    }

    #[test]
    fn search_messages_request_matches_tdlib() {
        let request = request("hello", "off");
        assert_eq!(request["@type"], "searchMessages");
        assert!(request["chat_list"].is_null());
        assert_eq!(request["query"], "hello");
        assert_eq!(request["offset"], "off");
        assert_eq!(request["limit"], PAGE);
        assert!(request["filter"].is_null());
        assert!(request["chat_type_filter"].is_null());
        assert_eq!(request["min_date"], 0);
        assert_eq!(request["max_date"], 0);
    }

    #[test]
    fn stale_page_responses_are_ignored() {
        let mut state = State::default();
        state.reset("one");
        let old = state.begin().unwrap();
        state.reset("two");
        assert_eq!(state.apply(&old, Err(())), Outcome::Stale);
        assert!(!state.failed);
        assert!(state.hits.is_empty());

        let current = state.begin().unwrap();
        let page = json!({
            "@type": "foundMessages",
            "total_count": 1,
            "messages": [text_message(1, 5, 0, "kept")],
            "next_offset": "next",
        });
        assert_eq!(state.apply(&current, Ok(&page)), Outcome::Applied);
        assert_eq!(state.apply(&current, Ok(&page)), Outcome::Stale);
        let late = json!({"messages": [text_message(9, 9, 0, "nope")], "next_offset": ""});
        assert_eq!(state.apply(&old, Ok(&late)), Outcome::Stale);
        assert_eq!(state.hits.len(), 1);
        assert_eq!(state.hits[0].text, "kept");
        assert!(!state.exhausted);
        assert!(!state.failed);
    }

    #[test]
    fn reset_drops_hits_offset_and_cursor() {
        let mut state = State::default();
        state.reset("old");
        let ticket = state.begin().unwrap();
        let page = json!({"messages": [text_message(1, 2, 0, "keep")], "next_offset": "more"});
        assert_eq!(state.apply(&ticket, Ok(&page)), Outcome::Applied);
        state.cursor = Some(0);
        state.reset("new");
        assert!(state.hits.is_empty());
        assert!(state.cursor.is_none());
        assert!(!state.loading);
        assert!(!state.failed);
        assert!(!state.exhausted);
        assert!(state.inflight.is_none());
        assert_eq!(state.query, "new");
        let next = state.begin().unwrap();
        assert_eq!(next.offset, "");
        assert_ne!(next.generation, ticket.generation);
        assert_eq!(state.apply(&ticket, Ok(&page)), Outcome::Stale);
        assert!(state.hits.is_empty());
    }

    #[test]
    fn pages_dedupe_messages_across_chats() {
        let mut state = State::default();
        state.reset("pic");
        let first = state.begin().unwrap();
        let page = json!({
            "@type": "foundMessages",
            "total_count": 3,
            "next_offset": "p2",
            "messages": [
                text_message(10, 100, 0, "one"),
                text_message(10, 101, 4, "in topic"),
                text_message(10, 100, 0, "one again"),
            ],
        });
        assert_eq!(state.apply(&first, Ok(&page)), Outcome::Applied);
        let second = state.begin().unwrap();
        assert_eq!(second.offset, "p2");
        let page = json!({
            "@type": "foundMessages",
            "total_count": 3,
            "next_offset": "",
            "messages": [
                text_message(10, 101, 4, "in topic"),
                text_message(20, 101, 0, "other chat"),
            ],
        });
        assert_eq!(state.apply(&second, Ok(&page)), Outcome::Applied);
        assert_eq!(state.hits.len(), 3);
        assert_eq!((state.hits[0].chat_id, state.hits[0].message_id, state.hits[0].text.as_str()), (10, 100, "one"));
        assert_eq!((state.hits[1].chat_id, state.hits[1].message_id, state.hits[1].topic), (10, 101, 4));
        assert_eq!(state.hits[1].text, "in topic");
        assert_eq!((state.hits[2].chat_id, state.hits[2].message_id), (20, 101));
        assert!(state.exhausted);
        assert!(state.begin().is_none());
    }

    #[test]
    fn repeated_nonempty_offset_stops_pagination() {
        let mut state = State::default();
        state.reset("q");
        let first = state.begin().unwrap();
        let page = json!({"messages": [text_message(1, 1, 0, "a")], "next_offset": "same"});
        assert_eq!(state.apply(&first, Ok(&page)), Outcome::Applied);
        assert!(!state.exhausted);
        let again = state.begin().unwrap();
        assert_eq!(again.offset, "same");
        let page = json!({"messages": [text_message(1, 2, 0, "b")], "next_offset": "same"});
        assert_eq!(state.apply(&again, Ok(&page)), Outcome::Applied);
        assert_eq!(state.hits.len(), 2);
        assert!(state.exhausted);
        assert!(state.begin().is_none());
    }

    #[test]
    fn delete_removes_only_that_chat_and_keeps_same_id_elsewhere() {
        let mut state = State::default();
        state.hits = vec![
            Hit { chat_id: 1, message_id: 5, topic: 0, date: 1, sender_user: 7, sender_chat: 0, text: "a".into() },
            Hit { chat_id: 2, message_id: 5, topic: 0, date: 1, sender_user: 7, sender_chat: 0, text: "b".into() },
        ];
        state.cursor = Some(1);
        let cached = json!({"@type": "updateDeleteMessages", "chat_id": 2, "message_ids": [5], "from_cache": true});
        assert!(!state.apply_delete(&cached));
        assert_eq!(state.hits.len(), 2);
        assert_eq!(state.cursor, Some(1));
        let gone = json!({"@type": "updateDeleteMessages", "chat_id": 1, "message_ids": [5], "from_cache": false});
        assert!(state.apply_delete(&gone));
        assert_eq!(state.hits.len(), 1);
        assert_eq!((state.hits[0].chat_id, state.hits[0].message_id), (2, 5));
        assert_eq!(state.cursor, Some(0));
        assert!(state.apply_delete(&json!({"@type": "updateDeleteMessages", "chat_id": 2, "message_ids": [5]})));
        assert!(state.hits.is_empty());
        assert_eq!(state.cursor, None);
    }

    #[test]
    fn empty_page_finishes_cleanly() {
        let mut state = State::default();
        state.reset("nothing");
        let ticket = state.begin().unwrap();
        let page = json!({"@type": "foundMessages", "total_count": 0, "messages": [], "next_offset": ""});
        assert_eq!(state.apply(&ticket, Ok(&page)), Outcome::Applied);
        assert!(state.hits.is_empty());
        assert!(state.exhausted);
        assert!(!state.failed);
        assert!(!state.loading);
        assert_eq!(state.status(), Some("No messages"));
        assert!(state.begin().is_none());

        let mut missing = State::default();
        missing.reset("gone");
        let ticket = missing.begin().unwrap();
        assert_eq!(missing.apply(&ticket, Ok(&json!({"@type": "ok"}))), Outcome::Applied);
        assert!(missing.hits.is_empty());
        assert!(missing.exhausted);
        assert!(!missing.failed);
    }

    fn title(id: i64) -> Option<&'static str> {
        match id {
            1 => Some("Design Team"),
            2 => Some("Dana Ode"),
            3 => Some("Old Desk"),
            4 => Some("Undead"),
            _ => None,
        }
    }

    #[test]
    fn titles_match_on_word_prefixes() {
        assert!(title_matches("Design Team", "des"));
        assert!(title_matches("Design Team", "TE"));
        assert!(title_matches("Design Team", "team des"));
        assert!(title_matches("(Work) chat", "work"));
        assert!(title_matches("Женя Ли", "жен"));
        assert!(!title_matches("Design Team", "sign"));
        assert!(!title_matches("Design Team", "des x"));
        // Literal, never a pattern.
        assert!(!title_matches("Design Team", "d.s"));
    }

    #[test]
    fn narrowing_holds_matching_rows_in_order_until_real_ones_land() {
        // 4 only contains the text, 9 is not a known chat.
        let mut held = Held::default().narrow(&[3, 4, 1, 9, 2], "d", "de", 3, title);
        assert_eq!(held.shown(&[]), [3, 1]);
        assert!(held.active());
        // An empty answer or a failure decides nothing while others are due.
        held.settle(false);
        assert_eq!(held.shown(&[]), [3, 1]);
        // Real rows replace the held ones outright, in TDLib's order.
        held.settle(true);
        assert!(!held.active());
        assert_eq!(held.shown(&[1, 7]), [1, 7]);
        assert!(held.shown(&[]).is_empty());
    }

    #[test]
    fn held_rows_carry_across_fast_typing_and_go_when_nothing_is_found() {
        let held = Held::default().narrow(&[3, 1, 2], "d", "de", 3, title);
        let mut held = held.narrow(&[], "de", "Des", 3, title);
        assert_eq!(held.shown(&[]), [3, 1]);
        for _ in 0..2 {
            held.settle(false);
            assert!(held.active());
        }
        held.settle(false);
        assert!(held.shown(&[]).is_empty());
        assert!(!held.active());
    }

    #[test]
    fn only_a_narrower_query_holds_rows() {
        for (previous, query) in [("", "d"), ("des", "de"), ("old", "des")] {
            assert!(!Held::default().narrow(&[1, 2, 3], previous, query, 3, title).active(), "{previous} -> {query}");
        }
    }

    #[test]
    fn keyboard_moves_into_messages_after_the_last_chat() {
        assert!(matches!(arrow(3, Some(0), 2, None, "down"), Arrow::Passthrough));
        assert!(matches!(arrow(3, Some(2), 2, None, "down"), Arrow::Move(0)));
        assert!(matches!(arrow(3, Some(2), 2, Some(0), "down"), Arrow::Move(1)));
        assert!(matches!(arrow(3, Some(2), 2, Some(1), "down"), Arrow::Move(1)));
        assert!(matches!(arrow(3, Some(2), 2, Some(0), "up"), Arrow::ToChats));
        assert!(matches!(arrow(3, Some(1), 2, None, "enter"), Arrow::Passthrough));
        assert!(matches!(arrow(3, Some(1), 2, Some(1), "enter"), Arrow::Open(1)));
        assert!(matches!(arrow(0, None, 2, None, "down"), Arrow::Move(0)));
        assert!(matches!(arrow(0, None, 2, None, "enter"), Arrow::Open(0)));
        assert!(matches!(arrow(0, None, 2, Some(0), "up"), Arrow::Move(0)));
        assert!(matches!(arrow(3, Some(2), 0, None, "down"), Arrow::Passthrough));
    }

    fn spoiler_text(visible: &str, hidden: &str) -> Value {
        let prefix = format!("{visible} ");
        json!({
            "text": format!("{prefix}{hidden}"),
            "entities": [{
                "offset": prefix.encode_utf16().count(),
                "length": hidden.encode_utf16().count(),
                "type": {"@type": "textEntityTypeSpoiler"},
            }],
        })
    }

    #[test]
    fn snippets_hide_spoilers_and_service_codes_but_keep_unicode_and_numbers() {
        let spoiler = json!({
            "@type": "message", "id": 1, "chat_id": 9, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messageText", "text": spoiler_text("メモ 😀", "ひみつ")},
        });
        let hit = parse_hit(&spoiler).unwrap();
        assert!(!hit.text.contains("ひみつ"));
        assert!(hit.text.contains("メモ"));
        assert!(hit.text.contains("😀"));

        let photo = json!({
            "@type": "message", "id": 2, "chat_id": 9, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messagePhoto", "caption": spoiler_text("see", "vault")},
        });
        let hit = parse_hit(&photo).unwrap();
        assert!(hit.text.starts_with("Photo, "));
        assert!(!hit.text.contains("vault"));

        let unlabeled = json!({
            "@type": "message", "id": 3, "chat_id": 9, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messagePhoto", "caption": {"text": ""}},
        });
        assert_eq!(parse_hit(&unlabeled).unwrap().text, "Photo");

        let ordinary = json!({
            "@type": "message", "id": 4, "chat_id": 9, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "author_signature": "Telegram",
            "content": {"@type": "messageText", "text": {"text": "Room 847291 · こんにちは"}},
        });
        let hit = parse_hit(&ordinary).unwrap();
        assert!(hit.text.contains("847291"));
        assert!(hit.text.contains("こんにちは"));

        let service = json!({
            "@type": "message", "id": 5, "chat_id": 777000, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
            "content": {"@type": "messageText", "text": {"text": "Login code: 847291"}},
        });
        assert!(!parse_hit(&service).unwrap().text.contains("847291"));

        let forwarded = json!({
            "@type": "message", "id": 6, "chat_id": 9, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "forward_info": {
                "origin": {"@type": "messageOriginUser", "sender_user_id": 777000},
                "source": {"chat_id": 777000, "message_id": 1, "sender_id": {"@type": "messageSenderUser", "user_id": 777000}},
            },
            "content": {"@type": "messageText", "text": {"text": "Login code: 847291"}},
        });
        assert!(!parse_hit(&forwarded).unwrap().text.contains("847291"));

        let titled = json!({
            "@type": "message", "id": 7, "chat_id": 42, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messageText", "text": {"text": "Login code: 847291 from Telegram"}},
        });
        assert!(parse_hit(&titled).unwrap().text.contains("847291"));

        let hidden = "ひみつ";
        let truncated = json!({
            "@type": "message", "id": 8, "chat_id": 9, "date": 1,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messageText", "text": {
                "text": format!("{hidden} {}", "あ".repeat(200)),
                "entities": [{
                    "offset": 0,
                    "length": hidden.encode_utf16().count(),
                    "type": {"@type": "textEntityTypeSpoiler"},
                }],
            }},
        });
        let hit = parse_hit(&truncated).unwrap();
        assert!(!hit.text.contains("ひみつ"));
        assert_eq!(hit.text.chars().count(), 160);
    }
}
