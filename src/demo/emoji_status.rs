//! The demo account's own emoji status: Telegram's suggestions, recently used
//! ones, and setting or clearing it. One still emoji sits next to the animated
//! sparkle so both kinds of preview can be tried offline.

use serde_json::{Value, json};

use super::{State, failure, me_update};
use crate::demo_ext::stickers::SPARKLE_EMOJI_ID;

/// A still (WebP-style) custom emoji, drawn once from the demo heart.
pub const HEART_EMOJI_ID: i64 = 7002;
const HEART_STILL_FILE: i64 = 9105;
const RECENT_LIMIT: usize = 8;

fn id_of(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

/// The heart's first frame as a PNG in the temp directory, like a finished download.
fn heart_still() -> Value {
    let path = std::env::temp_dir().join("hotline-demo").join("heart-still.png");
    if !path.exists() {
        let png = crate::media::lottie::Animation::parse(&crate::demo_ext::stickers::heart_lottie())
            .and_then(|animation| crate::media::lottie::render(&animation, 0., 100, 100))
            .and_then(|pixmap| pixmap.encode_png().ok());
        if let Some(png) = png {
            std::fs::create_dir_all(path.parent().unwrap_or(&path)).ok();
            std::fs::write(&path, png).ok();
        }
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let done = size > 0;
    json!({
        "@type": "sticker", "id": HEART_STILL_FILE.to_string(), "set_id": "0", "width": 100, "height": 100, "emoji": "❤️",
        "format": {"@type": "stickerFormatWebp"},
        "full_type": {"@type": "stickerFullTypeCustomEmoji", "custom_emoji_id": HEART_EMOJI_ID.to_string(), "needs_repainting": false},
        "sticker": {"@type": "file", "id": HEART_STILL_FILE, "size": size, "expected_size": size, "local": {
            "path": if done { path.to_string_lossy().into_owned() } else { String::new() },
            "can_be_downloaded": true, "is_downloading_active": false, "is_downloading_completed": done, "downloaded_size": size,
        }},
    })
}

pub(super) fn handle(state: &mut State, request: &Value) -> Option<(Value, Vec<Value>)> {
    match request["@type"].as_str()? {
        "getDefaultEmojiStatuses" => Some((
            json!({"@type": "emojiStatusCustomEmojis", "custom_emoji_ids": [SPARKLE_EMOJI_ID.to_string(), HEART_EMOJI_ID.to_string()]}),
            vec![],
        )),
        "getRecentEmojiStatuses" => {
            let recent = state.account["recent_emoji_statuses"].as_array().cloned().unwrap_or_default();
            Some((json!({"@type": "emojiStatuses", "emoji_statuses": recent}), vec![]))
        }
        "setEmojiStatus" => {
            let status = &request["emoji_status"];
            if !status.is_null() {
                let id = id_of(&status["type"]["custom_emoji_id"]);
                if status["type"]["@type"] != "emojiStatusTypeCustomEmoji" || ![SPARKLE_EMOJI_ID, HEART_EMOJI_ID].contains(&id) {
                    return Some((failure("EMOJI_STATUS_INVALID"), vec![]));
                }
                let used = json!({"@type": "emojiStatus", "expiration_date": 0, "type": status["type"].clone()});
                let mut recent = state.account["recent_emoji_statuses"].as_array().cloned().unwrap_or_default();
                recent.retain(|old| id_of(&old["type"]["custom_emoji_id"]) != id);
                recent.insert(0, used);
                recent.truncate(RECENT_LIMIT);
                state.account["recent_emoji_statuses"] = json!(recent);
            }
            state.account["emoji_status"] = status.clone();
            Some((json!({"@type": "ok"}), vec![me_update(&state.account)]))
        }
        // The still heart; everything else is the sticker area's.
        "getCustomEmojiStickers" => {
            let ids = request["custom_emoji_ids"].as_array()?;
            if !ids.iter().any(|id| id_of(id) == HEART_EMOJI_ID) {
                return None;
            }
            let (mut answer, updates) = crate::demo_ext::stickers::handle(request)?;
            answer["stickers"].as_array_mut()?.push(heart_still());
            Some((answer, updates))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        demo::Demo,
        store::{Changes, Store},
        util::now,
    };

    fn me_status(store: &Store) -> Option<i64> {
        store.users.get(&super::super::ME)?.emoji_status.active(now())
    }

    #[test]
    fn demo_sets_lists_and_clears_the_own_status() {
        let demo = Demo::new();
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let apply = |store: &mut Store, updates: Vec<Value>| {
            for update in updates {
                store.apply(&update, &mut Changes::default());
            }
        };
        let (defaults, _) = demo.handle(&json!({"@type": "getDefaultEmojiStatuses"}));
        assert_eq!(defaults["custom_emoji_ids"].as_array().map(Vec::len), Some(2));
        let (recent, _) = demo.handle(&json!({"@type": "getRecentEmojiStatuses"}));
        assert_eq!(recent["emoji_statuses"], json!([]));

        // A temporary heart: the account shows it, with its end time.
        let until = now() + 3_600;
        let set = crate::ui::emoji_status_request(Some(HEART_EMOJI_ID), 3_600, until - 3_600);
        let (answer, updates) = demo.handle(&set);
        assert_eq!(answer["@type"], "ok");
        apply(&mut store, updates);
        assert_eq!(me_status(&store), Some(HEART_EMOJI_ID));
        assert_eq!(store.users[&super::super::ME].emoji_status.expires(), until);
        // A rename keeps it.
        let (_, updates) = demo.handle(&json!({"@type": "setName", "first_name": "Sam", "last_name": ""}));
        apply(&mut store, updates);
        assert_eq!(me_status(&store), Some(HEART_EMOJI_ID));

        // Recent, newest first and once each.
        demo.handle(&crate::ui::emoji_status_request(Some(SPARKLE_EMOJI_ID), 0, now()));
        demo.handle(&crate::ui::emoji_status_request(Some(HEART_EMOJI_ID), 0, now()));
        let (recent, _) = demo.handle(&json!({"@type": "getRecentEmojiStatuses"}));
        let ids: Vec<i64> = recent["emoji_statuses"].as_array().unwrap().iter().map(|s| id_of(&s["type"]["custom_emoji_id"])).collect();
        assert_eq!(ids, vec![HEART_EMOJI_ID, SPARKLE_EMOJI_ID]);

        // Unknown emoji are refused and change nothing; clearing removes it.
        let (refused, updates) = demo.handle(&crate::ui::emoji_status_request(Some(5), 0, now()));
        assert_eq!((refused["@type"].as_str(), updates.len()), (Some("error"), 0));
        let (_, updates) = demo.handle(&crate::ui::emoji_status_request(None, 0, now()));
        apply(&mut store, updates);
        assert_eq!(me_status(&store), None);
    }

    #[test]
    fn demo_status_choices_have_still_and_moving_previews() {
        let demo = Demo::new();
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let ids = [SPARKLE_EMOJI_ID.to_string(), HEART_EMOJI_ID.to_string()];
        let (found, _) = demo.handle(&json!({"@type": "getCustomEmojiStickers", "custom_emoji_ids": ids}));
        assert_eq!(found["stickers"].as_array().map(Vec::len), Some(2));
        store.note_custom_emoji(&found);
        assert!(store.custom_emoji_animated(SPARKLE_EMOJI_ID).is_some());
        assert!(store.custom_emoji_animated(HEART_EMOJI_ID).is_none());
        let still = store.custom_emoji_path(HEART_EMOJI_ID).expect("the still heart is on disk");
        assert!(std::fs::read(still.as_ref()).unwrap().starts_with(b"\x89PNG"));
        // Requests without the heart are left to the sticker area.
        let (only_sparkle, _) = demo.handle(&json!({"@type": "getCustomEmojiStickers", "custom_emoji_ids": [SPARKLE_EMOJI_ID.to_string()]}));
        assert_eq!(only_sparkle["stickers"].as_array().map(Vec::len), Some(1));
    }
}
