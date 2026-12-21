//! Sidebar organisation for the canned chats: pin order, archive, read
//! state, timed mute, notification sounds and exceptions, and clear versus
//! delete. Saved Messages and the feature-owned chats stay on their own routes.

use serde_json::{Value, json};

use super::{ME, State, failure};
use crate::util::now;

/// Private, group and channel chats the core script puts in the sidebar.
const CORE: [i64; 5] = [10, 20, 30, 40, 50];
const PIN_LIMIT: usize = 5;
/// Telegram treats a year-and-a-day (and `i32::MAX`) as mute forever.
const MUTE_FOREVER: i64 = 366 * 86_400;

pub(super) fn handle(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    let kind = request["@type"].as_str().unwrap_or("");
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    // Saved Messages and every chat another demo area owns keep their handlers.
    if chat_id == ME || (chat_id != 0 && !CORE.contains(&chat_id) && kind != "setPinnedChats") {
        return None;
    }
    if !matches!(
        kind,
        "setChatNotificationSettings"
            | "getChatNotificationSettingsExceptions"
            | "getSavedNotificationSounds"
            | "setPinnedChats"
            | "toggleChatIsPinned"
            | "addChatToList"
            | "toggleChatIsMarkedAsUnread"
            | "deleteChat"
            | "deleteChatHistory"
    ) {
        return None;
    }
    if matches!(kind, "setPinnedChats" | "toggleChatIsPinned" | "addChatToList") && !known_list(&request["chat_list"]) {
        return None;
    }
    ensure(state);
    let mut updates = sweep(state, now());
    let ok = json!({"@type": "ok"});
    let answer = match kind {
        "getSavedNotificationSounds" => (sounds(), vec![]),
        "getChatNotificationSettingsExceptions" => (exceptions(state, request), vec![]),
        "setChatNotificationSettings" => match note_settings(state, chat_id, &request["notification_settings"]) {
            Some(settings) => (
                ok,
                vec![json!({"@type": "updateChatNotificationSettings", "chat_id": chat_id, "notification_settings": settings})],
            ),
            None => (failure("CHAT_ID_INVALID"), vec![]),
        },
        "setPinnedChats" => match set_pins(state, &request["chat_list"], &ids(&request["chat_ids"])) {
            Ok(positions) => (ok, positions),
            Err(message) => (failure(message), vec![]),
        },
        "toggleChatIsPinned" => {
            let list = &request["chat_list"];
            let pinned = pins_of(state, list);
            let on = request["is_pinned"].as_bool().unwrap_or(false);
            if on && !pinned.contains(&chat_id) && pinned.len() >= PIN_LIMIT {
                (failure("PINNED_CHATS_TOO_MUCH"), vec![])
            } else if !on_list(state, chat_id, list) {
                (failure("CHAT_NOT_IN_LIST"), vec![])
            } else {
                let mut next = pinned;
                next.retain(|id| *id != chat_id);
                if on {
                    next.insert(0, chat_id);
                }
                match set_pins(state, list, &next) {
                    Ok(positions) => (ok, positions),
                    Err(message) => (failure(message), vec![]),
                }
            }
        }
        "addChatToList" => match move_list(state, chat_id, &request["chat_list"]) {
            Ok(positions) => (ok, positions),
            Err(message) => (failure(message), vec![]),
        },
        "toggleChatIsMarkedAsUnread" => {
            if !core(chat_id) || gone(state, chat_id) {
                (failure("CHAT_ID_INVALID"), vec![])
            } else {
                let marked = request["is_marked_as_unread"].as_bool().unwrap_or(false);
                state.extra["organization"]["unread"][chat_id.to_string()] = json!(marked);
                (
                    ok,
                    vec![json!({"@type": "updateChatIsMarkedAsUnread", "chat_id": chat_id, "is_marked_as_unread": marked})],
                )
            }
        }
        "deleteChat" => match delete_chat(state, chat_id) {
            Ok(extra) => (ok, extra),
            Err(message) => (failure(message), vec![]),
        },
        "deleteChatHistory" => {
            let revoke = request["revoke"].as_bool().unwrap_or(false);
            let remove = request["remove_from_chat_list"].as_bool().unwrap_or(false);
            match clear_history(state, chat_id, revoke, remove) {
                Ok(extra) => (ok, extra),
                Err(message) => (failure(message), vec![]),
            }
        }
        _ => return None,
    };
    updates.extend(answer.1);
    Some((answer.0, updates))
}

fn core(chat_id: i64) -> bool {
    CORE.contains(&chat_id)
}

fn known_list(list: &Value) -> bool {
    matches!(list["@type"].as_str(), Some("chatListMain" | "chatListArchive" | "chatListFolder"))
}

fn ensure(state: &mut State) {
    if state.extra["organization"].is_object() {
        return;
    }
    let mut notes = serde_json::Map::new();
    for chat in CORE {
        // The channel is the one canned chat with its own mute; everyone else follows scope.
        let (muted, mute_for) = if chat == 30 { (false, 86_400) } else { (true, 0) };
        notes.insert(chat.to_string(), json!({"settings": default_note(muted, mute_for), "until": 0}));
    }
    state.extra["organization"] = json!({
        "notes": notes,
        "pins": {"main": [10], "archive": []},
        "archive": [],
        "gone": [],
        "unread": {},
    });
}

fn default_note(use_default_mute: bool, mute_for: i64) -> Value {
    json!({
        "@type": "chatNotificationSettings",
        "use_default_mute_for": use_default_mute, "mute_for": mute_for,
        "use_default_sound": true, "sound_id": "0",
        "use_default_show_preview": true, "show_preview": true,
        "use_default_mute_stories": true, "mute_stories": false,
        "use_default_story_sound": true, "story_sound_id": "0",
        "use_default_show_story_poster": true, "show_story_poster": true,
        "use_default_disable_pinned_message_notifications": true, "disable_pinned_message_notifications": false,
        "use_default_disable_mention_notifications": true, "disable_mention_notifications": false,
    })
}

fn sounds() -> Value {
    // `sound_id` 0 means the sound is off. A default alert is `use_default_sound`, not a saved row.
    let sound = |id: i64, title: &str, duration: i64| {
        json!({
            "@type": "notificationSound", "id": id.to_string(), "duration": duration, "date": 0,
            "title": title, "data": "",
            "sound": {"@type": "file", "id": id, "size": 0, "expected_size": 0, "local": {
                "path": "", "can_be_downloaded": true, "is_downloading_active": false,
                "is_downloading_completed": false, "downloaded_size": 0,
            }},
        })
    };
    json!({"@type": "notificationSounds", "notification_sounds": [sound(2, "Note", 2), sound(3, "Chime", 1)]})
}

fn note_settings(state: &mut State, chat_id: i64, incoming: &Value) -> Option<Value> {
    if !core(chat_id) || gone(state, chat_id) || incoming["@type"] != "chatNotificationSettings" {
        return None;
    }
    let settings = incoming.clone();
    let mute_for = int(&settings["mute_for"]);
    let until = if settings["use_default_mute_for"] == true || mute_for <= 0 || mute_for >= MUTE_FOREVER {
        0
    } else {
        now().saturating_add(mute_for)
    };
    let key = chat_id.to_string();
    state.extra["organization"]["notes"][&key] = json!({"settings": settings, "until": until});
    Some(state.extra["organization"]["notes"][&key]["settings"].clone())
}

/// Drop timed mutes that have run out. Other chats keep their settings.
fn sweep(state: &mut State, at: i64) -> Vec<Value> {
    let mut updates = Vec::new();
    let Some(notes) = state.extra["organization"]["notes"].as_object() else { return updates };
    let due: Vec<String> = notes
        .iter()
        .filter(|(_, note)| {
            let until = int(&note["until"]);
            until > 0 && until <= at && int(&note["settings"]["mute_for"]) > 0
        })
        .map(|(id, _)| id.clone())
        .collect();
    for id in due {
        state.extra["organization"]["notes"][&id]["until"] = json!(0);
        state.extra["organization"]["notes"][&id]["settings"]["mute_for"] = json!(0);
        let chat_id: i64 = id.parse().unwrap_or(0);
        let settings = state.extra["organization"]["notes"][&id]["settings"].clone();
        updates.push(json!({"@type": "updateChatNotificationSettings", "chat_id": chat_id, "notification_settings": settings}));
    }
    updates
}

fn exceptions(state: &State, request: &Value) -> Value {
    let scope = request["scope"]["@type"].as_str();
    let compare_sound = request["compare_sound"].as_bool().unwrap_or(false);
    let ids: Vec<i64> = CORE
        .into_iter()
        .filter(|chat| scope.is_none_or(|name| scope_name(*chat) == name))
        .filter(|chat| !gone(state, *chat) && is_exception(state, *chat, compare_sound))
        .collect();
    json!({"@type": "chats", "total_count": ids.len(), "chat_ids": ids})
}

fn scope_name(chat: i64) -> &'static str {
    match chat {
        30 => "notificationSettingsScopeChannelChats",
        20 | 50 => "notificationSettingsScopeGroupChats",
        _ => "notificationSettingsScopePrivateChats",
    }
}

fn is_exception(state: &State, chat: i64, compare_sound: bool) -> bool {
    let settings = &state.extra["organization"]["notes"][chat.to_string()]["settings"];
    if settings["use_default_mute_for"] != true {
        let scope = &state.account["scopes"][scope_name(chat)];
        let chat_muted = int(&settings["mute_for"]) > 0;
        let scope_muted = int(&scope["mute_for"]) > 0;
        if chat_muted != scope_muted || int(&settings["mute_for"]) != int(&scope["mute_for"]) {
            return true;
        }
    }
    if settings["use_default_show_preview"] != true {
        return true;
    }
    compare_sound && settings["use_default_sound"] != true
}

fn list_key(list: &Value) -> String {
    match list["@type"].as_str() {
        Some("chatListArchive") => "archive".into(),
        Some("chatListFolder") => format!("folder:{}", int(&list["chat_folder_id"])),
        _ => "main".into(),
    }
}

fn pins_of(state: &State, list: &Value) -> Vec<i64> {
    let key = list_key(list);
    state.extra["organization"]["pins"][&key].as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

fn on_list(state: &State, chat: i64, list: &Value) -> bool {
    if !core(chat) || gone(state, chat) {
        return false;
    }
    match list["@type"].as_str() {
        Some("chatListArchive") => archived(state, chat),
        Some("chatListMain") => !archived(state, chat),
        Some("chatListFolder") => folder_has(state, int(&list["chat_folder_id"]), chat),
        _ => false,
    }
}

fn archived(state: &State, chat: i64) -> bool {
    state.extra["organization"]["archive"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_i64() == Some(chat)))
}

fn gone(state: &State, chat: i64) -> bool {
    state.extra["organization"]["gone"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_i64() == Some(chat)))
}

fn folder_has(state: &State, folder_id: i64, chat: i64) -> bool {
    state.extra["folders"].as_array().into_iter().flatten().any(|entry| {
        entry["id"].as_i64() == Some(folder_id)
            && entry["folder"]["included_chat_ids"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_i64() == Some(chat)))
            || entry["id"].as_i64() == Some(folder_id)
                && entry["folder"]["pinned_chat_ids"].as_array().is_some_and(|ids| ids.iter().any(|id| id.as_i64() == Some(chat)))
    })
}

fn set_pins(state: &mut State, list: &Value, chats: &[i64]) -> Result<Vec<Value>, &'static str> {
    if chats.len() > PIN_LIMIT {
        return Err("PINNED_CHATS_TOO_MUCH");
    }
    if chats.iter().any(|chat| !on_list(state, *chat, list)) {
        return Err("CHAT_NOT_IN_LIST");
    }
    let key = list_key(list);
    let previous = pins_of(state, list);
    state.extra["organization"]["pins"][&key] = json!(chats);
    if let Some(folder_id) = (list["@type"] == "chatListFolder").then(|| int(&list["chat_folder_id"])) {
        if let Some(entry) = state.extra["folders"].as_array_mut().and_then(|folders| folders.iter_mut().find(|entry| entry["id"].as_i64() == Some(folder_id))) {
            entry["folder"]["pinned_chat_ids"] = json!(chats);
        }
    }
    let mut affected = previous;
    for chat in chats {
        if !affected.contains(chat) {
            affected.push(*chat);
        }
    }
    Ok(affected.into_iter().map(|chat| position_update(state, chat, list)).collect())
}

fn position_update(state: &State, chat: i64, list: &Value) -> Value {
    let pins = pins_of(state, list);
    let (order, pinned) = match pins.iter().position(|id| *id == chat) {
        Some(rank) => ((1i64 << 52) - rank as i64, true),
        None => (unpinned_order(state, chat), false),
    };
    json!({"@type": "updateChatPosition", "chat_id": chat, "position": {
        "@type": "chatPosition", "list": list, "order": order.to_string(), "is_pinned": pinned,
    }})
}

fn unpinned_order(state: &State, chat: i64) -> i64 {
    state
        .history
        .iter()
        .find(|(id, _)| *id == chat)
        .and_then(|(_, messages)| messages.last())
        .and_then(|message| message["date"].as_i64())
        .unwrap_or(1)
        * 1000
        + chat
}

fn move_list(state: &mut State, chat: i64, list: &Value) -> Result<Vec<Value>, &'static str> {
    if !core(chat) || gone(state, chat) {
        return Err("CHAT_ID_INVALID");
    }
    match list["@type"].as_str() {
        Some("chatListArchive") => {
            if archived(state, chat) {
                return Ok(vec![]);
            }
            state.extra["organization"]["archive"].as_array_mut().map(|ids| ids.push(json!(chat)));
            drop_pin(state, "main", chat);
            Ok(vec![
                json!({"@type": "updateChatRemovedFromList", "chat_id": chat, "chat_list": {"@type": "chatListMain"}}),
                json!({"@type": "updateChatPosition", "chat_id": chat, "position": {
                    "list": {"@type": "chatListMain"}, "order": "0", "is_pinned": false,
                }}),
                position_update(state, chat, list),
            ])
        }
        Some("chatListMain") => {
            if !archived(state, chat) {
                return Ok(vec![]);
            }
            if let Some(ids) = state.extra["organization"]["archive"].as_array_mut() {
                ids.retain(|id| id.as_i64() != Some(chat));
            }
            drop_pin(state, "archive", chat);
            Ok(vec![
                json!({"@type": "updateChatRemovedFromList", "chat_id": chat, "chat_list": {"@type": "chatListArchive"}}),
                json!({"@type": "updateChatPosition", "chat_id": chat, "position": {
                    "list": {"@type": "chatListArchive"}, "order": "0", "is_pinned": false,
                }}),
                position_update(state, chat, list),
            ])
        }
        Some("chatListFolder") => {
            let folder_id = int(&list["chat_folder_id"]);
            let Some(entry) = state.extra["folders"].as_array_mut().and_then(|folders| {
                folders.iter_mut().find(|entry| entry["id"].as_i64() == Some(folder_id))
            }) else {
                return Err("CHATLIST_INVALID");
            };
            let included = entry["folder"]["included_chat_ids"].as_array_mut().ok_or("CHATLIST_INVALID")?;
            if !included.iter().any(|id| id.as_i64() == Some(chat)) {
                included.push(json!(chat));
            }
            Ok(vec![
                json!({"@type": "updateChatFolders", "chat_folders": folder_infos(state), "main_chat_list_position": 0, "are_tags_enabled": false}),
                position_update(state, chat, list),
            ])
        }
        _ => Err("CHATLIST_INVALID"),
    }
}

fn folder_infos(state: &State) -> Vec<Value> {
    state.extra["folders"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            json!({"@type": "chatFolderInfo", "id": entry["id"], "name": entry["folder"]["name"],
                   "color_id": entry["folder"]["color_id"], "is_shareable": false, "has_my_invite_links": false})
        })
        .collect()
}

fn drop_pin(state: &mut State, key: &str, chat: i64) {
    if let Some(pins) = state.extra["organization"]["pins"][key].as_array_mut() {
        pins.retain(|id| id.as_i64() != Some(chat));
    }
}

/// Who may clear history, and who may delete the chat itself.
fn rights(chat: i64) -> (bool, bool, bool) {
    // (clear locally, revoke for everyone, delete the chat)
    match chat {
        10 | 40 => (true, true, true),
        20 => (true, true, false),
        30 => (true, false, false),
        50 => (true, false, true),
        _ => (false, false, false),
    }
}

fn clear_history(state: &mut State, chat: i64, revoke: bool, remove: bool) -> Result<Vec<Value>, &'static str> {
    let (clear, may_revoke, _) = rights(chat);
    if !clear || gone(state, chat) {
        return Err("CHAT_ID_INVALID");
    }
    if revoke && !may_revoke {
        return Err("CHAT_ADMIN_REQUIRED");
    }
    let ids: Vec<i64> = state
        .history
        .iter()
        .find(|(id, _)| *id == chat)
        .map(|(_, messages)| messages.iter().filter_map(|m| m["id"].as_i64()).collect())
        .unwrap_or_default();
    if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat) {
        messages.clear();
    }
    let mut updates = vec![
        json!({"@type": "updateDeleteMessages", "chat_id": chat, "message_ids": ids, "is_permanent": true, "from_cache": false}),
        json!({"@type": "updateChatLastMessage", "chat_id": chat, "last_message": null, "positions": []}),
    ];
    if remove {
        updates.extend(remove_from_lists(state, chat));
    }
    Ok(updates)
}

fn delete_chat(state: &mut State, chat: i64) -> Result<Vec<Value>, &'static str> {
    let (_, _, delete) = rights(chat);
    if !core(chat) || gone(state, chat) {
        return Err("CHAT_ID_INVALID");
    }
    if !delete {
        return Err("CHAT_CANT_BE_DELETED");
    }
    clear_history(state, chat, false, true)
}

fn remove_from_lists(state: &mut State, chat: i64) -> Vec<Value> {
    state.extra["organization"]["gone"].as_array_mut().map(|ids| ids.push(json!(chat)));
    if let Some(ids) = state.extra["organization"]["archive"].as_array_mut() {
        ids.retain(|id| id.as_i64() != Some(chat));
    }
    drop_pin(state, "main", chat);
    drop_pin(state, "archive", chat);
    let mut updates = vec![
        json!({"@type": "updateChatRemovedFromList", "chat_id": chat, "chat_list": {"@type": "chatListMain"}}),
        json!({"@type": "updateChatPosition", "chat_id": chat, "position": {
            "list": {"@type": "chatListMain"}, "order": "0", "is_pinned": false,
        }}),
    ];
    if let Some(folders) = state.extra["folders"].as_array() {
        for entry in folders {
            let id = entry["id"].as_i64().unwrap_or(0);
            updates.push(json!({"@type": "updateChatPosition", "chat_id": chat, "position": {
                "list": {"@type": "chatListFolder", "chat_folder_id": id}, "order": "0", "is_pinned": false,
            }}));
        }
    }
    updates
}

fn ids(value: &Value) -> Vec<i64> {
    value.as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

fn int(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_str().and_then(|text| text.parse().ok())).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo::Demo;

    fn ask(demo: &Demo, request: Value) -> (Value, Vec<Value>) {
        demo.handle(&request)
    }

    fn settings(mute_for: i64, sound: i64) -> Value {
        let mut note = default_note(false, mute_for);
        note["use_default_sound"] = json!(false);
        note["sound_id"] = json!(sound.to_string());
        note
    }

    #[test]
    fn pin_order_archive_and_read_state() {
        let demo = Demo::new();
        let (answer, updates) = ask(&demo, json!({
            "@type": "setPinnedChats",
            "chat_list": {"@type": "chatListMain"},
            "chat_ids": [40, 10],
        }));
        assert_eq!(answer["@type"], "ok");
        let order = |id: i64| {
            updates.iter().find(|u| u["chat_id"] == id).unwrap()["position"]["order"].as_str().unwrap().parse::<i64>().unwrap()
        };
        assert!(order(40) > order(10));
        assert_eq!(updates.iter().find(|u| u["chat_id"] == 40).unwrap()["position"]["is_pinned"], true);
        assert_eq!(updates.iter().find(|u| u["chat_id"] == 20).map(|u| &u["position"]["is_pinned"]), None);

        let (answer, updates) = ask(&demo, json!({
            "@type": "addChatToList", "chat_id": 40,
            "chat_list": {"@type": "chatListArchive"},
        }));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.iter().any(|u| u["@type"] == "updateChatRemovedFromList" && u["chat_list"]["@type"] == "chatListMain"));
        assert!(updates.iter().any(|u| u["position"]["list"]["@type"] == "chatListArchive" && u["position"]["order"] != "0"));

        let (answer, _) = ask(&demo, json!({
            "@type": "setPinnedChats",
            "chat_list": {"@type": "chatListMain"},
            "chat_ids": [40],
        }));
        assert_eq!(answer["message"], "CHAT_NOT_IN_LIST");

        let (answer, updates) = ask(&demo, json!({
            "@type": "toggleChatIsMarkedAsUnread", "chat_id": 10, "is_marked_as_unread": true,
        }));
        assert_eq!(answer["@type"], "ok");
        assert_eq!(updates[0]["is_marked_as_unread"], true);
    }

    #[test]
    fn timed_mute_sound_and_exceptions_stay_per_chat() {
        let demo = Demo::new();
        let (saved, _) = ask(&demo, json!({"@type": "getSavedNotificationSounds"}));
        assert_eq!(saved["@type"], "notificationSounds");
        let rows = saved["notification_sounds"].as_array().unwrap();
        assert!(rows.iter().all(|row| row["@type"] == "notificationSound"
            && row["sound"]["@type"] == "file"
            && row["sound"]["local"].is_object()
            && row["id"] != "0"
            && row["id"] != 0));
        let (answer, updates) = ask(&demo, json!({
            "@type": "setChatNotificationSettings", "chat_id": 10,
            "notification_settings": settings(3600, 2),
        }));
        assert_eq!(answer["@type"], "ok");
        assert_eq!(updates[0]["notification_settings"]["sound_id"], "2");
        assert_eq!(updates[0]["chat_id"], 10);

        ask(&demo, json!({
            "@type": "setChatNotificationSettings", "chat_id": 40,
            "notification_settings": settings(7200, 3),
        }));
        ask(&demo, json!({
            "@type": "setScopeNotificationSettings",
            "scope": {"@type": "notificationSettingsScopePrivateChats"},
            "notification_settings": {"@type": "scopeNotificationSettings", "mute_for": 0, "sound_id": "1", "show_preview": false},
        }));

        let (listed, _) = ask(&demo, json!({
            "@type": "getChatNotificationSettingsExceptions",
            "scope": {"@type": "notificationSettingsScopePrivateChats"},
            "compare_sound": true,
        }));
        let ids = listed["chat_ids"].as_array().unwrap();
        assert!(ids.contains(&json!(10)) && ids.contains(&json!(40)));
        assert!(!ids.contains(&json!(20)));

        let (answer, updates) = ask(&demo, json!({
            "@type": "setChatNotificationSettings", "chat_id": 10,
            "notification_settings": settings(0, 2),
        }));
        assert_eq!(updates[0]["notification_settings"]["mute_for"], 0);
        assert_eq!(updates[0]["notification_settings"]["sound_id"], "2");
        assert_eq!(answer["@type"], "ok");
        let (listed, _) = ask(&demo, json!({
            "@type": "getChatNotificationSettingsExceptions",
            "scope": {"@type": "notificationSettingsScopePrivateChats"},
            "compare_sound": false,
        }));
        let ids = listed["chat_ids"].as_array().unwrap();
        assert!(!ids.contains(&json!(10)));
        assert!(ids.contains(&json!(40)));
    }

    #[test]
    fn expiry_clears_only_the_due_chat() {
        let demo = Demo::new();
        ask(&demo, json!({"@type": "setChatNotificationSettings", "chat_id": 10, "notification_settings": settings(30, 2)}));
        ask(&demo, json!({"@type": "setChatNotificationSettings", "chat_id": 40, "notification_settings": settings(3600, 3)}));
        let mut state = demo.state.lock().unwrap();
        let at = int(&state.extra["organization"]["notes"]["10"]["until"]);
        let updates = sweep(&mut state, at);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0]["chat_id"], 10);
        assert_eq!(updates[0]["notification_settings"]["mute_for"], 0);
        assert_eq!(updates[0]["notification_settings"]["sound_id"], "2");
        assert_eq!(state.extra["organization"]["notes"]["40"]["settings"]["mute_for"], 3600);
        assert_eq!(state.extra["organization"]["notes"]["40"]["settings"]["sound_id"], "3");
    }

    #[test]
    fn folder_edit_pins_and_membership() {
        let demo = Demo::new();
        let (folder, _) = ask(&demo, json!({"@type": "getChatFolder", "chat_folder_id": 2}));
        let mut edited = folder;
        edited["included_chat_ids"] = json!([10, 20, 40]);
        edited["pinned_chat_ids"] = json!([40, 10]);
        let (answer, updates) = ask(&demo, json!({"@type": "editChatFolder", "chat_folder_id": 2, "folder": edited}));
        assert_eq!(answer["@type"], "chatFolderInfo");
        let pinned = updates.iter().find(|u| u["chat_id"] == 40 && u["position"]["list"]["chat_folder_id"] == 2).unwrap();
        assert_eq!(pinned["position"]["is_pinned"], true);
        let removed = updates.iter().find(|u| u["chat_id"] == 30 && u["position"]["list"]["chat_folder_id"] == 2).unwrap();
        assert_eq!(removed["position"]["order"], "0");

        let (answer, updates) = ask(&demo, json!({
            "@type": "addChatToList", "chat_id": 50,
            "chat_list": {"@type": "chatListFolder", "chat_folder_id": 2},
        }));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.iter().any(|u| u["chat_id"] == 50));
        let (folder, _) = ask(&demo, json!({"@type": "getChatFolder", "chat_folder_id": 2}));
        assert!(folder["included_chat_ids"].as_array().unwrap().contains(&json!(50)));
    }

    #[test]
    fn clear_and_delete_follow_eligibility() {
        let demo = Demo::new();
        let (answer, _) = ask(&demo, json!({"@type": "deleteChatHistory", "chat_id": 30, "remove_from_chat_list": false, "revoke": true}));
        assert_eq!(answer["message"], "CHAT_ADMIN_REQUIRED");
        let (answer, updates) = ask(&demo, json!({"@type": "deleteChatHistory", "chat_id": 30, "remove_from_chat_list": false, "revoke": false}));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.iter().any(|u| u["@type"] == "updateDeleteMessages"));
        assert!(updates.iter().all(|u| u["@type"] != "updateChatRemovedFromList"));

        let (answer, _) = ask(&demo, json!({"@type": "deleteChat", "chat_id": 20}));
        assert_eq!(answer["message"], "CHAT_CANT_BE_DELETED");
        let (answer, _) = ask(&demo, json!({"@type": "deleteChatHistory", "chat_id": 50, "remove_from_chat_list": false, "revoke": true}));
        assert_eq!(answer["message"], "CHAT_ADMIN_REQUIRED");

        let (answer, updates) = ask(&demo, json!({"@type": "deleteChatHistory", "chat_id": 10, "remove_from_chat_list": false, "revoke": true}));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.iter().any(|u| u["@type"] == "updateChatLastMessage" && u["last_message"].is_null()));
        assert!(updates.iter().all(|u| u["@type"] != "updateChatRemovedFromList"));

        let (answer, updates) = ask(&demo, json!({"@type": "deleteChat", "chat_id": 40}));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.iter().any(|u| u["@type"] == "updateChatRemovedFromList"));
        let (answer, _) = ask(&demo, json!({"@type": "deleteChat", "chat_id": 40}));
        assert_eq!(answer["message"], "CHAT_ID_INVALID");

        // Saved Messages stays on the other route: this module does not claim it.
        let (answer, updates) = ask(&demo, json!({"@type": "deleteChat", "chat_id": 1}));
        assert_eq!(answer["@type"], "ok");
        assert!(updates.is_empty());
    }
}
