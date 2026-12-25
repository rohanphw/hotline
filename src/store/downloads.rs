//! Downloads the user asked for or that the automatic rules started, and
//! those rules.
//!
//! The list lives in memory for this session only: file names and chats are
//! never written to disk or logged. Only the rules are saved, with the other
//! preferences.

use std::collections::{HashMap, HashSet};

use gpui::SharedString;
use serde_json::{Value, json};

use super::{ChatKind, Content, Message, Scope, Sending, Store, boolean, int, st};

// ---------------------------------------------------------------------------
// Rules
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Photo,
    Video,
    File,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Photo, Kind::Video, Kind::File];

    fn key(self) -> &'static str {
        match self {
            Kind::Photo => "photos",
            Kind::Video => "videos",
            Kind::File => "files",
        }
    }

    /// Photos are small enough to always come whole; videos and files stop
    /// at a size limit.
    pub fn has_limit(self) -> bool {
        self != Kind::Photo
    }

    fn generic_name(self) -> &'static str {
        match self {
            Kind::Photo => "Photo",
            Kind::Video => "Video",
            Kind::File => "File",
        }
    }
}

/// Kinds of chat a rule distinguishes, in the order of `Rule::chats`.
pub const SCOPES: [(Scope, &str); 3] =
    [(Scope::Private, "Private chats"), (Scope::Group, "Groups"), (Scope::Channel, "Channels")];
const SCOPE_KEYS: [&str; 3] = ["private", "groups", "channels"];

pub fn scope_index(scope: Scope) -> usize {
    match scope {
        Scope::Private => 0,
        Scope::Group => 1,
        Scope::Channel => 2,
    }
}

const MB: i64 = 1024 * 1024;
/// Size limits offered for videos and files.
pub const LIMITS: [i64; 6] = [MB, 5 * MB, 10 * MB, 50 * MB, 100 * MB, 500 * MB];

pub fn limit_label(bytes: i64) -> String {
    format!("{} MB", bytes / MB)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    /// Download by itself in private chats, groups, channels.
    pub chats: [bool; 3],
    /// Largest file fetched by itself, in bytes (videos and files only).
    pub limit: i64,
}

/// Which media downloads without being asked, per kind of media and chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AutoDownload {
    pub rules: [Rule; 3],
}

impl Default for AutoDownload {
    /// Photos everywhere, as before rules existed; videos and files only when
    /// opened until switched on.
    fn default() -> Self {
        AutoDownload {
            rules: [
                Rule { chats: [true; 3], limit: 0 },
                Rule { chats: [false; 3], limit: 10 * MB },
                Rule { chats: [false; 3], limit: MB },
            ],
        }
    }
}

impl AutoDownload {
    pub fn rule(&self, kind: Kind) -> Rule {
        self.rules[kind as usize]
    }

    /// Whether media of this kind and size downloads by itself in this kind
    /// of chat. Videos and files of unknown size never do.
    pub fn allows(&self, kind: Kind, scope: Scope, size: i64) -> bool {
        let rule = self.rule(kind);
        rule.chats[scope_index(scope)] && (!kind.has_limit() || (size > 0 && size <= rule.limit))
    }

    pub fn with_chat(mut self, kind: Kind, scope: Scope, on: bool) -> Self {
        self.rules[kind as usize].chats[scope_index(scope)] = on;
        self
    }

    /// Only the offered limits are accepted.
    pub fn with_limit(mut self, kind: Kind, limit: i64) -> Self {
        if kind.has_limit() && LIMITS.contains(&limit) {
            self.rules[kind as usize].limit = limit;
        }
        self
    }

    pub fn to_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        for kind in Kind::ALL {
            let rule = self.rule(kind);
            let mut entry = serde_json::Map::new();
            for (ix, key) in SCOPE_KEYS.iter().enumerate() {
                entry.insert((*key).into(), json!(rule.chats[ix]));
            }
            if kind.has_limit() {
                entry.insert("limit".into(), json!(rule.limit));
            }
            out.insert(kind.key().into(), Value::Object(entry));
        }
        Value::Object(out)
    }

    /// Missing or damaged parts fall back to the defaults, one value at a time.
    pub fn from_json(value: &Value) -> Self {
        let mut rules = AutoDownload::default();
        for kind in Kind::ALL {
            let saved = &value[kind.key()];
            let rule = &mut rules.rules[kind as usize];
            for (ix, key) in SCOPE_KEYS.iter().enumerate() {
                if let Some(on) = saved[*key].as_bool() {
                    rule.chats[ix] = on;
                }
            }
            if let Some(limit) = saved["limit"].as_i64().filter(|l| kind.has_limit() && LIMITS.contains(l)) {
                rule.limit = limit;
            }
        }
        rules
    }
}

// ---------------------------------------------------------------------------
// Media in messages
// ---------------------------------------------------------------------------

/// The one file of a message the rules care about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Media {
    pub kind: Kind,
    pub file: i32,
    /// Bytes, 0 when unknown (photos aren't measured).
    pub size: i64,
}

pub fn media_of(content: &Content) -> Option<Media> {
    let media = match content {
        Content::Photo { picture: Some(picture), .. } => Media { kind: Kind::Photo, file: picture.file, size: 0 },
        // GIFs play in place and fetch themselves.
        Content::Video { file, size, gif: false, .. } => Media { kind: Kind::Video, file: *file, size: *size },
        Content::Document { file, size, .. } => Media { kind: Kind::File, file: *file, size: *size },
        _ => return None,
    };
    (media.file != 0).then_some(media)
}

/// Media never fetched without being asked: spoilers, self-destructing media
/// and media Telegram marks as sensitive.
pub fn sensitive(message: &Value) -> bool {
    let content = &message["content"];
    boolean(&message["has_sensitive_content"])
        || boolean(&content["has_spoiler"])
        || boolean(&content["is_secret"])
        || !message["self_destruct_type"].is_null()
}

// ---------------------------------------------------------------------------
// The list
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    /// Opened or downloaded by the user.
    Asked,
    /// Started by the automatic download rules.
    Auto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Active,
    Canceled,
    Failed,
    Done,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub file: i32,
    pub chat_id: i64,
    pub kind: Kind,
    /// The document's name, or a generic label for photos, videos and
    /// sensitive media.
    pub name: SharedString,
    pub size: i64,
    pub downloaded: i64,
    pub origin: Origin,
    pub state: State,
    /// Local copy once done.
    pub path: SharedString,
    /// TDLib reported it running, so a later stop without completion is a failure.
    seen_active: bool,
}

impl Entry {
    pub fn progress(&self) -> f32 {
        if self.state == State::Done {
            return 1.;
        }
        (self.downloaded as f32 / self.size.max(1) as f32).clamp(0., 1.)
    }
}

/// How a message's media is held back from downloading by itself.
#[derive(Clone, Copy, Debug)]
struct Gate {
    kind: Kind,
    /// None while the chat is unknown.
    scope: Option<Scope>,
    sensitive: bool,
    /// Can't leave Hotline: not saveable, self-destructing or secret.
    locked: bool,
    chat_id: i64,
    album: i64,
    /// A video's thumbnail, released with the video.
    cover: i32,
}

/// Finished entries kept for the session before the oldest go.
const KEEP_FINISHED: usize = 100;

#[derive(Default)]
pub struct Downloads {
    /// Newest first.
    entries: Vec<Entry>,
    /// Message media seen this session, with what the rules need to decide.
    gates: HashMap<i32, Gate>,
    /// Files the user asked for: never held back.
    asked: HashSet<i32>,
    /// Canceled by the user: the rules don't start them again this session.
    declined: HashSet<i32>,
    /// Asked for but kept off the list (protected content): as wanted as a
    /// listed download until it completes.
    unlisted: HashSet<i32>,
}

impl Downloads {
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn entry(&self, file: i32) -> Option<&Entry> {
        self.entries.iter().find(|e| e.file == file)
    }

    fn entry_mut(&mut self, file: i32) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.file == file)
    }

    pub fn active_count(&self) -> usize {
        self.entries.iter().filter(|e| e.state == State::Active).count()
    }

    pub fn has_finished(&self) -> bool {
        self.entries.iter().any(|e| e.state != State::Active)
    }

    /// An explicit download still running: nothing else may cancel it.
    pub fn wanted(&self, file: i32) -> bool {
        self.unlisted.contains(&file) || self.entry(file).is_some_and(|e| e.origin == Origin::Asked && e.state == State::Active)
    }

    /// Drop a file from the list, whatever its state.
    fn forget(&mut self, file: i32) {
        self.entries.retain(|e| e.file != file);
    }

    /// Add or restart an entry at the top. Asking for an automatic download
    /// makes it the user's.
    fn track(&mut self, mut entry: Entry) {
        if let Some(ix) = self.entries.iter().position(|e| e.file == entry.file) {
            let old = self.entries.remove(ix);
            if old.origin == Origin::Asked {
                entry.origin = Origin::Asked;
            }
            entry.downloaded = entry.downloaded.max(old.downloaded);
            entry.size = entry.size.max(old.size);
        }
        self.entries.insert(0, entry);
        self.trim();
    }

    fn trim(&mut self) {
        let mut finished = 0;
        self.entries.retain(|e| {
            if e.state == State::Active {
                return true;
            }
            finished += 1;
            finished <= KEEP_FINISHED
        });
    }

    pub fn clear_finished(&mut self) {
        self.entries.retain(|e| e.state == State::Active);
    }

    fn set_state(&mut self, file: i32, state: State) {
        if let Some(entry) = self.entry_mut(file) {
            entry.state = state;
            entry.seen_active = false;
        }
    }

    /// Progress, completion or failure from `updateFile`. Returns whether the
    /// list changed.
    pub fn note_file(&mut self, file: &Value) -> bool {
        let id = int(&file["id"]) as i32;
        let local = &file["local"];
        if boolean(&local["is_downloading_completed"]) {
            self.unlisted.remove(&id);
        }
        let Some(entry) = self.entry_mut(id) else { return false };
        let before = entry.clone();
        let size = int(&file["size"]).max(int(&file["expected_size"]));
        if size > 0 {
            entry.size = size;
        }
        entry.downloaded = int(&local["downloaded_size"]).max(0);
        if boolean(&local["is_downloading_completed"]) {
            entry.state = State::Done;
            entry.path = st(&local["path"]).to_string().into();
            entry.downloaded = entry.size.max(entry.downloaded);
        } else if boolean(&local["is_downloading_active"]) {
            entry.seen_active = true;
            if entry.state != State::Canceled {
                entry.state = State::Active;
            }
        } else if entry.state == State::Active && entry.seen_active {
            // Stopped without finishing and nobody here canceled it.
            entry.state = State::Failed;
            entry.seen_active = false;
        } else if entry.state == State::Done && st(&local["path"]).is_empty() {
            // The local copy went with the cache.
            entry.state = State::Canceled;
            entry.path = SharedString::default();
            entry.downloaded = 0;
        }
        *entry != before
    }

    /// Remember how a message's media should be treated. Called for every
    /// message read and content edit, so an added spoiler is picked up.
    /// Holding back and locking stick for the session: another copy of the
    /// same file without them (a forward, a reload) never releases it.
    fn gate(&mut self, file: i32, mut gate: Gate) {
        if let Some(old) = self.gates.get(&file) {
            gate.sensitive |= old.sensitive;
            gate.locked |= old.locked;
            if gate.cover == 0 {
                gate.cover = old.cover;
            }
        }
        self.gates.insert(file, gate);
    }

    /// The user asked for this file: never hold it back again, nor a video's
    /// thumbnail, nor the rest of its album (except sensitive items, which
    /// each need their own ask).
    fn ask(&mut self, file: i32) {
        self.asked.insert(file);
        self.declined.remove(&file);
        if let Some(cover) = self.gates.get(&file).map(|g| g.cover).filter(|c| *c != 0) {
            self.asked.insert(cover);
        }
        let Some(gate) = self.gates.get(&file).copied().filter(|g| g.album != 0) else { return };
        let siblings: Vec<i32> = self
            .gates
            .iter()
            .filter(|(_, g)| g.chat_id == gate.chat_id && g.album == gate.album && !g.sensitive)
            .map(|(file, _)| *file)
            .collect();
        self.asked.extend(siblings);
    }

    /// Media that may not download just by being shown: photos the rules or
    /// a spoiler hold, and every video or file (those start only within the
    /// rules' size limit, from `auto_download_for`, or when asked).
    pub fn holds(&self, file: i32, rules: &AutoDownload) -> bool {
        if self.asked.contains(&file) {
            return false;
        }
        self.gates.get(&file).is_some_and(|g| match g.kind {
            // Unknown chats keep the old behaviour: shown photos load.
            Kind::Photo => g.sensitive || g.scope.is_some_and(|scope| !rules.allows(Kind::Photo, scope, 0)),
            Kind::Video | Kind::File => true,
        })
    }

    /// A spoiler or other sensitive picture already on disk: still not shown
    /// until clicked.
    pub fn hides(&self, file: i32) -> bool {
        !self.asked.contains(&file) && self.gates.get(&file).is_some_and(|g| g.kind == Kind::Photo && g.sensitive)
    }

    fn sensitive(&self, file: i32) -> bool {
        self.gates.get(&file).is_some_and(|g| g.sensitive)
    }
}

// ---------------------------------------------------------------------------
// Store hooks
// ---------------------------------------------------------------------------

impl Store {
    fn scope_of(&self, chat_id: i64) -> Option<Scope> {
        self.chats.get(&chat_id).map(|chat| chat.scope())
    }

    /// Whether a file may appear in the downloads list and be revealed in
    /// Finder. Asked again on every use, since a chat can start protecting
    /// its content later. Anything unknown means no.
    fn exportable(&self, chat_id: i64, file: i32) -> bool {
        self.chats.get(&chat_id).is_some_and(|chat| !chat.protected && !matches!(chat.kind, ChatKind::Secret { .. }))
            && self.downloads.gates.get(&file).is_some_and(|g| !g.locked)
    }

    /// Record how a message's media (and a sensitive video's thumbnail) is
    /// held back and whether it may leave Hotline.
    fn gate_media(&mut self, chat_id: i64, album: i64, content: &Content, sensitive: bool, locked: bool) -> Option<(Media, Option<Scope>)> {
        let media = media_of(content)?;
        let scope = self.scope_of(chat_id);
        let cover = match content {
            Content::Video { thumb: Some(thumb), .. } if thumb.file != 0 => thumb.file,
            _ => 0,
        };
        if cover != 0 && sensitive {
            // Hidden like the video until the video is asked for; never an album sibling.
            let gate = Gate { kind: Kind::Photo, scope, sensitive, locked, chat_id, album: 0, cover: 0 };
            self.downloads.gate(cover, gate);
        }
        self.downloads.gate(media.file, Gate { kind: media.kind, scope, sensitive, locked, chat_id, album, cover });
        Some((media, scope))
    }

    /// Note a freshly read message's media, and start it downloading if the
    /// rules say so and its chat is the one open.
    pub(super) fn auto_download_for(&mut self, message: &Message, raw: &Value) {
        let sensitive = sensitive(raw);
        let locked = !message.can_be_saved || boolean(&raw["content"]["is_secret"]) || !raw["self_destruct_type"].is_null();
        let Some((media, scope)) = self.gate_media(message.chat_id, message.album, &message.content, sensitive, locked) else {
            return;
        };
        // Unknown chats: shown photos load, nothing else starts by itself.
        let Some(scope) = scope else { return };
        // Photos load as they are drawn (see `file_path`); the rest is started here.
        if media.kind == Kind::Photo
            || sensitive
            || message.outgoing
            || message.sending != Sending::Sent
            || !self.auto_download.allows(media.kind, scope, media.size)
            // Never listed, so never started without being asked.
            || !self.exportable(message.chat_id, media.file)
            || self.downloads.declined.contains(&media.file)
            || self.downloads.entry(media.file).is_some()
            || self.files.contains_key(&media.file)
            || self.requested_files.borrow().contains(&media.file)
            || self.open.as_ref().is_none_or(|open| open.chat_id != message.chat_id)
        {
            return;
        }
        let entry = self.new_entry(message, media, Origin::Auto);
        self.downloads.track(entry);
        self.download(media.file, 1);
    }

    /// New content for a message (`updateMessageContent`): a spoiler or
    /// secret flag added by an edit holds its media as well. Only messages
    /// already read are gated; others are when they are read.
    pub(super) fn auto_download_edit(&mut self, chat_id: i64, message_id: i64, content: &Content, raw: &Value) {
        let Some((saveable, album)) = self.cached_in_chat(chat_id, message_id).map(|m| (m.can_be_saved, m.album)) else {
            return;
        };
        let secret = boolean(&raw["is_secret"]);
        self.gate_media(chat_id, album, content, secret || boolean(&raw["has_spoiler"]), secret || !saveable);
    }

    fn new_entry(&self, message: &Message, media: Media, origin: Origin) -> Entry {
        let name: SharedString = match &message.content {
            Content::Document { name, .. } if !self.downloads.sensitive(media.file) && !name.is_empty() => name.clone(),
            _ => media.kind.generic_name().into(),
        };
        Entry {
            file: media.file,
            chat_id: message.chat_id,
            kind: media.kind,
            name,
            size: media.size,
            downloaded: 0,
            origin,
            state: State::Active,
            path: SharedString::default(),
            seen_active: false,
        }
    }

    /// The local copy of a finished listed download, only while it may still
    /// leave Hotline (Show in Finder).
    pub fn listed_download_path(&self, file: i32) -> Option<SharedString> {
        let entry = self.downloads.entry(file).filter(|e| e.state == State::Done && !e.path.is_empty())?;
        self.exportable(entry.chat_id, file).then(|| entry.path.clone())
    }

    /// The open chat's message carrying this file as its media.
    fn message_with_file(&self, file: i32) -> Option<(&Message, Media)> {
        let open = self.open.as_ref()?;
        open.messages.iter().rev().find_map(|m| media_of(&m.content).filter(|media| media.file == file).map(|media| (m, media)))
    }

    /// The user asked for this file (clicked a photo, opened a document or
    /// video): list it as theirs and fetch it, even if the rules hold it.
    /// Media that can't leave Hotline is fetched to view here but never listed.
    pub fn download_asked(&mut self, file: i32, priority: i32) {
        if file == 0 {
            return;
        }
        self.downloads.ask(file);
        let found = self
            .message_with_file(file)
            .map(|(message, media)| (message.chat_id, self.new_entry(message, media, Origin::Asked)));
        let done = self.files.get(&file).cloned();
        match found {
            Some((chat_id, entry)) if self.exportable(chat_id, file) => {
                self.downloads.track(entry);
                if let Some(path) = done {
                    if let Some(entry) = self.downloads.entry_mut(file) {
                        entry.state = State::Done;
                        entry.path = path;
                        entry.downloaded = entry.size;
                    }
                    return;
                }
            }
            Some(_) => {
                self.downloads.forget(file);
                if done.is_some() {
                    return;
                }
                self.downloads.unlisted.insert(file);
            }
            None => {}
        }
        // A higher priority than an automatic download already running.
        self.requested_files.get_mut().remove(&file);
        self.download(file, priority);
    }

    /// Stop a listed download from the downloads list.
    pub fn cancel_listed_download(&mut self, file: i32) {
        let Some(entry) = self.downloads.entry(file) else { return };
        if entry.state != State::Active {
            return;
        }
        self.downloads.declined.insert(file);
        self.downloads.set_state(file, State::Canceled);
        if !self.files.contains_key(&file) {
            self.requested_files.get_mut().remove(&file);
            self.download_progress.remove(&file);
            self.td.send(json!({"@type": "cancelDownloadFile", "file_id": file, "only_if_pending": false}));
        }
    }

    /// Start a canceled or failed download again; it carries on from what
    /// arrived before. One whose chat has since started protecting its
    /// content leaves the list instead.
    pub fn retry_listed_download(&mut self, file: i32) {
        let Some(entry) = self.downloads.entry(file) else { return };
        if !matches!(entry.state, State::Canceled | State::Failed) {
            return;
        }
        if !self.exportable(entry.chat_id, file) {
            self.downloads.forget(file);
            return;
        }
        let priority = if entry.origin == Origin::Asked { 32 } else { 1 };
        self.downloads.declined.remove(&file);
        self.downloads.set_state(file, State::Active);
        self.requested_files.get_mut().remove(&file);
        self.download(file, priority);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Changes;

    fn store() -> Store {
        Store::new(crate::td::Td::start_demo().0)
    }

    fn apply(store: &mut Store, update: Value) {
        let mut changes = Changes::default();
        store.apply(&update, &mut changes);
    }

    fn private_chat(store: &mut Store, id: i64) {
        apply(store, json!({"@type": "updateNewChat", "chat": {
            "id": id, "title": "Ada", "type": {"@type": "chatTypePrivate", "user_id": id},
        }}));
    }

    fn channel(store: &mut Store, id: i64) {
        apply(store, json!({"@type": "updateNewChat", "chat": {
            "id": id, "title": "News", "type": {"@type": "chatTypeSupergroup", "supergroup_id": 1, "is_channel": true},
        }}));
    }

    fn message(id: i64, chat_id: i64, content: Value) -> Value {
        json!({
            "@type": "message", "id": id, "chat_id": chat_id,
            "sender_id": {"@type": "messageSenderUser", "user_id": 2}, "content": content,
        })
    }

    fn document(file: i32, size: i64) -> Value {
        json!({"@type": "messageDocument", "caption": {"text": ""}, "document": {
            "file_name": "notes.pdf", "document": {"id": file, "size": size, "expected_size": size},
        }})
    }

    fn photo(file: i32, spoiler: bool) -> Value {
        json!({"@type": "messagePhoto", "has_spoiler": spoiler, "caption": {"text": ""}, "photo": {"sizes": [
            {"type": "x", "width": 800, "height": 600, "photo": {"id": file, "size": 1000}},
        ]}})
    }

    fn video(file: i32, thumb: i32, size: i64, spoiler: bool) -> Value {
        json!({"@type": "messageVideo", "has_spoiler": spoiler, "caption": {"text": ""}, "video": {
            "width": 640, "height": 360, "duration": 3,
            "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "width": 320, "height": 180, "file": {"id": thumb}},
            "video": {"id": file, "size": size, "expected_size": size},
        }})
    }

    fn secret_chat(store: &mut Store, id: i64) {
        apply(store, json!({"@type": "updateNewChat", "chat": {
            "id": id, "title": "Ada", "type": {"@type": "chatTypeSecret", "user_id": 2, "secret_chat_id": 3},
        }}));
    }

    fn protect(store: &mut Store, id: i64, on: bool) {
        apply(store, json!({"@type": "updateChatHasProtectedContent", "chat_id": id, "has_protected_content": on}));
    }

    fn new_message(store: &mut Store, message: Value) {
        apply(store, json!({"@type": "updateNewMessage", "message": message}));
    }

    fn file_update(id: i32, done: i64, active: bool, complete: bool) -> Value {
        json!({"@type": "updateFile", "file": {"id": id, "size": 100, "expected_size": 100, "local": {
            "path": if complete { "/tmp/hotline-test-download" } else { "" },
            "is_downloading_active": active, "is_downloading_completed": complete, "downloaded_size": done,
        }}})
    }

    #[test]
    fn rules_round_trip_and_tolerate_damage() {
        let rules = AutoDownload::default()
            .with_chat(Kind::Video, Scope::Private, true)
            .with_limit(Kind::File, 50 * MB)
            .with_chat(Kind::Photo, Scope::Channel, false);
        assert_eq!(AutoDownload::from_json(&rules.to_json()), rules);
        assert_eq!(AutoDownload::from_json(&Value::Null), AutoDownload::default());
        // A limit not offered, or a wrong type, keeps the default for that value only.
        let damaged = json!({"files": {"limit": 3, "private": "yes", "groups": true}});
        let parsed = AutoDownload::from_json(&damaged);
        assert_eq!(parsed.rule(Kind::File).limit, MB);
        assert_eq!(parsed.rule(Kind::File).chats, [false, true, false]);
        // Photos have no limit to set.
        assert_eq!(AutoDownload::default().with_limit(Kind::Photo, MB).rule(Kind::Photo).limit, 0);
    }

    #[test]
    fn rules_respect_chat_kind_and_size() {
        let rules = AutoDownload::default().with_chat(Kind::Video, Scope::Group, true);
        assert!(rules.allows(Kind::Photo, Scope::Channel, 0));
        assert!(rules.allows(Kind::Video, Scope::Group, 10 * MB));
        assert!(!rules.allows(Kind::Video, Scope::Group, 10 * MB + 1));
        assert!(!rules.allows(Kind::Video, Scope::Group, 0), "unknown sizes never download by themselves");
        assert!(!rules.allows(Kind::Video, Scope::Private, MB));
        assert!(!rules.allows(Kind::File, Scope::Group, 1));
    }

    #[test]
    fn sensitive_media_is_recognized() {
        assert!(!sensitive(&message(1, 1, photo(5, false))));
        assert!(sensitive(&message(1, 1, photo(5, true))));
        let mut marked = message(1, 1, document(5, 10));
        marked["has_sensitive_content"] = json!(true);
        assert!(sensitive(&marked));
        let mut fleeting = message(1, 1, photo(5, false));
        fleeting["self_destruct_type"] = json!({"@type": "messageSelfDestructTypeImmediately"});
        assert!(sensitive(&fleeting));
    }

    #[test]
    fn small_files_in_the_open_chat_download_by_themselves() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.auto_download = AutoDownload::default().with_chat(Kind::File, Scope::Private, true);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, document(40, 1000)));
        new_message(&mut store, message(2, 7, document(41, 2 * MB)));
        let listed: Vec<_> = store.downloads.entries().iter().map(|e| (e.file, e.origin)).collect();
        assert_eq!(listed, [(40, Origin::Auto)]);
        assert!(store.is_downloading(40) && !store.is_downloading(41));
        assert_eq!(store.downloads.entries()[0].name.as_ref(), "notes.pdf");

        // Not in a chat that isn't open, and never for sensitive media.
        private_chat(&mut store, 8);
        new_message(&mut store, message(3, 8, document(42, 10)));
        let mut marked = message(4, 7, document(43, 10));
        marked["has_sensitive_content"] = json!(true);
        new_message(&mut store, marked);
        assert!(!store.is_downloading(42) && !store.is_downloading(43));
        assert_eq!(store.downloads.entries().len(), 1);
    }

    #[test]
    fn cancel_sticks_and_retry_resumes() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.auto_download = AutoDownload::default().with_chat(Kind::File, Scope::Private, true);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, document(40, 1000)));
        store.cancel_listed_download(40);
        assert_eq!(store.downloads.entry(40).unwrap().state, State::Canceled);
        assert!(!store.is_downloading(40));
        // Reading the message again (an edit, a history reload) doesn't restart it.
        new_message(&mut store, message(1, 7, document(40, 1000)));
        assert!(!store.is_downloading(40));
        store.retry_listed_download(40);
        assert_eq!(store.downloads.entry(40).unwrap().state, State::Active);
        assert!(store.is_downloading(40));
    }

    #[test]
    fn progress_failure_and_completion_follow_tdlib() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, document(40, 100)));
        // Videos and files are off by default: nothing listed until asked.
        assert!(store.downloads.entries().is_empty());
        store.download_asked(40, 32);
        let entry = store.downloads.entry(40).unwrap();
        assert_eq!((entry.origin, entry.state), (Origin::Asked, State::Active));
        // A stop before TDLib ever ran it isn't a failure.
        apply(&mut store, file_update(40, 0, false, false));
        assert_eq!(store.downloads.entry(40).unwrap().state, State::Active);
        apply(&mut store, file_update(40, 25, true, false));
        assert_eq!(store.downloads.entry(40).unwrap().progress(), 0.25);
        apply(&mut store, file_update(40, 25, false, false));
        assert_eq!(store.downloads.entry(40).unwrap().state, State::Failed);
        store.retry_listed_download(40);
        apply(&mut store, file_update(40, 100, false, true));
        let entry = store.downloads.entry(40).unwrap();
        assert_eq!((entry.state, entry.path.as_ref()), (State::Done, "/tmp/hotline-test-download"));
        store.downloads.clear_finished();
        assert!(store.downloads.entries().is_empty());
    }

    #[test]
    fn explicit_downloads_survive_other_cancels() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, document(40, 100)));
        store.download_asked(40, 32);
        // Leaving a viewer that also wanted the file doesn't stop what the user asked for.
        store.cancel_download(40);
        assert!(store.is_downloading(40));
    }

    #[test]
    fn photos_are_held_by_rules_and_spoilers_until_clicked() {
        let mut store = store();
        private_chat(&mut store, 7);
        channel(&mut store, 9);
        store.auto_download = AutoDownload::default().with_chat(Kind::Photo, Scope::Channel, false);
        store.open_chat(9);
        new_message(&mut store, message(1, 9, photo(50, false)));
        assert!(store.file_path(50).is_none() && !store.is_downloading(50));
        // Rules apply as they change, without rereading messages.
        store.auto_download = AutoDownload::default();
        assert!(store.file_path(50).is_none() && store.is_downloading(50));

        store.open_chat(7);
        new_message(&mut store, message(2, 7, photo(51, true)));
        new_message(&mut store, message(3, 7, photo(52, false)));
        assert!(store.file_path(51).is_none() && !store.is_downloading(51));
        assert!(store.file_path(52).is_none() && store.is_downloading(52));
        store.download_asked(51, 32);
        assert!(store.is_downloading(51));
        assert_eq!(store.downloads.entry(51).unwrap().name.as_ref(), "Photo");
    }

    #[test]
    fn asking_for_one_album_photo_releases_the_rest() {
        let mut store = store();
        channel(&mut store, 9);
        store.auto_download = AutoDownload::default().with_chat(Kind::Photo, Scope::Channel, false);
        store.open_chat(9);
        for (id, file, spoiler) in [(1, 60, false), (2, 61, false), (3, 62, true)] {
            let mut item = message(id, 9, photo(file, spoiler));
            item["media_album_id"] = json!("77");
            new_message(&mut store, item);
        }
        store.download_asked(60, 32);
        assert!(store.file_path(61).is_none() && store.is_downloading(61));
        assert!(store.file_path(62).is_none() && !store.is_downloading(62), "a spoiler needs its own click");
    }

    #[test]
    fn media_that_cannot_be_saved_opens_but_is_never_listed() {
        let mut store = store();
        private_chat(&mut store, 7);
        secret_chat(&mut store, 8);
        private_chat(&mut store, 9);
        protect(&mut store, 9, true);
        store.auto_download = AutoDownload::default().with_chat(Kind::File, Scope::Private, true);
        let mut unsaveable = message(3, 7, document(42, 10));
        unsaveable["can_be_saved"] = json!(false);
        let mut fleeting = message(4, 8, video(43, 0, 10, false));
        fleeting["self_destruct_type"] = json!({"@type": "messageSelfDestructTypeTimer", "self_destruct_time": 10});
        for (chat, raw, file) in
            [(9, message(1, 9, document(40, 10)), 40), (8, message(2, 8, document(41, 10)), 41), (7, unsaveable, 42), (8, fleeting, 43)]
        {
            store.open_chat(chat);
            new_message(&mut store, raw);
            assert!(!store.is_downloading(file), "file {file} never starts by itself");
            store.download_asked(file, 32);
            assert!(store.is_downloading(file), "file {file} still opens when asked for");
            // Leaving a viewer that also wanted it doesn't stop the user's request.
            store.cancel_download(file);
            assert!(store.is_downloading(file));
            apply(&mut store, file_update(file, 100, false, true));
            assert!(store.listed_download_path(file).is_none());
        }
        assert!(store.downloads.entries().is_empty(), "nothing listed, nothing to show in Finder");
    }

    #[test]
    fn protection_is_checked_again_before_reveal_and_retry() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, document(40, 100)));
        new_message(&mut store, message(2, 7, document(41, 100)));
        store.download_asked(40, 32);
        store.download_asked(41, 32);
        apply(&mut store, file_update(40, 100, false, true));
        store.cancel_listed_download(41);
        assert_eq!(store.listed_download_path(40).as_deref(), Some("/tmp/hotline-test-download"));

        protect(&mut store, 7, true);
        assert!(store.listed_download_path(40).is_none(), "no Show in Finder once the chat is protected");
        store.retry_listed_download(41);
        assert!(store.downloads.entry(41).is_none() && !store.is_downloading(41), "a retry leaves the list instead");

        protect(&mut store, 7, false);
        assert!(store.listed_download_path(40).is_some());
        // A later read saying the message can't be saved locks it for good.
        let mut locked = message(1, 7, document(40, 100));
        locked["can_be_saved"] = json!(false);
        new_message(&mut store, locked);
        new_message(&mut store, message(1, 7, document(40, 100)));
        assert!(store.listed_download_path(40).is_none());
        // A chat that isn't known any more fails closed too.
        assert!(!store.exportable(12345, 40));
    }

    #[test]
    fn spoilers_on_disk_stay_hidden_until_clicked() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, photo(51, true)));
        apply(&mut store, file_update(51, 100, false, true));
        assert!(store.file_path(51).is_none() && store.file_path_if_ready(51).is_some());
        // Another copy without the spoiler (a forward, a reload) doesn't release it.
        new_message(&mut store, message(2, 7, photo(51, false)));
        apply(&mut store, file_update(51, 100, false, true));
        assert!(store.file_path(51).is_none());
        store.download_asked(51, 32);
        assert!(store.file_path(51).is_some());

        // An edit adding a spoiler hides a photo that was showing.
        new_message(&mut store, message(3, 7, photo(52, false)));
        apply(&mut store, file_update(52, 100, false, true));
        assert!(store.file_path(52).is_some());
        apply(&mut store, json!({"@type": "updateMessageContent", "chat_id": 7, "message_id": 3, "new_content": photo(52, true)}));
        apply(&mut store, file_update(52, 100, false, true));
        assert!(store.file_path(52).is_none() && !store.is_downloading(52));
    }

    #[test]
    fn showing_media_never_bypasses_size_limits_or_spoilers() {
        let mut store = store();
        private_chat(&mut store, 7);
        store.auto_download =
            AutoDownload::default().with_chat(Kind::File, Scope::Private, true).with_chat(Kind::Video, Scope::Private, true);
        store.open_chat(7);
        new_message(&mut store, message(1, 7, document(40, 2 * MB)));
        new_message(&mut store, message(2, 7, video(70, 71, 50 * MB, false)));
        assert!(store.file_path(40).is_none() && !store.is_downloading(40), "over the file limit");
        assert!(store.file_path(70).is_none() && !store.is_downloading(70), "over the video limit");
        assert!(store.file_path(71).is_none() && store.is_downloading(71), "an ordinary thumbnail loads");

        // A spoiler video's thumbnail waits until the video is asked for.
        new_message(&mut store, message(3, 7, video(72, 73, 1000, true)));
        assert!(store.file_path(73).is_none() && !store.is_downloading(73) && !store.is_downloading(72));
        store.download_asked(72, 32);
        assert!(store.is_downloading(72));
        assert!(store.file_path(73).is_none() && store.is_downloading(73));

        // Asking still works past the limit.
        store.download_asked(40, 32);
        assert!(store.is_downloading(40));
    }
}
