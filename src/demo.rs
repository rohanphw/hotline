//! Offline backend with fictional data, speaking the same JSON as TDLib.
//! Run with `--demo` to explore the UI without an account.

use std::sync::Mutex;

use serde_json::{Value, json};

use crate::util::now;

const ME: i64 = 1;
const STEP: i64 = 1_048_576;

pub struct Demo {
    state: Mutex<State>,
}

struct State {
    next_id: i64,
    /// (chat_id, messages ascending)
    history: Vec<(i64, Vec<Value>)>,
    /// Account settings: profile, notification scopes, privacy rules, sessions, cache size.
    account: Value,
}

const MY_PHONE: &str = "15550104477";

fn account() -> Value {
    let t = now();
    let scope = |muted: bool, preview: bool| json!({
        "@type": "scopeNotificationSettings", "mute_for": if muted { i32::MAX } else { 0 },
        "sound_id": "0", "show_preview": preview, "use_default_mute_stories": true, "mute_stories": false,
        "story_sound_id": "0", "show_story_poster": true,
        "disable_pinned_message_notifications": false, "disable_mention_notifications": false,
    });
    let rule = |kind: &str| json!({"@type": kind});
    json!({
        "first_name": "You", "last_name": "", "username": "you",
        "bio": "Building a fast Telegram client for the Mac.",
        "scopes": {
            "notificationSettingsScopePrivateChats": scope(false, true),
            "notificationSettingsScopeGroupChats": scope(false, true),
            "notificationSettingsScopeChannelChats": scope(true, false),
        },
        "privacy": {
            "userPrivacySettingShowStatus": [
                {"@type": "userPrivacySettingRuleRestrictUsers", "user_ids": [7]},
                rule("userPrivacySettingRuleAllowContacts"),
                rule("userPrivacySettingRuleRestrictAll"),
            ],
            "userPrivacySettingShowProfilePhoto": [rule("userPrivacySettingRuleAllowAll")],
            "userPrivacySettingShowPhoneNumber": [
                {"@type": "userPrivacySettingRuleAllowUsers", "user_ids": [2, 8]},
                rule("userPrivacySettingRuleRestrictAll"),
            ],
            "userPrivacySettingShowLinkInForwardedMessages": [rule("userPrivacySettingRuleAllowAll")],
            "userPrivacySettingAllowCalls": [
                rule("userPrivacySettingRuleAllowContacts"),
                rule("userPrivacySettingRuleRestrictAll"),
            ],
            "userPrivacySettingAllowChatInvites": [
                {"@type": "userPrivacySettingRuleAllowChatMembers", "chat_ids": [20]},
                rule("userPrivacySettingRuleAllowContacts"),
                rule("userPrivacySettingRuleRestrictAll"),
            ],
            "userPrivacySettingShowBio": [rule("userPrivacySettingRuleAllowAll")],
        },
        "sessions": [
            {"@type": "session", "id": "7205759403792793601", "is_current": true,
             "application_name": "Hotline", "application_version": env!("CARGO_PKG_VERSION"),
             "is_official_application": false, "device_model": "MacBook Pro", "platform": "macOS", "system_version": "",
             "log_in_date": t - 40 * 86_400, "last_active_date": t, "ip_address": "198.51.100.24", "location": "Berlin, Germany"},
            {"@type": "session", "id": "7205759403792793602", "is_current": false,
             "application_name": "Telegram iOS", "application_version": "11.5",
             "is_official_application": true, "device_model": "iPhone 16", "platform": "iOS", "system_version": "18.2",
             "log_in_date": t - 200 * 86_400, "last_active_date": t - 1500, "ip_address": "198.51.100.61", "location": "Berlin, Germany"},
            {"@type": "session", "id": "7205759403792793603", "is_current": false,
             "application_name": "Telegram Web", "application_version": "2.1",
             "is_official_application": true, "device_model": "Firefox 133", "platform": "Linux", "system_version": "",
             "log_in_date": t - 9 * 86_400, "last_active_date": t - 6 * 86_400, "ip_address": "203.0.113.80", "location": "Lisbon, Portugal"},
        ],
        "files_size": 1_284_505_600_i64, "file_count": 2317,
    })
}

/// The signed-in user as an update, built from the editable account state.
fn me_update(account: &Value) -> Value {
    let name = account["username"].as_str().unwrap_or("");
    let mut update = user(
        ME,
        account["first_name"].as_str().unwrap_or(""),
        account["last_name"].as_str().unwrap_or(""),
        5,
        json!({"@type": "userStatusOnline"}),
    );
    update["user"]["phone_number"] = json!(MY_PHONE);
    update["user"]["usernames"] = json!({"active_usernames": if name.is_empty() { vec![] } else { vec![name] }});
    update
}

fn text(body: &str) -> Value {
    json!({"@type": "messageText", "text": {"@type": "formattedText", "text": body, "entities": []}})
}

fn rich(body: &str, entities: Value) -> Value {
    json!({"@type": "messageText", "text": {"@type": "formattedText", "text": body, "entities": entities}})
}

/// Entity covering the first occurrence of `needle` (offsets in UTF-16 units).
fn entity(body: &str, needle: &str, kind: &str) -> Value {
    let start = body.find(needle).unwrap_or(0);
    let offset = body[..start].encode_utf16().count();
    let length = needle.encode_utf16().count();
    json!({"offset": offset, "length": length, "type": {"@type": kind}})
}

fn styled(body: &str, spans: &[(&str, &str)]) -> Value {
    let entities: Vec<Value> = spans.iter().map(|(needle, kind)| entity(body, needle, kind)).collect();
    rich(body, json!(entities))
}

fn message(id: i64, chat: i64, sender: i64, date: i64, content: Value) -> Value {
    // Sender 0 means "posted by the chat itself" (channel posts).
    let sender_id = if sender == 0 {
        json!({"@type": "messageSenderChat", "chat_id": chat})
    } else {
        json!({"@type": "messageSenderUser", "user_id": sender})
    };
    json!({
        "@type": "message", "id": id * STEP, "chat_id": chat,
        "sender_id": sender_id, "is_channel_post": sender == 0,
        "is_outgoing": sender == ME, "date": date, "edit_date": 0,
        "media_album_id": "0", "content": content,
    })
}

fn failure(message: &str) -> Value {
    json!({"@type": "error", "code": 400, "message": message})
}

fn user(id: i64, first: &str, last: &str, accent: i64, status: Value) -> Value {
    json!({"@type": "updateUser", "user": {
        "id": id, "first_name": first, "last_name": last,
        "usernames": {"active_usernames": [first.to_lowercase()]},
        "accent_color_id": accent, "status": status, "type": {"@type": "userTypeRegular"},
        "is_premium": id == 2 || id == 4, "verification_status": {"is_verified": id == 4},
    }})
}

impl Demo {
    pub fn new() -> Self {
        let t = now();
        let (m, h, d) = (60, 3600, 86_400);
        let reply = |id: i64, chat: i64, quote: &str| {
            json!({"@type": "messageReplyToMessage", "chat_id": chat, "message_id": id * STEP,
                   "quote": {"text": {"text": quote}}})
        };
        let reactions = |list: &[(&str, i64, bool)]| {
            json!({"view_count": 0, "reactions": {"reactions": list.iter().map(|(e, n, mine)| json!({
                "type": {"@type": "reactionTypeEmoji", "emoji": e}, "total_count": n, "is_chosen": mine,
            })).collect::<Vec<_>>()}})
        };

        // 10: Maya (private)
        let maya = vec![
            message(1, 10, 2, t - d - 3 * h, text("Did you see the benchmarks from last night?")),
            message(2, 10, ME, t - d - 3 * h + m, text("Not yet, how bad?")),
            message(3, 10, 2, t - d - 3 * h + 2 * m, styled(
                "Not bad at all. Cold start went from 1.9s to 140ms after we dropped the Electron shell. Full write-up: example.com/perf",
                &[("Not bad at all.", "textEntityTypeBold"), ("example.com/perf", "textEntityTypeUrl")],
            )),
            message(4, 10, ME, t - d - 3 * h + 3 * m, text("That's absurd 🔥")),
            message(5, 10, 2, t - 2 * h, text("Lunch tomorrow? There's a new ramen place by the canal.")),
            {
                let mut v = message(6, 10, ME, t - 2 * h + 4 * m, text("Yes. 12:30?"));
                v["reply_to"] = reply(5, 10, "Lunch tomorrow? There's a new ramen place by the canal.");
                v
            },
            {
                let mut v = message(7, 10, 2, t - 2 * h + 5 * m, text("Perfect, I'll book it."));
                v["interaction_info"] = reactions(&[("👍", 1, true)]);
                v
            },
            message(8, 10, 2, t - 9 * m, json!({"@type": "messageDocument",
                "document": {"file_name": "ramen-menu.pdf", "document": {"id": 0, "size": 482_133}},
                "caption": {"text": "Menu, so you can agonise in advance", "entities": []}})),
            message(9, 10, ME, t - 7 * m, styled(
                "Tonkotsu, obviously. Try cargo run --release on the new build when you get a sec.",
                &[("cargo run --release", "textEntityTypeCode")],
            )),
            message(10, 10, 2, t - 3 * m, text("On it. See you tomorrow!")),
        ];

        // 20: Rust Mac Devs (group)
        let group = vec![
            message(1, 20, 3, t - 5 * h, json!({"@type": "messageChatAddMembers", "member_user_ids": [6]})),
            message(2, 20, 3, t - 4 * h, text("Has anyone profiled text shaping in GPUI on large buffers?")),
            message(3, 20, 4, t - 4 * h + 2 * m, text("Yep. Layout is cached per frame, so the cost is mostly first paint.")),
            message(4, 20, 4, t - 4 * h + 3 * m, text("If you virtualise the list it stays under a millisecond.")),
            {
                let mut v = message(5, 20, 5, t - 3 * h, json!({"@type": "messagePoll", "poll": {
                    "question": {"text": "Next meetup topic?"},
                    "options": [
                        {"text": {"text": "Async runtimes compared"}, "vote_percentage": 46, "is_chosen": true},
                        {"text": {"text": "GPU text rendering"}, "vote_percentage": 38, "is_chosen": false},
                        {"text": {"text": "Unsafe code review"}, "vote_percentage": 16, "is_chosen": false},
                    ],
                    "total_voter_count": 37, "is_closed": false,
                }}));
                v["interaction_info"] = reactions(&[("🔥", 6, false), ("👍", 3, true)]);
                v
            },
            message(6, 20, ME, t - 2 * h, text("GPU text rendering gets my vote. Happy to demo what I've been building.")),
            {
                let mut v = message(7, 20, 3, t - 2 * h + m, text("Please do! Is it open source?"));
                v["reply_to"] = reply(6, 20, "GPU text rendering gets my vote.");
                v
            },
            message(8, 20, 6, t - 40 * m, json!({"@type": "messageVoiceNote",
                "voice_note": {"duration": 47, "voice": {"id": 0}, "speech_recognition_result": {
                    "@type": "speechRecognitionResultText",
                    "text": "Quick one: I can bring the projector on Thursday, just tell me which adapter the venue has."}}, "caption": {"text": "", "entities": []}})),
            message(9, 20, 4, t - 22 * m, styled("Reminder: meetup is Thursday 19:00. Agenda is pinned.", &[("Reminder:", "textEntityTypeBold")])),
        ];

        // 30: channel
        let channel = vec![
            message(1, 30, 0, t - 2 * d, text("Release 2.4 is out: faster sync, smaller binaries, and a new diagnostics panel.")),
            message(2, 30, 0, t - d, text("We're hiring two systems engineers. Remote, any timezone.")),
            message(3, 30, 0, t - 6 * h, styled(
                "Postmortem for Tuesday's outage is published. Short version: a config push skipped canary. We've closed that gap.",
                &[("Postmortem", "textEntityTypeBold")],
            )),
        ];

        let leo = vec![
            message(1, 40, 7, t - 2 * d, text("Flight lands at 18:40, I'll take the train in.")),
            message(2, 40, ME, t - 2 * d + 5 * m, text("Great, text me when you're through customs.")),
            message(3, 40, 7, t - d - 2 * h, json!({"@type": "messageCall", "is_video": false, "duration": 312,
                "discard_reason": {"@type": "callDiscardReasonHungUp"}})),
            message(4, 40, 7, t - d - h, text("Thanks for the call, that cleared things up.")),
        ];

        let saved = vec![
            message(1, ME, ME, t - 5 * d, text("Wi-Fi at the studio: ask Priya, it changes monthly")),
            message(2, ME, ME, t - 3 * d, styled("Read later: example.com/gpui-internals", &[("example.com/gpui-internals", "textEntityTypeUrl")])),
        ];

        let family = vec![
            message(1, 50, 8, t - d - 6 * h, text("Sunday dinner at ours, 6pm. Bring nothing!")),
            message(2, 50, 9, t - d - 5 * h, text("I'm bringing dessert anyway 🍰")),
            message(3, 50, ME, t - d - 5 * h + 3 * m, text("I'll be there.")),
            message(4, 50, 8, t - d - 4 * h, text("Wonderful ❤️")),
        ];

        Demo {
            state: Mutex::new(State {
                next_id: 1000,
                history: vec![(10, maya), (20, group), (30, channel), (40, leo), (ME, saved), (50, family)],
                account: account(),
            }),
        }
    }

    pub fn initial_updates(&self) -> Vec<Value> {
        let t = now();
        let online = json!({"@type": "userStatusOnline"});
        let offline = |ago: i64| json!({"@type": "userStatusOffline", "was_online": t - ago});
        let mut out = vec![
            json!({"@type": "updateOption", "name": "my_id", "value": {"@type": "optionValueInteger", "value": ME.to_string()}}),
            me_update(&account()),
            user(2, "Maya", "Okafor", 2, online.clone()),
            user(3, "Tomás", "Rivera", 0, offline(600)),
            user(4, "Ingrid", "Solberg", 3, online.clone()),
            user(5, "Kenji", "Watanabe", 1, offline(7200)),
            user(6, "Amara", "Diallo", 6, offline(86_400)),
            user(7, "Leo", "Brandt", 4, offline(1500)),
            user(8, "Mum", "", 6, offline(4000)),
            user(9, "Priya", "Nair", 1, json!({"@type": "userStatusRecently"})),
            json!({"@type": "updateSupergroup", "supergroup": {"id": 20, "member_count": 1284}}),
            json!({"@type": "updateSupergroup", "supergroup": {"id": 30, "member_count": 48_210}}),
            json!({"@type": "updateBasicGroup", "basic_group": {"id": 50, "member_count": 4}}),
            json!({"@type": "updateChatFolders", "chat_folders": [
                {"id": 2, "name": {"text": {"text": "Work"}}},
                {"id": 3, "name": {"text": {"text": "Personal"}}},
            ]}),
        ];

        let state = self.state.lock().unwrap();
        let last = |chat: i64| state.history.iter().find(|(id, _)| *id == chat).and_then(|(_, m)| m.last()).cloned();
        let chat = |id: i64, title: &str, kind: Value, accent: i64, unread: i64, pinned: bool, muted: bool, folders: &[i64], read_out: i64| {
            let last = last(id);
            let order = last.as_ref().map(|m| m["date"].as_i64().unwrap_or(0)).unwrap_or(0) * 1000 + id
                + if pinned { 1 << 50 } else { 0 };
            let mut positions = vec![json!({"list": {"@type": "chatListMain"}, "order": order.to_string(), "is_pinned": pinned})];
            for folder in folders {
                positions.push(json!({"list": {"@type": "chatListFolder", "chat_folder_id": folder}, "order": order.to_string(), "is_pinned": false}));
            }
            let last_id = last.as_ref().map(|m| m["id"].as_i64().unwrap_or(0)).unwrap_or(0);
            json!({"@type": "updateNewChat", "chat": {
                "id": id, "title": title, "type": kind, "accent_color_id": accent,
                "unread_count": unread, "unread_mention_count": 0,
                "last_read_inbox_message_id": if unread > 0 { last_id - unread * STEP } else { last_id },
                "last_read_outbox_message_id": read_out * STEP,
                "notification_settings": {"use_default_mute_for": false, "mute_for": if muted { 86_400 } else { 0 }},
                "last_message": last, "positions": positions,
            }})
        };
        let private = |user: i64| json!({"@type": "chatTypePrivate", "user_id": user});
        out.extend([
            chat(10, "Maya Okafor", private(2), 2, 1, true, false, &[2], 9),
            chat(20, "Rust Mac Devs", json!({"@type": "chatTypeSupergroup", "supergroup_id": 20, "is_channel": false}), 3, 3, false, false, &[2], 6),
            chat(30, "Lattice Engineering", json!({"@type": "chatTypeSupergroup", "supergroup_id": 30, "is_channel": true}), 5, 12, false, true, &[2], 0),
            chat(40, "Leo Brandt", private(7), 4, 0, false, false, &[3], 2),
            chat(50, "Family", json!({"@type": "chatTypeBasicGroup", "basic_group_id": 50}), 6, 0, false, false, &[3], 3),
            chat(ME, "Saved Messages", private(ME), 5, 0, false, false, &[], 2),
        ]);
        for (list, unread) in [(json!({"@type": "chatListMain"}), 3), (json!({"@type": "chatListFolder", "chat_folder_id": 2}), 3)] {
            out.push(json!({"@type": "updateUnreadChatCount", "chat_list": list, "total_count": 6, "unread_count": unread, "unread_unmuted_count": 2}));
        }
        out.push(json!({"@type": "updateUnreadMessageCount", "chat_list": {"@type": "chatListMain"}, "unread_count": 16, "unread_unmuted_count": 4}));
        out.push(json!({"@type": "updateConnectionState", "state": {"@type": "connectionStateReady"}}));
        out.push(json!({"@type": "updateAuthorizationState", "authorization_state": {"@type": "authorizationStateReady"}}));
        out
    }

    /// A message arriving from someone else, to show live updates and notifications.
    pub fn incoming(&self) -> Vec<Value> {
        let mut state = self.state.lock().unwrap();
        let id = state.next_id;
        state.next_id += 1;
        let chat_id = 40;
        let new = message(id, chat_id, 7, now(), text("Landed! Through customs in ten, see you at the station."));
        if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id) {
            messages.push(new.clone());
        }
        let order = (now() * 1000 + chat_id).to_string();
        vec![
            json!({"@type": "updateChatAction", "chat_id": chat_id, "sender_id": {"@type": "messageSenderUser", "user_id": 7}, "action": {"@type": "chatActionCancel"}}),
            json!({"@type": "updateNewMessage", "message": new}),
            json!({"@type": "updateChatLastMessage", "chat_id": chat_id, "last_message": new,
                   "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}]}),
            json!({"@type": "updateChatReadInbox", "chat_id": chat_id, "last_read_inbox_message_id": (id - 1) * STEP, "unread_count": 1}),
            json!({"@type": "updateUnreadMessageCount", "chat_list": {"@type": "chatListMain"}, "unread_count": 17, "unread_unmuted_count": 5}),
        ]
    }

    /// "Someone is typing" in the chat that `incoming` will post to.
    pub fn typing(&self) -> Vec<Value> {
        vec![json!({"@type": "updateChatAction", "chat_id": 40, "sender_id": {"@type": "messageSenderUser", "user_id": 7}, "action": {"@type": "chatActionTyping"}})]
    }

    /// Answer a request: (response, follow-up updates).
    pub fn handle(&self, request: &Value) -> (Value, Vec<Value>) {
        let ok = json!({"@type": "ok"});
        let chat_id = request["chat_id"].as_i64().unwrap_or(0);
        let mut state = self.state.lock().unwrap();
        match request["@type"].as_str().unwrap_or("") {
            "getChatHistory" => {
                let from = request["from_message_id"].as_i64().unwrap_or(0);
                let messages: Vec<Value> = state
                    .history
                    .iter()
                    .find(|(id, _)| *id == chat_id)
                    .map(|(_, m)| {
                        m.iter().rev().filter(|m| from == 0 || m["id"].as_i64().unwrap_or(0) < from).cloned().collect()
                    })
                    .unwrap_or_default();
                (json!({"@type": "messages", "total_count": messages.len(), "messages": messages}), vec![])
            }
            "sendMessage" => {
                let id = state.next_id;
                state.next_id += 1;
                let content = &request["input_message_content"];
                let body = match content["@type"].as_str() {
                    Some("inputMessageText") => json!({"@type": "messageText", "text": content["text"]}),
                    Some("inputMessageDocument") | Some("inputMessagePhoto") => {
                        let path = content["document"]["path"].as_str().or(content["photo"]["path"].as_str()).unwrap_or("file");
                        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        json!({"@type": "messageDocument", "document": {"file_name": name, "document": {"id": 0, "size": 0}}, "caption": content["caption"]})
                    }
                    _ => text("Message"),
                };
                let mut new = message(id, chat_id, ME, now(), body);
                if request["reply_to"]["message_id"].is_i64() {
                    new["reply_to"] = json!({"@type": "messageReplyToMessage", "chat_id": chat_id, "message_id": request["reply_to"]["message_id"]});
                }
                if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id) {
                    messages.push(new.clone());
                }
                let order = (now() * 1000 + chat_id).to_string();
                let updates = vec![
                    json!({"@type": "updateNewMessage", "message": new}),
                    json!({"@type": "updateChatLastMessage", "chat_id": chat_id, "last_message": new,
                           "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}]}),
                ];
                (new, updates)
            }
            "editMessageText" => {
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let content = json!({"@type": "messageText", "text": request["input_message_content"]["text"]});
                if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id) {
                    if let Some(m) = messages.iter_mut().find(|m| m["id"] == message_id) {
                        m["content"] = content.clone();
                        m["edit_date"] = json!(now());
                    }
                }
                (ok, vec![
                    json!({"@type": "updateMessageContent", "chat_id": chat_id, "message_id": message_id, "new_content": content}),
                    json!({"@type": "updateMessageEdited", "chat_id": chat_id, "message_id": message_id, "edit_date": now()}),
                ])
            }
            "deleteMessages" => {
                let ids = request["message_ids"].clone();
                if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id) {
                    messages.retain(|m| !ids.as_array().is_some_and(|ids| ids.contains(&m["id"])));
                }
                (ok, vec![json!({"@type": "updateDeleteMessages", "chat_id": chat_id, "message_ids": ids, "is_permanent": true, "from_cache": false})])
            }
            "viewMessages" => {
                let last = request["message_ids"].as_array().and_then(|ids| ids.iter().filter_map(Value::as_i64).max()).unwrap_or(0);
                (ok, vec![json!({"@type": "updateChatReadInbox", "chat_id": chat_id, "last_read_inbox_message_id": last, "unread_count": 0})])
            }
            "addMessageReaction" => {
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let info = json!({"view_count": 0, "reactions": {"reactions": [
                    {"type": request["reaction_type"], "total_count": 1, "is_chosen": true}]}});
                (ok, vec![json!({"@type": "updateMessageInteractionInfo", "chat_id": chat_id, "message_id": message_id, "interaction_info": info})])
            }
            // -- settings ---------------------------------------------------
            "getUserFullInfo" => {
                let bio = if request["user_id"].as_i64() == Some(ME) { state.account["bio"].clone() } else { json!("") };
                (json!({"@type": "userFullInfo", "bio": {"@type": "formattedText", "text": bio, "entities": []}}), vec![])
            }
            "setName" => {
                let first = request["first_name"].as_str().unwrap_or("").trim().to_string();
                if first.is_empty() {
                    return (failure("FIRSTNAME_INVALID"), vec![]);
                }
                state.account["first_name"] = json!(first);
                state.account["last_name"] = request["last_name"].clone();
                (ok, vec![me_update(&state.account)])
            }
            "setBio" => {
                let bio = request["bio"].as_str().unwrap_or("");
                if bio.chars().count() > 70 {
                    return (failure("ABOUT_TOO_LONG"), vec![]);
                }
                state.account["bio"] = json!(bio);
                (ok, vec![])
            }
            "setUsername" => {
                let name = request["username"].as_str().unwrap_or("");
                let valid = name.is_empty()
                    || (name.len() >= 5 && name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
                // The other demo users hold their first names; "taken" is there to try the error.
                let taken = ["maya", "tomas", "ingrid", "kenji", "amara", "priya", "taken", "telegram"];
                if !valid {
                    return (failure("USERNAME_INVALID"), vec![]);
                }
                if taken.contains(&name.to_lowercase().as_str()) {
                    return (failure("USERNAME_OCCUPIED"), vec![]);
                }
                state.account["username"] = json!(name);
                (ok, vec![me_update(&state.account)])
            }
            "getScopeNotificationSettings" => {
                (state.account["scopes"][request["scope"]["@type"].as_str().unwrap_or("")].clone(), vec![])
            }
            "setScopeNotificationSettings" => {
                let scope = request["scope"]["@type"].as_str().unwrap_or("").to_string();
                state.account["scopes"][scope] = request["notification_settings"].clone();
                (ok, vec![])
            }
            "getUserPrivacySettingRules" => {
                let rules = state.account["privacy"][request["setting"]["@type"].as_str().unwrap_or("")].clone();
                (json!({"@type": "userPrivacySettingRules", "rules": if rules.is_array() { rules } else { json!([]) }}), vec![])
            }
            "setUserPrivacySettingRules" => {
                let setting = request["setting"]["@type"].as_str().unwrap_or("").to_string();
                state.account["privacy"][setting] = request["rules"]["rules"].clone();
                (ok, vec![])
            }
            "getActiveSessions" => {
                (json!({"@type": "sessions", "sessions": state.account["sessions"], "inactive_session_ttl_days": 180}), vec![])
            }
            "terminateSession" => {
                let id = request["session_id"].clone();
                if let Some(sessions) = state.account["sessions"].as_array_mut() {
                    sessions.retain(|s| s["id"] != id);
                }
                (ok, vec![])
            }
            "terminateAllOtherSessions" => {
                if let Some(sessions) = state.account["sessions"].as_array_mut() {
                    sessions.retain(|s| s["is_current"] == true);
                }
                (ok, vec![])
            }
            "getStorageStatisticsFast" => (
                json!({"@type": "storageStatisticsFast", "files_size": state.account["files_size"],
                       "file_count": state.account["file_count"], "database_size": 48_332_800,
                       "language_pack_database_size": 1_376_256, "log_size": 212_480}),
                vec![],
            ),
            "optimizeStorage" => {
                state.account["files_size"] = json!(0);
                state.account["file_count"] = json!(0);
                (json!({"@type": "storageStatistics", "size": 0, "count": 0, "by_chat": []}), vec![])
            }
            "loadChats" => (json!({"@type": "error", "code": 404, "message": "Not Found"}), vec![]),
            "searchChats" | "searchChatsOnServer" | "searchPublicChats" => {
                let query = request["query"].as_str().unwrap_or("").to_lowercase();
                let titles = [(10, "maya okafor"), (20, "rust mac devs"), (30, "lattice engineering"), (40, "leo brandt"), (50, "family"), (ME, "saved messages")];
                let ids: Vec<i64> = if request["@type"] == "searchChats" {
                    titles.iter().filter(|(_, t)| t.contains(&query)).map(|(id, _)| *id).collect()
                } else {
                    vec![]
                };
                (json!({"@type": "chats", "total_count": ids.len(), "chat_ids": ids}), vec![])
            }
            _ => (ok, vec![]),
        }
    }
}
