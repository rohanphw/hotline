//! Offline Saved Messages sources.
//!
//! My Notes stay the messages already in the saved chat. Forwards point at
//! fixture originals. Extra media for a source is kept beside that history so
//! unscoped photo and audio searches keep their existing counts.

use serde_json::{Value, json};

use super::{ME, STEP, State, message, text};

pub const NOTES: i64 = ME;
pub const FROM_MAYA: i64 = 10;
pub const FROM_CHANNEL: i64 = 30;

const MAYA_FORWARD: i64 = 21;
const CHANNEL_FORWARD: i64 = 22;
const MAYA_PHOTO: i64 = 23;
const MAYA_FILE: i64 = 24;

const STAR: &str = "⭐";
const PIN: &str = "📌";

pub struct Book {
    pinned: Vec<i64>,
    labels: Vec<(&'static str, String)>,
    aside: Vec<Value>,
}

pub fn new(aside: Vec<Value>) -> Book {
    Book {
        pinned: vec![FROM_MAYA],
        labels: vec![(STAR, "Later".into()), (PIN, "Reference".into())],
        aside,
    }
}

pub fn mark_note(message: &mut Value) {
    message["topic_id"] = topic(NOTES);
}

/// Tags on the two notes that already identify this chat in other tests.
pub fn tag_known(messages: &mut [Value]) {
    for message in messages {
        let id = message["id"].as_i64().unwrap_or(0);
        if id == STEP {
            tag(message, STAR);
        } else if id == 2 * STEP {
            tag(message, PIN);
        }
    }
}

pub fn forwards(t: i64) -> Vec<Value> {
    let maya_date = t - 86_400 - 3 * 3600 + 2 * 60;
    let mut from_maya = message(
        MAYA_FORWARD,
        ME,
        ME,
        t - 5 * 86_400 + 3600,
        text("Saved the cold-start write-up"),
    );
    from_maya["topic_id"] = topic(FROM_MAYA);
    from_maya["forward_info"] = forward_user(FROM_MAYA, 3 * STEP, 2, maya_date);
    tag(&mut from_maya, STAR);

    let channel_date = t - 86_400;
    let mut from_channel = message(
        CHANNEL_FORWARD,
        ME,
        ME,
        t - 5 * 86_400 + 7200,
        text("Saved the hiring post"),
    );
    from_channel["topic_id"] = topic(FROM_CHANNEL);
    from_channel["forward_info"] = forward_channel(FROM_CHANNEL, 2 * STEP, channel_date, "");
    tag(&mut from_channel, PIN);
    vec![from_maya, from_channel]
}

pub fn aside(t: i64) -> Vec<Value> {
    let mut photo = message(
        MAYA_PHOTO,
        ME,
        ME,
        t - 5 * 86_400 + 3 * 3600,
        json!({
            "@type": "messagePhoto",
            "caption": {"@type": "formattedText", "text": "Bench photo", "entities": []},
            "photo": {"sizes": [{
                "@type": "photoSize", "type": "m", "width": 64, "height": 64,
                "photo": {"@type": "file", "id": 910_023, "size": 128, "expected_size": 128,
                    "local": {"path": "", "is_downloading_completed": false, "downloaded_size": 0}}
            }]}
        }),
    );
    photo["topic_id"] = topic(FROM_MAYA);
    photo["forward_info"] = forward_user(FROM_MAYA, 5 * STEP, 2, t - 2 * 3600);

    let mut file = message(
        MAYA_FILE,
        ME,
        ME,
        t - 5 * 86_400 + 4 * 3600,
        json!({
            "@type": "messageDocument",
            "document": {"file_name": "bench-notes.txt", "mime_type": "text/plain",
                "document": {"@type": "file", "id": 910_024, "size": 240, "expected_size": 240,
                    "local": {"path": "", "is_downloading_completed": true, "downloaded_size": 240}}},
            "caption": {"@type": "formattedText", "text": "Notes from the bench", "entities": []}
        }),
    );
    file["topic_id"] = topic(FROM_MAYA);
    file["forward_info"] = forward_user(FROM_MAYA, 8 * STEP, 2, t - 9 * 60);
    vec![photo, file]
}

pub fn initial_updates(state: &State) -> Vec<Value> {
    let mut updates = topic_updates(state);
    updates.push(json!({"@type": "updateSavedMessagesTopicCount", "topic_count": topics_of(state).len()}));
    updates.push(tags_update(state, 0));
    updates
}

pub fn handle(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    let kind = request["@type"].as_str().unwrap_or("");
    match kind {
        "loadSavedMessagesTopics" => Some((json!({"@type": "ok"}), initial_updates(state))),
        "getSavedMessagesTags" => {
            let topic_id = request["saved_messages_topic_id"].as_i64().unwrap_or(0);
            Some((tags_body(state, topic_id), vec![]))
        }
        "setSavedMessagesTagLabel" => Some(set_label(state, request)),
        "getSavedMessagesTopicHistory" => Some((history(state, request), vec![])),
        "getSavedMessagesTopicMessageByDate" => Some((by_date(state, request), vec![])),
        "searchSavedMessages" => Some((search(state, request), vec![])),
        "toggleSavedMessagesTopicIsPinned" => Some(toggle_pin(state, request)),
        "setPinnedSavedMessagesTopics" => Some(set_pins(state, request)),
        "searchChatMessages"
            if request["chat_id"].as_i64() == Some(ME) && request["topic_id"]["@type"] == "messageTopicSavedMessages" =>
        {
            Some((search_media(state, request), vec![]))
        }
        "getMessage" if request["chat_id"].as_i64() == Some(ME) => {
            let id = request["message_id"].as_i64().unwrap_or(0);
            owned(state).into_iter().find(|m| m["id"].as_i64() == Some(id)).map(|m| (m, vec![]))
        }
        _ => None,
    }
}

fn topic(id: i64) -> Value {
    json!({"@type": "messageTopicSavedMessages", "saved_messages_topic_id": id})
}

fn forward_user(chat: i64, message_id: i64, sender: i64, date: i64) -> Value {
    json!({
        "@type": "messageForwardInfo",
        "origin": {"@type": "messageOriginUser", "sender_user_id": sender},
        "date": date,
        "source": {
            "@type": "forwardSource",
            "chat_id": chat,
            "message_id": message_id,
            "sender_id": {"@type": "messageSenderUser", "user_id": sender},
            "sender_name": "",
            "date": date,
            "is_outgoing": sender == ME
        },
        "public_service_announcement_type": ""
    })
}

fn forward_channel(chat: i64, message_id: i64, date: i64, signature: &str) -> Value {
    json!({
        "@type": "messageForwardInfo",
        "origin": {"@type": "messageOriginChannel", "chat_id": chat, "message_id": message_id, "author_signature": signature},
        "date": date,
        "source": {
            "@type": "forwardSource",
            "chat_id": chat,
            "message_id": message_id,
            "sender_id": {"@type": "messageSenderChat", "chat_id": chat},
            "sender_name": "",
            "date": date,
            "is_outgoing": false
        },
        "public_service_announcement_type": ""
    })
}

fn tag(message: &mut Value, emoji: &str) {
    message["interaction_info"] = json!({
        "@type": "messageInteractionInfo",
        "view_count": 0,
        "forward_count": 0,
        "reactions": {
            "@type": "messageReactions",
            "reactions": [{
                "@type": "messageReaction",
                "type": {"@type": "reactionTypeEmoji", "emoji": emoji},
                "total_count": 1,
                "is_chosen": true,
                "used_sender_id": {"@type": "messageSenderUser", "user_id": ME},
                "recent_sender_ids": []
            }],
            "are_tags": true,
            "paid_reactors": [],
            "can_get_added_reactions": false
        }
    });
}

fn saved_messages(state: &State) -> Vec<Value> {
    let mut messages = state
        .history
        .iter()
        .find(|(id, _)| *id == ME)
        .map(|(_, messages)| messages.clone())
        .unwrap_or_default();
    messages.extend(state.saved.aside.iter().cloned());
    messages.retain(|m| !m["scheduling_state"].is_object());
    messages
}

fn owned(state: &State) -> Vec<Value> {
    saved_messages(state)
}

fn topic_of(message: &Value) -> i64 {
    let id = message["topic_id"]["saved_messages_topic_id"].as_i64().unwrap_or(NOTES);
    if id == 0 { NOTES } else { id }
}

fn in_topic(message: &Value, topic_id: i64) -> bool {
    topic_id == 0 || topic_of(message) == topic_id
}

fn chosen_tag(message: &Value) -> Option<&str> {
    message["interaction_info"]["reactions"]["reactions"].as_array().and_then(|rows| {
        rows.iter().find(|row| row["is_chosen"] == true).and_then(|row| row["type"]["emoji"].as_str())
    })
}

fn body_text(message: &Value) -> String {
    ["text", "caption"]
        .iter()
        .filter_map(|field| message["content"][field]["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
        .to_lowercase()
}

fn passes_media(message: &Value, filter: &str) -> bool {
    let kind = message["content"]["@type"].as_str().unwrap_or("");
    match filter {
        "" | "searchMessagesFilterEmpty" => true,
        "searchMessagesFilterPhoto" => kind == "messagePhoto",
        "searchMessagesFilterVideo" => kind == "messageVideo",
        "searchMessagesFilterPhotoAndVideo" => matches!(kind, "messagePhoto" | "messageVideo"),
        "searchMessagesFilterDocument" => kind == "messageDocument",
        "searchMessagesFilterAudio" => kind == "messageAudio",
        "searchMessagesFilterUrl" => {
            message["content"]["text"]["entities"].as_array().is_some_and(|entities| {
                entities.iter().any(|entity| entity["type"]["@type"] == "textEntityTypeUrl")
            })
        }
        _ => false,
    }
}

fn newest_first(messages: &mut [Value]) {
    messages.sort_by_key(|m| std::cmp::Reverse(m["id"].as_i64().unwrap_or(0)));
}

fn page(messages: &[Value], from: i64, offset: i64, limit: usize) -> (Vec<Value>, i64) {
    let anchor = if from == 0 {
        0
    } else {
        messages.iter().position(|m| m["id"].as_i64().unwrap_or(0) <= from).unwrap_or(messages.len()) as i64
    };
    let start = (anchor + offset).clamp(0, messages.len() as i64) as usize;
    let end = (start + limit).min(messages.len());
    let next = if end < messages.len() { messages[end]["id"].as_i64().unwrap_or(0) } else { 0 };
    (messages[start..end].to_vec(), next)
}

fn limit_of(request: &Value) -> usize {
    match request["limit"].as_i64() {
        Some(limit) if limit > 0 => limit.min(100) as usize,
        _ => 100,
    }
}

fn history(state: &State, request: &Value) -> Value {
    let topic_id = request["saved_messages_topic_id"].as_i64().unwrap_or(0);
    let mut messages: Vec<Value> = saved_messages(state).into_iter().filter(|m| in_topic(m, topic_id)).collect();
    newest_first(&mut messages);
    let total = messages.len();
    let (messages, _) = page(
        &messages,
        request["from_message_id"].as_i64().unwrap_or(0),
        request["offset"].as_i64().unwrap_or(0),
        limit_of(request),
    );
    json!({"@type": "messages", "total_count": total, "messages": messages})
}

fn by_date(state: &State, request: &Value) -> Value {
    let topic_id = request["saved_messages_topic_id"].as_i64().unwrap_or(0);
    let date = request["date"].as_i64().unwrap_or(0);
    saved_messages(state)
        .into_iter()
        .filter(|m| in_topic(m, topic_id) && m["date"].as_i64().unwrap_or(0) <= date)
        .max_by_key(|m| (m["date"].as_i64().unwrap_or(0), m["id"].as_i64().unwrap_or(0)))
        .unwrap_or_else(|| json!({"@type": "error", "code": 404, "message": "Message not found"}))
}

fn search(state: &State, request: &Value) -> Value {
    let topic_id = request["saved_messages_topic_id"].as_i64().unwrap_or(0);
    let query = request["query"].as_str().unwrap_or("").to_lowercase();
    let tag = request["tag"]["emoji"].as_str().unwrap_or("");
    let mut matched: Vec<Value> = saved_messages(state)
        .into_iter()
        .filter(|m| in_topic(m, topic_id))
        .filter(|m| query.is_empty() || body_text(m).contains(&query))
        .filter(|m| tag.is_empty() || chosen_tag(m) == Some(tag))
        .collect();
    newest_first(&mut matched);
    let total = matched.len();
    let (messages, next) = page(
        &matched,
        request["from_message_id"].as_i64().unwrap_or(0),
        request["offset"].as_i64().unwrap_or(0),
        limit_of(request),
    );
    json!({"@type": "foundChatMessages", "total_count": total, "messages": messages, "next_from_message_id": next})
}

fn search_media(state: &State, request: &Value) -> Value {
    let topic_id = request["topic_id"]["saved_messages_topic_id"].as_i64().unwrap_or(0);
    let filter = request["filter"]["@type"].as_str().unwrap_or("");
    let query = request["query"].as_str().unwrap_or("").to_lowercase();
    let mut matched: Vec<Value> = saved_messages(state)
        .into_iter()
        .filter(|m| in_topic(m, topic_id))
        .filter(|m| passes_media(m, filter))
        .filter(|m| query.is_empty() || body_text(m).contains(&query))
        .collect();
    newest_first(&mut matched);
    let total = matched.len();
    let (messages, next) = page(
        &matched,
        request["from_message_id"].as_i64().unwrap_or(0),
        request["offset"].as_i64().unwrap_or(0),
        limit_of(request),
    );
    json!({"@type": "foundChatMessages", "total_count": total, "messages": messages, "next_from_message_id": next})
}

fn label_of<'a>(book: &'a Book, emoji: &str) -> &'a str {
    book.labels.iter().find(|(tag, _)| *tag == emoji).map(|(_, label)| label.as_str()).unwrap_or("")
}

fn tags_body(state: &State, topic_id: i64) -> Value {
    let messages = saved_messages(state);
    let mut tags = Vec::new();
    for (emoji, _) in &state.saved.labels {
        let count = messages.iter().filter(|m| in_topic(m, topic_id) && chosen_tag(m) == Some(*emoji)).count();
        if count == 0 && topic_id != 0 {
            continue;
        }
        tags.push(json!({
            "@type": "savedMessagesTag",
            "tag": {"@type": "reactionTypeEmoji", "emoji": emoji},
            "label": label_of(&state.saved, emoji),
            "count": count
        }));
    }
    json!({"@type": "savedMessagesTags", "tags": tags})
}

fn tags_update(state: &State, topic_id: i64) -> Value {
    json!({
        "@type": "updateSavedMessagesTags",
        "saved_messages_topic_id": topic_id,
        "tags": tags_body(state, topic_id)
    })
}

fn set_label(state: &mut State, request: &Value) -> (Value, Vec<Value>) {
    let emoji = request["tag"]["emoji"].as_str().unwrap_or("").to_string();
    if emoji.is_empty() {
        return (json!({"@type": "error", "code": 400, "message": "Tag is empty"}), vec![]);
    }
    let label = request["label"].as_str().unwrap_or("").to_string();
    if let Some((_, existing)) = state.saved.labels.iter_mut().find(|(tag, _)| *tag == emoji) {
        *existing = label;
    } else {
        return (json!({"@type": "error", "code": 400, "message": "Tag not found"}), vec![]);
    }
    let topics = topics_of(state);
    let mut updates = vec![tags_update(state, 0)];
    for meta in topics {
        updates.push(tags_update(state, meta.id));
    }
    (json!({"@type": "ok"}), updates)
}

struct TopicMeta {
    id: i64,
    last: Option<Value>,
}

fn topics_of(state: &State) -> Vec<TopicMeta> {
    let messages = saved_messages(state);
    let mut ids = vec![NOTES, FROM_MAYA, FROM_CHANNEL];
    for message in &messages {
        let id = topic_of(message);
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids.into_iter()
        .map(|id| {
            let last = messages
                .iter()
                .filter(|m| topic_of(m) == id)
                .max_by_key(|m| m["id"].as_i64().unwrap_or(0))
                .cloned();
            TopicMeta { id, last }
        })
        .collect()
}

fn topic_value(state: &State, meta: &TopicMeta) -> Value {
    let pin_at = state.saved.pinned.iter().position(|id| *id == meta.id);
    let date = meta.last.as_ref().and_then(|m| m["date"].as_i64()).unwrap_or(0);
    let order = match pin_at {
        Some(index) => (1i64 << 62) - index as i64 * (1i64 << 40) + date,
        None => date,
    };
    let kind = if meta.id == NOTES {
        json!({"@type": "savedMessagesTopicTypeMyNotes"})
    } else {
        json!({"@type": "savedMessagesTopicTypeSavedFromChat", "chat_id": meta.id})
    };
    json!({
        "@type": "savedMessagesTopic",
        "id": meta.id,
        "type": kind,
        "is_pinned": pin_at.is_some(),
        "order": order.to_string(),
        "last_message": meta.last.clone().unwrap_or(Value::Null),
        "draft_message": Value::Null
    })
}

fn topic_updates(state: &State) -> Vec<Value> {
    topics_of(state)
        .iter()
        .map(|meta| json!({"@type": "updateSavedMessagesTopic", "topic": topic_value(state, meta)}))
        .collect()
}

fn toggle_pin(state: &mut State, request: &Value) -> (Value, Vec<Value>) {
    let id = request["saved_messages_topic_id"].as_i64().unwrap_or(0);
    if !topics_of(state).iter().any(|meta| meta.id == id) {
        return (json!({"@type": "error", "code": 400, "message": "Topic not found"}), vec![]);
    }
    let pin = request["is_pinned"].as_bool().unwrap_or(false);
    state.saved.pinned.retain(|pinned| *pinned != id);
    if pin {
        state.saved.pinned.insert(0, id);
    }
    let topic = topics_of(state).into_iter().find(|meta| meta.id == id).unwrap();
    (
        json!({"@type": "ok"}),
        vec![json!({"@type": "updateSavedMessagesTopic", "topic": topic_value(state, &topic)})],
    )
}

fn set_pins(state: &mut State, request: &Value) -> (Value, Vec<Value>) {
    let ids: Vec<i64> = request["saved_messages_topic_ids"].as_array().into_iter().flatten().filter_map(|id| id.as_i64()).collect();
    let known: Vec<i64> = topics_of(state).iter().map(|meta| meta.id).collect();
    if ids.iter().any(|id| !known.contains(id)) {
        return (json!({"@type": "error", "code": 400, "message": "Topic not found"}), vec![]);
    }
    state.saved.pinned = ids;
    (json!({"@type": "ok"}), topic_updates(state))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;
    use serde_json::json;

    fn ask(demo: &Demo, request: Value) -> (Value, Vec<Value>) {
        demo.handle(&request)
    }

    fn ids(found: &Value) -> Vec<i64> {
        found["messages"].as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap_or(0)).collect()
    }

    #[test]
    fn sources_forwards_and_notes_stay_separate() {
        let demo = Demo::new();
        let (ok, updates) = ask(&demo, json!({"@type": "loadSavedMessagesTopics", "limit": 20}));
        assert_eq!(ok["@type"], "ok");
        let topics: Vec<&Value> = updates.iter().filter(|u| u["@type"] == "updateSavedMessagesTopic").map(|u| &u["topic"]).collect();
        assert_eq!(topics.len(), 3);
        assert_eq!(topics.iter().find(|t| t["id"] == NOTES).unwrap()["type"]["@type"], "savedMessagesTopicTypeMyNotes");
        let maya = topics.iter().find(|t| t["id"] == FROM_MAYA).unwrap();
        assert_eq!(maya["is_pinned"], true);
        assert_eq!(maya["type"]["chat_id"], FROM_MAYA);

        let notes = ask(&demo, json!({"@type": "getSavedMessagesTopicHistory", "saved_messages_topic_id": NOTES, "from_message_id": 0, "offset": 0, "limit": 50})).0;
        assert!(ids(&notes).contains(&STEP));
        assert!(!ids(&notes).contains(&(MAYA_FORWARD * STEP)));
        assert_eq!(notes["messages"].as_array().unwrap().iter().filter(|m| m["content"]["@type"] == "messageVideo").count(), 1);

        let from_maya = ask(&demo, json!({
            "@type": "getSavedMessagesTopicHistory", "saved_messages_topic_id": FROM_MAYA,
            "from_message_id": 0, "offset": 0, "limit": 50
        })).0;
        let forwarded = from_maya["messages"].as_array().unwrap().iter().find(|m| m["id"] == MAYA_FORWARD * STEP).unwrap();
        assert_eq!(forwarded["forward_info"]["source"]["chat_id"], FROM_MAYA);
        assert_eq!(forwarded["forward_info"]["source"]["message_id"], 3 * STEP);
        assert_eq!(forwarded["forward_info"]["origin"]["@type"], "messageOriginUser");

        let original = ask(&demo, json!({"@type": "getChatHistory", "chat_id": FROM_MAYA, "from_message_id": 0, "offset": 0, "limit": 50})).0;
        assert!(original["messages"].as_array().unwrap().iter().any(|m| m["id"] == 3 * STEP));

        let channel = ask(&demo, json!({
            "@type": "getSavedMessagesTopicHistory", "saved_messages_topic_id": FROM_CHANNEL,
            "from_message_id": 0, "offset": 0, "limit": 20
        })).0;
        let post = &channel["messages"][0];
        assert_eq!(post["forward_info"]["origin"]["@type"], "messageOriginChannel");
        assert_eq!(post["forward_info"]["origin"]["message_id"], 2 * STEP);
        assert_eq!(post["forward_info"]["source"]["chat_id"], FROM_CHANNEL);
    }

    #[test]
    fn search_is_scoped_to_a_source_and_a_tag() {
        let demo = Demo::new();
        let found = ask(&demo, json!({
            "@type": "searchSavedMessages", "saved_messages_topic_id": FROM_MAYA,
            "query": "cold-start", "from_message_id": 0, "offset": 0, "limit": 10
        })).0;
        assert_eq!(found["@type"], "foundChatMessages");
        assert_eq!(ids(&found), vec![MAYA_FORWARD * STEP]);

        let other = ask(&demo, json!({
            "@type": "searchSavedMessages", "saved_messages_topic_id": NOTES,
            "query": "cold-start", "from_message_id": 0, "offset": 0, "limit": 10
        })).0;
        assert_eq!(other["total_count"], 0);

        let tagged = ask(&demo, json!({
            "@type": "searchSavedMessages", "saved_messages_topic_id": 0,
            "tag": {"@type": "reactionTypeEmoji", "emoji": STAR},
            "query": "", "from_message_id": 0, "offset": 0, "limit": 10
        })).0;
        assert_eq!(ids(&tagged), vec![MAYA_FORWARD * STEP, STEP]);
    }

    #[test]
    fn tag_labels_update_and_filter() {
        let demo = Demo::new();
        let tags = ask(&demo, json!({"@type": "getSavedMessagesTags", "saved_messages_topic_id": 0})).0;
        let star = tags["tags"].as_array().unwrap().iter().find(|t| t["tag"]["emoji"] == STAR).unwrap();
        assert_eq!(star["label"], "Later");
        assert_eq!(star["count"], 2);

        let (ok, updates) = ask(&demo, json!({
            "@type": "setSavedMessagesTagLabel",
            "tag": {"@type": "reactionTypeEmoji", "emoji": STAR},
            "label": "Read again"
        }));
        assert_eq!(ok["@type"], "ok");
        let all = updates.iter().find(|u| u["@type"] == "updateSavedMessagesTags" && u["saved_messages_topic_id"] == 0).unwrap();
        let star = all["tags"]["tags"].as_array().unwrap().iter().find(|t| t["tag"]["emoji"] == STAR).unwrap();
        assert_eq!(star["label"], "Read again");
        let maya = updates.iter().find(|u| u["saved_messages_topic_id"] == FROM_MAYA).unwrap();
        assert_eq!(maya["tags"]["tags"][0]["count"], 1);

        let filtered = ask(&demo, json!({
            "@type": "searchSavedMessages", "saved_messages_topic_id": NOTES,
            "tag": {"@type": "reactionTypeEmoji", "emoji": PIN},
            "query": "gpui", "from_message_id": 0, "offset": 0, "limit": 10
        })).0;
        assert_eq!(ids(&filtered), vec![2 * STEP]);
    }

    #[test]
    fn media_filters_follow_the_source() {
        let demo = Demo::new();
        let topic = |id: i64| json!({"@type": "messageTopicSavedMessages", "saved_messages_topic_id": id});
        let photos = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": ME, "topic_id": topic(FROM_MAYA),
            "query": "", "from_message_id": 0, "offset": 0, "limit": 20,
            "filter": {"@type": "searchMessagesFilterPhoto"}
        })).0;
        assert_eq!(photos["total_count"], 1);
        assert_eq!(photos["messages"][0]["content"]["@type"], "messagePhoto");
        assert_eq!(photos["messages"][0]["forward_info"]["source"]["message_id"], 5 * STEP);

        let files = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": ME, "topic_id": topic(FROM_MAYA),
            "query": "bench", "from_message_id": 0, "offset": 0, "limit": 20,
            "filter": {"@type": "searchMessagesFilterDocument"}
        })).0;
        assert_eq!(files["messages"][0]["content"]["document"]["file_name"], "bench-notes.txt");
        assert_eq!(files["messages"][0]["forward_info"]["source"]["message_id"], 8 * STEP);

        let notes_video = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": ME, "topic_id": topic(NOTES),
            "query": "", "from_message_id": 0, "offset": 0, "limit": 20,
            "filter": {"@type": "searchMessagesFilterPhotoAndVideo"}
        })).0;
        assert_eq!(notes_video["total_count"], 1);
        assert_eq!(notes_video["messages"][0]["content"]["@type"], "messageVideo");

        let unscoped = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": ME, "query": "", "from_message_id": 0, "offset": 0, "limit": 10,
            "filter": {"@type": "searchMessagesFilterPhotoAndVideo"}
        })).0;
        assert_eq!(unscoped["total_count"], 1);
    }

    #[test]
    fn pins_and_reminders_keep_working() {
        let demo = Demo::new();
        let (ok, updates) = ask(&demo, json!({"@type": "toggleSavedMessagesTopicIsPinned", "saved_messages_topic_id": FROM_CHANNEL, "is_pinned": true}));
        assert_eq!(ok["@type"], "ok");
        assert_eq!(updates[0]["topic"]["id"], FROM_CHANNEL);
        assert_eq!(updates[0]["topic"]["is_pinned"], true);

        let (ok, updates) = ask(&demo, json!({"@type": "setPinnedSavedMessagesTopics", "saved_messages_topic_ids": [FROM_CHANNEL, NOTES]}));
        assert_eq!(ok["@type"], "ok");
        let topic = |id: i64| updates.iter().find(|u| u["topic"]["id"] == id).unwrap();
        assert_eq!(topic(FROM_CHANNEL)["topic"]["is_pinned"], true);
        assert_eq!(topic(NOTES)["topic"]["is_pinned"], true);
        assert_eq!(topic(FROM_MAYA)["topic"]["is_pinned"], false);
        let order = |id: i64| topic(id)["topic"]["order"].as_str().unwrap().parse::<i64>().unwrap();
        assert!(order(FROM_CHANNEL) > order(NOTES));
        assert!(order(NOTES) > order(FROM_MAYA));

        let (queued, queued_updates) = ask(&demo, json!({
            "@type": "sendMessage", "chat_id": ME,
            "input_message_content": {"@type": "inputMessageText", "text": {"text": "Remind me"}},
            "options": {"scheduling_state": {"@type": "messageSchedulingStateSendAtDate", "send_date": 1_900_000_000}}
        }));
        assert!(queued["scheduling_state"].is_object());
        assert_eq!(queued_updates[0]["@type"], "updateNewMessage");
        let visible = ask(&demo, json!({"@type": "getChatHistory", "chat_id": ME, "from_message_id": 0, "offset": 0, "limit": 50})).0;
        assert!(visible["messages"].as_array().unwrap().iter().all(|m| m["content"]["text"]["text"] != "Remind me"));
        let scheduled = ask(&demo, json!({"@type": "getChatScheduledMessages", "chat_id": ME})).0;
        assert_eq!(scheduled["messages"][0]["content"]["text"]["text"], "Remind me");
        let notes = ask(&demo, json!({
            "@type": "getSavedMessagesTopicHistory", "saved_messages_topic_id": NOTES,
            "from_message_id": 0, "offset": 0, "limit": 50
        })).0;
        assert!(notes["messages"].as_array().unwrap().iter().all(|m| m["content"]["text"]["text"] != "Remind me"));
    }
}
