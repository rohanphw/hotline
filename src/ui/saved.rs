//! Saved Messages browser: sources from `loadSavedMessagesTopics`, then a
//! topic's history, text search, media filter, and Premium reaction tags.

mod logic;
mod view;

use std::collections::HashMap;

use gpui::{AppContext, Context, Entity, Focusable, Subscription, Window};
use serde_json::Value;

use logic::{AfterTopics, Fetch, Hit, Jump, Media, SavedTag, Source, Tag, Ticket, Topic};

use crate::store::{Origin, SidebarMedia};

use super::Hotline;
use crate::input::{InputEvent, TextInput};

pub(super) struct State {
    pub(super) open: bool,
    pub(super) account: u64,
    pub(super) topics: Vec<Topic>,
    pub(super) topic_total: Option<i32>,
    pub(super) topics_loading: bool,
    pub(super) topics_done: bool,
    pub(super) idle_retries: u8,
    pub(super) load_mark: usize,
    /// Bumped when a topic load must not land (close, account change, a newer load).
    pub(super) topic_epoch: u64,
    pub(super) topic: Option<i64>,
    pub(super) hits: Vec<Hit>,
    pub(super) thumbs: HashMap<i64, SidebarMedia>,
    pub(super) next_from: i64,
    pub(super) hits_loading: bool,
    pub(super) hits_done: bool,
    pub(super) media: Media,
    pub(super) active_tag: Option<Tag>,
    pub(super) tags: Vec<SavedTag>,
    pub(super) tags_for: Option<i64>,
    pub(super) label_for: Option<Tag>,
    pub(super) seq: u64,
    pub(super) query: String,
    pub(super) search: Entity<TextInput>,
    pub(super) label: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search saved"));
        let label = cx.new(|cx| TextInput::new(cx, "Tag label"));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.saved_query_changed(cx),
                InputEvent::Submit => {}
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&label, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {}
                InputEvent::Submit => this.saved_commit_label(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
        ];
        State {
            open: false,
            account: 0,
            topics: Vec::new(),
            topic_total: None,
            topics_loading: false,
            topics_done: false,
            idle_retries: 0,
            load_mark: 0,
            topic_epoch: 0,
            topic: None,
            hits: Vec::new(),
            thumbs: HashMap::new(),
            next_from: 0,
            hits_loading: false,
            hits_done: false,
            media: Media::Any,
            active_tag: None,
            tags: Vec::new(),
            tags_for: None,
            label_for: None,
            seq: 0,
            query: String::new(),
            search,
            label,
            _subscriptions: subscriptions,
        }
    }

    fn reset_lists(&mut self) {
        self.topics.clear();
        self.topic_total = None;
        self.topics_loading = false;
        self.topics_done = false;
        self.idle_retries = 0;
        self.load_mark = 0;
        self.topic = None;
        self.clear_hits();
        self.tags.clear();
        self.tags_for = None;
        self.label_for = None;
        self.active_tag = None;
        self.media = Media::Any;
        self.query.clear();
    }

    fn clear_hits(&mut self) {
        self.hits.clear();
        self.thumbs.clear();
        self.next_from = 0;
        self.hits_loading = false;
        self.hits_done = false;
    }

    pub fn reset(&mut self, cx: &mut Context<Hotline>) {
        self.open = false;
        self.account = self.account.wrapping_add(1);
        self.seq = self.seq.wrapping_add(1);
        self.topic_epoch = self.topic_epoch.wrapping_add(1);
        self.reset_lists();
        self.search.update(cx, |input, cx| input.clear(cx));
        self.label.update(cx, |input, cx| input.clear(cx));
    }
}

impl Hotline {
    pub(super) fn saved_open(&self) -> bool {
        self.saved.open
    }

    pub(super) fn saved_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        let kind = update["@type"].as_str().unwrap_or("");
        match kind {
            "updateSavedMessagesTopic" => {
                let Some(topic) = logic::parse_topic(&update["topic"]) else { return };
                let opened = self.saved.topic == Some(topic.id);
                logic::upsert_topic(&mut self.saved.topics, topic);
                if opened && self.saved.topic.is_some_and(|id| self.saved.topics.iter().all(|t| t.id != id)) {
                    self.saved.topic = None;
                    self.saved.clear_hits();
                }
                if self.saved.open {
                    cx.notify();
                }
            }
            "updateSavedMessagesTopicCount" => {
                let count = update["topic_count"].as_i64().unwrap_or(0) as i32;
                self.saved.topic_total = Some(count);
                if self.saved.topics.len() as i32 >= count {
                    self.saved.topics_done = true;
                }
                if self.saved.open {
                    cx.notify();
                }
            }
            "updateSavedMessagesTags" => {
                let topic = logic_int(&update["saved_messages_topic_id"]);
                if self.saved.topic == Some(topic) || topic == 0 && self.saved.topic.is_some() {
                    self.saved.tags = logic::parse_tags(&update["tags"]);
                    self.saved.tags_for = self.saved.topic;
                    if let Some(active) = &self.saved.active_tag {
                        if !self.saved.tags.iter().any(|t| &t.tag == active) {
                            self.saved.active_tag = None;
                            self.saved_reload(cx);
                        }
                    }
                    if self.saved.open {
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn open_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.store.me;
        let own = self.store.open.as_ref().is_some_and(|o| o.chat_id == me && o.thread.is_none());
        if !own || self.store.auth != crate::store::Auth::Ready {
            return;
        }
        self.saved.open = true;
        self.saved.topic = None;
        self.saved.clear_hits();
        self.saved.media = Media::Any;
        self.saved.active_tag = None;
        self.saved.label_for = None;
        self.saved.query.clear();
        self.saved.search.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.saved.search.focus_handle(cx), cx);
        self.saved_load_topics(cx);
        cx.notify();
    }

    pub(super) fn close_saved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.saved.open {
            return;
        }
        self.saved.open = false;
        self.saved.seq = self.saved.seq.wrapping_add(1);
        self.saved.topic_epoch = self.saved.topic_epoch.wrapping_add(1);
        self.saved.topics_loading = false;
        self.saved.hits_loading = false;
        self.saved.label_for = None;
        if self.store.open.is_some() {
            self.focus_composer(window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Escape leaves a label field first, then the browser.
    pub(super) fn saved_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.saved.open {
            return false;
        }
        if self.saved.label_for.take().is_some() {
            self.saved.label.update(cx, |input, cx| input.clear(cx));
            window.focus(&self.saved.search.focus_handle(cx), cx);
            cx.notify();
            return true;
        }
        self.close_saved(window, cx);
        true
    }

    fn saved_load_topics(&mut self, cx: &mut Context<Self>) {
        if self.saved.topics_loading || self.saved.topics_done || !self.saved.open {
            return;
        }
        self.saved.topics_loading = true;
        self.saved.load_mark = self.saved.topics.len();
        self.saved.topic_epoch = self.saved.topic_epoch.wrapping_add(1);
        let account = self.saved.account;
        let epoch = self.saved.topic_epoch;
        let response = self.store.td.request(logic::load_topics(logic::PAGE));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.saved.account != account || this.saved.topic_epoch != epoch || !this.saved.open {
                    return;
                }
                this.saved.topics_loading = false;
                let missing = result.as_ref().err().is_some_and(|e| logic::topics_missing(e.code));
                if let Err(error) = result.as_ref() {
                    if !missing {
                        this.show_notice(error.to_string(), cx);
                    }
                }
                let grew = this.saved.topics.len() > this.saved.load_mark;
                match logic::after_topics(grew, this.saved.idle_retries, this.saved.topics.len(), this.saved.topic_total, missing) {
                    AfterTopics::Done => this.saved.topics_done = true,
                    AfterTopics::Retry => {
                        this.saved.idle_retries = 1;
                        this.saved_load_topics(cx);
                    }
                    AfterTopics::Again => {
                        this.saved.idle_retries = 0;
                        this.saved_load_topics(cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn saved_query_changed(&mut self, cx: &mut Context<Self>) {
        if !self.saved.open {
            return;
        }
        self.saved.query = self.saved.search.read(cx).text().to_string();
        if self.saved.topic.is_some() {
            self.saved_reload(cx);
        }
        cx.notify();
    }

    pub(super) fn saved_pick_topic(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.saved.topics.iter().any(|t| t.id == id) {
            return;
        }
        self.saved.topic = Some(id);
        self.saved.media = Media::Any;
        self.saved.active_tag = None;
        self.saved.label_for = None;
        self.saved.tags.clear();
        self.saved.tags_for = None;
        self.saved_reload(cx);
        if self.saved_premium() {
            self.saved_load_tags(cx);
        }
    }

    pub(super) fn saved_back_to_topics(&mut self, cx: &mut Context<Self>) {
        self.saved.seq = self.saved.seq.wrapping_add(1);
        self.saved.topic = None;
        self.saved.clear_hits();
        self.saved.media = Media::Any;
        self.saved.active_tag = None;
        self.saved.label_for = None;
        cx.notify();
    }

    pub(super) fn saved_set_media(&mut self, media: Media, cx: &mut Context<Self>) {
        if self.saved.media == media {
            return;
        }
        self.saved.media = media;
        self.saved_reload(cx);
    }

    pub(super) fn saved_toggle_tag(&mut self, tag: Tag, cx: &mut Context<Self>) {
        if !self.saved_premium() {
            return;
        }
        if self.saved.active_tag.as_ref() == Some(&tag) {
            self.saved.active_tag = None;
        } else {
            self.saved.active_tag = Some(tag);
        }
        self.saved.label_for = None;
        self.saved_reload(cx);
    }

    pub(super) fn saved_begin_label(&mut self, tag: Tag, window: &mut Window, cx: &mut Context<Self>) {
        if !self.saved_premium() {
            return;
        }
        let current = self.saved.tags.iter().find(|t| t.tag == tag).map(|t| t.label.clone()).unwrap_or_default();
        self.saved.label_for = Some(tag);
        self.saved.label.update(cx, |input, cx| input.set_text(current, cx));
        window.focus(&self.saved.label.focus_handle(cx), cx);
        cx.notify();
    }

    fn saved_commit_label(&mut self, cx: &mut Context<Self>) {
        let Some(tag) = self.saved.label_for.clone() else { return };
        if !self.saved_premium() {
            self.saved.label_for = None;
            return;
        }
        let text = self.saved.label.read(cx).text().to_string();
        self.saved.label_for = None;
        if let Some(request) = logic::label_request(true, &tag, text.trim()) {
            self.request_logged(request, cx);
        }
        cx.notify();
    }

    pub(super) fn saved_clear_label(&mut self, tag: Tag, cx: &mut Context<Self>) {
        if let Some(request) = logic::label_request(self.saved_premium(), &tag, "") {
            self.saved.label_for = None;
            self.request_logged(request, cx);
            cx.notify();
        }
    }

    fn saved_premium(&self) -> bool {
        self.store.users.get(&self.store.me).is_some_and(|user| user.premium)
    }

    fn saved_load_tags(&mut self, cx: &mut Context<Self>) {
        let Some(topic) = self.saved.topic else { return };
        if !self.saved_premium() {
            return;
        }
        let account = self.saved.account;
        let seq = self.saved.seq;
        let response = self.store.td.request(logic::tags_request(topic));
        cx.spawn(async move |this, cx| {
            let Ok(value) = response.await else { return };
            this.update(cx, |this, cx| {
                if this.saved.account != account || this.saved.seq != seq || this.saved.topic != Some(topic) {
                    return;
                }
                this.saved.tags = logic::parse_tags(&value);
                this.saved.tags_for = Some(topic);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn saved_reload(&mut self, cx: &mut Context<Self>) {
        self.saved.seq = self.saved.seq.wrapping_add(1);
        self.saved.clear_hits();
        self.saved_load_hits(cx);
    }

    fn saved_load_hits(&mut self, cx: &mut Context<Self>) {
        let Some(topic) = self.saved.topic else { return };
        if self.saved.hits_loading || self.saved.hits_done || !self.saved.open {
            return;
        }
        let query = self.saved.query.trim().to_string();
        let media = self.saved.media;
        let tag = self.saved.active_tag.clone().filter(|_| self.saved_premium() && media == Media::Any);
        let fetch = logic::fetch_kind(&query, media, tag.is_some());
        let from = self.saved.next_from;
        let ticket = Ticket {
            account: self.saved.account,
            seq: self.saved.seq,
            topic,
            fetch: fetch.clone(),
            query: query.clone(),
            tag: tag.clone(),
            from,
        };
        let request = match &fetch {
            Fetch::History => logic::history_request(topic, from),
            Fetch::Search => logic::search_request(topic, tag.as_ref(), &query, from),
            Fetch::Media(filter) => logic::media_request(self.store.me, topic, filter, &query, from),
        };
        self.saved.hits_loading = true;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let now = this.saved_ticket(from);
                if now.as_ref().is_none_or(|now| !logic::reply_applies(&ticket, now)) {
                    return;
                }
                this.saved.hits_loading = false;
                match result {
                    Ok(value) => {
                        let page = value["messages"].as_array().into_iter().flatten().filter_map(|message| this.saved_take_hit(message)).collect::<Vec<_>>();
                        let ids: Vec<i64> = page.iter().map(|h| h.id).collect();
                        let reported = value.get("next_from_message_id").map(logic_int);
                        let full = page.len() as i32 >= logic::PAGE;
                        logic::extend_hits(&mut this.saved.hits, page);
                        let next = logic::next_from(&ids, reported, from, full);
                        if next == 0 {
                            this.saved.hits_done = true;
                        } else {
                            this.saved.next_from = next;
                        }
                    }
                    Err(error) => {
                        this.saved.hits_done = true;
                        this.show_notice(error.to_string(), cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn saved_ticket(&self, from: i64) -> Option<Ticket> {
        let topic = self.saved.topic?;
        if !self.saved.open {
            return None;
        }
        let query = self.saved.query.trim().to_string();
        let tag = self.saved.active_tag.clone().filter(|_| self.saved_premium() && self.saved.media == Media::Any);
        Some(Ticket {
            account: self.saved.account,
            seq: self.saved.seq,
            topic,
            fetch: logic::fetch_kind(&query, self.saved.media, tag.is_some()),
            query,
            tag,
            from,
        })
    }

    pub(super) fn saved_more(&mut self, cx: &mut Context<Self>) {
        if self.saved.topic.is_some() {
            self.saved_load_hits(cx);
        } else {
            self.saved_load_topics(cx);
        }
    }

    pub(super) fn saved_jump(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.store.me;
        if !self.saved.hits.iter().any(|h| h.id == id) {
            return;
        }
        self.close_saved(window, cx);
        self.jump_to_message(me, id, cx);
    }

    pub(super) fn saved_jump_origin(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(jump) = self.saved.hits.iter().find(|h| h.id == id).and_then(|h| h.jump) else { return };
        self.close_saved(window, cx);
        match jump {
            Jump::Message { chat, message } => self.open_chat_when_known(chat, Some(message), cx),
            Jump::Chat(chat) => self.open_chat_when_known(chat, None, cx),
            Jump::Profile(user) => self.open_origin(Origin::User(user), cx),
        }
    }

    /// Keep a gallery-sized thumbnail. Protected chats, spoilers, and unsavable messages stay text.
    fn saved_take_hit(&mut self, message: &Value) -> Option<Hit> {
        let mut hit = logic::parse_hit(message)?;
        let protected = self.store.chats.get(&self.store.me).is_some_and(|chat| chat.protected)
            || hit.jump.and_then(Jump::chat).is_some_and(|id| self.store.chats.get(&id).is_some_and(|chat| chat.protected));
        if protected {
            hit.thumb_file = 0;
        }
        if hit.thumb_file != 0 {
            let parsed = self.store.parse_message(message);
            if let Some(thumb) = parsed.thumb {
                let file = if thumb.thumbnail != 0 { thumb.thumbnail } else { hit.thumb_file };
                if file != 0 {
                    self.store.download(file, 1);
                }
                self.saved.thumbs.insert(hit.id, thumb);
            } else {
                self.store.download(hit.thumb_file, 1);
            }
        }
        Some(hit)
    }

    pub(super) fn saved_open_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.saved.topic else { return };
        let Some(chat) = self.saved.topics.iter().find(|t| t.id == id).and_then(|t| t.source.open_chat()) else { return };
        self.close_saved(window, cx);
        self.open_chat_when_known(chat, None, cx);
    }

    fn saved_source_title(&self, source: Source) -> String {
        match source {
            Source::Chat(id) => self.store.chats.get(&id).map(|c| c.title.to_string()).filter(|t| !t.is_empty()).unwrap_or_else(|| "Chat".into()),
            other => other.title().to_string(),
        }
    }
}

fn logic_int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}
