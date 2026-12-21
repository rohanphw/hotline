//! Demo-mode answers for the requests made by `src/ui/convo.rs`: joining,
//! pinning, forwarding, mentions, links, comment threads, delete options.
//!
//! The extra chats these features need (a public channel that isn't joined,
//! a channel's discussion group, a group behind an invite link) are added to
//! the demo's history the first time something refers to them.

use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{Value, json};

use crate::{demo::LENT_HISTORY, util::now};

const ME: i64 = 1;
const STEP: i64 = 1_048_576;

/// The demo group, its channel, the channel's discussion group, a public
/// channel we haven't joined, and a group reached through an invite link.
const GROUP: i64 = 20;
const CHANNEL: i64 = 30;
const FAMILY: i64 = 50;
const DISCUSSION: i64 = 60;
const PUBLIC_CHANNEL: i64 = 70;
const INVITED: i64 = 80;
const INVITE_HASH: &str = "HallwayTrack24";

/// (user, first name, last name, username)
const PEOPLE: [(i64, &str, &str, &str); 8] = [
    (2, "Maya", "Okafor", "maya"),
    (3, "Tomás", "Rivera", "tomás"),
    (4, "Ingrid", "Solberg", "ingrid"),
    (5, "Kenji", "Watanabe", "kenji"),
    (6, "Amara", "Diallo", ""),
    (7, "Leo", "Brandt", "leo"),
    (8, "Mum", "", "mum"),
    (9, "Priya", "Nair", "priya"),
];

/// Ids for messages created here; well clear of the core demo's own counter.
static NEXT_ID: AtomicI64 = AtomicI64::new(5000);

fn next_id() -> i64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed) * STEP
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

pub(super) fn matches_query(message: &Value, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    let content = &message["content"];
    let fields = [
        content["text"]["text"].as_str(),
        content["caption"]["text"].as_str(),
        content["document"]["file_name"].as_str(),
        content["audio"]["title"].as_str(),
        content["audio"]["performer"].as_str(),
        content["audio"]["file_name"].as_str(),
        content["video"]["file_name"].as_str(),
        content["link_preview"]["title"].as_str(),
        content["link_preview"]["url"].as_str(),
        content["voice_note"]["speech_recognition_result"]["text"].as_str(),
        content["poll"]["question"]["text"].as_str(),
    ];
    fields.into_iter().flatten().any(|text| text.to_lowercase().contains(&query))
}

fn text(body: &str) -> Value {
    json!({"@type": "messageText", "text": {"@type": "formattedText", "text": body, "entities": []}})
}

/// A message; sender 0 means the chat itself (a channel post).
fn message(id: i64, chat: i64, sender: i64, date: i64, content: Value) -> Value {
    let sender_id = if sender == 0 {
        json!({"@type": "messageSenderChat", "chat_id": chat})
    } else {
        json!({"@type": "messageSenderUser", "user_id": sender})
    };
    json!({
        "@type": "message", "id": id, "chat_id": chat, "sender_id": sender_id,
        "is_channel_post": sender == 0, "is_outgoing": sender == ME, "date": date, "edit_date": 0,
        "media_album_id": "0", "content": content,
    })
}

fn supergroup(id: i64, members: i64, status: &str, channel: bool, username: &str, join_to_send: bool) -> Value {
    let usernames: Vec<&str> = if username.is_empty() { vec![] } else { vec![username] };
    json!({"@type": "updateSupergroup", "supergroup": {
        "id": id, "member_count": members, "is_channel": channel, "join_to_send_messages": join_to_send,
        "usernames": {"active_usernames": usernames}, "status": {"@type": status},
    }})
}

fn main_position(chat_id: i64) -> Value {
    json!({"list": {"@type": "chatListMain"}, "order": (now() * 1000 + chat_id).to_string(), "is_pinned": false})
}

fn new_chat(id: i64, title: &str, kind: Value, accent: i64, last: Option<&Value>, listed: bool) -> Value {
    let last_id = last.map(|m| m["id"].as_i64().unwrap_or(0)).unwrap_or(0);
    json!({"@type": "updateNewChat", "chat": {
        "id": id, "title": title, "type": kind, "accent_color_id": accent,
        "unread_count": 0, "unread_mention_count": 0,
        "last_read_inbox_message_id": last_id, "last_read_outbox_message_id": last_id,
        "notification_settings": {"use_default_mute_for": false, "mute_for": 0},
        "last_message": last, "positions": if listed { json!([main_position(id)]) } else { json!([]) },
    }})
}

fn supergroup_type(id: i64, channel: bool) -> Value {
    json!({"@type": "chatTypeSupergroup", "supergroup_id": id, "is_channel": channel})
}

/// Run `f` on the demo's message history.
fn with_history<R>(f: impl FnOnce(&mut Vec<(i64, Vec<Value>)>) -> R) -> R {
    LENT_HISTORY.with_borrow_mut(f)
}

fn messages_of(history: &mut Vec<(i64, Vec<Value>)>, chat: i64) -> Option<&mut Vec<Value>> {
    history.iter_mut().find(|(id, _)| *id == chat).map(|(_, messages)| messages)
}

/// Make sure the extra chats exist; returns the updates that announce them
/// the first time.
fn seed() -> Vec<Value> {
    with_history(|history| {
        if history.iter().any(|(id, _)| *id == DISCUSSION) {
            return Vec::new();
        }
        let t = now();
        let (m, h, d) = (60, 3600, 86_400);

        // The discussion group holds a copy of each channel post, and the
        // comments are replies in that post's thread.
        let posts: Vec<Value> = messages_of(history, CHANNEL).cloned().unwrap_or_default();
        let comment = |id: i64, post: i64, sender: i64, date: i64, body: &str| {
            let mut v = message(id * STEP, DISCUSSION, sender, date, text(body));
            v["topic_id"] = json!({"@type": "messageTopicThread", "message_thread_id": post * STEP});
            v["reply_to"] = json!({"@type": "messageReplyToMessage", "chat_id": DISCUSSION, "message_id": post * STEP});
            v
        };
        let mut discussion: Vec<Value> = posts
            .iter()
            .map(|post| {
                let mut copy = post.clone();
                copy["chat_id"] = json!(DISCUSSION);
                copy["sender_id"] = json!({"@type": "messageSenderChat", "chat_id": CHANNEL});
                copy["topic_id"] = json!({"@type": "messageTopicThread", "message_thread_id": post["id"]});
                copy["forward_info"] = json!({"origin": {"@type": "messageOriginChannel", "chat_id": CHANNEL, "message_id": post["id"]}});
                copy
            })
            .collect();
        discussion.extend([
            comment(11, 1, 2, t - 2 * d + 20 * m, "The diagnostics panel is a gift. Found a slow query in five minutes."),
            comment(12, 1, 5, t - 2 * d + 50 * m, "Binary went from 41 MB to 28 MB on our build. Nice work."),
            comment(13, 1, 4, t - 2 * d + 2 * h, "Thanks both! Sync numbers for large workspaces are coming next week."),
            comment(14, 3, 7, t - 5 * h, "Appreciate the candour. Will the canary gate apply to config-only pushes too?"),
            comment(15, 3, 5, t - 5 * h + 12 * m, "Yes, every push goes through it now, config included."),
        ]);
        discussion.sort_by_key(|m| m["id"].as_i64().unwrap_or(0));

        let photos = vec![
            message(STEP, PUBLIC_CHANNEL, 0, t - 6 * d, text("Blue hour on the canal, shot from the east bridge.")),
            message(2 * STEP, PUBLIC_CHANNEL, 0, t - 4 * d, text("This week's theme: reflections. Send yours with the tag #mirror.")),
            message(3 * STEP, PUBLIC_CHANNEL, 0, t - 2 * d, text("Meetup recap: forty people, three projectors, one very patient venue.")),
            message(4 * STEP, PUBLIC_CHANNEL, 0, t - 9 * h, text("Print sale opens Friday at noon. Small run, numbered.")),
        ];

        let updates = vec![
            supergroup(DISCUSSION, 3120, "chatMemberStatusLeft", false, "", false),
            supergroup(PUBLIC_CHANNEL, 9_840, "chatMemberStatusLeft", true, "canalstreet", true),
            new_chat(DISCUSSION, "Lattice Engineering Chat", supergroup_type(DISCUSSION, false), 5, discussion.last(), false),
            new_chat(PUBLIC_CHANNEL, "Canal Street Photography", supergroup_type(PUBLIC_CHANNEL, true), 1, photos.last(), false),
        ];
        history.push((DISCUSSION, discussion));
        history.push((PUBLIC_CHANNEL, photos));
        updates
    })
}

/// The private chat with a user, creating an empty one if there is none yet.
fn private_chat(user_id: i64) -> (i64, Vec<Value>) {
    let chat_id = match user_id {
        ME => ME,
        2 => 10,
        7 => 40,
        other => 100 + other,
    };
    let updates = with_history(|history| {
        if history.iter().any(|(id, _)| *id == chat_id) {
            return Vec::new();
        }
        let Some((_, first, last, _)) = PEOPLE.iter().find(|(id, ..)| *id == user_id) else { return Vec::new() };
        history.push((chat_id, Vec::new()));
        let title = format!("{first} {last}");
        vec![new_chat(chat_id, title.trim(), json!({"@type": "chatTypePrivate", "user_id": user_id}), user_id % 7, None, false)]
    });
    (chat_id, updates)
}

fn chat_object(id: i64) -> Value {
    json!({"@type": "chat", "id": id})
}

/// The group behind the demo invite link; joining creates it.
fn join_invited() -> Vec<Value> {
    with_history(|history| {
        if history.iter().any(|(id, _)| *id == INVITED) {
            return Vec::new();
        }
        let t = now();
        let mut joined = message(next_id(), INVITED, ME, t, json!({"@type": "messageChatJoinByLink"}));
        joined["is_outgoing"] = json!(false);
        let messages = vec![
            message(STEP, INVITED, 3, t - 3 * 3600, text("Moved the hallway track here so the main group stays on topic.")),
            message(2 * STEP, INVITED, 6, t - 2 * 3600, text("Reading list from Thursday is in the pinned doc. Add yours!")),
            joined,
        ];
        let updates = vec![
            supergroup(INVITED, 87, "chatMemberStatusMember", false, "", true),
            new_chat(INVITED, "Hallway Track", supergroup_type(INVITED, false), 4, messages.last(), true),
        ];
        history.push((INVITED, messages));
        updates
    })
}

/// Our standing in a demo chat, for message properties.
#[derive(PartialEq)]
enum Standing {
    Private,
    Basic,
    Admin,
    Member,
    Channel,
}

fn standing(chat: i64) -> Standing {
    match chat {
        GROUP => Standing::Admin,
        FAMILY => Standing::Basic,
        CHANNEL | PUBLIC_CHANNEL => Standing::Channel,
        DISCUSSION | INVITED => Standing::Member,
        _ => Standing::Private,
    }
}

fn last_message_updates(chat: i64, message: &Value) -> Vec<Value> {
    // Chats that aren't in the list (a discussion group) stay out of it.
    let positions = if chat == DISCUSSION { json!([]) } else { json!([main_position(chat)]) };
    vec![
        json!({"@type": "updateNewMessage", "message": message}),
        json!({"@type": "updateChatLastMessage", "chat_id": chat, "last_message": message, "positions": positions}),
    ]
}

fn added_reactions(message: &Value, request: &Value, date: i64) -> Value {
    let mut users = [3, 4, 5, 6, 9, 2, 7, 8].into_iter();
    let mut rows = Vec::new();
    for reaction in message["interaction_info"]["reactions"]["reactions"].as_array().into_iter().flatten() {
        let count = reaction["total_count"].as_u64().unwrap_or(0) as usize;
        let mine = (reaction["is_chosen"] == true).then_some(ME);
        for id in mine.into_iter().chain(users.by_ref()).take(count) {
            if request["reaction_type"].is_null() || request["reaction_type"] == reaction["type"] {
                rows.push(json!({"@type": "addedReaction", "type": reaction["type"], "date": (date + 120 - id).min(now()),
                    "sender_id": {"@type": "messageSenderUser", "user_id": id}}));
            }
        }
    }
    let offset = request["offset"].as_str().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0).min(rows.len());
    let limit = request["limit"].as_u64().unwrap_or(100) as usize;
    let end = offset.saturating_add(limit).min(rows.len());
    let next = if end < rows.len() { end.to_string() } else { String::new() };
    json!({"@type": "addedReactions", "total_count": rows.len(), "reactions": &rows[offset..end], "next_offset": next})
}

/// Answer `request` if it belongs to this area: (response, follow-up updates).
pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let ok = json!({"@type": "ok"});
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    let message_id = request["message_id"].as_i64().unwrap_or(0);
    Some(match request["@type"].as_str()? {
        // -- finding and joining ------------------------------------------
        "searchPublicChats" => {
            let query = request["query"].as_str().unwrap_or("").trim().trim_start_matches('@').to_lowercase();
            let hit = query.len() >= 3
                && ["canal street photography", "canalstreet", "photography", "street"].iter().any(|name| name.starts_with(&query));
            let ids: Vec<i64> = if hit { vec![PUBLIC_CHANNEL] } else { vec![] };
            (json!({"@type": "chats", "total_count": ids.len(), "chat_ids": ids}), if hit { seed() } else { vec![] })
        }
        "searchPublicChat" => {
            let username = request["username"].as_str().unwrap_or("").trim_start_matches('@').to_lowercase();
            match username.as_str() {
                "canalstreet" => (chat_object(PUBLIC_CHANNEL), seed()),
                "rustmacdevs" => (chat_object(GROUP), vec![]),
                "latticeeng" => (chat_object(CHANNEL), vec![]),
                "you" => (chat_object(ME), vec![]),
                name => match PEOPLE.iter().find(|(_, _, _, username)| !username.is_empty() && *username == name) {
                    Some((user_id, ..)) => {
                        let (chat, updates) = private_chat(*user_id);
                        (chat_object(chat), updates)
                    }
                    None => (failure("USERNAME_NOT_OCCUPIED"), vec![]),
                },
            }
        }
        "joinChat" => {
            let update = match chat_id {
                PUBLIC_CHANNEL => supergroup(PUBLIC_CHANNEL, 9_841, "chatMemberStatusMember", true, "canalstreet", true),
                DISCUSSION => supergroup(DISCUSSION, 3121, "chatMemberStatusMember", false, "", false),
                _ => return Some((failure("CHANNEL_PRIVATE"), vec![])),
            };
            (ok, vec![update, json!({"@type": "updateChatPosition", "chat_id": chat_id, "position": main_position(chat_id)})])
        }
        "checkChatInviteLink" => {
            if !request["invite_link"].as_str().unwrap_or("").ends_with(INVITE_HASH) {
                return Some((failure("INVITE_HASH_EXPIRED"), vec![]));
            }
            let joined = with_history(|history| history.iter().any(|(id, _)| *id == INVITED));
            (
                json!({
                    "@type": "chatInviteLinkInfo", "chat_id": if joined { INVITED } else { 0 }, "accessible_for": 0,
                    "type": {"@type": "inviteLinkChatTypeSupergroup"}, "title": "Hallway Track", "accent_color_id": 4,
                    "description": "Where the meetup conversations continue. Bring questions, leave with a reading list.",
                    "member_count": 86, "member_user_ids": [3, 6], "creates_join_request": false, "is_public": false,
                }),
                vec![],
            )
        }
        "joinChatByInviteLink" => {
            if !request["invite_link"].as_str().unwrap_or("").ends_with(INVITE_HASH) {
                return Some((failure("INVITE_HASH_EXPIRED"), vec![]));
            }
            (chat_object(INVITED), join_invited())
        }
        "deleteChatHistory" => {
            let gone = json!({"list": {"@type": "chatListMain"}, "order": "0", "is_pinned": false});
            (ok, vec![json!({"@type": "updateChatPosition", "chat_id": chat_id, "position": gone})])
        }
        "createPrivateChat" => {
            let (chat, updates) = private_chat(request["user_id"].as_i64().unwrap_or(0));
            (chat_object(chat), updates)
        }
        "getMessageLinkInfo" => (failure("CHANNEL_PRIVATE"), vec![]),
        "getMessageLink" => {
            let found = with_history(|history| messages_of(history, chat_id).is_some_and(|m| m.iter().any(|m| m["id"] == message_id)));
            if !found {
                return Some((failure("Message not found"), vec![]));
            }
            let n = message_id / STEP;
            let (link, is_public) = match chat_id {
                CHANNEL => (format!("https://t.me/demo/latticeeng/{n}"), true),
                GROUP => (format!("https://t.me/demo/rustmacdevs/{n}"), true),
                _ => (format!("https://t.me/demo/c/{chat_id}/{n}"), false),
            };
            let link = if request["for_album"] == true { format!("{link}?album=1") } else { link };
            (json!({"@type": "messageLink", "link": link, "is_public": is_public}), vec![])
        }
        "translateMessageText" => {
            let found = with_history(|history| messages_of(history, chat_id).and_then(|m| m.iter().find(|m| m["id"] == message_id).cloned()));
            let Some(found) = found else { return Some((failure("Message not found"), vec![])) };
            let source = found["content"]["text"]["text"]
                .as_str()
                .or_else(|| found["content"]["caption"]["text"].as_str())
                .unwrap_or("");
            if source.is_empty() {
                return Some((failure("Message has no text"), vec![]));
            }
            let lang = request["to_language_code"].as_str().unwrap_or("en");
            (
                json!({"@type": "formattedText", "text": format!("Demo translation ({lang}): {source}"), "entities": []}),
                vec![],
            )
        }
        // Report walks option steps: reasons, then optional text, then ok. Nothing is sent.
        "reportChat" => {
            let option = request["option_id"].as_str().unwrap_or("");
            let text = request["text"].as_str().unwrap_or("");
            let answer = if option.is_empty() {
                json!({
                    "@type": "reportChatResultOptionRequired",
                    "title": "Demo report: choose a reason",
                    "options": [
                        {"@type": "reportOption", "id": "demo-spam", "text": "Demo: spam"},
                        {"@type": "reportOption", "id": "demo-other", "text": "Demo: something else"},
                    ],
                })
            } else if option == "demo-other" && text.is_empty() {
                json!({"@type": "reportChatResultTextRequired", "option_id": "demo-other", "is_optional": false})
            } else if option == "demo-spam" || option == "demo-other" {
                json!({"@type": "reportChatResultOk"})
            } else {
                return Some((failure("OPTION_INVALID"), vec![]));
            };
            (answer, vec![])
        }
        "openChat" if chat_id == GROUP || chat_id == INVITED => {
            let online = if chat_id == GROUP { 37 } else { 9 };
            (ok, vec![json!({"@type": "updateChatOnlineMemberCount", "chat_id": chat_id, "online_member_count": online})])
        }

        // -- members ------------------------------------------------------
        "searchChatMembers" => {
            let members: &[i64] = match chat_id {
                GROUP => &[4, 3, 5, 6, 2, 9],
                FAMILY => &[8, 9],
                DISCUSSION => &[2, 4, 5, 7],
                INVITED => &[3, 6],
                _ => &[],
            };
            let query = request["query"].as_str().unwrap_or("").to_lowercase();
            let found: Vec<Value> = members
                .iter()
                .filter_map(|id| PEOPLE.iter().find(|(user, ..)| user == id))
                .filter(|(_, first, last, username)| {
                    [first, last, username].iter().any(|name| name.to_lowercase().starts_with(&query))
                })
                .map(|(id, ..)| {
                    json!({"@type": "chatMember", "member_id": {"@type": "messageSenderUser", "user_id": id},
                           "status": {"@type": "chatMemberStatusMember"}})
                })
                .collect();
            (json!({"@type": "chatMembers", "total_count": found.len(), "members": found}), vec![])
        }
        "getChatAdministrators" => {
            let admin = |user: i64, title: &str, owner: bool| {
                json!({"@type": "chatAdministrator", "user_id": user, "custom_title": title, "is_owner": owner, "can_be_edited": false})
            };
            let administrators = match chat_id {
                GROUP => vec![admin(4, "organizer", true), admin(3, "", false), admin(ME, "", false)],
                FAMILY => vec![admin(8, "", true)],
                INVITED => vec![admin(3, "", true)],
                _ => vec![],
            };
            (json!({"@type": "chatAdministrators", "administrators": administrators}), vec![])
        }

        // -- pinned messages, mentions, and shared media ------------------
        "searchChatMessages" => {
            let messages = with_history(|history| messages_of(history, chat_id).cloned().unwrap_or_default());
            let Some(found) = super::search::search_chat(&messages, request) else { return None };
            (found, vec![])
        }
        "pinChatMessage" | "unpinChatMessage" => {
            let pin = request["@type"] == "pinChatMessage";
            let found = with_history(|history| {
                let messages = messages_of(history, chat_id)?;
                let target = messages.iter_mut().find(|m| m["id"] == message_id)?;
                target["is_pinned"] = json!(pin);
                // Pinning leaves a service line, as Telegram does.
                let note = pin.then(|| {
                    let sender = if standing(chat_id) == Standing::Channel { 0 } else { ME };
                    let note = message(next_id(), chat_id, sender, now(), json!({"@type": "messagePinMessage", "message_id": message_id}));
                    messages.push(note.clone());
                    note
                });
                Some(note)
            });
            let Some(note) = found else { return Some((failure("Message not found"), vec![])) };
            let mut updates = vec![json!({"@type": "updateMessageIsPinned", "chat_id": chat_id, "message_id": message_id, "is_pinned": pin})];
            if let Some(note) = note {
                updates.extend(last_message_updates(chat_id, &note));
            }
            (ok, updates)
        }
        "readAllChatMentions" => {
            with_history(|history| {
                for message in messages_of(history, chat_id).into_iter().flatten() {
                    if message["contains_unread_mention"] == true {
                        message["contains_unread_mention"] = json!(false);
                    }
                }
            });
            (ok, vec![json!({"@type": "updateChatUnreadMentionCount", "chat_id": chat_id, "unread_mention_count": 0})])
        }

        // -- forwarding and deleting --------------------------------------
        "forwardMessages" => {
            let from = request["from_chat_id"].as_i64().unwrap_or(0);
            let ids = request["message_ids"].as_array().cloned().unwrap_or_default();
            let copies: Vec<Value> = with_history(|history| {
                let originals: Vec<Value> = messages_of(history, from)
                    .map(|messages| messages.iter().filter(|m| ids.contains(&m["id"])).cloned().collect())
                    .unwrap_or_default();
                let copies: Vec<Value> = originals
                    .iter()
                    .map(|original| {
                        // A forward of a forward keeps pointing at the first author.
                        let origin = if original["forward_info"]["origin"].is_object() {
                            original["forward_info"]["origin"].clone()
                        } else if original["sender_id"]["@type"] == "messageSenderChat" {
                            json!({"@type": "messageOriginChannel", "chat_id": original["sender_id"]["chat_id"], "message_id": original["id"]})
                        } else {
                            json!({"@type": "messageOriginUser", "sender_user_id": original["sender_id"]["user_id"]})
                        };
                        let mut content = original["content"].clone();
                        if request["remove_caption"] == true && content["caption"].is_object() {
                            content["caption"] = json!({"@type": "formattedText", "text": "", "entities": []});
                        }
                        let mut copy = message(next_id(), chat_id, ME, now(), content);
                        // A copy is a new message; a forward keeps the original author.
                        if request["send_copy"] != true {
                            copy["forward_info"] = json!({"@type": "messageForwardInfo", "origin": origin, "date": original["date"]});
                        }
                        copy
                    })
                    .collect();
                if messages_of(history, chat_id).is_none() {
                    history.push((chat_id, Vec::new()));
                }
                if let Some(messages) = messages_of(history, chat_id) {
                    messages.extend(copies.iter().cloned());
                }
                copies
            });
            if copies.is_empty() {
                return Some((failure("Message not found"), vec![]));
            }
            let updates = copies.iter().flat_map(|copy| last_message_updates(chat_id, copy)).collect();
            (json!({"@type": "messages", "total_count": copies.len(), "messages": copies}), updates)
        }
        "getMessageProperties" | "getMessageReadDate" | "getMessageViewers" | "getMessageAddedReactions" => {
            let found = with_history(|history| messages_of(history, chat_id).and_then(|m| m.iter().find(|m| m["id"] == message_id).cloned()));
            let Some(found) = found else { return Some((failure("Message not found"), vec![])) };
            let outgoing = found["is_outgoing"] == true;
            let can_get_read_date = outgoing && chat_id == 10 && message_id <= 9 * STEP;
            let can_get_viewers = outgoing && chat_id == GROUP && message_id == 6 * STEP;
            let date = found["date"].as_i64().unwrap_or(0);
            match request["@type"].as_str()? {
                "getMessageReadDate" if can_get_read_date => {
                    return Some((json!({"@type": "messageReadDateRead", "read_date": date + 25}), vec![]));
                }
                "getMessageViewers" if can_get_viewers => {
                    let viewers = [6, 5, 4, 3].map(|id: i64| json!({"@type": "messageViewer", "user_id": id, "view_date": date + id * 10}));
                    return Some((json!({"@type": "messageViewers", "viewers": viewers}), vec![]));
                }
                "getMessageAddedReactions" if found["interaction_info"]["reactions"]["can_get_added_reactions"] == true => {
                    return Some((added_reactions(&found, request, date), vec![]));
                }
                "getMessageProperties" => {}
                _ => return Some((failure("Unavailable for this message"), vec![])),
            }
            let kind = found["content"]["@type"].as_str().unwrap_or("");
            let service = !matches!(
                kind,
                "messageText" | "messageDocument" | "messagePhoto" | "messagePoll" | "messageVoiceNote" | "messageVideo"
            );
            let standing = standing(chat_id);
            let personal = matches!(standing, Standing::Private | Standing::Basic);
            (
                json!({
                    "@type": "messageProperties",
                    "can_get_read_date": can_get_read_date,
                    "can_get_viewers": can_get_viewers,
                    "can_be_edited": outgoing && (kind == "messageText" || found["content"]["caption"].is_object()),
                    "can_be_forwarded": !service,
                    "can_be_copied": true,
                    "can_be_saved": true,
                    "can_be_replied": true,
                    "can_be_pinned": !service && (personal || standing == Standing::Admin),
                    "can_be_deleted_only_for_self": personal,
                    "can_be_deleted_for_all_users": outgoing || standing == Standing::Private || standing == Standing::Admin,
                    "can_get_message_thread": chat_id == CHANNEL,
                    "can_edit_scheduling_state": found["scheduling_state"].is_object(),
                    "can_get_link": !service && matches!(chat_id, GROUP | CHANNEL),
                    "can_report_chat": !outgoing && !service && matches!(chat_id, GROUP | CHANNEL),
                }),
                vec![],
            )
        }
        "deleteChatMessagesBySender" => {
            let sender = request["sender_id"]["user_id"].as_i64().unwrap_or(0);
            let removed: Vec<Value> = with_history(|history| {
                let Some(messages) = messages_of(history, chat_id) else { return Vec::new() };
                let from_sender = |m: &Value| m["sender_id"]["user_id"].as_i64() == Some(sender);
                let ids = messages.iter().filter(|m| from_sender(m)).map(|m| m["id"].clone()).collect();
                messages.retain(|m| !from_sender(m));
                ids
            });
            (ok, vec![json!({"@type": "updateDeleteMessages", "chat_id": chat_id, "message_ids": removed, "is_permanent": true, "from_cache": false})])
        }

        // -- comment threads ----------------------------------------------
        "getMessageThread" => {
            if chat_id != CHANNEL {
                return Some((failure("MSG_ID_INVALID"), vec![]));
            }
            let updates = seed();
            // The copy of the post in the discussion group has the post's id.
            let root = with_history(|history| messages_of(history, DISCUSSION).and_then(|m| m.iter().find(|m| m["id"] == message_id).cloned()));
            let Some(root) = root else { return Some((failure("MSG_ID_INVALID"), updates)) };
            (
                json!({
                    "@type": "messageThreadInfo", "chat_id": DISCUSSION, "message_thread_id": message_id,
                    "reply_info": root["interaction_info"]["reply_info"], "unread_message_count": 0, "messages": [root],
                }),
                updates,
            )
        }
        "getMessageThreadHistory" => {
            let from = request["from_message_id"].as_i64().unwrap_or(0);
            let newer = request["offset"].as_i64().unwrap_or(0) < 0;
            let found: Vec<Value> = with_history(|history| {
                messages_of(history, chat_id)
                    .map(|messages| {
                        messages
                            .iter()
                            .rev()
                            .filter(|m| m["topic_id"]["message_thread_id"] == message_id && m["id"] != message_id)
                            .filter(|m| {
                                let id = m["id"].as_i64().unwrap_or(0);
                                from == 0 || if newer { id >= from } else { id < from }
                            })
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default()
            });
            (json!({"@type": "messages", "total_count": found.len(), "messages": found}), vec![])
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;

    fn ask(demo: &Demo, request: Value) -> (Value, Vec<Value>) {
        let (response, updates) = demo.handle(&request);
        assert_ne!(response["@type"], "error", "{request} failed: {response}");
        (response, updates)
    }

    fn history(demo: &Demo, chat: i64) -> Vec<Value> {
        let (page, _) = ask(demo, json!({"@type": "getChatHistory", "chat_id": chat, "from_message_id": 0, "offset": 0, "limit": 50}));
        page["messages"].as_array().cloned().unwrap()
    }

    fn pinned(demo: &Demo, chat: i64) -> Vec<i64> {
        let (found, _) = ask(demo, json!({
            "@type": "searchChatMessages", "chat_id": chat, "query": "", "from_message_id": 0, "offset": 0, "limit": 50,
            "filter": {"@type": "searchMessagesFilterPinned"},
        }));
        assert_eq!(found["@type"], "foundChatMessages");
        found["messages"].as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap()).collect()
    }

    #[test]
    fn public_channel_is_found_and_joined() {
        let demo = Demo::new();
        let (found, updates) = ask(&demo, json!({"@type": "searchPublicChats", "query": "canal"}));
        assert_eq!(found["chat_ids"], json!([PUBLIC_CHANNEL]));
        // The chat and its membership are announced before the answer is used.
        assert!(updates.iter().any(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == PUBLIC_CHANNEL));
        let status = updates.iter().find(|u| u["@type"] == "updateSupergroup" && u["supergroup"]["id"] == PUBLIC_CHANNEL).unwrap();
        assert_eq!(status["supergroup"]["status"]["@type"], "chatMemberStatusLeft");
        // Announced once only.
        let (_, again) = ask(&demo, json!({"@type": "searchPublicChats", "query": "canal"}));
        assert!(again.is_empty());
        assert_eq!(history(&demo, PUBLIC_CHANNEL).len(), 4);

        let (_, joined) = ask(&demo, json!({"@type": "joinChat", "chat_id": PUBLIC_CHANNEL}));
        assert_eq!(joined[0]["supergroup"]["status"]["@type"], "chatMemberStatusMember");
        assert_eq!(joined[1]["@type"], "updateChatPosition");

        let (chat, _) = ask(&demo, json!({"@type": "searchPublicChat", "username": "canalstreet"}));
        assert_eq!(chat["id"], PUBLIC_CHANNEL);
        let (missing, _) = demo.handle(&json!({"@type": "searchPublicChat", "username": "nobodyhere"}));
        assert_eq!(missing["@type"], "error");
        let (_, left) = ask(&demo, json!({"@type": "deleteChatHistory", "chat_id": PUBLIC_CHANNEL, "remove_from_chat_list": true, "revoke": false}));
        assert_eq!(left[0]["position"]["order"], "0");
    }

    #[test]
    fn pinning_and_unpinning() {
        let demo = Demo::new();
        assert_eq!(pinned(&demo, GROUP), vec![9 * STEP, 5 * STEP]);
        let (_, updates) = ask(&demo, json!({
            "@type": "pinChatMessage", "chat_id": GROUP, "message_id": 3 * STEP, "disable_notification": true, "only_for_self": false,
        }));
        assert_eq!(updates[0], json!({"@type": "updateMessageIsPinned", "chat_id": GROUP, "message_id": 3 * STEP, "is_pinned": true}));
        // A service line records it.
        assert_eq!(updates[1]["message"]["content"], json!({"@type": "messagePinMessage", "message_id": 3 * STEP}));
        assert_eq!(pinned(&demo, GROUP), vec![9 * STEP, 5 * STEP, 3 * STEP]);
        ask(&demo, json!({"@type": "unpinChatMessage", "chat_id": GROUP, "message_id": 9 * STEP}));
        assert_eq!(pinned(&demo, GROUP), vec![5 * STEP, 3 * STEP]);
    }

    #[test]
    fn mentions_members_and_administrators() {
        let demo = Demo::new();
        let unread = json!({
            "@type": "searchChatMessages", "chat_id": GROUP, "query": "", "from_message_id": 0, "offset": 0, "limit": 100,
            "filter": {"@type": "searchMessagesFilterUnreadMention"},
        });
        let (found, _) = ask(&demo, unread.clone());
        assert_eq!(found["messages"][0]["id"], 10 * STEP);
        let (_, updates) = ask(&demo, json!({"@type": "readAllChatMentions", "chat_id": GROUP}));
        assert_eq!(updates[0]["unread_mention_count"], 0);
        assert_eq!(ask(&demo, unread).0["total_count"], 0);

        // Through the backend the shapes are right...
        let (found, _) = ask(&demo, json!({"@type": "searchChatMembers", "chat_id": GROUP, "query": "", "limit": 12}));
        assert_eq!(found["@type"], "chatMembers");
        let (admins, _) = ask(&demo, json!({"@type": "getChatAdministrators", "chat_id": GROUP}));
        assert_eq!(admins["@type"], "chatAdministrators");

        // ...and this area's own answers have the people the UI shows.
        let members = |query: &str| -> Vec<i64> {
            let (found, _) = handle(&json!({"@type": "searchChatMembers", "chat_id": GROUP, "query": query, "limit": 12})).unwrap();
            found["members"].as_array().unwrap().iter().map(|m| m["member_id"]["user_id"].as_i64().unwrap()).collect()
        };
        assert_eq!(members(""), vec![4, 3, 5, 6, 2, 9]);
        assert_eq!(members("am"), vec![6]);
        assert_eq!(members("TOM"), vec![3]);
        assert!(members("zz").is_empty());
        let (admins, _) = handle(&json!({"@type": "getChatAdministrators", "chat_id": GROUP})).unwrap();
        assert_eq!(admins["administrators"][0]["custom_title"], "organizer");
        assert_eq!(admins["administrators"][0]["is_owner"], true);
    }

    #[test]
    fn forwarding_between_chats() {
        let demo = Demo::new();
        let before = history(&demo, ME).len();
        let (sent, updates) = ask(&demo, json!({
            "@type": "forwardMessages", "chat_id": ME, "from_chat_id": GROUP, "message_ids": [3 * STEP],
            "send_copy": false, "remove_caption": false,
        }));
        assert_eq!(sent["messages"][0]["forward_info"]["origin"], json!({"@type": "messageOriginUser", "sender_user_id": 4}));
        assert_eq!(sent["messages"][0]["chat_id"], ME);
        assert_eq!(updates[0]["@type"], "updateNewMessage");
        assert_eq!(history(&demo, ME).len(), before + 1);
        // A channel post keeps a link back to the post.
        let (post, _) = ask(&demo, json!({
            "@type": "forwardMessages", "chat_id": 10, "from_chat_id": CHANNEL, "message_ids": [2 * STEP],
            "send_copy": false, "remove_caption": false,
        }));
        assert_eq!(
            post["messages"][0]["forward_info"]["origin"],
            json!({"@type": "messageOriginChannel", "chat_id": CHANNEL, "message_id": 2 * STEP})
        );
        let (missing, _) = demo.handle(&json!({"@type": "forwardMessages", "chat_id": ME, "from_chat_id": GROUP, "message_ids": [777]}));
        assert_eq!(missing["@type"], "error");
    }

    #[test]
    fn receipts_follow_message_permissions() {
        let demo = Demo::new();
        let get = |kind: &str, chat: i64, id: i64| demo.handle(&json!({"@type": kind, "chat_id": chat, "message_id": id * STEP})).0;
        assert_eq!(get("getMessageProperties", 10, 9)["can_get_read_date"], true);
        assert_eq!(get("getMessageReadDate", 10, 9)["@type"], "messageReadDateRead");
        assert_eq!(get("getMessageReadDate", 10, 10)["@type"], "error");
        assert_eq!(get("getMessageProperties", GROUP, 6)["can_get_viewers"], true);
        assert_eq!(get("getMessageViewers", GROUP, 6)["viewers"][0]["user_id"], 6);
        assert_eq!(get("getMessageViewers", GROUP, 5)["@type"], "error");
        assert_eq!(get("getMessageAddedReactions", 10, 7)["@type"], "error");
        assert_eq!(get("getMessageAddedReactions", GROUP, 6)["total_count"], 3);
        let mut request = json!({"@type": "removeMessageReaction", "chat_id": GROUP, "message_id": 5 * STEP,
            "reaction_type": {"@type": "reactionTypeEmoji", "emoji": "👍"}});
        ask(&demo, request.clone());
        request["@type"] = json!("getMessageAddedReactions");
        let rows = ask(&demo, request).0;
        assert_eq!(rows["total_count"], 2);
        assert_eq!(rows["reactions"][0]["sender_id"]["user_id"], 7);
    }

    #[test]
    fn a_caption_is_edited_in_place() {
        let demo = Demo::new();
        let (sent, _) = ask(&demo, json!({"@type": "sendMessage", "chat_id": 10, "input_message_content": {
            "@type": "inputMessagePhoto",
            "photo": {"@type": "inputPhoto", "photo": {"@type": "inputFileLocal", "path": "a.jpg"}, "width": 4, "height": 3},
            "caption": {"@type": "formattedText", "text": "old"},
        }}));
        let id = sent["id"].as_i64().unwrap();
        let props = |message: i64| ask(&demo, json!({"@type": "getMessageProperties", "chat_id": 10, "message_id": message})).0;
        assert_eq!(props(id)["can_be_edited"], true);
        // Someone else's captioned file.
        assert_eq!(props(8 * STEP)["can_be_edited"], false);

        let caption = json!({"@type": "formattedText", "text": "new"});
        let (edited, updates) = ask(&demo, json!({
            "@type": "editMessageCaption", "chat_id": 10, "message_id": id,
            "caption": caption, "show_caption_above_media": true,
        }));
        assert_eq!(updates[0]["@type"], "updateMessageContent");
        assert_eq!(updates[1]["@type"], "updateMessageEdited");
        let stored = history(&demo, 10).into_iter().find(|m| m["id"] == id).unwrap();
        assert!(stored["edit_date"].as_i64().unwrap() > 0);
        for content in [&edited["content"], &updates[0]["new_content"], &stored["content"]] {
            assert_eq!(content["@type"], "messagePhoto");
            assert_eq!(content["caption"], caption);
            assert_eq!(content["show_caption_above_media"], true);
            assert_eq!(content["photo"]["sizes"][0]["width"], 4);
        }
        // A text message has no caption to edit.
        let refused = demo.handle(&json!({"@type": "editMessageCaption", "chat_id": 10, "message_id": 2 * STEP, "caption": caption}));
        assert_eq!(refused.0["@type"], "error");
    }

    #[test]
    fn message_properties_and_deleting() {
        let demo = Demo::new();
        let props = |chat: i64, message: i64| ask(&demo, json!({"@type": "getMessageProperties", "chat_id": chat, "message_id": message * STEP})).0;
        // Someone else's message in a group we administer.
        let theirs = props(GROUP, 3);
        assert_eq!(theirs["can_be_edited"], false);
        assert_eq!(theirs["can_be_pinned"], true);
        assert_eq!(theirs["can_be_deleted_for_all_users"], true);
        assert_eq!(theirs["can_be_deleted_only_for_self"], false);
        // Our own message in a private chat: both ways of deleting.
        let ours = props(10, 2);
        assert_eq!(ours["can_be_edited"], true);
        assert_eq!(ours["can_be_deleted_for_all_users"], true);
        assert_eq!(ours["can_be_deleted_only_for_self"], true);
        // A channel post can be forwarded but not pinned or deleted by a subscriber.
        let post = props(CHANNEL, 1);
        assert_eq!(post["can_be_forwarded"], true);
        assert_eq!(post["can_be_pinned"], false);
        assert_eq!(post["can_be_deleted_for_all_users"], false);

        let (_, updates) = ask(&demo, json!({
            "@type": "deleteChatMessagesBySender", "chat_id": GROUP, "sender_id": {"@type": "messageSenderUser", "user_id": 4},
        }));
        assert_eq!(updates[0]["message_ids"], json!([3 * STEP, 4 * STEP, 9 * STEP]));
        assert!(history(&demo, GROUP).iter().all(|m| m["sender_id"]["user_id"] != 4));
    }

    #[test]
    fn comment_threads() {
        let demo = Demo::new();
        let (thread, updates) = ask(&demo, json!({"@type": "getMessageThread", "chat_id": CHANNEL, "message_id": STEP}));
        assert_eq!(thread["chat_id"], DISCUSSION);
        assert_eq!(thread["message_thread_id"], STEP);
        assert_eq!(thread["messages"][0]["sender_id"]["chat_id"], CHANNEL);
        assert!(updates.iter().any(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == DISCUSSION));

        let page = |from: i64, offset: i64| -> Vec<i64> {
            let (found, _) = ask(&demo, json!({
                "@type": "getMessageThreadHistory", "chat_id": DISCUSSION, "message_id": STEP,
                "from_message_id": from, "offset": offset, "limit": 50,
            }));
            found["messages"].as_array().unwrap().iter().map(|m| m["id"].as_i64().unwrap()).collect()
        };
        assert_eq!(page(0, 0), vec![13 * STEP, 12 * STEP, 11 * STEP]);
        assert!(page(11 * STEP, 0).is_empty());
        assert_eq!(page(12 * STEP, -49), vec![13 * STEP, 12 * STEP]);

        // A comment sent into the thread is filed under it.
        let (sent, _) = ask(&demo, json!({
            "@type": "sendMessage", "chat_id": DISCUSSION,
            "topic_id": {"@type": "messageTopicThread", "message_thread_id": STEP},
            "reply_to": {"@type": "inputMessageReplyToMessage", "message_id": STEP},
            "input_message_content": {"@type": "inputMessageText", "text": {"@type": "formattedText", "text": "Congrats!"}},
        }));
        assert_eq!(sent["topic_id"]["message_thread_id"], STEP);
        assert_eq!(page(0, 0).len(), 4);
        // Other posts' threads are separate.
        let (other, _) = ask(&demo, json!({
            "@type": "getMessageThreadHistory", "chat_id": DISCUSSION, "message_id": 3 * STEP, "from_message_id": 0, "offset": 0, "limit": 50,
        }));
        assert_eq!(other["messages"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn invite_links_and_profiles() {
        let demo = Demo::new();
        let link = format!("https://t.me/+{INVITE_HASH}");
        let (info, _) = ask(&demo, json!({"@type": "checkChatInviteLink", "invite_link": link}));
        assert_eq!(info["title"], "Hallway Track");
        assert_eq!(info["chat_id"], 0);
        let (chat, updates) = ask(&demo, json!({"@type": "joinChatByInviteLink", "invite_link": link}));
        assert_eq!(chat["id"], INVITED);
        assert!(updates.iter().any(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == INVITED));
        // Now a member: the link leads straight to the chat.
        let (info, _) = ask(&demo, json!({"@type": "checkChatInviteLink", "invite_link": link}));
        assert_eq!(info["chat_id"], INVITED);
        assert_eq!(history(&demo, INVITED).len(), 3);
        let (expired, _) = demo.handle(&json!({"@type": "checkChatInviteLink", "invite_link": "https://t.me/+gone"}));
        assert_eq!(expired["message"], "INVITE_HASH_EXPIRED");

        // Existing private chats are reused; new ones are created empty.
        assert_eq!(ask(&demo, json!({"@type": "createPrivateChat", "user_id": 2, "force": false})).0["id"], 10);
        let (created, updates) = ask(&demo, json!({"@type": "createPrivateChat", "user_id": 3, "force": false}));
        assert_eq!(created["id"], 103);
        assert_eq!(updates[0]["chat"]["type"]["user_id"], 3);
        assert!(history(&demo, 103).is_empty());

        ask(&demo, json!({"@type": "openChat", "chat_id": GROUP}));
        let (_, online) = handle(&json!({"@type": "openChat", "chat_id": GROUP})).unwrap();
        assert_eq!(online[0]["online_member_count"], 37);
        let (missing, _) = demo.handle(&json!({"@type": "getMessageLinkInfo", "url": "https://t.me/c/1/2"}));
        assert_eq!(missing["@type"], "error");
    }

    #[test]
    fn scheduled_text_and_media_stay_queued_per_demo() {
        let demo = Demo::new();
        let other = Demo::new();
        let before = history(&demo, 10).len();
        let at = json!({"@type": "messageSchedulingStateSendAtDate", "send_date": 1_900_000_000, "repeat_period": 0});
        let (queued, updates) = ask(&demo, json!({
            "@type": "sendMessage", "chat_id": 10,
            "input_message_content": {"@type": "inputMessageText", "text": {"@type": "formattedText", "text": "later"}},
            "options": {"@type": "messageSendOptions", "scheduling_state": at},
        }));
        assert_eq!(queued["scheduling_state"], at);
        assert_eq!(updates[0]["@type"], "updateNewMessage");
        assert_eq!(updates.len(), 1);
        assert_eq!(history(&demo, 10).len(), before);
        let (media, _) = ask(&demo, json!({
            "@type": "sendMessage", "chat_id": 10,
            "input_message_content": {"@type": "inputMessagePhoto", "caption": {"@type": "formattedText", "text": "pic"},
                "photo": {"@type": "inputPhoto", "photo": {"@type": "inputFileLocal", "path": "later.jpg"}, "width": 8, "height": 5}},
            "options": {"@type": "messageSendOptions", "scheduling_state": {"@type": "messageSchedulingStateSendWhenOnline"}},
        }));
        assert_eq!(media["content"]["@type"], "messagePhoto");
        let (queue, _) = ask(&demo, json!({"@type": "getChatScheduledMessages", "chat_id": 10}));
        assert_eq!(queue["total_count"], 2);
        let id = queued["id"].as_i64().unwrap();
        assert_eq!(ask(&demo, json!({"@type": "getMessageProperties", "chat_id": 10, "message_id": id})).0["can_edit_scheduling_state"], true);
        let later = json!({"@type": "messageSchedulingStateSendAtDate", "send_date": 1_900_000_100, "repeat_period": 0});
        ask(&demo, json!({"@type": "editMessageSchedulingState", "chat_id": 10, "message_id": id, "scheduling_state": later}));
        assert_eq!(ask(&demo, json!({"@type": "getChatScheduledMessages", "chat_id": 10})).0["messages"][0]["scheduling_state"], later);
        let (_, sent) = ask(&demo, json!({"@type": "editMessageSchedulingState", "chat_id": 10, "message_id": id, "scheduling_state": null}));
        assert_eq!(sent[0]["@type"], "updateMessageSendSucceeded");
        assert!(sent[0]["message"].get("scheduling_state").is_none());
        assert_eq!(history(&demo, 10).len(), before + 1);
        ask(&demo, json!({"@type": "deleteMessages", "chat_id": 10, "message_ids": [media["id"]]}));
        assert_eq!(ask(&demo, json!({"@type": "getChatScheduledMessages", "chat_id": 10})).0["total_count"], 0);
        assert_eq!(ask(&other, json!({"@type": "getChatScheduledMessages", "chat_id": 10})).0["total_count"], 0);
    }

    #[test]
    fn forward_copy_drops_author_and_caption() {
        let demo = Demo::new();
        let (sent, _) = ask(&demo, json!({"@type": "sendMessage", "chat_id": GROUP, "input_message_content": {
            "@type": "inputMessagePhoto",
            "photo": {"@type": "inputPhoto", "photo": {"@type": "inputFileLocal", "path": "a.jpg"}, "width": 4, "height": 3},
            "caption": {"@type": "formattedText", "text": "keep me"},
        }}));
        let (copied, _) = ask(&demo, json!({
            "@type": "forwardMessages", "chat_id": ME, "from_chat_id": GROUP, "message_ids": [sent["id"]],
            "send_copy": true, "remove_caption": true,
        }));
        assert!(copied["messages"][0].get("forward_info").is_none());
        assert_eq!(copied["messages"][0]["content"]["caption"]["text"], "");
        assert_eq!(copied["messages"][0]["content"]["photo"]["sizes"][0]["width"], 4);
    }

    #[test]
    fn translate_link_and_report_stay_offline() {
        let demo = Demo::new();
        let (sent, _) = ask(&demo, json!({"@type": "sendMessage", "chat_id": GROUP, "input_message_content": {
            "@type": "inputMessageText", "text": {"@type": "formattedText", "text": "Hello queue"},
        }}));
        let id = sent["id"].as_i64().unwrap();
        let (translated, _) = ask(&demo, json!({
            "@type": "translateMessageText", "chat_id": GROUP, "message_id": id, "to_language_code": "es",
        }));
        assert_eq!(translated["text"], "Demo translation (es): Hello queue");
        let (link, _) = ask(&demo, json!({"@type": "getMessageLink", "chat_id": GROUP, "message_id": id, "for_album": false}));
        assert_eq!(link["@type"], "messageLink");
        assert_eq!(link["is_public"], true);
        assert!(link["link"].as_str().unwrap().starts_with("https://t.me/demo/rustmacdevs/"));
        let props = ask(&demo, json!({"@type": "getMessageProperties", "chat_id": GROUP, "message_id": id})).0;
        assert_eq!(props["can_get_link"], true);
        assert_eq!(props["can_report_chat"], false);
        let (reasons, _) = ask(&demo, json!({"@type": "reportChat", "chat_id": GROUP, "option_id": "", "message_ids": [id], "text": ""}));
        assert_eq!(reasons["title"], "Demo report: choose a reason");
        assert_eq!(reasons["options"][0]["text"], "Demo: spam");
        assert_eq!(reasons["options"][1]["text"], "Demo: something else");
        let (need_text, _) = ask(&demo, json!({"@type": "reportChat", "chat_id": GROUP, "option_id": "demo-other", "message_ids": [id], "text": ""}));
        assert_eq!(need_text["@type"], "reportChatResultTextRequired");
        assert_eq!(need_text["option_id"], "demo-other");
        let (done, _) = ask(&demo, json!({"@type": "reportChat", "chat_id": GROUP, "option_id": "demo-other", "message_ids": [id], "text": "Demo: unwanted"}));
        assert_eq!(done["@type"], "reportChatResultOk");
        let (spam, _) = ask(&demo, json!({"@type": "reportChat", "chat_id": CHANNEL, "option_id": "demo-spam", "message_ids": [STEP], "text": ""}));
        assert_eq!(spam["@type"], "reportChatResultOk");
        let (post, _) = ask(&demo, json!({"@type": "getMessageLink", "chat_id": CHANNEL, "message_id": 2 * STEP, "for_album": true}));
        assert_eq!(post["link"], "https://t.me/demo/latticeeng/2?album=1");
        assert_eq!(post["is_public"], true);
        let theirs = ask(&demo, json!({"@type": "getMessageProperties", "chat_id": GROUP, "message_id": 3 * STEP})).0;
        assert_eq!(theirs["can_report_chat"], true);
        assert_eq!(theirs["can_get_link"], true);
        assert_eq!(theirs["can_edit_scheduling_state"], false);
        let missing = demo.handle(&json!({"@type": "getMessageLink", "chat_id": GROUP, "message_id": 777}));
        assert_eq!(missing.0["@type"], "error");
    }

    #[test]
    fn reading_a_mention_clears_it() {
        let demo = Demo::new();
        let (_, updates) = ask(&demo, json!({"@type": "viewMessages", "chat_id": GROUP, "message_ids": [10 * STEP], "force_read": true}));
        let read = updates.iter().find(|u| u["@type"] == "updateMessageMentionRead").unwrap();
        assert_eq!(read["message_id"], 10 * STEP);
        assert_eq!(read["unread_mention_count"], 0);
    }
}

#[test]
fn search_matches_message_text_and_media_captions() {
    let message = json!({"content":text("Hello there")});
    let photo = json!({"content":{"caption":{"text":"Hello again"}}});
    assert!(matches_query(&message, "hello"));
    assert!(matches_query(&photo, "hello"));
    assert!(!matches_query(&photo, "there"));
}
