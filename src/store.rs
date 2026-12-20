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

fn present(v: &Value) -> bool {
    v.is_object()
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
    pub is_deleted: bool,
    pub premium: bool,
    pub verified: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatKind {
    Private { user_id: i64 },
    Secret { user_id: i64 },
    BasicGroup { id: i64 },
    Supergroup { id: i64 },
    Channel { id: i64 },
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
pub struct Chat {
    pub id: i64,
    pub title: SharedString,
    pub kind: ChatKind,
    pub photo: Option<i32>,
    pub accent: i32,
    positions: Vec<Position>,
    pub unread: i32,
    pub mentions: i32,
    pub marked_unread: bool,
    mute_for: i32,
    use_default_mute: bool,
    pub last_read_inbox: i64,
    pub last_read_outbox: i64,
    pub last: Option<Message>,
    /// One-line preview of the last message, precomputed.
    pub preview: SharedString,
    /// Sender prefix for the preview ("You", "Alice"), if it should be shown.
    pub preview_sender: SharedString,
    pub draft: SharedString,
}

impl Chat {
    pub fn is_pinned(&self, list: ListKey) -> bool {
        self.positions.iter().any(|p| p.list == list && p.pinned)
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
    /// Clickable; the string is the URL to open.
    Link(SharedString),
    /// Highlighted but not a URL (mentions, hashtags, bot commands).
    Accent,
}

#[derive(Clone, Debug, Default)]
pub struct RichText {
    pub text: SharedString,
    /// UTF-8 byte ranges, sorted by start.
    pub entities: Vec<(Range<usize>, Entity)>,
}

impl RichText {
    pub fn plain(text: impl Into<SharedString>) -> Self {
        RichText { text: text.into(), entities: Vec::new() }
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// Rebuild Telegram markdown from the entities, for editing a sent message.
    pub fn to_markdown(&self) -> String {
        // (byte offset, is_close, order, marker)
        let mut inserts: Vec<(usize, bool, usize, String)> = Vec::new();
        for (order, (range, entity)) in self.entities.iter().enumerate() {
            let slice = &self.text[range.clone()];
            let (open, close) = match entity {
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
        let mut out = self.text.to_string();
        for (offset, _, _, marker) in inserts {
            out.insert_str(offset, &marker);
        }
        out
    }

    fn parse(v: &Value) -> RichText {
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
        for e in raw {
            let start = at(int(&e["offset"]).max(0) as usize);
            let end = at((int(&e["offset"]) + int(&e["length"])).max(0) as usize);
            if start >= end || !text.is_char_boundary(start) || !text.is_char_boundary(end) {
                continue;
            }
            let slice = &text[start..end];
            let kind = match st(&e["type"]["@type"]) {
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
                "textEntityTypeMentionName"
                | "textEntityTypeHashtag"
                | "textEntityTypeCashtag"
                | "textEntityTypeBotCommand" => Entity::Accent,
                _ => continue,
            };
            entities.push((start..end, kind));
        }
        entities.sort_by_key(|(range, _)| range.start);
        RichText { text: text.to_string().into(), entities }
    }
}

#[derive(Clone, Debug)]
pub struct Picture {
    pub file: i32,
    pub width: f32,
    pub height: f32,
    /// Tiny inline JPEG shown while the real file downloads.
    pub mini: Option<Arc<gpui::Image>>,
}

#[derive(Clone, Debug)]
pub struct PollOption {
    pub text: SharedString,
    pub percent: i32,
    pub chosen: bool,
}

#[derive(Clone, Debug)]
pub enum Content {
    Text(RichText),
    Photo { picture: Option<Picture>, caption: RichText },
    Video { thumb: Option<Picture>, file: i32, duration: i32, gif: bool, caption: RichText },
    VideoNote { thumb: Option<Picture>, file: i32, duration: i32 },
    Sticker { picture: Option<Picture>, emoji: SharedString },
    Document { name: SharedString, size: i64, file: i32, caption: RichText },
    Audio { title: SharedString, performer: SharedString, duration: i32, file: i32, caption: RichText },
    Voice { duration: i32, file: i32, caption: RichText, transcript: SharedString, transcribing: bool },
    Location,
    Contact { name: SharedString, phone: SharedString },
    Poll { question: SharedString, options: Vec<PollOption>, voters: i32, closed: bool },
    Call { video: bool, duration: i32, missed: bool },
    /// Centered system line ("Alice joined the group").
    Service(SharedString),
    Unsupported(SharedString),
}

#[derive(Clone, Debug)]
pub struct Reply {
    pub message_id: i64,
    pub same_chat: bool,
    /// Quote text, when TDLib includes it inline.
    pub quote: SharedString,
    pub origin: SharedString,
}

#[derive(Clone, Debug)]
pub struct Reaction {
    /// Custom emoji id (Premium reactions), or 0 for a standard emoji.
    pub custom: i64,
    pub emoji: SharedString,
    pub count: i32,
    pub chosen: bool,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub id: i64,
    pub chat_id: i64,
    pub sender: Sender,
    pub outgoing: bool,
    pub date: i64,
    pub edited: bool,
    #[allow(dead_code)]
    pub channel_post: bool,
    pub content: Content,
    pub reply: Option<Reply>,
    pub forwarded_from: SharedString,
    pub reactions: Vec<Reaction>,
    pub views: i32,
    pub sending: Sending,
    /// Mentions us (or replies to us) and hasn't been read yet.
    pub mention: bool,
    #[allow(dead_code)]
    pub signature: SharedString,
    #[allow(dead_code)]
    pub album: i64,
}

impl Message {
    pub fn is_service(&self) -> bool {
        matches!(self.content, Content::Service(_))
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

    pub fn is_text(&self) -> bool {
        matches!(self.content, Content::Text(_))
    }

    /// Message text as editable markdown (formatting turned back into syntax).
    pub fn markdown_source(&self) -> String {
        match &self.content {
            Content::Text(text) => text.to_markdown(),
            _ => self.copy_text().to_string(),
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
}

impl OpenChat {
    pub fn index_of(&self, message_id: i64) -> Option<usize> {
        self.messages.binary_search_by_key(&message_id, |m| m.id).ok()
    }
}

#[derive(Default)]
pub struct Changes {
    /// Something visible changed; the UI should repaint.
    pub repaint: bool,
    /// A typing indicator was added and needs a timer to expire it.
    pub typing: bool,
    /// Incoming messages worth a system notification.
    pub notify: Vec<(i64, SharedString, SharedString)>,
}

pub struct Store {
    pub td: Arc<Td>,
    pub auth: Auth,
    pub connection: Connection,
    pub me: i64,
    pub users: HashMap<i64, User>,
    pub chats: HashMap<i64, Chat>,
    pub member_counts: HashMap<i64, i32>,
    /// Supergroup/channel ids Telegram has verified.
    pub verified_groups: HashSet<i64>,
    /// Custom emoji id -> image file, for Premium reactions.
    custom_emoji: HashMap<i64, i32>,
    wanted_custom_emoji: Vec<i64>,
    requested_custom_emoji: HashSet<i64>,
    /// Supergroup/channel id -> whether we may post there (owner or admin).
    pub can_post: HashMap<i64, bool>,
    pub folders: Vec<Folder>,
    files: HashMap<i32, SharedString>,
    requested_files: RefCell<HashSet<i32>>,
    lists: HashMap<ListKey, Vec<i64>>,
    dirty_lists: HashSet<ListKey>,
    scope_muted: [bool; 3],
    pub open: Option<OpenChat>,
    typing: HashMap<i64, Vec<(Sender, &'static str, Instant)>>,
    /// Unread messages in unmuted chats of the main list (the Dock badge).
    pub badge_count: i32,
    /// Unread chat count per list, as reported by TDLib.
    pub unread_by_list: HashMap<ListKey, i32>,
}

const TYPING_TTL: Duration = Duration::from_secs(6);

impl Store {
    pub fn new(td: Arc<Td>) -> Self {
        Store {
            td,
            auth: Auth::Starting,
            connection: Connection::Connecting,
            me: 0,
            users: HashMap::new(),
            chats: HashMap::new(),
            member_counts: HashMap::new(),
            can_post: HashMap::new(),
            verified_groups: HashSet::new(),
            custom_emoji: HashMap::new(),
            wanted_custom_emoji: Vec::new(),
            requested_custom_emoji: HashSet::new(),
            folders: Vec::new(),
            files: HashMap::new(),
            requested_files: RefCell::new(HashSet::new()),
            lists: HashMap::new(),
            dirty_lists: HashSet::new(),
            scope_muted: [false; 3],
            open: None,
            typing: HashMap::new(),
            badge_count: 0,
            unread_by_list: HashMap::new(),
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
            return Some(path.clone());
        }
        self.download(file_id, 8);
        None
    }

    fn want_custom_emoji(&mut self, reactions: &[Reaction]) {
        for reaction in reactions {
            if reaction.custom != 0 && self.requested_custom_emoji.insert(reaction.custom) {
                self.wanted_custom_emoji.push(reaction.custom);
            }
        }
    }

    /// Custom emoji ids whose artwork still needs fetching.
    pub fn take_wanted_custom_emoji(&mut self) -> Vec<i64> {
        std::mem::take(&mut self.wanted_custom_emoji)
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
        }
    }

    /// Downloaded image for a custom emoji, if we have it yet.
    pub fn custom_emoji_path(&self, id: i64) -> Option<SharedString> {
        self.file_path(*self.custom_emoji.get(&id)?)
    }

    /// Whether a chat's counterpart is a Premium user / is verified.
    pub fn chat_badges(&self, chat: &Chat) -> (bool, bool) {
        match chat.kind {
            ChatKind::Private { user_id } | ChatKind::Secret { user_id } => self
                .users
                .get(&user_id)
                .map(|u| (u.premium && user_id != self.me, u.verified))
                .unwrap_or_default(),
            ChatKind::Supergroup { id } | ChatKind::Channel { id } => (false, self.verified_groups.contains(&id)),
            ChatKind::BasicGroup { .. } => (false, false),
        }
    }

    /// Local path of a file only if already downloaded; never starts a download.
    pub fn file_path_if_ready(&self, file_id: i32) -> Option<SharedString> {
        self.files.get(&file_id).cloned()
    }

    pub fn download(&self, file_id: i32, priority: i32) {
        if file_id != 0 && self.requested_files.borrow_mut().insert(file_id) {
            self.td.send(json!({
                "@type": "downloadFile", "file_id": file_id, "priority": priority,
                "offset": 0, "limit": 0, "synchronous": false,
            }));
        }
    }

    pub fn is_downloading(&self, file_id: i32) -> bool {
        !self.files.contains_key(&file_id) && self.requested_files.borrow().contains(&file_id)
    }

    pub fn is_muted(&self, chat: &Chat) -> bool {
        if chat.use_default_mute {
            self.scope_muted[chat.scope() as usize]
        } else {
            chat.mute_for > 0
        }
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

    // -- open chat ---------------------------------------------------------

    pub fn open_chat(&mut self, chat_id: i64) {
        if let Some(previous) = self.open.take() {
            self.td.send(json!({"@type": "closeChat", "chat_id": previous.chat_id}));
        }
        self.td.send(json!({"@type": "openChat", "chat_id": chat_id}));
        self.open = Some(OpenChat {
            chat_id,
            messages: Vec::new(),
            list: ListState::new(0, ListAlignment::Bottom, px(1200.)),
            loading_older: false,
            reached_top: false,
        });
    }

    pub fn close_chat(&mut self) {
        if let Some(previous) = self.open.take() {
            self.td.send(json!({"@type": "closeChat", "chat_id": previous.chat_id}));
        }
    }

    /// Merge a page of history (any order) into the open chat.
    pub fn merge_history(&mut self, chat_id: i64, page: &Value) -> usize {
        let parsed: Vec<Message> = page["messages"]
            .as_array()
            .map(|a| a.iter().filter(|m| present(m)).map(|m| self.parse_message(m)).collect())
            .unwrap_or_default();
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
        let Some(open) = &self.open else { return };
        let Some(chat) = self.chats.get(&open.chat_id) else { return };
        let unread: Vec<i64> = open
            .messages
            .iter()
            .rev()
            .take_while(|m| m.id > chat.last_read_inbox)
            .filter(|m| !m.outgoing && m.sending == Sending::Sent)
            .map(|m| m.id)
            .collect();
        if !unread.is_empty() {
            self.td.send(json!({
                "@type": "viewMessages", "chat_id": open.chat_id,
                "message_ids": unread, "force_read": true,
            }));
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
            "updateOption" => {
                if st(&update["name"]) == "my_id" {
                    self.me = int(&update["value"]["value"]);
                } else {
                    changes.repaint = false;
                }
            }
            "updateUser" => self.apply_user(&update["user"]),
            "updateUserStatus" => {
                let status = parse_status(&update["status"]);
                if let Some(user) = self.users.get_mut(&int(&update["user_id"])) {
                    user.status = status;
                }
            }
            "updateBasicGroup" => {
                let group = &update["basic_group"];
                self.member_counts.insert(int(&group["id"]), int(&group["member_count"]) as i32);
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
                if boolean(&group["verification_status"]["is_verified"]) {
                    self.verified_groups.insert(int(&group["id"]));
                }
            }
            "updateNewChat" => self.apply_new_chat(&update["chat"]),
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
                let last = present(&update["last_message"])
                    .then(|| self.parse_message(&update["last_message"]));
                self.set_last_message(chat_id, last);
                self.set_positions(chat_id, &update["positions"]);
            }
            "updateChatPosition" => {
                let chat_id = int(&update["chat_id"]);
                self.set_position(chat_id, &update["position"]);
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
                    chat.mute_for = int(&settings["mute_for"]) as i32;
                    chat.use_default_mute = boolean(&settings["use_default_mute_for"]);
                }
            }
            "updateScopeNotificationSettings" => {
                let scope = match st(&update["scope"]["@type"]) {
                    "notificationSettingsScopePrivateChats" => Scope::Private,
                    "notificationSettingsScopeGroupChats" => Scope::Group,
                    _ => Scope::Channel,
                };
                self.scope_muted[scope as usize] =
                    int(&update["notification_settings"]["mute_for"]) > 0;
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
                changes.repaint = self.note_file(&update["file"]);
            }
            "updateNewMessage" => {
                let message = self.parse_message(&update["message"]);
                self.maybe_notify(&message, changes);
                self.clear_typing(message.chat_id, message.sender);
                if let Some(open) = self.open.as_mut().filter(|o| o.chat_id == message.chat_id) {
                    insert_message(open, message);
                }
            }
            "updateMessageSendSucceeded" | "updateMessageSendFailed" => {
                let message = self.parse_message(&update["message"]);
                let old_id = int(&update["old_message_id"]);
                if let Some(open) = self.open.as_mut().filter(|o| o.chat_id == message.chat_id) {
                    remove_message(open, old_id);
                    insert_message(open, message);
                }
            }
            "updateMessageContent" => {
                let content = self.parse_content(&update["new_content"]);
                self.with_open_message(update, |message| message.content = content);
            }
            "updateMessageEdited" => {
                let edited = int(&update["edit_date"]) > 0;
                self.with_open_message(update, |message| message.edited = edited);
            }
            "updateMessageInteractionInfo" => {
                let (views, reactions) = parse_interaction(&update["interaction_info"]);
                self.want_custom_emoji(&reactions);
                self.with_open_message(update, |message| {
                    message.views = views;
                    message.reactions = reactions;
                });
            }
            "updateDeleteMessages" => {
                // `from_cache` means TDLib merely evicted them from memory.
                if boolean(&update["from_cache"]) {
                    changes.repaint = false;
                    return;
                }
                let chat_id = int(&update["chat_id"]);
                if let Some(open) = self.open.as_mut().filter(|o| o.chat_id == chat_id) {
                    for id in update["message_ids"].as_array().into_iter().flatten() {
                        remove_message(open, int(id));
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
            _ => changes.repaint = false,
        }
    }

    fn with_open_message(&mut self, update: &Value, change: impl FnOnce(&mut Message)) {
        let chat_id = int(&update["chat_id"]);
        let message_id = int(&update["message_id"]);
        if let Some(open) = self.open.as_mut().filter(|o| o.chat_id == chat_id) {
            if let Some(ix) = open.index_of(message_id) {
                change(&mut open.messages[ix]);
                // Height may have changed; have the list re-measure this row.
                open.list.splice(ix..ix + 1, 1);
            }
        }
        // Keep the sidebar preview in sync when the last message was edited.
        if self.chats.get(&chat_id).and_then(|c| c.last.as_ref()).is_some_and(|m| m.id == message_id) {
            if let Some(message) = self.find_message(message_id).cloned() {
                self.set_last_message(chat_id, Some(message));
            }
        }
    }

    fn clear_typing(&mut self, chat_id: i64, sender: Sender) {
        if let Some(entries) = self.typing.get_mut(&chat_id) {
            let now = Instant::now();
            entries.retain(|(s, _, at)| *s != sender && now.duration_since(*at) < TYPING_TTL);
        }
    }

    /// Queue a system notification for an incoming message, following
    /// Telegram's rules: unmuted chats always notify, muted chats only when
    /// the message mentions us. Whether the user is already looking at the
    /// chat is decided by the UI, which knows if the window is active.
    fn maybe_notify(&self, message: &Message, changes: &mut Changes) {
        if message.outgoing || message.is_service() || message.sending != Sending::Sent {
            return;
        }
        // While catching up after being offline, don't replay old messages.
        if self.connection != Connection::Ready || crate::util::now() - message.date > 120 {
            return;
        }
        let Some(chat) = self.chats.get(&message.chat_id) else { return };
        if chat.id == self.me || (self.is_muted(chat) && !message.mention) {
            return;
        }
        let mut body = preview_text(&message.content).to_string();
        if chat.is_group() {
            body = format!("{}: {body}", self.short_name(message.sender));
        }
        changes.notify.push((chat.id, chat.title.clone(), body.into()));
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
            is_deleted,
            premium: boolean(&v["is_premium"]),
            verified: boolean(&v["verification_status"]["is_verified"]),
        };
        self.users.insert(int(&v["id"]), user);
    }

    fn apply_new_chat(&mut self, v: &Value) {
        let id = int(&v["id"]);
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
            photo,
            accent: int(&v["accent_color_id"]) as i32,
            positions: Vec::new(),
            unread: int(&v["unread_count"]) as i32,
            mentions: int(&v["unread_mention_count"]) as i32,
            marked_unread: boolean(&v["is_marked_as_unread"]),
            mute_for: int(&settings["mute_for"]) as i32,
            use_default_mute: boolean(&settings["use_default_mute_for"]),
            last_read_inbox: int(&v["last_read_inbox_message_id"]),
            last_read_outbox: int(&v["last_read_outbox_message_id"]),
            last: None,
            preview: SharedString::default(),
            preview_sender: SharedString::default(),
            draft: parse_draft(&v["draft_message"]),
        };
        self.chats.insert(id, chat);
        if present(&v["last_message"]) {
            let last = self.parse_message(&v["last_message"]);
            self.set_last_message(id, Some(last));
        }
        self.set_positions(id, &v["positions"]);
    }

    fn set_last_message(&mut self, chat_id: i64, last: Option<Message>) {
        let (preview, sender) = match &last {
            Some(message) => {
                let chat = self.chats.get(&chat_id);
                let show_sender = !message.is_service()
                    && chat.is_some_and(|c| {
                        (c.is_group() || message.outgoing) && !c.is_channel() && c.id != self.me
                    });
                let sender = if show_sender { self.short_name(message.sender) } else { "".into() };
                (preview_text(&message.content), sender)
            }
            None => Default::default(),
        };
        if let Some(chat) = self.chats.get_mut(&chat_id) {
            chat.last = last;
            chat.preview = preview;
            chat.preview_sender = sender;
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
        if boolean(&local["is_downloading_completed"]) {
            let path = st(&local["path"]);
            if !path.is_empty() && !self.files.contains_key(&id) {
                self.files.insert(id, path.to_string().into());
                return true;
            }
        } else if self.files.remove(&id).is_some() {
            // The local copy is gone (cache cleared); ask again when it is next shown.
            self.requested_files.borrow_mut().remove(&id);
            return true;
        }
        false
    }

    fn file_id(&mut self, file: &Value) -> i32 {
        self.note_file(file);
        int(&file["id"]) as i32
    }

    fn small_photo(&mut self, photo: &Value) -> Option<i32> {
        present(photo).then(|| self.file_id(&photo["small"])).filter(|id| *id != 0)
    }

    // -- message parsing ---------------------------------------------------

    pub fn parse_message(&mut self, v: &Value) -> Message {
        let (views, reactions) = parse_interaction(&v["interaction_info"]);
        self.want_custom_emoji(&reactions);
        let reply = (st(&v["reply_to"]["@type"]) == "messageReplyToMessage").then(|| {
            let r = &v["reply_to"];
            Reply {
                message_id: int(&r["message_id"]),
                same_chat: int(&r["chat_id"]) == int(&v["chat_id"]),
                quote: if present(&r["quote"]) {
                    one_line(st(&r["quote"]["text"]["text"]))
                } else if present(&r["content"]) {
                    let content = self.parse_content(&r["content"]);
                    preview_text(&content)
                } else {
                    SharedString::default()
                },
                origin: self.origin_name(&r["origin"]),
            }
        });
        let forwarded_from = self.origin_name(&v["forward_info"]["origin"]);
        Message {
            id: int(&v["id"]),
            chat_id: int(&v["chat_id"]),
            sender: Sender::parse(&v["sender_id"]),
            outgoing: boolean(&v["is_outgoing"]),
            date: int(&v["date"]),
            edited: int(&v["edit_date"]) > 0,
            channel_post: boolean(&v["is_channel_post"]),
            content: self.parse_content(&v["content"]),
            reply,
            forwarded_from,
            reactions,
            views,
            sending: match st(&v["sending_state"]["@type"]) {
                "messageSendingStatePending" => Sending::Pending,
                "messageSendingStateFailed" => Sending::Failed,
                _ => Sending::Sent,
            },
            mention: boolean(&v["contains_unread_mention"]),
            signature: st(&v["author_signature"]).to_string().into(),
            album: int(&v["media_album_id"]),
        }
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
        Some(Picture { file, width: width as f32, height: height as f32, mini: parse_mini(mini) })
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
        self.picture(&best["photo"], int(&best["width"]), int(&best["height"]), &photo["minithumbnail"])
    }

    pub fn parse_content(&mut self, c: &Value) -> Content {
        let kind = st(&c["@type"]);
        let caption = RichText::parse(&c["caption"]);
        let user = |store: &Store, id: &Value| -> SharedString {
            let id = int(id);
            if id == store.me { "You".into() } else { store.sender_name(Sender::User(id)) }
        };
        match kind {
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
                }
            }
            "messageSticker" => {
                let sticker = &c["sticker"];
                let (w, h) = (int(&sticker["width"]), int(&sticker["height"]));
                let picture = if st(&sticker["format"]["@type"]) == "stickerFormatWebp" {
                    self.picture(&sticker["sticker"], w, h, &Value::Null)
                } else {
                    // Animated (TGS/WebM): fall back to the static thumbnail.
                    self.thumbnail(sticker)
                };
                Content::Sticker { picture, emoji: st(&sticker["emoji"]).to_string().into() }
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
                }
            }
            "messageLocation" | "messageVenue" => Content::Location,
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
                Content::Poll {
                    question: st(&poll["question"]["text"]).to_string().into(),
                    options: poll["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|o| PollOption {
                            text: st(&o["text"]["text"]).to_string().into(),
                            percent: int(&o["vote_percentage"]) as i32,
                            chosen: boolean(&o["is_chosen"]),
                        })
                        .collect(),
                    voters: int(&poll["total_voter_count"]) as i32,
                    closed: boolean(&poll["is_closed"]),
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
            "messageExpiredPhoto" => Content::Service("Photo expired".into()),
            "messageExpiredVideo" => Content::Service("Video expired".into()),
            "messageChatSetTheme" => Content::Service("Chat theme changed".into()),
            "messageChatSetBackground" => Content::Service("Chat wallpaper changed".into()),
            "messageChatBoost" => Content::Service("Boosted the group".into()),
            "messageUnsupported" => Content::Unsupported("Unsupported message".into()),
            other => {
                let label = humanize_type(other.trim_start_matches("message"));
                Content::Unsupported(label.into())
            }
        }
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

fn parse_draft(v: &Value) -> SharedString {
    if !present(v) {
        return SharedString::default();
    }
    // Field name differs across TDLib versions; accept both.
    let content = if present(&v["content"]) { &v["content"] } else { &v["input_message_text"] };
    st(&content["text"]["text"]).to_string().into()
}

fn parse_interaction(v: &Value) -> (i32, Vec<Reaction>) {
    let reactions = v["reactions"]["reactions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let (emoji, custom) = match st(&r["type"]["@type"]) {
                "reactionTypeEmoji" => (st(&r["type"]["emoji"]).to_string(), 0),
                "reactionTypePaid" => ("⭐".to_string(), 0),
                // Custom emoji: artwork is fetched separately; this is the stand-in.
                _ => ("✨".to_string(), int(&r["type"]["custom_emoji_id"])),
            };
            let count = int(&r["total_count"]) as i32;
            (count > 0).then(|| Reaction { custom, emoji: emoji.into(), count, chosen: boolean(&r["is_chosen"]) })
        })
        .collect();
    (int(&v["view_count"]) as i32, reactions)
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

/// One-line summary of a message for the chat list, replies and notifications.
pub fn preview_text(content: &Content) -> SharedString {
    fn with_caption(label: &str, caption: &RichText) -> SharedString {
        if caption.is_empty() {
            label.to_string().into()
        } else {
            one_line(&format!("{label}, {}", caption.text))
        }
    }
    match content {
        Content::Text(text) => one_line(&text.text),
        Content::Photo { caption, .. } => with_caption("Photo", caption),
        Content::Video { gif: true, caption, .. } => with_caption("GIF", caption),
        Content::Video { caption, .. } => with_caption("Video", caption),
        Content::VideoNote { .. } => "Video message".into(),
        Content::Sticker { emoji, .. } => format!("{emoji} Sticker").trim().to_string().into(),
        Content::Document { name, caption, .. } => with_caption(name, caption),
        Content::Audio { title, caption, .. } => with_caption(title, caption),
        Content::Voice { caption, .. } => with_caption("Voice message", caption),
        Content::Location => "Location".into(),
        Content::Contact { name, .. } => format!("Contact: {name}").into(),
        Content::Poll { question, .. } => format!("Poll: {question}").into(),
        Content::Call { video: true, .. } => "Video call".into(),
        Content::Call { .. } => "Call".into(),
        Content::Service(text) | Content::Unsupported(text) => text.clone(),
    }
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
    fn utf16_offsets_become_utf8_ranges() {
        // "😀" is 2 UTF-16 units and 4 UTF-8 bytes.
        let text = rich("😀 bold", json!([entity(3, 4, "textEntityTypeBold")]));
        assert_eq!(text.entities.len(), 1);
        assert_eq!(&text.text[text.entities[0].0.clone()], "bold");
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
        assert_eq!(text.to_markdown(), "a **bold** and `code` x");

        let link = rich("see docs", json!([{"offset": 4, "length": 4, "type": {"@type": "textEntityTypeTextUrl", "url": "https://example.com"}}]));
        assert_eq!(link.to_markdown(), "see [docs](https://example.com)");

        let bare = rich("go to example.com", json!([entity(6, 11, "textEntityTypeUrl")]));
        assert_eq!(bare.to_markdown(), "go to example.com");

        let nested = rich("bi", json!([entity(0, 2, "textEntityTypeBold"), entity(0, 2, "textEntityTypeItalic")]));
        assert_eq!(nested.to_markdown(), "**__bi__**");
    }

    #[test]
    fn preview_is_single_line() {
        let content = Content::Text(RichText::plain("one\ntwo"));
        assert_eq!(preview_text(&content).as_ref(), "one two");
    }
}
