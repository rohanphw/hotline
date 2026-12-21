//! Rules of secret chats that need no UI: their state as TDLib reports it,
//! what may happen in one, the key picture both sides compare, and the
//! requests that start, time and end them.

use serde_json::{Value, json};

use crate::store::ChatKind;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Keys are still being exchanged; nothing can be sent yet.
    Pending,
    Ready,
    /// Ended by either side; only deleting is left.
    Closed,
}

/// A `secretChat` object.
#[derive(Clone, Debug, PartialEq)]
pub struct SecretChat {
    pub id: i32,
    pub user_id: i64,
    pub phase: Phase,
    /// We started it (rather than accepted it).
    pub outbound: bool,
    /// Hash of the shared key, for the picture both sides compare.
    pub key_hash: Vec<u8>,
    pub layer: i32,
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

impl SecretChat {
    pub fn parse(v: &Value) -> Option<SecretChat> {
        use base64::Engine as _;
        let id = int(&v["id"]) as i32;
        if id == 0 {
            return None;
        }
        let phase = match v["state"]["@type"].as_str().unwrap_or("") {
            "secretChatStateReady" => Phase::Ready,
            "secretChatStateClosed" => Phase::Closed,
            _ => Phase::Pending,
        };
        // TDLib's JSON carries `bytes` as base64.
        let key_hash = base64::engine::general_purpose::STANDARD
            .decode(v["key_hash"].as_str().unwrap_or(""))
            .unwrap_or_default();
        Some(SecretChat {
            id,
            user_id: int(&v["user_id"]),
            phase,
            outbound: v["is_outbound"].as_bool().unwrap_or(false),
            key_hash,
            layer: int(&v["layer"]) as i32,
        })
    }
}

/// The secret chat id inside a `chat` object, if it is a secret chat.
pub fn secret_chat_id(chat: &Value) -> Option<i32> {
    (chat["type"]["@type"] == "chatTypeSecret").then(|| int(&chat["type"]["secret_chat_id"]) as i32).filter(|id| *id != 0)
}

pub fn is_secret(kind: ChatKind) -> bool {
    matches!(kind, ChatKind::Secret { .. })
}

// ---------------------------------------------------------------------------
// Bottom bar
// ---------------------------------------------------------------------------

/// What sits under the messages of a secret chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bar {
    Composer,
    /// Keys are being exchanged; the line to show.
    Waiting(String),
    Ended,
}

/// `first_name` is the other person's. Nothing known yet reads as waiting:
/// a chat whose state hasn't arrived can't be written to either.
pub fn bar(chat: Option<&SecretChat>, first_name: &str) -> Bar {
    let name = if first_name.is_empty() { "them" } else { first_name };
    match chat {
        Some(SecretChat { phase: Phase::Ready, .. }) => Bar::Composer,
        Some(SecretChat { phase: Phase::Closed, .. }) => Bar::Ended,
        Some(SecretChat { outbound: false, .. }) => Bar::Waiting("Setting up the secret chat…".into()),
        _ => Bar::Waiting(format!("Waiting for {name} to come online…")),
    }
}

// ---------------------------------------------------------------------------
// What a secret chat allows
// ---------------------------------------------------------------------------

/// Things the conversation offers that a secret chat may not support.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    /// Forwarding a message out of the chat.
    Forward,
    /// Editing a sent message.
    Edit,
    Pin,
    /// Reactions are kept on Telegram's servers, where secret messages never
    /// are; TDLib has no way to send them in a secret chat.
    React,
    /// Link previews are fetched through Telegram's servers, which would see
    /// the link: only when the user has allowed it.
    LinkPreview,
}

/// Whether `feature` may be offered in a chat of `kind`. `previews` is the
/// user's choice about link previews in secret chats.
pub fn allows(kind: ChatKind, feature: Feature, previews: bool) -> bool {
    if !is_secret(kind) {
        return true;
    }
    match feature {
        Feature::Forward | Feature::Edit | Feature::Pin | Feature::React => false,
        Feature::LinkPreview => previews,
    }
}

/// Make an outgoing `inputMessageText` honour the link preview rule.
pub fn decorate_send(kind: ChatKind, previews: bool, request: &mut Value) {
    if allows(kind, Feature::LinkPreview, previews) {
        return;
    }
    let content = &mut request["input_message_content"];
    if content["@type"] == "inputMessageText" {
        content["link_preview_options"] = json!({"@type": "linkPreviewOptions", "is_disabled": true});
    }
}

// ---------------------------------------------------------------------------
// Encryption key picture
// ---------------------------------------------------------------------------

/// The four colours of the key picture, as the official apps draw them, so
/// both sides see the same image.
pub const KEY_COLORS: [u32; 4] = [0xffffff, 0xd5e6f3, 0x2d5775, 0x2f99c9];

/// Cells of the key picture, row by row: a side length and one colour index
/// (0..4) per cell, taken two bits at a time from the start of the key hash,
/// low bits first. A 36-byte hash (current layers) gives 12 × 12 cells; an
/// old 16-byte one 8 × 8. Anything shorter has no picture.
pub fn identicon(key_hash: &[u8]) -> (usize, Vec<u8>) {
    let side = if key_hash.len() >= 36 {
        12
    } else if key_hash.len() >= 16 {
        8
    } else {
        return (0, Vec::new());
    };
    let cells = (0..side * side)
        .map(|cell| {
            let bit = cell * 2;
            (key_hash[bit / 8] >> (bit % 8)) & 0b11
        })
        .collect();
    (side, cells)
}

/// The key hash as hex, the way the official apps print it under the
/// picture: up to 32 bytes, eight to a line, a wider gap after every four.
pub fn fingerprint(key_hash: &[u8]) -> Vec<String> {
    key_hash
        .iter()
        .take(32)
        .collect::<Vec<_>>()
        .chunks(8)
        .map(|line| {
            line.chunks(4)
                .map(|group| group.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join("   ")
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Self-destruct timer
// ---------------------------------------------------------------------------

/// The times offered for the self-destruct timer, in seconds (0 is off).
pub const TIMER_CHOICES: [i32; 9] = [0, 1, 5, 15, 30, 60, 3600, 86_400, 7 * 86_400];

/// "Off", "1 minute", "1 week".
pub fn timer_label(seconds: i32) -> String {
    if seconds <= 0 { "Off".into() } else { crate::store::self_destruct_label(seconds) }
}

/// "5s", "1m", "1h", "1d", "1w": the timer in the header.
pub fn timer_short(seconds: i32) -> String {
    match seconds {
        s if s <= 0 => String::new(),
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s if s < 7 * 86_400 => format!("{}d", s / 86_400),
        s => format!("{}w", s / (7 * 86_400)),
    }
}

// ---------------------------------------------------------------------------
// Requests
// ---------------------------------------------------------------------------

pub fn create_request(user_id: i64) -> Value {
    json!({"@type": "createNewSecretChat", "user_id": user_id})
}

pub fn close_request(secret_chat_id: i32) -> Value {
    json!({"@type": "closeSecretChat", "secret_chat_id": secret_chat_id})
}

/// Removes the (already closed) chat and its history from this device.
pub fn delete_request(chat_id: i64) -> Value {
    json!({"@type": "deleteChatHistory", "chat_id": chat_id, "remove_from_chat_list": true, "revoke": false})
}

/// In a secret chat any number of seconds is allowed.
pub fn timer_request(chat_id: i64, seconds: i32) -> Value {
    json!({"@type": "setChatMessageAutoDeleteTime", "chat_id": chat_id, "message_auto_delete_time": seconds.max(0)})
}

// ---------------------------------------------------------------------------
// The link preview choice, kept on this Mac
// ---------------------------------------------------------------------------

pub fn parse_prefs(bytes: &[u8]) -> bool {
    serde_json::from_slice::<Value>(bytes).ok().and_then(|v| v["link_previews"].as_bool()).unwrap_or(false)
}

pub fn prefs_json(link_previews: bool) -> String {
    json!({"link_previews": link_previews}).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: ChatKind = ChatKind::Secret { user_id: 2 };
    const PRIVATE: ChatKind = ChatKind::Private { user_id: 2 };

    fn chat(phase: Phase, outbound: bool) -> SecretChat {
        SecretChat { id: 1, user_id: 2, phase, outbound, key_hash: Vec::new(), layer: 144 }
    }

    #[test]
    fn parses_secret_chat_objects() {
        let v = json!({"@type": "secretChat", "id": 7, "user_id": 2, "state": {"@type": "secretChatStateReady"},
                       "is_outbound": true, "key_hash": "AAECAw==", "layer": 144});
        let parsed = SecretChat::parse(&v).unwrap();
        assert_eq!(parsed, SecretChat { id: 7, user_id: 2, phase: Phase::Ready, outbound: true, key_hash: vec![0, 1, 2, 3], layer: 144 });
        let closed = json!({"id": 7, "state": {"@type": "secretChatStateClosed"}});
        assert_eq!(SecretChat::parse(&closed).unwrap().phase, Phase::Closed);
        let pending = json!({"id": 7, "state": {"@type": "secretChatStatePending"}, "key_hash": ""});
        let pending = SecretChat::parse(&pending).unwrap();
        assert_eq!(pending.phase, Phase::Pending);
        assert!(pending.key_hash.is_empty());
        assert!(SecretChat::parse(&json!({})).is_none());
    }

    #[test]
    fn finds_the_secret_chat_id_of_a_chat() {
        assert_eq!(secret_chat_id(&json!({"type": {"@type": "chatTypeSecret", "secret_chat_id": 9, "user_id": 2}})), Some(9));
        assert_eq!(secret_chat_id(&json!({"type": {"@type": "chatTypePrivate", "user_id": 2}})), None);
    }

    #[test]
    fn bottom_bar_follows_the_state() {
        assert_eq!(bar(Some(&chat(Phase::Ready, true)), "Maya"), Bar::Composer);
        assert_eq!(bar(Some(&chat(Phase::Pending, true)), "Maya"), Bar::Waiting("Waiting for Maya to come online…".into()));
        assert_eq!(bar(Some(&chat(Phase::Pending, false)), "Maya"), Bar::Waiting("Setting up the secret chat…".into()));
        assert_eq!(bar(Some(&chat(Phase::Closed, true)), "Maya"), Bar::Ended);
        assert_eq!(bar(Some(&chat(Phase::Closed, false)), "Maya"), Bar::Ended);
        // Not heard of yet: nothing may be sent.
        assert_eq!(bar(None, ""), Bar::Waiting("Waiting for them to come online…".into()));
    }

    #[test]
    fn secret_chats_hide_what_they_cannot_do() {
        for feature in [Feature::Forward, Feature::Edit, Feature::Pin, Feature::React] {
            assert!(!allows(SECRET, feature, true), "{feature:?}");
            assert!(allows(PRIVATE, feature, false), "{feature:?}");
        }
        assert!(!allows(SECRET, Feature::LinkPreview, false));
        assert!(allows(SECRET, Feature::LinkPreview, true));
        assert!(allows(PRIVATE, Feature::LinkPreview, false));
    }

    #[test]
    fn link_previews_are_off_in_secret_chats_unless_allowed() {
        let send = || json!({"@type": "sendMessage", "chat_id": 5, "input_message_content": {
            "@type": "inputMessageText", "text": {"@type": "formattedText", "text": "see example.com"}}});
        let mut off = send();
        decorate_send(SECRET, false, &mut off);
        assert_eq!(off["input_message_content"]["link_preview_options"]["is_disabled"], true);
        assert_eq!(off["input_message_content"]["link_preview_options"]["@type"], "linkPreviewOptions");
        let mut allowed = send();
        decorate_send(SECRET, true, &mut allowed);
        assert!(allowed["input_message_content"]["link_preview_options"].is_null());
        let mut normal = send();
        decorate_send(PRIVATE, false, &mut normal);
        assert!(normal["input_message_content"]["link_preview_options"].is_null());
        // Only text carries a preview.
        let mut photo = json!({"@type": "sendMessage", "input_message_content": {"@type": "inputMessagePhoto"}});
        decorate_send(SECRET, false, &mut photo);
        assert!(photo["input_message_content"]["link_preview_options"].is_null());
    }

    #[test]
    fn identicon_takes_two_bits_per_cell_low_bits_first() {
        // 0b11_10_01_00 = 0xE4: cells 0, 1, 2, 3 in that order.
        let mut key = vec![0xE4u8; 36];
        key[1] = 0b0000_0011;
        let (side, cells) = identicon(&key);
        assert_eq!(side, 12);
        assert_eq!(cells.len(), 144);
        assert_eq!(&cells[..8], &[0, 1, 2, 3, 3, 0, 0, 0]);
        assert!(cells.iter().all(|c| *c < 4));
        // The last cell uses the top two bits of the 36th byte.
        assert_eq!(cells[143], 3);

        let (side, cells) = identicon(&[0x1B; 16]);
        assert_eq!(side, 8);
        assert_eq!(&cells[..4], &[3, 2, 1, 0]);
        assert_eq!(identicon(&[1, 2, 3]), (0, Vec::new()));
    }

    #[test]
    fn fingerprint_groups_hex_like_the_official_apps() {
        let key: Vec<u8> = (0..36).collect();
        let lines = fingerprint(&key);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0], "00 01 02 03   04 05 06 07");
        assert_eq!(lines[3], "18 19 1A 1B   1C 1D 1E 1F");
        assert_eq!(fingerprint(&[0xab; 16]).len(), 2);
        assert!(fingerprint(&[]).is_empty());
    }

    #[test]
    fn timer_labels() {
        assert_eq!(timer_label(0), "Off");
        assert_eq!(timer_label(1), "1 second");
        assert_eq!(timer_label(15), "15 seconds");
        assert_eq!(timer_label(60), "1 minute");
        assert_eq!(timer_label(3600), "1 hour");
        assert_eq!(timer_label(86_400), "1 day");
        assert_eq!(timer_label(7 * 86_400), "1 week");
        assert_eq!(timer_label(30 * 86_400), "4 weeks");
        assert_eq!(timer_short(0), "");
        assert_eq!(timer_short(5), "5s");
        assert_eq!(timer_short(60), "1m");
        assert_eq!(timer_short(86_400), "1d");
        assert_eq!(timer_short(7 * 86_400), "1w");
        assert_eq!(TIMER_CHOICES[0], 0);
    }

    #[test]
    fn requests_are_built_as_tdlib_expects() {
        assert_eq!(create_request(2), json!({"@type": "createNewSecretChat", "user_id": 2}));
        assert_eq!(close_request(7), json!({"@type": "closeSecretChat", "secret_chat_id": 7}));
        assert_eq!(delete_request(5)["remove_from_chat_list"], true);
        assert_eq!(delete_request(5)["@type"], "deleteChatHistory");
        assert_eq!(timer_request(5, 60), json!({"@type": "setChatMessageAutoDeleteTime", "chat_id": 5, "message_auto_delete_time": 60}));
        assert_eq!(timer_request(5, -3)["message_auto_delete_time"], 0);
    }

    #[test]
    fn link_preview_choice_defaults_to_off() {
        assert!(!parse_prefs(b""));
        assert!(!parse_prefs(b"{}"));
        assert!(parse_prefs(prefs_json(true).as_bytes()));
        assert!(!parse_prefs(prefs_json(false).as_bytes()));
    }

    #[test]
    fn notifications_from_secret_chats_hide_the_text() {
        use crate::store::notification_body;
        assert_eq!(notification_body(SECRET, "Maya", "the launch code is 1234"), "New message");
        assert_eq!(notification_body(PRIVATE, "Maya", "hi"), "hi");
        assert_eq!(notification_body(ChatKind::Supergroup { id: 1 }, "Maya", "hi"), "Maya: hi");
        assert_eq!(notification_body(ChatKind::Channel { id: 1 }, "Maya", "post"), "post");
    }

    #[test]
    fn requests_round_trip_through_the_demo_backend() {
        use crate::demo::Demo;
        let demo = Demo::new();
        let ask = |request: Value| {
            let (answer, updates) = demo.handle(&request);
            assert_ne!(answer["@type"], "error", "{request} failed: {answer}");
            (answer, updates)
        };
        let chat = crate::demo_ext::SECRET_CHAT;

        // The canned chat parses into a ready chat with a key picture.
        let initial = demo.initial_updates();
        let state = initial.iter().find(|u| u["@type"] == "updateSecretChat").unwrap();
        let parsed = SecretChat::parse(&state["secret_chat"]).unwrap();
        assert_eq!(parsed.phase, Phase::Ready);
        assert_eq!(identicon(&parsed.key_hash).0, 12);
        assert_eq!(fingerprint(&parsed.key_hash).len(), 4);
        let new_chat = initial.iter().find(|u| u["@type"] == "updateNewChat" && u["chat"]["id"] == chat).unwrap();
        assert_eq!(secret_chat_id(&new_chat["chat"]), Some(parsed.id));

        // Starting one: the answer is the chat, announced with its state.
        let (created, updates) = ask(create_request(4));
        let secret = SecretChat::parse(&updates[0]["secret_chat"]).unwrap();
        assert_eq!(secret_chat_id(&created), Some(secret.id));
        assert_eq!(bar(Some(&secret), "Ingrid"), Bar::Composer);

        // A message without a preview, then the timer.
        let mut send = json!({"@type": "sendMessage", "chat_id": chat, "input_message_content": {
            "@type": "inputMessageText", "text": {"@type": "formattedText", "text": "example.com"}}});
        decorate_send(ChatKind::Secret { user_id: 2 }, false, &mut send);
        ask(send);
        let (_, updates) = ask(timer_request(chat, 5));
        assert!(updates.iter().any(|u| u["@type"] == "updateChatMessageAutoDeleteTime"));

        // Ending it, then deleting it.
        let (_, updates) = ask(close_request(parsed.id));
        assert_eq!(SecretChat::parse(&updates[0]["secret_chat"]).unwrap().phase, Phase::Closed);
        ask(delete_request(chat));
    }
}
