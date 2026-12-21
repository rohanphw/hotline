//! The pure side of stories: reading TDLib's story objects, the order of
//! the strip, moving through stories, timing, and the requests sent.

use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// How long a photo story stays up.
pub const PHOTO_SECONDS: f32 = 5.;
/// Taps shorter than this navigate; longer presses only pause.
pub const TAP: Duration = Duration::from_millis(220);
/// Hours a new story may stay up; 24 is what Telegram uses unless asked.
pub const PERIODS: [i32; 4] = [6, 12, 24, 48];
pub const DEFAULT_HOURS: i32 = 24;
/// Reactions offered when Telegram hasn't said which are available.
pub const FALLBACK_REACTIONS: [&str; 8] = ["❤️", "👍", "🔥", "😂", "😮", "😢", "🎉", "👏"];
/// The quick like on a story.
pub const HEART: &str = "❤️";

pub fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// TDLib sends 64-bit numbers as strings in some places.
pub fn int(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0)
}

fn flag(v: &Value) -> bool {
    v.as_bool().unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Lists and active stories
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoryList {
    Main,
    /// Stories of people the user hid from the main list.
    Archive,
}

impl StoryList {
    pub fn parse(v: &Value) -> Option<StoryList> {
        match st(&v["@type"]) {
            "storyListMain" => Some(StoryList::Main),
            "storyListArchive" => Some(StoryList::Archive),
            _ => None,
        }
    }

    pub fn to_json(self) -> Value {
        match self {
            StoryList::Main => json!({"@type": "storyListMain"}),
            StoryList::Archive => json!({"@type": "storyListArchive"}),
        }
    }
}

/// One poster's stories that are up right now (`chatActiveStories`).
#[derive(Clone, Debug, PartialEq)]
pub struct Active {
    pub chat_id: i64,
    pub list: Option<StoryList>,
    pub order: i64,
    pub max_read: i32,
    /// Oldest first.
    pub ids: Vec<i32>,
    pub can_archive: bool,
}

impl Active {
    pub fn parse(v: &Value) -> Active {
        let mut ids: Vec<i32> = v["stories"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| !flag(&s["is_live"]))
            .map(|s| int(&s["story_id"]) as i32)
            .filter(|id| *id != 0)
            .collect();
        ids.sort_unstable();
        ids.dedup();
        Active {
            chat_id: int(&v["chat_id"]),
            list: StoryList::parse(&v["list"]),
            order: int(&v["order"]),
            max_read: int(&v["max_read_story_id"]) as i32,
            ids,
            can_archive: flag(&v["can_be_archived"]),
        }
    }

    pub fn has_unread(&self) -> bool {
        self.ids.iter().any(|id| *id > self.max_read)
    }

    /// Whether "Hide/Show stories from …" may be offered: Telegram says if
    /// the stories can be archived; ones already in the Archive can always
    /// be brought back.
    pub fn can_toggle_hidden(&self) -> bool {
        self.can_archive || self.list == Some(StoryList::Archive)
    }

    /// Where watching starts: the first story not seen yet, else the first.
    pub fn first_unread(&self) -> usize {
        self.ids.iter().position(|id| *id > self.max_read).unwrap_or(0)
    }
}

/// Posters shown in a list's strip, in Telegram's order (by `order`, then
/// chat id, both descending). The user's own stories are not among them:
/// "My Story" always comes first on its own.
pub fn strip_order<'a>(actives: impl IntoIterator<Item = &'a Active>, list: StoryList, me: i64) -> Vec<i64> {
    let mut shown: Vec<(i64, i64)> = actives
        .into_iter()
        .filter(|a| a.list == Some(list) && a.order != 0 && !a.ids.is_empty() && a.chat_id != me)
        .map(|a| (a.order, a.chat_id))
        .collect();
    shown.sort_unstable_by(|a, b| b.cmp(a));
    shown.into_iter().map(|(_, chat)| chat).collect()
}

// ---------------------------------------------------------------------------
// One story
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Privacy {
    Everyone,
    Contacts,
    CloseFriends,
    Selected,
}

impl Privacy {
    pub const OFFERED: [Privacy; 3] = [Privacy::Everyone, Privacy::Contacts, Privacy::CloseFriends];

    pub fn parse(v: &Value) -> Privacy {
        match st(&v["@type"]) {
            "storyPrivacySettingsContacts" => Privacy::Contacts,
            "storyPrivacySettingsCloseFriends" => Privacy::CloseFriends,
            "storyPrivacySettingsSelectedUsers" => Privacy::Selected,
            _ => Privacy::Everyone,
        }
    }

    pub fn to_json(self, selected: &[i64]) -> Value {
        match self {
            Privacy::Everyone => json!({"@type": "storyPrivacySettingsEveryone", "except_user_ids": []}),
            Privacy::Contacts => json!({"@type": "storyPrivacySettingsContacts", "except_user_ids": []}),
            Privacy::CloseFriends => json!({"@type": "storyPrivacySettingsCloseFriends"}),
            Privacy::Selected => json!({"@type": "storyPrivacySettingsSelectedUsers", "user_ids": selected}),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Privacy::Everyone => "Everyone",
            Privacy::Contacts => "Contacts",
            Privacy::CloseFriends => "Close Friends",
            Privacy::Selected => "Selected people",
        }
    }
}

/// What a story shows, without the parts that need the file store.
#[derive(Clone, Debug, PartialEq)]
pub struct Facts {
    pub id: i32,
    pub poster: i64,
    pub date: i64,
    pub being_posted: bool,
    pub pinned: bool,
    pub can_reply: bool,
    pub can_forward: bool,
    pub can_delete: bool,
    pub can_pin: bool,
    pub can_see_viewers: bool,
    pub views: i32,
    pub reactions: i32,
    pub chosen: Option<String>,
    pub privacy: Privacy,
    /// Seconds a video plays; 0 for photos.
    pub video_seconds: f64,
    pub supported: bool,
}

impl Facts {
    pub fn parse(v: &Value) -> Facts {
        let content = &v["content"];
        let kind = st(&content["@type"]);
        Facts {
            id: int(&v["id"]) as i32,
            poster: int(&v["poster_chat_id"]),
            date: int(&v["date"]),
            being_posted: flag(&v["is_being_posted"]),
            pinned: flag(&v["is_posted_to_chat_page"]),
            can_reply: flag(&v["can_be_replied"]),
            can_forward: flag(&v["can_be_forwarded"]),
            can_delete: flag(&v["can_be_deleted"]),
            can_pin: flag(&v["can_toggle_is_posted_to_chat_page"]),
            can_see_viewers: flag(&v["can_get_interactions"]),
            views: int(&v["interaction_info"]["view_count"]) as i32,
            reactions: int(&v["interaction_info"]["reaction_count"]) as i32,
            chosen: emoji_of(&v["chosen_reaction_type"]),
            privacy: Privacy::parse(&v["privacy_settings"]),
            video_seconds: if kind == "storyContentVideo" { content["video"]["duration"].as_f64().unwrap_or(0.) } else { 0. },
            supported: matches!(kind, "storyContentPhoto" | "storyContentVideo"),
        }
    }
}

/// The story's picture or video recast as the message content the store
/// already knows how to read (files, thumbnails, caption entities). A photo
/// keeps only its largest size: a story fills the window.
pub fn as_message_content(story: &Value) -> Value {
    let content = &story["content"];
    let caption = if story["caption"].is_object() { story["caption"].clone() } else { json!({"text": ""}) };
    match st(&content["@type"]) {
        "storyContentPhoto" => {
            let photo = &content["photo"];
            let largest = photo["sizes"]
                .as_array()
                .into_iter()
                .flatten()
                .max_by_key(|s| int(&s["width"]) * int(&s["height"]))
                .cloned();
            json!({
                "@type": "messagePhoto",
                "photo": {"minithumbnail": photo["minithumbnail"], "sizes": largest.map(|s| vec![s]).unwrap_or_default()},
                "caption": caption,
            })
        }
        "storyContentVideo" => {
            let video = &content["video"];
            json!({
                "@type": "messageVideo",
                "video": {
                    "duration": video["duration"].as_f64().unwrap_or(0.).ceil() as i64,
                    "width": video["width"], "height": video["height"],
                    "minithumbnail": video["minithumbnail"], "thumbnail": video["thumbnail"],
                    "video": video["video"],
                },
                "caption": caption,
            })
        }
        _ => json!({"@type": "messageText", "text": caption}),
    }
}

pub fn emoji_of(reaction: &Value) -> Option<String> {
    (st(&reaction["@type"]) == "reactionTypeEmoji").then(|| st(&reaction["emoji"]).to_string()).filter(|e| !e.is_empty())
}

pub fn reaction_json(emoji: Option<&str>) -> Value {
    match emoji {
        Some(emoji) => json!({"@type": "reactionTypeEmoji", "emoji": emoji}),
        None => Value::Null,
    }
}

/// Plain emoji reactions from `availableReactions`, best first, no repeats.
pub fn emoji_reactions(v: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for group in ["top_reactions", "recent_reactions", "popular_reactions"] {
        for reaction in v[group].as_array().into_iter().flatten() {
            if let Some(emoji) = emoji_of(&reaction["type"]) {
                if !out.contains(&emoji) {
                    out.push(emoji);
                }
            }
        }
    }
    out
}

/// One person who saw the user's story.
#[derive(Clone, Debug, PartialEq)]
pub struct Viewer {
    pub user_id: i64,
    pub date: i64,
    pub reaction: Option<String>,
}

pub fn viewers(v: &Value) -> (i32, Vec<Viewer>) {
    let list = v["interactions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| st(&i["actor_id"]["@type"]) == "messageSenderUser")
        .map(|i| Viewer {
            user_id: int(&i["actor_id"]["user_id"]),
            date: int(&i["interaction_date"]),
            reaction: emoji_of(&i["type"]["chosen_reaction_type"]),
        })
        .collect();
    (int(&v["total_count"]) as i32, list)
}

// ---------------------------------------------------------------------------
// Moving through stories
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pos {
    pub poster: usize,
    pub story: usize,
}

/// The story after `at`: the next one of this poster, else the first one to
/// watch of the next poster that has any. None at the very end.
pub fn next(lengths: &[usize], starts: &[usize], at: Pos) -> Option<Pos> {
    if at.story + 1 < lengths.get(at.poster).copied().unwrap_or(0) {
        return Some(Pos { poster: at.poster, story: at.story + 1 });
    }
    next_poster(lengths, starts, at)
}

/// The story before `at`; from a poster's first story, the previous poster
/// from its start. None at the very beginning.
pub fn previous(lengths: &[usize], starts: &[usize], at: Pos) -> Option<Pos> {
    if at.story > 0 {
        return Some(Pos { poster: at.poster, story: at.story - 1 });
    }
    previous_poster(lengths, starts, at)
}

pub fn next_poster(lengths: &[usize], starts: &[usize], at: Pos) -> Option<Pos> {
    (at.poster + 1..lengths.len()).find(|p| lengths[*p] > 0).map(|poster| Pos { poster, story: start(lengths, starts, poster) })
}

pub fn previous_poster(lengths: &[usize], starts: &[usize], at: Pos) -> Option<Pos> {
    (0..at.poster.min(lengths.len())).rev().find(|p| lengths[*p] > 0).map(|poster| Pos { poster, story: start(lengths, starts, poster) })
}

fn start(lengths: &[usize], starts: &[usize], poster: usize) -> usize {
    starts.get(poster).copied().unwrap_or(0).min(lengths[poster].saturating_sub(1))
}

/// Where the viewer goes after a story it holds was deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterDelete {
    /// Still on the same story, which may now sit at another index.
    Stay(Pos),
    /// The story on screen was the one deleted: bring this one up instead.
    Show(Pos),
    /// Nothing is left to watch.
    Close,
}

/// The viewer was at `at` when story `removed` of `poster` was deleted;
/// `lengths` are the counts after the deletion. Also moves that poster's
/// start back if the deleted story came before it.
pub fn after_delete(lengths: &[usize], starts: &mut [usize], at: Pos, poster: usize, removed: usize) -> AfterDelete {
    if let Some(start) = starts.get_mut(poster) {
        if removed < *start {
            *start -= 1;
        }
    }
    if poster != at.poster || removed > at.story {
        return AfterDelete::Stay(at);
    }
    if removed < at.story {
        return AfterDelete::Stay(Pos { poster, story: at.story - 1 });
    }
    // The story on screen went: the one after it now holds its place.
    let length = lengths.get(poster).copied().unwrap_or(0);
    if at.story < length {
        return AfterDelete::Show(at);
    }
    match next(lengths, starts, Pos { poster, story: length.max(1) - 1 }) {
        Some(pos) => AfterDelete::Show(pos),
        None => AfterDelete::Close,
    }
}

/// How full each segment of the progress bar is.
pub fn segment_fill(ix: usize, current: usize, progress: f32) -> f32 {
    match ix.cmp(&current) {
        std::cmp::Ordering::Less => 1.,
        std::cmp::Ordering::Equal => progress.clamp(0., 1.),
        std::cmp::Ordering::Greater => 0.,
    }
}

/// A stopwatch that can be paused, for how long a story has been on screen.
#[derive(Clone, Copy, Debug, Default)]
pub struct Clock {
    since: Option<Instant>,
    banked: Duration,
}

impl Clock {
    pub fn set_running(&mut self, running: bool, now: Instant) {
        match (self.since, running) {
            (None, true) => self.since = Some(now),
            (Some(since), false) => {
                self.banked += now.saturating_duration_since(since);
                self.since = None;
            }
            _ => {}
        }
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        self.banked + self.since.map(|since| now.saturating_duration_since(since)).unwrap_or_default()
    }

    pub fn reset(&mut self) {
        *self = Clock::default();
    }
}

pub fn photo_progress(elapsed: Duration) -> f32 {
    (elapsed.as_secs_f32() / PHOTO_SECONDS).clamp(0., 1.)
}

// ---------------------------------------------------------------------------
// Posting
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Draft {
    pub path: String,
    pub video: bool,
    /// Seconds, for a video; 0 if not known.
    pub duration: f64,
    pub caption: Value,
    pub privacy: Privacy,
    pub hours: i32,
    pub on_profile: bool,
}

pub fn media_kind(path: &str) -> Option<bool> {
    let extension = path.rsplit('.').next().unwrap_or("").to_lowercase();
    match extension.as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "webp" => Some(false),
        "mp4" | "mov" | "m4v" => Some(true),
        _ => None,
    }
}

pub fn post_request(chat_id: i64, draft: &Draft) -> Value {
    let file = json!({"@type": "inputFileLocal", "path": draft.path});
    let content = if draft.video {
        json!({
            "@type": "inputStoryContentVideo", "video": file, "added_sticker_file_ids": [],
            "duration": draft.duration.max(0.), "cover_frame_timestamp": 0.0, "is_animation": false,
        })
    } else {
        json!({"@type": "inputStoryContentPhoto", "photo": file, "added_sticker_file_ids": []})
    };
    json!({
        "@type": "postStory", "chat_id": chat_id, "content": content, "areas": Value::Null,
        "caption": draft.caption, "music": Value::Null, "privacy_settings": draft.privacy.to_json(&[]),
        "album_ids": [], "active_period": draft.hours * 3600, "from_story_full_id": Value::Null,
        "is_posted_to_chat_page": draft.on_profile, "protect_content": false,
    })
}

/// Read `canPostStory`'s answer: how many more stories may be posted, or
/// why none can.
pub fn can_post(v: &Value) -> Result<i32, String> {
    match st(&v["@type"]) {
        "canPostStoryResultOk" => Ok(int(&v["story_count"]) as i32),
        _ => Err(refusal(v)),
    }
}

/// Explain a `CanPostStoryResult` that is not a yes.
pub fn refusal(v: &Value) -> String {
    let wait = || wait_label(int(&v["retry_after"]));
    match st(&v["@type"]) {
        "canPostStoryResultPremiumNeeded" => "Posting stories needs Telegram Premium on this account.".into(),
        "canPostStoryResultBoostNeeded" => "This channel needs more boosts before it can post stories.".into(),
        "canPostStoryResultActiveStoryLimitExceeded" => {
            "You have as many stories up as Telegram allows. Delete one or wait for one to expire.".into()
        }
        "canPostStoryResultWeeklyLimitExceeded" => format!("You have posted this week's limit of stories. Try again in {}.", wait()),
        "canPostStoryResultMonthlyLimitExceeded" => format!("You have posted this month's limit of stories. Try again in {}.", wait()),
        "canPostStoryResultLiveStoryIsActive" => "A live story is running. End it before posting another story.".into(),
        _ => "Stories can't be posted from this account right now.".into(),
    }
}

/// Why a post failed, from `updateStoryPostFailed`.
pub fn post_failure(v: &Value) -> String {
    if v["error_type"].is_object() {
        return refusal(&v["error_type"]);
    }
    match st(&v["error"]["message"]) {
        "" => "The story couldn't be posted.".into(),
        message if message.contains("PREMIUM") => "That story duration needs Telegram Premium.".into(),
        message if message.contains("DURATION") || message.contains("TOO_LONG") => {
            "Videos in stories can be up to 60 seconds long.".into()
        }
        message => format!("The story couldn't be posted: {}", crate::td::humanize_error(message)),
    }
}

/// Answer to a failed `postStory` request itself.
pub fn post_error(message: &str) -> String {
    post_failure(&json!({"error": {"message": message}}))
}

pub fn wait_label(seconds: i64) -> String {
    let seconds = seconds.max(60);
    let plural = |n: i64, unit: &str| format!("{n} {unit}{}", if n == 1 { "" } else { "s" });
    if seconds >= 2 * 86_400 {
        plural(seconds / 86_400, "day")
    } else if seconds >= 3600 {
        plural((seconds + 1800) / 3600, "hour")
    } else {
        plural(seconds / 60, "minute")
    }
}

/// "just now", "12m", "3h", or a day for anything older.
pub fn ago(date: i64, now: i64) -> String {
    let seconds = (now - date).max(0);
    if seconds < 60 {
        "just now".into()
    } else if seconds < 3600 {
        format!("{}m ago", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h ago", seconds / 3600)
    } else {
        format!("{}d ago", seconds / 86_400)
    }
}

// ---------------------------------------------------------------------------
// Other requests
// ---------------------------------------------------------------------------

pub fn reply_request(poster: i64, story: i32, text: Value) -> Value {
    json!({
        "@type": "sendMessage", "chat_id": poster,
        "reply_to": {"@type": "inputMessageReplyToStory", "story_poster_chat_id": poster, "story_id": story},
        "input_message_content": {"@type": "inputMessageText", "text": text, "clear_draft": false},
    })
}

/// Send a story into a chat; in a forum, into `topic`.
pub fn share_request(chat_id: i64, topic: Option<i32>, poster: i64, story: i32) -> Value {
    let mut request = json!({
        "@type": "sendMessage", "chat_id": chat_id,
        "input_message_content": {"@type": "inputMessageStory", "story_poster_chat_id": poster, "story_id": story},
    });
    if let Some(topic) = topic {
        request["topic_id"] = json!({"@type": "messageTopicForum", "forum_topic_id": topic});
    }
    request
}

pub fn link_request(username: &str, story: i32) -> Value {
    json!({
        "@type": "getInternalLink",
        "type": {"@type": "internalLinkTypeStory", "story_poster_username": username, "story_id": story},
        "is_http": true,
    })
}

pub fn reaction_request(poster: i64, story: i32, emoji: Option<&str>) -> Value {
    json!({
        "@type": "setStoryReaction", "story_poster_chat_id": poster, "story_id": story,
        "reaction_type": reaction_json(emoji), "update_recent_reactions": emoji.is_some(),
    })
}

pub fn viewers_request(story: i32) -> Value {
    json!({
        "@type": "getStoryInteractions", "story_id": story, "query": "", "only_contacts": false,
        "prefer_forwards": false, "prefer_with_reaction": true, "offset": "", "limit": 50,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active(chat: i64, list: Option<&str>, order: i64, max_read: i32, ids: &[i32]) -> Active {
        Active::parse(&json!({
            "chat_id": chat, "list": list.map(|l| json!({"@type": l})), "order": order.to_string(),
            "max_read_story_id": max_read,
            "stories": ids.iter().map(|id| json!({"story_id": id, "date": 1, "is_for_close_friends": false, "is_live": false})).collect::<Vec<_>>(),
        }))
    }

    #[test]
    fn active_stories_are_read_and_ordered() {
        let a = active(10, Some("storyListMain"), 5, 1, &[3, 1, 2]);
        assert_eq!(a.ids, vec![1, 2, 3]);
        assert_eq!(a.order, 5);
        assert!(a.has_unread());
        assert_eq!(a.first_unread(), 1);
        let seen = active(11, Some("storyListMain"), 9, 7, &[5, 7]);
        assert!(!seen.has_unread());
        assert_eq!(seen.first_unread(), 0);

        let me = active(1, Some("storyListMain"), 100, 0, &[1]);
        let hidden = active(12, Some("storyListArchive"), 50, 0, &[1]);
        let gone = active(13, None, 0, 0, &[]);
        let all = [a.clone(), seen.clone(), me, hidden, gone];
        assert_eq!(strip_order(&all, StoryList::Main, 1), vec![11, 10]);
        assert_eq!(strip_order(&all, StoryList::Archive, 1), vec![12]);
        // Equal order: the higher chat id first, as Telegram sorts.
        let tie = [active(20, Some("storyListMain"), 3, 0, &[1]), active(21, Some("storyListMain"), 3, 0, &[1])];
        assert_eq!(strip_order(&tie, StoryList::Main, 1), vec![21, 20]);
    }

    #[test]
    fn hiding_follows_can_be_archived() {
        let parse = |list: &str, can: bool| {
            Active::parse(&json!({"chat_id": 4, "list": {"@type": list}, "order": 1, "can_be_archived": can, "stories": [{"story_id": 1}]}))
        };
        assert!(parse("storyListMain", true).can_toggle_hidden());
        assert!(!parse("storyListMain", false).can_toggle_hidden());
        assert!(parse("storyListArchive", false).can_toggle_hidden());
    }

    #[test]
    fn live_stories_are_left_out() {
        let a = Active::parse(&json!({"chat_id": 4, "list": {"@type": "storyListMain"}, "order": 1, "stories": [
            {"story_id": 1, "is_live": true}, {"story_id": 2, "is_live": false}]}));
        assert_eq!(a.ids, vec![2]);
    }

    #[test]
    fn navigation_moves_across_posters() {
        let lengths = [2, 0, 3];
        let starts = [0, 0, 1];
        let at = |poster, story| Pos { poster, story };
        assert_eq!(next(&lengths, &starts, at(0, 0)), Some(at(0, 1)));
        // End of a poster: the next one with stories, from its first unread.
        assert_eq!(next(&lengths, &starts, at(0, 1)), Some(at(2, 1)));
        assert_eq!(next(&lengths, &starts, at(2, 2)), None);
        assert_eq!(previous(&lengths, &starts, at(2, 1)), Some(at(2, 0)));
        assert_eq!(previous(&lengths, &starts, at(2, 0)), Some(at(0, 0)));
        assert_eq!(previous(&lengths, &starts, at(0, 0)), None);
        assert_eq!(next_poster(&lengths, &starts, at(0, 0)), Some(at(2, 1)));
        assert_eq!(previous_poster(&lengths, &starts, at(2, 2)), Some(at(0, 0)));
        assert_eq!(next_poster(&lengths, &starts, at(2, 0)), None);
        // A start beyond the end (stories expired meanwhile) is clamped.
        assert_eq!(next_poster(&[1, 1], &[0, 5], at(0, 0)), Some(at(1, 0)));
    }

    #[test]
    fn deleting_a_story_keeps_the_viewer_on_track() {
        let at = |poster, story| Pos { poster, story };
        // Watching story 2 of poster 0; story 0 goes: still the same story,
        // now at index 1.
        let mut starts = [1, 0];
        assert_eq!(after_delete(&[3, 2], &mut starts, at(0, 2), 0, 0), AfterDelete::Stay(at(0, 1)));
        assert_eq!(starts, [0, 0]);
        // A later story, or one of another poster: nothing moves.
        let mut starts = [0, 0];
        assert_eq!(after_delete(&[3, 2], &mut starts, at(0, 1), 0, 2), AfterDelete::Stay(at(0, 1)));
        assert_eq!(after_delete(&[3, 1], &mut starts, at(0, 1), 1, 0), AfterDelete::Stay(at(0, 1)));
        // The story on screen: the next one takes its place.
        assert_eq!(after_delete(&[2, 2], &mut starts, at(0, 1), 0, 1), AfterDelete::Show(at(0, 1)));
        // It was the poster's last: on to the next poster.
        assert_eq!(after_delete(&[2, 2], &mut starts, at(0, 2), 0, 2), AfterDelete::Show(at(1, 0)));
        assert_eq!(after_delete(&[0, 2], &mut starts, at(0, 0), 0, 0), AfterDelete::Show(at(1, 0)));
        // And nothing after it: close.
        assert_eq!(after_delete(&[1, 0], &mut starts, at(0, 1), 0, 1), AfterDelete::Close);
        assert_eq!(after_delete(&[0], &mut [0], at(0, 0), 0, 0), AfterDelete::Close);
    }

    #[test]
    fn progress_bars_and_clock() {
        assert_eq!(segment_fill(0, 2, 0.5), 1.);
        assert_eq!(segment_fill(2, 2, 0.5), 0.5);
        assert_eq!(segment_fill(3, 2, 0.5), 0.);
        assert_eq!(segment_fill(2, 2, 3.), 1.);

        let t0 = Instant::now();
        let mut clock = Clock::default();
        assert_eq!(clock.elapsed(t0), Duration::ZERO);
        clock.set_running(true, t0);
        assert_eq!(clock.elapsed(t0 + Duration::from_secs(2)), Duration::from_secs(2));
        // Paused for three seconds: those don't count.
        clock.set_running(false, t0 + Duration::from_secs(2));
        assert_eq!(clock.elapsed(t0 + Duration::from_secs(5)), Duration::from_secs(2));
        clock.set_running(true, t0 + Duration::from_secs(5));
        clock.set_running(true, t0 + Duration::from_secs(6));
        assert_eq!(clock.elapsed(t0 + Duration::from_secs(6)), Duration::from_secs(3));
        assert_eq!(photo_progress(Duration::from_millis(2500)), 0.5);
        assert_eq!(photo_progress(Duration::from_secs(9)), 1.);
        clock.reset();
        assert_eq!(clock.elapsed(t0 + Duration::from_secs(9)), Duration::ZERO);
    }

    #[test]
    fn privacy_requests() {
        assert_eq!(Privacy::Everyone.to_json(&[]), json!({"@type": "storyPrivacySettingsEveryone", "except_user_ids": []}));
        assert_eq!(Privacy::Contacts.to_json(&[]), json!({"@type": "storyPrivacySettingsContacts", "except_user_ids": []}));
        assert_eq!(Privacy::CloseFriends.to_json(&[]), json!({"@type": "storyPrivacySettingsCloseFriends"}));
        assert_eq!(Privacy::Selected.to_json(&[4, 5]), json!({"@type": "storyPrivacySettingsSelectedUsers", "user_ids": [4, 5]}));
        for privacy in [Privacy::Everyone, Privacy::Contacts, Privacy::CloseFriends, Privacy::Selected] {
            assert_eq!(Privacy::parse(&privacy.to_json(&[])), privacy);
        }
    }

    #[test]
    fn post_request_shape() {
        let draft = Draft {
            path: "/tmp/a.jpg".into(),
            video: false,
            duration: 0.,
            caption: json!({"@type": "formattedText", "text": "hi"}),
            privacy: Privacy::Contacts,
            hours: 12,
            on_profile: true,
        };
        let request = post_request(1, &draft);
        assert_eq!(request["@type"], "postStory");
        assert_eq!(request["content"]["@type"], "inputStoryContentPhoto");
        assert_eq!(request["content"]["photo"]["path"], "/tmp/a.jpg");
        assert_eq!(request["active_period"], 43_200);
        assert!(request["areas"].is_null() && request["from_story_full_id"].is_null());
        assert_eq!(request["privacy_settings"]["@type"], "storyPrivacySettingsContacts");
        assert_eq!(request["is_posted_to_chat_page"], true);

        let video = post_request(1, &Draft { path: "/tmp/b.MOV".into(), video: true, duration: 7.5, ..draft });
        assert_eq!(video["content"]["@type"], "inputStoryContentVideo");
        assert_eq!(video["content"]["duration"], 7.5);
        assert_eq!(media_kind("/x/y.MOV"), Some(true));
        assert_eq!(media_kind("/x/y.heic"), Some(false));
        assert_eq!(media_kind("/x/y.pdf"), None);
    }

    #[test]
    fn can_post_answers_are_explained() {
        assert_eq!(can_post(&json!({"@type": "canPostStoryResultOk", "story_count": 3})), Ok(3));
        let why = |kind: &str| can_post(&json!({"@type": kind, "retry_after": 7200})).unwrap_err();
        assert!(why("canPostStoryResultPremiumNeeded").contains("Premium"));
        assert!(why("canPostStoryResultBoostNeeded").contains("boosts"));
        assert!(why("canPostStoryResultActiveStoryLimitExceeded").contains("Delete one"));
        assert!(why("canPostStoryResultWeeklyLimitExceeded").contains("2 hours"));
        assert!(why("canPostStoryResultMonthlyLimitExceeded").contains("month"));
        assert!(why("canPostStoryResultLiveStoryIsActive").contains("live"));
        assert_eq!(wait_label(3 * 86_400), "3 days");
        assert_eq!(wait_label(90), "1 minute");
        assert!(post_failure(&json!({"error_type": {"@type": "canPostStoryResultPremiumNeeded"}})).contains("Premium"));
        assert!(post_error("PREMIUM_ACCOUNT_REQUIRED").contains("Premium"));
        assert!(post_error("STORY_VIDEO_TOO_LONG").contains("60 seconds"));
    }

    #[test]
    fn story_content_is_read() {
        let photo = json!({
            "@type": "story", "id": 4, "poster_chat_id": 10, "date": 100, "can_be_replied": true,
            "is_posted_to_chat_page": true, "interaction_info": {"view_count": 12, "reaction_count": 3},
            "chosen_reaction_type": {"@type": "reactionTypeEmoji", "emoji": "🔥"},
            "privacy_settings": {"@type": "storyPrivacySettingsContacts"},
            "content": {"@type": "storyContentPhoto", "photo": {"sizes": [
                {"type": "m", "width": 320, "height": 568, "photo": {"id": 1}},
                {"type": "y", "width": 720, "height": 1280, "photo": {"id": 2}},
                {"type": "x", "width": 540, "height": 960, "photo": {"id": 3}},
            ]}},
            "caption": {"text": "Sunset", "entities": []},
        });
        let facts = Facts::parse(&photo);
        assert_eq!((facts.id, facts.poster, facts.views, facts.reactions), (4, 10, 12, 3));
        assert!(facts.can_reply && facts.pinned && facts.supported && !facts.can_delete);
        assert_eq!(facts.chosen.as_deref(), Some("🔥"));
        assert_eq!(facts.privacy, Privacy::Contacts);
        let content = as_message_content(&photo);
        assert_eq!(content["@type"], "messagePhoto");
        assert_eq!(content["photo"]["sizes"].as_array().map(Vec::len), Some(1));
        assert_eq!(content["photo"]["sizes"][0]["photo"]["id"], 2);
        assert_eq!(content["caption"]["text"], "Sunset");

        let video = json!({"id": 5, "content": {"@type": "storyContentVideo", "video": {
            "duration": 6.4, "width": 720, "height": 1280, "video": {"id": 9}}}});
        let facts = Facts::parse(&video);
        assert_eq!(facts.video_seconds, 6.4);
        let content = as_message_content(&video);
        assert_eq!(content["@type"], "messageVideo");
        assert_eq!(content["video"]["duration"], 7);
        assert_eq!(content["video"]["video"]["id"], 9);
        assert_eq!(content["caption"]["text"], "");

        let live = Facts::parse(&json!({"id": 6, "content": {"@type": "storyContentLive"}}));
        assert!(!live.supported);
    }

    #[test]
    fn reactions_and_viewers() {
        let available = json!({
            "top_reactions": [{"type": {"@type": "reactionTypeEmoji", "emoji": "❤️"}}, {"type": {"@type": "reactionTypeCustomEmoji", "custom_emoji_id": "5"}}],
            "recent_reactions": [{"type": {"@type": "reactionTypeEmoji", "emoji": "🔥"}}],
            "popular_reactions": [{"type": {"@type": "reactionTypeEmoji", "emoji": "❤️"}}, {"type": {"@type": "reactionTypeEmoji", "emoji": "👍"}}],
        });
        assert_eq!(emoji_reactions(&available), vec!["❤️", "🔥", "👍"]);
        assert_eq!(reaction_request(10, 4, Some("🔥"))["reaction_type"]["emoji"], "🔥");
        assert!(reaction_request(10, 4, None)["reaction_type"].is_null());

        let (total, list) = viewers(&json!({"total_count": 2, "interactions": [
            {"actor_id": {"@type": "messageSenderUser", "user_id": 2}, "interaction_date": 50,
             "type": {"@type": "storyInteractionTypeView", "chosen_reaction_type": {"@type": "reactionTypeEmoji", "emoji": "👍"}}},
            {"actor_id": {"@type": "messageSenderUser", "user_id": 3}, "interaction_date": 40,
             "type": {"@type": "storyInteractionTypeView"}},
            {"actor_id": {"@type": "messageSenderChat", "chat_id": 30}, "interaction_date": 30, "type": {"@type": "storyInteractionTypeRepost"}},
        ]}));
        assert_eq!(total, 2);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0], Viewer { user_id: 2, date: 50, reaction: Some("👍".into()) });
        assert_eq!(list[1].reaction, None);
    }

    #[test]
    fn message_requests() {
        let reply = reply_request(10, 4, json!({"text": "nice"}));
        assert_eq!(reply["reply_to"]["@type"], "inputMessageReplyToStory");
        assert_eq!(reply["reply_to"]["story_id"], 4);
        assert_eq!(reply["chat_id"], 10);
        let share = share_request(40, None, 10, 4);
        assert_eq!(share["input_message_content"]["@type"], "inputMessageStory");
        assert_eq!(share["input_message_content"]["story_poster_chat_id"], 10);
        assert!(share.get("topic_id").is_none());
        let into_topic = share_request(-100, Some(7), 10, 4);
        assert_eq!(into_topic["topic_id"], json!({"@type": "messageTopicForum", "forum_topic_id": 7}));
        assert_eq!(link_request("maya", 4)["type"]["story_poster_username"], "maya");
        assert_eq!(ago(1000, 1030), "just now");
        assert_eq!(ago(1000, 1000 + 7200), "2h ago");
    }
}
