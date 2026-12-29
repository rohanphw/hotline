//! Root view: owns all state, pumps TDLib updates, and routes user intent.

mod admin;
mod calendar;
pub mod accounts;
mod account_notifications;
mod app_lock;
pub(crate) mod appearance;
mod attachments;
mod auth;
mod bots;
mod bot_requests;
mod call;
mod call_history;
mod chat;
mod compose_links;
mod group_call;
mod convo;
mod create;
mod emoji_status;
mod frame_log;
mod global_search;
mod info;
mod inline;
mod inline_query;
pub mod lifecycle;
pub mod links;
mod manage;
mod message_tools;
mod mini_app;
mod motion;
mod native_menu;
pub mod quick_reply;
mod player;
mod quote;
mod selection;
mod bulk;
mod reactions;
mod receipts;
mod receipt_view;
mod recorder;
mod picker;
pub(crate) mod polls;
mod keyboard;
mod saved;
mod schedule;
mod secret;
mod sharing;
mod region;
mod chat_alerts;
pub(crate) mod payments;
mod settings;
mod sidebar;
mod organize;
mod chat_selection;
mod stickers;
mod stories;
mod topics;
mod updater;
pub(crate) mod view_once;
mod widgets;

#[cfg(test)]
pub(crate) use convo::logic as convo_logic;
#[cfg(test)]
pub(crate) use topics::logic as topics_logic;
#[cfg(test)]
pub(crate) use emoji_status::set_request as emoji_status_request;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::{Duration, Instant},
};

use gpui::{
    App, ClipboardItem, Context, Entity, ExternalPaths, FocusHandle, Focusable, KeyBinding,
    PathPromptOptions, Pixels, Point, ScrollStrategy, SharedString, Subscription,
    SystemNotification, UniformListScrollHandle, Window, actions, div, prelude::*,
};
use serde_json::{Value, json};

use crate::{
    input::{InputEvent, TextInput},
    prefs::Prefs,
    store::{Auth, Changes, ListKey, Store},
    td::{self, Td},
    theme,
    util,
};

actions!(
    hotline,
    [FindMessages, ZoomIn, ZoomOut, ResetZoom, Quit, LockApp, FocusSearch, NextChat, PreviousChat, Dismiss, HideApp, Minimize, LogOut, OpenSettings, CheckForUpdates, NewChat, ChatInfo, FocusChats, FocusComposer, NextFolder, PreviousFolder, ChatMenu]
);

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("cmd-c", crate::input::Copy, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-h", HideApp, None),
        KeyBinding::new("cmd-m", Minimize, None),
        KeyBinding::new("cmd-shift-l", LockApp, None),
        KeyBinding::new("cmd-l", FocusChats, None),
        KeyBinding::new("cmd-j", FocusComposer, None),
        KeyBinding::new("cmd-up", keyboard::ReplyPrevious, None),
        KeyBinding::new("cmd-down", keyboard::ReplyNext, None),
        // macOS delivers shifted punctuation as the resulting character.
        KeyBinding::new("cmd-}", NextFolder, None),
        KeyBinding::new("cmd-{", PreviousFolder, None),
        KeyBinding::new("shift-f10", ChatMenu, None),
        KeyBinding::new("cmd-f", FindMessages, None),
        KeyBinding::new("cmd-k", FocusSearch, None),
        KeyBinding::new("cmd-,", OpenSettings, None),
        KeyBinding::new("cmd-n", NewChat, None),
        KeyBinding::new("cmd-i", ChatInfo, None),
        KeyBinding::new("alt-down", NextChat, None),
        KeyBinding::new("alt-up", PreviousChat, None),
        KeyBinding::new("ctrl-tab", NextChat, None),
        KeyBinding::new("ctrl-shift-tab", PreviousChat, None),
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("cmd-w", lifecycle::CloseWindow, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd-+", ZoomIn, None),
        KeyBinding::new("cmd-shift-=", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", ResetZoom, None),
    ]);
}

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
pub struct Config {
    pub api_id: i64,
    pub api_hash: String,
}

pub(super) fn data_dir() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(theme::APP_NAME)
}

impl Config {
    /// App key compiled in at build time, if the build had one.
    fn embedded() -> Option<Config> {
        let api_id = option_env!("HOTLINE_EMBEDDED_API_ID")?.parse().ok()?;
        let api_hash = option_env!("HOTLINE_EMBEDDED_API_HASH")?.to_string();
        Some(Config { api_id, api_hash })
    }

    fn load() -> Option<Config> {
        if let Some(config) = Self::embedded() {
            return Some(config);
        }
        if let (Ok(id), Ok(hash)) = (std::env::var("TG_API_ID"), std::env::var("TG_API_HASH")) {
            if let Ok(api_id) = id.trim().parse() {
                return Some(Config { api_id, api_hash: hash.trim().to_string() });
            }
        }
        let text = std::fs::read_to_string(data_dir().join("config.json")).ok()?;
        let value: Value = serde_json::from_str(&text).ok()?;
        let api_id = value["api_id"].as_i64().filter(|id| *id > 0)?;
        let api_hash = value["api_hash"].as_str().filter(|h| !h.is_empty())?.to_string();
        Some(Config { api_id, api_hash })
    }

    fn save(&self) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        let dir = data_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("config.json");
        std::fs::write(&path, json!({"api_id": self.api_id, "api_hash": self.api_hash}).to_string())?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
    }
}

// ---------------------------------------------------------------------------
// View state
// ---------------------------------------------------------------------------

/// Running totals of one trackpad scroll gesture.
#[derive(Default)]
struct Swipe {
    dx: f32,
    dy: f32,
    /// The gesture has already navigated; ignore the rest of it.
    fired: bool,
    /// The gesture turned out to be an ordinary vertical scroll.
    vertical: bool,
    last: Option<Instant>,
}

impl Swipe {
    /// Add one scroll event. Returns `Some(true)` once for a swipe to the
    /// right (go back) and `Some(false)` once for a swipe to the left.
    fn feed(&mut self, dx: f32, dy: f32, started: bool, now: Instant) -> Option<bool> {
        // A new gesture: fingers touched down again, or a long enough pause.
        let stale = self.last.is_none_or(|last| now.duration_since(last) > Duration::from_millis(350));
        if started || stale {
            *self = Swipe::default();
        }
        self.last = Some(now);
        if self.fired || self.vertical {
            return None;
        }
        self.dx += dx;
        self.dy += dy;
        let (across, along) = (self.dx.abs(), self.dy.abs());
        // Once a gesture is clearly a vertical scroll, it stays one.
        if along > 28. && along > across {
            self.vertical = true;
            return None;
        }
        if across < 64. || across < along * 2.5 {
            return None;
        }
        self.fired = true;
        Some(self.dx > 0.)
    }

    /// The gesture was used for something else (panning a zoomed photo):
    /// what is left of it, momentum included, does not navigate.
    fn spend(&mut self, now: Instant) {
        *self = Swipe { fired: true, last: Some(now), ..Swipe::default() };
    }
}

/// What the composer held before an edit borrowed it.
#[derive(Default)]
struct Unsent {
    draft: crate::store::RichText,
    reply_to: Option<i64>,
    reply_quote: Option<Value>,
    mentions: convo::PickedMentions,
}

/// Bookkeeping for the edit in the composer (`Hotline::editing`).
#[derive(Default)]
struct EditState {
    /// Given back to the composer when the edit ends, however it ends.
    unsent: Option<Unsent>,
    /// The submit Telegram has not answered yet.
    pending: Option<u64>,
    seq: u64,
}

impl EditState {
    /// An edit takes the composer, setting aside what it held. Going from
    /// one edit straight to another passes None and keeps what was set aside
    /// first: the composer held no draft in between.
    fn begin(&mut self, unsent: Option<Unsent>) {
        if unsent.is_some() {
            self.unsent = unsent;
        }
        self.pending = None;
    }

    /// A ticket for sending the edit, or None while one is on its way.
    fn submit(&mut self) -> Option<u64> {
        if self.pending.is_some() {
            return None;
        }
        self.seq += 1;
        self.pending = Some(self.seq);
        self.pending
    }

    /// An answer arrived. True if it is for the edit still in the composer,
    /// which may then be submitted again.
    fn settle(&mut self, ticket: u64) -> bool {
        let current = self.pending == Some(ticket);
        if current {
            self.pending = None;
        }
        current
    }

    /// The edit is over; what the composer gets back.
    fn end(&mut self) -> Unsent {
        self.pending = None;
        self.unsent.take().unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn zoom_shortcuts_parse_as_command_keys() {
        for (binding, key) in [("cmd-+", "+"), ("cmd-=", "="), ("cmd--", "-"), ("cmd-0", "0")] {
            let stroke = gpui::Keystroke::parse(binding).unwrap();
            assert!(stroke.modifiers.platform);
            assert_eq!(stroke.key, key);
        }
    }

    #[test]
    fn mute_only_changes_the_mute_override() {
        let mut expected = json!({
            "@type": "chatNotificationSettings", "use_default_mute_for": true, "mute_for": 60,
            "use_default_sound": false, "sound_id": "42", "use_default_show_preview": false,
            "show_preview": false, "disable_mention_notifications": true, "mute_stories": true,
        });
        let muted = mute_settings(expected.clone(), true).unwrap();
        expected["use_default_mute_for"] = json!(false);
        expected["mute_for"] = json!(366 * 86_400);
        assert_eq!(muted, expected);
        expected["mute_for"] = json!(0);
        assert_eq!(mute_settings(muted, false).unwrap(), expected);
        assert!(mute_settings(Value::Null, true).is_none());
        assert!(mute_settings(json!({"@type": "error"}), false).is_none());
    }

    #[test]
    fn notification_groups_use_a_positive_integer_option() {
        assert_eq!(notification_group_option(), json!({
            "@type": "setOption",
            "name": "notification_group_count_max",
            "value": {"@type": "optionValueInteger", "value": 10},
        }));
    }

    #[test]
    fn an_edit_gives_back_the_unsent_draft_and_is_sent_once() {
        let unsent = |text: &str, reply: i64| Unsent {
            draft: crate::store::RichText { custom_emoji: vec![(0..3, 9)], ..crate::store::RichText::plain(text.to_string()) },
            reply_to: Some(reply),
            reply_quote: Some(json!({"text": {"text": text}})),
            ..Unsent::default()
        };
        let mut edit = EditState::default();
        edit.begin(Some(unsent("✨ draft", 4)));
        // On to another message without leaving edit mode: the draft is still the first one.
        edit.begin(None);
        let ticket = edit.submit().unwrap();
        assert_eq!(edit.submit(), None, "a second Enter waits for the answer");
        // Refused: the same edit may be sent again, and only then.
        assert!(edit.settle(ticket));
        assert!(!edit.settle(ticket));
        let retry = edit.submit().unwrap();
        assert_ne!(retry, ticket);
        assert!(!edit.settle(ticket), "an answer to the first try");
        assert!(edit.settle(retry));
        let back = edit.end();
        assert_eq!((back.draft.text.as_ref(), back.reply_to), ("✨ draft", Some(4)));
        assert_eq!(back.draft.custom_emoji, vec![(0..3, 9)]);
        assert_eq!(back.reply_quote.unwrap()["text"]["text"], "✨ draft");

        // Left by switching chats, with the answer still on its way: the next
        // edit starts clean and that answer is not its own.
        edit.begin(Some(unsent("first", 1)));
        let stale = edit.submit().unwrap();
        edit.begin(Some(unsent("second", 2)));
        let fresh = edit.submit().unwrap();
        assert!(!edit.settle(stale));
        assert!(edit.settle(fresh));
        assert_eq!(edit.end().reply_to, Some(2));
        // Nothing set aside: an empty composer, not a stale draft.
        assert!(edit.end().draft.is_empty());
    }

    #[test]
    fn drafts_and_captions_keep_only_valid_custom_emoji_after_trimming() {
        let text = emoji_text("  😀✨ ", &[(0..1, 2), (3..4, 3), (6..9, 4), (9..10, 5), (10..17, 6)]);
        let caption = attachment_content(std::path::Path::new("photo.jpg"), text.clone());
        assert_eq!(caption["caption"]["entities"].as_array().unwrap().len(), 1);
        assert_eq!(caption["caption"]["entities"][0]["offset"], 2);
        for topic in [0, 7] {
            let request = topics::logic::draft_request(42, topic, text.clone(), 100);
            assert_eq!(request["topic_id"].is_object(), topic != 0);
            let draft = crate::store::parse_draft(&request["draft_message"]);
            assert_eq!(draft.custom_emoji, vec![(4..7, 4)]);
        }
    }

    #[test]
    fn attachments_wrap_local_files_in_tdlib_media_objects() {
        for (name, field, wrapper) in [
            ("photo 1.PNG", "photo", "inputPhoto"),
            ("image.jpeg", "photo", "inputPhoto"),
            ("data.json", "document", "inputDocument"),
            ("report.pdf", "document", "inputDocument"),
            ("README", "document", "inputDocument"),
        ] {
            let content = super::attachment_content(std::path::Path::new(name), emoji_text("caption", &[]));
            assert_eq!(content[field]["@type"], wrapper);
            assert_eq!(content[field][field]["@type"], "inputFileLocal");
            assert_eq!(content[field][field]["path"], name);
            assert_eq!(content["caption"]["text"], "caption");
        }
    }

    #[test]
    fn media_attachments_use_native_tdlib_objects() {
        let caption = emoji_text("caption", &[]);
        for (name, kind, field, wrapper) in [
            ("clip.MP4", "inputMessageVideo", "video", "inputVideo"),
            ("clip.mov", "inputMessageVideo", "video", "inputVideo"),
            ("loop.gif", "inputMessageAnimation", "animation", "inputAnimation"),
            ("song.mp3", "inputMessageAudio", "audio", "inputAudio"),
            ("song.m4a", "inputMessageAudio", "audio", "inputAudio"),
        ] {
            let content = super::attachment_content(std::path::Path::new(name), caption.clone());
            assert_eq!(content["@type"], kind, "{name}");
            assert_eq!(content[field]["@type"], wrapper, "{name}");
            assert_eq!(content[field][field], json!({"@type": "inputFileLocal", "path": name}));
            assert_eq!(content[field]["duration"], 0, "{name}");
            assert_eq!(content["caption"], caption);
            // Sending as a file keeps the same path in a plain document.
            let file = super::document_content(std::path::Path::new(name), caption.clone());
            assert_eq!(file["@type"], "inputMessageDocument");
            assert_eq!(file["document"]["document"]["path"], name);
            assert_eq!(file["caption"], caption);
        }
        let video = super::attachment_content(std::path::Path::new("clip.mp4"), caption.clone());
        assert_eq!(video["video"]["supports_streaming"], true);
        assert_eq!(video["video"]["added_sticker_file_ids"], json!([]));
        assert_eq!(video["has_spoiler"], false);
        let audio = super::attachment_content(std::path::Path::new("song.mp3"), caption);
        assert_eq!(audio["audio"]["title"], "");
        for name in ["report.pdf", "data.json", "notes.txt", "archive.zip"] {
            assert_eq!(super::attachment_kind(std::path::Path::new(name)), super::AttachmentKind::Document);
        }
        assert!(super::AttachmentKind::Photo.albumable() && super::AttachmentKind::Video.albumable());
        assert!(!super::AttachmentKind::Animation.albumable() && !super::AttachmentKind::Audio.albumable());
        assert_eq!(stories::av_facts(std::path::Path::new("/nonexistent/clip.mp4")), None);
    }

    use super::*;

    fn run(events: &[(f32, f32)]) -> Vec<bool> {
        let mut swipe = Swipe::default();
        let start = Instant::now();
        events
            .iter()
            .enumerate()
            .filter_map(|(ix, (dx, dy))| swipe.feed(*dx, *dy, ix == 0, start + Duration::from_millis(ix as u64 * 8)))
            .collect()
    }

    #[test]
    fn horizontal_swipe_fires_once() {
        // Finger travel plus the momentum that follows it.
        assert_eq!(run(&[(12., 0.5); 30]), vec![true]);
        assert_eq!(run(&[(-12., -1.); 30]), vec![false]);
    }

    #[test]
    fn vertical_scrolling_never_swipes() {
        assert!(run(&[(1., 14.); 60]).is_empty());
        // Starts vertical, drifts sideways later: still a scroll.
        let mut events = vec![(0., 12.); 6];
        events.extend([(15., 0.); 20]);
        assert!(run(&events).is_empty());
    }

    #[test]
    fn small_or_diagonal_movement_is_ignored() {
        assert!(run(&[(6., 0.); 8]).is_empty());
        assert!(run(&[(10., 9.); 3]).is_empty());
    }

    #[test]
    fn a_spent_gesture_never_swipes_but_the_next_one_can() {
        let mut swipe = Swipe::default();
        let start = Instant::now();
        swipe.spend(start);
        // The rest of the pan and its momentum.
        for ix in 1..40u64 {
            assert_eq!(swipe.feed(15., 0., false, start + Duration::from_millis(ix * 8)), None);
        }
        let later = start + Duration::from_secs(2);
        let fired: Vec<bool> = (0..12u64).filter_map(|ix| swipe.feed(15., 0., ix == 0, later + Duration::from_millis(ix * 8))).collect();
        assert_eq!(fired, vec![true]);
    }

    #[test]
    fn a_new_gesture_can_swipe_again() {
        let mut swipe = Swipe::default();
        let start = Instant::now();
        let mut fired = 0;
        for gesture in 0..2u64 {
            for ix in 0..12u64 {
                let at = start + Duration::from_millis(gesture * 1000 + ix * 8);
                fired += swipe.feed(15., 0., ix == 0, at).is_some() as u32;
            }
        }
        assert_eq!(fired, 2);
    }

    #[test]
    fn outgoing_markdown_keeps_pasted_styles_in_utf16() {
        use crate::store::Entity;
        // Styles as pasted or picked, beside markdown TDLib still has to parse.
        let raw = "  😀 **b** under link\nquoted ";
        let at = |word: &str| raw.find(word).unwrap()..raw.find(word).unwrap() + word.len();
        let styles = [
            (at("under"), Entity::Underline),
            (at("link"), Entity::Link("https://x.io".into())),
            (at("quoted"), Entity::Quote),
        ];
        let parsed = parse_outgoing(crate::input::formatted_text(raw, &[], &styles, true));
        assert_eq!(parsed["@type"], "formattedText");
        let text = parsed["text"].as_str().unwrap();
        assert!(!text.contains("**"), "markdown left unparsed: {text}");
        let units: Vec<u16> = text.encode_utf16().collect();
        let span = |kind: &str| {
            let entity = parsed["entities"].as_array().unwrap().iter().find(|e| e["type"]["@type"] == kind).unwrap_or_else(|| panic!("no {kind} in {parsed}"));
            let start = entity["offset"].as_u64().unwrap() as usize;
            (String::from_utf16_lossy(&units[start..start + entity["length"].as_u64().unwrap() as usize]), entity["type"].clone())
        };
        // "😀" is two UTF-16 units: every style still covers its own word.
        assert_eq!(span("textEntityTypeBold").0, "b");
        assert_eq!(span("textEntityTypeUnderline").0, "under");
        assert_eq!(span("textEntityTypeBlockQuote").0, "quoted");
        let (word, link) = span("textEntityTypeTextUrl");
        assert_eq!(word, "link");
        assert!(link["url"].as_str().unwrap().starts_with("https://x.io"));
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum MenuTarget {
    Message(i64),
    Chat(i64),
}

#[derive(Clone, Copy)]
pub struct Menu {
    pub position: Point<Pixels>,
    pub target: MenuTarget,
}

fn reply_target(id: i64, quote: Option<&Value>) -> Value {
    let mut target = json!({"@type": "inputMessageReplyToMessage", "message_id": id});
    if let Some(quote) = quote {
        target["quote"] = quote.clone();
    }
    target
}

pub struct Hotline {
    store: Store,
    app_lock: app_lock::State,
    config: Option<Config>,
    demo: bool,
    /// `notification_group_count_max` has been sent for this live client.
    notification_groups: bool,
    /// Slot id. 0 is the original profile in the app data directory.
    pub account_id: u32,
    /// This slot is the one mounted in the window.
    pub account_active: bool,
    shell: Option<gpui::WeakEntity<accounts::Accounts>>,
    /// Last lock policy pushed to other slots. `None` means the next frame must push.
    announced_lock: Option<app_lock::Policy>,
    queued_notification: Option<String>,
    /// Links from macOS waiting for a choice of app or for sign-in to load.
    links: links::State,
    pending_focus: bool,
    focus: FocusHandle,
    bots: bots::Bots,
    mini_app: mini_app::State,
    keyboard: keyboard::Navigation,

    // Login
    api_id: Entity<TextInput>,
    api_hash: Entity<TextInput>,
    phone: Entity<TextInput>,
    code: Entity<TextInput>,
    password: Entity<TextInput>,
    email: Entity<TextInput>,
    first_name: Entity<TextInput>,
    last_name: Entity<TextInput>,
    auth_error: Option<SharedString>,
    auth_note: Option<SharedString>,
    auth_busy: bool,
    /// Show the phone-number form even though TDLib is waiting for a QR scan or code.
    use_phone: bool,
    /// Resetting the cloud password with an emailed recovery code.
    recovering: bool,
    focused_auth: Option<(Auth, bool, bool)>,

    // Sidebar
    search: Entity<TextInput>,
    list_key: ListKey,
    results: Option<Vec<i64>>,
    /// Earlier rows drawn while `results` is still empty for a longer query.
    held: global_search::Held,
    search_seq: u64,
    /// Paginated message hits for the sidebar query. Chat ids stay in `results`.
    global: global_search::State,
    chats_scroll: UniformListScrollHandle,
    loading_lists: HashSet<ListKey>,
    exhausted_lists: HashSet<ListKey>,

    // Chat
    composer: Entity<TextInput>,
    reply_to: Option<i64>,
    reply_quote: Option<Value>,
    selection: Option<selection::Selection>,
    bulk: Option<bulk::Bulk>,
    menu_request: u64,
    /// The last mouse press was a single left click without modifiers.
    /// GPUI's text click handlers fire for any button and don't say which.
    plain_press: bool,
    editing: Option<i64>,
    edit: EditState,
    /// The composer's link preview choices and link editor.
    compose_links: compose_links::ComposeLinks,
    at_bottom: bool,
    last_typing_sent: Option<Instant>,
    typing_timer: bool,
    /// Files to hand to the system once their download finishes.
    open_when_ready: HashSet<i32>,

    // Notifications
    window_active: bool,
    /// Chats with a system notification on screen, to retract once read.
    notified: HashMap<(i64, i32), i64>,
    dock_badge: i32,

    /// Two-finger horizontal swipe in progress on the trackpad.
    swipe: Swipe,

    // Chat info, group management, creating chats, conversation extras
    info: info::State,
    manage: manage::State,
    create: create::State,
    convo: convo::State,
    recorder: recorder::State,
    picker: picker::State,
    inline_query: inline_query::State,
    secret: secret::State,
    stories: stories::State,
    topics: topics::State,
    polls: polls::State,
    saved: saved::State,
    organize: organize::State,
    chat_selection: chat_selection::State,
    message_tools: message_tools::State,
    /// Bot keys and buttons that ask for a location, people, a chat or a password.
    bot_requests: bot_requests::State,
    /// Contacts and locations from the paperclip, and live locations.
    sharing: sharing::State,
    /// Admin log, banning and restricting, and reporting a group or channel.
    admin: admin::State,

    // Preferences, settings and updates
    prefs: Prefs,
    settings: settings::State,
    updater: updater::State,

    // Calls
    call: call::State,
    group_call: group_call::State,
    // Voice and video message playback
    player: player::State,

    // Overlays
    notice: Option<SharedString>,
    notice_seq: u64,
    menu: Option<Menu>,
    reactions: reactions::Choices,
    reaction_local: reactions::Local,
    receipts: receipts::State,
    viewer: Option<SharedString>,
    drop_hover: bool,
    attachments: Option<attachments::Preview>,
    /// View-once choices for attachments (recordings keep their own).
    view_once: view_once::State,
    caption: Entity<TextInput>,
    schedule: schedule::State,
    alerts: chat_alerts::State,
    call_history: call_history::State,
    emoji_status: emoji_status::State,
    payments: payments::State,
    /// The custom chat background picker, when open.
    colour_picker: Option<appearance::Picker>,

    /// The window's columns, as cached views.
    regions: region::Regions,

    _subscriptions: Vec<Subscription>,
}

impl Focusable for Hotline {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Hotline {
    pub fn new(demo: bool, account_id: u32, active: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (td, updates) = if demo { Td::start_demo() } else { Td::start() };
        Self::pump(updates, cx);

        let input = |cx: &mut Context<Self>, placeholder: &'static str| {
            cx.new(|cx| TextInput::new(cx, placeholder))
        };
        let api_id = input(cx, "API ID");
        let api_hash = input(cx, "API hash");
        let phone = input(cx, "+1 555 010 1234");
        let code = input(cx, "Code");
        let password = cx.new(|cx| TextInput::new(cx, "Password").masked());
        let email = input(cx, "you@example.com");
        let first_name = input(cx, "First name");
        let last_name = input(cx, "Last name (optional)");
        let search = input(cx, "Search");
        let composer = cx.new(|cx| TextInput::new(cx, "Message").multiline(10).markdown().rich().files());
        let links = cx.weak_entity();
        composer.update(cx, |input, _| {
            input.on_link_request(move |request, window, cx| {
                links.update(cx, |this, cx| this.open_link_editor(request, window, cx)).ok();
            })
        });

        let caption = cx.new(|cx| TextInput::new(cx, "Add a caption").multiline(3).rich().files());
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(&caption, window, |this, _, event, window, cx| match event {
            InputEvent::Submit => {
                if !schedule::immediate_send_allowed(this.schedule_open()) {
                    return;
                }
                this.confirm_attachments(cx);
            }
            InputEvent::Escape => this.dismiss(window, cx),
            _ => {}
        }));
        subscriptions.push(cx.on_focus_lost(window, |this, window, cx| {
            if !this.account_active {
                return;
            }
            if window.focused(cx).is_none_or(|h| !h.is_rendered(window)) {
                window.focus(&this.focus, cx);
            }
        }));
        for entity in [&api_id, &api_hash, &phone, &code, &password, &email, &first_name, &last_name] {
            subscriptions.push(cx.subscribe_in(entity, window, |this, _, event, window, cx| {
                match event {
                    InputEvent::Submit => this.submit_auth(window, cx),
                    InputEvent::Changed => {
                        if this.auth_error.take().is_some() {
                            cx.notify();
                        }
                    }
                    _ => {}
                }
            }));
        }
        // Space the phone number the way its country writes it, as it is typed.
        subscriptions.push(cx.subscribe_in(&phone, window, |_, input, event, _, cx| {
            if matches!(event, InputEvent::Changed) {
                let current = input.read(cx).text().to_string();
                let formatted = td::format_phone(&current);
                // Leave a trailing space alone so deleting across a gap works.
                if formatted != current && formatted != current.trim_end() {
                    input.update(cx, |input, cx| input.set_text(formatted, cx));
                }
            }
        }));
        subscriptions.push(cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.run_search(cx),
            InputEvent::Submit => this.open_result(window, cx),
            InputEvent::Escape => this.dismiss(window, cx),
            InputEvent::UpWhenEmpty => {}
        }));
        subscriptions.push(cx.subscribe_in(&composer, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.composer_changed(cx),
            InputEvent::Submit => {
                if !schedule::immediate_send_allowed(this.schedule_open()) {
                    return;
                }
                this.send(window, cx);
            }
            InputEvent::Escape => this.dismiss(window, cx),
            InputEvent::UpWhenEmpty => this.edit_last_message(window, cx),
        }));
        let background_updates = !demo || crate::update::has_test_feed();
        subscriptions.push(cx.observe_window_activation(window, move |this, window, cx| {
            if !this.account_active {
                this.window_active = false;
                return;
            }
            this.window_active = window.is_window_active();
            motion::set_window_active(this.window_active);
            if this.window_active {
                this.lock_activity(cx);
                if background_updates { this.check_updates_if_due(true, cx); }
                // The default app may have changed elsewhere meanwhile.
                this.refresh_link_apps(cx);
            }
            if this.window_active && !this.app_lock.locked {
                this.store.mark_open_chat_read();
                if let Some(chat_id) = this.store.open.as_ref().map(|o| o.chat_id) {
                    this.retract_notification(chat_id, this.shown_topic().unwrap_or(0), cx);
                }
            }
            // Repaint either way: going to the background drops any
            // animation in flight so nothing is left half-shown.
            cx.notify();
        }));

        // Nothing keeps playing while the app shuts down.
        subscriptions.push(cx.on_app_quit(|this, cx| {
            this.recorder_shutdown();
            this.end_call(cx);
            this.leave_group_call(cx);
            this.stop_playback(cx);
            async {}
        }));

        let prefs = Prefs::load();
        motion::set_reduced(prefs.reduce_motion);
        util::set_twelve_hour(prefs.twelve_hour);
        theme::set_zoom(prefs.zoom_percent);
        theme::apply(prefs.appearance, prefs.accent, system_light(window));
        // Follow macOS live while the appearance is set to System.
        subscriptions.push(cx.observe_window_appearance(window, |this, window, cx| {
            if this.account_active && this.apply_palette(window) {
                window.refresh();
                cx.notify();
            }
        }));
        if active {
            motion::set_window_active(window.is_window_active());
        }
        stickers::set_loop(prefs.loop_stickers);
        stickers::install(cx);
        let settings = settings::State::new(window, cx);
        let info = info::State::new(window, cx);
        let manage = manage::State::new(window, cx);
        let create = create::State::new(window, cx);
        let convo = convo::State::new(window, cx);
        let recorder = recorder::State::new(demo, window, cx);
        let picker = picker::State::new(window, cx);
        let stories = stories::State::new(window, cx);
        let topics = topics::State::new(window, cx);
        let saved = saved::State::new(window, cx);
        let message_tools = message_tools::State::new(cx);
        let bot_requests = bot_requests::State::new(window, cx);
        let sharing = sharing::State::new(window, cx);
        let admin = admin::State::new(window, cx);
        subscriptions.push(cx.subscribe_in(&message_tools.note, window, |this, _, event, _, cx| match event {
            InputEvent::Submit => this.confirm_message_tool(cx),
            InputEvent::Escape => this.close_message_tools(cx),
            _ => {}
        }));

        // Recheck the wall clock after sleep even if the window stays hidden.
        if background_updates {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(4)).await;
                loop {
                    if this.update(cx, |this, cx| {
                        if this.account_active {
                            this.check_updates_if_due(false, cx);
                        }
                    }).is_err() {
                        return;
                    }
                    cx.background_executor().timer(Duration::from_secs(60)).await;
                }
            })
            .detach();
        }

        Hotline {
            store: {
                let mut store = Store::new(td);
                store.auto_download = prefs.auto_download;
                store
            },
            app_lock: app_lock::State::new(demo),
            config: Config::load(),
            demo,
            notification_groups: false,
            account_id,
            account_active: active,
            shell: None,
            announced_lock: None,
            queued_notification: None,
            links: Default::default(),
            pending_focus: false,
            focus: cx.focus_handle(),
            bots: bots::Bots::default(),
            mini_app: mini_app::State::default(),
            keyboard: keyboard::Navigation::new(cx),
            api_id,
            api_hash,
            phone,
            code,
            password,
            email,
            first_name,
            last_name,
            auth_error: None,
            auth_note: None,
            auth_busy: false,
            use_phone: false,
            recovering: false,
            focused_auth: None,
            search,
            list_key: ListKey::Main,
            results: None,
            held: global_search::Held::default(),
            search_seq: 0,
            global: global_search::State::default(),
            chats_scroll: UniformListScrollHandle::new(),
            loading_lists: HashSet::new(),
            exhausted_lists: HashSet::new(),
            composer,
            reply_to: None,
            reply_quote: None,
            selection: None,
            bulk: None,
            menu_request: 0,
            plain_press: false,
            editing: None,
            edit: EditState::default(),
            compose_links: Default::default(),
            at_bottom: true,
            last_typing_sent: None,
            typing_timer: false,
            open_when_ready: HashSet::new(),
            window_active: active && window.is_window_active(),
            notified: HashMap::new(),
            dock_badge: 0,
            swipe: Swipe::default(),
            info,
            manage,
            create,
            convo,
            recorder,
            picker,
            inline_query: inline_query::State::default(),
            secret: secret::State::new(account_id),
            stories,
            topics,
            polls: polls::State::default(),
            saved,
            organize: organize::State::default(),
            chat_selection: chat_selection::State::default(),
            message_tools,
            bot_requests,
            sharing,
            admin,
            prefs,
            settings,
            updater: updater::State::default(),
            call: call::State::default(),
            group_call: group_call::State::default(),
            player: player::State::new(),
            notice: None,
            notice_seq: 0,
            menu: None,
            reactions: reactions::Choices::default(),
            reaction_local: reactions::Local::default(),
            receipts: receipts::State::default(),
            viewer: None,
            drop_hover: false,
            attachments: None,
            view_once: view_once::State::default(),
            caption,
            schedule: schedule::State::default(),
            alerts: chat_alerts::State::default(),
            call_history: call_history::State::default(),
            emoji_status: emoji_status::State::default(),
            payments: payments::State::default(),
            colour_picker: None,
            regions: region::Regions::default(),
            _subscriptions: subscriptions,
        }
    }

    /// Drain TDLib updates in batches so a burst costs one repaint, not hundreds.
    fn pump(updates: async_channel::Receiver<Value>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Ok(first) = updates.recv().await {
                let mut batch = vec![first];
                while batch.len() < 1024 {
                    match updates.try_recv() {
                        Ok(update) => batch.push(update),
                        Err(_) => break,
                    }
                }
                if this.update(cx, |this, cx| this.apply_updates(batch, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn apply_updates(&mut self, batch: Vec<Value>, cx: &mut Context<Self>) {
        let auth_before = self.store.auth.clone();
        let mut changes = Changes::default();
        let mut repaint = false;
        for update in &batch {
            changes.repaint = false;
            self.store.apply(update, &mut changes);
            repaint |= changes.repaint;
        }
        // Feature areas keep their own state; each sees every update.
        for update in &batch {
            repaint |= self.global.apply_delete(update);
            self.info_update(update, cx);
            self.manage_update(update, cx);
            self.create_update(update, cx);
            self.convo_update(update, cx);
            self.topics_update(update, cx);
            self.polls_update(update);
            self.sharing_update(update, cx);
            self.saved_update(update, cx);
            self.recorder_update(update, cx);
            self.secret_update(update, cx);
            self.stories_update(update, cx);
            self.schedule_on_update(update, cx);
            self.privacy_rules_update(update, cx);
            self.mini_app_update(update, cx);
            self.quick_reply_update(update);
        }
        self.bulk_sync();

        if self.store.auth != auth_before {
            self.auth_changed(&auth_before, cx);
        }
        if changes.typing {
            self.schedule_typing_expiry(cx);
        }
        for call_id in changes.busy_calls.drain(..) {
            self.store.td.send(json!({
                "@type": "discardCall", "call_id": call_id, "is_disconnected": false, "invite_link": "",
                "duration": 0, "is_video": false, "connection_id": "0",
            }));
        }
        // Background accounts still ring. call_changed keeps focus and the
        // banner on the account that is actually in front.
        if changes.call {
            self.call_changed(cx);
        }
        changes.group_calls.dedup();
        for call_id in changes.group_calls.drain(..) {
            if self.account_active {
                self.group_call_changed(call_id, cx);
            }
        }
        for (call_id, data) in changes.signaling.drain(..) {
            if self.account_active {
                self.call_signaling(call_id, data);
            }
        }
        self.fetch_custom_emoji(cx);
        self.watch_emoji_status(cx);
        for (chat_id, topic, message_id, mention, body) in changes.notify.drain(..) {
            let Some(chat) = self.store.chats.get(&chat_id) else { continue };
            let topic = if topic == 0 && self.is_forum(chat_id) { topics::logic::GENERAL } else { topic };
            // A background account is never the chat on screen.
            let watching = self.account_active
                && self.window_active
                && !self.app_lock.locked
                && self.at_bottom
                && !self.settings.open
                && self.store.open.as_ref().is_some_and(|o| o.watching(chat_id, topic));
            if watching || (!mention && self.notification_muted(chat, topic)) {
                continue;
            }
            let title = chat.title.clone();
            // One banner per conversation, including each individual topic.
            // The Dock icon also bounces once, which works even if banners
            // are switched off in System Settings.
            if (!self.account_active || !self.window_active) && self.prefs.dock_bounce {
                bounce_dock_icon();
            }
            if !self.prefs.banners {
                continue;
            }
            self.notified.insert((chat_id, topic), message_id);
            let redact = self.app_lock.enabled || app_lock::notifications_redacted();
            let (title, body) = account_notifications::message_banner(redact, title, body);
            // Type-in Reply when allowed; otherwise GPUI's plain banner, whose click opens the chat.
            if !self.quick_reply_banner(chat_id, topic, message_id, redact, &title, &body) {
                cx.show_system_notification(SystemNotification {
                    tag: account_notifications::message_tag(self.account_id, chat_id, topic).into(),
                    title: title.into(),
                    body: body.into(),
                    actions: Vec::new(),
                });
            }
        }
        // Retract banners for chats that were read here or on another device.
        if !self.notified.is_empty() {
            let read: Vec<_> = self.notified.iter().filter_map(|(&(chat_id, topic), &message_id)| {
                let read = self.store.chats.get(&chat_id).is_none_or(|chat| {
                    if topic == 0 {
                        chat.unread == 0
                    } else {
                        self.topic(chat_id, topic).is_some_and(|t| t.last_read_inbox >= message_id)
                    }
                });
                read.then_some((chat_id, topic))
            }).collect();
            for (chat_id, topic) in read {
                self.retract_notification(chat_id, topic, cx);
            }
        }
        self.refresh_dock_badge();
        if !self.open_when_ready.is_empty() {
            let ready: Vec<i32> = self
                .open_when_ready
                .iter()
                .copied()
                .filter(|id| self.store.file_path(*id).is_some())
                .collect();
            for id in ready {
                self.open_when_ready.remove(&id);
                if let Some(path) = self.store.file_path(id) {
                    cx.open_with_system(std::path::Path::new(path.as_ref()));
                }
            }
        }
        if repaint {
            cx.notify();
        }
    }

    fn auth_changed(&mut self, before: &Auth, cx: &mut Context<Self>) {
        self.auth_busy = false;
        // Settings belong to the signed-in account: never carry them across
        // a logout, however it happened (here, or ended from another device).
        if self.store.auth != Auth::Ready {
            self.settings.open = false;
            self.settings.reset();
            self.picker.reset();
            self.inline_query.reset();
            self.receipts = receipts::State::default();
            self.info.reset();
            self.manage.reset();
            self.admin.reset();
            self.create.reset();
            self.convo.reset();
            self.secret.reset();
            self.stories_reset(cx);
            self.topics.reset();
            self.polls.reset();
            // Live locations end with the session that shared them.
            self.sharing_reset(cx);
            self.saved.reset(cx);
            self.emoji_status.reset();
            self.reset_mini_apps(cx);
            // A sign-out ends this account's payments; a late answer only becomes a notice.
            self.payments.reset();
            self.stop_playback(cx);
            self.recorder_cancel(cx);
        }
        // A refreshed QR link or re-sent code is the same step: keep the
        // user's place. Only a real step change resets the form.
        if std::mem::discriminant(before) != std::mem::discriminant(&self.store.auth) {
            self.use_phone = false;
            self.recovering = false;
            self.auth_note = None;
            self.code.update(cx, |input, cx| input.clear(cx));
        }
        match &self.store.auth {
            Auth::WaitParameters => {
                if self.config.is_some() {
                    self.send_parameters(cx);
                }
            }
            Auth::Ready => {
                self.auth_error = None;
                self.password.update(cx, |input, cx| input.clear(cx));
                self.code.update(cx, |input, cx| input.clear(cx));
                self.load_more_chats(ListKey::Main, cx);
            }
            Auth::Closed => {
                self.dismiss_account_notifications(cx);
                accounts::forget_badge(self.account_id);
                // An extra slot leaves the switcher. Slot 0 keeps its
                // directory and is rebuilt so the old session's tasks die.
                match accounts::closed_outcome(self.account_id, self.demo) {
                    accounts::ClosedOutcome::Remove => self.request_remove_slot(cx),
                    accounts::ClosedOutcome::Replace => self.request_replace_slot(cx),
                    accounts::ClosedOutcome::Stay => {}
                }
            }
            _ => {}
        }
        cx.notify();
    }

    fn send_parameters(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.config.clone() else { return };
        // TDLib withholds updateNotificationGroup until this is positive.
        // Once per live client, ahead of parameters. Demo never asks.
        if !self.demo && !self.notification_groups {
            self.notification_groups = true;
            self.store.td.send(notification_group_option());
        }
        let dir = accounts::account_dir(self.account_id);
        self.auth_request(
            json!({
                "@type": "setTdlibParameters",
                "use_test_dc": false,
                "database_directory": dir.join("tdlib").to_string_lossy(),
                "files_directory": dir.join("files").to_string_lossy(),
                "database_encryption_key": "",
                "use_file_database": true,
                "use_chat_info_database": true,
                "use_message_database": true,
                "use_secret_chats": true,
                "api_id": config.api_id,
                "api_hash": config.api_hash,
                "system_language_code": "en",
                "device_model": "Mac",
                "system_version": "macOS",
                "application_version": env!("CARGO_PKG_VERSION"),
            }),
            cx,
        );
    }

    /// Run a login-flow request, surfacing any error on the login screen.
    fn auth_request(&mut self, request: Value, cx: &mut Context<Self>) {
        self.auth_busy = true;
        self.auth_error = None;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.auth_busy = false;
                    this.auth_error = Some(error.to_string().into());
                    // Bad API credentials: forget them and restart TDLib so the
                    // setup screen can collect a working pair.
                    if error.message.contains("API_ID") || error.message.contains("api_id") {
                        this.config = None;
                        let _ = std::fs::remove_file(data_dir().join("config.json"));
                        this.store.td.send(json!({"@type": "close"}));
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Fire a request whose failure should be shown but is otherwise ignorable.
    fn request_logged(&self, request: Value, cx: &mut Context<Self>) {
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            if let Err(error) = response.await {
                this.update(cx, |this, cx| this.show_notice(error.to_string(), cx)).ok();
            }
        })
        .detach();
    }

    /// Briefly show a message at the top of the chat (errors, confirmations).
    fn show_notice(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice_seq += 1;
        let seq = self.notice_seq;
        self.notice = Some(text.into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.notice_seq == seq {
                    this.notice = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Load artwork for custom-emoji reactions seen in recent messages.
    fn fetch_custom_emoji(&mut self, cx: &mut Context<Self>) {
        self.fetch_effects(cx);
        let ids = self.store.take_wanted_custom_emoji();
        if ids.is_empty() {
            return;
        }
        // Telegram takes at most 200 ids a request.
        for chunk in ids.chunks(200) {
            let chunk = chunk.to_vec();
            let text: Vec<String> = chunk.iter().map(i64::to_string).collect();
            let response = self.store.td.request(json!({"@type": "getCustomEmojiStickers", "custom_emoji_ids": text}));
            cx.spawn(async move |this, cx| {
                let response = response.await;
                this.update(cx, |this, cx| match response {
                    Ok(stickers) => {
                        this.store.note_custom_emoji(&stickers);
                        cx.notify();
                    }
                    Err(_) => this.store.custom_emoji_failed(&chunk),
                })
                .ok();
            })
            .detach();
        }
    }

    /// Ask Telegram to transcribe a voice message (a Premium feature).
    fn transcribe(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some(chat_id) = self.store.open.as_ref().map(|o| o.chat_id) else { return };
        let response = self.store.td.request(json!({
            "@type": "recognizeSpeech", "chat_id": chat_id, "message_id": message_id,
        }));
        cx.spawn(async move |this, cx| {
            if let Err(error) = response.await {
                this.update(cx, |this, cx| {
                    let text = if error.message.contains("PREMIUM") || error.code == 400 {
                        "Voice transcription needs Telegram Premium.".to_string()
                    } else {
                        error.to_string()
                    };
                    this.show_notice(text, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn change_zoom(&mut self, step: i64, window: &mut Window, cx: &mut Context<Self>) {
        let percent = if step == 0 { 100 } else { theme::zoom_percent(i64::from(self.prefs.zoom_percent) + step) };
        if percent == self.prefs.zoom_percent {
            return;
        }
        self.prefs.zoom_percent = percent;
        self.prefs.save();
        self.share_prefs(cx);
        theme::set_zoom(percent);
        if let Some(open) = &self.store.open {
            open.list.remeasure();
        }
        window.refresh();
        cx.notify();
    }

    // -- trackpad swipes ----------------------------------------------------

    /// Feed a scroll event to the swipe recognizer. A deliberate two-finger
    /// horizontal swipe navigates: right goes back (out of Settings, a photo
    /// or a chat) and, over the sidebar, left and right step through folders.
    fn track_swipe(&mut self, event: &gpui::ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let gpui::ScrollDelta::Pixels(delta) = event.delta else { return };
        let started = event.touch_phase == gpui::TouchPhase::Started;
        // A zoomed photo moves under the fingers; that gesture (and its
        // momentum) never navigates, even if the photo is fitted meanwhile.
        if !self.app_lock.locked && !self.call_in_front() && self.pan_viewer_photo(delta, window, cx) {
            self.swipe.spend(Instant::now());
            return;
        }
        if let Some(back) = self.swipe.feed(f32::from(delta.x), f32::from(delta.y), started, Instant::now()) {
            let over_sidebar = event.position.x < theme::px(theme::GAP * 3. + theme::RAIL_WIDTH + theme::SIDEBAR_WIDTH);
            self.swiped(back, over_sidebar, event.position, window, cx);
        }
    }

    fn swiped(&mut self, back: bool, over_sidebar: bool, at: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.store.auth != Auth::Ready {
            return;
        }
        // A call screen covers the window: swiping back tucks it into its bar,
        // and nothing behind it should move.
        if self.call_in_front() {
            if back {
                self.dismiss(window, cx);
            }
            return;
        }
        if self.stories_swiped(back, cx) {
            return;
        }
        // In an album the swipe steps through it; nothing behind moves.
        if self.media_viewer_swiped(back, cx) {
            return;
        }
        if self.viewer.is_some() || self.menu.is_some() || self.secret.sheet.is_some() || self.picker_is_open() {
            if back {
                self.dismiss(window, cx);
            }
        } else if self.payments_open() || self.chat_alerts_open() || self.call_history_open() || self.colour_picker_open() || self.attachments.is_some() || self.create.open || self.convo_overlay_open() || self.topics_overlay_open() || self.polls_open() || self.message_tools_open() || self.bot_request_open() || self.sharing_open() || self.admin_open() || self.schedule_open() || self.saved_open() {
            // A dialog is in front: the swipe is not for what is behind it.
        } else if self.settings.open {
            if back {
                self.dismiss(window, cx);
            }
        } else if self.recorder_busy() {
            // A swipe must never discard a recording.
        } else if over_sidebar {
            self.step_folder(back, window, cx);
        } else if !back && self.swipe_reply(at, window, cx) {
            // Swiped left over a message: replying to it.
        } else if back && self.manage.open.is_some() {
            // A side panel is showing: back means one step back in it.
            self.close_manage(cx);
        } else if back && self.info.open.is_some() {
            self.info_back(cx);
        } else if back && self.saved_escape(window, cx) {
        } else if back && self.topics_back(window, cx) {
            // Out of a forum topic, back to the forum's topics.
        } else if back && self.store.open.is_some() {
            self.close_chat(cx);
            window.focus(&self.focus, cx);
        }
    }

    fn refresh_dock_badge(&mut self) {
        let mine = if self.prefs.dock_badge { self.store.badge_count } else { 0 };
        let badge = account_notifications::remember_badge(self.account_id, mine);
        if self.dock_badge != badge {
            self.dock_badge = badge;
            set_dock_badge(badge);
        }
    }

    /// Notices are drawn by the conversation and by Settings; this covers
    /// the screens that have neither (no chat selected, signing in).
    fn render_root_notice(&self, window: &Window) -> Option<gpui::AnyElement> {
        let ready = self.store.auth == Auth::Ready;
        // In a narrow window the side panel covers the conversation, and
        // with it the conversation's own notice.
        let roomy = window.viewport_size().width >= crate::theme::px(theme::THREE_COLUMN_MIN);
        let covered = !roomy && (self.info.open.is_some() || self.manage.open.is_some());
        if ready && self.settings.open || ready && self.store.open.is_some() && !covered {
            return None;
        }
        self.notice_overlay()
    }

    fn notice_overlay(&self) -> Option<gpui::AnyElement> {
        let text = self.notice.clone()?;
        let toast = div()
            .max_w(crate::theme::px(460.))
            .px(crate::theme::px(16.))
            .py(crate::theme::px(8.))
            .rounded(crate::theme::px(theme::RADIUS_TOAST))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_lg()
            .text_size(crate::theme::px(13.))
            .child(text);
        Some(
            div()
                .absolute()
                .top(crate::theme::px(70.))
                .left_0()
                .w_full()
                .px(crate::theme::px(16.))
                .flex()
                .justify_center()
                .child(motion::appear(
                    toast,
                    gpui::ElementId::NamedInteger("root-notice-in".into(), self.notice_seq),
                    motion::MEDIUM,
                    -10.,
                ))
                .into_any_element(),
        )
    }

    fn retract_notification(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        if self.notified.remove(&(chat_id, topic)).is_some() {
            cx.dismiss_system_notification(&account_notifications::message_tag(self.account_id, chat_id, topic)).detach();
        }
    }

    fn dismiss_account_notifications(&mut self, cx: &mut Context<Self>) {
        let pending: Vec<_> = self.notified.keys().copied().collect();
        for (chat_id, topic) in pending {
            self.retract_notification(chat_id, topic, cx);
        }
        self.clear_call_notification(cx);
    }

    /// The user clicked a notification: bring the window up on that chat.
    pub fn open_from_notification(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_lock.locked {
            self.app_lock.notification = Some(tag.to_owned());
            return;
        }
        let Some((slot, tag)) = account_notifications::split_tag(tag) else { return };
        if slot != 0 && slot != self.account_id {
            return;
        }
        // A tg:// or t.me link from macOS, delivered like a banner click.
        if let Some(url) = links::link_url(tag) {
            self.open_external_link(url, window, cx);
            return;
        }
        if tag.starts_with("call-") {
            self.open_call_from_notification(window, cx);
            return;
        }
        let Some((chat_id, topic)) = notification_destination(tag) else {
            return;
        };
        window.activate_window();
        self.viewer = None;
        self.clear_search(cx);
        if topic == 0 {
            self.select_chat(chat_id, window, cx);
        } else {
            self.open_topic(chat_id, topic, window, cx);
        }
        self.scroll_to_bottom(cx);
    }

    // -- chat lists ---------------------------------------------------------

    fn load_more_chats(&mut self, key: ListKey, cx: &mut Context<Self>) {
        if self.exhausted_lists.contains(&key) || !self.loading_lists.insert(key) {
            return;
        }
        let response = self
            .store
            .td
            .request(json!({"@type": "loadChats", "chat_list": key.to_json(), "limit": 60}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.loading_lists.remove(&key);
                // TDLib answers 404 once every chat in the list is loaded.
                if result.is_err() {
                    this.exhausted_lists.insert(key);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_list(&mut self, key: ListKey, cx: &mut Context<Self>) {
        if self.list_key != key {
            self.list_key = key;
            self.note_selection_scope();
            self.chats_scroll.scroll_to_item(0, ScrollStrategy::Top);
            self.load_more_chats(key, cx);
            cx.notify();
        }
    }

    /// Chat ids currently shown in the sidebar (search results or the list).
    fn visible_chats(&mut self) -> &[i64] {
        match &self.results {
            Some(results) => results,
            None => self.store.chat_list(self.list_key),
        }
    }

    fn run_search(&mut self, cx: &mut Context<Self>) {
        let query = self.search.read(cx).text().trim().to_string();
        self.keyboard.cursor = None;
        self.search_seq += 1;
        let seq = self.search_seq;
        let previous = std::mem::take(&mut self.global.query);
        // Drop message hits immediately so a slow page cannot survive a new query.
        self.global.reset(&query);
        if query.is_empty() {
            self.results = None;
            self.held = Default::default();
            self.note_selection_scope();
            cx.notify();
            return;
        }
        self.chats_scroll.scroll_to_item(0, ScrollStrategy::Top);

        // Local results are instant; server and public results stream in after.
        let requests = [
            json!({"@type": "searchChats", "query": query, "limit": 30}),
            json!({"@type": "searchChatsOnServer", "query": query, "limit": 30}),
            json!({"@type": "searchPublicChats", "query": query}),
        ];
        // Rows that still match stay drawn until the first real ones land.
        let store = &self.store;
        self.held = self.held.narrow(self.results.as_deref().unwrap_or_default(), &previous, &query, requests.len(), |id| {
            // Match the title the row shows.
            store.chats.get(&id).map(|chat| if id == store.me { "Saved Messages" } else { chat.title.as_ref() })
        });
        // Empty immediately. Later pages only append, so a late local reply
        // cannot wipe username hits that already arrived.
        self.results = Some(Vec::new());
        self.note_selection_scope();
        for request in requests {
            let response = self.store.td.request(request);
            cx.spawn(async move |this, cx| {
                let reply = response.await;
                this.update(cx, |this, cx| {
                    if this.search_seq != seq {
                        return;
                    }
                    let Some(results) = this.results.as_mut() else { return };
                    // A failed search adds nothing but still counts as answered.
                    let ids = reply.iter().filter_map(|value| value["chat_ids"].as_array()).flatten().filter_map(Value::as_i64);
                    for id in ids {
                        if !results.contains(&id) {
                            results.push(id);
                        }
                    }
                    this.held.settle(!results.is_empty());
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        self.global_load(cx);
        cx.notify();
    }

    fn clear_search(&mut self, cx: &mut Context<Self>) {
        self.keyboard.cursor = None;
        self.search_seq += 1;
        self.results = None;
        self.held = Default::default();
        self.note_selection_scope();
        self.global.reset("");
        self.search.update(cx, |input, cx| input.clear(cx));
    }

    fn open_result(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A message highlight wins. Otherwise Enter still opens the selected
        // chat or username, or the first message when no chat matched.
        if let Some(ix) = self.global.cursor {
            if ix < self.global.hits.len() {
                self.open_global_hit(ix, window, cx);
                return;
            }
            self.global.cursor = None;
        }
        if let Some(chat_id) = self.selected_row() {
            self.global.cursor = None;
            self.select_chat(chat_id, window, cx);
            return;
        }
        // Not while held rows sit above the messages: chats are still unanswered.
        if self.results.is_some() && !self.held.active() && !self.global.hits.is_empty() {
            self.open_global_hit(0, window, cx);
        }
    }

    fn step_chat(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation_blocked() { return; }
        self.global.cursor = None;
        let open = self.store.open.as_ref().map(|o| o.chat_id);
        let chats = self.visible_chats();
        if chats.is_empty() {
            return;
        }
        let current = open.and_then(|chat| chats.iter().position(|id| *id == chat));
        let next = match current {
            Some(ix) => (ix as isize + delta).clamp(0, chats.len() as isize - 1) as usize,
            None => 0,
        };
        let chat_id = chats[next];
        self.chats_scroll.scroll_to_item(next, ScrollStrategy::Center);
        self.select_chat(chat_id, window, cx);
    }

    // -- open chat ----------------------------------------------------------

    fn select_chat(&mut self, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard.cursor = None;
        // Opening a chat always shows it, even from Settings.
        self.settings.open = false;
        self.menu = None;
        if self.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.is_none()) {
            self.uncover_open_chat(window, cx);
            self.focus_composer(window, cx);
            cx.notify();
            return;
        }
        self.save_draft(cx);
        if !self.store.chats.contains_key(&chat_id) {
            return;
        }
        // Side panels about another chat would hide this one (narrow window)
        // or keep describing the old one (wide window).
        if self.manage.open.is_some_and(|id| id != chat_id) {
            self.close_manage_fully(cx);
        }
        if self.info.open.is_some_and(|id| id != chat_id) {
            self.close_info(cx);
        }
        self.store.open_chat(chat_id);
        self.load_bot_controls(chat_id, cx);
        self.topics_chat_opened(chat_id);
        self.convo_chat_opened(chat_id, cx);
        self.recorder_chat_opened(chat_id, cx);
        self.retract_notification(chat_id, 0, cx);
        self.reply_to = None;
        self.reply_quote = None;
        self.selection = None;
        self.bulk = None;
        self.editing = None;
        self.at_bottom = true;

        let draft = self.store.chats.get(&chat_id).map(|c| c.draft.clone()).unwrap_or_default();
        let placeholder = if self.store.chats.get(&chat_id).is_some_and(|c| c.is_channel()) {
            "Broadcast"
        } else {
            "Message"
        };
        self.composer.update(cx, |input, cx| {
            input.set_draft(draft, cx);
            input.set_placeholder(placeholder, cx);
        });
        // The restored draft starts with Telegram's preview defaults, never
        // the choices last made in this chat or another.
        self.compose_links_reset();
        self.compose_links_refresh(cx);

        // Notify on scroll so we can page in history and toggle the jump button.
        if let Some(open) = &self.store.open {
            let this = cx.weak_entity();
            open.list.set_scroll_handler(move |event, _window, cx| {
                let near_top = event.visible_range.start < 12;
                let near_bottom = event.visible_range.end + 12 >= event.count;
                let at_bottom = event.is_following_tail || event.visible_range.end + 1 >= event.count;
                this.update(cx, |this, cx| {
                    if near_top {
                        this.load_history(cx);
                    }
                    if near_bottom {
                        this.convo_load_newer(cx);
                    }
                    if this.at_bottom != at_bottom {
                        this.at_bottom = at_bottom;
                        if this.account_active && at_bottom && !this.app_lock.locked {
                            this.store.mark_open_chat_read();
                        }
                        cx.notify();
                    }
                })
                .ok();
            });
        }

        self.load_history(cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    fn load_bot_controls(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        let epoch = open.epoch;
        if let Some(crate::store::ChatKind::Private { user_id }) = self.store.chats.get(&chat_id).map(|c| c.kind)
            && self.store.users.get(&user_id).is_some_and(|u| u.is_bot)
            && !self.store.bot_info.contains_key(&user_id)
        {
            let td = self.store.td.clone();
            let request = td.request(json!({"@type": "getUserFullInfo", "user_id": user_id}));
            cx.spawn(async move |this, cx| {
                let Ok(info) = request.await else { return };
                this.update(cx, |this, cx| {
                    if std::sync::Arc::ptr_eq(&td, &this.store.td)
                        && this.store.window_is(chat_id, epoch)
                        && !this.store.bot_info.contains_key(&user_id)
                    {
                        this.store.note_bot_info(user_id, &info);
                        cx.notify();
                    }
                }).ok();
            }).detach();
        }
        // The current keyboard can predate the first page of chat history.
        if let Some(id) = self.store.missing_reply_keyboard(chat_id) {
            let td = self.store.td.clone();
            let request = td.request(json!({"@type": "getMessage", "chat_id": chat_id, "message_id": id}));
            cx.spawn(async move |this, cx| {
                let Ok(message) = request.await else { return };
                this.update(cx, |this, cx| {
                    if std::sync::Arc::ptr_eq(&td, &this.store.td)
                        && this.store.window_is(chat_id, epoch)
                        && this.store.missing_reply_keyboard(chat_id) == Some(id)
                    {
                        this.store.parse_message(&message);
                        cx.notify();
                    }
                }).ok();
            }).detach();
        }
    }

    fn close_chat(&mut self, cx: &mut Context<Self>) {
        self.clear_find();
        self.recorder_cancel(cx);
        self.save_draft(cx);
        self.store.close_chat();
        self.reply_to = None;
        self.reply_quote = None;
        self.selection = None;
        self.bulk = None;
        self.editing = None;
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.compose_links_reset();
        cx.notify();
    }

    fn save_draft(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        // A forum topic keeps a draft of its own.
        if self.editing.is_none() && open.thread.as_ref().is_some_and(|t| t.topic != 0) {
            self.topics_save_draft(cx);
            return;
        }
        if self.editing.is_some() || open.thread.is_some() || open.topic_list {
            return;
        }
        let chat_id = open.chat_id;
        let text = self.composer.read(cx).formatted();
        let draft = crate::store::RichText::parse(&text);
        if let Some(chat) = self.store.chats.get_mut(&chat_id) {
            if crate::input::same_styles(&chat.draft, &draft) {
                return;
            }
            chat.draft = draft;
        }
        self.request_logged(topics::logic::draft_request(chat_id, 0, text, util::now()), cx);
    }

    fn load_history(&mut self, cx: &mut Context<Self>) {
        if self.convo_load_history(cx) {
            return;
        }
        let Some(open) = self.store.open.as_mut() else { return };
        if open.loading_older || open.reached_top {
            return;
        }
        open.loading_older = true;
        let (chat_id, epoch) = (open.chat_id, open.epoch);
        let from = open.messages.first().map(|m| m.id).unwrap_or(0);
        let response = self.store.td.request(json!({
            "@type": "getChatHistory", "chat_id": chat_id, "from_message_id": from,
            "offset": 0, "limit": 50, "only_local": false,
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let page = result.unwrap_or(Value::Null);
                let returned = page["messages"].as_array().map(|m| m.len()).unwrap_or(0);
                // A stale answer (the window was replaced or another chat
                // opened) is dropped whole; the flag is the newer request's.
                if this.store.merge_history(chat_id, epoch, &page).is_none() {
                    return;
                }
                this.fetch_custom_emoji(cx);
                let Some(open) = this.store.open.as_mut().filter(|o| o.chat_id == chat_id) else {
                    return;
                };
                if returned == 0 {
                    open.reached_top = true;
                }
                // TDLib may return a short first page from cache; keep going
                // until the viewport is comfortably full.
                let needs_more = !open.reached_top && open.messages.len() < 40;
                if needs_more {
                    this.load_history(cx);
                }
                if this.account_active && !this.app_lock.locked && this.at_bottom && window_is_active(cx) {
                    this.store.mark_open_chat_read();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        if let Some(open) = &self.store.open {
            open.list.scroll_to_end();
        }
        self.at_bottom = true;
        if self.account_active && !self.app_lock.locked { self.store.mark_open_chat_read(); }
        cx.notify();
    }

    // -- composing ----------------------------------------------------------

    fn composer_changed(&mut self, cx: &mut Context<Self>) {
        self.inline_bot_refresh(cx);
        self.compose_links_refresh(cx);
        // The command list follows the input, including when the slash is erased.
        let Some(open) = &self.store.open else { return };
        if let Some(crate::store::ChatKind::Private { user_id }) = self.store.chats.get(&open.chat_id).map(|c| c.kind)
            && self.store.bot_info.contains_key(&user_id)
        {
            cx.notify();
        }
        if self.composer.read(cx).is_empty() || self.editing.is_some() {
            return;
        }
        let now = Instant::now();
        if self.last_typing_sent.is_some_and(|at| now.duration_since(at) < Duration::from_secs(4)) {
            return;
        }
        self.last_typing_sent = Some(now);
        let mut request = json!({
            "@type": "sendChatAction", "chat_id": open.chat_id,
            "action": {"@type": "chatActionTyping"},
        });
        self.topics_decorate_action(&mut request);
        self.store.td.send(request);
    }

    fn send(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.convo_intercept_submit(cx) {
            return;
        }
        self.send_composed(None, cx);
    }

    fn send_composed(&mut self, effect: Option<i64>, cx: &mut Context<Self>) {
        self.dispatch_text(effect, schedule::Delivery::now(), cx);
    }

    /// Text send, including a silent or scheduled delivery captured with the reply.
    fn dispatch_text(&mut self, effect: Option<i64>, delivery: schedule::Delivery, cx: &mut Context<Self>) {
        let Some(chat_id) = self.store.open.as_ref().map(|o| o.chat_id) else { return };
        if let Some(message_id) = self.editing {
            self.submit_edit(message_id, cx);
            return;
        }
        let input = self.composer.read(cx);
        if input.text().trim().is_empty() {
            return;
        }
        let formatted = parse_outgoing(input.formatted());
        let mut content = json!({
            "@type": "inputMessageText",
            "text": self.convo_outgoing_text(formatted),
            "clear_draft": true,
        });
        // The preview as arranged in the bar; a secret chat may still turn it off.
        if let Some(options) = self.compose_links_options() {
            content["link_preview_options"] = options;
        }

        let mut request = json!({
            "@type": "sendMessage", "chat_id": chat_id, "input_message_content": content,
        });
        if let Some(reply) = self.reply_to.take() {
            request["reply_to"] = reply_target(reply, self.reply_quote.take().as_ref());
        }
        if let Some(id) = effect {
            request["options"] = picker::effect_options(id);
        }
        self.convo_decorate_send(&mut request);
        self.secret_decorate_send(&mut request);
        schedule::decorate(&mut request, delivery);
        self.request_logged(request, cx);
        if delivery.shows_in_history() {
            self.scroll_to_bottom(cx);
        }
        self.last_typing_sent = None;
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.compose_links_reset();
        cx.notify();
    }

    /// Send the edit in the composer. It stays there, still an edit, until
    /// Telegram accepts it: a refused one can be fixed and sent again.
    fn submit_edit(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some((chat_id, epoch)) = self.store.open.as_ref().map(|o| (o.chat_id, o.epoch)) else { return };
        let rich = self.composer.read(cx).rich_text();
        // Seeded from the message, so a disabled or arranged preview stays
        // as it was unless changed in the bar.
        let preview = self.compose_links_options();
        let unchanged = match self.store.find_message(message_id) {
            Some(message) => !self.compose_links_changed() && crate::input::same_styles(&message.markdown_source(), &rich),
            None => {
                self.show_notice("That message is no longer available.", cx);
                return;
            }
        };
        // Telegram refuses an edit that changes nothing.
        if unchanged {
            self.end_edit(cx);
            cx.notify();
            return;
        }
        let formatted = crate::input::formatted_text(&rich.text, &rich.custom_emoji, &rich.entities, true);
        let text = self.convo_edited_text(parse_outgoing(formatted));
        let Some(mut request) = self.store.find_message(message_id).and_then(|m| m.edit_request(text)) else { return };
        if let Some(options) = preview.filter(|_| request["@type"] == "editMessageText") {
            request["input_message_content"]["link_preview_options"] = options;
        }
        // One answer at a time: a second Enter must not send the edit twice.
        let Some(ticket) = self.edit.submit() else { return };
        let td = self.store.td.clone();
        let response = td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // After a switch of chat or topic, or another edit, the
                // composer holds something this answer has no say over.
                let current = this.edit.settle(ticket)
                    && this.editing == Some(message_id)
                    && std::sync::Arc::ptr_eq(&td, &this.store.td)
                    && this.store.window_is(chat_id, epoch);
                match result {
                    // Typed on while it was sent: that is a further edit.
                    Ok(_) if current && this.composer.read(cx).rich_text() == rich => {
                        this.end_edit(cx);
                        cx.notify();
                    }
                    Ok(_) => {}
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Leave edit mode, giving the composer back the draft and reply it held
    /// before the edit.
    fn end_edit(&mut self, cx: &mut Context<Self>) {
        if self.editing.take().is_none() {
            return;
        }
        let unsent = self.edit.end();
        self.reply_to = unsent.reply_to;
        self.reply_quote = unsent.reply_quote;
        self.composer.update(cx, |input, cx| input.set_draft(unsent.draft, cx));
        self.convo_restore_mentions(unsent.mentions);
        self.compose_links_refresh(cx);
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        let (chat_id, epoch) = (open.chat_id, open.epoch);
        let td = self.store.td.clone();
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Preview".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                this.update(cx, |this, cx| {
                    if std::sync::Arc::ptr_eq(&td, &this.store.td) && this.store.window_is(chat_id, epoch) {
                        this.preview_attachments(paths, cx);
                    } else {
                        this.show_notice("Conversation changed. Choose the files again.", cx);
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn dropped(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        self.drop_hover = false;
        self.preview_attachments(paths.paths().to_vec(), cx);
    }

    // -- message actions ----------------------------------------------------

    fn start_quote(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(range) = self.selected_range(id) else {
            self.show_notice("Select the text again", cx);
            return;
        };
        let Some(message) = self.store.find_message(id) else { return };
        if !self.message_props(message).reply { return; }
        match quote::build(message, range, self.store.quote_limit) {
            Ok(quote) => {
                self.start_reply(id, window, cx);
                self.reply_quote = Some(quote);
            }
            Err(error) => self.show_notice(error, cx),
        }
    }

    fn start_reply(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        // Replying ends an edit: the reply is for the draft that returns.
        self.end_edit(cx);
        self.selection = None;
        self.reply_quote = None;
        self.reply_to = Some(message_id);
        self.focus_composer(window, cx);
        cx.notify();
    }

    fn start_edit(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        // Only what the menu offers, however the request got here.
        if self.store.find_message(message_id).is_some_and(|m| self.message_props(m).edit) {
            self.begin_edit(message_id, window, cx);
        }
        cx.notify();
    }

    /// Put a message's text (or caption) in the composer to be edited. The
    /// caller has checked that the message may be.
    fn begin_edit(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(message) = self.store.find_message(message_id) else { return };
        let text = message.markdown_source();
        let unsent = self.editing.is_none().then(|| {
            // Telegram keeps the draft too, in case the edit is never left.
            self.save_draft(cx);
            let draft = self.composer.read(cx).rich_text();
            Unsent {
                draft,
                reply_to: self.reply_to.take(),
                reply_quote: self.reply_quote.take(),
                mentions: self.convo_take_mentions(),
            }
        });
        self.edit.begin(unsent);
        self.selection = None;
        self.editing = Some(message_id);
        self.composer.update(cx, |input, cx| input.set_draft(text, cx));
        self.compose_links_refresh(cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Up in an empty composer: edit the newest message that allows it. The
    /// guess that picks the message is checked with Telegram first, as the
    /// menu's Edit is.
    fn edit_last_message(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let (chat_id, epoch) = (open.chat_id, open.epoch);
        let Some(message) = open.messages.iter().rev().find(|m| self.message_props(m).edit) else { return };
        let message_id = message.id;
        let td = self.store.td.clone();
        let response = td.request(json!({
            "@type": "getMessageProperties", "chat_id": message.chat_id, "message_id": message_id,
        }));
        cx.spawn(async move |this, cx| {
            let Ok(found) = response.await else { return };
            this.update(cx, |this, cx| {
                this.in_window(cx, move |this, window, cx| {
                    // Still the same empty composer the arrow was pressed in.
                    if !std::sync::Arc::ptr_eq(&td, &this.store.td)
                        || !this.store.window_is(chat_id, epoch)
                        || this.editing.is_some()
                        || !this.composer.read(cx).is_empty()
                    {
                        return;
                    }
                    let Some(message) = this.store.find_message(message_id) else { return };
                    if this.secret_props(message.chat_id, this.props_from(&found, message)).edit {
                        this.begin_edit(message_id, window, cx);
                    }
                });
            })
            .ok();
        })
        .detach();
    }

    fn cancel_compose_mode(&mut self, cx: &mut Context<Self>) {
        self.selection = None;
        if self.editing.is_some() {
            // The draft comes back, and with it the reply it was written as.
            self.end_edit(cx);
        } else {
            self.reply_to = None;
            self.reply_quote = None;
        }
        cx.notify();
    }

    fn copy_message(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        if let Some(message) = self.store.find_message(message_id).filter(|m| self.message_props(m).copy) {
            use crate::store::Content;
            let text = message.copy_text();
            let range = self.selected_range(message_id).unwrap_or(0..text.len());
            // Formatting goes along, for pasting into a composer.
            let rich = match &message.content {
                Content::Text(rich) => Some(rich),
                Content::Photo { caption, .. }
                | Content::Video { caption, .. }
                | Content::Document { caption, .. }
                | Content::Audio { caption, .. }
                | Content::Voice { caption, .. } => Some(caption),
                _ => None,
            };
            match rich.filter(|rich| rich.text == text).and_then(|rich| crate::input::slice_rich(rich, range.clone())) {
                Some(slice) => cx.write_to_clipboard(crate::input::clipboard_item(&slice)),
                None => {
                    if let Some(slice) = text.get(range) {
                        cx.write_to_clipboard(ClipboardItem::new_string(slice.to_string()));
                    }
                }
            }
        }
        cx.notify();
    }

    fn delete_message(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(chat_id) = self.store.open.as_ref().map(|o| o.chat_id) else { return };
        self.request_logged(
            json!({
                "@type": "deleteMessages", "chat_id": chat_id,
                "message_ids": [message_id], "revoke": true,
            }),
            cx,
        );
        cx.notify();
    }

    /// Open a downloaded file with the default app, downloading first if needed.
    fn open_file(&mut self, file_id: i32, cx: &mut Context<Self>) {
        if file_id == 0 {
            return;
        }
        match self.store.file_path(file_id) {
            Some(path) => cx.open_with_system(std::path::Path::new(path.as_ref())),
            None => {
                // Listed under Data and Storage as the user's own download.
                self.store.download_asked(file_id, 32);
                self.open_when_ready.insert(file_id);
            }
        }
        cx.notify();
    }

    // -- chat actions -------------------------------------------------------

    fn toggle_pin(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let key = self.list_key;
        let Some(chat) = self.store.chats.get(&chat_id) else { return };
        self.request_logged(
            json!({
                "@type": "toggleChatIsPinned", "chat_list": key.to_json(),
                "chat_id": chat_id, "is_pinned": !chat.is_pinned(key),
            }),
            cx,
        );
        cx.notify();
    }

    fn toggle_mute(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(chat) = self.store.chats.get(&chat_id) else { return };
        let mute = !self.store.is_muted(chat);
        let td = self.store.td.clone();
        let response = td.request(json!({"@type": "getChat", "chat_id": chat_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                let mut chat = match result {
                    Ok(chat) => chat,
                    Err(error) => return this.show_notice(error.to_string(), cx),
                };
                let Some(settings) = mute_settings(chat["notification_settings"].take(), mute) else {
                    return this.show_notice("Couldn’t load notification settings.", cx);
                };
                this.request_logged(json!({
                    "@type": "setChatNotificationSettings", "chat_id": chat_id,
                    "notification_settings": settings,
                }), cx);
            }).ok();
        }).detach();
        cx.notify();
    }

    fn toggle_read(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(chat) = self.store.chats.get(&chat_id) else { return };
        if chat.unread > 0 || chat.marked_unread {
            if chat.marked_unread {
                self.request_logged(
                    json!({"@type": "toggleChatIsMarkedAsUnread", "chat_id": chat_id, "is_marked_as_unread": false}),
                    cx,
                );
            }
            if let Some(last) = chat.last.as_ref().filter(|_| chat.unread > 0) {
                self.request_logged(
                    json!({
                        "@type": "viewMessages", "chat_id": chat_id,
                        "message_ids": [last.id], "force_read": true,
                    }),
                    cx,
                );
            }
        } else {
            self.request_logged(
                json!({"@type": "toggleChatIsMarkedAsUnread", "chat_id": chat_id, "is_marked_as_unread": true}),
                cx,
            );
        }
        cx.notify();
    }

    fn toggle_archive(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let target = if self.list_key == ListKey::Archive { ListKey::Main } else { ListKey::Archive };
        self.request_logged(
            json!({"@type": "addChatToList", "chat_id": chat_id, "chat_list": target.to_json()}),
            cx,
        );
        cx.notify();
    }

    fn log_out(&mut self, cx: &mut Context<Self>) {
        accounts::forget_badge(self.account_id);
        self.menu = None;
        self.settings.open = false;
        self.close_chat_alerts();
        self.close_call_history();
        self.close_colour_picker();
        self.recorder_cancel(cx);
        self.store.close_chat();
        self.request_logged(json!({"@type": "logOut"}), cx);
        cx.notify();
    }

    // -- misc ---------------------------------------------------------------

    fn schedule_typing_expiry(&mut self, cx: &mut Context<Self>) {
        if self.typing_timer {
            return;
        }
        self.typing_timer = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(active) = this.update(cx, |this, cx| {
                    // Redraw only when an indicator actually ran out.
                    if this.store.expire_typing() {
                        cx.notify();
                    }
                    let active = this.store.has_typing();
                    if !active {
                        this.typing_timer = false;
                    }
                    active
                }) else {
                    break;
                };
                if !active {
                    break;
                }
            }
        })
        .detach();
    }

    /// Escape: close the innermost thing that is open.
    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.call_in_front() {
            // A ringing call cannot be minimized. Still consume Escape.
            let _ = self.minimize_group_call(cx) || self.minimize_call(cx);
        } else if self.stories_dismiss(cx) {
        } else if self.viewer.is_some() {
            self.close_media_viewer(window, cx);
        } else if self.payments_escape(cx) {
        } else if self.chat_alerts_escape(cx) {
        } else if self.call_history_escape(cx) {
        } else if self.colour_picker_escape(cx) {
        } else if self.folders_open() {
            self.close_folders(cx);
        } else if self.polls_dismiss(window, cx) {
        } else if self.selection_escape(cx) {
        } else if self.menu.take().is_some() {
            self.restore_popup_focus(window, cx);
            cx.notify();
        } else if self.schedule_dismiss(cx) {
        } else if self.attachments.is_some() {
            self.dismiss_attachments(cx);
        } else if self.secret_dismiss(cx) {
        } else if self.create.open {
            self.close_create(cx);
        } else if self.saved_escape(window, cx) {
        } else if self.topics_overlay_open() {
            self.topics_dismiss(window, cx);
        } else if self.admin_dismiss(cx) {
        } else if self.message_tools_open() {
            self.close_message_tools(cx);
        } else if self.bot_request_open() {
            self.close_bot_request(cx);
        } else if self.sharing_open() {
            self.close_sharing(cx);
            self.focus_composer(window, cx);
        } else if self.convo_overlay_open() {
            self.convo_dismiss(cx);
        } else if self.settings.open && self.emoji_status_escape(cx) {
        } else if self.settings.open {
            self.settings_escape(cx);
            if !self.settings.open {
                self.restore_settings_focus(window, cx);
            }
        } else if self.close_picker(window, cx) || self.recorder_dismiss(cx) {
        } else if self.find_open() {
            self.close_find(window, cx);
        } else if self.topics_dismiss(window, cx) || self.convo_dismiss(cx) {
        } else if self.manage.open.is_some() {
            self.close_manage(cx);
        } else if self.info.open.is_some() {
            // One screen back; closes the panel from its first screen.
            self.info_back(cx);
        } else if self.dismiss_bot_menu(cx) {
        } else if self.bulk_escape() {
            cx.notify();
        } else if self.selection.take().is_some() {
            cx.notify();
        } else if self.reply_to.is_some() || self.editing.is_some() {
            self.cancel_compose_mode(cx);
        } else if self.results.is_some() || !self.search.read(cx).is_empty() {
            self.clear_search(cx);
            if self.store.open.is_some() {
                self.focus_composer(window, cx);
            }
            cx.notify();
        } else if self.store.open.is_some() {
            self.close_chat(cx);
            window.focus(&self.focus, cx);
        }
    }

    fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.navigation_blocked() { return; }
        self.close_settings(cx);
        window.focus(&self.search.focus_handle(cx), cx);
        cx.notify();
    }
}

/// How Telegram shows a local file when it is sent as media.
#[derive(Clone, Copy, Debug, PartialEq)]
enum AttachmentKind {
    Photo,
    Video,
    Animation,
    Audio,
    Document,
}

impl AttachmentKind {
    /// Photos and videos can share an album.
    fn albumable(self) -> bool {
        matches!(self, AttachmentKind::Photo | AttachmentKind::Video)
    }
}

fn attachment_kind(path: &std::path::Path) -> AttachmentKind {
    match util::extension(&path.to_string_lossy()).as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "heic" => AttachmentKind::Photo,
        "mp4" | "m4v" | "mov" => AttachmentKind::Video,
        "gif" => AttachmentKind::Animation,
        "mp3" | "m4a" | "aac" | "flac" | "wav" => AttachmentKind::Audio,
        _ => AttachmentKind::Document,
    }
}

/// A local file sent as it is, whatever it holds.
fn document_content(path: &std::path::Path, caption: Value) -> Value {
    json!({
        "@type": "inputMessageDocument",
        "document": {"@type": "inputDocument", "document": {"@type": "inputFileLocal", "path": path.to_string_lossy()}},
        "caption": caption,
    })
}

/// A local file sent the way Telegram shows its kind: a photo, video, GIF or
/// track; anything else as a document.
fn attachment_content(path: &std::path::Path, caption: Value) -> Value {
    let file = json!({"@type": "inputFileLocal", "path": path.to_string_lossy()});
    match attachment_kind(path) {
        AttachmentKind::Photo => {
            let (width, height) = stories::photo_dimensions(path).unwrap_or_default();
            json!({
                "@type": "inputMessagePhoto",
                "photo": {"@type": "inputPhoto", "photo": file, "added_sticker_file_ids": [], "width": width, "height": height},
                "caption": caption,
                "show_caption_above_media": false,
                "has_spoiler": false,
            })
        }
        AttachmentKind::Video => {
            let (width, height, duration) = stories::av_facts(path).unwrap_or_default();
            json!({
                "@type": "inputMessageVideo",
                "video": {
                    "@type": "inputVideo", "video": file, "start_timestamp": 0, "added_sticker_file_ids": [],
                    "duration": duration, "width": width, "height": height, "supports_streaming": true,
                },
                "caption": caption,
                "show_caption_above_media": false,
                "has_spoiler": false,
            })
        }
        AttachmentKind::Animation => {
            let (width, height) = stories::photo_dimensions(path).unwrap_or_default();
            json!({
                "@type": "inputMessageAnimation",
                "animation": {
                    "@type": "inputAnimation", "animation": file, "added_sticker_file_ids": [],
                    "duration": 0, "width": width, "height": height,
                },
                "caption": caption,
                "show_caption_above_media": false,
                "has_spoiler": false,
            })
        }
        AttachmentKind::Audio => {
            let (_, _, duration) = stories::av_facts(path).unwrap_or_default();
            json!({
                "@type": "inputMessageAudio",
                "audio": {"@type": "inputAudio", "audio": file, "duration": duration, "title": "", "performer": ""},
                "caption": caption,
            })
        }
        AttachmentKind::Document => document_content(path, caption),
    }
}

// TDLib replaces the whole object, including per-chat exceptions.
/// TDLib emits `updateNotificationGroup` only after this option is positive.
fn notification_group_option() -> Value {
    json!({
        "@type": "setOption",
        "name": "notification_group_count_max",
        "value": {"@type": "optionValueInteger", "value": 10},
    })
}

fn mute_settings(mut settings: Value, mute: bool) -> Option<Value> {
    if settings["@type"] != "chatNotificationSettings" {
        return None;
    }
    settings["use_default_mute_for"] = json!(false);
    settings["mute_for"] = json!(if mute { 366 * 86_400 } else { 0 });
    Some(settings)
}

#[cfg(test)]
fn notification_tag(chat_id: i64, topic: i32) -> String {
    account_notifications::message_tag(0, chat_id, topic)
}

fn notification_destination(tag: &str) -> Option<(i64, i32)> {
    account_notifications::message_destination(tag)
}

#[test]
fn notification_tags_keep_their_own_topic() {
    for target in [(5, 0), (-100, 1), (-100, 8)] {
        assert_eq!(notification_destination(&notification_tag(target.0, target.1)), Some(target));
    }
    assert_eq!(notification_destination("chat--100:bad"), None);
}

/// Show the unread count on the Dock icon (empty when zero).
pub(super) fn set_dock_badge(count: i32) {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use objc2_foundation::NSString;

    let Some(main_thread) = MainThreadMarker::new() else { return };
    let label = (count > 0).then(|| NSString::from_str(&util::compact_count(count)));
    let tile = NSApplication::sharedApplication(main_thread).dockTile();
    #[allow(unused_unsafe)]
    unsafe {
        tile.setBadgeLabel(label.as_deref());
    }
}

/// Bounce the Dock icon once to signal a new message while in the background.
fn bounce_dock_icon() {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSRequestUserAttentionType};

    let Some(main_thread) = MainThreadMarker::new() else { return };
    #[allow(unused_unsafe)]
    unsafe {
        NSApplication::sharedApplication(main_thread)
            .requestUserAttention(NSRequestUserAttentionType::InformationalRequest);
    }
}

fn window_is_active(cx: &App) -> bool {
    cx.active_window().is_some()
}

/// Whether macOS currently draws this window light.
fn system_light(window: &Window) -> bool {
    matches!(window.appearance(), gpui::WindowAppearance::Light | gpui::WindowAppearance::VibrantLight)
}

/// TDLib counts UTF-16 units in the trimmed text. Ignore any entity that
/// doesn't survive trimming or no longer points to a valid byte range.
fn emoji_text(raw: &str, emoji: &[(std::ops::Range<usize>, i64)]) -> Value {
    crate::input::formatted_text(raw, emoji, &[], true)
}

/// Apply Telegram markdown (**bold**, __italic__, `code`, links) via TDLib's
/// synchronous parser; fall back to plain text if it doesn't parse.
fn format_outgoing(text: &str) -> Value {
    format_with_emoji(text, &[])
}

fn format_with_emoji(raw: &str, emoji: &[(std::ops::Range<usize>, i64)]) -> Value {
    parse_outgoing(emoji_text(raw, emoji))
}

/// Parse the markdown in a `formattedText` that may already carry entities
/// (custom emoji, pasted or shortcut styles); TDLib moves them past the markers.
fn parse_outgoing(plain: Value) -> Value {
    match td::execute(&json!({"@type": "parseMarkdown", "text": plain})) {
        Some(parsed) if parsed["@type"] == "formattedText" => parsed,
        _ => plain,
    }
}

impl Hotline {
    pub(in crate::ui) fn attach_shell(&mut self, shell: gpui::WeakEntity<accounts::Accounts>) {
        self.shell = Some(shell);
    }

    pub(in crate::ui) fn account_label(&self) -> SharedString {
        if self.store.auth == crate::store::Auth::Ready {
            self.store.users.get(&self.store.me).map(|user| user.name.clone()).filter(|name| !name.is_empty()).unwrap_or_else(|| "Account".into())
        } else if self.account_id == 0 {
            "Sign in".into()
        } else {
            "New account".into()
        }
    }

    pub(in crate::ui) fn signed_in(&self) -> bool {
        self.store.auth == crate::store::Auth::Ready
    }

    pub(in crate::ui) fn session_locked(&self) -> bool {
        self.app_lock.locked
    }

    pub(in crate::ui) fn switch_blocked(&self) -> bool {
        !accounts::switch_allowed(self.app_lock.locked, self.recorder_busy(), self.store.call.is_some() || self.group_call_active())
    }

    pub(in crate::ui) fn other_accounts(&self, cx: &App) -> Vec<accounts::AccountRow> {
        self.shell.as_ref().and_then(|shell| shell.upgrade()).map(|shell| shell.read(cx).others(self.account_id, cx)).unwrap_or_default()
    }

    /// A new slot opened from an already unlocked session stays unlocked.
    pub(in crate::ui) fn adopt_unlocked_session(&mut self, cx: &mut Context<Self>) {
        self.app_lock.mirror_settings(self.app_lock.enabled, self.app_lock.minutes, false);
        if self.app_lock.enabled {
            app_lock::publish_policy(&self.app_lock);
        }
        self.announced_lock = None;
        cx.notify();
    }

    fn adopt_shared_lock(&mut self, cx: &mut Context<Self>) {
        let Some(policy) = app_lock::current_policy() else { return };
        self.app_lock.mirror_settings(policy.enabled, policy.minutes, policy.locked);
        self.announced_lock = None;
        if policy.enabled && policy.locked {
            self.app_lock.locked = false;
            self.lock_now(cx);
        }
    }

    pub(in crate::ui) fn mirror_app_lock(&mut self, locked: bool, cx: &mut Context<Self>) {
        if self.account_active {
            return;
        }
        let policy = app_lock::current_policy().unwrap_or(app_lock::Policy {
            enabled: self.app_lock.enabled,
            minutes: self.app_lock.minutes,
            locked,
        });
        self.app_lock.mirror_settings(policy.enabled, policy.minutes, locked);
        self.announced_lock = None;
        if self.app_lock.locked {
            self.app_lock.locked = false;
            self.lock_now(cx);
        } else {
            cx.notify();
        }
    }

    pub(in crate::ui) fn set_account_active(&mut self, active: bool, cx: &mut Context<Self>) {
        if self.account_active == active {
            return;
        }
        self.account_active = active;
        if active {
            self.adopt_shared_lock(cx);
            self.window_active = window_is_active(cx);
            motion::set_window_active(self.window_active);
            self.pending_focus = true;
            if !self.app_lock.locked {
                self.arm_auto_lock(cx);
            }
            if self.window_active && !self.app_lock.locked {
                self.store.mark_open_chat_read();
            }
            if self.store.call.is_some() {
                self.call_changed(cx);
            }
            let groups: Vec<i32> = self.store.group_calls.keys().copied().collect();
            for id in groups {
                self.group_call_changed(id, cx);
            }
        } else {
            self.app_lock.suspend_background();
            self.links.leave();
            // A Mini App belongs to the account in front.
            self.close_mini_app(cx);
            // So are bot dialogs, which may hold a typed password.
            self.close_bot_request(cx);
            // And a contact or location about to be sent; live locations go on.
            self.close_sharing(cx);
            // Moderation dialogs and their armed confirmations too.
            self.close_admin(cx);
            // And the recent calls sheet, with any page or clear in flight.
            self.close_call_history();
            self.close_colour_picker();
            self.window_active = false;
            self.stop_playback(cx);
        }
        cx.notify();
    }

    pub(in crate::ui) fn queue_notification(&mut self, tag: String) {
        self.queued_notification = Some(tag);
    }

    pub(in crate::ui) fn close_client(&self) {
        self.store.td.send(json!({"@type": "close"}));
    }

    /// Install this slot's appearance and accent. True when the palette changed.
    fn apply_palette(&self, window: &Window) -> bool {
        theme::apply(self.prefs.appearance, self.prefs.accent, system_light(window))
    }

    /// Settings: choose an appearance and/or accent, save, share and repaint.
    pub(in crate::ui) fn set_palette_prefs(
        &mut self,
        appearance: Option<theme::Appearance>,
        accent: Option<theme::Accent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = (self.prefs.appearance, self.prefs.accent);
        self.prefs.appearance = appearance.unwrap_or(before.0);
        self.prefs.accent = accent.unwrap_or(before.1);
        if (self.prefs.appearance, self.prefs.accent) == before {
            return;
        }
        self.prefs.save();
        self.share_prefs(cx);
        self.apply_palette(window);
        window.refresh();
        cx.notify();
    }

    /// Prefs are stored once and cloned into every slot. Push this slot's copy
    /// after the update returns so the shell can write the others without
    /// borrowing this entity (or itself) twice.
    fn share_prefs(&mut self, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.as_ref().and_then(|shell| shell.upgrade()) else { return };
        let prefs = self.prefs.clone();
        let id = self.account_id;
        cx.defer(move |cx| {
            shell.update(cx, |accounts, cx| accounts.copy_prefs(id, prefs, cx));
        });
    }

    /// Installed from another slot. Unchanged prefs return immediately so a
    /// copy cannot bounce back through `share_prefs`.
    pub(in crate::ui) fn take_shared_prefs(&mut self, prefs: Prefs, cx: &mut Context<Self>) {
        if self.prefs == prefs {
            return;
        }
        self.prefs = prefs;
        self.store.auto_download = self.prefs.auto_download;
        self.refresh_dock_badge();
        cx.notify();
    }

    fn request_switch(&mut self, id: u32, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.as_ref().and_then(|shell| shell.upgrade()) else { return };
        // After this update returns, so the shell is not leased reentrantly.
        cx.defer(move |cx| {
            shell.update(cx, |accounts, cx| { let _ = accounts.switch_to(id, cx); });
        });
    }

    fn request_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = window.window_handle();
        cx.defer(move |cx| {
            handle.update(cx, |_, window, cx| {
                if let Some(Some(root)) = window.root::<accounts::Accounts>() {
                    root.update(cx, |accounts, cx| accounts.add_account(window, cx));
                }
            }).ok();
        });
    }

    fn request_return(&mut self, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.as_ref().and_then(|shell| shell.upgrade()) else { return };
        cx.defer(move |cx| {
            shell.update(cx, |accounts, cx| accounts.go_back(cx));
        });
    }

    fn request_remove_slot(&mut self, cx: &mut Context<Self>) {
        let Some(shell) = self.shell.as_ref().and_then(|shell| shell.upgrade()) else { return };
        let id = self.account_id;
        cx.defer(move |cx| {
            shell.update(cx, |accounts, cx| accounts.remove_logged_out(id, cx));
        });
    }

    /// Rebuild slot 0 after this update, on the window that owns the shell.
    fn request_replace_slot(&mut self, cx: &mut Context<Self>) {
        let Some(handle) = cx.active_window().or_else(|| cx.windows().into_iter().next()) else { return };
        let id = self.account_id;
        cx.defer(move |cx| {
            handle.update(cx, |_, window, cx| {
                if let Some(Some(root)) = window.root::<accounts::Accounts>() {
                    root.update(cx, |accounts, cx| accounts.replace_closed_slot(id, window, cx));
                }
            }).ok();
        });
    }

    fn sync_account_shell(&mut self, cx: &mut Context<Self>) {
        if !self.account_active {
            return;
        }
        let policy = app_lock::Policy {
            enabled: self.app_lock.enabled,
            minutes: self.app_lock.minutes,
            locked: self.app_lock.locked,
        };
        let changed = self.announced_lock != Some(policy);
        if changed {
            self.announced_lock = Some(policy);
            app_lock::publish_policy(&self.app_lock);
        }
        let deliver = self.queued_notification.is_some();
        if !changed && !deliver {
            return;
        }
        let Some(shell) = self.shell.as_ref().and_then(|shell| shell.upgrade()) else { return };
        let locked = policy.locked;
        cx.defer(move |cx| {
            shell.update(cx, |accounts, cx| {
                if changed {
                    accounts.mirror_lock(locked, cx);
                }
                if !locked {
                    accounts.flush_deferred(cx);
                }
            });
        });
    }
}

impl Render for Hotline {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_account_shell(cx);
        // Catch a palette that changed without an event (a slot switch or a
        // shared prefs copy); the shell already painted, so redraw once more.
        if self.account_active && self.apply_palette(window) {
            window.on_next_frame(|window, _| window.refresh());
        }
        if self.account_active && self.pending_focus && !self.app_lock.locked {
            self.pending_focus = false;
            window.focus(&self.focus, cx);
        }
        if self.account_active && !self.app_lock.locked {
            if let Some(tag) = self.queued_notification.take() {
                self.open_from_notification(&tag, window, cx);
            }
            self.open_waiting_link(cx);
        }
        if self.app_lock.locked {
            self.bulk = None;
            return self.lock_screen(window, cx);
        }
        self.bulk_sync();
        let frame = frame_log::begin();
        let ready = self.store.auth == Auth::Ready;
        self.track_motion();
        if self.attachments.as_ref().is_some_and(|p| !p.matches(&self.store, self.reply_to, self.reply_quote.as_ref())) {
            self.cancel_attachments(cx);
        }
        self.sync_modal_focus(window, cx);
        // An id here would make GPUI track pressed state across the entire
        // window and refresh every cached region on mouse down and up.
        let root = div()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .text_size(crate::theme::px(14.))
            .line_height(crate::theme::px(20.))
            .font_family(".SystemUIFont")
            .track_focus(&self.focus)
            .when(self.app_lock.enabled, |root| root
                .capture_any_mouse_down(cx.listener(|this, _, _, cx| {
                    this.lock_activity(cx);
                    if this.app_lock.locked { cx.stop_propagation(); }
                }))
                .capture_key_down(cx.listener(|this, _, _, cx| {
                    this.lock_activity(cx);
                    if this.app_lock.locked { cx.stop_propagation(); }
                })))
            .capture_any_mouse_down(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                this.menu_request += 1;
                this.plain_press = event.button == gpui::MouseButton::Left && event.click_count == 1 && !event.modifiers.modified();
                if event.button == gpui::MouseButton::Left && this.menu.is_none() && this.selection.take().is_some() {
                    cx.notify();
                }
            }))
            .on_action(cx.listener(|this, _: &crate::input::Copy, _, cx| {
                if !this.app_lock.locked && let Some(id) = this.selection.as_ref().map(|s| s.id)
                    && this.selected_range(id).is_some()
                {
                    this.copy_message(id, cx);
                } else if !this.app_lock.locked && this.bulk_copy_key(cx) {
                } else {
                    cx.propagate();
                }
            }))
            // Files and images pasted into the composer, which passes them on.
            .on_action(cx.listener(|this, _: &crate::input::Paste, window, cx| this.paste_files(window, cx)))
            .on_key_down(cx.listener(|this, event, window, cx| {
                if !this.global_search_key(event, window, cx) {
                    this.navigate(event, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusChats, window, cx| {
                this.global.cursor = None;
                this.focus_chats(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FocusComposer, window, cx| this.focus_composer(window, cx)))
            .on_action(cx.listener(|this, _: &keyboard::ReplyPrevious, window, cx| this.step_reply(true, window, cx)))
            .on_action(cx.listener(|this, _: &keyboard::ReplyNext, window, cx| this.step_reply(false, window, cx)))
            .on_action(cx.listener(|this, _: &NextFolder, window, cx| this.step_folder(false, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousFolder, window, cx| this.step_folder(true, window, cx)))
            .on_action(cx.listener(|this, _: &ChatMenu, window, cx| this.chat_menu(window, cx)))
            .on_action(cx.listener(|this, _: &FindMessages, w, cx| this.open_find(w, cx)))
            .on_action(cx.listener(|this, _: &ZoomIn, w, cx| this.change_zoom(10, w, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, w, cx| this.change_zoom(-10, w, cx)))
            .on_action(cx.listener(|this, _: &ResetZoom, w, cx| this.change_zoom(0, w, cx)))
            .on_action(cx.listener(|_, _: &Quit, _, cx| {
                cx.quit();
            }))
            .on_action(cx.listener(|this, _: &LockApp, _, cx| {
                if this.app_lock.enabled { this.lock_now(cx); }
                else { this.show_notice("Enable Touch ID in Settings → Privacy and Security first.", cx); }
            }))
            .on_action(cx.listener(|this, _: &HideApp, _, cx| { this.lock_on_hide(cx); cx.hide(); }))
            .on_action(cx.listener(|this, _: &Minimize, window, cx| { this.lock_on_hide(cx); window.minimize_window(); }))
            .on_action(cx.listener(|this, _: &LogOut, _, cx| this.log_out(cx)))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if !this.navigation_blocked() {
                    this.open_settings(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &CheckForUpdates, _, cx| this.check_for_updates(true, cx)))
            .on_action(cx.listener(|this, _: &NewChat, window, cx| {
                if !this.navigation_blocked() {
                    this.open_create(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ChatInfo, window, cx| {
                if this.navigation_blocked() { return; }
                if this.info.open.is_some() || this.manage.open.is_some() {
                    // Close fully, whatever sub-page is showing.
                    this.close_manage_fully(cx);
                    this.close_info(cx);
                } else if let Some(chat_id) = this.store.open.as_ref().map(|o| o.chat_id) {
                    this.open_info(chat_id, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| this.dismiss(window, cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| this.focus_search(window, cx)))
            .on_action(cx.listener(|this, _: &NextChat, window, cx| this.step_chat(1, window, cx)))
            .on_action(cx.listener(|this, _: &PreviousChat, window, cx| this.step_chat(-1, window, cx)))
            .map(|root| {
                if ready {
                    // Floating rounded panels on the black canvas. Each column is
                    // its own cached view (see `region`), so a hover or animation
                    // in one column doesn't redraw the others.
                    let gap = crate::theme::px(theme::GAP);
                    // Chat info and group management share one side panel.
                    let side = !self.settings.open && (self.manage.open.is_some() || self.info.open.is_some());
                    // In a wide window the side panel is a third column;
                    // otherwise it takes the conversation's place.
                    let roomy = window.viewport_size().width >= crate::theme::px(theme::THREE_COLUMN_MIN);
                    let root = root
                        .flex()
                        .p(gap)
                        .gap(gap)
                        // The margin above the panels still moves the window.
                        .child(auth::drag_strip().absolute().top_0().left_0().h(gap))
                        .child(self.regions.view(region::Kind::Sidebar, region::sidebar_style(), cx));
                    if side && !roomy {
                        root.child(self.regions.view(region::Kind::Side, region::fill_style(), cx))
                    } else {
                        root.child(self.regions.view(region::Kind::Main, region::fill_style(), cx))
                            .when(side, |root| root.child(self.regions.view(region::Kind::Side, region::side_style(), cx)))
                    }
                } else {
                    root.child(self.render_auth(window, cx))
                }
            })
            // Watches every scroll in the window (before lists consume it)
            // for horizontal swipes.
            .child({
                let this = cx.entity();
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, _| {
                        let this = this.clone();
                        window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, window, cx| {
                            if phase == gpui::DispatchPhase::Capture {
                                this.update(cx, |this, cx| {
                                    this.lock_activity(cx);
                                    if !this.app_lock.locked { this.track_swipe(event, window, cx); }
                                });
                            }
                        });
                    },
                )
                .absolute()
                .size_0()
            })
            .children(self.render_convo_overlay(window, cx))
            .children(self.render_message_tools(window, cx))
            .children(self.render_bot_request(window, cx))
            .children(self.render_admin(window, cx))
            .children(self.render_topics_overlay(window, cx))
            .children(self.render_polls(window, cx))
            .children(self.render_sharing(window, cx))
            .children(self.render_saved(window, cx))
            .children(self.render_create(window, cx))
            .children(self.render_secret_sheet(cx))
            .children(if self.schedule_open() { None } else { self.render_attachments(window, cx) })
            .children(self.render_schedule(cx))
            .children(self.render_update_toast(cx))
            .children(self.render_root_notice(window))
            .children(self.render_menu(window, cx))
            .children(self.render_chat_alerts(cx))
            .children(self.render_call_history(cx))
            .children(self.render_colour_picker(window, cx))
            .children(self.render_payments(cx))
            .children(self.render_folders(cx))
            .children(self.render_selection_confirm(cx))
            .children(self.render_bulk_confirm(cx))
            .child(self.regions.overlay_pulse(cx))
            .children(self.render_viewer(cx))
            .children(self.render_stories(window, cx))
            .children(self.render_call(cx))
            .children(self.render_group_call(window, cx));
        // Keep a narrow drag target above full-window overlays without
        // intercepting their controls or the traffic lights.
        let root = root.when(ready && self.navigation_blocked(), |root| {
            let strip = div().id("overlay-drag").absolute().top_0().left_0().w_full().h(crate::theme::px(theme::GAP))
                .child(auth::drag_strip().h_full().occlude());
            root.child(gpui::deferred(strip).with_priority(4))
        });
        frame_log::wrap(root, frame)
    }
}
