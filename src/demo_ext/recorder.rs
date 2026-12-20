//! Demo answers for recorded voice and video messages: what was recorded
//! shows up in the chat as a sent message that points at the local file.

use serde_json::{Value, json};

/// File ids for demo recordings start here, clear of the canned demo files.
const FIRST_FILE_ID: i64 = 700_000;

/// A file that is already on disk, the way Telegram describes one.
fn local(path: &str, id: i64) -> Value {
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    json!({
        "@type": "file", "id": id, "size": size, "expected_size": size,
        "local": {"path": path, "can_be_downloaded": true, "can_be_deleted": false,
                  "is_downloading_active": false, "is_downloading_completed": true,
                  "download_offset": 0, "downloaded_prefix_size": size, "downloaded_size": size},
        "remote": {"id": format!("demo-{id}"), "is_uploading_active": false, "is_uploading_completed": true,
                   "uploaded_size": size},
    })
}

/// The message a recording becomes once "sent". `sequence` is the number
/// of the message, which keeps the file ids apart.
pub fn recorded(content: &Value, sequence: i64) -> Value {
    let id = FIRST_FILE_ID + sequence * 2;
    let empty = json!({"@type": "formattedText", "text": "", "entities": []});
    if content["@type"] == "inputMessageVideoNote" {
        let note = &content["video_note"];
        let length = note["length"].as_i64().unwrap_or(384);
        let mut video = json!({
            "@type": "videoNote", "duration": note["duration"], "waveform": "", "length": length,
            "video": local(note["video_note"]["path"].as_str().unwrap_or(""), id),
        });
        if let Some(path) = note["thumbnail"]["thumbnail"]["path"].as_str() {
            video["thumbnail"] = json!({
                "@type": "thumbnail", "format": {"@type": "thumbnailFormatJpeg"},
                "width": length, "height": length, "file": local(path, id + 1),
            });
        }
        json!({"@type": "messageVideoNote", "video_note": video, "is_viewed": true, "is_secret": false})
    } else {
        let note = &content["voice_note"];
        json!({
            "@type": "messageVoiceNote",
            "voice_note": {
                "@type": "voiceNote", "duration": note["duration"], "waveform": note["waveform"],
                "mime_type": "audio/ogg", "voice": local(note["voice_note"]["path"].as_str().unwrap_or(""), id),
            },
            "caption": if content["caption"].is_object() { content["caption"].clone() } else { empty },
            "is_listened": true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_voice_message_keeps_its_length_waveform_and_file() {
        let sent = recorded(
            &json!({"@type": "inputMessageVoiceNote", "voice_note": {"@type": "inputVoiceNote",
                "voice_note": {"@type": "inputFileLocal", "path": "/nowhere/a.ogg"}, "duration": 9, "waveform": "/wM="}}),
            3,
        );
        assert_eq!(sent["@type"], "messageVoiceNote");
        let note = &sent["voice_note"];
        assert_eq!((&note["duration"], &note["waveform"]), (&json!(9), &json!("/wM=")));
        assert_eq!(note["voice"]["id"], FIRST_FILE_ID + 6);
        assert_eq!(note["voice"]["local"]["path"], "/nowhere/a.ogg");
        assert_eq!(note["voice"]["local"]["is_downloading_completed"], true);
        assert_eq!(sent["caption"]["text"], "");
    }

    #[test]
    fn a_video_message_keeps_its_thumbnail() {
        let input = json!({"@type": "inputMessageVideoNote", "video_note": {"@type": "inputVideoNote",
            "video_note": {"@type": "inputFileLocal", "path": "/nowhere/a.mp4"},
            "thumbnail": {"@type": "inputThumbnail", "thumbnail": {"@type": "inputFileLocal", "path": "/nowhere/a.jpg"},
                          "width": 384, "height": 384},
            "duration": 12, "length": 384}});
        let sent = recorded(&input, 4);
        assert_eq!(sent["@type"], "messageVideoNote");
        let note = &sent["video_note"];
        assert_eq!((&note["duration"], &note["length"]), (&json!(12), &json!(384)));
        assert_eq!(note["video"]["local"]["path"], "/nowhere/a.mp4");
        assert_eq!(note["thumbnail"]["file"]["local"]["path"], "/nowhere/a.jpg");
        // Two files, two ids.
        assert_ne!(note["video"]["id"], note["thumbnail"]["file"]["id"]);
        // Without a thumbnail there is simply none.
        let mut bare = input.clone();
        bare["video_note"].as_object_mut().unwrap().remove("thumbnail");
        assert!(recorded(&bare, 5)["video_note"]["thumbnail"].is_null());
    }
}
