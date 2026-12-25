//! Moderation for groups and channels: the admin log ("Recent actions"),
//! banning, restricting and lifting either for a message's sender, copying
//! links to logged posts, and reporting a whole group or channel.
//!
//! Every change waits for a confirming click. Answers are dropped once the
//! dialog moved on (`seq`), the chat it belongs to is no longer on screen, or
//! the rights it needs are gone. Nothing here sends a chat message.

use gpui::{
    AnyElement, ClipboardItem, Context, Div, ElementId, Entity, FocusHandle, Focusable, FontWeight, SharedString, Stateful,
    Subscription, Window, deferred, div, prelude::*,
};
use serde_json::{Value, json};

use super::{
    Hotline,
    message_tools::{ReportOption, ReportStep, link_request, link_url, may_write_link, report_step},
};
use crate::{
    input::{InputEvent, TextInput},
    store::{ChatKind, Membership, Message, Sender, Sending},
    td::{self, TdError},
    theme::{self, px},
    ui::widgets::{ic, icon},
    util,
};

// ---------------------------------------------------------------------------
// Pure logic
// ---------------------------------------------------------------------------

/// How long a ban or restriction lasts: label and seconds (0 = until lifted).
pub(super) const DURATIONS: [(&str, i64); 5] =
    [("Forever", 0), ("1 hour", 3600), ("1 day", 86_400), ("1 week", 7 * 86_400), ("30 days", 30 * 86_400)];

/// What a restriction can take away, in Telegram's order.
pub(super) const PERMISSIONS: [(&str, &str); 14] = [
    ("can_send_basic_messages", "Send messages"),
    ("can_send_photos", "Photos"),
    ("can_send_videos", "Videos"),
    ("can_send_documents", "Files"),
    ("can_send_audios", "Music"),
    ("can_send_voice_notes", "Voice messages"),
    ("can_send_video_notes", "Video messages"),
    ("can_send_other_messages", "Stickers and GIFs"),
    ("can_send_polls", "Polls"),
    ("can_add_link_previews", "Link previews"),
    ("can_react_to_messages", "Reactions"),
    ("can_invite_users", "Add members"),
    ("can_pin_messages", "Pin messages"),
    ("can_change_info", "Change chat info"),
];

const LOG_PAGE: usize = 50;
const REPORT_HOPS: u8 = 4;
const REPORT_TEXT_MAX: usize = 1024;
/// An armed ban, restriction or unban disarms by itself after this long.
const ARM_SECONDS: u64 = 5;

// -- guards -----------------------------------------------------------------

/// Moderation is for the account in front, unlocked and signed in.
pub(super) fn usable(active: bool, locked: bool, ready: bool) -> bool {
    active && !locked && ready
}

/// A dialog opened from the info panel still has that chat's panel behind it.
pub(super) fn panel_fresh(info_open: Option<i64>, chat_id: i64) -> bool {
    info_open == Some(chat_id)
}

/// A dialog opened from a message still has that chat window on screen.
pub(super) fn window_fresh(window: Option<(i64, u64)>, chat_id: i64, epoch: u64) -> bool {
    window == Some((chat_id, epoch))
}

/// Whether a later step of a confirmed change (deleting everything the
/// person sent, after banning them) may still go out.
pub(super) fn may_continue(usable: bool, fresh: bool, rights: Rights, delete_all: bool) -> bool {
    usable && fresh && rights.restrict && (!delete_all || rights.delete)
}

/// Exactly what a confirming click agrees to. Any difference, including the
/// chat window or the person's status having changed, needs a fresh click.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Intent {
    pub arm: Arm,
    pub chat_id: i64,
    pub epoch: u64,
    pub sender: Sender,
    pub duration: usize,
    pub delete_all: bool,
    pub permissions: Value,
    pub status: MemberStatus,
}

pub(super) fn confirm_ready(armed: Option<&Intent>, current: &Intent) -> bool {
    armed == Some(current)
}

/// TDLib encodes int64 as strings and int53 as numbers; accept both.
fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

pub(super) fn until(preset: usize, now: i64) -> i64 {
    match DURATIONS.get(preset) {
        Some((_, seconds)) if *seconds > 0 => now + seconds,
        _ => 0,
    }
}

pub(super) fn friendly(error: &TdError) -> String {
    match error.message.as_str() {
        "CHAT_ADMIN_REQUIRED" | "RIGHT_FORBIDDEN" => "You don't have the admin rights needed for that.".into(),
        "USER_ADMIN_INVALID" => "Admins can't be banned or restricted. Remove their admin rights first.".into(),
        "USER_NOT_PARTICIPANT" | "PARTICIPANT_ID_INVALID" => "That person isn't in this chat.".into(),
        "CHANNEL_PRIVATE" => "You no longer have access to this chat.".into(),
        other => td::humanize_error(other),
    }
}

pub(super) fn sender_json(sender: Sender) -> Value {
    match sender {
        Sender::User(user_id) => json!({"@type": "messageSenderUser", "user_id": user_id}),
        Sender::Chat(chat_id) => json!({"@type": "messageSenderChat", "chat_id": chat_id}),
    }
}

fn sender_of(v: &Value) -> Option<Sender> {
    match v["@type"].as_str()? {
        "messageSenderUser" => Some(Sender::User(int(&v["user_id"]))),
        "messageSenderChat" => Some(Sender::Chat(int(&v["chat_id"]))),
        _ => None,
    }
}

/// What the signed-in user may do to other members.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Rights {
    pub restrict: bool,
    pub delete: bool,
}

pub(super) fn rights(me: &Membership) -> Rights {
    match me {
        Membership::Creator { .. } => Rights { restrict: true, delete: true },
        Membership::Admin { can_restrict, can_delete, .. } => Rights { restrict: *can_restrict, delete: *can_delete },
        _ => Rights::default(),
    }
}

/// Every admin of a supergroup or channel may read its log.
pub(super) fn may_view_log(supergroup: bool, active: bool, me: &Membership) -> bool {
    supergroup && active && matches!(me, Membership::Creator { .. } | Membership::Admin { .. })
}

/// The owner has nothing to report to Telegram about their own chat.
pub(super) fn may_report_chat(group_or_channel: bool, me: &Membership) -> bool {
    group_or_channel && !matches!(me, Membership::Creator { .. })
}

/// Whether "Ban or Restrict…" belongs in a message's menu. Only people are
/// moderated, never oneself, and only in an active supergroup.
pub(super) fn may_moderate(supergroup: bool, active: bool, rights: Rights, sender: Sender, me: i64, service: bool, sent: bool) -> bool {
    supergroup && active && rights.restrict && !service && sent && matches!(sender, Sender::User(id) if id != me && id != 0)
}

/// The sender's place in the chat, as Telegram reports it.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MemberStatus {
    Creator,
    Admin,
    Member,
    Restricted { is_member: bool, until: i64, permissions: Value },
    Left,
    Banned { until: i64 },
}

pub(super) fn parse_status(status: &Value) -> MemberStatus {
    match status["@type"].as_str().unwrap_or("") {
        "chatMemberStatusCreator" => MemberStatus::Creator,
        "chatMemberStatusAdministrator" => MemberStatus::Admin,
        "chatMemberStatusMember" => MemberStatus::Member,
        "chatMemberStatusRestricted" => MemberStatus::Restricted {
            is_member: status["is_member"].as_bool().unwrap_or(false),
            until: int(&status["restricted_until_date"]),
            permissions: status["permissions"].clone(),
        },
        "chatMemberStatusBanned" => MemberStatus::Banned { until: int(&status["banned_until_date"]) },
        _ => MemberStatus::Left,
    }
}

/// What may be done to a member with this status.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Offers {
    pub restrict: bool,
    pub ban: bool,
    pub lift: bool,
    pub unban: bool,
}

pub(super) fn offers(status: &MemberStatus, user: bool) -> Offers {
    match status {
        // Admins have to lose their rights first; the owner can't be touched.
        MemberStatus::Creator | MemberStatus::Admin => Offers::default(),
        MemberStatus::Member => Offers { restrict: user, ban: true, ..Offers::default() },
        MemberStatus::Restricted { is_member, .. } => Offers { restrict: user && *is_member, ban: true, lift: true, unban: false },
        MemberStatus::Left => Offers { ban: true, ..Offers::default() },
        MemberStatus::Banned { .. } => Offers { unban: true, ..Offers::default() },
    }
}

pub(super) fn status_line(status: &MemberStatus, now: i64) -> String {
    let lasting = |until: i64| if until > now { format!(" until {}", util::full_timestamp(until)) } else { String::new() };
    match status {
        MemberStatus::Creator => "Owner of this chat".into(),
        MemberStatus::Admin => "Admin. Remove their admin rights before restricting them.".into(),
        MemberStatus::Member => "Member".into(),
        MemberStatus::Restricted { is_member: true, until, .. } => format!("Restricted{}", lasting(*until)),
        MemberStatus::Restricted { is_member: false, until, .. } => format!("Restricted, not in the chat{}", lasting(*until)),
        MemberStatus::Left => "Not in the chat".into(),
        MemberStatus::Banned { until } => format!("Banned{}", lasting(*until)),
    }
}

pub(super) fn member_request(chat_id: i64, sender: Sender) -> Value {
    json!({"@type": "getChatMember", "chat_id": chat_id, "member_id": sender_json(sender)})
}

fn set_status(chat_id: i64, sender: Sender, status: Value) -> Value {
    json!({"@type": "setChatMemberStatus", "chat_id": chat_id, "member_id": sender_json(sender), "status": status})
}

pub(super) fn ban_request(chat_id: i64, sender: Sender, until: i64) -> Value {
    set_status(chat_id, sender, json!({"@type": "chatMemberStatusBanned", "banned_until_date": until}))
}

pub(super) fn restrict_request(chat_id: i64, sender: Sender, until: i64, permissions: &Value) -> Value {
    set_status(
        chat_id,
        sender,
        json!({
            "@type": "chatMemberStatusRestricted", "is_member": true,
            "restricted_until_date": until, "permissions": permissions,
        }),
    )
}

/// Undo a ban or a restriction. A banned person is let back to "left": they
/// may rejoin but are not put back. A restricted member becomes a member.
pub(super) fn lift_request(chat_id: i64, sender: Sender, status: &MemberStatus) -> Option<Value> {
    let next = match status {
        MemberStatus::Banned { .. } | MemberStatus::Restricted { is_member: false, .. } => json!({"@type": "chatMemberStatusLeft"}),
        MemberStatus::Restricted { is_member: true, .. } => json!({"@type": "chatMemberStatusMember", "member_until_date": 0}),
        _ => return None,
    };
    Some(set_status(chat_id, sender, next))
}

pub(super) fn delete_all_request(chat_id: i64, sender: Sender) -> Value {
    json!({"@type": "deleteChatMessagesBySender", "chat_id": chat_id, "sender_id": sender_json(sender)})
}

pub(super) fn permission(permissions: &Value, key: &str) -> bool {
    permissions[key].as_bool().unwrap_or(false)
}

/// `permissions` with one right changed; unknown fields survive.
pub(super) fn with_permission(permissions: &Value, key: &str, allowed: bool) -> Value {
    let mut out = if permissions.is_object() { permissions.clone() } else { json!({}) };
    out["@type"] = json!("chatPermissions");
    out[key] = json!(allowed);
    out
}

/// Where a restriction starts: what the person has now, or the chat's defaults.
pub(super) fn starting_permissions(status: &MemberStatus, defaults: &Value) -> Value {
    match status {
        MemberStatus::Restricted { permissions, .. } if permissions.is_object() => permissions.clone(),
        _ => with_permission(defaults, "can_send_basic_messages", permission(defaults, "can_send_basic_messages")),
    }
}

// -- admin log --------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LogFilter {
    All,
    Members,
    Admins,
    Restrictions,
    Messages,
    Settings,
}

impl LogFilter {
    pub(super) const ALL: [LogFilter; 6] =
        [LogFilter::All, LogFilter::Members, LogFilter::Admins, LogFilter::Restrictions, LogFilter::Messages, LogFilter::Settings];

    pub(super) fn label(self) -> &'static str {
        match self {
            LogFilter::All => "All",
            LogFilter::Members => "Members",
            LogFilter::Admins => "Admins",
            LogFilter::Restrictions => "Bans",
            LogFilter::Messages => "Messages",
            LogFilter::Settings => "Settings",
        }
    }

    /// `chatEventLogFilters`, or null for everything.
    pub(super) fn to_json(self) -> Value {
        let only = |keys: &[&str]| {
            let mut filters = json!({
                "@type": "chatEventLogFilters",
                "message_edits": false, "message_deletions": false, "message_pins": false,
                "member_joins": false, "member_leaves": false, "member_invites": false,
                "member_promotions": false, "member_restrictions": false, "member_tag_changes": false,
                "info_changes": false, "setting_changes": false, "invite_link_changes": false,
                "video_chat_changes": false, "forum_changes": false, "subscription_extensions": false,
            });
            for key in keys {
                filters[*key] = json!(true);
            }
            filters
        };
        match self {
            LogFilter::All => Value::Null,
            LogFilter::Members => only(&["member_joins", "member_leaves", "member_invites", "subscription_extensions"]),
            LogFilter::Admins => only(&["member_promotions", "member_tag_changes"]),
            LogFilter::Restrictions => only(&["member_restrictions"]),
            LogFilter::Messages => only(&["message_edits", "message_deletions", "message_pins"]),
            LogFilter::Settings => {
                only(&["info_changes", "setting_changes", "invite_link_changes", "video_chat_changes", "forum_changes"])
            }
        }
    }
}

pub(super) fn log_request(chat_id: i64, filter: LogFilter, from_event_id: i64) -> Value {
    json!({
        "@type": "getChatEventLog", "chat_id": chat_id, "query": "",
        "from_event_id": from_event_id.to_string(), "limit": LOG_PAGE,
        "filters": filter.to_json(), "user_ids": [],
    })
}

/// One line of the admin log.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct LogEntry {
    pub id: i64,
    pub date: i64,
    pub actor: String,
    pub text: String,
    pub detail: Option<String>,
    /// A message that still exists and can be linked to; 0 otherwise.
    pub message_id: i64,
}

/// What a logged message said, kept short.
fn snippet(message: &Value) -> String {
    let content = &message["content"];
    let text = content["text"]["text"].as_str().or_else(|| content["caption"]["text"].as_str()).unwrap_or("").trim();
    if !text.is_empty() {
        let short: String = text.chars().take(140).collect();
        return if short.len() < text.len() { format!("{short}…") } else { short };
    }
    match content["@type"].as_str().unwrap_or("") {
        "messagePhoto" => "Photo",
        "messageVideo" => "Video",
        "messageAnimation" => "GIF",
        "messageDocument" => "File",
        "messageAudio" => "Music",
        "messageVoiceNote" => "Voice message",
        "messageVideoNote" => "Video message",
        "messageSticker" => "Sticker",
        "messagePoll" => "Poll",
        "messageLocation" | "messageLiveLocation" | "messageVenue" => crate::location::label(content),
        "messageContact" => "Contact",
        _ => "Message",
    }
    .into()
}

fn status_kind(status: &Value) -> &str {
    status["@type"].as_str().unwrap_or("")
}

/// The sentence for one `ChatEventAction` (after the actor's name), an
/// optional detail line, and the message it is about when it still exists.
pub(super) fn describe(action: &Value, name: &dyn Fn(Sender) -> String) -> (String, Option<String>, i64) {
    let user = |key: &str| name(Sender::User(int(&action[key])));
    let text = |key: &str| action[key].as_str().unwrap_or("").to_string();
    let on = |key: &str| action[key].as_bool().unwrap_or(false);
    let message = |key: &str| (Some(snippet(&action[key])), int(&action[key]["id"]));
    let plain = |line: &str| (line.to_string(), None, 0);
    let switch = |key: &str, yes: &str, no: &str| plain(if on(key) { yes } else { no });
    let topic = |key: &str| action[key]["name"].as_str().map(str::to_string).filter(|n| !n.is_empty());
    match action["@type"].as_str().unwrap_or("") {
        "chatEventMessageEdited" => {
            let (detail, id) = message("new_message");
            ("edited a message".into(), detail, id)
        }
        "chatEventMessageDeleted" => ("deleted a message".into(), Some(snippet(&action["message"])), 0),
        "chatEventMessagePinned" => {
            let (detail, id) = message("message");
            ("pinned a message".into(), detail, id)
        }
        "chatEventMessageUnpinned" => {
            let (detail, id) = message("message");
            ("unpinned a message".into(), detail, id)
        }
        "chatEventPollStopped" => {
            let (detail, id) = message("message");
            ("stopped a poll".into(), detail, id)
        }
        "chatEventMemberJoined" => plain("joined"),
        "chatEventMemberJoinedByInviteLink" => {
            let link = action["invite_link"]["invite_link"].as_str().unwrap_or("").trim_start_matches("https://").to_string();
            ("joined with an invite link".into(), (!link.is_empty()).then_some(link), 0)
        }
        "chatEventMemberJoinedByRequest" => {
            let approver = int(&action["approver_user_id"]);
            let detail = (approver != 0).then(|| format!("Approved by {}", user("approver_user_id")));
            ("joined after their request was approved".into(), detail, 0)
        }
        "chatEventMemberInvited" => (format!("added {}", user("user_id")), None, 0),
        "chatEventMemberLeft" => plain("left"),
        "chatEventMemberPromoted" => {
            let who = user("user_id");
            let (old, new) = (status_kind(&action["old_status"]), status_kind(&action["new_status"]));
            let line = match (old, new) {
                (_, "chatMemberStatusCreator") => format!("transferred ownership to {who}"),
                ("chatMemberStatusAdministrator", "chatMemberStatusAdministrator") => format!("changed {who}'s admin rights"),
                (_, "chatMemberStatusAdministrator") => format!("made {who} an admin"),
                ("chatMemberStatusAdministrator", _) => format!("removed {who} as admin"),
                _ => format!("changed {who}'s admin rights"),
            };
            let title = action["new_status"]["custom_title"].as_str().filter(|t| !t.is_empty()).map(|t| format!("Title: {t}"));
            (line, title, 0)
        }
        "chatEventMemberRestricted" => {
            let who = sender_of(&action["member_id"]).map(name).unwrap_or_else(|| "someone".into());
            let (old, new) = (status_kind(&action["old_status"]), status_kind(&action["new_status"]));
            let lasting = |key: &str| {
                let until = int(&action["new_status"][key]);
                (until > 0).then(|| format!("Until {}", util::full_timestamp(until)))
            };
            match (old, new) {
                (_, "chatMemberStatusBanned") => (format!("banned {who}"), lasting("banned_until_date"), 0),
                (_, "chatMemberStatusRestricted") => (format!("restricted {who}"), lasting("restricted_until_date"), 0),
                ("chatMemberStatusBanned", _) => (format!("unbanned {who}"), None, 0),
                ("chatMemberStatusRestricted", "chatMemberStatusMember") => (format!("lifted restrictions on {who}"), None, 0),
                (_, "chatMemberStatusLeft") => (format!("removed {who}"), None, 0),
                _ => (format!("changed {who}'s permissions"), None, 0),
            }
        }
        "chatEventMemberTagChanged" => {
            let tag = text("new_tag");
            (format!("changed {}'s tag", user("user_id")), (!tag.is_empty()).then_some(tag), 0)
        }
        "chatEventMemberSubscriptionExtended" => plain("extended their subscription"),
        "chatEventTitleChanged" => ("changed the name".into(), Some(format!("{} → {}", text("old_title"), text("new_title"))), 0),
        "chatEventDescriptionChanged" => {
            let description = text("new_description");
            if description.is_empty() { plain("removed the description") } else { ("changed the description".into(), Some(description), 0) }
        }
        "chatEventUsernameChanged" => {
            let username = text("new_username");
            if username.is_empty() { plain("removed the public link") } else { ("changed the public link".into(), Some(format!("t.me/{username}")), 0) }
        }
        "chatEventActiveUsernamesChanged" => plain("changed the public links"),
        "chatEventPhotoChanged" => plain(if action["new_photo"].is_object() { "changed the photo" } else { "removed the photo" }),
        "chatEventBackgroundChanged" => plain("changed the background"),
        "chatEventEmojiStatusChanged" => plain("changed the emoji status"),
        "chatEventAccentColorChanged" | "chatEventProfileAccentColorChanged" => plain("changed the colors"),
        "chatEventLocationChanged" => plain("changed the location"),
        "chatEventPermissionsChanged" => plain("changed what members can do"),
        "chatEventAvailableReactionsChanged" => plain("changed the reactions"),
        "chatEventStickerSetChanged" => plain("changed the sticker set"),
        "chatEventCustomEmojiStickerSetChanged" => plain("changed the emoji pack"),
        "chatEventSlowModeDelayChanged" => match int(&action["new_slow_mode_delay"]) {
            0 => plain("turned off slow mode"),
            seconds => (format!("set slow mode to {}", util::duration(seconds as i32)), None, 0),
        },
        "chatEventMessageAutoDeleteTimeChanged" => match int(&action["new_message_auto_delete_time"]) {
            0 => plain("turned off auto-delete"),
            seconds => (format!("set auto-delete to {}", util::duration(seconds as i32)), None, 0),
        },
        "chatEventHasProtectedContentToggled" => {
            switch("has_protected_content", "turned on content protection", "turned off content protection")
        }
        "chatEventInvitesToggled" => switch("can_invite_users", "let members add people", "stopped members adding people"),
        "chatEventIsAllHistoryAvailableToggled" => {
            switch("is_all_history_available", "made history visible to new members", "hid history from new members")
        }
        "chatEventHasAggressiveAntiSpamEnabledToggled" => {
            switch("has_aggressive_anti_spam_enabled", "turned on aggressive anti-spam", "turned off aggressive anti-spam")
        }
        "chatEventSignMessagesToggled" => switch("sign_messages", "turned on signatures", "turned off signatures"),
        "chatEventShowMessageSenderToggled" => {
            switch("show_message_sender", "turned on author profiles", "turned off author profiles")
        }
        "chatEventAutomaticTranslationToggled" => plain("changed automatic translation"),
        "chatEventLinkedChatChanged" => match int(&action["new_linked_chat_id"]) {
            0 => plain("unlinked the discussion"),
            id => ("linked a discussion".into(), Some(name(Sender::Chat(id))).filter(|n| !n.is_empty()), 0),
        },
        "chatEventInviteLinkEdited" => plain("edited an invite link"),
        "chatEventInviteLinkRevoked" => plain("revoked an invite link"),
        "chatEventInviteLinkDeleted" => plain("deleted an invite link"),
        "chatEventVideoChatCreated" => plain("started a video chat"),
        "chatEventVideoChatEnded" => plain("ended the video chat"),
        "chatEventVideoChatMuteNewParticipantsToggled" => {
            switch("mute_new_participants", "muted new video chat participants", "unmuted new video chat participants")
        }
        "chatEventVideoChatParticipantIsMutedToggled" | "chatEventVideoChatParticipantVolumeLevelChanged" => {
            let who = sender_of(&action["participant_id"]).map(name).unwrap_or_else(|| "someone".into());
            let verb = match (action["@type"].as_str(), on("is_muted")) {
                (Some("chatEventVideoChatParticipantIsMutedToggled"), true) => "muted",
                (Some("chatEventVideoChatParticipantIsMutedToggled"), false) => "unmuted",
                _ => "changed the volume of",
            };
            (format!("{verb} {who} in the video chat"), None, 0)
        }
        "chatEventIsForumToggled" => switch("is_forum", "turned on topics", "turned off topics"),
        "chatEventForumTopicCreated" => ("created a topic".into(), topic("topic_info"), 0),
        "chatEventForumTopicEdited" => ("edited a topic".into(), topic("new_topic_info"), 0),
        "chatEventForumTopicToggleIsClosed" => {
            let closed = action["topic_info"]["is_closed"].as_bool().unwrap_or(false);
            ((if closed { "closed a topic" } else { "reopened a topic" }).into(), topic("topic_info"), 0)
        }
        "chatEventForumTopicToggleIsHidden" => ("changed a topic's visibility".into(), topic("topic_info"), 0),
        "chatEventForumTopicDeleted" => ("deleted a topic".into(), topic("topic_info"), 0),
        "chatEventForumTopicPinned" => match topic("new_topic_info") {
            Some(name) => ("pinned a topic".into(), Some(name), 0),
            None => ("unpinned a topic".into(), topic("old_topic_info"), 0),
        },
        _ => plain("made a change"),
    }
}

pub(super) fn parse_events(answer: &Value, name: &dyn Fn(Sender) -> String) -> Vec<LogEntry> {
    let Some(events) = answer["events"].as_array() else { return Vec::new() };
    events
        .iter()
        .filter_map(|event| {
            let id = int(&event["id"]);
            if id == 0 {
                return None;
            }
            let actor = sender_of(&event["member_id"]).map(name).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
            let (text, detail, message_id) = describe(&event["action"], name);
            Some(LogEntry { id, date: int(&event["date"]), actor, text, detail, message_id })
        })
        .collect()
}

/// Appends a page, skipping anything already shown.
pub(super) fn merge_page(entries: &mut Vec<LogEntry>, page: Vec<LogEntry>) -> bool {
    let fresh: Vec<_> = page.into_iter().filter(|entry| !entries.iter().any(|e| e.id == entry.id)).collect();
    let any = !fresh.is_empty();
    entries.extend(fresh);
    any
}

// -- reporting a chat -------------------------------------------------------

pub(super) fn chat_report_body(chat_id: i64, option_id: &str, text: &str) -> Value {
    json!({"@type": "reportChat", "chat_id": chat_id, "option_id": option_id, "message_ids": [], "text": text})
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ReportNext {
    Options { title: String, options: Vec<ReportOption> },
    Text { option_id: String, optional: bool },
    Done,
    Stop(String),
}

pub(super) fn after_chat_report(step: ReportStep, hops: u8) -> ReportNext {
    match step {
        ReportStep::Done => ReportNext::Done,
        ReportStep::Failed(reason) => ReportNext::Stop(td::humanize_error(&reason)),
        ReportStep::Messages => {
            ReportNext::Stop("Telegram needs a message for that reason. Report one of the messages instead.".into())
        }
        _ if hops >= REPORT_HOPS => ReportNext::Stop("Couldn’t report this chat.".into()),
        ReportStep::Options { title, options } => ReportNext::Options { title, options },
        ReportStep::Text { option_id, optional } => ReportNext::Text { option_id, optional },
    }
}

pub(super) fn report_details(text: &str, optional: bool) -> Result<String, &'static str> {
    let text = text.trim();
    if text.is_empty() && !optional {
        return Err("Add a short description.");
    }
    if text.chars().count() > REPORT_TEXT_MAX {
        return Err("That description is too long.");
    }
    Ok(text.to_string())
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Choose,
    Ban,
    Restrict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Arm {
    Ban,
    Restrict,
    Lift,
}

struct Moderation {
    chat_id: i64,
    epoch: u64,
    sender: Sender,
    name: SharedString,
    status: Option<MemberStatus>,
    defaults: Option<Value>,
    error: Option<String>,
    mode: Mode,
    duration: usize,
    delete_all: bool,
    permissions: Value,
    armed: Option<Intent>,
    busy: bool,
}

impl Moderation {
    fn armed_as(&self, arm: Arm) -> bool {
        self.armed.as_ref().is_some_and(|intent| intent.arm == arm)
    }
}

struct Log {
    chat_id: i64,
    filter: LogFilter,
    entries: Vec<LogEntry>,
    loading: bool,
    error: Option<String>,
    done: bool,
}

enum ReportPhase {
    Checking,
    Unavailable,
    Confirm,
    Options { title: String, options: Vec<ReportOption> },
    Text { optional: bool },
}

struct ChatReport {
    chat_id: i64,
    option_id: String,
    hops: u8,
    phase: ReportPhase,
    busy: bool,
}

/// Whether `option_id` answers the question on screen now. A click left over
/// from an earlier step, or a reason Telegram didn't offer, is ignored.
fn report_choice_valid(phase: &ReportPhase, current_option: &str, option_id: &str) -> bool {
    match phase {
        ReportPhase::Confirm => option_id.is_empty(),
        ReportPhase::Options { options, .. } => !option_id.is_empty() && options.iter().any(|option| option.id == option_id),
        ReportPhase::Text { .. } => option_id == current_option,
        ReportPhase::Checking | ReportPhase::Unavailable => false,
    }
}

enum Session {
    Log(Log),
    Moderate(Box<Moderation>),
    Report(ChatReport),
}

pub(super) struct State {
    session: Option<Session>,
    /// Bumped on open, close and every new question so late answers are dropped.
    seq: u64,
    /// Bumped on every arming, so only the latest one's timer disarms it.
    arm_seq: u64,
    focus: FocusHandle,
    return_focus: Option<FocusHandle>,
    focus_dialog: bool,
    focus_note: bool,
    note: Entity<TextInput>,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let note = cx.new(|cx| TextInput::new(cx, "Add details").multiline(4));
        let subscription = cx.subscribe_in(&note, window, |this, _, event, _, cx| match event {
            InputEvent::Submit => this.admin_submit_note(cx),
            InputEvent::Escape => this.close_admin(cx),
            _ => {}
        });
        State {
            session: None,
            seq: 0,
            arm_seq: 0,
            focus: cx.focus_handle(),
            return_focus: None,
            focus_dialog: false,
            focus_note: false,
            note,
            _subscriptions: vec![subscription],
        }
    }

    /// Forget everything; the account signed out.
    pub(super) fn reset(&mut self) {
        self.session = None;
        self.seq += 1;
        self.arm_seq += 1;
        self.return_focus = None;
        self.focus_dialog = false;
        self.focus_note = false;
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

impl Hotline {
    pub(super) fn admin_open(&self) -> bool {
        self.admin.session.is_some()
    }

    pub(super) fn close_admin(&mut self, cx: &mut Context<Self>) {
        if self.admin.session.take().is_some() {
            self.admin.seq += 1;
            self.admin.note.update(cx, |input, cx| input.clear(cx));
            cx.notify();
        }
    }

    fn admin_membership(&self, chat_id: i64) -> Option<(ChatKind, Membership, bool)> {
        let chat = self.store.chats.get(&chat_id)?;
        let group = self.store.group(chat)?;
        Some((chat.kind, group.status, group.active))
    }

    fn admin_log_allowed(&self, chat_id: i64) -> bool {
        self.admin_membership(chat_id).is_some_and(|(kind, me, active)| {
            may_view_log(matches!(kind, ChatKind::Supergroup { .. } | ChatKind::Channel { .. }), active, &me)
        })
    }

    fn admin_report_allowed(&self, chat_id: i64) -> bool {
        self.store.chats.get(&chat_id).is_some_and(|chat| {
            let group = matches!(chat.kind, ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. } | ChatKind::Channel { .. });
            let me = self.store.group(chat).map(|g| g.status).unwrap_or(Membership::Left);
            may_report_chat(group, &me)
        })
    }

    fn admin_rights(&self, chat_id: i64) -> Rights {
        self.admin_membership(chat_id).map(|(_, me, active)| if active { rights(&me) } else { Rights::default() }).unwrap_or_default()
    }

    /// This account is in front, unlocked and signed in.
    fn admin_usable(&self) -> bool {
        usable(self.account_active, self.app_lock.locked, self.store.auth == crate::store::Auth::Ready)
    }

    fn admin_window(&self) -> Option<(i64, u64)> {
        self.store.open.as_ref().map(|open| (open.chat_id, open.epoch))
    }

    /// Whether "Ban or Restrict…" belongs in this message's menu.
    pub(super) fn can_moderate_message(&self, message: &Message) -> bool {
        if !self.admin_usable() || self.admin_window().map(|(chat_id, _)| chat_id) != Some(message.chat_id) {
            return false;
        }
        let Some((kind, me, active)) = self.admin_membership(message.chat_id) else { return false };
        may_moderate(
            matches!(kind, ChatKind::Supergroup { .. }),
            active,
            rights(&me),
            message.sender,
            self.store.me,
            message.is_service(),
            message.sending == Sending::Sent,
        )
    }

    /// The dialog still belongs to what is on screen, with the rights it needs.
    /// Locked, in the background or signed out, nothing is current.
    fn admin_current(&self) -> bool {
        let Some(session) = &self.admin.session else { return true };
        if !self.admin_usable() {
            return false;
        }
        match session {
            Session::Log(log) => panel_fresh(self.info.open, log.chat_id) && self.admin_log_allowed(log.chat_id),
            Session::Report(report) => panel_fresh(self.info.open, report.chat_id) && self.admin_report_allowed(report.chat_id),
            Session::Moderate(m) => window_fresh(self.admin_window(), m.chat_id, m.epoch) && self.admin_rights(m.chat_id).restrict,
        }
    }

    /// Before acting on a click: drop a dialog that no longer fits what is on screen.
    fn admin_ensure_current(&mut self, cx: &mut Context<Self>) -> bool {
        if self.admin.session.is_some() && self.admin_current() {
            return true;
        }
        self.close_admin(cx);
        false
    }

    fn begin_admin(&mut self, session: Session, cx: &mut Context<Self>) {
        self.menu = None;
        self.admin.seq += 1;
        self.admin.return_focus = None;
        self.admin.focus_dialog = true;
        self.admin.focus_note = false;
        self.admin.note.update(cx, |input, cx| input.clear(cx));
        self.admin.session = Some(session);
        cx.notify();
    }

    /// Send a request; `apply` runs only while the dialog is still the one that asked.
    fn admin_request(
        &mut self,
        request: Value,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Result<Value, TdError>, &mut Context<Self>) + 'static,
    ) {
        let seq = self.admin.seq;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.admin.seq == seq && this.admin.session.is_some() && this.admin_current() {
                    apply(this, result, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // -- admin log ----------------------------------------------------------

    /// From the info panel. It has to be showing this very chat.
    pub(super) fn open_admin_log(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if !self.admin_usable() || !panel_fresh(self.info.open, chat_id) || !self.admin_log_allowed(chat_id) {
            return;
        }
        let log = Log { chat_id, filter: LogFilter::All, entries: Vec::new(), loading: false, error: None, done: false };
        self.begin_admin(Session::Log(log), cx);
        self.load_admin_log(cx);
    }

    fn set_log_filter(&mut self, filter: LogFilter, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let Some(Session::Log(log)) = &mut self.admin.session else { return };
        if log.filter == filter {
            return;
        }
        log.filter = filter;
        log.entries.clear();
        log.done = false;
        log.error = None;
        // The old filter's page in flight is dropped below; don't wait for it.
        log.loading = false;
        // Pages of the old filter must not land in the new list.
        self.admin.seq += 1;
        self.load_admin_log(cx);
    }

    fn load_admin_log(&mut self, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let Some(Session::Log(log)) = &mut self.admin.session else { return };
        if log.loading || log.done {
            return;
        }
        log.loading = true;
        log.error = None;
        let from = log.entries.last().map(|entry| entry.id).unwrap_or(0);
        let request = log_request(log.chat_id, log.filter, from);
        cx.notify();
        self.admin_request(request, cx, |this, result, _| {
            let store = &this.store;
            let name = |sender: Sender| store.sender_name(sender).to_string();
            let page = result.as_ref().ok().map(|answer| parse_events(answer, &name));
            let Some(Session::Log(log)) = &mut this.admin.session else { return };
            log.loading = false;
            match (page, result) {
                (Some(page), _) => {
                    let full = page.len() >= LOG_PAGE;
                    let grew = merge_page(&mut log.entries, page);
                    log.done = !full || !grew;
                }
                (None, Err(error)) => log.error = Some(friendly(&error)),
                (None, Ok(_)) => log.done = true,
            }
        });
    }

    /// Copy a link to a post named in the log.
    fn copy_log_link(&mut self, message_id: i64, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let Some(Session::Log(log)) = &self.admin.session else { return };
        // Only a post the log on screen names, in the chat it belongs to.
        if message_id == 0 || !log.entries.iter().any(|entry| entry.message_id == message_id) {
            return;
        }
        let chat_id = log.chat_id;
        self.admin_request(link_request(chat_id, message_id, false), cx, |this, result, cx| {
            if !may_write_link(this.app_lock.locked, this.store.auth == crate::store::Auth::Ready) {
                return;
            }
            match result.ok().as_ref().and_then(link_url) {
                Some(url) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    this.show_notice("Link copied.", cx);
                }
                None => this.show_notice("This message no longer has a link.", cx),
            }
        });
    }

    // -- moderation ---------------------------------------------------------

    /// From a message's menu, for the chat window it was opened in.
    pub(super) fn open_moderation(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some(message) = self.store.find_message(message_id) else { return };
        // `can_moderate_message` also checks the account is usable and the chat on screen.
        if !self.can_moderate_message(message) {
            return;
        }
        let Some(open) = self.store.open.as_ref().filter(|open| open.chat_id == message.chat_id) else { return };
        let (chat_id, epoch, sender) = (open.chat_id, open.epoch, message.sender);
        let name = self.store.sender_name(sender);
        let moderation = Moderation {
            chat_id,
            epoch,
            sender,
            name: if name.is_empty() { "This person".into() } else { name },
            status: None,
            defaults: None,
            error: None,
            mode: Mode::Choose,
            duration: 0,
            delete_all: false,
            permissions: Value::Null,
            armed: None,
            busy: false,
        };
        self.begin_admin(Session::Moderate(Box::new(moderation)), cx);
        self.load_moderation(cx);
    }

    fn load_moderation(&mut self, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let Some(Session::Moderate(m)) = &mut self.admin.session else { return };
        if m.busy {
            return;
        }
        m.error = None;
        // A fresh status needs a fresh confirmation.
        m.armed = None;
        let (chat_id, sender) = (m.chat_id, m.sender);
        self.admin_request(member_request(chat_id, sender), cx, |this, result, _| {
            let Some(Session::Moderate(m)) = &mut this.admin.session else { return };
            m.armed = None;
            match result {
                Ok(member) => m.status = Some(parse_status(&member["status"])),
                Err(error) => m.error = Some(friendly(&error)),
            }
        });
        self.admin_request(json!({"@type": "getChat", "chat_id": chat_id}), cx, |this, result, _| {
            let Some(Session::Moderate(m)) = &mut this.admin.session else { return };
            match result {
                Ok(chat) => m.defaults = Some(chat["permissions"].clone()),
                Err(error) => m.error = Some(friendly(&error)),
            }
        });
    }

    fn moderation_mode(&mut self, mode: Mode, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let Some(Session::Moderate(m)) = &mut self.admin.session else { return };
        if m.busy {
            return;
        }
        let Some(status) = m.status.as_ref() else { return };
        let allowed = offers(status, matches!(m.sender, Sender::User(_)));
        let ok = match mode {
            Mode::Choose => true,
            Mode::Ban => allowed.ban,
            Mode::Restrict => allowed.restrict && m.defaults.is_some(),
        };
        if !ok {
            return;
        }
        if mode == Mode::Restrict {
            m.permissions = starting_permissions(status, m.defaults.as_ref().unwrap_or(&Value::Null));
        }
        m.mode = mode;
        m.duration = 0;
        m.delete_all = false;
        m.armed = None;
        m.error = None;
        cx.notify();
    }

    /// First click arms, the second sends.
    fn moderation_commit(&mut self, arm: Arm, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let rights = {
            let Some(Session::Moderate(m)) = &self.admin.session else { return };
            self.admin_rights(m.chat_id)
        };
        let Some(Session::Moderate(m)) = &mut self.admin.session else { return };
        let Some(status) = m.status.clone() else { return };
        if m.busy {
            return;
        }
        let allowed = offers(&status, matches!(m.sender, Sender::User(_)));
        let permitted = match arm {
            Arm::Ban => allowed.ban && m.mode == Mode::Ban,
            Arm::Restrict => allowed.restrict && m.mode == Mode::Restrict,
            Arm::Lift => (allowed.lift || allowed.unban) && m.mode == Mode::Choose,
        };
        if !permitted || !rights.restrict {
            return;
        }
        let intent = Intent {
            arm,
            chat_id: m.chat_id,
            epoch: m.epoch,
            sender: m.sender,
            duration: if arm == Arm::Lift { 0 } else { m.duration },
            delete_all: arm == Arm::Ban && m.delete_all && rights.delete,
            permissions: if arm == Arm::Restrict { m.permissions.clone() } else { Value::Null },
            status: status.clone(),
        };
        if !confirm_ready(m.armed.as_ref(), &intent) {
            // First click, or anything changed since: arm this exact change.
            m.armed = Some(intent);
            m.error = None;
            self.admin.arm_seq += 1;
            let (seq, arm_seq) = (self.admin.seq, self.admin.arm_seq);
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(ARM_SECONDS)).await;
                this.update(cx, |this, cx| {
                    if this.admin.seq != seq || this.admin.arm_seq != arm_seq {
                        return;
                    }
                    if let Some(Session::Moderate(m)) = &mut this.admin.session {
                        if !m.busy && m.armed.take().is_some() {
                            cx.notify();
                        }
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        m.armed = None;
        let (chat_id, epoch, sender, name) = (m.chat_id, m.epoch, m.sender, m.name.clone());
        let until_date = until(intent.duration, util::now());
        let (first, done) = match arm {
            Arm::Ban => (ban_request(chat_id, sender, until_date), format!("{name} was banned")),
            Arm::Restrict => {
                (restrict_request(chat_id, sender, until_date, &intent.permissions), format!("{name} was restricted"))
            }
            Arm::Lift => {
                let Some(request) = lift_request(chat_id, sender, &status) else { return };
                let done = if allowed.unban { format!("{name} was unbanned") } else { format!("Restrictions on {name} were lifted") };
                (request, done)
            }
        };
        let wipe = intent.delete_all.then(|| delete_all_request(chat_id, sender));
        m.busy = true;
        m.error = None;
        cx.notify();

        let seq = self.admin.seq;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let status = td.request(first).await.map(|_| ()).map_err(|error| friendly(&error));
            let mut deleted = None;
            let mut skipped = false;
            if let (Ok(()), Some(wipe)) = (&status, wipe) {
                // Deleting everything they sent goes out later than the click
                // that agreed to it: check again that the same chat is on
                // screen, the app unlocked and in front, and the rights there.
                let go = this.update(cx, |this, _| this.moderation_may_continue(chat_id, epoch, true)).unwrap_or(false);
                if go {
                    deleted = Some(td.request(wipe).await.map(|_| ()).map_err(|error| friendly(&error)));
                } else {
                    skipped = true;
                }
            }
            this.update(cx, |this, cx| this.moderation_finished(seq, done, status, deleted, skipped, cx)).ok();
        })
        .detach();
    }

    fn moderation_may_continue(&self, chat_id: i64, epoch: u64, delete_all: bool) -> bool {
        may_continue(self.admin_usable(), window_fresh(self.admin_window(), chat_id, epoch), self.admin_rights(chat_id), delete_all)
    }

    fn moderation_finished(
        &mut self,
        seq: u64,
        done: String,
        status: Result<(), String>,
        deleted: Option<Result<(), String>>,
        skipped: bool,
        cx: &mut Context<Self>,
    ) {
        let here = self.admin.seq == seq && self.admin_current();
        let message = match (&status, &deleted) {
            (Err(reason), _) => {
                if here {
                    if let Some(Session::Moderate(m)) = &mut self.admin.session {
                        m.busy = false;
                        m.error = Some(reason.clone());
                        cx.notify();
                        return;
                    }
                }
                reason.clone()
            }
            (Ok(()), Some(Err(reason))) => format!("{done}, but their messages couldn't be deleted: {reason}"),
            (Ok(()), _) if skipped => format!("{done}. Their messages weren't deleted because the chat changed."),
            (Ok(()), _) => done,
        };
        // The status went through, so the dialog has done its job.
        if status.is_ok() && here {
            self.close_admin(cx);
        }
        // Behind the lock screen nobody's name goes into a notice.
        if !self.app_lock.locked {
            self.show_notice(message, cx);
        }
        cx.notify();
    }

    // -- reporting a chat ---------------------------------------------------

    /// From the info panel. It has to be showing this very chat.
    pub(super) fn open_chat_report(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if !self.admin_usable() || !panel_fresh(self.info.open, chat_id) || !self.admin_report_allowed(chat_id) {
            return;
        }
        let report = ChatReport { chat_id, option_id: String::new(), hops: 0, phase: ReportPhase::Checking, busy: false };
        self.begin_admin(Session::Report(report), cx);
        self.admin_request(json!({"@type": "getChat", "chat_id": chat_id}), cx, |this, result, _| {
            let Some(Session::Report(report)) = &mut this.admin.session else { return };
            let allowed = result.is_ok_and(|chat| chat["can_be_reported"].as_bool().unwrap_or(false));
            report.phase = if allowed { ReportPhase::Confirm } else { ReportPhase::Unavailable };
        });
    }

    fn send_chat_report(&mut self, option_id: String, text: String, cx: &mut Context<Self>) {
        if !self.admin_ensure_current(cx) {
            return;
        }
        let Some(Session::Report(report)) = &mut self.admin.session else { return };
        if report.busy || report.hops >= REPORT_HOPS || !report_choice_valid(&report.phase, &report.option_id, &option_id) {
            return;
        }
        report.busy = true;
        report.hops += 1;
        report.option_id = option_id.clone();
        let body = chat_report_body(report.chat_id, &option_id, &text);
        cx.notify();
        self.admin_request(body, cx, |this, result, cx| {
            let value = result.unwrap_or_else(|error| json!({"@type": "error", "message": error.message}));
            let Some(Session::Report(report)) = &mut this.admin.session else { return };
            report.busy = false;
            match after_chat_report(report_step(&value), report.hops) {
                ReportNext::Options { title, options } => report.phase = ReportPhase::Options { title, options },
                ReportNext::Text { option_id, optional } => {
                    report.option_id = option_id;
                    report.phase = ReportPhase::Text { optional };
                    this.admin.note.update(cx, |input, cx| input.clear(cx));
                    this.admin.focus_note = true;
                }
                ReportNext::Done => {
                    this.close_admin(cx);
                    this.show_notice("Report sent.", cx);
                }
                ReportNext::Stop(reason) => {
                    this.close_admin(cx);
                    this.show_notice(reason, cx);
                }
            }
        });
    }

    fn admin_submit_note(&mut self, cx: &mut Context<Self>) {
        let Some(Session::Report(ChatReport { phase: ReportPhase::Text { optional }, option_id, .. })) = &self.admin.session else {
            return;
        };
        let (optional, option_id) = (*optional, option_id.clone());
        let note = self.admin.note.read(cx).text().to_string();
        match report_details(&note, optional) {
            Ok(text) => self.send_chat_report(option_id, text, cx),
            Err(reason) => self.show_notice(reason, cx),
        }
    }

    /// Enter in the dialog: the step's main button.
    fn admin_confirm(&mut self, cx: &mut Context<Self>) {
        match &self.admin.session {
            Some(Session::Report(ChatReport { phase: ReportPhase::Confirm, .. })) => self.send_chat_report(String::new(), String::new(), cx),
            Some(Session::Report(ChatReport { phase: ReportPhase::Text { .. }, .. })) => self.admin_submit_note(cx),
            // Enter only arms. The confirming step is always a click, so a
            // repeated keypress can't ban or restrict anyone.
            Some(Session::Moderate(m)) if m.armed.is_none() => match m.mode {
                Mode::Ban => self.moderation_commit(Arm::Ban, cx),
                Mode::Restrict => self.moderation_commit(Arm::Restrict, cx),
                Mode::Choose => {}
            },
            _ => {}
        }
    }

    /// Escape: a sub-step goes back first, then the dialog closes.
    fn admin_escape(&mut self, cx: &mut Context<Self>) {
        if let Some(Session::Moderate(m)) = &mut self.admin.session {
            if m.armed.take().is_some() {
                cx.notify();
                return;
            }
            if m.mode != Mode::Choose && !m.busy {
                m.mode = Mode::Choose;
                cx.notify();
                return;
            }
        }
        self.close_admin(cx);
    }

    /// For the root Escape handler: true when the dialog took the key.
    pub(super) fn admin_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.admin_open() {
            return false;
        }
        self.admin_escape(cx);
        true
    }
}

// ---------------------------------------------------------------------------
// Drawing
// ---------------------------------------------------------------------------

fn action_row(id: impl Into<ElementId>, label: impl Into<SharedString>, danger: bool, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .h(px(40.))
        .px(px(14.))
        .flex_none()
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .justify_center()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if danger { theme::danger() } else { theme::text() })
        .bg(theme::overlay(0.05))
        .map(|row| if enabled { row.cursor_pointer().hover(|s| s.bg(theme::overlay(0.09))) } else { row.opacity(0.45) })
        .child(label.into())
}

fn chip(id: impl Into<ElementId>, label: &'static str, active: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|chip| {
            if active {
                chip.bg(theme::accent()).text_color(gpui::white())
            } else {
                chip.bg(theme::raised()).text_color(theme::text_dim()).cursor_pointer().hover(|s| s.text_color(theme::text()))
            }
        })
        .child(label)
}

fn check_row(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(34.))
        .px(px(10.))
        .flex_none()
        .flex()
        .items_center()
        .gap(px(10.))
        .rounded(px(theme::RADIUS_INSET))
        .cursor_pointer()
        .hover(|s| s.bg(theme::overlay(0.05)))
        .child(
            div()
                .size(px(18.))
                .flex_none()
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .map(|b| if on { b.bg(theme::accent()) } else { b.border_1().border_color(theme::edge()) })
                .children(on.then(|| icon(ic::CHECK, 12., gpui::white()))),
        )
        .child(div().flex_1().min_w_0().truncate().child(label.into()))
}

fn dim(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.5)).line_height(px(17.)).text_color(theme::text_dim()).child(text.into())
}

fn error_text(text: impl Into<SharedString>) -> Div {
    div().text_size(px(12.5)).line_height(px(17.)).text_color(theme::danger()).child(text.into())
}

impl Hotline {
    /// Rows for the group or channel info panel: the admin log for admins,
    /// and reporting for everyone but the owner.
    pub(super) fn admin_info_section(&self, chat_id: i64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let log = self.admin_log_allowed(chat_id);
        let report = self.admin_report_allowed(chat_id);
        if !log && !report {
            return None;
        }
        let channel = self.store.chats.get(&chat_id).is_some_and(|chat| chat.is_channel());
        let entry = |id: &'static str, glyph: &'static str, label: &'static str, danger: bool| {
            div()
                .id(id)
                .w_full()
                .min_h(px(45.))
                .px(px(16.))
                .gap(px(12.))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .active(|s| s.opacity(0.8))
                .child(icon(glyph, 18., if danger { theme::danger() } else { theme::text_dim() }))
                .child(div().flex_1().min_w_0().truncate().text_color(if danger { theme::danger() } else { theme::text() }).child(label))
        };
        let mut card = div().w_full().rounded(px(14.)).bg(theme::field()).flex().flex_col().overflow_hidden();
        if log {
            card = card.child(
                entry("admin-info-log", ic::CLOCK, "Recent actions", false)
                    .child(icon(ic::CHEVRON_RIGHT, 14., theme::text_faint()))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_admin_log(chat_id, cx))),
            );
        }
        if report {
            if log {
                card = card.child(div().h(px(1.)).flex_none().ml(px(46.)).bg(theme::border()));
            }
            card = card.child(
                entry("admin-info-report", ic::ALERT, if channel { "Report channel" } else { "Report group" }, true)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_chat_report(chat_id, cx))),
            );
        }
        Some(card.into_any_element())
    }

    pub(super) fn render_admin(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.admin_current() {
            self.close_admin(cx);
        }
        if self.admin.session.is_none() {
            if let Some(handle) = self.admin.return_focus.take().filter(|handle| handle.is_rendered(window)) {
                window.focus(&handle, cx);
            }
            return None;
        }
        if self.admin.return_focus.is_none() {
            self.admin.return_focus = window.focused(cx);
        }
        if self.admin.focus_note {
            self.admin.focus_note = false;
            self.admin.focus_dialog = false;
            let note = self.admin.note.read(cx).focus_handle(cx);
            cx.defer_in(window, move |_, window, cx| window.focus(&note, cx));
        } else if self.admin.focus_dialog {
            self.admin.focus_dialog = false;
            let focus = self.admin.focus.clone();
            cx.defer_in(window, move |_, window, cx| window.focus(&focus, cx));
        }
        let seq = self.admin.seq;
        let wide = matches!(self.admin.session, Some(Session::Log(_)));
        let (title, body) = match &self.admin.session {
            Some(Session::Log(_)) => ("Recent actions".into(), self.admin_log_body(cx)),
            Some(Session::Moderate(_)) => self.admin_moderation_body(cx),
            Some(Session::Report(_)) => self.admin_report_body(cx),
            None => return None,
        };
        let panel = div()
            .id("admin-dialog")
            .occlude()
            .w(px(if wide { 440. } else { 380. }))
            .max_h(px(560.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::edge())
            .shadow_2xl()
            .track_focus(&self.admin.focus)
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                if this.admin.seq != seq {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.admin_escape(cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.admin_confirm(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        crate::ui::widgets::icon_button("admin-close", ic::CLOSE, 28.)
                            .on_click(cx.listener(|this, _, _, cx| this.close_admin(cx))),
                    ),
            )
            .child(body);
        let scrim = div()
            .id("admin-scrim")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::hexa(0x000000, 0.62))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| this.close_admin(cx)))
            .child(panel);
        Some(deferred(scrim).with_priority(2).into_any_element())
    }

    fn admin_log_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(Session::Log(log)) = &self.admin.session else { return div().into_any_element() };
        let filters = div().flex().flex_wrap().gap(px(6.)).children(LogFilter::ALL.iter().enumerate().map(|(ix, filter)| {
            let filter = *filter;
            chip(("admin-log-filter", ix), filter.label(), log.filter == filter)
                .on_click(cx.listener(move |this, _, _, cx| this.set_log_filter(filter, cx)))
        }));
        let mut list = div().id("admin-log-list").flex().flex_col().gap(px(2.)).min_h(px(120.)).max_h(px(400.)).overflow_y_scroll();
        for entry in &log.entries {
            let message_id = entry.message_id;
            let line = div()
                .w_full()
                .px(px(6.))
                .py(px(7.))
                .flex()
                .gap(px(10.))
                .items_start()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .child(format!("{} {}", entry.actor, entry.text)),
                        )
                        .children(entry.detail.clone().map(|detail| dim(detail).overflow_hidden().max_h(px(52.)))),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(4.))
                        .child(div().text_size(px(11.5)).text_color(theme::text_faint()).child(util::list_time(entry.date)))
                        .children((message_id != 0).then(|| {
                            div()
                                .id(("admin-log-link", entry.id as u64))
                                .cursor_pointer()
                                .text_size(px(11.5))
                                .text_color(theme::accent())
                                .hover(|s| s.opacity(0.8))
                                .child("Copy link")
                                .on_click(cx.listener(move |this, _, _, cx| this.copy_log_link(message_id, cx)))
                        })),
                );
            list = list.child(line);
        }
        if log.entries.is_empty() && !log.loading && log.error.is_none() {
            list = list.child(dim("No actions in the last 48 hours.").py(px(10.)).px(px(6.)));
        }
        let footer: Option<AnyElement> = if let Some(error) = &log.error {
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(error_text(error.clone()))
                    .child(action_row("admin-log-retry", "Try again", false, true).on_click(cx.listener(|this, _, _, cx| this.load_admin_log(cx))))
                    .into_any_element(),
            )
        } else if log.loading {
            Some(dim("Loading…").px(px(6.)).into_any_element())
        } else if !log.done {
            Some(
                action_row("admin-log-more", "Show older", false, true)
                    .on_click(cx.listener(|this, _, _, cx| this.load_admin_log(cx)))
                    .into_any_element(),
            )
        } else {
            None
        };
        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(filters)
            .child(list)
            .children(footer)
            .child(dim("Telegram keeps admin actions for 48 hours."))
            .into_any_element()
    }

    fn admin_moderation_body(&self, cx: &mut Context<Self>) -> (SharedString, AnyElement) {
        let Some(Session::Moderate(m)) = &self.admin.session else { return ("".into(), div().into_any_element()) };
        let rights = self.admin_rights(m.chat_id);
        let user = matches!(m.sender, Sender::User(_));
        let busy = m.busy;
        let mut column = div().flex().flex_col().gap(px(8.));
        let cancel = |id: &'static str, label: &'static str| {
            action_row(id, label, false, true).on_click(cx.listener(|this, _, _, cx| this.admin_escape(cx)))
        };
        let Some(status) = m.status.as_ref() else {
            column = column.child(match &m.error {
                Some(error) => error_text(error.clone()).into_any_element(),
                None => dim("Loading…").into_any_element(),
            });
            if m.error.is_some() {
                column = column.child(
                    action_row("admin-mod-retry", "Try again", false, true).on_click(cx.listener(|this, _, _, cx| this.load_moderation(cx))),
                );
            }
            return (m.name.clone(), column.child(cancel("admin-mod-cancel", "Cancel")).into_any_element());
        };
        let allowed = offers(status, user);
        let now = util::now();
        match m.mode {
            Mode::Choose => {
                column = column.child(dim(status_line(status, now)));
                if allowed.restrict {
                    column = column.child(
                        action_row("admin-mod-restrict", "Restrict…", false, !busy && m.defaults.is_some())
                            .on_click(cx.listener(|this, _, _, cx| this.moderation_mode(Mode::Restrict, cx))),
                    );
                }
                if allowed.lift || allowed.unban {
                    let armed = m.armed_as(Arm::Lift);
                    let label = match (busy, armed, allowed.unban) {
                        (true, _, _) => "Saving…",
                        (false, true, true) => "Confirm unban",
                        (false, true, false) => "Confirm lifting restrictions",
                        (false, false, true) => "Unban",
                        (false, false, false) => "Lift restrictions",
                    };
                    column = column.child(
                        action_row("admin-mod-lift", label, armed, !busy)
                            .on_click(cx.listener(|this, _, _, cx| this.moderation_commit(Arm::Lift, cx))),
                    );
                }
                if allowed.ban {
                    column = column.child(
                        action_row("admin-mod-ban", "Ban…", true, !busy)
                            .on_click(cx.listener(|this, _, _, cx| this.moderation_mode(Mode::Ban, cx))),
                    );
                }
                if allowed == Offers::default() {
                    column = column.child(dim("There is nothing you can change for them here."));
                }
                column = column.children(m.error.clone().map(error_text)).child(cancel("admin-mod-cancel", "Cancel"));
                (m.name.clone(), column.into_any_element())
            }
            Mode::Ban | Mode::Restrict => {
                let ban = m.mode == Mode::Ban;
                column = column.child(dim(if ban {
                    "They are removed and can't come back through invite links until unbanned."
                } else {
                    "Choose what they may still do."
                }));
                if !ban {
                    let mut perms = div().id("admin-mod-perms").flex().flex_col().max_h(px(230.)).overflow_y_scroll();
                    for (ix, (key, label)) in PERMISSIONS.iter().enumerate() {
                        let on = permission(&m.permissions, key);
                        perms = perms.child(check_row(("admin-mod-perm", ix), *label, on).on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(Session::Moderate(m)) = &mut this.admin.session {
                                if !m.busy {
                                    m.permissions = with_permission(&m.permissions, PERMISSIONS[ix].0, !on);
                                    m.armed = None;
                                    cx.notify();
                                }
                            }
                        })));
                    }
                    column = column.child(perms);
                }
                column = column.child(div().text_size(px(12.5)).font_weight(FontWeight::MEDIUM).child("Duration"));
                column = column.child(div().flex().flex_wrap().gap(px(6.)).children(DURATIONS.iter().enumerate().map(|(ix, (label, _))| {
                    chip(("admin-mod-until", ix), *label, m.duration == ix).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Session::Moderate(m)) = &mut this.admin.session {
                            if !m.busy {
                                m.duration = ix;
                                m.armed = None;
                                cx.notify();
                            }
                        }
                    }))
                })));
                if ban && rights.delete && user {
                    column = column.child(check_row("admin-mod-delete-all", "Also delete all their messages", m.delete_all).on_click(
                        cx.listener(|this, _, _, cx| {
                            if let Some(Session::Moderate(m)) = &mut this.admin.session {
                                if !m.busy {
                                    m.delete_all = !m.delete_all;
                                    m.armed = None;
                                    cx.notify();
                                }
                            }
                        }),
                    ));
                }
                let arm = if ban { Arm::Ban } else { Arm::Restrict };
                let armed = m.armed_as(arm);
                let label: SharedString = match (busy, armed, ban) {
                    (true, ..) => "Saving…".into(),
                    (false, true, true) => format!("Confirm ban of {}", m.name).into(),
                    (false, true, false) => "Confirm restriction".into(),
                    (false, false, true) => "Ban".into(),
                    (false, false, false) => "Restrict".into(),
                };
                column = column
                    .children(m.error.clone().map(error_text))
                    .child(
                        action_row("admin-mod-commit", label, ban || armed, !busy)
                            .on_click(cx.listener(move |this, _, _, cx| this.moderation_commit(arm, cx))),
                    )
                    .child(cancel("admin-mod-back", "Back"));
                let title = if ban { format!("Ban {}", m.name) } else { format!("Restrict {}", m.name) };
                (title.into(), column.into_any_element())
            }
        }
    }

    fn admin_report_body(&self, cx: &mut Context<Self>) -> (SharedString, AnyElement) {
        let Some(Session::Report(report)) = &self.admin.session else { return ("".into(), div().into_any_element()) };
        let noun = if self.store.chats.get(&report.chat_id).is_some_and(|chat| chat.is_channel()) { "channel" } else { "group" };
        let busy = report.busy;
        let cancel = action_row("admin-report-cancel", "Cancel", false, true).on_click(cx.listener(|this, _, _, cx| this.close_admin(cx)));
        let mut column = div().flex().flex_col().gap(px(8.));
        let title: SharedString = match &report.phase {
            ReportPhase::Checking => {
                column = column.child(dim("Loading…"));
                format!("Report {noun}").into()
            }
            ReportPhase::Unavailable => {
                column = column.child(dim(format!("Telegram doesn't accept reports about this {noun}.")));
                format!("Report {noun}").into()
            }
            ReportPhase::Confirm => {
                column = column.child(dim(format!("Report this {noun} to Telegram? Nothing is sent until you choose a reason."))).child(
                    action_row("admin-report-start", if busy { "Sending…" } else { "Continue" }, true, !busy)
                        .on_click(cx.listener(|this, _, _, cx| this.send_chat_report(String::new(), String::new(), cx))),
                );
                format!("Report {noun}").into()
            }
            ReportPhase::Options { title, options } => {
                let mut list = div().id("admin-report-options").flex().flex_col().gap(px(4.)).max_h(px(360.)).overflow_y_scroll();
                for (ix, option) in options.iter().enumerate() {
                    let id = option.id.clone();
                    list = list.child(action_row(("admin-report-option", ix), option.text.clone(), false, !busy).on_click(
                        cx.listener(move |this, _, _, cx| this.send_chat_report(id.clone(), String::new(), cx)),
                    ));
                }
                column = column.child(list);
                title.clone().into()
            }
            ReportPhase::Text { optional } => {
                let optional = *optional;
                column = column
                    .child(dim(if optional { "Add details, or submit with none." } else { "Describe the problem. This is sent with the report." }))
                    .child(div().min_h(px(72.)).child(self.admin.note.clone()))
                    .child(
                        action_row("admin-report-submit", if busy { "Sending…" } else { "Submit" }, true, !busy)
                            .on_click(cx.listener(|this, _, _, cx| this.admin_submit_note(cx))),
                    );
                "Report details".into()
            }
        };
        (title, column.child(cancel).into_any_element())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(sender: Sender) -> String {
        match sender {
            Sender::User(7) => "Ada".into(),
            Sender::User(8) => "Ben".into(),
            Sender::Chat(30) => "News".into(),
            _ => String::new(),
        }
    }

    #[test]
    fn logged_live_locations_are_labelled_live() {
        let live = json!({"content": {"@type": "messageLiveLocation",
                                      "location": {"@type": "liveLocation", "location": {"@type": "location", "latitude": 1.0, "longitude": 2.0},
                                                   "live_period": 900, "heading": 0, "proximity_alert_radius": 0},
                                      "expires_in": 600}});
        assert_eq!(snippet(&live), "Live Location");
        assert_eq!(snippet(&json!({"content": {"@type": "messageLocation", "location": {"@type": "location"}}})), "Location");
        let flat = json!({"content": {"@type": "messageLocation", "location": {}, "live_period": 900, "expires_in": 600}});
        assert_eq!(snippet(&flat), "Location", "messageLocation is still only");
        assert_eq!(snippet(&json!({"content": {"@type": "messageVenue", "venue": {}}})), "Location");
    }

    #[test]
    fn only_restricting_admins_moderate_other_people_in_supergroups() {
        let admin = rights(&Membership::Admin { can_post: true, can_pin: false, can_delete: false, can_restrict: true });
        assert_eq!(admin, Rights { restrict: true, delete: false });
        assert_eq!(rights(&Membership::Creator { is_member: true }), Rights { restrict: true, delete: true });
        assert_eq!(rights(&Membership::Member), Rights::default());
        let plain = rights(&Membership::Admin { can_post: true, can_pin: true, can_delete: true, can_restrict: false });
        assert!(!plain.restrict);

        let ok = |supergroup, active, rights, sender, service, sent| may_moderate(supergroup, active, rights, sender, 1, service, sent);
        assert!(ok(true, true, admin, Sender::User(7), false, true));
        assert!(!ok(true, true, admin, Sender::User(1), false, true), "never yourself");
        assert!(!ok(true, true, admin, Sender::Chat(30), false, true), "channels posting in the group");
        assert!(!ok(false, true, admin, Sender::User(7), false, true), "basic groups and channels");
        assert!(!ok(true, false, admin, Sender::User(7), false, true), "upgraded or closed");
        assert!(!ok(true, true, plain, Sender::User(7), false, true));
        assert!(!ok(true, true, admin, Sender::User(7), true, true), "service lines");
        assert!(!ok(true, true, admin, Sender::User(7), false, false), "unsent messages");
    }

    #[test]
    fn log_and_report_entry_points_follow_status() {
        let admin = Membership::Admin { can_post: false, can_pin: false, can_delete: false, can_restrict: false };
        assert!(may_view_log(true, true, &admin));
        assert!(may_view_log(true, true, &Membership::Creator { is_member: false }));
        assert!(!may_view_log(true, true, &Membership::Member));
        assert!(!may_view_log(false, true, &admin), "basic groups have no log");
        assert!(!may_view_log(true, false, &admin));
        assert!(may_report_chat(true, &Membership::Member));
        assert!(may_report_chat(true, &Membership::Left));
        assert!(!may_report_chat(true, &Membership::Creator { is_member: true }));
        assert!(!may_report_chat(false, &Membership::Member));
    }

    #[test]
    fn offers_follow_the_members_status() {
        assert_eq!(offers(&MemberStatus::Admin, true), Offers::default());
        assert_eq!(offers(&MemberStatus::Creator, true), Offers::default());
        assert_eq!(offers(&MemberStatus::Member, true), Offers { restrict: true, ban: true, lift: false, unban: false });
        assert_eq!(offers(&MemberStatus::Member, false), Offers { restrict: false, ban: true, lift: false, unban: false });
        let restricted = MemberStatus::Restricted { is_member: true, until: 0, permissions: Value::Null };
        assert_eq!(offers(&restricted, true), Offers { restrict: true, ban: true, lift: true, unban: false });
        let gone = MemberStatus::Restricted { is_member: false, until: 0, permissions: Value::Null };
        assert!(!offers(&gone, true).restrict && offers(&gone, true).lift);
        assert_eq!(offers(&MemberStatus::Banned { until: 0 }, true), Offers { unban: true, ..Offers::default() });
        assert_eq!(offers(&MemberStatus::Left, true), Offers { ban: true, ..Offers::default() });

        let parsed = parse_status(&json!({"@type": "chatMemberStatusBanned", "banned_until_date": 99}));
        assert_eq!(parsed, MemberStatus::Banned { until: 99 });
        let parsed = parse_status(&json!({
            "@type": "chatMemberStatusRestricted", "is_member": true, "restricted_until_date": 0,
            "permissions": {"@type": "chatPermissions", "can_send_basic_messages": false},
        }));
        assert!(matches!(parsed, MemberStatus::Restricted { is_member: true, .. }));
        assert_eq!(parse_status(&json!({"@type": "chatMemberStatusAdministrator"})), MemberStatus::Admin);
        assert_eq!(parse_status(&Value::Null), MemberStatus::Left);
    }

    #[test]
    fn moderation_requests_are_shaped_for_tdlib() {
        let ban = ban_request(-100, Sender::User(7), 0);
        assert_eq!(ban["@type"], "setChatMemberStatus");
        assert_eq!(ban["member_id"], json!({"@type": "messageSenderUser", "user_id": 7}));
        assert_eq!(ban["status"], json!({"@type": "chatMemberStatusBanned", "banned_until_date": 0}));

        let perms = with_permission(&json!({"can_send_polls": true, "future_field": true}), "can_send_polls", false);
        let restrict = restrict_request(-100, Sender::User(7), 500, &perms);
        assert_eq!(restrict["status"]["@type"], "chatMemberStatusRestricted");
        assert_eq!(restrict["status"]["is_member"], true);
        assert_eq!(restrict["status"]["restricted_until_date"], 500);
        assert_eq!(restrict["status"]["permissions"]["can_send_polls"], false);
        assert_eq!(restrict["status"]["permissions"]["future_field"], true, "unknown rights survive");
        assert_eq!(restrict["status"]["permissions"]["@type"], "chatPermissions");

        let banned = MemberStatus::Banned { until: 0 };
        assert_eq!(lift_request(-100, Sender::User(7), &banned).unwrap()["status"]["@type"], "chatMemberStatusLeft");
        let restricted = MemberStatus::Restricted { is_member: true, until: 0, permissions: Value::Null };
        assert_eq!(lift_request(-100, Sender::User(7), &restricted).unwrap()["status"]["@type"], "chatMemberStatusMember");
        assert!(lift_request(-100, Sender::User(7), &MemberStatus::Member).is_none());
        assert!(lift_request(-100, Sender::User(7), &MemberStatus::Admin).is_none());

        let wipe = delete_all_request(-100, Sender::User(7));
        assert_eq!(wipe["@type"], "deleteChatMessagesBySender");
        assert_eq!(wipe["sender_id"]["user_id"], 7);
        assert_eq!(member_request(-100, Sender::User(7))["@type"], "getChatMember");

        assert_eq!(until(0, 1000), 0);
        assert_eq!(until(1, 1000), 4600);
        assert_eq!(until(99, 1000), 0);
    }

    #[test]
    fn restriction_starts_from_current_or_default_rights() {
        let defaults = json!({"@type": "chatPermissions", "can_send_basic_messages": true, "can_send_polls": false});
        let start = starting_permissions(&MemberStatus::Member, &defaults);
        assert!(permission(&start, "can_send_basic_messages"));
        assert!(!permission(&start, "can_send_polls"));
        let own = json!({"@type": "chatPermissions", "can_send_basic_messages": false});
        let restricted = MemberStatus::Restricted { is_member: true, until: 0, permissions: own.clone() };
        assert_eq!(starting_permissions(&restricted, &defaults), own);
        assert_eq!(starting_permissions(&MemberStatus::Member, &Value::Null)["@type"], "chatPermissions");
    }

    #[test]
    fn log_request_and_filters() {
        let all = log_request(-100, LogFilter::All, 0);
        assert_eq!(all["@type"], "getChatEventLog");
        assert_eq!(all["from_event_id"], "0");
        assert!(all["filters"].is_null());
        assert_eq!(all["user_ids"], json!([]));
        let bans = log_request(-100, LogFilter::Restrictions, 77);
        assert_eq!(bans["from_event_id"], "77");
        assert_eq!(bans["filters"]["member_restrictions"], true);
        assert_eq!(bans["filters"]["message_edits"], false);
        for filter in LogFilter::ALL.into_iter().skip(1) {
            let filters = filter.to_json();
            assert_eq!(filters["@type"], "chatEventLogFilters");
            let on = filters.as_object().unwrap().values().filter(|v| v.as_bool() == Some(true)).count();
            assert!(on > 0, "{filter:?} asks for something");
        }
    }

    #[test]
    fn events_read_as_sentences() {
        let answer = json!({"@type": "chatEvents", "events": [
            {"id": "3", "date": 30, "member_id": {"@type": "messageSenderUser", "user_id": 7}, "action": {
                "@type": "chatEventMemberRestricted",
                "member_id": {"@type": "messageSenderUser", "user_id": 8},
                "old_status": {"@type": "chatMemberStatusMember"},
                "new_status": {"@type": "chatMemberStatusBanned", "banned_until_date": 0},
            }},
            {"id": "2", "date": 20, "member_id": {"@type": "messageSenderUser", "user_id": 7}, "action": {
                "@type": "chatEventMessagePinned",
                "message": {"id": 55, "content": {"@type": "messageText", "text": {"text": "Read the rules"}}},
            }},
            {"id": "1", "date": 10, "member_id": {"@type": "messageSenderUser", "user_id": 9}, "action": {
                "@type": "chatEventMessageDeleted",
                "message": {"id": 44, "content": {"@type": "messagePhoto", "caption": {"text": ""}}},
            }},
            {"id": 0, "date": 0, "action": {}},
        ]});
        let entries = parse_events(&answer, &names);
        assert_eq!(entries.len(), 3, "malformed events are skipped");
        assert_eq!((entries[0].actor.as_str(), entries[0].text.as_str()), ("Ada", "banned Ben"));
        assert_eq!(entries[1].text, "pinned a message");
        assert_eq!(entries[1].detail.as_deref(), Some("Read the rules"));
        assert_eq!(entries[1].message_id, 55, "a pinned post can be linked");
        assert_eq!(entries[2].actor, "Someone");
        assert_eq!(entries[2].detail.as_deref(), Some("Photo"));
        assert_eq!(entries[2].message_id, 0, "deleted posts have no link");

        let lift = json!({
            "@type": "chatEventMemberRestricted", "member_id": {"@type": "messageSenderUser", "user_id": 8},
            "old_status": {"@type": "chatMemberStatusBanned"}, "new_status": {"@type": "chatMemberStatusLeft"},
        });
        assert_eq!(describe(&lift, &names).0, "unbanned Ben");
        let promote = json!({
            "@type": "chatEventMemberPromoted", "user_id": 8,
            "old_status": {"@type": "chatMemberStatusMember"},
            "new_status": {"@type": "chatMemberStatusAdministrator", "custom_title": "Mod"},
        });
        assert_eq!(describe(&promote, &names), ("made Ben an admin".into(), Some("Title: Mod".into()), 0));
        let title = json!({"@type": "chatEventTitleChanged", "old_title": "A", "new_title": "B"});
        assert_eq!(describe(&title, &names).1.as_deref(), Some("A → B"));
        let linked = json!({"@type": "chatEventLinkedChatChanged", "old_linked_chat_id": 0, "new_linked_chat_id": 30});
        assert_eq!(describe(&linked, &names).1.as_deref(), Some("News"));
        assert_eq!(describe(&json!({"@type": "chatEventSomethingNew"}), &names).0, "made a change");
        let long = "x".repeat(300);
        let edited = json!({"@type": "chatEventMessageEdited", "new_message": {"id": 5, "content": {"@type": "messageText", "text": {"text": long}}}});
        let (_, detail, id) = describe(&edited, &names);
        assert_eq!((detail.unwrap().chars().count(), id), (141, 5));
    }

    #[test]
    fn pages_merge_without_duplicates() {
        let entry = |id| LogEntry { id, date: 0, actor: String::new(), text: String::new(), detail: None, message_id: 0 };
        let mut entries = vec![entry(5), entry(4)];
        assert!(merge_page(&mut entries, vec![entry(4), entry(3)]));
        assert_eq!(entries.iter().map(|e| e.id).collect::<Vec<_>>(), vec![5, 4, 3]);
        assert!(!merge_page(&mut entries, vec![entry(3)]), "a repeated page ends paging");
    }

    #[test]
    fn chat_reports_walk_telegrams_steps() {
        let body = chat_report_body(-100, "YQ==", "");
        assert_eq!(body["@type"], "reportChat");
        assert_eq!(body["message_ids"], json!([]));
        assert_eq!(body["option_id"], "YQ==");

        let options = report_step(&json!({
            "@type": "reportChatResultOptionRequired", "title": "Why?", "options": [{"id": "YQ==", "text": "Spam"}],
        }));
        assert!(matches!(after_chat_report(options.clone(), 1), ReportNext::Options { ref title, .. } if title == "Why?"));
        assert!(matches!(after_chat_report(options, REPORT_HOPS), ReportNext::Stop(_)), "a looping reply stops");
        let text = report_step(&json!({"@type": "reportChatResultTextRequired", "option_id": "Yg==", "is_optional": true}));
        assert_eq!(after_chat_report(text, 2), ReportNext::Text { option_id: "Yg==".into(), optional: true });
        assert!(matches!(after_chat_report(ReportStep::Messages, 1), ReportNext::Stop(_)));
        assert_eq!(after_chat_report(ReportStep::Done, REPORT_HOPS), ReportNext::Done);

        assert!(report_details("  ", false).is_err());
        assert_eq!(report_details("  ", true).unwrap(), "");
        assert_eq!(report_details(" scam ", false).unwrap(), "scam");
        assert!(report_details(&"x".repeat(REPORT_TEXT_MAX + 1), true).is_err());
    }

    #[test]
    fn nothing_opens_or_acts_while_locked_in_the_background_or_signed_out() {
        assert!(usable(true, false, true));
        assert!(!usable(true, true, true), "App Lock");
        assert!(!usable(false, false, true), "another account is in front");
        assert!(!usable(true, false, false), "signed out");
    }

    #[test]
    fn dialogs_belong_to_the_chat_they_were_opened_for() {
        assert!(panel_fresh(Some(20), 20));
        assert!(!panel_fresh(Some(30), 20), "the info panel moved to another chat");
        assert!(!panel_fresh(None, 20), "the info panel closed");
        assert!(window_fresh(Some((20, 4)), 20, 4));
        assert!(!window_fresh(Some((20, 5)), 20, 4), "the same chat reloaded or a thread opened");
        assert!(!window_fresh(Some((30, 4)), 20, 4), "another chat");
        assert!(!window_fresh(None, 20, 4));
    }

    #[test]
    fn delete_all_is_checked_again_before_it_goes_out() {
        let full = Rights { restrict: true, delete: true };
        assert!(may_continue(true, true, full, true));
        assert!(!may_continue(false, true, full, true), "locked or switched account meanwhile");
        assert!(!may_continue(true, false, full, true), "switched chats meanwhile");
        assert!(!may_continue(true, true, Rights { restrict: true, delete: false }, true), "lost the delete right");
        assert!(may_continue(true, true, Rights { restrict: true, delete: false }, false));
        assert!(!may_continue(true, true, Rights::default(), false), "no longer an admin");
    }

    #[test]
    fn a_confirmation_only_covers_the_change_it_armed() {
        let base = Intent {
            arm: Arm::Ban,
            chat_id: 20,
            epoch: 4,
            sender: Sender::User(7),
            duration: 0,
            delete_all: true,
            permissions: Value::Null,
            status: MemberStatus::Member,
        };
        assert!(confirm_ready(Some(&base), &base));
        assert!(!confirm_ready(None, &base), "the first click only arms");
        let changed = |edit: &dyn Fn(&mut Intent)| {
            let mut other = base.clone();
            edit(&mut other);
            confirm_ready(Some(&base), &other)
        };
        assert!(!changed(&|i| i.arm = Arm::Restrict));
        assert!(!changed(&|i| i.chat_id = 30), "another chat");
        assert!(!changed(&|i| i.epoch = 5), "the chat window changed");
        assert!(!changed(&|i| i.sender = Sender::User(8)), "another person");
        assert!(!changed(&|i| i.duration = 2));
        assert!(!changed(&|i| i.delete_all = false));
        assert!(!changed(&|i| i.status = MemberStatus::Banned { until: 0 }), "their status changed");
        assert!(!changed(&|i| i.permissions = json!({"can_send_polls": false})));
    }

    #[test]
    fn report_clicks_must_answer_the_question_on_screen() {
        let options = ReportPhase::Options {
            title: "Why?".into(),
            options: vec![ReportOption { id: "YQ==".into(), text: "Spam".into() }],
        };
        assert!(report_choice_valid(&options, "", "YQ=="));
        assert!(!report_choice_valid(&options, "", "Yg=="), "a reason that wasn't offered");
        assert!(!report_choice_valid(&options, "", ""), "a leftover Continue click");
        assert!(report_choice_valid(&ReportPhase::Confirm, "", ""));
        assert!(!report_choice_valid(&ReportPhase::Confirm, "", "YQ=="));
        let text = ReportPhase::Text { optional: true };
        assert!(report_choice_valid(&text, "Yg==", "Yg=="));
        assert!(!report_choice_valid(&text, "Yg==", "YQ=="), "a leftover reason click");
        assert!(!report_choice_valid(&ReportPhase::Checking, "", ""));
        assert!(!report_choice_valid(&ReportPhase::Unavailable, "", ""));
    }

    #[test]
    fn demo_answers_every_request() {
        let requests = [
            log_request(30, LogFilter::All, 0),
            log_request(20, LogFilter::Restrictions, 0),
            member_request(20, Sender::User(4)),
            json!({"@type": "getChat", "chat_id": 20}),
        ];
        for request in requests {
            let (answer, _) = crate::demo_ext::handle(&request).unwrap_or_else(|| panic!("no demo answer for {}", request["@type"]));
            assert_ne!(answer["@type"], "error", "{request} was refused: {answer}");
        }
        let (log, _) = crate::demo_ext::handle(&log_request(30, LogFilter::All, 0)).unwrap();
        let entries = parse_events(&log, &|_| "Someone".into());
        assert!(!entries.is_empty());
        let (page, _) = crate::demo_ext::handle(&log_request(30, LogFilter::All, entries.last().unwrap().id)).unwrap();
        assert!(parse_events(&page, &|_| String::new()).is_empty(), "paging past the end returns nothing");
    }
}
