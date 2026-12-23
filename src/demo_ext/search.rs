//! Offline `searchMessages`, `searchChatMessages`, and `getChatMessageByDate`.
//!
//! Matches come from the fixture histories already loaded for the demo.
//! Nothing here adds chats or messages. Secret chats stay out of global
//! search, matching TDLib. Pages are newest first.

use serde_json::{Value, json};

use crate::demo::LENT_HISTORY;

use super::SECRET_CHAT;

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn message_id(message: &Value) -> i64 {
    int(&message["id"])
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

fn not_found() -> Value {
    json!({"@type": "error", "code": 404, "message": "Message not found"})
}

fn entities_have(message: &Value, kinds: &[&str]) -> bool {
    ["text", "caption"].iter().any(|field| {
        message["content"][field]["entities"].as_array().is_some_and(|entities| {
            entities.iter().any(|entity| kinds.contains(&entity["type"]["@type"].as_str().unwrap_or("")))
        })
    })
}

fn passes_filter(message: &Value, filter: &str) -> bool {
    let kind = message["content"]["@type"].as_str().unwrap_or("");
    match filter {
        "" | "searchMessagesFilterEmpty" => true,
        "searchMessagesFilterPhoto" => kind == "messagePhoto",
        "searchMessagesFilterVideo" => kind == "messageVideo",
        "searchMessagesFilterPhotoAndVideo" => matches!(kind, "messagePhoto" | "messageVideo"),
        "searchMessagesFilterDocument" => kind == "messageDocument",
        "searchMessagesFilterUrl" => message["content"]["link_preview"].is_object() || entities_have(message, &["textEntityTypeUrl", "textEntityTypeTextUrl"]),
        "searchMessagesFilterAudio" => kind == "messageAudio",
        "searchMessagesFilterVoiceNote" => kind == "messageVoiceNote",
        "searchMessagesFilterVideoNote" => kind == "messageVideoNote",
        "searchMessagesFilterVoiceAndVideoNote" => matches!(kind, "messageVoiceNote" | "messageVideoNote"),
        "searchMessagesFilterAnimation" => kind == "messageAnimation",
        "searchMessagesFilterPoll" => kind == "messagePoll",
        "searchMessagesFilterPinned" => message["is_pinned"] == true,
        "searchMessagesFilterUnreadMention" => message["contains_unread_mention"] == true,
        "searchMessagesFilterUnreadReaction" => super::reactions::has_unread(message),
        "searchMessagesFilterMention" => {
            message["contains_unread_mention"] == true || entities_have(message, &["textEntityTypeMention", "textEntityTypeMentionName"])
        }
        "searchMessagesFilterChatPhoto" => kind == "messageChatChangePhoto",
        _ => false,
    }
}

fn known_filter(filter: &str) -> bool {
    matches!(
        filter,
        "" | "searchMessagesFilterEmpty"
            | "searchMessagesFilterPhoto"
            | "searchMessagesFilterVideo"
            | "searchMessagesFilterPhotoAndVideo"
            | "searchMessagesFilterDocument"
            | "searchMessagesFilterUrl"
            | "searchMessagesFilterAudio"
            | "searchMessagesFilterVoiceNote"
            | "searchMessagesFilterVideoNote"
            | "searchMessagesFilterVoiceAndVideoNote"
            | "searchMessagesFilterAnimation"
            | "searchMessagesFilterPoll"
            | "searchMessagesFilterPinned"
            | "searchMessagesFilterUnreadMention"
            | "searchMessagesFilterUnreadReaction"
            | "searchMessagesFilterMention"
            | "searchMessagesFilterChatPhoto"
    )
}

fn from_sender(message: &Value, sender: &Value) -> bool {
    if !sender.is_object() {
        return true;
    }
    match sender["@type"].as_str() {
        Some("messageSenderUser") => message["sender_id"]["@type"] == "messageSenderUser" && int(&message["sender_id"]["user_id"]) == int(&sender["user_id"]),
        Some("messageSenderChat") => message["sender_id"]["@type"] == "messageSenderChat" && int(&message["sender_id"]["chat_id"]) == int(&sender["chat_id"]),
        _ => true,
    }
}

/// Forum topic 1 is General, including messages that never name a topic.
/// Comment threads compare `message_thread_id`.
fn in_topic(message: &Value, topic: &Value) -> bool {
    if !topic.is_object() {
        return true;
    }
    match topic["@type"].as_str() {
        Some("messageTopicForum") => {
            let wanted = int(&topic["forum_topic_id"]);
            let actual = if message["topic_id"]["@type"] == "messageTopicForum" {
                let id = int(&message["topic_id"]["forum_topic_id"]);
                if id == 0 { 1 } else { id }
            } else {
                1
            };
            actual == wanted
        }
        Some("messageTopicThread") => {
            message["topic_id"]["@type"] == "messageTopicThread" && int(&message["topic_id"]["message_thread_id"]) == int(&topic["message_thread_id"])
        }
        _ => true,
    }
}

fn limit_of(request: &Value) -> usize {
    match request["limit"].as_i64() {
        Some(limit) if limit > 0 => limit.min(100) as usize,
        _ => 100,
    }
}

/// `from_message_id` of 0 starts at the newest. Offset moves older (positive)
/// or newer (negative). The next id is the first message not on this page,
/// so the following request with offset 0 continues without a gap.
fn page(matches: &[&Value], from_message_id: i64, offset: i64, limit: usize) -> (Vec<Value>, i64) {
    let anchor = if from_message_id == 0 {
        0
    } else {
        matches.iter().position(|m| message_id(m) <= from_message_id).unwrap_or(matches.len()) as i64
    };
    let start = (anchor + offset).clamp(0, matches.len() as i64) as usize;
    let end = (start + limit).min(matches.len());
    let messages = matches[start..end].iter().map(|m| (*m).clone()).collect();
    let next = if end < matches.len() { message_id(matches[end]) } else { 0 };
    (messages, next)
}

/// One chat's search. `None` leaves unknown filters to another area.
pub(super) fn search_chat(messages: &[Value], request: &Value) -> Option<Value> {
    let filter = request["filter"]["@type"].as_str().unwrap_or("");
    if !known_filter(filter) {
        return None;
    }
    let query = request["query"].as_str().unwrap_or("");
    let sender = &request["sender_id"];
    let topic = &request["topic_id"];
    let specified = !filter.is_empty() || !query.is_empty() || sender.is_object() || topic.is_object();
    if !specified {
        return None;
    }
    let mut matched: Vec<&Value> = messages
        .iter()
        .filter(|m| passes_filter(m, filter))
        .filter(|m| super::convo::matches_query(m, &query.to_lowercase()))
        .filter(|m| from_sender(m, sender))
        .filter(|m| in_topic(m, topic))
        .collect();
    matched.sort_by_key(|m| std::cmp::Reverse(message_id(m)));
    let (page, next) = page(&matched, int(&request["from_message_id"]), int(&request["offset"]), limit_of(request));
    Some(json!({"@type": "foundChatMessages", "total_count": matched.len(), "messages": page, "next_from_message_id": next}))
}

fn empty_found() -> Value {
    json!({"@type": "foundMessages", "total_count": 0, "messages": [], "next_offset": ""})
}

/// Global search. Pinned and unread filters are not supported on this call.
fn search_messages(request: &Value) -> Value {
    let filter = request["filter"]["@type"].as_str().unwrap_or("");
    const UNSUPPORTED: &[&str] = &[
        "searchMessagesFilterMention",
        "searchMessagesFilterUnreadMention",
        "searchMessagesFilterUnreadReaction",
        "searchMessagesFilterUnreadPollVote",
        "searchMessagesFilterFailedToSend",
        "searchMessagesFilterPinned",
    ];
    if UNSUPPORTED.contains(&filter) || (!filter.is_empty() && !known_filter(filter)) {
        return failure("The filter is not supported");
    }
    let query = request["query"].as_str().unwrap_or("");
    let filtered = !matches!(filter, "" | "searchMessagesFilterEmpty");
    if query.is_empty() && !filtered {
        return empty_found();
    }
    // Positive chat ids only: the forum's topic table is stored under a negative key.
    let found = LENT_HISTORY.with_borrow(|history| {
        let mut matched: Vec<Value> = history
            .iter()
            .filter(|(chat_id, _)| *chat_id > 0 && *chat_id != SECRET_CHAT)
            .flat_map(|(_, messages)| messages.iter())
            .filter(|m| passes_filter(m, filter) && super::convo::matches_query(m, &query.to_lowercase()))
            .cloned()
            .collect();
        matched.sort_by(|a, b| {
            let key = |m: &Value| (m["date"].as_i64().unwrap_or(0), m["chat_id"].as_i64().unwrap_or(0), message_id(m));
            key(b).cmp(&key(a))
        });
        let start = request["offset"].as_str().unwrap_or("").parse::<usize>().unwrap_or(0).min(matched.len());
        let end = (start + limit_of(request)).min(matched.len());
        let next = if end < matched.len() { end.to_string() } else { String::new() };
        json!({"@type": "foundMessages", "total_count": matched.len(), "messages": &matched[start..end], "next_offset": next})
    });
    found
}

/// The newest message in the chat whose date is at or before `date`.
fn message_by_date(request: &Value) -> Value {
    let chat_id = int(&request["chat_id"]);
    let date = int(&request["date"]);
    LENT_HISTORY.with_borrow(|history| {
        history
            .iter()
            .find(|(id, _)| *id == chat_id)
            .and_then(|(_, messages)| {
                messages
                    .iter()
                    .filter(|m| m["date"].as_i64().unwrap_or(0) <= date)
                    .max_by_key(|m| (m["date"].as_i64().unwrap_or(0), message_id(m)))
                    .cloned()
            })
            .unwrap_or_else(not_found)
    })
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    match request["@type"].as_str()? {
        "searchMessages" => Some((search_messages(request), vec![])),
        "getChatMessageByDate" => Some((message_by_date(request), vec![])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;

    fn ask(demo: &Demo, request: Value) -> Value {
        demo.handle(&request).0
    }

    fn ids(found: &Value) -> Vec<i64> {
        found["messages"].as_array().unwrap().iter().map(message_id).collect()
    }

    #[test]
    fn global_search_pages_across_chats_and_skips_secret_history() {
        let demo = Demo::new();
        let first = ask(&demo, json!({"@type": "searchMessages", "query": "example.com", "offset": "", "limit": 1}));
        assert_eq!(first["@type"], "foundMessages");
        assert_eq!(first["total_count"], 2);
        assert_eq!(first["messages"][0]["chat_id"], 10);
        assert_eq!(first["next_offset"], "1");
        let second = ask(&demo, json!({"@type": "searchMessages", "query": "example.com", "offset": "1", "limit": 1}));
        assert_eq!(second["messages"][0]["chat_id"], 1);
        assert_eq!(second["next_offset"], "");
        assert_eq!(ask(&demo, json!({"@type": "searchMessages", "query": "door", "offset": "", "limit": 10}))["total_count"], 0);
        assert_eq!(ask(&demo, json!({"@type": "searchMessages", "query": "", "offset": ""}))["total_count"], 0);

        let music = ask(&demo, json!({
            "@type": "searchMessages", "query": "", "offset": "", "limit": 10,
            "filter": {"@type": "searchMessagesFilterAudio"},
        }));
        assert_eq!(ids(&music).len(), 2);
        assert_eq!(music["messages"][0]["content"]["audio"]["title"], "Evening Chord");
        assert_eq!(music["messages"][1]["content"]["audio"]["title"], "Morning Tone");
    }

    #[test]
    fn chat_search_filters_sender_category_and_pages() {
        let demo = Demo::new();
        const STEP: i64 = 1_048_576;
        let sender = json!({"@type": "messageSenderUser", "user_id": 4});
        let page = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "sender_id": sender,
            "from_message_id": 0, "offset": 0, "limit": 2,
        }));
        assert_eq!(page["@type"], "foundChatMessages");
        assert_eq!(page["total_count"], 3);
        assert_eq!(ids(&page), vec![9 * STEP, 4 * STEP]);
        assert_eq!(page["next_from_message_id"], 3 * STEP);
        let rest = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "sender_id": sender,
            "from_message_id": 3 * STEP, "offset": 0, "limit": 2,
        }));
        assert_eq!(ids(&rest), vec![3 * STEP]);
        assert_eq!(rest["next_from_message_id"], 0);

        let voices = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 0, "offset": 0, "limit": 1,
            "filter": {"@type": "searchMessagesFilterVoiceNote"},
        }));
        assert_eq!(voices["total_count"], 2);
        assert_eq!(ids(&voices), vec![8 * STEP + 1]);
        let older = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 8 * STEP, "offset": -1, "limit": 2,
            "filter": {"@type": "searchMessagesFilterVoiceNote"},
        }));
        assert_eq!(ids(&older), vec![8 * STEP + 1, 8 * STEP]);

        let notes = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 0, "offset": 0, "limit": 10,
            "filter": {"@type": "searchMessagesFilterVoiceAndVideoNote"},
        }));
        assert_eq!(ids(&notes), vec![8 * STEP + 2, 8 * STEP + 1, 8 * STEP]);
        let photos = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 0, "offset": 0, "limit": 10,
            "filter": {"@type": "searchMessagesFilterPhoto"},
        }));
        assert_eq!(photos["total_count"], 0);
        assert_eq!(photos["next_from_message_id"], 0);

        let file = ask(&demo, json!({"@type": "searchChatMessages", "chat_id": 10, "query": "ramen-menu", "from_message_id": 0, "offset": 0, "limit": 10}));
        assert_eq!(file["messages"][0]["content"]["document"]["file_name"], "ramen-menu.pdf");
        let video = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 1, "query": "", "from_message_id": 0, "offset": 0, "limit": 10,
            "filter": {"@type": "searchMessagesFilterPhotoAndVideo"},
        }));
        assert_eq!(video["total_count"], 1);
        assert_eq!(video["messages"][0]["content"]["@type"], "messageVideo");
        let pinned = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 0, "offset": 0, "limit": 50,
            "filter": {"@type": "searchMessagesFilterPinned"},
        }));
        assert_eq!(ids(&pinned), vec![9 * STEP, 5 * STEP]);
        let mention = ask(&demo, json!({
            "@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 0, "offset": 0, "limit": 10,
            "filter": {"@type": "searchMessagesFilterUnreadMention"},
        }));
        assert_eq!(ids(&mention), vec![10 * STEP]);
    }

    #[test]
    fn topic_search_and_date_jump_use_fixture_history() {
        let demo = Demo::new();
        let topic = |id: i64| json!({"@type": "messageTopicForum", "forum_topic_id": id});
        let in_topic = |id: i64, query: &str| {
            ask(&demo, json!({
                "@type": "searchChatMessages", "chat_id": 120, "query": query, "topic_id": topic(id),
                "from_message_id": 0, "offset": 0, "limit": 20,
            }))
        };
        let forum = ask(&demo, json!({"@type": "getChatHistory", "chat_id": 120, "from_message_id": 0, "offset": 0, "limit": 100}));
        let messages = forum["messages"].as_array().unwrap();
        let bug = messages.iter().find(|m| m["content"]["text"]["text"].as_str().unwrap_or("").contains("Which build")).unwrap();
        let notes = messages.iter().find(|m| m["content"]["text"]["text"].as_str().unwrap_or("").contains("0.3.1")).unwrap();
        assert_eq!(ids(&in_topic(5, "build")), vec![message_id(bug)]);
        assert_eq!(bug["topic_id"]["forum_topic_id"], 5);
        assert_eq!(in_topic(14, "build")["total_count"], 0);
        assert_eq!(in_topic(5, "0.3.1")["total_count"], 0);
        assert_eq!(message_id(&in_topic(14, "0.3.1")["messages"][0]), message_id(notes));
        assert_eq!(notes["topic_id"]["forum_topic_id"], 14);

        let newest = &messages[0];
        let oldest = messages.last().unwrap();
        let jumped = ask(&demo, json!({"@type": "getChatMessageByDate", "chat_id": 120, "date": newest["date"]}));
        assert_eq!(jumped["id"], newest["id"]);
        assert_eq!(jumped["topic_id"], newest["topic_id"]);
        let early = ask(&demo, json!({"@type": "getChatMessageByDate", "chat_id": 120, "date": oldest["date"].as_i64().unwrap() - 1}));
        assert_eq!(early["@type"], "error");
        let at_oldest = ask(&demo, json!({"@type": "getChatMessageByDate", "chat_id": 120, "date": oldest["date"]}));
        assert_eq!(at_oldest["id"], oldest["id"]);
        let missing = ask(&demo, json!({"@type": "getChatMessageByDate", "chat_id": 999, "date": newest["date"]}));
        assert_eq!(missing["@type"], "error");
    }
}
