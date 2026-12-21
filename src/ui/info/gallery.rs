//! Shared media for one chat: photos, videos, files, links, music and voice.
//!
//! Pages come from `searchChatMessages`, so they include history the open
//! conversation has not loaded. A chosen day is one `getChatMessageByDate`
//! at the inclusive local end: a 404 or an earlier message is an empty day,
//! and a message inside the day anchors the filtered search.

use std::sync::Arc;

use gpui::SharedString;
use serde_json::{Value, json};

use super::model;

/// How many messages one page asks for. TDLib rejects a limit above 100.
pub(super) const PAGE: i32 = 48;

/// Photos and videos share a grid; the other four are rows.
pub(super) const GRID: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MediaKind {
    Photos,
    Videos,
    Files,
    Links,
    Music,
    Voice,
}

pub(super) const KINDS: [MediaKind; 6] = [
    MediaKind::Photos,
    MediaKind::Videos,
    MediaKind::Files,
    MediaKind::Links,
    MediaKind::Music,
    MediaKind::Voice,
];

impl MediaKind {
    pub(super) fn label(self) -> &'static str {
        match self {
            MediaKind::Photos => "Photos",
            MediaKind::Videos => "Videos",
            MediaKind::Files => "Files",
            MediaKind::Links => "Links",
            MediaKind::Music => "Music",
            MediaKind::Voice => "Voice",
        }
    }

    pub(super) fn empty(self) -> &'static str {
        match self {
            MediaKind::Photos => "No photos",
            MediaKind::Videos => "No videos",
            MediaKind::Files => "No files",
            MediaKind::Links => "No links",
            MediaKind::Music => "No music",
            MediaKind::Voice => "No voice messages",
        }
    }

    pub(super) fn glyph(self) -> &'static str {
        match self {
            MediaKind::Photos => crate::ui::widgets::ic::IMAGE,
            MediaKind::Videos => crate::ui::widgets::ic::VIDEO,
            MediaKind::Files => crate::ui::widgets::ic::FILE,
            MediaKind::Links => crate::ui::widgets::ic::LINK,
            MediaKind::Music => crate::ui::widgets::ic::MUSIC,
            MediaKind::Voice => crate::ui::widgets::ic::MIC,
        }
    }

    pub(super) fn grid(self) -> bool {
        matches!(self, MediaKind::Photos | MediaKind::Videos)
    }

    /// `SearchMessagesFilter` constructor installed with this TDLib.
    fn filter_name(self) -> &'static str {
        match self {
            MediaKind::Photos => "searchMessagesFilterPhoto",
            MediaKind::Videos => "searchMessagesFilterVideo",
            MediaKind::Files => "searchMessagesFilterDocument",
            MediaKind::Links => "searchMessagesFilterUrl",
            MediaKind::Music => "searchMessagesFilterAudio",
            MediaKind::Voice => "searchMessagesFilterVoiceNote",
        }
    }
}

fn page_limit(limit: i32) -> i32 {
    limit.clamp(1, 100)
}

fn with_topic(request: &mut Value, topic: Option<i32>) {
    if let Some(topic) = topic {
        request["topic_id"] = json!({"@type": "messageTopicForum", "forum_topic_id": topic});
    }
}

pub(super) fn search_request(chat_id: i64, topic: Option<i32>, kind: MediaKind, from_message_id: i64) -> Value {
    let mut request = json!({
        "@type": "searchChatMessages",
        "chat_id": chat_id,
        "query": "",
        "sender_id": null,
        "from_message_id": from_message_id,
        "offset": 0,
        "limit": page_limit(PAGE),
        "filter": {"@type": kind.filter_name()},
    });
    with_topic(&mut request, topic);
    request
}

/// Last message in the chat on or before the inclusive local end of a day.
pub(super) fn message_by_date(chat_id: i64, end: i32) -> Value {
    json!({"@type": "getChatMessageByDate", "chat_id": chat_id, "date": end})
}

/// A day with no message is a 404, the same as inline search.
pub(super) fn date_missing(code: i64) -> bool {
    code == 404
}

/// The anchor is usable only when that message sits inside the inclusive day.
/// Anything earlier (or missing) means the day has nothing to open.
pub(super) fn anchor_for_day(id: i64, date: i64, start: i32, end: i32) -> Option<i64> {
    (id != 0 && date >= i64::from(start) && date <= i64::from(end)).then_some(id)
}

#[derive(Clone, Debug)]
pub(super) struct MediaItem {
    pub(super) message_id: i64,
    pub(super) date: i64,
    pub(super) title: SharedString,
    pub(super) detail: SharedString,
    pub(super) url: SharedString,
    pub(super) thumb: i32,
    pub(super) mini: Option<Arc<gpui::Image>>,
    pub(super) duration: i32,
    pub(super) size: i64,
}

#[derive(Clone, Debug)]
pub(super) struct Found {
    pub(super) total: i32,
    pub(super) items: Vec<MediaItem>,
    pub(super) next_from: i64,
}

/// Next TDLib call. `seq` is the session generation that must still match.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Follow {
    Search(i64),
    /// `getChatMessageByDate` for this inclusive local end.
    Date(i32),
}

pub(super) enum DateReply {
    Missing,
    Failed(SharedString),
    Message { id: i64, date: i64 },
}

pub(super) struct Session {
    pub(super) chat_id: i64,
    pub(super) topic: Option<i32>,
    pub(super) kind: MediaKind,
    pub(super) items: Vec<MediaItem>,
    pub(super) total: i32,
    pub(super) loading: bool,
    pub(super) done: bool,
    pub(super) error: Option<SharedString>,
    /// Inclusive local Unix seconds, when a day is selected.
    pub(super) range: Option<(i64, i64)>,
    pub(super) range_empty: bool,
    pub(super) pending_range: bool,
    pub(super) search_token: u64,
    anchor: i64,
    next_from: i64,
}

impl Session {
    pub(super) fn new(chat_id: i64, topic: Option<i32>) -> Session {
        Session {
            chat_id,
            topic,
            kind: MediaKind::Photos,
            items: Vec::new(),
            total: 0,
            loading: false,
            done: false,
            error: None,
            range: None,
            range_empty: false,
            pending_range: false,
            search_token: 0,
            anchor: 0,
            next_from: 0,
        }
    }

    /// First pages for a chat that was just opened.
    pub(super) fn open(&mut self) -> Option<Follow> {
        self.invalidate();
        self.after_scope_change()
    }

    pub(super) fn change_kind(&mut self, kind: MediaKind) -> Option<Follow> {
        if self.kind == kind {
            return None;
        }
        self.kind = kind;
        self.invalidate();
        self.after_scope_change()
    }

    pub(super) fn change_topic(&mut self, topic: Option<i32>) -> Option<Follow> {
        if self.topic == topic {
            return None;
        }
        self.topic = topic;
        self.invalidate();
        self.after_scope_change()
    }

    /// One date lookup at the inclusive local end. The same day is not asked again.
    pub(super) fn choose_range(&mut self, start: i32, end: i32) -> Option<Follow> {
        let (start, end) = ordered(start, end);
        if self.range == Some((start, end)) && self.error.is_none() && !self.pending_range {
            return None;
        }
        self.arm_date(start, end)
    }

    pub(super) fn clear_range(&mut self) -> Option<Follow> {
        if self.range.is_none() && !self.pending_range {
            return None;
        }
        self.range = None;
        self.pending_range = false;
        self.range_empty = false;
        self.items.clear();
        self.error = None;
        self.total = 0;
        Some(self.begin_search(0))
    }

    pub(super) fn retry(&mut self) -> Option<Follow> {
        if self.error.is_none() {
            return None;
        }
        self.error = None;
        if let Some((start, end)) = self.range.filter(|_| self.items.is_empty()) {
            return self.arm_date(start, end);
        }
        if self.items.is_empty() {
            self.done = false;
            return Some(self.begin_search(0));
        }
        if self.next_from != 0 {
            self.search_token += 1;
            self.loading = true;
            self.done = false;
            return Some(Follow::Search(self.next_from));
        }
        None
    }

    /// Next page while the user is still on this filter. `None` when a page
    /// is already in flight, the filter changed, or history is exhausted.
    pub(super) fn more(&mut self) -> Option<i64> {
        if self.loading || self.done || self.error.is_some() || self.pending_range || self.next_from == 0 {
            return None;
        }
        self.loading = true;
        Some(self.next_from)
    }

    pub(super) fn ingest_search(&mut self, token: u64, from: i64, found: Found) -> Option<Follow> {
        if token != self.search_token {
            return None;
        }
        self.loading = false;
        self.pending_range = false;
        self.error = None;
        let empty_page = found.items.is_empty();
        let (kept, past) = match self.range {
            Some((start, end)) => clip_range(&found.items, start, end),
            None => (found.items.clone(), false),
        };
        if from == self.anchor {
            self.items = kept;
        } else {
            append_items(&mut self.items, kept);
        }
        self.total = found.total;
        let stalled = found.next_from == 0 || (from != 0 && found.next_from >= from);
        if past || stalled || empty_page {
            self.done = true;
            self.next_from = 0;
            if self.items.is_empty() && self.range.is_some() {
                self.range_empty = true;
            }
            return None;
        }
        self.next_from = found.next_from;
        self.done = false;
        // The page was entirely newer than the chosen day: keep walking
        // instead of showing an empty day that still has older matches.
        if self.range.is_some() && self.items.is_empty() {
            self.loading = true;
            return Some(Follow::Search(found.next_from));
        }
        None
    }

    /// `token` is the generation that asked for this day. A 404 or a message
    /// from before the day is empty. A message inside the day starts search.
    pub(super) fn ingest_date(&mut self, token: u64, reply: DateReply) -> Option<Follow> {
        if token != self.search_token {
            return None;
        }
        match reply {
            DateReply::Missing => {
                self.mark_range_empty();
                None
            }
            DateReply::Failed(message) => {
                self.pending_range = false;
                self.loading = false;
                self.done = true;
                self.error = Some(message);
                None
            }
            DateReply::Message { id, date } => {
                let Some((start, end)) = self.range else {
                    return None;
                };
                let (Ok(start), Ok(end)) = (i32::try_from(start), i32::try_from(end)) else {
                    self.mark_range_empty();
                    return None;
                };
                match anchor_for_day(id, date, start, end) {
                    Some(anchor) => Some(self.begin_search(anchor)),
                    None => {
                        self.mark_range_empty();
                        None
                    }
                }
            }
        }
    }

    pub(super) fn fail_search(&mut self, token: u64, message: impl Into<SharedString>) {
        if token != self.search_token {
            return;
        }
        self.loading = false;
        self.pending_range = false;
        self.done = true;
        self.error = Some(message.into());
    }

    /// Drop messages Telegram deleted. They can no longer be opened.
    pub(super) fn forget(&mut self, ids: &[i64]) -> bool {
        let before = self.items.len();
        self.items.retain(|item| !ids.contains(&item.message_id));
        let changed = self.items.len() != before;
        if changed && self.items.is_empty() && self.done && self.range.is_some() {
            self.range_empty = true;
        }
        changed
    }

    fn invalidate(&mut self) {
        self.search_token += 1;
        self.items.clear();
        self.loading = false;
        self.done = false;
        self.error = None;
        self.range_empty = false;
        self.total = 0;
        self.next_from = 0;
        self.anchor = 0;
        self.pending_range = self.range.is_some();
    }

    fn after_scope_change(&mut self) -> Option<Follow> {
        if let Some((start, end)) = self.range {
            self.arm_date(start, end)
        } else {
            Some(self.begin_search(0))
        }
    }

    /// Ask for the message at `end`. Bumps the generation so the previous page dies.
    fn arm_date(&mut self, start: i64, end: i64) -> Option<Follow> {
        let Ok(end_secs) = i32::try_from(end) else {
            self.range = Some((start, end));
            self.mark_range_empty();
            return None;
        };
        self.search_token += 1;
        self.items.clear();
        self.total = 0;
        self.error = None;
        self.range = Some((start, end));
        self.range_empty = false;
        self.pending_range = true;
        self.loading = true;
        self.done = false;
        self.anchor = 0;
        self.next_from = 0;
        Some(Follow::Date(end_secs))
    }

    fn begin_search(&mut self, from: i64) -> Follow {
        self.search_token += 1;
        self.anchor = from;
        self.next_from = from;
        self.loading = true;
        self.done = false;
        self.range_empty = false;
        self.pending_range = false;
        self.error = None;
        Follow::Search(from)
    }

    fn mark_range_empty(&mut self) {
        self.pending_range = false;
        self.range_empty = true;
        self.loading = false;
        self.done = true;
        self.items.clear();
        self.next_from = 0;
        self.error = None;
    }
}

fn ordered(start: i32, end: i32) -> (i64, i64) {
    let (mut start, mut end) = (i64::from(start), i64::from(end));
    if end < start {
        std::mem::swap(&mut start, &mut end);
    }
    (start, end)
}

/// Newest-first items. `past` once a message is older than `start`.
fn clip_range(items: &[MediaItem], start: i64, end: i64) -> (Vec<MediaItem>, bool) {
    let mut kept = Vec::new();
    for item in items {
        if item.date > end {
            continue;
        }
        if item.date < start {
            return (kept, true);
        }
        kept.push(item.clone());
    }
    (kept, false)
}

fn append_items(items: &mut Vec<MediaItem>, page: Vec<MediaItem>) {
    for item in page {
        if items.iter().all(|have| have.message_id != item.message_id) {
            items.push(item);
        }
    }
}

pub(super) fn parse_found(value: &Value, kind: MediaKind) -> Found {
    let items = value["messages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|message| parse_item(message, kind))
        .collect();
    Found { total: model::int(&value["total_count"]) as i32, items, next_from: model::int(&value["next_from_message_id"]) }
}

/// Files a thumbnail belongs to, so the store can download the small picture.
pub(super) fn each_file(message: &Value, kind: MediaKind, mut note: impl FnMut(&Value)) {
    if let Some(file) = thumb_file(&message["content"], kind) {
        note(file);
    }
}

pub(super) fn row_text(kind: MediaKind, item: &MediaItem) -> (SharedString, SharedString) {
    match kind {
        MediaKind::Files => {
            let detail = format!("{} · {}", crate::util::file_size(item.size), crate::util::day_label(item.date));
            (item.title.clone(), detail.into())
        }
        MediaKind::Music => {
            let time = crate::util::duration(item.duration);
            let detail = if item.detail.is_empty() { time } else { format!("{} · {time}", item.detail) };
            (item.title.clone(), detail.into())
        }
        MediaKind::Voice => {
            let time = crate::util::duration(item.duration);
            let detail = if item.detail.is_empty() { time } else { format!("{time} · {}", item.detail) };
            ("Voice message".into(), detail.into())
        }
        MediaKind::Links => (item.title.clone(), item.url.clone()),
        MediaKind::Photos | MediaKind::Videos => (item.title.clone(), item.detail.clone()),
    }
}

fn parse_item(message: &Value, kind: MediaKind) -> Option<MediaItem> {
    if message.is_null() {
        return None;
    }
    let message_id = model::int(&message["id"]);
    if message_id == 0 {
        return None;
    }
    let content = &message["content"];
    let described = describe(content, kind);
    let file = thumb_file(content, kind);
    Some(MediaItem {
        message_id,
        date: model::int(&message["date"]),
        title: described.title,
        detail: described.detail,
        url: described.url,
        thumb: file.map(|file| model::int(&file["id"]) as i32).unwrap_or(0),
        mini: mini_image(mini_data(content, kind)),
        duration: described.duration,
        size: described.size,
    })
}

struct Described {
    title: SharedString,
    detail: SharedString,
    url: SharedString,
    duration: i32,
    size: i64,
}

fn describe(content: &Value, kind: MediaKind) -> Described {
    let caption = model::text(&content["caption"]["text"]);
    let mut out = Described {
        title: SharedString::default(),
        detail: SharedString::default(),
        url: SharedString::default(),
        duration: 0,
        size: 0,
    };
    match kind {
        MediaKind::Photos => out.detail = one_line(caption),
        MediaKind::Videos => {
            out.duration = model::int(&content["video"]["duration"]) as i32;
            out.detail = one_line(caption);
        }
        MediaKind::Files => {
            let name = model::text(&content["document"]["file_name"]);
            out.title = if name.is_empty() { "File".into() } else { name.to_string().into() };
            let file = &content["document"]["document"];
            out.size = model::int(&file["size"]).max(model::int(&file["expected_size"]));
        }
        MediaKind::Links => {
            let (title, url) = link_of(content);
            out.title = title;
            out.url = url;
        }
        MediaKind::Music => {
            let audio = &content["audio"];
            let title = model::text(&audio["title"]);
            let file_name = model::text(&audio["file_name"]);
            out.title = if !title.is_empty() {
                title.to_string().into()
            } else if !file_name.is_empty() {
                file_name.to_string().into()
            } else {
                "Audio".into()
            };
            out.detail = model::text(&audio["performer"]).to_string().into();
            out.duration = model::int(&audio["duration"]) as i32;
        }
        MediaKind::Voice => {
            let note = &content["voice_note"];
            out.duration = model::int(&note["duration"]) as i32;
            let spoken = model::text(&note["speech_recognition_result"]["text"]);
            let text = if spoken.is_empty() { caption } else { spoken };
            out.detail = one_line(text);
        }
    }
    out
}

fn link_of(content: &Value) -> (SharedString, SharedString) {
    let preview = &content["link_preview"];
    let url = model::text(&preview["url"]);
    if !url.is_empty() {
        let title = model::text(&preview["title"]);
        let title = if title.is_empty() { host(url).to_string() } else { title.to_string() };
        return (title.into(), url.to_string().into());
    }
    let text = &content["text"];
    let body = model::text(&text["text"]);
    for entity in text["entities"].as_array().into_iter().flatten() {
        let offset = model::int(&entity["offset"]);
        let length = model::int(&entity["length"]);
        match model::text(&entity["type"]["@type"]) {
            "textEntityTypeTextUrl" => {
                let url = model::text(&entity["type"]["url"]);
                if url.is_empty() {
                    continue;
                }
                let label = utf16_slice(body, offset, length);
                let title = if label.is_empty() { host(url).to_string() } else { label };
                return (title.into(), url.to_string().into());
            }
            "textEntityTypeUrl" => {
                let slice = utf16_slice(body, offset, length);
                if slice.is_empty() {
                    continue;
                }
                let url = if slice.contains("://") { slice } else { format!("https://{slice}") };
                return (host(&url).to_string().into(), url.into());
            }
            _ => {}
        }
    }
    ("Link".into(), SharedString::default())
}

fn host(url: &str) -> &str {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host)
}

fn utf16_slice(text: &str, offset: i64, length: i64) -> String {
    if offset < 0 || length <= 0 {
        return String::new();
    }
    let end_at = offset + length;
    let mut units = 0i64;
    let mut start = None;
    for (byte, ch) in text.char_indices() {
        if start.is_none() && units >= offset {
            start = Some(byte);
        }
        units += ch.len_utf16() as i64;
        if start.is_some() && units >= end_at {
            return text[start.unwrap_or(0)..byte + ch.len_utf8()].to_string();
        }
    }
    start.map(|start| text[start..].to_string()).unwrap_or_default()
}

fn one_line(text: &str) -> SharedString {
    let mut out = String::new();
    for ch in text.chars().take(80) {
        if out.len() >= 80 {
            break;
        }
        out.push(if ch == '\n' || ch == '\r' { ' ' } else { ch });
    }
    out.into()
}

fn thumb_file<'a>(content: &'a Value, kind: MediaKind) -> Option<&'a Value> {
    match kind {
        MediaKind::Photos => photo_file(&content["photo"]),
        MediaKind::Videos => raster_file(&content["video"]["thumbnail"]),
        MediaKind::Music => raster_file(&content["audio"]["album_cover_thumbnail"]),
        MediaKind::Links => photo_file(&content["link_preview"]["type"]["photo"])
            .or_else(|| raster_file(&content["link_preview"]["type"]["thumbnail"])),
        MediaKind::Files | MediaKind::Voice => None,
    }
}

fn mini_data<'a>(content: &'a Value, kind: MediaKind) -> &'a str {
    match kind {
        MediaKind::Photos => model::text(&content["photo"]["minithumbnail"]["data"]),
        MediaKind::Videos => model::text(&content["video"]["minithumbnail"]["data"]),
        MediaKind::Music => model::text(&content["audio"]["album_cover_minithumbnail"]["data"]),
        _ => "",
    }
}

/// Smallest photo size that is still sharp in the grid, else the last size.
fn photo_file(photo: &Value) -> Option<&Value> {
    let sizes = photo["sizes"].as_array()?;
    let sharp = |size: &&Value| model::int(&size["width"]).max(model::int(&size["height"])) >= 160;
    let size = sizes.iter().find(sharp).or_else(|| sizes.last())?;
    let file = &size["photo"];
    (model::int(&file["id"]) != 0).then_some(file)
}

fn raster_file(thumb: &Value) -> Option<&Value> {
    if !matches!(
        model::text(&thumb["format"]["@type"]),
        "thumbnailFormatJpeg" | "thumbnailFormatPng" | "thumbnailFormatWebp" | "thumbnailFormatGif"
    ) {
        return None;
    }
    let file = &thumb["file"];
    (model::int(&file["id"]) != 0).then_some(file)
}

fn mini_image(data: &str) -> Option<Arc<gpui::Image>> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::Jpeg, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(message_id: i64, date: i64) -> MediaItem {
        MediaItem {
            message_id,
            date,
            title: SharedString::default(),
            detail: SharedString::default(),
            url: SharedString::default(),
            thumb: 0,
            mini: None,
            duration: 0,
            size: 0,
        }
    }

    #[test]
    fn requests_match_installed_search_and_date() {
        let names: Vec<&str> = KINDS.iter().map(|kind| kind.filter_name()).collect();
        assert_eq!(
            names,
            [
                "searchMessagesFilterPhoto",
                "searchMessagesFilterVideo",
                "searchMessagesFilterDocument",
                "searchMessagesFilterUrl",
                "searchMessagesFilterAudio",
                "searchMessagesFilterVoiceNote",
            ]
        );
        let search = search_request(-100, Some(4), MediaKind::Videos, 90);
        assert_eq!(search["@type"], "searchChatMessages");
        assert_eq!(search["chat_id"], -100);
        assert_eq!(search["query"], "");
        assert!(search["sender_id"].is_null());
        assert_eq!(search["from_message_id"], 90);
        assert_eq!(search["offset"], 0);
        assert_eq!(search["limit"], 48);
        assert_eq!(search["filter"]["@type"], "searchMessagesFilterVideo");
        assert_eq!(search["topic_id"], json!({"@type": "messageTopicForum", "forum_topic_id": 4}));
        let whole = search_request(7, None, MediaKind::Photos, 0);
        assert!(!whole.as_object().unwrap().contains_key("topic_id"));
        let by_date = message_by_date(7, 1_700_000_000);
        assert_eq!(by_date["@type"], "getChatMessageByDate");
        assert_eq!(by_date["chat_id"], 7);
        assert_eq!(by_date["date"], 1_700_000_000);
        assert!(date_missing(404));
        assert!(!date_missing(500));
        assert_eq!(anchor_for_day(9, 100, 100, 110), Some(9));
        assert_eq!(anchor_for_day(9, 99, 100, 110), None);
        assert_eq!(anchor_for_day(0, 100, 100, 110), None);
        assert_eq!(page_limit(0), 1);
        assert_eq!(page_limit(48), 48);
        assert_eq!(page_limit(500), 100);
    }

    #[test]
    fn parses_six_kinds_string_ids_and_skips_nulls() {
        let photo = json!({
            "id": "900", "date": 50, "topic_id": {"@type": "messageTopicForum", "forum_topic_id": 14},
            "content": {"@type": "messagePhoto", "caption": {"text": "pier"},
                "photo": {"minithumbnail": {"data": "AQID"}, "sizes": [
                    {"width": 40, "height": 40, "photo": {"id": 1}},
                    {"width": 320, "height": 200, "photo": {"id": 2}},
                ]}}
        });
        let found = parse_found(&json!({"total_count": 4, "next_from_message_id": "800", "messages": [photo, Value::Null]}), MediaKind::Photos);
        assert_eq!(found.total, 4);
        assert_eq!(found.next_from, 800);
        assert_eq!(found.items.len(), 1);
        assert_eq!(found.items[0].message_id, 900);
        assert_eq!(found.items[0].thumb, 2);
        assert_eq!(found.items[0].detail.as_ref(), "pier");
        assert!(found.items[0].mini.is_some());

        let video = json!({"id": 3, "date": 1, "content": {"@type": "messageVideo", "video": {
            "duration": 12, "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "file": {"id": 9}},
        }}});
        let parsed = parse_found(&json!({"messages": [video]}), MediaKind::Videos);
        assert_eq!((parsed.items[0].thumb, parsed.items[0].duration), (9, 12));
        // A moving thumbnail is not something the grid can draw.
        let tgs = json!({"id": 4, "date": 1, "content": {"@type": "messageVideo", "video": {
            "thumbnail": {"format": {"@type": "thumbnailFormatTgs"}, "file": {"id": 8}},
        }}});
        assert_eq!(parse_found(&json!({"messages": [tgs]}), MediaKind::Videos).items[0].thumb, 0);

        let file = json!({"id": 5, "date": 1, "content": {"@type": "messageDocument", "document": {
            "file_name": "notes.pdf", "document": {"id": 1, "expected_size": 2048},
        }}});
        let parsed = parse_found(&json!({"messages": [file]}), MediaKind::Files);
        assert_eq!(parsed.items[0].title.as_ref(), "notes.pdf");
        assert_eq!(parsed.items[0].size, 2048);

        let link = json!({"id": 6, "date": 1, "content": {"@type": "messageText", "text": {
            "text": "🎉 a.co/b",
            "entities": [{"offset": 3, "length": 6, "type": {"@type": "textEntityTypeUrl"}}],
        }}});
        let parsed = parse_found(&json!({"messages": [link]}), MediaKind::Links);
        assert_eq!(parsed.items[0].url.as_ref(), "https://a.co/b");
        assert_eq!(parsed.items[0].title.as_ref(), "a.co");
        let preview = json!({"id": 7, "date": 1, "content": {"@type": "messageText", "link_preview": {
            "url": "https://www.example.com/a", "title": "Example",
        }, "text": {"text": ""}}});
        let parsed = parse_found(&json!({"messages": [preview]}), MediaKind::Links);
        assert_eq!(parsed.items[0].title.as_ref(), "Example");
        assert_eq!(parsed.items[0].url.as_ref(), "https://www.example.com/a");

        let music = json!({"id": 8, "date": 1, "content": {"@type": "messageAudio", "audio": {
            "title": "", "file_name": "sine.m4a", "performer": "The Tones", "duration": 125,
            "album_cover_thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "file": {"id": 15}},
        }}});
        let parsed = parse_found(&json!({"messages": [music]}), MediaKind::Music);
        assert_eq!(parsed.items[0].title.as_ref(), "sine.m4a");
        assert_eq!(parsed.items[0].detail.as_ref(), "The Tones");
        assert_eq!(parsed.items[0].thumb, 15);
        assert!(row_text(MediaKind::Music, &parsed.items[0]).1.contains("2:05"));

        let voice = json!({"id": 9, "date": 1, "content": {"@type": "messageVoiceNote", "voice_note": {
            "duration": 3, "speech_recognition_result": {"@type": "speechRecognitionResultText", "text": "on my way"},
        }}});
        let parsed = parse_found(&json!({"messages": [voice]}), MediaKind::Voice);
        assert_eq!(parsed.items[0].duration, 3);
        assert_eq!(parsed.items[0].detail.as_ref(), "on my way");
    }

    #[test]
    fn pages_append_and_a_changed_filter_drops_the_late_page() {
        let mut session = Session::new(7, Some(4));
        let launch = session.open().unwrap();
        assert_eq!(launch, Follow::Search(0));
        let first = session.search_token;
        let page = Found { total: 10, items: vec![item(5, 50), item(4, 40)], next_from: 4 };
        assert!(session.ingest_search(first, 0, page).is_none());
        assert!(!session.done);
        assert_eq!(session.items.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![5, 4]);

        let older = Found { total: 10, items: vec![item(4, 40), item(3, 30)], next_from: 0 };
        session.ingest_search(first, 4, older);
        assert!(session.done);
        assert_eq!(session.items.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![5, 4, 3]);

        // The category changes while that page's sibling request is still out.
        session.change_kind(MediaKind::Files).unwrap();
        let next = session.search_token;
        assert_eq!(session.kind, MediaKind::Files);
        assert!(session.items.is_empty());
        assert_ne!(next, first);
        let late = Found { total: 1, items: vec![item(5, 50)], next_from: 0 };
        assert!(session.ingest_search(first, 0, late).is_none());
        assert!(session.items.is_empty());
        assert!(session.ingest_search(next, 0, Found { total: 0, items: vec![], next_from: 0 }).is_none());
        assert!(session.done && session.items.is_empty() && !session.range_empty);
    }

    #[test]
    fn switching_topics_drops_the_page_that_was_loading() {
        let mut session = Session::new(7, Some(4));
        session.open();
        let first = session.search_token;
        assert!(session.change_topic(Some(4)).is_none());
        session.change_topic(Some(9)).unwrap();
        let next = session.search_token;
        assert_eq!(session.topic, Some(9));
        assert!(session.items.is_empty());
        session.ingest_search(first, 0, Found { total: 1, items: vec![item(1, 1)], next_from: 0 });
        assert!(session.items.is_empty());
        session.ingest_search(next, 0, Found { total: 1, items: vec![item(2, 2)], next_from: 0 });
        assert_eq!(session.items[0].message_id, 2);
        // The same topic is not a new query.
        assert!(session.change_topic(Some(9)).is_none());
    }

    #[test]
    fn deleted_source_messages_leave_the_gallery() {
        let mut session = Session::new(7, None);
        session.open();
        session.items = vec![item(5, 5), item(6, 6)];
        session.done = true;
        assert!(session.forget(&[5, 99]));
        assert_eq!(session.items.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![6]);
        assert!(!session.forget(&[5]));
        session.range = Some((1, 10));
        assert!(session.forget(&[6]));
        assert!(session.items.is_empty() && session.range_empty);
    }

    #[test]
    fn a_date_asks_once_then_anchors_filtered_search() {
        let mut session = Session::new(7, None);
        session.open();
        assert_eq!(session.choose_range(100, 110), Some(Follow::Date(110)));
        let asked = session.search_token;
        assert!(session.pending_range && session.loading);

        // 404, and a message from before the day, are empty. No search starts.
        assert!(session.ingest_date(asked, DateReply::Missing).is_none());
        assert!(session.range_empty && session.items.is_empty() && session.done);

        assert_eq!(session.choose_range(200, 210), Some(Follow::Date(210)));
        let asked = session.search_token;
        assert!(session.ingest_date(asked, DateReply::Message { id: 50, date: 150 }).is_none());
        assert!(session.range_empty && session.items.is_empty());

        // A message inside the day is the search anchor. A late date reply is dropped.
        assert_eq!(session.choose_range(300, 310), Some(Follow::Date(310)));
        let asked = session.search_token;
        let follow = session.ingest_date(asked, DateReply::Message { id: 900, date: 305 }).unwrap();
        assert_eq!(follow, Follow::Search(900));
        let search = session.search_token;
        assert_ne!(search, asked);
        assert!(session.ingest_date(asked, DateReply::Message { id: 1, date: 305 }).is_none());
        assert!(session.items.is_empty());

        let page = Found { total: 3, items: vec![item(900, 305), item(800, 300), item(700, 290)], next_from: 700 };
        assert!(session.ingest_search(search, 900, page).is_none());
        assert!(session.done);
        assert_eq!(session.items.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![900, 800]);

        // Changing kind while the date lookup is out drops that reply.
        session.choose_range(400, 410);
        let asked = session.search_token;
        session.change_kind(MediaKind::Links);
        assert!(session.ingest_date(asked, DateReply::Message { id: 3, date: 400 }).is_none());
        assert!(session.items.is_empty());
        assert_eq!(session.kind, MediaKind::Links);
    }

    #[test]
    fn a_date_keeps_inclusive_matches_and_walks_past_newer_pages() {
        let mut session = Session::new(7, None);
        session.range = Some((100, 110));
        session.anchor = 0;
        session.search_token = 3;
        let newer = Found { total: 8, items: vec![item(9, 300), item(8, 290)], next_from: 7 };
        assert_eq!(session.ingest_search(3, 0, newer), Some(Follow::Search(7)));
        assert!(session.items.is_empty() && !session.range_empty);

        let hit = Found { total: 8, items: vec![item(6, 110), item(5, 100), item(4, 90)], next_from: 4 };
        assert!(session.ingest_search(3, 7, hit).is_none());
        assert!(session.done);
        assert_eq!(session.items.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![6, 5]);

        // Inclusive ends, and a stale token cannot append the message that was too old.
        let (kept, past) = clip_range(&[item(1, 110), item(2, 100), item(3, 99)], 100, 110);
        assert!(past);
        assert_eq!(kept.iter().map(|item| item.message_id).collect::<Vec<_>>(), vec![1, 2]);
        session.ingest_search(2, 7, Found { total: 1, items: vec![item(4, 90)], next_from: 0 });
        assert_eq!(session.items.len(), 2);
    }

    #[test]
    fn a_failed_search_and_a_failed_date_can_be_retried() {
        let mut session = Session::new(3, None);
        session.open();
        let first = session.search_token;
        session.fail_search(first, "offline");
        assert_eq!(session.error.as_deref(), Some("offline"));
        assert!(session.items.is_empty() && session.done);
        assert_eq!(session.retry(), Some(Follow::Search(0)));
        let retry = session.search_token;
        // The failure that belonged to the previous search must not replace the retry.
        session.fail_search(first, "late");
        assert!(session.error.is_none());
        assert_ne!(retry, first);

        assert_eq!(session.choose_range(1, 2), Some(Follow::Date(2)));
        let asked = session.search_token;
        assert!(session.ingest_date(asked, DateReply::Failed("offline".into())).is_none());
        assert_eq!(session.error.as_deref(), Some("offline"));
        assert!(session.done && !session.range_empty);
        assert_eq!(session.retry(), Some(Follow::Date(2)));
        assert_ne!(session.search_token, asked);
        assert!(session.ingest_date(asked, DateReply::Missing).is_none());
        assert!(session.error.is_none() && session.pending_range);
    }
}
