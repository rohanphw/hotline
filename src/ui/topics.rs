//! Forum topics. A supergroup with topics shows the list of its topics in
//! place of one mixed history; a topic opens in place of the list the way a
//! channel post's comments open in place of the channel (the thread machinery
//! in `convo` serves both). The list, the menu and the dialogs are drawn in
//! `view`; the rules that need no UI live in `logic`.

pub(crate) mod logic;
mod view;

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use gpui::{AppContext, ClipboardItem, Context, Entity, Focusable, Pixels, Point, SharedString, Subscription, UniformListScrollHandle, Window};
use serde_json::{Value, json};

use logic::{GENERAL, Last, Next, Rights, Role, Topic};

use super::Hotline;
use crate::{
    input::{InputEvent, TextInput},
    store::{Chat, ChatKind, Sender, Thread},
    util,
};

/// How long a burst of changes to one topic is gathered before asking
/// Telegram for the topic as it now stands.
const SETTLE: Duration = Duration::from_millis(300);

/// What is known of one forum's topics.
#[derive(Default)]
pub(super) struct Forum {
    /// Sorted as the list shows them.
    pub topics: Vec<Topic>,
    /// The first page has arrived.
    pub loaded: bool,
    loading: bool,
    /// Where the next page starts; `None` once everything is loaded.
    next: Option<Next>,
    /// Bumped when the list is loaded afresh, so older pages are dropped.
    seq: u64,
}

/// A supergroup as far as topics care.
#[derive(Clone, Copy, Default)]
struct Group {
    forum: bool,
    role: Role,
    tabs: bool,
    sidebar: bool,
}

pub(super) struct TopicMenu {
    pub chat_id: i64,
    pub topic: i32,
    pub position: Point<Pixels>,
}

/// The New Topic / Edit Topic dialog.
pub(super) struct Editor {
    pub chat_id: i64,
    /// The topic being renamed, or `None` for a new one.
    pub topic: Option<i32>,
    pub color: i32,
    pub busy: bool,
    pub error: Option<SharedString>,
}

pub(super) enum Confirm {
    Delete { chat_id: i64, topic: i32, name: SharedString },
    Forum { chat_id: i64, on: bool, busy: bool },
}

pub struct State {
    /// Chat id -> its topics.
    forums: HashMap<i64, Forum>,
    /// Supergroup id -> whether it is a forum and where we stand in it.
    groups: HashMap<i64, Group>,
    /// Chat id -> members may start topics.
    members_create: HashMap<i64, bool>,

    pub(super) search: Entity<TextInput>,
    /// The forum the search text was typed for.
    search_chat: i64,
    /// Matches for the search: (chat, topic ids).
    results: Option<(i64, Vec<i32>)>,
    search_seq: u64,
    pub(super) scroll: UniformListScrollHandle,

    pub(super) menu: Option<TopicMenu>,
    pub(super) editor: Option<Editor>,
    pub(super) name: Entity<TextInput>,
    pub(super) confirm: Option<Confirm>,

    /// Explicit notification overrides can arrive before the topic list.
    mute_overrides: HashMap<(i64, i32), bool>,
    /// Topics about to be fetched again.
    refreshing: HashSet<(i64, i32)>,
    /// Topics fetched once just for their name (chat list previews).
    asked: HashSet<(i64, i32)>,
    jump_seq: u64,
    /// (Chat, topic) -> who is doing what there, and since when.
    typing: HashMap<(i64, i32), Vec<(Sender, &'static str, Instant)>>,
    /// Bumped on logout, so answers about the old account are dropped.
    account_seq: u64,

    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search topics"));
        let name = cx.new(|cx| TextInput::new(cx, "Topic name"));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.topics_search_changed(cx),
                InputEvent::Submit => this.topics_open_first(window, cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&name, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    if let Some(editor) = this.topics.editor.as_mut().filter(|e| e.error.is_some()) {
                        editor.error = None;
                        cx.notify();
                    }
                }
                InputEvent::Submit => this.topics_save_editor(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
        ];
        State {
            forums: HashMap::new(),
            groups: HashMap::new(),
            members_create: HashMap::new(),
            search,
            search_chat: 0,
            results: None,
            search_seq: 0,
            scroll: UniformListScrollHandle::new(),
            menu: None,
            editor: None,
            name,
            confirm: None,
            mute_overrides: HashMap::new(),
            refreshing: HashSet::new(),
            asked: HashSet::new(),
            jump_seq: 0,
            typing: HashMap::new(),
            account_seq: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.forums.clear();
        self.groups.clear();
        self.members_create.clear();
        self.search_chat = 0;
        self.results = None;
        self.search_seq += 1;
        self.menu = None;
        self.editor = None;
        self.confirm = None;
        self.mute_overrides.clear();
        self.refreshing.clear();
        self.asked.clear();
        self.jump_seq += 1;
        self.typing.clear();
        self.account_seq += 1;
    }
}

fn int(v: &Value) -> i64 {
    logic::int(v)
}

fn parse_sender(v: &Value) -> Sender {
    match v["@type"].as_str() {
        Some("messageSenderChat") => Sender::Chat(int(&v["chat_id"])),
        _ => Sender::User(int(&v["user_id"])),
    }
}

impl Hotline {
    // -- what is known ------------------------------------------------------

    fn supergroup_of(&self, chat_id: i64) -> Option<i64> {
        match self.store.chats.get(&chat_id)?.kind {
            ChatKind::Supergroup { id } => Some(id),
            _ => None,
        }
    }

    /// Whether a chat is a supergroup with topics.
    pub(super) fn is_forum(&self, chat_id: i64) -> bool {
        self.supergroup_of(chat_id).and_then(|id| self.topics.groups.get(&id)).is_some_and(|g| g.forum)
    }

    fn topic_rights(&self, chat_id: i64) -> Rights {
        let role = self.supergroup_of(chat_id).and_then(|id| self.topics.groups.get(&id)).map(|g| g.role).unwrap_or_default();
        logic::rights(role, self.topics.members_create.get(&chat_id).copied().unwrap_or(false))
    }

    pub(super) fn topic(&self, chat_id: i64, topic: i32) -> Option<&Topic> {
        self.topics.forums.get(&chat_id)?.topics.iter().find(|t| t.id == topic)
    }

    fn topic_mut(&mut self, chat_id: i64, topic: i32) -> Option<&mut Topic> {
        self.topics.forums.get_mut(&chat_id)?.topics.iter_mut().find(|t| t.id == topic)
    }

    /// Whether a topic is muted, by its own setting or the group's.
    fn topic_muted(&self, chat: &Chat, topic: &Topic) -> bool {
        self.notification_muted(chat, topic.id)
    }

    pub(super) fn notification_muted(&self, chat: &Chat, topic: i32) -> bool {
        self.topics.mute_overrides.get(&(chat.id, topic)).copied()
            .or_else(|| self.topic(chat.id, topic).and_then(|t| t.muted))
            .unwrap_or_else(|| self.store.is_muted(chat))
    }

    /// The topics the list shows right now: the matches while searching.
    fn topics_shown(&self, chat_id: i64) -> Vec<i32> {
        let Some(forum) = self.topics.forums.get(&chat_id) else { return Vec::new() };
        match &self.topics.results {
            Some((chat, ids)) if *chat == chat_id => ids.clone(),
            _ => logic::shown(&forum.topics, self.topic_rights(chat_id).manage),
        }
    }

    /// Whether a topic is on screen with its newest messages in view.
    fn watching_topic(&self, chat_id: i64, topic: i32) -> bool {
        self.window_active
            && !self.app_lock.locked
            && self.at_bottom
            && !self.settings.open
            && self.store.open.as_ref().is_some_and(|o| o.watching(chat_id, topic))
    }

    /// A topic's newest message, as its row shows it.
    fn topic_last(&mut self, chat_id: i64, message: &Value) -> Last {
        let message = self.store.parse_message(message);
        let sender: SharedString = match message.sender {
            _ if message.outgoing => "You".into(),
            Sender::User(id) => self.store.users.get(&id).map(|u| u.first_name.clone()).unwrap_or_default(),
            Sender::Chat(id) if id == chat_id => SharedString::default(),
            Sender::Chat(id) => self.store.chats.get(&id).map(|c| c.title.clone()).unwrap_or_default(),
        };
        let sender = if message.is_service() { SharedString::default() } else { sender };
        Last { id: message.id, date: message.date, outgoing: message.outgoing, sender, preview: crate::store::message_snippet(&message, false) }
    }

    /// Read a `forumTopic`, last message included.
    fn topic_from(&mut self, chat_id: i64, v: &Value) -> Topic {
        let mut topic = logic::parse_topic(v);
        if v["last_message"].is_object() {
            topic.last = Some(self.topic_last(chat_id, &v["last_message"]));
        }
        topic
    }

    /// Whether a forum's topics are kept up to date: its list was loaded, or
    /// it is on screen. Other forums only get the one name the chat list needs.
    fn forum_followed(&self, chat_id: i64) -> bool {
        let forum = self.topics.forums.get(&chat_id);
        let open = self.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id);
        logic::followed(forum.is_some_and(|f| f.loaded || f.loading), open)
    }

    /// The entry for a forum, made room for if there are too many.
    fn forum_entry(&mut self, chat_id: i64) -> &mut Forum {
        if !self.topics.forums.contains_key(&chat_id) && self.topics.forums.len() >= logic::FORUMS_KEPT {
            let open = self.store.open.as_ref().map(|o| o.chat_id);
            let candidates = self.topics.forums.iter().map(|(id, f)| (*id, f.loaded || f.loading));
            if let Some(gone) = logic::evict(candidates, open) {
                self.topics.forums.remove(&gone);
                // Its preview name may be asked for again when needed.
                self.topics.asked.retain(|(chat, _)| *chat != gone);
            }
        }
        self.topics.forums.entry(chat_id).or_default()
    }

    fn put_topic(&mut self, chat_id: i64, topic: Topic) {
        // The topic on screen reads from where the topic says it was read up to.
        if let Some(thread) = self.store.open.as_mut().filter(|o| o.chat_id == chat_id).and_then(|o| o.thread.as_mut()) {
            if thread.topic == topic.id {
                thread.last_read = topic.last_read_inbox;
            }
        }
        logic::upsert(&mut self.forum_entry(chat_id).topics, topic);
    }

    // -- updates ------------------------------------------------------------

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn topics_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        let Some(kind) = update["@type"].as_str() else { return };
        match kind {
            "updateSupergroup" => {
                let v = &update["supergroup"];
                let id = int(&v["id"]);
                let group = Group {
                    forum: v["is_forum"].as_bool().unwrap_or(false),
                    role: logic::parse_role(&v["status"]),
                    tabs: v["has_forum_tabs"].as_bool().unwrap_or(false),
                    sidebar: v["has_forum_sidebar"].as_bool().unwrap_or(false),
                };
                let before = self.topics.groups.insert(id, group).map(|g| g.forum);
                let Some(chat_id) = self.store.supergroup_chat(id) else { return };
                // Also a forum learnt of only after it was opened as a chat.
                let shown_plain = self.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.is_none() && !o.topic_list);
                if before.is_some_and(|was| was != group.forum) || (before.is_none() && group.forum && shown_plain) {
                    // Topics were switched on or off: show the chat the new way.
                    self.topics.forums.remove(&chat_id);
                    if self.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id) {
                        self.in_window(cx, move |this, window, cx| {
                            this.close_chat(cx);
                            this.select_chat(chat_id, window, cx);
                        });
                    }
                }
                if group.forum {
                    self.want_last_topic(chat_id, cx);
                }
            }
            "updateNewChat" => {
                let chat = &update["chat"];
                let chat_id = int(&chat["id"]);
                if chat["permissions"].is_object() {
                    self.topics.members_create.insert(chat_id, chat["permissions"]["can_create_topics"].as_bool().unwrap_or(false));
                }
                self.want_last_topic(chat_id, cx);
            }
            "updateChatPermissions" => {
                let allowed = update["permissions"]["can_create_topics"].as_bool().unwrap_or(false);
                self.topics.members_create.insert(int(&update["chat_id"]), allowed);
            }
            "updateChatLastMessage" => self.want_last_topic(int(&update["chat_id"]), cx),
            "updateForumTopicInfo" => {
                let info = &update["info"];
                let (chat_id, id) = (int(&info["chat_id"]), int(&info["forum_topic_id"]) as i32);
                // Forums nothing is known of yet are left alone.
                let Some(forum) = self.topics.forums.get_mut(&chat_id) else { return };
                match forum.topics.iter_mut().find(|t| t.id == id) {
                    Some(topic) => logic::apply_info(topic, info),
                    None => {
                        let mut topic = Topic::default();
                        logic::apply_info(&mut topic, info);
                        let known = forum.loaded;
                        logic::upsert(&mut forum.topics, topic);
                        // A new topic: fetch the rest of it for its row.
                        if known {
                            self.topics_refresh_soon(chat_id, id, cx);
                        }
                    }
                }
                cx.notify();
            }
            "updateForumTopic" => {
                let (chat_id, id) = (int(&update["chat_id"]), int(&update["forum_topic_id"]) as i32);
                match logic::parse_muted(&update["notification_settings"]) {
                    Some(muted) => self.topics.mute_overrides.insert((chat_id, id), muted),
                    None => self.topics.mute_overrides.remove(&(chat_id, id)),
                };
                let read = int(&update["last_read_inbox_message_id"]);
                if self.notified.get(&(chat_id, id)).is_some_and(|message| *message <= read) {
                    self.retract_notification(chat_id, id, cx);
                }
                if let Some(thread) = self.store.open.as_mut().filter(|o| o.chat_id == chat_id).and_then(|o| o.thread.as_mut()) {
                    if thread.topic == id {
                        thread.last_read = read;
                    }
                }
                let Some(topic) = self.topic_mut(chat_id, id) else { return };
                let moved = logic::apply_update(topic, update);
                if let Some(forum) = self.topics.forums.get_mut(&chat_id) {
                    logic::sort(&mut forum.topics);
                }
                // The update leaves out the unread count: ask for it.
                if moved && self.forum_followed(chat_id) {
                    self.topics_refresh_soon(chat_id, id, cx);
                }
                cx.notify();
            }
            "updateChatAction" => {
                let chat_id = int(&update["chat_id"]);
                let Some(topic) = logic::action_topic(update, self.is_forum(chat_id)) else { return };
                let sender = parse_sender(&update["sender_id"]);
                let now = Instant::now();
                self.topics.typing.retain(|(chat, _), entries| {
                    entries.retain(|(s, _, at)| now.duration_since(*at) < logic::TYPING_SHOWN && (*chat != chat_id || *s != sender));
                    !entries.is_empty()
                });
                let action = logic::action_label(update["action"]["@type"].as_str().unwrap_or(""));
                if let Some(action) = action.filter(|_| sender != Sender::User(self.store.me)) {
                    self.topics.typing.entry((chat_id, topic)).or_default().push((sender, action, now));
                }
            }
            "updateNewMessage" => {
                let message = &update["message"];
                let chat_id = int(&message["chat_id"]);
                if !self.is_forum(chat_id) {
                    return;
                }
                // Whoever wrote it is done typing.
                let sender = parse_sender(&message["sender_id"]);
                for ((chat, _), entries) in self.topics.typing.iter_mut() {
                    if *chat == chat_id {
                        entries.retain(|(s, ..)| *s != sender);
                    }
                }
                let topic = logic::topic_of(message).unwrap_or(GENERAL);
                let incoming = !message["is_outgoing"].as_bool().unwrap_or(false);
                let watching = self.watching_topic(chat_id, topic);
                if self.topic(chat_id, topic).is_some() {
                    let last = self.topic_last(chat_id, message);
                    let Some(forum) = self.topics.forums.get_mut(&chat_id) else { return };
                    let top = forum.topics.iter().map(|t| t.order).max().unwrap_or(0);
                    if let Some(known) = forum.topics.iter_mut().find(|t| t.id == topic) {
                        known.last = Some(last);
                        if incoming && !watching {
                            known.unread += 1;
                        }
                        // Fresh activity goes to the top until Telegram says where.
                        if !known.pinned {
                            known.order = known.order.max(top + 1);
                        }
                    }
                    logic::sort(&mut forum.topics);
                }
                if self.forum_followed(chat_id) {
                    self.topics_refresh_soon(chat_id, topic, cx);
                }
            }
            "updateMessageSendSucceeded" => {
                let message = &update["message"];
                let chat_id = int(&message["chat_id"]);
                if let Some(topic) = logic::topic_of(message).filter(|_| self.is_forum(chat_id) && self.forum_followed(chat_id)) {
                    self.topics_refresh_soon(chat_id, topic, cx);
                }
            }
            "updateDeleteMessages" => {
                let chat_id = int(&update["chat_id"]);
                let deleted: Vec<i64> = update["message_ids"].as_array().into_iter().flatten().map(int).collect();
                let stale: Vec<i32> = self
                    .topics
                    .forums
                    .get(&chat_id)
                    .map(|f| f.topics.iter().filter(|t| t.last.as_ref().is_some_and(|l| deleted.contains(&l.id))).map(|t| t.id).collect())
                    .unwrap_or_default();
                let stale = if self.forum_followed(chat_id) { stale } else { Vec::new() };
                for topic in stale {
                    self.topics_refresh_soon(chat_id, topic, cx);
                }
            }
            _ => {}
        }
    }

    /// The chat list shows the topic of a forum's newest message: make sure
    /// its name is known.
    fn want_last_topic(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if !self.is_forum(chat_id) {
            return;
        }
        let Some(topic) = self.store.chats.get(&chat_id).and_then(|c| c.last.as_ref()).map(|m| if m.topic == 0 { GENERAL } else { m.topic })
        else {
            return;
        };
        if self.topic(chat_id, topic).is_none() && self.topics.asked.insert((chat_id, topic)) {
            self.topics_refresh_soon(chat_id, topic, cx);
        }
    }

    /// Fetch one topic again shortly, once for a burst of changes.
    fn topics_refresh_soon(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        if !self.topics.refreshing.insert((chat_id, topic)) {
            return;
        }
        let account = self.topics.account_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            let Ok(response) = this.update(cx, |this, _| {
                this.topics.refreshing.remove(&(chat_id, topic));
                this.store.td.request(logic::get_request(chat_id, topic))
            }) else {
                return;
            };
            let Ok(found) = response.await else { return };
            this.update(cx, |this, cx| {
                if this.topics.account_seq != account {
                    return;
                }
                let topic = this.topic_from(chat_id, &found);
                this.put_topic(chat_id, topic);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- the list -----------------------------------------------------------

    /// A chat was just put on screen: a forum shows its topics.
    pub(super) fn topics_chat_opened(&mut self, chat_id: i64) {
        self.topics.menu = None;
        if self.is_forum(chat_id) {
            if let Some(open) = self.store.open.as_mut().filter(|o| o.chat_id == chat_id) {
                open.topic_list = true;
            }
        }
    }

    /// Typing goes to the topic search while the list is showing.
    pub(super) fn topics_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.store.open.as_ref().filter(|o| o.topic_list).map(|o| o.chat_id) else { return };
        if self.topics.search_chat != chat_id {
            self.topics.search_chat = chat_id;
            self.topics.results = None;
            self.topics.search_seq += 1;
            self.topics.search.update(cx, |input, cx| input.clear(cx));
            self.topics.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        }
        window.focus(&self.topics.search.focus_handle(cx), cx);
    }

    /// Load the first page of the open forum's topics (again).
    pub(super) fn topics_load(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.store.open.as_ref().filter(|o| o.topic_list).map(|o| o.chat_id) else { return };
        self.topics_load_chat(chat_id, cx);
    }

    /// Topics to offer when something is sent into a forum from elsewhere,
    /// General first; asks for the list if it isn't loaded yet.
    pub(super) fn topics_pick(&mut self, chat_id: i64, query: &str, cx: &mut Context<Self>) -> Vec<i32> {
        if self.topics.forums.get(&chat_id).is_none_or(|f| !f.loaded && !f.loading) {
            self.topics_load_chat(chat_id, cx);
        }
        self.topics_pick_view(chat_id, query)
    }

    /// The same, for drawing: no fetching.
    pub(super) fn topics_pick_view(&self, chat_id: i64, query: &str) -> Vec<i32> {
        let known = self.topics.forums.get(&chat_id).map(|f| f.topics.as_slice()).unwrap_or(&[]);
        logic::picker_order(known, self.topic_rights(chat_id), &query.to_lowercase())
    }

    /// Whether a forum's topics are still on their way.
    pub(super) fn topics_pick_loading(&self, chat_id: i64) -> bool {
        self.topics.forums.get(&chat_id).is_some_and(|f| f.loading && !f.loaded)
    }

    fn topics_load_chat(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let forum = self.forum_entry(chat_id);
        forum.seq += 1;
        forum.loading = true;
        let seq = forum.seq;
        let response = self.store.td.request(logic::list_request(chat_id, "", Next::default()));
        self.topics_take_page(chat_id, seq, true, response, cx);
    }

    /// Allow another page even when the current filter has no matches yet.
    pub(super) fn topics_pick_more(&self, chat_id: i64) -> bool {
        self.topics.forums.get(&chat_id).is_some_and(|f| !f.loading && (!f.loaded || f.next.is_some()))
    }

    pub(super) fn topics_load_more(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.topics.forums.get(&chat_id).is_some_and(|f| !f.loaded && !f.loading) {
            return self.topics_load_chat(chat_id, cx);
        }
        let Some(forum) = self.topics.forums.get_mut(&chat_id) else { return };
        let Some(next) = forum.next.filter(|_| forum.loaded && !forum.loading) else { return };
        forum.loading = true;
        let seq = forum.seq;
        let response = self.store.td.request(logic::list_request(chat_id, "", next));
        self.topics_take_page(chat_id, seq, false, response, cx);
    }

    fn topics_take_page(
        &mut self,
        chat_id: i64,
        seq: u64,
        fresh: bool,
        response: impl std::future::Future<Output = Result<Value, crate::td::TdError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.topics.forums.get(&chat_id).is_none_or(|f| f.seq != seq) {
                    return;
                }
                let page = match result {
                    Ok(page) => page,
                    Err(error) => {
                        if let Some(forum) = this.topics.forums.get_mut(&chat_id) {
                            forum.loading = false;
                        }
                        this.show_notice(error.to_string(), cx);
                        return;
                    }
                };
                let topics: Vec<Topic> =
                    page["topics"].as_array().cloned().unwrap_or_default().iter().map(|v| this.topic_from(chat_id, v)).collect();
                let forum = this.topics.forums.entry(chat_id).or_default();
                if fresh {
                    forum.topics.clear();
                }
                for topic in topics {
                    logic::upsert(&mut forum.topics, topic);
                }
                forum.loaded = true;
                forum.loading = false;
                forum.next = Next::parse(&page);
                // The open topic's read position may have moved meanwhile.
                let ids: Vec<(i32, i64)> = forum.topics.iter().map(|t| (t.id, t.last_read_inbox)).collect();
                if let Some(thread) = this.store.open.as_mut().filter(|o| o.chat_id == chat_id).and_then(|o| o.thread.as_mut()) {
                    if let Some((_, read)) = ids.iter().find(|(id, _)| *id == thread.topic) {
                        thread.last_read = *read;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn topics_search_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.topics.search.read(cx).text().trim().to_string();
        let Some(chat_id) = self.store.open.as_ref().filter(|o| o.topic_list).map(|o| o.chat_id) else { return };
        self.topics.search_seq += 1;
        let seq = self.topics.search_seq;
        self.topics.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        if query.is_empty() {
            self.topics.results = None;
            cx.notify();
            return;
        }
        let response = self.store.td.request(logic::list_request(chat_id, &query, Next::default()));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.topics.search_seq != seq {
                    return;
                }
                let found: Vec<Value> = result.ok().and_then(|page| page["topics"].as_array().cloned()).unwrap_or_default();
                let mut ids = Vec::new();
                for v in &found {
                    let topic = this.topic_from(chat_id, v);
                    ids.push(topic.id);
                    this.put_topic(chat_id, topic);
                }
                this.topics.results = Some((chat_id, ids));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn topics_open_first(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.store.open.as_ref().filter(|o| o.topic_list).map(|o| o.chat_id) else { return };
        if let Some(topic) = self.topics_shown(chat_id).first().copied() {
            self.open_topic(chat_id, topic, window, cx);
        }
    }

    // -- one topic ----------------------------------------------------------

    /// Show a topic's messages in place of the forum's list.
    pub(super) fn open_topic(&mut self, chat_id: i64, topic: i32, window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.chats.contains_key(&chat_id) {
            return;
        }
        self.topics.menu = None;
        self.settings.open = false;
        let (last_read, draft) =
            self.topic(chat_id, topic).map(|t| (t.last_read_inbox, t.draft.clone())).unwrap_or_default();
        self.show_thread(chat_id, Thread::topic(topic, last_read), None, draft, window, cx);
        self.retract_notification(chat_id, topic, cx);
        // Nothing known of it yet (opened from a link or a banner): fetch it.
        if self.topic(chat_id, topic).is_none() {
            self.topics_refresh_soon(chat_id, topic, cx);
        }
    }

    /// Back from a topic to the forum's list, keeping what was typed as the
    /// topic's draft.
    pub(super) fn close_topic(&mut self, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.save_draft(cx);
        self.editing = None;
        self.reply_to = None;
        self.reply_quote = None;
        self.selection = None;
        self.store.close_chat();
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.select_chat(chat_id, window, cx);
    }

    /// Swipe back: out of a topic, to the list. False if no topic is open.
    pub(super) fn topics_back(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.shown_topic().is_none() {
            return false;
        }
        self.close_thread(window, cx);
        true
    }

    /// Show a message of a forum: inside its topic, which is asked for first
    /// unless it is the topic on screen. False for chats without topics.
    pub(super) fn topics_jump(&mut self, chat_id: i64, message_id: i64, cx: &mut Context<Self>) -> bool {
        if !self.is_forum(chat_id) {
            return false;
        }
        let in_topic = self.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.as_ref().is_some_and(|t| t.topic != 0));
        if in_topic && self.store.open.as_ref().is_some_and(|o| o.index_of(message_id).is_some()) {
            self.jump_in_open(message_id, cx);
            return true;
        }
        self.topics.jump_seq += 1;
        let seq = self.topics.jump_seq;
        let response = self.store.td.request(json!({"@type": "getMessage", "chat_id": chat_id, "message_id": message_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.topics.jump_seq != seq {
                    return;
                }
                let Ok(message) = result else {
                    this.show_notice("That message is no longer available.", cx);
                    return;
                };
                let topic = logic::topic_of(&message).unwrap_or(GENERAL);
                this.in_window(cx, move |this, window, cx| {
                    let here = this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.as_ref().is_some_and(|t| t.topic == topic));
                    if !here {
                        this.open_topic(chat_id, topic, window, cx);
                    }
                    if this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id) {
                        this.jump_in_open(message_id, cx);
                    }
                });
            })
            .ok();
        })
        .detach();
        true
    }

    /// Keep what is typed in a topic as that topic's draft.
    pub(super) fn topics_save_draft(&mut self, cx: &mut Context<Self>) {
        let Some((chat_id, topic)) = self.store.open.as_ref().and_then(|o| Some((o.chat_id, o.thread.as_ref()?.topic))) else { return };
        let input = self.composer.read(cx);
        let text = super::emoji_text(input.text(), input.custom_emoji());
        let draft = crate::store::RichText::parse(&text);
        if let Some(known) = self.topic_mut(chat_id, topic) {
            if known.draft.text == draft.text && known.draft.custom_emoji == draft.custom_emoji {
                return;
            }
            known.draft = draft;
        }
        self.request_logged(logic::draft_request(chat_id, topic, text, util::now()), cx);
    }

    /// "Typing…" shows in the topic being written in.
    pub(super) fn topics_decorate_action(&self, request: &mut Value) {
        if let Some(topic) = self.shown_topic() {
            request["topic_id"] = super::convo::logic::thread_topic(0, topic);
        }
    }

    /// Whether the open topic is closed to us.
    pub(super) fn topic_closed_to_me(&self, chat_id: i64) -> bool {
        let Some(topic) = self.shown_topic() else { return false };
        if self.store.open.as_ref().is_none_or(|o| o.chat_id != chat_id) {
            return false;
        }
        self.topic(chat_id, topic).is_some_and(|t| !logic::may_write(self.topic_rights(chat_id), t))
    }

    // -- names for other screens --------------------------------------------

    pub(super) fn topic_name(&self, chat_id: i64, topic: i32) -> SharedString {
        match self.topic(chat_id, topic) {
            Some(t) => t.name.clone(),
            None if topic == GENERAL => "General".into(),
            None => "Topic".into(),
        }
    }

    /// "Maya is typing…" for a topic's header, if anyone is.
    pub(super) fn topic_typing_text(&self, chat_id: i64, topic: i32) -> Option<SharedString> {
        let now = Instant::now();
        let active: Vec<(SharedString, &str)> = self
            .topics
            .typing
            .get(&(chat_id, topic))?
            .iter()
            .filter(|(_, _, at)| now.duration_since(*at) < logic::TYPING_SHOWN)
            .map(|(sender, action, _)| {
                let name = match sender {
                    Sender::User(id) => self.store.users.get(id).map(|u| u.first_name.clone()).unwrap_or_default(),
                    Sender::Chat(id) => self.store.chats.get(id).map(|c| c.title.clone()).unwrap_or_default(),
                };
                (name, *action)
            })
            .collect();
        logic::typing_line(&active).map(SharedString::from)
    }

    /// Under a topic's name in the header: its forum, and whether it is closed.
    pub(super) fn topic_subtitle(&self, chat: &Chat, topic: i32) -> SharedString {
        match self.topic(chat.id, topic) {
            Some(t) if t.closed => format!("Closed · {}", chat.title).into(),
            _ => chat.title.clone(),
        }
    }

    /// The topic a forum's newest message is in, for the chat list.
    pub(super) fn topic_of_last_message(&self, chat: &Chat) -> Option<SharedString> {
        let last = chat.last.as_ref()?;
        if !self.is_forum(chat.id) {
            return None;
        }
        let topic = if last.topic == 0 { GENERAL } else { last.topic };
        self.topic(chat.id, topic).map(|t| t.name.clone())
    }

    // -- managing -----------------------------------------------------------

    pub(super) fn topics_overlay_open(&self) -> bool {
        self.topics.menu.is_some() || self.topics.editor.is_some() || self.topics.confirm.is_some()
    }

    /// Escape: close the topic menu or dialog, then the search. True if
    /// something closed.
    pub(super) fn topics_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let showing_list = self.store.open.as_ref().is_some_and(|o| o.topic_list);
        let searching = !self.topics.search.read(cx).is_empty();
        match logic::escape(self.topics_overlay_open(), showing_list, searching) {
            Some(logic::Escape::CloseOverlay) => {
                self.topics.menu = None;
                self.topics.confirm = None;
                if self.topics.editor.take().is_some() {
                    self.topics_focus(window, cx);
                }
            }
            Some(logic::Escape::ClearSearch) => {
                self.topics.search.update(cx, |input, cx| input.clear(cx));
                self.topics.results = None;
                self.topics.search_seq += 1;
            }
            None => return false,
        }
        cx.notify();
        true
    }

    pub(super) fn topics_open_menu(&mut self, chat_id: i64, topic: i32, position: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = None;
        self.topics.menu = Some(TopicMenu { chat_id, topic, position });
        cx.notify();
    }

    fn topics_close_menu(&mut self, cx: &mut Context<Self>) {
        self.topics.menu = None;
        cx.notify();
    }

    /// Send a management request; on success fetch the topic again (and the
    /// list, when the order of topics changes).
    fn topics_act(&mut self, chat_id: i64, topic: i32, request: Value, reload: bool, cx: &mut Context<Self>) {
        self.topics.menu = None;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    this.topics_refresh_soon(chat_id, topic, cx);
                    if reload && this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.topic_list) {
                        this.topics_load(cx);
                    }
                }
                Err(error) => this.show_notice(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn topics_toggle_mute(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        let (Some(chat), Some(known)) = (self.store.chats.get(&chat_id), self.topic(chat_id, topic)) else { return };
        let mute = !self.topic_muted(chat, known);
        self.topics_act(chat_id, topic, logic::mute_request(chat_id, topic, mute), false, cx);
    }

    fn topics_toggle_closed(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        let Some(closed) = self.topic(chat_id, topic).map(|t| t.closed) else { return };
        self.topics_act(chat_id, topic, logic::close_request(chat_id, topic, !closed), false, cx);
    }

    fn topics_toggle_pinned(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        let Some(pinned) = self.topic(chat_id, topic).map(|t| t.pinned) else { return };
        self.topics_act(chat_id, topic, logic::pin_request(chat_id, topic, !pinned), true, cx);
    }

    fn topics_move_pinned(&mut self, chat_id: i64, topic: i32, up: bool, cx: &mut Context<Self>) {
        let Some(order) = self.topics.forums.get(&chat_id).and_then(|f| logic::reorder_pinned(&f.topics, topic, up)) else { return };
        self.topics_act(chat_id, topic, logic::set_pinned_request(chat_id, &order), true, cx);
    }

    fn topics_toggle_general_hidden(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let Some(hidden) = self.topic(chat_id, GENERAL).map(|t| t.hidden) else { return };
        self.topics_act(chat_id, GENERAL, logic::hide_general_request(chat_id, !hidden), false, cx);
    }

    fn topics_copy_link(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        self.topics.menu = None;
        let response = self.store.td.request(logic::link_request(chat_id, topic));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(link) => {
                    let link = link["link"].as_str().unwrap_or("").to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(link));
                    this.show_notice("Link copied", cx);
                }
                Err(error) => this.show_notice(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn topics_ask_delete(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        self.topics.menu = None;
        let name = self.topic_name(chat_id, topic);
        self.topics.confirm = Some(Confirm::Delete { chat_id, topic, name });
        cx.notify();
    }

    fn topics_confirm_delete(&mut self, cx: &mut Context<Self>) {
        let Some(Confirm::Delete { chat_id, topic, .. }) = self.topics.confirm.take() else { return };
        let response = self.store.td.request(logic::delete_request(chat_id, topic));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => {
                        if let Some(forum) = this.topics.forums.get_mut(&chat_id) {
                            forum.topics.retain(|t| t.id != topic);
                        }
                        if let Some((_, ids)) = this.topics.results.as_mut() {
                            ids.retain(|id| *id != topic);
                        }
                        // Deleted from under us: back to the list.
                        let inside = this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.as_ref().is_some_and(|t| t.topic == topic));
                        if inside {
                            this.composer.update(cx, |input, cx| input.clear(cx));
                            this.in_window(cx, move |this, window, cx| {
                                this.store.close_chat();
                                this.select_chat(chat_id, window, cx);
                            });
                        }
                    }
                    Err(error) => this.show_notice(logic::delete_error(&error.message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// New Topic (`topic` is `None`) or rename one.
    pub(super) fn topics_open_editor(&mut self, chat_id: i64, topic: Option<i32>, window: &mut Window, cx: &mut Context<Self>) {
        self.topics.menu = None;
        let (name, color) = match topic.and_then(|id| self.topic(chat_id, id)) {
            Some(t) => (t.name.clone(), t.color),
            None => (SharedString::default(), logic::COLORS[(util::now() as usize) % logic::COLORS.len()]),
        };
        self.topics.editor = Some(Editor { chat_id, topic, color, busy: false, error: None });
        let input = self.topics.name.clone();
        input.update(cx, |input, cx| input.set_text(name, cx));
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }

    fn topics_pick_color(&mut self, color: i32, cx: &mut Context<Self>) {
        if let Some(editor) = self.topics.editor.as_mut().filter(|e| e.topic.is_none()) {
            editor.color = color;
            cx.notify();
        }
    }

    fn topics_close_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.topics.editor = None;
        self.topics_focus(window, cx);
        cx.notify();
    }

    fn topics_save_editor(&mut self, cx: &mut Context<Self>) {
        let name = self.topics.name.read(cx).text().to_string();
        let Some(editor) = self.topics.editor.as_mut().filter(|e| !e.busy) else { return };
        let name = match logic::clean_name(&name) {
            Ok(name) => name,
            Err(why) => {
                editor.error = Some(why.into());
                cx.notify();
                return;
            }
        };
        editor.busy = true;
        editor.error = None;
        let (chat_id, topic) = (editor.chat_id, editor.topic);
        let request = match topic {
            Some(id) => logic::rename_request(chat_id, id, &name),
            None => logic::create_request(chat_id, &name, editor.color),
        };
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(answer) => {
                        this.topics.editor = None;
                        match topic {
                            Some(id) => this.topics_refresh_soon(chat_id, id, cx),
                            // A new topic opens right away, ready to write in.
                            None => {
                                let id = int(&answer["forum_topic_id"]) as i32;
                                let mut created = Topic::default();
                                logic::apply_info(&mut created, &answer);
                                this.put_topic(chat_id, created);
                                this.topics_refresh_soon(chat_id, id, cx);
                                // Only if the user is still in that forum.
                                this.in_window(cx, move |this, window, cx| {
                                    if this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id) {
                                        this.open_topic(chat_id, id, window, cx);
                                    }
                                });
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(editor) = this.topics.editor.as_mut() {
                            editor.busy = false;
                            editor.error = Some(error.to_string().into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // -- topics on and off (group management) --------------------------------

    /// For the management screen: (chat, topics on) when we may switch topics
    /// for this chat, which takes owning a supergroup.
    pub(super) fn topics_forum_switch(&self, chat_id: i64) -> Option<(i64, bool)> {
        let chat = self.store.chats.get(&chat_id)?;
        let ChatKind::Supergroup { id } = chat.kind else { return None };
        let group = self.topics.groups.get(&id)?;
        (group.role == Role::Owner).then_some((chat_id, group.forum))
    }

    pub(super) fn topics_ask_forum(&mut self, chat_id: i64, on: bool, cx: &mut Context<Self>) {
        self.topics.confirm = Some(Confirm::Forum { chat_id, on, busy: false });
        cx.notify();
    }

    fn topics_confirm_forum(&mut self, cx: &mut Context<Self>) {
        let Some(Confirm::Forum { chat_id, on, busy: false }) = self.topics.confirm.as_ref() else { return };
        let (chat_id, on) = (*chat_id, *on);
        let Some(id) = self.supergroup_of(chat_id) else { return };
        self.topics.confirm = Some(Confirm::Forum { chat_id, on, busy: true });
        let group = self.topics.groups.get(&id).copied().unwrap_or_default();
        let response = self.store.td.request(logic::forum_request(id, on, group.tabs, group.sidebar));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.topics.confirm = None;
                match result {
                    Ok(_) => this.show_notice(if on { "Topics are on." } else { "Topics are off." }, cx),
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use crate::store::Store;
    use serde_json::json;

    #[test]
    fn topic_last_preview_uses_message_snippet_without_thumbnail() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let photo = store.parse_message(&json!({
            "id": 1, "chat_id": 1, "content": {"@type": "messagePhoto", "caption": {"text": "see secret ✨", "entities": [
                {"offset": 4, "length": 6, "type": {"@type": "textEntityTypeSpoiler"}},
            ]}},
        }));
        assert_eq!(crate::store::message_snippet(&photo, false).as_ref(), "Photo, see ······ ✨");
        let code = store.parse_message(&json!({
            "id": 2, "chat_id": 777000,
            "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
            "content": {"@type": "messageText", "text": {"text": "Login code: 12345.", "entities": []}},
        }));
        assert_eq!(crate::store::message_snippet(&code, false).as_ref(), "Login code: ·····.");
        assert_eq!(code.copy_text().as_ref(), "Login code: 12345.");
    }
}
