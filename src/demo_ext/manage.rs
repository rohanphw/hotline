//! Demo-mode answers for the requests made by `src/ui/manage.rs`.
//!
//! The demo user owns the group, the channel and the small family group, so
//! every management screen can be tried. Changes are kept for the session.

use std::sync::Mutex;

use serde_json::{Value, json};

use crate::util::now;

const ME: i64 = 1;
/// Chat and supergroup id the family group gets when it is upgraded.
const UPGRADED_ID: i64 = 60;

struct State {
    /// One object per managed chat; see `seed` for the fields.
    chats: Vec<Value>,
    /// Basic group chats that were upgraded: (old chat id, basic group id, new chat id).
    retired: Vec<(i64, i64, i64)>,
    counter: u64,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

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

fn permissions(open: bool) -> Value {
    json!({
        "@type": "chatPermissions",
        "can_send_basic_messages": true, "can_send_audios": true, "can_send_documents": true,
        "can_send_photos": true, "can_send_videos": true, "can_send_video_notes": true,
        "can_send_voice_notes": true, "can_send_polls": true, "can_send_other_messages": true,
        "can_add_link_previews": true, "can_react_to_messages": true, "can_edit_tag": true,
        "can_change_info": open, "can_invite_users": true, "can_pin_messages": open, "can_create_topics": false,
    })
}

fn link(address: &str, name: &str, primary: bool) -> Value {
    json!({
        "@type": "chatInviteLink", "invite_link": address, "name": name, "creator_user_id": ME,
        "date": now() - 20 * 86_400, "edit_date": 0, "expiration_date": 0, "member_limit": 0, "member_count": 0,
        "expired_member_count": 0, "pending_join_request_count": 0, "creates_join_request": false,
        "is_primary": primary, "is_revoked": false,
    })
}

fn seed() -> State {
    let t = now();
    let all_reactions = json!({"@type": "chatAvailableReactionsAll", "max_reaction_count": 11});
    let with = |mut base: Value, changes: Value| {
        for (key, value) in changes.as_object().into_iter().flatten() {
            base[key] = value.clone();
        }
        base
    };

    let group = json!({
        "chat_id": 20, "group_id": 20, "basic": false, "channel": false, "title": "Rust Mac Devs", "accent": 3,
        "description": "Native Mac apps in Rust: GPUI, AppKit bindings, profiling. Be kind, share code.",
        "username": "", "member_count": 1284, "permissions": permissions(false), "protected": false,
        "reactions": all_reactions, "auto_delete": 0, "slow_mode": 30, "all_history": false,
        "anti_spam": false, "hidden_members": false, "can_hide": true, "can_anti_spam": true,
        "sign": false, "show_sender": false, "linked": 0,
        "primary": with(link("https://t.me/+Qm9sdEFuZFJ1c3Q", "", true), json!({"member_count": 318})),
        "links": [
            with(link("https://t.me/+bWVldHVwLTIwMjY", "Thursday meetup", false),
                 json!({"expiration_date": t + 3 * 86_400, "member_limit": 50, "member_count": 12, "date": t - 2 * 86_400})),
            with(link("https://t.me/+dmV0dGVkLW9ubHk", "Vetted newcomers", false),
                 json!({"creates_join_request": true, "pending_join_request_count": 2, "member_count": 7})),
            with(link("https://t.me/+b2xkLWNvbmYtbGluaw", "Conference booth", false),
                 json!({"is_revoked": true, "member_count": 41, "date": t - 90 * 86_400})),
        ],
        "requests": [
            {"@type": "chatJoinRequest", "user_id": 9, "date": t - 3 * 3600, "bio": "iOS dev learning Rust"},
            {"@type": "chatJoinRequest", "user_id": 7, "date": t - 26 * 3600, "bio": ""},
        ],
    });
    let channel = json!({
        "chat_id": 30, "group_id": 30, "basic": false, "channel": true, "title": "Lattice Engineering", "accent": 5,
        "description": "Release notes, postmortems and hiring news from the Lattice team.",
        "username": "latticeeng", "member_count": 48_210, "permissions": permissions(false), "protected": false,
        "reactions": {"@type": "chatAvailableReactionsSome", "max_reaction_count": 11, "reactions": [
            {"@type": "reactionTypeEmoji", "emoji": "👍"}, {"@type": "reactionTypeEmoji", "emoji": "🔥"},
            {"@type": "reactionTypeEmoji", "emoji": "🎉"},
        ]},
        "auto_delete": 0, "slow_mode": 0, "all_history": true,
        "anti_spam": false, "hidden_members": false, "can_hide": false, "can_anti_spam": false,
        "sign": true, "show_sender": false, "linked": 0,
        "primary": with(link("https://t.me/+TGF0dGljZUVuZw", "", true), json!({"member_count": 96})),
        "links": [
            with(link("https://t.me/+bmV3c2xldHRlcg", "Newsletter footer", false), json!({"member_count": 1204})),
        ],
        "requests": [],
    });
    let family = json!({
        "chat_id": 50, "group_id": 50, "basic": true, "channel": false, "title": "Family", "accent": 6,
        "description": "", "username": "", "member_count": 4, "permissions": permissions(true), "protected": false,
        "reactions": all_reactions, "auto_delete": 0, "slow_mode": 0, "all_history": false,
        "anti_spam": false, "hidden_members": false, "can_hide": false, "can_anti_spam": false,
        "sign": false, "show_sender": false, "linked": 0,
        "primary": link("https://t.me/+RmFtaWx5RGlubmVy", "", true),
        "links": [], "requests": [],
    });
    State { chats: vec![group, channel, family], retired: Vec::new(), counter: 0 }
}

// -- shapes -------------------------------------------------------------------

fn owner() -> Value {
    json!({"@type": "chatMemberStatusCreator", "is_anonymous": false, "is_member": true})
}

fn chat_type(chat: &Value) -> Value {
    if flag(&chat["basic"]) {
        json!({"@type": "chatTypeBasicGroup", "basic_group_id": chat["group_id"]})
    } else {
        json!({"@type": "chatTypeSupergroup", "supergroup_id": chat["group_id"], "is_channel": chat["channel"]})
    }
}

fn pending(chat: &Value) -> Value {
    let users: Vec<Value> = chat["requests"].as_array().into_iter().flatten().map(|r| r["user_id"].clone()).collect();
    if users.is_empty() {
        Value::Null
    } else {
        json!({"@type": "chatJoinRequestsInfo", "total_count": users.len(), "user_ids": users})
    }
}

fn chat_object(chat: &Value) -> Value {
    json!({
        "@type": "chat", "id": chat["chat_id"], "type": chat_type(chat), "title": chat["title"],
        "accent_color_id": chat["accent"], "permissions": chat["permissions"],
        "has_protected_content": chat["protected"], "available_reactions": chat["reactions"],
        "message_auto_delete_time": chat["auto_delete"], "can_be_deleted_only_for_self": false,
        "can_be_deleted_for_all_users": true, "pending_join_requests": pending(chat),
        "unread_count": 0, "unread_mention_count": 0, "last_read_inbox_message_id": 0, "last_read_outbox_message_id": 0,
        "notification_settings": {"use_default_mute_for": true, "mute_for": 0},
    })
}

fn supergroup(chat: &Value) -> Value {
    let name = chat["username"].as_str().unwrap_or("");
    let active: Vec<&str> = if name.is_empty() { vec![] } else { vec![name] };
    json!({
        "@type": "supergroup", "id": chat["group_id"],
        "usernames": {"@type": "usernames", "active_usernames": active, "disabled_usernames": [], "editable_username": name},
        "date": now() - 400 * 86_400, "status": owner(), "member_count": chat["member_count"],
        "has_linked_chat": int(&chat["linked"]) != 0, "sign_messages": chat["sign"],
        "show_message_sender": chat["show_sender"], "join_to_send_messages": false, "join_by_request": false,
        "is_slow_mode_enabled": int(&chat["slow_mode"]) > 0, "is_channel": chat["channel"],
        "is_broadcast_group": false, "is_forum": false,
    })
}

fn basic_group(chat: &Value) -> Value {
    json!({
        "@type": "basicGroup", "id": chat["group_id"], "member_count": chat["member_count"], "status": owner(),
        "is_active": true, "upgraded_to_supergroup_id": 0,
    })
}

fn full_info(chat: &Value) -> Value {
    if flag(&chat["basic"]) {
        json!({
            "@type": "basicGroupFullInfo", "description": chat["description"], "creator_user_id": ME, "members": [],
            "can_hide_members": chat["can_hide"], "can_toggle_aggressive_anti_spam": chat["can_anti_spam"],
            "invite_link": chat["primary"],
        })
    } else {
        json!({
            "@type": "supergroupFullInfo", "description": chat["description"], "member_count": chat["member_count"],
            "administrator_count": 3, "restricted_count": 0, "banned_count": 0, "linked_chat_id": chat["linked"],
            "slow_mode_delay": chat["slow_mode"], "slow_mode_delay_expires_in": 0.0, "can_get_members": true,
            "has_hidden_members": chat["hidden_members"], "can_hide_members": chat["can_hide"],
            "can_toggle_aggressive_anti_spam": chat["can_anti_spam"], "is_all_history_available": chat["all_history"],
            "has_aggressive_anti_spam_enabled": chat["anti_spam"], "invite_link": chat["primary"],
        })
    }
}

fn group_update(chat: &Value) -> Value {
    if flag(&chat["basic"]) {
        json!({"@type": "updateBasicGroup", "basic_group": basic_group(chat)})
    } else {
        json!({"@type": "updateSupergroup", "supergroup": supergroup(chat)})
    }
}

fn full_update(chat: &Value) -> Value {
    if flag(&chat["basic"]) {
        json!({"@type": "updateBasicGroupFullInfo", "basic_group_id": chat["group_id"], "basic_group_full_info": full_info(chat)})
    } else {
        json!({"@type": "updateSupergroupFullInfo", "supergroup_id": chat["group_id"], "supergroup_full_info": full_info(chat)})
    }
}

fn pending_update(chat: &Value) -> Value {
    json!({"@type": "updateChatPendingJoinRequests", "chat_id": chat["chat_id"], "pending_join_requests": pending(chat)})
}

/// Take the chat out of every chat list, as when it was left or deleted.
fn removal(chat_id: i64) -> Vec<Value> {
    let lists = [
        json!({"@type": "chatListMain"}),
        json!({"@type": "chatListFolder", "chat_folder_id": 2}),
        json!({"@type": "chatListFolder", "chat_folder_id": 3}),
    ];
    lists
        .into_iter()
        .map(|list| {
            json!({"@type": "updateChatPosition", "chat_id": chat_id,
                   "position": {"@type": "chatPosition", "list": list, "order": "0", "is_pinned": false}})
        })
        .collect()
}

/// A fresh, plausible invite link.
fn new_address(counter: &mut u64) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    *counter += 1;
    let mut seed = counter.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ (now() as u64).rotate_left(17);
    let code: String = (0..16)
        .map(|_| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ALPHABET[(seed >> 33) as usize % ALPHABET.len()] as char
        })
        .collect();
    format!("https://t.me/+{code}")
}

fn username_verdict(name: &str) -> &'static str {
    let valid = name.len() >= 5
        && name.len() <= 32
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    // Names the demo's people hold, plus a few to try each answer with.
    let taken = ["maya", "tomas", "ingrid", "kenji", "amara", "priya", "taken", "telegram", "rustlang"];
    let reserved = ["premium", "crypto", "wallet"];
    let lower = name.to_lowercase();
    if !valid {
        "checkChatUsernameResultUsernameInvalid"
    } else if taken.contains(&lower.as_str()) {
        "checkChatUsernameResultUsernameOccupied"
    } else if reserved.contains(&lower.as_str()) {
        "checkChatUsernameResultUsernamePurchasable"
    } else {
        "checkChatUsernameResultOk"
    }
}

// -- requests -----------------------------------------------------------------

/// Answer `request` if it belongs to this area: (response, follow-up updates).
pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let mut guard = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let state = guard.get_or_insert_with(seed);
    let kind = request["@type"].as_str().unwrap_or("");
    let chat_id = int(&request["chat_id"]);

    // Requests that aren't about one managed chat.
    match kind {
        "checkChatUsername" => {
            return Some((json!({"@type": username_verdict(request["username"].as_str().unwrap_or(""))}), vec![]));
        }
        "getSuitableDiscussionChats" => {
            let ids: Vec<i64> = state
                .chats
                .iter()
                .filter(|chat| !flag(&chat["channel"]) && int(&chat["linked"]) == 0)
                .map(|chat| int(&chat["chat_id"]))
                .collect();
            return Some((json!({"@type": "chats", "total_count": ids.len(), "chat_ids": ids}), vec![]));
        }
        "getBasicGroup" | "getBasicGroupFullInfo" => {
            let id = int(&request["basic_group_id"]);
            if let Some((_, _, new)) = state.retired.iter().find(|(_, basic, _)| *basic == id) {
                let answer = if kind == "getBasicGroup" {
                    json!({"@type": "basicGroup", "id": id, "member_count": 0, "status": owner(),
                           "is_active": false, "upgraded_to_supergroup_id": new})
                } else {
                    json!({"@type": "basicGroupFullInfo", "description": "", "creator_user_id": ME, "members": []})
                };
                return Some((answer, vec![]));
            }
            let chat = state.chats.iter().find(|chat| flag(&chat["basic"]) && int(&chat["group_id"]) == id)?;
            return Some((if kind == "getBasicGroup" { basic_group(chat) } else { full_info(chat) }, vec![]));
        }
        "getSupergroup" | "getSupergroupFullInfo" => {
            let id = int(&request["supergroup_id"]);
            let chat = state.chats.iter().find(|chat| !flag(&chat["basic"]) && int(&chat["group_id"]) == id)?;
            return Some((if kind == "getSupergroup" { supergroup(chat) } else { full_info(chat) }, vec![]));
        }
        "setSupergroupUsername"
        | "toggleSupergroupIsAllHistoryAvailable"
        | "toggleSupergroupHasAggressiveAntiSpamEnabled"
        | "toggleSupergroupHasHiddenMembers"
        | "toggleSupergroupSignMessages" => {
            let id = int(&request["supergroup_id"]);
            let Some(chat) = state.chats.iter_mut().find(|chat| !flag(&chat["basic"]) && int(&chat["group_id"]) == id) else {
                return Some((failure("Supergroup not found"), vec![]));
            };
            return Some(supergroup_setting(kind, request, chat));
        }
        _ => {}
    }

    // A chat that was upgraded away only remembers where it went.
    if let Some((old, _, new)) = state.retired.iter().copied().find(|(old, _, _)| *old == chat_id) {
        return match kind {
            "upgradeBasicGroupChatToSupergroupChat" => {
                let chat = state.chats.iter().find(|chat| int(&chat["chat_id"]) == new)?;
                Some((chat_object(chat), vec![]))
            }
            "getChat" => Some((
                json!({"@type": "chat", "id": old, "type": {"@type": "chatTypeBasicGroup", "basic_group_id": old},
                       "title": "Family", "permissions": permissions(false)}),
                vec![],
            )),
            "leaveChat" | "deleteChat" | "deleteChatHistory" => Some((ok(), removal(old))),
            _ => None,
        };
    }

    let position = state.chats.iter().position(|chat| int(&chat["chat_id"]) == chat_id)?;
    if kind == "upgradeBasicGroupChatToSupergroupChat" {
        return Some(upgrade(state, position));
    }
    if kind == "setChatDiscussionGroup" {
        return Some(set_discussion(state, position, int(&request["discussion_chat_id"])));
    }
    let State { chats, counter, .. } = state;
    let chat = &mut chats[position];
    chat_request(kind, request, chat, counter)
}

fn supergroup_setting(kind: &str, request: &Value, chat: &mut Value) -> (Value, Vec<Value>) {
    match kind {
        "setSupergroupUsername" => {
            let name = request["username"].as_str().unwrap_or("");
            if !name.is_empty() {
                match username_verdict(name) {
                    "checkChatUsernameResultUsernameInvalid" => return (failure("USERNAME_INVALID"), vec![]),
                    "checkChatUsernameResultUsernameOccupied" => return (failure("USERNAME_OCCUPIED"), vec![]),
                    "checkChatUsernameResultUsernamePurchasable" => return (failure("USERNAME_PURCHASE_AVAILABLE"), vec![]),
                    _ => {}
                }
            }
            chat["username"] = json!(name);
            (ok(), vec![group_update(chat)])
        }
        "toggleSupergroupSignMessages" => {
            chat["sign"] = json!(flag(&request["sign_messages"]));
            chat["show_sender"] = json!(flag(&request["sign_messages"]) && flag(&request["show_message_sender"]));
            (ok(), vec![group_update(chat)])
        }
        _ => {
            let (field, value) = match kind {
                "toggleSupergroupIsAllHistoryAvailable" => ("all_history", &request["is_all_history_available"]),
                "toggleSupergroupHasAggressiveAntiSpamEnabled" => ("anti_spam", &request["has_aggressive_anti_spam_enabled"]),
                _ => ("hidden_members", &request["has_hidden_members"]),
            };
            chat[field] = json!(flag(value));
            (ok(), vec![full_update(chat)])
        }
    }
}

/// The family group becomes a supergroup under a new chat id.
fn upgrade(state: &mut State, position: usize) -> (Value, Vec<Value>) {
    let chat = &mut state.chats[position];
    if !flag(&chat["basic"]) {
        return (chat_object(chat), vec![]);
    }
    let (old_chat, old_group) = (int(&chat["chat_id"]), int(&chat["group_id"]));
    let new = UPGRADED_ID + state.retired.len() as i64;
    chat["chat_id"] = json!(new);
    chat["group_id"] = json!(new);
    chat["basic"] = json!(false);
    chat["can_hide"] = json!(true);
    chat["can_anti_spam"] = json!(true);
    state.retired.push((old_chat, old_group, new));

    let order = (now() * 1000 + new).to_string();
    let mut new_chat = chat_object(chat);
    new_chat["positions"] = json!([
        {"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false},
        {"list": {"@type": "chatListFolder", "chat_folder_id": 3}, "order": order, "is_pinned": false},
    ]);
    let mut updates = vec![
        group_update(chat),
        json!({"@type": "updateNewChat", "chat": new_chat}),
        json!({"@type": "updateBasicGroup", "basic_group": {
            "@type": "basicGroup", "id": old_group, "member_count": 0, "status": owner(),
            "is_active": false, "upgraded_to_supergroup_id": new,
        }}),
    ];
    updates.extend(removal(old_chat));
    (chat_object(chat), updates)
}

fn set_discussion(state: &mut State, position: usize, group_chat: i64) -> (Value, Vec<Value>) {
    let channel_id = int(&state.chats[position]["chat_id"]);
    let previous = int(&state.chats[position]["linked"]);
    if group_chat != 0 {
        let Some(group) = state.chats.iter().find(|chat| int(&chat["chat_id"]) == group_chat) else {
            return (failure("Chat not found"), vec![]);
        };
        if flag(&group["basic"]) {
            return (failure("Basic groups must be upgraded to supergroups first"), vec![]);
        }
        if !flag(&group["all_history"]) {
            return (failure("MEGAGROUP_PREHISTORY_HIDDEN"), vec![]);
        }
    }
    let mut updates = Vec::new();
    for chat in state.chats.iter_mut() {
        let id = int(&chat["chat_id"]);
        let linked = if id == channel_id {
            group_chat
        } else if id == group_chat {
            channel_id
        } else if id == previous {
            0
        } else {
            continue;
        };
        chat["linked"] = json!(linked);
        updates.push(group_update(chat));
        updates.push(full_update(chat));
    }
    (ok(), updates)
}

fn chat_request(kind: &str, request: &Value, chat: &mut Value, counter: &mut u64) -> Option<(Value, Vec<Value>)> {
    let chat_id = int(&chat["chat_id"]);
    let answer = match kind {
        "getChat" => (chat_object(chat), vec![]),
        "setChatTitle" => {
            let title = request["title"].as_str().unwrap_or("").trim().to_string();
            if title.is_empty() {
                return Some((failure("CHAT_TITLE_EMPTY"), vec![]));
            }
            chat["title"] = json!(title);
            (ok(), vec![json!({"@type": "updateChatTitle", "chat_id": chat_id, "title": title})])
        }
        "setChatDescription" => {
            let description = request["description"].as_str().unwrap_or("");
            if description.chars().count() > 255 {
                return Some((failure("CHAT_ABOUT_TOO_LONG"), vec![]));
            }
            chat["description"] = json!(description);
            (ok(), vec![full_update(chat)])
        }
        "setChatPhoto" => {
            let path = request["photo"]["photo"]["path"].as_str().unwrap_or("");
            let updates = if path.is_empty() {
                vec![json!({"@type": "updateChatPhoto", "chat_id": chat_id, "photo": null})]
            } else {
                // The picked file itself stands in for the uploaded photo.
                *counter += 1;
                let file = json!({"@type": "file", "id": 900_000 + *counter, "size": 0, "expected_size": 0,
                    "local": {"path": path, "is_downloading_completed": true, "can_be_downloaded": true}});
                vec![
                    json!({"@type": "updateFile", "file": file}),
                    json!({"@type": "updateChatPhoto", "chat_id": chat_id,
                           "photo": {"@type": "chatPhotoInfo", "small": file, "big": file}}),
                ]
            };
            (ok(), updates)
        }
        "toggleChatHasProtectedContent" => {
            let value = flag(&request["has_protected_content"]);
            chat["protected"] = json!(value);
            (ok(), vec![json!({"@type": "updateChatHasProtectedContent", "chat_id": chat_id, "has_protected_content": value})])
        }
        "setChatPermissions" => {
            chat["permissions"] = request["permissions"].clone();
            (ok(), vec![json!({"@type": "updateChatPermissions", "chat_id": chat_id, "permissions": chat["permissions"]})])
        }
        "setChatSlowModeDelay" => {
            let delay = int(&request["slow_mode_delay"]);
            if flag(&chat["basic"]) || flag(&chat["channel"]) {
                return Some((failure("Slow mode is available only in supergroups"), vec![]));
            }
            if ![0, 5, 10, 30, 60, 300, 900, 3600].contains(&delay) {
                return Some((failure("SECONDS_INVALID"), vec![]));
            }
            chat["slow_mode"] = json!(delay);
            (ok(), vec![group_update(chat), full_update(chat)])
        }
        "setChatMessageAutoDeleteTime" => {
            let time = int(&request["message_auto_delete_time"]);
            chat["auto_delete"] = json!(time);
            (ok(), vec![json!({"@type": "updateChatMessageAutoDeleteTime", "chat_id": chat_id, "message_auto_delete_time": time})])
        }
        "setChatAvailableReactions" => {
            chat["reactions"] = request["available_reactions"].clone();
            (ok(), vec![json!({"@type": "updateChatAvailableReactions", "chat_id": chat_id, "available_reactions": chat["reactions"]})])
        }

        // -- invite links -----------------------------------------------------
        "replacePrimaryChatInviteLink" => {
            let mut old = chat["primary"].clone();
            if old.is_object() {
                old["is_revoked"] = json!(true);
                old["is_primary"] = json!(false);
                push(&mut chat["links"], old);
            }
            let mut new = link(&new_address(counter), "", true);
            new["date"] = json!(now());
            chat["primary"] = new.clone();
            (new, vec![full_update(chat)])
        }
        "getChatInviteLinks" => {
            let revoked = flag(&request["is_revoked"]);
            let mut links: Vec<Value> = Vec::new();
            if !revoked && chat["primary"].is_object() {
                links.push(chat["primary"].clone());
            }
            links.extend(chat["links"].as_array().into_iter().flatten().filter(|l| flag(&l["is_revoked"]) == revoked).cloned());
            (json!({"@type": "chatInviteLinks", "total_count": links.len(), "invite_links": links}), vec![])
        }
        "createChatInviteLink" | "editChatInviteLink" => {
            let limit = int(&request["member_limit"]);
            let approval = flag(&request["creates_join_request"]);
            let expires = int(&request["expiration_date"]);
            if !(0..=99_999).contains(&limit) || (approval && limit != 0) {
                return Some((failure("USAGE_LIMIT_INVALID"), vec![]));
            }
            if expires != 0 && expires <= now() {
                return Some((failure("EXPIRE_DATE_INVALID"), vec![]));
            }
            let mut edited = if kind == "createChatInviteLink" {
                let mut new = link(&new_address(counter), "", false);
                new["date"] = json!(now());
                new
            } else {
                let Some(existing) = find_link(chat, &request["invite_link"]) else {
                    return Some((failure("INVITE_HASH_EXPIRED"), vec![]));
                };
                let mut existing = existing.clone();
                existing["edit_date"] = json!(now());
                existing
            };
            edited["name"] = request["name"].clone();
            edited["expiration_date"] = json!(expires);
            edited["member_limit"] = json!(limit);
            edited["creates_join_request"] = json!(approval);
            match find_link(chat, &edited["invite_link"]) {
                Some(slot) => *slot = edited.clone(),
                None => push(&mut chat["links"], edited.clone()),
            }
            (edited, vec![])
        }
        "revokeChatInviteLink" => {
            let Some(found) = find_link(chat, &request["invite_link"]) else {
                return Some((failure("INVITE_HASH_EXPIRED"), vec![]));
            };
            found["is_revoked"] = json!(true);
            let revoked = found.clone();
            (json!({"@type": "chatInviteLinks", "total_count": 1, "invite_links": [revoked]}), vec![])
        }
        "deleteRevokedChatInviteLink" => {
            let address = request["invite_link"].clone();
            if let Some(links) = chat["links"].as_array_mut() {
                links.retain(|l| !(l["invite_link"] == address && flag(&l["is_revoked"])));
            }
            (ok(), vec![])
        }
        "deleteAllRevokedChatInviteLinks" => {
            if let Some(links) = chat["links"].as_array_mut() {
                links.retain(|l| !flag(&l["is_revoked"]));
            }
            (ok(), vec![])
        }

        // -- join requests ----------------------------------------------------
        "getChatJoinRequests" => {
            let requests = chat["requests"].clone();
            let count = requests.as_array().map(Vec::len).unwrap_or(0);
            (json!({"@type": "chatJoinRequests", "total_count": count, "requests": requests}), vec![])
        }
        "processChatJoinRequest" | "processChatJoinRequests" => {
            let user = int(&request["user_id"]);
            let all = kind == "processChatJoinRequests";
            let before = chat["requests"].as_array().map(Vec::len).unwrap_or(0);
            if let Some(requests) = chat["requests"].as_array_mut() {
                requests.retain(|r| !all && int(&r["user_id"]) != user);
            }
            let handled = before - chat["requests"].as_array().map(Vec::len).unwrap_or(0);
            if handled == 0 && !all {
                return Some((failure("HIDE_REQUESTER_MISSING"), vec![]));
            }
            // Keep the approval link's waiting count in step.
            let left = chat["requests"].as_array().map(Vec::len).unwrap_or(0);
            for l in chat["links"].as_array_mut().into_iter().flatten() {
                if flag(&l["creates_join_request"]) {
                    l["pending_join_request_count"] = json!(left);
                    if flag(&request["approve"]) {
                        l["member_count"] = json!(int(&l["member_count"]) + handled as i64);
                    }
                }
            }
            let mut updates = vec![pending_update(chat)];
            if flag(&request["approve"]) {
                chat["member_count"] = json!(int(&chat["member_count"]) + handled as i64);
                updates.push(group_update(chat));
            }
            (ok(), updates)
        }

        // -- leaving ----------------------------------------------------------
        // The chat leaves the list; its settings stay, so it can still be shown.
        "leaveChat" | "deleteChat" | "deleteChatHistory" => (ok(), removal(chat_id)),
        _ => return None,
    };
    Some(answer)
}

fn push(list: &mut Value, item: Value) {
    if let Some(list) = list.as_array_mut() {
        list.push(item);
    }
}

fn find_link<'a>(chat: &'a mut Value, address: &Value) -> Option<&'a mut Value> {
    chat["links"].as_array_mut()?.iter_mut().find(|l| &l["invite_link"] == address)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_requests_are_left_to_others() {
        assert!(handle(&json!({"@type": "getChatHistory", "chat_id": 20})).is_none());
        assert!(handle(&json!({"@type": "getChat", "chat_id": 10})).is_none());
        assert!(handle(&json!({"@type": "getSupergroup", "supergroup_id": 999})).is_none());
    }

    #[test]
    fn addresses_are_distinct() {
        let mut counter = 0;
        let (a, b) = (new_address(&mut counter), new_address(&mut counter));
        assert_ne!(a, b);
        assert!(a.starts_with("https://t.me/+") && a.len() == "https://t.me/+".len() + 16);
    }

    #[test]
    fn username_verdicts() {
        assert_eq!(username_verdict("lattice_news"), "checkChatUsernameResultOk");
        assert_eq!(username_verdict("Taken"), "checkChatUsernameResultUsernameOccupied");
        assert_eq!(username_verdict("premium"), "checkChatUsernameResultUsernamePurchasable");
        assert_eq!(username_verdict("9lives"), "checkChatUsernameResultUsernameInvalid");
    }
}
