//! Pure logic for group and channel management: what a member may change,
//! request building, and parsing of what Telegram answers.

use serde_json::{Value, json};

use crate::{
    store::ChatKind,
    td::{self, TdError},
};

pub fn friendly_error(error: &TdError) -> String {
    match error.message.as_str() {
        "USERNAME_OCCUPIED" => "That link is already taken.".into(),
        "USERNAME_INVALID" => "That link isn't valid. Use 5 to 32 letters, digits or underscores, starting with a letter.".into(),
        "USERNAME_NOT_MODIFIED" => "That is already the link.".into(),
        "USERNAME_PURCHASE_AVAILABLE" => "That name is reserved and can only be bought on Fragment.".into(),
        "CHANNELS_ADMIN_PUBLIC_TOO_MUCH" => {
            "You already own the maximum number of public groups and channels. Make one of them private first.".into()
        }
        "CHANNEL_PUBLIC_GROUP_NA" => "Public groups aren't available to you.".into(),
        "CHAT_ADMIN_REQUIRED" | "RIGHT_FORBIDDEN" | "CHAT_WRITE_FORBIDDEN" => {
            "You don't have the admin rights needed for that.".into()
        }
        "CHAT_NOT_MODIFIED" => "Nothing changed.".into(),
        "CHAT_TITLE_EMPTY" => "The name can't be empty.".into(),
        "CHAT_ABOUT_TOO_LONG" => "The description is too long.".into(),
        "CHAT_ABOUT_NOT_MODIFIED" => "The description didn't change.".into(),
        "PHOTO_CROP_SIZE_SMALL" | "PHOTO_EXT_INVALID" | "PHOTO_INVALID" | "IMAGE_PROCESS_FAILED" => {
            "That image can't be used as a photo.".into()
        }
        "INVITE_HASH_EXPIRED" => "That invite link no longer exists.".into(),
        "USAGE_LIMIT_INVALID" => "That member limit isn't valid.".into(),
        "EXPIRE_DATE_INVALID" => "That expiry date isn't valid.".into(),
        "HIDE_REQUESTER_MISSING" | "USER_ALREADY_PARTICIPANT" => "That request was already handled.".into(),
        "USER_CHANNELS_TOO_MUCH" => "That person is already in too many groups and channels.".into(),
        "MEGAGROUP_PREHISTORY_HIDDEN" => "That group hides its history from new members; make it visible first.".into(),
        "LINK_NOT_MODIFIED" => "That group is already linked.".into(),
        "CHANNEL_PRIVATE" => "You no longer have access to this chat.".into(),
        "CHANNEL_TOO_BIG" | "CHANNEL_TOO_LARGE" => "This chat has too many members to delete from here.".into(),
        "SECONDS_INVALID" => "Telegram doesn't allow that slow mode delay.".into(),
        "TTL_PERIOD_INVALID" => "Telegram doesn't allow that auto-delete time.".into(),
        "REACTION_INVALID" => "Telegram doesn't allow that reaction setting here.".into(),
        other => td::humanize_error(other),
    }
}

/// TDLib encodes int64 as strings and int53 as numbers; accept both.
pub fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

// ---------------------------------------------------------------------------
// What is being managed
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A small "basic" group; several features need it upgraded first.
    Basic,
    Supergroup,
    Channel,
}

/// The managed chat and the id of its group in that group's own id space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target {
    pub chat_id: i64,
    pub kind: Kind,
    /// Basic group id or supergroup id, depending on `kind`.
    pub group_id: i64,
}

impl Target {
    pub fn new(chat_id: i64, kind: ChatKind) -> Option<Target> {
        let (kind, group_id) = match kind {
            ChatKind::BasicGroup { id } => (Kind::Basic, id),
            ChatKind::Supergroup { id } => (Kind::Supergroup, id),
            ChatKind::Channel { id } => (Kind::Channel, id),
            ChatKind::Private { .. } | ChatKind::Secret { .. } => return None,
        };
        Some(Target { chat_id, kind, group_id })
    }

    /// The chat a basic group became, read from the answer to the upgrade.
    pub fn upgraded(chat: &Value) -> Option<Target> {
        let chat_id = int(&chat["id"]);
        let group_id = int(&chat["type"]["supergroup_id"]);
        (chat_id != 0 && group_id != 0).then_some(Target { chat_id, kind: Kind::Supergroup, group_id })
    }

    pub fn is_channel(self) -> bool {
        self.kind == Kind::Channel
    }

    pub fn noun(self) -> &'static str {
        if self.is_channel() { "channel" } else { "group" }
    }

    pub fn noun_title(self) -> &'static str {
        if self.is_channel() { "Channel" } else { "Group" }
    }
}

// ---------------------------------------------------------------------------
// Status and rights
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AdminRights {
    pub change_info: bool,
    pub invite_users: bool,
    pub restrict_members: bool,
    pub delete_messages: bool,
    pub pin_messages: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Owner,
    Admin(AdminRights),
    Member,
    /// Still in the chat, with personal limits instead of the defaults.
    Restricted { change_info: bool },
    /// Left, banned, or never joined.
    Outside,
}

pub fn parse_role(status: &Value) -> Role {
    match status["@type"].as_str().unwrap_or("") {
        "chatMemberStatusCreator" => Role::Owner,
        "chatMemberStatusAdministrator" => {
            let rights = &status["rights"];
            Role::Admin(AdminRights {
                change_info: flag(&rights["can_change_info"]),
                invite_users: flag(&rights["can_invite_users"]),
                restrict_members: flag(&rights["can_restrict_members"]),
                delete_messages: flag(&rights["can_delete_messages"]),
                pin_messages: flag(&rights["can_pin_messages"]),
            })
        }
        "chatMemberStatusMember" => Role::Member,
        "chatMemberStatusRestricted" if flag(&status["is_member"]) => {
            Role::Restricted { change_info: flag(&status["permissions"]["can_change_info"]) }
        }
        _ => Role::Outside,
    }
}

/// What the current user may change. Anything false is hidden or disabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Abilities {
    /// Name, photo, description.
    pub info: bool,
    /// Public link, restricting saving: owner only.
    pub owner: bool,
    /// May upgrade a basic group (owner only); always true for supergroups.
    pub upgrade: bool,
    pub links: bool,
    /// Default permissions, slow mode, anti-spam, hiding members.
    pub restrict: bool,
    pub history: bool,
    pub auto_delete: bool,
    pub sign: bool,
    pub discussion: bool,
    pub reactions: bool,
    pub leave: bool,
}

impl Abilities {
    /// Whether there is anything at all to manage besides leaving.
    pub fn any(&self) -> bool {
        self.info || self.owner || self.links || self.restrict || self.auto_delete
    }
}

/// `defaults` is the chat's default `chatPermissions`, which decide what a
/// plain member of a group may do.
pub fn abilities(kind: Kind, role: Role, defaults: &Value) -> Abilities {
    let group = kind != Kind::Channel;
    let owner = role == Role::Owner;
    let admin = match role {
        Role::Admin(rights) => rights,
        _ => AdminRights::default(),
    };
    let info = owner
        || admin.change_info
        || (group
            && match role {
                Role::Member => flag(&defaults["can_change_info"]),
                Role::Restricted { change_info } => change_info && flag(&defaults["can_change_info"]),
                _ => false,
            });
    let restrict = group && (owner || admin.restrict_members);
    Abilities {
        info,
        owner,
        upgrade: owner || kind != Kind::Basic,
        links: owner || admin.invite_users,
        restrict,
        history: group && info,
        auto_delete: owner || admin.change_info,
        sign: !group && (owner || admin.change_info),
        discussion: !group && (owner || admin.change_info),
        reactions: info,
        leave: role != Role::Outside,
    }
}

/// What to do with a click on something only supergroups have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    Go,
    /// A basic group would be upgraded, which can't be undone: ask first.
    Ask,
    /// An upgrade is already underway.
    Ignore,
}

/// `basic`: the chat is still a basic group. `armed`: this very change was
/// clicked a moment ago and is waiting for its confirming click.
pub fn upgrade_gate(basic: bool, upgrading: bool, armed: bool) -> Gate {
    match (basic, upgrading, armed) {
        (false, ..) => Gate::Go,
        (true, true, _) => Gate::Ignore,
        (true, false, true) => Gate::Go,
        (true, false, false) => Gate::Ask,
    }
}

// ---------------------------------------------------------------------------
// Parsed answers
// ---------------------------------------------------------------------------

/// From `chat`.
#[derive(Clone, Debug, PartialEq)]
pub struct ChatInfo {
    /// The whole `chatPermissions` object, kept as sent so unknown fields survive.
    pub permissions: Value,
    pub protected: bool,
    pub reactions: Value,
    pub auto_delete: i32,
    pub can_delete_for_all: bool,
    pub pending_requests: i32,
}

pub fn parse_chat(chat: &Value) -> ChatInfo {
    ChatInfo {
        permissions: chat["permissions"].clone(),
        protected: flag(&chat["has_protected_content"]),
        reactions: chat["available_reactions"].clone(),
        auto_delete: int(&chat["message_auto_delete_time"]) as i32,
        can_delete_for_all: flag(&chat["can_be_deleted_for_all_users"]),
        pending_requests: int(&chat["pending_join_requests"]["total_count"]) as i32,
    }
}

/// From `supergroup` or `basicGroup`.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupInfo {
    pub role: Role,
    pub username: String,
    pub sign_messages: bool,
    pub show_sender: bool,
    pub has_linked_chat: bool,
    pub is_forum: bool,
    /// False for a basic group that was upgraded or deactivated.
    pub active: bool,
    pub upgraded_to: i64,
}

pub fn parse_supergroup(group: &Value) -> GroupInfo {
    let names = &group["usernames"];
    let username = match names["editable_username"].as_str() {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => text(&names["active_usernames"][0]),
    };
    GroupInfo {
        role: parse_role(&group["status"]),
        username,
        sign_messages: flag(&group["sign_messages"]),
        show_sender: flag(&group["show_message_sender"]),
        has_linked_chat: flag(&group["has_linked_chat"]),
        is_forum: flag(&group["is_forum"]),
        active: true,
        upgraded_to: 0,
    }
}

pub fn parse_basic_group(group: &Value) -> GroupInfo {
    GroupInfo {
        role: parse_role(&group["status"]),
        username: String::new(),
        sign_messages: false,
        show_sender: false,
        has_linked_chat: false,
        is_forum: false,
        active: group["is_active"].as_bool().unwrap_or(true),
        upgraded_to: int(&group["upgraded_to_supergroup_id"]),
    }
}

/// From `supergroupFullInfo` or `basicGroupFullInfo`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FullInfo {
    pub description: String,
    pub linked_chat_id: i64,
    pub slow_mode: i32,
    pub hidden_members: bool,
    pub can_hide_members: bool,
    pub anti_spam: bool,
    pub can_toggle_anti_spam: bool,
    pub all_history: bool,
    pub primary_link: Option<InviteLink>,
}

pub fn parse_full(info: &Value) -> FullInfo {
    FullInfo {
        description: text(&info["description"]),
        linked_chat_id: int(&info["linked_chat_id"]),
        slow_mode: int(&info["slow_mode_delay"]) as i32,
        hidden_members: flag(&info["has_hidden_members"]),
        can_hide_members: flag(&info["can_hide_members"]),
        anti_spam: flag(&info["has_aggressive_anti_spam_enabled"]),
        can_toggle_anti_spam: flag(&info["can_toggle_aggressive_anti_spam"]),
        all_history: flag(&info["is_all_history_available"]),
        primary_link: info["invite_link"].is_object().then(|| parse_link(&info["invite_link"])),
    }
}

// ---------------------------------------------------------------------------
// Basics
// ---------------------------------------------------------------------------

pub const TITLE_LIMIT: usize = 128;
pub const DESCRIPTION_LIMIT: usize = 255;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BasicsPart {
    Title,
    Description,
}

pub fn validate_basics(title: &str, description: &str) -> Option<&'static str> {
    if title.trim().is_empty() {
        Some("The name can't be empty.")
    } else if title.trim().chars().count() > TITLE_LIMIT {
        Some("The name is too long.")
    } else if description.trim().chars().count() > DESCRIPTION_LIMIT {
        Some("The description is too long.")
    } else {
        None
    }
}

/// Requests for the parts that differ from what Telegram has.
pub fn basics_requests(
    chat_id: i64,
    base: (&str, &str),
    typed: (&str, &str),
) -> Vec<(BasicsPart, Value)> {
    let mut out = Vec::new();
    if typed.0.trim() != base.0 {
        out.push((BasicsPart::Title, json!({"@type": "setChatTitle", "chat_id": chat_id, "title": typed.0.trim()})));
    }
    if typed.1.trim() != base.1 {
        out.push((
            BasicsPart::Description,
            json!({"@type": "setChatDescription", "chat_id": chat_id, "description": typed.1.trim()}),
        ));
    }
    out
}

pub fn photo_request(chat_id: i64, path: Option<&str>) -> Value {
    let photo = match path {
        Some(path) => json!({
            "@type": "inputChatPhotoStatic",
            "photo": {"@type": "inputFileLocal", "path": path},
        }),
        None => Value::Null,
    };
    json!({"@type": "setChatPhoto", "chat_id": chat_id, "photo": photo})
}

// ---------------------------------------------------------------------------
// Public link
// ---------------------------------------------------------------------------

/// Accepts "@name", "t.me/name" and full links; returns the bare name.
pub fn normalize_username(typed: &str) -> String {
    let typed = typed.trim();
    let typed = typed.strip_prefix("https://").or_else(|| typed.strip_prefix("http://")).unwrap_or(typed);
    let typed = typed.strip_prefix("t.me/").or_else(|| typed.strip_prefix("telegram.me/")).unwrap_or(typed);
    typed.trim_start_matches('@').trim_end_matches('/').to_string()
}

/// A problem that can be seen without asking Telegram.
pub fn username_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("Enter a link for the public address.")
    } else if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        Some("Only letters, digits and underscores are allowed.")
    } else if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        Some("The link must start with a letter.")
    } else if name.len() < 5 {
        Some("The link needs at least 5 characters.")
    } else if name.len() > 32 {
        Some("The link can have at most 32 characters.")
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UsernameCheck {
    Available,
    Invalid,
    Occupied,
    Purchasable,
    TooManyPublicChats,
    PublicGroupsUnavailable,
    Unknown,
}

impl UsernameCheck {
    pub fn parse(result: &Value) -> UsernameCheck {
        match result["@type"].as_str().unwrap_or("") {
            "checkChatUsernameResultOk" => UsernameCheck::Available,
            "checkChatUsernameResultUsernameInvalid" => UsernameCheck::Invalid,
            "checkChatUsernameResultUsernameOccupied" => UsernameCheck::Occupied,
            "checkChatUsernameResultUsernamePurchasable" => UsernameCheck::Purchasable,
            "checkChatUsernameResultPublicChatsTooMany" => UsernameCheck::TooManyPublicChats,
            "checkChatUsernameResultPublicGroupsUnavailable" => UsernameCheck::PublicGroupsUnavailable,
            _ => UsernameCheck::Unknown,
        }
    }

    pub fn is_available(self) -> bool {
        self == UsernameCheck::Available
    }

    pub fn message(self) -> &'static str {
        match self {
            UsernameCheck::Available => "This link is available.",
            UsernameCheck::Invalid => "Telegram doesn't accept this link. Use 5 to 32 letters, digits or underscores.",
            UsernameCheck::Occupied => "This link is already taken.",
            UsernameCheck::Purchasable => "This name is reserved and can only be bought on Fragment.",
            UsernameCheck::TooManyPublicChats => {
                "You already own the maximum number of public groups and channels. Make one of them private first."
            }
            UsernameCheck::PublicGroupsUnavailable => "Public groups aren't available to you.",
            UsernameCheck::Unknown => "Couldn't check this link.",
        }
    }
}

pub fn check_username_request(chat_id: i64, name: &str) -> Value {
    json!({"@type": "checkChatUsername", "chat_id": chat_id, "username": name})
}

pub fn username_request(supergroup_id: i64, name: &str) -> Value {
    json!({"@type": "setSupergroupUsername", "supergroup_id": supergroup_id, "username": name})
}

// ---------------------------------------------------------------------------
// Default permissions
// ---------------------------------------------------------------------------

/// Field of `chatPermissions` and how it reads in the list.
pub const PERMISSIONS: [(&str, &str); 16] = [
    ("can_send_basic_messages", "Send messages"),
    ("can_send_photos", "Send photos"),
    ("can_send_videos", "Send videos"),
    ("can_send_documents", "Send files"),
    ("can_send_audios", "Send music"),
    ("can_send_voice_notes", "Send voice messages"),
    ("can_send_video_notes", "Send video messages"),
    ("can_send_other_messages", "Send stickers and GIFs"),
    ("can_send_polls", "Send polls"),
    ("can_add_link_previews", "Embed links"),
    ("can_react_to_messages", "React to messages"),
    ("can_edit_tag", "Change their own tag"),
    ("can_invite_users", "Add members"),
    ("can_pin_messages", "Pin messages"),
    ("can_change_info", "Change group info"),
    ("can_create_topics", "Create topics"),
];

pub fn permission(permissions: &Value, key: &str) -> bool {
    flag(&permissions[key])
}

/// The same object with one field changed; everything else is passed back
/// untouched, including fields this app doesn't know.
pub fn with_permission(permissions: &Value, key: &str, allowed: bool) -> Value {
    let mut out = if permissions.is_object() { permissions.clone() } else { json!({}) };
    out["@type"] = json!("chatPermissions");
    out[key] = json!(allowed);
    out
}

pub fn permissions_request(chat_id: i64, permissions: &Value) -> Value {
    json!({"@type": "setChatPermissions", "chat_id": chat_id, "permissions": permissions})
}

// ---------------------------------------------------------------------------
// Slow mode and auto-delete
// ---------------------------------------------------------------------------

/// The only delays Telegram accepts, in seconds.
pub const SLOW_MODE: [i32; 8] = [0, 5, 10, 30, 60, 300, 900, 3600];

/// Auto-delete times offered, in seconds.
pub const AUTO_DELETE: [i32; 4] = [0, 86_400, 7 * 86_400, 31 * 86_400];

/// Short label for a span of seconds: "Off", "30s", "5m", "1h", "1 day".
pub fn span_label(seconds: i32) -> String {
    let plural = |n: i32, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match seconds {
        s if s <= 0 => "Off".into(),
        s if s < 60 => format!("{s}s"),
        s if s < 3600 => format!("{}m", s / 60),
        s if s < 86_400 => format!("{}h", s / 3600),
        s if s == 31 * 86_400 || s == 30 * 86_400 => "1 month".into(),
        s if s % (7 * 86_400) == 0 && s < 30 * 86_400 => plural(s / (7 * 86_400), "week"),
        s if s == 365 * 86_400 || s == 366 * 86_400 => "1 year".into(),
        s => plural(s / 86_400, "day"),
    }
}

/// The allowed delay closest to `seconds`, for values set by other apps.
pub fn nearest_slow_mode(seconds: i32) -> i32 {
    SLOW_MODE.iter().copied().min_by_key(|allowed| (allowed - seconds).abs()).unwrap_or(0)
}

pub fn slow_mode_request(chat_id: i64, seconds: i32) -> Value {
    json!({"@type": "setChatSlowModeDelay", "chat_id": chat_id, "slow_mode_delay": seconds})
}

pub fn auto_delete_request(chat_id: i64, seconds: i32) -> Value {
    json!({"@type": "setChatMessageAutoDeleteTime", "chat_id": chat_id, "message_auto_delete_time": seconds})
}

// ---------------------------------------------------------------------------
// Reactions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reactions {
    All,
    None,
    /// A chosen set of this many reactions.
    Some(usize),
}

pub fn parse_reactions(available: &Value) -> Reactions {
    match available["@type"].as_str().unwrap_or("") {
        "chatAvailableReactionsAll" => Reactions::All,
        _ => match available["reactions"].as_array().map(Vec::len).unwrap_or(0) {
            0 => Reactions::None,
            count => Reactions::Some(count),
        },
    }
}

/// Channels can't allow "all" reactions; turning them on picks this set.
const STANDARD_REACTIONS: [&str; 12] = ["👍", "❤", "🔥", "🎉", "👏", "😁", "🤔", "😢", "🤯", "🙏", "👎", "🤩"];

/// `enabled` turns reactions on (all of them in a group, the standard set in
/// a channel) or off. The reaction count limit already set is kept.
pub fn reactions_request(chat_id: i64, channel: bool, enabled: bool, current: &Value) -> Value {
    let max = match int(&current["max_reaction_count"]) {
        0 => 11,
        count => count,
    };
    let available = if enabled && !channel {
        json!({"@type": "chatAvailableReactionsAll", "max_reaction_count": max})
    } else {
        let set: Vec<Value> = if enabled {
            STANDARD_REACTIONS.iter().map(|emoji| json!({"@type": "reactionTypeEmoji", "emoji": emoji})).collect()
        } else {
            Vec::new()
        };
        json!({"@type": "chatAvailableReactionsSome", "reactions": set, "max_reaction_count": max})
    };
    json!({"@type": "setChatAvailableReactions", "chat_id": chat_id, "available_reactions": available})
}

// ---------------------------------------------------------------------------
// Invite links
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InviteLink {
    pub link: String,
    pub name: String,
    pub creator: i64,
    pub date: i64,
    /// Unix time, 0 for never.
    pub expires: i64,
    /// 0 for unlimited.
    pub limit: i32,
    pub joined: i32,
    pub pending: i32,
    pub approval: bool,
    pub primary: bool,
    pub revoked: bool,
}

pub fn parse_link(link: &Value) -> InviteLink {
    InviteLink {
        link: text(&link["invite_link"]),
        name: text(&link["name"]),
        creator: int(&link["creator_user_id"]),
        date: int(&link["date"]),
        expires: int(&link["expiration_date"]),
        limit: int(&link["member_limit"]) as i32,
        joined: int(&link["member_count"]) as i32,
        pending: int(&link["pending_join_request_count"]) as i32,
        approval: flag(&link["creates_join_request"]),
        primary: flag(&link["is_primary"]),
        revoked: flag(&link["is_revoked"]),
    }
}

pub fn parse_links(answer: &Value) -> Vec<InviteLink> {
    answer["invite_links"].as_array().map(|links| links.iter().map(parse_link).collect()).unwrap_or_default()
}

impl InviteLink {
    /// The link without its scheme, as people usually read it.
    pub fn short(&self) -> &str {
        self.link.strip_prefix("https://").or_else(|| self.link.strip_prefix("http://")).unwrap_or(&self.link)
    }

    pub fn expired(&self, now: i64) -> bool {
        self.expires != 0 && self.expires <= now
    }

    pub fn full(&self) -> bool {
        self.limit > 0 && self.joined >= self.limit
    }

    /// Whether the link still lets people in.
    pub fn usable(&self, now: i64) -> bool {
        !self.revoked && !self.expired(now) && !self.full()
    }

    /// One line of state: who joined, what limits it, when it ends.
    pub fn summary(&self, now: i64) -> String {
        let mut parts = Vec::new();
        parts.push(match (self.joined, self.limit) {
            (0, 0) => "No one joined yet".to_string(),
            (joined, 0) => format!("{joined} joined"),
            (joined, limit) => format!("{joined} of {limit} joined"),
        });
        if self.pending > 0 {
            parts.push(format!("{} waiting", self.pending));
        } else if self.approval {
            parts.push("needs approval".into());
        }
        if self.revoked {
            parts.push("revoked".into());
        } else if self.expired(now) {
            parts.push("expired".into());
        } else if self.full() {
            parts.push("limit reached".into());
        } else if self.expires != 0 {
            parts.push(format!("expires in {}", remaining_label(self.expires - now)));
        }
        parts.join(" · ")
    }
}

/// "5 minutes", "3 hours", "12 days": rounded down, never zero.
pub fn remaining_label(seconds: i64) -> String {
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    match seconds {
        s if s < 3600 => plural((s / 60).max(1), "minute"),
        s if s < 86_400 => plural(s / 3600, "hour"),
        s => plural(s / 86_400, "day"),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Expiry {
    Never,
    Hour,
    Day,
    Week,
    Month,
    /// Leave an existing link's expiry date as it is.
    Keep(i64),
}

impl Expiry {
    pub const PRESETS: [Expiry; 5] = [Expiry::Never, Expiry::Hour, Expiry::Day, Expiry::Week, Expiry::Month];

    pub fn label(self) -> &'static str {
        match self {
            Expiry::Never => "Never",
            Expiry::Hour => "1 hour",
            Expiry::Day => "1 day",
            Expiry::Week => "1 week",
            Expiry::Month => "1 month",
            Expiry::Keep(_) => "Keep",
        }
    }

    /// The `expiration_date` to send: a point in time, or 0 for never.
    pub fn date(self, now: i64) -> i64 {
        match self {
            Expiry::Never => 0,
            Expiry::Hour => now + 3600,
            Expiry::Day => now + 86_400,
            Expiry::Week => now + 7 * 86_400,
            Expiry::Month => now + 30 * 86_400,
            Expiry::Keep(date) => date,
        }
    }

    /// The choice that leaves `link` unchanged.
    pub fn of(link: &InviteLink) -> Expiry {
        if link.expires == 0 { Expiry::Never } else { Expiry::Keep(link.expires) }
    }
}

pub const LINK_NAME_LIMIT: usize = 32;
pub const MEMBER_LIMIT_MAX: i32 = 99_999;

/// What was typed as a member limit: empty means unlimited.
pub fn parse_member_limit(typed: &str) -> Result<i32, &'static str> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Ok(0);
    }
    match typed.parse::<i32>() {
        Ok(limit) if (0..=MEMBER_LIMIT_MAX).contains(&limit) => Ok(limit),
        _ => Err("The member limit must be a number from 1 to 99,999, or empty for no limit."),
    }
}

/// Create a link, or edit `existing`. A link that asks for approval can't
/// also have a member limit, so the limit is dropped for those.
pub fn link_request(
    chat_id: i64,
    existing: Option<&str>,
    name: &str,
    expiration_date: i64,
    member_limit: i32,
    approval: bool,
) -> Value {
    let name: String = name.trim().chars().take(LINK_NAME_LIMIT).collect();
    let mut request = json!({
        "@type": if existing.is_some() { "editChatInviteLink" } else { "createChatInviteLink" },
        "chat_id": chat_id,
        "name": name,
        "expiration_date": expiration_date,
        "member_limit": if approval { 0 } else { member_limit },
        "creates_join_request": approval,
    });
    if let Some(link) = existing {
        request["invite_link"] = json!(link);
    }
    request
}

pub fn links_request(chat_id: i64, creator: i64, revoked: bool) -> Value {
    json!({
        "@type": "getChatInviteLinks", "chat_id": chat_id, "creator_user_id": creator,
        "is_revoked": revoked, "offset_date": 0, "offset_invite_link": "", "limit": 100,
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct JoinRequest {
    pub user_id: i64,
    pub date: i64,
    pub bio: String,
}

pub fn parse_join_requests(answer: &Value) -> Vec<JoinRequest> {
    answer["requests"]
        .as_array()
        .map(|requests| {
            requests
                .iter()
                .map(|r| JoinRequest { user_id: int(&r["user_id"]), date: int(&r["date"]), bio: text(&r["bio"]) })
                .collect()
        })
        .unwrap_or_default()
}

pub fn join_requests_request(chat_id: i64) -> Value {
    json!({"@type": "getChatJoinRequests", "chat_id": chat_id, "invite_link": "", "query": "", "limit": 100})
}

/// Text put on the clipboard by "Share".
pub fn invitation_text(title: &str, link: &str) -> String {
    format!("Join {title} on Telegram: {link}")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn admin(rights: Value) -> Value {
        json!({"@type": "chatMemberStatusAdministrator", "can_be_edited": false, "rights": rights})
    }

    #[test]
    fn owner_can_do_everything_that_applies() {
        let owner = parse_role(&json!({"@type": "chatMemberStatusCreator", "is_member": true}));
        let group = abilities(Kind::Supergroup, owner, &json!({}));
        assert!(group.info && group.owner && group.links && group.restrict && group.history && group.auto_delete);
        assert!(group.reactions && group.leave && group.upgrade);
        assert!(!group.sign && !group.discussion, "signing and discussion are for channels");

        let channel = abilities(Kind::Channel, owner, &json!({}));
        assert!(channel.sign && channel.discussion && channel.links && channel.owner);
        assert!(!channel.restrict && !channel.history, "channels have no member permissions");
    }

    #[test]
    fn upgrading_a_basic_group_takes_a_confirming_click() {
        assert_eq!(upgrade_gate(false, false, false), Gate::Go);
        assert_eq!(upgrade_gate(true, false, false), Gate::Ask);
        assert_eq!(upgrade_gate(true, false, true), Gate::Go);
        // Nothing else starts while an upgrade is underway, armed or not.
        assert_eq!(upgrade_gate(true, true, false), Gate::Ignore);
        assert_eq!(upgrade_gate(true, true, true), Gate::Ignore);
    }

    #[test]
    fn admin_rights_decide_what_is_editable() {
        let role = parse_role(&admin(json!({"can_change_info": true, "can_invite_users": false})));
        let got = abilities(Kind::Supergroup, role, &json!({}));
        assert!(got.info && got.history && got.reactions);
        assert!(!got.owner && !got.links && !got.restrict);
        assert!(got.auto_delete, "the auto-delete timer goes with the right to change info");
        assert!(abilities(Kind::Channel, role, &json!({})).auto_delete);

        let role = parse_role(&admin(json!({"can_invite_users": true, "can_restrict_members": true, "can_delete_messages": true})));
        let got = abilities(Kind::Supergroup, role, &json!({"can_change_info": true}));
        assert!(got.links && got.restrict);
        assert!(!got.auto_delete, "deleting messages doesn't allow changing the timer");
        assert!(!got.info, "an admin without the right doesn't fall back to member defaults");

        let channel = abilities(Kind::Channel, role, &json!({}));
        assert!(channel.links && !channel.restrict && !channel.sign);
    }

    #[test]
    fn members_follow_the_default_permissions() {
        let member = parse_role(&json!({"@type": "chatMemberStatusMember"}));
        let open = abilities(Kind::Supergroup, member, &json!({"can_change_info": true}));
        assert!(open.info && open.reactions && open.leave);
        assert!(!open.owner && !open.links && !open.restrict);
        assert!(open.any());

        let closed = abilities(Kind::Supergroup, member, &json!({"can_change_info": false}));
        assert!(!closed.any() && closed.leave);

        // Channel members can never edit, whatever the permissions object says.
        assert!(!abilities(Kind::Channel, member, &json!({"can_change_info": true})).any());
    }

    #[test]
    fn restricted_and_outside_roles() {
        let restricted = parse_role(&json!({
            "@type": "chatMemberStatusRestricted", "is_member": true,
            "permissions": {"can_change_info": false},
        }));
        assert_eq!(restricted, Role::Restricted { change_info: false });
        assert!(!abilities(Kind::Supergroup, restricted, &json!({"can_change_info": true})).info);

        for status in ["chatMemberStatusLeft", "chatMemberStatusBanned", ""] {
            let role = parse_role(&json!({"@type": status}));
            assert_eq!(role, Role::Outside);
            let got = abilities(Kind::Supergroup, role, &json!({"can_change_info": true}));
            assert!(!got.any() && !got.leave);
        }
        // Restricted but no longer in the chat counts as outside.
        let gone = parse_role(&json!({"@type": "chatMemberStatusRestricted", "is_member": false}));
        assert_eq!(gone, Role::Outside);
    }

    #[test]
    fn only_the_owner_can_upgrade_a_basic_group() {
        let owner = abilities(Kind::Basic, Role::Owner, &json!({}));
        assert!(owner.upgrade && owner.restrict);
        let role = parse_role(&admin(json!({"can_restrict_members": true})));
        let got = abilities(Kind::Basic, role, &json!({}));
        assert!(got.restrict && !got.upgrade);
    }

    #[test]
    fn permissions_round_trip_keeps_unknown_fields() {
        let original = json!({
            "@type": "chatPermissions",
            "can_send_basic_messages": true, "can_send_photos": true, "can_send_polls": false,
            "can_pin_messages": false, "can_do_something_new": true, "future_count": 3,
        });
        let changed = with_permission(&original, "can_send_polls", true);
        assert!(permission(&changed, "can_send_polls"));
        // Every other field, known or not, is exactly as it was.
        for (key, value) in original.as_object().unwrap() {
            if key != "can_send_polls" {
                assert_eq!(&changed[key], value, "{key}");
            }
        }
        assert_eq!(changed.as_object().unwrap().len(), original.as_object().unwrap().len());
        assert_eq!(with_permission(&changed, "can_send_polls", false), original);

        let request = permissions_request(20, &changed);
        assert_eq!(request["@type"], "setChatPermissions");
        assert_eq!(request["permissions"], changed);
    }

    #[test]
    fn permissions_from_nothing_still_form_an_object() {
        let made = with_permission(&Value::Null, "can_send_photos", true);
        assert_eq!(made, json!({"@type": "chatPermissions", "can_send_photos": true}));
        assert!(!permission(&made, "can_send_videos"));
    }

    #[test]
    fn every_listed_permission_is_distinct() {
        let mut keys: Vec<&str> = PERMISSIONS.iter().map(|(key, _)| *key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), PERMISSIONS.len());
    }

    #[test]
    fn slow_mode_values() {
        assert_eq!(SLOW_MODE, [0, 5, 10, 30, 60, 300, 900, 3600]);
        let labels: Vec<String> = SLOW_MODE.iter().map(|s| span_label(*s)).collect();
        assert_eq!(labels, ["Off", "5s", "10s", "30s", "1m", "5m", "15m", "1h"]);
        assert_eq!(nearest_slow_mode(0), 0);
        assert_eq!(nearest_slow_mode(45), 30);
        assert_eq!(nearest_slow_mode(50), 60);
        assert_eq!(nearest_slow_mode(100_000), 3600);
        assert_eq!(slow_mode_request(7, 30)["slow_mode_delay"], 30);
    }

    #[test]
    fn auto_delete_labels() {
        let labels: Vec<String> = AUTO_DELETE.iter().map(|s| span_label(*s)).collect();
        assert_eq!(labels, ["Off", "1 day", "1 week", "1 month"]);
        assert_eq!(span_label(2 * 86_400), "2 days");
        assert_eq!(span_label(14 * 86_400), "2 weeks");
        assert_eq!(span_label(366 * 86_400), "1 year");
    }

    #[test]
    fn username_check_results() {
        let check = |kind: &str| UsernameCheck::parse(&json!({"@type": kind}));
        assert_eq!(check("checkChatUsernameResultOk"), UsernameCheck::Available);
        assert_eq!(check("checkChatUsernameResultUsernameInvalid"), UsernameCheck::Invalid);
        assert_eq!(check("checkChatUsernameResultUsernameOccupied"), UsernameCheck::Occupied);
        assert_eq!(check("checkChatUsernameResultUsernamePurchasable"), UsernameCheck::Purchasable);
        assert_eq!(check("checkChatUsernameResultPublicChatsTooMany"), UsernameCheck::TooManyPublicChats);
        assert_eq!(check("checkChatUsernameResultPublicGroupsUnavailable"), UsernameCheck::PublicGroupsUnavailable);
        assert_eq!(check("somethingNew"), UsernameCheck::Unknown);
        assert!(check("checkChatUsernameResultOk").is_available());
        for result in [
            UsernameCheck::Invalid,
            UsernameCheck::Occupied,
            UsernameCheck::Purchasable,
            UsernameCheck::TooManyPublicChats,
            UsernameCheck::PublicGroupsUnavailable,
            UsernameCheck::Unknown,
        ] {
            assert!(!result.is_available());
            assert!(!result.message().is_empty());
        }
    }

    #[test]
    fn usernames_are_normalized_and_checked_locally() {
        assert_eq!(normalize_username(" @rustmac "), "rustmac");
        assert_eq!(normalize_username("https://t.me/rustmac/"), "rustmac");
        assert_eq!(normalize_username("t.me/rustmac"), "rustmac");
        assert!(username_problem("rustmac").is_none());
        assert!(username_problem("").is_some());
        assert!(username_problem("abc").is_some());
        assert!(username_problem("1rustmac").is_some());
        assert!(username_problem("rust mac").is_some());
        assert!(username_problem(&"a".repeat(33)).is_some());
        assert!(username_problem(&"a".repeat(32)).is_none());
    }

    #[test]
    fn expiry_maths() {
        let now = 1_700_000_000;
        assert_eq!(Expiry::Never.date(now), 0);
        assert_eq!(Expiry::Hour.date(now), now + 3600);
        assert_eq!(Expiry::Day.date(now), now + 86_400);
        assert_eq!(Expiry::Week.date(now), now + 604_800);
        assert_eq!(Expiry::Month.date(now), now + 2_592_000);
        assert_eq!(Expiry::Keep(now + 5).date(now + 100), now + 5);

        let mut link = InviteLink::default();
        assert_eq!(Expiry::of(&link), Expiry::Never);
        link.expires = now + 90;
        assert_eq!(Expiry::of(&link), Expiry::Keep(now + 90));
        assert!(!link.expired(now) && link.usable(now));
        assert!(link.expired(now + 90) && !link.usable(now + 90));

        assert_eq!(remaining_label(20), "1 minute");
        assert_eq!(remaining_label(59 * 60), "59 minutes");
        assert_eq!(remaining_label(3600), "1 hour");
        assert_eq!(remaining_label(86_400 * 3 + 5), "3 days");
    }

    #[test]
    fn link_summaries() {
        let now = 1_700_000_000;
        let link = parse_link(&json!({
            "invite_link": "https://t.me/+abc", "name": "Meetup", "creator_user_id": 1, "date": now - 50,
            "expiration_date": now + 2 * 86_400, "member_limit": 50, "member_count": 12,
            "pending_join_request_count": 0, "creates_join_request": false, "is_primary": false, "is_revoked": false,
        }));
        assert_eq!(link.short(), "t.me/+abc");
        assert_eq!(link.summary(now), "12 of 50 joined · expires in 2 days");
        assert_eq!(link.summary(now + 3 * 86_400), "12 of 50 joined · expired");

        let full = InviteLink { limit: 2, joined: 2, ..InviteLink::default() };
        assert!(full.full() && !full.usable(now));
        assert_eq!(full.summary(now), "2 of 2 joined · limit reached");

        let waiting = InviteLink { approval: true, pending: 3, ..InviteLink::default() };
        assert_eq!(waiting.summary(now), "No one joined yet · 3 waiting");
        let revoked = InviteLink { revoked: true, joined: 4, ..InviteLink::default() };
        assert_eq!(revoked.summary(now), "4 joined · revoked");
    }

    #[test]
    fn link_requests() {
        assert_eq!(parse_member_limit(""), Ok(0));
        assert_eq!(parse_member_limit(" 25 "), Ok(25));
        assert!(parse_member_limit("-1").is_err());
        assert!(parse_member_limit("100000").is_err());
        assert!(parse_member_limit("many").is_err());

        let create = link_request(20, None, "  Meetup  ", 123, 10, false);
        assert_eq!(create["@type"], "createChatInviteLink");
        assert_eq!(create["name"], "Meetup");
        assert_eq!(create["member_limit"], 10);
        assert!(create.get("invite_link").is_none());

        // Approval and a member limit exclude each other.
        let edit = link_request(20, Some("https://t.me/+abc"), "x", 0, 10, true);
        assert_eq!(edit["@type"], "editChatInviteLink");
        assert_eq!(edit["invite_link"], "https://t.me/+abc");
        assert_eq!(edit["member_limit"], 0);
        assert_eq!(edit["creates_join_request"], true);

        let long = link_request(20, None, &"n".repeat(60), 0, 0, false);
        assert_eq!(long["name"].as_str().unwrap().len(), LINK_NAME_LIMIT);
    }

    #[test]
    fn basics_send_only_what_changed() {
        let base = ("Rust Mac Devs", "About");
        assert!(basics_requests(20, base, ("Rust Mac Devs ", " About")).is_empty());
        let title = basics_requests(20, base, ("Rust Devs", "About"));
        assert_eq!(title.len(), 1);
        assert_eq!(title[0].0, BasicsPart::Title);
        assert_eq!(title[0].1["title"], "Rust Devs");
        let both = basics_requests(20, base, ("Rust Devs", ""));
        assert_eq!(both.len(), 2);
        assert_eq!(both[1].1["@type"], "setChatDescription");
        assert_eq!(both[1].1["description"], "");

        assert!(validate_basics(" ", "").is_some());
        assert!(validate_basics("ok", &"d".repeat(256)).is_some());
        assert!(validate_basics("ok", &"d".repeat(255)).is_none());
    }

    #[test]
    fn photo_requests() {
        let set = photo_request(20, Some("/tmp/a.png"));
        assert_eq!(set["photo"]["@type"], "inputChatPhotoStatic");
        assert_eq!(set["photo"]["photo"], json!({"@type": "inputFileLocal", "path": "/tmp/a.png"}));
        assert!(photo_request(20, None)["photo"].is_null());
    }

    #[test]
    fn reactions() {
        assert_eq!(parse_reactions(&json!({"@type": "chatAvailableReactionsAll", "max_reaction_count": 11})), Reactions::All);
        assert_eq!(parse_reactions(&json!({"@type": "chatAvailableReactionsSome", "reactions": []})), Reactions::None);
        assert_eq!(
            parse_reactions(&json!({"@type": "chatAvailableReactionsSome", "reactions": [{"emoji": "👍"}, {"emoji": "🔥"}]})),
            Reactions::Some(2)
        );

        let current = json!({"@type": "chatAvailableReactionsAll", "max_reaction_count": 5});
        let group_on = reactions_request(20, false, true, &current);
        assert_eq!(group_on["available_reactions"], json!({"@type": "chatAvailableReactionsAll", "max_reaction_count": 5}));
        let off = reactions_request(20, false, false, &Value::Null);
        assert_eq!(off["available_reactions"]["@type"], "chatAvailableReactionsSome");
        assert_eq!(off["available_reactions"]["reactions"], json!([]));
        assert_eq!(off["available_reactions"]["max_reaction_count"], 11);
        let channel_on = reactions_request(30, true, true, &Value::Null);
        assert_eq!(channel_on["available_reactions"]["@type"], "chatAvailableReactionsSome");
        assert_eq!(parse_reactions(&channel_on["available_reactions"]), Reactions::Some(STANDARD_REACTIONS.len()));
    }

    #[test]
    fn parsing_group_answers() {
        let group = parse_supergroup(&json!({
            "id": 20, "usernames": {"active_usernames": ["rustmac"], "editable_username": "rustmac"},
            "status": {"@type": "chatMemberStatusCreator"}, "sign_messages": true, "is_forum": false,
        }));
        assert_eq!(group.role, Role::Owner);
        assert_eq!(group.username, "rustmac");
        assert!(group.sign_messages && group.active);
        assert_eq!(parse_supergroup(&json!({"id": 20})).username, "");

        let basic = parse_basic_group(&json!({"id": 50, "is_active": false, "upgraded_to_supergroup_id": 60}));
        assert!(!basic.active);
        assert_eq!(basic.upgraded_to, 60);
        assert!(parse_basic_group(&json!({"id": 50})).active);

        let full = parse_full(&json!({
            "description": "About", "linked_chat_id": 30, "slow_mode_delay": 30, "is_all_history_available": true,
            "invite_link": {"invite_link": "https://t.me/+p", "is_primary": true},
        }));
        assert_eq!(full.description, "About");
        assert_eq!(full.slow_mode, 30);
        assert!(full.all_history && full.primary_link.as_ref().is_some_and(|l| l.primary));
        assert!(parse_full(&json!({})).primary_link.is_none());

        let chat = parse_chat(&json!({
            "permissions": {"can_send_polls": true}, "has_protected_content": true, "message_auto_delete_time": 86400,
            "can_be_deleted_for_all_users": true, "pending_join_requests": {"total_count": 2, "user_ids": [3, 4]},
        }));
        assert!(chat.protected && chat.can_delete_for_all);
        assert_eq!((chat.auto_delete, chat.pending_requests), (86_400, 2));

        let upgraded = Target::upgraded(&json!({"id": "60", "type": {"@type": "chatTypeSupergroup", "supergroup_id": 60}}));
        assert_eq!(upgraded, Some(Target { chat_id: 60, kind: Kind::Supergroup, group_id: 60 }));
        assert_eq!(Target::upgraded(&json!({"@type": "ok"})), None);
    }
}
