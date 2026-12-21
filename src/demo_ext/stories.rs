//! Demo answers for stories: a few people and a channel with stories up,
//! the demo user's own story with its viewers, and posting a new one.
//!
//! The pictures are soft gradients drawn here and written to the temporary
//! folder; the one video reuses the demo's video message.

use std::{
    collections::HashMap,
    sync::{LazyLock, Mutex},
};

use serde_json::{Value, json};

use crate::util::now;

const ME: i64 = 1;
/// File ids for story media, clear of every other demo file.
const FIRST_FILE_ID: i64 = 960_000;
/// Temporary ids of stories being posted, as TDLib hands them out.
const FIRST_TEMP_ID: i64 = 2_000_000_000;
const VIDEO: &[u8] = include_bytes!("../../assets/demo/note.mp4");

/// Two colors per picture, top-left to bottom-right.
const PALETTES: [(u32, u32); 6] = [
    (0xffb347, 0xff5f6d),
    (0x43cea2, 0x185a9d),
    (0x8e2de2, 0x4a00e0),
    (0xf7797d, 0xfbd786),
    (0x1d2b64, 0xf8cdda),
    (0x56ccf2, 0x2f80ed),
];

#[derive(Clone)]
enum Kind {
    Photo(usize),
    Video,
    /// Posted in the demo: the file the user picked.
    Posted { path: String, video: bool, duration: f64 },
}

#[derive(Clone)]
struct Story {
    poster: i64,
    id: i64,
    date: i64,
    kind: Kind,
    caption: String,
    /// (needle, entity type) pairs.
    entities: Vec<(&'static str, &'static str)>,
    pinned: bool,
    chosen: Option<String>,
    views: i64,
    privacy: Value,
}

struct State {
    stories: Vec<Story>,
    lists: HashMap<i64, &'static str>,
    max_read: HashMap<i64, i64>,
    next_id: i64,
    next_temp: i64,
}

impl State {
    fn new() -> State {
        let t = now();
        let everyone = json!({"@type": "storyPrivacySettingsEveryone", "except_user_ids": []});
        let story = |poster, id, ago, kind, caption: &str, entities: Vec<(&'static str, &'static str)>, pinned| Story {
            poster,
            id,
            date: t - ago,
            kind,
            caption: String::from(caption),
            entities,
            pinned,
            chosen: None,
            views: if poster == ME { 4 } else { 0 },
            privacy: everyone.clone(),
        };
        State {
            stories: vec![
                story(10, 1, 5 * 3600, Kind::Photo(0), "Morning light over the harbour", vec![("harbour", "textEntityTypeBold")], true),
                story(10, 2, 3600, Kind::Photo(3), "Trying the new Hotline build on the train. So far, so smooth.", vec![("Hotline", "textEntityTypeItalic")], false),
                story(30, 1, 9 * 3600, Kind::Photo(2), "Ship log: v2.4 is out. Release notes at lattice.dev/changelog", vec![("lattice.dev/changelog", "textEntityTypeUrl")], true),
                story(30, 2, 2 * 3600, Kind::Video, "Behind the scenes at the office", vec![], false),
                story(40, 1, 7 * 3600, Kind::Photo(1), "Packed and ready", vec![], false),
                story(ME, 1, 3 * 3600, Kind::Photo(5), "Weekend", vec![], true),
            ],
            lists: HashMap::from([(10, "storyListMain"), (30, "storyListMain"), (40, "storyListMain"), (ME, "storyListMain")]),
            max_read: HashMap::from([(40, 1)]),
            next_id: 2,
            next_temp: FIRST_TEMP_ID,
        }
    }

    fn find(&self, poster: i64, id: i64) -> Option<&Story> {
        self.stories.iter().find(|s| s.poster == poster && s.id == id)
    }

    fn active(&self, chat_id: i64) -> Value {
        let mine: Vec<&Story> = self.stories.iter().filter(|s| s.poster == chat_id).collect();
        let list = self.lists.get(&chat_id).copied().filter(|_| !mine.is_empty());
        let max_read = self.max_read.get(&chat_id).copied().unwrap_or(0);
        let unread = mine.iter().any(|s| s.id > max_read);
        // Unseen first, then by when the newest story went up.
        let newest = mine.iter().map(|s| s.date).max().unwrap_or(0);
        let order = if list.is_some() { newest + if unread { 1 << 40 } else { 0 } + if chat_id == ME { 1 << 41 } else { 0 } } else { 0 };
        json!({
            "@type": "chatActiveStories", "chat_id": chat_id, "list": list.map(|l| json!({"@type": l})),
            "order": order, "can_be_archived": chat_id != ME, "max_read_story_id": max_read,
            "stories": mine.iter().map(|s| json!({"@type": "storyInfo", "story_id": s.id, "date": s.date,
                "is_for_close_friends": false, "is_live": false})).collect::<Vec<_>>(),
        })
    }

    fn active_update(&self, chat_id: i64) -> Value {
        json!({"@type": "updateChatActiveStories", "active_stories": self.active(chat_id)})
    }
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| Mutex::new(State::new()));

/// A file already on disk, the way Telegram describes one.
fn local_file(id: i64, path: &str) -> Value {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    json!({
        "@type": "file", "id": id, "size": size, "expected_size": size,
        "local": {"path": path, "can_be_downloaded": true, "is_downloading_active": false,
                  "is_downloading_completed": !path.is_empty(), "downloaded_size": size},
        "remote": {"id": format!("demo-story-{id}"), "is_uploading_active": false, "is_uploading_completed": true, "uploaded_size": size},
    })
}

/// Draw (once) and return the path of a demo story picture.
fn picture(palette: usize) -> String {
    let dir = std::env::temp_dir().join("hotline-demo");
    let path = dir.join(format!("story-{palette}.jpg"));
    if !path.exists() {
        let (w, h) = (360u32, 640u32);
        let (a, b) = PALETTES[palette % PALETTES.len()];
        let channel = |c: u32, shift: u32| ((c >> shift) & 0xff) as f32;
        let mut pixels = Vec::with_capacity((w * h * 3) as usize);
        for y in 0..h {
            for x in 0..w {
                let t = (x as f32 / w as f32 * 0.35 + y as f32 / h as f32 * 0.65).clamp(0., 1.);
                // A soft light in the upper third.
                let (dx, dy) = (x as f32 - w as f32 * 0.62, y as f32 - h as f32 * 0.3);
                let glow = (1. - (dx * dx + dy * dy).sqrt() / 260.).max(0.) * 70.;
                for shift in [16, 8, 0] {
                    let value = channel(a, shift) * (1. - t) + channel(b, shift) * t + glow;
                    pixels.push(value.clamp(0., 255.) as u8);
                }
            }
        }
        let _ = std::fs::create_dir_all(&dir);
        if let Ok(mut file) = std::fs::File::create(&path) {
            let _ = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut file, 88).encode(&pixels, w, h, image::ExtendedColorType::Rgb8);
        }
    }
    path.to_string_lossy().into_owned()
}

fn video_path() -> String {
    let dir = std::env::temp_dir().join("hotline-demo");
    let path = dir.join("story-video.mp4");
    if std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0) != VIDEO.len() as u64 {
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(&path, VIDEO);
    }
    path.to_string_lossy().into_owned()
}

/// Entities over the first match of each needle, in UTF-16 offsets.
fn entities(text: &str, spans: &[(&str, &str)]) -> Value {
    let list: Vec<Value> = spans
        .iter()
        .filter_map(|(needle, kind)| {
            let start = text.find(needle)?;
            Some(json!({"offset": text[..start].encode_utf16().count(), "length": needle.encode_utf16().count(), "type": {"@type": kind}}))
        })
        .collect();
    json!(list)
}

fn story_json(story: &Story) -> Value {
    let own = story.poster == ME;
    let file_id = match story.kind {
        Kind::Posted { .. } => FIRST_FILE_ID + 50_000 + story.id,
        _ => FIRST_FILE_ID + story.poster * 100 + story.id % 100,
    };
    let content = match story.kind {
        Kind::Photo(palette) => json!({"@type": "storyContentPhoto", "photo": {"@type": "photo", "has_stickers": false, "sizes": [
            {"@type": "photoSize", "type": "y", "width": 360, "height": 640, "photo": local_file(file_id, &picture(palette)), "progressive_sizes": []},
        ]}}),
        Kind::Video => json!({"@type": "storyContentVideo", "video": {
            "@type": "storyVideo", "duration": 4.0, "width": 384, "height": 384, "has_stickers": false, "is_animation": false,
            "preload_prefix_size": 0, "cover_frame_timestamp": 0.0, "video": local_file(file_id, &video_path()),
        }}),
        Kind::Posted { ref path, video: true, duration } => json!({"@type": "storyContentVideo", "video": {
            "@type": "storyVideo", "duration": duration, "width": 720, "height": 1280, "video": local_file(file_id, path),
        }}),
        Kind::Posted { ref path, .. } => json!({"@type": "storyContentPhoto", "photo": {"@type": "photo", "sizes": [
            {"@type": "photoSize", "type": "y", "width": 720, "height": 1280, "photo": local_file(file_id, path)},
        ]}}),
    };
    json!({
        "@type": "story", "id": story.id, "poster_chat_id": story.poster,
        "poster_id": if story.poster < 20 || story.poster == 40 { json!({"@type": "messageSenderUser", "user_id": demo_user(story.poster)}) } else { json!({"@type": "messageSenderChat", "chat_id": story.poster}) },
        "date": story.date, "is_being_posted": false, "is_being_edited": false, "is_edited": false,
        "is_posted_to_chat_page": story.pinned, "is_visible_only_for_self": false, "can_be_added_to_album": own,
        "can_be_deleted": own, "can_be_edited": own, "can_be_forwarded": true, "can_be_replied": !own && story.poster != 30,
        "can_set_privacy_settings": own, "can_toggle_is_posted_to_chat_page": own, "can_get_statistics": false,
        "can_get_interactions": own, "has_expired_viewers": false,
        "interaction_info": {"@type": "storyInteractionInfo", "view_count": story.views, "forward_count": 0,
            "reaction_count": if own { 2 } else { 0 }, "recent_viewer_user_ids": if own { json!([2, 4, 7]) } else { json!([]) }},
        "chosen_reaction_type": story.chosen.as_ref().map(|e| json!({"@type": "reactionTypeEmoji", "emoji": e})),
        "privacy_settings": story.privacy, "content": content, "areas": [],
        "caption": {"@type": "formattedText", "text": story.caption, "entities": entities(&story.caption, &story.entities)},
        "album_ids": [],
    })
}

/// The person behind a private chat in the demo.
fn demo_user(chat_id: i64) -> i64 {
    match chat_id {
        10 => 2,
        40 => 7,
        other => other,
    }
}

fn ok() -> Value {
    json!({"@type": "ok"})
}

fn not_found() -> Value {
    json!({"@type": "error", "code": 404, "message": "Not Found"})
}

fn story_key(request: &Value) -> (i64, i64) {
    (request["story_poster_chat_id"].as_i64().unwrap_or(0), request["story_id"].as_i64().unwrap_or(0))
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    let mut state = STATE.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    answer(&mut state, request)
}

fn answer(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    let kind = request["@type"].as_str().unwrap_or("");
    let chat_id = request["chat_id"].as_i64().unwrap_or(0);
    Some(match kind {
        "loadActiveStories" => {
            let list = request["story_list"]["@type"].as_str().unwrap_or("storyListMain");
            let mut posters: Vec<i64> = state.lists.iter().filter(|(_, l)| **l == list).map(|(id, _)| *id).collect();
            posters.sort_unstable();
            let updates = posters.into_iter().map(|id| state.active_update(id)).collect();
            // Everything arrives at once; asking again finds nothing more.
            (not_found(), updates)
        }
        "getChatActiveStories" => (state.active(chat_id), vec![]),
        "getStory" => {
            let (poster, id) = story_key(request);
            match state.find(poster, id) {
                Some(story) => (story_json(story), vec![]),
                None => (not_found(), vec![]),
            }
        }
        "openStory" => {
            let (poster, id) = story_key(request);
            if state.find(poster, id).is_none() {
                return Some((not_found(), vec![]));
            }
            let read = state.max_read.entry(poster).or_insert(0);
            if id > *read {
                *read = id;
                return Some((ok(), vec![state.active_update(poster)]));
            }
            (ok(), vec![])
        }
        "closeStory" => (ok(), vec![]),
        "setStoryReaction" => {
            let (poster, id) = story_key(request);
            let emoji = request["reaction_type"]["emoji"].as_str().map(str::to_string);
            match state.stories.iter_mut().find(|s| s.poster == poster && s.id == id) {
                Some(story) => {
                    story.chosen = emoji;
                    let update = json!({"@type": "updateStory", "story": story_json(story)});
                    (ok(), vec![update])
                }
                None => (not_found(), vec![]),
            }
        }
        "getStoryAvailableReactions" => {
            let reaction = |emoji: &str| json!({"@type": "availableReaction", "type": {"@type": "reactionTypeEmoji", "emoji": emoji}, "needs_premium": false});
            let top: Vec<Value> = ["❤️", "🔥", "👍", "😂", "😮", "😢", "🎉", "👏"].map(reaction).to_vec();
            let popular: Vec<Value> = ["🤩", "🙏", "👀", "💯"].map(reaction).to_vec();
            (
                json!({"@type": "availableReactions", "top_reactions": top, "recent_reactions": [],
                    "popular_reactions": popular, "allow_custom_emoji": false, "are_tags": false}),
                vec![],
            )
        }
        "setChatActiveStoriesList" => {
            let Some(list) = request["story_list"]["@type"].as_str().filter(|l| matches!(*l, "storyListMain" | "storyListArchive")) else {
                return Some((json!({"@type": "error", "code": 400, "message": "Story list must be non-empty"}), vec![]));
            };
            if !state.stories.iter().any(|s| s.poster == chat_id) || chat_id == ME {
                return Some((json!({"@type": "error", "code": 400, "message": "Can't change story list of the chat"}), vec![]));
            }
            state.lists.insert(chat_id, if list == "storyListMain" { "storyListMain" } else { "storyListArchive" });
            (ok(), vec![state.active_update(chat_id)])
        }
        "getStoryInteractions" => {
            let id = request["story_id"].as_i64().unwrap_or(0);
            if state.find(ME, id).is_none() {
                return Some((not_found(), vec![]));
            }
            let t = now();
            let view = |user: i64, ago: i64, emoji: Option<&str>| json!({
                "@type": "storyInteraction", "actor_id": {"@type": "messageSenderUser", "user_id": user},
                "interaction_date": t - ago, "type": {"@type": "storyInteractionTypeView",
                    "chosen_reaction_type": emoji.map(|e| json!({"@type": "reactionTypeEmoji", "emoji": e}))},
            });
            (
                json!({"@type": "storyInteractions", "total_count": 4, "total_forward_count": 0, "total_reaction_count": 2,
                    "interactions": [view(2, 600, Some("❤️")), view(4, 2400, Some("🔥")), view(7, 4000, None), view(3, 9000, None)],
                    "next_offset": ""}),
                vec![],
            )
        }
        "deleteStory" => {
            let (poster, id) = story_key(request);
            let before = state.stories.len();
            state.stories.retain(|s| !(s.poster == poster && s.id == id && poster == ME));
            if state.stories.len() == before {
                return Some((json!({"@type": "error", "code": 400, "message": "Story can't be deleted"}), vec![]));
            }
            (
                ok(),
                vec![
                    json!({"@type": "updateStoryDeleted", "story_poster_chat_id": poster, "story_id": id}),
                    state.active_update(poster),
                ],
            )
        }
        "toggleStoryIsPostedToChatPage" => {
            let (poster, id) = story_key(request);
            let pinned = request["is_posted_to_chat_page"].as_bool().unwrap_or(false);
            match state.stories.iter_mut().find(|s| s.poster == poster && s.id == id && poster == ME) {
                Some(story) => {
                    story.pinned = pinned;
                    (ok(), vec![json!({"@type": "updateStory", "story": story_json(story)})])
                }
                None => (json!({"@type": "error", "code": 400, "message": "Story not found"}), vec![]),
            }
        }
        "getChatPostedToChatPageStories" => {
            let list: Vec<Value> = state.stories.iter().filter(|s| s.poster == chat_id && s.pinned).map(story_json).collect();
            (json!({"@type": "stories", "total_count": list.len(), "stories": list, "pinned_story_ids": []}), vec![])
        }
        "canPostStory" if chat_id == ME => {
            let up = state.stories.iter().filter(|s| s.poster == ME).count() as i64;
            if up >= 5 {
                (json!({"@type": "canPostStoryResultActiveStoryLimitExceeded"}), vec![])
            } else {
                (json!({"@type": "canPostStoryResultOk", "story_count": 5 - up}), vec![])
            }
        }
        "canPostStory" => (json!({"@type": "canPostStoryResultBoostNeeded"}), vec![]),
        "postStory" => {
            if chat_id != ME {
                return Some((json!({"@type": "error", "code": 400, "message": "Can't post stories to the chat"}), vec![]));
            }
            let content = &request["content"];
            let video = content["@type"] == "inputStoryContentVideo";
            let path = if video { &content["video"]["path"] } else { &content["photo"]["path"] };
            let path = path.as_str().unwrap_or("").to_string();
            if path.is_empty() || std::fs::metadata(&path).is_err() {
                return Some((json!({"@type": "error", "code": 400, "message": "File not found"}), vec![]));
            }
            let temp_id = state.next_temp;
            state.next_temp += 1;
            let id = state.next_id;
            state.next_id += 1;
            let story = Story {
                poster: ME,
                id,
                date: now(),
                kind: Kind::Posted { path, video, duration: content["duration"].as_f64().unwrap_or(0.) },
                caption: request["caption"]["text"].as_str().unwrap_or("").to_string(),
                entities: vec![],
                pinned: request["is_posted_to_chat_page"].as_bool().unwrap_or(false),
                chosen: None,
                views: 0,
                privacy: request["privacy_settings"].clone(),
            };
            let mut posted = story_json(&story);
            // Formatting as sent, not just the plain text.
            posted["caption"] = request["caption"].clone();
            posted["interaction_info"]["recent_viewer_user_ids"] = json!([]);
            posted["interaction_info"]["reaction_count"] = json!(0);
            let mut temp = posted.clone();
            temp["id"] = json!(temp_id);
            temp["is_being_posted"] = json!(true);
            for flag in ["can_be_deleted", "can_toggle_is_posted_to_chat_page", "can_get_interactions", "can_be_forwarded"] {
                temp[flag] = json!(false);
            }
            state.stories.push(story);
            let done = json!({"@type": "updateStoryPostSucceeded", "story": posted, "old_story_id": temp_id});
            (temp, vec![done, state.active_update(ME)])
        }
        "getInternalLink" if request["type"]["@type"] == "internalLinkTypeStory" => {
            let username = request["type"]["story_poster_username"].as_str().unwrap_or("");
            let id = request["type"]["story_id"].as_i64().unwrap_or(0);
            if username.is_empty() {
                return Some((json!({"@type": "error", "code": 400, "message": "Invalid username specified"}), vec![]));
            }
            (json!({"@type": "httpUrl", "url": format!("https://t.me/{username}/s/{id}")}), vec![])
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stories_have_pictures_on_disk() {
        let state = State::new();
        for story in &state.stories {
            let v = story_json(story);
            let file = match &story.kind {
                Kind::Video => &v["content"]["video"]["video"],
                _ => &v["content"]["photo"]["sizes"][0]["photo"],
            };
            let path = file["local"]["path"].as_str().unwrap();
            assert!(std::fs::metadata(path).is_ok_and(|m| m.len() > 0), "{path}");
        }
        // Distinct files for distinct stories.
        let mut ids: Vec<i64> = state.stories.iter().map(|s| FIRST_FILE_ID + s.poster * 100 + s.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), state.stories.len());
    }

    #[test]
    fn reading_hiding_and_deleting() {
        let mut state = State::new();
        let unread = |state: &State, chat: i64| {
            let a = state.active(chat);
            a["stories"].as_array().unwrap().iter().any(|s| s["story_id"].as_i64() > a["max_read_story_id"].as_i64())
        };
        assert!(unread(&state, 10));
        let (_, updates) = answer(&mut state, &json!({"@type": "openStory", "story_poster_chat_id": 10, "story_id": 2})).unwrap();
        assert_eq!(updates.len(), 1);
        assert!(!unread(&state, 10));

        let (answer_, updates) = answer(&mut state, &json!({"@type": "setChatActiveStoriesList", "chat_id": 40, "story_list": {"@type": "storyListArchive"}})).unwrap();
        assert_eq!(answer_["@type"], "ok");
        assert_eq!(updates[0]["active_stories"]["list"]["@type"], "storyListArchive");
        let (_, updates) = answer(&mut state, &json!({"@type": "loadActiveStories", "story_list": {"@type": "storyListArchive"}})).unwrap();
        assert_eq!(updates.len(), 1);

        // Only the demo user's own stories can be deleted.
        let (refused, _) = answer(&mut state, &json!({"@type": "deleteStory", "story_poster_chat_id": 10, "story_id": 1})).unwrap();
        assert_eq!(refused["@type"], "error");
        let (_, updates) = answer(&mut state, &json!({"@type": "deleteStory", "story_poster_chat_id": ME, "story_id": 1})).unwrap();
        assert_eq!(updates[0]["@type"], "updateStoryDeleted");
        assert!(updates[1]["active_stories"]["list"].is_null());
    }

    #[test]
    fn other_requests_are_left_alone() {
        let mut state = State::new();
        assert!(answer(&mut state, &json!({"@type": "getChat", "chat_id": 10})).is_none());
        assert!(answer(&mut state, &json!({"@type": "getInternalLink", "type": {"@type": "internalLinkTypeSettings"}})).is_none());
    }
}
