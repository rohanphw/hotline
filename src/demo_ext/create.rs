//! Demo-mode answers for the requests made by `src/ui/create.rs`.
//!
//! Keeps its own little world next to the core demo data: contacts, private
//! chats opened from the contact list, and the groups and channels created
//! while exploring. Everything a real server would announce is announced, so
//! what gets created shows up in the chat list.

use std::sync::{LazyLock, Mutex};

use serde_json::{Value, json};

use crate::util::now;

const ME: i64 = 1;
const STEP: i64 = 1_048_576;

/// The people in the core demo data: id, first name, last name, accent.
const PEOPLE: [(i64, &str, &str, i64); 8] = [
    (2, "Maya", "Okafor", 2),
    (3, "Tomás", "Rivera", 0),
    (4, "Ingrid", "Solberg", 3),
    (5, "Kenji", "Watanabe", 1),
    (6, "Amara", "Diallo", 6),
    (7, "Leo", "Brandt", 4),
    (8, "Mum", "", 6),
    (9, "Priya", "Nair", 1),
];

/// Private chats that already exist in the core demo data: (user, chat).
const KNOWN_PRIVATE: [(i64, i64); 3] = [(2, 10), (7, 40), (ME, ME)];

/// Amara only lets her contacts add her to groups, to show how that reads.
const PRIVATE_PERSON: i64 = 6;

/// Links nobody can take, besides the ones in use.
const RESERVED: [&str; 3] = ["taken", "telegram", "hotline"];

struct Person {
    id: i64,
    first: String,
    last: String,
    accent: i64,
    phone: String,
}

impl Person {
    fn name(&self) -> String {
        if self.last.is_empty() { self.first.clone() } else { format!("{} {}", self.first, self.last) }
    }

    fn username(&self) -> String {
        if self.phone.is_empty() { self.first.to_lowercase() } else { String::new() }
    }
}

struct Channel {
    /// Chat id and supergroup id are the same number here.
    id: i64,
    title: String,
    description: String,
    username: String,
    link: String,
    members: i64,
}

struct State {
    next_chat: i64,
    next_user: i64,
    next_file: i64,
    people: Vec<Person>,
    /// Private chats opened from here: (user, chat).
    private: Vec<(i64, i64)>,
    channels: Vec<Channel>,
}

impl State {
    fn new() -> Self {
        State {
            next_chat: 200,
            next_user: 300,
            next_file: 9000,
            people: PEOPLE
                .iter()
                .map(|&(id, first, last, accent)| Person {
                    id,
                    first: first.into(),
                    last: last.into(),
                    accent,
                    phone: String::new(),
                })
                .collect(),
            private: Vec::new(),
            channels: Vec::new(),
        }
    }

    fn person(&self, id: i64) -> Option<&Person> {
        self.people.iter().find(|p| p.id == id)
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::new()));

/// Answer `request` if it belongs to this area: (response, follow-up updates).
pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    answer(&mut state, request)
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

fn ok() -> Value {
    json!({"@type": "ok"})
}

fn ids(v: &Value) -> Vec<i64> {
    v.as_array().into_iter().flatten().filter_map(Value::as_i64).collect()
}

fn order(chat_id: i64) -> String {
    (now() * 1000 + chat_id).to_string()
}

/// A chat as TDLib describes it, both in answers and in `updateNewChat`.
fn chat(id: i64, title: &str, kind: Value, accent: i64, last_message: Value, listed: bool) -> Value {
    let positions = if listed {
        json!([{"list": {"@type": "chatListMain"}, "order": order(id), "is_pinned": false}])
    } else {
        json!([])
    };
    let last_id = last_message["id"].as_i64().unwrap_or(0);
    json!({
        "@type": "chat", "id": id, "title": title, "type": kind, "accent_color_id": accent,
        "unread_count": 0, "unread_mention_count": 0,
        "last_read_inbox_message_id": last_id, "last_read_outbox_message_id": last_id,
        "notification_settings": {"use_default_mute_for": true, "mute_for": 0},
        "last_message": last_message, "positions": positions,
    })
}

/// The service message a chat starts with.
fn first_message(chat_id: i64, from_chat: bool, content: Value) -> Value {
    let sender_id = if from_chat {
        json!({"@type": "messageSenderChat", "chat_id": chat_id})
    } else {
        json!({"@type": "messageSenderUser", "user_id": ME})
    };
    json!({
        "@type": "message", "id": STEP, "chat_id": chat_id, "sender_id": sender_id,
        "is_channel_post": from_chat, "is_outgoing": !from_chat, "date": now(), "edit_date": 0,
        "media_album_id": "0", "content": content,
    })
}

fn supergroup_update(channel: &Channel) -> Value {
    let usernames = if channel.username.is_empty() {
        Value::Null
    } else {
        json!({"@type": "usernames", "active_usernames": [channel.username], "disabled_usernames": [],
               "editable_username": channel.username})
    };
    json!({"@type": "updateSupergroup", "supergroup": {
        "@type": "supergroup", "id": channel.id, "usernames": usernames, "date": now(),
        "status": {"@type": "chatMemberStatusCreator", "is_member": true},
        "member_count": channel.members, "is_channel": true,
    }})
}

fn channel_chat(channel: &Channel, last_message: Value) -> Value {
    let kind = json!({"@type": "chatTypeSupergroup", "supergroup_id": channel.id, "is_channel": true});
    chat(channel.id, &channel.title, kind, channel.id % 7, last_message, true)
}

fn valid_username(name: &str) -> bool {
    (5..=32).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

fn username_taken(state: &State, chat_id: i64, name: &str) -> bool {
    let name = name.to_lowercase();
    RESERVED.contains(&name.as_str())
        || name == "you"
        || state.people.iter().any(|p| p.username() == name)
        || state.channels.iter().any(|c| c.id != chat_id && c.username.to_lowercase() == name)
}

/// The private chat with someone, opening it if this is the first time.
fn private_chat(state: &mut State, user_id: i64) -> Option<(Value, Vec<Value>)> {
    let kind = json!({"@type": "chatTypePrivate", "user_id": user_id});
    if user_id == ME {
        return Some((chat(ME, "Saved Messages", kind, 5, Value::Null, false), vec![]));
    }
    let person = state.person(user_id)?;
    let (name, accent) = (person.name(), person.accent);
    let known = KNOWN_PRIVATE.iter().chain(state.private.iter()).find(|(user, _)| *user == user_id).map(|(_, chat)| *chat);
    if let Some(chat_id) = known {
        return Some((chat(chat_id, &name, kind, accent, Value::Null, false), vec![]));
    }
    // A chat nobody has written in yet exists, but isn't in the chat list.
    let chat_id = 100 + user_id;
    state.private.push((user_id, chat_id));
    let new = chat(chat_id, &name, kind, accent, Value::Null, false);
    Some((new.clone(), vec![json!({"@type": "updateNewChat", "chat": new})]))
}

/// Split the people being added into those who join and those who refuse.
fn invite(state: &State, user_ids: &[i64]) -> (Vec<i64>, Vec<Value>) {
    let mut joined = Vec::new();
    let mut refused = Vec::new();
    for &id in user_ids {
        if id == PRIVATE_PERSON {
            refused.push(json!({
                "@type": "failedToAddMember", "user_id": id,
                "premium_would_allow_invite": false, "premium_required_to_send_messages": false,
            }));
        } else if id != ME && state.person(id).is_some() && !joined.contains(&id) {
            joined.push(id);
        }
    }
    (joined, refused)
}

fn answer(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    Some(match request["@type"].as_str()? {
        "getContacts" => {
            let ids: Vec<i64> = state.people.iter().map(|p| p.id).collect();
            (json!({"@type": "users", "total_count": ids.len(), "user_ids": ids}), vec![])
        }
        "searchContacts" => {
            let query = request["query"].as_str().unwrap_or("").trim().to_lowercase();
            let ids: Vec<i64> = state
                .people
                .iter()
                .filter(|p| {
                    let name = p.name().to_lowercase();
                    query.split_whitespace().all(|word| name.split_whitespace().any(|part| part.starts_with(word)))
                })
                .map(|p| p.id)
                .collect();
            (json!({"@type": "users", "total_count": ids.len(), "user_ids": ids}), vec![])
        }
        "searchPublicChat" => {
            let name = request["username"].as_str().unwrap_or("").trim_start_matches('@').to_lowercase();
            if name.is_empty() {
                return Some((failure("USERNAME_INVALID"), vec![]));
            }
            if let Some(channel) = state.channels.iter().find(|c| c.username.to_lowercase() == name) {
                return Some((channel_chat(channel, Value::Null), vec![]));
            }
            let user = if name == "you" { Some(ME) } else { state.people.iter().find(|p| p.username() == name).map(|p| p.id) };
            match user.and_then(|user| private_chat(state, user)) {
                Some(found) => found,
                None => (failure("USERNAME_NOT_OCCUPIED"), vec![]),
            }
        }
        "createPrivateChat" => {
            let user_id = request["user_id"].as_i64().unwrap_or(0);
            private_chat(state, user_id).unwrap_or_else(|| (failure("USER_ID_INVALID"), vec![]))
        }
        "createNewBasicGroupChat" => {
            let title = request["title"].as_str().unwrap_or("").trim().to_string();
            if title.is_empty() {
                return Some((failure("CHAT_TITLE_EMPTY"), vec![]));
            }
            let (joined, refused) = invite(state, &ids(&request["user_ids"]));
            let id = state.next_chat;
            state.next_chat += 1;
            let created = first_message(
                id,
                false,
                json!({"@type": "messageBasicGroupChatCreate", "title": title, "member_user_ids": joined}),
            );
            let kind = json!({"@type": "chatTypeBasicGroup", "basic_group_id": id});
            let updates = vec![
                json!({"@type": "updateBasicGroup", "basic_group": {
                    "@type": "basicGroup", "id": id, "member_count": joined.len() + 1,
                    "status": {"@type": "chatMemberStatusCreator", "is_member": true}, "is_active": true,
                }}),
                json!({"@type": "updateNewChat", "chat": chat(id, &title, kind, id % 7, created, true)}),
            ];
            (
                json!({"@type": "createdBasicGroupChat", "chat_id": id, "failed_to_add_members": {
                    "@type": "failedToAddMembers", "failed_to_add_members": refused,
                }}),
                updates,
            )
        }
        "createNewSupergroupChat" => {
            let title = request["title"].as_str().unwrap_or("").trim().to_string();
            if title.is_empty() {
                return Some((failure("CHAT_TITLE_EMPTY"), vec![]));
            }
            let description = request["description"].as_str().unwrap_or("").to_string();
            if description.chars().count() > 255 {
                return Some((failure("CHAT_ABOUT_TOO_LONG"), vec![]));
            }
            let id = state.next_chat;
            state.next_chat += 1;
            let channel = Channel { id, title: title.clone(), description, username: String::new(), link: String::new(), members: 1 };
            let created = first_message(id, true, json!({"@type": "messageSupergroupChatCreate", "title": title}));
            let new = channel_chat(&channel, created);
            let updates = vec![supergroup_update(&channel), json!({"@type": "updateNewChat", "chat": new})];
            state.channels.push(channel);
            (new, updates)
        }
        "getSupergroupFullInfo" => {
            let id = request["supergroup_id"].as_i64().unwrap_or(0);
            let channel = state.channels.iter().find(|c| c.id == id)?;
            let link = if channel.link.is_empty() {
                Value::Null
            } else {
                json!({"@type": "chatInviteLink", "invite_link": channel.link, "creator_user_id": ME, "is_primary": true})
            };
            (
                json!({"@type": "supergroupFullInfo", "description": channel.description,
                       "member_count": channel.members, "administrator_count": 1, "invite_link": link}),
                vec![],
            )
        }
        "replacePrimaryChatInviteLink" => {
            let channel = state.channels.iter_mut().find(|c| c.id == chat_id)?;
            // Looks random, stays the same for a given moment and chat.
            let code = format!("{:x}{:x}", now().wrapping_mul(2_654_435_761), chat_id * 7919);
            channel.link = format!("https://t.me/+{}", &code[..code.len().min(16)]);
            (
                json!({"@type": "chatInviteLink", "invite_link": channel.link, "creator_user_id": ME,
                       "date": now(), "is_primary": true, "is_revoked": false}),
                vec![],
            )
        }
        "checkChatUsername" => {
            let name = request["username"].as_str().unwrap_or("");
            let verdict = if !valid_username(name) {
                "checkChatUsernameResultUsernameInvalid"
            } else if username_taken(state, chat_id, name) {
                "checkChatUsernameResultUsernameOccupied"
            } else {
                "checkChatUsernameResultOk"
            };
            (json!({"@type": verdict}), vec![])
        }
        "setSupergroupUsername" => {
            let id = request["supergroup_id"].as_i64().unwrap_or(0);
            let name = request["username"].as_str().unwrap_or("").to_string();
            state.channels.iter().find(|c| c.id == id)?;
            if !name.is_empty() && !valid_username(&name) {
                return Some((failure("USERNAME_INVALID"), vec![]));
            }
            if !name.is_empty() && username_taken(state, id, &name) {
                return Some((failure("USERNAME_OCCUPIED"), vec![]));
            }
            let channel = state.channels.iter_mut().find(|c| c.id == id)?;
            channel.username = name;
            (ok(), vec![supergroup_update(channel)])
        }
        "setChatPhoto" => {
            let path = request["photo"]["photo"]["path"].as_str().unwrap_or("");
            if path.is_empty() {
                return Some((failure("PHOTO_INVALID"), vec![]));
            }
            let file = state.next_file;
            state.next_file += 1;
            let size = json!({"@type": "file", "id": file, "local": {"path": path, "is_downloading_completed": true}});
            (
                ok(),
                vec![json!({"@type": "updateChatPhoto", "chat_id": chat_id,
                            "photo": {"@type": "chatPhotoInfo", "small": size, "big": size}})],
            )
        }
        "addChatMembers" => {
            let (joined, refused) = invite(state, &ids(&request["user_ids"]));
            let mut updates = Vec::new();
            if let Some(channel) = state.channels.iter_mut().find(|c| c.id == chat_id) {
                channel.members += joined.len() as i64;
                updates.push(supergroup_update(channel));
            }
            (json!({"@type": "failedToAddMembers", "failed_to_add_members": refused}), updates)
        }
        "importContacts" => {
            let mut user_ids = Vec::new();
            let mut updates = Vec::new();
            for contact in request["contacts"].as_array().into_iter().flatten() {
                let phone: String = contact["phone_number"].as_str().unwrap_or("").chars().filter(char::is_ascii_digit).collect();
                // Numbers ending in 00 stand in for people who aren't on Telegram.
                if phone.len() < 7 || phone.ends_with("00") {
                    user_ids.push(0);
                    continue;
                }
                let first = contact["first_name"].as_str().unwrap_or("").to_string();
                let last = contact["last_name"].as_str().unwrap_or("").to_string();
                let id = match state.people.iter_mut().find(|p| p.phone == phone) {
                    Some(person) => {
                        person.first = first.clone();
                        person.last = last.clone();
                        person.id
                    }
                    None => {
                        let id = state.next_user;
                        state.next_user += 1;
                        state.people.push(Person { id, first: first.clone(), last: last.clone(), accent: id % 7, phone: phone.clone() });
                        id
                    }
                };
                updates.push(json!({"@type": "updateUser", "user": {
                    "@type": "user", "id": id, "first_name": first, "last_name": last,
                    "usernames": Value::Null, "phone_number": phone, "accent_color_id": id % 7,
                    "status": {"@type": "userStatusRecently"}, "type": {"@type": "userTypeRegular"},
                    "is_contact": true, "is_premium": false, "verification_status": Value::Null,
                }}));
                user_ids.push(id);
            }
            let counts = vec![0; user_ids.len()];
            (json!({"@type": "importedContacts", "user_ids": user_ids, "importer_count": counts}), updates)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ask(state: &mut State, request: Value) -> (Value, Vec<Value>) {
        answer(state, &request).expect("handled here")
    }

    #[test]
    fn contacts_list_and_search() {
        let mut state = State::new();
        let (all, _) = ask(&mut state, json!({"@type": "getContacts"}));
        assert_eq!(all["user_ids"], json!([2, 3, 4, 5, 6, 7, 8, 9]));
        let (found, _) = ask(&mut state, json!({"@type": "searchContacts", "query": "ma", "limit": 50}));
        assert_eq!(found["user_ids"], json!([2]));
        let (found, _) = ask(&mut state, json!({"@type": "searchContacts", "query": "", "limit": 50}));
        assert_eq!(found["total_count"], 8);
    }

    #[test]
    fn private_chats_reuse_existing_ones_and_open_new_ones_once() {
        let mut state = State::new();
        let (maya, updates) = ask(&mut state, json!({"@type": "createPrivateChat", "user_id": 2, "force": false}));
        assert_eq!(maya["id"], 10);
        assert!(updates.is_empty());

        let (kenji, updates) = ask(&mut state, json!({"@type": "createPrivateChat", "user_id": 5, "force": false}));
        assert_eq!(kenji["type"]["user_id"], 5);
        assert_eq!(kenji["title"], "Kenji Watanabe");
        assert_eq!(updates[0]["@type"], "updateNewChat");
        assert_eq!(updates[0]["chat"]["id"], kenji["id"]);
        let (again, updates) = ask(&mut state, json!({"@type": "createPrivateChat", "user_id": 5, "force": false}));
        assert_eq!(again["id"], kenji["id"]);
        assert!(updates.is_empty());

        let (missing, _) = ask(&mut state, json!({"@type": "createPrivateChat", "user_id": 12345, "force": false}));
        assert_eq!(missing["@type"], "error");
        let (by_name, _) = ask(&mut state, json!({"@type": "searchPublicChat", "username": "kenji"}));
        assert_eq!(by_name["id"], kenji["id"]);
        let (nobody, _) = ask(&mut state, json!({"@type": "searchPublicChat", "username": "nobody_here"}));
        assert_eq!(nobody["message"], "USERNAME_NOT_OCCUPIED");
    }

    #[test]
    fn a_new_group_is_announced_and_reports_who_refused() {
        let mut state = State::new();
        let (created, updates) = ask(
            &mut state,
            json!({"@type": "createNewBasicGroupChat", "user_ids": [2, 6, 7], "title": "Trip", "message_auto_delete_time": 0}),
        );
        assert_eq!(created["@type"], "createdBasicGroupChat");
        let id = created["chat_id"].as_i64().unwrap();
        assert_eq!(created["failed_to_add_members"]["failed_to_add_members"][0]["user_id"], 6);
        assert_eq!(updates[0]["basic_group"]["member_count"], 3);
        let new = &updates[1]["chat"];
        assert_eq!(updates[1]["@type"], "updateNewChat");
        assert_eq!(new["id"], id);
        assert_eq!(new["type"]["@type"], "chatTypeBasicGroup");
        assert_eq!(new["last_message"]["content"]["member_user_ids"], json!([2, 7]));
        assert_ne!(new["positions"][0]["order"], "0");

        let (empty, _) = ask(&mut state, json!({"@type": "createNewBasicGroupChat", "user_ids": [], "title": " "}));
        assert_eq!(empty["message"], "CHAT_TITLE_EMPTY");
        let (solo, _) = ask(&mut state, json!({"@type": "createNewBasicGroupChat", "user_ids": [], "title": "Notes"}));
        assert_ne!(solo["chat_id"], created["chat_id"]);
    }

    #[test]
    fn a_new_channel_gets_a_link_a_username_and_subscribers() {
        let mut state = State::new();
        let (channel, updates) = ask(
            &mut state,
            json!({"@type": "createNewSupergroupChat", "title": "Daily", "is_channel": true, "description": "News"}),
        );
        let id = channel["id"].as_i64().unwrap();
        let supergroup = channel["type"]["supergroup_id"].as_i64().unwrap();
        assert_eq!(channel["type"]["is_channel"], true);
        assert_eq!(updates[0]["supergroup"]["status"]["@type"], "chatMemberStatusCreator");
        assert_eq!(updates[1]["chat"]["last_message"]["is_channel_post"], true);

        let (info, _) = ask(&mut state, json!({"@type": "getSupergroupFullInfo", "supergroup_id": supergroup}));
        assert!(info["invite_link"].is_null());
        let (link, _) = ask(&mut state, json!({"@type": "replacePrimaryChatInviteLink", "chat_id": id}));
        assert!(link["invite_link"].as_str().unwrap().starts_with("https://t.me/+"));
        let (info, _) = ask(&mut state, json!({"@type": "getSupergroupFullInfo", "supergroup_id": supergroup}));
        assert_eq!(info["invite_link"]["invite_link"], link["invite_link"]);
        assert_eq!(info["description"], "News");

        let check = |state: &mut State, name: &str| ask(state, json!({"@type": "checkChatUsername", "chat_id": id, "username": name})).0;
        assert_eq!(check(&mut state, "ab")["@type"], "checkChatUsernameResultUsernameInvalid");
        assert_eq!(check(&mut state, "taken")["@type"], "checkChatUsernameResultUsernameOccupied");
        assert_eq!(check(&mut state, "ingrid")["@type"], "checkChatUsernameResultUsernameOccupied");
        assert_eq!(check(&mut state, "daily_news")["@type"], "checkChatUsernameResultOk");

        let set = json!({"@type": "setSupergroupUsername", "supergroup_id": supergroup, "username": "daily_news"});
        let (done, updates) = ask(&mut state, set);
        assert_eq!(done["@type"], "ok");
        assert_eq!(updates[0]["supergroup"]["usernames"]["active_usernames"][0], "daily_news");
        // Its own link stays available to it, and it can be found by it.
        assert_eq!(check(&mut state, "daily_news")["@type"], "checkChatUsernameResultOk");
        let (found, _) = ask(&mut state, json!({"@type": "searchPublicChat", "username": "Daily_News"}));
        assert_eq!(found["id"], id);
        let taken = json!({"@type": "setSupergroupUsername", "supergroup_id": supergroup, "username": "telegram"});
        assert_eq!(ask(&mut state, taken).0["message"], "USERNAME_OCCUPIED");
        let cleared = json!({"@type": "setSupergroupUsername", "supergroup_id": supergroup, "username": ""});
        let (_, updates) = ask(&mut state, cleared);
        assert!(updates[0]["supergroup"]["usernames"].is_null());

        let (failed, updates) = ask(&mut state, json!({"@type": "addChatMembers", "chat_id": id, "user_ids": [2, 3, 6]}));
        assert_eq!(failed["failed_to_add_members"].as_array().unwrap().len(), 1);
        assert_eq!(updates[0]["supergroup"]["member_count"], 3);

        let (photo, updates) = ask(
            &mut state,
            json!({"@type": "setChatPhoto", "chat_id": id, "photo": {"@type": "inputChatPhotoStatic",
                   "photo": {"@type": "inputFileLocal", "path": "/tmp/a.jpg"}}}),
        );
        assert_eq!(photo["@type"], "ok");
        assert_eq!(updates[0]["photo"]["small"]["local"]["path"], "/tmp/a.jpg");

        // Chats that aren't ours are left to the other areas.
        assert!(answer(&mut state, &json!({"@type": "getSupergroupFullInfo", "supergroup_id": 20})).is_none());
        assert!(answer(&mut state, &json!({"@type": "somethingElse"})).is_none());
    }

    #[test]
    fn importing_a_number_adds_a_contact_unless_it_is_not_on_telegram() {
        let mut state = State::new();
        let import = |phone: &str| {
            json!({"@type": "importContacts", "contacts": [
                {"@type": "importedContact", "phone_number": phone, "first_name": "Ada", "last_name": "Stone"}]})
        };
        let (answer, updates) = ask(&mut state, import("+442079460958"));
        let id = answer["user_ids"][0].as_i64().unwrap();
        assert_ne!(id, 0);
        assert_eq!(updates[0]["user"]["first_name"], "Ada");
        assert_eq!(updates[0]["user"]["phone_number"], "442079460958");
        // The same number again is the same person.
        assert_eq!(ask(&mut state, import("+44 20 7946 0958")).0["user_ids"][0], id);

        let (answer, updates) = ask(&mut state, import("+442079460900"));
        assert_eq!(answer["user_ids"], json!([0]));
        assert!(updates.is_empty());

        let (contacts, _) = ask(&mut state, json!({"@type": "getContacts"}));
        assert!(contacts["user_ids"].as_array().unwrap().contains(&json!(id)));
        let (chat, updates) = ask(&mut state, json!({"@type": "createPrivateChat", "user_id": id, "force": false}));
        assert_eq!(chat["title"], "Ada Stone");
        assert_eq!(updates.len(), 1);
    }
}
