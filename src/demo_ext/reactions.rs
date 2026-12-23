//! Demo-mode quick reaction and unseen reactions to the demo user's messages.
//! The forum answers for its own topics in `topics`, using the helpers here.

use serde_json::{Value, json};

use crate::demo::LENT_HISTORY;

/// Telegram's active emoji reactions, as the demo offers them.
const ACTIVE: [&str; 12] = ["👍", "👎", "❤", "🔥", "🥰", "👏", "😁", "🤔", "🤯", "😱", "🎉", "🙏"];

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// Someone reacted to one of our messages and we haven't looked yet.
pub fn mark_unread(message: &mut Value, emoji: &str, user: i64) {
    let kind = json!({"@type": "reactionTypeEmoji", "emoji": emoji});
    let sender = json!({"@type": "messageSenderUser", "user_id": user});
    message["interaction_info"] = json!({"view_count": 0, "reactions": {"can_get_added_reactions": true, "reactions": [
        {"type": kind, "total_count": 1, "is_chosen": false, "recent_sender_ids": [sender]}]}});
    message["unread_reactions"] = json!([{"@type": "unreadReaction", "type": kind, "sender_id": sender, "is_big": false}]);
}

pub fn has_unread(message: &Value) -> bool {
    message["unread_reactions"].as_array().is_some_and(|r| !r.is_empty())
}

pub fn unread_count<'a>(messages: impl IntoIterator<Item = &'a Value>) -> usize {
    messages.into_iter().filter(|m| has_unread(m)).count()
}

/// Mark reactions seen on `ids` (every message with `None`). One update per
/// message that changed, each carrying what is left unseen in the chat.
pub fn clear(chat_id: i64, messages: &mut [Value], ids: Option<&[i64]>) -> Vec<Value> {
    let mut cleared = Vec::new();
    for message in messages.iter_mut().filter(|m| has_unread(m)) {
        let id = int(&message["id"]);
        if ids.is_none_or(|ids| ids.contains(&id)) {
            message["unread_reactions"] = json!([]);
            cleared.push(id);
        }
    }
    let left = unread_count(messages.iter());
    cleared
        .into_iter()
        .map(|id| json!({"@type": "updateMessageUnreadReactions", "chat_id": chat_id, "message_id": id,
            "unread_reactions": [], "unread_reaction_count": left}))
        .collect()
}

/// The reaction lists, the quick reaction, and each chat's unseen count.
pub fn initial_updates(history: &[(i64, Vec<Value>)]) -> Vec<Value> {
    let mut out = vec![
        json!({"@type": "updateActiveEmojiReactions", "emojis": ACTIVE}),
        json!({"@type": "updateDefaultReactionType", "reaction_type": {"@type": "reactionTypeEmoji", "emoji": "👍"}}),
    ];
    for (chat_id, messages) in history {
        let count = unread_count(messages);
        if count > 0 {
            out.push(json!({"@type": "updateChatUnreadReactionCount", "chat_id": chat_id, "unread_reaction_count": count}));
        }
    }
    out
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let ok = json!({"@type": "ok"});
    match request["@type"].as_str()? {
        "setDefaultReactionType" => {
            let kind = &request["reaction_type"];
            let valid = match kind["@type"].as_str() {
                Some("reactionTypeEmoji") => ACTIVE.contains(&kind["emoji"].as_str().unwrap_or("")),
                Some("reactionTypeCustomEmoji") => int(&kind["custom_emoji_id"]) != 0,
                _ => false,
            };
            if !valid {
                return Some((json!({"@type": "error", "code": 400, "message": "REACTION_INVALID"}), vec![]));
            }
            Some((ok, vec![json!({"@type": "updateDefaultReactionType", "reaction_type": kind})]))
        }
        "readAllChatReactions" => {
            let chat_id = int(&request["chat_id"]);
            LENT_HISTORY.with_borrow_mut(|history| {
                let (_, messages) = history.iter_mut().find(|(id, _)| *id == chat_id)?;
                clear(chat_id, messages, None);
                Some((ok, vec![json!({"@type": "updateChatUnreadReactionCount", "chat_id": chat_id, "unread_reaction_count": 0})]))
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;

    fn ask(demo: &Demo, request: Value) -> (Value, Vec<Value>) {
        demo.handle(&request)
    }

    fn updates_of<'a>(updates: &'a [Value], kind: &str) -> Vec<&'a Value> {
        updates.iter().filter(|u| u["@type"] == kind).collect()
    }

    #[test]
    fn quick_reaction_is_set_and_announced() {
        let demo = Demo::new();
        let start = demo.initial_updates();
        let default = updates_of(&start, "updateDefaultReactionType");
        assert_eq!(default[0]["reaction_type"]["emoji"], "👍");
        assert!(updates_of(&start, "updateActiveEmojiReactions")[0]["emojis"].as_array().unwrap().len() > 6);

        let fire = json!({"@type": "reactionTypeEmoji", "emoji": "🔥"});
        let (answer, updates) = ask(&demo, json!({"@type": "setDefaultReactionType", "reaction_type": fire}));
        assert_eq!(answer["@type"], "ok");
        assert_eq!(updates[0]["reaction_type"], fire);
        let custom = json!({"@type": "reactionTypeCustomEmoji", "custom_emoji_id": "7001"});
        assert_eq!(ask(&demo, json!({"@type": "setDefaultReactionType", "reaction_type": custom}))
            .1[0]["reaction_type"]["custom_emoji_id"], "7001");
        for bad in [json!({"@type": "reactionTypePaid"}), json!({"@type": "reactionTypeEmoji", "emoji": "🦀"})] {
            let (answer, updates) = ask(&demo, json!({"@type": "setDefaultReactionType", "reaction_type": bad}));
            assert_eq!((answer["@type"].as_str(), updates.len()), (Some("error"), 0));
        }
    }

    #[test]
    fn unseen_reactions_are_found_and_cleared_per_chat() {
        let demo = Demo::new();
        let start = demo.initial_updates();
        let counts = updates_of(&start, "updateChatUnreadReactionCount");
        assert!(counts.iter().any(|u| u["chat_id"] == 10 && u["unread_reaction_count"] == 1));
        // Announced after the chat itself, so the count isn't dropped.
        let chat = start.iter().position(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == 10).unwrap();
        let count = start.iter().position(|u| u["@type"] == "updateChatUnreadReactionCount" && u["chat_id"] == 10).unwrap();
        assert!(chat < count);

        let search = json!({"@type": "searchChatMessages", "chat_id": 10, "query": "", "from_message_id": 0, "offset": 0,
            "limit": 100, "filter": {"@type": "searchMessagesFilterUnreadReaction"}});
        let (found, _) = ask(&demo, search.clone());
        let found = found["messages"].as_array().unwrap().clone();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["is_outgoing"], true);
        // Another chat's reactions stay put.
        let (other, _) = ask(&demo, json!({"@type": "searchChatMessages", "chat_id": 20, "query": "", "from_message_id": 0,
            "offset": 0, "limit": 100, "filter": {"@type": "searchMessagesFilterUnreadReaction"}}));
        assert_eq!(other["messages"].as_array().map(Vec::len), Some(0));

        let (_, viewed) = ask(&demo, json!({"@type": "viewMessages", "chat_id": 10, "message_ids": [found[0]["id"]], "force_read": true}));
        let seen = updates_of(&viewed, "updateMessageUnreadReactions");
        assert_eq!((seen[0]["message_id"].clone(), seen[0]["unread_reaction_count"].as_i64()), (found[0]["id"].clone(), Some(0)));
        assert_eq!(ask(&demo, search).0["messages"].as_array().map(Vec::len), Some(0));
        let (_, read) = ask(&demo, json!({"@type": "readAllChatReactions", "chat_id": 10}));
        assert_eq!(read[0]["unread_reaction_count"], 0);
    }

    #[test]
    fn forum_reactions_are_counted_found_and_cleared_per_topic() {
        let forum = super::super::topics::FORUM;
        let demo = Demo::new();
        let start = demo.initial_updates();
        assert!(start.iter().any(|u| u["@type"] == "updateChatUnreadReactionCount" && u["chat_id"] == forum && u["unread_reaction_count"] == 1));
        let search = |topic: i64| json!({"@type": "searchChatMessages", "chat_id": forum, "query": "", "from_message_id": 0,
            "offset": 0, "limit": 100, "filter": {"@type": "searchMessagesFilterUnreadReaction"},
            "topic_id": {"@type": "messageTopicForum", "forum_topic_id": topic}});
        let found = |demo: &Demo, topic| ask(demo, search(topic)).0["messages"].as_array().map(Vec::len);
        assert_eq!((found(&demo, 5), found(&demo, 11)), (Some(1), Some(0)));
        let (bugs, _) = ask(&demo, json!({"@type": "getForumTopic", "chat_id": forum, "forum_topic_id": 5}));
        assert_eq!(bugs["unread_reaction_count"], 1);

        // Another topic, or one that doesn't exist, leaves Bug reports alone.
        let (_, design) = ask(&demo, json!({"@type": "readAllForumTopicReactions", "chat_id": forum, "forum_topic_id": 11}));
        assert!(design.is_empty());
        let (missing, _) = ask(&demo, json!({"@type": "readAllForumTopicReactions", "chat_id": forum, "forum_topic_id": 99}));
        assert_eq!(missing["@type"], "error");
        assert_eq!(found(&demo, 5), Some(1));

        let (_, read) = ask(&demo, json!({"@type": "readAllForumTopicReactions", "chat_id": forum, "forum_topic_id": 5}));
        assert_eq!(updates_of(&read, "updateMessageUnreadReactions")[0]["unread_reaction_count"], 0);
        let topic = updates_of(&read, "updateForumTopic");
        assert_eq!((topic.len(), topic[0]["forum_topic_id"].as_i64(), topic[0]["unread_reaction_count"].as_i64()), (1, Some(5), Some(0)));
        assert_eq!(found(&demo, 5), Some(0));
    }
}
