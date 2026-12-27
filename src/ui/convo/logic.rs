//! Rules of the conversation view that need no UI: what sits at the bottom
//! of a chat, how Telegram links are read, where a mention is being typed.

use std::ops::Range;

use serde_json::{Value, json};

use crate::store::{ChatKind, Group, Membership, Permissions};

// ---------------------------------------------------------------------------
// Bottom bar
// ---------------------------------------------------------------------------

/// Why a group no longer accepts us.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    Left,
    /// Removed from a basic group by an admin.
    Removed,
    Banned { until: i32 },
}

/// What belongs under the messages of a chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomBar {
    Composer,
    /// Not a member yet; `request` when an admin has to approve.
    Join { request: bool },
    /// A channel we follow but cannot post in.
    Mute,
    /// A member who may not write; `until` is 0 when it is not temporary.
    Restricted { until: i32 },
    Gone(Gone),
    /// A basic group that became the given supergroup (0 if unknown).
    Upgraded { supergroup: i64 },
    /// A forum topic that was closed; only its creator and admins may write.
    TopicClosed,
    /// A secret chat that isn't ready yet or has ended; drawn by `secret`.
    Secret,
}

pub fn bottom_bar(kind: ChatKind, group: Option<&Group>, permissions: Permissions) -> BottomBar {
    let channel = matches!(kind, ChatKind::Channel { .. });
    let basic = matches!(kind, ChatKind::BasicGroup { .. });
    if matches!(kind, ChatKind::Private { .. } | ChatKind::Secret { .. }) {
        return BottomBar::Composer;
    }
    // Nothing known yet: assume the common case until Telegram says otherwise.
    let Some(group) = group else {
        return if channel { BottomBar::Mute } else { BottomBar::Composer };
    };
    if basic && !group.active {
        return BottomBar::Upgraded { supergroup: group.upgraded_to };
    }
    // Someone outside the chat: public ones can be joined, private ones not.
    let outside = || {
        if basic {
            BottomBar::Gone(Gone::Left)
        } else if group.public || channel {
            BottomBar::Join { request: group.join_by_request }
        } else {
            BottomBar::Gone(Gone::Left)
        }
    };
    match group.status {
        Membership::Creator { is_member: false } => outside(),
        Membership::Creator { .. } => BottomBar::Composer,
        Membership::Admin { can_post, .. } => {
            if channel && !can_post { BottomBar::Mute } else { BottomBar::Composer }
        }
        Membership::Member if channel => BottomBar::Mute,
        Membership::Member => {
            if permissions.send { BottomBar::Composer } else { BottomBar::Restricted { until: 0 } }
        }
        Membership::Restricted { is_member: false, .. } => outside(),
        Membership::Restricted { .. } if channel => BottomBar::Mute,
        Membership::Restricted { until, can_send, .. } => {
            if !can_send {
                BottomBar::Restricted { until }
            } else if !permissions.send {
                BottomBar::Restricted { until: 0 }
            } else {
                BottomBar::Composer
            }
        }
        Membership::Left => outside(),
        Membership::Banned { until } => {
            BottomBar::Gone(if basic { Gone::Removed } else { Gone::Banned { until } })
        }
    }
}

/// Whether we may pin and unpin messages in a chat.
pub fn can_pin(kind: ChatKind, group: Option<&Group>, permissions: Permissions) -> bool {
    match kind {
        ChatKind::Private { .. } => true,
        ChatKind::Secret { .. } => false,
        _ => {
            let channel = matches!(kind, ChatKind::Channel { .. });
            match group.map(|g| g.status) {
                Some(Membership::Creator { .. }) => true,
                Some(Membership::Admin { can_pin, .. }) => can_pin,
                Some(Membership::Member) => !channel && permissions.pin,
                Some(Membership::Restricted { is_member: true, can_pin, .. }) => !channel && can_pin && permissions.pin,
                _ => false,
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Threads: comment threads and forum topics
// ---------------------------------------------------------------------------

/// Which part of a chat a message is sent to: a forum topic (`topic` is its
/// id) or the comment thread rooted at `thread_id`.
pub fn thread_topic(thread_id: i64, topic: i32) -> Value {
    if topic != 0 {
        json!({"@type": "messageTopicForum", "forum_topic_id": topic})
    } else {
        json!({"@type": "messageTopicThread", "message_thread_id": thread_id})
    }
}

pub fn decorate_thread_send(request: &mut Value, thread_id: i64, topic: i32) {
    request["topic_id"] = thread_topic(thread_id, topic);
    // A comment answers its post; a topic message stands on its own.
    if topic == 0 && !request["reply_to"].is_object() {
        request["reply_to"] = json!({"@type": "inputMessageReplyToMessage", "message_id": thread_id});
    }
}

/// A page of a thread's history, from `from` (0: the newest) with the usual
/// `offset` and `limit` of the history requests.
pub fn thread_history(chat_id: i64, thread_id: i64, topic: i32, from: i64, offset: i32, limit: i32) -> Value {
    if topic != 0 {
        json!({
            "@type": "getForumTopicHistory", "chat_id": chat_id, "forum_topic_id": topic,
            "from_message_id": from, "offset": offset, "limit": limit,
        })
    } else {
        json!({
            "@type": "getMessageThreadHistory", "chat_id": chat_id, "message_id": thread_id,
            "from_message_id": from, "offset": offset, "limit": limit,
        })
    }
}

/// Whether a message as TDLib describes it belongs to a thread.
pub fn in_thread(message: &Value, thread_id: i64, topic: i32) -> bool {
    let id = |v: &Value| match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    };
    let topic_id = &message["topic_id"];
    if topic != 0 {
        let forum = topic_id["@type"] == "messageTopicForum";
        // A forum message that names no topic is in General (topic 1).
        (forum && id(&topic_id["forum_topic_id"]) == topic as i64) || (topic == 1 && !forum)
    } else {
        topic_id["@type"] == "messageTopicThread" && id(&topic_id["message_thread_id"]) == thread_id
    }
}

// ---------------------------------------------------------------------------
// Pinned messages
// ---------------------------------------------------------------------------

/// Pinned messages are listed newest first. Clicking the bar jumps to the
/// one shown and then offers the next older one, wrapping back to the newest.
pub fn next_pinned(index: usize, count: usize) -> usize {
    if count == 0 { 0 } else { (index + 1) % count }
}

/// Where the shown pin lands after the list of pins changed: stay on the same
/// message if it is still pinned, else show the newest.
pub fn keep_pinned(shown: Option<i64>, ids: &[i64]) -> usize {
    shown.and_then(|id| ids.iter().position(|other| *other == id)).unwrap_or(0)
}

/// Add a page of pins to the ones already known: newest first, each once.
pub fn merge_pinned<T>(pins: &mut Vec<T>, more: impl IntoIterator<Item = T>, id: impl Fn(&T) -> i64) {
    pins.extend(more);
    pins.sort_by(|a, b| id(b).cmp(&id(a)));
    pins.dedup_by_key(|pin| id(pin));
}

/// How many messages are pinned: what Telegram reports, but never fewer than
/// are loaded (it may not know the count, and says -1 then).
pub fn pinned_total(reported: i64, loaded: usize) -> usize {
    (reported.max(0) as usize).max(loaded)
}

/// The position indicator beside the pinned preview: how many segments to
/// draw and which one is lit, counted from the top. The newest pin (index 0)
/// is the bottom one; past `max` pins the strip slides along with the shown one.
pub fn pin_segments(index: usize, count: usize, max: usize) -> (usize, usize) {
    if count == 0 || max == 0 {
        return (0, 0);
    }
    let from_top = count - 1 - index.min(count - 1);
    let shown = count.min(max);
    let start = from_top.saturating_sub(shown / 2).min(count - shown);
    (shown, from_top - start)
}

/// Narrowest conversation whose header still has room for the pinned preview
/// between the identity and the actions; below it the preview is a bar of
/// its own under the header.
pub const PIN_INLINE_MIN: f32 = 600.;

/// Width of the conversation column in a window `viewport` wide, with or
/// without the info panel beside it as a third column.
pub fn conversation_width(viewport: f32, side_column: bool) -> f32 {
    use crate::theme::{GAP, INFO_WIDTH, RAIL_WIDTH, SIDEBAR_WIDTH};
    let side = if side_column { INFO_WIDTH + GAP } else { 0. };
    (viewport - GAP * 2. - (RAIL_WIDTH + GAP + SIDEBAR_WIDTH) - GAP - side).max(0.)
}

pub fn pin_inline(conversation_width: f32) -> bool {
    conversation_width >= PIN_INLINE_MIN
}

/// Below this width the header and the composer keep only their main buttons,
/// so the chat's name and the text being written stay readable. The others
/// move into the "…" and paperclip menus.
pub const COMPACT_MAX: f32 = 420.;

pub fn compact(conversation_width: f32) -> bool {
    conversation_width < COMPACT_MAX
}

// ---------------------------------------------------------------------------
// Telegram links
// ---------------------------------------------------------------------------

/// A link Hotline can open itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TgLink {
    /// A public chat by username, optionally at a post (server post number).
    Chat { username: String, post: Option<i64> },
    /// An invite link, normalised to its `https://t.me/+…` form.
    Invite(String),
    /// A message in a private chat (`t.me/c/…`), normalised; TDLib resolves it.
    PrivatePost(String),
    User(i64),
}

/// Telegram shifts server post numbers to make room for local messages.
pub const POST_ID_STEP: i64 = 1 << 20;

/// First path segments of t.me that are features, not usernames.
const RESERVED: [&str; 26] = [
    "addstickers", "addemoji", "addtheme", "addlist", "share", "proxy", "socks", "setlanguage", "login",
    "confirmphone", "invoice", "boost", "giftcode", "contact", "joinchat", "stickers", "apps", "blog", "privacy",
    "nft", "faq", "tos", "auth", "dl", "iv", "bg",
];

fn is_username(name: &str) -> bool {
    (4..=32).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !RESERVED.contains(&name.to_ascii_lowercase().as_str())
}

fn is_invite_hash(hash: &str) -> bool {
    !hash.is_empty() && hash.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Query parameters that only refine which message to show.
fn only_post_parameters<'a>(mut keys: impl Iterator<Item = &'a str>) -> bool {
    keys.all(|key| matches!(key, "single" | "thread" | "comment" | "t" | "profile" | "domain" | "post" | "topic"))
}

fn query_pairs(query: &str) -> Vec<(&str, &str)> {
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('=').unwrap_or((pair, "")))
        .collect()
}

/// Recognise the Telegram links that open inside the app. Everything else
/// (bots' deep links, sticker sets, proxies, ordinary web pages) is `None`
/// and goes to the browser.
pub fn parse_link(url: &str) -> Option<TgLink> {
    let url = url.trim();
    let (url, _fragment) = url.split_once('#').unwrap_or((url, ""));
    let lower = url.to_ascii_lowercase();

    if let Some(rest) = lower.strip_prefix("tg://").or_else(|| lower.strip_prefix("tg:")) {
        // Same offsets: only ASCII was lowercased.
        let rest = &url[url.len() - rest.len()..];
        let (action, query) = rest.split_once('?').unwrap_or((rest, ""));
        let pairs = query_pairs(query);
        let get = |key: &str| pairs.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
        return match action.trim_end_matches('/').to_ascii_lowercase().as_str() {
            "resolve" => {
                let username = get("domain").filter(|name| is_username(name))?;
                if !only_post_parameters(pairs.iter().map(|(k, _)| *k)) {
                    return None;
                }
                let post = match get("post") {
                    Some(post) => Some(post.parse::<i64>().ok().filter(|n| *n > 0)?),
                    None => None,
                };
                Some(TgLink::Chat { username: username.to_string(), post })
            }
            "join" => {
                let hash = get("invite").filter(|hash| is_invite_hash(hash))?;
                Some(TgLink::Invite(format!("https://t.me/+{hash}")))
            }
            "privatepost" => {
                let channel = get("channel")?.parse::<i64>().ok().filter(|n| *n > 0)?;
                let post = get("post")?.parse::<i64>().ok().filter(|n| *n > 0)?;
                match get("topic").and_then(|topic| topic.parse::<i64>().ok()).filter(|n| *n > 0) {
                    Some(topic) => Some(TgLink::PrivatePost(format!("https://t.me/c/{channel}/{topic}/{post}"))),
                    None => Some(TgLink::PrivatePost(format!("https://t.me/c/{channel}/{post}"))),
                }
            }
            "user" => Some(TgLink::User(get("id")?.parse::<i64>().ok().filter(|n| *n > 0)?)),
            "openmessage" => Some(TgLink::User(get("user_id")?.parse::<i64>().ok().filter(|n| *n > 0)?)),
            _ => None,
        };
    }

    let without_scheme = match lower.split_once("://") {
        Some(("http" | "https", _)) => &url[url.find("://")? + 3..],
        Some(_) => return None,
        None => url,
    };
    let (host, rest) = without_scheme.split_once('/').unwrap_or((without_scheme, ""));
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    // "username.t.me" is another spelling of "t.me/username".
    let subdomain;
    let mut segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    match host {
        "t.me" | "telegram.me" | "telegram.dog" => {}
        _ => {
            subdomain = host.strip_suffix(".t.me")?.to_string();
            if !is_username(&subdomain) {
                return None;
            }
            segments.insert(0, &subdomain);
        }
    }
    let keys = query_pairs(query);
    let plain = only_post_parameters(keys.iter().map(|(k, _)| *k));
    let number = |text: &str| text.parse::<i64>().ok().filter(|n| *n > 0);

    match segments.as_slice() {
        [first] if first.starts_with('+') => {
            let hash = &first[1..];
            // "+" followed by digits only is a phone number, not an invite.
            (is_invite_hash(hash) && !hash.chars().all(|c| c.is_ascii_digit()))
                .then(|| TgLink::Invite(format!("https://t.me/+{hash}")))
        }
        [first, hash] if first.eq_ignore_ascii_case("joinchat") => {
            is_invite_hash(hash).then(|| TgLink::Invite(format!("https://t.me/+{hash}")))
        }
        // "c/channel/topic/post" keeps the topic, which TDLib reads too.
        [first, channel, topic, post] if *first == "c" => {
            let (channel, topic, post) = (number(channel)?, number(topic)?, number(post)?);
            Some(TgLink::PrivatePost(format!("https://t.me/c/{channel}/{topic}/{post}")))
        }
        [first, channel, .., post] if *first == "c" => {
            let (channel, post) = (number(channel)?, number(post)?);
            (segments.len() <= 4).then(|| TgLink::PrivatePost(format!("https://t.me/c/{channel}/{post}")))
        }
        // The web preview of a public channel.
        [first, username] if *first == "s" && is_username(username) => {
            Some(TgLink::Chat { username: username.to_string(), post: None })
        }
        [first, username, post] if *first == "s" && is_username(username) => {
            Some(TgLink::Chat { username: username.to_string(), post: Some(number(post)?) })
        }
        [username] if is_username(username) && plain => Some(TgLink::Chat { username: username.to_string(), post: None }),
        [username, post] if is_username(username) && plain => {
            Some(TgLink::Chat { username: username.to_string(), post: Some(number(post)?) })
        }
        // "username/topic/post" in a forum.
        [username, topic, post] if is_username(username) && plain => {
            number(topic)?;
            Some(TgLink::Chat { username: username.to_string(), post: Some(number(post)?) })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Mentions
// ---------------------------------------------------------------------------

/// The "@query" being typed at the caret (a byte offset), if any: the byte
/// range from the "@" to the caret, and the text after the "@".
pub fn mention_query(text: &str, caret: usize) -> Option<(Range<usize>, &str)> {
    if caret > text.len() || !text.is_char_boundary(caret) {
        return None;
    }
    let before = &text[..caret];
    let at = before.rfind('@')?;
    let query = &before[at + 1..];
    if query.chars().count() > 32 || query.chars().any(|c| !(c.is_alphanumeric() || c == '_')) {
        return None;
    }
    // "name@host" is an e-mail address, not a mention.
    if before[..at].chars().next_back().is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '@') {
        return None;
    }
    Some((at..caret, query))
}

/// Byte offset -> UTF-16 offset, the unit Telegram counts entities in.
pub fn utf16_offset(text: &str, byte: usize) -> usize {
    text[..byte].encode_utf16().count()
}

/// A name picked from the mention list for someone without a username. It
/// becomes a real mention when the message is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingMention {
    pub name: String,
    pub user_id: i64,
    /// Byte offset of the name in the composer text.
    pub at: usize,
}

fn whole_word(text: &str, start: usize, end: usize) -> bool {
    !text[..start].chars().next_back().is_some_and(char::is_alphanumeric)
        && !text[end..].chars().next().is_some_and(char::is_alphanumeric)
}

/// Byte offsets of every whole-word occurrence of `name` in `text`.
fn occurrences(text: &str, name: &str) -> Vec<usize> {
    let mut found = Vec::new();
    if name.is_empty() {
        return found;
    }
    let mut from = 0;
    while let Some(ix) = text[from..].find(name) {
        let start = from + ix;
        from = start + name.len();
        if whole_word(text, start, from) {
            found.push(start);
        }
    }
    found
}

/// Largest char boundary of `text` that is not past `ix`.
fn floor_boundary(text: &str, mut ix: usize) -> usize {
    while !text.is_char_boundary(ix) {
        ix -= 1;
    }
    ix
}

/// The composer text changed from `old` to `new`: move every pending mention
/// along with its name. A mention whose name is no longer where it was put
/// (give or take an ambiguous edit right beside it) is dropped, so it can
/// never end up on some other occurrence of the same word.
pub fn track_mentions(mentions: &mut Vec<PendingMention>, old: &str, new: &str) {
    if mentions.is_empty() || old == new {
        return;
    }
    // The edit, as the one range that differs between the two texts.
    let prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    let prefix = floor_boundary(old, prefix);
    let room = old.len().min(new.len()) - prefix;
    let suffix = old.bytes().rev().zip(new.bytes().rev()).take(room).take_while(|(a, b)| a == b).count();
    let mut old_end = old.len() - suffix;
    while !old.is_char_boundary(old_end) {
        old_end += 1;
    }
    let new_end = new.len() - (old.len() - old_end);

    let mut kept: Vec<PendingMention> = Vec::new();
    for mut mention in std::mem::take(mentions) {
        let len = mention.name.len();
        let guess = if mention.at >= old_end { mention.at - old_end + new_end } else { mention.at };
        let free = |start: usize, kept: &[PendingMention]| {
            kept.iter().all(|k| start + len <= k.at || start >= k.at + k.name.len())
        };
        let here = new.get(guess..).is_some_and(|rest| rest.starts_with(mention.name.as_str()));
        let at = if here && free(guess, &kept) {
            Some(guess)
        } else {
            occurrences(new, &mention.name)
                .into_iter()
                .filter(|start| start.abs_diff(guess) <= len + 1 && free(*start, &kept))
                .min_by_key(|start| start.abs_diff(guess))
        };
        if let Some(at) = at {
            mention.at = at;
            kept.push(mention);
        }
    }
    *mentions = kept;
}

/// Add "mention by name" entities to parsed message text for people picked
/// from the mention list who have no username. `raw` is the composer text the
/// mentions were tracked in; `formatted` is that text trimmed and with its
/// markdown parsed. Each mention binds to the occurrence of its name that it
/// was inserted as, never to an earlier one typed by hand. Names that are no
/// longer whole words, or that ended up inside code or another link, are
/// skipped.
pub fn merge_mentions(mut formatted: Value, raw: &str, mentions: &[PendingMention]) -> Value {
    let text = formatted["text"].as_str().unwrap_or("").to_string();
    if mentions.is_empty() || text.is_empty() {
        return formatted;
    }
    let mut entities: Vec<Value> = formatted["entities"].as_array().cloned().unwrap_or_default();
    // Existing entities a mention must not overlap, as UTF-16 ranges.
    let blocked: Vec<Range<i64>> = entities
        .iter()
        .filter(|e| {
            matches!(
                e["type"]["@type"].as_str().unwrap_or(""),
                "textEntityTypeCode"
                    | "textEntityTypePre"
                    | "textEntityTypePreCode"
                    | "textEntityTypeTextUrl"
                    | "textEntityTypeUrl"
                    | "textEntityTypeMention"
                    | "textEntityTypeMentionName"
                    | "textEntityTypeEmailAddress"
            )
        })
        .map(|e| {
            let offset = e["offset"].as_i64().unwrap_or(0);
            offset..offset + e["length"].as_i64().unwrap_or(0)
        })
        .collect();

    // Leading whitespace is trimmed before parsing.
    let trimmed = raw.len() - raw.trim_start().len();
    let mut claimed: Vec<Range<usize>> = Vec::new();
    for mention in mentions {
        let name = mention.name.as_str();
        let in_raw = occurrences(raw, name);
        let Some(ordinal) = in_raw.iter().position(|start| *start == mention.at) else { continue };
        let in_text = occurrences(&text, name);
        // Parsing markdown removes its markers but normally leaves the words
        // alone, so the same occurrence has the same number. If the counts
        // differ (a name inside a link target, say), go by position.
        let start = if in_text.len() == in_raw.len() {
            in_text[ordinal]
        } else {
            let guess = mention.at.saturating_sub(trimmed);
            match in_text.iter().min_by_key(|start| start.abs_diff(guess)) {
                Some(start) => *start,
                None => continue,
            }
        };
        let end = start + name.len();
        let offset = utf16_offset(&text, start) as i64;
        let length = name.encode_utf16().count() as i64;
        let free = claimed.iter().all(|c| end <= c.start || start >= c.end)
            && blocked.iter().all(|b| offset + length <= b.start || offset >= b.end);
        if free {
            claimed.push(start..end);
            entities.push(json!({
                "@type": "textEntity", "offset": offset, "length": length,
                "type": {"@type": "textEntityTypeMentionName", "user_id": mention.user_id},
            }));
        }
    }
    entities.sort_by_key(|e| e["offset"].as_i64().unwrap_or(0));
    formatted["entities"] = Value::Array(entities);
    formatted
}

// ---------------------------------------------------------------------------
// Pinned bar
// ---------------------------------------------------------------------------

/// Where the pinned bar was hidden: a chat, and the forum topic in it (0
/// outside topics). Each topic has its own pins, so its own bar.
pub type PinPlace = (i64, i32);

/// Whether the bar stays hidden: it was hidden here while `newest` was the
/// newest pin, and nothing newer has been pinned since.
pub fn pin_bar_hidden(hidden: &std::collections::HashMap<PinPlace, i64>, place: PinPlace, newest: i64) -> bool {
    hidden.get(&place) == Some(&newest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_bar_is_hidden_per_topic() {
        let mut hidden = std::collections::HashMap::new();
        hidden.insert((-100, 7), 50);
        assert!(pin_bar_hidden(&hidden, (-100, 7), 50));
        // Another topic of the same forum, or the chat itself, still shows its bar.
        assert!(!pin_bar_hidden(&hidden, (-100, 9), 50));
        assert!(!pin_bar_hidden(&hidden, (-100, 0), 50));
        // Something newer pinned in that topic shows again.
        assert!(!pin_bar_hidden(&hidden, (-100, 7), 60));
    }

    const GROUP: ChatKind = ChatKind::Supergroup { id: 1 };
    const CHANNEL: ChatKind = ChatKind::Channel { id: 1 };
    const BASIC: ChatKind = ChatKind::BasicGroup { id: 1 };
    const OPEN: Permissions = Permissions { send: true, pin: true };
    const CLOSED: Permissions = Permissions { send: false, pin: false };

    fn group(status: Membership) -> Group {
        Group { status, ..Group::default() }
    }

    fn admin(can_post: bool, can_pin: bool) -> Membership {
        Membership::Admin { can_post, can_pin, can_delete: false, can_restrict: false }
    }

    #[test]
    fn private_chats_always_have_a_composer() {
        assert_eq!(bottom_bar(ChatKind::Private { user_id: 5 }, None, CLOSED), BottomBar::Composer);
        assert_eq!(bottom_bar(ChatKind::Secret { user_id: 5 }, None, OPEN), BottomBar::Composer);
    }

    #[test]
    fn members_write_in_groups_unless_restricted() {
        assert_eq!(bottom_bar(GROUP, Some(&group(Membership::Member)), OPEN), BottomBar::Composer);
        assert_eq!(bottom_bar(GROUP, Some(&group(Membership::Member)), CLOSED), BottomBar::Restricted { until: 0 });
        // Admins are not bound by the default permissions.
        assert_eq!(bottom_bar(GROUP, Some(&group(admin(true, false))), CLOSED), BottomBar::Composer);
        assert_eq!(bottom_bar(GROUP, Some(&group(Membership::Creator { is_member: true })), CLOSED), BottomBar::Composer);

        let muted = Membership::Restricted { is_member: true, until: 1_900_000_000, can_send: false, can_pin: false };
        assert_eq!(bottom_bar(GROUP, Some(&group(muted)), OPEN), BottomBar::Restricted { until: 1_900_000_000 });
        let limited = Membership::Restricted { is_member: true, until: 0, can_send: true, can_pin: false };
        assert_eq!(bottom_bar(GROUP, Some(&group(limited)), OPEN), BottomBar::Composer);
        assert_eq!(bottom_bar(GROUP, Some(&group(limited)), CLOSED), BottomBar::Restricted { until: 0 });
        // Until Telegram describes the group, assume we can write.
        assert_eq!(bottom_bar(GROUP, None, OPEN), BottomBar::Composer);
    }

    #[test]
    fn outsiders_can_join_public_chats_only() {
        let public = Group { status: Membership::Left, public: true, ..Group::default() };
        assert_eq!(bottom_bar(GROUP, Some(&public), OPEN), BottomBar::Join { request: false });
        let by_request = Group { join_by_request: true, ..public.clone() };
        assert_eq!(bottom_bar(GROUP, Some(&by_request), OPEN), BottomBar::Join { request: true });
        assert_eq!(bottom_bar(GROUP, Some(&group(Membership::Left)), OPEN), BottomBar::Gone(Gone::Left));
        // A channel that can be seen can be joined, public or not.
        assert_eq!(bottom_bar(CHANNEL, Some(&group(Membership::Left)), OPEN), BottomBar::Join { request: false });
        // Restricted but no longer a member counts as outside.
        let outside = Group {
            status: Membership::Restricted { is_member: false, until: 0, can_send: false, can_pin: false },
            public: true,
            ..Group::default()
        };
        assert_eq!(bottom_bar(GROUP, Some(&outside), OPEN), BottomBar::Join { request: false });
        let former_owner = Group { status: Membership::Creator { is_member: false }, public: true, ..Group::default() };
        assert_eq!(bottom_bar(GROUP, Some(&former_owner), OPEN), BottomBar::Join { request: false });
    }

    #[test]
    fn channels_show_mute_unless_we_can_post() {
        assert_eq!(bottom_bar(CHANNEL, Some(&group(Membership::Member)), OPEN), BottomBar::Mute);
        assert_eq!(bottom_bar(CHANNEL, Some(&group(admin(false, true))), OPEN), BottomBar::Mute);
        assert_eq!(bottom_bar(CHANNEL, Some(&group(admin(true, false))), OPEN), BottomBar::Composer);
        assert_eq!(bottom_bar(CHANNEL, Some(&group(Membership::Creator { is_member: true })), OPEN), BottomBar::Composer);
        assert_eq!(bottom_bar(CHANNEL, None, OPEN), BottomBar::Mute);
        assert_eq!(
            bottom_bar(CHANNEL, Some(&group(Membership::Banned { until: 0 })), OPEN),
            BottomBar::Gone(Gone::Banned { until: 0 })
        );
    }

    #[test]
    fn left_removed_and_upgraded_groups_explain_themselves() {
        assert_eq!(bottom_bar(BASIC, Some(&group(Membership::Left)), OPEN), BottomBar::Gone(Gone::Left));
        assert_eq!(bottom_bar(BASIC, Some(&group(Membership::Banned { until: 0 })), OPEN), BottomBar::Gone(Gone::Removed));
        assert_eq!(
            bottom_bar(GROUP, Some(&group(Membership::Banned { until: 77 })), OPEN),
            BottomBar::Gone(Gone::Banned { until: 77 })
        );
        let upgraded = Group { active: false, upgraded_to: 42, ..Group::default() };
        assert_eq!(bottom_bar(BASIC, Some(&upgraded), OPEN), BottomBar::Upgraded { supergroup: 42 });
        assert_eq!(bottom_bar(BASIC, Some(&group(Membership::Member)), OPEN), BottomBar::Composer);
    }

    #[test]
    fn pin_rights_follow_status_and_permissions() {
        assert!(can_pin(ChatKind::Private { user_id: 2 }, None, CLOSED));
        assert!(!can_pin(ChatKind::Secret { user_id: 2 }, None, OPEN));
        assert!(can_pin(GROUP, Some(&group(Membership::Member)), OPEN));
        assert!(!can_pin(GROUP, Some(&group(Membership::Member)), CLOSED));
        assert!(can_pin(GROUP, Some(&group(admin(true, true))), CLOSED));
        assert!(!can_pin(GROUP, Some(&group(admin(true, false))), OPEN));
        assert!(!can_pin(CHANNEL, Some(&group(Membership::Member)), OPEN));
        assert!(can_pin(CHANNEL, Some(&group(Membership::Creator { is_member: true })), CLOSED));
        assert!(!can_pin(GROUP, Some(&group(Membership::Left)), OPEN));
        assert!(!can_pin(GROUP, None, OPEN));
    }

    #[test]
    fn threads_and_topics_are_addressed_apart() {
        // Comment threads are as they always were.
        assert_eq!(thread_topic(40, 0), json!({"@type": "messageTopicThread", "message_thread_id": 40}));
        let comments = thread_history(-100, 40, 0, 0, 0, 50);
        assert_eq!(comments["@type"], "getMessageThreadHistory");
        assert_eq!((comments["message_id"].as_i64(), comments["limit"].as_i64()), (Some(40), Some(50)));
        // A topic is named by its own id.
        assert_eq!(thread_topic(7, 7), json!({"@type": "messageTopicForum", "forum_topic_id": 7}));
        let topic = thread_history(-100, 7, 7, 99, -25, 50);
        assert_eq!(topic["@type"], "getForumTopicHistory");
        assert_eq!((topic["forum_topic_id"].as_i64(), topic["from_message_id"].as_i64(), topic["offset"].as_i64()), (Some(7), Some(99), Some(-25)));
        assert!(topic.get("message_id").is_none());

        let comment = json!({"topic_id": {"@type": "messageTopicThread", "message_thread_id": 40}});
        let in_topic = json!({"topic_id": {"@type": "messageTopicForum", "forum_topic_id": 7}});
        let loose = json!({"id": 1});
        assert!(in_thread(&comment, 40, 0) && !in_thread(&comment, 41, 0) && !in_thread(&in_topic, 7, 0));
        assert!(in_thread(&in_topic, 7, 7) && !in_thread(&in_topic, 8, 8) && !in_thread(&comment, 40, 40));
        // Forum messages that name no topic are in General.
        assert!(in_thread(&loose, 0, 1) && !in_thread(&loose, 0, 7));
    }

    #[test]
    fn topic_links_keep_their_topic() {
        assert_eq!(parse_link("https://t.me/c/1234567/3/89"), Some(TgLink::PrivatePost("https://t.me/c/1234567/3/89".into())));
        assert_eq!(parse_link("tg://privatepost?channel=123&post=4&topic=3"), Some(TgLink::PrivatePost("https://t.me/c/123/3/4".into())));
        assert_eq!(parse_link("https://t.me/hotlinebeta/5/19"), chat("hotlinebeta", Some(19)));
        // A link to a topic itself names its first message.
        assert_eq!(parse_link("https://t.me/hotlinebeta/5"), chat("hotlinebeta", Some(5)));
        assert_eq!(parse_link("https://t.me/c/1234567/0/89"), None);
    }

    #[test]
    fn pinned_bar_cycles_to_older_and_wraps() {
        assert_eq!(next_pinned(0, 3), 1);
        assert_eq!(next_pinned(1, 3), 2);
        assert_eq!(next_pinned(2, 3), 0);
        assert_eq!(next_pinned(0, 1), 0);
        assert_eq!(next_pinned(4, 0), 0);
        // The shown pin survives a refresh; an unpinned one falls back to the newest.
        assert_eq!(keep_pinned(Some(20), &[30, 20, 10]), 1);
        assert_eq!(keep_pinned(Some(25), &[30, 20, 10]), 0);
        assert_eq!(keep_pinned(None, &[30]), 0);
    }

    #[test]
    fn pinned_pages_merge_newest_first_without_repeats() {
        let mut pins = vec![(30, "c"), (20, "b")];
        // The next page starts at the message the last one ended on.
        merge_pinned(&mut pins, vec![(20, "b"), (10, "a"), (5, "z")], |p| p.0);
        assert_eq!(pins.iter().map(|p| p.0).collect::<Vec<_>>(), vec![30, 20, 10, 5]);
        merge_pinned(&mut pins, Vec::new(), |p| p.0);
        assert_eq!(pins.len(), 4);
        // The count is Telegram's, unless it doesn't know or is behind.
        assert_eq!(pinned_total(120, 50), 120);
        assert_eq!(pinned_total(-1, 50), 50);
        assert_eq!(pinned_total(3, 4), 4);
    }

    #[test]
    fn pin_segments_put_newest_at_the_bottom_and_slide() {
        assert_eq!(pin_segments(0, 0, 4), (0, 0));
        assert_eq!(pin_segments(0, 1, 4), (1, 0));
        assert_eq!(pin_segments(0, 3, 4), (3, 2));
        assert_eq!(pin_segments(2, 3, 4), (3, 0));
        // More pins than segments: the ends stay at the ends, the middle slides.
        assert_eq!(pin_segments(0, 10, 4), (4, 3));
        assert_eq!(pin_segments(9, 10, 4), (4, 0));
        assert_eq!(pin_segments(5, 10, 4), (4, 2));
        // An index past the end counts as the oldest.
        assert_eq!(pin_segments(99, 10, 4), (4, 0));
        for index in 0..10 {
            let (shown, lit) = pin_segments(index, 10, 4);
            assert!(lit < shown);
        }
    }

    #[test]
    fn pinned_preview_moves_under_a_narrow_header() {
        use crate::theme::{GAP, INFO_WIDTH};
        let wide = conversation_width(1400., false);
        assert_eq!(wide - conversation_width(1400., true), INFO_WIDTH + GAP);
        assert!(pin_inline(wide));
        assert!(!pin_inline(conversation_width(900., false)));
        assert!(!pin_inline(conversation_width(crate::theme::THREE_COLUMN_MIN, true)));
        assert_eq!(conversation_width(100., true), 0.);
    }

    #[test]
    fn smallest_window_folds_secondary_header_and_composer_buttons() {
        // main.rs lets the window shrink to 720 points, which leaves 280 for
        // the conversation: too little for every button and the text beside them.
        let smallest = conversation_width(720., false);
        assert_eq!(smallest, 280.);
        assert!(compact(smallest));
        // The default window, and the narrowest three columns, keep them all.
        assert!(!compact(conversation_width(1120., false)));
        assert!(!compact(conversation_width(crate::theme::THREE_COLUMN_MIN, true)));
        assert!(!compact(COMPACT_MAX) && compact(COMPACT_MAX - 1.));
    }

    fn chat(username: &str, post: Option<i64>) -> Option<TgLink> {
        Some(TgLink::Chat { username: username.into(), post })
    }

    #[test]
    fn public_chat_links() {
        assert_eq!(parse_link("https://t.me/durov"), chat("durov", None));
        assert_eq!(parse_link("t.me/durov"), chat("durov", None));
        assert_eq!(parse_link("http://www.t.me/Durov/"), chat("Durov", None));
        assert_eq!(parse_link("https://telegram.me/durov"), chat("durov", None));
        assert_eq!(parse_link("https://telegram.dog/durov?single"), chat("durov", None));
        assert_eq!(parse_link("https://durov.t.me"), chat("durov", None));
        assert_eq!(parse_link("https://durov.t.me/42"), chat("durov", Some(42)));
        assert_eq!(parse_link("https://t.me/s/durov"), chat("durov", None));
        assert_eq!(parse_link("https://t.me/s/durov/7"), chat("durov", Some(7)));
        assert_eq!(parse_link("HTTPS://T.ME/durov#top"), chat("durov", None));
    }

    #[test]
    fn message_links() {
        assert_eq!(parse_link("https://t.me/durov/123"), chat("durov", Some(123)));
        assert_eq!(parse_link("t.me/durov/123?single"), chat("durov", Some(123)));
        assert_eq!(parse_link("https://t.me/durov/123?comment=5"), chat("durov", Some(123)));
        assert_eq!(parse_link("https://t.me/somegroup/4/123"), chat("somegroup", Some(123)));
        assert_eq!(parse_link("https://t.me/c/1234567/89"), Some(TgLink::PrivatePost("https://t.me/c/1234567/89".into())));
        assert_eq!(parse_link("https://t.me/c/1234567/3/89"), Some(TgLink::PrivatePost("https://t.me/c/1234567/3/89".into())));
        assert_eq!(parse_link("https://t.me/durov/0"), None);
        assert_eq!(parse_link("https://t.me/durov/abc"), None);
        assert_eq!(parse_link("https://t.me/c/abc/1"), None);
    }

    #[test]
    fn invite_links() {
        let invite = |hash: &str| Some(TgLink::Invite(format!("https://t.me/+{hash}")));
        assert_eq!(parse_link("https://t.me/+AbC-d_123"), invite("AbC-d_123"));
        assert_eq!(parse_link("t.me/+AbCd"), invite("AbCd"));
        assert_eq!(parse_link("https://t.me/joinchat/AbCd123"), invite("AbCd123"));
        assert_eq!(parse_link("https://telegram.me/joinchat/AbCd123"), invite("AbCd123"));
        assert_eq!(parse_link("tg://join?invite=AbCd123"), invite("AbCd123"));
        // A phone number, not an invite.
        assert_eq!(parse_link("https://t.me/+15550104477"), None);
        assert_eq!(parse_link("https://t.me/joinchat/"), None);
        assert_eq!(parse_link("https://t.me/+"), None);
    }

    #[test]
    fn tg_scheme_links() {
        assert_eq!(parse_link("tg://resolve?domain=durov"), chat("durov", None));
        assert_eq!(parse_link("tg://resolve?domain=durov&post=12"), chat("durov", Some(12)));
        assert_eq!(parse_link("tg:resolve?domain=durov&post=12&single"), chat("durov", Some(12)));
        assert_eq!(parse_link("TG://RESOLVE?domain=Durov"), chat("Durov", None));
        assert_eq!(parse_link("tg://privatepost?channel=123&post=4"), Some(TgLink::PrivatePost("https://t.me/c/123/4".into())));
        assert_eq!(parse_link("tg://user?id=777"), Some(TgLink::User(777)));
        assert_eq!(parse_link("tg://openmessage?user_id=777"), Some(TgLink::User(777)));
        assert_eq!(parse_link("tg://resolve?domain=durov&post=x"), None);
        assert_eq!(parse_link("tg://user?id=abc"), None);
        assert_eq!(parse_link("tg://settings"), None);
    }

    #[test]
    fn everything_else_goes_to_the_browser() {
        for url in [
            "https://example.com/durov",
            "https://t.me",
            "https://t.me/",
            "https://t.me/addstickers/Animals",
            "https://t.me/share/url?url=x",
            "https://t.me/proxy?server=x",
            "https://t.me/somebot?start=abc",
            "https://t.me/somebot?startgroup=1",
            "tg://resolve?domain=somebot&start=abc",
            "https://t.me/durov/s/4",
            "https://t.me/somebot/app",
            "https://t.me/ab",
            "https://t.me/1abc",
            "https://nott.me/durov",
            "https://evil.com/t.me/durov",
            "mailto:durov@t.me",
            "ftp://t.me/durov",
            "",
        ] {
            assert_eq!(parse_link(url), None, "{url}");
        }
    }

    #[test]
    fn mention_query_at_the_caret() {
        assert_eq!(mention_query("@", 1), Some((0..1, "")));
        assert_eq!(mention_query("hi @ma", 6), Some((3..6, "ma")));
        // Only the part before the caret counts.
        assert_eq!(mention_query("hi @maya there", 5), Some((3..5, "m")));
        assert_eq!(mention_query("hi @maya there", 14), None);
        assert_eq!(mention_query("(@ing", 5), Some((1..5, "ing")));
        assert_eq!(mention_query("line\n@k", 7), Some((5..7, "k")));
        // E-mail addresses and finished mentions are left alone.
        assert_eq!(mention_query("mail me@example", 15), None);
        assert_eq!(mention_query("@maya ", 6), None);
        assert_eq!(mention_query("@@x", 3), None);
        assert_eq!(mention_query("no mention", 10), None);
        assert_eq!(mention_query("@x", 9), None);
    }

    #[test]
    fn mention_query_handles_non_ascii() {
        // "é" and "ö" are two bytes each, "😀" is four.
        let text = "héllo 😀 @Zoë";
        let caret = text.len();
        let (range, query) = mention_query(text, caret).unwrap();
        assert_eq!(query, "Zoë");
        assert_eq!(&text[range.clone()], "@Zoë");
        assert_eq!(range.start, "héllo 😀 ".len());
        // The same position in UTF-16 units, which is how Telegram counts.
        assert_eq!(utf16_offset(text, range.start), 9);
        // A caret inside a multi-byte character is rejected, not a panic.
        assert_eq!(mention_query(text, 2), None);
        assert_eq!(mention_query("привет @Ан", "привет @Ан".len()), Some((13.."привет @Ан".len(), "Ан")));
    }

    fn formatted(text: &str, entities: Value) -> Value {
        json!({"@type": "formattedText", "text": text, "entities": entities})
    }

    fn mention_entities(value: &Value) -> Vec<(i64, i64, i64)> {
        value["entities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"]["@type"] == "textEntityTypeMentionName")
            .map(|e| (e["offset"].as_i64().unwrap(), e["length"].as_i64().unwrap(), e["type"]["user_id"].as_i64().unwrap()))
            .collect()
    }

    fn pending(name: &str, user_id: i64, at: usize) -> PendingMention {
        PendingMention { name: name.into(), user_id, at }
    }

    /// Merge into text that needed no trimming or markdown parsing.
    fn merged_plain(text: &str, entities: Value, mentions: &[PendingMention]) -> Value {
        merge_mentions(formatted(text, entities), text, mentions)
    }

    #[test]
    fn merge_adds_mention_entities_in_utf16() {
        // The emoji is 2 UTF-16 units; "Amara" starts at unit 3 (byte 5).
        let merged = merged_plain("😀 Amara, see this", json!([]), &[pending("Amara", 6, 5)]);
        assert_eq!(mention_entities(&merged), vec![(3, 5, 6)]);
        assert_eq!(merged["text"], "😀 Amara, see this");
    }

    #[test]
    fn merge_keeps_markdown_entities_sorted() {
        let bold = json!({"@type": "textEntity", "offset": 10, "length": 4, "type": {"@type": "textEntityTypeBold"}});
        let merged = merged_plain("Zoë, look bold", json!([bold]), &[pending("Zoë", 9, 0)]);
        let kinds: Vec<&str> =
            merged["entities"].as_array().unwrap().iter().map(|e| e["type"]["@type"].as_str().unwrap()).collect();
        assert_eq!(kinds, vec!["textEntityTypeMentionName", "textEntityTypeBold"]);
        assert_eq!(mention_entities(&merged), vec![(0, 3, 9)]);
    }

    #[test]
    fn merge_binds_each_mention_to_its_own_occurrence() {
        let both = merged_plain("Sam and Sam", json!([]), &[pending("Sam", 2, 8), pending("Sam", 1, 0)]);
        assert_eq!(mention_entities(&both), vec![(0, 3, 1), (8, 3, 2)]);
        // "Sam" typed by hand, then Sam picked from the list: only the
        // picked one is a mention.
        let second = merged_plain("Sam said hi, Sam ", json!([]), &[pending("Sam", 7, 13)]);
        assert_eq!(mention_entities(&second), vec![(13, 3, 7)]);
        // Two mentions can't share one occurrence.
        let shared = merged_plain("Sam", json!([]), &[pending("Sam", 1, 0), pending("Sam", 2, 0)]);
        assert_eq!(mention_entities(&shared), vec![(0, 3, 1)]);
    }

    #[test]
    fn merge_follows_the_occurrence_through_trimming_and_markdown() {
        // Composer text with leading space and bold markers; the parsed text
        // has neither, and the picked name is still the second one.
        let raw = "  **Sam** said hi, Sam ";
        let bold = json!({"@type": "textEntity", "offset": 0, "length": 3, "type": {"@type": "textEntityTypeBold"}});
        let merged = merge_mentions(formatted("Sam said hi, Sam", json!([bold])), raw, &[pending("Sam", 7, 19)]);
        assert_eq!(mention_entities(&merged), vec![(13, 3, 7)]);
        // A name that only appears in a link target is gone after parsing:
        // the mention goes by position instead of by count.
        let raw = "[docs](https://Sam.example) for Sam ";
        let link = json!({"@type": "textEntity", "offset": 0, "length": 4, "type": {"@type": "textEntityTypeTextUrl", "url": "https://Sam.example"}});
        let merged = merge_mentions(formatted("docs for Sam", json!([link])), raw, &[pending("Sam", 7, 32)]);
        assert_eq!(mention_entities(&merged), vec![(9, 3, 7)]);
    }

    #[test]
    fn merge_skips_deleted_names_code_and_partial_words() {
        // The name is not where the mention says it is.
        let gone = merged_plain("never mind", json!([]), &[pending("Amara", 6, 0)]);
        assert!(mention_entities(&gone).is_empty());
        let moved = merged_plain("Sam said hi", json!([]), &[pending("Sam", 6, 4)]);
        assert!(mention_entities(&moved).is_empty());
        // Inside inline code it stays literal text.
        let code = json!({"@type": "textEntity", "offset": 0, "length": 5, "type": {"@type": "textEntityTypeCode"}});
        let literal = merged_plain("Amara", json!([code]), &[pending("Amara", 6, 0)]);
        assert!(mention_entities(&literal).is_empty());
        // Part of a longer word is not a mention; a whole word is.
        let partial = merged_plain("Samantha met Sam", json!([]), &[pending("Sam", 3, 0)]);
        assert!(mention_entities(&partial).is_empty());
        let whole = merged_plain("Samantha met Sam", json!([]), &[pending("Sam", 3, 13)]);
        assert_eq!(mention_entities(&whole), vec![(13, 3, 3)]);
        // Nothing to do leaves the text untouched.
        let same = formatted("plain", json!([]));
        assert_eq!(merge_mentions(same.clone(), "plain", &[]), same);
    }

    fn tracked(mentions: &[PendingMention], old: &str, new: &str) -> Vec<(i64, usize)> {
        let mut mentions = mentions.to_vec();
        track_mentions(&mut mentions, old, new);
        for mention in &mentions {
            assert!(new[mention.at..].starts_with(mention.name.as_str()), "{mention:?} is not at its name in {new:?}");
        }
        mentions.iter().map(|m| (m.user_id, m.at)).collect()
    }

    #[test]
    fn mentions_move_with_their_names() {
        let picked = [pending("Sam", 7, 13)];
        // Typing after, before and between leaves the mention on its name.
        assert_eq!(tracked(&picked, "Sam said hi, Sam ", "Sam said hi, Sam how"), vec![(7, 13)]);
        assert_eq!(tracked(&picked, "Sam said hi, Sam ", "So Sam said hi, Sam "), vec![(7, 16)]);
        assert_eq!(tracked(&picked, "Sam said hi, Sam ", "Sam hi, Sam "), vec![(7, 8)]);
        // Deleting the hand-typed name does not move the mention onto nothing.
        assert_eq!(tracked(&picked, "Sam said hi, Sam ", " said hi, Sam "), vec![(7, 10)]);
        // Non-ASCII text before it shifts by bytes.
        assert_eq!(tracked(&[pending("Zoë", 2, 3)], "hi Zoë ", "héé Zoë "), vec![(2, 6)]);
        assert_eq!(tracked(&[pending("Zoë", 2, 4)], "hé Zoë ", "hè Zoë "), vec![(2, 4)]);
        // Unchanged text and no mentions are no-ops.
        assert_eq!(tracked(&picked, "Sam said hi, Sam ", "Sam said hi, Sam "), vec![(7, 13)]);
        assert!(tracked(&[], "a", "b").is_empty());
    }

    #[test]
    fn deleting_or_breaking_the_name_drops_the_mention() {
        let picked = [pending("Sam", 7, 13)];
        // The picked name is deleted: the earlier "Sam" must not inherit it.
        assert!(tracked(&picked, "Sam said hi, Sam ", "Sam said hi,  ").is_empty());
        assert!(tracked(&picked, "Sam said hi, Sam ", "Sam said hi, ").is_empty());
        // Edited inside, or everything replaced.
        assert!(tracked(&picked, "Sam said hi, Sam ", "Sam said hi, Sm ").is_empty());
        assert!(tracked(&picked, "Sam said hi, Sam ", "").is_empty());
        assert!(tracked(&picked, "Sam said hi, Sam ", "something else entirely").is_empty());
        // And once dropped, sending binds nothing.
        let mut mentions = picked.to_vec();
        track_mentions(&mut mentions, "Sam said hi, Sam ", "Sam said hi,  ");
        let sent = merge_mentions(formatted("Sam said hi,", json!([])), "Sam said hi,  ", &mentions);
        assert!(mention_entities(&sent).is_empty());
    }

    #[test]
    fn an_ambiguous_edit_beside_the_name_keeps_the_mention() {
        // "Sam Sam ": removing the first "Sam " looks the same as removing
        // the second. The mention stays on the name that is left.
        assert_eq!(tracked(&[pending("Sam", 7, 4)], "Sam Sam ", "Sam "), vec![(7, 0)]);
        // Two mentions never end up on the same name.
        let two = [pending("Sam", 1, 0), pending("Sam", 2, 4)];
        assert_eq!(tracked(&two, "Sam Sam ", "Sam "), vec![(1, 0)]);
    }
}

pub fn history_search(chat: i64, topic: Option<i32>, query: &str, from: i64) -> Value {
    let mut request = json!({
        "@type": "searchChatMessages", "chat_id": chat, "query": query,
        "from_message_id": from, "offset": 0, "limit": 50,
    });
    if let Some(topic) = topic {
        request["topic_id"] = thread_topic(0, topic);
    }
    request
}

#[test]
fn history_search_scopes_pages_without_a_pinned_filter() {
    let request = history_search(-7, Some(42), "hello", 99);
    assert_eq!(request["topic_id"], thread_topic(0, 42));
    assert_eq!(request["from_message_id"], 99);
    assert_eq!(request["query"], "hello");
    assert!(request["filter"].is_null());
    assert!(history_search(7, None, "hello", 0)["topic_id"].is_null());
}

/// Results are newest first. One past the end requests the next page.
pub fn search_step(current: usize, count: usize, has_more: bool, older: bool) -> Option<usize> {
    if count == 0 {
        None
    } else if older {
        Some(if current + 1 < count || has_more { current + 1 } else { 0 })
    } else if current == 0 && !has_more {
        Some(count - 1)
    } else {
        Some(current.saturating_sub(1))
    }
}

#[test]
fn search_step_older_newer_and_single_match() {
    assert_eq!(search_step(0, 0, false, true), None);
    assert_eq!(search_step(0, 0, true, true), None);
    assert_eq!(search_step(0, 0, false, false), None);
    assert_eq!(search_step(0, 0, true, false), None);

    assert_eq!(search_step(0, 1, false, true), Some(0));
    assert_eq!(search_step(0, 1, false, false), Some(0));
    assert_eq!(search_step(0, 1, true, true), Some(1));
    assert_eq!(search_step(0, 1, true, false), Some(0));

    assert_eq!(search_step(0, 4, false, true), Some(1));
    assert_eq!(search_step(1, 4, true, true), Some(2));
    assert_eq!(search_step(2, 4, true, true), Some(3));
    assert_eq!(search_step(3, 4, true, true), Some(4));
    assert_eq!(search_step(3, 4, false, true), Some(0));

    assert_eq!(search_step(3, 4, false, false), Some(2));
    assert_eq!(search_step(2, 4, true, false), Some(1));
    assert_eq!(search_step(1, 4, true, false), Some(0));
    assert_eq!(search_step(0, 4, true, false), Some(0));
    assert_eq!(search_step(0, 4, false, false), Some(3));
}

/// A chat, or one forum topic in it.
pub type ForwardDest = (i64, Option<i32>);

/// `forwardMessages` flags. Removing the caption sends a copy, so the sender is hidden too.
pub fn forward_copy_flags(hide_sender: bool, remove_caption: bool) -> (bool, bool) {
    (hide_sender || remove_caption, remove_caption)
}

pub fn sorted_forward_ids(mut ids: Vec<i64>) -> Vec<i64> {
    ids.sort_unstable();
    ids.dedup();
    ids
}

pub fn toggle_dest(dests: &mut Vec<ForwardDest>, dest: ForwardDest) {
    match dests.iter().position(|d| *d == dest) {
        Some(ix) => {
            dests.remove(ix);
        }
        None => dests.push(dest),
    }
}

/// One message as it will be described in the review. `label` is the text or the media kind.
pub struct ForwardItem {
    pub sender: String,
    pub label: String,
    pub caption: String,
}

/// Sender is included only while the forward keeps it. A removed caption is not shown; the media label stays.
pub fn forward_line(item: &ForwardItem, hide_sender: bool, remove_caption: bool) -> String {
    let hide = hide_sender || remove_caption;
    let caption = if remove_caption { "" } else { item.caption.as_str() };
    let mut line = String::new();
    if !hide && !item.sender.is_empty() {
        line.push_str(&item.sender);
        line.push(':');
        line.push(' ');
    }
    line.push_str(&item.label);
    if !caption.is_empty() {
        if !item.label.is_empty() {
            line.push_str(", ");
        }
        line.push_str(caption);
    }
    line
}

pub fn remember_accepted(accepted: &mut Vec<(ForwardDest, Vec<i64>)>, dest: ForwardDest, ids: &[i64]) {
    if ids.is_empty() {
        return;
    }
    if let Some((_, have)) = accepted.iter_mut().find(|(have_dest, _)| *have_dest == dest) {
        for id in ids {
            if !have.contains(id) {
                have.push(*id);
            }
        }
    } else {
        accepted.push((dest, ids.to_vec()));
    }
}

/// Destinations that still have source ids Telegram has not accepted, in pick order.
pub fn pending_forward(dests: &[ForwardDest], ids: &[i64], accepted: &[(ForwardDest, Vec<i64>)]) -> Vec<(ForwardDest, Vec<i64>)> {
    dests
        .iter()
        .filter_map(|dest| {
            let done = accepted.iter().find(|(have, _)| have == dest).map(|(_, done)| done.as_slice()).unwrap_or(&[]);
            let left: Vec<i64> = ids.iter().copied().filter(|id| !done.contains(id)).collect();
            (!left.is_empty()).then_some((*dest, left))
        })
        .collect()
}

/// TDLib's `messages.messages` lines up with `requested`; a null entry was not forwarded.
/// The demo returns only the copies it created and never inserts nulls, so a shorter list
/// cannot be paired with ids and is not treated as success.
pub fn classify_forward(requested: &[i64], response: &Value) -> Option<(Vec<i64>, Vec<i64>)> {
    let rows = response["messages"].as_array()?;
    if rows.len() != requested.len() {
        return None;
    }
    let mut accepted = Vec::new();
    let mut failed = Vec::new();
    for (id, row) in requested.iter().zip(rows) {
        if row.is_object() {
            accepted.push(*id);
        } else {
            failed.push(*id);
        }
    }
    Some((accepted, failed))
}

pub fn forward_request(chat_id: i64, topic: Option<i32>, from_chat_id: i64, message_ids: &[i64], hide_sender: bool, remove_caption: bool) -> Value {
    let (send_copy, remove_caption) = forward_copy_flags(hide_sender, remove_caption);
    let mut request = json!({
        "@type": "forwardMessages",
        "chat_id": chat_id,
        "from_chat_id": from_chat_id,
        "message_ids": message_ids,
        "send_copy": send_copy,
        "remove_caption": remove_caption,
    });
    if let Some(topic) = topic {
        request["topic_id"] = thread_topic(0, topic);
    }
    request
}

#[test]
fn forward_hides_the_sender_when_the_caption_is_removed() {
    assert_eq!(forward_copy_flags(false, false), (false, false));
    assert_eq!(forward_copy_flags(true, false), (true, false));
    assert_eq!(forward_copy_flags(false, true), (true, true));
    assert_eq!(forward_copy_flags(true, true), (true, true));
}

#[test]
fn forward_ids_are_sorted_and_retries_skip_sent_destinations() {
    assert_eq!(sorted_forward_ids(vec![30, 10, 30, 20]), vec![10, 20, 30]);
    let mut dests = Vec::new();
    toggle_dest(&mut dests, (2, None));
    toggle_dest(&mut dests, (9, Some(4)));
    toggle_dest(&mut dests, (2, None));
    toggle_dest(&mut dests, (2, None));
    assert_eq!(dests, vec![(9, Some(4)), (2, None)]);
    let mut accepted = Vec::new();
    remember_accepted(&mut accepted, (9, Some(4)), &[10]);
    remember_accepted(&mut accepted, (9, Some(4)), &[10, 20]);
    assert_eq!(accepted, vec![((9, Some(4)), vec![10, 20])]);
    assert_eq!(pending_forward(&dests, &[10, 20, 30], &accepted), vec![((9, Some(4)), vec![30]), ((2, None), vec![10, 20, 30])]);
    let request = forward_request(2, None, 5, &[10, 20], false, true);
    assert_eq!(request["send_copy"], true);
    assert_eq!(request["remove_caption"], true);
    assert!(request["topic_id"].is_null());
    let topic = forward_request(9, Some(4), 5, &[10], true, false);
    assert_eq!(topic["topic_id"], thread_topic(0, 4));
    assert_eq!(topic["send_copy"], true);
    assert_eq!(topic["message_ids"], json!([10]));
}

#[test]
fn forward_preview_follows_the_toggles() {
    let photo = ForwardItem { sender: "Ada".into(), label: "Photo".into(), caption: "sunset".into() };
    assert_eq!(forward_line(&photo, false, false), "Ada: Photo, sunset");
    assert_eq!(forward_line(&photo, true, false), "Photo, sunset");
    assert_eq!(forward_line(&photo, false, true), "Photo");
    let text = ForwardItem { sender: "Ada".into(), label: "hello".into(), caption: String::new() };
    assert_eq!(forward_line(&text, false, true), "hello");
    assert_eq!(forward_line(&text, false, false), "Ada: hello");
}

#[test]
fn forward_result_keeps_only_aligned_messages() {
    let requested = [10, 20, 30];
    let partial = json!({"@type": "messages", "total_count": 3, "messages": [
        {"@type": "message", "id": 1}, null, {"@type": "message", "id": 3},
    ]});
    assert_eq!(classify_forward(&requested, &partial), Some((vec![10, 30], vec![20])));
    let demo_ok = json!({"@type": "messages", "total_count": 1, "messages": [{"@type": "message", "id": 9}]});
    assert_eq!(classify_forward(&[10], &demo_ok), Some((vec![10], vec![])));
    // Demo omits failures instead of leaving a null hole, so the ids cannot be retried safely.
    let demo_short = json!({"@type": "messages", "total_count": 1, "messages": [{"@type": "message", "id": 9}]});
    assert_eq!(classify_forward(&requested, &demo_short), None);
    assert_eq!(classify_forward(&requested, &json!({"@type": "messages"})), None);
}
