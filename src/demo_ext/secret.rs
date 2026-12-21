//! Demo-mode answers for the requests made by `src/ui/secret.rs`.
//!
//! Holds one ready secret chat with Maya, and any started while exploring:
//! with someone online it is ready at once, with someone offline it stays
//! waiting for them, so both states can be seen.

use std::cell::RefCell;

use serde_json::{Value, json};

use crate::{demo::LENT_HISTORY, util::now};

const ME: i64 = 1;
const STEP: i64 = 1_048_576;

/// The canned secret chat: chat id, secret chat id, the other person.
pub const CHAT: i64 = 66;
const SECRET: i64 = 1;
const MAYA: i64 = 2;
/// Its self-destruct timer, as set by the service line in its history.
const TIMER: i64 = 60;

/// People in the core demo data: id, name, online right now.
const PEOPLE: [(i64, &str, bool); 8] = [
    (2, "Maya Okafor", true),
    (3, "Tomás Rivera", false),
    (4, "Ingrid Solberg", true),
    (5, "Kenji Watanabe", false),
    (6, "Amara Diallo", false),
    (7, "Leo Brandt", false),
    (8, "Mum", false),
    (9, "Priya Nair", false),
];

/// A fixed key hash for the demo key picture (36 bytes, like current layers).
const KEY_HASH: &str = "q1Ye3m0kZ8B7uNwQpT2cX4fL9aRvH6sDjE5yKiO1gU3lMbW8nCzA";

#[derive(Clone)]
struct SecretChat {
    id: i64,
    chat_id: i64,
    user_id: i64,
    state: &'static str,
    outbound: bool,
    timer: i64,
}

struct State {
    chats: Vec<SecretChat>,
    next_secret: i64,
    next_chat: i64,
    next_message: i64,
}

impl State {
    fn new() -> Self {
        State {
            chats: vec![SecretChat {
                id: SECRET,
                chat_id: CHAT,
                user_id: MAYA,
                state: "secretChatStateReady",
                outbound: false,
                timer: TIMER,
            }],
            next_secret: 2,
            next_chat: 6000,
            next_message: 5000,
        }
    }
}

thread_local! {
    /// The UI asks from one thread; tests each get their own world.
    static STATE: RefCell<State> = RefCell::new(State::new());
}

fn key_hash() -> String {
    use base64::Engine as _;
    let bytes: Vec<u8> = KEY_HASH.bytes().take(36).collect();
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn secret_object(chat: &SecretChat) -> Value {
    let ready = chat.state == "secretChatStateReady";
    json!({
        "@type": "secretChat", "id": chat.id, "user_id": chat.user_id,
        "state": {"@type": chat.state}, "is_outbound": chat.outbound,
        "key_hash": if ready { key_hash() } else { String::new() }, "layer": 144,
    })
}

fn chat_object(chat: &SecretChat, last: Option<Value>) -> Value {
    let title = PEOPLE.iter().find(|(id, _, _)| *id == chat.user_id).map(|(_, name, _)| *name).unwrap_or("Secret chat");
    let date = last.as_ref().and_then(|m| m["date"].as_i64()).unwrap_or_else(now);
    let order = (date * 1000 + chat.chat_id).to_string();
    let last_id = last.as_ref().and_then(|m| m["id"].as_i64()).unwrap_or(0);
    json!({
        "@type": "chat", "id": chat.chat_id, "title": title,
        "type": {"@type": "chatTypeSecret", "secret_chat_id": chat.id, "user_id": chat.user_id},
        "accent_color_id": chat.user_id % 7, "unread_count": 0, "unread_mention_count": 0,
        "last_read_inbox_message_id": last_id, "last_read_outbox_message_id": last_id,
        "notification_settings": {"use_default_mute_for": true, "mute_for": 0},
        "message_auto_delete_time": chat.timer, "has_protected_content": false,
        "last_message": last, "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}],
    })
}

fn message(id: i64, sender: i64, date: i64, content: Value) -> Value {
    json!({
        "@type": "message", "id": id * STEP, "chat_id": CHAT,
        "sender_id": {"@type": "messageSenderUser", "user_id": sender},
        "is_outgoing": sender == ME, "date": date, "edit_date": 0, "media_album_id": "0", "content": content,
    })
}

fn text(body: &str) -> Value {
    json!({"@type": "messageText", "text": {"@type": "formattedText", "text": body, "entities": []}})
}

/// The canned secret chat's messages, oldest first.
pub fn history() -> Vec<Value> {
    let t = now();
    vec![
        message(1, MAYA, t - 50 * 60, text("Moving this here. The venue contract has the door codes in it.")),
        message(2, ME, t - 49 * 60, text("Good call. Send them over.")),
        message(3, MAYA, t - 48 * 60, json!({
            "@type": "messageChatSetMessageAutoDeleteTime", "message_auto_delete_time": TIMER, "from_user_id": MAYA,
        })),
        message(4, MAYA, t - 47 * 60, text("Side door 4471, loft 9902. This one disappears a minute after you read it.")),
        message(5, ME, t - 46 * 60, text("Got them. Thanks!")),
    ]
}

/// The canned secret chat, announced the way TDLib does: its state first.
pub fn initial_updates(last: Option<Value>) -> Vec<Value> {
    STATE.with_borrow(|state| {
        let chat = &state.chats[0];
        vec![
            json!({"@type": "updateSecretChat", "secret_chat": secret_object(chat)}),
            json!({"@type": "updateNewChat", "chat": chat_object(chat, last)}),
        ]
    })
}

fn ok() -> Value {
    json!({"@type": "ok"})
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

/// Answers requests about secret chats; everything else is left alone.
pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let kind = request["@type"].as_str().unwrap_or("");
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    STATE.with_borrow_mut(|state| match kind {
        "createNewSecretChat" => {
            let user_id = request["user_id"].as_i64().unwrap_or(0);
            let Some((_, _, online)) = PEOPLE.iter().find(|(id, _, _)| *id == user_id) else {
                return Some((failure("USER_ID_INVALID"), vec![]));
            };
            let chat = SecretChat {
                id: state.next_secret,
                chat_id: state.next_chat,
                user_id,
                // Someone online accepts at once; anyone else keeps us waiting.
                state: if *online { "secretChatStateReady" } else { "secretChatStatePending" },
                outbound: true,
                timer: 0,
            };
            state.next_secret += 1;
            state.next_chat += 1;
            let object = chat_object(&chat, None);
            let updates = vec![
                json!({"@type": "updateSecretChat", "secret_chat": secret_object(&chat)}),
                json!({"@type": "updateNewChat", "chat": object}),
            ];
            state.chats.push(chat);
            Some((object, updates))
        }
        "getSecretChat" => {
            let id = request["secret_chat_id"].as_i64().unwrap_or(0);
            let chat = state.chats.iter().find(|c| c.id == id)?;
            Some((secret_object(chat), vec![]))
        }
        "closeSecretChat" => {
            let id = request["secret_chat_id"].as_i64().unwrap_or(0);
            let chat = state.chats.iter_mut().find(|c| c.id == id)?;
            chat.state = "secretChatStateClosed";
            Some((ok(), vec![json!({"@type": "updateSecretChat", "secret_chat": secret_object(chat)})]))
        }
        "deleteChatHistory" | "deleteChat" => {
            let ix = state.chats.iter().position(|c| c.chat_id == chat_id)?;
            state.chats.remove(ix);
            LENT_HISTORY.with_borrow_mut(|history| history.retain(|(id, _)| *id != chat_id));
            Some((ok(), vec![json!({"@type": "updateChatPosition", "chat_id": chat_id,
                "position": {"list": {"@type": "chatListMain"}, "order": "0", "is_pinned": false}})]))
        }
        "setChatMessageAutoDeleteTime" => {
            let chat = state.chats.iter_mut().find(|c| c.chat_id == chat_id)?;
            if chat.state != "secretChatStateReady" {
                return Some((failure("Secret chat is not ready"), vec![]));
            }
            let time = request["message_auto_delete_time"].as_i64().unwrap_or(0).max(0);
            chat.timer = time;
            let id = state.next_message;
            state.next_message += 1;
            let mut line = message(id, ME, now(), json!({
                "@type": "messageChatSetMessageAutoDeleteTime", "message_auto_delete_time": time, "from_user_id": ME,
            }));
            line["chat_id"] = json!(chat_id);
            LENT_HISTORY.with_borrow_mut(|history| {
                if let Some((_, messages)) = history.iter_mut().find(|(id, _)| *id == chat_id) {
                    messages.push(line.clone());
                }
            });
            let order = (now() * 1000 + chat_id).to_string();
            Some((ok(), vec![
                json!({"@type": "updateChatMessageAutoDeleteTime", "chat_id": chat_id, "message_auto_delete_time": time}),
                json!({"@type": "updateNewMessage", "message": line}),
                json!({"@type": "updateChatLastMessage", "chat_id": chat_id, "last_message": line,
                       "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}]}),
            ]))
        }
        "getMessageProperties" => {
            state.chats.iter().find(|c| c.chat_id == chat_id)?;
            // What TDLib allows in a secret chat: no forwarding, editing or pinning.
            Some((json!({
                "@type": "messageProperties", "can_be_copied": true, "can_be_deleted_for_all_users": true,
                "can_be_deleted_only_for_self": false, "can_be_edited": false, "can_be_forwarded": false,
                "can_be_pinned": false, "can_be_replied": true, "can_be_saved": true,
            }), vec![]))
        }
        _ => None,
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

    #[test]
    fn the_demo_has_a_ready_secret_chat_with_a_timer() {
        let demo = Demo::new();
        let updates = demo.initial_updates();
        let state = updates.iter().position(|u| u["@type"] == "updateSecretChat").expect("secret chat state");
        let chat = updates.iter().position(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == CHAT).expect("secret chat");
        // The state comes first, as from TDLib.
        assert!(state < chat);
        assert_eq!(updates[state]["secret_chat"]["state"]["@type"], "secretChatStateReady");
        assert_eq!(updates[chat]["chat"]["type"]["@type"], "chatTypeSecret");
        assert_eq!(updates[chat]["chat"]["message_auto_delete_time"], TIMER);
        let messages = history(&demo, CHAT);
        assert!(messages.len() >= 3);
        assert!(messages.iter().any(|m| m["content"]["@type"] == "messageChatSetMessageAutoDeleteTime"));
    }

    #[test]
    fn starting_a_secret_chat_waits_for_someone_offline() {
        let demo = Demo::new();
        let (chat, updates) = ask(&demo, json!({"@type": "createNewSecretChat", "user_id": 7}));
        assert_eq!(chat["type"]["@type"], "chatTypeSecret");
        let secret_id = chat["type"]["secret_chat_id"].as_i64().unwrap();
        assert_eq!(updates[0]["secret_chat"]["id"], secret_id);
        assert_eq!(updates[0]["secret_chat"]["state"]["@type"], "secretChatStatePending");
        assert_eq!(updates[0]["secret_chat"]["is_outbound"], true);
        assert!(updates.iter().any(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == chat["id"]));

        // With someone online it is ready at once.
        let (_, updates) = ask(&demo, json!({"@type": "createNewSecretChat", "user_id": 4}));
        assert_eq!(updates[0]["secret_chat"]["state"]["@type"], "secretChatStateReady");

        let (failed, _) = demo.handle(&json!({"@type": "createNewSecretChat", "user_id": 999}));
        assert_eq!(failed["@type"], "error");
    }

    #[test]
    fn setting_the_timer_posts_a_service_line() {
        let demo = Demo::new();
        let (_, updates) = ask(&demo, json!({"@type": "setChatMessageAutoDeleteTime", "chat_id": CHAT, "message_auto_delete_time": 5}));
        assert_eq!(updates[0], json!({"@type": "updateChatMessageAutoDeleteTime", "chat_id": CHAT, "message_auto_delete_time": 5}));
        let line = &updates[1]["message"];
        assert_eq!(line["content"]["@type"], "messageChatSetMessageAutoDeleteTime");
        assert_eq!(line["content"]["message_auto_delete_time"], 5);
        assert_eq!(history(&demo, CHAT).first().unwrap()["id"], line["id"]);
    }

    #[test]
    fn a_waiting_chat_cannot_get_a_timer() {
        let demo = Demo::new();
        let (chat, _) = ask(&demo, json!({"@type": "createNewSecretChat", "user_id": 9}));
        let (answer, _) = demo.handle(&json!({"@type": "setChatMessageAutoDeleteTime", "chat_id": chat["id"], "message_auto_delete_time": 60}));
        assert_eq!(answer["@type"], "error");
    }

    #[test]
    fn closing_then_deleting_removes_the_chat() {
        let demo = Demo::new();
        let (_, updates) = ask(&demo, json!({"@type": "closeSecretChat", "secret_chat_id": SECRET}));
        assert_eq!(updates[0]["secret_chat"]["state"]["@type"], "secretChatStateClosed");
        let (_, updates) = ask(&demo, json!({"@type": "deleteChatHistory", "chat_id": CHAT, "remove_from_chat_list": true, "revoke": false}));
        assert_eq!(updates[0]["@type"], "updateChatPosition");
        assert_eq!(updates[0]["position"]["order"], "0");
        assert!(history(&demo, CHAT).is_empty());
        // Gone: nothing more is answered about it here.
        assert!(handle(&json!({"@type": "getMessageProperties", "chat_id": CHAT, "message_id": STEP})).is_none());
    }

    #[test]
    fn secret_messages_cannot_be_forwarded_or_edited() {
        let demo = Demo::new();
        let (props, _) = ask(&demo, json!({"@type": "getMessageProperties", "chat_id": CHAT, "message_id": 2 * STEP}));
        assert_eq!(props["can_be_forwarded"], false);
        assert_eq!(props["can_be_edited"], false);
        assert_eq!(props["can_be_pinned"], false);
        let (secret, _) = ask(&demo, json!({"@type": "getSecretChat", "secret_chat_id": SECRET}));
        assert_eq!(secret["user_id"], MAYA);
    }
}
