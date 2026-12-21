//! Demo answers for animated stickers, custom emoji and message effects.
//!
//! The animations are small Lottie files written for the demo (simple
//! shapes), gzipped into `.tgs` files on first use like real downloads.

use std::{io::Write, path::PathBuf};

use serde_json::{Value, json};

const STEP: i64 = 1_048_576;
const ME: i64 = 1;
/// Leo's chat shows them off.
pub const CHAT: i64 = 40;

pub const STAR_FILE: i64 = 9101;
pub const SPARKLE_FILE: i64 = 9102;
pub const CONFETTI_FILE: i64 = 9103;
pub const HEART_FILE: i64 = 9104;
pub const SPARKLE_EMOJI_ID: i64 = 7001;
pub const CONFETTI_EFFECT_ID: i64 = 7101;

/// Keyframed value: from `a` at frame 0 to `b` at `end`, eased.
fn tween(a: Value, b: Value, end: i64) -> Value {
    json!({"a": 1, "k": [
        {"t": 0, "s": a, "o": {"x": [0.4], "y": [0.0]}, "i": {"x": [0.6], "y": [1.0]}},
        {"t": end, "s": b},
    ]})
}

/// Up and back down over `end` frames.
fn pulse(low: Value, high: Value, end: i64) -> Value {
    let ease = json!({"o": {"x": [0.45], "y": [0.0]}, "i": {"x": [0.55], "y": [1.0]}});
    json!({"a": 1, "k": [
        {"t": 0, "s": low.clone(), "o": ease["o"], "i": ease["i"]},
        {"t": end / 2, "s": high, "o": ease["o"], "i": ease["i"]},
        {"t": end, "s": low},
    ]})
}

fn fixed(value: Value) -> Value {
    json!({"a": 0, "k": value})
}

fn layer(name: &str, end: i64, transform: Value, shapes: Value) -> Value {
    json!({"ty": 4, "nm": name, "ip": 0, "op": end, "st": 0, "sr": 1, "ks": transform, "shapes": shapes})
}

fn fill(rgb: [f64; 3]) -> Value {
    json!({"ty": "fl", "c": fixed(json!([rgb[0], rgb[1], rgb[2], 1])), "o": fixed(json!(100)), "r": 1})
}

/// A star that spins and breathes over a glowing disc, with a ring drawing
/// itself around them. 512 px, 60 fps, two seconds.
pub fn star_lottie() -> Value {
    let end = 120;
    let center = json!([256, 256]);
    json!({
        "v": "5.7.0", "fr": 60, "ip": 0, "op": end, "w": 512, "h": 512, "nm": "Star", "ddd": 0, "assets": [],
        "layers": [
            layer("star", end, json!({
                "a": fixed(json!([0, 0])), "p": fixed(center.clone()),
                "s": pulse(json!([100, 100]), json!([115, 115]), end),
                "r": tween(json!([0]), json!([72]), end), "o": fixed(json!(100)),
            }), json!([
                {"ty": "sr", "sy": 1, "p": fixed(json!([0, 0])), "pt": fixed(json!(5)), "r": fixed(json!(0)),
                 "ir": fixed(json!(62)), "or": fixed(json!(140)), "is": fixed(json!(0)), "os": fixed(json!(0))},
                fill([1.0, 0.78, 0.18]),
                {"ty": "st", "c": fixed(json!([1, 0.55, 0.1, 1])), "o": fixed(json!(100)), "w": fixed(json!(10)), "lc": 2, "lj": 2},
            ])),
            layer("ring", end, json!({"a": fixed(json!([0, 0])), "p": fixed(center.clone()), "s": fixed(json!([100, 100]))}), json!([
                {"ty": "el", "p": fixed(json!([0, 0])), "s": fixed(json!([420, 420]))},
                {"ty": "tm", "s": fixed(json!(0)), "e": tween(json!([0]), json!([100]), end), "o": fixed(json!(0)), "m": 1},
                {"ty": "st", "c": fixed(json!([0.23, 0.55, 1, 1])), "o": fixed(json!(100)), "w": fixed(json!(18)), "lc": 2, "lj": 2},
            ])),
            layer("glow", end, json!({"a": fixed(json!([0, 0])), "p": fixed(center), "o": fixed(json!(60))}), json!([
                {"ty": "el", "p": fixed(json!([0, 0])), "s": fixed(json!([360, 360]))},
                {"ty": "gf", "t": 2, "s": fixed(json!([0, 0])), "e": fixed(json!([180, 0])), "o": fixed(json!(100)), "r": 1,
                 "g": {"p": 2, "k": fixed(json!([0, 1, 0.9, 0.5, 1, 1, 0.9, 0.5, 0, 1, 1, 1, 0]))}},
            ])),
        ],
    })
}

/// A four-pointed sparkle that turns and twinkles: a custom emoji.
pub fn sparkle_lottie() -> Value {
    let end = 60;
    json!({
        "v": "5.7.0", "fr": 60, "ip": 0, "op": end, "w": 100, "h": 100, "nm": "Sparkle", "assets": [],
        "layers": [layer("sparkle", end, json!({
            "a": fixed(json!([0, 0])), "p": fixed(json!([50, 50])),
            "s": pulse(json!([80, 80]), json!([100, 100]), end), "r": tween(json!([0]), json!([90]), end),
        }), json!([
            {"ty": "sr", "sy": 1, "p": fixed(json!([0, 0])), "pt": fixed(json!(4)), "r": fixed(json!(0)),
             "ir": fixed(json!(14)), "or": fixed(json!(48))},
            fill([1.0, 0.62, 0.2]),
        ]))],
    })
}

/// Confetti bursting out from the middle and fading: a message effect.
pub fn confetti_lottie() -> Value {
    let end = 90;
    let colors = [[1.0, 0.35, 0.4], [0.25, 0.6, 1.0], [1.0, 0.8, 0.2], [0.35, 0.85, 0.5], [0.75, 0.45, 1.0], [1.0, 0.55, 0.2]];
    let layers: Vec<Value> = colors
        .iter()
        .enumerate()
        .map(|(ix, color)| {
            let angle = ix as f64 * std::f64::consts::TAU / colors.len() as f64;
            let (x, y) = (256. + 210. * angle.cos(), 256. + 210. * angle.sin());
            layer(&format!("piece {ix}"), end, json!({
                "a": fixed(json!([0, 0])),
                "p": tween(json!([256, 256]), json!([x.round(), y.round()]), end),
                "r": tween(json!([0]), json!([180 + 60 * ix]), end),
                "o": tween(json!([100]), json!([0]), end),
            }), json!([
                {"ty": "rc", "p": fixed(json!([0, 0])), "s": fixed(json!([34, 20])), "r": fixed(json!(5))},
                fill(*color),
            ]))
        })
        .collect();
    json!({"v": "5.7.0", "fr": 60, "ip": 0, "op": end, "w": 512, "h": 512, "nm": "Confetti", "assets": [], "layers": layers})
}

/// A beating heart from two circles and a turned square: the big ❤️.
pub fn heart_lottie() -> Value {
    let end = 60;
    json!({
        "v": "5.7.0", "fr": 60, "ip": 0, "op": end, "w": 512, "h": 512, "nm": "Heart", "assets": [],
        "layers": [layer("heart", end, json!({
            "a": fixed(json!([256, 256])), "p": fixed(json!([256, 256])), "s": pulse(json!([90, 90]), json!([105, 105]), end),
        }), json!([{"ty": "gr", "it": [
            {"ty": "el", "p": fixed(json!([186, 206])), "s": fixed(json!([170, 170]))},
            {"ty": "el", "p": fixed(json!([326, 206])), "s": fixed(json!([170, 170]))},
            {"ty": "gr", "it": [
                {"ty": "rc", "p": fixed(json!([0, 0])), "s": fixed(json!([200, 200])), "r": fixed(json!(0))},
                {"ty": "tr", "p": fixed(json!([256, 290])), "a": fixed(json!([0, 0])), "s": fixed(json!([100, 100])), "r": fixed(json!(45)), "o": fixed(json!(100))},
            ]},
            fill([0.93, 0.2, 0.3]),
            {"ty": "tr", "p": fixed(json!([0, 0])), "a": fixed(json!([0, 0])), "s": fixed(json!([100, 100])), "r": fixed(json!(0)), "o": fixed(json!(100))},
        ]}]))],
    })
}

/// The `.tgs` bytes of an animation.
pub fn tgs(animation: &Value) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(animation.to_string().as_bytes()).ok();
    encoder.finish().unwrap_or_default()
}

fn animation_of(file: i64) -> Option<(&'static str, Value)> {
    Some(match file {
        STAR_FILE => ("star.tgs", star_lottie()),
        SPARKLE_FILE => ("sparkle.tgs", sparkle_lottie()),
        CONFETTI_FILE => ("confetti.tgs", confetti_lottie()),
        HEART_FILE => ("heart.tgs", heart_lottie()),
        _ => return None,
    })
}

/// Where a demo animation is unpacked, so it opens like a download.
fn unpacked(file: i64) -> Option<PathBuf> {
    let (name, animation) = animation_of(file)?;
    let bytes = tgs(&animation);
    let dir = std::env::temp_dir().join("hotline-demo");
    let path = dir.join(name);
    if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
        std::fs::create_dir_all(&dir).ok()?;
        std::fs::write(&path, &bytes).ok()?;
    }
    Some(path)
}

fn file(id: i64) -> Value {
    let path = unpacked(id).map(|p| p.to_string_lossy().into_owned());
    let size = path.as_ref().and_then(|p| std::fs::metadata(p).ok()).map(|m| m.len()).unwrap_or(0);
    json!({"@type": "file", "id": id, "size": size, "expected_size": size, "local": {
        "path": path.clone().unwrap_or_default(), "can_be_downloaded": true, "is_downloading_active": false,
        "is_downloading_completed": path.is_some(), "downloaded_size": size,
    }})
}

fn sticker(file_id: i64, side: i64, emoji: &str, full_type: Value) -> Value {
    json!({
        "@type": "sticker", "id": file_id.to_string(), "set_id": "0", "width": side, "height": side, "emoji": emoji,
        "format": {"@type": "stickerFormatTgs"}, "full_type": full_type, "sticker": file(file_id),
    })
}

fn regular() -> Value {
    json!({"@type": "stickerFullTypeRegular"})
}

fn message(id: i64, sender: i64, date: i64, content: Value) -> Value {
    json!({
        "@type": "message", "id": id * STEP, "chat_id": CHAT,
        "sender_id": {"@type": "messageSenderUser", "user_id": sender},
        "is_channel_post": false, "is_outgoing": sender == ME, "date": date, "edit_date": 0,
        "media_album_id": "0", "content": content,
    })
}

/// Messages for Leo's chat, after its others (which end a day ago).
pub fn messages(t: i64) -> Vec<Value> {
    let (m, d) = (60, 86_400);
    let start = t - d - 50 * m;
    let body = "Ship it ✨ tonight";
    let sparkle_at = body[..body.find('✨').unwrap_or(0)].encode_utf16().count();
    let mut with_effect = message(7, 7, start + 10 * m, json!({"@type": "messageText",
        "text": {"@type": "formattedText", "text": "See you at the launch! 🎉", "entities": []}}));
    with_effect["effect_id"] = json!(CONFETTI_EFFECT_ID.to_string());
    vec![
        message(5, 7, start, json!({"@type": "messageSticker", "is_premium": false,
            "sticker": sticker(STAR_FILE, 512, "⭐", regular())})),
        message(6, ME, start + 5 * m, json!({"@type": "messageText", "text": {"@type": "formattedText", "text": body,
            "entities": [{"@type": "textEntity", "offset": sparkle_at, "length": "✨".encode_utf16().count(),
                "type": {"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": SPARKLE_EMOJI_ID.to_string()}}]}})),
        with_effect,
        message(8, 7, start + 15 * m, json!({"@type": "messageAnimatedEmoji", "emoji": "❤️", "animated_emoji": {
            "@type": "animatedEmoji", "sticker": sticker(HEART_FILE, 512, "❤️", regular()),
            "sticker_width": 512, "sticker_height": 512, "fitzpatrick_type": 0}})),
    ]
}

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    match request["@type"].as_str()? {
        "getCustomEmojiStickers" => {
            let ids = request["custom_emoji_ids"].as_array()?;
            let wanted = |id: &Value| id.as_i64().or_else(|| id.as_str()?.parse().ok()) == Some(SPARKLE_EMOJI_ID);
            let stickers: Vec<Value> = ids
                .iter()
                .filter(|id| wanted(id))
                .map(|_| {
                    sticker(SPARKLE_FILE, 100, "✨", json!({"@type": "stickerFullTypeCustomEmoji",
                        "custom_emoji_id": SPARKLE_EMOJI_ID.to_string(), "needs_repainting": false}))
                })
                .collect();
            Some((json!({"@type": "stickers", "stickers": stickers}), vec![]))
        }
        "getMessageEffect" => {
            let id = &request["effect_id"];
            let id = id.as_i64().or_else(|| id.as_str()?.parse().ok());
            if id != Some(CONFETTI_EFFECT_ID) {
                return Some((json!({"@type": "error", "code": 400, "message": "EFFECT_ID_INVALID"}), vec![]));
            }
            let confetti = sticker(CONFETTI_FILE, 512, "🎉", regular());
            Some((
                json!({"@type": "messageEffect", "id": CONFETTI_EFFECT_ID.to_string(), "emoji": "🎉", "is_premium": false,
                    "static_icon": sticker(SPARKLE_FILE, 100, "🎉", regular()),
                    "type": {"@type": "messageEffectTypeEmojiReaction", "select_animation": confetti, "effect_animation": confetti}}),
                vec![],
            ))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        media::{anim, lottie},
        store::{Content, Store},
    };

    fn store() -> Store {
        Store::new(crate::td::Td::start_demo().0)
    }

    #[test]
    fn the_demo_sticker_unpacks_parses_and_draws() {
        let bytes = tgs(&star_lottie());
        assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
        let json = lottie::gunzip(&bytes).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&json).unwrap(), star_lottie());
        let animation = lottie::load(&bytes).unwrap();
        assert_eq!((animation.width, animation.height, animation.frame_rate, animation.frames()), (512., 512., 60., 120.));

        // Drawn through the same path the app uses: 60 fps becomes 30.
        let path = unpacked(STAR_FILE).unwrap();
        let key = anim::Key::new(anim::Source::new(path.to_str().unwrap(), anim::Kind::Lottie), 64., 64., 2.);
        let mut decoder = anim::open(&key).unwrap();
        let info = decoder.info();
        assert_eq!((info.frames, info.width, info.height), (60, 128, 128));
        for index in [0, 30, 59] {
            let frame = decoder.frame(index).unwrap();
            assert_eq!(frame.len(), 128 * 128 * 4);
            // The star covers the middle: opaque and yellow (BGRA).
            let middle = &frame[(64 * 128 + 64) * 4..][..4];
            assert_eq!(middle[3], 255, "frame {index}");
            assert!(middle[2] > 200 && middle[1] > 150 && middle[0] < 120, "frame {index}: {middle:?}");
            // The corner is empty.
            assert_eq!(frame[3], 0);
        }
        // The ring draws itself: more of it at the end than at the start.
        let ring = |frame: &[u8]| (0..128).filter(|x| frame[(11 * 128 + x) * 4 + 3] > 0).count();
        assert!(ring(&decoder.frame(59).unwrap()) > ring(&decoder.frame(2).unwrap()));
    }

    #[test]
    fn every_demo_animation_draws_something_in_the_middle() {
        for file in [SPARKLE_FILE, CONFETTI_FILE, HEART_FILE] {
            let (_, json) = animation_of(file).unwrap();
            let animation = lottie::Animation::parse(&json).unwrap();
            let pixmap = lottie::render(&animation, 0., 64, 64).unwrap();
            assert!(pixmap.pixel(32, 32).unwrap().alpha() > 0, "file {file}");
        }
    }

    #[test]
    fn demo_messages_parse_into_moving_things() {
        let mut store = store();
        let parsed: Vec<_> = messages(1_700_000_000).iter().map(|m| store.parse_message(m)).collect();
        match &parsed[0].content {
            Content::Sticker { animated: Some(animated), emoji, .. } => {
                assert_eq!((animated.kind, animated.file, emoji.as_ref()), (anim::Kind::Lottie, STAR_FILE as i32, "⭐"));
                // Already on disk, like a finished download.
                assert!(store.file_path(animated.file).is_some_and(|p| p.ends_with("star.tgs")));
            }
            other => panic!("{other:?}"),
        }
        match &parsed[1].content {
            Content::Text(text) => {
                assert_eq!(text.custom_emoji.len(), 1);
                let (range, id) = &text.custom_emoji[0];
                assert_eq!((&text.text[range.clone()], *id), ("✨", SPARKLE_EMOJI_ID));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(parsed[2].effect_id, CONFETTI_EFFECT_ID);
        assert_eq!(store.take_wanted_effects(), vec![CONFETTI_EFFECT_ID]);
        assert_eq!(parsed[3].big_emoji.as_ref().map(|a| a.file), Some(HEART_FILE as i32));
        assert!(matches!(&parsed[3].content, Content::Text(t) if t.text.as_ref() == "❤️"));
        assert_eq!(store.take_wanted_custom_emoji(), vec![SPARKLE_EMOJI_ID]);
    }

    #[test]
    fn demo_answers_custom_emoji_and_effects() {
        let demo = crate::demo::Demo::new();
        let mut store = store();
        let (found, _) = demo.handle(&json!({"@type": "getCustomEmojiStickers", "custom_emoji_ids": [SPARKLE_EMOJI_ID.to_string(), "5"]}));
        assert_eq!(found["stickers"].as_array().map(Vec::len), Some(1));
        store.note_custom_emoji(&found);
        let sparkle = store.custom_emoji_animated(SPARKLE_EMOJI_ID).unwrap();
        assert_eq!((sparkle.kind, sparkle.file), (anim::Kind::Lottie, SPARKLE_FILE as i32));

        let (effect, _) = demo.handle(&json!({"@type": "getMessageEffect", "effect_id": CONFETTI_EFFECT_ID.to_string()}));
        store.note_effect(&effect);
        let effect = &store.effects[&CONFETTI_EFFECT_ID];
        assert_eq!(effect.emoji.as_ref(), "🎉");
        assert_eq!(effect.animation.as_ref().map(|a| a.file), Some(CONFETTI_FILE as i32));
        let (unknown, _) = demo.handle(&json!({"@type": "getMessageEffect", "effect_id": "1"}));
        assert_eq!(unknown["@type"], "error");

        // The chat history carries them.
        let (history, _) = demo.handle(&json!({"@type": "getChatHistory", "chat_id": CHAT, "from_message_id": 0}));
        let kinds: Vec<&str> = history["messages"].as_array().unwrap().iter().filter_map(|m| m["content"]["@type"].as_str()).collect();
        assert!(kinds.contains(&"messageSticker") && kinds.contains(&"messageAnimatedEmoji"));
    }
}
