use std::ops::Range;

use serde_json::{Value, json};

use crate::store::{Content, Entity, Message};

/// The selection uses UTF-8 bytes. TDLib expects UTF-16 offsets within the original
/// message for the position, and within the selected text for its entities.
pub(super) fn build(message: &Message, range: Range<usize>, limit: usize) -> Result<Value, &'static str> {
    let rich = match &message.content {
        Content::Text(text) => text,
        Content::Photo { caption, .. }
        | Content::Video { caption, .. }
        | Content::Document { caption, .. }
        | Content::Audio { caption, .. }
        | Content::Voice { caption, .. } => caption,
        _ => return Err("This message has no text to quote"),
    };
    let text = rich.text.get(range.clone()).ok_or("Select the text again")?;
    if text.trim().is_empty() {
        return Err("Select some text to quote");
    }
    if text.chars().count() > limit {
        return Err("Select a shorter quote");
    }

    let mut entities = Vec::new();
    let mut add = |span: &Range<usize>, kind: Value| {
        let start = span.start.max(range.start);
        let end = span.end.min(range.end);
        if start < end {
            entities.push(json!({
                "@type": "textEntity",
                "offset": rich.text[range.start..start].encode_utf16().count(),
                "length": rich.text[start..end].encode_utf16().count(),
                "type": kind,
            }));
        }
    };
    for (span, entity) in &rich.entities {
        let kind = match entity {
            Entity::Bold => json!({"@type": "textEntityTypeBold"}),
            Entity::Italic => json!({"@type": "textEntityTypeItalic"}),
            Entity::Underline => json!({"@type": "textEntityTypeUnderline"}),
            Entity::Strike => json!({"@type": "textEntityTypeStrikethrough"}),
            Entity::Spoiler => json!({"@type": "textEntityTypeSpoiler"}),
            Entity::DateTime(kind) if range.start <= span.start && span.end <= range.end => kind.clone(),
            _ => continue,
        };
        add(span, kind);
    }
    for (span, id) in &rich.custom_emoji {
        if range.start <= span.start && span.end <= range.end {
            add(span, json!({"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": id.to_string()}));
        }
    }
    entities.sort_by_key(|e| e["offset"].as_u64());
    Ok(json!({
        "@type": "inputTextQuote",
        "text": {"@type": "formattedText", "text": text, "entities": entities},
        "rich_texts": [],
        "position": rich.text[..range.start].encode_utf16().count(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(content: Value) -> Message {
        crate::store::Store::new(crate::td::Td::start_demo().0)
            .parse_message(&json!({"id": 1, "chat_id": 1, "content": content}))
    }

    #[test]
    fn clips_formatting_and_rebases_entities_in_utf16() {
        let date = json!({"@type": "textEntityTypeDateTime", "unix_time": 12345});
        let msg = message(json!({"@type": "messageText", "text": {
            "text": "🚀a🎁 b!", "entities": [
                {"offset": 2, "length": 3, "type": {"@type": "textEntityTypeBold"}},
                {"offset": 3, "length": 2, "type": {"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": "42"}},
                {"offset": 5, "length": 3, "type": {"@type": "textEntityTypeSpoiler"}},
                {"offset": 6, "length": 1, "type": date},
                {"offset": 6, "length": 1, "type": {"@type": "textEntityTypeCode"}}
            ]
        }}));
        let quote = build(&msg, 5..11, 3).unwrap();
        assert_eq!(quote["position"], 3);
        assert_eq!(quote["text"]["text"], "🎁 b");
        assert_eq!(
            quote["text"]["entities"],
            json!([
                {"@type": "textEntity", "offset": 0, "length": 2, "type": {"@type": "textEntityTypeBold"}},
                {"@type": "textEntity", "offset": 0, "length": 2, "type": {"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": "42"}},
                {"@type": "textEntity", "offset": 2, "length": 2, "type": {"@type": "textEntityTypeSpoiler"}},
                {"@type": "textEntity", "offset": 3, "length": 1, "type": date}
            ])
        );
    }

    #[test]
    fn quoted_reply_round_trips_the_second_occurrence_in_a_topic() {
        let text = "yes 🚀 yes";
        let original = message(json!({"@type": "messageText", "text": {"text": text}}));
        let quote = build(&original, text.rfind("yes").unwrap()..text.len(), 1024).unwrap();
        let mut request = json!({
            "@type": "sendMessage", "chat_id": 1,
            "reply_to": crate::ui::reply_target(original.id, Some(&quote)),
            "input_message_content": {"@type": "inputMessageText", "text": {"text": "agreed"}},
        });
        crate::ui::convo_logic::decorate_thread_send(&mut request, 7, 7);
        let (sent, _) = crate::demo::Demo::new().handle(&request);
        assert_eq!(sent["reply_to"]["quote"]["position"], 7);
        assert_eq!(sent["topic_id"], request["topic_id"]);
        let mut store = crate::store::Store::new(crate::td::Td::start_demo().0);
        let reply = store.parse_message(&sent).reply.unwrap();
        assert_eq!(reply.message_id, original.id);
        assert_eq!(reply.quote.as_ref(), "yes");
        assert!(crate::ui::reply_target(original.id, None).get("quote").is_none());
    }

    #[test]
    fn preserves_caption_spacing_and_rejects_invalid_or_long_selections() {
        let msg = message(json!({"@type": "messagePhoto", "caption": {"text": " é "}}));
        assert_eq!(build(&msg, 0..4, 3).unwrap()["text"]["text"], " é ");
        for range in [0..0, 0..1, 2..3, 0..5] {
            assert!(build(&msg, range, 3).is_err());
        }
        assert!(build(&msg, 0..4, 2).is_err());
    }
}
