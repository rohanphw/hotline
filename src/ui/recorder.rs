//! Recording voice and video messages from the composer.
//!
//! With nothing typed, the send button's place holds a record button: a
//! click records, a long press or right-click switches between voice and
//! video. While recording, the input row turns into the recording bar, and
//! a video message also shows the round viewfinder over the conversation.

mod logic;

use std::{
    f32::consts::TAU,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use crate::theme::px;
use gpui::{
    AnyElement, AnyWindowHandle, Context, ElementId, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    PathBuilder, RenderImage, Rgba, SharedString, Window, canvas, div, img, point, prelude::*,
};
use serde_json::{Value, json};

use super::{Hotline, motion, widgets::*};
use crate::{
    media::capture::{self, Gate, Media, Meter, VideoNote, Viewfinder, VoiceNote},
    store::{Auth, Chat, ChatKind},
    theme,
};
use logic::{Button, Mode, Outcome, Rules};

/// How often the recording bar refreshes while something is being recorded.
const TICK: Duration = Duration::from_millis(33);
/// Telegram forgets a "recording" status after a few seconds: keep saying it.
const ACTION_EVERY: Duration = Duration::from_secs(4);
/// Bars in the live waveform (the row shows as many as fit).
const LIVE_BARS: usize = 96;
/// Diameter of the round viewfinder.
const LENS: f32 = 280.;

pub struct State {
    button: Button,
    /// When the button last changed mode, and a counter that keys its morph.
    switched: Option<Instant>,
    morph: u64,
    active: Option<Active>,
    next_id: u64,
    /// The recording bar takes the keyboard: Enter sends, Space pauses.
    focus: FocusHandle,
    window: AnyWindowHandle,
    rules: Rules,
    pub(super) directory: PathBuf,
    /// A system permission prompt is on screen.
    asking: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// The microphone or camera is being opened.
    Starting,
    Recording,
    /// The file is being completed and handed to Telegram.
    Sending,
}

enum Handle {
    Voice(capture::Voice),
    Video(capture::Video),
}

/// What a finished recording left behind.
enum Recorded {
    Voice(VoiceNote),
    Video(VideoNote),
}

impl Recorded {
    fn millis(&self) -> u64 {
        match self {
            Recorded::Voice(note) => note.millis,
            Recorded::Video(note) => note.millis,
        }
    }

    fn send_request(
        &self,
        chat_id: i64,
        thread: Option<(i64, i32)>,
        reply: Option<i64>,
        quote: Option<&Value>,
        view_once: bool,
    ) -> (Value, &'static str) {
        let (mut content, uploading) = match self {
            Recorded::Voice(note) => (voice_content(note), "chatActionUploadingVoiceNote"),
            Recorded::Video(note) => (video_content(note), "chatActionUploadingVideoNote"),
        };
        if view_once {
            // Voice and video note contents always take it.
            super::view_once::mark(&mut content);
        }
        let mut request = json!({"@type": "sendMessage", "chat_id": chat_id, "input_message_content": content});
        if let Some(reply) = reply {
            request["reply_to"] = super::reply_target(reply, quote);
        }
        if let Some((thread_id, topic)) = thread {
            super::convo::logic::decorate_thread_send(&mut request, thread_id, topic);
        }
        (request, uploading)
    }

    fn delete(&self) {
        match self {
            Recorded::Voice(note) => {
                std::fs::remove_file(&note.path).ok();
            }
            Recorded::Video(note) => {
                std::fs::remove_file(&note.path).ok();
                if let Some(thumbnail) = &note.thumbnail {
                    std::fs::remove_file(thumbnail).ok();
                }
            }
        }
    }
}

struct Active {
    id: u64,
    mode: Mode,
    /// Where the recording will be sent: it is dropped if the user leaves.
    chat_id: i64,
    thread: Option<(i64, i32)>,
    phase: Phase,
    handle: Option<Handle>,
    meter: Option<Arc<Meter>>,
    viewfinder: Option<Arc<Viewfinder>>,
    /// The newest camera frame, as shown in the viewfinder.
    preview: Option<Arc<RenderImage>>,
    millis: u64,
    levels: Vec<f32>,
    paused: bool,
    last_action: Option<Instant>,
    /// Send it to open once. Off for every new recording.
    view_once: bool,
}

fn recording_destination(store: &crate::store::Store, chat_id: i64, thread: Option<(i64, i32)>) -> bool {
    store.auth == Auth::Ready && store.open.as_ref().is_some_and(|open| {
        !open.topic_list && open.chat_id == chat_id && open.thread.as_ref().map(|t| (t.thread_id, t.topic)) == thread
    })
}

#[test]
fn demo_recordings_keep_the_legacy_folder_and_split_other_slots() {
    assert!(demo_recordings_dir(0).ends_with("hotline-demo-recordings"));
    assert!(demo_recordings_dir(3).ends_with("hotline-demo-recordings-3"));
    assert_ne!(demo_recordings_dir(0), demo_recordings_dir(3));
}

#[test]
fn recording_completion_requires_the_same_chat_and_topic() {
    let mut store = crate::store::Store::new(crate::td::Td::start_demo().0);
    store.auth = Auth::Ready;
    store.open_thread(-100, crate::store::Thread::topic(7, 0));
    assert!(recording_destination(&store, -100, Some((7, 7))));
    assert!(!recording_destination(&store, -100, Some((7, 0))));
    assert!(!recording_destination(&store, -200, Some((7, 7))));
    store.open_thread(-100, crate::store::Thread::topic(8, 0));
    assert!(!recording_destination(&store, -100, Some((7, 7))));
}

fn demo_recordings_dir(account_id: u32) -> PathBuf {
    let name = if account_id == 0 {
        "hotline-demo-recordings".to_string()
    } else {
        format!("hotline-demo-recordings-{account_id}")
    };
    std::env::temp_dir().join(name)
}

pub(super) fn recordings_directory(demo: bool, account_id: u32) -> PathBuf {
    if demo { demo_recordings_dir(account_id) } else { super::accounts::account_dir(account_id).join("recordings") }
}

impl State {
    pub fn new(demo: bool, window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        // The demo keeps nothing: its recordings live in the temporary
        // folder and are cleared at every start. Slot 0 until the account
        // is known; later starts retarget `recordings_directory`.
        let directory = recordings_directory(demo, 0);
        let grace_days = if demo { 0 } else { 7 };
        {
            let directory = directory.clone();
            cx.background_executor().spawn(async move { capture::sweep(&directory, grace_days) }).detach();
        }
        State {
            button: Button::default(),
            switched: None,
            morph: 0,
            active: None,
            next_id: 1,
            focus: cx.focus_handle(),
            window: window.window_handle(),
            rules: Rules::default(),
            directory,
            asking: false,
        }
    }
}

/// Start an error message with a capital and end it with a full stop.
fn sentence(text: String) -> String {
    let mut chars = text.chars();
    let mut out: String = match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => return text,
    };
    if !out.ends_with(['.', '!', '?']) {
        out.push('.');
    }
    out
}

fn local_file(path: &std::path::Path) -> Value {
    json!({"@type": "inputFileLocal", "path": path.to_string_lossy()})
}

/// The message content for a recorded voice message.
fn voice_content(note: &VoiceNote) -> Value {
    use base64::Engine;
    json!({
        "@type": "inputMessageVoiceNote",
        "voice_note": {
            "@type": "inputVoiceNote",
            "voice_note": local_file(&note.path),
            "duration": capture::seconds(note.millis),
            "waveform": base64::engine::general_purpose::STANDARD.encode(&note.waveform),
        },
    })
}

/// The message content for a recorded video message.
fn video_content(note: &VideoNote) -> Value {
    let side = capture::SIDE;
    let mut video = json!({
        "@type": "inputVideoNote",
        "video_note": local_file(&note.path),
        "duration": capture::seconds(note.millis.min(capture::VIDEO_LIMIT_MS)),
        "length": side,
    });
    if let Some(thumbnail) = &note.thumbnail {
        video["thumbnail"] =
            json!({"@type": "inputThumbnail", "thumbnail": local_file(thumbnail), "width": side, "height": side});
    }
    json!({"@type": "inputMessageVideoNote", "video_note": video})
}

fn glyph(mode: Mode) -> &'static str {
    match mode {
        Mode::Voice => ic::MIC,
        Mode::Video => ic::VIDEO,
    }
}

impl Hotline {
    // -- hooks for the rest of the app ---------------------------------------

    /// Every update passes through here: permissions, privacy, and voice
    /// or video messages that Telegram refused after all.
    fn scope_recordings(&mut self) {
        let directory = recordings_directory(self.demo, self.account_id);
        if self.recorder.directory != directory {
            self.recorder.directory = directory;
        }
    }

    pub(super) fn recorder_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        self.scope_recordings();
        self.recorder.rules.apply(update);
        if update["@type"] == "updateMessageSendFailed" {
            let mode = match update["message"]["content"]["@type"].as_str() {
                Some("messageVoiceNote") => Mode::Voice,
                Some("messageVideoNote") => Mode::Video,
                _ => return,
            };
            let chat_id = update["message"]["chat_id"].as_i64().unwrap_or(0);
            let error = &update["error"];
            let text = logic::send_error_text(
                error["code"].as_i64().unwrap_or(0),
                error["message"].as_str().unwrap_or(""),
                mode,
                &self.recorder_peer_name(chat_id),
            );
            self.show_notice(text, cx);
        }
    }

    /// A chat was opened: a recording for another chat is dropped, and we
    /// find out whether this person takes voice messages at all.
    pub(super) fn recorder_chat_opened(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.recorder_cancel(cx);
        let Some(ChatKind::Private { user_id }) = self.store.chats.get(&chat_id).map(|c| c.kind) else { return };
        if user_id == self.store.me {
            return;
        }
        let response = self.store.td.request(json!({"@type": "getUserFullInfo", "user_id": user_id}));
        cx.spawn(async move |this, cx| {
            if let Ok(info) = response.await {
                this.update(cx, |this, cx| {
                    this.recorder.rules.person(user_id, &info);
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// A voice or video message is being recorded.
    pub(super) fn recorder_busy(&self) -> bool {
        self.recorder.active.is_some()
    }

    /// Escape: true if there was a recording to cancel.
    pub(super) fn recorder_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        let recording = self.recorder.active.is_some();
        self.recorder_cancel(cx);
        recording
    }

    /// A switch away and back can happen between recorder ticks.
    pub(super) fn recorder_cancel_if_moved(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.recorder.active else { return };
        if !recording_destination(&self.store, active.chat_id, active.thread) {
            self.recorder_cancel(cx);
        }
    }

    /// Throw the recording away. Nothing is sent and the file is deleted.
    pub(super) fn recorder_cancel(&mut self, cx: &mut Context<Self>) {
        let Some(mut active) = self.recorder.active.take() else { return };
        // A recording that is still starting or already being completed is
        // discarded by its own task once that finishes.
        if let Some(handle) = active.handle.take() {
            capture::discard(handle);
        }
        self.recorder_ended(active, cx);
    }

    /// The app is quitting: stop the hardware and delete the file right now.
    pub(super) fn recorder_shutdown(&mut self) {
        if let Some(active) = self.recorder.active.take() {
            drop(active.handle);
        }
    }

    // -- the record button ---------------------------------------------------

    fn recorder_allowed(&self, chat: &Chat) -> (logic::Allowed, Option<logic::Refusal>) {
        self.recorder.rules.allowed(chat.id, chat.kind, self.store.group(chat).map(|group| group.status))
    }

    /// First name of the person a private chat is with ("" for other chats).
    fn recorder_peer_name(&self, chat_id: i64) -> String {
        match self.store.chats.get(&chat_id).map(|c| c.kind) {
            Some(ChatKind::Private { user_id } | ChatKind::Secret { user_id }) => {
                self.store.users.get(&user_id).map(|u| u.first_name.to_string()).unwrap_or_default()
            }
            _ => String::new(),
        }
    }

    fn record_button_down(&mut self, cx: &mut Context<Self>) {
        let ticket = self.recorder.button.press(Instant::now());
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(logic::LONG_PRESS + Duration::from_millis(5)).await;
            this.update(cx, |this, cx| {
                let outcome = this.recorder.button.held(ticket, Instant::now());
                this.record_button_outcome(outcome, cx);
            })
            .ok();
        })
        .detach();
    }

    fn record_button_outcome(&mut self, outcome: Outcome, cx: &mut Context<Self>) {
        match outcome {
            Outcome::Nothing => {}
            Outcome::Switched(_) => {
                self.recorder.switched = Some(Instant::now());
                self.recorder.morph += 1;
            }
            Outcome::Record(_) => self.recorder_begin(cx),
        }
        cx.notify();
    }

    /// The round button in the send button's place while nothing is typed.
    pub(super) fn render_record_button(&self, chat: &Chat, cx: &mut Context<Self>) -> AnyElement {
        let (allowed, refusal) = self.recorder_allowed(chat);
        let (mode, enabled) = logic::offered(self.recorder.button.mode, allowed);
        // Says why it is off, or that the other mode is behind a long press.
        let label: SharedString = match (refusal, mode, allowed.get(mode.other())) {
            (Some(refusal), ..) if !enabled => logic::refusal_text(refusal, mode, &self.recorder_peer_name(chat.id)).into(),
            (_, Mode::Voice, true) => "Record a voice message · hold for video".into(),
            (_, Mode::Video, true) => "Record a video message · hold for voice".into(),
            (_, Mode::Voice, false) => "Record a voice message".into(),
            (_, Mode::Video, false) => "Record a video message".into(),
        };
        let pressed = self.recorder.button.pressed();
        let color: Rgba = if enabled { theme::text_dim() } else { theme::text_faint() };

        // Switching modes: the old glyph shrinks away as the new one grows in.
        let morphing = self.recorder.switched.is_some_and(|at| at.elapsed() < Duration::from_millis(300));
        let face: AnyElement = if morphing && !motion::reduced() {
            let (old, new) = (glyph(mode.other()), glyph(mode));
            let layer = || div().absolute().top_0().left_0().size_full().flex().items_center().justify_center();
            motion::animate(
                div().size_full().relative(),
                ElementId::NamedInteger("record-morph".into(), self.recorder.morph),
                motion::MEDIUM,
                move |face, t| {
                    face.child(layer().opacity(1. - t).child(icon(old, 18. - 9. * t, color)))
                        .child(layer().opacity(t).child(icon(new, 9. + 9. * t, color)))
                },
            )
        } else {
            icon(glyph(mode), 18., color).into_any_element()
        };

        div()
            .id("record")
            .size(px(40.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .border_1()
            // A ring while the button is held, on its way to a long press.
            .border_color(if pressed { theme::accent_alpha(0.6) } else { theme::accent_alpha(0.) })
            .bg(if pressed { theme::raised() } else { theme::field() })
            .map(|button| {
                if enabled {
                    button.cursor_pointer().hover(|s| s.bg(theme::raised()))
                } else {
                    button.opacity(0.6)
                }
            })
            .child(face)
            .tooltip(tip(label))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.record_button_down(cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let outcome = this.recorder.button.release(Instant::now());
                    this.record_button_outcome(outcome, cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.recorder.button.pressed() {
                        this.recorder.button.leave();
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, _, cx| {
                    let outcome = this.recorder.button.right_click();
                    this.record_button_outcome(outcome, cx);
                }),
            )
            .into_any_element()
    }

    // -- recording -----------------------------------------------------------

    /// The record button was clicked: check that this chat takes the
    /// message and that macOS lets us record, then start.
    fn recorder_begin(&mut self, cx: &mut Context<Self>) {
        if self.recorder.active.is_some() {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let (chat_id, thread) = (open.chat_id, open.thread.as_ref().map(|t| (t.thread_id, t.topic)));
        let Some(chat) = self.store.chats.get(&chat_id) else { return };
        let (allowed, refusal) = self.recorder_allowed(chat);
        let (mode, enabled) = logic::offered(self.recorder.button.mode, allowed);
        if !enabled {
            let refusal = refusal.unwrap_or(logic::Refusal::Group);
            let text = logic::refusal_text(refusal, mode, &self.recorder_peer_name(chat_id));
            self.show_notice(text, cx);
            return;
        }
        match self.recorder_gate(mode) {
            Gate::Closed(media) => self.show_notice(capture::denied_text(media), cx),
            Gate::Ask(media) => self.recorder_ask(media, mode, cx),
            Gate::Open => self.recorder_start(mode, chat_id, thread, cx),
        }
    }

    fn recorder_gate(&self, mode: Mode) -> Gate {
        let needs: Vec<(Media, capture::Access)> =
            capture::needs(mode == Mode::Video).iter().map(|media| (*media, capture::access(*media))).collect();
        capture::gate(&needs)
    }

    /// Let macOS ask for the microphone or camera. Recording does not start
    /// by itself afterwards: the user clicks again once they have answered.
    fn recorder_ask(&mut self, media: Media, mode: Mode, cx: &mut Context<Self>) {
        if self.recorder.asking {
            return;
        }
        self.recorder.asking = true;
        let (answer, answered) = async_channel::bounded::<bool>(1);
        capture::request_access(media, move |granted| {
            answer.try_send(granted).ok();
        });
        cx.spawn(async move |this, cx| {
            let granted = answered.recv().await.unwrap_or(false);
            this.update(cx, |this, cx| {
                this.recorder.asking = false;
                if !granted {
                    this.show_notice(capture::denied_text(media), cx);
                    return;
                }
                // A video message needs the microphone too: ask for it next.
                match this.recorder_gate(mode) {
                    Gate::Ask(next) => this.recorder_ask(next, mode, cx),
                    Gate::Closed(media) => this.show_notice(capture::denied_text(media), cx),
                    Gate::Open => {}
                }
            })
            .ok();
        })
        .detach();
    }

    fn recorder_start(&mut self, mode: Mode, chat_id: i64, thread: Option<(i64, i32)>, cx: &mut Context<Self>) {
        self.scope_recordings();
        let extension = if mode == Mode::Video { "mp4" } else { "ogg" };
        let path = match capture::new_path(&self.recorder.directory, extension) {
            Ok(path) => path,
            Err(error) => return self.show_notice(sentence(error), cx),
        };
        let id = self.recorder.next_id;
        self.recorder.next_id += 1;
        self.recorder.active = Some(Active {
            id,
            mode,
            chat_id,
            thread,
            phase: Phase::Starting,
            handle: None,
            meter: None,
            viewfinder: None,
            preview: None,
            millis: 0,
            levels: Vec::new(),
            paused: false,
            last_action: None,
            view_once: false,
        });
        self.menu = None;
        self.recorder_focus(true, cx);

        // Opening the hardware takes a moment: off the main thread.
        let opening = cx.background_executor().spawn(async move {
            match mode {
                Mode::Voice => capture::Voice::start(&path).map(Handle::Voice),
                Mode::Video => capture::Video::start(&path).map(Handle::Video),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = opening.await;
            this.update(cx, |this, cx| {
                let current = this.recorder.active.as_mut().filter(|active| active.id == id);
                match (current, result) {
                    (Some(active), Ok(handle)) => {
                        match &handle {
                            Handle::Voice(voice) => active.meter = Some(voice.meter()),
                            Handle::Video(video) => active.viewfinder = Some(video.viewfinder()),
                        }
                        active.handle = Some(handle);
                        active.phase = Phase::Recording;
                        cx.notify();
                    }
                    (Some(_), Err(error)) => {
                        if let Some(active) = this.recorder.active.take() {
                            this.recorder_ended(active, cx);
                        }
                        this.show_notice(sentence(error), cx);
                    }
                    // Cancelled while the hardware was starting.
                    (None, Ok(handle)) => capture::discard(handle),
                    (None, Err(_)) => {}
                }
            })
            .ok();
        })
        .detach();

        // Refresh the bar for as long as this recording exists.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(TICK).await;
                if !this.update(cx, |this, cx| this.recorder_poll(id, cx)).unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// One tick of a recording: read the meters, keep Telegram informed,
    /// stop at the limit. False once the recording is gone.
    fn recorder_poll(&mut self, id: u64, cx: &mut Context<Self>) -> bool {
        let Some(active) = self.recorder.active.as_mut().filter(|active| active.id == id) else { return false };
        // The recording belongs to the conversation it was started in.
        if !recording_destination(&self.store, active.chat_id, active.thread) {
            self.recorder_cancel(cx);
            return false;
        }
        if self.app_lock.locked && active.phase == Phase::Recording && !active.paused {
            self.recorder_toggle_pause(cx);
            return true;
        }
        if active.phase != Phase::Recording {
            return true;
        }

        let mut changed = false;
        let mut failure = None;
        let limit = match active.mode {
            Mode::Voice => capture::VOICE_LIMIT_MS,
            Mode::Video => capture::VIDEO_LIMIT_MS,
        };
        if let Some(meter) = &active.meter {
            failure = meter.failure();
            let millis = meter.millis();
            if millis != active.millis {
                active.millis = millis;
                active.levels = meter.levels(LIVE_BARS);
                changed = true;
            }
        }
        if let Some(viewfinder) = &active.viewfinder {
            let millis = viewfinder.millis();
            changed |= millis / 100 != active.millis / 100;
            active.millis = millis;
            let side = capture::SIDE as u32;
            let frame = viewfinder.take_frame().and_then(|pixels| image::RgbaImage::from_raw(side, side, pixels));
            if let Some(frame) = frame {
                let image = Arc::new(RenderImage::new(vec![image::Frame::new(frame)]));
                if let Some(old) = active.preview.replace(image) {
                    cx.drop_image(old, None);
                }
                changed = true;
            }
        }

        let due = active.last_action.is_none_or(|at| at.elapsed() >= ACTION_EVERY);
        let action = (due && !active.paused).then(|| {
            active.last_action = Some(Instant::now());
            let action = match active.mode {
                Mode::Voice => "chatActionRecordingVoiceNote",
                Mode::Video => "chatActionRecordingVideoNote",
            };
            (active.chat_id, active.thread, action)
        });
        let at_limit = active.millis >= limit;
        if let Some((chat_id, thread, action)) = action {
            self.recorder_chat_action(chat_id, thread, json!({"@type": action}));
        }

        if let Some(error) = failure {
            self.recorder_cancel(cx);
            self.show_notice(sentence(error), cx);
            return false;
        }
        if at_limit {
            self.recorder_finish(cx);
        }
        if changed {
            cx.notify();
        }
        true
    }

    fn recorder_chat_action(&self, chat_id: i64, thread: Option<(i64, i32)>, action: Value) {
        let mut request = json!({"@type": "sendChatAction", "chat_id": chat_id, "action": action});
        if let Some((thread, topic)) = thread {
            request["topic_id"] = super::convo::logic::thread_topic(thread, topic);
        }
        self.store.td.send(request);
    }

    pub(super) fn pause_for_lock(&mut self, cx: &mut Context<Self>) {
        if self.recorder.active.as_ref().is_some_and(|active| !active.paused) {
            self.recorder_toggle_pause(cx);
        }
    }

    fn recorder_toggle_pause(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.recorder.active.as_mut() else { return };
        let Some(meter) = active.meter.as_ref().filter(|_| active.phase == Phase::Recording) else { return };
        active.paused = !active.paused;
        meter.set_paused(active.paused);
        let paused = active.paused;
        let (chat_id, thread) = (active.chat_id, active.thread);
        if paused {
            self.recorder_chat_action(chat_id, thread, json!({"@type": "chatActionCancel"}));
        } else {
            active.last_action = None;
        }
        cx.notify();
    }

    /// View-once can be offered for a recording in this chat.
    fn recorder_view_once_allowed(&self, chat_id: i64) -> bool {
        self.store.chats.get(&chat_id).is_some_and(|chat| super::view_once::eligible(&self.store, chat))
    }

    /// Switch view-once for the recording in progress. Fixed once sending.
    fn recorder_toggle_view_once(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.recorder.active.as_ref() else { return };
        if active.phase == Phase::Sending || !self.recorder_view_once_allowed(active.chat_id) {
            return;
        }
        if let Some(active) = self.recorder.active.as_mut() {
            active.view_once = !active.view_once;
        }
        cx.notify();
    }

    /// Stop recording and send what was recorded.
    pub(super) fn recorder_finish(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.recorder.active.as_mut() else { return };
        if active.phase != Phase::Recording {
            return;
        }
        if !recording_destination(&self.store, active.chat_id, active.thread) {
            return self.recorder_cancel(cx);
        }
        let Some(handle) = active.handle.take() else { return };
        active.phase = Phase::Sending;
        let id = active.id;
        let reply = self.reply_to;
        let quote = self.reply_quote.clone();
        cx.notify();
        // Completing the file waits for the encoder: off the main thread.
        let completing = cx.background_executor().spawn(async move {
            match handle {
                Handle::Voice(voice) => voice.finish().map(Recorded::Voice),
                Handle::Video(video) => video.finish().map(Recorded::Video),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = completing.await;
            this.update(cx, |this, cx| this.recorder_completed(id, reply, quote, result, cx)).ok();
        })
        .detach();
    }

    fn recorder_completed(
        &mut self,
        id: u64,
        reply: Option<i64>,
        quote: Option<Value>,
        result: Result<Recorded, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self.recorder.active.take_if(|active| active.id == id) else {
            // Cancelled while the file was being completed.
            if let Ok(recorded) = result {
                recorded.delete();
            }
            return;
        };
        if !recording_destination(&self.store, active.chat_id, active.thread) {
            self.recorder_ended(active, cx);
            if let Ok(recorded) = result {
                recorded.delete();
            }
            return;
        }
        let (mode, chat_id, thread, view_once) = (active.mode, active.chat_id, active.thread, active.view_once);
        self.recorder_ended(active, cx);
        let recorded = match result {
            Ok(recorded) => recorded,
            Err(error) => return self.show_notice(sentence(error), cx),
        };
        if recorded.millis() < logic::SHORTEST_MS {
            recorded.delete();
            return self.show_notice("That was too short to send.", cx);
        }
        // Never send it without the protection that was asked for.
        if view_once && !self.recorder_view_once_allowed(chat_id) {
            recorded.delete();
            return self.show_notice("View once isn't available in this chat, so nothing was sent.", cx);
        }
        let (request, uploading) = recorded.send_request(chat_id, thread, reply, quote.as_ref(), view_once);
        if self.reply_to == reply && self.reply_quote == quote {
            self.reply_to = None;
            self.reply_quote = None;
        }
        self.recorder_chat_action(chat_id, thread, json!({"@type": uploading, "progress": 0}));
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            if let Err(error) = response.await {
                this.update(cx, |this, cx| {
                    let name = this.recorder_peer_name(chat_id);
                    this.show_notice(logic::send_error_text(error.code, &error.message, mode, &name), cx);
                })
                .ok();
            }
        })
        .detach();
        self.scroll_to_bottom(cx);
    }

    /// Tidy up after a recording, however it ended.
    fn recorder_ended(&mut self, mut active: Active, cx: &mut Context<Self>) {
        if let Some(image) = active.preview.take() {
            cx.drop_image(image, None);
        }
        if active.phase != Phase::Starting && self.store.auth == Auth::Ready {
            self.recorder_chat_action(active.chat_id, active.thread, json!({"@type": "chatActionCancel"}));
        }
        self.recorder_focus(false, cx);
        cx.notify();
    }

    /// Give the keyboard to the recording bar, or back to the composer.
    fn recorder_focus(&self, recording: bool, cx: &mut Context<Self>) {
        let handle = if recording { self.recorder.focus.clone() } else { self.composer.focus_handle(cx) };
        let bar = self.recorder.focus.clone();
        let window = self.recorder.window;
        cx.spawn(async move |_, cx| {
            window
                .update(cx, |_, window, cx| {
                    // Only take the keyboard back if the bar still has it.
                    if recording || bar.is_focused(window) {
                        window.focus(&handle, cx);
                    }
                })
                .ok();
        })
        .detach();
    }

    // -- drawing -------------------------------------------------------------

    /// The row that replaces the composer while recording.
    pub(super) fn render_recording_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.recorder.active.as_ref()?;
        let video = active.mode == Mode::Video;
        let recording = active.phase == Phase::Recording;
        let live = recording && !active.paused;

        let dot = div().size(px(10.)).flex_none().rounded_full().bg(theme::danger());
        let dot = if live { motion::pulse(dot, "record-dot") } else { dot.opacity(0.45).into_any_element() };
        let status: Option<&'static str> = match active.phase {
            Phase::Starting if video => Some("Starting the camera…"),
            Phase::Starting => Some("Starting the microphone…"),
            Phase::Sending => Some("Sending…"),
            Phase::Recording if video => Some("Recording a video message"),
            Phase::Recording if active.paused => Some("Paused"),
            Phase::Recording => None,
        };

        // Loudness of the last few seconds, newest at the right edge.
        let waveform = (!video && recording).then(|| {
            let color: Rgba = if active.paused { theme::text_faint() } else { theme::accent() };
            div().flex_1().min_w_0().h(px(24.)).flex().items_center().justify_end().gap(px(2.)).overflow_hidden().children(
                active.levels.iter().map(move |level| {
                    div().w(px(3.)).h(px(3. + 21. * level.clamp(0., 1.))).flex_none().rounded_full().bg(color)
                }),
            )
        });

        let pill = div()
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .pl(px(15.))
            .pr(px(14.))
            .gap(px(10.))
            .rounded_full()
            .bg(theme::field())
            .flex()
            .items_center()
            .child(dot)
            .child(
                div()
                    .w(px(56.))
                    .flex_none()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::MEDIUM)
                    .child(SharedString::from(logic::clock(active.millis))),
            )
            .children(status.map(|status| {
                let label = div().min_w_0().truncate().text_color(theme::text_dim()).child(status);
                if recording { label.into_any_element() } else { motion::pulse(label, "record-status") }
            }))
            .children(waveform)
            .when(video || !recording, |pill| pill.child(div().flex_1()))
            .when(video && recording, |pill| {
                pill.child(
                    div()
                        .flex_none()
                        .text_size(px(12.5))
                        .text_color(theme::text_faint())
                        .child(SharedString::from(format!("up to {}", logic::clock_whole(capture::VIDEO_LIMIT_MS)))),
                )
            });

        let cancel = div()
            .id("record-cancel")
            .map(crate::ui::widgets::tab_button)
            .h(px(40.))
            .px(px(16.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text_dim())
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.07)).text_color(theme::text()))
            .active(|s| s.bg(theme::overlay(0.12)).opacity(0.8))
            .child("Cancel")
            .on_click(cx.listener(|this, _, _, cx| this.recorder_cancel(cx)));

        let pause = (!video && recording).then(|| {
            icon_button("record-pause", if active.paused { ic::MIC } else { ic::PAUSE }, 40.)
                .on_click(cx.listener(|this, _, _, cx| this.recorder_toggle_pause(cx)))
        });

        let send = div()
            .id("record-send")
            .when(recording, crate::ui::widgets::tab_button)
            .size(px(40.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::accent_gradient())
            .map(|button| {
                if recording {
                    button.cursor_pointer().hover(|s| s.opacity(0.9)).active(|s| s.opacity(0.7))
                } else {
                    button.opacity(0.5)
                }
            })
            .child(icon(ic::SEND, 18., gpui::white()))
            .on_click(cx.listener(|this, _, _, cx| this.recorder_finish(cx)));

        // Opt-in for each recording, in private chats with a person.
        let once = self.recorder_view_once_allowed(active.chat_id).then(|| {
            super::view_once::recording_switch(active.view_once, active.phase != Phase::Sending)
                .on_click(cx.listener(|this, _, _, cx| this.recorder_toggle_view_once(cx)))
        });

        let row =
            div().flex().items_center().gap(px(8.)).child(cancel).child(pill).children(pause).children(once).child(send);
        let bar = div()
            .flex_none()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(12.))
            .track_focus(&self.recorder.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.recorder.focus.is_focused(window) || event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "enter" => this.recorder_finish(cx),
                    "space" => this.recorder_toggle_pause(cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(motion::appear(row, ElementId::NamedInteger("record-bar".into(), active.id), motion::FAST, 6.));
        Some(bar.into_any_element())
    }

    /// The round viewfinder of a video message, over the conversation.
    pub(super) fn render_recorder_overlay(&self) -> Option<AnyElement> {
        let active = self.recorder.active.as_ref().filter(|active| active.mode == Mode::Video)?;
        let progress = logic::progress(active.millis, capture::VIDEO_LIMIT_MS);
        // The last ten seconds turn the ring red.
        let near_end = capture::VIDEO_LIMIT_MS.saturating_sub(active.millis) <= 10_000;
        let ring_color: Rgba = if near_end { theme::danger() } else { theme::accent() };

        let ring = canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                let centre = bounds.center();
                let radius = f32::from(bounds.size.width) / crate::theme::scale() / 2. - 3.;
                // An arc from twelve o'clock, clockwise, as a fine polyline.
                let mut arc = |fraction: f32, color: Rgba| {
                    let steps = ((fraction * 180.).ceil() as usize).max(1);
                    let mut path = PathBuilder::stroke(px(4.));
                    for step in 0..=steps {
                        let angle = fraction * TAU * step as f32 / steps as f32 - TAU / 4.;
                        let at = point(centre.x + px(radius * angle.cos()), centre.y + px(radius * angle.sin()));
                        if step == 0 { path.move_to(at) } else { path.line_to(at) }
                    }
                    if let Ok(path) = path.build() {
                        window.paint_path(path, color);
                    }
                };
                arc(1., theme::overlay(0.12));
                if progress > 0. {
                    arc(progress, ring_color);
                }
            },
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();

        let lens: AnyElement = match &active.preview {
            Some(frame) => img(frame.clone()).size(px(LENS)).rounded_full().into_any_element(),
            // Until the camera delivers its first frame.
            None => motion::pulse(
                div()
                    .size(px(LENS))
                    .rounded_full()
                    .bg(theme::field())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(ic::VIDEO, 44., theme::text_faint())),
                "record-lens",
            ),
        };

        let time = div()
            .h(px(30.))
            .px(px(13.))
            .gap(px(8.))
            .rounded_full()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .flex()
            .items_center()
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .child(div().size(px(8.)).rounded_full().bg(theme::danger()))
            .child(SharedString::from(format!(
                "{} / {}",
                logic::clock_whole(active.millis),
                logic::clock_whole(capture::VIDEO_LIMIT_MS)
            )));

        // Between the header and the recording bar, so both stay usable.
        let overlay = div()
            .id("record-overlay")
            .occlude()
            .absolute()
            .left_0()
            .w_full()
            .top(px(60.))
            .bottom(px(60.))
            .bg(theme::hexa(0x000000, 0.72))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.))
            .child(
                div()
                    .size(px(LENS + 24.))
                    .flex_none()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ring)
                    .child(lens),
            )
            .child(time)
            .child(div().text_size(px(12.5)).text_color(theme::text_faint()).child("Enter to send · Esc to cancel"));
        Some(motion::fade(overlay, ElementId::NamedInteger("record-overlay-in".into(), active.id), motion::MEDIUM))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_sends_use_the_captured_thread_and_reply() {
        let voice = Recorded::Voice(VoiceNote { path: "/tmp/a.ogg".into(), millis: 7_600, waveform: vec![] });
        let video = Recorded::Video(VideoNote { path: "/tmp/a.mp4".into(), thumbnail: None, millis: 12_300 });
        for (note, kind) in [(voice, "inputMessageVoiceNote"), (video, "inputMessageVideoNote")] {
            let quote = json!({"@type":"inputTextQuote","text":super::super::emoji_text("hi", &[]),"position":2});
            let (quoted, _) = note.send_request(-100, Some((7, 0)), Some(42), Some(&quote), false);
            assert!(quoted["input_message_content"]["self_destruct_type"].is_null(), "view-once is opt-in");
            assert_eq!(quoted["reply_to"]["message_id"], 42);
            assert_eq!(quoted["reply_to"]["quote"], quote);
            for (thread, reply, expected_reply) in [
                ((7, 7), None, None),
                ((7, 7), Some(42), Some(42)),
                ((7, 0), None, Some(7)),
                ((7, 0), Some(42), Some(42)),
            ] {
                let (request, _) = note.send_request(-100, Some(thread), reply, None, false);
                assert_eq!(request["@type"], "sendMessage");
                assert_eq!(request["chat_id"], -100);
                assert_eq!(request["input_message_content"]["@type"], kind);
                let topic = if thread.1 == 0 {
                    json!({"@type": "messageTopicThread", "message_thread_id": 7})
                } else {
                    json!({"@type": "messageTopicForum", "forum_topic_id": 7})
                };
                assert_eq!(request["topic_id"], topic);
                if let Some(id) = expected_reply {
                    assert_eq!(request["reply_to"], json!({"@type": "inputMessageReplyToMessage", "message_id": id}));
                } else {
                    assert!(request.get("reply_to").is_none());
                }
            }
        }
    }

    #[test]
    fn view_once_recordings_open_once_and_keep_their_destination() {
        let voice = Recorded::Voice(VoiceNote { path: "/tmp/a.ogg".into(), millis: 7_600, waveform: vec![] });
        let video = Recorded::Video(VideoNote { path: "/tmp/a.mp4".into(), thumbnail: None, millis: 12_300 });
        for (note, kind) in [(voice, "inputMessageVoiceNote"), (video, "inputMessageVideoNote")] {
            let (request, _) = note.send_request(5, None, Some(42), None, true);
            let content = &request["input_message_content"];
            assert_eq!(content["@type"], kind);
            assert_eq!(content["self_destruct_type"], json!({"@type": "messageSelfDestructTypeImmediately"}));
            assert_eq!((&request["chat_id"], &request["reply_to"]["message_id"]), (&json!(5), &json!(42)));
        }
    }

    #[test]
    fn voice_message_content() {
        let note = VoiceNote { path: "/tmp/a.ogg".into(), millis: 7_600, waveform: vec![0xff, 0x03] };
        let content = voice_content(&note);
        assert_eq!(
            content,
            json!({"@type": "inputMessageVoiceNote", "voice_note": {
                "@type": "inputVoiceNote",
                "voice_note": {"@type": "inputFileLocal", "path": "/tmp/a.ogg"},
                "duration": 8,
                "waveform": "/wM=",
            }})
        );
    }

    #[test]
    fn video_message_content() {
        let mut note = VideoNote { path: "/tmp/a.mp4".into(), thumbnail: Some("/tmp/a.jpg".into()), millis: 12_300 };
        let content = video_content(&note);
        assert_eq!(
            content,
            json!({"@type": "inputMessageVideoNote", "video_note": {
                "@type": "inputVideoNote",
                "video_note": {"@type": "inputFileLocal", "path": "/tmp/a.mp4"},
                "thumbnail": {"@type": "inputThumbnail", "thumbnail": {"@type": "inputFileLocal", "path": "/tmp/a.jpg"},
                              "width": 384, "height": 384},
                "duration": 12,
                "length": 384,
            }})
        );
        // No thumbnail, and a hair over the limit: still a 60-second message.
        note.thumbnail = None;
        note.millis = 60_033;
        let content = video_content(&note);
        assert!(content["video_note"]["thumbnail"].is_null());
        assert_eq!(content["video_note"]["duration"], 60);
    }

    #[test]
    fn errors_read_as_sentences() {
        assert_eq!(sentence("could not start recording: busy".into()), "Could not start recording: busy.");
        assert_eq!(sentence("No camera was found.".into()), "No camera was found.");
        assert_eq!(sentence(String::new()), "");
    }
}
