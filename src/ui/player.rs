//! Playing voice and video messages in place, music, and videos in the
//! media viewer: the bubbles' controls, the now-playing bar, and the
//! bookkeeping that ties them to the audio engine and the system player.
//!
//! Only one thing makes sound at a time (see [`hush`]). A voice message or a
//! piece of music keeps playing when the user moves to another chat (the bar
//! under the header follows along); a video message plays in its bubble and
//! stops when it ends; a video plays in the viewer and stops when it closes.
//!
//! Nothing here repaints on its own: a timer runs only while something is
//! playing or being fetched, and ends with it.

mod controls;
mod music;
mod photo_sticker;
mod viewer;

use std::{
    f32::consts::PI,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};

use crate::theme::px;
use gpui::{
    AnyElement, Bounds, Context, CursorStyle, DispatchPhase, ElementId, FontWeight, HitboxBehavior, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, RenderImage, Rgba, SharedString,
    canvas, div, fill, img, point, prelude::*, size,
};
use serde_json::json;

use super::{Hotline, motion, widgets::*};
use crate::{
    media::playback::{self, Player, Status, decode, video::Video},
    store::{Content, Message, Picture},
    theme, util,
};

/// Diameter of a video message.
const NOTE_SIZE: f32 = 240.;
/// Height of the bar under the chat header.
pub const BAR_HEIGHT: f32 = 44.;

/// A voice message that is, or is about to be, playing.
#[derive(Clone)]
struct Voice {
    chat_id: i64,
    message_id: i64,
    file: i32,
    /// Who sent it, for the now-playing bar.
    title: SharedString,
    /// Length in seconds as the message states it.
    duration: f64,
}

/// What a download in flight is for.
enum Pending {
    Voice { voice: Voice, from: f32 },
    Video { chat_id: i64, message_id: i64, file: i32 },
    Music { chat_id: i64, entry: music::Entry },
}

/// The things that make sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sound {
    Voice,
    Music,
    /// A round video message.
    Note,
    /// A video in the viewer.
    Movie,
}

/// What happens to something already making sound.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hush {
    /// Paused, to be picked up again from the bar or the viewer.
    Pause,
    /// Put away.
    Stop,
}

/// What `other` must do when `starting` starts: one thing with sound at a
/// time. Voice messages and music share one audio engine, so either
/// replaces the other; a video message is too small a thing to resume.
pub fn hush(starting: Sound, other: Sound) -> Option<Hush> {
    use Sound::*;
    match (starting, other) {
        (a, b) if a == b => None,
        (Voice | Music, Voice | Music) => Some(Hush::Stop),
        (_, Note) => Some(Hush::Stop),
        _ => Some(Hush::Pause),
    }
}

/// Something dragged on a progress bar.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seek {
    Music(i64),
    Movie,
    Volume,
}

struct VideoNow {
    chat_id: i64,
    message_id: i64,
    video: Video,
    /// The picture on screen.
    image: Option<Arc<RenderImage>>,
}

pub struct State {
    audio: Player,
    /// The voice message the engine has loaded.
    voice: Option<Voice>,
    /// Voice messages after it in its chat, as of when it started: what
    /// plays next if that chat is no longer the one on screen.
    queue: Vec<Voice>,
    pending: Option<Pending>,
    video: Option<VideoNow>,
    /// Waveform being dragged: the message and where the pointer is.
    scrub: Option<(i64, f32)>,
    /// Progress or volume bar being dragged, and where the pointer is (0 to 1).
    seek: Option<(Seek, f32)>,
    ticking: bool,
    /// The piece of music the engine has loaded, and the list it is from.
    music: Option<music::Now>,
    playlist: music::Playlist,
    /// The media viewer's state while it is open.
    view: Option<viewer::View>,
    /// Viewer settings that carry over from one video to the next.
    volume: f32,
    muted: bool,
    movie_speed: f32,
    /// Keyboard focus for the viewer, and what had it before.
    pub(super) focus: Option<gpui::FocusHandle>,
    /// A call or a recording was going on at the last look.
    interrupted: bool,
    /// What the conversation column last showed of playback.
    shown: Option<Shown>,
}

/// What the conversation column shows of playback that changes by itself
/// (the now-playing bar, a voice message's waveform and time, a download
/// ring), rounded to what can be seen. A tick redraws the column only when
/// this changes.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    status: Option<Status>,
    /// Seconds in, and thousandths of the way through.
    second: i64,
    progress: i32,
    /// A download being waited for, in half-percents.
    download: Option<(i32, i32)>,
}

impl Shown {
    fn of(status: Option<Status>, position: f64, duration: f64, download: Option<(i32, f32)>) -> Shown {
        Shown {
            status,
            second: position.max(0.).floor() as i64,
            progress: (playback::fraction(position, duration) * 1000.).round() as i32,
            download: download.map(|(file, done)| (file, (done * 200.).round() as i32)),
        }
    }
}

impl State {
    pub fn new() -> Self {
        State {
            audio: Player::new(),
            voice: None,
            queue: Vec::new(),
            pending: None,
            video: None,
            scrub: None,
            seek: None,
            ticking: false,
            music: None,
            playlist: music::Playlist::default(),
            view: None,
            volume: 1.,
            muted: false,
            movie_speed: 1.,
            focus: None,
            interrupted: false,
            shown: None,
        }
    }

    /// Whether the now-playing bar is showing.
    pub fn bar_visible(&self) -> bool {
        self.voice.is_some() || self.music.is_some()
    }

    /// The file a download in flight is waited for to start something.
    fn pending_file(&self) -> Option<i32> {
        match &self.pending {
            Some(Pending::Voice { voice, .. }) => Some(voice.file),
            Some(Pending::Video { file, .. }) => Some(*file),
            Some(Pending::Music { entry, .. }) => Some(entry.file),
            None => None,
        }
    }

    fn pending_message(&self) -> Option<i64> {
        match &self.pending {
            Some(Pending::Voice { voice, .. }) => Some(voice.message_id),
            Some(Pending::Video { message_id, .. }) => Some(*message_id),
            Some(Pending::Music { entry, .. }) => Some(entry.message_id),
            None => None,
        }
    }

    /// Whether anything needs the timer: sound or pictures moving, or a
    /// download to wait for.
    fn active(&self) -> bool {
        let engine = (self.voice.is_some() || self.music.is_some())
            && matches!(self.audio.snapshot().status, Status::Playing | Status::Finished | Status::Failed);
        self.pending.is_some()
            || self.video.as_ref().is_some_and(|v| v.video.is_playing())
            || engine
            || self.view.as_ref().is_some_and(|v| v.busy())
    }
}

/// The voice message to play after `after` finishes: the next one below it.
pub fn next_voice(messages: &[Message], after: i64) -> Option<&Message> {
    messages.iter().find(|m| m.id > after && matches!(m.content, Content::Voice { .. }))
}

/// Label for a playback speed: "1×", "1.5×", "2×".
fn speed_label(speed: f32) -> SharedString {
    if (speed - speed.round()).abs() < 0.01 { format!("{}×", speed.round() as i32).into() } else { format!("{speed:.1}×").into() }
}

/// Width of a voice message's waveform: longer messages get more room.
fn waveform_width(duration: i32) -> f32 {
    (96. + 4. * duration.clamp(0, 30) as f32).round()
}

impl Hotline {
    fn voice_of(&self, message: &Message) -> Option<Voice> {
        let Content::Voice { duration, file, .. } = &message.content else { return None };
        Some(Voice {
            chat_id: message.chat_id,
            message_id: message.id,
            file: *file,
            title: self.store.sender_name(message.sender),
            duration: *duration as f64,
        })
    }

    /// Stop all playback and forget it (logging out, quitting).
    pub(super) fn stop_playback(&mut self, cx: &mut Context<Self>) {
        self.player.audio.stop();
        self.player.voice = None;
        self.player.queue.clear();
        self.player.pending = None;
        self.player.scrub = None;
        self.player.seek = None;
        self.stop_music();
        if self.player.view.is_some() {
            self.viewer = None;
            self.release_media_viewer();
        }
        self.stop_video(cx);
        cx.notify();
    }

    /// A call or a recording is going on.
    fn interrupting(&self) -> bool {
        self.store.call.as_ref().is_some_and(|call| !call.is_over()) || self.group_call_active() || self.recorder_busy()
    }

    /// Whether an open story must hold still: a call or a recording is on,
    /// or something else is making sound (it stopped everything when it
    /// started, so this is something started since, by the media keys say).
    pub(super) fn story_hushed(&self) -> bool {
        self.interrupting()
            || (self.player.voice.is_some() || self.player.music.is_some()) && self.player.audio.snapshot().status == Status::Playing
            || self.player.video.as_ref().is_some_and(|v| v.video.is_playing())
            || self.player.view.as_ref().is_some_and(|v| v.playing())
    }

    /// Make way for `starting`: everything else with sound pauses or stops.
    fn hush_others(&mut self, starting: Sound, cx: &mut Context<Self>) {
        // Started on purpose during a call: that call doesn't pause it again.
        self.player.interrupted = self.interrupting();
        let engine = if self.player.voice.is_some() {
            Some(Sound::Voice)
        } else if self.player.music.is_some() {
            Some(Sound::Music)
        } else {
            None
        };
        if let Some(engine) = engine {
            match hush(starting, engine) {
                Some(Hush::Stop) => {
                    self.player.audio.stop();
                    self.player.voice = None;
                    self.player.queue.clear();
                    self.stop_music();
                }
                Some(Hush::Pause) => {
                    if self.player.audio.snapshot().status == Status::Playing {
                        self.player.audio.pause();
                    }
                    self.sync_now_playing();
                }
                None => {}
            }
        }
        if self.player.video.is_some() && hush(starting, Sound::Note).is_some() {
            self.stop_video(cx);
        }
        if hush(starting, Sound::Movie).is_some() {
            self.pause_movie();
        }
        // A download being waited for to start something else is dropped.
        let pending = match &self.player.pending {
            Some(Pending::Voice { .. }) => Some(Sound::Voice),
            Some(Pending::Music { .. }) => Some(Sound::Music),
            Some(Pending::Video { .. }) => Some(Sound::Note),
            None => None,
        };
        if pending.is_some_and(|pending| hush(starting, pending).is_some()) {
            self.player.pending = None;
        }
    }

    /// A call or a recording started: everything pauses (once; the user may
    /// carry on playing afterwards).
    fn check_interruptions(&mut self, cx: &mut Context<Self>) {
        let busy = self.interrupting();
        if busy && !self.player.interrupted {
            if self.player.audio.snapshot().status == Status::Playing {
                self.player.audio.pause();
                self.sync_now_playing();
            }
            if let Some(now) = self.player.video.as_mut() {
                now.video.pause();
            }
            self.pause_movie();
            cx.notify();
        }
        self.player.interrupted = busy;
    }

    fn stop_video(&mut self, cx: &mut Context<Self>) {
        if let Some(video) = self.player.video.take() {
            if let Some(image) = video.image {
                cx.drop_image(image, None);
            }
        }
    }

    /// Play/pause button of a voice message.
    fn toggle_voice(&mut self, message_id: i64, cx: &mut Context<Self>) {
        if self.player.pending_message() == Some(message_id) {
            return;
        }
        if self.player.voice.as_ref().is_some_and(|v| v.message_id == message_id) {
            match self.player.audio.snapshot().status {
                Status::Playing => self.player.audio.pause(),
                _ => {
                    self.hush_others(Sound::Voice, cx);
                    self.player.audio.play();
                }
            }
            self.keep_ticking(cx);
            cx.notify();
            return;
        }
        self.start_voice(message_id, 0., cx);
    }

    /// Play/pause from the now-playing bar.
    fn toggle_current(&mut self, cx: &mut Context<Self>) {
        if let Some(message_id) = self.player.voice.as_ref().map(|v| v.message_id) {
            self.toggle_voice(message_id, cx);
        } else if let Some(message_id) = self.player.music.as_ref().map(|m| m.entry.message_id) {
            self.toggle_music(message_id, cx);
        }
    }

    /// Start a voice message of the conversation on screen, `from` (0 to 1)
    /// of the way in.
    fn start_voice(&mut self, message_id: i64, from: f32, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        let Some(voice) = open.index_of(message_id).and_then(|ix| self.voice_of(&open.messages[ix])) else { return };
        let queue = open.messages.iter().filter(|m| m.id > message_id).filter_map(|m| self.voice_of(m)).collect();
        self.player.queue = queue;
        self.begin_voice(voice, from, cx);
    }

    fn begin_voice(&mut self, voice: Voice, from: f32, cx: &mut Context<Self>) {
        self.hush_others(Sound::Voice, cx);
        self.player.scrub = None;
        if voice.file == 0 {
            return;
        }
        match self.store.file_path_if_ready(voice.file) {
            Some(path) => {
                self.player.pending = None;
                self.player.audio.load(PathBuf::from(path.as_ref()), from as f64 * voice.duration);
                // Tells Telegram (and the sender) it has been listened to.
                self.store.td.send(json!({
                    "@type": "openMessageContent", "chat_id": voice.chat_id, "message_id": voice.message_id,
                }));
                self.player.voice = Some(voice);
            }
            None => {
                // Fetch it first; the timer starts it when it arrives.
                self.player.audio.stop();
                self.player.voice = None;
                self.store.download(voice.file, 32);
                self.player.pending = Some(Pending::Voice { voice, from });
            }
        }
        self.keep_ticking(cx);
        cx.notify();
    }

    /// The current voice message ended: carry on with the next one.
    fn advance(&mut self, cx: &mut Context<Self>) {
        let Some(current) = self.player.voice.clone() else { return };
        // The chat on screen knows about messages that arrived meanwhile.
        let on_screen = self.store.open.as_ref().filter(|o| o.chat_id == current.chat_id && o.index_of(current.message_id).is_some());
        let next = match on_screen {
            Some(open) => next_voice(&open.messages, current.message_id).and_then(|m| self.voice_of(m)),
            None => self.player.queue.iter().find(|v| v.message_id > current.message_id).cloned(),
        };
        match next {
            Some(next) => self.begin_voice(next, 0., cx),
            None => {
                self.player.audio.stop();
                self.player.voice = None;
                self.player.queue.clear();
                cx.notify();
            }
        }
    }

    fn cycle_speed(&mut self, cx: &mut Context<Self>) {
        let speed = playback::next_speed(self.player.audio.speed());
        self.player.audio.set_speed(speed);
        self.sync_now_playing();
        cx.notify();
    }

    /// A press on a waveform at `fraction` of its width.
    fn scrub_start(&mut self, message_id: i64, fraction: f32, cx: &mut Context<Self>) {
        if self.player.voice.as_ref().is_some_and(|v| v.message_id == message_id) {
            self.player.scrub = Some((message_id, fraction));
            cx.notify();
        } else if self.player.pending_message() != Some(message_id) {
            // Not playing yet: start right there.
            self.start_voice(message_id, fraction, cx);
        }
    }

    fn scrub_move(&mut self, message_id: i64, fraction: f32, cx: &mut Context<Self>) {
        if let Some((scrubbed, at)) = &mut self.player.scrub {
            if *scrubbed == message_id && *at != fraction {
                *at = fraction;
                cx.notify();
            }
        }
    }

    /// The pointer was released: jump to where the waveform was left.
    fn scrub_end(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some((scrubbed, fraction)) = self.player.scrub else { return };
        if scrubbed != message_id {
            return;
        }
        self.player.scrub = None;
        if let Some(voice) = self.player.voice.as_ref().filter(|v| v.message_id == message_id) {
            let snapshot = self.player.audio.snapshot();
            let duration = if snapshot.duration > 0. { snapshot.duration } else { voice.duration };
            self.player.audio.seek(fraction as f64 * duration);
            if snapshot.status == Status::Finished {
                self.player.audio.play();
            }
            self.keep_ticking(cx);
        }
        cx.notify();
    }

    /// A press on a progress or volume bar, `fraction` of the way along.
    fn seek_start(&mut self, target: Seek, fraction: f32, cx: &mut Context<Self>) {
        match target {
            Seek::Music(id) if self.player.music.as_ref().is_none_or(|m| m.entry.message_id != id) => return,
            Seek::Movie if self.player.view.as_ref().and_then(|v| v.video.as_ref()).is_none() => return,
            _ => {}
        }
        self.player.seek = Some((target, fraction));
        self.seek_move(target, fraction, cx);
    }

    fn seek_move(&mut self, target: Seek, fraction: f32, cx: &mut Context<Self>) {
        let Some((dragged, at)) = &mut self.player.seek else { return };
        if *dragged != target {
            return;
        }
        *at = fraction;
        match target {
            Seek::Volume => self.set_movie_volume(fraction, cx),
            // The picture follows the pointer.
            Seek::Movie => {
                if let Some(movie) = self.player.view.as_mut().and_then(|v| v.video.as_mut()).and_then(|v| v.movie.as_mut()) {
                    if let Some(duration) = movie.duration() {
                        movie.seek(fraction as f64 * duration);
                    }
                }
            }
            Seek::Music(_) => {}
        }
        cx.notify();
    }

    /// The pointer was released: jump to where the bar was left.
    fn seek_end(&mut self, target: Seek, cx: &mut Context<Self>) {
        let Some((dragged, fraction)) = self.player.seek else { return };
        if dragged != target {
            return;
        }
        self.player.seek = None;
        if let Seek::Music(_) = target {
            let snapshot = self.player.audio.snapshot();
            let duration = match (snapshot.duration, &self.player.music) {
                (d, _) if d > 0. => d,
                (_, Some(now)) => now.entry.duration,
                _ => 0.,
            };
            self.player.audio.seek(fraction as f64 * duration);
            if snapshot.status == Status::Finished {
                self.player.audio.play();
            }
            if let Some(now) = self.player.music.as_mut() {
                now.forget_shown();
            }
            self.sync_now_playing();
            self.keep_ticking(cx);
        }
        cx.notify();
    }

    /// Click on a video message: play it with sound, or pause it.
    fn toggle_video(&mut self, message_id: i64, cx: &mut Context<Self>) {
        if self.player.pending_message() == Some(message_id) {
            return;
        }
        if let Some(now) = self.player.video.as_ref().filter(|v| v.message_id == message_id) {
            if now.video.is_playing() {
                if let Some(now) = self.player.video.as_mut() {
                    now.video.pause();
                }
            } else {
                self.hush_others(Sound::Note, cx);
                if let Some(now) = self.player.video.as_mut() {
                    now.video.play();
                }
            }
            self.keep_ticking(cx);
            cx.notify();
            return;
        }
        let Some(message) = self.store.find_message(message_id) else { return };
        let Content::VideoNote { file, .. } = &message.content else { return };
        let (chat_id, file) = (message.chat_id, *file);
        if file == 0 {
            return;
        }
        // One thing at a time.
        self.hush_others(Sound::Note, cx);
        self.stop_video(cx);
        if self.store.file_path_if_ready(file).is_none() {
            self.store.download(file, 32);
            self.player.pending = Some(Pending::Video { chat_id, message_id, file });
        } else {
            self.player.pending = None;
            self.begin_video(chat_id, message_id, file, cx);
        }
        self.keep_ticking(cx);
        cx.notify();
    }

    fn begin_video(&mut self, chat_id: i64, message_id: i64, file: i32, cx: &mut Context<Self>) {
        let Some(path) = self.store.file_path_if_ready(file) else { return };
        match Video::open(std::path::Path::new(path.as_ref())) {
            Some(mut video) => {
                video.play();
                self.store.td.send(json!({"@type": "openMessageContent", "chat_id": chat_id, "message_id": message_id}));
                self.player.video = Some(VideoNow { chat_id, message_id, video, image: None });
            }
            // Not something the system can play: hand it to the default app.
            None => self.open_file(file, cx),
        }
    }

    fn keep_ticking(&mut self, cx: &mut Context<Self>) {
        if self.player.ticking || !self.player.active() {
            return;
        }
        self.player.ticking = true;
        cx.spawn(async move |this, cx| {
            loop {
                // About 30 frames a second while the window is in front;
                // in the background only often enough to move on to the
                // next message when one ends.
                let Ok(wait) = this.update(cx, |this, _| {
                    // A video in the viewer gets every picture, even while
                    // another app is in front (it may be watched meanwhile).
                    if this.player.view.as_ref().is_some_and(|v| v.playing()) {
                        16
                    } else if this.window_active {
                        33
                    } else {
                        250
                    }
                }) else {
                    return;
                };
                cx.background_executor().timer(Duration::from_millis(wait)).await;
                let Ok(more) = this.update(cx, |this, cx| this.playback_tick(cx)) else { return };
                if !more {
                    return;
                }
            }
        })
        .detach();
    }

    /// One step of the timer. False ends it.
    fn playback_tick(&mut self, cx: &mut Context<Self>) -> bool {
        // Signed out meanwhile: nothing may keep playing.
        if self.store.auth != crate::store::Auth::Ready && (self.player.voice.is_some() || self.player.video.is_some() || self.player.music.is_some() || self.player.view.is_some())
        {
            self.stop_playback(cx);
        }

        self.check_interruptions(cx);
        // A new picture of a video message: the column redraws.
        let mut dirty = false;

        // A download that was being waited for.
        let waited = self.player.pending_file();
        if let Some(file) = waited {
            if self.store.file_path_if_ready(file).is_some() {
                match self.player.pending.take() {
                    Some(Pending::Voice { voice, from }) => self.begin_voice(voice, from, cx),
                    Some(Pending::Video { chat_id, message_id, file }) => self.begin_video(chat_id, message_id, file, cx),
                    Some(Pending::Music { chat_id, entry }) => self.begin_music(chat_id, entry, cx),
                    None => {}
                }
            }
        }

        if self.player.music.is_some() {
            match self.player.audio.snapshot().status {
                Status::Finished => self.advance_music(cx),
                Status::Failed => {
                    let file = self.player.music.as_ref().map(|m| m.entry.file).unwrap_or(0);
                    self.player.audio.stop();
                    self.stop_music();
                    self.open_file(file, cx);
                }
                _ => {}
            }
        }

        let viewer = self.media_viewer_tick(cx);

        if let Some(file) = self.player.voice.as_ref().map(|v| v.file) {
            match self.player.audio.snapshot().status {
                Status::Finished => self.advance(cx),
                Status::Failed => {
                    // Not something that can be decoded here (or no audio
                    // output): the default app gets a try.
                    self.player.audio.stop();
                    self.player.voice = None;
                    self.player.queue.clear();
                    self.open_file(file, cx);
                }
                _ => {}
            }
        }

        if let Some(now) = &mut self.player.video {
            if let Some(frame) = now.video.frame() {
                dirty = true;
                let pixels = image::RgbaImage::from_raw(frame.width, frame.height, frame.bgra);
                if let Some(pixels) = pixels {
                    let image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(pixels)]));
                    if let Some(old) = now.image.replace(image) {
                        cx.drop_image(old, None);
                    }
                }
            }
            if now.video.ended() {
                self.stop_video(cx);
                dirty = true;
            }
        }

        // What the bar and the bubbles show; unchanged, nothing is redrawn.
        let engine = (self.player.voice.is_some() || self.player.music.is_some()).then(|| self.player.audio.snapshot());
        let download = self.player.pending_file().map(|file| (file, self.store.download_progress(file).unwrap_or(0.)));
        let shown = Shown::of(
            engine.map(|s| s.status),
            engine.map(|s| s.position).unwrap_or(0.),
            engine.map(|s| s.duration).unwrap_or(0.),
            download,
        );
        if self.player.shown != Some(shown) {
            self.player.shown = Some(shown);
            dirty = true;
        }

        let more = self.player.active();
        self.player.ticking = more;
        if !more {
            // The last one shows it stopped, everywhere.
            cx.notify();
        } else {
            // Only the column with the bar and the bubbles, and the viewer
            // (drawn over everything by the root), never the whole window.
            if dirty {
                self.regions.notify(super::region::Kind::Main, cx);
            }
            if viewer {
                self.regions.notify_overlays(cx);
            }
        }
        more
    }

    // -- voice message bubble -------------------------------------------------

    /// Controls of a voice message: play button, waveform, time.
    pub(super) fn voice_row(&self, message: &Message, outgoing: bool, cx: &mut Context<Self>) -> AnyElement {
        let Content::Voice { duration, file, waveform, listened, .. } = &message.content else {
            return div().into_any_element();
        };
        let id = message.id;
        let (duration, file) = (*duration, *file);
        let accent: Rgba = if outgoing { theme::hex(0xffffff) } else { theme::ACCENT };
        let dim: Rgba = if outgoing { theme::OUT_DIM } else { theme::TEXT_DIM };
        let rest: Rgba = if outgoing { theme::hexa(0xffffff, 0.38) } else { theme::hexa(0xffffff, 0.22) };

        let current = self.player.voice.as_ref().is_some_and(|v| v.message_id == id);
        let snapshot = current.then(|| self.player.audio.snapshot());
        let playing = snapshot.is_some_and(|s| s.status == Status::Playing);
        let waiting = self.player.pending_message() == Some(id);
        let ready = self.store.file_path_if_ready(file).is_some();
        let progress = self.store.download_progress(file).filter(|_| !ready);

        // Where the played part of the waveform ends.
        let length = snapshot.map(|s| s.duration).filter(|d| *d > 0.).unwrap_or(duration as f64);
        let fraction = match (self.player.scrub, snapshot) {
            (Some((scrubbed, at)), _) if scrubbed == id => at,
            (_, Some(snapshot)) => playback::fraction(snapshot.position, length),
            _ => 0.,
        };
        let time: SharedString = if current {
            util::duration((fraction as f64 * length).floor() as i32).into()
        } else {
            util::duration(duration).into()
        };

        let glyph: AnyElement = if playing {
            pause_glyph(if outgoing { theme::BUBBLE_OUT } else { theme::hex(0xffffff) }, 14.).into_any_element()
        } else if !ready && file != 0 {
            icon(ic::DOWNLOAD, 20., if outgoing { theme::BUBBLE_OUT } else { theme::hex(0xffffff) }).into_any_element()
        } else {
            // The triangle looks centred a touch right of centre.
            div().pl(px(2.)).child(icon(ic::PLAY, 20., if outgoing { theme::BUBBLE_OUT } else { theme::hex(0xffffff) })).into_any_element()
        };
        // Play and pause swap with a quick fade, only right after a click.
        let glyph = if current && motion::recent("voice-playing", motion::FAST).is_some() {
            motion::fade(div().child(glyph), ElementId::NamedInteger("voice-glyph".into(), playing as u64), motion::FAST)
        } else {
            glyph
        };
        let button = div()
            .id(ElementId::NamedInteger("voice-play".into(), id as u64))
            .size(px(44.))
            .flex_none()
            .relative()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(if outgoing { theme::hex(0xffffff) } else { theme::ACCENT })
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.75))
            .child(glyph)
            .when(waiting || progress.is_some(), |button| {
                // Download progress runs around the inside of the button.
                let color: Rgba = if outgoing { theme::BUBBLE_OUT } else { theme::hex(0xffffff) };
                button.child(ring(progress.unwrap_or(0.).max(0.04), 2., color, 3.).absolute().top_0().left_0().size_full())
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_voice(id, cx);
            }));

        let wave = self.waveform(id, waveform.clone(), fraction, accent, rest, cx).w(px(waveform_width(duration))).h(px(24.));

        let speed = current.then(|| {
            let label = speed_label(self.player.audio.speed());
            div()
                .id(ElementId::NamedInteger("voice-speed".into(), id as u64))
                .h(px(18.))
                .px(px(7.))
                .rounded_full()
                .flex()
                .items_center()
                .bg(if outgoing { theme::OUT_TINT } else { theme::IN_TINT })
                .text_size(px(11.))
                .line_height(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(accent)
                .cursor_pointer()
                .hover(|s| s.opacity(0.8))
                .active(|s| s.opacity(0.6))
                .child(label)
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.cycle_speed(cx);
                }))
        });

        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(2.))
            .child(button)
            .child(
                div().flex().flex_col().gap(px(3.)).child(wave).child(
                    div()
                        .h(px(18.))
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .line_height(px(18.))
                        .text_color(dim)
                        .child(time)
                        // Not listened to yet.
                        .when(!*listened, |row| row.child(div().size(px(6.)).flex_none().rounded_full().bg(accent)))
                        .child(div().flex_1())
                        .children(speed),
                ),
            )
            .into_any_element()
    }

    /// Waveform bars; pressing or dragging on them seeks.
    fn waveform(
        &self,
        id: i64,
        levels: Arc<[u8]>,
        fraction: f32,
        played: Rgba,
        rest: Rgba,
        cx: &mut Context<Self>,
    ) -> gpui::Canvas<gpui::Hitbox> {
        let this = cx.weak_entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, _| {
                const BAR: f32 = 2.5;
                const GAP: f32 = 1.5;
                let width: f32 = f32::from(bounds.size.width) / crate::theme::scale();
                let height: f32 = f32::from(bounds.size.height) / crate::theme::scale();
                let count = (((width + GAP) / (BAR + GAP)).floor() as usize).max(1);
                let bars = decode::resample_waveform(&levels, count);
                for (ix, level) in bars.iter().enumerate() {
                    let tall = (*level as f32 / 31. * height).max(BAR);
                    let origin = bounds.origin + point(px(ix as f32 * (BAR + GAP)), px((height - tall) / 2.));
                    let color = if (ix as f32 + 0.5) / count as f32 <= fraction { played } else { rest };
                    window.paint_quad(fill(Bounds { origin, size: size(px(BAR), px(tall)) }, color).corner_radii(px(BAR / 2.)));
                }

                window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                let at = move |position: gpui::Point<Pixels>| -> f32 {
                    let (x, left): (f32, f32) = (position.x.into(), bounds.origin.x.into());
                    playback::seek_target(x, left, f32::from(bounds.size.width), 1.) as f32
                };
                let view = this.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                        // The press is the waveform's own, not a click on the bubble.
                        cx.stop_propagation();
                        view.update(cx, |this, cx| this.scrub_start(id, at(event.position), cx)).ok();
                    }
                });
                let view = this.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.pressed_button == Some(MouseButton::Left) {
                        view.update(cx, |this, cx| this.scrub_move(id, at(event.position), cx)).ok();
                    }
                });
                let view = this.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                        view.update(cx, |this, cx| this.scrub_end(id, cx)).ok();
                    }
                });
            },
        )
    }

    // -- video message ----------------------------------------------------------

    /// Round video message: thumbnail until played, then the video itself
    /// with its progress around the edge.
    pub(super) fn video_note(
        &self,
        message: &Message,
        thumb: Option<&Picture>,
        file: i32,
        duration: i32,
        viewed: bool,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let id = message.id;
        let store = &self.store;
        let now = self.player.video.as_ref().filter(|v| v.message_id == id && v.chat_id == message.chat_id);
        let playing = now.is_some_and(|v| v.video.is_playing());
        let waiting = self.player.pending_message() == Some(id);
        let progress = store.download_progress(file);

        // The video's own picture once there is one, else the thumbnail.
        let round = |image: gpui::Img| image.size_full().rounded_full().object_fit(ObjectFit::Cover).into_any_element();
        let picture: Option<AnyElement> = match now.and_then(|v| v.image.clone()) {
            Some(frame) => Some(round(img(frame))),
            None => match (thumb.and_then(|p| store.file_path(p.file)), thumb.and_then(|p| p.mini.clone())) {
                (Some(path), _) => Some(round(img(PathBuf::from(path.as_ref())))),
                (None, Some(mini)) => Some(round(img(mini))),
                (None, None) => None,
            },
        };

        let length = now.and_then(|v| v.video.duration()).unwrap_or(duration as f64).max(0.1);
        let position = now.map(|v| v.video.position()).unwrap_or(0.);
        let label: SharedString = match now {
            // Counts down while playing.
            Some(_) => util::duration((length - position).ceil().max(0.) as i32).into(),
            None => util::duration(duration).into(),
        };

        let center = (!playing).then(|| {
            let glyph: AnyElement = if waiting || progress.is_some() {
                icon(ic::DOWNLOAD, 22., gpui::white()).into_any_element()
            } else {
                div().pl(px(2.)).child(icon(ic::PLAY, 22., gpui::white())).into_any_element()
            };
            div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(
                div()
                    .size(px(48.))
                    .relative()
                    .rounded_full()
                    .bg(theme::hexa(0x000000, 0.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(glyph)
                    .when(waiting || progress.is_some(), |c| {
                        c.child(ring(progress.unwrap_or(0.).max(0.04), 2., theme::hex(0xffffff), 3.).absolute().top_0().left_0().size_full())
                    }),
            )
        });

        div()
            .id(ElementId::NamedInteger("video-note".into(), id as u64))
            .size(px(NOTE_SIZE))
            .flex_none()
            .relative()
            .rounded_full()
            .bg(theme::RAISED)
            .cursor_pointer()
            .hover(|s| s.opacity(0.96))
            .active(|s| s.opacity(0.85))
            .children(picture)
            // Progress runs around the rim while it is open.
            .when_some(now, |note, _| {
                note.child(
                    ring(playback::fraction(position, length), 3., theme::hex(0xffffff), 4.)
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
            })
            .children(center)
            // Length (time left while playing), inside the circle's lower edge.
            .child(
                div().absolute().left_0().bottom(px(14.)).w_full().flex().justify_center().child(
                    div()
                        .h(px(20.))
                        .px(px(8.))
                        .gap(px(5.))
                        .rounded_full()
                        .bg(theme::hexa(0x000000, 0.5))
                        .flex()
                        .items_center()
                        .text_size(px(11.))
                        .line_height(px(20.))
                        .text_color(gpui::white())
                        .child(label)
                        // Not watched yet.
                        .when(!viewed, |l| l.child(div().size(px(6.)).flex_none().rounded_full().bg(gpui::white()))),
                ),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_video(id, cx);
            }))
    }

    // -- now-playing bar --------------------------------------------------------

    /// Slim bar under the chat header while a voice message is loaded.
    /// It stays when the user moves to another chat.
    pub(super) fn render_now_playing(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // Seen on every render, so play/pause changes can animate.
        let status = self.player.voice.as_ref().map(|_| self.player.audio.snapshot());
        motion::observe("voice-playing", status.map(|s| (s.status == Status::Playing) as u64));
        if self.player.music.is_some() {
            return self.render_music_bar(cx);
        }
        let voice = self.player.voice.as_ref()?;
        let snapshot = status?;
        let playing = snapshot.status == Status::Playing;
        let length = if snapshot.duration > 0. { snapshot.duration } else { voice.duration };
        let fraction = match self.player.scrub {
            Some((scrubbed, at)) if scrubbed == voice.message_id => at,
            _ => playback::fraction(snapshot.position, length),
        };
        let time: SharedString =
            format!("{} / {}", util::duration((fraction as f64 * length).floor() as i32), util::duration(length.round() as i32)).into();
        let (chat_id, message_id) = (voice.chat_id, voice.message_id);

        let toggle = div()
            .id("now-playing-toggle")
            .size(px(28.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .bg(theme::ACCENT)
            .hover(|s| s.opacity(0.9))
            .active(|s| s.opacity(0.75))
            .child(if playing {
                pause_glyph(theme::hex(0xffffff), 10.).into_any_element()
            } else {
                div().pl(px(1.)).child(icon(ic::PLAY, 14., gpui::white())).into_any_element()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_current(cx);
            }));

        let speed = div()
            .id("now-playing-speed")
            .h(px(24.))
            .min_w(px(38.))
            .px(px(8.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::FIELD)
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if (self.player.audio.speed() - 1.).abs() < 0.01 { theme::TEXT_DIM } else { theme::ACCENT })
            .cursor_pointer()
            .hover(|s| s.bg(theme::RAISED))
            .active(|s| s.opacity(0.7))
            .child(speed_label(self.player.audio.speed()))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.cycle_speed(cx);
            }));

        let bar = div()
            .id("now-playing")
            .flex_none()
            .h(px(BAR_HEIGHT))
            .relative()
            .pl(px(14.))
            .pr(px(8.))
            .gap(px(10.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::HAIRLINE)
            .cursor_pointer()
            .hover(|s| s.bg(theme::hexa(0xffffff, 0.025)))
            .child(toggle)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_baseline()
                    .gap(px(8.))
                    .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(voice.title.clone()))
                    .child(div().flex_none().text_size(px(12.5)).text_color(theme::TEXT_DIM).child("Voice message")),
            )
            .child(div().flex_none().text_size(px(12.)).text_color(theme::TEXT_FAINT).child(time))
            .child(speed)
            .child(icon_button("now-playing-close", ic::CLOSE, 28.).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.stop_playback(cx);
            })))
            // Progress along the bottom edge.
            .child(
                div().absolute().left_0().bottom(px(-1.)).w_full().h(px(2.)).child(
                    div().h_full().bg(theme::ACCENT).w(gpui::relative(fraction.clamp(0., 1.))),
                ),
            )
            // The bar leads back to the message.
            .on_click(cx.listener(move |this, _, window, cx| {
                if this.store.open.as_ref().is_none_or(|o| o.chat_id != chat_id || o.thread.is_some()) {
                    this.select_chat(chat_id, window, cx);
                }
                this.jump_in_open(message_id, cx);
            }));
        Some(bar.into_any_element())
    }
}

/// Two upright bars.
fn pause_glyph(color: Rgba, height: f32) -> gpui::Div {
    let bar = move || div().w(px((height * 0.3).round())).h(px(height)).rounded(px(1.5)).bg(color);
    div().flex().gap(px((height * 0.28).round())).child(bar()).child(bar())
}

/// A circular progress arc, clockwise from the top, drawn `inset` pixels
/// inside the edge of the element it fills.
fn ring(fraction: f32, thickness: f32, color: impl Into<Hsla>, inset: f32) -> gpui::Canvas<()> {
    let color: Hsla = color.into();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let fraction = fraction.clamp(0., 1.);
            if fraction <= 0. {
                return;
            }
            let width: f32 = f32::from(bounds.size.width) / crate::theme::scale();
            let height: f32 = f32::from(bounds.size.height) / crate::theme::scale();
            let radius = width.min(height) / 2. - inset - thickness / 2.;
            if radius <= 0. {
                return;
            }
            let center = bounds.origin + point(px(width / 2.), px(height / 2.));
            let at = |turn: f32| center + point(px(radius * (turn * 2. * PI).sin()), px(-radius * (turn * 2. * PI).cos()));
            let radii = point(px(radius), px(radius));
            let mut path = PathBuilder::stroke(px(thickness));
            path.move_to(at(0.));
            // In quarter turns, so every arc is unambiguous.
            let mut turn = 0.;
            while turn < fraction {
                turn = (turn + 0.25).min(fraction);
                path.arc_to(radii, px(0.), false, true, at(turn));
            }
            if let Ok(path) = path.build() {
                window.paint_path(path, color);
            }
        },
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::store::Store;

    fn messages(kinds: &[(i64, &str)]) -> Vec<Message> {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        kinds
            .iter()
            .map(|(id, kind)| {
                let content: Value = match *kind {
                    "voice" => json!({"@type": "messageVoiceNote", "voice_note": {"duration": 3, "voice": {"id": 0}}}),
                    "video" => json!({"@type": "messageVideoNote", "video_note": {"duration": 3, "video": {"id": 0}}}),
                    _ => json!({"@type": "messageText", "text": {"text": "hello"}}),
                };
                store.parse_message(&json!({
                    "@type": "message", "id": id, "chat_id": 5,
                    "sender_id": {"@type": "messageSenderUser", "user_id": 2}, "content": content,
                }))
            })
            .collect()
    }

    #[test]
    fn the_next_voice_message_below_plays_next() {
        let list = messages(&[(10, "voice"), (20, "text"), (30, "voice"), (40, "video"), (50, "voice")]);
        assert_eq!(next_voice(&list, 10).map(|m| m.id), Some(30));
        assert_eq!(next_voice(&list, 30).map(|m| m.id), Some(50));
        // Nothing after the last one, and earlier ones are never replayed.
        assert_eq!(next_voice(&list, 50).map(|m| m.id), None);
        // Works from a message that is not a voice message, or is gone.
        assert_eq!(next_voice(&list, 20).map(|m| m.id), Some(30));
        assert_eq!(next_voice(&list, 35).map(|m| m.id), Some(50));
        assert_eq!(next_voice(&[], 1).map(|m| m.id), None);
    }

    #[test]
    fn waveform_and_flags_are_read_from_the_message() {
        use base64::Engine;
        let packed = base64::engine::general_purpose::STANDARD.encode(decode::pack_waveform(&[0, 31, 7, 16, 1, 2, 3, 4]));
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let content = store.parse_content(&json!({
            "@type": "messageVoiceNote", "is_listened": false,
            "voice_note": {"duration": 12, "waveform": packed, "voice": {"id": 0}},
        }));
        let Content::Voice { waveform, listened, duration, .. } = content else { panic!("not a voice message") };
        assert_eq!(&waveform[..], &[0, 31, 7, 16, 1, 2, 3, 4]);
        assert!(!listened);
        assert_eq!(duration, 12);

        let content = store.parse_content(&json!({
            "@type": "messageVideoNote", "is_viewed": true, "video_note": {"duration": 4, "length": 384, "video": {"id": 0}},
        }));
        assert!(matches!(content, Content::VideoNote { viewed: true, duration: 4, .. }));
    }

    #[test]
    fn opening_a_message_marks_it_listened() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let mut changes = crate::store::Changes::default();
        store.open_chat(5);
        store.apply(
            &json!({"@type": "updateNewMessage", "message": {
                "@type": "message", "id": 9, "chat_id": 5, "sender_id": {"@type": "messageSenderUser", "user_id": 2},
                "content": {"@type": "messageVoiceNote", "is_listened": false, "voice_note": {"duration": 3, "voice": {"id": 0}}},
            }}),
            &mut changes,
        );
        let listened = |store: &Store| match &store.find_message(9).expect("message is open").content {
            Content::Voice { listened, .. } => *listened,
            _ => panic!("not a voice message"),
        };
        assert!(!listened(&store));
        store.apply(&json!({"@type": "updateMessageContentOpened", "chat_id": 5, "message_id": 9}), &mut changes);
        assert!(listened(&store));
    }

    #[test]
    fn downloads_report_their_progress() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let mut changes = crate::store::Changes::default();
        assert_eq!(store.download_progress(77), None);
        store.download(77, 1);
        assert_eq!(store.download_progress(77), Some(0.));
        let file = |done: i64, complete: bool| {
            json!({"@type": "updateFile", "file": {"id": 77, "size": 200, "expected_size": 200, "local": {
                "path": if complete { "/tmp/voice.oga" } else { "" }, "is_downloading_active": !complete,
                "is_downloading_completed": complete, "downloaded_size": done,
            }}})
        };
        store.apply(&file(50, false), &mut changes);
        assert_eq!(store.download_progress(77), Some(0.25));
        assert!(changes.repaint);
        store.apply(&file(200, true), &mut changes);
        assert_eq!(store.download_progress(77), None);
        assert!(store.file_path_if_ready(77).is_some());
    }

    #[test]
    fn ticks_redraw_only_when_what_is_shown_changes() {
        let playing = Some(Status::Playing);
        // A three-minute song: 30 ticks a second mostly change nothing.
        let at = |seconds: f64| Shown::of(playing, seconds, 180., None);
        assert_eq!(at(10.), at(10.03));
        assert_eq!(at(10.), at(10.1));
        // A new second, or another thousandth of the bar, does.
        assert_ne!(at(10.9), at(11.));
        assert_ne!(at(10.), at(10.2));
        // A paused track shows the same thing for ever.
        let paused = Shown::of(Some(Status::Paused), 42., 180., None);
        assert_eq!(paused, Shown::of(Some(Status::Paused), 42., 180., None));
        assert_ne!(paused, Shown::of(playing, 42., 180., None));
        // A download ring moves in half-percents.
        let ring = |done: f32| Shown::of(None, 0., 0., Some((7, done)));
        assert_eq!(ring(0.501), ring(0.502));
        assert_ne!(ring(0.50), ring(0.51));
    }

    #[test]
    fn stale_partial_downloads_are_forgotten() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let mut changes = crate::store::Changes::default();
        let file = |path: &str, offset: i64, prefix: i64, active: bool| {
            json!({"@type": "updateFile", "file": {"id": 78, "size": 1000, "expected_size": 1000, "local": {
                "path": path, "is_downloading_active": active, "is_downloading_completed": false,
                "download_offset": offset, "downloaded_prefix_size": prefix, "downloaded_size": prefix,
            }}})
        };
        store.apply(&file("/tmp/a.mp4", 0, 300, true), &mut changes);
        store.apply(&file("/tmp/a.mp4", 600, 100, true), &mut changes);
        assert!(store.partial(78).unwrap().ranges.contains(600, 700));
        // The local copy was deleted (cache cleared): nothing of it is on disk.
        store.apply(&file("", 0, 0, false), &mut changes);
        assert!(store.partial(78).is_none());
        // Downloaded again into a new file: the old ranges don't carry over.
        store.apply(&file("/tmp/a.mp4", 0, 100, true), &mut changes);
        store.apply(&file("/tmp/b.mp4", 0, 50, true), &mut changes);
        assert!(!store.partial(78).unwrap().ranges.contains(0, 100));
        assert!(store.partial(78).unwrap().ranges.contains(0, 50));
    }

    #[test]
    fn one_thing_with_sound_at_a_time() {
        use Sound::*;
        // Voice messages and music share the engine: one replaces the other.
        assert_eq!(hush(Voice, Music), Some(Hush::Stop));
        assert_eq!(hush(Music, Voice), Some(Hush::Stop));
        // A video in the viewer pauses them, to be picked up again.
        assert_eq!(hush(Movie, Music), Some(Hush::Pause));
        assert_eq!(hush(Movie, Voice), Some(Hush::Pause));
        assert_eq!(hush(Music, Movie), Some(Hush::Pause));
        // A round video message is put away by anything else.
        assert_eq!(hush(Music, Note), Some(Hush::Stop));
        assert_eq!(hush(Movie, Note), Some(Hush::Stop));
        assert_eq!(hush(Note, Music), Some(Hush::Pause));
        // Each takes care of replacing its own kind.
        for sound in [Voice, Music, Note, Movie] {
            assert_eq!(hush(sound, sound), None);
        }
    }

    #[test]
    fn labels_and_sizes() {
        assert_eq!(speed_label(1.), "1×");
        assert_eq!(speed_label(1.5), "1.5×");
        assert_eq!(speed_label(2.), "2×");
        assert_eq!(waveform_width(0), 96.);
        assert_eq!(waveform_width(30), 216.);
        assert_eq!(waveform_width(600), 216.);
    }
}
