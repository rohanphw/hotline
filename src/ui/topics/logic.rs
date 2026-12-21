//! Rules of forum topics that need no UI: reading TDLib's topic objects,
//! the order of the list, who may do what, and the requests that do it.

use gpui::SharedString;
use serde_json::{Value, json};

/// The icon colours Telegram offers for a new topic, in its order.
pub const COLORS: [i32; 6] = [0x6FB9F0, 0xFFD67E, 0xCB86DB, 0x8EEE98, 0xFF93B2, 0xFB6F5F];

/// The topic every forum has, which can be hidden but not deleted.
pub const GENERAL: i32 = 1;

/// Topics asked for at a time.
pub const PAGE: i32 = 40;

/// Longest topic name Telegram accepts.
pub const NAME_MAX: usize = 128;

pub fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// The newest message of a topic, ready for its row.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Last {
    pub id: i64,
    pub date: i64,
    pub outgoing: bool,
    /// "You", a first name, or empty for posts without a person behind them.
    pub sender: SharedString,
    pub preview: SharedString,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Topic {
    pub id: i32,
    pub name: SharedString,
    pub color: i32,
    pub emoji: i64,
    pub general: bool,
    pub closed: bool,
    pub hidden: bool,
    /// We created it.
    pub mine: bool,
    pub pinned: bool,
    pub order: i64,
    pub unread: i32,
    pub mentions: i32,
    pub reactions: i32,
    pub last_read_inbox: i64,
    pub last_read_outbox: i64,
    /// `None` when the topic follows the group's own setting.
    pub muted: Option<bool>,
    pub draft: SharedString,
    pub last: Option<Last>,
}

impl Topic {
    /// The letter shown on the topic's icon.
    pub fn initial(&self) -> SharedString {
        if self.general {
            return "#".into();
        }
        self.name.chars().find(|c| !c.is_whitespace()).map(|c| c.to_uppercase().collect::<String>()).unwrap_or_default().into()
    }
}

/// Apply a `forumTopicInfo` to a topic (new or known).
pub fn apply_info(topic: &mut Topic, info: &Value) {
    topic.id = int(&info["forum_topic_id"]) as i32;
    topic.name = text(&info["name"]).to_string().into();
    topic.color = int(&info["icon"]["color"]) as i32;
    topic.emoji = int(&info["icon"]["custom_emoji_id"]);
    topic.general = flag(&info["is_general"]) || topic.id == GENERAL;
    topic.closed = flag(&info["is_closed"]);
    topic.hidden = flag(&info["is_hidden"]);
    topic.mine = flag(&info["is_outgoing"]);
    if topic.general && topic.name.is_empty() {
        topic.name = "General".into();
    }
}

/// The notification setting that matters here: muted, unmuted, or as the group.
pub(super) fn parse_muted(settings: &Value) -> Option<bool> {
    if !settings.is_object() || flag(&settings["use_default_mute_for"]) {
        None
    } else {
        Some(int(&settings["mute_for"]) > 0)
    }
}

fn parse_draft(draft: &Value) -> SharedString {
    if !draft.is_object() {
        return SharedString::default();
    }
    let content = if draft["content"].is_object() { &draft["content"] } else { &draft["input_message_text"] };
    text(&content["text"]["text"]).to_string().into()
}

/// Read a `forumTopic` (all but its last message, which needs the store).
pub fn parse_topic(v: &Value) -> Topic {
    let mut topic = Topic::default();
    apply_info(&mut topic, &v["info"]);
    topic.pinned = flag(&v["is_pinned"]);
    topic.order = int(&v["order"]);
    topic.unread = int(&v["unread_count"]) as i32;
    topic.mentions = int(&v["unread_mention_count"]) as i32;
    topic.reactions = int(&v["unread_reaction_count"]) as i32;
    topic.last_read_inbox = int(&v["last_read_inbox_message_id"]);
    topic.last_read_outbox = int(&v["last_read_outbox_message_id"]);
    topic.muted = parse_muted(&v["notification_settings"]);
    topic.draft = parse_draft(&v["draft_message"]);
    topic
}

/// Apply an `updateForumTopic`. True if reading moved on, so the unread
/// count (which the update doesn't carry) is worth asking for again.
pub fn apply_update(topic: &mut Topic, update: &Value) -> bool {
    let read = int(&update["last_read_inbox_message_id"]);
    let moved = read != topic.last_read_inbox;
    topic.pinned = flag(&update["is_pinned"]);
    topic.last_read_inbox = read;
    topic.last_read_outbox = int(&update["last_read_outbox_message_id"]);
    topic.mentions = int(&update["unread_mention_count"]) as i32;
    topic.reactions = int(&update["unread_reaction_count"]) as i32;
    topic.muted = parse_muted(&update["notification_settings"]);
    topic.draft = parse_draft(&update["draft_message"]);
    // Everything up to the newest message read: nothing is left unread.
    if topic.last.as_ref().is_some_and(|last| last.id <= read) {
        topic.unread = 0;
    }
    moved
}

/// The forum topic a message (as TDLib describes it) was posted in. In a
/// forum, messages without one belong to General.
pub fn topic_of(message: &Value) -> Option<i32> {
    let topic = &message["topic_id"];
    match text(&topic["@type"]) {
        "messageTopicForum" => Some(int(&topic["forum_topic_id"]) as i32),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Typing in a topic
// ---------------------------------------------------------------------------

/// How long a "typing…" in a topic header lasts. A little under the chat
/// list's own six seconds, so it is gone by the time that one's expiry
/// redraws the window.
pub const TYPING_SHOWN: std::time::Duration = std::time::Duration::from_millis(5_800);

/// The words for a `ChatAction`, or `None` for a cancel or one not shown.
pub fn action_label(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "chatActionTyping" => "typing",
        "chatActionRecordingVoiceNote" => "recording a voice message",
        "chatActionRecordingVideo" | "chatActionRecordingVideoNote" => "recording a video",
        "chatActionUploadingPhoto" => "sending a photo",
        "chatActionUploadingVideo" | "chatActionUploadingVideoNote" => "sending a video",
        "chatActionUploadingDocument" => "sending a file",
        "chatActionUploadingVoiceNote" => "sending a voice message",
        "chatActionChoosingSticker" => "choosing a sticker",
        _ => return None,
    })
}

/// The header line for who is doing what in a topic: (name, action) each.
pub fn typing_line(active: &[(SharedString, &str)]) -> Option<String> {
    match active {
        [] => None,
        [(name, action)] => Some(format!("{name} is {action}…")),
        many => Some(format!("{} people are typing…", many.len())),
    }
}

/// The topic a `ChatAction` update is about; in a forum, none means General.
pub fn action_topic(update: &Value, forum: bool) -> Option<i32> {
    topic_of(&json!({"topic_id": update["topic_id"]})).or(forum.then_some(GENERAL))
}

// ---------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------

/// Pinned topics first, then by Telegram's order (most recent activity).
pub fn sort(topics: &mut [Topic]) {
    topics.sort_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then(b.order.cmp(&a.order))
            .then(b.last.as_ref().map(|l| l.id).cmp(&a.last.as_ref().map(|l| l.id)))
            .then(b.id.cmp(&a.id))
    });
}

/// Put a topic into the list, replacing what was known about it. The last
/// message, if the new copy lacks one, is kept.
pub fn upsert(topics: &mut Vec<Topic>, mut topic: Topic) {
    match topics.iter_mut().find(|t| t.id == topic.id) {
        Some(known) => {
            if topic.last.is_none() {
                topic.last = known.last.take();
            }
            *known = topic;
        }
        None => topics.push(topic),
    }
    sort(topics);
}

/// The topics a list shows: a hidden General topic only to those who can
/// show it again.
pub fn shown(topics: &[Topic], can_manage: bool) -> Vec<i32> {
    topics.iter().filter(|t| !(t.general && t.hidden) || can_manage).map(|t| t.id).collect()
}

/// Topics offered when sending something into a forum from elsewhere
/// (forwarding, sharing a story): General first, then the rest in list
/// order, only those we may write in, matching `query` (lower case) by name.
/// General is offered even before the list has arrived.
pub fn picker_order(topics: &[Topic], rights: Rights, query: &str) -> Vec<i32> {
    let matches = |name: &str| query.is_empty() || name.to_lowercase().contains(query);
    let mut out = Vec::new();
    let general = topics.iter().find(|t| t.general || t.id == GENERAL);
    if general.is_none_or(|g| may_write(rights, g)) && matches(general.map(|g| g.name.as_ref()).unwrap_or("General")) {
        out.push(GENERAL);
    }
    out.extend(topics.iter().filter(|t| !t.general && t.id != GENERAL && may_write(rights, t) && matches(&t.name)).map(|t| t.id));
    out
}

/// Where the next page of topics starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Next {
    pub date: i64,
    pub message_id: i64,
    pub topic_id: i64,
}

impl Next {
    /// From a `forumTopics` page; `None` once there is nothing more.
    pub fn parse(page: &Value) -> Option<Next> {
        let next = Next {
            date: int(&page["next_offset_date"]),
            message_id: int(&page["next_offset_message_id"]),
            topic_id: int(&page["next_offset_forum_topic_id"]),
        };
        let empty = page["topics"].as_array().is_none_or(Vec::is_empty);
        (!empty && next != Next::default()).then_some(next)
    }
}

/// Forums whose topics are kept in memory at most.
pub const FORUMS_KEPT: usize = 64;

/// Whether a forum's topics are refreshed as things change: only one whose
/// list was loaded, or that is open.
pub fn followed(list_loaded: bool, open: bool) -> bool {
    list_loaded || open
}

/// Which forum to forget to make room: one known only for a preview name
/// before one whose list was loaded, never the open one.
pub fn evict(forums: impl IntoIterator<Item = (i64, bool)>, open: Option<i64>) -> Option<i64> {
    forums.into_iter().filter(|(id, _)| Some(*id) != open).min_by_key(|(id, loaded)| (*loaded, *id)).map(|(id, _)| id)
}

// ---------------------------------------------------------------------------
// Rights
// ---------------------------------------------------------------------------

/// Our standing in a supergroup, as far as topics care.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Role {
    Owner,
    Admin { manage: bool, delete: bool },
    Member,
    /// A member with restrictions; whether they still allow new topics.
    Restricted { create: bool },
    #[default]
    Outside,
}

pub fn parse_role(status: &Value) -> Role {
    match text(&status["@type"]) {
        "chatMemberStatusCreator" if flag(&status["is_member"]) || status["is_member"].is_null() => Role::Owner,
        "chatMemberStatusAdministrator" => Role::Admin {
            manage: flag(&status["rights"]["can_manage_topics"]),
            delete: flag(&status["rights"]["can_delete_messages"]),
        },
        "chatMemberStatusMember" => Role::Member,
        "chatMemberStatusRestricted" if flag(&status["is_member"]) => {
            Role::Restricted { create: flag(&status["permissions"]["can_create_topics"]) }
        }
        _ => Role::Outside,
    }
}

/// What we may do with topics in one forum.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rights {
    pub create: bool,
    pub manage: bool,
    pub delete: bool,
}

/// `members_create` is the group's permission for members to start topics.
pub fn rights(role: Role, members_create: bool) -> Rights {
    match role {
        Role::Owner => Rights { create: true, manage: true, delete: true },
        Role::Admin { manage, delete } => Rights { create: manage || members_create, manage, delete },
        Role::Member => Rights { create: members_create, ..Rights::default() },
        Role::Restricted { create } => Rights { create: create && members_create, ..Rights::default() },
        Role::Outside => Rights::default(),
    }
}

/// What the menu of one topic offers (muting and copying a link are always there).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Actions {
    pub edit: bool,
    pub close: bool,
    pub pin: bool,
    pub hide: bool,
    pub delete: bool,
}

pub fn actions(rights: Rights, topic: &Topic) -> Actions {
    let own = topic.mine && !topic.general;
    Actions {
        edit: rights.manage || own,
        close: !topic.general && (rights.manage || own),
        pin: rights.manage,
        hide: topic.general && rights.manage,
        delete: !topic.general && (rights.delete || (own && small_enough_to_delete(topic))),
    }
}

/// Most messages a topic may hold for its creator to delete it without
/// admin rights (none of them from others).
pub const CREATOR_DELETE_MAX: i64 = 11;

/// Telegram shifts server message ids by this; a topic's id is the server id
/// of the message that started it.
const MESSAGE_ID_STEP: i64 = 1 << 20;

/// Whether a topic is small enough, by what is known of it, for its creator
/// to delete it without admin rights. Telegram allows that only while the
/// topic holds a few messages and none from others. Only the newest message
/// is known, so it must be ours, and the whole chat may have had no more
/// than the allowed number of messages since the topic began (an upper
/// bound on the topic's own count). Without a known last message: no.
pub fn small_enough_to_delete(topic: &Topic) -> bool {
    let Some(last) = topic.last.as_ref() else { return false };
    let since = last.id / MESSAGE_ID_STEP - topic.id as i64;
    let only_the_start = since == 0;
    (only_the_start || last.outgoing) && (0..CREATOR_DELETE_MAX).contains(&since)
}

/// Why deleting a topic failed, in words.
pub fn delete_error(message: &str) -> String {
    if message.contains("FORBIDDEN") || message.contains("ADMIN_REQUIRED") || message.contains("RIGHT") {
        "Only admins can delete a topic that has many messages or messages from others.".into()
    } else {
        crate::td::humanize_error(message)
    }
}

/// Whether a closed topic still takes our messages.
pub fn may_write(rights: Rights, topic: &Topic) -> bool {
    !topic.closed || rights.manage || topic.mine
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

pub fn list_request(chat_id: i64, query: &str, next: Next) -> Value {
    json!({
        "@type": "getForumTopics", "chat_id": chat_id, "query": query, "icon_custom_emoji_id": 0,
        "exclude_open": false, "exclude_closed": false,
        "offset_date": next.date, "offset_message_id": next.message_id, "offset_forum_topic_id": next.topic_id,
        "limit": PAGE,
    })
}

pub fn get_request(chat_id: i64, topic: i32) -> Value {
    json!({"@type": "getForumTopic", "chat_id": chat_id, "forum_topic_id": topic})
}

pub fn create_request(chat_id: i64, name: &str, color: i32) -> Value {
    json!({
        "@type": "createForumTopic", "chat_id": chat_id, "name": name, "is_name_implicit": false,
        "icon": {"@type": "forumTopicIcon", "color": color, "custom_emoji_id": 0},
    })
}

/// Rename a topic; its icon stays as it is.
pub fn rename_request(chat_id: i64, topic: i32, name: &str) -> Value {
    json!({
        "@type": "editForumTopic", "chat_id": chat_id, "forum_topic_id": topic, "name": name,
        "edit_icon_custom_emoji": false, "icon_custom_emoji_id": 0,
    })
}

pub fn close_request(chat_id: i64, topic: i32, closed: bool) -> Value {
    json!({"@type": "toggleForumTopicIsClosed", "chat_id": chat_id, "forum_topic_id": topic, "is_closed": closed})
}

pub fn pin_request(chat_id: i64, topic: i32, pinned: bool) -> Value {
    json!({"@type": "toggleForumTopicIsPinned", "chat_id": chat_id, "forum_topic_id": topic, "is_pinned": pinned})
}

/// The pinned topics in a new order: `topic` moved one place up (`up`) or down.
pub fn reorder_pinned(topics: &[Topic], topic: i32, up: bool) -> Option<Vec<i32>> {
    let mut pinned: Vec<i32> = topics.iter().filter(|t| t.pinned).map(|t| t.id).collect();
    let ix = pinned.iter().position(|id| *id == topic)?;
    let other = if up { ix.checked_sub(1)? } else { Some(ix + 1).filter(|j| *j < pinned.len())? };
    pinned.swap(ix, other);
    Some(pinned)
}

pub fn set_pinned_request(chat_id: i64, ids: &[i32]) -> Value {
    json!({"@type": "setPinnedForumTopics", "chat_id": chat_id, "forum_topic_ids": ids})
}

pub fn hide_general_request(chat_id: i64, hidden: bool) -> Value {
    json!({"@type": "toggleGeneralForumTopicIsHidden", "chat_id": chat_id, "is_hidden": hidden})
}

pub fn delete_request(chat_id: i64, topic: i32) -> Value {
    json!({"@type": "deleteForumTopic", "chat_id": chat_id, "forum_topic_id": topic})
}

pub fn mute_request(chat_id: i64, topic: i32, mute: bool) -> Value {
    json!({
        "@type": "setForumTopicNotificationSettings", "chat_id": chat_id, "forum_topic_id": topic,
        "notification_settings": {
            "@type": "chatNotificationSettings",
            "use_default_mute_for": false,
            "mute_for": if mute { 366 * 86_400 } else { 0 },
            "use_default_sound": true,
            "use_default_show_preview": true,
            "use_default_mute_stories": true,
            "use_default_story_sound": true,
            "use_default_show_story_poster": true,
            "use_default_disable_pinned_message_notifications": true,
            "use_default_disable_mention_notifications": true,
        },
    })
}

pub fn link_request(chat_id: i64, topic: i32) -> Value {
    json!({"@type": "getForumTopicLink", "chat_id": chat_id, "forum_topic_id": topic})
}

pub fn draft_request(chat_id: i64, topic: i32, text: &str, now: i64) -> Value {
    let draft = if text.is_empty() {
        Value::Null
    } else {
        json!({
            "@type": "draftMessage", "date": now,
            "content": {"@type": "draftMessageContentText", "text": {"@type": "formattedText", "text": text}},
        })
    };
    json!({
        "@type": "setChatDraftMessage", "chat_id": chat_id,
        "topic_id": {"@type": "messageTopicForum", "forum_topic_id": topic}, "draft_message": draft,
    })
}

/// Turn topics on or off for a supergroup, leaving how they are laid out alone.
pub fn forum_request(supergroup_id: i64, on: bool, tabs: bool, sidebar: bool) -> Value {
    json!({
        "@type": "toggleSupergroupIsForum", "supergroup_id": supergroup_id, "is_forum": on,
        "has_forum_tabs": tabs, "has_forum_sidebar": sidebar,
    })
}

/// A name ready to send, or why it isn't.
pub fn clean_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim();
    if name.is_empty() {
        Err("Give the topic a name.")
    } else if name.chars().count() > NAME_MAX {
        Err("That name is too long.")
    } else {
        Ok(name.to_string())
    }
}

// ---------------------------------------------------------------------------
// Escape
// ---------------------------------------------------------------------------

/// What Escape does first around the topics, if anything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Escape {
    /// Close the menu or dialog in front.
    CloseOverlay,
    /// Clear the search above the topic list.
    ClearSearch,
}

/// Escape steps back one level: a dialog or menu, then the search. Leaving a
/// topic for the list and closing the forum are the conversation's next steps.
pub fn escape(overlay: bool, showing_list: bool, searching: bool) -> Option<Escape> {
    if overlay {
        Some(Escape::CloseOverlay)
    } else if showing_list && searching {
        Some(Escape::ClearSearch)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(id: i32, pinned: bool, order: i64) -> Topic {
        Topic { id, pinned, order, name: format!("T{id}").into(), ..Topic::default() }
    }

    #[test]
    fn parses_a_forum_topic() {
        let v = json!({
            "@type": "forumTopic",
            "info": {"@type": "forumTopicInfo", "chat_id": -5, "forum_topic_id": 7, "name": "Design",
                     "icon": {"@type": "forumTopicIcon", "color": 0x6FB9F0, "custom_emoji_id": "55"},
                     "is_general": false, "is_outgoing": true, "is_closed": true, "is_hidden": false},
            "is_pinned": true, "order": "9007199254740991", "unread_count": 3, "unread_mention_count": 1,
            "unread_reaction_count": 2, "last_read_inbox_message_id": 40, "last_read_outbox_message_id": 41,
            "notification_settings": {"use_default_mute_for": false, "mute_for": 100},
            "draft_message": {"content": {"@type": "draftMessageContentText", "text": {"text": "half"}}},
        });
        let t = parse_topic(&v);
        assert_eq!((t.id, t.name.as_ref(), t.color, t.emoji), (7, "Design", 0x6FB9F0, 55));
        assert!(t.mine && t.closed && t.pinned && !t.general && !t.hidden);
        assert_eq!((t.order, t.unread, t.mentions, t.reactions), (9007199254740991, 3, 1, 2));
        assert_eq!((t.last_read_inbox, t.last_read_outbox, t.muted), (40, 41, Some(true)));
        assert_eq!(t.draft.as_ref(), "half");
        assert_eq!(t.initial().as_ref(), "D");

        let general = parse_topic(&json!({"info": {"forum_topic_id": 1, "name": "", "is_general": true},
            "notification_settings": {"use_default_mute_for": true, "mute_for": 0}}));
        assert!(general.general);
        assert_eq!((general.name.as_ref(), general.initial().as_ref(), general.muted), ("General", "#", None));
    }

    #[test]
    fn updates_move_reading_and_clear_unread() {
        let mut t = topic(7, false, 1);
        t.unread = 4;
        t.last = Some(Last { id: 50, ..Last::default() });
        let update = json!({"@type": "updateForumTopic", "chat_id": -5, "forum_topic_id": 7, "is_pinned": true,
            "last_read_inbox_message_id": 50, "last_read_outbox_message_id": 0, "unread_mention_count": 0,
            "unread_reaction_count": 0, "notification_settings": {"use_default_mute_for": false, "mute_for": 0}});
        assert!(apply_update(&mut t, &update));
        assert!(t.pinned);
        assert_eq!((t.unread, t.muted), (0, Some(false)));
        // The same position again is no news.
        assert!(!apply_update(&mut t, &update));
    }

    #[test]
    fn topic_of_a_message() {
        assert_eq!(topic_of(&json!({"topic_id": {"@type": "messageTopicForum", "forum_topic_id": 9}})), Some(9));
        assert_eq!(topic_of(&json!({"topic_id": {"@type": "messageTopicThread", "message_thread_id": 9}})), None);
        assert_eq!(topic_of(&json!({})), None);
    }

    #[test]
    fn pinned_first_then_by_order() {
        let mut list = vec![topic(1, false, 5), topic(2, true, 1), topic(3, false, 9), topic(4, true, 3)];
        sort(&mut list);
        let ids: Vec<i32> = list.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![4, 2, 3, 1]);
        // A fresh copy replaces the old one but keeps its last message.
        list[0].last = Some(Last { id: 77, ..Last::default() });
        upsert(&mut list, topic(4, false, 0));
        let four = list.iter().find(|t| t.id == 4).unwrap();
        assert_eq!((four.pinned, four.last.as_ref().map(|l| l.id)), (false, Some(77)));
        assert_eq!(list.last().unwrap().id, 4);
        upsert(&mut list, topic(5, false, 100));
        assert_eq!(list.len(), 5);
        assert_eq!(list[1].id, 5);
    }

    #[test]
    fn hidden_general_is_shown_only_to_managers() {
        let mut general = topic(GENERAL, false, 1);
        general.general = true;
        general.hidden = true;
        let list = vec![general, topic(2, false, 0)];
        assert_eq!(shown(&list, false), vec![2]);
        assert_eq!(shown(&list, true), vec![1, 2]);
    }

    #[test]
    fn picker_offers_general_first_and_only_open_topics() {
        let mut general = topic(GENERAL, false, 1);
        general.general = true;
        general.name = "General".into();
        let mut closed = topic(4, false, 9);
        closed.closed = true;
        let list = vec![topic(3, true, 2), closed, general, topic(2, false, 5)];
        let member = rights(Role::Member, true);
        assert_eq!(picker_order(&list, member, ""), vec![GENERAL, 3, 2]);
        // Managers may write in closed topics too.
        assert_eq!(picker_order(&list, rights(Role::Owner, false), ""), vec![GENERAL, 3, 4, 2]);
        assert_eq!(picker_order(&list, member, "t2"), vec![2]);
        assert_eq!(picker_order(&list, member, "gen"), vec![GENERAL]);
        // Nothing loaded yet: General is there anyway.
        assert_eq!(picker_order(&[], member, ""), vec![GENERAL]);
    }

    #[test]
    fn picker_matches_later_pages_without_resetting_the_filter() {
        let member = rights(Role::Member, true);
        let mut list: Vec<_> = (2..42).map(|id| topic(id, false, 1)).collect();
        assert!(picker_order(&list, member, "t42").is_empty());
        upsert(&mut list, topic(42, false, 1));
        assert_eq!(picker_order(&list, member, "t42"), vec![42]);
    }

    #[test]
    fn topic_notifications_can_override_mute_in_either_direction() {
        assert_eq!(parse_muted(&json!({"use_default_mute_for": true, "mute_for": 0})), None);
        assert_eq!(parse_muted(&json!({"use_default_mute_for": false, "mute_for": 0})), Some(false));
        assert_eq!(parse_muted(&json!({"use_default_mute_for": false, "mute_for": 100})), Some(true));
    }

    #[test]
    fn paging_stops_at_the_end() {
        let page = json!({"topics": [{}], "next_offset_date": 10, "next_offset_message_id": 20, "next_offset_forum_topic_id": 3});
        assert_eq!(Next::parse(&page), Some(Next { date: 10, message_id: 20, topic_id: 3 }));
        assert_eq!(Next::parse(&json!({"topics": [], "next_offset_date": 10})), None);
        assert_eq!(Next::parse(&json!({"topics": [{}]})), None);
        let request = list_request(-5, "des", Next { date: 10, message_id: 20, topic_id: 3 });
        assert_eq!(request["@type"], "getForumTopics");
        assert_eq!((request["query"].as_str(), request["offset_forum_topic_id"].as_i64()), (Some("des"), Some(3)));
    }

    #[test]
    fn only_followed_forums_refresh_and_the_map_is_bounded() {
        assert!(followed(true, false));
        assert!(followed(false, true));
        // A forum known only for its chat list preview is not refreshed.
        assert!(!followed(false, false));
        // A preview-only forum goes first, the open one never.
        assert_eq!(evict([(-1, true), (-2, false), (-3, true)], None), Some(-2));
        assert_eq!(evict([(-1, true), (-2, false)], Some(-2)), Some(-1));
        assert_eq!(evict([(-2, false)], Some(-2)), None);
    }

    #[test]
    fn typing_is_told_per_topic() {
        let update = json!({"@type": "updateChatAction", "chat_id": -5,
            "topic_id": {"@type": "messageTopicForum", "forum_topic_id": 7}, "action": {"@type": "chatActionTyping"}});
        assert_eq!(action_topic(&update, true), Some(7));
        assert_eq!(action_topic(&json!({"topic_id": null}), true), Some(GENERAL));
        assert_eq!(action_topic(&json!({"topic_id": null}), false), None);
        assert_eq!(action_label("chatActionTyping"), Some("typing"));
        assert_eq!(action_label("chatActionCancel"), None);
        assert_eq!(typing_line(&[]), None);
        assert_eq!(typing_line(&[("Maya".into(), "typing")]).as_deref(), Some("Maya is typing…"));
        assert_eq!(typing_line(&[("Maya".into(), "typing"), ("Sam".into(), "sending a file")]).as_deref(), Some("2 people are typing…"));
    }

    #[test]
    fn roles_from_member_status() {
        assert_eq!(parse_role(&json!({"@type": "chatMemberStatusCreator", "is_member": true})), Role::Owner);
        assert_eq!(parse_role(&json!({"@type": "chatMemberStatusCreator", "is_member": false})), Role::Outside);
        assert_eq!(
            parse_role(&json!({"@type": "chatMemberStatusAdministrator", "rights": {"can_manage_topics": true}})),
            Role::Admin { manage: true, delete: false }
        );
        assert_eq!(parse_role(&json!({"@type": "chatMemberStatusMember"})), Role::Member);
        assert_eq!(
            parse_role(&json!({"@type": "chatMemberStatusRestricted", "is_member": true, "permissions": {"can_create_topics": true}})),
            Role::Restricted { create: true }
        );
        assert_eq!(parse_role(&json!({"@type": "chatMemberStatusLeft"})), Role::Outside);
    }

    #[test]
    fn rights_decide_the_menu() {
        let owner = rights(Role::Owner, false);
        let member = rights(Role::Member, true);
        let closed_to_members = rights(Role::Member, false);
        let moderator = rights(Role::Admin { manage: true, delete: false }, false);
        let cleaner = rights(Role::Admin { manage: false, delete: true }, false);
        assert!(owner.create && owner.manage && owner.delete);
        assert!(member.create && !member.manage);
        assert!(!closed_to_members.create);
        assert!(moderator.create && !moderator.delete);
        assert!(!rights(Role::Restricted { create: true }, false).create);
        assert_eq!(rights(Role::Outside, true), Rights::default());

        let theirs = topic(5, false, 0);
        let mut ours = topic(6, false, 0);
        ours.mine = true;
        let mut general = topic(GENERAL, false, 0);
        general.general = true;
        general.mine = true;

        assert_eq!(actions(member, &theirs), Actions::default());
        // Nothing known of what is in it: a creator without rights can't delete it.
        assert_eq!(actions(member, &ours), Actions { edit: true, close: true, pin: false, hide: false, delete: false });
        // Only the message that started it, or a few of ours since: they can.
        ours.last = Some(Last { id: 6 << 20, ..Last::default() });
        assert!(actions(member, &ours).delete);
        ours.last = Some(Last { id: 16 << 20, outgoing: true, ..Last::default() });
        assert!(actions(member, &ours).delete);
        // Someone else wrote last, or too many messages went by.
        ours.last = Some(Last { id: 8 << 20, outgoing: false, ..Last::default() });
        assert!(!actions(member, &ours).delete);
        ours.last = Some(Last { id: 17 << 20, outgoing: true, ..Last::default() });
        assert!(!actions(member, &ours).delete);
        // Admins with the right delete regardless.
        assert!(actions(cleaner, &ours).delete);
        assert!(delete_error("TOPIC_DELETE_FORBIDDEN").contains("Only admins"));
        assert_eq!(actions(moderator, &theirs), Actions { edit: true, close: true, pin: true, hide: false, delete: false });
        assert_eq!(actions(cleaner, &theirs), Actions { delete: true, ..Actions::default() });
        // General can be renamed and hidden by managers, never closed or deleted.
        assert_eq!(actions(owner, &general), Actions { edit: true, close: false, pin: true, hide: true, delete: false });
        assert_eq!(actions(member, &general), Actions::default());
    }

    #[test]
    fn closed_topics_take_messages_from_managers_and_creators() {
        let mut t = topic(5, false, 0);
        t.closed = true;
        assert!(!may_write(rights(Role::Member, true), &t));
        assert!(may_write(rights(Role::Admin { manage: true, delete: false }, false), &t));
        t.mine = true;
        assert!(may_write(rights(Role::Member, true), &t));
        t.closed = false;
        t.mine = false;
        assert!(may_write(Rights::default(), &t));
    }

    #[test]
    fn requests_name_the_topic_with_its_own_id_type() {
        assert_eq!(create_request(-5, "Plans", COLORS[2])["icon"]["color"], 0xCB86DB);
        let rename = rename_request(-5, 7, "New");
        assert_eq!((rename["forum_topic_id"].as_i64(), rename["edit_icon_custom_emoji"].as_bool()), (Some(7), Some(false)));
        assert_eq!(close_request(-5, 7, true)["is_closed"], true);
        assert_eq!(pin_request(-5, 7, false)["@type"], "toggleForumTopicIsPinned");
        assert_eq!(hide_general_request(-5, true)["@type"], "toggleGeneralForumTopicIsHidden");
        assert_eq!(delete_request(-5, 7)["forum_topic_id"], 7);
        assert_eq!(mute_request(-5, 7, true)["notification_settings"]["mute_for"], 366 * 86_400);
        assert_eq!(link_request(-5, 7)["@type"], "getForumTopicLink");
        let draft = draft_request(-5, 7, "hi", 100);
        assert_eq!(draft["topic_id"], json!({"@type": "messageTopicForum", "forum_topic_id": 7}));
        assert_eq!(draft["draft_message"]["content"]["text"]["text"], "hi");
        assert!(draft_request(-5, 7, "", 100)["draft_message"].is_null());
        let forum = forum_request(42, true, false, false);
        assert_eq!((forum["supergroup_id"].as_i64(), forum["is_forum"].as_bool()), (Some(42), Some(true)));
    }

    #[test]
    fn pinned_topics_move_within_the_pinned_ones() {
        let list = vec![topic(4, true, 0), topic(2, true, 0), topic(9, true, 0), topic(3, false, 0)];
        assert_eq!(reorder_pinned(&list, 2, true), Some(vec![2, 4, 9]));
        assert_eq!(reorder_pinned(&list, 2, false), Some(vec![4, 9, 2]));
        assert_eq!(reorder_pinned(&list, 4, true), None);
        assert_eq!(reorder_pinned(&list, 9, false), None);
        assert_eq!(reorder_pinned(&list, 3, true), None);
    }

    #[test]
    fn names_are_trimmed_and_checked() {
        assert_eq!(clean_name("  Plans "), Ok("Plans".to_string()));
        assert!(clean_name("   ").is_err());
        assert!(clean_name(&"x".repeat(NAME_MAX + 1)).is_err());
    }

    #[test]
    fn escape_closes_dialogs_then_the_search() {
        assert_eq!(escape(true, true, true), Some(Escape::CloseOverlay));
        assert_eq!(escape(false, true, true), Some(Escape::ClearSearch));
        assert_eq!(escape(false, true, false), None);
        // Inside a topic the search isn't showing: Escape is the conversation's.
        assert_eq!(escape(false, false, true), None);
    }
}
