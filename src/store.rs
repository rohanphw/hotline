//! Client-side state. TDLib JSON is parsed once, here, into compact structs so
//! rendering never walks JSON or allocates strings per frame.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{ListAlignment, ListState, SharedString, px};
use serde_json::{Value, json};

use crate::td::Td;

pub mod downloads;

// ---------------------------------------------------------------------------
// JSON helpers
// ---------------------------------------------------------------------------

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// TDLib encodes int64 as strings and int53 as numbers; accept both.
fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn boolean(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

/// TDLib's `mute_for` is remaining seconds and never ticks down on its own.
/// Store the absolute expiry. Zero and below stay unmuted. Addition saturates.
fn mute_expiry(seconds: i64, now: i64) -> i64 {
    if seconds <= 0 { 0 } else { now.saturating_add(seconds) }
}

fn still_muted(until: i64, now: i64) -> bool {
    until > now
}

fn present(v: &Value) -> bool {
    v.is_object()
}

/// A message waiting to be sent (`message.scheduling_state` is an object).
fn scheduled(v: &Value) -> bool {
    present(&v["scheduling_state"])
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum Auth {
    Starting,
    WaitParameters,
    WaitPhone,
    WaitCode { phone: SharedString, via: SharedString, can_resend: bool },
    WaitPassword { hint: SharedString, can_recover: bool },
    WaitQr { link: SharedString },
    WaitEmailAddress,
    WaitEmailCode { pattern: SharedString },
    WaitRegistration,
    Unsupported(SharedString),
    Ready,
    LoggingOut,
    Closed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Connection {
    WaitingForNetwork,
    Connecting,
    Updating,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ListKey {
    Main,
    Archive,
    Folder(i32),
}

impl ListKey {
    fn parse(v: &Value) -> Option<ListKey> {
        match st(&v["@type"]) {
            "chatListMain" => Some(ListKey::Main),
            "chatListArchive" => Some(ListKey::Archive),
            "chatListFolder" => Some(ListKey::Folder(int(&v["chat_folder_id"]) as i32)),
            _ => None,
        }
    }

    pub fn to_json(self) -> Value {
        match self {
            ListKey::Main => json!({"@type": "chatListMain"}),
            ListKey::Archive => json!({"@type": "chatListArchive"}),
            ListKey::Folder(id) => json!({"@type": "chatListFolder", "chat_folder_id": id}),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub id: i32,
    pub name: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Unknown,
    Online,
    Offline(i64),
    Recently,
    LastWeek,
    LastMonth,
}

#[derive(Clone, Debug)]
pub struct User {
    pub first_name: SharedString,
    pub last_name: SharedString,
    pub name: SharedString,
    pub username: SharedString,
    pub phone: SharedString,
    pub photo: Option<i32>,
    pub accent: i32,
    pub status: Status,
    pub is_bot: bool,
    /// TDLib `user.is_contact`.
    pub is_contact: bool,
    pub is_deleted: bool,
    pub premium: bool,
    pub verified: bool,
    pub emoji_status: EmojiStatus,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EmojiStatus {
    id: i64,
    expires: i64,
}

impl EmojiStatus {
    pub fn active(self, now: i64) -> Option<i64> {
        (self.id != 0 && (self.expires == 0 || now < self.expires)).then_some(self.id)
    }

    /// Unix time a temporary status ends; 0 while it lasts until changed.
    pub fn expires(self) -> i64 {
        self.expires
    }
}

#[derive(Clone, Copy, Default)]
pub struct NameBadges {
    pub premium: bool,
    pub verified: bool,
    pub status: EmojiStatus,
}

impl User {
    pub fn badges(&self) -> NameBadges {
        NameBadges { premium: self.premium, verified: self.verified, status: self.emoji_status }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatKind {
    Private { user_id: i64 },
    Secret { user_id: i64 },
    BasicGroup { id: i64 },
    Supergroup { id: i64 },
    Channel { id: i64 },
}

/// Our standing in a group or channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Membership {
    Creator { is_member: bool },
    Admin { can_post: bool, can_pin: bool, can_delete: bool, can_restrict: bool },
    Member,
    Restricted { is_member: bool, until: i32, can_send: bool, can_pin: bool },
    Left,
    Banned { until: i32 },
}

impl Membership {
    fn parse(v: &Value, channel: bool) -> Membership {
        match st(&v["@type"]) {
            "chatMemberStatusCreator" => Membership::Creator { is_member: boolean(&v["is_member"]) },
            "chatMemberStatusAdministrator" => {
                let rights = &v["rights"];
                Membership::Admin {
                    can_post: !channel || boolean(&rights["can_post_messages"]),
                    can_pin: boolean(&rights[if channel { "can_edit_messages" } else { "can_pin_messages" }]),
                    can_delete: boolean(&rights["can_delete_messages"]),
                    can_restrict: boolean(&rights["can_restrict_members"]),
                }
            }
            "chatMemberStatusRestricted" => Membership::Restricted {
                is_member: boolean(&v["is_member"]),
                until: int(&v["restricted_until_date"]) as i32,
                can_send: boolean(&v["permissions"]["can_send_basic_messages"]),
                can_pin: boolean(&v["permissions"]["can_pin_messages"]),
            },
            "chatMemberStatusLeft" => Membership::Left,
            "chatMemberStatusBanned" => Membership::Banned { until: int(&v["banned_until_date"]) as i32 },
            // Members, and anything a newer TDLib adds.
            _ => Membership::Member,
        }
    }
}

/// Whether a member status allows starting and managing video chats.
fn manages_video_chats(status: &Value) -> bool {
    match st(&status["@type"]) {
        "chatMemberStatusCreator" => true,
        "chatMemberStatusAdministrator" => boolean(&status["rights"]["can_manage_video_chats"]),
        _ => false,
    }
}

/// What is known about a basic group, supergroup or channel beyond its chat.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub status: Membership,
    /// False for a basic group that was upgraded to a supergroup.
    pub active: bool,
    /// Supergroup a deactivated basic group was upgraded to, or 0.
    pub upgraded_to: i64,
    /// Has a public username, so anyone may open and join it.
    pub public: bool,
    pub join_by_request: bool,
    /// Only members may write, even in a channel's discussion group.
    pub join_to_send: bool,
    /// We may start and manage video chats (owner, or an admin with that right).
    pub manage_video_chats: bool,
}

impl Default for Group {
    fn default() -> Self {
        Group { status: Membership::Member, active: true, upgraded_to: 0, public: false, join_by_request: false, join_to_send: true, manage_video_chats: false }
    }
}

/// The default member permissions of a chat that the conversation cares about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions {
    pub send: bool,
    pub pin: bool,
}

impl Default for Permissions {
    fn default() -> Self {
        Permissions { send: true, pin: true }
    }
}

impl Permissions {
    fn parse(v: &Value) -> Permissions {
        if !present(v) {
            return Permissions::default();
        }
        Permissions { send: boolean(&v["can_send_basic_messages"]), pin: boolean(&v["can_pin_messages"]) }
    }
}

#[derive(Clone, Copy, Debug)]
struct Position {
    list: ListKey,
    order: i64,
    pinned: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Private,
    Group,
    Channel,
}

#[derive(Clone, Debug)]
pub struct SidebarMedia {
    pub thumbnail: i32,
    pub local_only: i32,
    pub mini: Option<Arc<gpui::Image>>,
}

#[derive(Clone, Debug)]
pub struct Chat {
    pub id: i64,
    pub title: SharedString,
    pub kind: ChatKind,
    emoji_status: EmojiStatus,
    pub photo: Option<i32>,
    pub accent: i32,
    positions: Vec<Position>,
    pub unread: i32,
    pub mentions: i32,
    /// Our messages with reactions we haven't seen yet.
    pub unread_reactions: i32,
    pub marked_unread: bool,
    /// Unix time when this chat's own mute ends. `0` is unmuted. Ignored while
    /// `use_default_mute` is set; the scope expiry applies instead.
    mute_for: i64,
    use_default_mute: bool,
    pub last_read_inbox: i64,
    pub last_read_outbox: i64,
    pub last: Option<Message>,
    /// One-line preview of the last message, precomputed.
    pub preview: SharedString,
    /// Sender prefix for the preview ("You", "Alice"), if it should be shown.
    pub preview_sender: SharedString,
    pub preview_media: Option<SidebarMedia>,
    pub draft: RichText,
    /// The group's video chat (group call id), or 0 when there is none.
    pub video_chat: i32,
    /// Someone is in the video chat right now.
    pub video_chat_live: bool,
    pub permissions: Permissions,
    /// Forwarding and copying out of this chat is switched off.
    pub protected: bool,
}

impl Chat {
    pub fn is_pinned(&self, list: ListKey) -> bool {
        self.positions.iter().any(|p| p.list == list && p.pinned)
    }

    /// The chat still has a position in `list`. Independent of which list is open.
    pub fn in_list(&self, list: ListKey) -> bool {
        self.positions.iter().any(|p| p.list == list)
    }

    pub fn scope(&self) -> Scope {
        match self.kind {
            ChatKind::Private { .. } | ChatKind::Secret { .. } => Scope::Private,
            ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. } => Scope::Group,
            ChatKind::Channel { .. } => Scope::Channel,
        }
    }

    pub fn is_group(&self) -> bool {
        self.scope() == Scope::Group
    }

    pub fn is_channel(&self) -> bool {
        self.scope() == Scope::Channel
    }

    pub fn user_id(&self) -> Option<i64> {
        match self.kind {
            ChatKind::Private { user_id } | ChatKind::Secret { user_id } => Some(user_id),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sender {
    User(i64),
    Chat(i64),
}

impl Sender {
    fn parse(v: &Value) -> Sender {
        match st(&v["@type"]) {
            "messageSenderChat" => Sender::Chat(int(&v["chat_id"])),
            _ => Sender::User(int(&v["user_id"])),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sending {
    Sent,
    Pending,
    Failed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Entity {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Pre,
    Spoiler,
    Quote,
    DateTime(Value),
    /// Clickable; the string is the URL to open.
    Link(SharedString),
    /// Highlighted but not a URL (hashtags, bot commands).
    Accent,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RichText {
    pub text: SharedString,
    /// UTF-8 byte ranges, sorted by start.
    pub entities: Vec<(Range<usize>, Entity)>,
    /// Custom emoji drawn over their placeholder emoji: byte range and id.
    pub custom_emoji: Vec<(Range<usize>, i64)>,
}

impl RichText {
    pub fn plain(text: impl Into<SharedString>) -> Self {
        RichText { text: text.into(), entities: Vec::new(), custom_emoji: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Inline code a click copies, as whole entities. Code that is also a
    /// link keeps the link's click, and code under a spoiler stays hidden.
    pub fn code_spans(&self) -> Vec<Range<usize>> {
        self.entities
            .iter()
            .filter(|(_, entity)| *entity == Entity::Code)
            .map(|(range, _)| range.clone())
            .filter(|code| {
                !self.entities.iter().any(|(range, entity)| {
                    matches!(entity, Entity::Link(_) | Entity::Spoiler | Entity::Pre) && range.start < code.end && code.start < range.end
                })
            })
            .collect()
    }

    /// Rebuild Telegram markdown from the entities, for editing a sent message.
    pub fn to_markdown(&self) -> RichText {
        // (byte offset, is_close, order, marker)
        let mut inserts: Vec<(usize, bool, usize, String)> = Vec::new();
        // Styles markdown cannot spell stay entities of the composer.
        let mut carried: Vec<(Range<usize>, Entity)> = Vec::new();
        for (order, (range, entity)) in self.entities.iter().enumerate() {
            let slice = &self.text[range.clone()];
            let (open, close) = match entity {
                Entity::Underline | Entity::Quote => {
                    carried.push((range.clone(), entity.clone()));
                    continue;
                }
                Entity::Bold => ("**".to_string(), "**".to_string()),
                Entity::Italic => ("__".to_string(), "__".to_string()),
                Entity::Strike => ("~~".to_string(), "~~".to_string()),
                Entity::Spoiler => ("||".to_string(), "||".to_string()),
                Entity::Code => ("`".to_string(), "`".to_string()),
                Entity::Pre => ("```\n".to_string(), "\n```".to_string()),
                // Bare URLs, mentions, e-mails and phones are re-detected by Telegram.
                Entity::Link(url)
                    if url.as_ref() != slice
                        && url.strip_prefix("https://") != Some(slice)
                        && !url.starts_with("mailto:")
                        && !url.starts_with("tel:")
                        && !slice.starts_with('@') =>
                {
                    ("[".to_string(), format!("]({url})"))
                }
                _ => continue,
            };
            inserts.push((range.start, false, order, open));
            inserts.push((range.end, true, order, close));
        }
        // Apply from the end so earlier offsets stay valid. At the same offset,
        // closers go before openers, and nested pairs close in reverse order.
        inserts.sort_by(|a, b| {
            b.0.cmp(&a.0).then_with(|| match (a.1, b.1) {
                (false, true) => std::cmp::Ordering::Less,
                (true, false) => std::cmp::Ordering::Greater,
                (true, true) => a.2.cmp(&b.2),
                (false, false) => b.2.cmp(&a.2),
            })
        });
        // A marker opening at a carried style's start goes inside it, one
        // closing at its end too, so nested styles stay nested.
        let shift = |at: usize, inserts: &[(usize, bool, usize, String)]| -> usize {
            at + inserts.iter().filter(|(offset, close, _, _)| *offset < at || (*offset == at && *close)).map(|(_, _, _, m)| m.len()).sum::<usize>()
        };
        let entities = carried
            .into_iter()
            .map(|(range, entity)| (shift(range.start, &inserts)..shift(range.end, &inserts), entity))
            .collect();
        let mut out = self.text.to_string();
        let mut custom_emoji = self.custom_emoji.clone();
        for (offset, _, _, marker) in inserts {
            out.insert_str(offset, &marker);
            custom_emoji.retain_mut(|(span, _)| {
                if span.start >= offset {
                    span.start += marker.len();
                    span.end += marker.len();
                    true
                } else {
                    span.end <= offset
                }
            });
        }
        RichText { custom_emoji, entities, ..RichText::plain(out) }
    }

    pub fn parse(v: &Value) -> RichText {
        let text = st(&v["text"]);
        let Some(raw) = v["entities"].as_array().filter(|a| !a.is_empty()) else {
            return RichText::plain(text.to_string());
        };

        // TDLib offsets are UTF-16 code units; build a lookup to UTF-8 bytes.
        let mut utf16_to_utf8 = Vec::with_capacity(text.len() + 1);
        for (byte_ix, ch) in text.char_indices() {
            for _ in 0..ch.len_utf16() {
                utf16_to_utf8.push(byte_ix);
            }
        }
        utf16_to_utf8.push(text.len());
        let at = |utf16: usize| utf16_to_utf8[utf16.min(utf16_to_utf8.len() - 1)];

        let mut entities = Vec::with_capacity(raw.len());
        let mut custom_emoji = Vec::new();
        for e in raw {
            let start = at(int(&e["offset"]).max(0) as usize);
            let end = at((int(&e["offset"]) + int(&e["length"])).max(0) as usize);
            if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                continue;
            }
            let slice = &text[start..end];
            let kind = match st(&e["type"]["@type"]) {
                "textEntityTypeDateTime" => Entity::DateTime(e["type"].clone()),
                "textEntityTypeBold" => Entity::Bold,
                "textEntityTypeItalic" => Entity::Italic,
                "textEntityTypeUnderline" => Entity::Underline,
                "textEntityTypeStrikethrough" => Entity::Strike,
                "textEntityTypeCode" => Entity::Code,
                "textEntityTypePre" | "textEntityTypePreCode" => Entity::Pre,
                "textEntityTypeSpoiler" => Entity::Spoiler,
                "textEntityTypeBlockQuote" | "textEntityTypeExpandableBlockQuote" => Entity::Quote,
                "textEntityTypeTextUrl" => Entity::Link(st(&e["type"]["url"]).to_string().into()),
                "textEntityTypeUrl" => {
                    let url = if slice.contains("://") {
                        slice.to_string()
                    } else {
                        format!("https://{slice}")
                    };
                    Entity::Link(url.into())
                }
                "textEntityTypeEmailAddress" => Entity::Link(format!("mailto:{slice}").into()),
                "textEntityTypePhoneNumber" => Entity::Link(format!("tel:{slice}").into()),
                "textEntityTypeMention" => {
                    Entity::Link(format!("https://t.me/{}", slice.trim_start_matches('@')).into())
                }
                // A mention of someone without a username.
                "textEntityTypeMentionName" => {
                    Entity::Link(format!("tg://user?id={}", int(&e["type"]["user_id"])).into())
                }
                "textEntityTypeHashtag"
                | "textEntityTypeCashtag"
                | "textEntityTypeBotCommand" => Entity::Accent,
                "textEntityTypeCustomEmoji" => {
                    custom_emoji.push((start..end, int(&e["type"]["custom_emoji_id"])));
                    continue;
                }
                _ => continue,
            };
            entities.push((start..end, kind));
        }
        entities.sort_by_key(|(range, _)| range.start);
        custom_emoji.sort_by_key(|(range, _)| range.start);
        RichText { text: text.to_string().into(), entities, custom_emoji }
    }
}

/// A file part-way downloaded.
#[derive(Clone, Debug, Default)]
pub struct Partial {
    pub path: SharedString,
    /// Full size in bytes (0 if unknown).
    pub size: i64,
    pub ranges: crate::media::playback::stream::Ranges,
}

#[derive(Clone, Debug)]
pub struct Picture {
    pub file: i32,
    pub width: f32,
    pub height: f32,
    /// A photo sent without dimensions can be measured once its download completes.
    pub local_size: Option<Arc<std::sync::OnceLock<(f32, f32)>>>,
    /// Tiny inline JPEG shown while the real file downloads.
    pub mini: Option<Arc<gpui::Image>>,
}

/// A sticker that moves: TGS or WebM, or an MP4 played as one.
#[derive(Clone, Debug, PartialEq)]
pub struct Animated {
    pub kind: crate::media::anim::Kind,
    pub file: i32,
    pub width: f32,
    pub height: f32,
}

/// What a message effect looks like: a small icon by the time, and the
/// animation played over the message.
#[derive(Clone, Debug, Default)]
pub struct Effect {
    pub premium: bool,
    pub emoji: SharedString,
    /// Still picture of the icon (a WebP sticker or a thumbnail), or 0.
    pub icon: i32,
    pub animation: Option<Animated>,
}

/// "https://www.example.com/a/b" → "example.com".
fn host_of(url: &str) -> &str {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

/// The `linkPreviewOptions` a text message was sent with; Null otherwise.
fn link_options(content: &Value) -> Value {
    let options = &content["link_preview_options"];
    if st(&content["@type"]) == "messageText" && st(&options["@type"]) == "linkPreviewOptions" {
        options.clone()
    } else {
        Value::Null
    }
}

/// The card Telegram builds for a link in a message: site, title,
/// description and, when the page has one, its preview image.
#[derive(Clone, Debug)]
pub struct LinkPreview {
    pub url: SharedString,
    pub site: SharedString,
    pub title: SharedString,
    pub description: SharedString,
    pub picture: Option<Picture>,
    /// Show the image full width under the text rather than as a thumbnail.
    pub large: bool,
}

#[derive(Clone, Debug)]
pub struct PollOption {
    pub text: SharedString,
    pub percent: i32,
    pub chosen: bool,
    /// TDLib is still sending our vote for this option.
    pub choosing: bool,
}

#[derive(Clone, Debug)]
pub enum Content {
    Text(RichText),
    Photo { picture: Option<Picture>, caption: RichText },
    /// `streaming`: laid out so it can play while downloading. `size` in bytes.
    Video { thumb: Option<Picture>, file: i32, duration: i32, gif: bool, caption: RichText, streaming: bool, size: i64 },
    /// Round video message. `viewed` is false until it has been played.
    VideoNote { thumb: Option<Picture>, file: i32, duration: i32, viewed: bool },
    /// `animated`: the moving sticker, when it is one (`picture` is then its still thumbnail).
    Sticker { picture: Option<Picture>, emoji: SharedString, animated: Option<Animated> },
    Document { name: SharedString, size: i64, file: i32, caption: RichText },
    Audio {
        title: SharedString,
        performer: SharedString,
        duration: i32,
        file: i32,
        caption: RichText,
        /// Album cover, when the file has one.
        cover: Option<Picture>,
        size: i64,
    },
    /// `waveform` is the loudness outline (values 0..=31); `listened` is
    /// false until the message has been played.
    Voice {
        duration: i32,
        file: i32,
        caption: RichText,
        transcript: SharedString,
        transcribing: bool,
        waveform: Arc<[u8]>,
        listened: bool,
    },
    Location(crate::location::Place),
    Contact { name: SharedString, phone: SharedString },
    Poll {
        question: SharedString,
        options: Vec<PollOption>,
        voters: i32,
        closed: bool,
        /// Several options can be chosen, then submitted together.
        multiple: bool,
        /// A vote can be taken back.
        revoting: bool,
        /// Percentages are known to us.
        results: bool,
        members_only: bool,
    },
    Call { video: bool, duration: i32, missed: bool },
    /// Centered system line ("Alice joined the group").
    Service(SharedString),
    Unsupported(SharedString),
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub message_id: i64,
    pub same_chat: bool,
    /// Quote text, when TDLib includes it inline. Takes precedence over the caption.
    pub quote: SharedString,
    pub origin: SharedString,
    /// Small thumbnail from `reply_to.content` when the original is not loaded.
    /// Absent for spoilers, secret items and types with nothing to crop.
    pub thumb: Option<SidebarMedia>,
    /// Caption, or the type label when there is no caption, for `thumb`.
    pub summary: SharedString,
    /// `preview_text` of `reply_to.content`, used when the thumbnail is not shown.
    pub fallback: SharedString,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ReactionKind {
    Emoji(SharedString),
    Custom(i64),
    Paid,
}

impl ReactionKind {
    pub fn parse(v: &Value) -> Option<Self> {
        match st(&v["@type"]) {
            "reactionTypeEmoji" if !st(&v["emoji"]).is_empty() => Some(Self::Emoji(st(&v["emoji"]).to_owned().into())),
            "reactionTypeCustomEmoji" if int(&v["custom_emoji_id"]) != 0 => Some(Self::Custom(int(&v["custom_emoji_id"]))),
            "reactionTypePaid" => Some(Self::Paid),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Reaction {
    pub kind: ReactionKind,
    pub count: i32,
    pub chosen: bool,
    pub recent: Vec<Sender>,
}

/// Where a forwarded message came from, when it can be opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Unknown,
    User(i64),
    /// A channel post (message id) or a chat (message id 0).
    Chat(i64, i64),
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: i64,
    pub chat_id: i64,
    pub sender: Sender,
    pub outgoing: bool,
    pub date: i64,
    pub edited: bool,
    pub channel_post: bool,
    pub content: Content,
    pub preview: Option<Arc<LinkPreview>>,
    /// A text message's `linkPreviewOptions` as sent, or Null for
    /// Telegram's defaults; an edit keeps them.
    pub link_options: Value,
    pub reply: Option<Reply>,
    pub forwarded_from: SharedString,
    pub forward_origin: Origin,
    pub reactions: Vec<Reaction>,
    pub can_get_added_reactions: bool,
    pub views: i32,
    pub sending: Sending,
    pub can_resend: bool,
    /// Mentions us (or replies to us) and hasn't been read yet.
    pub mention: bool,
    /// Author's name on a signed channel post.
    pub signature: SharedString,
    /// Album the message was sent in (`media_album_id`), or 0.
    pub album: i64,
    pub pinned: bool,
    /// The sender's tag in this group ("admin", a custom title), if any.
    pub tag: SharedString,
    /// Replies in the message's thread: the comments of a channel post.
    pub replies: Option<i32>,
    /// Thread this message belongs to in a discussion group, or 0.
    pub thread_id: i64,
    /// Forum topic this message belongs to, or 0 outside forums.
    pub topic: i32,
    /// For "pinned a message" service lines: the message that was pinned.
    pub pin_target: i64,
    /// Saving and forwarding this message is allowed.
    pub can_be_saved: bool,
    /// Message effect shown with it (`getMessageEffect`), or 0.
    pub effect_id: i64,
    /// A single emoji Telegram has an animation for: drawn big and moving.
    pub big_emoji: Option<Animated>,
    /// The caption sits above the media rather than below it.
    pub caption_above: bool,
    /// Sidebar-sized thumbnail. None for spoilers, secret items and plain text.
    pub thumb: Option<SidebarMedia>,
}

impl Message {
    pub fn resend_request(&self) -> Option<Value> {
        self.can_resend.then(|| json!({
            "@type": "resendMessages", "chat_id": self.chat_id, "message_ids": [self.id],
            "quote": null, "paid_message_star_count": 0,
        }))
    }

    pub fn is_service(&self) -> bool {
        matches!(self.content, Content::Service(_))
    }

    /// An open poll we haven't answered: `Some(multiple choice)`. A vote in
    /// place or on its way makes the poll read-only.
    pub fn poll_votable(&self) -> Option<bool> {
        match &self.content {
            Content::Poll { options, closed: false, multiple, .. }
                if self.sending == Sending::Sent && !options.iter().any(|o| o.chosen || o.choosing) =>
            {
                Some(*multiple)
            }
            _ => None,
        }
    }

    /// Our vote on this poll can be taken back.
    pub fn poll_retractable(&self) -> bool {
        match &self.content {
            Content::Poll { options, closed: false, revoting: true, .. } => {
                self.sending == Sending::Sent
                    && options.iter().any(|o| o.chosen)
                    && !options.iter().any(|o| o.choosing)
            }
            _ => false,
        }
    }

    /// The text a user would expect "Copy" to put on the clipboard.
    pub fn copy_text(&self) -> SharedString {
        match &self.content {
            Content::Text(text) => text.text.clone(),
            Content::Photo { caption, .. }
            | Content::Video { caption, .. }
            | Content::Document { caption, .. }
            | Content::Audio { caption, .. }
            | Content::Voice { caption, .. } => caption.text.clone(),
            Content::Service(text) => text.clone(),
            Content::Poll { question, .. } => question.clone(),
            Content::Contact { name, phone } => format!("{name} {phone}").into(),
            _ => SharedString::default(),
        }
    }

    /// The inline code at `span`, if the message still reads `text` and still
    /// has that code in it.
    pub fn code_slice(&self, text: &str, span: &Range<usize>) -> Option<&str> {
        let rich = match &self.content {
            Content::Text(rich) => rich,
            Content::Photo { caption, .. }
            | Content::Video { caption, .. }
            | Content::Document { caption, .. }
            | Content::Audio { caption, .. }
            | Content::Voice { caption, .. } => caption,
            _ => return None,
        };
        if rich.text.as_ref() != text || !rich.code_spans().contains(span) {
            return None;
        }
        rich.text.get(span.clone())
    }

    pub fn is_text(&self) -> bool {
        matches!(self.content, Content::Text(_))
    }

    /// Whether the message has words the composer can edit: its text, or the
    /// caption of its media.
    pub fn can_edit_text(&self) -> bool {
        matches!(
            self.content,
            Content::Text(_)
                | Content::Photo { .. }
                | Content::Video { .. }
                | Content::Document { .. }
                | Content::Audio { .. }
                | Content::Voice { .. }
        )
    }

    /// Message text as editable markdown (formatting turned back into syntax).
    pub fn markdown_source(&self) -> RichText {
        match &self.content {
            Content::Text(text) => text.to_markdown(),
            Content::Photo { caption, .. }
            | Content::Video { caption, .. }
            | Content::Document { caption, .. }
            | Content::Audio { caption, .. }
            | Content::Voice { caption, .. } => caption.to_markdown(),
            _ => RichText::plain(self.copy_text().to_string()),
        }
    }

    /// The request that puts `text` (a `formattedText`) in place of this
    /// message's text, or of its caption where it stays. None when there is
    /// nothing to edit, or a text message would be left empty.
    pub fn edit_request(&self, text: Value) -> Option<Value> {
        if !self.can_edit_text() {
            return None;
        }
        if !self.is_text() {
            return Some(json!({
                "@type": "editMessageCaption", "chat_id": self.chat_id, "message_id": self.id,
                "caption": text, "show_caption_above_media": self.caption_above,
            }));
        }
        if st(&text["text"]).trim().is_empty() {
            return None;
        }
        Some(json!({
            "@type": "editMessageText", "chat_id": self.chat_id, "message_id": self.id,
            "input_message_content": {"@type": "inputMessageText", "text": text, "clear_draft": false},
        }))
    }
}

/// A comment thread shown in place of its discussion group's history.
#[derive(Clone, Debug)]
pub struct Thread {
    /// Thread id: the root message in the discussion group.
    pub thread_id: i64,
    /// The channel and post the comments belong to.
    pub channel_id: i64,
    pub post_id: i64,
    /// Oldest reply loaded so far, to page further back from; 0 before the first page.
    pub oldest: i64,
    /// The post itself (several messages for an album). It heads the thread
    /// and is not part of the thread's history, so it is kept here.
    pub root: Vec<Message>,
    /// Set (to the topic id) when this is a forum topic rather than a comment
    /// thread; `thread_id` then holds the same id and the channel fields are 0.
    pub topic: i32,
    /// For a topic: the newest message of it already read.
    pub last_read: i64,
}

impl Thread {
    /// One topic of a forum, shown in place of the forum's topic list.
    pub fn topic(topic: i32, last_read: i64) -> Thread {
        Thread { thread_id: topic as i64, channel_id: 0, post_id: 0, oldest: 0, root: Vec::new(), topic, last_read }
    }

    /// Whether a message belongs in this thread. In a forum, a message
    /// that names no topic is in General (topic 1).
    pub fn holds(&self, message: &Message) -> bool {
        match self.topic {
            0 => message.thread_id == self.thread_id,
            1 => message.topic <= 1,
            topic => message.topic == topic,
        }
    }
}

/// The chat currently on screen.
pub struct OpenChat {
    pub chat_id: i64,
    /// Ascending by id (TDLib ids are chronological within a chat).
    pub messages: Vec<Message>,
    pub list: ListState,
    pub loading_older: bool,
    pub reached_top: bool,
    /// The loaded messages reach the newest one. False after jumping to an
    /// old message: newer history is then paged in on scroll.
    pub at_tail: bool,
    pub loading_newer: bool,
    /// Set when this shows one comment thread rather than the whole chat.
    pub thread: Option<Thread>,
    /// A forum whose list of topics is showing: its messages are never shown
    /// (or read) all mixed together.
    pub topic_list: bool,
    /// Identifies the loaded window: changes whenever the messages are
    /// replaced or reset, and differs for every chat or thread opened. A
    /// history request remembers it and its answer is dropped if it moved on.
    pub epoch: u64,
}

impl OpenChat {
    fn new(chat_id: i64, thread: Option<Thread>, epoch: u64) -> Self {
        OpenChat {
            epoch,
            chat_id,
            messages: Vec::new(),
            list: ListState::new(0, ListAlignment::Bottom, px(1200.)),
            loading_older: false,
            reached_top: false,
            at_tail: true,
            loading_newer: false,
            thread,
            topic_list: false,
        }
    }

    pub fn watching(&self, chat_id: i64, topic: i32) -> bool {
        self.chat_id == chat_id && !self.topic_list && self.at_tail && self.thread.as_ref().map_or(0, |t| t.topic) == topic
    }

    /// Whether a message that just arrived belongs in what is shown.
    fn accepts(&self, message: &Message) -> bool {
        self.chat_id == message.chat_id
            && self.at_tail
            && !self.topic_list
            && self.thread.as_ref().is_none_or(|t| t.holds(message))
    }

    pub fn index_of(&self, message_id: i64) -> Option<usize> {
        self.messages.binary_search_by_key(&message_id, |m| m.id).ok()
    }
}

/// A group's video chat, as far as TDLib has told us about it.
#[derive(Clone, Debug, Default)]
pub struct GroupCall {
    pub title: SharedString,
    pub active: bool,
    /// The connection was lost on Telegram's side; join again with a new payload.
    pub need_rejoin: bool,
    pub participant_count: i32,
    pub can_enable_video: bool,
    /// A broadcast fed from streaming software rather than participants.
    pub rtmp: bool,
    /// We may end the call and rename it.
    pub can_be_managed: bool,
    /// Seconds the ongoing recording has run when TDLib last reported; 0 when not recording.
    pub record_duration: i32,
    /// The ongoing recording includes video.
    pub video_recorded: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParticipantVideo {
    pub endpoint: String,
    /// (semantics, source ids) groups describing the video streams.
    pub groups: Vec<(String, Vec<u32>)>,
    pub paused: bool,
}

#[derive(Clone, Debug)]
pub struct Participant {
    pub id: Sender,
    pub audio_source: u32,
    pub video: Option<ParticipantVideo>,
    /// The screen or window they are sharing.
    pub screen: Option<ParticipantVideo>,
    pub is_me: bool,
    pub speaking: bool,
    pub muted: bool,
    /// Whether we may unmute ourselves (false when an admin muted us).
    pub can_unmute_self: bool,
    /// Asked to speak while muted by an admin.
    pub hand_raised: bool,
    /// We, as an admin, may let them speak.
    pub can_be_unmuted_for_all: bool,
    /// TDLib's sort key; larger comes first.
    order: String,
}

/// Where a one-to-one call is in its life, as reported by TDLib.
#[derive(Clone, Debug, PartialEq)]
pub enum CallState {
    /// Waiting for the other side to answer. `received` means their device is ringing.
    Pending { received: bool },
    ExchangingKeys,
    /// Keys agreed; media can flow.
    Ready,
    HangingUp,
    Ended(CallEnd),
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallEnd {
    HungUp,
    Declined,
    Missed,
    Disconnected,
    Failed(SharedString),
}

#[derive(Clone, Debug)]
pub struct Call {
    pub id: i32,
    pub user_id: i64,
    pub outgoing: bool,
    /// Whether the call was started as a video call.
    pub video: bool,
    pub state: CallState,
    /// The raw `callStateReady` object: servers, key and settings for the media engine.
    pub ready: Option<Value>,
    /// Four emoji both sides can compare to verify the encryption key.
    pub emojis: Vec<SharedString>,
}

impl Call {
    pub fn is_ringing(&self) -> bool {
        !self.outgoing && matches!(self.state, CallState::Pending { .. })
    }

    pub fn is_over(&self) -> bool {
        matches!(self.state, CallState::HangingUp | CallState::Ended(_))
    }
}

#[derive(Default)]
pub struct Changes {
    /// Something visible changed; the UI should repaint.
    pub repaint: bool,
    /// A typing indicator was added and needs a timer to expire it.
    pub typing: bool,
    /// Incoming messages worth a system notification.
    pub notify: Vec<(i64, i32, i64, bool, SharedString)>,
    /// The current call appeared or changed state.
    pub call: bool,
    /// Calls that arrived while another one is in progress; the UI declines them.
    pub busy_calls: Vec<i32>,
    /// Signalling data from the other side, for the media engine.
    pub signaling: Vec<(i32, Vec<u8>)>,
    /// Group calls whose state or participants changed.
    pub group_calls: Vec<i32>,
}

#[derive(Clone, Debug, Default)]
pub struct BotInfo {
    pub commands: Vec<(String, String)>,
    pub menu: Option<(String, String)>,
}

pub struct Store {
    pub td: Arc<Td>,
    pub auth: Auth,
    pub connection: Connection,
    pub me: i64,
    pub quote_limit: usize,
    pub users: HashMap<i64, User>,
    pub bot_info: HashMap<i64, BotInfo>,
    pub inline_keyboards: HashMap<(i64, i64), Value>,
    pub reply_keyboards: HashMap<i64, (i64, Value)>,
    // TDLib can select a keyboard before its message is loaded.
    reply_markup_ids: HashMap<i64, i64>,
    pub chats: HashMap<i64, Chat>,
    pub member_counts: HashMap<i64, i32>,
    /// Membership and settings, keyed like `member_counts`.
    pub groups: HashMap<i64, Group>,
    /// Chat id -> members online right now (only reported for open chats).
    pub online_counts: HashMap<i64, i32>,
    /// Supergroup/channel ids Telegram has verified.
    pub verified_groups: HashSet<i64>,
    /// Custom emoji id -> image file, for Premium reactions.
    custom_emoji: HashMap<i64, i32>,
    /// Custom emoji that move, by id.
    custom_emoji_animated: HashMap<i64, Animated>,
    /// Message effects by id, once fetched.
    pub effects: HashMap<i64, Effect>,
    pub available_effects: Vec<i64>,
    /// The account's quick reaction (`updateDefaultReactionType`).
    pub default_reaction: Option<ReactionKind>,
    /// Emoji usable as reactions at all (`updateActiveEmojiReactions`).
    pub active_reactions: Vec<SharedString>,
    wanted_effects: Vec<i64>,
    requested_effects: HashSet<i64>,
    wanted_custom_emoji: Vec<i64>,
    requested_custom_emoji: HashSet<i64>,
    /// Supergroup/channel id -> whether we may post there (owner or admin).
    pub can_post: HashMap<i64, bool>,
    pub folders: Vec<Folder>,
    files: HashMap<i32, SharedString>,
    /// How far along each running download is, 0 to 1.
    download_progress: HashMap<i32, f32>,
    /// Downloads in progress: the partial file and which bytes of it are
    /// written, for playing videos as they arrive.
    partial: HashMap<i32, Partial>,
    requested_files: RefCell<HashSet<i32>>,
    /// Downloads listed in Settings, and which message media rules hold back.
    pub downloads: downloads::Downloads,
    /// The automatic download rules, copied from the preferences.
    pub auto_download: downloads::AutoDownload,
    lists: HashMap<ListKey, Vec<i64>>,
    dirty_lists: HashSet<ListKey>,
    /// Unix expiry per `Scope` (private, group, channel). `0` is unmuted.
    scope_mute_for: [i64; 3],
    pub open: Option<OpenChat>,
    /// Last value handed out as an `OpenChat::epoch`.
    window_epoch: u64,
    typing: HashMap<i64, Vec<(Sender, &'static str, Instant)>>,
    /// Unread messages in unmuted chats of the main list (the Dock badge).
    pub badge_count: i32,
    /// Unread chat count per list, as reported by TDLib.
    pub unread_by_list: HashMap<ListKey, i32>,
    /// The one-to-one call in progress (or just ended), if any.
    pub call: Option<Call>,
    pub group_calls: HashMap<i32, GroupCall>,
    /// Participants per group call, in display order.
    pub group_participants: HashMap<i32, Vec<Participant>>,
    /// Options ticked in multiple-choice polls but not submitted yet, by
    /// (chat, message), in ascending order.
    poll_drafts: HashMap<(i64, i64), Vec<i32>>,
    /// Polls with a `setPollAnswer` awaiting its answer.
    poll_sending: HashSet<(i64, i64)>,
    /// Saved Messages message ids already surfaced from an explicit Telegram notification.
    reminded: HashSet<i64>,
}

const TYPING_TTL: Duration = Duration::from_secs(6);

impl Store {
    pub fn new(td: Arc<Td>) -> Self {
        Store {
            td,
            auth: Auth::Starting,
            connection: Connection::Connecting,
            me: 0,
            quote_limit: 1024,
            users: HashMap::new(),
            bot_info: HashMap::new(),
            inline_keyboards: HashMap::new(),
            reply_keyboards: HashMap::new(),
            reply_markup_ids: HashMap::new(),
            chats: HashMap::new(),
            member_counts: HashMap::new(),
            groups: HashMap::new(),
            online_counts: HashMap::new(),
            can_post: HashMap::new(),
            verified_groups: HashSet::new(),
            custom_emoji: HashMap::new(),
            custom_emoji_animated: HashMap::new(),
            effects: HashMap::new(),
            available_effects: Vec::new(),
            default_reaction: None,
            active_reactions: Vec::new(),
            wanted_effects: Vec::new(),
            requested_effects: HashSet::new(),
            wanted_custom_emoji: Vec::new(),
            requested_custom_emoji: HashSet::new(),
            folders: Vec::new(),
            files: HashMap::new(),
            download_progress: HashMap::new(),
            partial: HashMap::new(),
            requested_files: RefCell::new(HashSet::new()),
            downloads: Default::default(),
            auto_download: Default::default(),
            lists: HashMap::new(),
            dirty_lists: HashSet::new(),
            scope_mute_for: [0; 3],
            open: None,
            window_epoch: 0,
            typing: HashMap::new(),
            badge_count: 0,
            unread_by_list: HashMap::new(),
            call: None,
            group_calls: HashMap::new(),
            group_participants: HashMap::new(),
            poll_drafts: HashMap::new(),
            poll_sending: HashSet::new(),
            reminded: HashSet::new(),
        }
    }

    // -- queries -----------------------------------------------------------

    /// Chat ids for a list, pinned first then newest first. Cached until a
    /// position changes.
    pub fn chat_list(&mut self, key: ListKey) -> &[i64] {
        if self.dirty_lists.remove(&key) || !self.lists.contains_key(&key) {
            let mut entries: Vec<(i64, i64)> = self
                .chats
                .values()
                .filter_map(|chat| {
                    chat.positions
                        .iter()
                        .find(|p| p.list == key && p.order != 0)
                        .map(|p| (p.order, chat.id))
                })
                .collect();
            entries.sort_unstable_by(|a, b| b.cmp(a));
            self.lists.insert(key, entries.into_iter().map(|(_, id)| id).collect());
        }
        &self.lists[&key]
    }

    /// Local path of a downloaded file. Kicks off the download on first ask.
    pub fn file_path(&self, file_id: i32) -> Option<SharedString> {
        if file_id == 0 {
            return None;
        }
        if let Some(path) = self.files.get(&file_id) {
            // A spoiler stays hidden until clicked, even when already on disk.
            return (!self.downloads.hides(file_id)).then(|| path.clone());
        }
        // A photo the download rules (or a spoiler) hold until it is clicked,
        // or a video or file: those never start just by being shown.
        if !self.downloads.holds(file_id, &self.auto_download) {
            self.download(file_id, 8);
        }
        None
    }

    fn want_custom_emoji(&mut self, reactions: &[Reaction]) {
        for reaction in reactions {
            if let ReactionKind::Custom(id) = reaction.kind { self.want_emoji_id(id); }
        }
    }

    pub fn want_emoji_id(&mut self, id: i64) {
        if id != 0 && self.requested_custom_emoji.insert(id) {
            self.wanted_custom_emoji.push(id);
        }
    }

    /// Custom emoji in a message's text or caption.
    fn want_content_emoji(&mut self, content: &Content) {
        let text = match content {
            Content::Text(text) => text,
            Content::Photo { caption, .. }
            | Content::Video { caption, .. }
            | Content::Document { caption, .. }
            | Content::Audio { caption, .. }
            | Content::Voice { caption, .. } => caption,
            _ => return,
        };
        for (_, id) in &text.custom_emoji {
            self.want_emoji_id(*id);
        }
    }

    /// Message effects seen in messages whose look is not known yet.
    pub fn take_wanted_effects(&mut self) -> Vec<i64> {
        std::mem::take(&mut self.wanted_effects)
    }

    /// Record the result of `getMessageEffect`.
    pub fn note_effect(&mut self, effect: &Value) {
        let id = int(&effect["id"]);
        if id == 0 {
            return;
        }
        let icon_sticker = &effect["static_icon"];
        let icon = if st(&icon_sticker["format"]["@type"]) == "stickerFormatWebp" {
            self.file_id(&icon_sticker["sticker"])
        } else if present(&icon_sticker["thumbnail"]) {
            self.file_id(&icon_sticker["thumbnail"]["file"])
        } else {
            0
        };
        let kind = &effect["type"];
        let animation = match st(&kind["@type"]) {
            "messageEffectTypeEmojiReaction" => self.animated_sticker(&kind["effect_animation"]),
            // The effect around a Premium sticker is its premium animation.
            "messageEffectTypePremiumSticker" => {
                let sticker = &kind["sticker"];
                let file = self.file_id(&sticker["full_type"]["premium_animation"]);
                (file != 0).then(|| Animated {
                    kind: crate::media::anim::Kind::Lottie,
                    file,
                    width: int(&sticker["width"]).max(1) as f32,
                    height: int(&sticker["height"]).max(1) as f32,
                })
            }
            _ => None,
        };
        self.effects.insert(id, Effect {
            premium: boolean(&effect["is_premium"]),
            emoji: st(&effect["emoji"]).to_string().into(),
            icon,
            animation,
        });
    }

    /// The moving form of a sticker object, if it is TGS or WebM.
    pub fn animated_sticker(&mut self, sticker: &Value) -> Option<Animated> {
        let kind = match st(&sticker["format"]["@type"]) {
            "stickerFormatTgs" => crate::media::anim::Kind::Lottie,
            "stickerFormatWebm" => crate::media::anim::Kind::Webm,
            _ => return None,
        };
        let file = self.file_id(&sticker["sticker"]);
        (file != 0).then(|| Animated {
            kind,
            file,
            width: int(&sticker["width"]).max(1) as f32,
            height: int(&sticker["height"]).max(1) as f32,
        })
    }

    /// The moving form of a custom emoji, once its sticker is known.
    pub fn custom_emoji_animated(&self, id: i64) -> Option<&Animated> {
        self.custom_emoji_animated.get(&id)
    }

    /// Whether a custom emoji's look has arrived (its picture may still be downloading).
    pub fn custom_emoji_known(&self, id: i64) -> bool {
        self.custom_emoji.contains_key(&id)
    }

    /// Custom emoji ids whose artwork still needs fetching.
    pub fn take_wanted_custom_emoji(&mut self) -> Vec<i64> {
        std::mem::take(&mut self.wanted_custom_emoji)
    }

    /// A `getCustomEmojiStickers` for these ids failed: they may be asked
    /// for again when next seen.
    pub fn custom_emoji_failed(&mut self, ids: &[i64]) {
        for id in ids {
            self.requested_custom_emoji.remove(id);
        }
    }

    /// Record the result of `getCustomEmojiStickers`.
    pub fn note_custom_emoji(&mut self, stickers: &Value) {
        for sticker in stickers["stickers"].as_array().into_iter().flatten() {
            let id = int(&sticker["full_type"]["custom_emoji_id"]);
            // Static WebP can be shown as-is; animated formats use their thumbnail.
            let file = if st(&sticker["format"]["@type"]) == "stickerFormatWebp" {
                self.file_id(&sticker["sticker"])
            } else {
                self.file_id(&sticker["thumbnail"]["file"])
            };
            if id != 0 && file != 0 {
                self.custom_emoji.insert(id, file);
            }
            if let Some(animated) = self.animated_sticker(sticker).filter(|_| id != 0) {
                self.custom_emoji_animated.insert(id, animated);
            }
        }
    }

    /// Downloaded image for a custom emoji, if we have it yet.
    pub fn custom_emoji_path(&self, id: i64) -> Option<SharedString> {
        self.file_path(*self.custom_emoji.get(&id)?)
    }

    fn emoji_status(&mut self, value: &Value) -> EmojiStatus {
        let kind = &value["type"];
        let id = match st(&kind["@type"]) {
            "emojiStatusTypeCustomEmoji" => int(&kind["custom_emoji_id"]),
            "emojiStatusTypeUpgradedGift" => int(&kind["model_custom_emoji_id"]),
            _ => 0,
        };
        let status = EmojiStatus { id, expires: int(&value["expiration_date"]) };
        if let Some(id) = status.active(crate::util::now()) {
            self.want_emoji_id(id);
        }
        status
    }

    pub fn chat_badges(&self, chat: &Chat) -> NameBadges {
        if let Some(id) = chat.user_id() {
            if id == self.me {
                return NameBadges { verified: self.users.get(&id).is_some_and(|user| user.verified), ..Default::default() };
            }
            if let Some(user) = self.users.get(&id) {
                return user.badges();
            }
        }
        let verified = match chat.kind {
            ChatKind::Supergroup { id } | ChatKind::Channel { id } => self.verified_groups.contains(&id),
            _ => false,
        };
        NameBadges { verified, status: chat.emoji_status, ..Default::default() }
    }

    /// Local path of a file only if already downloaded; never starts a download.
    pub fn file_path_if_ready(&self, file_id: i32) -> Option<SharedString> {
        self.files.get(&file_id).cloned()
    }

    /// Starts a download the first time a file is asked for. Later calls,
    /// including one per sidebar repaint, do not send another request.
    pub fn download(&self, file_id: i32, priority: i32) -> bool {
        if file_id != 0 && self.requested_files.borrow_mut().insert(file_id) {
            self.td.send(json!({
                "@type": "downloadFile", "file_id": file_id, "priority": priority,
                "offset": 0, "limit": 0, "synchronous": false,
            }));
            true
        } else {
            false
        }
    }

    /// Stop a download nothing needs any more (what has arrived is kept, and
    /// asking for the file again carries on from there).
    pub fn cancel_download(&mut self, file_id: i32) {
        // A download the user asked for is still needed.
        if file_id == 0 || self.files.contains_key(&file_id) || self.downloads.wanted(file_id) {
            return;
        }
        if self.requested_files.get_mut().remove(&file_id) {
            self.download_progress.remove(&file_id);
            self.td.send(json!({"@type": "cancelDownloadFile", "file_id": file_id, "only_if_pending": false}));
        }
    }

    pub fn is_downloading(&self, file_id: i32) -> bool {
        !self.files.contains_key(&file_id) && self.requested_files.borrow().contains(&file_id)
    }

    /// Progress of a download in flight, 0 to 1.
    pub fn download_progress(&self, file_id: i32) -> Option<f32> {
        self.is_downloading(file_id).then(|| self.download_progress.get(&file_id).copied().unwrap_or(0.))
    }

    pub fn is_muted(&self, chat: &Chat) -> bool {
        let now = crate::util::now();
        let until = if chat.use_default_mute {
            self.scope_mute_for[chat.scope() as usize]
        } else {
            chat.mute_for
        };
        still_muted(until, now)
    }

    pub fn sender_name(&self, sender: Sender) -> SharedString {
        match sender {
            Sender::User(id) => self.users.get(&id).map(|u| u.name.clone()).unwrap_or_default(),
            Sender::Chat(id) => self.chats.get(&id).map(|c| c.title.clone()).unwrap_or_default(),
        }
    }

    pub fn sender_photo(&self, sender: Sender) -> (Option<i32>, i32) {
        match sender {
            Sender::User(id) => self.users.get(&id).map(|u| (u.photo, u.accent)).unwrap_or((None, 0)),
            Sender::Chat(id) => self.chats.get(&id).map(|c| (c.photo, c.accent)).unwrap_or((None, 0)),
        }
    }

    fn short_name(&self, sender: Sender) -> SharedString {
        match sender {
            Sender::User(id) if id == self.me => "You".into(),
            Sender::User(id) => self.users.get(&id).map(|u| u.first_name.clone()).unwrap_or_default(),
            Sender::Chat(id) => self.chats.get(&id).map(|c| c.title.clone()).unwrap_or_default(),
        }
    }

    /// "Alice is typing…" style line for a chat, if anyone is active.
    pub fn typing_text(&self, chat_id: i64) -> Option<SharedString> {
        let now = Instant::now();
        let active: Vec<_> = self
            .typing
            .get(&chat_id)?
            .iter()
            .filter(|(_, _, at)| now.duration_since(*at) < TYPING_TTL)
            .collect();
        let (first, action, _) = active.first()?;
        let private = self.chats.get(&chat_id).is_some_and(|c| c.scope() == Scope::Private);
        Some(if private {
            format!("{action}…").into()
        } else if active.len() == 1 {
            format!("{} is {action}…", self.short_name(*first)).into()
        } else {
            format!("{} people are typing…", active.len()).into()
        })
    }

    /// Forget typing indicators that have run out. True if any did, so the
    /// indicator on screen needs redrawing.
    pub fn expire_typing(&mut self) -> bool {
        let now = Instant::now();
        let before: usize = self.typing.values().map(Vec::len).sum();
        for entries in self.typing.values_mut() {
            entries.retain(|(_, _, at)| now.duration_since(*at) < TYPING_TTL);
        }
        self.typing.retain(|_, entries| !entries.is_empty());
        let after: usize = self.typing.values().map(Vec::len).sum();
        after != before
    }

    pub fn has_typing(&self) -> bool {
        let now = Instant::now();
        self.typing
            .values()
            .any(|v| v.iter().any(|(_, _, at)| now.duration_since(*at) < TYPING_TTL))
    }

    pub fn find_message(&self, message_id: i64) -> Option<&Message> {
        let open = self.open.as_ref()?;
        open.index_of(message_id).map(|ix| &open.messages[ix])
    }

    /// A message in this chat only: the open window, else the chat's last message.
    /// The same id in another chat is never returned.
    pub fn cached_in_chat(&self, chat_id: i64, message_id: i64) -> Option<&Message> {
        let loaded = self.open.as_ref().filter(|open| open.chat_id == chat_id).and_then(|open| {
            open.index_of(message_id).map(|ix| &open.messages[ix]).filter(|message| message.chat_id == chat_id)
        });
        loaded.or_else(|| {
            self.chats.get(&chat_id).and_then(|chat| chat.last.as_ref()).filter(|message| message.id == message_id && message.chat_id == chat_id)
        })
    }

    // -- polls -------------------------------------------------------------

    /// Options ticked in a multiple-choice poll, waiting to be submitted.
    pub fn poll_draft(&self, chat_id: i64, message_id: i64) -> &[i32] {
        self.poll_drafts.get(&(chat_id, message_id)).map(Vec::as_slice).unwrap_or(&[])
    }

    /// A vote (or its retraction) for this poll hasn't been answered yet.
    pub fn poll_busy(&self, chat_id: i64, message_id: i64) -> bool {
        self.poll_sending.contains(&(chat_id, message_id))
    }

    /// An option was tapped. A single-choice poll votes at once: the request
    /// to send is returned. A multiple-choice poll only ticks the option.
    pub fn poll_tap(&mut self, chat_id: i64, message_id: i64, option: i32) -> Option<Value> {
        let message = self.find_message(message_id).filter(|m| m.chat_id == chat_id)?;
        let multiple = message.poll_votable()?;
        let Content::Poll { options, .. } = &message.content else { return None };
        if option < 0 || option as usize >= options.len() || self.poll_busy(chat_id, message_id) {
            return None;
        }
        if !multiple {
            return self.poll_request(chat_id, message_id, vec![option]);
        }
        let draft = self.poll_drafts.entry((chat_id, message_id)).or_default();
        match draft.binary_search(&option) {
            Ok(ix) => {
                draft.remove(ix);
            }
            Err(ix) => draft.insert(ix, option),
        }
        if draft.is_empty() {
            self.poll_drafts.remove(&(chat_id, message_id));
        }
        None
    }

    /// Vote for the ticked options of a multiple-choice poll.
    pub fn poll_submit(&mut self, chat_id: i64, message_id: i64) -> Option<Value> {
        let message = self.find_message(message_id).filter(|m| m.chat_id == chat_id)?;
        let Content::Poll { options, .. } = &message.content else { return None };
        if message.poll_votable() != Some(true) {
            return None;
        }
        let count = options.len();
        let picked: Vec<i32> =
            self.poll_draft(chat_id, message_id).iter().copied().filter(|ix| (*ix as usize) < count).collect();
        if picked.is_empty() {
            return None;
        }
        self.poll_request(chat_id, message_id, picked)
    }

    /// Take our vote back, where the poll allows it.
    pub fn poll_retract(&mut self, chat_id: i64, message_id: i64) -> Option<Value> {
        let message = self.find_message(message_id).filter(|m| m.chat_id == chat_id)?;
        if !message.poll_retractable() {
            return None;
        }
        self.poll_request(chat_id, message_id, Vec::new())
    }

    /// The answer to a request from the methods above arrived. A failed
    /// vote keeps its ticks so it can be tried again.
    pub fn poll_finished(&mut self, chat_id: i64, message_id: i64, ok: bool) {
        self.poll_sending.remove(&(chat_id, message_id));
        if ok {
            self.poll_drafts.remove(&(chat_id, message_id));
        }
    }

    /// One request per poll at a time: a second tap can't vote twice.
    fn poll_request(&mut self, chat_id: i64, message_id: i64, options: Vec<i32>) -> Option<Value> {
        self.poll_sending.insert((chat_id, message_id)).then(|| {
            json!({"@type": "setPollAnswer", "chat_id": chat_id, "message_id": message_id, "option_ids": options})
        })
    }

    // -- open chat ---------------------------------------------------------

    pub fn open_chat(&mut self, chat_id: i64) {
        if let Some(previous) = self.open.take() {
            self.td.send(json!({"@type": "closeChat", "chat_id": previous.chat_id}));
        }
        self.td.send(json!({"@type": "openChat", "chat_id": chat_id}));
        self.open = Some(OpenChat::new(chat_id, None, self.next_epoch()));
    }

    fn next_epoch(&mut self) -> u64 {
        self.window_epoch += 1;
        self.window_epoch
    }

    /// Whether the open conversation is still the window a history request
    /// was made for.
    pub fn window_is(&self, chat_id: i64, epoch: u64) -> bool {
        self.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.epoch == epoch)
    }

    /// Show one comment thread of a discussion group in place of a chat.
    pub fn open_thread(&mut self, chat_id: i64, thread: Thread) {
        if let Some(previous) = self.open.take() {
            self.td.send(json!({"@type": "closeChat", "chat_id": previous.chat_id}));
        }
        self.td.send(json!({"@type": "openChat", "chat_id": chat_id}));
        self.open = Some(OpenChat::new(chat_id, Some(thread), self.next_epoch()));
    }

    /// Replace the loaded messages of the open chat with a page of history
    /// from somewhere else in it (a jump to an old message).
    pub fn replace_window(&mut self, chat_id: i64, page: &Value) {
        let mut parsed = self.history_messages(&page["messages"]);
        parsed.sort_by_key(|m| m.id);
        parsed.dedup_by_key(|m| m.id);
        let newest = self.chats.get(&chat_id).and_then(|c| c.last.as_ref()).map(|m| m.id);
        let epoch = self.next_epoch();
        let Some(open) = self.open.as_mut().filter(|o| o.chat_id == chat_id) else { return };
        open.epoch = epoch;
        open.at_tail = match (parsed.last(), newest) {
            (Some(last), Some(newest)) => last.id >= newest,
            _ => true,
        };
        open.reached_top = false;
        open.loading_older = false;
        open.loading_newer = false;
        open.list.reset(parsed.len());
        open.messages = parsed;
        restore_thread_root(open);
    }

    /// Drop the loaded messages so the newest history can be loaded afresh.
    pub fn reset_window(&mut self) {
        let epoch = self.next_epoch();
        if let Some(open) = self.open.as_mut() {
            open.epoch = epoch;
            open.messages.clear();
            open.list.reset(0);
            open.at_tail = true;
            open.reached_top = false;
            open.loading_older = false;
            open.loading_newer = false;
            if let Some(thread) = open.thread.as_mut() {
                thread.oldest = 0;
            }
            restore_thread_root(open);
        }
    }

    /// Put the post that starts a comment thread at its head and remember it.
    pub fn set_thread_root(&mut self, chat_id: i64, info: &Value) {
        let root = self.history_messages(&info["messages"]);
        let Some(open) = self.open.as_mut().filter(|o| o.chat_id == chat_id) else { return };
        if let Some(thread) = open.thread.as_mut() {
            thread.root = root;
        }
        restore_thread_root(open);
    }

    /// The group or channel behind a chat, if Telegram has described it.
    pub fn group(&self, chat: &Chat) -> Option<&Group> {
        match chat.kind {
            ChatKind::BasicGroup { id } => self.groups.get(&id),
            ChatKind::Supergroup { id } | ChatKind::Channel { id } => self.groups.get(&-id),
            _ => None,
        }
    }

    pub fn member_count(&self, chat: &Chat) -> i32 {
        match chat.kind {
            ChatKind::BasicGroup { id } => self.member_counts.get(&id).copied().unwrap_or(0),
            ChatKind::Supergroup { id } | ChatKind::Channel { id } => self.member_counts.get(&-id).copied().unwrap_or(0),
            _ => 0,
        }
    }

    /// The chat of a supergroup or channel, by its supergroup id.
    pub fn supergroup_chat(&self, supergroup_id: i64) -> Option<i64> {
        // Telegram derives the chat id from the supergroup id; fall back to a
        // search for backends that number chats differently.
        let derived = -1_000_000_000_000 - supergroup_id;
        if self.chats.contains_key(&derived) {
            return Some(derived);
        }
        self.chats
            .values()
            .find(|c| matches!(c.kind, ChatKind::Supergroup { id } | ChatKind::Channel { id } if id == supergroup_id))
            .map(|c| c.id)
    }

    pub fn close_chat(&mut self) {
        if let Some(previous) = self.open.take() {
            self.td.send(json!({"@type": "closeChat", "chat_id": previous.chat_id}));
        }
    }

    /// Stale answers leave the current request alone. A failed request
    /// releases its loading flag but cannot establish the end of history.
    pub fn merge_history(&mut self, chat_id: i64, epoch: u64, page: &Value) -> Option<usize> {
        if !self.window_is(chat_id, epoch) {
            return None;
        }
        self.open.as_mut()?.loading_older = false;
        page["messages"].as_array()?;
        Some(self.merge_page(chat_id, page))
    }

    /// Merge messages into the open chat regardless of how they were asked for.
    pub fn merge_page(&mut self, chat_id: i64, page: &Value) -> usize {
        let parsed = self.history_messages(&page["messages"]);
        let Some(open) = self.open.as_mut().filter(|o| o.chat_id == chat_id) else {
            return 0;
        };
        let mut added = 0;
        for message in parsed {
            if insert_message(open, message) {
                added += 1;
            }
        }
        added
    }

    /// Mark everything currently loaded in the open chat as read.
    pub fn mark_open_chat_read(&self) {
        let Some(open) = self.open.as_ref().filter(|o| !o.topic_list) else { return };
        let Some(chat) = self.chats.get(&open.chat_id) else { return };
        // A topic keeps its own place, apart from the rest of the forum.
        let read_upto = match &open.thread {
            Some(thread) if thread.topic != 0 => thread.last_read,
            _ => chat.last_read_inbox,
        };
        let unread: Vec<i64> = open
            .messages
            .iter()
            .rev()
            .take_while(|m| m.id > read_upto)
            .filter(|m| !m.outgoing && m.sending == Sending::Sent)
            .map(|m| m.id)
            .collect();
        if let Some(request) = view_request(open.chat_id, open.thread.as_ref(), unread) {
            self.td.send(request);
        }
    }

    // -- reducer -----------------------------------------------------------

    pub fn apply(&mut self, update: &Value, changes: &mut Changes) {
        let kind = st(&update["@type"]);
        changes.repaint = true;
        match kind {
            "updateAuthorizationState" => {
                let state = &update["authorization_state"];
                self.auth = match st(&state["@type"]) {
                    "authorizationStateWaitTdlibParameters" => Auth::WaitParameters,
                    "authorizationStateWaitPhoneNumber" => Auth::WaitPhone,
                    "authorizationStateWaitCode" => {
                        let info = &state["code_info"];
                        let via = match st(&info["type"]["@type"]) {
                            "authenticationCodeTypeTelegramMessage" => {
                                "in the Telegram app on your other devices"
                            }
                            "authenticationCodeTypeSms"
                            | "authenticationCodeTypeSmsWord"
                            | "authenticationCodeTypeSmsPhrase" => "by SMS",
                            "authenticationCodeTypeCall" => "with a phone call",
                            "authenticationCodeTypeFlashCall" | "authenticationCodeTypeMissedCall" => {
                                "as a missed call (the code is the last digits of the caller's number)"
                            }
                            "authenticationCodeTypeFragment" => "to your Fragment account",
                            _ => "to your phone",
                        };
                        Auth::WaitCode {
                            phone: st(&info["phone_number"]).to_string().into(),
                            via: via.into(),
                            can_resend: present(&info["next_type"]),
                        }
                    }
                    "authorizationStateWaitPassword" => Auth::WaitPassword {
                        hint: st(&state["password_hint"]).to_string().into(),
                        can_recover: boolean(&state["has_recovery_email_address"]),
                    },
                    "authorizationStateWaitEmailAddress" => Auth::WaitEmailAddress,
                    "authorizationStateWaitEmailCode" => Auth::WaitEmailCode {
                        pattern: st(&state["code_info"]["email_address_pattern"]).to_string().into(),
                    },
                    "authorizationStateWaitOtherDeviceConfirmation" => Auth::WaitQr {
                        link: st(&state["link"]).to_string().into(),
                    },
                    "authorizationStateWaitRegistration" => Auth::WaitRegistration,
                    "authorizationStateReady" => Auth::Ready,
                    "authorizationStateLoggingOut" | "authorizationStateClosing" => Auth::LoggingOut,
                    "authorizationStateClosed" => Auth::Closed,
                    other => Auth::Unsupported(
                        other.trim_start_matches("authorizationState").to_string().into(),
                    ),
                };
            }
            "updateConnectionState" => {
                self.connection = match st(&update["state"]["@type"]) {
                    "connectionStateReady" => Connection::Ready,
                    "connectionStateUpdating" => Connection::Updating,
                    "connectionStateWaitingForNetwork" => Connection::WaitingForNetwork,
                    _ => Connection::Connecting,
                };
            }
            "updateAvailableMessageEffects" => {
                self.available_effects = ["reaction_effect_ids", "sticker_effect_ids"].iter()
                    .flat_map(|key| update[*key].as_array().into_iter().flatten())
                    .map(int).filter(|id| *id != 0).collect();
            }
            "updateOption" => {
                if st(&update["name"]) == "message_reply_quote_length_max" {
                    if let Some(limit) = update["value"]["value"].as_u64().filter(|n| *n > 0) {
                        self.quote_limit = limit as usize;
                    }
                    changes.repaint = false;
                } else if st(&update["name"]) == "my_id" {
                    self.me = int(&update["value"]["value"]);
                } else {
                    changes.repaint = false;
                }
            }
            "updateUser" => self.apply_user(&update["user"]),
            "updateUserFullInfo" => {
                self.note_bot_info(int(&update["user_id"]), &update["user_full_info"]);
            }
            "updateUserStatus" => {
                let status = parse_status(&update["status"]);
                if let Some(user) = self.users.get_mut(&int(&update["user_id"])) {
                    user.status = status;
                }
            }
            "updateBasicGroup" => {
                let group = &update["basic_group"];
                self.member_counts.insert(int(&group["id"]), int(&group["member_count"]) as i32);
                self.groups.insert(
                    int(&group["id"]),
                    Group {
                        status: Membership::parse(&group["status"], false),
                        // Absent only in backends that never deactivate groups.
                        active: group["is_active"].as_bool().unwrap_or(true),
                        upgraded_to: int(&group["upgraded_to_supergroup_id"]),
                        manage_video_chats: manages_video_chats(&group["status"]),
                        ..Group::default()
                    },
                );
            }
            "updateSupergroup" => {
                let group = &update["supergroup"];
                // Supergroup ids and basic group ids share a namespace only by
                // accident; key supergroups negatively to keep them apart.
                self.member_counts.insert(-int(&group["id"]), int(&group["member_count"]) as i32);
                let admin = matches!(
                    st(&group["status"]["@type"]),
                    "chatMemberStatusCreator" | "chatMemberStatusAdministrator"
                );
                self.can_post.insert(int(&group["id"]), admin);
                let channel = boolean(&group["is_channel"]);
                self.groups.insert(
                    -int(&group["id"]),
                    Group {
                        status: Membership::parse(&group["status"], channel),
                        active: true,
                        upgraded_to: 0,
                        public: group["usernames"]["active_usernames"].as_array().is_some_and(|names| !names.is_empty()),
                        join_by_request: boolean(&group["join_by_request"]),
                        join_to_send: boolean(&group["join_to_send_messages"]),
                        manage_video_chats: manages_video_chats(&group["status"]),
                    },
                );
                if boolean(&group["verification_status"]["is_verified"]) {
                    self.verified_groups.insert(int(&group["id"]));
                }
            }
            "updateNewChat" => self.apply_new_chat(&update["chat"]),
            "updateChatReplyMarkup" => {
                let chat = int(&update["chat_id"]);
                let message = &update["reply_markup_message"];
                let id = int(&message["id"]);
                self.select_reply_markup(chat, id);
                if id != 0 {
                    self.note_markup(chat, id, &message["reply_markup"]);
                }
            }
            "updateChatEmojiStatus" => {
                let status = self.emoji_status(&update["emoji_status"]);
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.emoji_status = status;
                    if let Some(user) = chat.user_id().and_then(|id| self.users.get_mut(&id)) {
                        user.emoji_status = status;
                    }
                }
            }
            "updateChatTitle" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.title = st(&update["title"]).to_string().into();
                }
            }
            "updateChatPhoto" => {
                let photo = self.small_photo(&update["photo"]);
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.photo = photo;
                }
            }
            "updateChatLastMessage" => {
                let chat_id = int(&update["chat_id"]);
                let raw = &update["last_message"];
                // A scheduled message is not the chat's last visible message.
                if !scheduled(raw) {
                    let last = present(raw).then(|| self.parse_message(raw));
                    self.set_last_message(chat_id, last, &raw["content"]);
                }
                self.set_positions(chat_id, &update["positions"]);
            }
            "updateChatPosition" => {
                let chat_id = int(&update["chat_id"]);
                self.set_position(chat_id, &update["position"]);
            }
            "updateChatPermissions" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.permissions = Permissions::parse(&update["permissions"]);
                }
            }
            "updateChatHasProtectedContent" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.protected = boolean(&update["has_protected_content"]);
                }
            }
            "updateChatOnlineMemberCount" => {
                let chat_id = int(&update["chat_id"]);
                let count = int(&update["online_member_count"]) as i32;
                // Only the open chat's count is shown; don't repaint for others.
                changes.repaint = self.open.as_ref().is_some_and(|o| o.chat_id == chat_id)
                    && self.online_counts.get(&chat_id) != Some(&count);
                if self.online_counts.len() > 256 {
                    self.online_counts.clear();
                }
                self.online_counts.insert(chat_id, count);
            }
            "updateMessageIsPinned" => {
                let pinned = boolean(&update["is_pinned"]);
                self.with_open_message(update, |message| message.pinned = pinned);
            }
            "updateChatReadInbox" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.last_read_inbox = int(&update["last_read_inbox_message_id"]);
                    chat.unread = int(&update["unread_count"]) as i32;
                }
            }
            "updateChatReadOutbox" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.last_read_outbox = int(&update["last_read_outbox_message_id"]);
                }
            }
            "updateChatUnreadMentionCount" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.mentions = int(&update["unread_mention_count"]) as i32;
                }
            }
            "updateMessageMentionRead" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.mentions = int(&update["unread_mention_count"]) as i32;
                }
            }
            "updateChatUnreadReactionCount" | "updateMessageUnreadReactions" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.unread_reactions = int(&update["unread_reaction_count"]) as i32;
                }
            }
            "updateDefaultReactionType" => {
                self.default_reaction = ReactionKind::parse(&update["reaction_type"]);
                if let Some(ReactionKind::Custom(id)) = self.default_reaction {
                    self.want_emoji_id(id);
                }
            }
            "updateActiveEmojiReactions" => {
                self.active_reactions = update["emojis"].as_array().into_iter().flatten()
                    .map(st).filter(|e| !e.is_empty()).map(|e| e.to_owned().into()).collect();
            }
            "updateChatIsMarkedAsUnread" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.marked_unread = boolean(&update["is_marked_as_unread"]);
                }
            }
            "updateChatDraftMessage" => {
                let chat_id = int(&update["chat_id"]);
                let draft = parse_draft(&update["draft_message"]);
                if let Some(chat) = self.chats.get_mut(&chat_id) {
                    chat.draft = draft;
                }
                self.set_positions(chat_id, &update["positions"]);
            }
            "updateChatNotificationSettings" => {
                let settings = &update["notification_settings"];
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.mute_for = mute_expiry(int(&settings["mute_for"]), crate::util::now());
                    chat.use_default_mute = boolean(&settings["use_default_mute_for"]);
                }
            }
            "updateScopeNotificationSettings" => {
                let scope = match st(&update["scope"]["@type"]) {
                    "notificationSettingsScopePrivateChats" => Scope::Private,
                    "notificationSettingsScopeGroupChats" => Scope::Group,
                    _ => Scope::Channel,
                };
                self.scope_mute_for[scope as usize] =
                    mute_expiry(int(&update["notification_settings"]["mute_for"]), crate::util::now());
            }
            "updateUnreadChatCount" => {
                if let Some(key) = ListKey::parse(&update["chat_list"]) {
                    self.unread_by_list.insert(key, int(&update["unread_count"]) as i32);
                }
            }
            "updateUnreadMessageCount" => {
                if st(&update["chat_list"]["@type"]) == "chatListMain" {
                    self.badge_count = int(&update["unread_unmuted_count"]) as i32;
                }
            }
            "updateChatFolders" => {
                self.folders = update["chat_folders"]
                    .as_array()
                    .map(|folders| {
                        folders
                            .iter()
                            .map(|f| Folder {
                                id: int(&f["id"]) as i32,
                                name: st(&f["name"]["text"]["text"]).to_string().into(),
                            })
                            .collect()
                    })
                    .unwrap_or_default();
            }
            "updateFile" => {
                changes.repaint = self.note_file(&update["file"]) | self.downloads.note_file(&update["file"]);
            }
            "updateNewMessage" => {
                if !scheduled(&update["message"]) {
                    let message = self.parse_message(&update["message"]);
                    self.maybe_notify(&message, changes);
                    self.clear_typing(message.chat_id, message.sender);
                    if let Some(open) = self.open.as_mut().filter(|o| o.accepts(&message)) {
                        insert_message(open, message);
                    }
                }
            }
            // A Saved Messages reminder is an explicit notification, not the write itself.
            "updateNotificationGroup" => self.note_saved_reminder(update, changes),
            "updateMessageSendSucceeded" | "updateMessageSendFailed" => {
                let raw = &update["message"];
                let still_scheduled = scheduled(raw);
                let message = self.parse_message(raw);
                let old_id = int(&update["old_message_id"]);
                if old_id != message.id {
                    self.inline_keyboards.remove(&(message.chat_id, old_id));
                }
                if let Some(open) = self.open.as_mut().filter(|o| o.chat_id == message.chat_id) {
                    let had_old = open.index_of(old_id).is_some();
                    remove_message(open, old_id);
                    // Sending a scheduled message drops `scheduling_state` and
                    // only then joins normal history. A failed or still-scheduled
                    // copy stays out, including any id that was already loaded.
                    if !still_scheduled && (had_old || open.accepts(&message)) {
                        insert_message(open, message);
                    }
                }
            }
            "updateMessageContent" => {
                // Also how a link's preview arrives: shortly after sending.
                let secret = self.chats.get(&int(&update["chat_id"])).is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. }));
                let content = crate::ui::view_once::incoming(&Value::Null, &update["new_content"], secret)
                    .unwrap_or_else(|| self.parse_content(&update["new_content"]));
                let preview = self.parse_preview(&update["new_content"]);
                let options = link_options(&update["new_content"]);
                let caption_above = boolean(&update["new_content"]["show_caption_above_media"]);
                let thumb = self.sidebar_media(&update["new_content"], &content);
                self.auto_download_edit(int(&update["chat_id"]), int(&update["message_id"]), &content, &update["new_content"]);
                self.with_open_message(update, |message| {
                    // View-once media stays a placeholder until it expires.
                    if crate::ui::view_once::keeps_placeholder(&message.content, &content) {
                        return;
                    }
                    message.content = content;
                    message.preview = preview;
                    message.link_options = options;
                    message.caption_above = caption_above;
                    message.thumb = thumb;
                });
                // Ticks don't outlive the chance to submit them (the poll
                // closed, or was answered from another device).
                let key = (int(&update["chat_id"]), int(&update["message_id"]));
                if self.poll_drafts.contains_key(&key)
                    && !self.find_message(key.1).is_some_and(|m| m.chat_id == key.0 && m.poll_votable() == Some(true))
                {
                    self.poll_drafts.remove(&key);
                }
            }
            "updateMessageContentOpened" => {
                // A voice or video message was played, here or elsewhere.
                self.with_open_message(update, |message| match &mut message.content {
                    Content::Voice { listened, .. } => *listened = true,
                    Content::VideoNote { viewed, .. } => *viewed = true,
                    _ => {}
                });
            }
            "updateMessageEdited" => {
                self.note_markup(
                    int(&update["chat_id"]),
                    int(&update["message_id"]),
                    &update["reply_markup"],
                );
                let edited = int(&update["edit_date"]) > 0;
                self.with_open_message(update, |message| message.edited = edited);
            }
            "updateMessageInteractionInfo" => {
                let (views, reactions, replies, can_get_added_reactions) = parse_interaction(&update["interaction_info"]);
                self.want_custom_emoji(&reactions);
                self.with_open_message(update, |message| {
                    message.views = views;
                    message.reactions = reactions;
                    message.can_get_added_reactions = can_get_added_reactions;
                    message.replies = replies;
                });
            }
            "updateDeleteMessages" => {
                // `from_cache` means TDLib merely evicted them from memory.
                if boolean(&update["from_cache"]) {
                    changes.repaint = false;
                    return;
                }
                let chat_id = int(&update["chat_id"]);
                for id in update["message_ids"].as_array().into_iter().flatten().map(int) {
                    self.inline_keyboards.remove(&(chat_id, id));
                    if self.reply_markup_ids.get(&chat_id) == Some(&id) {
                        self.select_reply_markup(chat_id, 0);
                    }
                    if let Some(open) = self.open.as_mut().filter(|o| o.chat_id == chat_id) {
                        remove_message(open, id);
                    }
                }
            }
            "updateChatAction" => {
                let chat_id = int(&update["chat_id"]);
                let sender = Sender::parse(&update["sender_id"]);
                self.clear_typing(chat_id, sender);
                let action = match st(&update["action"]["@type"]) {
                    "chatActionCancel" => None,
                    "chatActionTyping" => Some("typing"),
                    "chatActionRecordingVoiceNote" => Some("recording a voice message"),
                    "chatActionRecordingVideo" | "chatActionRecordingVideoNote" => {
                        Some("recording a video")
                    }
                    "chatActionUploadingPhoto" => Some("sending a photo"),
                    "chatActionUploadingVideo" | "chatActionUploadingVideoNote" => {
                        Some("sending a video")
                    }
                    "chatActionUploadingDocument" => Some("sending a file"),
                    "chatActionUploadingVoiceNote" => Some("sending a voice message"),
                    "chatActionChoosingSticker" => Some("choosing a sticker"),
                    _ => None,
                };
                if let Some(action) = action {
                    if sender != Sender::User(self.me) {
                        self.typing.entry(chat_id).or_default().push((sender, action, Instant::now()));
                        changes.typing = true;
                    }
                }
            }
            "updateCall" => self.apply_call(&update["call"], changes),
            "updateChatVideoChat" => {
                if let Some(chat) = self.chats.get_mut(&int(&update["chat_id"])) {
                    chat.video_chat = int(&update["video_chat"]["group_call_id"]) as i32;
                    chat.video_chat_live = boolean(&update["video_chat"]["has_participants"]);
                }
            }
            "updateGroupCall" => {
                let call = self.apply_group_call(&update["group_call"]);
                changes.group_calls.push(call);
            }
            "updateGroupCallParticipant" => {
                let call_id = int(&update["group_call_id"]) as i32;
                self.apply_participant(call_id, &update["participant"]);
                changes.group_calls.push(call_id);
            }
            "updateNewCallSignalingData" => {
                use base64::Engine as _;
                let data = base64::engine::general_purpose::STANDARD.decode(st(&update["data"]));
                if let Ok(data) = data {
                    changes.signaling.push((int(&update["call_id"]) as i32, data));
                }
                changes.repaint = false;
            }
            _ => changes.repaint = false,
        }
    }

    /// Record a group call object (from an update or a `getGroupCall` response).
    pub fn apply_group_call(&mut self, v: &Value) -> i32 {
        let id = int(&v["id"]) as i32;
        let call = GroupCall {
            title: st(&v["title"]).to_string().into(),
            active: boolean(&v["is_active"]),
            need_rejoin: boolean(&v["need_rejoin"]),
            participant_count: int(&v["participant_count"]) as i32,
            can_enable_video: boolean(&v["can_enable_video"]),
            rtmp: boolean(&v["is_rtmp_stream"]),
            can_be_managed: boolean(&v["can_be_managed"]),
            record_duration: int(&v["record_duration"]).max(0) as i32,
            video_recorded: boolean(&v["is_video_recorded"]),
        };
        if !call.active {
            self.group_participants.remove(&id);
        }
        self.group_calls.insert(id, call);
        id
    }

    fn apply_participant(&mut self, call_id: i32, v: &Value) {
        let id = Sender::parse(&v["participant_id"]);
        let order = st(&v["order"]).to_string();
        let list = self.group_participants.entry(call_id).or_default();
        list.retain(|participant| participant.id != id);
        // An empty order means the participant left (or is not to be shown).
        if order.is_empty() {
            return;
        }
        let parse_video = |info: &Value| {
            present(info).then(|| ParticipantVideo {
                endpoint: st(&info["endpoint_id"]).to_string(),
                groups: info["source_groups"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|group| {
                        let ids = group["source_ids"].as_array().into_iter().flatten().map(|id| int(id) as u32).collect();
                        (st(&group["semantics"]).to_string(), ids)
                    })
                    .collect(),
                paused: boolean(&info["is_paused"]),
            })
        };
        let video = parse_video(&v["video_info"]);
        let screen = parse_video(&v["screen_sharing_video_info"]);
        let participant = Participant {
            id,
            audio_source: int(&v["audio_source_id"]) as u32,
            video: video.filter(|video| !video.endpoint.is_empty()),
            screen: screen.filter(|screen| !screen.endpoint.is_empty()),
            is_me: boolean(&v["is_current_user"]),
            speaking: boolean(&v["is_speaking"]),
            muted: boolean(&v["is_muted_for_all_users"]) || boolean(&v["is_muted_for_current_user"]),
            can_unmute_self: boolean(&v["can_unmute_self"]),
            hand_raised: boolean(&v["is_hand_raised"]),
            can_be_unmuted_for_all: boolean(&v["can_be_unmuted_for_all_users"]),
            order,
        };
        // Orders are decimal strings of varying length: longer is larger.
        let key = |p: &Participant| (p.order.len(), p.order.clone());
        let at = list.partition_point(|other| key(other) > key(&participant));
        list.insert(at, participant);
    }

    /// Display name and photo for a call participant (a user, or a chat speaking as itself).
    pub fn participant_face(&self, id: Sender) -> (SharedString, Option<i32>, i32) {
        let (photo, accent) = self.sender_photo(id);
        (self.sender_name(id), photo, accent)
    }

    fn apply_call(&mut self, v: &Value, changes: &mut Changes) {
        let id = int(&v["id"]) as i32;
        let state = &v["state"];
        let parsed = match st(&state["@type"]) {
            "callStatePending" => CallState::Pending { received: boolean(&state["is_received"]) },
            "callStateExchangingKeys" => CallState::ExchangingKeys,
            "callStateReady" => CallState::Ready,
            "callStateHangingUp" => CallState::HangingUp,
            "callStateDiscarded" => CallState::Ended(match st(&state["reason"]["@type"]) {
                "callDiscardReasonDeclined" => CallEnd::Declined,
                "callDiscardReasonMissed" => CallEnd::Missed,
                "callDiscardReasonDisconnected" => CallEnd::Disconnected,
                _ => CallEnd::HungUp,
            }),
            "callStateError" => CallState::Ended(CallEnd::Failed(
                crate::td::humanize_error(st(&state["error"]["message"])).into(),
            )),
            _ => return,
        };
        let ended = matches!(parsed, CallState::Ended(_));
        match &mut self.call {
            Some(call) if call.id == id => {
                if call.state == parsed {
                    changes.repaint = false;
                    return;
                }
                if parsed == CallState::Ready {
                    call.emojis = state["emojis"].as_array().into_iter().flatten().map(|e| st(e).to_string().into()).collect();
                    call.ready = Some(state.clone());
                }
                call.state = parsed;
            }
            // A second call while one is live: the line is busy.
            Some(call) if !call.is_over() => {
                if !ended {
                    changes.busy_calls.push(id);
                }
                changes.repaint = false;
                return;
            }
            // Ends of calls we never showed (declined as busy, or answered elsewhere).
            _ if ended => {
                changes.repaint = false;
                return;
            }
            _ => {
                self.call = Some(Call {
                    id,
                    user_id: int(&v["user_id"]),
                    outgoing: boolean(&v["is_outgoing"]),
                    video: boolean(&v["is_video"]),
                    state: parsed,
                    ready: None,
                    emojis: Vec::new(),
                });
            }
        }
        changes.call = true;
    }

    fn with_open_message(&mut self, update: &Value, change: impl FnOnce(&mut Message)) {
        let chat_id = int(&update["chat_id"]);
        let message_id = int(&update["message_id"]);
        let last = self.chats.get_mut(&chat_id).and_then(|c| c.last.as_mut()).filter(|m| m.id == message_id);
        let open = self.open.as_mut().filter(|o| o.chat_id == chat_id);
        if let Some(open) = open && let Some(ix) = open.index_of(message_id) {
            change(&mut open.messages[ix]);
            // Height may have changed; have the list re-measure this row.
            open.list.splice(ix..ix + 1, 1);
            let Some(last) = last else { return };
            *last = open.messages[ix].clone();
        } else if let Some(last) = last {
            // A spoiler can be added while the chat is closed.
            change(last);
        } else {
            return;
        }
        if present(&update["new_content"]) {
            let last = self.chats.get_mut(&chat_id).and_then(|c| c.last.take());
            self.set_last_message(chat_id, last, &update["new_content"]);
        }
    }

    fn clear_typing(&mut self, chat_id: i64, sender: Sender) {
        if let Some(entries) = self.typing.get_mut(&chat_id) {
            let now = Instant::now();
            entries.retain(|(s, _, at)| *s != sender && now.duration_since(*at) < TYPING_TTL);
        }
    }

    /// The UI applies chat and topic mute settings after the update batch.
    fn maybe_notify(&self, message: &Message, changes: &mut Changes) {
        if message.outgoing || message.is_service() || message.sending != Sending::Sent {
            return;
        }
        // While catching up after being offline, don't replay old messages.
        if self.connection != Connection::Ready || crate::util::now() - message.date > 120 {
            return;
        }
        let Some(chat) = self.chats.get(&message.chat_id) else { return };
        if chat.id == self.me {
            return;
        }
        let service = message_telegram_service(message, chat.user_id());
        let body = notification_body(chat.kind, &self.short_name(message.sender), &preview_line(&message.content, service));
        changes.notify.push((chat.id, message.topic, message.id, message.mention, body.into()));
    }

    /// `notificationTypeNewMessage` inside `updateNotificationGroup` for this account's Saved Messages.
    /// Ordinary self-saves stay on `maybe_notify`, which skips them. `show_preview: false` redacts the body.
    fn note_saved_reminder(&mut self, update: &Value, changes: &mut Changes) {
        changes.repaint = false;
        if self.me == 0 || self.connection != Connection::Ready {
            return;
        }
        if st(&update["type"]["@type"]) != "notificationGroupTypeMessages" {
            return;
        }
        let chat_id = int(&update["chat_id"]);
        if chat_id != self.me {
            return;
        }
        let Some(kind) = self.chats.get(&chat_id).map(|chat| chat.kind) else { return };
        let removed: HashSet<i64> = update["removed_notification_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .map(int)
            .collect();
        let mut seen_notes = HashSet::new();
        let Some(added) = update["added_notifications"].as_array() else { return };
        for note in added {
            let note_id = int(&note["id"]);
            if note_id == 0 || !seen_notes.insert(note_id) || removed.contains(&note_id) {
                continue;
            }
            if crate::util::now().saturating_sub(int(&note["date"])) > 120 {
                continue;
            }
            let kind_of = &note["type"];
            if st(&kind_of["@type"]) != "notificationTypeNewMessage" {
                continue;
            }
            let raw = &kind_of["message"];
            if !present(raw) || scheduled(raw) || int(&raw["chat_id"]) != self.me {
                continue;
            }
            if matches!(st(&raw["sending_state"]["@type"]), "messageSendingStatePending" | "messageSendingStateFailed") {
                continue;
            }
            if !boolean(&raw["is_outgoing"]) || int(&raw["sender_id"]["user_id"]) != self.me {
                continue;
            }
            if st(&raw["sender_id"]["@type"]) != "messageSenderUser" {
                continue;
            }
            let message_id = int(&raw["id"]);
            if message_id == 0 || !self.reminded.insert(message_id) {
                continue;
            }
            if changes.notify.iter().any(|item| item.0 == chat_id && item.2 == message_id) {
                continue;
            }
            let message = self.parse_message(raw);
            if message.is_service() || message.sending != Sending::Sent || message.chat_id != self.me {
                self.reminded.remove(&message_id);
                continue;
            }
            let preview = if boolean(&kind_of["show_preview"]) {
                let chat_user = self.chats.get(&message.chat_id).and_then(|c| c.user_id());
                preview_line(&message.content, message_telegram_service(&message, chat_user))
            } else {
                "New message".into()
            };
            let body = notification_body(kind, &self.short_name(message.sender), &preview);
            changes.notify.push((chat_id, message.topic, message.id, message.mention, body.into()));
        }
    }

    fn apply_user(&mut self, v: &Value) {
        let first = st(&v["first_name"]);
        let last = st(&v["last_name"]);
        let is_deleted = st(&v["type"]["@type"]) == "userTypeDeleted";
        let name = if is_deleted {
            "Deleted Account".to_string()
        } else if last.is_empty() {
            first.to_string()
        } else {
            format!("{first} {last}")
        };
        let photo = self.small_photo(&v["profile_photo"]);
        let user = User {
            first_name: if is_deleted { "Deleted".into() } else { first.to_string().into() },
            last_name: last.to_string().into(),
            name: name.into(),
            // The username the account can edit; collectible ones are shown
            // first by Telegram but can't be changed from here.
            username: match st(&v["usernames"]["editable_username"]) {
                "" => st(&v["usernames"]["active_usernames"][0]),
                editable => editable,
            }
            .to_string()
            .into(),
            phone: st(&v["phone_number"]).to_string().into(),
            photo,
            accent: int(&v["accent_color_id"]) as i32,
            status: parse_status(&v["status"]),
            is_bot: st(&v["type"]["@type"]) == "userTypeBot",
            is_contact: boolean(&v["is_contact"]),
            is_deleted,
            premium: boolean(&v["is_premium"]),
            emoji_status: self.emoji_status(&v["emoji_status"]),
            verified: boolean(&v["verification_status"]["is_verified"]),
        };
        self.users.insert(int(&v["id"]), user);
    }

    pub fn note_bot_info(&mut self, user_id: i64, full_info: &Value) {
        let info = &full_info["bot_info"];
        if !present(info) {
            self.bot_info.remove(&user_id);
            return;
        }
        let commands = info["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| (st(&c["command"]).to_owned(), st(&c["description"]).to_owned()))
            .collect();
        let button = &info["menu_button"];
        let url = st(&button["url"]);
        let menu = (!url.is_empty()).then(|| (st(&button["text"]).to_owned(), url.to_owned()));
        self.bot_info.insert(user_id, BotInfo { commands, menu });
    }

    pub fn missing_reply_keyboard(&self, chat_id: i64) -> Option<i64> {
        self.reply_markup_ids
            .get(&chat_id)
            .copied()
            .filter(|_| !self.reply_keyboards.contains_key(&chat_id))
    }

    fn select_reply_markup(&mut self, chat_id: i64, id: i64) {
        self.reply_keyboards.remove(&chat_id);
        if id == 0 {
            self.reply_markup_ids.remove(&chat_id);
        } else {
            self.reply_markup_ids.insert(chat_id, id);
        }
    }

    fn note_markup(&mut self, chat_id: i64, id: i64, markup: &Value) {
        let kind = st(&markup["@type"]);
        if kind == "replyMarkupInlineKeyboard" {
            self.inline_keyboards.insert((chat_id, id), markup.clone());
        } else {
            self.inline_keyboards.remove(&(chat_id, id));
        }
        // Scrolling through old messages must never bring back an obsolete keyboard.
        if self.reply_markup_ids.get(&chat_id) == Some(&id) {
            match kind {
                "replyMarkupShowKeyboard" | "replyMarkupForceReply" => {
                    self.reply_keyboards.insert(chat_id, (id, markup.clone()));
                }
                _ => self.select_reply_markup(chat_id, 0),
            }
        }
    }

    fn apply_new_chat(&mut self, v: &Value) {
        let id = int(&v["id"]);
        self.select_reply_markup(id, int(&v["reply_markup_message_id"]));
        let kind = match st(&v["type"]["@type"]) {
            "chatTypePrivate" => ChatKind::Private { user_id: int(&v["type"]["user_id"]) },
            "chatTypeSecret" => ChatKind::Secret { user_id: int(&v["type"]["user_id"]) },
            "chatTypeBasicGroup" => ChatKind::BasicGroup { id: int(&v["type"]["basic_group_id"]) },
            _ if boolean(&v["type"]["is_channel"]) => {
                ChatKind::Channel { id: int(&v["type"]["supergroup_id"]) }
            }
            _ => ChatKind::Supergroup { id: int(&v["type"]["supergroup_id"]) },
        };
        let photo = self.small_photo(&v["photo"]);
        let settings = &v["notification_settings"];
        let chat = Chat {
            id,
            title: st(&v["title"]).to_string().into(),
            kind,
            emoji_status: self.emoji_status(&v["emoji_status"]),
            photo,
            accent: int(&v["accent_color_id"]) as i32,
            positions: Vec::new(),
            unread: int(&v["unread_count"]) as i32,
            mentions: int(&v["unread_mention_count"]) as i32,
            unread_reactions: int(&v["unread_reaction_count"]) as i32,
            marked_unread: boolean(&v["is_marked_as_unread"]),
            mute_for: mute_expiry(int(&settings["mute_for"]), crate::util::now()),
            use_default_mute: boolean(&settings["use_default_mute_for"]),
            last_read_inbox: int(&v["last_read_inbox_message_id"]),
            last_read_outbox: int(&v["last_read_outbox_message_id"]),
            last: None,
            preview: SharedString::default(),
            preview_sender: SharedString::default(),
            preview_media: None,
            draft: parse_draft(&v["draft_message"]),
            video_chat: int(&v["video_chat"]["group_call_id"]) as i32,
            video_chat_live: boolean(&v["video_chat"]["has_participants"]),
            permissions: Permissions::parse(&v["permissions"]),
            protected: boolean(&v["has_protected_content"]),
        };
        if present(&v["emoji_status"]) {
            if let Some(user) = chat.user_id().and_then(|id| self.users.get_mut(&id)) {
                user.emoji_status = chat.emoji_status;
            }
        }
        self.chats.insert(id, chat);
        if present(&v["last_message"]) && !scheduled(&v["last_message"]) {
            let last = self.parse_message(&v["last_message"]);
            self.set_last_message(id, Some(last), &v["last_message"]["content"]);
        }
        self.set_positions(id, &v["positions"]);
    }

    /// History pages never include messages that are still scheduled.
    fn history_messages(&mut self, messages: &Value) -> Vec<Message> {
        messages
            .as_array()
            .map(|a| {
                a.iter()
                    .filter(|m| present(m) && !scheduled(m))
                    .map(|m| self.parse_message(m))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn sidebar_media(&mut self, raw: &Value, content: &Content) -> Option<SidebarMedia> {
        if boolean(&raw["has_spoiler"]) || boolean(&raw["is_secret"]) {
            return None;
        }
        let mut local_only = 0;
        let (thumbnail, mini) = match content {
            Content::Photo { picture, .. } => {
                local_only = picture.as_ref().map_or(0, |p| p.file);
                let photo = &raw["photo"];
                let small = photo["sizes"].as_array().into_iter().flatten()
                    .filter(|s| (1..=160).contains(&int(&s["width"]).max(int(&s["height"]))))
                    .min_by_key(|s| int(&s["width"]).max(int(&s["height"])));
                let file = small.map_or(0, |s| self.file_id(&s["photo"]));
                let mini = picture.as_ref().and_then(|p| p.mini.clone()).or_else(|| parse_mini(&photo["minithumbnail"]));
                (if file == local_only { 0 } else { file }, mini)
            }
            Content::Video { thumb, .. } | Content::VideoNote { thumb, .. } => {
                let media = match content {
                    Content::VideoNote { .. } => &raw["video_note"],
                    Content::Video { gif: true, .. } => &raw["animation"],
                    _ => &raw["video"],
                };
                (thumb.as_ref().map_or(0, |p| p.file), thumb.as_ref().and_then(|p| p.mini.clone()).or_else(|| parse_mini(&media["minithumbnail"])))
            }
            Content::Sticker { picture, animated, .. } => {
                if animated.is_none() {
                    local_only = picture.as_ref().map_or(0, |p| p.file);
                }
                (self.thumbnail(&raw["sticker"]).map_or(0, |p| p.file), None)
            }
            Content::Document { .. } => {
                let doc = &raw["document"];
                let thumb = self.thumbnail(doc);
                let mini = thumb.as_ref().and_then(|p| p.mini.clone()).or_else(|| parse_mini(&doc["minithumbnail"]));
                if thumb.is_none() && mini.is_none() { return None; }
                (thumb.map_or(0, |p| p.file), mini)
            }
            _ => return None,
        };
        Some(SidebarMedia { thumbnail, local_only, mini })
    }

    fn set_last_message(&mut self, chat_id: i64, last: Option<Message>, raw: &Value) {
        let Some(chat) = self.chats.get(&chat_id) else { return };
        let secret = matches!(chat.kind, ChatKind::Secret { .. });
        let group = chat.is_group();
        let channel = chat.is_channel();
        let chat_user_id = chat.user_id();
        let media = last.as_ref().filter(|_| !secret).and_then(|m| self.sidebar_media(raw, &m.content));
        let (preview, sender) = match &last {
            Some(message) => {
                let show_sender = !message.is_service() && (group || (message.outgoing && media.is_none())) && !channel && chat_id != self.me;
                let sender = if show_sender { self.short_name(message.sender) } else { "".into() };
                let service = message_telegram_service(message, chat_user_id);
                let preview = match &message.content {
                    Content::Photo { caption, .. } | Content::Video { caption, .. } | Content::Document { caption, .. }
                        if media.is_some() && !caption.is_empty() => safe_preview(caption, service),
                    _ => preview_line(&message.content, service),
                };
                (preview, sender)
            }
            None => Default::default(),
        };
        if let Some(chat) = self.chats.get_mut(&chat_id) {
            chat.last = last;
            chat.preview = preview;
            chat.preview_sender = sender;
            chat.preview_media = media;
        }
    }

    fn set_positions(&mut self, chat_id: i64, positions: &Value) {
        for position in positions.as_array().into_iter().flatten() {
            self.set_position(chat_id, position);
        }
    }

    fn set_position(&mut self, chat_id: i64, v: &Value) {
        let Some(list) = ListKey::parse(&v["list"]) else { return };
        let position = Position { list, order: int(&v["order"]), pinned: boolean(&v["is_pinned"]) };
        let Some(chat) = self.chats.get_mut(&chat_id) else { return };
        chat.positions.retain(|p| p.list != list);
        if position.order != 0 {
            chat.positions.push(position);
        }
        self.dirty_lists.insert(list);
    }

    /// Record a file's local path if downloaded. Returns whether it became available.
    fn note_file(&mut self, file: &Value) -> bool {
        let id = int(&file["id"]) as i32;
        if id == 0 {
            return false;
        }
        let local = &file["local"];
        self.note_partial(id, file);
        if boolean(&local["is_downloading_completed"]) {
            self.download_progress.remove(&id);
            let path = st(&local["path"]);
            if !path.is_empty() && !self.files.contains_key(&id) {
                self.files.insert(id, path.to_string().into());
                return true;
            }
        } else if boolean(&local["is_downloading_active"]) {
            let size = int(&file["size"]).max(int(&file["expected_size"])).max(1);
            let progress = (int(&local["downloaded_size"]) as f32 / size as f32).clamp(0., 1.);
            return self.download_progress.insert(id, progress) != Some(progress);
        } else if self.files.remove(&id).is_some() {
            // The local copy is gone (cache cleared); ask again when it is next shown.
            self.requested_files.borrow_mut().remove(&id);
            return true;
        }
        false
    }

    fn note_partial(&mut self, id: i32, file: &Value) {
        let local = &file["local"];
        if boolean(&local["is_downloading_completed"]) {
            self.partial.remove(&id);
            return;
        }
        let (offset, prefix) = (int(&local["download_offset"]), int(&local["downloaded_prefix_size"]));
        let path = st(&local["path"]);
        // No local copy any more (deleted, cache cleared), or nothing of it
        // left: what was noted about it is stale.
        let gone = path.is_empty() && self.partial.get(&id).is_some_and(|p| !p.path.is_empty());
        let reset = !boolean(&local["is_downloading_active"]) && prefix <= 0 && int(&local["downloaded_size"]) <= 0;
        if gone || reset {
            self.partial.remove(&id);
            return;
        }
        if prefix <= 0 && path.is_empty() && !self.partial.contains_key(&id) {
            return;
        }
        let entry = self.partial.entry(id).or_default();
        if !path.is_empty() && entry.path != path {
            // A different file: its bytes start from nothing.
            if !entry.path.is_empty() {
                entry.ranges = Default::default();
            }
            entry.path = path.to_string().into();
        }
        entry.size = int(&file["size"]).max(int(&file["expected_size"]));
        entry.ranges.insert(offset, offset + prefix);
    }

    /// A download in progress: where its partial file is and which bytes
    /// are written.
    pub fn partial(&self, file_id: i32) -> Option<&Partial> {
        self.partial.get(&file_id)
    }

    fn file_id(&mut self, file: &Value) -> i32 {
        self.note_file(file);
        int(&file["id"]) as i32
    }

    /// Note a file object met outside the message stream (a sticker in the
    /// picker, say) so its download can be found later. Returns its id.
    pub fn register_file(&mut self, file: &Value) -> i32 {
        self.file_id(file)
    }

    /// File of the small version of a `chatPhotoInfo`, for avatars.
    pub fn note_photo(&mut self, photo: &Value) -> Option<i32> {
        self.small_photo(photo)
    }

    fn small_photo(&mut self, photo: &Value) -> Option<i32> {
        present(photo).then(|| self.file_id(&photo["small"])).filter(|id| *id != 0)
    }

    // -- message parsing ---------------------------------------------------

    pub fn parse_message(&mut self, v: &Value) -> Message {
        self.note_markup(int(&v["chat_id"]), int(&v["id"]), &v["reply_markup"]);
        let (views, reactions, replies, can_get_added_reactions) = parse_interaction(&v["interaction_info"]);
        self.want_custom_emoji(&reactions);
        let reply = (st(&v["reply_to"]["@type"]) == "messageReplyToMessage").then(|| {
            let r = &v["reply_to"];
            let reply_chat = int(&r["chat_id"]);
            let origin_user = (st(&r["origin"]["@type"]) == "messageOriginUser").then(|| int(&r["origin"]["sender_user_id"]));
            let service = origin_user == Some(TELEGRAM_SERVICE)
                || telegram_service(reply_chat, Sender::User(0), self.chats.get(&reply_chat).and_then(|c| c.user_id()));
            let quote = if present(&r["quote"]) { safe_preview(&RichText::parse(&r["quote"]["text"]), service) } else { SharedString::default() };
            let (thumb, summary, fallback) = if present(&r["content"]) {
                let content = self.parse_content(&r["content"]);
                let thumb = self.sidebar_media(&r["content"], &content);
                let summary = if quote.is_empty() { snippet_line(&content, thumb.is_some(), service) } else { SharedString::default() };
                (thumb, summary, preview_line(&content, service))
            } else {
                (None, SharedString::default(), SharedString::default())
            };
            Reply {
                message_id: int(&r["message_id"]),
                same_chat: int(&r["chat_id"]) == int(&v["chat_id"]),
                quote,
                origin: self.origin_name(&r["origin"]),
                thumb,
                summary,
                fallback,
            }
        });
        let origin = &v["forward_info"]["origin"];
        let forwarded_from = self.origin_name(origin);
        let forward_origin = match st(&origin["@type"]) {
            "messageOriginUser" => Origin::User(int(&origin["sender_user_id"])),
            "messageOriginChat" => Origin::Chat(int(&origin["sender_chat_id"]), 0),
            "messageOriginChannel" => Origin::Chat(int(&origin["chat_id"]), int(&origin["message_id"])),
            _ => Origin::Unknown,
        };
        let raw_content = &v["content"];
        // Self-destructing media is never opened or saved here (`view_once`).
        let secret_chat = self.chats.get(&int(&v["chat_id"])).is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. }));
        let placeholder = crate::ui::view_once::incoming(v, raw_content, secret_chat);
        let view_once = placeholder.is_some();
        let parsed = placeholder.unwrap_or_else(|| self.parse_content(raw_content));
        let thumb = self.sidebar_media(raw_content, &parsed);
        let content = raw_content;
        let effect_id = int(&v["effect_id"]);
        if effect_id != 0 && self.requested_effects.insert(effect_id) {
            self.wanted_effects.push(effect_id);
        }
        let big_emoji = if st(&content["@type"]) == "messageAnimatedEmoji" {
            self.animated_sticker(&content["animated_emoji"]["sticker"])
        } else {
            None
        };
        let state = &v["sending_state"];
        let sending = match st(&state["@type"]) {
            "messageSendingStatePending" => Sending::Pending,
            "messageSendingStateFailed" => Sending::Failed,
            _ => Sending::Sent,
        };
        let outgoing = boolean(&v["is_outgoing"]);
        let mut message = Message {
            id: int(&v["id"]),
            chat_id: int(&v["chat_id"]),
            sender: Sender::parse(&v["sender_id"]),
            outgoing,
            date: int(&v["date"]),
            edited: int(&v["edit_date"]) > 0,
            channel_post: boolean(&v["is_channel_post"]),
            content: parsed,
            preview: self.parse_preview(raw_content),
            link_options: link_options(raw_content),
            reply,
            forwarded_from,
            forward_origin,
            reactions,
            can_get_added_reactions,
            views,
            sending,
            can_resend: outgoing
                && sending == Sending::Failed
                && boolean(&state["can_retry"])
                && !boolean(&state["need_another_sender"])
                && !boolean(&state["need_another_reply_quote"])
                && int(&state["required_paid_message_star_count"]) == 0,
            mention: boolean(&v["contains_unread_mention"]),
            signature: st(&v["author_signature"]).to_string().into(),
            album: int(&v["media_album_id"]),
            pinned: boolean(&v["is_pinned"]),
            tag: st(&v["sender_tag"]).to_string().into(),
            replies,
            thread_id: if st(&v["topic_id"]["@type"]) == "messageTopicThread" {
                int(&v["topic_id"]["message_thread_id"])
            } else {
                0
            },
            topic: if st(&v["topic_id"]["@type"]) == "messageTopicForum" { int(&v["topic_id"]["forum_topic_id"]) as i32 } else { 0 },
            pin_target: if st(&content["@type"]) == "messagePinMessage" { int(&content["message_id"]) } else { 0 },
            // Absent only in backends that never protect content.
            can_be_saved: !view_once && v["can_be_saved"].as_bool().unwrap_or(true),
            effect_id,
            big_emoji,
            caption_above: boolean(&content["show_caption_above_media"]),
            thumb,
        };
        let secret = self.chats.get(&message.chat_id).is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. }));
        let actor = match int(&content["from_user_id"]) {
            0 => message.sender,
            id => Sender::User(id),
        };
        if let Some(line) = actor_service_line(content, &self.short_name(actor), secret) {
            message.content = Content::Service(line.into());
        }
        self.auto_download_for(&message, v);
        message
    }

    fn origin_name(&self, origin: &Value) -> SharedString {
        match st(&origin["@type"]) {
            "messageOriginUser" => self.sender_name(Sender::User(int(&origin["sender_user_id"]))),
            "messageOriginChat" => self.sender_name(Sender::Chat(int(&origin["sender_chat_id"]))),
            "messageOriginChannel" => self.sender_name(Sender::Chat(int(&origin["chat_id"]))),
            "messageOriginHiddenUser" => st(&origin["sender_name"]).to_string().into(),
            _ => SharedString::default(),
        }
    }

    fn picture(&mut self, file: &Value, width: i64, height: i64, mini: &Value) -> Option<Picture> {
        let file = self.file_id(file);
        if file == 0 || width <= 0 || height <= 0 {
            return None;
        }
        Some(Picture { file, width: width as f32, height: height as f32, local_size: None, mini: parse_mini(mini) })
    }

    fn thumbnail(&mut self, media: &Value) -> Option<Picture> {
        let thumb = &media["thumbnail"];
        if !present(thumb) {
            return None;
        }
        // Only raster formats GPUI can decode.
        if !matches!(
            st(&thumb["format"]["@type"]),
            "thumbnailFormatJpeg" | "thumbnailFormatPng" | "thumbnailFormatWebp" | "thumbnailFormatGif"
        ) {
            return None;
        }
        let (w, h) = (int(&media["width"]), int(&media["height"]));
        let (w, h) = if w > 0 && h > 0 { (w, h) } else { (int(&thumb["width"]), int(&thumb["height"])) };
        self.picture(&thumb["file"], w, h, &media["minithumbnail"])
    }

    fn photo(&mut self, photo: &Value) -> Option<Picture> {
        let sizes = photo["sizes"].as_array()?;
        // Smallest size that is still sharp for a ~400pt bubble on a 2x display.
        let best = sizes
            .iter()
            .find(|s| int(&s["width"]).max(int(&s["height"])) >= 700)
            .or_else(|| sizes.last())?;
        let (width, height) = (int(&best["width"]), int(&best["height"]));
        let mini = &photo["minithumbnail"];
        if width > 0 && height > 0 {
            return self.picture(&best["photo"], width, height, mini);
        }
        let file = self.file_id(&best["photo"]);
        (file != 0).then(|| Picture {
            file, width: int(&mini["width"]) as f32, height: int(&mini["height"]) as f32,
            local_size: Some(Default::default()), mini: parse_mini(mini),
        })
    }

    fn parse_preview(&mut self, content: &Value) -> Option<Arc<LinkPreview>> {
        let preview = &content["link_preview"];
        if st(&content["@type"]) != "messageText" || !present(preview) {
            return None;
        }
        let kind = &preview["type"];
        // Whatever image the preview type carries, if any.
        let picture = match st(&kind["@type"]) {
            "linkPreviewTypeVideo" => self.photo(&kind["cover"]).or_else(|| self.thumbnail(&kind["video"])),
            "linkPreviewTypeEmbeddedVideoPlayer"
            | "linkPreviewTypeEmbeddedAnimationPlayer"
            | "linkPreviewTypeEmbeddedAudioPlayer" => self.photo(&kind["thumbnail"]),
            "linkPreviewTypeAnimation" => self.thumbnail(&kind["animation"]),
            "linkPreviewTypeDocument" => self.thumbnail(&kind["document"]),
            _ => self.photo(&kind["photo"]),
        };
        let url = st(&preview["url"]);
        let site = match st(&preview["site_name"]) {
            "" => host_of(match st(&preview["display_url"]) {
                "" => url,
                shown => shown,
            }),
            name => name,
        };
        let title = st(&preview["title"]);
        let description = st(&preview["description"]["text"]);
        if title.is_empty() && description.is_empty() && picture.is_none() {
            return None;
        }
        // Wide images read best full width; small or square ones (site
        // icons, avatars) as a thumbnail beside the text.
        let wide = picture.as_ref().is_some_and(|p| p.width >= 300. && p.width >= p.height * 1.2);
        let large = boolean(&preview["show_large_media"])
            || matches!(st(&kind["@type"]), "linkPreviewTypePhoto" | "linkPreviewTypeVideo")
            || (wide && !boolean(&preview["has_large_media"]))
            || (wide && title.is_empty());
        Some(Arc::new(LinkPreview {
            url: url.to_string().into(),
            site: site.to_string().into(),
            title: title.to_string().into(),
            description: description.to_string().into(),
            picture,
            large,
        }))
    }

    pub fn parse_content(&mut self, c: &Value) -> Content {
        let kind = st(&c["@type"]);
        let caption = RichText::parse(&c["caption"]);
        let user = |store: &Store, id: &Value| -> SharedString {
            let id = int(id);
            if id == store.me { "You".into() } else { store.sender_name(Sender::User(id)) }
        };
        let content = match kind {
            "messageText" => Content::Text(RichText::parse(&c["text"])),
            "messageAnimatedEmoji" => Content::Text(RichText::plain(st(&c["emoji"]).to_string())),
            "messagePhoto" => Content::Photo { picture: self.photo(&c["photo"]), caption },
            "messageVideo" => {
                let video = &c["video"];
                Content::Video {
                    thumb: self.thumbnail(video),
                    file: self.file_id(&video["video"]),
                    duration: int(&video["duration"]) as i32,
                    gif: false,
                    caption,
                    streaming: boolean(&video["supports_streaming"]),
                    size: int(&video["video"]["size"]).max(int(&video["video"]["expected_size"])),
                }
            }
            "messageAnimation" => {
                let animation = &c["animation"];
                Content::Video {
                    thumb: self.thumbnail(animation),
                    file: self.file_id(&animation["animation"]),
                    duration: int(&animation["duration"]) as i32,
                    gif: true,
                    caption,
                    streaming: false,
                    size: int(&animation["animation"]["size"]),
                }
            }
            "messageVideoNote" => {
                let note = &c["video_note"];
                let length = int(&note["length"]);
                let thumb = present(&note["thumbnail"])
                    .then(|| self.picture(&note["thumbnail"]["file"], length, length, &note["minithumbnail"]))
                    .flatten();
                Content::VideoNote {
                    thumb,
                    file: self.file_id(&note["video"]),
                    duration: int(&note["duration"]) as i32,
                    viewed: boolean(&c["is_viewed"]),
                }
            }
            "messageSticker" => {
                let sticker = &c["sticker"];
                let (w, h) = (int(&sticker["width"]), int(&sticker["height"]));
                let picture = if st(&sticker["format"]["@type"]) == "stickerFormatWebp" {
                    self.picture(&sticker["sticker"], w, h, &Value::Null)
                } else {
                    // Animated (TGS/WebM): the still thumbnail shows until it moves.
                    self.thumbnail(sticker)
                };
                let animated = self.animated_sticker(sticker);
                Content::Sticker { picture, emoji: st(&sticker["emoji"]).to_string().into(), animated }
            }
            "messageDocument" => {
                let document = &c["document"];
                let size = int(&document["document"]["size"]).max(int(&document["document"]["expected_size"]));
                Content::Document {
                    name: st(&document["file_name"]).to_string().into(),
                    size,
                    file: self.file_id(&document["document"]),
                    caption,
                }
            }
            "messageAudio" => {
                let audio = &c["audio"];
                let title = st(&audio["title"]);
                Content::Audio {
                    title: if title.is_empty() { st(&audio["file_name"]) } else { title }.to_string().into(),
                    performer: st(&audio["performer"]).to_string().into(),
                    duration: int(&audio["duration"]) as i32,
                    file: self.file_id(&audio["audio"]),
                    caption,
                    cover: present(&audio["album_cover_thumbnail"])
                        .then(|| {
                            let cover = &audio["album_cover_thumbnail"];
                            let (w, h) = (int(&cover["width"]), int(&cover["height"]));
                            self.picture(&cover["file"], w, h, &audio["album_cover_minithumbnail"])
                        })
                        .flatten(),
                    size: int(&audio["audio"]["size"]).max(int(&audio["audio"]["expected_size"])),
                }
            }
            "messageVoiceNote" => {
                let result = &c["voice_note"]["speech_recognition_result"];
                let (transcript, transcribing) = match st(&result["@type"]) {
                    "speechRecognitionResultText" => (st(&result["text"]), false),
                    "speechRecognitionResultPending" => (st(&result["partial_text"]), true),
                    _ => ("", false),
                };
                Content::Voice {
                    duration: int(&c["voice_note"]["duration"]) as i32,
                    file: self.file_id(&c["voice_note"]["voice"]),
                    caption,
                    transcript: transcript.to_string().into(),
                    transcribing,
                    waveform: parse_waveform(&c["voice_note"]["waveform"]),
                    listened: boolean(&c["is_listened"]),
                }
            }
            "messageLocation" | "messageLiveLocation" | "messageVenue" => Content::Location(crate::location::Place::parse(c, crate::util::now())),
            // Title, description and price; the product photo when there is one.
            "messageInvoice" => {
                let text = crate::ui::payments::invoice_text(c);
                match self.photo(&c["product_info"]["photo"]) {
                    Some(picture) => Content::Photo { picture: Some(picture), caption: text },
                    None => Content::Text(text),
                }
            }
            "messagePaymentSuccessful" => Content::Service(crate::ui::payments::payment_line(c).into()),
            "messageContact" => {
                let contact = &c["contact"];
                Content::Contact {
                    name: format!("{} {}", st(&contact["first_name"]), st(&contact["last_name"]))
                        .trim()
                        .to_string()
                        .into(),
                    phone: crate::td::format_phone(st(&contact["phone_number"])).into(),
                }
            }
            "messagePoll" => {
                let poll = &c["poll"];
                let options: Vec<PollOption> = poll["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| PollOption {
                        text: st(&o["text"]["text"]).to_string().into(),
                        percent: int(&o["vote_percentage"]) as i32,
                        chosen: boolean(&o["is_chosen"]),
                        choosing: boolean(&o["is_being_chosen"]),
                    })
                    .collect();
                let closed = boolean(&poll["is_closed"]);
                // Older TDLib describes these through the poll's type instead.
                let kind = &poll["type"];
                let voted = options.iter().any(|o| o.chosen);
                Content::Poll {
                    question: st(&poll["question"]["text"]).to_string().into(),
                    voters: int(&poll["total_voter_count"]) as i32,
                    closed,
                    multiple: boolean(&poll["allows_multiple_answers"]) || boolean(&kind["allow_multiple_answers"]),
                    revoting: poll["allows_revoting"].as_bool().unwrap_or(st(&kind["@type"]) != "pollTypeQuiz"),
                    results: poll["can_see_results"].as_bool().unwrap_or(voted || closed),
                    members_only: boolean(&poll["members_only"]),
                    options,
                }
            }
            "messageCall" => Content::Call {
                video: boolean(&c["is_video"]),
                duration: int(&c["duration"]) as i32,
                missed: matches!(
                    st(&c["discard_reason"]["@type"]),
                    "callDiscardReasonMissed" | "callDiscardReasonDeclined"
                ),
            },
            "messageChatAddMembers" => {
                let names: Vec<String> = c["member_user_ids"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|id| user(self, id).to_string())
                    .collect();
                Content::Service(format!("{} joined the group", names.join(", ")).into())
            }
            "messageChatJoinByLink" => Content::Service("Joined via invite link".into()),
            "messageChatJoinByRequest" => Content::Service("Join request approved".into()),
            "messageChatDeleteMember" => {
                Content::Service(format!("{} left the group", user(self, &c["user_id"])).into())
            }
            "messageChatChangeTitle" => {
                Content::Service(format!("Group renamed to “{}”", st(&c["title"])).into())
            }
            "messageChatChangePhoto" => Content::Service("Group photo updated".into()),
            "messageChatDeletePhoto" => Content::Service("Group photo removed".into()),
            "messageBasicGroupChatCreate" | "messageSupergroupChatCreate" => {
                Content::Service(format!("“{}” was created", st(&c["title"])).into())
            }
            "messagePinMessage" => Content::Service("Pinned a message".into()),
            "messageContactRegistered" => Content::Service("Joined Telegram".into()),
            "messageScreenshotTaken" => Content::Service("A screenshot was taken".into()),
            "messageChatSetMessageAutoDeleteTime" => {
                Content::Service("Auto-delete timer changed".into())
            }
            "messageChatUpgradeTo" | "messageChatUpgradeFrom" => {
                Content::Service("Group upgraded to a supergroup".into())
            }
            "messageVideoChatStarted" => Content::Service("Video chat started".into()),
            "messageVideoChatEnded" => Content::Service("Video chat ended".into()),
            "messageForumTopicCreated" => {
                Content::Service(format!("Topic “{}” created", st(&c["name"])).into())
            }
            "messageForumTopicEdited" => Content::Service(match st(&c["name"]) {
                "" => "Topic icon changed".into(),
                name => format!("Topic renamed to “{name}”").into(),
            }),
            "messageForumTopicIsClosedToggled" => {
                Content::Service(if boolean(&c["is_closed"]) { "Topic closed" } else { "Topic reopened" }.into())
            }
            "messageForumTopicIsHiddenToggled" => {
                Content::Service(if boolean(&c["is_hidden"]) { "General topic hidden" } else { "General topic shown" }.into())
            }
            "messageExpiredPhoto" => Content::Service("Photo expired".into()),
            "messageExpiredVideo" => Content::Service("Video expired".into()),
            "messageExpiredVideoNote" => Content::Service("Video message expired".into()),
            "messageExpiredVoiceNote" => Content::Service("Voice message expired".into()),
            "messageChatSetTheme" => Content::Service("Chat theme changed".into()),
            "messageChatSetBackground" => Content::Service("Chat wallpaper changed".into()),
            "messageChatBoost" => Content::Service("Boosted the group".into()),
            "messageUnsupported" => Content::Unsupported("Unsupported message".into()),
            other => {
                let label = humanize_type(other.trim_start_matches("message"));
                Content::Unsupported(label.into())
            }
        };
        self.want_content_emoji(&content);
        content
    }
}

/// The text of a message notification. Secret chats never put what was said
/// on screen outside the app; groups say who wrote.
pub fn notification_body(kind: ChatKind, sender: &str, preview: &str) -> String {
    match kind {
        ChatKind::Secret { .. } => "New message".to_string(),
        ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. } => format!("{sender}: {preview}"),
        _ => preview.to_string(),
    }
}

/// "1 second", "5 minutes", "1 week": a self-destruct or auto-delete time.
pub fn self_destruct_label(seconds: i32) -> String {
    let (count, unit) = match seconds {
        s if s < 60 => (s, "second"),
        s if s < 3600 => (s / 60, "minute"),
        s if s < 86_400 => (s / 3600, "hour"),
        s if s < 7 * 86_400 => (s / 86_400, "day"),
        s => (s / (7 * 86_400), "week"),
    };
    if count == 1 { format!("1 {unit}") } else { format!("{count} {unit}s") }
}

/// Service lines that name who did something: a screenshot, or (in a secret
/// chat) the self-destruct timer being set.
fn actor_service_line(content: &Value, actor: &str, secret: bool) -> Option<String> {
    match st(&content["@type"]) {
        "messageScreenshotTaken" => Some(format!("{actor} took a screenshot")),
        "messageChatSetMessageAutoDeleteTime" if secret => {
            Some(match int(&content["message_auto_delete_time"]) as i32 {
                0 => format!("{actor} turned off the self-destruct timer"),
                time => format!("{actor} set the self-destruct timer to {}", self_destruct_label(time)),
            })
        }
        _ => None,
    }
}

/// "GiveawayCreated" -> "Giveaway created"
fn humanize_type(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    for (ix, ch) in name.chars().enumerate() {
        if ch.is_uppercase() && ix > 0 {
            out.push(' ');
            out.extend(ch.to_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

fn insert_message(open: &mut OpenChat, message: Message) -> bool {
    match open.messages.binary_search_by_key(&message.id, |m| m.id) {
        Ok(ix) => {
            open.messages[ix] = message;
            open.list.splice(ix..ix + 1, 1);
            false
        }
        Err(ix) => {
            open.messages.insert(ix, message);
            open.list.splice(ix..ix, 1);
            // The neighbour below may gain or lose its date header / avatar.
            if ix + 1 < open.messages.len() {
                open.list.splice(ix + 1..ix + 2, 1);
            }
            if ix > 0 {
                open.list.splice(ix - 1..ix, 1);
            }
            true
        }
    }
}

/// The request that marks messages on screen as read, if there are any. In
/// a comment thread only that thread is read, not the whole discussion group.
fn view_request(chat_id: i64, thread: Option<&Thread>, message_ids: Vec<i64>) -> Option<Value> {
    if message_ids.is_empty() {
        return None;
    }
    let mut request = json!({
        "@type": "viewMessages", "chat_id": chat_id,
        "message_ids": message_ids, "force_read": true,
    });
    match thread {
        Some(thread) if thread.topic != 0 => request["source"] = json!({"@type": "messageSourceForumTopicHistory"}),
        Some(_) => request["source"] = json!({"@type": "messageSourceMessageThreadHistory"}),
        None => {}
    }
    Some(request)
}

/// A comment thread always starts with its post, whatever else is loaded.
fn restore_thread_root(open: &mut OpenChat) {
    let root = open.thread.as_ref().map(|t| t.root.clone()).unwrap_or_default();
    for message in root {
        insert_message(open, message);
    }
}

fn remove_message(open: &mut OpenChat, message_id: i64) {
    if let Some(ix) = open.index_of(message_id) {
        open.messages.remove(ix);
        open.list.splice(ix..ix + 1, 0);
        if ix < open.messages.len() {
            open.list.splice(ix..ix + 1, 1);
        }
        if ix > 0 {
            open.list.splice(ix - 1..ix, 1);
        }
    }
}

fn parse_status(v: &Value) -> Status {
    match st(&v["@type"]) {
        "userStatusOnline" => Status::Online,
        "userStatusOffline" => Status::Offline(int(&v["was_online"])),
        "userStatusRecently" => Status::Recently,
        "userStatusLastWeek" => Status::LastWeek,
        "userStatusLastMonth" => Status::LastMonth,
        _ => Status::Unknown,
    }
}

pub fn parse_draft(v: &Value) -> RichText {
    // Field name differs across TDLib versions; accept both.
    let content = if present(&v["content"]) { &v["content"] } else { &v["input_message_text"] };
    RichText::parse(&content["text"])
}

fn parse_interaction(v: &Value) -> (i32, Vec<Reaction>, Option<i32>, bool) {
    let reactions = v["reactions"]["reactions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let kind = ReactionKind::parse(&r["type"])?;
            let count = int(&r["total_count"]) as i32;
            (count > 0).then(|| Reaction {
                kind, count, chosen: boolean(&r["is_chosen"]),
                recent: r["recent_sender_ids"].as_array().into_iter().flatten().map(Sender::parse)
                    .filter(|sender| !matches!(sender, Sender::User(0) | Sender::Chat(0))).collect(),
            })
        })
        .collect();
    let replies = present(&v["reply_info"]).then(|| int(&v["reply_info"]["reply_count"]) as i32);
    (int(&v["view_count"]) as i32, reactions, replies, boolean(&v["reactions"]["can_get_added_reactions"]))
}

/// Loudness outline of a voice message: base64 of 5-bit values.
fn parse_waveform(v: &Value) -> Arc<[u8]> {
    use base64::Engine;
    let packed = base64::engine::general_purpose::STANDARD.decode(st(v)).unwrap_or_default();
    crate::media::playback::decode::unpack_waveform(&packed).into()
}

fn parse_mini(v: &Value) -> Option<Arc<gpui::Image>> {
    use base64::Engine;
    let data = st(&v["data"]);
    if data.is_empty() {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    Some(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, bytes)))
}

fn one_line(text: &str) -> SharedString {
    let mut out = String::with_capacity(text.len().min(160));
    for ch in text.chars().take(160) {
        out.push(if ch == '\n' || ch == '\r' { ' ' } else { ch });
    }
    out.into()
}

/// Telegram's official service account. Login codes arrive from this user id.
pub(crate) const TELEGRAM_SERVICE: i64 = 777000;
const PREVIEW_DOT: char = '·';

fn telegram_service(chat_id: i64, sender: Sender, chat_user_id: Option<i64>) -> bool {
    chat_id == TELEGRAM_SERVICE
        || chat_user_id == Some(TELEGRAM_SERVICE)
        || sender == Sender::User(TELEGRAM_SERVICE)
        || sender == Sender::Chat(TELEGRAM_SERVICE)
}

fn telegram_origin(origin: Origin) -> bool {
    matches!(origin, Origin::User(TELEGRAM_SERVICE) | Origin::Chat(TELEGRAM_SERVICE, _))
}

pub(crate) fn message_telegram_service(message: &Message, chat_user_id: Option<i64>) -> bool {
    telegram_service(message.chat_id, message.sender, chat_user_id) || telegram_origin(message.forward_origin)
}

fn spoiler_ranges(text: &str, entities: &[(Range<usize>, Entity)]) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = entities
        .iter()
        .filter(|(_, entity)| matches!(entity, Entity::Spoiler))
        .map(|(range, _)| range.clone())
        .filter(|range| {
            range.start < range.end
                && range.end <= text.len()
                && text.is_char_boundary(range.start)
                && text.is_char_boundary(range.end)
        })
        .collect();
    ranges.sort_by_key(|range| range.start);
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

fn login_sep(ch: char) -> bool {
    matches!(ch, ' ' | '-' | '\u{00a0}' | '–')
}

/// Prefix long enough for a 160-char preview, plus any login-code run that crosses it.
fn preview_limit(text: &str, telegram_service: bool) -> usize {
    let Some((mut limit, next)) = text.char_indices().nth(160) else {
        return text.len();
    };
    if !telegram_service {
        return limit;
    }
    let prev = text[..limit].chars().next_back();
    let crosses = prev.is_some_and(char::is_numeric) || (prev.is_some_and(login_sep) && next.is_numeric());
    if !crosses {
        return limit;
    }
    for (_, ch) in text[limit..].char_indices() {
        if ch.is_numeric() || login_sep(ch) {
            limit += ch.len_utf8();
        } else {
            break;
        }
    }
    limit
}

/// Byte spans of contiguous or separated runs with five or more numeric digits.
fn login_code_spans(text: &str) -> Vec<Range<usize>> {
    let mut spans = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        if !ch.is_numeric() {
            continue;
        }
        let mut digits = 1usize;
        let mut end = start + ch.len_utf8();
        while let Some(&(at, next)) = chars.peek() {
            if next.is_numeric() {
                digits += 1;
                end = at + next.len_utf8();
                chars.next();
            } else if login_sep(next) {
                let mut look = chars.clone();
                look.next();
                if look.peek().is_some_and(|(_, after)| after.is_numeric()) {
                    chars.next();
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        if digits >= 5 {
            spans.push(start..end);
        }
    }
    spans
}

fn in_span(spans: &[Range<usize>], byte: usize) -> bool {
    spans.iter().any(|span| span.contains(&byte))
}

/// One-line preview that hides spoiler spans and, for Telegram's service
/// account, login-code digits. Does not change the stored message.
pub fn safe_preview(text: &RichText, telegram_service: bool) -> SharedString {
    let limit = preview_limit(&text.text, telegram_service);
    let slice = &text.text[..limit];
    let spoilers = spoiler_ranges(&text.text, &text.entities);
    let codes = if telegram_service { login_code_spans(slice) } else { Vec::new() };
    if spoilers.is_empty() && codes.is_empty() {
        return one_line(slice);
    }
    let mut masked = String::with_capacity(slice.len().min(160 * 3));
    for (byte, ch) in slice.char_indices() {
        let hide = in_span(&spoilers, byte) || (in_span(&codes, byte) && ch.is_numeric());
        masked.push(if hide { PREVIEW_DOT } else { ch });
    }
    one_line(&masked)
}

/// Telegram service notifications use user/chat id `TELEGRAM_SERVICE`. Titles are ignored.
pub(crate) fn telegram_service_message(message: &Value) -> bool {
    int(&message["chat_id"]) == TELEGRAM_SERVICE
        || sender_is_telegram(&message["sender_id"])
        || forward_is_telegram(&message["forward_info"])
}

fn sender_is_telegram(sender: &Value) -> bool {
    match st(&sender["@type"]) {
        "messageSenderChat" => int(&sender["chat_id"]) == TELEGRAM_SERVICE,
        _ => int(&sender["user_id"]) == TELEGRAM_SERVICE,
    }
}

fn forward_is_telegram(info: &Value) -> bool {
    let source = &info["source"];
    if int(&source["chat_id"]) == TELEGRAM_SERVICE || sender_is_telegram(&source["sender_id"]) {
        return true;
    }
    let origin = &info["origin"];
    match st(&origin["@type"]) {
        "messageOriginUser" => int(&origin["sender_user_id"]) == TELEGRAM_SERVICE,
        "messageOriginChat" => int(&origin["sender_chat_id"]) == TELEGRAM_SERVICE,
        "messageOriginChannel" => int(&origin["chat_id"]) == TELEGRAM_SERVICE,
        _ => false,
    }
}

pub(crate) fn formatted_preview(formatted: &Value, telegram_service: bool) -> String {
    safe_preview(&RichText::parse(formatted), telegram_service).to_string()
}

fn preview_line(content: &Content, telegram_service: bool) -> SharedString {
    fn with_caption(label: &str, caption: &RichText, telegram_service: bool) -> SharedString {
        if caption.is_empty() {
            label.to_string().into()
        } else {
            one_line(&format!("{label}, {}", safe_preview(caption, telegram_service)))
        }
    }
    match content {
        Content::Text(text) => safe_preview(text, telegram_service),
        Content::Photo { caption, .. } => with_caption("Photo", caption, telegram_service),
        Content::Video { gif: true, caption, .. } => with_caption("GIF", caption, telegram_service),
        Content::Video { caption, .. } => with_caption("Video", caption, telegram_service),
        Content::VideoNote { .. } => "Video message".into(),
        Content::Sticker { emoji, .. } => format!("{emoji} Sticker").trim().to_string().into(),
        Content::Document { name, caption, .. } => with_caption(name, caption, telegram_service),
        Content::Audio { title, caption, .. } => with_caption(title, caption, telegram_service),
        Content::Voice { caption, .. } => with_caption("Voice message", caption, telegram_service),
        Content::Location(place) => place.kind_label().into(),
        Content::Contact { name, .. } => format!("Contact: {name}").into(),
        Content::Poll { question, .. } => format!("Poll: {question}").into(),
        Content::Call { video: true, .. } => "Video call".into(),
        Content::Call { .. } => "Call".into(),
        Content::Service(text) | Content::Unsupported(text) => text.clone(),
    }
}

fn snippet_line(content: &Content, thumb: bool, telegram_service: bool) -> SharedString {
    match content {
        Content::Photo { caption, .. } | Content::Video { caption, .. } | Content::Document { caption, .. }
            if thumb && !caption.is_empty() =>
        {
            safe_preview(caption, telegram_service)
        }
        _ => preview_line(content, telegram_service),
    }
}

/// One-line summary of a message for the chat list, replies and notifications.
#[cfg(test)]
pub fn preview_text(content: &Content) -> SharedString {
    preview_line(content, false)
}

/// Reply and chat-list line: a visible thumbnail keeps the caption (or the
/// type label when there is none) and drops the "Photo, " prefix.
#[cfg(test)]
pub fn reply_snippet(content: &Content, thumb: bool) -> SharedString {
    snippet_line(content, thumb, false)
}

/// Loaded-message preview for replies and pins, including Telegram service forwards.
pub fn message_snippet(message: &Message, thumb: bool) -> SharedString {
    snippet_line(&message.content, thumb, message_telegram_service(message, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rich(text: &str, entities: Value) -> RichText {
        RichText::parse(&json!({"text": text, "entities": entities}))
    }

    fn entity(offset: usize, length: usize, kind: &str) -> Value {
        json!({"offset": offset, "length": length, "type": {"@type": kind}})
    }

    #[test]
    fn edits_keep_underline_and_quotes_markdown_cannot_spell() {
        let text = RichText::parse(&json!({"text": "say hi now", "entities": [
            entity(0, 10, "textEntityTypeBlockQuote"),
            entity(0, 3, "textEntityTypeBold"),
            entity(4, 2, "textEntityTypeBold"),
            entity(7, 3, "textEntityTypeUnderline"),
        ]}));
        let source = text.to_markdown();
        assert_eq!(source.text.as_ref(), "**say** **hi** now");
        // The quote still holds the bold opening at its start.
        assert_eq!(source.entities, vec![(0..18, Entity::Quote), (15..18, Entity::Underline)]);
        assert_eq!(&source.text[15..18], "now");
    }

    #[test]
    fn custom_emoji_are_kept_apart_from_styling() {
        // "😀" is two UTF-16 units; the custom emoji "✨" sits at unit 6.
        let text = RichText::parse(&json!({"text": "😀 bo ✨ x", "entities": [
            entity(3, 2, "textEntityTypeBold"),
            {"offset": 6, "length": 1, "type": {"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": "5368324170671202286"}},
        ]}));
        assert_eq!(text.entities.len(), 1);
        assert_eq!(text.custom_emoji.len(), 1);
        let (range, id) = &text.custom_emoji[0];
        assert_eq!((&text.text[range.clone()], *id), ("✨", 5368324170671202286));
        let edited = text.to_markdown();
        assert_eq!(&edited.text[edited.custom_emoji[0].0.clone()], "✨");
        assert_eq!(text.to_markdown().text.as_ref(), "😀 **bo** ✨ x");
    }

    #[test]
    fn stickers_effects_and_custom_emoji_know_how_they_move() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let file = |id: i32| json!({"id": id, "local": {"is_downloading_completed": false, "path": ""}});
        let sticker = |id: i32, format: &str| json!({"width": 512, "height": 384, "emoji": "🐱", "format": {"@type": format},
            "sticker": file(id), "thumbnail": {"format": {"@type": "thumbnailFormatWebp"}, "file": file(id + 1)},
            "full_type": {"@type": "stickerFullTypeCustomEmoji", "custom_emoji_id": id.to_string()}});
        match store.parse_content(&json!({"@type": "messageSticker", "sticker": sticker(10, "stickerFormatWebm")})) {
            Content::Sticker { animated: Some(a), picture: Some(p), .. } => {
                assert_eq!((a.kind, a.file, a.width, a.height), (crate::media::anim::Kind::Webm, 10, 512., 384.));
                assert_eq!(p.file, 11);
            }
            other => panic!("{other:?}"),
        }
        match store.parse_content(&json!({"@type": "messageSticker", "sticker": sticker(20, "stickerFormatWebp")})) {
            Content::Sticker { animated: None, picture: Some(p), .. } => assert_eq!(p.file, 20),
            other => panic!("{other:?}"),
        }

        // Custom emoji: a moving one remembers its animation, a still one only its picture.
        store.note_custom_emoji(&json!({"stickers": [sticker(30, "stickerFormatTgs"), sticker(40, "stickerFormatWebp")]}));
        assert_eq!(store.custom_emoji_animated(30).map(|a| a.file), Some(30));
        assert!(store.custom_emoji_animated(40).is_none() && store.custom_emoji_known(40));

        // Effects: an emoji reaction's effect animation, or a Premium sticker's.
        store.note_effect(&json!({"@type": "messageEffect", "id": "77", "emoji": "🔥", "is_premium": false,
            "static_icon": sticker(50, "stickerFormatWebp"),
            "type": {"@type": "messageEffectTypeEmojiReaction", "select_animation": sticker(60, "stickerFormatTgs"),
                "effect_animation": sticker(70, "stickerFormatTgs")}}));
        let fire = &store.effects[&77];
        assert_eq!((fire.icon, fire.animation.as_ref().map(|a| a.file)), (50, Some(70)));
        let mut premium = sticker(80, "stickerFormatTgs");
        premium["full_type"] = json!({"@type": "stickerFullTypeRegular", "premium_animation": file(81)});
        store.note_effect(&json!({"@type": "messageEffect", "id": 78, "emoji": "❤️",
            "static_icon": sticker(90, "stickerFormatTgs"), "type": {"@type": "messageEffectTypePremiumSticker", "sticker": premium}}));
        let heart = &store.effects[&78];
        // An animated icon has its still thumbnail drawn.
        assert_eq!((heart.icon, heart.animation.as_ref().map(|a| (a.kind, a.file))), (91, Some((crate::media::anim::Kind::Lottie, 81))));

        // A message names its effect once; it is fetched once.
        let message = json!({"@type": "message", "id": 1, "chat_id": 2, "effect_id": "77", "content": {"@type": "messageText", "text": {"text": "hi", "entities": []}}});
        assert_eq!(store.parse_message(&message).effect_id, 77);
        store.parse_message(&message);
        assert_eq!(store.take_wanted_effects(), vec![77]);
    }

    #[test]
    fn utf16_offsets_become_utf8_ranges() {
        // "😀" is 2 UTF-16 units and 4 UTF-8 bytes.
        let text = rich("😀 bold", json!([entity(3, 4, "textEntityTypeBold")]));
        assert_eq!(text.entities.len(), 1);
        assert_eq!(&text.text[text.entities[0].0.clone()], "bold");
    }

    #[test]
    fn code_spans_are_whole_inline_code_entities() {
        let spans = |text: &RichText| -> Vec<String> { text.code_spans().into_iter().map(|r| text.text[r].to_string()).collect() };
        let code = "textEntityTypeCode";

        assert_eq!(spans(&rich("😀 a👍b x", json!([entity(3, 4, code)]))), ["a👍b"]);
        assert_eq!(rich("onetwo", json!([entity(0, 3, code), entity(3, 3, code)])).code_spans(), vec![0..3, 3..6]);
        // Other formatting inside doesn't split it.
        assert_eq!(spans(&rich("run cargo test", json!([entity(4, 10, code), entity(4, 5, "textEntityTypeBold")]))), ["cargo test"]);

        assert!(rich("literal `ticks`", json!([])).code_spans().is_empty());
        for block in ["textEntityTypePre", "textEntityTypePreCode"] {
            assert_eq!(spans(&rich("block x", json!([entity(0, 5, block), entity(6, 1, code)]))), ["x"]);
        }

        // Links elsewhere are fine; a code that is a link stays a link.
        let link = |offset: i32, length: i32| json!({"offset": offset, "length": length, "type": {"@type": "textEntityTypeTextUrl", "url": "https://example.com"}});
        assert_eq!(spans(&rich("docs x", json!([link(0, 4), entity(5, 1, code)]))), ["x"]);
        assert!(rich("docs x", json!([link(0, 4), entity(0, 4, code)])).code_spans().is_empty());
        assert!(rich("secret", json!([entity(0, 6, code), entity(2, 2, "textEntityTypeSpoiler")])).code_spans().is_empty());
    }

    #[test]
    fn code_slice_rechecks_the_current_message() {
        let mut store = store();
        let formatted = |text: &str| json!({"text": text, "entities": [entity(4, 5, "textEntityTypeCode")]});
        for outgoing in [false, true] {
            for content in [
                json!({"@type": "messageText", "text": formatted("run cargo")}),
                json!({"@type": "messagePhoto", "caption": formatted("run cargo")}),
                json!({"@type": "messageDocument", "caption": formatted("run cargo")}),
            ] {
                let message = store.parse_message(&json!({"id": 1, "chat_id": 2, "is_outgoing": outgoing, "content": content}));
                assert_eq!(message.code_slice("run cargo", &(4..9)), Some("cargo"));
                // Not a whole span, or the message was edited since.
                assert_eq!(message.code_slice("run cargo", &(4..8)), None);
                assert_eq!(message.code_slice("run rustc", &(4..9)), None);
            }
        }
        let plain = store.parse_message(&json!({"id": 1, "chat_id": 2, "content": {"@type": "messageText", "text": {"text": "run cargo", "entities": []}}}));
        assert_eq!(plain.code_slice("run cargo", &(4..9)), None);
    }

    #[test]
    fn out_of_range_entities_are_dropped() {
        let text = rich("hi", json!([entity(5, 9, "textEntityTypeBold"), entity(0, 0, "textEntityTypeItalic")]));
        assert!(text.entities.is_empty());
    }

    #[test]
    fn markdown_round_trip() {
        let text = rich(
            "a bold and code x",
            json!([entity(2, 4, "textEntityTypeBold"), entity(11, 4, "textEntityTypeCode")]),
        );
        assert_eq!(text.to_markdown().text.as_ref(), "a **bold** and `code` x");

        let link = rich("see docs", json!([{"offset": 4, "length": 4, "type": {"@type": "textEntityTypeTextUrl", "url": "https://example.com"}}]));
        assert_eq!(link.to_markdown().text.as_ref(), "see [docs](https://example.com)");

        let bare = rich("go to example.com", json!([entity(6, 11, "textEntityTypeUrl")]));
        assert_eq!(bare.to_markdown().text.as_ref(), "go to example.com");

        let nested = rich("bi", json!([entity(0, 2, "textEntityTypeBold"), entity(0, 2, "textEntityTypeItalic")]));
        assert_eq!(nested.to_markdown().text.as_ref(), "**__bi__**");
    }

    #[test]
    fn typing_expires_only_once_it_runs_out() {
        let mut store = store();
        let now = Instant::now();
        store.typing.insert(1, vec![(Sender::User(7), "typing", now)]);
        store.typing.insert(2, vec![(Sender::User(8), "typing", now - TYPING_TTL - Duration::from_millis(1))]);
        // Chat 2's indicator has run out: it goes, chat 1's stays.
        assert!(store.expire_typing());
        assert!(store.typing.contains_key(&1));
        assert!(!store.typing.contains_key(&2));
        assert!(store.has_typing());
        // Nothing else to expire: no redraw needed.
        assert!(!store.expire_typing());
        store.typing.get_mut(&1).unwrap()[0].2 = now - TYPING_TTL;
        assert!(store.expire_typing());
        assert!(!store.has_typing());
        assert!(store.typing.is_empty());
    }

    fn store() -> Store {
        Store::new(crate::td::Td::start_demo().0)
    }

    fn apply(store: &mut Store, update: Value) {
        store.apply(&update, &mut Changes::default());
    }

    #[test]
    fn unread_reactions_and_the_default_reaction_follow_tdlib() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 7, "title": "Ada", "type": {"@type": "chatTypePrivate", "user_id": 7}, "unread_reaction_count": 2,
        }}));
        assert_eq!(store.chats[&7].unread_reactions, 2);
        apply(&mut store, json!({"@type": "updateMessageUnreadReactions", "chat_id": 7, "message_id": 4,
            "unread_reactions": [], "unread_reaction_count": 1}));
        assert_eq!(store.chats[&7].unread_reactions, 1);
        apply(&mut store, json!({"@type": "updateChatUnreadReactionCount", "chat_id": 7, "unread_reaction_count": 0}));
        assert_eq!(store.chats[&7].unread_reactions, 0);

        apply(&mut store, json!({"@type": "updateDefaultReactionType",
            "reaction_type": {"@type": "reactionTypeCustomEmoji", "custom_emoji_id": "5368324170671202286"}}));
        assert_eq!(store.default_reaction, Some(ReactionKind::Custom(5368324170671202286)));
        assert!(store.take_wanted_custom_emoji().contains(&5368324170671202286));
        apply(&mut store, json!({"@type": "updateDefaultReactionType", "reaction_type": {"@type": "reactionTypeEmoji", "emoji": "👍"}}));
        assert_eq!(store.default_reaction, Some(ReactionKind::Emoji("👍".into())));
        apply(&mut store, json!({"@type": "updateActiveEmojiReactions", "emojis": ["👍", "", "❤"]}));
        assert_eq!(store.active_reactions, ["👍", "❤"].map(SharedString::from));
    }

    #[test]
    fn mute_tracks_absolute_expiry_and_inherits_scope() {
        let now = 1_700_000_000;
        assert_eq!(mute_expiry(0, now), 0);
        assert_eq!(mute_expiry(-4, now), 0);
        assert_eq!(mute_expiry(3_600, now), now + 3_600);
        assert_eq!(mute_expiry(i64::MAX, i64::MAX - 5), i64::MAX);
        assert!(!still_muted(0, now));
        assert!(still_muted(now + 1, now));
        assert!(!still_muted(now, now));

        let mut store = store();
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 1, "title": "Ada", "type": {"@type": "chatTypePrivate", "user_id": 1},
            "notification_settings": {"use_default_mute_for": false, "mute_for": 3_600},
        }}));
        let clock = crate::util::now();
        let until = store.chats[&1].mute_for;
        assert!(clock < until && until <= clock.saturating_add(3_600));
        store.chats.get_mut(&1).unwrap().mute_for = clock;
        let ada = store.chats[&1].clone();
        assert!(!store.is_muted(&ada));

        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 2, "title": "Group", "type": {"@type": "chatTypeBasicGroup", "basic_group_id": 2},
            "notification_settings": {"use_default_mute_for": true, "mute_for": 0},
        }}));
        let group = store.chats[&2].clone();
        assert!(!store.is_muted(&group));
        apply(&mut store, json!({"@type": "updateScopeNotificationSettings",
            "scope": {"@type": "notificationSettingsScopeGroupChats"},
            "notification_settings": {"mute_for": 600},
        }));
        assert!(store.is_muted(&group));
        store.scope_mute_for[Scope::Group as usize] = crate::util::now();
        assert!(!store.is_muted(&group));

        apply(&mut store, json!({"@type": "updateChatNotificationSettings", "chat_id": 1,
            "notification_settings": {"use_default_mute_for": true, "mute_for": 9_999}}));
        apply(&mut store, json!({"@type": "updateScopeNotificationSettings",
            "scope": {"@type": "notificationSettingsScopePrivateChats"},
            "notification_settings": {"mute_for": 0},
        }));
        let ada = store.chats[&1].clone();
        assert!(ada.use_default_mute && ada.mute_for > clock);
        assert!(!store.is_muted(&ada));
    }

    #[test]
    fn emoji_status_changes_keep_verification_and_premium_fallback() {
        let mut store = store();
        let status = json!({"@type": "emojiStatus", "expiration_date": 0,
            "type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": "5368324170671202286"}});
        apply(&mut store, json!({"@type": "updateUser", "user": {"id": 7, "is_premium": true,
            "verification_status": {"is_verified": true}, "emoji_status": status}}));
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {"id": 7,
            "type": {"@type": "chatTypePrivate", "user_id": 7}, "emoji_status": status}}));
        let badges = |store: &Store| store.chat_badges(&store.chats[&7]);
        assert_eq!(badges(&store).status.active(crate::util::now()), Some(5368324170671202286));
        assert_eq!(store.take_wanted_custom_emoji(), vec![5368324170671202286]);

        let expires = crate::util::now() + 3600;
        apply(&mut store, json!({"@type": "updateChatEmojiStatus", "chat_id": 7,
            "emoji_status": {"expiration_date": expires,
                "type": {"@type": "emojiStatusTypeUpgradedGift", "model_custom_emoji_id": "42"}}}));
        assert_eq!(store.take_wanted_custom_emoji(), vec![42]);
        assert!(!store.users[&7].is_contact);
        assert_eq!(store.users[&7].badges().status.active(expires - 1), Some(42));
        assert_eq!(badges(&store).status.active(expires), None);

        apply(&mut store, json!({"@type": "updateChatEmojiStatus", "chat_id": 7, "emoji_status": null}));
        let cleared = badges(&store);
        assert_eq!(cleared.status.active(0), None);
        assert!(cleared.verified && cleared.premium);
    }

    #[test]
    fn contact_and_archive_follow_the_user_and_the_chat_position() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateUser", "user": {"id": 3, "is_contact": true, "type": {"@type": "userTypeRegular"}}}));
        apply(&mut store, json!({"@type": "updateUser", "user": {"id": 4, "is_contact": false, "type": {"@type": "userTypeRegular"}}}));
        apply(&mut store, json!({"@type": "updateUser", "user": {"id": 5, "is_contact": true, "type": {"@type": "userTypeBot"}}}));
        assert!(store.users[&3].is_contact && !store.users[&3].is_bot);
        assert!(!store.users[&4].is_contact && !store.users[&4].is_bot);
        assert!(store.users[&5].is_contact && store.users[&5].is_bot);
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {"id": 9,
            "type": {"@type": "chatTypePrivate", "user_id": 3},
            "positions": [
                {"list": {"@type": "chatListMain"}, "order": "5", "is_pinned": true},
                {"list": {"@type": "chatListArchive"}, "order": "4", "is_pinned": false},
                {"list": {"@type": "chatListFolder", "chat_folder_id": 2}, "order": "3", "is_pinned": false}
            ]}}));
        let chat = &store.chats[&9];
        assert!(chat.is_pinned(ListKey::Main));
        assert!(chat.in_list(ListKey::Archive));
        assert!(chat.in_list(ListKey::Folder(2)));
        assert!(!chat.in_list(ListKey::Folder(8)));
        apply(&mut store, json!({"@type": "updateChatPosition", "chat_id": 9, "position": {
            "list": {"@type": "chatListArchive"}, "order": "0", "is_pinned": false
        }}));
        assert!(!store.chats[&9].in_list(ListKey::Archive));
        assert!(store.chats[&9].in_list(ListKey::Folder(2)));
    }

    #[test]
    fn channel_status_skips_expired_artwork_and_accepts_live_updates() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {"id": -7,
            "type": {"@type": "chatTypeSupergroup", "is_channel": true, "supergroup_id": 7},
            "emoji_status": {"expiration_date": 1, "type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": "11"}}}}));
        assert!(store.take_wanted_custom_emoji().is_empty());
        apply(&mut store, json!({"@type": "updateChatEmojiStatus", "chat_id": -7,
            "emoji_status": {"type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": "12"}}}));
        assert_eq!(store.chat_badges(&store.chats[&-7]).status.active(crate::util::now()), Some(12));
        assert_eq!(store.take_wanted_custom_emoji(), vec![12]);
    }

    #[test]
    fn membership_is_read_from_group_updates() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateSupergroup", "supergroup": {
            "id": 7, "member_count": 12, "is_channel": false, "join_by_request": true,
            "usernames": {"active_usernames": ["rustaceans"]},
            "status": {"@type": "chatMemberStatusRestricted", "is_member": true, "restricted_until_date": 99,
                       "permissions": {"can_send_basic_messages": false, "can_pin_messages": true}},
        }}));
        let group = &store.groups[&-7];
        assert_eq!(group.status, Membership::Restricted { is_member: true, until: 99, can_send: false, can_pin: true });
        assert!(group.public && group.join_by_request && group.active);
        assert_eq!(store.member_counts[&-7], 12);

        // In a channel, posting and pinning hang on different admin rights.
        apply(&mut store, json!({"@type": "updateSupergroup", "supergroup": {
            "id": 8, "is_channel": true,
            "status": {"@type": "chatMemberStatusAdministrator", "rights": {"can_post_messages": false, "can_edit_messages": true}},
        }}));
        assert_eq!(
            store.groups[&-8].status,
            Membership::Admin { can_post: false, can_pin: true, can_delete: false, can_restrict: false }
        );
        assert!(!store.groups[&-8].public);

        apply(&mut store, json!({"@type": "updateBasicGroup", "basic_group": {
            "id": 7, "member_count": 3, "is_active": false, "upgraded_to_supergroup_id": 8,
            "status": {"@type": "chatMemberStatusLeft"},
        }}));
        let basic = &store.groups[&7];
        assert_eq!((basic.status, basic.active, basic.upgraded_to), (Membership::Left, false, 8));
        apply(&mut store, json!({"@type": "updateSupergroup", "supergroup": {"id": 9, "status": {"@type": "chatMemberStatusBanned", "banned_until_date": 5}}}));
        assert_eq!(store.groups[&-9].status, Membership::Banned { until: 5 });
    }

    #[test]
    fn chat_permissions_and_protection_follow_updates() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": -100, "title": "Group", "type": {"@type": "chatTypeSupergroup", "supergroup_id": 7, "is_channel": false},
            "permissions": {"can_send_basic_messages": false, "can_pin_messages": false}, "has_protected_content": true,
        }}));
        assert_eq!(store.chats[&-100].permissions, Permissions { send: false, pin: false });
        assert!(store.chats[&-100].protected);
        assert_eq!(store.supergroup_chat(7), Some(-100));
        apply(&mut store, json!({"@type": "updateChatPermissions", "chat_id": -100,
            "permissions": {"can_send_basic_messages": true, "can_pin_messages": false}}));
        apply(&mut store, json!({"@type": "updateChatHasProtectedContent", "chat_id": -100, "has_protected_content": false}));
        assert_eq!(store.chats[&-100].permissions, Permissions { send: true, pin: false });
        assert!(!store.chats[&-100].protected);
        apply(&mut store, json!({"@type": "updateChatOnlineMemberCount", "chat_id": -100, "online_member_count": 4}));
        assert_eq!(store.online_counts[&-100], 4);
        // A chat described without permissions allows everything.
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {"id": 5, "title": "x", "type": {"@type": "chatTypePrivate", "user_id": 5}}}));
        assert_eq!(store.chats[&5].permissions, Permissions::default());
    }

    #[test]
    fn group_details_of_a_message_are_parsed() {
        let mut store = store();
        let message = store.parse_message(&json!({
            "id": 50, "chat_id": -100, "sender_id": {"@type": "messageSenderUser", "user_id": 3},
            "is_pinned": true, "sender_tag": "moderator", "can_be_saved": false, "author_signature": "Kim",
            "topic_id": {"@type": "messageTopicThread", "message_thread_id": 40},
            "interaction_info": {"view_count": 9, "reply_info": {"reply_count": 4}},
            "forward_info": {"origin": {"@type": "messageOriginChannel", "chat_id": -200, "message_id": 77}},
            "content": {"@type": "messageText", "text": {"text": "hi Sam", "entities": [
                {"offset": 3, "length": 3, "type": {"@type": "textEntityTypeMentionName", "user_id": 12}}]}},
        }));
        assert!(message.pinned && !message.can_be_saved);
        assert_eq!(message.tag.as_ref(), "moderator");
        assert_eq!(message.signature.as_ref(), "Kim");
        assert_eq!((message.replies, message.thread_id, message.views), (Some(4), 40, 9));
        assert_eq!(message.forward_origin, Origin::Chat(-200, 77));
        // A mention by name leads to that user.
        let Content::Text(text) = &message.content else { panic!("not text") };
        assert_eq!(text.entities, vec![(3..6, Entity::Link("tg://user?id=12".into()))]);
        assert_eq!(text.to_markdown().text.as_ref(), "hi [Sam](tg://user?id=12)");

        let pin = store.parse_message(&json!({
            "id": 60, "chat_id": -100, "sender_id": {"@type": "messageSenderUser", "user_id": 3},
            "content": {"@type": "messagePinMessage", "message_id": 50},
        }));
        assert_eq!(pin.pin_target, 50);
        assert!(pin.is_service() && pin.can_be_saved && pin.replies.is_none());
        assert_eq!((pin.forward_origin, pin.thread_id), (Origin::Unknown, 0));
    }

    #[test]
    fn scheduled_messages_stay_out_of_history_preview_unread_and_notifications() {
        let mut store = store();
        let mut changes = Changes::default();
        store.apply(&json!({"@type": "updateConnectionState", "state": {"@type": "connectionStateReady"}}), &mut changes);
        store.apply(&json!({"@type": "updateNewChat", "chat": {
            "id": 5, "title": "Ada", "type": {"@type": "chatTypePrivate", "user_id": 5},
            "unread_count": 1,
            "last_message": {"id": 10, "chat_id": 5, "is_outgoing": false, "date": crate::util::now(),
                "sender_id": {"@type": "messageSenderUser", "user_id": 5},
                "content": {"@type": "messageText", "text": {"text": "seen", "entities": []}}},
        }}), &mut changes);
        store.open_chat(5);
        let seen = json!({
            "id": 10, "chat_id": 5, "is_outgoing": false, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 5},
            "content": {"@type": "messageText", "text": {"text": "seen", "entities": []}},
        });
        store.merge_page(5, &json!({"messages": [seen]}));
        assert_eq!(store.chats[&5].preview.as_ref(), "seen");
        assert_eq!(store.chats[&5].unread, 1);

        let when_online = json!({
            "id": 20, "chat_id": 5, "is_outgoing": true, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 1},
            "scheduling_state": {"@type": "messageSchedulingStateSendWhenOnline"},
            "content": {"@type": "messageText", "text": {"text": "later", "entities": []}},
        });
        let at_date = json!({
            "id": 21, "chat_id": 5, "is_outgoing": false, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 5},
            "scheduling_state": {"@type": "messageSchedulingStateSendAtDate", "send_date": 9_000_000_000_i64, "repeat_period": 0},
            "content": {"@type": "messageText", "text": {"text": "tomorrow", "entities": []}},
        });
        changes.notify.clear();
        store.apply(&json!({"@type": "updateNewMessage", "message": when_online.clone()}), &mut changes);
        store.apply(&json!({"@type": "updateNewMessage", "message": at_date.clone()}), &mut changes);
        store.apply(&json!({"@type": "updateChatLastMessage", "chat_id": 5, "last_message": at_date, "positions": []}), &mut changes);
        assert!(changes.notify.is_empty());
        assert_eq!(store.open.as_ref().unwrap().messages.iter().map(|m| m.id).collect::<Vec<_>>(), vec![10]);
        assert_eq!(store.chats[&5].preview.as_ref(), "seen");
        assert_eq!(store.chats[&5].unread, 1);
        assert_eq!(store.chats[&5].last.as_ref().map(|m| m.id), Some(10));

        let added = store.merge_page(5, &json!({"messages": [
            when_online.clone(),
            {"id": 11, "chat_id": 5, "is_outgoing": false, "date": crate::util::now(),
                "sender_id": {"@type": "messageSenderUser", "user_id": 5},
                "content": {"@type": "messageText", "text": {"text": "now", "entities": []}}},
            Value::Null,
        ]}));
        assert_eq!(added, 1);
        assert_eq!(store.open.as_ref().unwrap().messages.iter().map(|m| m.id).collect::<Vec<_>>(), vec![10, 11]);

        let sent = json!({
            "id": 30, "chat_id": 5, "is_outgoing": true, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 1},
            "content": {"@type": "messageText", "text": {"text": "later", "entities": []}},
        });
        store.apply(&json!({"@type": "updateMessageSendSucceeded", "old_message_id": 20, "message": sent}), &mut changes);
        assert!(store.open.as_ref().unwrap().messages.iter().any(|m| m.id == 30));
        assert!(store.open.as_ref().unwrap().messages.iter().all(|m| m.id != 20));

        let failed = json!({
            "id": 21, "chat_id": 5, "is_outgoing": true, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 1},
            "scheduling_state": {"@type": "messageSchedulingStateSendAtDate", "send_date": 1, "repeat_period": 0},
            "sending_state": {"@type": "messageSendingStateFailed"},
            "content": {"@type": "messageText", "text": {"text": "tomorrow", "entities": []}},
        });
        store.apply(&json!({"@type": "updateMessageSendFailed", "old_message_id": 21, "message": failed}), &mut changes);
        assert!(store.open.as_ref().unwrap().messages.iter().all(|m| m.id != 21));
        assert_eq!(store.chats[&5].unread, 1);
        assert_eq!(store.chats[&5].preview.as_ref(), "seen");
    }

    fn incoming(id: i64, chat: i64, thread: i64) -> Value {
        let mut message = json!({
            "id": id, "chat_id": chat, "sender_id": {"@type": "messageSenderUser", "user_id": 3},
            "content": {"@type": "messageText", "text": {"text": "x", "entities": []}},
        });
        if thread != 0 {
            message["topic_id"] = json!({"@type": "messageTopicThread", "message_thread_id": thread});
        }
        json!({"@type": "updateNewMessage", "message": message})
    }

    #[test]
    fn bot_commands_and_menu_follow_full_info() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateUserFullInfo", "user_id": 3,
            "user_full_info": {"bot_info": {
                "commands": [{"command": "help", "description": "Get help"}],
                "menu_button": {"text": "Open", "url": "https://example.org"}
            }}}));
        let bot = &store.bot_info[&3];
        assert_eq!(bot.commands, vec![("help".to_owned(), "Get help".to_owned())]);
        assert_eq!(bot.menu, Some(("Open".into(), "https://example.org".into())));
        store.note_bot_info(3, &json!({"bot_info": {"commands": []}}));
        assert!(store.bot_info[&3].commands.is_empty());
        assert!(store.bot_info[&3].menu.is_none());
    }

    #[test]
    fn reply_keyboard_follows_chat_selection_even_when_history_arrives_late() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 5, "reply_markup_message_id": 10
        }}));
        assert_eq!(store.missing_reply_keyboard(5), Some(10));
        let mut message = incoming(10, 5, 0)["message"].clone();
        message["reply_markup"] = json!({"@type": "replyMarkupShowKeyboard", "one_time": true});
        store.parse_message(&message);
        assert_eq!(store.missing_reply_keyboard(5), None);
        assert_eq!(store.reply_keyboards[&5].0, 10);

        apply(&mut store, json!({"@type": "updateChatReplyMarkup", "chat_id": 5,
            "reply_markup_message": {"id": 11, "reply_markup": {"@type": "replyMarkupForceReply"}}}));
        store.parse_message(&message);
        assert_eq!(store.reply_keyboards[&5].0, 11);
        apply(&mut store, json!({"@type": "updateDeleteMessages", "chat_id": 5, "message_ids": [11]}));
        assert!(store.reply_keyboards.is_empty());
        assert_eq!(store.missing_reply_keyboard(5), None);

        apply(&mut store, json!({"@type": "updateChatReplyMarkup", "chat_id": 5, "reply_markup_message": message}));
        assert_eq!(store.reply_keyboards[&5].0, 10);
        apply(&mut store, json!({"@type": "updateChatReplyMarkup", "chat_id": 5}));
        store.parse_message(&message);
        assert!(store.reply_keyboards.is_empty());
    }

    #[test]
    fn inline_keyboard_tracks_edits_and_real_deletions_per_chat() {
        let mut store = store();
        let mut update = incoming(10, 5, 0);
        let keyboard = json!({"@type": "replyMarkupInlineKeyboard", "rows": [[{"text": "Go"}]]});
        update["message"]["reply_markup"] = keyboard.clone();
        apply(&mut store, update.clone());
        store.open_chat(6);
        update["message"]["chat_id"] = json!(6);
        store.merge_page(6, &json!({"messages": [update["message"]]}));
        assert_eq!(store.inline_keyboards[&(5, 10)], keyboard);
        assert_eq!(store.inline_keyboards[&(6, 10)], keyboard);

        apply(&mut store, json!({"@type": "updateMessageEdited", "chat_id": 5, "message_id": 10}));
        assert!(!store.inline_keyboards.contains_key(&(5, 10)));
        apply(&mut store, json!({"@type": "updateDeleteMessages", "chat_id": 6,
            "message_ids": [10], "from_cache": true}));
        assert_eq!(store.inline_keyboards[&(6, 10)], keyboard);
        apply(&mut store, json!({"@type": "updateDeleteMessages", "chat_id": 6, "message_ids": [10]}));
        assert!(store.inline_keyboards.is_empty());
    }

    fn open_ids(store: &Store) -> Vec<i64> {
        store.open.as_ref().unwrap().messages.iter().map(|m| m.id).collect()
    }

    #[test]
    fn a_thread_only_takes_its_own_messages() {
        let mut store = store();
        store.open_thread(-100, Thread { thread_id: 40, channel_id: -200, post_id: 7, oldest: 0, root: Vec::new(), topic: 0, last_read: 0 });
        store.set_thread_root(-100, &json!({"messages": [incoming(40, -100, 40)["message"]]}));
        apply(&mut store, incoming(41, -100, 40));
        apply(&mut store, incoming(42, -100, 0));
        apply(&mut store, incoming(43, -100, 39));
        apply(&mut store, incoming(44, -300, 40));
        assert_eq!(open_ids(&store), vec![40, 41]);
        // The post stays at the head when the replies are reloaded or replaced.
        store.reset_window();
        assert_eq!(open_ids(&store), vec![40]);
        store.replace_window(-100, &json!({"messages": [incoming(60, -100, 40)["message"], incoming(61, -100, 40)["message"]]}));
        assert_eq!(open_ids(&store), vec![40, 60, 61]);
    }

    #[test]
    fn jumping_replaces_the_window_and_pauses_live_messages() {
        let mut store = store();
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 5, "title": "x", "type": {"@type": "chatTypePrivate", "user_id": 5},
            "last_message": incoming(900, 5, 0)["message"],
        }}));
        store.open_chat(5);
        apply(&mut store, incoming(901, 5, 0));
        assert_eq!(open_ids(&store), vec![901]);

        // A page from far back: it doesn't reach the newest message.
        let page = json!({"messages": [incoming(12, 5, 0)["message"], incoming(10, 5, 0)["message"], incoming(11, 5, 0)["message"]]});
        store.open.as_mut().unwrap().loading_older = true;
        let before_jump = store.open.as_ref().unwrap().epoch;
        store.replace_window(5, &page);
        assert_eq!(open_ids(&store), vec![10, 11, 12]);
        let open = store.open.as_ref().unwrap();
        assert!(!open.at_tail && !open.loading_older && !open.reached_top);
        assert_eq!(open.list.item_count(), 3);

        // New messages wait until the gap is closed; a page of older history
        // requested before the jump no longer fits and is dropped.
        apply(&mut store, incoming(902, 5, 0));
        assert_eq!(store.merge_history(5, before_jump, &json!({"messages": [incoming(850, 5, 0)["message"]]})), None);
        assert_eq!(open_ids(&store), vec![10, 11, 12]);
        // Paging forward joins up again.
        assert_eq!(store.merge_page(5, &json!({"messages": [incoming(13, 5, 0)["message"]]})), 1);
        assert_eq!(open_ids(&store), vec![10, 11, 12, 13]);

        // A window that includes the newest message is live again.
        store.replace_window(5, &json!({"messages": [incoming(900, 5, 0)["message"], incoming(899, 5, 0)["message"]]}));
        assert!(store.open.as_ref().unwrap().at_tail);
        apply(&mut store, incoming(903, 5, 0));
        assert_eq!(open_ids(&store), vec![899, 900, 903]);

        store.reset_window();
        assert!(open_ids(&store).is_empty() && store.open.as_ref().unwrap().at_tail);
    }

    #[test]
    fn resend_uses_the_failed_message_id_for_text_and_media() {
        let mut store = store();
        store.open_chat(5);
        for kind in ["messageText", "messagePhoto", "messageDocument"] {
            let mut update = incoming(10, 5, 0);
            let message = &mut update["message"];
            message["content"] = json!({"@type": kind});
            message["is_outgoing"] = json!(true);
            message["sending_state"] = json!({"@type": "messageSendingStatePending"});
            apply(&mut store, update.clone());
            assert!(!store.find_message(10).unwrap().can_resend);

            update["@type"] = json!("updateMessageSendFailed");
            update["old_message_id"] = json!(10);
            update["message"]["id"] = json!(11);
            update["message"]["sending_state"] = json!({"@type": "messageSendingStateFailed", "can_retry": true});
            apply(&mut store, update);
            assert_eq!(store.find_message(11).unwrap().resend_request(), Some(json!({
                "@type": "resendMessages", "chat_id": 5, "message_ids": [11],
                "quote": null, "paid_message_star_count": 0,
            })));
            apply(&mut store, json!({"@type": "updateDeleteMessages", "chat_id": 5, "message_ids": [11]}));
            assert!(open_ids(&store).is_empty());
        }
    }

    #[test]
    fn resend_requires_an_outgoing_failure_retryable_without_extra_input() {
        let mut store = store();
        let mut message = incoming(10, 5, 0)["message"].clone();
        message["sending_state"] = json!({"@type": "messageSendingStateFailed", "can_retry": true});
        assert!(store.parse_message(&message).resend_request().is_none());
        message["is_outgoing"] = json!(true);
        for (key, value) in [
            ("can_retry", json!(false)),
            ("need_another_sender", json!(true)),
            ("need_another_reply_quote", json!(true)),
            ("required_paid_message_star_count", json!(5)),
            ("@type", json!("messageSendingStatePending")),
            ("@type", Value::Null),
        ] {
            let mut restricted = message.clone();
            restricted["sending_state"][key] = value;
            assert!(store.parse_message(&restricted).resend_request().is_none());
        }
    }

    #[test]
    fn failed_history_can_retry_in_chats_and_forum_topics() {
        let mut store = store();
        for topic in [0, 7] {
            if topic == 0 {
                store.open_chat(5);
            } else {
                store.open_thread(5, Thread::topic(topic, 0));
            }
            let open = store.open.as_mut().unwrap();
            open.loading_older = true;
            let epoch = open.epoch;
            assert_eq!(store.merge_history(5, epoch, &Value::Null), None);
            let open = store.open.as_mut().unwrap();
            assert!(!open.loading_older && !open.reached_top);
            open.loading_older = true;
            assert_eq!(store.merge_history(5, epoch, &json!({"messages": []})), Some(0));
        }
    }

    #[test]
    fn a_stale_history_page_neither_merges_nor_ends_a_newer_request() {
        let mut store = store();
        let old = json!({"messages": [incoming(850, 5, 0)["message"]]});
        let fresh = json!({"messages": [incoming(9, 5, 0)["message"]]});
        store.open_chat(5);
        let first = store.open.as_ref().unwrap().epoch;
        assert!(store.window_is(5, first) && !store.window_is(6, first));

        // A request is in flight when the window is replaced, and a second
        // one starts for the new window before the first is answered.
        store.open.as_mut().unwrap().loading_older = true;
        store.replace_window(5, &json!({"messages": [incoming(10, 5, 0)["message"]]}));
        let second = store.open.as_ref().unwrap().epoch;
        assert_ne!(first, second);
        store.open.as_mut().unwrap().loading_older = true;
        assert_eq!(store.merge_history(5, first, &old), None);
        assert_eq!(open_ids(&store), vec![10]);
        assert!(store.open.as_ref().unwrap().loading_older);
        // The current request's answer merges and ends the request.
        assert_eq!(store.merge_history(5, second, &fresh), Some(1));
        assert_eq!(open_ids(&store), vec![9, 10]);
        assert!(!store.open.as_ref().unwrap().loading_older);

        // Reloading the newest history and reopening also start a new window.
        store.reset_window();
        let third = store.open.as_ref().unwrap().epoch;
        assert!(third != second && store.merge_history(5, second, &old).is_none());
        store.open_chat(5);
        assert!(!store.window_is(5, third));
        store.open_thread(5, Thread { thread_id: 40, channel_id: -200, post_id: 7, oldest: 0, root: Vec::new(), topic: 0, last_read: 0 });
        let thread = store.open.as_ref().unwrap().epoch;
        store.open_chat(5);
        assert!(store.merge_history(5, thread, &old).is_none() && open_ids(&store).is_empty());
    }

    #[test]
    fn reading_a_thread_does_not_read_the_whole_group() {
        assert_eq!(view_request(-100, None, Vec::new()), None);
        let chat = view_request(-100, None, vec![3, 2]).unwrap();
        assert_eq!(chat["message_ids"], json!([3, 2]));
        assert!(chat.get("source").is_none());
        let thread = Thread { thread_id: 40, channel_id: -200, post_id: 7, oldest: 0, root: Vec::new(), topic: 0, last_read: 0 };
        let read = view_request(-100, Some(&thread), vec![41]).unwrap();
        assert_eq!(read["source"]["@type"], "messageSourceMessageThreadHistory");
        assert_eq!((read["chat_id"].as_i64(), &read["message_ids"]), (Some(-100), &json!([41])));
    }

    fn in_topic(id: i64, chat: i64, topic: i64) -> Value {
        let mut update = incoming(id, chat, 0);
        if topic != 0 {
            update["message"]["topic_id"] = json!({"@type": "messageTopicForum", "forum_topic_id": topic});
        }
        update
    }

    #[test]
    fn only_the_visible_topic_suppresses_notifications() {
        let mut open = OpenChat::new(-100, None, 1);
        open.topic_list = true;
        assert!(!open.watching(-100, 1));
        open.topic_list = false;
        open.thread = Some(Thread::topic(7, 0));
        assert!(open.watching(-100, 7));
        assert!(!open.watching(-100, 8));
        assert!(!open.watching(-200, 7));
        open.at_tail = false;
        assert!(!open.watching(-100, 7));
    }

    #[test]
    fn a_forum_topic_only_takes_its_own_messages() {
        let mut store = store();
        let message = store.parse_message(&in_topic(41, -100, 7)["message"]);
        assert_eq!((message.topic, message.thread_id), (7, 0));
        store.open_thread(-100, Thread::topic(7, 0));
        apply(&mut store, in_topic(41, -100, 7));
        apply(&mut store, in_topic(42, -100, 8));
        apply(&mut store, in_topic(43, -100, 0));
        apply(&mut store, incoming(44, -100, 7));
        apply(&mut store, in_topic(45, -300, 7));
        assert_eq!(open_ids(&store), vec![41]);
        // General also takes forum messages that name no topic.
        store.open_thread(-100, Thread::topic(1, 0));
        apply(&mut store, in_topic(46, -100, 1));
        apply(&mut store, in_topic(47, -100, 0));
        apply(&mut store, in_topic(48, -100, 7));
        assert_eq!(open_ids(&store), vec![46, 47]);
        // A comment thread with the same number is still a comment thread.
        store.open_thread(-100, Thread { thread_id: 7, channel_id: -200, post_id: 3, oldest: 0, root: Vec::new(), topic: 0, last_read: 0 });
        apply(&mut store, in_topic(49, -100, 7));
        apply(&mut store, incoming(50, -100, 7));
        assert_eq!(open_ids(&store), vec![50]);
    }

    #[test]
    fn a_forum_list_shows_no_messages() {
        let mut store = store();
        store.open_chat(-100);
        store.open.as_mut().unwrap().topic_list = true;
        apply(&mut store, in_topic(41, -100, 7));
        apply(&mut store, incoming(42, -100, 0));
        assert!(open_ids(&store).is_empty());
        // An ordinary chat is unchanged.
        store.open_chat(5);
        apply(&mut store, incoming(43, 5, 0));
        assert_eq!(open_ids(&store), vec![43]);
    }

    #[test]
    fn reading_a_topic_reads_only_that_topic() {
        let topic = Thread::topic(7, 40);
        let read = view_request(-100, Some(&topic), vec![41]).unwrap();
        assert_eq!(read["source"]["@type"], "messageSourceForumTopicHistory");
        assert_eq!(read["message_ids"], json!([41]));
    }

    #[test]
    fn topic_service_messages_read_as_lines() {
        let mut store = store();
        let line = |store: &mut Store, content: Value| match store.parse_content(&content) {
            Content::Service(text) => text.to_string(),
            other => panic!("{other:?}"),
        };
        assert_eq!(line(&mut store, json!({"@type": "messageForumTopicCreated", "name": "Plans"})), "Topic “Plans” created");
        assert_eq!(line(&mut store, json!({"@type": "messageForumTopicEdited", "name": "Roadmap"})), "Topic renamed to “Roadmap”");
        assert_eq!(
            line(&mut store, json!({"@type": "messageForumTopicEdited", "name": "", "edit_icon_custom_emoji_id": true})),
            "Topic icon changed"
        );
        assert_eq!(line(&mut store, json!({"@type": "messageForumTopicIsClosedToggled", "is_closed": true})), "Topic closed");
        assert_eq!(line(&mut store, json!({"@type": "messageForumTopicIsClosedToggled", "is_closed": false})), "Topic reopened");
        assert_eq!(line(&mut store, json!({"@type": "messageForumTopicIsHiddenToggled", "is_hidden": true})), "General topic hidden");
    }

    #[test]
    fn reaction_visibility_follows_interaction_info() {
        let mut store = store();
        store.open_chat(5);
        let mut update = incoming(10, 5, 0);
        let info = json!({"reactions": {"can_get_added_reactions": true, "reactions": [{
            "type": {"@type": "reactionTypeEmoji", "emoji": "👍"}, "total_count": 4,
            "recent_sender_ids": [{"@type": "messageSenderUser", "user_id": 7}, {"@type": "messageSenderChat", "chat_id": -9}],
        }]}});
        update["message"]["interaction_info"] = info.clone();
        apply(&mut store, update);
        assert!(store.find_message(10).unwrap().can_get_added_reactions);
        assert_eq!(store.find_message(10).unwrap().reactions[0].recent, vec![Sender::User(7), Sender::Chat(-9)]);
        for value in [Value::Null, info] {
            apply(&mut store, json!({"@type": "updateMessageInteractionInfo", "chat_id": 5, "message_id": 10, "interaction_info": value}));
            assert_eq!(store.find_message(10).unwrap().can_get_added_reactions, !value.is_null());
        }
    }

    fn poll(flags: Value, chosen: &[usize]) -> Value {
        let options: Vec<Value> = (0..3)
            .map(|ix| json!({"text": {"text": format!("Option {ix}")}, "vote_percentage": 0, "is_chosen": chosen.contains(&ix)}))
            .collect();
        let mut poll = json!({"question": {"text": "Lunch?"}, "options": options, "total_voter_count": 0,
            "allows_multiple_answers": false, "allows_revoting": true, "can_see_results": false,
            "is_closed": false, "members_only": false});
        for (key, value) in flags.as_object().into_iter().flatten() {
            poll[key] = value.clone();
        }
        json!({"@type": "messagePoll", "poll": poll})
    }

    fn open_poll(content: Value) -> Store {
        let mut store = store();
        store.open_chat(5);
        let mut update = incoming(10, 5, 0);
        update["message"]["content"] = content;
        apply(&mut store, update);
        store
    }

    fn poll_update(store: &mut Store, content: Value) {
        apply(store, json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10, "new_content": content}));
    }

    #[test]
    fn poll_flags_are_read_from_new_and_old_tdlib() {
        let mut store = store();
        let content = store.parse_content(&poll(
            json!({"allows_multiple_answers": true, "allows_revoting": false, "can_see_results": true, "members_only": true}),
            &[],
        ));
        let Content::Poll { options, multiple: true, revoting: false, results: true, members_only: true, closed: false, .. } =
            &content
        else {
            panic!("{content:?}")
        };
        assert_eq!(options.len(), 3);

        // Without the flags: the type says it, and results follow a vote.
        let old = |kind: Value, chosen: bool| json!({"@type": "messagePoll", "poll": {"type": kind,
            "options": [{"text": {"text": "a"}, "is_chosen": chosen, "is_being_chosen": !chosen}]}});
        let content = store.parse_content(&old(json!({"@type": "pollTypeRegular", "allow_multiple_answers": true}), true));
        assert!(matches!(&content, Content::Poll { multiple: true, revoting: true, results: true, .. }));
        let content = store.parse_content(&old(json!({"@type": "pollTypeQuiz"}), false));
        let Content::Poll { options, multiple: false, revoting: false, results: false, .. } = &content else {
            panic!("{content:?}")
        };
        assert!(options[0].choosing && !options[0].chosen);
    }

    #[test]
    fn demo_poll_answers_come_back_as_results() {
        let td = crate::td::Td::start_demo().0;
        let request = |option_ids: Value| {
            let answer = td.request(json!({"@type": "setPollAnswer", "chat_id": 20, "message_id": 5 * (1 << 20), "option_ids": option_ids}));
            futures::executor::block_on(answer)
        };
        assert!(request(json!([])).is_ok());
        assert!(request(json!([1])).is_ok());
        assert!(request(json!([7])).is_err());
    }

    #[test]
    fn single_choice_poll_votes_once_and_shows_results() {
        let mut store = open_poll(poll(json!({}), &[]));
        assert_eq!(store.find_message(10).unwrap().poll_votable(), Some(false));
        // Not this chat's message, not an option.
        assert!(store.poll_tap(6, 10, 1).is_none());
        assert!(store.poll_tap(5, 10, 3).is_none());
        assert!(store.poll_tap(5, 10, -1).is_none());
        assert!(store.poll_submit(5, 10).is_none());
        assert!(store.poll_retract(5, 10).is_none());
        assert!(!store.poll_busy(5, 10));

        assert_eq!(
            store.poll_tap(5, 10, 1),
            Some(json!({"@type": "setPollAnswer", "chat_id": 5, "message_id": 10, "option_ids": [1]}))
        );
        // A second tap while the first is on its way does nothing.
        assert!(store.poll_busy(5, 10));
        assert!(store.poll_tap(5, 10, 1).is_none());
        assert!(store.poll_tap(5, 10, 2).is_none());

        // TDLib reports the vote in flight, then the outcome.
        let mut sending = poll(json!({}), &[]);
        sending["poll"]["options"][1]["is_being_chosen"] = json!(true);
        poll_update(&mut store, sending);
        store.poll_finished(5, 10, true);
        assert!(store.find_message(10).unwrap().poll_votable().is_none());
        assert!(store.poll_tap(5, 10, 2).is_none());
        assert!(!store.find_message(10).unwrap().poll_retractable());

        let mut voted = poll(json!({"can_see_results": true, "total_voter_count": 4}), &[1]);
        voted["poll"]["options"][1]["vote_percentage"] = json!(75);
        poll_update(&mut store, voted);
        let message = store.find_message(10).unwrap();
        let Content::Poll { options, voters: 4, results: true, .. } = &message.content else { panic!() };
        assert!(options[1].chosen && options[1].percent == 75);
        // Answered: read-only until the vote is taken back.
        assert!(message.poll_votable().is_none() && message.poll_retractable());
        assert!(store.poll_tap(5, 10, 2).is_none());
    }

    #[test]
    fn multiple_choice_poll_collects_ticks_until_submitted() {
        let mut store = open_poll(poll(json!({"allows_multiple_answers": true}), &[]));
        assert!(store.poll_submit(5, 10).is_none());
        for option in [2, 0, 1, 1] {
            assert!(store.poll_tap(5, 10, option).is_none());
        }
        assert_eq!(store.poll_draft(5, 10), [0, 2]);
        assert!(!store.poll_busy(5, 10));

        let request = store.poll_submit(5, 10).unwrap();
        assert_eq!(request, json!({"@type": "setPollAnswer", "chat_id": 5, "message_id": 10, "option_ids": [0, 2]}));
        // Nothing changes or is sent again while it is on its way.
        assert!(store.poll_submit(5, 10).is_none());
        assert!(store.poll_tap(5, 10, 1).is_none());
        assert_eq!(store.poll_draft(5, 10), [0, 2]);

        // A failed vote can be tried again as it was.
        store.poll_finished(5, 10, false);
        assert!(!store.poll_busy(5, 10));
        assert_eq!(store.poll_submit(5, 10), Some(request));
        store.poll_finished(5, 10, true);
        assert!(store.poll_draft(5, 10).is_empty());

        // Unticking everything leaves nothing to submit.
        store.poll_tap(5, 10, 1);
        store.poll_tap(5, 10, 1);
        assert!(store.poll_submit(5, 10).is_none());
    }

    #[test]
    fn closed_and_unsent_polls_are_read_only() {
        let mut store = open_poll(poll(json!({"allows_multiple_answers": true}), &[]));
        store.poll_tap(5, 10, 0);
        assert_eq!(store.poll_draft(5, 10), [0]);
        // Closing drops the ticks along with the chance to vote.
        poll_update(&mut store, poll(json!({"allows_multiple_answers": true, "is_closed": true}), &[]));
        assert!(store.poll_draft(5, 10).is_empty());
        assert!(store.poll_tap(5, 10, 0).is_none());
        assert!(store.poll_submit(5, 10).is_none());
        assert!(store.poll_draft(5, 10).is_empty());

        // A closed poll keeps our vote for good.
        poll_update(&mut store, poll(json!({"is_closed": true}), &[1]));
        assert!(store.poll_retract(5, 10).is_none());
        assert!(!store.poll_busy(5, 10));

        let mut pending = store.parse_message(&json!({"id": 11, "chat_id": 5, "content": poll(json!({}), &[]),
            "sending_state": {"@type": "messageSendingStatePending"}}));
        assert!(pending.poll_votable().is_none());
        pending.sending = Sending::Sent;
        assert_eq!(pending.poll_votable(), Some(false));
    }

    #[test]
    fn votes_are_retracted_only_where_allowed() {
        let mut store = open_poll(poll(json!({"allows_revoting": false}), &[1]));
        assert!(store.poll_retract(5, 10).is_none());

        poll_update(&mut store, poll(json!({}), &[1]));
        assert!(store.poll_retract(6, 10).is_none());
        assert_eq!(
            store.poll_retract(5, 10),
            Some(json!({"@type": "setPollAnswer", "chat_id": 5, "message_id": 10, "option_ids": []}))
        );
        assert!(store.poll_retract(5, 10).is_none());
        // Refused: the vote stands and can be retracted again.
        store.poll_finished(5, 10, false);
        assert!(store.poll_retract(5, 10).is_some());
        store.poll_finished(5, 10, true);

        // Taken back: the poll can be answered afresh.
        poll_update(&mut store, poll(json!({}), &[]));
        assert!(store.poll_retract(5, 10).is_none());
        assert!(store.poll_tap(5, 10, 0).is_some());
    }

    #[test]
    fn pin_state_follows_updates() {
        let mut store = store();
        store.open_chat(5);
        apply(&mut store, incoming(10, 5, 0));
        apply(&mut store, json!({"@type": "updateMessageIsPinned", "chat_id": 5, "message_id": 10, "is_pinned": true}));
        assert!(store.find_message(10).unwrap().pinned);
        apply(&mut store, json!({"@type": "updateMessageInteractionInfo", "chat_id": 5, "message_id": 10,
            "interaction_info": {"view_count": 3, "reply_info": {"reply_count": 2}}}));
        assert_eq!(store.find_message(10).unwrap().replies, Some(2));
    }

    #[test]
    fn participants_follow_order_and_leave() {
        let mut store = Store::new(Td::start_demo().0);
        let participant = |user: i64, order: &str, speaking: bool| {
            json!({"participant_id": {"@type": "messageSenderUser", "user_id": user}, "audio_source_id": user * 10,
                   "order": order, "is_speaking": speaking, "is_muted_for_all_users": !speaking,
                   "video_info": {"endpoint_id": if user == 3 { "cam3" } else { "" },
                                  "source_groups": [{"semantics": "SIM", "source_ids": [1, 2, -3]}]}})
        };
        store.apply_participant(7, &participant(2, "900", false));
        store.apply_participant(7, &participant(3, "1000", true));
        store.apply_participant(7, &participant(4, "950", false));
        let ids = |store: &Store| store.group_participants[&7].iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(&store), [Sender::User(3), Sender::User(4), Sender::User(2)]);
        let first = &store.group_participants[&7][0];
        assert!(first.speaking && !first.muted);
        assert_eq!(first.video.as_ref().unwrap().groups, [("SIM".to_string(), vec![1, 2, (-3i64) as u32])]);
        assert!(store.group_participants[&7][1].video.is_none());
        // An empty order removes the participant.
        store.apply_participant(7, &participant(4, "", false));
        assert_eq!(ids(&store), [Sender::User(3), Sender::User(2)]);
    }

    #[test]
    fn screen_shares_and_video_chat_rights_are_read() {
        let mut store = store();
        store.apply_participant(7, &json!({
            "participant_id": {"@type": "messageSenderUser", "user_id": 5}, "audio_source_id": 50, "order": "10",
            "screen_sharing_video_info": {"endpoint_id": "screen5", "is_paused": true,
                                          "source_groups": [{"semantics": "SIM", "source_ids": [7]}]}}));
        let sharer = &store.group_participants[&7][0];
        assert!(sharer.video.is_none());
        let screen = sharer.screen.as_ref().unwrap();
        assert!(screen.endpoint == "screen5" && screen.paused);

        let call = store.apply_group_call(&json!({"id": 7, "is_active": true, "can_be_managed": true}));
        assert!(store.group_calls[&call].can_be_managed);

        apply(&mut store, json!({"@type": "updateSupergroup", "supergroup": {"id": 8, "status":
            {"@type": "chatMemberStatusAdministrator", "rights": {"can_manage_video_chats": true}}}}));
        apply(&mut store, json!({"@type": "updateSupergroup", "supergroup": {"id": 9, "status":
            {"@type": "chatMemberStatusAdministrator", "rights": {"can_pin_messages": true}}}}));
        apply(&mut store, json!({"@type": "updateBasicGroup", "basic_group": {"id": 10, "status":
            {"@type": "chatMemberStatusCreator", "is_member": true}}}));
        apply(&mut store, json!({"@type": "updateBasicGroup", "basic_group": {"id": 11, "status":
            {"@type": "chatMemberStatusMember"}}}));
        let manages = |key: i64| store.groups[&key].manage_video_chats;
        assert!(manages(-8) && !manages(-9) && manages(10) && !manages(11));
    }

    #[test]
    fn sidebar_photo_uses_small_size_and_hides_spoilers_on_edit() {
        let mut store = store();
        let mut photo = json!({"@type": "messagePhoto", "caption": {"text": "a\nb"}, "photo": {"sizes": [
            {"width": 80, "height": 60, "photo": {"id": 11}},
            {"width": 800, "height": 600, "photo": {"id": 12}},
        ]}});
        store.apply_new_chat(&json!({"id": 5, "type": {"@type": "chatTypePrivate", "user_id": 5},
            "last_message": {"chat_id": 5, "id": 10, "is_outgoing": true, "content": photo}}));
        let chat = &store.chats[&5];
        assert!(chat.preview_sender.is_empty());
        assert_eq!(chat.preview.as_ref(), "a b");
        let media = chat.preview_media.as_ref().unwrap();
        assert_eq!((media.thumbnail, media.local_only), (11, 12));
        assert_eq!(preview_text(&chat.last.as_ref().unwrap().content).as_ref(), "Photo, a b");
        photo["has_spoiler"] = json!(true);
        apply(&mut store, json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10, "new_content": photo}));
        assert!(store.chats[&5].preview_media.is_none());
        photo["has_spoiler"] = json!(false);
        photo["is_secret"] = json!(true);
        apply(&mut store, json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10, "new_content": photo}));
        assert!(store.chats[&5].preview_media.is_none());
    }

    #[test]
    fn edits_replace_the_text_or_the_caption_where_it_stays() {
        let mut store = store();
        let new = json!({"@type": "formattedText", "text": "new"});
        let empty = json!({"@type": "formattedText", "text": " "});
        let mut parse = |content: Value| store.parse_message(&json!({"id": 7, "chat_id": 5, "is_outgoing": true, "content": content}));

        let plain = parse(json!({"@type": "messageText", "text": {"text": "old"}}));
        let request = plain.edit_request(new.clone()).unwrap();
        assert_eq!((&request["@type"], &request["chat_id"], &request["message_id"]), (&json!("editMessageText"), &json!(5), &json!(7)));
        assert_eq!(request["input_message_content"]["text"], new);
        assert!(plain.edit_request(empty.clone()).is_none());

        // A caption keeps its formatting and custom emoji while edited, and
        // its place above the media when sent back.
        let photo = json!({"@type": "messagePhoto", "show_caption_above_media": true, "photo": {"sizes": []}, "caption": {
            "text": "bo ✨", "entities": [
                entity(0, 2, "textEntityTypeBold"),
                {"offset": 3, "length": 1, "type": {"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": "44"}},
            ]}});
        let above = parse(photo.clone());
        assert!(above.can_edit_text() && above.caption_above);
        let source = above.markdown_source();
        assert_eq!(source.text.as_ref(), "**bo** ✨");
        assert_eq!(source.custom_emoji, vec![(7..10, 44)]);
        let request = above.edit_request(new.clone()).unwrap();
        assert_eq!(request["@type"], "editMessageCaption");
        assert_eq!((&request["chat_id"], &request["message_id"]), (&json!(5), &json!(7)));
        assert_eq!(request["caption"], new);
        assert_eq!(request["show_caption_above_media"], true);
        // A caption may be removed altogether.
        assert_eq!(above.edit_request(empty.clone()).unwrap()["caption"], empty);

        let below = parse(json!({"@type": "messageDocument", "document": {}, "caption": {"text": "old"}}));
        assert_eq!(below.edit_request(new.clone()).unwrap()["show_caption_above_media"], false);

        let sticker = parse(json!({"@type": "messageSticker", "sticker": {}}));
        assert!(!sticker.can_edit_text() && sticker.edit_request(new).is_none());

        // The place follows later edits made elsewhere.
        let mut moved = photo;
        store.apply_new_chat(&json!({"id": 5, "type": {"@type": "chatTypePrivate", "user_id": 5},
            "last_message": {"chat_id": 5, "id": 10, "is_outgoing": true, "content": moved}}));
        assert!(store.chats[&5].last.as_ref().unwrap().caption_above);
        moved["show_caption_above_media"] = json!(false);
        apply(&mut store, json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10, "new_content": moved}));
        assert!(!store.chats[&5].last.as_ref().unwrap().caption_above);
    }

    #[test]
    fn link_preview_options_are_kept_for_edits() {
        let mut store = store();
        let off = json!({"@type": "linkPreviewOptions", "is_disabled": true});
        let text = json!({"@type": "messageText", "text": {"text": "see x.io"}, "link_preview_options": off});
        let message = store.parse_message(&json!({"id": 7, "chat_id": 5, "is_outgoing": true, "content": text}));
        assert_eq!(message.link_options, off);
        let plain = store.parse_message(&json!({"id": 8, "chat_id": 5, "content": {"@type": "messageText", "text": {"text": "x.io"}}}));
        assert!(plain.link_options.is_null());
        // Captions carry no preview.
        let photo = json!({"@type": "messagePhoto", "photo": {"sizes": []}, "caption": {"text": "x.io"}, "link_preview_options": off});
        assert!(store.parse_message(&json!({"id": 9, "chat_id": 5, "content": photo})).link_options.is_null());

        // An edit made elsewhere brings its own options.
        store.apply_new_chat(&json!({"id": 5, "type": {"@type": "chatTypePrivate", "user_id": 5},
            "last_message": {"chat_id": 5, "id": 10, "is_outgoing": true, "content": text}}));
        assert_eq!(store.chats[&5].last.as_ref().unwrap().link_options, off);
        let above = json!({"@type": "linkPreviewOptions", "is_disabled": false, "url": "", "show_above_text": true});
        let mut edited = text;
        edited["link_preview_options"] = above.clone();
        apply(&mut store, json!({"@type": "updateMessageContent", "chat_id": 5, "message_id": 10, "new_content": edited}));
        assert_eq!(store.chats[&5].last.as_ref().unwrap().link_options, above);
    }

    #[test]
    fn sidebar_uses_only_thumbnails_for_downloads() {
        let mut store = store();
        let thumb = json!({"width": 64, "height": 64, "format": {"@type": "thumbnailFormatJpeg"}, "file": {"id": 15}});
        for raw in [
            json!({"@type": "messageVideo", "video": {"thumbnail": thumb}}),
            json!({"@type": "messageAnimation", "animation": {"thumbnail": thumb}}),
            json!({"@type": "messageVideoNote", "video_note": {"length": 64, "thumbnail": thumb}}),
            json!({"@type": "messageSticker", "sticker": {"thumbnail": thumb}}),
            json!({"@type": "messageDocument", "document": {"thumbnail": thumb}}),
        ] {
            let content = store.parse_content(&raw);
            assert_eq!(store.sidebar_media(&raw, &content).unwrap().thumbnail, 15);
        }
        let raw = json!({"@type": "messagePhoto", "photo": {"sizes": [{"width": 80, "height": 60, "photo": {"id": 12}}]}});
        let content = store.parse_content(&raw);
        assert_eq!(store.sidebar_media(&raw, &content).unwrap().thumbnail, 0);
    }

    #[test]
    fn preview_is_single_line() {
        let content = Content::Text(RichText::plain("one\ntwo"));
        assert_eq!(preview_text(&content).as_ref(), "one two");
    }

    fn photo_content(caption: &str, spoiler: bool) -> Value {
        json!({"@type": "messagePhoto", "has_spoiler": spoiler, "caption": {"text": caption}, "photo": {"minithumbnail": {"data": ""}, "sizes": [
            {"width": 90, "height": 90, "photo": {"id": 21}},
            {"width": 1280, "height": 1280, "photo": {"id": 22}},
        ]}})
    }

    #[test]
    fn reply_photo_keeps_small_thumb_caption_and_quote() {
        let mut store = store();
        let reply_to = |content: Value, quote: &str| {
            let mut reply = json!({"@type": "messageReplyToMessage", "chat_id": 5, "message_id": 10, "content": content});
            if !quote.is_empty() {
                reply["quote"] = json!({"text": {"text": quote}});
            }
            reply
        };
        let message = store.parse_message(&json!({
            "id": 30, "chat_id": 5, "content": {"@type": "messageText", "text": {"text": "back"}},
            "reply_to": reply_to(photo_content("Khudko hi salaam\nkardiya", false), ""),
        }));
        let reply = message.reply.unwrap();
        assert_eq!(reply.summary.as_ref(), "Khudko hi salaam kardiya");
        assert_eq!(reply.fallback.as_ref(), "Photo, Khudko hi salaam kardiya");
        assert!(reply.quote.is_empty());
        let thumb = reply.thumb.unwrap();
        assert_eq!((thumb.thumbnail, thumb.local_only), (21, 22));

        let quoted = store.parse_message(&json!({
            "id": 31, "chat_id": 5, "content": {"@type": "messageText", "text": {"text": "q"}},
            "reply_to": reply_to(photo_content("caption", false), "just this"),
        }));
        let reply = quoted.reply.unwrap();
        assert_eq!(reply.quote.as_ref(), "just this");
        assert!(reply.summary.is_empty());
        assert!(reply.thumb.is_some());

        let hidden = store.parse_message(&json!({
            "id": 32, "chat_id": 5, "content": {"@type": "messageText", "text": {"text": "s"}},
            "reply_to": reply_to(photo_content("secret", true), ""),
        }));
        let reply = hidden.reply.unwrap();
        assert!(reply.thumb.is_none());
        assert_eq!(reply.summary.as_ref(), "Photo, secret");

        let expired = store.parse_message(&json!({
            "id": 33, "chat_id": 5, "content": {"@type": "messageText", "text": {"text": "e"}},
            "reply_to": {"@type": "messageReplyToMessage", "chat_id": 5, "message_id": 10,
                "content": {"@type": "messageExpiredPhoto"}},
        }));
        let reply = expired.reply.unwrap();
        assert!(reply.thumb.is_none());
        assert_eq!(reply.fallback.as_ref(), "Photo expired");

        let video = json!({"@type": "messageVideo", "caption": {"text": "clip"}, "video": {
            "thumbnail": {"width": 40, "height": 40, "format": {"@type": "thumbnailFormatJpeg"}, "file": {"id": 41}},
            "video": {"id": 42},
        }});
        let message = store.parse_message(&json!({
            "id": 34, "chat_id": 5, "content": {"@type": "messageText", "text": {"text": "v"}},
            "reply_to": reply_to(video, ""),
        }));
        let reply = message.reply.unwrap();
        assert_eq!(reply.thumb.unwrap().thumbnail, 41);
        assert_eq!(reply.summary.as_ref(), "clip");
        assert_eq!(reply_snippet(&Content::Photo { picture: None, caption: RichText::plain("") }, true).as_ref(), "Photo");
    }

    #[test]
    fn cached_reply_original_stays_in_its_chat() {
        let mut store = store();
        store.apply_new_chat(&json!({"id": 5, "type": {"@type": "chatTypePrivate", "user_id": 5},
            "last_message": {"chat_id": 5, "id": 10, "content": photo_content("from five", false)}}));
        store.apply_new_chat(&json!({"id": 9, "type": {"@type": "chatTypePrivate", "user_id": 9},
            "last_message": {"chat_id": 9, "id": 10, "content": {"@type": "messageText", "text": {"text": "from nine"}}}}));
        store.open_chat(5);
        apply(&mut store, json!({"@type": "updateNewMessage", "message": {"id": 10, "chat_id": 5, "content": photo_content("from five", false)}}));
        let loaded = store.cached_in_chat(5, 10).unwrap();
        assert_eq!(loaded.chat_id, 5);
        assert!(loaded.thumb.is_some());
        assert_eq!(store.cached_in_chat(9, 10).unwrap().chat_id, 9);
        assert!(store.cached_in_chat(9, 10).unwrap().thumb.is_none());
        assert!(store.cached_in_chat(5, 99).is_none());
    }

    fn saved_ready() -> Store {
        let mut store = store();
        store.me = 42;
        store.connection = Connection::Ready;
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 42, "title": "Saved Messages",
            "type": {"@type": "chatTypePrivate", "user_id": 42},
        }}));
        store
    }

    fn saved_text(id: i64, text: &str) -> Value {
        json!({
            "id": id, "chat_id": 42, "is_outgoing": true, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 42},
            "content": {"@type": "messageText", "text": {"text": text, "entities": []}},
        })
    }

    fn saved_note(id: i32, date: i64, show_preview: bool, message: Value) -> Value {
        json!({
            "id": id, "date": date, "is_silent": false,
            "type": {"@type": "notificationTypeNewMessage", "message": message, "show_preview": show_preview},
        })
    }

    fn saved_group(chat_id: i64, group_type: &str, notes: Value, removed: Value) -> Value {
        json!({
            "@type": "updateNotificationGroup",
            "notification_group_id": 1,
            "type": {"@type": group_type},
            "chat_id": chat_id,
            "notification_settings_chat_id": chat_id,
            "notification_sound_id": "0",
            "total_count": 1,
            "added_notifications": notes,
            "removed_notification_ids": removed,
        })
    }

    #[test]
    fn saved_messages_reminder_uses_explicit_notification_only() {
        let mut store = saved_ready();
        let now = crate::util::now();
        let mut message = saved_text(10, "buy milk");
        message["topic_id"] = json!({"@type": "messageTopicForum", "forum_topic_id": 3});
        message["contains_unread_mention"] = json!(true);
        let mut changes = Changes::default();
        store.apply(
            &saved_group(42, "notificationGroupTypeMessages", json!([saved_note(7, now, true, message)]), json!([])),
            &mut changes,
        );
        assert!(!changes.repaint);
        assert_eq!(changes.notify.len(), 1);
        assert_eq!(
            (changes.notify[0].0, changes.notify[0].1, changes.notify[0].2, changes.notify[0].3),
            (42, 3, 10, true)
        );
        assert_eq!(changes.notify[0].4.as_ref(), "buy milk");

        // A plain save, including an outgoing write, is not a reminder.
        changes.notify.clear();
        store.apply(&json!({"@type": "updateNewMessage", "message": saved_text(11, "just saved")}), &mut changes);
        assert!(changes.notify.is_empty());

        changes.notify.clear();
        store.apply(
            &saved_group(42, "notificationGroupTypeMessages", json!([saved_note(8, now, false, saved_text(12, "secret errand"))]), json!([])),
            &mut changes,
        );
        assert_eq!(changes.notify.len(), 1);
        assert_eq!(changes.notify[0].4.as_ref(), "New message");
        assert!(!changes.notify[0].4.contains("secret"));

        // The same message is not delivered twice, nor when it is dismissed in the same update.
        store.apply(
            &saved_group(42, "notificationGroupTypeMessages", json!([
                saved_note(8, now, true, saved_text(12, "secret errand")),
                saved_note(8, now, true, saved_text(13, "second")),
            ]), json!([])),
            &mut changes,
        );
        assert_eq!(changes.notify.len(), 1);
        store.apply(
            &saved_group(42, "notificationGroupTypeMessages", json!([saved_note(9, now, true, saved_text(14, "gone"))]), json!([9])),
            &mut changes,
        );
        assert_eq!(changes.notify.len(), 1);

        let mut later = saved_text(15, "tomorrow");
        later["scheduling_state"] = json!({"@type": "messageSchedulingStateSendAtDate", "send_date": now + 86_400, "repeat_period": 0});
        let mut pending = saved_text(16, "sending");
        pending["sending_state"] = json!({"@type": "messageSendingStatePending"});
        let mut incoming = saved_text(17, "not me");
        incoming["is_outgoing"] = json!(false);
        let mut anon = saved_text(18, "anon");
        anon["sender_id"] = json!({"@type": "messageSenderUser", "user_id": 0});
        let mut other_sender = saved_text(19, "other");
        other_sender["sender_id"] = json!({"@type": "messageSenderUser", "user_id": 5});
        let mut service = saved_text(20, "shot");
        service["content"] = json!({"@type": "messageScreenshotTaken"});
        let mut foreign = saved_text(21, "elsewhere");
        foreign["chat_id"] = json!(99);
        let quiet = [
            saved_group(99, "notificationGroupTypeMessages", json!([saved_note(21, now, true, saved_text(22, "other chat"))]), json!([])),
            saved_group(42, "notificationGroupTypeCalls", json!([saved_note(22, now, true, saved_text(23, "call"))]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(23, now - 121, true, saved_text(24, "old"))]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(24, now, true, later)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(25, now, true, pending)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(26, now, true, incoming)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(27, now, true, anon)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(28, now, true, other_sender)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(29, now, true, service)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([saved_note(30, now, true, foreign)]), json!([])),
            saved_group(42, "notificationGroupTypeMessages", json!([{
                "id": 31, "date": now, "is_silent": false,
                "type": {"@type": "notificationTypeNewSecretChat"},
            }]), json!([])),
        ];
        for update in quiet {
            store.apply(&update, &mut changes);
        }
        assert_eq!(changes.notify.len(), 1);

        store.connection = Connection::Updating;
        store.apply(
            &saved_group(42, "notificationGroupTypeMessages", json!([saved_note(32, now, true, saved_text(25, "history"))]), json!([])),
            &mut changes,
        );
        assert_eq!(changes.notify.len(), 1);

        store.connection = Connection::Ready;
        store.me = 0;
        store.apply(
            &saved_group(42, "notificationGroupTypeMessages", json!([saved_note(33, now, true, saved_text(26, "unknown"))]), json!([])),
            &mut changes,
        );
        assert_eq!(changes.notify.len(), 1);
    }

    #[test]
    fn safe_preview_masks_spoilers_before_truncation() {
        let text = rich("😀 keep секрет ✨ tail", json!([entity(8, 6, "textEntityTypeSpoiler")]));
        assert_eq!(&text.text[text.entities[0].0.clone()], "секрет");
        assert_eq!(safe_preview(&text, false).as_ref(), "😀 keep ······ ✨ tail");
        assert_eq!(text.text.as_ref(), "😀 keep секрет ✨ tail");

        let long = format!("{}hidden{}", "a".repeat(158), "z".repeat(8));
        let spoiler = RichText {
            text: long.clone().into(),
            entities: vec![(158..164, Entity::Spoiler)],
            custom_emoji: Vec::new(),
        };
        let preview = safe_preview(&spoiler, false);
        assert_eq!(preview.chars().count(), 160);
        assert!(!preview.contains("hidden"));
        assert!(preview.starts_with(&"a".repeat(158)));
        assert_eq!(spoiler.text.as_ref(), long);

        let broken = RichText { text: "hello".into(), entities: vec![(1..99, Entity::Spoiler)], custom_emoji: Vec::new() };
        assert_eq!(safe_preview(&broken, false).as_ref(), "hello");
    }

    #[test]
    fn login_codes_mask_only_for_telegram_service_ids() {
        let english = RichText::plain("Login code: 12345. Do not give this code to anyone.");
        assert_eq!(safe_preview(&english, true).as_ref(), "Login code: ·····. Do not give this code to anyone.");
        assert_eq!(safe_preview(&english, false).as_ref(), "Login code: 12345. Do not give this code to anyone.");

        let localized = RichText::plain("Код для входа: 12-345. Никому не сообщайте.");
        assert_eq!(safe_preview(&localized, true).as_ref(), "Код для входа: ··-···. Никому не сообщайте.");

        let spaced = RichText::plain("Your code is 1 2 3 4 5 thanks");
        assert_eq!(safe_preview(&spaced, true).as_ref(), "Your code is · · · · · thanks");
        let six = RichText::plain("Login code: 1 2 3 4 5 6");
        assert_eq!(safe_preview(&six, true).as_ref(), "Login code: · · · · · ·");

        let year = RichText::plain("Meet at 18:30, room 12, year 2024");
        assert_eq!(safe_preview(&year, true).as_ref(), "Meet at 18:30, room 12, year 2024");
        assert_eq!(english.text.as_ref(), "Login code: 12345. Do not give this code to anyone.");

        let long = RichText::plain("Login code: 1234567.");
        assert_eq!(safe_preview(&long, true).as_ref(), "Login code: ·······.");
        let long_spaced = RichText::plain("Login code: 1 2 3 4 5 6 7");
        assert_eq!(safe_preview(&long_spaced, true).as_ref(), "Login code: · · · · · · ·");

        let arabic = RichText::plain("رمز الدخول: ١٢٣٤٥");
        assert_eq!(safe_preview(&arabic, true).as_ref(), "رمز الدخول: ·····");
        let wide = RichText::plain("Login code: １２３４５");
        assert_eq!(safe_preview(&wide, true).as_ref(), "Login code: ·····");

        // Spoiler covers only the tail of the code; remaining digits stay hidden.
        let mixed = rich("Login code: 12345.", json!([entity(14, 3, "textEntityTypeSpoiler")]));
        assert_eq!(&mixed.text[mixed.entities[0].0.clone()], "345");
        let hidden = safe_preview(&mixed, true);
        assert_eq!(hidden.as_ref(), "Login code: ·····.");
        assert!(!hidden.contains('1') && !hidden.contains('2'));
        assert_eq!(safe_preview(&mixed, false).as_ref(), "Login code: 12···.");
        assert_eq!(mixed.text.as_ref(), "Login code: 12345.");
    }

    #[test]
    fn chat_list_edits_and_notifications_hide_spoilers_and_service_codes() {
        let mut store = store();
        let mut changes = Changes::default();
        store.apply(&json!({"@type": "updateConnectionState", "state": {"@type": "connectionStateReady"}}), &mut changes);
        store.me = 1;

        store.apply(&json!({"@type": "updateNewChat", "chat": {
            "id": 5, "title": "Telegram", "type": {"@type": "chatTypePrivate", "user_id": 5},
            "last_message": {"id": 10, "chat_id": 5, "is_outgoing": false, "date": crate::util::now(),
                "sender_id": {"@type": "messageSenderUser", "user_id": 5},
                "content": {"@type": "messageText", "text": {"text": "room 12345", "entities": []}}},
        }}), &mut changes);
        assert_eq!(store.chats[&5].preview.as_ref(), "room 12345");

        store.apply(&json!({"@type": "updateNewChat", "chat": {
            "id": 777000, "title": "Служба", "type": {"@type": "chatTypePrivate", "user_id": 777000},
            "last_message": {"id": 11, "chat_id": 777000, "is_outgoing": false, "date": crate::util::now(),
                "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
                "content": {"@type": "messageText", "text": {"text": "Login code: 54321. Keep it private.", "entities": []}}},
        }}), &mut changes);
        assert_eq!(store.chats[&777000].preview.as_ref(), "Login code: ·····. Keep it private.");
        let Content::Text(raw) = &store.chats[&777000].last.as_ref().unwrap().content else { panic!("text") };
        assert_eq!(raw.text.as_ref(), "Login code: 54321. Keep it private.");

        changes.notify.clear();
        store.apply(&json!({"@type": "updateNewMessage", "message": {
            "id": 12, "chat_id": 777000, "is_outgoing": false, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
            "content": {"@type": "messageText", "text": {"text": "Код для входа: 1 2 3 4 5", "entities": []}},
        }}), &mut changes);
        assert_eq!(changes.notify.len(), 1);
        assert_eq!(changes.notify[0].4.as_ref(), "Код для входа: · · · · ·");

        store.apply(&json!({"@type": "updateMessageContent", "chat_id": 777000, "message_id": 12, "new_content": {
            "@type": "messageText", "text": {"text": "Login code: 12-345.", "entities": []},
        }}), &mut changes);
        store.apply(&json!({"@type": "updateChatLastMessage", "chat_id": 777000, "last_message": {
            "id": 12, "chat_id": 777000, "is_outgoing": false, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
            "content": {"@type": "messageText", "text": {"text": "Login code: 12-345.", "entities": []}},
        }, "positions": []}), &mut changes);
        assert_eq!(store.chats[&777000].preview.as_ref(), "Login code: ··-···.");

        let photo = json!({"@type": "messagePhoto", "caption": {"text": "see secret ✨", "entities": [
            {"offset": 4, "length": 6, "type": {"@type": "textEntityTypeSpoiler"}},
        ]}, "photo": {"sizes": [
            {"width": 80, "height": 60, "photo": {"id": 11}},
            {"width": 800, "height": 600, "photo": {"id": 12}},
        ]}});
        store.apply_new_chat(&json!({"id": 8, "type": {"@type": "chatTypePrivate", "user_id": 8},
            "last_message": {"chat_id": 8, "id": 20, "is_outgoing": true, "content": photo}}));
        assert_eq!(store.chats[&8].preview.as_ref(), "see ······ ✨");
        assert_eq!(preview_text(&store.chats[&8].last.as_ref().unwrap().content).as_ref(), "Photo, see ······ ✨");
        assert_eq!(reply_snippet(&store.chats[&8].last.as_ref().unwrap().content, true).as_ref(), "see ······ ✨");
        let Content::Photo { caption, .. } = &store.chats[&8].last.as_ref().unwrap().content else { panic!("photo") };
        assert_eq!(caption.text.as_ref(), "see secret ✨");

        let reply = store.parse_message(&json!({
            "id": 30, "chat_id": 777000, "content": {"@type": "messageText", "text": {"text": "ok"}},
            "reply_to": {"@type": "messageReplyToMessage", "chat_id": 777000, "message_id": 11,
                "origin": {"@type": "messageOriginUser", "sender_user_id": 777000},
                "content": {"@type": "messageText", "text": {"text": "Login code: 54321.", "entities": []}}},
        }));
        let reply = reply.reply.unwrap();
        assert_eq!(reply.summary.as_ref(), "Login code: ·····.");
        assert_eq!(reply.fallback.as_ref(), "Login code: ·····.");

        store.apply(&json!({"@type": "updateNewChat", "chat": {
            "id": 9, "title": "Ada", "type": {"@type": "chatTypePrivate", "user_id": 9},
        }}), &mut changes);
        let forwarded = json!({
            "id": 40, "chat_id": 9, "is_outgoing": false, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 9},
            "forward_info": {"origin": {"@type": "messageOriginUser", "sender_user_id": 777000}},
            "content": {"@type": "messageText", "text": {"text": "Login code: 13579.", "entities": []}},
        });
        store.apply(&json!({"@type": "updateChatLastMessage", "chat_id": 9, "last_message": forwarded, "positions": []}), &mut changes);
        assert_eq!(store.chats[&9].preview.as_ref(), "Login code: ·····.");
        let loaded = store.parse_message(&forwarded);
        assert_eq!(loaded.forward_origin, Origin::User(777000));
        assert_eq!(message_snippet(&loaded, false).as_ref(), "Login code: ·····.");
        assert_eq!(loaded.copy_text().as_ref(), "Login code: 13579.");

        changes.notify.clear();
        store.apply(&json!({"@type": "updateNewMessage", "message": {
            "id": 41, "chat_id": 9, "is_outgoing": false, "date": crate::util::now(),
            "sender_id": {"@type": "messageSenderUser", "user_id": 9},
            "forward_info": {"origin": {"@type": "messageOriginChat", "sender_chat_id": 777000}},
            "content": {"@type": "messageText", "text": {"text": "Login code: 24680.", "entities": []}},
        }}), &mut changes);
        assert_eq!(changes.notify.len(), 1);
        assert_eq!(changes.notify[0].4.as_ref(), "Login code: ·····.");
    }
}
