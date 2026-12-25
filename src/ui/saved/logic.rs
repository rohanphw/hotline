//! Saved Messages topics, history, search, and reaction tags.
//! TDLib delivers topics through `updateSavedMessagesTopic` after
//! `loadSavedMessagesTopics` (the call itself only returns `ok` or 404).

use serde_json::{Value, json};

pub const PAGE: i32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Notes,
    Hidden,
    Chat(i64),
}

impl Source {
    pub fn title(self) -> &'static str {
        match self {
            Source::Notes => "My Notes",
            Source::Hidden => "Hidden",
            Source::Chat(_) => "",
        }
    }

    /// A hidden author and My Notes have no chat to open.
    pub fn open_chat(self) -> Option<i64> {
        match self {
            Source::Chat(id) if id != 0 => Some(id),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Topic {
    pub id: i64,
    pub source: Source,
    pub pinned: bool,
    pub order: i64,
    pub preview: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Media {
    #[default]
    Any,
    Photo,
    Video,
    File,
    Link,
    Music,
    Voice,
}

impl Media {
    pub const ALL: [Media; 7] = [
        Media::Any,
        Media::Photo,
        Media::Video,
        Media::File,
        Media::Link,
        Media::Music,
        Media::Voice,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Media::Any => "All",
            Media::Photo => "Photos",
            Media::Video => "Videos",
            Media::File => "Files",
            Media::Link => "Links",
            Media::Music => "Music",
            Media::Voice => "Voice",
        }
    }

    pub fn td_type(self) -> Option<&'static str> {
        match self {
            Media::Any => None,
            Media::Photo => Some("searchMessagesFilterPhoto"),
            Media::Video => Some("searchMessagesFilterVideo"),
            Media::File => Some("searchMessagesFilterDocument"),
            Media::Link => Some("searchMessagesFilterUrl"),
            Media::Music => Some("searchMessagesFilterAudio"),
            Media::Voice => Some("searchMessagesFilterVoiceNote"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tag {
    Emoji(String),
    Custom(i64),
    Paid,
}

impl Tag {
    pub fn label_text<'a>(&'a self, custom: &'a str) -> &'a str {
        match self {
            Tag::Emoji(emoji) => emoji,
            Tag::Custom(_) => custom,
            Tag::Paid => "Paid",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedTag {
    pub tag: Tag,
    pub label: String,
    pub count: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fetch {
    History,
    Search,
    Media(&'static str),
}

/// A reaction tag and a text query use `searchSavedMessages`.
/// A media filter uses `searchChatMessages` on the saved topic.
/// Otherwise the topic's own history.
pub fn fetch_kind(query: &str, media: Media, tagged: bool) -> Fetch {
    if let Some(name) = media.td_type() {
        Fetch::Media(name)
    } else if tagged || !query.trim().is_empty() {
        Fetch::Search
    } else {
        Fetch::History
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ticket {
    pub account: u64,
    pub seq: u64,
    pub topic: i64,
    pub fetch: Fetch,
    pub query: String,
    pub tag: Option<Tag>,
    pub from: i64,
}

pub fn reply_applies(sent: &Ticket, now: &Ticket) -> bool {
    sent == now
}

pub fn load_topics(limit: i32) -> Value {
    json!({"@type": "loadSavedMessagesTopics", "limit": limit})
}

pub fn history_request(topic: i64, from: i64) -> Value {
    json!({
        "@type": "getSavedMessagesTopicHistory",
        "saved_messages_topic_id": topic,
        "from_message_id": from,
        "offset": 0,
        "limit": PAGE,
    })
}

pub fn search_request(topic: i64, tag: Option<&Tag>, query: &str, from: i64) -> Value {
    json!({
        "@type": "searchSavedMessages",
        "saved_messages_topic_id": topic,
        "tag": tag.map(tag_json).unwrap_or(Value::Null),
        "query": query,
        "from_message_id": from,
        "offset": 0,
        "limit": PAGE,
    })
}

pub fn media_request(chat: i64, topic: i64, filter: &str, query: &str, from: i64) -> Value {
    json!({
        "@type": "searchChatMessages",
        "chat_id": chat,
        "topic_id": {"@type": "messageTopicSavedMessages", "saved_messages_topic_id": topic},
        "query": query,
        "sender_id": Value::Null,
        "from_message_id": from,
        "offset": 0,
        "limit": PAGE,
        "filter": {"@type": filter},
    })
}

pub fn tags_request(topic: i64) -> Value {
    json!({"@type": "getSavedMessagesTags", "saved_messages_topic_id": topic})
}

/// Premium-only. An empty label clears it.
pub fn label_request(premium: bool, tag: &Tag, label: &str) -> Option<Value> {
    if !premium {
        return None;
    }
    let label: String = label.chars().take(32).collect();
    Some(json!({
        "@type": "setSavedMessagesTagLabel",
        "tag": tag_json(tag),
        "label": label,
    }))
}

pub fn tag_json(tag: &Tag) -> Value {
    match tag {
        Tag::Emoji(emoji) => json!({"@type": "reactionTypeEmoji", "emoji": emoji}),
        Tag::Custom(id) => json!({"@type": "reactionTypeCustomEmoji", "custom_emoji_id": id.to_string()}),
        Tag::Paid => json!({"@type": "reactionTypePaid"}),
    }
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub fn parse_topic(v: &Value) -> Option<Topic> {
    if st(&v["@type"]) != "savedMessagesTopic" && v["id"].is_null() && v["type"].is_null() {
        return None;
    }
    let id = int(&v["id"]);
    let kind = &v["type"];
    let source = match st(&kind["@type"]) {
        "savedMessagesTopicTypeMyNotes" => Source::Notes,
        "savedMessagesTopicTypeAuthorHidden" => Source::Hidden,
        "savedMessagesTopicTypeSavedFromChat" => Source::Chat(int(&kind["chat_id"])),
        _ => return None,
    };
    let last = &v["last_message"];
    let preview = if last.is_object() {
        message_preview(last, matches!(source, Source::Chat(crate::store::TELEGRAM_SERVICE)))
    } else {
        String::new()
    };
    Some(Topic {
        id,
        source,
        pinned: v["is_pinned"].as_bool().unwrap_or(false),
        order: int(&v["order"]),
        preview,
    })
}

/// `order` 0 means Telegram removed the topic.
pub fn upsert_topic(topics: &mut Vec<Topic>, topic: Topic) {
    if topic.order == 0 {
        topics.retain(|t| t.id != topic.id);
        return;
    }
    if let Some(slot) = topics.iter_mut().find(|t| t.id == topic.id) {
        *slot = topic;
    } else {
        topics.push(topic);
    }
    sort_topics(topics);
}

pub fn sort_topics(topics: &mut [Topic]) {
    topics.sort_by(|a, b| b.pinned.cmp(&a.pinned).then(b.order.cmp(&a.order)).then(a.id.cmp(&b.id)));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterTopics {
    Again,
    Retry,
    Done,
}

/// 404 or a full count finishes the list. A page that added nothing is retried
/// once, because topic updates can land just after `ok`.
pub fn after_topics(grew: bool, idle_retries: u8, loaded: usize, total: Option<i32>, missing: bool) -> AfterTopics {
    if missing || total.is_some_and(|n| n >= 0 && loaded as i32 >= n) {
        AfterTopics::Done
    } else if grew {
        AfterTopics::Again
    } else if idle_retries == 0 {
        AfterTopics::Retry
    } else {
        AfterTopics::Done
    }
}

pub fn topics_missing(code: i64) -> bool {
    code == 404
}

/// Where "original" goes. A `forwardSource` with a chat is preferred over `origin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Jump {
    /// Exact message in the source chat.
    Message { chat: i64, message: i64 },
    /// Source chat, without a message to land on.
    Chat(i64),
    /// User profile from `messageOriginUser`.
    Profile(i64),
}

impl Jump {
    pub fn label(self) -> &'static str {
        match self {
            Jump::Message { .. } => "Original",
            Jump::Chat(_) => "Open chat",
            Jump::Profile(_) => "Open profile",
        }
    }

    pub fn chat(self) -> Option<i64> {
        match self {
            Jump::Message { chat, .. } | Jump::Chat(chat) => Some(chat),
            Jump::Profile(_) => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub id: i64,
    pub date: i64,
    pub preview: String,
    pub jump: Option<Jump>,
    /// Small picture only: photo size or video/document thumbnail, never the video file.
    pub thumb_file: i32,
}

pub fn parse_hit(v: &Value) -> Option<Hit> {
    let id = int(&v["id"]);
    if id == 0 {
        return None;
    }
    let thumb_file = if show_thumb(v) { thumb_file_id(&v["content"]).unwrap_or(0) } else { 0 };
    Some(Hit { id, date: int(&v["date"]), preview: message_preview(v, false), jump: parse_jump(&v["forward_info"]), thumb_file })
}

/// `forward_info.source` (`chat_id` / `message_id`) when the chat is known.
/// Otherwise the origin: a channel post, a chat, or a user profile.
pub fn parse_jump(info: &Value) -> Option<Jump> {
    let source = &info["source"];
    let chat = int(&source["chat_id"]);
    let message = int(&source["message_id"]);
    if chat != 0 {
        return Some(if message != 0 { Jump::Message { chat, message } } else { Jump::Chat(chat) });
    }
    let origin = &info["origin"];
    match st(&origin["@type"]) {
        "messageOriginUser" => {
            let id = int(&origin["sender_user_id"]);
            (id != 0).then_some(Jump::Profile(id))
        }
        "messageOriginChat" => {
            let id = int(&origin["sender_chat_id"]);
            (id != 0).then_some(Jump::Chat(id))
        }
        "messageOriginChannel" => {
            let id = int(&origin["chat_id"]);
            let message = int(&origin["message_id"]);
            if id == 0 {
                None
            } else if message != 0 {
                Some(Jump::Message { chat: id, message })
            } else {
                Some(Jump::Chat(id))
            }
        }
        _ => None,
    }
}

/// Spoilers, secret items, and messages that cannot be saved stay text-only.
pub fn show_thumb(message: &Value) -> bool {
    if message["can_be_saved"].as_bool() == Some(false) {
        return false;
    }
    let content = &message["content"];
    if content["has_spoiler"].as_bool().unwrap_or(false) || content["is_secret"].as_bool().unwrap_or(false) {
        return false;
    }
    thumb_file_id(content).is_some()
}

/// Thumbnail file, not the video or the original document.
pub fn thumb_file_id(content: &Value) -> Option<i32> {
    let id = match st(&content["@type"]) {
        "messagePhoto" => small_photo(&content["photo"]),
        "messageVideo" => raster(&content["video"]["thumbnail"]),
        "messageAnimation" => raster(&content["animation"]["thumbnail"]),
        "messageDocument" => raster(&content["document"]["thumbnail"]),
        _ => 0,
    };
    (id != 0).then_some(id)
}

fn small_photo(photo: &Value) -> i32 {
    let sizes = photo["sizes"].as_array();
    let pick = sizes.into_iter().flatten().filter(|s| {
        let edge = int(&s["width"]).max(int(&s["height"]));
        (1..=320).contains(&edge)
    }).min_by_key(|s| int(&s["width"]).max(int(&s["height"])));
    let size = pick.or_else(|| sizes.and_then(|s| s.first()));
    size.map(|s| int(&s["photo"]["id"]) as i32).unwrap_or(0)
}

fn raster(thumb: &Value) -> i32 {
    match st(&thumb["format"]["@type"]) {
        "thumbnailFormatJpeg" | "thumbnailFormatPng" | "thumbnailFormatWebp" | "thumbnailFormatGif" => int(&thumb["file"]["id"]) as i32,
        _ => 0,
    }
}

fn message_preview(v: &Value, saved_from_telegram: bool) -> String {
    let content = &v["content"];
    let service = saved_from_telegram || crate::store::telegram_service_message(v);
    let caption = crate::store::formatted_preview(&content["caption"], service);
    let kind = st(&content["@type"]);
    let line = match kind {
        "messageText" => crate::store::formatted_preview(&content["text"], service),
        "messagePhoto" => first("Photo", &caption),
        "messageVideo" => first("Video", &caption),
        "messageAnimation" => first("GIF", &caption),
        "messageDocument" => first(st(&content["document"]["file_name"]), &caption),
        "messageAudio" => first(st(&content["audio"]["title"]), &caption),
        "messageVoiceNote" => first("Voice message", &caption),
        "messageVideoNote" => "Video message".to_string(),
        "messageSticker" => "Sticker".to_string(),
        "messagePoll" => "Poll".to_string(),
        "messageLocation" | "messageLiveLocation" | "messageVenue" => crate::location::label(content).to_string(),
        _ if kind.is_empty() => String::new(),
        _ => "Message".to_string(),
    };
    let mut one = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > 140 {
        one = one.chars().take(139).collect();
        one.push('…');
    }
    one
}

fn first(label: &str, caption: &str) -> String {
    if caption.is_empty() { label.to_string() } else { caption.to_string() }
}

pub fn extend_hits(hits: &mut Vec<Hit>, page: Vec<Hit>) -> usize {
    let before = hits.len();
    for hit in page {
        if hit.id == 0 || hits.iter().any(|have| have.id == hit.id) {
            continue;
        }
        hits.push(hit);
    }
    hits.len() - before
}

/// `foundChatMessages` passes `Some(next_from_message_id)`: 0 means no further page.
/// Topic history has no cursor (`None`); a full page continues from its oldest id.
/// The anchor just requested is never a next page.
pub fn next_from(ids_newest_first: &[i64], reported: Option<i64>, requested: i64, page_full: bool) -> i64 {
    if let Some(reported) = reported {
        return if reported != 0 && reported != requested { reported } else { 0 };
    }
    if !page_full {
        return 0;
    }
    ids_newest_first.iter().rev().copied().find(|id| *id != 0 && *id != requested).unwrap_or(0)
}

pub fn parse_tags(v: &Value) -> Vec<SavedTag> {
    let list = v["tags"].as_array().or_else(|| v["saved_messages_tags"]["tags"].as_array());
    list.into_iter().flatten().filter_map(parse_tag).collect()
}

fn parse_tag(v: &Value) -> Option<SavedTag> {
    let tag = match st(&v["tag"]["@type"]) {
        "reactionTypeEmoji" => Tag::Emoji(st(&v["tag"]["emoji"]).to_string()),
        "reactionTypeCustomEmoji" => Tag::Custom(int(&v["tag"]["custom_emoji_id"])),
        "reactionTypePaid" => Tag::Paid,
        _ => return None,
    };
    if matches!(&tag, Tag::Emoji(e) if e.is_empty()) || matches!(&tag, Tag::Custom(0)) {
        return None;
    }
    Some(SavedTag { tag, label: st(&v["label"]).to_string(), count: int(&v["count"]) as i32 })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topic(id: i64, source: Source, pinned: bool, order: i64) -> Topic {
        Topic { id, source, pinned, order, preview: String::new() }
    }

    #[test]
    fn saved_previews_label_live_locations_and_venues() {
        let message = |content: Value| json!({"@type": "message", "content": content});
        // An ended live location is still labelled live.
        let live = message(json!({"@type": "messageLiveLocation",
                                  "location": {"@type": "liveLocation", "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0},
                                               "live_period": 900, "heading": 0, "proximity_alert_radius": 0},
                                  "expires_in": 0}));
        assert_eq!(message_preview(&live, false), "Live Location");
        assert_eq!(message_preview(&message(json!({"@type": "messageLocation", "location": {"@type": "location"}})), false), "Location");
        let flat = message(json!({"@type": "messageLocation", "location": {}, "live_period": 900, "expires_in": 0}));
        assert_eq!(message_preview(&flat, false), "Location", "messageLocation is still only");
        assert_eq!(message_preview(&message(json!({"@type": "messageVenue", "venue": {}})), false), "Location");
    }

    #[test]
    fn topics_pin_then_order_and_drop_when_removed() {
        let mut topics = Vec::new();
        upsert_topic(&mut topics, topic(2, Source::Chat(9), false, 10));
        upsert_topic(&mut topics, topic(1, Source::Notes, true, 1));
        upsert_topic(&mut topics, topic(3, Source::Hidden, false, 50));
        assert_eq!(topics.iter().map(|t| t.id).collect::<Vec<_>>(), vec![1, 3, 2]);
        upsert_topic(&mut topics, topic(3, Source::Hidden, false, 0));
        assert!(topics.iter().all(|t| t.id != 3));
        assert!(topic(3, Source::Hidden, false, 50).source.open_chat().is_none());
        assert_eq!(Source::Chat(9).open_chat(), Some(9));
        assert!(Source::Notes.open_chat().is_none());
    }

    #[test]
    fn early_topic_update_parses_before_load_returns() {
        let raw = json!({
            "@type": "savedMessagesTopic",
            "id": 4,
            "type": {"@type": "savedMessagesTopicTypeSavedFromChat", "chat_id": -100},
            "is_pinned": false,
            "order": "12",
            "last_message": {"@type": "message", "id": 8, "content": {"@type": "messageText", "text": {"text": "keep this"}}}
        });
        let topic = parse_topic(&raw).unwrap();
        assert_eq!(topic.source, Source::Chat(-100));
        assert_eq!(topic.preview, "keep this");
        assert!(parse_topic(&json!({"@type": "ok"})).is_none());
    }

    #[test]
    fn topic_pages_stop_on_404_count_or_a_second_idle_load() {
        assert_eq!(after_topics(true, 0, 3, Some(3), false), AfterTopics::Done);
        assert_eq!(after_topics(false, 0, 1, Some(4), true), AfterTopics::Done);
        assert_eq!(after_topics(true, 0, 1, Some(4), false), AfterTopics::Again);
        assert_eq!(after_topics(false, 0, 1, None, false), AfterTopics::Retry);
        assert_eq!(after_topics(false, 1, 1, None, false), AfterTopics::Done);
        assert!(topics_missing(404));
        assert!(!topics_missing(500));
    }

    #[test]
    fn search_tag_history_and_media_requests_stay_distinct() {
        assert_eq!(fetch_kind("", Media::Any, false), Fetch::History);
        assert_eq!(fetch_kind("  ", Media::Any, false), Fetch::History);
        assert_eq!(fetch_kind("note", Media::Any, false), Fetch::Search);
        assert_eq!(fetch_kind("", Media::Any, true), Fetch::Search);
        assert_eq!(fetch_kind("note", Media::Photo, true), Fetch::Media("searchMessagesFilterPhoto"));

        let history = history_request(4, 0);
        assert_eq!(history["@type"], "getSavedMessagesTopicHistory");
        assert_eq!(history["saved_messages_topic_id"], 4);

        let tag = Tag::Emoji("👍".into());
        let search = search_request(4, Some(&tag), "note", 20);
        assert_eq!(search["@type"], "searchSavedMessages");
        assert_eq!(search["tag"]["emoji"], "👍");
        assert_eq!(search["query"], "note");
        assert_eq!(search["from_message_id"], 20);

        let media = media_request(7, 4, "searchMessagesFilterVideo", "", 3);
        assert_eq!(media["topic_id"]["@type"], "messageTopicSavedMessages");
        assert_eq!(media["topic_id"]["saved_messages_topic_id"], 4);
        assert_eq!(media["chat_id"], 7);
        assert_eq!(media["filter"]["@type"], "searchMessagesFilterVideo");
    }

    #[test]
    fn pages_drop_duplicates_and_ignore_a_repeated_anchor() {
        let mut hits = vec![Hit { id: 9, date: 1, preview: "a".into(), jump: None, thumb_file: 0 }];
        let page = vec![
            Hit { id: 9, date: 1, preview: "a".into(), jump: None, thumb_file: 0 },
            Hit { id: 8, date: 1, preview: "b".into(), jump: Some(Jump::Message { chat: -2, message: 5 }), thumb_file: 0 },
        ];
        assert_eq!(extend_hits(&mut hits, page), 1);
        assert_eq!(next_from(&[9, 8], None, 9, true), 8);
        assert_eq!(next_from(&[9, 8], Some(8), 9, true), 8);
        assert_eq!(next_from(&[9, 8], Some(0), 9, true), 0);
        assert_eq!(next_from(&[9], Some(9), 9, true), 0);
        assert_eq!(next_from(&[9, 8], None, 0, false), 0);
        let hidden = json!({"@type": "message", "id": 3, "date": 1, "content": {"@type": "messageText", "text": {"text": "x"}},
            "forward_info": {"origin": {"@type": "messageOriginHiddenUser", "sender_name": "nope"}}});
        assert_eq!(parse_hit(&hidden).unwrap().jump, None);
    }

    #[test]
    fn forward_source_beats_origin_and_labels_exact_chat_or_profile() {
        let exact = json!({"source": {"chat_id": -50, "message_id": 90}, "origin": {"@type": "messageOriginUser", "sender_user_id": 3}});
        assert_eq!(parse_jump(&exact), Some(Jump::Message { chat: -50, message: 90 }));
        assert_eq!(Jump::Message { chat: -50, message: 90 }.label(), "Original");
        let chat_only = json!({"source": {"chat_id": -50, "message_id": 0}, "origin": {"@type": "messageOriginChannel", "chat_id": -9, "message_id": 4}});
        assert_eq!(parse_jump(&chat_only), Some(Jump::Chat(-50)));
        assert_eq!(Jump::Chat(-50).label(), "Open chat");
        let origin = json!({"origin": {"@type": "messageOriginChannel", "chat_id": -9, "message_id": 4}});
        assert_eq!(parse_jump(&origin), Some(Jump::Message { chat: -9, message: 4 }));
        let profile = json!({"origin": {"@type": "messageOriginUser", "sender_user_id": 3}});
        assert_eq!(parse_jump(&profile), Some(Jump::Profile(3)));
        assert_eq!(Jump::Profile(3).label(), "Open profile");
        let bare_chat = json!({"origin": {"@type": "messageOriginChat", "sender_chat_id": -8}});
        assert_eq!(parse_jump(&bare_chat), Some(Jump::Chat(-8)));
        assert!(parse_jump(&json!({"source": {"chat_id": 0, "message_id": 5}})).is_none());
    }

    #[test]
    fn media_thumb_is_small_and_skips_spoilers_and_unsavable() {
        let video = json!({
            "@type": "message", "id": 1, "can_be_saved": true,
            "content": {"@type": "messageVideo", "caption": {"text": "clip"}, "has_spoiler": false,
                "video": {"video": {"id": 999}, "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "file": {"id": 12}}}}
        });
        let hit = parse_hit(&video).unwrap();
        assert_eq!(hit.thumb_file, 12);
        assert_eq!(hit.preview, "clip");
        assert_ne!(hit.thumb_file, 999);
        let spoiler = json!({"@type": "message", "id": 2, "can_be_saved": true,
            "content": {"@type": "messagePhoto", "has_spoiler": true, "photo": {"sizes": [{"width": 80, "height": 80, "photo": {"id": 4}}]}}});
        assert_eq!(parse_hit(&spoiler).unwrap().thumb_file, 0);
        let locked = json!({"@type": "message", "id": 3, "can_be_saved": false,
            "content": {"@type": "messagePhoto", "photo": {"sizes": [{"width": 80, "height": 80, "photo": {"id": 4}}]}}});
        assert!(!show_thumb(&locked));
        let sizes = json!({"@type": "messagePhoto", "photo": {"sizes": [
            {"width": 800, "height": 800, "photo": {"id": 1}},
            {"width": 90, "height": 90, "photo": {"id": 2}},
        ]}});
        assert_eq!(thumb_file_id(&sizes), Some(2));
    }

    #[test]
    fn tags_parse_and_labels_are_premium_only() {
        let tags = parse_tags(&json!({"@type": "savedMessagesTags", "tags": [
            {"tag": {"@type": "reactionTypeEmoji", "emoji": "🔥"}, "label": "later", "count": 2},
            {"tag": {"@type": "reactionTypeCustomEmoji", "custom_emoji_id": "15"}, "label": "", "count": 1},
            {"tag": {"@type": "reactionTypeEmoji", "emoji": ""}, "label": "", "count": 1},
        ]}));
        assert_eq!(tags.len(), 2);
        assert_eq!(tags[0].label, "later");
        assert!(label_request(false, &tags[0].tag, "later").is_none());
        let set = label_request(true, &tags[0].tag, "later").unwrap();
        assert_eq!(set["@type"], "setSavedMessagesTagLabel");
        assert_eq!(set["label"], "later");
        let clear = label_request(true, &Tag::Paid, "").unwrap();
        assert_eq!(clear["label"], "");
        assert_eq!(clear["tag"]["@type"], "reactionTypePaid");
        let sent = Ticket { account: 1, seq: 2, topic: 4, fetch: Fetch::Search, query: "a".into(), tag: Some(Tag::Paid), from: 0 };
        let moved = Ticket { account: 2, ..sent.clone() };
        assert!(reply_applies(&sent, &sent));
        assert!(!reply_applies(&sent, &moved));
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
    fn previews_hide_spoilers_and_service_codes_but_keep_unicode_and_numbers() {
        let spoiler = json!({
            "@type": "message", "id": 1, "date": 1, "chat_id": 8,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messageText", "text": spoiler_text("メモ 😀", "ひみつ")},
        });
        let hit = parse_hit(&spoiler).unwrap();
        assert!(!hit.preview.contains("ひみつ"));
        assert!(hit.preview.contains("メモ"));
        assert!(hit.preview.contains("😀"));

        let photo = json!({
            "@type": "message", "id": 2, "date": 1, "chat_id": 8,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messagePhoto", "caption": spoiler_text("see", "vault")},
        });
        let hit = parse_hit(&photo).unwrap();
        assert!(!hit.preview.contains("vault"));
        assert!(hit.preview.contains("see"));

        let unlabeled = json!({
            "@type": "message", "id": 3, "date": 1,
            "content": {"@type": "messagePhoto", "caption": {"text": ""}},
        });
        assert_eq!(parse_hit(&unlabeled).unwrap().preview, "Photo");

        let ordinary = json!({
            "@type": "message", "id": 4, "date": 1, "chat_id": 8,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "author_signature": "Telegram",
            "content": {"@type": "messageText", "text": {"text": "Room 847291 · こんにちは"}},
        });
        let hit = parse_hit(&ordinary).unwrap();
        assert!(hit.preview.contains("847291"));
        assert!(hit.preview.contains("こんにちは"));

        let forwarded = json!({
            "@type": "message", "id": 5, "date": 1, "chat_id": 8,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "forward_info": {
                "origin": {"@type": "messageOriginUser", "sender_user_id": 777000},
                "source": {"chat_id": 777000, "message_id": 1, "sender_id": {"@type": "messageSenderUser", "user_id": 777000}},
            },
            "content": {"@type": "messageText", "text": {"text": "Login code: 847291"}},
        });
        assert!(!parse_hit(&forwarded).unwrap().preview.contains("847291"));

        let titled = json!({
            "@type": "message", "id": 6, "date": 1, "chat_id": 42,
            "sender_id": {"@type": "messageSenderUser", "user_id": 7},
            "content": {"@type": "messageText", "text": {"text": "Login code: 847291 from Telegram"}},
        });
        assert!(parse_hit(&titled).unwrap().preview.contains("847291"));

        let topic = parse_topic(&json!({
            "@type": "savedMessagesTopic",
            "id": 9,
            "type": {"@type": "savedMessagesTopicTypeSavedFromChat", "chat_id": 777000},
            "is_pinned": false,
            "order": 1,
            "last_message": {
                "@type": "message", "id": 8, "chat_id": 8,
                "sender_id": {"@type": "messageSenderUser", "user_id": 7},
                "content": {"@type": "messageText", "text": {"text": "Login code: 847291"}},
            },
        })).unwrap();
        assert!(!topic.preview.contains("847291"));

        let other = parse_topic(&json!({
            "@type": "savedMessagesTopic",
            "id": 10,
            "type": {"@type": "savedMessagesTopicTypeSavedFromChat", "chat_id": -100},
            "is_pinned": false,
            "order": 1,
            "last_message": {
                "@type": "message", "id": 8, "chat_id": 8,
                "sender_id": {"@type": "messageSenderUser", "user_id": 7},
                "content": {"@type": "messageText", "text": {"text": "Login code: 847291"}},
            },
        })).unwrap();
        assert!(other.preview.contains("847291"));

        let hidden = "ひみつ";
        let truncated = json!({
            "@type": "message", "id": 7, "date": 1, "chat_id": 8,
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
        assert!(!hit.preview.contains("ひみつ"));
        assert_eq!(hit.preview.chars().count(), 140);
        assert!(hit.preview.ends_with('…'));
    }
}
