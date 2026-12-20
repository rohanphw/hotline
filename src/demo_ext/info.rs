//! Demo-mode answers for the requests made by `src/ui/info.rs`: fictional
//! members, contacts and block state for the chats the core demo creates.

use std::{
    collections::{HashMap, HashSet},
    sync::{LazyLock, Mutex},
};

use serde_json::{Value, json};

use crate::util::now;

const ME: i64 = 1;
/// The supergroup, the channel and the basic group of the core demo. Their
/// chat ids and group ids are the same numbers there.
const GROUP: i64 = 20;
const CHANNEL: i64 = 30;
const FAMILY: i64 = 50;
const BOT: i64 = 90;
/// Fictional extra members of the big group, to make its list worth paging.
const EXTRA_FIRST: i64 = 1001;
const EXTRA_COUNT: i64 = 120;

/// The people of the core demo: id, first name, last name, accent color.
const PEOPLE: [(i64, &str, &str, i64); 9] = [
    (1, "You", "", 5),
    (2, "Maya", "Okafor", 2),
    (3, "Tomás", "Rivera", 0),
    (4, "Ingrid", "Solberg", 3),
    (5, "Kenji", "Watanabe", 1),
    (6, "Amara", "Diallo", 6),
    (7, "Leo", "Brandt", 4),
    (8, "Mum", "", 6),
    (9, "Priya", "Nair", 1),
];

const FIRST: [&str; 12] =
    ["Ada", "Bruno", "Chiara", "Dmitri", "Elif", "Farid", "Greta", "Hugo", "Isha", "Jonas", "Keiko", "Luca"];
const LAST: [&str; 10] =
    ["Almeida", "Becker", "Costa", "Duarte", "Eriksen", "Fontaine", "Garcia", "Haddad", "Ivanov", "Jensen"];

struct State {
    /// Chat id -> `chatMember` objects.
    members: HashMap<i64, Vec<Value>>,
    blocked: HashSet<i64>,
    contacts: HashSet<i64>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::new()));

fn sender(user_id: i64) -> Value {
    json!({"@type": "messageSenderUser", "user_id": user_id})
}

fn member(user_id: i64, status: Value, tag: &str, inviter: i64) -> Value {
    json!({
        "@type": "chatMember", "member_id": sender(user_id), "tag": tag,
        "inviter_user_id": inviter, "joined_chat_date": now() - 90 * 86_400, "status": status,
    })
}

fn plain() -> Value {
    json!({"@type": "chatMemberStatusMember", "member_until_date": 0})
}

fn rights(keys: &[&str]) -> Value {
    let mut out = json!({"@type": "chatAdministratorRights", "can_manage_chat": true});
    for key in keys {
        out[*key] = json!(true);
    }
    out
}

fn administrator(can_be_edited: bool, keys: &[&str]) -> Value {
    json!({"@type": "chatMemberStatusAdministrator", "can_be_edited": can_be_edited, "rights": rights(keys)})
}

fn permissions(keys: &[&str]) -> Value {
    let mut out = json!({"@type": "chatPermissions"});
    for key in keys {
        out[*key] = json!(true);
    }
    out
}

const SENDING: [&str; 11] = [
    "can_send_basic_messages", "can_send_audios", "can_send_documents", "can_send_photos", "can_send_videos",
    "can_send_video_notes", "can_send_voice_notes", "can_send_polls", "can_send_other_messages",
    "can_add_link_previews", "can_react_to_messages",
];

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

fn extra_name(id: i64) -> (&'static str, &'static str) {
    let n = (id - EXTRA_FIRST).max(0) as usize;
    (FIRST[n % FIRST.len()], LAST[(n / FIRST.len() + n) % LAST.len()])
}

fn is_extra(id: i64) -> bool {
    (EXTRA_FIRST..EXTRA_FIRST + EXTRA_COUNT).contains(&id)
}

/// (first name, last name, accent) of anyone this module knows.
fn person(id: i64) -> Option<(&'static str, &'static str, i64)> {
    if id == BOT {
        return Some(("Meetup Bot", "", 2));
    }
    if is_extra(id) {
        let (first, last) = extra_name(id);
        return Some((first, last, id % 7));
    }
    PEOPLE.iter().find(|p| p.0 == id).map(|p| (p.1, p.2, p.3))
}

fn full_name(id: i64) -> String {
    match person(id) {
        Some((first, "", _)) => first.to_string(),
        Some((first, last, _)) => format!("{first} {last}"),
        None => String::new(),
    }
}

/// A `user` object for someone the core demo did not announce.
fn user_object(id: i64, contacts: &HashSet<i64>) -> Value {
    let (first, last, accent) = person(id).unwrap_or(("Someone", "", 0));
    let bot = id == BOT;
    let status = if bot {
        json!({"@type": "userStatusEmpty"})
    } else if id % 5 == 0 {
        json!({"@type": "userStatusOnline"})
    } else {
        json!({"@type": "userStatusOffline", "was_online": now() - (id % 37 + 1) * 1700})
    };
    let username = if bot { "meetup_bot".to_string() } else { format!("{}{}", first.to_lowercase(), id) };
    json!({
        "@type": "user", "id": id, "first_name": first, "last_name": last,
        "usernames": {"active_usernames": [username]},
        "accent_color_id": accent, "status": status,
        "type": {"@type": if bot { "userTypeBot" } else { "userTypeRegular" }},
        "is_contact": contacts.contains(&id), "is_premium": false,
        "verification_status": {"is_verified": false},
    })
}

/// The chat the core demo lists for a person, if it has one.
fn private_chat_of(user_id: i64) -> Option<i64> {
    match user_id {
        2 => Some(10),
        7 => Some(40),
        ME => Some(ME),
        _ => None,
    }
}

fn user_of_private_chat(chat_id: i64) -> Option<i64> {
    match chat_id {
        10 => Some(2),
        40 => Some(7),
        ME => Some(ME),
        id if id >= 100_000 => Some(id - 100_000),
        _ => None,
    }
}

impl State {
    fn new() -> State {
        let week = now() + 7 * 86_400;
        let mut group = vec![
            member(4, json!({"@type": "chatMemberStatusCreator", "is_anonymous": false, "is_member": true}), "", 0),
            member(
                ME,
                administrator(true, &[
                    "can_change_info", "can_delete_messages", "can_invite_users", "can_restrict_members",
                    "can_pin_messages", "can_promote_members", "can_manage_video_chats", "can_manage_tags",
                ]),
                "",
                4,
            ),
            member(3, administrator(true, &["can_delete_messages", "can_invite_users", "can_pin_messages"]), "Organizer", ME),
            member(2, plain(), "", ME),
            member(5, plain(), "Speaker", 3),
            member(6, plain(), "", 3),
            member(BOT, plain(), "", 4),
            member(
                9,
                json!({"@type": "chatMemberStatusRestricted", "is_member": true, "restricted_until_date": week,
                       "permissions": permissions(&["can_send_basic_messages", "can_react_to_messages"])}),
                "",
                3,
            ),
            member(7, json!({"@type": "chatMemberStatusBanned", "banned_until_date": 0}), "", 0),
        ];
        group.extend((EXTRA_FIRST..EXTRA_FIRST + EXTRA_COUNT).map(|id| member(id, plain(), "", 0)));

        let family = vec![
            member(8, json!({"@type": "chatMemberStatusCreator", "is_anonymous": false, "is_member": true}), "", 0),
            member(ME, administrator(false, &["can_change_info", "can_delete_messages", "can_invite_users", "can_restrict_members", "can_pin_messages"]), "", 8),
            member(9, plain(), "", ME),
            member(7, plain(), "", 8),
        ];
        let channel = vec![member(ME, plain(), "", 0)];

        State {
            members: HashMap::from([(GROUP, group), (FAMILY, family), (CHANNEL, channel)]),
            blocked: HashSet::new(),
            contacts: HashSet::from([2, 3, 7, 8, 9]),
        }
    }

    fn find(&self, chat_id: i64, member_id: &Value) -> Option<&Value> {
        self.members.get(&chat_id)?.iter().find(|m| &m["member_id"] == member_id)
    }

    fn my_status(&self, chat_id: i64) -> Value {
        self.find(chat_id, &sender(ME)).map(|m| m["status"].clone()).unwrap_or(json!({"@type": "chatMemberStatusLeft"}))
    }

    fn in_chat(&self, chat_id: i64) -> usize {
        self.members.get(&chat_id).map_or(0, |list| list.iter().filter(|m| is_present(&m["status"])).count())
    }

    /// `updateUser` for everyone in `members` the core demo never announced.
    fn announce(&self, members: &[Value]) -> Vec<Value> {
        members
            .iter()
            .filter_map(|m| m["member_id"]["user_id"].as_i64())
            .filter(|id| *id == BOT || is_extra(*id))
            .map(|id| json!({"@type": "updateUser", "user": user_object(id, &self.contacts)}))
            .collect()
    }
}

fn is_present(status: &Value) -> bool {
    match status["@type"].as_str().unwrap_or("") {
        "chatMemberStatusCreator" | "chatMemberStatusRestricted" => status["is_member"].as_bool().unwrap_or(false),
        "chatMemberStatusAdministrator" | "chatMemberStatusMember" => true,
        _ => false,
    }
}

fn matches_filter(member: &Value, filter: &Value) -> bool {
    let status = member["status"]["@type"].as_str().unwrap_or("");
    let user_id = member["member_id"]["user_id"].as_i64().unwrap_or(0);
    let query = filter["query"].as_str().unwrap_or("").to_lowercase();
    let named = query.is_empty() || full_name(user_id).to_lowercase().split_whitespace().any(|w| w.starts_with(&query));
    match filter["@type"].as_str().unwrap_or("") {
        "supergroupMembersFilterAdministrators" => {
            matches!(status, "chatMemberStatusCreator" | "chatMemberStatusAdministrator")
        }
        "supergroupMembersFilterBots" => user_id == BOT && is_present(&member["status"]),
        "supergroupMembersFilterRestricted" => status == "chatMemberStatusRestricted" && named,
        "supergroupMembersFilterBanned" => status == "chatMemberStatusBanned" && named,
        "supergroupMembersFilterSearch" => is_present(&member["status"]) && named,
        _ => is_present(&member["status"]),
    }
}

fn bio(user_id: i64) -> &'static str {
    match user_id {
        2 => "Performance engineer. Ramen scout. Usually near a profiler.",
        3 => "Organising the Rust Mac Devs meetup. Talk proposals welcome.",
        4 => "Rendering and text. Maintainer of things with too many shaders.",
        5 => "Async runtimes, espresso, long bike rides.",
        7 => "Somewhere between two airports.",
        9 => "Studio manager. Ask me about the Wi-Fi.",
        BOT => "Reminds the group about the next meetup and collects RSVPs.",
        _ => "",
    }
}

/// Take a chat out of every list, the way it goes when you leave or delete it.
fn removed_from_lists(chat_id: i64) -> Vec<Value> {
    let mut lists = vec![json!({"@type": "chatListMain"})];
    lists.extend([2, 3].map(|id| json!({"@type": "chatListFolder", "chat_folder_id": id})));
    lists
        .into_iter()
        .map(|list| json!({
            "@type": "updateChatPosition", "chat_id": chat_id,
            "position": {"@type": "chatPosition", "list": list, "order": "0", "is_pinned": false},
        }))
        .collect()
}

/// Answer `request` if it belongs to this area: (response, follow-up updates).
pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let ok = json!({"@type": "ok"});
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let answer = match request["@type"].as_str().unwrap_or("") {
        "getChat" => {
            let defaults = match chat_id {
                GROUP => {
                    let mut keys = SENDING.to_vec();
                    keys.extend(["can_invite_users", "can_edit_tag"]);
                    permissions(&keys)
                }
                FAMILY => {
                    let mut keys = SENDING.to_vec();
                    keys.extend(["can_invite_users", "can_pin_messages", "can_change_info"]);
                    permissions(&keys)
                }
                _ => permissions(&SENDING),
            };
            let mut chat = json!({"@type": "chat", "id": chat_id, "permissions": defaults});
            if user_of_private_chat(chat_id).is_some_and(|user| state.blocked.contains(&user)) {
                chat["block_list"] = json!({"@type": "blockListMain"});
            }
            (chat, vec![])
        }
        "getUser" => {
            let id = request["user_id"].as_i64().unwrap_or(0);
            person(id)?;
            let mut user = user_object(id, &state.contacts);
            // Only the contact flag is read from this answer; the rest of the
            // person stays as the core demo announced them.
            user["usernames"] = json!({"active_usernames": []});
            (user, vec![])
        }
        "getSupergroup" => {
            let id = request["supergroup_id"].as_i64().unwrap_or(0);
            let (username, count, channel) = match id {
                GROUP => ("rustmacdevs", 1284, false),
                CHANNEL => ("latticeeng", 48_210, true),
                _ => return None,
            };
            (
                json!({
                    "@type": "supergroup", "id": id, "member_count": count, "is_channel": channel, "is_forum": false,
                    "usernames": {"active_usernames": [username], "editable_username": username},
                    "status": state.my_status(id),
                }),
                vec![],
            )
        }
        "getBasicGroup" => {
            let id = request["basic_group_id"].as_i64().unwrap_or(0);
            if id != FAMILY {
                return None;
            }
            (
                json!({"@type": "basicGroup", "id": id, "member_count": state.in_chat(id), "is_active": true,
                       "status": state.my_status(id)}),
                vec![],
            )
        }
        "getSupergroupFullInfo" => {
            let id = request["supergroup_id"].as_i64().unwrap_or(0);
            let count = |kind: &str| {
                state.members.get(&id).map_or(0, |list| list.iter().filter(|m| m["status"]["@type"] == kind).count())
            };
            let full = match id {
                GROUP => json!({
                    "@type": "supergroupFullInfo",
                    "description": "People building native Mac apps in Rust. Meetups on the last Thursday of the month; be kind, share code, no recruiters.",
                    "member_count": 1284,
                    "administrator_count": count("chatMemberStatusAdministrator") + count("chatMemberStatusCreator"),
                    "restricted_count": count("chatMemberStatusRestricted"),
                    "banned_count": count("chatMemberStatusBanned"),
                    "can_get_members": true, "has_hidden_members": false,
                    "invite_link": {"@type": "chatInviteLink", "invite_link": "https://t.me/+Qm3xVd8rustmac", "is_primary": true},
                }),
                CHANNEL => json!({
                    "@type": "supergroupFullInfo",
                    "description": "Release notes, postmortems and hiring news from the Lattice engineering team.",
                    "member_count": 48_210, "administrator_count": 0, "restricted_count": 0, "banned_count": 0,
                    "can_get_members": false, "has_hidden_members": false,
                }),
                _ => return None,
            };
            (full, vec![])
        }
        "getBasicGroupFullInfo" => {
            let id = request["basic_group_id"].as_i64().unwrap_or(0);
            if id != FAMILY {
                return None;
            }
            let members = state.members.get(&id).cloned().unwrap_or_default();
            (
                json!({
                    "@type": "basicGroupFullInfo", "description": "Sunday dinners, lifts to the airport, photos of the dog.",
                    "creator_user_id": 8, "members": members,
                    "invite_link": {"@type": "chatInviteLink", "invite_link": "https://t.me/+f4mIly7dinner", "is_primary": true},
                }),
                vec![],
            )
        }
        "getSupergroupMembers" => {
            let id = request["supergroup_id"].as_i64().unwrap_or(0);
            if id != GROUP {
                // Subscribers of a channel are only listed for its admins.
                return Some((failure("CHAT_ADMIN_REQUIRED"), vec![]));
            }
            let offset = request["offset"].as_u64().unwrap_or(0) as usize;
            let limit = request["limit"].as_u64().unwrap_or(50).min(200) as usize;
            let all: Vec<&Value> = state
                .members
                .get(&id)
                .into_iter()
                .flatten()
                .filter(|m| matches_filter(m, &request["filter"]))
                .collect();
            let page: Vec<Value> = all.iter().skip(offset).take(limit).map(|m| (*m).clone()).collect();
            let updates = state.announce(&page);
            (json!({"@type": "chatMembers", "total_count": all.len(), "members": page}), updates)
        }
        "getChatMember" => {
            let found = state.find(chat_id, &request["member_id"]).cloned();
            let updates = found.as_ref().map(|m| state.announce(std::slice::from_ref(m))).unwrap_or_default();
            let member = found.unwrap_or_else(|| {
                let mut left = member(0, json!({"@type": "chatMemberStatusLeft"}), "", 0);
                left["member_id"] = request["member_id"].clone();
                left
            });
            (member, updates)
        }
        "getGroupsInCommon" => {
            let who = sender(request["user_id"].as_i64().unwrap_or(0));
            let mut ids: Vec<i64> = [GROUP, FAMILY]
                .into_iter()
                .filter(|chat| state.find(*chat, &who).is_some_and(|m| is_present(&m["status"])))
                .filter(|chat| is_present(&state.my_status(*chat)))
                .collect();
            ids.sort_unstable();
            (json!({"@type": "chats", "total_count": ids.len(), "chat_ids": ids}), vec![])
        }
        // Reached only when the core demo passes other people's profiles on.
        "getUserFullInfo" => {
            let id = request["user_id"].as_i64().unwrap_or(0);
            if id == ME {
                return None;
            }
            let mut full = json!({
                "@type": "userFullInfo", "group_in_common_count": 0,
                "bio": {"@type": "formattedText", "text": bio(id), "entities": []},
            });
            if state.blocked.contains(&id) {
                full["block_list"] = json!({"@type": "blockListMain"});
            }
            (full, vec![])
        }
        "getContacts" | "searchContacts" => {
            let query = request["query"].as_str().unwrap_or("").to_lowercase();
            let mut ids: Vec<i64> = state
                .contacts
                .iter()
                .copied()
                .filter(|id| query.is_empty() || full_name(*id).to_lowercase().split_whitespace().any(|w| w.starts_with(&query)))
                .collect();
            ids.sort_unstable();
            (json!({"@type": "users", "total_count": ids.len(), "user_ids": ids}), vec![])
        }
        "createPrivateChat" => {
            let user_id = request["user_id"].as_i64().unwrap_or(0);
            let (_, _, accent) = person(user_id)?;
            let (id, updates) = match private_chat_of(user_id) {
                Some(id) => (id, vec![]),
                None => {
                    let id = 100_000 + user_id;
                    let chat = json!({
                        "@type": "chat", "id": id, "title": full_name(user_id),
                        "type": {"@type": "chatTypePrivate", "user_id": user_id}, "accent_color_id": accent,
                        "unread_count": 0, "unread_mention_count": 0,
                        "last_read_inbox_message_id": 0, "last_read_outbox_message_id": 0,
                        "notification_settings": {"use_default_mute_for": true, "mute_for": 0},
                        "positions": [],
                    });
                    (id, vec![json!({"@type": "updateNewChat", "chat": chat})])
                }
            };
            (json!({"@type": "chat", "id": id}), updates)
        }
        "setMessageSenderBlockList" => {
            let user_id = request["sender_id"]["user_id"].as_i64().unwrap_or(0);
            let blocked = request["block_list"].is_object();
            if blocked {
                state.blocked.insert(user_id);
            } else {
                state.blocked.remove(&user_id);
            }
            let updates = private_chat_of(user_id)
                .map(|chat| json!({"@type": "updateChatBlockList", "chat_id": chat, "block_list": request["block_list"]}))
                .into_iter()
                .collect();
            (ok, updates)
        }
        "addContact" => {
            state.contacts.insert(request["user_id"].as_i64().unwrap_or(0));
            (ok, vec![])
        }
        "removeContacts" => {
            for id in request["user_ids"].as_array().into_iter().flatten().filter_map(Value::as_i64) {
                state.contacts.remove(&id);
            }
            (ok, vec![])
        }
        "addChatMember" | "addChatMembers" => {
            let ids: Vec<i64> = match request["user_id"].as_i64() {
                Some(id) => vec![id],
                None => request["user_ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect(),
            };
            let mut failed = Vec::new();
            for id in ids {
                // Leo only lets his contacts add him: a privacy failure to try.
                if id == 7 {
                    failed.push(json!({"@type": "failedToAddMember", "user_id": id,
                        "premium_would_allow_invite": false, "premium_required_to_send_messages": false}));
                    continue;
                }
                let list = state.members.entry(chat_id).or_default();
                match list.iter_mut().find(|m| m["member_id"] == sender(id)) {
                    Some(existing) if is_present(&existing["status"]) => {}
                    Some(existing) => existing["status"] = plain(),
                    None => list.insert(list.len().min(3), member(id, plain(), "", ME)),
                }
            }
            (json!({"@type": "failedToAddMembers", "failed_to_add_members": failed}), vec![])
        }
        "setChatMemberStatus" => {
            let who = request["member_id"].clone();
            let status = request["status"].clone();
            let list = state.members.entry(chat_id).or_default();
            let position = list.iter().position(|m| m["member_id"] == who);
            if position.is_some_and(|ix| list[ix]["status"]["@type"] == "chatMemberStatusCreator") {
                return Some((failure("USER_CREATOR"), vec![]));
            }
            let leaving = status["@type"] == "chatMemberStatusLeft";
            match position {
                Some(ix) if leaving => {
                    list.remove(ix);
                }
                Some(ix) => {
                    if status["@type"] != "chatMemberStatusAdministrator" && status["@type"] != "chatMemberStatusMember" {
                        list[ix]["tag"] = json!("");
                    }
                    list[ix]["status"] = status;
                }
                None if leaving => {}
                None => {
                    let mut new = member(0, status, "", ME);
                    new["member_id"] = who;
                    list.push(new);
                }
            }
            (ok, vec![])
        }
        "setChatMemberTag" => {
            let who = sender(request["user_id"].as_i64().unwrap_or(0));
            let tag = request["tag"].as_str().unwrap_or("");
            if tag.chars().count() > 16 {
                return Some((failure("ADMIN_RANK_INVALID"), vec![]));
            }
            match state.members.entry(chat_id).or_default().iter_mut().find(|m| m["member_id"] == who) {
                Some(found) => found["tag"] = json!(tag),
                None => return Some((failure("USER_NOT_PARTICIPANT"), vec![])),
            }
            (ok, vec![])
        }
        "leaveChat" => {
            if let Some(list) = state.members.get_mut(&chat_id) {
                list.retain(|m| m["member_id"] != sender(ME));
            }
            (ok, removed_from_lists(chat_id))
        }
        "deleteChatHistory" => {
            let updates = if request["remove_from_chat_list"] == true { removed_from_lists(chat_id) } else { vec![] };
            (ok, updates)
        }
        _ => return None,
    };
    Some(answer)
}
