//! Scripted answers for the less travelled screens: blocked users,
//! two-step verification, chat folders, and stickers and GIFs. Kept apart from the core chat
//! script.

use serde_json::{Value, json};

use super::{ME, State, failure, user};

pub(super) fn new() -> Value {
    json!({
        "blocked": [11, 12],
        "password": {"value": "", "hint": "", "email": "", "pending_email": ""},
        // Matches the folder positions the core script gives its chats.
        "folders": [
            {"id": 2, "folder": folder("Work", &[10, 20, 30])},
            {"id": 3, "folder": folder("Personal", &[40, 50])},
        ],
        "next_folder_id": 4,
        // File ids of recently sent stickers, newest first.
        "recent_stickers": [503, 521, 508],
    })
}

/// Sticker sets of the scripted account: id, title, first file id, emoji.
/// There are no image files offline, so each sticker is drawn as its emoji.
const STICKER_SETS: [(i64, &str, i64, &[&str]); 2] = [
    (71, "Everyday", 500, &["😀", "😂", "😍", "😎", "🤔", "😭", "👍", "🙏", "🎉", "🔥"]),
    (72, "Animals", 520, &["🐱", "🐶", "🦊", "🐼", "🐸", "🐙", "🦄", "🐝"]),
];

fn sticker(file: i64, set: i64, emoji: &str) -> Value {
    json!({
        "@type": "sticker", "id": file.to_string(), "set_id": set.to_string(), "width": 512, "height": 512,
        "emoji": emoji, "format": {"@type": "stickerFormatWebp"},
        "full_type": {"@type": "stickerFullTypeRegular"},
        "sticker": {"@type": "file", "id": file, "size": 0, "local": {"is_downloading_completed": false, "path": ""}},
    })
}

fn set_stickers(set: &(i64, &str, i64, &[&str])) -> Vec<Value> {
    set.3.iter().enumerate().map(|(ix, emoji)| sticker(set.2 + ix as i64, set.0, emoji)).collect()
}

fn all_stickers() -> Vec<Value> {
    STICKER_SETS.iter().flat_map(set_stickers).collect()
}

/// A sticker or GIF was sent: the message content to show for it.
pub(super) fn media_sent(extra: &mut Value, content: &Value) -> Option<Value> {
    match content["@type"].as_str()? {
        "inputMessageSticker" => {
            let file = content["sticker"]["sticker"]["id"].as_i64()?;
            if let Some(recent) = extra["recent_stickers"].as_array_mut() {
                recent.retain(|id| id.as_i64() != Some(file));
                recent.insert(0, json!(file));
            }
            let found = all_stickers().into_iter().find(|s| s["sticker"]["id"] == file);
            Some(json!({"@type": "messageSticker", "sticker": found.unwrap_or_else(|| sticker(file, 0, content["emoji"].as_str().unwrap_or(""))), "is_premium": false}))
        }
        "inputMessageAnimation" => {
            let animation = &content["animation"];
            Some(json!({
                "@type": "messageAnimation",
                "animation": {"@type": "animation", "duration": animation["duration"], "width": animation["width"],
                              "height": animation["height"], "file_name": "animation.mp4", "mime_type": "video/mp4",
                              "animation": {"@type": "file", "id": 0, "size": 0}},
                "caption": {"@type": "formattedText", "text": "", "entities": []},
            }))
        }
        "inputMessagePoll" => Some(crate::ui::polls::demo_poll(content)),
        "inputMessageLocation" | "inputMessageLiveLocation" | "inputMessageContact" => crate::location::demo_sent(content),
        _ => None,
    }
}

fn handle_stickers(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    let stickers = |list: Vec<Value>| json!({"@type": "stickers", "stickers": list});
    let answer = match request["@type"].as_str().unwrap_or("") {
        "getRecentStickers" => {
            let all = all_stickers();
            let recent = state.extra["recent_stickers"].as_array().into_iter().flatten();
            stickers(recent.filter_map(|id| all.iter().find(|s| s["sticker"]["id"] == *id).cloned()).collect())
        }
        "getInstalledStickerSets" => {
            let sets: Vec<Value> = STICKER_SETS
                .iter()
                .map(|set| json!({
                    "@type": "stickerSetInfo", "id": set.0.to_string(), "title": set.1, "name": set.1.to_lowercase(),
                    "is_installed": true, "size": set.3.len(), "covers": set_stickers(set).into_iter().take(1).collect::<Vec<_>>(),
                }))
                .collect();
            json!({"@type": "stickerSets", "total_count": sets.len(), "sets": sets})
        }
        "getStickerSet" => {
            let id = match &request["set_id"] {
                Value::String(id) => id.parse().unwrap_or(0),
                other => other.as_i64().unwrap_or(0),
            };
            let set = STICKER_SETS.iter().find(|set| set.0 == id)?;
            json!({"@type": "stickerSet", "id": set.0.to_string(), "title": set.1, "name": set.1.to_lowercase(), "stickers": set_stickers(set)})
        }
        "getStickers" if request["sticker_type"]["@type"] == "stickerTypeCustomEmoji" => {
            let query = request["query"].as_str().unwrap_or("");
            let ids = if query.is_empty() || query == "✨" || "sparkles".starts_with(query) {
                vec![crate::demo_ext::stickers::SPARKLE_EMOJI_ID.to_string()]
            } else {
                vec![]
            };
            return crate::demo_ext::stickers::handle(&json!({"@type": "getCustomEmojiStickers", "custom_emoji_ids": ids}));
        }
        // Search by emoji, or by the name of the set.
        "getStickers" => {
            let query = request["query"].as_str().unwrap_or("").trim().to_lowercase();
            let named: Vec<i64> = STICKER_SETS.iter().filter(|set| set.1.to_lowercase().starts_with(&query)).map(|set| set.0).collect();
            stickers(
                all_stickers()
                    .into_iter()
                    .filter(|s| !query.is_empty() && (s["emoji"] == query.as_str() || named.iter().any(|id| s["set_id"] == id.to_string())))
                    .collect(),
            )
        }
        "getSavedAnimations" => {
            let gif = |file: i64, width: i64, height: i64| json!({
                "@type": "animation", "duration": 3, "width": width, "height": height, "file_name": "animation.mp4",
                "mime_type": "video/mp4", "animation": {"@type": "file", "id": file, "size": 0, "local": {"is_downloading_completed": false, "path": ""}},
            });
            json!({"@type": "animations", "animations": [gif(540, 320, 180), gif(541, 240, 240), gif(542, 320, 200)]})
        }
        _ => return None,
    };
    Some((answer, vec![]))
}

fn folder(name: &str, chats: &[i64]) -> Value {
    json!({
        "@type": "chatFolder",
        "name": {"@type": "chatFolderName", "text": {"@type": "formattedText", "text": name, "entities": []}, "animate_custom_emoji": false},
        "color_id": -1, "is_shareable": false,
        "pinned_chat_ids": [], "included_chat_ids": chats, "excluded_chat_ids": [],
        "exclude_muted": false, "exclude_read": false, "exclude_archived": false,
        "include_contacts": false, "include_non_contacts": false, "include_bots": false,
        "include_groups": false, "include_channels": false,
    })
}

fn folder_info(entry: &Value) -> Value {
    json!({"@type": "chatFolderInfo", "id": entry["id"], "name": entry["folder"]["name"],
           "color_id": entry["folder"]["color_id"], "is_shareable": false, "has_my_invite_links": false})
}

fn folders_update(extra: &Value) -> Value {
    let list: Vec<Value> = extra["folders"].as_array().into_iter().flatten().map(folder_info).collect();
    json!({"@type": "updateChatFolders", "chat_folders": list, "main_chat_list_position": 0, "are_tags_enabled": false})
}

/// The chats a folder lists by name. The script doesn't model chat types.
fn id_list(folder: &Value, key: &str) -> Vec<i64> {
    folder[key].as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

fn folder_chats(folder: &Value) -> Vec<i64> {
    let ids = |key: &str| id_list(folder, key);
    let excluded = ids("excluded_chat_ids");
    let mut chats = ids("pinned_chat_ids");
    chats.extend(ids("included_chat_ids"));
    chats.retain(|id| !excluded.contains(id));
    chats
}

/// Put chats into a folder's list (`present`) or take them out of it.
fn folder_positions(state: &State, folder_id: i64, pinned_ids: &[i64], chats: &[i64], present: bool) -> Vec<Value> {
    chats
        .iter()
        .map(|chat| {
            let date = state
                .history
                .iter()
                .find(|(id, _)| id == chat)
                .and_then(|(_, messages)| messages.last())
                .and_then(|m| m["date"].as_i64())
                .unwrap_or(1);
            let pinned = pinned_ids.contains(chat);
            let rank = pinned_ids.iter().position(|id| id == chat).unwrap_or(0) as i64;
            let order = if !present {
                0
            } else if pinned {
                (1i64 << 52) - rank
            } else {
                date * 1000 + chat
            };
            json!({"@type": "updateChatPosition", "chat_id": chat, "position": {
                "@type": "chatPosition", "list": {"@type": "chatListFolder", "chat_folder_id": folder_id},
                "order": order.to_string(), "is_pinned": pinned,
            }})
        })
        .collect()
}

fn handle_folders(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    let ok = json!({"@type": "ok"});
    let id = request["chat_folder_id"].as_i64().unwrap_or(0);
    let index = |state: &State| state.extra["folders"].as_array().and_then(|list| list.iter().position(|f| f["id"] == id));
    Some(match request["@type"].as_str().unwrap_or("") {
        "getChatFolder" => match index(state) {
            Some(ix) => (state.extra["folders"][ix]["folder"].clone(), vec![]),
            None => (failure("CHATLIST_INVALID"), vec![]),
        },
        "createChatFolder" => {
            let id = state.extra["next_folder_id"].as_i64().unwrap_or(4);
            state.extra["next_folder_id"] = json!(id + 1);
            let entry = json!({"id": id, "folder": request["folder"]});
            let chats = folder_chats(&request["folder"]);
            state.extra["folders"].as_array_mut()?.push(entry.clone());
            let mut updates = vec![folders_update(&state.extra)];
            let pinned = id_list(&request["folder"], "pinned_chat_ids");
            updates.extend(folder_positions(state, id, &pinned, &chats, true));
            (folder_info(&entry), updates)
        }
        "editChatFolder" => {
            let Some(ix) = index(state) else { return Some((failure("CHATLIST_INVALID"), vec![])) };
            let before = folder_chats(&state.extra["folders"][ix]["folder"]);
            let after = folder_chats(&request["folder"]);
            state.extra["folders"][ix]["folder"] = request["folder"].clone();
            let gone: Vec<i64> = before.iter().copied().filter(|chat| !after.contains(chat)).collect();
            let mut updates = vec![folders_update(&state.extra)];
            let pinned = id_list(&state.extra["folders"][ix]["folder"], "pinned_chat_ids");
            updates.extend(folder_positions(state, id, &pinned, &gone, false));
            updates.extend(folder_positions(state, id, &pinned, &after, true));
            (folder_info(&state.extra["folders"][ix]), updates)
        }
        "deleteChatFolder" => {
            let Some(ix) = index(state) else { return Some((failure("CHATLIST_INVALID"), vec![])) };
            let entry = state.extra["folders"].as_array_mut()?.remove(ix);
            let mut updates = vec![folders_update(&state.extra)];
            let pinned = id_list(&entry["folder"], "pinned_chat_ids");
            let chats = folder_chats(&entry["folder"]);
            updates.extend(folder_positions(state, id, &pinned, &chats, false));
            (ok, updates)
        }
        "reorderChatFolders" => {
            let order: Vec<i64> = request["chat_folder_ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
            let rank = |entry: &Value| order.iter().position(|id| Some(*id) == entry["id"].as_i64()).unwrap_or(usize::MAX);
            state.extra["folders"].as_array_mut()?.sort_by_key(rank);
            (ok, vec![folders_update(&state.extra)])
        }
        _ => return None,
    })
}

pub(super) fn initial_updates() -> Vec<Value> {
    let long_ago = json!({"@type": "userStatusLastMonth"});
    vec![user(11, "Victor", "Hale", 0, long_ago.clone()), user(12, "Promo", "Deals", 1, long_ago)]
}

/// "ada@example.com" → "a***@example.com", the way Telegram masks addresses.
fn mask_email(email: &str) -> String {
    match email.split_once('@') {
        Some((name, host)) => format!("{}***@{host}", name.chars().next().map(String::from).unwrap_or_default()),
        None => "***".into(),
    }
}

fn password_state(extra: &Value) -> Value {
    let password = &extra["password"];
    let text = |key: &str| password[key].as_str().unwrap_or("").to_string();
    let pending = text("pending_email");
    let mut state = json!({
        "@type": "passwordState",
        "has_password": !text("value").is_empty(),
        "password_hint": text("hint"),
        "has_recovery_email_address": !text("email").is_empty(),
        "has_passport_data": false,
        "login_email_address_pattern": "",
        "pending_reset_date": 0,
    });
    if !pending.is_empty() {
        state["recovery_email_address_code_info"] =
            json!({"@type": "emailAddressAuthenticationCodeInfo", "email_address_pattern": mask_email(&pending), "length": 5});
    }
    state
}

/// Moving or stopping a live location the demo was sent; answers with the
/// edited message, as TDLib does.
fn handle_live_location(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    if request["@type"] != "editMessageLiveLocation" {
        return None;
    }
    let (chat_id, message_id) = (request["chat_id"].as_i64().unwrap_or(0), request["message_id"].as_i64().unwrap_or(0));
    let message = state
        .history
        .iter_mut()
        .find(|(id, _)| *id == chat_id)
        .and_then(|(_, messages)| messages.iter_mut().find(|m| m["id"] == message_id && m["is_outgoing"] == true));
    let Some((message, content)) = message.and_then(|m| crate::location::demo_edited(&m["content"], request).map(|c| (m, c))) else {
        return Some((failure("MESSAGE_ID_INVALID"), vec![]));
    };
    message["content"] = content.clone();
    Some((message.clone(), vec![json!({"@type": "updateMessageContent", "chat_id": chat_id, "message_id": message_id, "new_content": content})]))
}

pub(super) fn handle(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    if let Some(answer) =
        handle_folders(state, request).or_else(|| handle_stickers(state, request)).or_else(|| handle_live_location(state, request))
    {
        return Some(answer);
    }
    let ok = json!({"@type": "ok"});
    let extra = &mut state.extra;
    let text = |key: &str| request[key].as_str().unwrap_or("").to_string();
    let stored = |extra: &Value, key: &str| extra["password"][key].as_str().unwrap_or("").to_string();
    let answer = match request["@type"].as_str().unwrap_or("") {
        // -- blocked users ----------------------------------------------------
        "getBlockedMessageSenders" => {
            let senders: Vec<Value> = extra["blocked"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|id| json!({"@type": "messageSenderUser", "user_id": id}))
                .collect();
            json!({"@type": "messageSenders", "total_count": senders.len(), "senders": senders})
        }
        "setMessageSenderBlockList" => {
            let id = request["sender_id"]["user_id"].clone();
            if id.as_i64() == Some(ME) {
                return Some((failure("USER_ID_INVALID"), vec![]));
            }
            if let Some(blocked) = extra["blocked"].as_array_mut() {
                blocked.retain(|other| *other != id);
                if request["block_list"].is_object() {
                    blocked.insert(0, id);
                }
            }
            ok
        }
        // -- two-step verification ----------------------------------------------
        "getPasswordState" => password_state(extra),
        "setPassword" => {
            if text("old_password") != stored(extra, "value") {
                return Some((failure("PASSWORD_HASH_INVALID"), vec![]));
            }
            let email = text("new_recovery_email_address");
            let with_email = request["set_recovery_email_address"].as_bool().unwrap_or(false);
            if with_email && !email.is_empty() && !email.contains('@') {
                return Some((failure("EMAIL_INVALID"), vec![]));
            }
            let new = text("new_password");
            extra["password"]["value"] = json!(new);
            extra["password"]["hint"] = json!(if new.is_empty() { String::new() } else { text("new_hint") });
            if new.is_empty() {
                extra["password"]["email"] = json!("");
                extra["password"]["pending_email"] = json!("");
            } else if with_email {
                extra["password"]["pending_email"] = json!(email);
            }
            password_state(extra)
        }
        "setRecoveryEmailAddress" => {
            if text("password") != stored(extra, "value") {
                return Some((failure("PASSWORD_HASH_INVALID"), vec![]));
            }
            let email = text("new_recovery_email_address");
            if !email.contains('@') {
                return Some((failure("EMAIL_INVALID"), vec![]));
            }
            extra["password"]["pending_email"] = json!(email);
            password_state(extra)
        }
        "getRecoveryEmailAddress" => {
            if text("password") != stored(extra, "value") {
                return Some((failure("PASSWORD_HASH_INVALID"), vec![]));
            }
            json!({"@type": "recoveryEmailAddress", "recovery_email_address": stored(extra, "email")})
        }
        "checkRecoveryEmailAddressCode" => {
            // Any five digits confirm the address; all zeroes is the wrong code.
            let code = text("code");
            if code.len() != 5 || !code.chars().all(|c| c.is_ascii_digit()) || code == "00000" {
                return Some((failure("CODE_INVALID"), vec![]));
            }
            let pending = stored(extra, "pending_email");
            if pending.is_empty() {
                return Some((failure("EMAIL_HASH_EXPIRED"), vec![]));
            }
            extra["password"]["email"] = json!(pending);
            extra["password"]["pending_email"] = json!("");
            password_state(extra)
        }
        "resendRecoveryEmailAddressCode" => password_state(extra),
        "cancelRecoveryEmailAddressVerification" => {
            extra["password"]["pending_email"] = json!("");
            password_state(extra)
        }
        _ => return None,
    };
    Some((answer, vec![]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        demo::Demo,
        location::{self, Place},
        store::{Content, Store},
    };

    fn routed(store: &mut Store, content: &Value) -> Place {
        match store.parse_content(content) {
            Content::Location(place) => place,
            _ => panic!("not routed as a location: {content}"),
        }
    }

    #[test]
    fn demo_live_location_is_sent_moved_and_stopped_in_the_nested_schema() {
        let demo = Demo::new();
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let now = crate::util::now();
        let here = location::demo_fix(now);
        let (sent, updates) =
            demo.handle(&json!({"@type": "sendMessage", "chat_id": ME, "input_message_content": location::input_location(&here, 900)}));
        let content = &sent["content"];
        assert_eq!(content["@type"], "messageLiveLocation");
        assert_eq!(content["location"]["@type"], "liveLocation");
        assert_eq!(content["location"]["location"]["@type"], "location");
        assert_eq!(content["location"]["live_period"], 900);
        assert_eq!(content["expires_in"], 900);
        assert_eq!(updates[0]["message"]["content"], *content);
        let place = routed(&mut store, content);
        assert!(place.live_now(now) && !place.live_now(place.live_until));
        assert!((now + 900..=crate::util::now() + 900).contains(&place.live_until), "bounded: lapses at the end of its period");
        assert_eq!((place.latitude, place.longitude), (here.latitude, here.longitude));
        let id = sent["id"].as_i64().unwrap();

        // Moving answers with the edited message and an updateMessageContent.
        let mut there = here;
        there.latitude += 0.001;
        let (moved, updates) = demo.handle(&location::edit_live(ME, id, Some(&there)));
        assert_eq!(moved["content"]["@type"], "messageLiveLocation");
        assert_eq!(moved["content"]["location"]["live_period"], 900, "live_period 0 keeps the period");
        assert_eq!(updates[0]["@type"], "updateMessageContent");
        let new_content = &updates[0]["new_content"];
        assert!(!location::live_ended(new_content));
        let place = routed(&mut store, new_content);
        assert!(place.live_now(now));
        assert_eq!(place.latitude, there.latitude);

        // Stopping (a null location) ends it, and the end is noticed.
        let (stopped, updates) = demo.handle(&location::edit_live(ME, id, None));
        assert_eq!(stopped["content"]["expires_in"], 0);
        let new_content = &updates[0]["new_content"];
        assert!(location::live_ended(new_content));
        let place = routed(&mut store, new_content);
        assert!(place.is_live() && !place.live_now(now));
        assert_eq!(place.latitude, there.latitude, "the last point stays");
        // An ended one can't be moved or stopped again.
        assert_eq!(demo.handle(&location::edit_live(ME, id, Some(&there))).0["@type"], "error");
        assert_eq!(demo.handle(&location::edit_live(ME, id, None)).0["@type"], "error");

        // A still location stays a messageLocation and can't be edited as live.
        let (still, _) =
            demo.handle(&json!({"@type": "sendMessage", "chat_id": ME, "input_message_content": location::input_location(&here, 0)}));
        assert_eq!(still["content"]["@type"], "messageLocation");
        assert_eq!(still["content"]["location"]["@type"], "location");
        assert!(!routed(&mut store, &still["content"]).is_live());
        let still_id = still["id"].as_i64().unwrap();
        assert_eq!(demo.handle(&location::edit_live(ME, still_id, None)).0["@type"], "error");
    }
}
