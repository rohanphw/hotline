//! Stories: the strip above the chat list, the full-window viewer, reacting
//! and replying, the user's own stories (viewers, delete, keep on profile),
//! posting a new one, and the stories kept on a profile.
//!
//! This file holds the state and the actions; `view` draws them and `model`
//! holds the pure logic. Nothing here repaints on its own unless the viewer
//! is open: its timer runs only while a story is on screen.

mod model;
mod prepare;
pub(super) use prepare::{av_facts, photo_dimensions};
mod view;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{
    AnyWindowHandle, AppContext, ClipboardItem, Context, Entity, FocusHandle, Focusable, PathPromptOptions, RenderImage,
    SharedString, Subscription, Window,
};
use serde_json::{Value, json};

use self::model::{Active, AfterDelete, Clock, Facts, Pos, Privacy, StoryList};
use super::Hotline;
use crate::{
    input::{InputEvent, TextInput},
    media::playback::video::Video,
    store::{ChatKind, Content, Picture, RichText},
};

/// How a story looks: its picture or video, and its caption.
pub(super) enum Media {
    Photo(Option<Picture>),
    Video { thumb: Option<Picture>, file: i32 },
    Unsupported,
}

pub(super) struct Story {
    facts: Facts,
    media: Media,
    caption: RichText,
}

impl Story {
    /// The file that has to be on disk before the story can be shown.
    fn file(&self) -> Option<i32> {
        match &self.media {
            Media::Photo(picture) => picture.as_ref().map(|p| p.file),
            Media::Video { file, .. } => Some(*file).filter(|f| *f != 0),
            Media::Unsupported => None,
        }
    }
}

/// Someone whose stories are lined up in the viewer.
struct Poster {
    chat_id: i64,
    ids: Vec<i32>,
}

/// A panel over the lower part of the story.
pub(super) enum Sheet {
    Reactions,
    /// `forum`: a forum was picked, and its topics are offered.
    Share { query: String, forum: Option<i64> },
    Viewers { loading: bool, total: i32, list: Vec<model::Viewer>, error: Option<SharedString> },
    More,
    ConfirmDelete,
}

struct Playing {
    key: (i64, i32),
    video: Video,
    image: Option<Arc<RenderImage>>,
}

pub(super) struct Viewer {
    queue: Vec<Poster>,
    /// Where watching starts for each poster (its first unseen story).
    starts: Vec<usize>,
    at: Pos,
    clock: Clock,
    /// Bumped whenever another story comes up; keys its entrance.
    seq: u64,
    playing: Option<Playing>,
    /// The pointer is held down on the story.
    held: bool,
    pressed: Option<Instant>,
    /// Paused with Space.
    paused: bool,
    /// The reply field has focus.
    typing: bool,
    caption_open: bool,
    sheet: Option<Sheet>,
    /// The story `openStory` was sent for, to close it again.
    opened: Option<(i64, i32)>,
    toast: Option<(SharedString, Instant)>,
    progress: f32,
    busy: bool,
}

impl Viewer {
    fn key(&self) -> Option<(i64, i32)> {
        let poster = self.queue.get(self.at.poster)?;
        Some((poster.chat_id, *poster.ids.get(self.at.story)?))
    }

    fn lengths(&self) -> Vec<usize> {
        self.queue.iter().map(|p| p.ids.len()).collect()
    }

    fn halted(&self, window_active: bool) -> bool {
        self.held || self.paused || self.typing || self.sheet.is_some() || self.busy || !window_active
    }
}

#[derive(Clone, PartialEq)]
enum Check {
    Checking,
    Allowed(i32),
    Refused(String),
}

pub(super) struct Composer {
    path: PathBuf,
    video: bool,
    /// Opened (paused) only to learn the video's length.
    probe: Option<Video>,
    privacy: Privacy,
    hours: i32,
    on_profile: bool,
    check: Check,
    posting: bool,
    /// The file is being converted to what stories take.
    preparing: bool,
    error: Option<SharedString>,
    seq: u64,
}

enum Posting {
    Uploading { temp_id: i32, file: i32, progress: f32 },
    Failed(SharedString),
}

#[derive(Default)]
struct Profile {
    ids: Vec<i32>,
}

pub struct State {
    window: AnyWindowHandle,
    actives: HashMap<i64, Active>,
    /// Strip order per list, recomputed only when stories change.
    strips: HashMap<StoryList, Vec<i64>>,
    strips_dirty: bool,
    stories: HashMap<(i64, i32), Story>,
    requested: HashSet<(i64, i32)>,
    failed: HashSet<(i64, i32)>,
    loaded_lists: HashSet<StoryList>,
    profiles: HashMap<i64, Profile>,
    /// Supergroup id -> public username, for story links of channels.
    usernames: HashMap<i64, String>,
    reactions: Vec<String>,
    reactions_requested: bool,
    pub(super) viewer: Option<Viewer>,
    pub(super) composer: Option<Composer>,
    posting: Option<Posting>,
    /// Temporary ids of posts that already went through.
    posted: HashSet<i32>,
    /// The converted file being uploaded, deleted once the post is over.
    upload_temp: Option<prepare::Prepared>,
    pub(super) focus: FocusHandle,
    reply: Entity<TextInput>,
    share_search: Entity<TextInput>,
    caption: Entity<TextInput>,
    ticking: bool,
    open_seq: u64,
    composer_seq: u64,
    /// Bumped when the account changes, so late answers are dropped.
    account: u64,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let reply = cx.new(|cx| TextInput::new(cx, "Reply privately…"));
        let share_search = cx.new(|cx| TextInput::new(cx, "Search chats"));
        let caption = cx.new(|cx| TextInput::new(cx, "Add a caption…").multiline(5).markdown());
        let subscriptions = vec![
            cx.subscribe_in(&reply, window, |this, _, event, window, cx| match event {
                InputEvent::Submit => this.send_story_reply(window, cx),
                InputEvent::Escape => {
                    window.focus(&this.stories.focus, cx);
                    cx.notify();
                }
                _ => {}
            }),
            cx.subscribe_in(&share_search, window, |this, input, event, window, cx| match event {
                InputEvent::Changed => {
                    let query = input.read(cx).text().trim().to_lowercase();
                    if let Some(Sheet::Share { query: current, .. }) = this.stories.viewer.as_mut().and_then(|v| v.sheet.as_mut()) {
                        *current = query;
                    }
                    cx.notify();
                }
                InputEvent::Submit => match this.share_forum() {
                    Some((forum, query)) => {
                        if let Some(topic) = this.topics_pick_view(forum, &query).first().copied() {
                            this.share_story_send(forum, Some(topic), cx);
                        }
                    }
                    None => {
                        if let Some(chat_id) = this.share_targets(cx).first().copied() {
                            this.share_story_to(chat_id, cx);
                        }
                    }
                },
                InputEvent::Escape => {
                    if this.share_forum().is_some() {
                        this.share_story_back(cx);
                    } else {
                        this.close_story_sheet(window, cx);
                    }
                }
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&caption, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Escape) {
                    this.close_composer(cx);
                }
            }),
        ];
        State {
            window: window.window_handle(),
            actives: HashMap::new(),
            strips: HashMap::new(),
            strips_dirty: true,
            stories: HashMap::new(),
            requested: HashSet::new(),
            failed: HashSet::new(),
            loaded_lists: HashSet::new(),
            profiles: HashMap::new(),
            usernames: HashMap::new(),
            reactions: Vec::new(),
            reactions_requested: false,
            viewer: None,
            composer: None,
            posting: None,
            posted: HashSet::new(),
            upload_temp: None,
            focus: cx.focus_handle(),
            reply,
            share_search,
            caption,
            ticking: false,
            open_seq: 0,
            composer_seq: 0,
            account: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Posters of a list's strip, in order.
    fn strip(&mut self, list: StoryList, me: i64) -> &[i64] {
        if self.strips_dirty {
            self.strips.clear();
            self.strips_dirty = false;
        }
        let actives = &self.actives;
        self.strips.entry(list).or_insert_with(|| model::strip_order(actives.values(), list, me))
    }

    /// Whether a chat has stories up, and whether any are unseen.
    pub(super) fn ring(&self, chat_id: i64) -> Option<bool> {
        let active = self.actives.get(&chat_id).filter(|a| !a.ids.is_empty())?;
        Some(active.has_unread())
    }
}

impl Hotline {
    // -- updates ------------------------------------------------------------

    pub(super) fn stories_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        match model::st(&update["@type"]) {
            "updateAuthorizationState" if update["authorization_state"]["@type"] == "authorizationStateReady" => {
                self.load_active_stories(StoryList::Main, cx);
            }
            "updateChatActiveStories" => {
                let active = Active::parse(&update["active_stories"]);
                let chat_id = active.chat_id;
                if active.ids.is_empty() {
                    self.stories.actives.remove(&chat_id);
                } else {
                    self.stories.actives.insert(chat_id, active);
                }
                self.stories.strips_dirty = true;
                cx.notify();
            }
            "updateStory" => {
                let story = &update["story"];
                let key = (model::int(&story["poster_chat_id"]), model::int(&story["id"]) as i32);
                // Only stories already shown or asked for are kept.
                if self.stories.stories.contains_key(&key) || self.stories.requested.contains(&key) {
                    self.note_story(story);
                    cx.notify();
                }
            }
            "updateStoryDeleted" => {
                let key = (model::int(&update["story_poster_chat_id"]), model::int(&update["story_id"]) as i32);
                self.forget_story(key, cx);
            }
            "updateStoryPostSucceeded" => {
                let old = model::int(&update["old_story_id"]) as i32;
                self.stories.posted.insert(old);
                if matches!(self.stories.posting, Some(Posting::Uploading { temp_id, .. }) if temp_id == old) {
                    self.stories.posting = None;
                }
                self.note_story(&update["story"]);
                self.stories.profiles.remove(&self.store.me);
                self.discard_upload_temp();
                self.show_notice("Your story is up.", cx);
            }
            "updateStoryPostFailed" => {
                let why: SharedString = model::post_failure(update).into();
                self.stories.posting = Some(Posting::Failed(why.clone()));
                self.discard_upload_temp();
                self.show_notice(why, cx);
            }
            "updateFile" => {
                let file = &update["file"];
                if let Some(Posting::Uploading { file: id, progress, .. }) = self.stories.posting.as_mut() {
                    if *id as i64 == model::int(&file["id"]) {
                        let size = model::int(&file["size"]).max(model::int(&file["expected_size"])).max(1);
                        *progress = (model::int(&file["remote"]["uploaded_size"]) as f32 / size as f32).clamp(0., 1.);
                        cx.notify();
                    }
                }
            }
            "updateSupergroup" => {
                let group = &update["supergroup"];
                let username = group["usernames"]["active_usernames"][0].as_str().unwrap_or("");
                let id = model::int(&group["id"]);
                if username.is_empty() {
                    self.stories.usernames.remove(&id);
                } else {
                    self.stories.usernames.insert(id, username.to_string());
                }
            }
            _ => {}
        }
    }

    /// Forget everything; the account changed.
    pub(super) fn stories_reset(&mut self, cx: &mut Context<Self>) {
        self.close_viewer(cx);
        self.close_composer(cx);
        let state = &mut self.stories;
        state.actives.clear();
        state.strips_dirty = true;
        state.stories.clear();
        state.requested.clear();
        state.failed.clear();
        state.loaded_lists.clear();
        state.profiles.clear();
        state.usernames.clear();
        state.posting = None;
        state.posted.clear();
        if let Some(temp) = state.upload_temp.take() {
            prepare::discard(&temp);
        }
        state.reactions_requested = false;
        state.account += 1;
    }

    fn load_active_stories(&mut self, list: StoryList, cx: &mut Context<Self>) {
        if !self.stories.loaded_lists.insert(list) {
            return;
        }
        let td = self.store.td.clone();
        cx.spawn(async move |_, _| {
            // Each call loads another page; Telegram answers 404 once all are in.
            for _ in 0..10 {
                if td.request(json!({"@type": "loadActiveStories", "story_list": list.to_json()})).await.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Read a `story` object into the cache.
    fn note_story(&mut self, v: &Value) -> (i64, i32) {
        let facts = Facts::parse(v);
        let key = (facts.poster, facts.id);
        let content = self.store.parse_content(&model::as_message_content(v));
        let (media, caption) = match content {
            _ if !facts.supported => (Media::Unsupported, RichText::plain("")),
            Content::Photo { picture, caption } => (Media::Photo(picture), caption),
            Content::Video { thumb, file, caption, .. } => (Media::Video { thumb, file }, caption),
            Content::Text(caption) => (Media::Unsupported, caption),
            _ => (Media::Unsupported, RichText::plain("")),
        };
        self.stories.failed.remove(&key);
        self.stories.stories.insert(key, Story { facts, media, caption });
        key
    }

    fn forget_story(&mut self, key: (i64, i32), cx: &mut Context<Self>) {
        self.stories.stories.remove(&key);
        if let Some(active) = self.stories.actives.get_mut(&key.0) {
            active.ids.retain(|id| *id != key.1);
            self.stories.strips_dirty = true;
        }
        if let Some(profile) = self.stories.profiles.get_mut(&key.0) {
            profile.ids.retain(|id| *id != key.1);
        }
        let Some(viewer) = self.stories.viewer.as_mut() else {
            cx.notify();
            return;
        };
        let Some(poster) = viewer.queue.iter().position(|p| p.chat_id == key.0) else {
            cx.notify();
            return;
        };
        let Some(removed) = viewer.queue[poster].ids.iter().position(|id| *id == key.1) else {
            cx.notify();
            return;
        };
        viewer.queue[poster].ids.remove(removed);
        let lengths = viewer.lengths();
        match model::after_delete(&lengths, &mut viewer.starts, viewer.at, poster, removed) {
            AfterDelete::Stay(pos) => viewer.at = pos,
            AfterDelete::Show(pos) => {
                // The deleted story is gone on Telegram's side: nothing to close.
                viewer.opened = None;
                self.show_story(pos, true, cx);
            }
            AfterDelete::Close => {
                viewer.opened = None;
                self.close_viewer(cx);
            }
        }
        cx.notify();
    }

    /// Ask for a story's full details once.
    fn want_story(&mut self, key: (i64, i32), cx: &mut Context<Self>) {
        if self.stories.stories.contains_key(&key) || !self.stories.requested.insert(key) {
            return;
        }
        let response = self.store.td.request(json!({
            "@type": "getStory", "story_poster_chat_id": key.0, "story_id": key.1, "only_local": false,
        }));
        let account = self.stories.account;
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.stories.account != account {
                    return;
                }
                this.stories.requested.remove(&key);
                match result {
                    Ok(story) => {
                        this.note_story(&story);
                    }
                    Err(_) => {
                        this.stories.failed.insert(key);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Start fetching what a story needs to be shown.
    fn prefetch(&mut self, key: (i64, i32), cx: &mut Context<Self>) {
        self.want_story(key, cx);
        if let Some(file) = self.stories.stories.get(&key).and_then(Story::file) {
            if self.store.file_path_if_ready(file).is_none() {
                self.store.download(file, 24);
            }
        }
    }

    // -- opening --------------------------------------------------------------

    /// A poster in the strip was clicked: watch from them on through the
    /// rest of the strip.
    pub(super) fn open_strip_stories(&mut self, list: StoryList, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.store.me;
        let order: Vec<i64> = if chat_id == me { vec![me] } else { self.stories.strip(list, me).to_vec() };
        self.open_active(&order, chat_id, window, cx);
    }

    /// Watch one chat's stories (from its picture in a header or profile).
    pub(super) fn open_chat_stories(&mut self, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_active(&[chat_id], chat_id, window, cx);
    }

    fn open_active(&mut self, order: &[i64], first: i64, window: &mut Window, cx: &mut Context<Self>) {
        let mut queue = Vec::new();
        let mut starts = Vec::new();
        for chat_id in order {
            let Some(active) = self.stories.actives.get(chat_id).filter(|a| !a.ids.is_empty()) else { continue };
            starts.push(if *chat_id == self.store.me { 0 } else { active.first_unread() });
            queue.push(Poster { chat_id: *chat_id, ids: active.ids.clone() });
        }
        let Some(poster) = queue.iter().position(|p| p.chat_id == first) else { return };
        let at = Pos { poster, story: starts[poster] };
        self.open_viewer(queue, starts, at, window, cx);
    }

    /// Watch the stories kept on a profile, from the one clicked.
    pub(super) fn open_profile_story(&mut self, chat_id: i64, story: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ids) = self.stories.profiles.get(&chat_id).map(|p| p.ids.clone()).filter(|ids| story < ids.len()) else {
            return;
        };
        self.open_viewer(vec![Poster { chat_id, ids }], vec![0], Pos { poster: 0, story }, window, cx);
    }

    fn open_viewer(&mut self, queue: Vec<Poster>, starts: Vec<usize>, at: Pos, window: &mut Window, cx: &mut Context<Self>) {
        self.close_viewer(cx);
        self.menu = None;
        self.stories.open_seq += 1;
        self.stories.viewer = Some(Viewer {
            queue,
            starts,
            at,
            clock: Clock::default(),
            seq: 0,
            playing: None,
            held: false,
            pressed: None,
            paused: false,
            typing: false,
            caption_open: false,
            sheet: None,
            opened: None,
            toast: None,
            progress: 0.,
            busy: false,
        });
        if !self.stories.reactions_requested {
            self.stories.reactions_requested = true;
            let response = self.store.td.request(json!({"@type": "getStoryAvailableReactions", "row_size": 8}));
            cx.spawn(async move |this, cx| {
                if let Ok(answer) = response.await {
                    this.update(cx, |this, _| this.stories.reactions = model::emoji_reactions(&answer)).ok();
                }
            })
            .detach();
        }
        self.show_story(at, false, cx);
        window.focus(&self.stories.focus, cx);
        self.keep_stories_ticking(cx);
        cx.notify();
    }

    pub(super) fn close_viewer(&mut self, cx: &mut Context<Self>) {
        let Some(mut viewer) = self.stories.viewer.take() else { return };
        if let Some((poster, id)) = viewer.opened.take() {
            self.store.td.send(json!({"@type": "closeStory", "story_poster_chat_id": poster, "story_id": id}));
        }
        if let Some(image) = viewer.playing.take().and_then(|p| p.image) {
            cx.drop_image(image, None);
        }
        self.stories.reply.update(cx, |input, cx| input.clear(cx));
        // Typing goes back to the conversation, if one is open.
        self.in_story_window(cx, |this, window, cx| {
            if this.stories.viewer.is_none() && this.stories.composer.is_none() {
                if this.store.open.is_some() {
                    this.focus_composer(window, cx);
                } else {
                    window.focus(&this.focus, cx);
                }
            }
        });
        cx.notify();
    }

    /// Bring up the story at `pos`.
    fn show_story(&mut self, pos: Pos, force: bool, cx: &mut Context<Self>) {
        let me = self.store.me;
        let Some(viewer) = self.stories.viewer.as_mut() else { return };
        if viewer.at == pos && viewer.opened.is_some() && !force {
            return;
        }
        if let Some((poster, id)) = viewer.opened.take() {
            self.store.td.send(json!({"@type": "closeStory", "story_poster_chat_id": poster, "story_id": id}));
        }
        if let Some(image) = viewer.playing.take().and_then(|p| p.image) {
            cx.drop_image(image, None);
        }
        viewer.at = pos;
        viewer.clock.reset();
        viewer.seq += 1;
        viewer.progress = 0.;
        viewer.caption_open = false;
        viewer.sheet = None;
        viewer.held = false;
        viewer.pressed = None;
        let Some(key) = viewer.key() else { return };
        viewer.opened = Some(key);
        let next = model::next(&viewer.lengths(), &viewer.starts, pos)
            .and_then(|p| Some((viewer.queue.get(p.poster)?.chat_id, *viewer.queue.get(p.poster)?.ids.get(p.story)?)));
        self.store.td.send(json!({"@type": "openStory", "story_poster_chat_id": key.0, "story_id": key.1}));
        // Seen: the ring turns grey at once, before Telegram confirms it.
        if key.0 != me {
            if let Some(active) = self.stories.actives.get_mut(&key.0) {
                active.max_read = active.max_read.max(key.1);
            }
        }
        self.prefetch(key, cx);
        if let Some(next) = next {
            self.prefetch(next, cx);
        }
        cx.notify();
    }

    fn keep_stories_ticking(&mut self, cx: &mut Context<Self>) {
        if self.stories.ticking {
            return;
        }
        self.stories.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(wait) = this.update(cx, |this, _| if this.window_active { 33 } else { 250 }) else { return };
                cx.background_executor().timer(Duration::from_millis(wait)).await;
                let Ok(more) = this.update(cx, |this, cx| this.stories_tick(cx)) else { return };
                if !more {
                    return;
                }
            }
        })
        .detach();
    }

    /// One step of the viewer's timer. False ends it.
    fn stories_tick(&mut self, cx: &mut Context<Self>) -> bool {
        if self.store.auth != crate::store::Auth::Ready {
            self.close_viewer(cx);
        }
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else {
            self.close_viewer(cx);
            self.stories.ticking = false;
            return false;
        };
        let now = Instant::now();
        // Something else making sound (music resumed with the media keys, a
        // call, a recording) holds the story like a background window does.
        let active = self.window_active && !self.story_hushed();
        if self.stories.failed.contains(&key) {
            self.step_story(true, cx);
            return self.stories.viewer.is_some() || self.stop_ticking();
        }
        // The story after this one loads while this one plays.
        let next = self.stories.viewer.as_ref().and_then(|viewer| {
            let pos = model::next(&viewer.lengths(), &viewer.starts, viewer.at)?;
            let poster = viewer.queue.get(pos.poster)?;
            Some((poster.chat_id, *poster.ids.get(pos.story)?))
        });
        if let Some(next) = next {
            self.prefetch(next, cx);
        }
        // What the story needs before it can run.
        let (video_file, ready) = match self.stories.stories.get(&key) {
            None => (None, false),
            Some(story) => match &story.media {
                Media::Photo(Some(picture)) => {
                    let ready = self.store.file_path_if_ready(picture.file).is_some();
                    if !ready {
                        self.store.download(picture.file, 32);
                    }
                    (None, ready)
                }
                Media::Video { file, .. } => (Some(*file), false),
                _ => (None, true),
            },
        };
        let mut ready = ready;
        let mut changed = false;
        let mut ended = false;
        let mut video_progress = None;
        if let Some(file) = video_file {
            let path = self.store.file_path_if_ready(file);
            if path.is_none() {
                self.store.download(file, 32);
            }
            let start = self.stories.viewer.as_ref().is_some_and(|v| v.playing.as_ref().is_none_or(|p| p.key != key));
            if start {
                if let Some(path) = path {
                    match Video::open(std::path::Path::new(path.as_ref())) {
                        Some(video) => {
                            // Only one thing makes sound at a time.
                            self.stop_playback(cx);
                            if let Some(viewer) = self.stories.viewer.as_mut() {
                                viewer.playing = Some(Playing { key, video, image: None });
                            }
                        }
                        None => {
                            self.stories.failed.insert(key);
                        }
                    }
                }
            }
            let Some(viewer) = self.stories.viewer.as_mut() else { return self.stop_ticking() };
            let halted = viewer.halted(active);
            if let Some(playing) = viewer.playing.as_mut().filter(|p| p.key == key) {
                if halted && playing.video.is_playing() {
                    playing.video.pause();
                } else if !halted && !playing.video.is_playing() {
                    playing.video.play();
                }
                if let Some(frame) = playing.video.frame() {
                    if let Some(pixels) = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra) {
                        let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(pixels)]));
                        if let Some(old) = playing.image.replace(image) {
                            cx.drop_image(old, None);
                        }
                        changed = true;
                    }
                }
                ready = playing.image.is_some();
                let fallback = self.stories.stories.get(&key).map(|s| s.facts.video_seconds).unwrap_or(0.);
                let length = playing.video.duration().unwrap_or(fallback).max(0.1);
                video_progress = Some((playing.video.position() / length) as f32);
                ended = playing.video.ended();
            }
        }
        let Some(viewer) = self.stories.viewer.as_mut() else { return self.stop_ticking() };
        let run = ready && !viewer.halted(active);
        viewer.clock.set_running(run, now);
        let progress = match video_progress {
            Some(progress) => progress.clamp(0., 1.),
            None => model::photo_progress(viewer.clock.elapsed(now)),
        };
        changed |= (progress - viewer.progress).abs() > 0.0005;
        viewer.progress = progress;
        if viewer.toast.as_ref().is_some_and(|(_, at)| now.duration_since(*at) > Duration::from_millis(1800)) {
            viewer.toast = None;
            changed = true;
        }
        let done = if video_file.is_some() { ended } else { run && viewer.progress >= 1. };
        if done {
            self.step_story(true, cx);
        }
        // A paused story repaints nothing.
        if changed || done {
            self.regions.notify_overlays(cx);
        }
        self.stories.viewer.is_some() || self.stop_ticking()
    }

    fn stop_ticking(&mut self) -> bool {
        self.stories.ticking = false;
        false
    }

    /// Next or previous story, moving on to the next poster at the end.
    pub(super) fn step_story(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(viewer) = self.stories.viewer.as_ref() else { return };
        let lengths = viewer.lengths();
        let target = if forward {
            model::next(&lengths, &viewer.starts, viewer.at)
        } else {
            model::previous(&lengths, &viewer.starts, viewer.at)
        };
        match target {
            Some(pos) => self.show_story(pos, false, cx),
            // Back from the very first story: play it again.
            None if !forward => {
                let at = viewer.at;
                self.show_story(at, true, cx);
            }
            None => self.close_viewer(cx),
        }
    }

    pub(super) fn step_poster(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(viewer) = self.stories.viewer.as_ref() else { return };
        let lengths = viewer.lengths();
        let target = if forward {
            model::next_poster(&lengths, &viewer.starts, viewer.at)
        } else {
            model::previous_poster(&lengths, &viewer.starts, viewer.at)
        };
        match target {
            Some(pos) => self.show_story(pos, false, cx),
            None if forward => self.close_viewer(cx),
            None => {}
        }
    }

    /// Escape: close the innermost part of stories that is open.
    pub(super) fn stories_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.stories.composer.is_some() {
            self.close_composer(cx);
            return true;
        }
        let Some(viewer) = self.stories.viewer.as_mut() else { return false };
        if viewer.sheet.take().is_some() || viewer.caption_open {
            viewer.caption_open = false;
            self.in_story_window(cx, |this, window, cx| window.focus(&this.stories.focus, cx));
        } else {
            self.close_viewer(cx);
        }
        cx.notify();
        true
    }

    /// A trackpad swipe while the viewer is open moves between posters.
    pub(super) fn stories_swiped(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        if self.stories.composer.is_some() {
            return true;
        }
        let Some(viewer) = self.stories.viewer.as_ref() else { return false };
        if viewer.sheet.is_none() {
            self.step_poster(!back, cx);
        }
        true
    }

    fn in_story_window(&self, cx: &mut Context<Self>, f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static) {
        let handle = self.stories.window;
        cx.spawn(async move |this, cx| {
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| f(this, window, cx)).ok();
                })
                .ok();
        })
        .detach();
    }

    fn story_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        match self.stories.viewer.as_mut() {
            Some(viewer) => viewer.toast = Some((text.into(), Instant::now())),
            None => self.show_notice(text, cx),
        }
        cx.notify();
    }

    fn close_story_sheet(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.sheet = None;
        }
        window.focus(&self.stories.focus, cx);
        cx.notify();
    }

    // -- interacting ----------------------------------------------------------

    /// Set or clear the reaction on the story on screen. The quick heart
    /// toggles; picking the reaction already chosen clears it.
    pub(super) fn react_to_story(&mut self, emoji: &str, cx: &mut Context<Self>) {
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else { return };
        let Some(story) = self.stories.stories.get_mut(&key) else { return };
        let before = story.facts.chosen.clone();
        let chosen = (before.as_deref() != Some(emoji)).then(|| emoji.to_string());
        story.facts.chosen = chosen.clone();
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.sheet = None;
        }
        let response = self.store.td.request(model::reaction_request(key.0, key.1, chosen.as_deref()));
        cx.spawn(async move |this, cx| {
            if let Err(error) = response.await {
                this.update(cx, |this, cx| {
                    if let Some(story) = this.stories.stories.get_mut(&key) {
                        story.facts.chosen = before;
                    }
                    this.story_toast(error.to_string(), cx);
                })
                .ok();
            }
        })
        .detach();
        cx.notify();
    }

    fn send_story_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else { return };
        let text = self.stories.reply.read(cx).text().trim().to_string();
        if text.is_empty() {
            return;
        }
        let request = model::reply_request(key.0, key.1, super::format_outgoing(&text));
        let response = self.store.td.request(request);
        self.stories.reply.update(cx, |input, cx| input.clear(cx));
        window.focus(&self.stories.focus, cx);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => this.story_toast("Reply sent", cx),
                Err(error) => this.story_toast(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn open_story_sheet(&mut self, sheet: Sheet, window: &mut Window, cx: &mut Context<Self>) {
        let Some(viewer) = self.stories.viewer.as_mut() else { return };
        let share = matches!(sheet, Sheet::Share { .. });
        let viewers = matches!(sheet, Sheet::Viewers { .. });
        viewer.sheet = Some(sheet);
        if share {
            self.stories.share_search.update(cx, |input, cx| input.clear(cx));
            window.focus(&self.stories.share_search.focus_handle(cx), cx);
        } else {
            window.focus(&self.stories.focus, cx);
        }
        if viewers {
            self.load_story_viewers(cx);
        }
        cx.notify();
    }

    /// Chats a story can be sent to, filtered by the search field.
    fn share_targets(&mut self, _cx: &mut Context<Self>) -> Vec<i64> {
        match self.stories.viewer.as_ref().and_then(|v| v.sheet.as_ref()) {
            Some(Sheet::Share { query, forum: None }) => self.share_targets_view(query),
            _ => Vec::new(),
        }
    }

    /// The forum whose topics the share sheet offers, with the search text.
    pub(super) fn share_forum(&self) -> Option<(i64, String)> {
        match self.stories.viewer.as_ref()?.sheet.as_ref()? {
            Sheet::Share { query, forum: Some(forum) } => Some((*forum, query.clone())),
            _ => None,
        }
    }

    /// A chat was picked in the share sheet; a forum asks for the topic next.
    pub(super) fn share_story_to(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if !self.is_forum(chat_id) {
            self.share_story_send(chat_id, None, cx);
            return;
        }
        if let Some(Sheet::Share { forum, query }) = self.stories.viewer.as_mut().and_then(|v| v.sheet.as_mut()) {
            *forum = Some(chat_id);
            query.clear();
        }
        self.stories.share_search.update(cx, |input, cx| input.clear(cx));
        self.topics_pick(chat_id, "", cx);
        cx.notify();
    }

    /// From the topics back to the chats.
    pub(super) fn share_story_back(&mut self, cx: &mut Context<Self>) {
        if let Some(Sheet::Share { forum, query }) = self.stories.viewer.as_mut().and_then(|v| v.sheet.as_mut()) {
            *forum = None;
            query.clear();
        }
        self.stories.share_search.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    pub(super) fn share_story_send(&mut self, chat_id: i64, topic: Option<i32>, cx: &mut Context<Self>) {
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else { return };
        let response = self.store.td.request(model::share_request(chat_id, topic, key.0, key.1));
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.sheet = None;
        }
        let mut name = if chat_id == self.store.me {
            "Saved Messages".to_string()
        } else {
            self.store.chats.get(&chat_id).map(|c| c.title.to_string()).unwrap_or_default()
        };
        if let Some(topic) = topic {
            name = format!("{} · {name}", self.topic_name(chat_id, topic));
        }
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => this.story_toast(format!("Sent to {name}"), cx),
                Err(error) => this.story_toast(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        self.in_story_window(cx, |this, window, cx| window.focus(&this.stories.focus, cx));
        cx.notify();
    }

    /// Public username of a poster, if it has one.
    fn poster_username(&self, chat_id: i64) -> Option<String> {
        let chat = self.store.chats.get(&chat_id)?;
        let name = match chat.kind {
            ChatKind::Private { user_id } | ChatKind::Secret { user_id } => self.store.users.get(&user_id)?.username.to_string(),
            ChatKind::Supergroup { id } | ChatKind::Channel { id } => self.stories.usernames.get(&id)?.clone(),
            ChatKind::BasicGroup { .. } => return None,
        };
        (!name.is_empty()).then_some(name)
    }

    pub(super) fn copy_story_link(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else { return };
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.sheet = None;
        }
        let Some(username) = self.poster_username(key.0) else {
            self.story_toast("Only stories of public accounts have a link.", cx);
            return;
        };
        let response = self.store.td.request(model::link_request(&username, key.1));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(link) => {
                    let url = model::st(&link["url"]).to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(url));
                    this.story_toast("Link copied", cx);
                }
                Err(error) => this.story_toast(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Move a poster's stories out of the strip into the Archive, or back.
    pub(super) fn toggle_stories_hidden(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let hidden = self.stories.actives.get(&chat_id).is_some_and(|a| a.list == Some(StoryList::Archive));
        let target = if hidden { StoryList::Main } else { StoryList::Archive };
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.sheet = None;
        }
        let response = self.store.td.request(json!({
            "@type": "setChatActiveStoriesList", "chat_id": chat_id, "story_list": target.to_json(),
        }));
        let name = self.store.chats.get(&chat_id).map(|c| c.title.to_string()).unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    if let Some(active) = this.stories.actives.get_mut(&chat_id) {
                        active.list = Some(target);
                        this.stories.strips_dirty = true;
                    }
                    let text = if hidden { format!("Stories from {name} are back in the list.") } else { format!("Stories from {name} moved to the Archive.") };
                    this.story_toast(text, cx);
                }
                Err(error) => this.story_toast(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    // -- own stories ----------------------------------------------------------

    fn load_story_viewers(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else { return };
        let response = self.store.td.request(model::viewers_request(key.1));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let Some(viewer) = this.stories.viewer.as_mut().filter(|v| v.key() == Some(key)) else { return };
                if let Some(Sheet::Viewers { loading, total, list, error }) = viewer.sheet.as_mut() {
                    *loading = false;
                    match result {
                        Ok(answer) => (*total, *list) = model::viewers(&answer),
                        Err(e) => *error = Some(e.to_string().into()),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn delete_story(&mut self, cx: &mut Context<Self>) {
        let Some(viewer) = self.stories.viewer.as_mut() else { return };
        let Some(key) = viewer.key() else { return };
        viewer.busy = true;
        viewer.sheet = None;
        let response = self.store.td.request(json!({"@type": "deleteStory", "story_poster_chat_id": key.0, "story_id": key.1}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if let Some(viewer) = this.stories.viewer.as_mut() {
                    viewer.busy = false;
                }
                match result {
                    Ok(_) => {
                        this.forget_story(key, cx);
                        this.story_toast("Story deleted", cx);
                    }
                    Err(error) => this.story_toast(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn toggle_story_pinned(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.stories.viewer.as_ref().and_then(Viewer::key) else { return };
        let Some(pinned) = self.stories.stories.get(&key).map(|s| s.facts.pinned) else { return };
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.sheet = None;
        }
        let response = self.store.td.request(json!({
            "@type": "toggleStoryIsPostedToChatPage", "story_poster_chat_id": key.0, "story_id": key.1,
            "is_posted_to_chat_page": !pinned,
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    if let Some(story) = this.stories.stories.get_mut(&key) {
                        story.facts.pinned = !pinned;
                    }
                    // The profile list is fetched again next time it shows.
                    this.stories.profiles.remove(&key.0);
                    this.story_toast(if pinned { "Removed from your profile" } else { "Kept on your profile" }, cx);
                }
                Err(error) => this.story_toast(error.to_string(), cx),
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// "My Story": watch the user's own stories, or post the first one.
    pub(super) fn open_my_story(&mut self, list: StoryList, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.store.me;
        if self.stories.actives.get(&me).is_some_and(|a| !a.ids.is_empty()) {
            self.open_strip_stories(list, me, window, cx);
        } else {
            self.pick_story_file(cx);
        }
    }

    // -- posting --------------------------------------------------------------

    pub(super) fn pick_story_file(&mut self, cx: &mut Context<Self>) {
        if matches!(self.stories.posting, Some(Posting::Uploading { .. })) {
            self.show_notice("A story is still being posted.", cx);
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |this, cx| this.open_composer(path, cx)).ok();
                }
            }
        })
        .detach();
    }

    fn open_composer(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(video) = model::media_kind(&path.to_string_lossy()) else {
            self.show_notice("Stories can be a photo or a video.", cx);
            return;
        };
        self.close_viewer(cx);
        let probe = if video { Video::open(&path) } else { None };
        self.stories.composer_seq += 1;
        self.stories.composer = Some(Composer {
            path,
            video,
            probe,
            privacy: Privacy::Everyone,
            hours: model::DEFAULT_HOURS,
            on_profile: true,
            check: Check::Checking,
            posting: false,
            preparing: false,
            error: None,
            seq: self.stories.composer_seq,
        });
        self.stories.caption.update(cx, |input, cx| input.clear(cx));
        self.in_story_window(cx, |this, window, cx| window.focus(&this.stories.caption.focus_handle(cx), cx));
        // Telegram says up front whether a story can be posted now.
        let response = self.store.td.request(json!({"@type": "canPostStory", "chat_id": self.store.me}));
        let seq = self.stories.composer_seq;
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let Some(composer) = this.stories.composer.as_mut().filter(|c| c.seq == seq) else { return };
                composer.check = match result {
                    Ok(answer) => match model::can_post(&answer) {
                        Ok(left) => Check::Allowed(left),
                        Err(why) => Check::Refused(why),
                    },
                    Err(error) => Check::Refused(model::post_error(&error.message)),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_composer(&mut self, cx: &mut Context<Self>) {
        if self.stories.composer.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn post_story(&mut self, cx: &mut Context<Self>) {
        let text = self.stories.caption.read(cx).text().trim().to_string();
        let Some(composer) = self.stories.composer.as_mut() else { return };
        if composer.posting || matches!(composer.check, Check::Refused(_)) {
            return;
        }
        let duration = composer.probe.as_ref().and_then(Video::duration).unwrap_or(0.);
        if duration > 60.5 {
            composer.error = Some("Videos in stories can be up to 60 seconds long.".into());
            cx.notify();
            return;
        }
        let caption = if text.is_empty() { json!({"@type": "formattedText", "text": ""}) } else { super::format_outgoing(&text) };
        let draft = model::Draft {
            path: composer.path.to_string_lossy().into_owned(),
            video: composer.video,
            duration,
            caption,
            privacy: composer.privacy,
            hours: composer.hours,
            on_profile: composer.on_profile,
        };
        composer.posting = true;
        composer.preparing = true;
        composer.error = None;
        let seq = composer.seq;
        let account = self.stories.account;
        // Telegram takes stories only in its own sizes and formats: convert
        // the file first, off the main thread.
        let (path, video) = (composer.path.clone(), composer.video);
        let job = cx.background_executor().spawn(async move { prepare::prepare(&path, video) });
        cx.spawn(async move |this, cx| {
            let prepared = job.await;
            this.update(cx, |this, cx| this.post_prepared(seq, account, draft, prepared, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// The file is ready (or couldn't be made so): post it.
    fn post_prepared(
        &mut self,
        seq: u64,
        account: u64,
        mut draft: model::Draft,
        prepared: Result<prepare::Prepared, String>,
        cx: &mut Context<Self>,
    ) {
        let current = self.stories.account == account && self.stories.composer.as_ref().is_some_and(|c| c.seq == seq);
        let prepared = match prepared {
            // Closed meanwhile, or another account: nothing to post.
            Ok(prepared) if !current => {
                prepare::discard(&prepared);
                return;
            }
            Ok(prepared) => prepared,
            Err(why) => {
                if let Some(composer) = self.stories.composer.as_mut().filter(|_| current) {
                    composer.posting = false;
                    composer.preparing = false;
                    composer.error = Some(why.into());
                    cx.notify();
                }
                return;
            }
        };
        if let Some(composer) = self.stories.composer.as_mut() {
            composer.preparing = false;
        }
        draft.path = prepared.path.to_string_lossy().into_owned();
        if draft.video && prepared.duration > 0. {
            draft.duration = prepared.duration;
        }
        let me = self.store.me;
        let response = self.store.td.request(model::post_request(me, &draft));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.stories.account != account {
                    prepare::discard(&prepared);
                    return;
                }
                match result {
                    Ok(story) => {
                        let temp_id = model::int(&story["id"]) as i32;
                        if this.stories.posted.contains(&temp_id) {
                            // Already through: the file is no longer needed.
                            prepare::discard(&prepared);
                        } else {
                            let file = upload_file(&story);
                            this.stories.posting = Some(Posting::Uploading { temp_id, file, progress: 0. });
                            if let Some(old) = this.stories.upload_temp.replace(prepared) {
                                prepare::discard(&old);
                            }
                        }
                        if this.stories.composer.as_ref().is_some_and(|c| c.seq == seq) {
                            this.stories.composer = None;
                        }
                    }
                    Err(error) => {
                        prepare::discard(&prepared);
                        if let Some(composer) = this.stories.composer.as_mut().filter(|c| c.seq == seq) {
                            composer.posting = false;
                            composer.error = Some(model::post_error(&error.message).into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The converted file of a post that is over.
    fn discard_upload_temp(&mut self) {
        if let Some(temp) = self.stories.upload_temp.take() {
            prepare::discard(&temp);
        }
    }

    // -- profiles -------------------------------------------------------------

    /// Stories a chat keeps on its profile, fetched once per showing.
    fn want_profile_stories(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.stories.profiles.contains_key(&chat_id) {
            return;
        }
        self.stories.profiles.insert(chat_id, Profile::default());
        let response = self.store.td.request(json!({
            "@type": "getChatPostedToChatPageStories", "chat_id": chat_id, "from_story_id": 0, "limit": 30,
        }));
        let account = self.stories.account;
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.stories.account != account {
                    return;
                }
                let mut ids = Vec::new();
                if let Ok(answer) = result {
                    for story in answer["stories"].as_array().into_iter().flatten() {
                        ids.push(this.note_story(story).1);
                    }
                }
                this.stories.profiles.insert(chat_id, Profile { ids });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// The file being uploaded for a story that is being posted.
fn upload_file(story: &Value) -> i32 {
    let content = &story["content"];
    let file = match model::st(&content["@type"]) {
        "storyContentVideo" => &content["video"]["video"],
        _ => content["photo"]["sizes"].as_array().and_then(|s| s.last()).map(|s| &s["photo"]).unwrap_or(&Value::Null),
    };
    model::int(&file["id"]) as i32
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::store::Store;

    /// Every request stories sends gets an answer from the demo backend of
    /// the shape the code reads.
    #[test]
    fn requests_round_trip_through_the_demo() {
        let demo = crate::demo::Demo::new();
        let ask = |request: Value| demo.handle(&request);

        let (answer, updates) = ask(json!({"@type": "loadActiveStories", "story_list": StoryList::Main.to_json()}));
        assert_eq!(answer["@type"], "error");
        let actives: Vec<Active> = updates
            .iter()
            .filter(|u| u["@type"] == "updateChatActiveStories")
            .map(|u| Active::parse(&u["active_stories"]))
            .collect();
        assert!(actives.len() >= 3);
        let strip = model::strip_order(&actives, StoryList::Main, 1);
        assert!(!strip.is_empty() && !strip.contains(&1));
        let first = actives.iter().find(|a| a.chat_id == strip[0]).unwrap();

        let (story, _) = ask(json!({"@type": "getStory", "story_poster_chat_id": first.chat_id, "story_id": first.ids[0], "only_local": false}));
        assert_eq!(story["@type"], "story");
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let facts = Facts::parse(&story);
        assert!(facts.supported);
        match store.parse_content(&model::as_message_content(&story)) {
            Content::Photo { picture: Some(picture), .. } => assert!(store.file_path_if_ready(picture.file).is_some()),
            Content::Video { file, .. } => assert!(store.file_path_if_ready(file).is_some()),
            _ => panic!("story content not understood"),
        }

        for request in [
            json!({"@type": "openStory", "story_poster_chat_id": first.chat_id, "story_id": first.ids[0]}),
            json!({"@type": "closeStory", "story_poster_chat_id": first.chat_id, "story_id": first.ids[0]}),
            model::reaction_request(first.chat_id, first.ids[0], Some("🔥")),
            model::reaction_request(first.chat_id, first.ids[0], None),
            json!({"@type": "setChatActiveStoriesList", "chat_id": first.chat_id, "story_list": StoryList::Archive.to_json()}),
            json!({"@type": "setChatActiveStoriesList", "chat_id": first.chat_id, "story_list": StoryList::Main.to_json()}),
        ] {
            let (answer, _) = ask(request.clone());
            assert_eq!(answer["@type"], "ok", "{request}");
        }
        let (answer, _) = ask(json!({"@type": "getStoryAvailableReactions", "row_size": 8}));
        assert!(!model::emoji_reactions(&answer).is_empty());
        let (link, _) = ask(model::link_request("maya", first.ids[0]));
        assert!(model::st(&link["url"]).starts_with("https://t.me/maya/s/"));

        // Own stories: viewers, keep on profile, profile list, delete.
        let (answer, _) = ask(json!({"@type": "getChatActiveStories", "chat_id": 1}));
        let mine = Active::parse(&answer);
        assert!(!mine.ids.is_empty());
        let (answer, _) = ask(model::viewers_request(mine.ids[0]));
        let (total, list) = model::viewers(&answer);
        assert!(total > 0 && !list.is_empty());
        let (answer, _) = ask(json!({"@type": "toggleStoryIsPostedToChatPage", "story_poster_chat_id": 1, "story_id": mine.ids[0], "is_posted_to_chat_page": true}));
        assert_eq!(answer["@type"], "ok");
        let (answer, _) = ask(json!({"@type": "getChatPostedToChatPageStories", "chat_id": 1, "from_story_id": 0, "limit": 30}));
        assert!(answer["stories"].as_array().is_some_and(|s| !s.is_empty()));

        // Posting: allowed, then the temporary story turns into a real one.
        let (answer, _) = ask(json!({"@type": "canPostStory", "chat_id": 1}));
        assert!(model::can_post(&answer).is_ok());
        let path = std::env::temp_dir().join("hotline-story-test.jpg");
        std::fs::write(&path, b"not really a jpeg").unwrap();
        let draft = model::Draft {
            path: path.to_string_lossy().into_owned(),
            video: false,
            duration: 0.,
            caption: json!({"@type": "formattedText", "text": "hello"}),
            privacy: Privacy::Contacts,
            hours: 24,
            on_profile: true,
        };
        let (temp, updates) = ask(model::post_request(1, &draft));
        assert_eq!(temp["@type"], "story");
        assert!(temp["is_being_posted"].as_bool().unwrap());
        assert_ne!(upload_file(&temp), 0);
        let done = updates.iter().find(|u| u["@type"] == "updateStoryPostSucceeded").expect("post succeeds");
        assert_eq!(done["old_story_id"], temp["id"]);
        let new_id = model::int(&done["story"]["id"]) as i32;
        let (answer, _) = ask(json!({"@type": "deleteStory", "story_poster_chat_id": 1, "story_id": new_id}));
        assert_eq!(answer["@type"], "ok");
        let (answer, _) = ask(json!({"@type": "getStory", "story_poster_chat_id": 1, "story_id": new_id, "only_local": false}));
        assert_eq!(answer["@type"], "error");

        // A reply and a share are ordinary messages to the demo.
        let (answer, _) = ask(model::reply_request(10, first.ids[0], json!({"@type": "formattedText", "text": "nice"})));
        assert_eq!(answer["@type"], "message");
        let (answer, _) = ask(model::share_request(40, None, 10, first.ids[0]));
        assert_eq!(answer["@type"], "message");
        let _ = std::fs::remove_file(path);
    }
}
