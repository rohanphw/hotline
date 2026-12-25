//! View-once media in private chats.
//!
//! Sending: one photo or video in the attachment preview, or a voice or
//! video message while it is being recorded, can be marked to open once.
//! The choice is opt-in and belongs to that one selection or recording. It
//! survives sending the same selection again after a failure, and it is
//! never dropped quietly: when the selection stops qualifying (a second
//! file, "Send as files"), sending is refused until it is turned off.
//!
//! Receiving: outside secret chats, Hotline never opens, plays, downloads,
//! forwards or saves self-destructing media. Such a message shows as a
//! placeholder until Telegram reports it expired.

use gpui::{AnyElement, Context, FontWeight, prelude::*};
use serde_json::{Value, json};

use super::{Hotline, attachments::Preview, widgets::*};
use crate::{
    store::{Chat, ChatKind, Content, Store},
    theme::{self, px},
};

/// The field TDLib reads on `inputMessagePhoto`, `inputMessageVideo`,
/// `inputMessageVoiceNote` and `inputMessageVideoNote`.
const FIELD: &str = "self_destruct_type";
const IMMEDIATELY: &str = "messageSelfDestructTypeImmediately";

/// Input contents that can be sent to open once.
const KINDS: [&str; 4] = ["inputMessagePhoto", "inputMessageVideo", "inputMessageVoiceNote", "inputMessageVideoNote"];

const ONLY_ONE: &str = "View once works for a single photo or video. Remove the other files, or turn view once off.";
const NOT_HERE: &str = "View once is only available in private chats. Turn it off to send.";

/// Placeholder labels, which are also how a placeholder is recognised.
const ONCE: [&str; 4] = ["View-once photo", "View-once video", "View-once video message", "View-once voice message"];
const TIMED: [&str; 4] =
    ["Self-destructing photo", "Self-destructing video", "Self-destructing video message", "Self-destructing voice message"];

#[derive(Default)]
pub struct State {
    /// The attachment selection (by its id) that goes out as view-once.
    attachment: Option<u64>,
}

/// View-once can be sent here: a private chat with a person, not ourselves
/// or a bot. Secret chats have their own timer.
pub fn eligible(store: &Store, chat: &Chat) -> bool {
    match chat.kind {
        ChatKind::Private { user_id } => {
            user_id != store.me && store.users.get(&user_id).is_some_and(|user| !user.is_bot)
        }
        _ => false,
    }
}

/// Mark one input content to open once. False, and unchanged, for content
/// that cannot be: the caller must not send it as if it were protected.
pub fn mark(content: &mut Value) -> bool {
    let kind = content["@type"].as_str().unwrap_or("");
    if !KINDS.contains(&kind) {
        return false;
    }
    content[FIELD] = json!({"@type": IMMEDIATELY});
    true
}

/// Mark the requests of an attachment selection. Exactly one `sendMessage`
/// with one photo or video qualifies; anything else is refused whole.
fn mark_requests<R>(batches: &mut [(R, Value)]) -> Result<(), &'static str> {
    let [(_, request)] = batches else { return Err(ONLY_ONE) };
    let kind = request["input_message_content"]["@type"].as_str();
    let media = matches!(kind, Some("inputMessagePhoto" | "inputMessageVideo"));
    if request["@type"] != "sendMessage" || !media || !mark(&mut request["input_message_content"]) {
        return Err(ONLY_ONE);
    }
    Ok(())
}

/// Self-destructing media outside secret chats, shown as a placeholder.
/// `message` is the whole message, or Null when only new content is known.
pub fn incoming(message: &Value, content: &Value, secret_chat: bool) -> Option<Content> {
    if secret_chat {
        return None;
    }
    let destruct = &message[FIELD]["@type"];
    if !destruct.is_string() && content["is_secret"].as_bool() != Some(true) {
        return None;
    }
    let ix = match content["@type"].as_str()? {
        "messagePhoto" => 0,
        "messageVideo" => 1,
        "messageVideoNote" => 2,
        "messageVoiceNote" => 3,
        _ => return None,
    };
    let label = if destruct == IMMEDIATELY { ONCE[ix] } else { TIMED[ix] };
    Some(Content::Unsupported(label.into()))
}

/// This content is a placeholder from `incoming`.
pub fn is_placeholder(content: &Content) -> bool {
    let Content::Unsupported(label) = content else { return false };
    let label: &str = label;
    ONCE.contains(&label) || TIMED.contains(&label)
}

/// New content for a message showing a placeholder: only Telegram saying
/// it expired (a service line) replaces it. Nothing turns it back into
/// something that opens.
pub fn keeps_placeholder(old: &Content, new: &Content) -> bool {
    is_placeholder(old) && !matches!(new, Content::Service(_))
}

/// What the bubble of an unsupported message says.
pub fn unsupported_text(label: &str) -> String {
    if ONCE.contains(&label) || TIMED.contains(&label) {
        format!("{label}. For privacy, Hotline doesn't open it on this Mac. Use Telegram on your phone.")
    } else {
        format!("{label}. Open the official app to view it.")
    }
}

impl Hotline {
    fn view_once_chat(&self, chat_id: i64) -> bool {
        self.store.chats.get(&chat_id).is_some_and(|chat| eligible(&self.store, chat))
    }

    /// Mark a confirmed selection's requests if the user chose view-once.
    /// An error means nothing may be sent.
    pub(super) fn mark_view_once_attachments<R>(
        &self,
        preview: &Preview,
        batches: &mut [(R, Value)],
    ) -> Result<(), &'static str> {
        if self.view_once.attachment != Some(preview.id()) {
            return Ok(());
        }
        if !self.view_once_chat(preview.chat_id()) {
            return Err(NOT_HERE);
        }
        mark_requests(batches)
    }

    /// The view-once switch in the attachment preview: offered for a single
    /// photo or video to a person. Once on it stays, so it can be turned off.
    pub(super) fn render_view_once_option(&self, preview: &Preview, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = preview.id();
        let on = self.view_once.attachment == Some(id);
        if !on && !(preview.single_media() && self.view_once_chat(preview.chat_id())) {
            return None;
        }
        let row = super::attachments::option_row("view-once-files", "View once: they can open it one time", on)
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.attachments.as_ref().is_some_and(|p| p.id() == id && !p.sending) {
                    this.view_once.attachment = if this.view_once.attachment == Some(id) { None } else { Some(id) };
                    cx.notify();
                }
            }));
        Some(row.into_any_element())
    }
}

/// The switch in the recording bar. `on` is the recording's own choice.
pub(super) fn recording_switch(on: bool, enabled: bool) -> gpui::Stateful<gpui::Div> {
    let color = if on { theme::accent() } else { theme::text_dim() };
    gpui::div()
        .id("record-once")
        .map(tab_button)
        .h(px(40.))
        .px(px(12.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .gap(px(6.))
        .border_1()
        .border_color(if on { theme::accent_alpha(0.6) } else { theme::accent_alpha(0.) })
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .child(icon(ic::TIMER, 16., color))
        .child(if on { "Once: on" } else { "Once" })
        .map(|button| {
            if enabled {
                button.cursor_pointer().hover(|s| s.bg(theme::overlay(0.07)))
            } else {
                button.opacity(0.5)
            }
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Changes;

    fn store() -> Store {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        store.me = 1;
        let mut apply = |update: Value| store.apply(&update, &mut Changes::default());
        for (id, bot) in [(5, false), (6, true)] {
            let kind = if bot { "userTypeBot" } else { "userTypeRegular" };
            apply(json!({"@type": "updateUser", "user": {"id": id, "first_name": "P", "type": {"@type": kind}}}));
        }
        for (id, kind) in [
            (5, json!({"@type": "chatTypePrivate", "user_id": 5})),
            (6, json!({"@type": "chatTypePrivate", "user_id": 6})),
            (1, json!({"@type": "chatTypePrivate", "user_id": 1})),
            (9, json!({"@type": "chatTypeSecret", "user_id": 5, "secret_chat_id": 3})),
            (-100, json!({"@type": "chatTypeSupergroup", "supergroup_id": 100, "is_channel": false})),
        ] {
            apply(json!({"@type": "updateNewChat", "chat": {"id": id, "title": "C", "type": kind}}));
        }
        store
    }

    fn photo_request() -> Value {
        json!({"@type": "sendMessage", "chat_id": 5, "input_message_content": {"@type": "inputMessagePhoto"}})
    }

    #[test]
    fn only_private_chats_with_people_qualify() {
        let store = store();
        let ok = |id: i64| eligible(&store, &store.chats[&id]);
        assert!(ok(5));
        assert!(!ok(6), "bots");
        assert!(!ok(1), "saved messages");
        assert!(!ok(9), "secret chats keep their own timer");
        assert!(!ok(-100), "groups");
    }

    #[test]
    fn a_single_photo_or_video_is_marked_to_open_once() {
        for kind in ["inputMessagePhoto", "inputMessageVideo"] {
            let mut request = photo_request();
            request["input_message_content"]["@type"] = json!(kind);
            let mut batches = [(0..1, request)];
            assert_eq!(mark_requests(&mut batches), Ok(()));
            assert_eq!(
                batches[0].1["input_message_content"]["self_destruct_type"],
                json!({"@type": "messageSelfDestructTypeImmediately"})
            );
        }
    }

    #[test]
    fn anything_else_is_refused_rather_than_sent_unprotected() {
        let mut two = [(0..1, photo_request()), (1..2, photo_request())];
        assert_eq!(mark_requests(&mut two), Err(ONLY_ONE));
        assert!(two.iter().all(|(_, r)| r["input_message_content"]["self_destruct_type"].is_null()));
        let mut album = [(0..2, json!({"@type": "sendMessageAlbum", "input_message_contents": []}))];
        assert_eq!(mark_requests(&mut album), Err(ONLY_ONE));
        let mut document = photo_request();
        document["input_message_content"]["@type"] = json!("inputMessageDocument");
        let mut document = [(0..1, document)];
        assert_eq!(mark_requests(&mut document), Err(ONLY_ONE));
        assert!(document[0].1["input_message_content"]["self_destruct_type"].is_null());
        let mut none: [(std::ops::Range<usize>, Value); 0] = [];
        assert_eq!(mark_requests(&mut none), Err(ONLY_ONE));
        let mut animation = json!({"@type": "inputMessageAnimation"});
        assert!(!mark(&mut animation) && animation["self_destruct_type"].is_null());
    }

    #[test]
    fn self_destructing_media_becomes_a_placeholder_outside_secret_chats() {
        let once = json!({"self_destruct_type": {"@type": "messageSelfDestructTypeImmediately"}});
        let timed = json!({"self_destruct_type": {"@type": "messageSelfDestructTypeTimer", "self_destruct_time": 10}});
        let label = |message: &Value, content: Value, secret| match incoming(message, &content, secret) {
            Some(Content::Unsupported(label)) => Some(label.to_string()),
            Some(_) => panic!("placeholders are unsupported content"),
            None => None,
        };
        assert_eq!(label(&once, json!({"@type": "messagePhoto"}), false).as_deref(), Some("View-once photo"));
        assert_eq!(label(&once, json!({"@type": "messageVoiceNote"}), false).as_deref(), Some("View-once voice message"));
        assert_eq!(label(&timed, json!({"@type": "messageVideo"}), false).as_deref(), Some("Self-destructing video"));
        // An edit carries only the content, which says it is secret.
        let secret_note = json!({"@type": "messageVideoNote", "is_secret": true});
        assert_eq!(label(&Value::Null, secret_note.clone(), false).as_deref(), Some("Self-destructing video message"));
        // Secret chats and ordinary media are left alone.
        assert_eq!(label(&once, json!({"@type": "messagePhoto"}), true), None);
        assert_eq!(label(&Value::Null, secret_note, true), None);
        assert_eq!(label(&json!({}), json!({"@type": "messagePhoto", "is_secret": false}), false), None);
        assert_eq!(label(&timed, json!({"@type": "messageText"}), false), None);
    }

    #[test]
    fn placeholders_explain_and_only_expiry_replaces_them() {
        let placeholder = Content::Unsupported("View-once photo".into());
        assert!(is_placeholder(&placeholder));
        assert!(!is_placeholder(&Content::Unsupported("Story".into())));
        assert!(keeps_placeholder(&placeholder, &Content::Unsupported("Unsupported message".into())));
        assert!(!keeps_placeholder(&placeholder, &Content::Service("Photo expired".into())));
        assert!(!keeps_placeholder(&Content::Unsupported("Story".into()), &Content::Unsupported("x".into())));
        assert!(unsupported_text("View-once photo").contains("doesn't open it on this Mac"));
        assert_eq!(unsupported_text("Story"), "Story. Open the official app to view it.");
    }

    #[test]
    fn incoming_view_once_never_reaches_a_viewer_or_export() {
        let mut store = store();
        let raw = json!({"id": 10, "chat_id": 5, "content": {"@type": "messagePhoto", "is_secret": true, "photo": {"sizes": [
            {"width": 80, "height": 60, "photo": {"id": 11}}]}},
            "can_be_saved": true, "self_destruct_type": {"@type": "messageSelfDestructTypeImmediately"}});
        let message = store.parse_message(&raw);
        assert!(is_placeholder(&message.content));
        assert!(!message.can_be_saved, "no forwarding or saving");
        assert!(message.thumb.is_none());
        // The same message in a secret chat keeps its usual handling.
        let mut secret = raw.clone();
        secret["chat_id"] = json!(9);
        assert!(matches!(store.parse_message(&secret).content, Content::Photo { .. }));
    }

    #[test]
    fn a_voice_placeholder_survives_content_updates_until_it_expires() {
        let mut store = store();
        let raw = json!({"id": 10, "chat_id": 5, "date": 1, "content": {"@type": "messageVoiceNote",
            "voice_note": {"duration": 3, "voice": {"id": 21}}},
            "self_destruct_type": {"@type": "messageSelfDestructTypeImmediately"}});
        store.apply(&json!({"@type": "updateChatLastMessage", "chat_id": 5, "last_message": raw, "positions": []}), &mut Changes::default());
        let last = |store: &Store| store.chats[&5].last.as_ref().map(|m| m.content.clone());
        assert!(last(&store).is_some_and(|c| is_placeholder(&c)));
        // A voice note's content cannot say it is secret: it stays hidden anyway.
        store.apply(&json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10,
            "new_content": raw["content"]}), &mut Changes::default());
        assert!(last(&store).is_some_and(|c| is_placeholder(&c)));
        store.apply(&json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10,
            "new_content": {"@type": "messageExpiredVoiceNote"}}), &mut Changes::default());
        assert!(matches!(last(&store), Some(Content::Service(text)) if text.as_ref() == "Voice message expired"));
    }
}
