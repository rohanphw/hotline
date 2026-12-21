//! Demo answers for playing media: a chat's music, for the playlist.

use serde_json::{Value, json};

use crate::demo::LENT_HISTORY;

pub fn handle(request: &Value) -> Option<(Value, Vec<Value>)> {
    match request["@type"].as_str()? {
        "searchChatMessages" if request["filter"]["@type"] == "searchMessagesFilterAudio" => {
            let chat_id = request["chat_id"].as_i64().unwrap_or(0);
            let limit = request["limit"].as_u64().unwrap_or(100) as usize;
            // Newest first, as Telegram answers.
            let found: Vec<Value> = LENT_HISTORY.with_borrow(|history| {
                history
                    .iter()
                    .filter(|(id, _)| *id == chat_id)
                    .flat_map(|(_, messages)| messages.iter().rev())
                    .filter(|m| m["content"]["@type"] == "messageAudio")
                    .take(limit)
                    .cloned()
                    .collect()
            });
            Some((json!({"@type": "foundChatMessages", "total_count": found.len(), "messages": found, "next_from_message_id": 0}), vec![]))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::{store::Content, td::Td};

    #[test]
    fn a_chats_music_is_found_for_the_playlist() {
        let (td, _updates) = Td::start_demo();
        let found = futures::executor::block_on(td.request(json!({
            "@type": "searchChatMessages", "chat_id": 1, "query": "", "from_message_id": 0, "offset": 0, "limit": 100,
            "filter": {"@type": "searchMessagesFilterAudio"},
        })))
        .expect("an answer");
        let mut store = crate::store::Store::new(td);
        let titles: Vec<String> = found["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|m| match store.parse_message(m).content {
                Content::Audio { title, performer, cover, .. } => {
                    assert_eq!(performer, "Sine Ensemble");
                    assert!(cover.is_some());
                    title.to_string()
                }
                _ => panic!("not music"),
            })
            .collect();
        assert_eq!(titles, ["Evening Chord", "Morning Tone"]);
        // Other filters are someone else's.
        assert!(super::handle(&json!({"@type": "searchChatMessages", "filter": {"@type": "searchMessagesFilterPinned"}})).is_none());
    }

    #[test]
    fn the_demo_video_streams_from_where_it_is_asked_for() {
        let (td, updates) = Td::start_demo();
        let mut store = crate::store::Store::new(td.clone());
        // Find the demo video and its file.
        let history = futures::executor::block_on(td.request(json!({
            "@type": "getChatHistory", "chat_id": 1, "from_message_id": 0, "offset": 0, "limit": 50,
        })))
        .expect("history");
        let video = history["messages"]
            .as_array()
            .expect("messages")
            .iter()
            .map(|m| store.parse_message(m))
            .find_map(|m| match m.content {
                Content::Video { file, size, streaming: true, gif: false, .. } => Some((file, size)),
                _ => None,
            });
        let (file, size) = video.expect("a streamable demo video");
        assert!(size > 0);
        // Asking for the middle of it: what arrives first starts there.
        td.send(json!({"@type": "downloadFile", "file_id": file, "priority": 32, "offset": size / 2, "limit": 0, "synchronous": false}));
        let mut changes = crate::store::Changes::default();
        // The demo announces its chats meanwhile; only this file's news matters.
        let mut news = std::iter::from_fn(|| updates.try_recv().ok())
            .filter(|u| u["@type"] == "updateFile" && u["file"]["id"] == json!(file));
        let first = news.next().expect("progress");
        assert_eq!(first["file"]["local"]["download_offset"], json!(size / 2));
        store.apply(&first, &mut changes);
        let partial = store.partial(file).expect("a partial download");
        assert!(partial.ranges.contains(size / 2, size / 2 + 100));
        assert!(!partial.ranges.contains(0, 1));
        assert!(!partial.path.is_empty());
        // Then all of it.
        store.apply(&news.next().expect("done"), &mut changes);
        assert!(store.partial(file).is_none());
        assert!(store.file_path_if_ready(file).is_some());
    }
}
