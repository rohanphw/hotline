//! Offline backend with fictional data, speaking the same JSON as TDLib.
//! Run with `--demo` to explore the UI without an account.

use std::{cell::RefCell, sync::Mutex};

use serde_json::{Value, json};

use crate::util::now;

mod emoji_status;
mod extra;
mod saved;
mod organization;
mod privacy;
pub(crate) mod payments;

const ME: i64 = 1;
const STEP: i64 = 1_048_576;

pub struct Demo {
    state: Mutex<State>,
}

thread_local! {
    /// The message history, lent to the feature areas in `demo_ext` while
    /// they answer a request (forwarding, pinning, threads).
    pub(crate) static LENT_HISTORY: RefCell<Vec<(i64, Vec<Value>)>> = const { RefCell::new(Vec::new()) };
}

struct State {
    next_id: i64,
    /// (chat_id, messages ascending)
    history: Vec<(i64, Vec<Value>)>,
    /// Account settings: profile, notification scopes, privacy rules, sessions, cache size.
    account: Value,
    /// State for the screens scripted in `extra`.
    extra: Value,
    /// Saved Messages sources, tags, and media kept out of the shared history.
    saved: saved::Book,
    /// The call in progress: (id, user, outgoing, video, answered).
    call: Option<(i64, i64, bool, bool, bool)>,
    /// We are in the demo video chat; (muted, camera on).
    video_chat: Option<(bool, bool)>,
    next_call: i64,
    /// The synthetic Stars shop: pretend balance, form and receipt.
    shop: payments::Shop,
}

/// Steps of a scripted call that play out over time.
#[derive(Clone, Copy, PartialEq)]
pub enum CallStep {
    Received,
    ExchangingKeys,
    Ready,
    Missed,
}

/// The video chat running in "Rust Mac Devs".
const VIDEO_CHAT: i64 = 77;
const VIDEO_CHAT_USERS: [i64; 5] = [4, 3, 5, 6, 9];

fn group_call(joined: bool, camera: bool) -> Value {
    json!({
        "@type": "groupCall", "id": VIDEO_CHAT, "title": "Friday sync", "is_active": true, "is_video_chat": true,
        "is_joined": joined, "need_rejoin": false, "participant_count": VIDEO_CHAT_USERS.len() + joined as usize,
        "can_enable_video": true, "is_my_video_enabled": camera, "is_rtmp_stream": false,
    })
}

fn participant(user: i64, order: i64, speaking: bool, muted: bool) -> Value {
    json!({"@type": "updateGroupCallParticipant", "group_call_id": VIDEO_CHAT, "participant": {
        "participant_id": {"@type": "messageSenderUser", "user_id": user},
        "audio_source_id": user * 100, "is_current_user": user == ME, "is_speaking": speaking,
        "is_muted_for_all_users": muted, "can_unmute_self": true,
        "order": if order == 0 { String::new() } else { order.to_string() },
    }})
}

fn call_update(id: i64, user: i64, outgoing: bool, video: bool, state: Value) -> Value {
    json!({"@type": "updateCall", "call": {
        "id": id, "unique_id": id.to_string(), "user_id": user, "is_outgoing": outgoing, "is_video": video, "state": state,
    }})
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
    update["user"]["emoji_status"] = account["emoji_status"].clone();
    update
}

/// A media file that ships inside the app for the demo.
struct Media {
    id: i32,
    name: &'static str,
    bytes: &'static [u8],
}

const VOICE_1: Media = Media { id: 9001, name: "voice-1.oga", bytes: include_bytes!("../assets/demo/voice1.oga") };
const VOICE_2: Media = Media { id: 9002, name: "voice-2.oga", bytes: include_bytes!("../assets/demo/voice2.oga") };
const VIDEO_NOTE: Media = Media { id: 9003, name: "video-note.mp4", bytes: include_bytes!("../assets/demo/note.mp4") };
const VIDEO_NOTE_THUMB: Media = Media { id: 9004, name: "video-note.jpg", bytes: include_bytes!("../assets/demo/note.jpg") };
// A video and two pieces of music: synthesized gradients and tones.
const CLIP: Media = Media { id: 9005, name: "clip.mp4", bytes: include_bytes!("../assets/demo/clip.mp4") };
const CLIP_THUMB: Media = Media { id: 9006, name: "clip.jpg", bytes: include_bytes!("../assets/demo/clip.jpg") };
const TRACK_1: Media = Media { id: 9007, name: "morning-tone.m4a", bytes: include_bytes!("../assets/demo/track1.m4a") };
const TRACK_2: Media = Media { id: 9008, name: "evening-chord.m4a", bytes: include_bytes!("../assets/demo/track2.m4a") };
const COVER: Media = Media { id: 9009, name: "cover.jpg", bytes: include_bytes!("../assets/demo/cover.jpg") };
const CLIP_MINI: &str = "/9j/4AAQSkZJRgABAgAALgAtAAD//gAQTGF2YzYyLjI4LjEwMAD/2wBDAAgeHiMeIykpKSkpKTAtMDIyMjAwMDAyMjI2NjY/Pz82NjYyMjY2PDw/P0VHRUFBP0FHR0tLS1paVlZpaWyBgZv/xABbAAEAAwEBAQAAAAAAAAAAAAAAAQQCAwcFAQEBAQEAAAAAAAAAAAAAAAAFBgIEEAEBAAAAAAAAAAAAAAAAAAAAAREAAgMBAQEAAAAAAAAAAAAAAAECEQMhQTH/wAARCAAXACgDASIAAhEAAxEA/9oADAMBAAIRAxEAPwDzcGjwYakXozHVluhXmcb9CQGWSzk27PlLkiovwsUua6dEoSOl9B9W3IAOcMP/2Q==";
const VIDEO_NOTE_MINI: &str = "/9j/4AAQSkZJRgABAgAAAQABAAD//gAQTGF2YzYyLjI4LjEwMAD/2wBDAAgYGBwYHCEhISEhISckJygoKCcnJycoKCgrKyszMzMrKysoKCsrMDAzMzc5NzQ0MzQ5OTw8PEhIRUVUVFdnZ3z/xABpAAADAQEAAAAAAAAAAAAAAAAABAMFAgEBAQEBAAAAAAAAAAAAAAAABgMFBBABAQEAAgMBAAAAAAAAAAAAAAECA0ERURMSEQEAAQIFBAMBAAAAAAAAAAABAgADkTESIXHBYQQRIkFSQv/AABEIABgAGAMBIgACEQADEQD/2gAMAwEAAhEDEQA/AMoN+zGukLwzqlh5cMpkrb3OtH2z+ZRez8XCVY4OXi1Evxr01C7bdyccSudtXD+ZYU468uQsg5g80yQcz3TE3VPoTDLfFsu+gqOg+vZwp1r/2Q==";

/// Where the demo's media is unpacked so it can be played like a download.
fn media_path(media: &Media) -> Option<String> {
    let dir = std::env::temp_dir().join("hotline-demo");
    let path = dir.join(media.name);
    let unpacked = std::fs::metadata(&path).is_ok_and(|m| m.len() == media.bytes.len() as u64);
    if !unpacked {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, media.bytes).ok()?;
    }
    Some(path.to_string_lossy().into_owned())
}

/// TDLib's description of a demo file, already on disk or yet to be fetched.
fn media_file(media: &Media, downloaded: bool) -> Value {
    let size = media.bytes.len();
    let path = if downloaded { media_path(media) } else { None };
    json!({"@type": "file", "id": media.id, "size": size, "expected_size": size, "local": {
        "path": path.clone().unwrap_or_default(), "can_be_downloaded": true,
        "is_downloading_active": false, "is_downloading_completed": path.is_some(),
        "downloaded_size": if path.is_some() { size } else { 0 },
    }})
}

/// The loudness outline of a demo voice message, as Telegram sends it.
fn media_waveform(media: &Media) -> String {
    use base64::Engine;
    use crate::media::playback::decode;
    // Worked out once: the demo backend is started many times under test.
    static OUTLINES: Mutex<Vec<(i32, String)>> = Mutex::new(Vec::new());
    let mut outlines = OUTLINES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some((_, outline)) = outlines.iter().find(|(id, _)| *id == media.id) {
        return outline.clone();
    }
    let mut samples = Vec::new();
    if let Some(path) = media_path(media) {
        decode::decode(std::path::Path::new(&path), &mut |chunk| {
            samples.extend_from_slice(chunk);
            true
        })
        .ok();
    }
    let outline = base64::engine::general_purpose::STANDARD.encode(decode::pack_waveform(&decode::waveform_of(&samples, 100)));
    outlines.push((media.id, outline.clone()));
    outline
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
        "emoji_status": (id == 4).then(|| json!({"@type": "emojiStatus", "expiration_date": 0,
            "type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": crate::demo_ext::stickers::SPARKLE_EMOJI_ID.to_string()}})),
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
        let reactions = |visible: bool, list: &[(&str, i64, bool)]| {
            json!({"view_count": 0, "reactions": {"can_get_added_reactions": visible, "reactions": list.iter().map(|(e, n, mine)| json!({
                "type": {"@type": "reactionTypeEmoji", "emoji": e}, "total_count": n, "is_chosen": mine,
            })).collect::<Vec<_>>()}})
        };

        // 10: Maya (private)
        let maya = vec![
            message(1, 10, 2, t - d - 3 * h, text("Did you see the benchmarks from last night?")),
            message(2, 10, ME, t - d - 3 * h + m, text("Not yet, how bad?")),
            {
                let mut v = message(3, 10, 2, t - d - 3 * h + 2 * m, styled(
                    "Not bad at all. Cold start went from 1.9s to 140ms after we dropped the Electron shell. Full write-up: example.com/perf",
                    &[("Not bad at all.", "textEntityTypeBold"), ("example.com/perf", "textEntityTypeUrl")],
                ));
                v["content"]["link_preview"] = json!({
                    "@type": "linkPreview", "url": "https://example.com/perf", "display_url": "example.com/perf",
                    "site_name": "Lattice Engineering Blog",
                    "title": "Cold start in 140 ms: what we removed, and what it cost",
                    "description": {"@type": "formattedText", "text": "A field report on replacing an embedded browser with a native renderer: measurements, trade-offs, and the three bugs that nearly stopped us.", "entities": []},
                    "type": {"@type": "linkPreviewTypeArticle"},
                });
                v
            },
            {
                // Maya's reaction hasn't been seen yet.
                let mut v = message(4, 10, ME, t - d - 3 * h + 3 * m, text("That's absurd 🔥"));
                crate::demo_ext::reactions::mark_unread(&mut v, "❤", 2);
                v
            },
            message(5, 10, 2, t - 2 * h, text("Lunch tomorrow? There's a new ramen place by the canal.")),
            {
                let mut v = message(6, 10, ME, t - 2 * h + 4 * m, text("Yes. 12:30?"));
                v["reply_to"] = reply(5, 10, "Lunch tomorrow? There's a new ramen place by the canal.");
                v
            },
            {
                let mut v = message(7, 10, 2, t - 2 * h + 5 * m, text("Perfect, I'll book it."));
                v["interaction_info"] = reactions(false, &[("👍", 1, true)]);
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
                v["interaction_info"] = reactions(true, &[("🔥", 6, false), ("👍", 3, true)]);
                v["is_pinned"] = json!(true);
                v
            },
            {
                let mut v = message(6, 20, ME, t - 2 * h, text("GPU text rendering gets my vote. Happy to demo what I've been building."));
                v["interaction_info"] = reactions(true, &[("👏", 2, false), ("🔥", 1, false)]);
                v
            },
            {
                let mut v = message(7, 20, 3, t - 2 * h + m, text("Please do! Is it open source?"));
                v["reply_to"] = reply(6, 20, "GPU text rendering gets my vote.");
                v
            },
            message(8, 20, 6, t - 40 * m, json!({"@type": "messageVoiceNote", "is_listened": false,
                "voice_note": {"duration": 7, "waveform": media_waveform(&VOICE_1), "mime_type": "audio/ogg",
                    "voice": media_file(&VOICE_1, true), "speech_recognition_result": {
                    "@type": "speechRecognitionResultText",
                    "text": "Quick one: I can bring the projector on Thursday, just tell me which adapter the venue has."}}, "caption": {"text": "", "entities": []}})),
            {
                // A second one right after, still to be downloaded: playing
                // the first carries on into it.
                let mut v = message(8, 20, 6, t - 39 * m, json!({"@type": "messageVoiceNote", "is_listened": false,
                    "voice_note": {"duration": 5, "waveform": media_waveform(&VOICE_2), "mime_type": "audio/ogg",
                        "voice": media_file(&VOICE_2, false)}, "caption": {"text": "", "entities": []}}));
                v["id"] = json!(8 * STEP + 1);
                v
            },
            {
                let mut v = message(8, 20, 5, t - 30 * m, json!({"@type": "messageVideoNote", "is_viewed": false, "is_secret": false,
                    "video_note": {"duration": 5, "length": 240, "video": media_file(&VIDEO_NOTE, true),
                        "minithumbnail": {"width": 24, "height": 24, "data": VIDEO_NOTE_MINI},
                        "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "width": 240, "height": 240,
                            "file": media_file(&VIDEO_NOTE_THUMB, true)}}}));
                v["id"] = json!(8 * STEP + 2);
                v
            },
            {
                let mut v = message(9, 20, 4, t - 22 * m, styled("Reminder: meetup is Thursday 19:00. Agenda is pinned.", &[("Reminder:", "textEntityTypeBold")]));
                v["is_pinned"] = json!(true);
                v
            },
            {
                let mut v = message(10, 20, 3, t - 15 * m, styled(
                    "@you could you share the slides after the meetup?",
                    &[("@you", "textEntityTypeMention")],
                ));
                v["contains_unread_mention"] = json!(true);
                v
            },
            message(11, 20, 5, t - 12 * m, styled(
                "Photos from the last meetup are up: t.me/canalstreet/3. The hallway chat moved, new invite: t.me/+HallwayTrack24",
                &[("t.me/canalstreet/3", "textEntityTypeUrl"), ("t.me/+HallwayTrack24", "textEntityTypeUrl")],
            )),
        ];

        // 30: channel
        // Posts carry a view count, their comment count and, when signed, the author.
        let post = |mut v: Value, views: i64, comments: i64, author: &str| {
            v["interaction_info"] = json!({"view_count": views, "reply_info": {"@type": "messageReplyInfo", "reply_count": comments}});
            v["author_signature"] = json!(author);
            v
        };
        let channel = vec![
            post(message(1, 30, 0, t - 2 * d, text("Release 2.4 is out: faster sync, smaller binaries, and a new diagnostics panel.")), 18_400, 3, "Ingrid Solberg"),
            post(message(2, 30, 0, t - d, text("We're hiring two systems engineers. Remote, any timezone.")), 12_950, 0, ""),
            post(message(3, 30, 0, t - 6 * h, styled(
                "Postmortem for Tuesday's outage is published. Short version: a config push skipped canary. We've closed that gap.",
                &[("Postmortem", "textEntityTypeBold")],
            )), 9_310, 2, "Kenji Watanabe"),
        ];

        let mut leo = vec![
            message(1, 40, 7, t - 2 * d, text("Flight lands at 18:40, I'll take the train in.")),
            message(2, 40, ME, t - 2 * d + 5 * m, text("Great, text me when you're through customs.")),
            message(3, 40, 7, t - d - 2 * h, json!({"@type": "messageCall", "is_video": false, "duration": 312,
                "discard_reason": {"@type": "callDiscardReasonHungUp"}})),
            message(4, 40, 7, t - d - h, text("Thanks for the call, that cleared things up.")),
        ];
        // An animated sticker, a custom emoji, a message effect and a big emoji.
        leo.extend(crate::demo_ext::stickers::messages(t));

        // A track of the demo music, by its file.
        let track = |id: i64, date: i64, media: &Media, title: &str, seconds: i64, downloaded: bool| {
            let mut v = message(1, ME, ME, date, json!({"@type": "messageAudio", "caption": {"text": "", "entities": []},
                "audio": {"duration": seconds, "title": title, "performer": "Sine Ensemble", "file_name": media.name,
                    "mime_type": "audio/mp4", "audio": media_file(media, downloaded),
                    "album_cover_thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "width": 90, "height": 90,
                        "file": media_file(&COVER, true)}}}));
            v["id"] = json!(STEP + id);
            v
        };
        let mut saved = vec![
            message(1, ME, ME, t - 5 * d, text("Wi-Fi at the studio: ask Priya, it changes monthly")),
            {
                // Not downloaded yet: it streams as it arrives.
                let mut v = message(1, ME, ME, t - 4 * d, json!({"@type": "messageVideo",
                    "caption": {"text": "Colour test for the new display", "entities": []},
                    "video": {"duration": 6, "width": 320, "height": 180, "file_name": CLIP.name, "mime_type": "video/mp4",
                        "supports_streaming": true, "video": media_file(&CLIP, false),
                        "minithumbnail": {"width": 40, "height": 23, "data": CLIP_MINI},
                        "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "width": 320, "height": 180,
                            "file": media_file(&CLIP_THUMB, true)}}}));
                v["id"] = json!(STEP + 1);
                v
            },
            track(2, t - 4 * d + 60, &TRACK_1, "Morning Tone", 12, true),
            track(3, t - 4 * d + 120, &TRACK_2, "Evening Chord", 10, false),
            message(2, ME, ME, t - 3 * d, styled("Read later: example.com/gpui-internals", &[("example.com/gpui-internals", "textEntityTypeUrl")])),
        ];
        for note in &mut saved {
            saved::mark_note(note);
        }
        saved::tag_known(&mut saved);
        saved.extend(saved::forwards(t));

        let family = vec![
            message(1, 50, 8, t - d - 6 * h, text("Sunday dinner at ours, 6pm. Bring nothing!")),
            message(2, 50, 9, t - d - 5 * h, text("I'm bringing dessert anyway 🍰")),
            message(3, 50, ME, t - d - 5 * h + 3 * m, text("I'll be there.")),
            message(4, 50, 8, t - d - 4 * h, text("Wonderful ❤️")),
        ];

        Demo {
            state: Mutex::new(State {
                next_id: 1000,
                history: vec![
                    (10, maya), (20, group), (30, channel), (40, leo), (ME, saved), (50, family),
                    (crate::demo_ext::SECRET_CHAT, crate::demo_ext::secret_history()),
                    (payments::CHAT, payments::history(t)),
                ]
                .into_iter()
                .chain(crate::demo_ext::topics_seed())
                .collect(),
                account: account(),
                call: None,
                video_chat: None,
                next_call: 1,
                shop: payments::Shop::default(),
                extra: extra::new(),
                saved: saved::new(saved::aside(t)),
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
            json!({"@type": "updateAvailableMessageEffects",
                "reaction_effect_ids": [crate::demo_ext::stickers::CONFETTI_EFFECT_ID.to_string()], "sticker_effect_ids": []}),
            user(2, "Maya", "Okafor", 2, online.clone()),
            user(3, "Tomás", "Rivera", 0, offline(600)),
            user(4, "Ingrid", "Solberg", 3, online.clone()),
            user(5, "Kenji", "Watanabe", 1, offline(7200)),
            {
                // Someone without a username, to mention by name.
                let mut amara = user(6, "Amara", "Diallo", 6, offline(86_400));
                amara["user"]["usernames"] = json!({"active_usernames": []});
                amara
            },
            user(7, "Leo", "Brandt", 4, offline(1500)),
            user(8, "Mum", "", 6, offline(4000)),
            user(9, "Priya", "Nair", 1, json!({"@type": "userStatusRecently"})),
            json!({"@type": "updateSupergroup", "supergroup": {
                "id": 20, "member_count": 1284, "is_channel": false, "join_to_send_messages": true,
                "usernames": {"active_usernames": ["rustmacdevs"]},
                "status": {"@type": "chatMemberStatusAdministrator", "can_be_edited": false, "rights": {
                    "can_delete_messages": true, "can_pin_messages": true, "can_restrict_members": true}},
            }}),
            json!({"@type": "updateSupergroup", "supergroup": {
                "id": 30, "member_count": 48_210, "is_channel": true, "has_linked_chat": true,
                "usernames": {"active_usernames": ["latticeeng"]},
                "status": {"@type": "chatMemberStatusMember"},
            }}),
            json!({"@type": "updateBasicGroup", "basic_group": {
                "id": 50, "member_count": 4, "is_active": true, "status": {"@type": "chatMemberStatusMember"},
            }}),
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
        out.extend(crate::demo_ext::secret_initial_updates(last(crate::demo_ext::SECRET_CHAT)));
        out.extend(extra::initial_updates());
        out.extend(payments::initial_updates(&state));
        out.extend(crate::demo_ext::topics_initial_updates());
        out.extend(saved::initial_updates(&state));
        out.extend(crate::demo_ext::reactions::initial_updates(&state.history));
        out.push(json!({"@type": "updateChatUnreadMentionCount", "chat_id": 20, "unread_mention_count": 1}));
        out.push(json!({"@type": "updateConnectionState", "state": {"@type": "connectionStateReady"}}));
        out.push(json!({"@type": "updateAuthorizationState", "authorization_state": {"@type": "authorizationStateReady"}}));
        out.push(json!({"@type": "updateChatVideoChat", "chat_id": 20,
                        "video_chat": {"group_call_id": VIDEO_CHAT, "has_participants": true}}));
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

    /// People in the demo video chat take turns speaking.
    pub fn video_chat_tick(&self, step: usize) -> Vec<Value> {
        if self.state.lock().unwrap().video_chat.is_none() {
            return vec![];
        }
        let speaker = VIDEO_CHAT_USERS[(step / 3) % 3];
        VIDEO_CHAT_USERS
            .iter()
            .enumerate()
            .map(|(ix, user)| participant(*user, 900 - ix as i64, *user == speaker && step % 3 != 2, ix >= 3))
            .collect()
    }

    /// Someone calls us (Leo, voice).
    pub fn incoming_call(&self) -> Option<(i64, Vec<Value>)> {
        let mut state = self.state.lock().unwrap();
        if state.call.is_some() {
            return None;
        }
        let id = state.next_call;
        state.next_call += 1;
        state.call = Some((id, 7, false, false, false));
        Some((id, vec![call_update(id, 7, false, false, json!({"@type": "callStatePending", "is_created": true, "is_received": true}))]))
    }

    /// Calls made while handling `request` that continue on a timer: (delay ms, call, step).
    pub fn call_script(&self, request: &Value) -> Vec<(u64, i64, CallStep)> {
        let state = self.state.lock().unwrap();
        let Some((id, ..)) = state.call else { return vec![] };
        match request["@type"].as_str() {
            Some("createCall") => vec![(900, id, CallStep::Received), (3200, id, CallStep::ExchangingKeys), (3900, id, CallStep::Ready)],
            Some("acceptCall") => vec![(700, id, CallStep::Ready)],
            _ => vec![],
        }
    }

    /// Advance a scripted call, unless it has ended in the meantime.
    pub fn call_step(&self, call_id: i64, step: CallStep) -> Vec<Value> {
        let mut state = self.state.lock().unwrap();
        let Some((id, user, outgoing, video, answered)) = state.call else { return vec![] };
        if id != call_id {
            return vec![];
        }
        let update = |call_state: Value| vec![call_update(id, user, outgoing, video, call_state)];
        match step {
            CallStep::Received => update(json!({"@type": "callStatePending", "is_created": true, "is_received": true})),
            CallStep::ExchangingKeys => update(json!({"@type": "callStateExchangingKeys"})),
            CallStep::Ready => update(json!({
                "@type": "callStateReady", "emojis": ["🦊", "🌵", "🎧", "🚀"], "servers": [],
                "encryption_key": "", "config": "", "custom_parameters": "", "allow_p2p": true,
            })),
            CallStep::Missed if !answered => {
                state.call = None;
                update(json!({"@type": "callStateDiscarded", "reason": {"@type": "callDiscardReasonMissed"}}))
            }
            CallStep::Missed => vec![],
        }
    }

    /// Answer a request: (response, follow-up updates).
    pub fn handle(&self, request: &Value) -> (Value, Vec<Value>) {
        // Video chats started in the demo, and screen sharing, are answered there.
        if let Some(answer) = crate::demo_ext::handle_calls(request) {
            return answer;
        }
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
                        m.iter()
                            .rev()
                            .filter(|m| !m["scheduling_state"].is_object())
                            .filter(|m| from == 0 || m["id"].as_i64().unwrap_or(0) < from)
                            .cloned()
                            .collect()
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
                    Some("inputMessagePhoto") => {
                        let photo = &content["photo"];
                        json!({"@type": "messagePhoto", "caption": content["caption"], "photo": {"sizes": [{
                            "@type": "photoSize", "type": "y", "width": photo["width"], "height": photo["height"],
                            "photo": {"@type": "file", "id": 800_000 + id,
                                "local": {"path": photo["photo"]["path"], "is_downloading_completed": true}}
                        }]}})
                    }
                    Some("inputMessageDocument") => {
                        let path = content["document"]["document"]["path"].as_str().unwrap_or("file");
                        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                        json!({"@type": "messageDocument", "document": {"file_name": name, "document": {"id": 0, "size": 0}}, "caption": content["caption"]})
                    }
                    Some("inputMessageVoiceNote") | Some("inputMessageVideoNote") => crate::demo_ext::recorded(content, id),
                    _ => extra::media_sent(&mut state.extra, content).unwrap_or_else(|| text("Message")),
                };
                let mut new = message(id, chat_id, ME, now(), body);
                // View-once media keeps its self-destruct type, as in TDLib.
                if content["self_destruct_type"].is_object() {
                    new["self_destruct_type"] = content["self_destruct_type"].clone();
                }
                if let Some(id) = request["options"]["effect_id"].as_str() {
                    new["effect_id"] = json!(id);
                }
                // A comment keeps its place in its thread.
                if request["topic_id"].is_object() {
                    new["topic_id"] = request["topic_id"].clone();
                }
                if request["reply_to"]["message_id"].is_i64() {
                    new["reply_to"] = json!({"@type": "messageReplyToMessage", "chat_id": chat_id, "message_id": request["reply_to"]["message_id"]});
                    if let Some(mut quote) = request["reply_to"].get("quote").cloned() {
                        quote["@type"] = json!("textQuote");
                        quote["is_manual"] = json!(true);
                        new["reply_to"]["quote"] = quote;
                    }
                }
                // A scheduled send stays out of the visible history until it is sent.
                if request["options"]["scheduling_state"].is_object() {
                    new["scheduling_state"] = request["options"]["scheduling_state"].clone();
                }
                if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id) {
                    messages.push(new.clone());
                }
                if new["scheduling_state"].is_object() {
                    return (new.clone(), vec![json!({"@type": "updateNewMessage", "message": new})]);
                }
                let order = (now() * 1000 + chat_id).to_string();
                let mut updates = vec![
                    json!({"@type": "updateNewMessage", "message": new}),
                    json!({"@type": "updateChatLastMessage", "chat_id": chat_id, "last_message": new,
                           "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}]}),
                ];
                // Commenting doesn't put the discussion group in the chat list.
                if request["topic_id"].is_object() {
                    updates[1]["positions"] = json!([]);
                }
                (new, updates)
            }
            // An album: its items one after another, sharing an album id.
            "sendMessageAlbum" => {
                drop(state);
                let (mut sent, mut updates): (Vec<Value>, Vec<Value>) = (vec![], vec![]);
                let mut album = Value::Null;
                for (ix, content) in request["input_message_contents"].as_array().into_iter().flatten().enumerate() {
                    let mut one = json!({"@type": "sendMessage", "chat_id": chat_id, "input_message_content": content});
                    for key in ["topic_id", "options"].into_iter().chain((ix == 0).then_some("reply_to")) {
                        if !request[key].is_null() {
                            one[key] = request[key].clone();
                        }
                    }
                    let (mut message, mut more) = self.handle(&one);
                    if album.is_null() {
                        album = json!(message["id"].as_i64().unwrap_or(0).to_string());
                    }
                    message["media_album_id"] = album.clone();
                    for update in &mut more {
                        for key in ["message", "last_message"] {
                            if update[key].is_object() {
                                update[key]["media_album_id"] = album.clone();
                            }
                        }
                    }
                    let mut state = self.state.lock().unwrap();
                    if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id)
                        && let Some(stored) = messages.iter_mut().find(|m| m["id"] == message["id"])
                    {
                        stored["media_album_id"] = album.clone();
                    }
                    sent.push(message);
                    updates.extend(more);
                }
                (json!({"@type": "messages", "total_count": sent.len(), "messages": sent}), updates)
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
            "editMessageCaption" => {
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let found = state.history.iter_mut().find(|(id, _)| *id == chat_id).and_then(|(_, messages)| {
                    messages.iter_mut().find(|m| m["id"] == message_id && m["content"]["caption"].is_object())
                });
                let Some(m) = found else {
                    return (json!({"@type": "error", "code": 400, "message": "Message can't be edited"}), vec![]);
                };
                // Only the caption and its place change; the media stays.
                m["content"]["caption"] = request["caption"].clone();
                if matches!(m["content"]["@type"].as_str(), Some("messagePhoto" | "messageVideo" | "messageAnimation")) {
                    m["content"]["show_caption_above_media"] = json!(request["show_caption_above_media"] == true);
                }
                m["edit_date"] = json!(now());
                let content = m["content"].clone();
                (m.clone(), vec![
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
            // Recent calls: every call record, newest first, in one page.
            "searchCallMessages" => {
                let missed_only = request["only_missed"] == true;
                let mut calls: Vec<Value> = state
                    .history
                    .iter()
                    .flat_map(|(_, messages)| messages.iter())
                    .filter(|m| m["content"]["@type"] == "messageCall")
                    .filter(|m| {
                        !missed_only
                            || (m["is_outgoing"] != true && m["content"]["discard_reason"]["@type"] == "callDiscardReasonMissed")
                    })
                    .cloned()
                    .collect();
                calls.sort_by_key(|m| std::cmp::Reverse(m["date"].as_i64().unwrap_or(0)));
                (json!({"@type": "foundMessages", "total_count": calls.len(), "messages": calls, "next_offset": ""}), vec![])
            }
            "deleteAllCallMessages" => {
                let mut updates = Vec::new();
                for (chat, messages) in state.history.iter_mut() {
                    let ids: Vec<Value> =
                        messages.iter().filter(|m| m["content"]["@type"] == "messageCall").map(|m| m["id"].clone()).collect();
                    if ids.is_empty() {
                        continue;
                    }
                    messages.retain(|m| m["content"]["@type"] != "messageCall");
                    updates.push(json!({"@type": "updateDeleteMessages", "chat_id": *chat, "message_ids": ids, "is_permanent": true, "from_cache": false}));
                }
                (ok, updates)
            }
            "getChatScheduledMessages" => {
                let messages: Vec<Value> = state
                    .history
                    .iter()
                    .find(|(id, _)| *id == chat_id)
                    .map(|(_, m)| m.iter().filter(|m| m["scheduling_state"].is_object()).cloned().collect())
                    .unwrap_or_default();
                (json!({"@type": "messages", "total_count": messages.len(), "messages": messages}), vec![])
            }
            // A new scheduling state reschedules; null sends the queued message now.
            "editMessageSchedulingState" => {
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let found = state.history.iter_mut().find(|(id, _)| *id == chat_id).and_then(|(_, messages)| {
                    messages.iter_mut().find(|m| m["id"] == message_id && m["scheduling_state"].is_object())
                });
                let Some(m) = found else {
                    return (failure("Message not found"), vec![]);
                };
                if request["scheduling_state"].is_object() {
                    m["scheduling_state"] = request["scheduling_state"].clone();
                    return (ok, vec![]);
                }
                m.as_object_mut().map(|m| m.remove("scheduling_state"));
                m["date"] = json!(now());
                let sent = m.clone();
                let order = (now() * 1000 + chat_id).to_string();
                (ok, vec![
                    json!({"@type": "updateMessageSendSucceeded", "message": sent, "old_message_id": message_id}),
                    json!({"@type": "updateChatLastMessage", "chat_id": chat_id, "last_message": sent,
                           "positions": [{"list": {"@type": "chatListMain"}, "order": order, "is_pinned": false}]}),
                ])
            }
            // Reading inside a forum topic is the topics' own business.
            "viewMessages" if request["source"]["@type"] != "messageSourceForumTopicHistory" => {
                let last = request["message_ids"].as_array().and_then(|ids| ids.iter().filter_map(Value::as_i64).max()).unwrap_or(0);
                let mut updates = vec![json!({"@type": "updateChatReadInbox", "chat_id": chat_id, "last_read_inbox_message_id": last, "unread_count": 0})];
                // Seeing a message that mentions us marks the mention read.
                if let Some((_, messages)) = state.history.iter_mut().find(|(id, _)| *id == chat_id) {
                    let mut unread = 0;
                    for message in messages.iter_mut().filter(|m| m["contains_unread_mention"] == true) {
                        if request["message_ids"].as_array().is_some_and(|ids| ids.contains(&message["id"])) {
                            message["contains_unread_mention"] = json!(false);
                            updates.push(json!({"@type": "updateMessageMentionRead", "chat_id": chat_id, "message_id": message["id"], "unread_mention_count": 0}));
                        } else {
                            unread += 1;
                        }
                    }
                    if let Some(read) = updates.last_mut().filter(|u| u["@type"] == "updateMessageMentionRead") {
                        read["unread_mention_count"] = json!(unread);
                    }
                    // So does seeing a reaction to one of ours.
                    let ids: Vec<i64> = request["message_ids"].as_array().into_iter().flatten().filter_map(Value::as_i64).collect();
                    updates.extend(crate::demo_ext::reactions::clear(chat_id, messages, Some(&ids)));
                }
                (ok, updates)
            }
            "getMessageAvailableReactions" => {
                let top = ["👍", "❤", "🔥", "👏", "🎉", "😁", "🤔"].map(|emoji|
                    json!({"@type": "availableReaction", "type": {"@type": "reactionTypeEmoji", "emoji": emoji}}));
                (json!({"@type": "availableReactions", "top_reactions": top, "allow_custom_emoji": true}), vec![])
            }
            "addMessageReaction" | "removeMessageReaction" => {
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let Some(message) = state.history.iter_mut().find(|(id, _)| *id == chat_id)
                    .and_then(|(_, messages)| messages.iter_mut().find(|m| m["id"] == message_id))
                else { return (failure("Message not found"), vec![]) };
                let info = &mut message["interaction_info"];
                let mut reactions = info["reactions"]["reactions"].as_array().cloned().unwrap_or_default();
                let adding = request["@type"] == "addMessageReaction";
                if let Some(item) = reactions.iter_mut().find(|r| r["type"] == request["reaction_type"]) {
                    if item["is_chosen"] != adding {
                        item["total_count"] = json!(item["total_count"].as_i64().unwrap_or(0) + if adding { 1 } else { -1 });
                        item["is_chosen"] = json!(adding);
                    }
                    reactions.retain(|r| r["total_count"] != 0);
                } else if adding {
                    reactions.push(json!({"type": request["reaction_type"], "total_count": 1, "is_chosen": true}));
                }
                info["reactions"] = json!({"can_get_added_reactions": chat_id == 20, "reactions": reactions});
                (ok, vec![json!({"@type": "updateMessageInteractionInfo", "chat_id": chat_id, "message_id": message_id, "interaction_info": info})])
            }
            "setPollAnswer" => {
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let Some(message) = state.history.iter_mut().find(|(id, _)| *id == chat_id)
                    .and_then(|(_, messages)| messages.iter_mut().find(|m| m["id"] == message_id))
                else { return (failure("Message not found"), vec![]) };
                let poll = &mut message["content"]["poll"];
                let picked: Vec<usize> = request["option_ids"].as_array().into_iter().flatten()
                    .filter_map(|v| v.as_u64()).map(|v| v as usize).collect();
                let mut options = poll["options"].as_array().cloned().unwrap_or_default();
                if poll["is_closed"] == true || options.is_empty() || picked.iter().any(|ix| *ix >= options.len()) {
                    return (failure("POLL_ANSWER_INVALID"), vec![]);
                }
                // Everyone else's votes, worked back from the percentages.
                let before = poll["total_voter_count"].as_i64().unwrap_or(0);
                let voted = options.iter().any(|o| o["is_chosen"] == true);
                let total = before - voted as i64 + !picked.is_empty() as i64;
                for (ix, option) in options.iter_mut().enumerate() {
                    let others = (option["vote_percentage"].as_i64().unwrap_or(0) * before + 50) / 100
                        - (option["is_chosen"] == true) as i64;
                    let count = others.max(0) + picked.contains(&ix) as i64;
                    option["is_chosen"] = json!(picked.contains(&ix));
                    option["vote_percentage"] = json!(if total > 0 { (count * 100 + total / 2) / total } else { 0 });
                }
                poll["options"] = json!(options);
                poll["total_voter_count"] = json!(total);
                let content = message["content"].clone();
                (ok, vec![json!({"@type": "updateMessageContent", "chat_id": chat_id, "message_id": message_id, "new_content": content})])
            }
            // -- settings ---------------------------------------------------
            // Other people's profiles are described by the info panel's demo data.
            "getUserFullInfo" if request["user_id"].as_i64() != Some(ME) => {
                drop(state);
                crate::demo_ext::handle(request).unwrap_or_else(|| {
                    (json!({"@type": "userFullInfo", "bio": {"@type": "formattedText", "text": "", "entities": []}}), vec![])
                })
            }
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
                state.account["privacy"][&setting] = request["rules"]["rules"].clone();
                // Telegram announces the stored rules, as it does for changes from other devices.
                let rules = json!({"@type": "userPrivacySettingRules", "rules": state.account["privacy"][&setting]});
                (ok, vec![json!({"@type": "updateUserPrivacySettingRules", "setting": {"@type": setting}, "rules": rules})])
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
            "getGroupCall" => (group_call(state.video_chat.is_some(), false), vec![]),
            "joinVideoChat" => {
                let muted = request["join_parameters"]["is_muted"].as_bool().unwrap_or(true);
                state.video_chat = Some((muted, false));
                let mut updates = vec![json!({"@type": "updateGroupCall", "group_call": group_call(true, false)})];
                updates.extend(VIDEO_CHAT_USERS.iter().enumerate().map(|(ix, user)| participant(*user, 900 - ix as i64, ix == 0, ix >= 3)));
                updates.push(participant(ME, 800, false, muted));
                (json!({"@type": "text", "text": "{}"}), updates)
            }
            "toggleGroupCallParticipantIsMuted" => {
                let muted = request["is_muted"].as_bool().unwrap_or(true);
                if let Some(call) = state.video_chat.as_mut() {
                    call.0 = muted;
                }
                (ok, vec![participant(ME, 800, false, muted)])
            }
            "toggleGroupCallIsMyVideoEnabled" => {
                let camera = request["is_my_video_enabled"].as_bool().unwrap_or(false);
                (ok, vec![json!({"@type": "updateGroupCall", "group_call": group_call(true, camera)})])
            }
            "leaveGroupCall" => {
                state.video_chat = None;
                (ok, vec![json!({"@type": "updateGroupCall", "group_call": group_call(false, false)})])
            }
            "createCall" => {
                let id = state.next_call;
                state.next_call += 1;
                let user = request["user_id"].as_i64().unwrap_or(0);
                let video = request["is_video"].as_bool().unwrap_or(false);
                state.call = Some((id, user, true, video, true));
                let pending = json!({"@type": "callStatePending", "is_created": true, "is_received": false});
                (json!({"@type": "callId", "id": id}), vec![call_update(id, user, true, video, pending)])
            }
            "acceptCall" => match state.call.as_mut() {
                Some(call) => {
                    call.4 = true;
                    let (id, user, outgoing, video, _) = *call;
                    (ok, vec![call_update(id, user, outgoing, video, json!({"@type": "callStateExchangingKeys"}))])
                }
                None => (ok, vec![]),
            },
            "discardCall" => match state.call.take() {
                Some((id, user, outgoing, video, answered)) => {
                    let reason = if answered { "callDiscardReasonHungUp" } else { "callDiscardReasonDeclined" };
                    (ok, vec![call_update(id, user, outgoing, video, json!({"@type": "callStateDiscarded", "reason": {"@type": reason}}))])
                }
                None => (ok, vec![]),
            },
            "loadChats" => (json!({"@type": "error", "code": 404, "message": "Not Found"}), vec![]),
            "searchChats" | "searchChatsOnServer" => {
                let query = request["query"].as_str().unwrap_or("").to_lowercase();
                let titles = [(10, "maya okafor"), (20, "rust mac devs"), (30, "lattice engineering"), (40, "leo brandt"), (50, "family"), (ME, "saved messages")];
                let ids: Vec<i64> = if request["@type"] == "searchChats" {
                    titles.iter().filter(|(_, t)| t.contains(&query)).map(|(id, _)| *id).collect()
                } else {
                    vec![]
                };
                (json!({"@type": "chats", "total_count": ids.len(), "chat_ids": ids}), vec![])
            }
            "downloadFile" => {
                // Demo media arrives at once, by way of one progress report.
                let all = [VOICE_1, VOICE_2, VIDEO_NOTE, VIDEO_NOTE_THUMB, CLIP, CLIP_THUMB, TRACK_1, TRACK_2, COVER];
                let Some(media) = all.into_iter().find(|m| Some(m.id as i64) == request["file_id"].as_i64()) else {
                    return (ok, vec![]);
                };
                let done = media_file(&media, true);
                let mut halfway = media_file(&media, false);
                halfway["local"]["is_downloading_active"] = json!(true);
                halfway["local"]["downloaded_size"] = json!(media.bytes.len() / 2);
                // Half of what follows the requested offset, on disk already,
                // so a video can start playing before the rest arrives.
                let offset = request["offset"].as_i64().unwrap_or(0).clamp(0, media.bytes.len() as i64);
                halfway["local"]["download_offset"] = json!(offset);
                halfway["local"]["downloaded_prefix_size"] = json!((media.bytes.len() as i64 - offset) / 2);
                if let Some(path) = media_path(&media) {
                    halfway["local"]["path"] = json!(path);
                }
                (done.clone(), vec![json!({"@type": "updateFile", "file": halfway}), json!({"@type": "updateFile", "file": done})])
            }
            "openMessageContent" => {
                // Playing a voice or video message marks it as heard.
                let message_id = request["message_id"].as_i64().unwrap_or(0);
                let found = state.history.iter_mut().filter(|(id, _)| *id == chat_id).flat_map(|(_, m)| m.iter_mut()).find(|m| m["id"] == message_id);
                if let Some(message) = found {
                    for flag in ["is_listened", "is_viewed"] {
                        if message["content"][flag].is_boolean() {
                            message["content"][flag] = json!(true);
                        }
                    }
                }
                (ok, vec![json!({"@type": "updateMessageContentOpened", "chat_id": chat_id, "message_id": message_id})])
            }
            _ => {
                if let Some(answer) = payments::handle(&mut state, request) {
                    return answer;
                }
                if let Some(answer) = emoji_status::handle(&mut state, request) {
                    return answer;
                }
                if let Some(answer) = saved::handle(&mut state, request) {
                    return answer;
                }
                if let Some(answer) = organization::handle(&mut state, request) {
                    return answer;
                }
                if let Some(answer) = privacy::handle(&mut state, request) {
                    return answer;
                }
                if let Some(answer) = extra::handle(&mut state, request) {
                    return answer;
                }
                // The feature areas may read and extend the history meanwhile.
                LENT_HISTORY.set(std::mem::take(&mut state.history));
                let answer = crate::demo_ext::handle(request);
                state.history = LENT_HISTORY.take();
                answer.unwrap_or((ok, vec![]))
            }
        }
    }
}
