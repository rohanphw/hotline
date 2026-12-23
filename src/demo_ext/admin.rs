//! Demo answers for the admin log of the demo group and channel.

use serde_json::{Value, json};

const ME: i64 = 1;
const GROUP: i64 = 20;
const CHANNEL: i64 = 30;

fn user(user_id: i64) -> Value {
    json!({"@type": "messageSenderUser", "user_id": user_id})
}

fn events(chat_id: i64) -> Vec<Value> {
    let now = crate::util::now();
    let text = |id: i64, text: &str| json!({"@type": "message", "id": id, "chat_id": chat_id,
        "content": {"@type": "messageText", "text": {"@type": "formattedText", "text": text, "entities": []}}});
    let event = |id: i64, minutes: i64, actor: i64, action: Value| {
        json!({"@type": "chatEvent", "id": id.to_string(), "date": now - minutes * 60, "member_id": user(actor), "action": action})
    };
    if chat_id == CHANNEL {
        return vec![
            event(306, 12, ME, json!({"@type": "chatEventMessagePinned", "message": text(1 << 20, "Welcome to the channel")})),
            event(305, 95, ME, json!({"@type": "chatEventSignMessagesToggled", "sign_messages": true})),
            event(304, 240, ME, json!({"@type": "chatEventTitleChanged", "old_title": "Lattice", "new_title": "Lattice News"})),
        ];
    }
    vec![
        event(208, 4, ME, json!({
            "@type": "chatEventMemberRestricted", "member_id": user(4),
            "old_status": {"@type": "chatMemberStatusMember"},
            "new_status": {"@type": "chatMemberStatusRestricted", "is_member": true, "restricted_until_date": now + 86_400,
                "permissions": {"@type": "chatPermissions", "can_send_basic_messages": false}},
        })),
        event(207, 30, ME, json!({"@type": "chatEventMessageDeleted", "message": text(1 << 20, "Buy followers now"),
            "can_report_anti_spam_false_positive": false})),
        event(206, 75, 4, json!({"@type": "chatEventMemberJoined"})),
        event(205, 180, ME, json!({"@type": "chatEventSlowModeDelayChanged", "old_slow_mode_delay": 0, "new_slow_mode_delay": 30})),
    ]
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    if request["@type"].as_str()? != "getChatEventLog" {
        return None;
    }
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    if chat_id != GROUP && chat_id != CHANNEL {
        return Some((json!({"@type": "error", "code": 400, "message": "CHAT_ADMIN_REQUIRED"}), vec![]));
    }
    let from = match &request["from_event_id"] {
        Value::String(s) => s.parse().unwrap_or(0),
        other => other.as_i64().unwrap_or(0),
    };
    let page: Vec<Value> = events(chat_id)
        .into_iter()
        .filter(|event| from == 0 || event["id"].as_str().and_then(|id| id.parse::<i64>().ok()).is_some_and(|id| id < from))
        .collect();
    Some((json!({"@type": "chatEvents", "events": page}), vec![]))
}
