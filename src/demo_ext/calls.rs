//! Demo-mode answers for video chats started from Hotline, and for screen
//! sharing in any demo video chat. Video chats the demo user starts get ids
//! from `FIRST_CALL_ID` up and are kept for the session.

use std::sync::Mutex;

use serde_json::{Value, json};

const ME: i64 = 1;
const FIRST_CALL_ID: i64 = 500;

struct Created {
    id: i64,
    chat_id: i64,
    title: String,
    active: bool,
    joined: bool,
    muted: bool,
    camera: bool,
    /// A running recording, and whether it includes video.
    recording: Option<bool>,
}

struct State {
    calls: Vec<Created>,
    next: i64,
}

static STATE: Mutex<State> = Mutex::new(State { calls: Vec::new(), next: FIRST_CALL_ID });

fn ok() -> Value {
    json!({"@type": "ok"})
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

fn call_json(call: &Created) -> Value {
    json!({
        "@type": "groupCall", "id": call.id, "title": call.title, "is_active": call.active, "is_video_chat": true,
        "is_rtmp_stream": false, "is_joined": call.joined, "need_rejoin": false, "is_owned": true,
        "can_be_managed": true, "participant_count": call.joined as i32, "can_enable_video": true,
        "is_my_video_enabled": call.camera, "mute_new_participants": false,
        "record_duration": call.recording.map_or(0, |_| 1), "is_video_recorded": call.recording == Some(true),
    })
}

fn call_update(call: &Created) -> Value {
    json!({"@type": "updateGroupCall", "group_call": call_json(call)})
}

fn chat_update(chat_id: i64, call_id: i64, live: bool) -> Value {
    json!({"@type": "updateChatVideoChat", "chat_id": chat_id, "video_chat": {
        "@type": "videoChat", "group_call_id": call_id, "has_participants": live,
    }})
}

fn me(call: &Created, present: bool) -> Value {
    json!({"@type": "updateGroupCallParticipant", "group_call_id": call.id, "participant": {
        "participant_id": {"@type": "messageSenderUser", "user_id": ME},
        "audio_source_id": 1, "is_current_user": true, "is_speaking": false,
        "is_muted_for_all_users": call.muted, "can_unmute_self": true,
        "order": if present { "1" } else { "" },
    }})
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let kind = request["@type"].as_str().unwrap_or("");
    let call_id = request["group_call_id"].as_i64().unwrap_or(0);
    let mut state = STATE.lock().unwrap();

    // Screen sharing is answered for every demo video chat; nothing is captured.
    match kind {
        "startGroupCallScreenSharing" => {
            if state.calls.iter().any(|call| call.id == call_id && !call.joined) {
                return Some((failure("GROUPCALL_JOIN_MISSING"), vec![]));
            }
            return Some((json!({"@type": "text", "text": "{}"}), vec![]));
        }
        "toggleGroupCallScreenSharingIsPaused" | "endGroupCallScreenSharing" => return Some((ok(), vec![])),
        "createVideoChat" => {
            let chat_id = request["chat_id"].as_i64().unwrap_or(0);
            let title = request["title"].as_str().unwrap_or("").trim().to_string();
            if title.chars().count() > 64 {
                return Some((failure("TITLE_INVALID"), vec![]));
            }
            if state.calls.iter().any(|call| call.chat_id == chat_id && call.active) {
                return Some((failure("GROUPCALL_ALREADY_STARTED"), vec![]));
            }
            let id = state.next;
            state.next += 1;
            let call = Created { id, chat_id, title, active: true, joined: false, muted: true, camera: false, recording: None };
            let updates = vec![call_update(&call), chat_update(chat_id, id, false)];
            state.calls.push(call);
            return Some((json!({"@type": "groupCallId", "id": id}), updates));
        }
        _ => {}
    }

    // Everything else only for the video chats started here.
    let call = state.calls.iter_mut().find(|call| call.id == call_id && call_id >= FIRST_CALL_ID)?;
    Some(match kind {
        "getGroupCall" => (call_json(call), vec![]),
        "joinVideoChat" => {
            if !call.active {
                return Some((failure("GROUPCALL_FORBIDDEN"), vec![]));
            }
            call.joined = true;
            call.muted = request["join_parameters"]["is_muted"].as_bool().unwrap_or(true);
            call.camera = request["join_parameters"]["is_my_video_enabled"].as_bool().unwrap_or(false);
            let updates = vec![call_update(call), me(call, true), chat_update(call.chat_id, call.id, true)];
            (json!({"@type": "text", "text": "{}"}), updates)
        }
        "loadGroupCallParticipants" | "setGroupCallParticipantIsSpeaking" => (ok(), vec![]),
        "toggleGroupCallParticipantIsMuted" => {
            call.muted = request["is_muted"].as_bool().unwrap_or(true);
            (ok(), vec![me(call, true)])
        }
        "toggleGroupCallIsMyVideoEnabled" => {
            call.camera = request["is_my_video_enabled"].as_bool().unwrap_or(false);
            (ok(), vec![call_update(call)])
        }
        "leaveGroupCall" => {
            call.joined = false;
            (ok(), vec![me(call, false), call_update(call), chat_update(call.chat_id, call.id, false)])
        }
        "setVideoChatTitle" => {
            let title = request["title"].as_str().unwrap_or("").trim().to_string();
            if title.chars().count() > 64 {
                return Some((failure("TITLE_INVALID"), vec![]));
            }
            call.title = title;
            (ok(), vec![call_update(call)])
        }
        "startGroupCallRecording" => {
            if !call.active || call.recording.is_some() {
                return Some((failure("GROUPCALL_NOT_MODIFIED"), vec![]));
            }
            call.recording = Some(request["record_video"].as_bool().unwrap_or(false));
            (ok(), vec![call_update(call)])
        }
        "endGroupCallRecording" => {
            if call.recording.take().is_none() {
                return Some((failure("GROUPCALL_NOT_MODIFIED"), vec![]));
            }
            (ok(), vec![call_update(call)])
        }
        // The demo user is never muted by an admin; a raised hand changes nothing.
        "toggleGroupCallParticipantIsHandRaised" => (ok(), vec![]),
        "endGroupCall" => {
            call.active = false;
            call.joined = false;
            call.recording = None;
            let updates = vec![call_update(call), chat_update(call.chat_id, 0, false)];
            (ok(), updates)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calls::requests;

    fn ask(request: Value) -> (Value, Vec<Value>) {
        handle(&request).expect("answered")
    }

    fn of_type<'a>(updates: &'a [Value], kind: &str) -> Vec<&'a Value> {
        updates.iter().filter(|update| update["@type"] == kind).collect()
    }

    #[test]
    fn a_video_chat_is_started_joined_renamed_and_ended() {
        // A chat id no other test uses: the demo state is shared.
        let chat = 9_101;
        let (created, updates) = ask(requests::create_video_chat(chat));
        assert_eq!(created["@type"], "groupCallId");
        let id = created["id"].as_i64().unwrap();
        assert!(id >= FIRST_CALL_ID);
        assert_eq!(of_type(&updates, "updateChatVideoChat")[0]["video_chat"]["group_call_id"], id);
        assert_eq!(of_type(&updates, "updateGroupCall")[0]["group_call"]["can_be_managed"], true);
        // A second one in the same chat is refused while the first runs.
        assert_eq!(ask(requests::create_video_chat(chat)).0["@type"], "error");

        // Sharing needs us in the call first.
        assert_eq!(ask(requests::screen_sharing(id as i32, 7, "{}")).0["@type"], "error");
        let (joined, updates) = ask(json!({"@type": "joinVideoChat", "group_call_id": id,
            "join_parameters": {"@type": "groupCallJoinParameters", "audio_source_id": 1, "payload": "", "is_muted": true}}));
        assert_eq!(joined["@type"], "text");
        assert_eq!(of_type(&updates, "updateGroupCallParticipant")[0]["participant"]["is_current_user"], true);
        assert_eq!(ask(requests::screen_sharing(id as i32, 7, "{}")).0["@type"], "text");
        assert_eq!(ask(json!({"@type": "endGroupCallScreenSharing", "group_call_id": id})).0["@type"], "ok");

        let (_, updates) = ask(json!({"@type": "setVideoChatTitle", "group_call_id": id, "title": requests::clean_title("  Standup  ")}));
        assert_eq!(updates[0]["group_call"]["title"], "Standup");
        let long = "x".repeat(65);
        assert_eq!(ask(json!({"@type": "setVideoChatTitle", "group_call_id": id, "title": long})).0["@type"], "error");

        let (_, updates) = ask(json!({"@type": "startGroupCallRecording", "group_call_id": id, "title": "", "record_video": true}));
        assert_eq!(updates[0]["group_call"]["is_video_recorded"], true);
        assert!(updates[0]["group_call"]["record_duration"].as_i64().unwrap() > 0);
        assert_eq!(ask(json!({"@type": "startGroupCallRecording", "group_call_id": id, "title": ""})).0["@type"], "error");
        let (_, updates) = ask(json!({"@type": "endGroupCallRecording", "group_call_id": id}));
        assert_eq!(updates[0]["group_call"]["record_duration"], 0);
        assert_eq!(ask(json!({"@type": "endGroupCallRecording", "group_call_id": id})).0["@type"], "error");

        let (_, updates) = ask(json!({"@type": "endGroupCall", "group_call_id": id}));
        assert_eq!(of_type(&updates, "updateGroupCall")[0]["group_call"]["is_active"], false);
        assert_eq!(of_type(&updates, "updateChatVideoChat")[0]["video_chat"]["group_call_id"], 0);
        // Ended: a new one may start.
        assert_eq!(ask(requests::create_video_chat(chat)).0["@type"], "groupCallId");
    }

    #[test]
    fn other_requests_are_left_alone() {
        assert!(handle(&json!({"@type": "getGroupCall", "group_call_id": 77})).is_none());
        assert!(handle(&json!({"@type": "getChats"})).is_none());
        // Screen sharing in the canned video chat is simply accepted.
        assert_eq!(ask(requests::screen_sharing(77, 7, "{}")).0["@type"], "text");
    }
}
