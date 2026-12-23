//! Demo-mode answers for forum topics: "Hotline Beta", a supergroup with
//! topics that the demo user owns, so every topic screen can be tried.
//!
//! Messages live in the demo history like any chat's. What describes the
//! topics themselves (names, colours, pins, read positions) is kept in the
//! history too, under `META` (a key no chat has), so every demo backend
//! keeps its own.

use serde_json::{Value, json};

use crate::{demo::LENT_HISTORY, util::now};

const ME: i64 = 1;
const STEP: i64 = 1_048_576;

/// The forum's chat id; its supergroup id is the same number.
pub const FORUM: i64 = 120;
const META: i64 = -FORUM;
const USERNAME: &str = "hotlinebeta";

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

fn ok() -> Value {
    json!({"@type": "ok"})
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

fn text(body: &str) -> Value {
    json!({"@type": "messageText", "text": {"@type": "formattedText", "text": body, "entities": []}})
}

fn forum_topic(topic: i64) -> Value {
    json!({"@type": "messageTopicForum", "forum_topic_id": topic})
}

fn message(id: i64, topic: i64, sender: i64, date: i64, content: Value) -> Value {
    json!({
        "@type": "message", "id": id, "chat_id": FORUM,
        "sender_id": {"@type": "messageSenderUser", "user_id": sender},
        "is_channel_post": false, "is_outgoing": sender == ME, "date": date, "edit_date": 0,
        "media_album_id": "0", "content": content, "topic_id": forum_topic(topic),
    })
}

fn meta(id: i64, name: &str, color: i64, creator: i64, pinned: i64, last_read: i64) -> Value {
    json!({
        "id": id, "name": name, "color": color, "general": id == 1, "closed": false, "hidden": false,
        "creator": creator, "pinned": pinned, "last_read": last_read * STEP, "muted": null,
    })
}

/// The forum's history and the description of its topics, for the demo's
/// history at start.
pub fn seed() -> Vec<(i64, Vec<Value>)> {
    let t = now();
    let (m, h, d) = (60, 3600, 86_400);
    let created = |n: i64, sender: i64, date: i64, name: &str, color: i64| {
        message(n * STEP, n, sender, date, json!({"@type": "messageForumTopicCreated", "name": name, "is_name_implicit": false,
            "icon": {"@type": "forumTopicIcon", "color": color, "custom_emoji_id": "0"}}))
    };
    let say = |n: i64, topic: i64, sender: i64, date: i64, body: &str| message(n * STEP, topic, sender, date, text(body));
    let mut mention = say(9, 5, 2, t - 3 * h, "@you seeing it too on an M1 Air.");
    mention["contains_unread_mention"] = json!(true);
    // Kenji's reaction in Bug reports hasn't been seen yet.
    let mut asked = say(7, 5, ME, t - 2 * d + 5 * m, "Can you send a screen recording? Which build?");
    super::reactions::mark_unread(&mut asked, "👍", 5);
    let messages = vec![
        say(1, 1, 4, t - 3 * d, "Welcome to the Hotline beta group! Topics keep things tidy: bugs, design, releases."),
        created(2, ME, t - 3 * d + h, "Announcements", 0xFB6F5F),
        say(3, 2, ME, t - 3 * d + h + m, "Beta 0.3 is out to everyone here. Builds are posted in Release notes."),
        message(4 * STEP, 2, ME, t - 3 * d + h + 2 * m, json!({"@type": "messageForumTopicIsClosedToggled", "is_closed": true})),
        created(5, 5, t - 2 * d, "Bug reports", 0x8EEE98),
        say(6, 5, 5, t - 2 * d + m, "Scrolling up in a long chat sometimes jumps by a page."),
        asked,
        say(8, 5, 5, t - 2 * d + 9 * m, "0.3.0. Recording coming soon."),
        mention,
        say(10, 5, 9, t - 2 * h, "Same here when the window is narrow."),
        created(11, 2, t - d - 5 * h, "Design", 0xCB86DB),
        say(12, 11, 2, t - d - 5 * h + m, "New icon drafts are up, three directions to pick from."),
        say(13, 11, 4, t - d - 4 * h, "The softer bubble corners are lovely."),
        created(14, ME, t - d - 3 * h, "Release notes", 0xFFD67E),
        say(15, 14, ME, t - d - 3 * h + m, "0.3.1: stickers and GIFs, chat folders, blocked users."),
        created(16, 3, t - d, "Off-topic", 0x6FB9F0),
        say(17, 16, 3, t - 6 * h, "Anyone going to the Rust meetup on Thursday?"),
        say(18, 16, 7, t - 5 * h, "I'll be there 🙋"),
        say(19, 1, 6, t - 20 * m, "Is there a Linux build planned?"),
    ];
    let mut design = meta(11, "Design", 0xCB86DB, 2, 0, 12);
    design["muted"] = json!(true);
    let mut announcements = meta(2, "Announcements", 0xFB6F5F, ME, 2, 4);
    announcements["closed"] = json!(true);
    let topics = vec![
        meta(1, "General", 0, 4, 0, 18),
        announcements,
        meta(5, "Bug reports", 0x8EEE98, 5, 0, 8),
        design,
        meta(14, "Release notes", 0xFFD67E, ME, 1, 15),
        meta(16, "Off-topic", 0x6FB9F0, 3, 0, 16),
    ];
    vec![(FORUM, messages), (META, topics)]
}

fn chat_object(last: Option<&Value>) -> Value {
    json!({
        "@type": "chat", "id": FORUM, "title": "Hotline Beta",
        "type": {"@type": "chatTypeSupergroup", "supergroup_id": FORUM, "is_channel": false},
        "accent_color_id": 1, "unread_count": 5, "unread_mention_count": 1,
        "last_read_inbox_message_id": 8 * STEP, "last_read_outbox_message_id": 15 * STEP,
        "notification_settings": {"use_default_mute_for": true, "mute_for": 0},
        "permissions": {"can_send_basic_messages": true, "can_pin_messages": false, "can_create_topics": true},
        "view_as_topics": true, "last_message": last,
        "positions": [{"list": {"@type": "chatListMain"}, "order": (int(&last.cloned().unwrap_or_default()["date"]) * 1000 + FORUM).to_string(), "is_pinned": false}],
    })
}

fn supergroup(forum: bool) -> Value {
    json!({"@type": "updateSupergroup", "supergroup": {
        "id": FORUM, "member_count": 312, "is_channel": false, "join_to_send_messages": true, "is_forum": forum,
        "has_forum_tabs": false, "has_forum_sidebar": false,
        "usernames": {"active_usernames": [USERNAME]}, "status": {"@type": "chatMemberStatusCreator", "is_member": true},
    }})
}

/// What announces the forum when the demo starts.
pub fn initial_updates() -> Vec<Value> {
    let last = seed().into_iter().find(|(id, _)| *id == FORUM).and_then(|(_, m)| m.last().cloned());
    vec![supergroup(true), json!({"@type": "updateNewChat", "chat": chat_object(last.as_ref())})]
}

// ---------------------------------------------------------------------------
// The forum as it stands
// ---------------------------------------------------------------------------

fn with_history<R>(f: impl FnOnce(&mut Vec<(i64, Vec<Value>)>) -> R) -> R {
    LENT_HISTORY.with_borrow_mut(f)
}

fn entry(history: &mut [(i64, Vec<Value>)], key: i64) -> Option<&mut Vec<Value>> {
    history.iter_mut().find(|(id, _)| *id == key).map(|(_, values)| values)
}

/// The forum's messages and topics, for a look or a change.
fn with_forum<R>(f: impl FnOnce(&mut Vec<Value>, &mut Vec<Value>) -> R) -> Option<R> {
    with_history(|history| {
        let mut messages = std::mem::take(entry(history, FORUM)?);
        let Some(topics) = entry(history, META) else {
            *entry(history, FORUM)? = messages;
            return None;
        };
        let result = f(&mut messages, topics);
        *entry(history, FORUM)? = messages;
        Some(result)
    })
}

fn topic_of(message: &Value) -> i64 {
    match int(&message["topic_id"]["forum_topic_id"]) {
        0 => 1,
        id => id,
    }
}

fn info(meta: &Value, messages: &[Value]) -> Value {
    let id = int(&meta["id"]);
    let created = messages.iter().find(|m| int(&m["id"]) == id * STEP).map(|m| int(&m["date"])).unwrap_or(0);
    json!({
        "@type": "forumTopicInfo", "chat_id": FORUM, "forum_topic_id": id, "name": meta["name"],
        "icon": {"@type": "forumTopicIcon", "color": meta["color"], "custom_emoji_id": "0"},
        "creation_date": created, "creator_id": {"@type": "messageSenderUser", "user_id": meta["creator"]},
        "is_general": meta["general"], "is_outgoing": int(&meta["creator"]) == ME,
        "is_closed": meta["closed"], "is_hidden": meta["hidden"], "is_name_implicit": false,
    })
}

fn settings(meta: &Value) -> Value {
    match meta["muted"].as_bool() {
        None => json!({"@type": "chatNotificationSettings", "use_default_mute_for": true, "mute_for": 0}),
        Some(muted) => json!({"@type": "chatNotificationSettings", "use_default_mute_for": false, "mute_for": if muted { 366 * 86_400 } else { 0 }}),
    }
}

fn topic(meta: &Value, messages: &[Value]) -> Value {
    let id = int(&meta["id"]);
    let read = int(&meta["last_read"]);
    let own: Vec<&Value> = messages.iter().filter(|m| topic_of(m) == id).collect();
    let last = own.last().copied().cloned();
    let unread = own.iter().filter(|m| !flag(&m["is_outgoing"]) && int(&m["id"]) > read).count();
    let mentions = own.iter().filter(|m| flag(&m["contains_unread_mention"])).count();
    let reactions = super::reactions::unread_count(own.iter().copied());
    let pinned = int(&meta["pinned"]);
    let order = if pinned > 0 { i64::MAX / 2 - pinned } else { last.as_ref().map(|m| int(&m["id"])).unwrap_or(0) };
    json!({
        "@type": "forumTopic", "info": info(meta, messages), "last_message": last, "order": order.to_string(),
        "is_pinned": pinned > 0, "unread_count": unread, "last_read_inbox_message_id": read,
        "last_read_outbox_message_id": own.iter().map(|m| int(&m["id"])).max().unwrap_or(0),
        "unread_mention_count": mentions, "unread_reaction_count": reactions, "unread_poll_vote_count": 0,
        "notification_settings": settings(meta), "draft_message": meta["draft"].clone(),
    })
}

fn topic_update(meta: &Value, messages: &[Value]) -> Value {
    let full = topic(meta, messages);
    json!({
        "@type": "updateForumTopic", "chat_id": FORUM, "forum_topic_id": meta["id"], "is_pinned": full["is_pinned"],
        "last_read_inbox_message_id": full["last_read_inbox_message_id"],
        "last_read_outbox_message_id": full["last_read_outbox_message_id"],
        "unread_mention_count": full["unread_mention_count"], "unread_reaction_count": full["unread_reaction_count"], "unread_poll_vote_count": 0,
        "notification_settings": full["notification_settings"], "draft_message": full["draft_message"],
    })
}

/// After reactions were seen: each message's update, then the topics they were in.
fn reactions_seen(mut seen: Vec<Value>, messages: &[Value], topics: &[Value]) -> Vec<Value> {
    let mut touched: Vec<i64> = Vec::new();
    for update in &seen {
        if let Some(topic) = messages.iter().find(|m| int(&m["id"]) == int(&update["message_id"])).map(topic_of)
            && !touched.contains(&topic)
        {
            touched.push(topic);
        }
    }
    seen.extend(topics.iter().filter(|t| touched.contains(&int(&t["id"]))).map(|meta| topic_update(meta, messages)));
    seen
}

/// Topics in list order: pinned ones as pinned, then the most recently active.
fn ordered(topics: &[Value], messages: &[Value]) -> Vec<Value> {
    let mut all: Vec<Value> = topics.iter().map(|meta| topic(meta, messages)).collect();
    all.sort_by(|a, b| {
        let pin = |t: &Value| int(&t["order"]);
        pin(b).cmp(&pin(a))
    });
    all
}

/// A service line in a topic, newer than everything in the forum.
fn service(messages: &mut Vec<Value>, topic: i64, content: Value) -> Value {
    let id = messages.iter().map(|m| int(&m["id"])).max().unwrap_or(0) + 1;
    let message = message(id, topic, ME, now(), content);
    messages.push(message.clone());
    message
}

fn news(message: &Value) -> Vec<Value> {
    vec![
        json!({"@type": "updateNewMessage", "message": message}),
        json!({"@type": "updateChatLastMessage", "chat_id": FORUM, "last_message": message, "positions": []}),
    ]
}

fn find_meta(topics: &mut [Value], id: i64) -> Option<&mut Value> {
    topics.iter_mut().find(|t| int(&t["id"]) == id)
}

/// Whether a request is about the demo forum.
fn about_forum(request: &Value) -> bool {
    int(&request["chat_id"]) == FORUM
        || int(&request["supergroup_id"]) == FORUM
        || request["username"].as_str().is_some_and(|name| name.trim_start_matches('@').eq_ignore_ascii_case(USERNAME))
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    if !about_forum(request) {
        return None;
    }
    let kind = request["@type"].as_str()?;
    let id = int(&request["forum_topic_id"]);
    let answer = with_forum(|messages, topics| -> Option<(Value, Vec<Value>)> {
        Some(match kind {
            "getChat" | "searchPublicChat" => (chat_object(messages.last()), vec![]),
            "getSupergroup" => (supergroup(true)["supergroup"].clone(), vec![]),
            "getSupergroupFullInfo" => (
                json!({"@type": "supergroupFullInfo", "description": "Testing Hotline before release. Be kind, file bugs.",
                       "member_count": 312, "administrator_count": 1, "can_get_members": true}),
                vec![],
            ),
            "getChatAdministrators" => (
                json!({"@type": "chatAdministrators", "administrators": [{"user_id": ME, "custom_title": "", "is_owner": true}]}),
                vec![],
            ),
            "getForumTopics" => {
                let query = request["query"].as_str().unwrap_or("").to_lowercase();
                let limit = int(&request["limit"]).clamp(1, 100) as usize;
                let after = int(&request["offset_forum_topic_id"]);
                let all: Vec<Value> = ordered(topics, messages)
                    .into_iter()
                    .filter(|t| t["info"]["name"].as_str().unwrap_or("").to_lowercase().contains(&query))
                    .collect();
                let start = if after == 0 {
                    0
                } else {
                    all.iter().position(|t| int(&t["info"]["forum_topic_id"]) == after).map(|ix| ix + 1).unwrap_or(all.len())
                };
                let page: Vec<Value> = all.iter().skip(start).take(limit).cloned().collect();
                let more = start + page.len() < all.len();
                let tail = page.last().filter(|_| more);
                (
                    json!({
                        "@type": "forumTopics", "total_count": all.len(), "topics": page,
                        "next_offset_date": tail.map(|t| int(&t["last_message"]["date"])).unwrap_or(0),
                        "next_offset_message_id": tail.map(|t| int(&t["last_message"]["id"])).unwrap_or(0),
                        "next_offset_forum_topic_id": tail.map(|t| int(&t["info"]["forum_topic_id"])).unwrap_or(0),
                    }),
                    vec![],
                )
            }
            "getForumTopic" => match topics.iter().find(|t| int(&t["id"]) == id) {
                Some(meta) => (topic(meta, messages), vec![]),
                None => (failure("TOPIC_ID_INVALID"), vec![]),
            },
            "getForumTopicHistory" => {
                let from = int(&request["from_message_id"]);
                let offset = int(&request["offset"]);
                let limit = int(&request["limit"]).clamp(1, 100) as usize;
                let mut own: Vec<&Value> = messages.iter().filter(|m| topic_of(m) == id).collect();
                own.reverse();
                let base = if from == 0 { 0 } else { own.iter().position(|m| int(&m["id"]) <= from).unwrap_or(own.len()) as i64 };
                let start = (base + offset).max(0) as usize;
                let page: Vec<Value> = own.into_iter().skip(start).take(limit).cloned().collect();
                (json!({"@type": "messages", "total_count": page.len(), "messages": page}), vec![])
            }
            "getMessage" => {
                let message_id = int(&request["message_id"]);
                match messages.iter().find(|m| int(&m["id"]) == message_id) {
                    Some(message) => (message.clone(), vec![]),
                    None => (failure("Message not found"), vec![]),
                }
            }
            "searchChatMessages" => {
                let Some(found) = super::search::search_chat(messages, request) else { return None };
                (found, vec![])
            }
            "pinChatMessage" | "unpinChatMessage" => {
                let message_id = int(&request["message_id"]);
                let pinned = kind == "pinChatMessage";
                let message = messages.iter_mut().find(|m| int(&m["id"]) == message_id)?;
                message["is_pinned"] = json!(pinned);
                (ok(), vec![json!({"@type": "updateMessageIsPinned", "chat_id": FORUM, "message_id": message_id, "is_pinned": pinned})])
            }
            "viewMessages" => {
                let ids: Vec<i64> = request["message_ids"].as_array().into_iter().flatten().map(int).collect();
                // Seeing a reaction to one of ours marks it seen, in its own topic.
                let seen = super::reactions::clear(FORUM, messages, Some(&ids));
                let mut updates = Vec::new();
                for meta in topics.iter_mut() {
                    let topic_id = int(&meta["id"]);
                    let newest = messages.iter().filter(|m| topic_of(m) == topic_id && ids.contains(&int(&m["id"]))).map(|m| int(&m["id"])).max();
                    if let Some(newest) = newest.filter(|n| *n > int(&meta["last_read"])) {
                        meta["last_read"] = json!(newest);
                        for message in messages.iter_mut().filter(|m| topic_of(m) == topic_id && int(&m["id"]) <= newest) {
                            message["contains_unread_mention"] = json!(false);
                        }
                        updates.push(topic_update(meta, messages));
                    }
                }
                let moved: Vec<Value> = updates.iter().map(|u| u["forum_topic_id"].clone()).collect();
                let seen = reactions_seen(seen, messages, topics);
                updates.extend(seen.into_iter().filter(|u| u["@type"] != "updateForumTopic" || !moved.contains(&u["forum_topic_id"])));
                (ok(), updates)
            }
            "readAllChatReactions" | "readAllForumTopicReactions" => {
                let only = (kind == "readAllForumTopicReactions").then_some(id);
                if only.is_some_and(|id| !topics.iter().any(|t| int(&t["id"]) == id)) {
                    return None;
                }
                let ids: Vec<i64> = messages.iter().filter(|m| only.is_none_or(|id| topic_of(m) == id)).map(|m| int(&m["id"])).collect();
                let seen = super::reactions::clear(FORUM, messages, Some(&ids));
                let mut updates = reactions_seen(seen, messages, topics);
                if only.is_none() {
                    updates.push(json!({"@type": "updateChatUnreadReactionCount", "chat_id": FORUM, "unread_reaction_count": 0}));
                }
                (ok(), updates)
            }
            "createForumTopic" => {
                let name = request["name"].as_str().unwrap_or("").trim().to_string();
                if name.is_empty() {
                    return Some((failure("TOPIC_TITLE_EMPTY"), vec![]));
                }
                let color = int(&request["icon"]["color"]);
                let new_id = messages.iter().map(|m| int(&m["id"])).max().unwrap_or(0) + 1;
                let content = json!({"@type": "messageForumTopicCreated", "name": name, "is_name_implicit": false,
                    "icon": {"@type": "forumTopicIcon", "color": color, "custom_emoji_id": "0"}});
                let created = message(new_id, new_id, ME, now(), content);
                messages.push(created.clone());
                let mut meta = meta(new_id, &name, color, ME, 0, 0);
                meta["last_read"] = json!(new_id);
                topics.push(meta.clone());
                let info = info(&meta, messages);
                let mut updates = vec![json!({"@type": "updateForumTopicInfo", "info": info})];
                updates.extend(news(&created));
                (info, updates)
            }
            "editForumTopic" => {
                let name = request["name"].as_str().unwrap_or("").trim().to_string();
                if name.is_empty() {
                    return Some((failure("TOPIC_TITLE_EMPTY"), vec![]));
                }
                let meta = find_meta(topics, id)?;
                meta["name"] = json!(name);
                let meta = meta.clone();
                let line = service(messages, id, json!({"@type": "messageForumTopicEdited", "name": name,
                    "edit_icon_custom_emoji_id": false, "icon_custom_emoji_id": "0"}));
                let mut updates = vec![json!({"@type": "updateForumTopicInfo", "info": info(&meta, messages)})];
                updates.extend(news(&line));
                (ok(), updates)
            }
            "toggleForumTopicIsClosed" => {
                let closed = flag(&request["is_closed"]);
                let meta = find_meta(topics, id).filter(|m| !flag(&m["general"]))?;
                meta["closed"] = json!(closed);
                let meta = meta.clone();
                let line = service(messages, id, json!({"@type": "messageForumTopicIsClosedToggled", "is_closed": closed}));
                let mut updates = vec![json!({"@type": "updateForumTopicInfo", "info": info(&meta, messages)})];
                updates.extend(news(&line));
                (ok(), updates)
            }
            "toggleGeneralForumTopicIsHidden" => {
                let hidden = flag(&request["is_hidden"]);
                let meta = find_meta(topics, 1)?;
                meta["hidden"] = json!(hidden);
                let meta = meta.clone();
                let line = service(messages, 1, json!({"@type": "messageForumTopicIsHiddenToggled", "is_hidden": hidden}));
                let mut updates = vec![json!({"@type": "updateForumTopicInfo", "info": info(&meta, messages)})];
                updates.extend(news(&line));
                (ok(), updates)
            }
            "toggleForumTopicIsPinned" => {
                let pin = flag(&request["is_pinned"]);
                let top = topics.iter().map(|t| int(&t["pinned"])).max().unwrap_or(0);
                let meta = find_meta(topics, id)?;
                meta["pinned"] = json!(if pin { top + 1 } else { 0 });
                let meta = meta.clone();
                (ok(), vec![topic_update(&meta, messages)])
            }
            "setPinnedForumTopics" => {
                let order: Vec<i64> = request["forum_topic_ids"].as_array().into_iter().flatten().map(int).collect();
                for meta in topics.iter_mut() {
                    let rank = order.iter().position(|id| *id == int(&meta["id"])).map(|ix| ix as i64 + 1).unwrap_or(0);
                    meta["pinned"] = json!(rank);
                }
                (ok(), topics.iter().map(|meta| topic_update(meta, messages)).collect())
            }
            "setForumTopicNotificationSettings" => {
                let settings = &request["notification_settings"];
                let muted = (!flag(&settings["use_default_mute_for"])).then(|| int(&settings["mute_for"]) > 0);
                let meta = find_meta(topics, id)?;
                meta["muted"] = json!(muted);
                let meta = meta.clone();
                (ok(), vec![topic_update(&meta, messages)])
            }
            "setChatDraftMessage" if request["topic_id"]["@type"] == "messageTopicForum" => {
                let topic_id = int(&request["topic_id"]["forum_topic_id"]);
                let meta = find_meta(topics, topic_id)?;
                meta["draft"] = request["draft_message"].clone();
                let meta = meta.clone();
                (ok(), vec![topic_update(&meta, messages)])
            }
            "deleteForumTopic" => {
                if id == 1 {
                    return Some((failure("TOPIC_DELETE_FORBIDDEN"), vec![]));
                }
                find_meta(topics, id)?;
                topics.retain(|t| int(&t["id"]) != id);
                let gone: Vec<i64> = messages.iter().filter(|m| topic_of(m) == id).map(|m| int(&m["id"])).collect();
                messages.retain(|m| topic_of(m) != id);
                let mut updates = vec![json!({"@type": "updateDeleteMessages", "chat_id": FORUM, "message_ids": gone,
                    "is_permanent": true, "from_cache": false})];
                if let Some(last) = messages.last() {
                    updates.push(json!({"@type": "updateChatLastMessage", "chat_id": FORUM, "last_message": last, "positions": []}));
                }
                (ok(), updates)
            }
            "getForumTopicLink" => {
                find_meta(topics, id)?;
                (json!({"@type": "messageLink", "link": format!("https://t.me/{USERNAME}/{id}"), "is_public": true}), vec![])
            }
            "getForumTopicDefaultIcons" => (json!({"@type": "stickers", "stickers": []}), vec![]),
            "toggleSupergroupIsForum" => {
                let on = flag(&request["is_forum"]);
                (ok(), vec![supergroup(on)])
            }
            "sendChatAction" | "openChat" | "closeChat" => (ok(), vec![]),
            _ => return None,
        })
    });
    match answer {
        Some(Some(answer)) => Some(answer),
        // A topic that doesn't exist.
        Some(None) if id != 0 => Some((failure("TOPIC_ID_INVALID"), vec![])),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{demo::Demo, ui::topics_logic as logic};

    fn ask(demo: &Demo, request: Value) -> (Value, Vec<Value>) {
        let (response, updates) = demo.handle(&request);
        assert_ne!(response["@type"], "error", "{request} failed: {response}");
        (response, updates)
    }

    fn list(demo: &Demo) -> Vec<logic::Topic> {
        let (page, _) = ask(demo, logic::list_request(FORUM, "", logic::Next::default()));
        page["topics"].as_array().unwrap().iter().map(logic::parse_topic).collect()
    }

    fn names(demo: &Demo) -> Vec<String> {
        list(demo).iter().map(|t| t.name.to_string()).collect()
    }

    fn history(demo: &Demo, topic: i32) -> Vec<Value> {
        let request = crate::ui::convo_logic::thread_history(FORUM, topic as i64, topic, 0, 0, 50);
        let (page, _) = ask(demo, request);
        page["messages"].as_array().cloned().unwrap()
    }

    #[test]
    fn the_forum_is_announced_with_topics_on() {
        let updates = initial_updates();
        assert_eq!(updates[0]["supergroup"]["is_forum"], true);
        assert_eq!(updates[1]["chat"]["id"], FORUM);
        assert_eq!(updates[1]["chat"]["last_message"]["topic_id"]["forum_topic_id"], 1);
    }

    #[test]
    fn topics_list_pinned_first_with_counts() {
        let demo = Demo::new();
        let topics = list(&demo);
        let names: Vec<&str> = topics.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(&names[..2], ["Release notes", "Announcements"]);
        assert_eq!(names.len(), 6);
        let bugs = topics.iter().find(|t| t.name.as_ref() == "Bug reports").unwrap();
        assert_eq!((bugs.unread, bugs.mentions, bugs.mine), (2, 1, false));
        let announcements = topics.iter().find(|t| t.id == 2).unwrap();
        assert!(announcements.closed && announcements.pinned && announcements.mine);
        let general = topics.iter().find(|t| t.general).unwrap();
        assert_eq!(general.id, logic::GENERAL);
        assert_eq!(topics.iter().find(|t| t.name.as_ref() == "Design").unwrap().muted, Some(true));
        // The UI's own order agrees with the server's.
        let mut sorted = topics.clone();
        logic::sort(&mut sorted);
        assert_eq!(sorted.iter().map(|t| t.id).collect::<Vec<_>>(), topics.iter().map(|t| t.id).collect::<Vec<_>>());
    }

    #[test]
    fn paging_and_search() {
        let demo = Demo::new();
        let mut request = logic::list_request(FORUM, "", logic::Next::default());
        request["limit"] = json!(4);
        let (first, _) = ask(&demo, request.clone());
        let next = logic::Next::parse(&first).expect("more to come");
        assert_eq!(first["topics"].as_array().unwrap().len(), 4);
        let mut second = logic::list_request(FORUM, "", next);
        second["limit"] = json!(4);
        let (rest, _) = ask(&demo, second);
        assert_eq!(rest["topics"].as_array().unwrap().len(), 2);
        assert_eq!(logic::Next::parse(&rest), None);
        let (found, _) = ask(&demo, logic::list_request(FORUM, "bug", logic::Next::default()));
        assert_eq!(found["topics"][0]["info"]["name"], "Bug reports");
    }

    #[test]
    fn each_topic_has_its_own_history_and_sends_land_in_it() {
        let demo = Demo::new();
        let bugs = history(&demo, 5);
        assert!(bugs.iter().all(|m| m["topic_id"]["forum_topic_id"] == 5));
        assert_eq!(bugs.len(), 6);
        // Paging from the oldest loaded goes further back, from a message around it.
        let oldest = bugs.last().unwrap()["id"].as_i64().unwrap();
        let (around, _) = ask(&demo, crate::ui::convo_logic::thread_history(FORUM, 5, 5, 8 * STEP, -2, 4));
        assert!(around["messages"].as_array().unwrap().iter().any(|m| m["id"] == 8 * STEP));
        assert_eq!(oldest, 5 * STEP);

        let mut send = json!({"@type": "sendMessage", "chat_id": FORUM,
            "input_message_content": {"@type": "inputMessageText", "text": {"text": "On it"}}});
        send["topic_id"] = crate::ui::convo_logic::thread_topic(5, 5);
        let (sent, updates) = ask(&demo, send);
        assert_eq!(sent["topic_id"]["forum_topic_id"], 5);
        assert_eq!(updates[0]["@type"], "updateNewMessage");
        assert_eq!(history(&demo, 5)[0]["id"], sent["id"]);
        assert!(history(&demo, 16).iter().all(|m| m["id"] != sent["id"]));
    }

    #[test]
    fn reading_a_topic_clears_only_that_topic() {
        let demo = Demo::new();
        let ids: Vec<i64> = history(&demo, 5).iter().map(|m| m["id"].as_i64().unwrap()).collect();
        let (_, updates) = ask(&demo, json!({"@type": "viewMessages", "chat_id": FORUM, "message_ids": ids,
            "source": {"@type": "messageSourceForumTopicHistory"}, "force_read": true}));
        let changed: Vec<&Value> = updates.iter().filter(|u| u["@type"] == "updateForumTopic").collect();
        assert_eq!(changed.len(), 1);
        assert_eq!(changed[0]["forum_topic_id"], 5);
        // Kenji's reaction there was seen too, and the topic says so.
        assert_eq!(changed[0]["unread_reaction_count"], 0);
        assert!(updates.iter().any(|u| u["@type"] == "updateMessageUnreadReactions" && u["unread_reaction_count"] == 0));
        let topics = list(&demo);
        assert_eq!(topics.iter().find(|t| t.id == 5).map(|t| (t.unread, t.mentions)), Some((0, 0)));
        assert_eq!(topics.iter().find(|t| t.id == 16).map(|t| t.unread), Some(2));
    }

    #[test]
    fn creating_renaming_closing_and_deleting() {
        let demo = Demo::new();
        let (info, updates) = ask(&demo, logic::create_request(FORUM, "Plans", logic::COLORS[3]));
        let id = info["forum_topic_id"].as_i64().unwrap() as i32;
        assert_eq!(updates[0]["@type"], "updateForumTopicInfo");
        assert_eq!(updates[1]["message"]["content"]["@type"], "messageForumTopicCreated");
        assert!(names(&demo).contains(&"Plans".to_string()));

        let (_, updates) = ask(&demo, logic::rename_request(FORUM, id, "Roadmap"));
        assert_eq!(updates[0]["info"]["name"], "Roadmap");
        let (_, updates) = ask(&demo, logic::close_request(FORUM, id, true));
        assert_eq!(updates[0]["info"]["is_closed"], true);
        assert_eq!(updates[1]["message"]["topic_id"]["forum_topic_id"], id);
        let (_, updates) = ask(&demo, logic::mute_request(FORUM, id, true));
        assert_eq!(updates[0]["notification_settings"]["use_default_mute_for"], false);
        let (link, _) = ask(&demo, logic::link_request(FORUM, id));
        assert_eq!(link["link"], format!("https://t.me/hotlinebeta/{id}"));
        let (_, updates) = ask(&demo, logic::draft_request(FORUM, id, json!({"@type": "formattedText", "text": "later"}), 1));
        assert_eq!(updates[0]["draft_message"]["content"]["text"]["text"], "later");

        let (_, updates) = ask(&demo, logic::delete_request(FORUM, id));
        assert_eq!(updates[0]["@type"], "updateDeleteMessages");
        assert!(!names(&demo).contains(&"Roadmap".to_string()));
        assert_eq!(demo.handle(&logic::delete_request(FORUM, logic::GENERAL)).0["@type"], "error");
        assert_eq!(demo.handle(&logic::rename_request(FORUM, 999, "x")).0["@type"], "error");
    }

    #[test]
    fn pins_order_and_general_hiding() {
        let demo = Demo::new();
        ask(&demo, logic::pin_request(FORUM, 16, true));
        let pinned: Vec<i32> = list(&demo).iter().filter(|t| t.pinned).map(|t| t.id).collect();
        assert_eq!(pinned, vec![14, 2, 16]);
        let order = logic::reorder_pinned(&list(&demo), 16, true).unwrap();
        ask(&demo, logic::set_pinned_request(FORUM, &order));
        let pinned: Vec<i32> = list(&demo).iter().filter(|t| t.pinned).map(|t| t.id).collect();
        assert_eq!(pinned, vec![14, 16, 2]);
        ask(&demo, logic::pin_request(FORUM, 14, false));
        assert!(!list(&demo).iter().find(|t| t.id == 14).unwrap().pinned);

        let (_, updates) = ask(&demo, logic::hide_general_request(FORUM, true));
        assert_eq!(updates[0]["info"]["is_hidden"], true);
        let topics = list(&demo);
        assert_eq!(logic::shown(&topics, false).len(), topics.len() - 1);
    }

    #[test]
    fn a_message_tells_its_topic_and_links_resolve_the_forum() {
        let demo = Demo::new();
        let (message, _) = ask(&demo, json!({"@type": "getMessage", "chat_id": FORUM, "message_id": 9 * STEP}));
        assert_eq!(logic::topic_of(&message), Some(5));
        let (chat, _) = ask(&demo, json!({"@type": "searchPublicChat", "username": "hotlinebeta"}));
        assert_eq!(chat["id"], FORUM);
        let (pins, _) = ask(&demo, json!({"@type": "pinChatMessage", "chat_id": FORUM, "message_id": 15 * STEP}));
        assert_eq!(pins["@type"], "ok");
        let (found, _) = ask(&demo, json!({"@type": "searchChatMessages", "chat_id": FORUM, "topic_id": crate::ui::convo_logic::thread_topic(0, 14),
            "filter": {"@type": "searchMessagesFilterPinned"}}));
        assert_eq!(found["messages"].as_array().unwrap().len(), 1);
        let (found, _) = ask(&demo, json!({"@type": "searchChatMessages", "chat_id": FORUM, "topic_id": crate::ui::convo_logic::thread_topic(0, 5),
            "filter": {"@type": "searchMessagesFilterPinned"}}));
        assert!(found["messages"].as_array().unwrap().is_empty());
        let (_, updates) = ask(&demo, logic::forum_request(FORUM, false, false, false));
        assert_eq!(updates[0]["supergroup"]["is_forum"], false);
    }
}
