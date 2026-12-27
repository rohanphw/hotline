//! The full-window media viewer: photos, and videos with a real player
//! (play/pause, scrubbing with the loaded stretch shown, volume, speed,
//! fullscreen), stepping through the chat's photos and videos.
//!
//! Videos are decoded by the system player and drawn straight from its
//! picture buffers with GPUI's video surface. One laid out for streaming
//! starts playing while it downloads: the player reads through
//! [`playback::loader`], and the download is pointed wherever the player
//! wants to read next (a seek far ahead moves it there). Anything else is
//! downloaded first, with a progress ring.
//!
//! The viewer is open exactly while `Hotline::viewer` is set (as before, for
//! photos), so the places that close it there (Escape, swiping back, a
//! notification) close videos too; its player is let go on the next render.
//!
//! Keys: Space plays and pauses; Left and Right step through the chat's
//! media (in a video they skip 5 s, with Shift they step); Up and Down
//! change the volume; M mutes; F toggles full screen; Escape closes.

mod photo_menu;
mod subject;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use crate::theme::px;
use gpui::{
    AnyElement, Context, ElementId, FontWeight, KeyDownEvent, ObjectFit, PinchEvent, SharedString, Stateful, TouchPhase,
    Window, div, img, prelude::*, relative, surface,
};
use serde_json::json;

use super::{
    Hotline, Seek, Sound,
    controls::{Glyph, glyph, seek_bar},
    pause_glyph, ring, speed_label,
};
use crate::{
    media::playback::{
        loader::Source,
        movie::{self, Movie, Picture},
        stream::{self, Ranges},
    },
    store::{Content, Message},
    theme,
    ui::{motion, widgets::*},
    util,
};

/// A download that hasn't moved for this long is stalled: the timer stops
/// and the viewer offers to try again.
const STALL: Duration = Duration::from_secs(15);

fn movie_stalled(moved: &mut (f32, i64, Instant), progress: f32, position: i64, paused: bool, now: Instant) -> bool {
    if paused || progress != moved.0 || position != moved.1 {
        *moved = (progress, position, now);
        return false;
    }
    now.duration_since(moved.2) >= STALL
}

/// What the viewer shows that changes by itself, rounded to what can be
/// seen: when this stays the same, a tick needs no redraw.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    /// Seconds into the video, and the playhead and the loaded stretch in
    /// thousandths of the bar.
    second: i64,
    playhead: i32,
    loaded: (i32, i32),
    playing: bool,
    waiting: bool,
    /// Download progress in half-percents.
    progress: i32,
    stalled: bool,
}

impl Shown {
    fn of(playback: &Playback, progress: Option<f32>) -> Shown {
        let movie = playback.movie.as_ref();
        let length = movie.and_then(|m| m.duration()).unwrap_or(0.);
        let position = movie.map(|m| m.position()).unwrap_or(0.);
        let milli = |share: f32| (share * 1000.).round() as i32;
        Shown {
            second: position.floor() as i64,
            playhead: milli(movie::share(position, length)),
            loaded: movie
                .and_then(|m| m.buffered())
                .map(|(from, to)| (milli(movie::share(from, length)), milli(movie::share(to, length))))
                .unwrap_or_default(),
            playing: movie.is_some_and(|m| m.is_playing()),
            waiting: movie.is_none_or(|m| m.stalled()),
            progress: (progress.unwrap_or(0.) * 200.).round() as i32,
            stalled: playback.stalled,
        }
    }
}

/// Speeds the viewer's button cycles through.
pub const SPEEDS: [f32; 5] = [0.5, 1., 1.25, 1.5, 2.];

pub fn next_speed(speed: f32) -> f32 {
    let at = SPEEDS.iter().position(|s| (s - speed).abs() < 0.01).unwrap_or(1);
    SPEEDS[(at + 1) % SPEEDS.len()]
}

/// Where a skip of `delta` seconds from `position` lands.
pub fn skip(position: f64, delta: f64, duration: Option<f64>) -> f64 {
    let target = (position + delta).max(0.);
    match duration {
        Some(duration) => target.min(duration),
        None => target,
    }
}

/// Whether the viewer shows this message (photos, and videos that are not
/// GIFs).
pub fn viewable(message: &Message) -> bool {
    match &message.content {
        Content::Photo { picture, .. } => picture.is_some(),
        Content::Video { gif, file, .. } => !*gif && *file != 0,
        _ => false,
    }
}

/// The photo or video `step` places from `current` (-1 is the one above).
pub fn neighbour(messages: &[Message], current: i64, step: i32) -> Option<i64> {
    let mut media = messages.iter().filter(|m| viewable(m)).map(|m| m.id);
    match step.signum() {
        1 => media.find(|id| *id > current),
        -1 => media.filter(|id| *id < current).last(),
        _ => None,
    }
}

/// The item of `current`'s album `step` places along, in the order the
/// album was sent. None outside an album and at its ends.
pub fn album_neighbour(messages: &[Message], current: i64, step: i32) -> Option<i64> {
    let album = messages.iter().find(|m| m.id == current).map(|m| m.album).filter(|album| *album != 0)?;
    let items: Vec<i64> = messages.iter().filter(|m| m.album == album && viewable(m)).map(|m| m.id).collect();
    let at = items.iter().position(|id| *id == current)?;
    items.get(at.checked_add_signed(step.signum() as isize)?).copied()
}

/// The stage's margins in the window (a photo's; a video leaves more below).
const STAGE_SIDE: f32 = 72.;
const STAGE_EDGE: f32 = 48.;
/// How far a photo zooms in, and where a double click takes it.
const ZOOM_MAX: f32 = 8.;
const ZOOM_DOUBLE_CLICK: f32 = 2.5;
/// A pinch let go below this goes back to fitted.
const ZOOM_SNAP: f32 = 1.05;

/// How a photo is zoomed: the stage scaled by `scale`, its top left corner
/// at (`x`, `y`). Everything is in shares of the stage, so a window resize
/// keeps the picture in place.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Zoom {
    scale: f32,
    x: f32,
    y: f32,
}

impl Default for Zoom {
    fn default() -> Self {
        Zoom { scale: 1., x: 0., y: 0. }
    }
}

/// Where the scaled stage may start along one axis: a photo smaller than the
/// stage stays centred, a larger one never shows a gap at either edge.
fn clamp_axis(origin: f32, scale: f32, filled: f32) -> f32 {
    let (near, far) = (scale * (1. - filled) / 2., scale * (1. + filled) / 2.);
    if far - near <= 1. { (1. - scale) / 2. } else { origin.clamp(1. - far, -near) }
}

impl Zoom {
    pub fn fitted(&self) -> bool {
        self.scale <= 1.001
    }

    /// Kept inside the stage. `filled` is the share of the stage the fitted
    /// photo covers each way.
    fn clamped(self, filled: (f32, f32)) -> Zoom {
        let scale = if self.scale.is_finite() { self.scale.clamp(1., ZOOM_MAX) } else { 1. };
        Zoom { scale, x: clamp_axis(self.x, scale, filled.0), y: clamp_axis(self.y, scale, filled.1) }
    }

    /// Zoomed to `scale`, keeping what is under `at` (a point of the stage)
    /// where it is.
    fn scaled_at(self, scale: f32, at: (f32, f32), filled: (f32, f32)) -> Zoom {
        let scale = if scale.is_finite() { scale.clamp(1., ZOOM_MAX) } else { 1. };
        let under = ((at.0 - self.x) / self.scale, (at.1 - self.y) / self.scale);
        Zoom { scale, x: at.0 - under.0 * scale, y: at.1 - under.1 * scale }.clamped(filled)
    }

    fn panned(self, by: (f32, f32), filled: (f32, f32)) -> Zoom {
        Zoom { x: self.x + by.0, y: self.y + by.1, ..self }.clamped(filled)
    }

    /// Whether the photo itself (not the bands around it) is under `at`.
    fn covers(&self, at: (f32, f32), filled: (f32, f32)) -> bool {
        let inside = |at: f32, origin: f32, filled: f32| {
            (origin + self.scale * (1. - filled) / 2.) <= at && at <= origin + self.scale * (1. + filled) / 2.
        };
        inside(at.0, self.x, filled.0) && inside(at.1, self.y, filled.1)
    }
}

/// The share of the stage a photo covers each way once fitted into it.
fn filled(photo: (f32, f32), stage: (f32, f32)) -> (f32, f32) {
    if photo.0 <= 0. || photo.1 <= 0. || stage.0 <= 0. || stage.1 <= 0. {
        return (1., 1.);
    }
    let scale = (stage.0 / photo.0).min(stage.1 / photo.1);
    ((photo.0 * scale / stage.0).min(1.), (photo.1 * scale / stage.1).min(1.))
}

/// A video in the viewer.
pub struct Playback {
    file: i32,
    size: i64,
    streaming: bool,
    /// None until there is something to play.
    pub(super) movie: Option<Movie>,
    picture: Option<Picture>,
    /// Where the download was last pointed.
    asked: Option<i64>,
    /// Play as soon as it can.
    autoplay: bool,
    /// Told Telegram it was watched.
    opened: bool,
    /// The viewer started the download (and so stops it when it closes).
    started: bool,
    /// The download's progress when it last moved, and when that was.
    moved: (f32, i64, Instant),
    /// The download stopped moving: no timer, a retry button instead.
    stalled: bool,
    /// What the last redraw showed.
    shown: Shown,
}

pub struct View {
    pub chat_id: i64,
    pub message_id: i64,
    pub video: Option<Playback>,
    photo_menu: Option<gpui::Point<gpui::Pixels>>,
    /// A photo's zoom; fitted again for whatever is shown next.
    zoom: Zoom,
}

impl View {
    /// Needs the timer: playing, or waiting for a download that moves.
    pub fn busy(&self) -> bool {
        self.video.as_ref().is_some_and(|v| match &v.movie {
            Some(movie) => movie.is_playing(),
            None => !v.stalled,
        })
    }

    pub fn playing(&self) -> bool {
        self.video.as_ref().and_then(|v| v.movie.as_ref()).is_some_and(|m| m.is_playing())
    }
}

/// Scale (w, h) into a box, keeping the aspect ratio and a sane minimum.
fn fit(width: f32, height: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if width <= 0. || height <= 0. {
        return (max_w.min(240.), max_h.min(160.));
    }
    let scale = (max_w / width).min(max_h / height);
    ((width * scale).round().max(96.), (height * scale).round().max(60.))
}

impl Hotline {
    // -- opening and closing --------------------------------------------------

    /// Open the exact bubble clicked, even when several messages share a file.
    pub(in crate::ui) fn open_media_viewer(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.show_in_media_viewer(message_id, cx);
        self.focus_media_viewer(window, cx);
    }

    fn focus_media_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard.viewer_return = window.focused(cx);
        let focus = self.player.focus.get_or_insert_with(|| cx.focus_handle()).clone();
        window.focus(&focus, cx);
    }

    /// Show a message of the open chat in the viewer (replacing what it shows).
    fn show_in_media_viewer(&mut self, message_id: i64, cx: &mut Context<Self>) {
        // Showing a photo asks for it, past the automatic download rules
        // (and past a spoiler, even one already on disk).
        let held = match self.store.find_message(message_id).map(|m| &m.content) {
            Some(Content::Photo { picture: Some(picture), .. }) => Some(picture.file),
            _ => None,
        };
        if let Some(file) = held.filter(|file| self.store.file_path(*file).is_none()) {
            self.store.download_asked(file, 32);
        }
        let Some(message) = self.store.find_message(message_id) else { return };
        let chat_id = message.chat_id;
        let video = match &message.content {
            Content::Photo { picture: Some(picture), .. } => {
                // The old photo-only path still reads this; the image itself
                // is drawn from the message.
                let path = self.store.file_path(picture.file).unwrap_or_default();
                self.viewer = Some(path);
                None
            }
            Content::Video { file, size, streaming, gif: false, .. } => {
                self.viewer = Some(SharedString::default());
                Some((*file, *size, *streaming))
            }
            _ => return,
        };
        self.release_media_viewer();
        let video = video.map(|(file, size, streaming)| self.start_movie_playback(file, size, streaming, cx));
        self.player.view = Some(View { chat_id, message_id, video, photo_menu: None, zoom: Zoom::default() });
        self.keep_ticking(cx);
        cx.notify();
    }

    fn start_movie_playback(&mut self, file: i32, size: i64, streaming: bool, cx: &mut Context<Self>) -> Playback {
        let mut playback = Playback {
            file,
            size,
            streaming,
            movie: None,
            picture: None,
            asked: None,
            autoplay: true,
            opened: false,
            started: false,
            moved: (0., 0, Instant::now()),
            stalled: false,
            shown: Shown::default(),
        };
        match self.store.file_path_if_ready(file) {
            Some(path) => playback.movie = Movie::open(std::path::Path::new(path.as_ref())),
            None => {
                playback.started = !self.store.is_downloading(file);
                self.store.download(file, 32);
                playback.asked = Some(0);
                if streaming && size > 0 {
                    playback.movie = Movie::stream(file, Source::new(size));
                }
            }
        }
        if playback.movie.is_some() {
            self.prepare_movie(&mut playback, cx);
        }
        playback
    }

    /// A new player: the viewer's settings, and start it if it should.
    fn prepare_movie(&mut self, playback: &mut Playback, cx: &mut Context<Self>) {
        let Some(movie) = playback.movie.as_mut() else { return };
        movie.set_volume(self.player.volume);
        movie.set_muted(self.player.muted);
        movie.set_speed(self.player.movie_speed);
        if playback.autoplay {
            self.hush_others(Sound::Movie, cx);
            if let Some(movie) = playback.movie.as_mut() {
                movie.play();
            }
        }
    }

    /// Close the viewer from inside it (Escape, a click on the backdrop):
    /// the keyboard goes back to where it was.
    pub(in crate::ui) fn close_media_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.dismiss_photo_menu(cx) {
            return;
        }
        self.viewer = None;
        self.release_media_viewer();
        if let Some(handle) = self.keyboard.viewer_return.take().filter(|h| h.is_rendered(window)) {
            window.focus(&handle, cx);
        } else if self.store.open.is_some() {
            self.focus_composer(window, cx);
        } else {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Let go of the viewer's player and picture, and of a download it
    /// started that nothing else waits for.
    pub(in crate::ui) fn release_media_viewer(&mut self) {
        if let Some(view) = self.player.view.take() {
            if let Some(source) = view.video.as_ref().and_then(|v| v.movie.as_ref()).and_then(|m| m.source()) {
                source.close();
            }
            if let Some(playback) = view.video.filter(|v| v.started) {
                let file = playback.file;
                let wanted = self.open_when_ready.contains(&file) || self.player.pending_file() == Some(file);
                if !wanted {
                    self.store.cancel_download(file);
                }
            }
        }
        if matches!(self.player.seek, Some((Seek::Movie | Seek::Volume, _))) {
            self.player.seek = None;
        }
    }

    /// The viewer's video pauses (something else is starting).
    pub(super) fn pause_movie(&mut self) {
        if let Some(movie) = self.player.view.as_mut().and_then(|v| v.video.as_mut()).and_then(|v| v.movie.as_mut()) {
            if movie.is_playing() {
                movie.pause();
            }
        }
    }

    fn viewer_movie(&mut self) -> Option<&mut Movie> {
        self.player.view.as_mut()?.video.as_mut()?.movie.as_mut()
    }

    fn toggle_movie(&mut self, cx: &mut Context<Self>) {
        let Some(playback) = self.player.view.as_mut().and_then(|v| v.video.as_mut()) else { return };
        match playback.movie.as_mut() {
            Some(movie) if movie.is_playing() => movie.pause(),
            Some(_) => {
                playback.moved.2 = Instant::now();
                self.hush_others(Sound::Movie, cx);
                if let Some(movie) = self.viewer_movie() {
                    movie.play();
                }
            }
            // Still downloading: whether it starts once it can.
            None => playback.autoplay = !playback.autoplay,
        }
        self.keep_ticking(cx);
        cx.notify();
    }

    fn skip_movie(&mut self, delta: f64, cx: &mut Context<Self>) {
        if let Some(movie) = self.viewer_movie() {
            let target = skip(movie.position(), delta, movie.duration());
            movie.seek(target);
            cx.notify();
        }
    }

    pub(super) fn set_movie_volume(&mut self, volume: f32, cx: &mut Context<Self>) {
        self.player.volume = volume.clamp(0., 1.);
        self.player.muted = self.player.volume <= 0.;
        let (volume, muted) = (self.player.volume, self.player.muted);
        if let Some(movie) = self.viewer_movie() {
            movie.set_volume(volume);
            movie.set_muted(muted);
        }
        cx.notify();
    }

    fn toggle_movie_mute(&mut self, cx: &mut Context<Self>) {
        self.player.muted = !self.player.muted;
        if !self.player.muted && self.player.volume <= 0. {
            self.player.volume = 1.;
        }
        let (volume, muted) = (self.player.volume, self.player.muted);
        if let Some(movie) = self.viewer_movie() {
            movie.set_volume(volume);
            movie.set_muted(muted);
        }
        cx.notify();
    }

    fn cycle_movie_speed(&mut self, cx: &mut Context<Self>) {
        self.player.movie_speed = next_speed(self.player.movie_speed);
        let speed = self.player.movie_speed;
        if let Some(movie) = self.viewer_movie() {
            movie.set_speed(speed);
        }
        cx.notify();
    }

    /// Ask again for a download that stalled.
    fn retry_movie_download(&mut self, cx: &mut Context<Self>) {
        let Some(playback) = self.player.view.as_mut().and_then(|v| v.video.as_mut()) else { return };
        playback.stalled = false;
        playback.moved.2 = Instant::now();
        playback.asked = Some(0);
        self.store.td.send(json!({
            "@type": "downloadFile", "file_id": playback.file, "priority": 32,
            "offset": 0, "limit": 0, "synchronous": false,
        }));
        self.store.download(playback.file, 32);
        self.keep_ticking(cx);
        cx.notify();
    }

    /// Show the photo or video `step` places along.
    fn step_media_viewer(&mut self, step: i32, cx: &mut Context<Self>) {
        let Some(current) = self.player.view.as_ref().map(|v| v.message_id) else { return };
        let target = self.store.open.as_ref().and_then(|open| neighbour(&open.messages, current, step));
        if let Some(target) = target {
            self.show_in_media_viewer(target, cx);
        }
    }

    // -- zooming a photo ------------------------------------------------------

    /// The photo's stage in the window: its size, and the share of it the
    /// fitted photo covers. None unless the viewer shows a photo.
    fn photo_stage(&self, window: &Window) -> Option<((f32, f32), (f32, f32))> {
        self.viewer.as_ref()?;
        let view = self.player.view.as_ref().filter(|v| v.video.is_none())?;
        let open = self.store.open.as_ref().filter(|o| o.chat_id == view.chat_id)?;
        let Content::Photo { picture: Some(picture), .. } = &open.messages[open.index_of(view.message_id)?].content else {
            return None;
        };
        let viewport = window.viewport_size();
        let stage = (f32::from(viewport.width) - f32::from(px(STAGE_SIDE)) * 2., f32::from(viewport.height) - f32::from(px(STAGE_EDGE)) * 2.);
        if stage.0 <= 0. || stage.1 <= 0. {
            return None;
        }
        let photo = if picture.width > 0. && picture.height > 0. {
            (picture.width, picture.height)
        } else {
            picture.local_size.as_ref().and_then(|size| size.get().copied()).unwrap_or_default()
        };
        Some((stage, filled(photo, stage)))
    }

    fn stage_point(position: gpui::Point<gpui::Pixels>, stage: (f32, f32)) -> (f32, f32) {
        ((f32::from(position.x) - f32::from(px(STAGE_SIDE))) / stage.0, (f32::from(position.y) - f32::from(px(STAGE_EDGE))) / stage.1)
    }

    /// A trackpad pinch zooms the photo around the cursor.
    fn pinch_photo(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some((stage, filled)) = self.photo_stage(window) else { return };
        let Some(view) = self.player.view.as_mut() else { return };
        let at = Self::stage_point(event.position, stage);
        let mut zoom = view.zoom.scaled_at(view.zoom.scale * (1. + event.delta), at, filled);
        if event.phase == TouchPhase::Ended && zoom.scale < ZOOM_SNAP {
            zoom = Zoom::default();
        }
        if zoom != view.zoom {
            view.zoom = zoom;
            cx.notify();
        }
    }

    /// A click on the stage. True when it landed on the photo: it is not
    /// for the backdrop, and the second of a double click zooms in or out.
    fn photo_clicked(&mut self, position: gpui::Point<gpui::Pixels>, clicks: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((stage, filled)) = self.photo_stage(window) else { return false };
        let Some(view) = self.player.view.as_mut().filter(|v| v.photo_menu.is_none()) else { return false };
        let at = Self::stage_point(position, stage);
        if !view.zoom.covers(at, filled) {
            return false;
        }
        if clicks == 2 {
            view.zoom = if view.zoom.fitted() { Zoom::default().scaled_at(ZOOM_DOUBLE_CLICK, at, filled) } else { Zoom::default() };
            cx.notify();
        }
        true
    }

    /// A scroll while a photo is zoomed moves it. True when it did (the
    /// scroll is not a swipe then).
    pub(in crate::ui) fn pan_viewer_photo(&mut self, delta: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((stage, filled)) = self.photo_stage(window) else { return false };
        let Some(view) = self.player.view.as_mut().filter(|v| !v.zoom.fitted()) else { return false };
        let zoom = view.zoom.panned((f32::from(delta.x) / stage.0, f32::from(delta.y) / stage.1), filled);
        if zoom != view.zoom {
            view.zoom = zoom;
            cx.notify();
        }
        true
    }

    /// A horizontal swipe over an album's photo or video steps through the
    /// album (and stops at its ends). True when the viewer took the swipe.
    pub(in crate::ui) fn media_viewer_swiped(&mut self, back: bool, cx: &mut Context<Self>) -> bool {
        if self.viewer.is_none() {
            return false;
        }
        let Some(view) = self.player.view.as_ref() else { return false };
        let Some(open) = self.store.open.as_ref().filter(|o| o.chat_id == view.chat_id) else { return false };
        if !open.messages.iter().any(|m| m.id == view.message_id && m.album != 0) {
            return false;
        }
        if view.zoom.fitted() {
            if let Some(target) = album_neighbour(&open.messages, view.message_id, if back { -1 } else { 1 }) {
                self.show_in_media_viewer(target, cx);
            }
        }
        true
    }

    // -- the timer ------------------------------------------------------------

    /// One step for the viewer's video. True if it needs a repaint.
    pub(super) fn media_viewer_tick(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.player.view.as_mut() else { return false };
        let chat_id = view.chat_id;
        let message_id = view.message_id;
        let Some(playback) = view.video.as_mut() else { return false };
        let store = &self.store;
        let mut dirty = false;
        let ready = store.file_path_if_ready(playback.file);

        // Waiting for the whole file: its ring moves, then it plays. A
        // download that stops moving for long is stalled (no network, or
        // it failed): the timer stops and a retry is offered.
        let mut fresh = false;
        let progress = store.download_progress(playback.file);
        if playback.movie.is_none() {
            if let Some(path) = &ready {
                playback.movie = Movie::open(std::path::Path::new(path.as_ref()));
                fresh = playback.movie.is_some();
                dirty = true;
            }
        }
        // A streaming AVPlayer can keep a range request pending indefinitely.
        // Track actual progress, including playback of already buffered bytes.
        if ready.is_none() && !playback.stalled {
            let position = playback.movie.as_ref().map_or(0, |m| m.position() as i64);
            let progress = progress.unwrap_or(0.);
            let paused = playback.movie.as_ref().is_some_and(|m| !m.is_playing());
            if movie_stalled(&mut playback.moved, progress, position, paused, Instant::now()) {
                playback.movie = None;
                playback.streaming = false;
                playback.stalled = true;
                dirty = true;
            }
        }

        // Streaming: hand over what has arrived, and point the download at
        // what the player waits for.
        if let Some(source) = playback.movie.as_ref().and_then(|m| m.source()) {
            match (&ready, store.partial(playback.file)) {
                (Some(path), _) => source.update(Some(path.as_ref()), &Ranges::new(), true, playback.size),
                (None, Some(partial)) => {
                    let size = if partial.size > 0 { partial.size } else { playback.size };
                    source.update(Some(partial.path.as_ref()), &partial.ranges, false, size);
                    if let Some(wanted) = source.wanted() {
                        if let Some(offset) = stream::next_download(&partial.ranges, playback.asked, wanted, size) {
                            store.td.send(json!({
                                "@type": "downloadFile", "file_id": playback.file, "priority": 32,
                                "offset": offset, "limit": 0, "synchronous": false,
                            }));
                            playback.asked = Some(offset);
                        }
                    }
                }
                (None, None) => {}
            }
        }

        let mut give_up = false;
        if let Some(movie) = playback.movie.as_mut() {
            if let Some(picture) = movie.picture() {
                playback.picture = Some(picture);
                dirty = true;
            }
            if movie.is_playing() && !playback.opened {
                playback.opened = true;
                store.td.send(json!({"@type": "openMessageContent", "chat_id": chat_id, "message_id": message_id}));
            }
            if movie.ended() {
                movie.pause();
                dirty = true;
            }
            if movie.failed() {
                dirty = true;
                if ready.is_some() || !playback.streaming {
                    give_up = true;
                } else {
                    // A seek may have left TDLib downloading only the suffix.
                    // Explicitly ask for the whole file even if already tracked.
                    store.td.send(json!({
                        "@type": "downloadFile", "file_id": playback.file, "priority": 32,
                        "offset": 0, "limit": 0, "synchronous": false,
                    }));
                    playback.asked = Some(0);
                    playback.moved.2 = Instant::now();
                    playback.movie = None;
                    playback.streaming = false;
                }
            }
        }
        if give_up {
            // Not something the system plays: the default app gets a try.
            let file = playback.file;
            self.viewer = None;
            self.release_media_viewer();
            self.open_file(file, cx);
            return true;
        }
        if fresh {
            let mut playback = self.player.view.as_mut().and_then(|v| v.video.take());
            if let Some(playback) = playback.as_mut() {
                self.prepare_movie(playback, cx);
            }
            if let Some(view) = self.player.view.as_mut() {
                view.video = playback;
            }
        }

        // The clock, the bar and the ring: redrawn only when what they show
        // changes (a new second, a thousandth of the bar, half a percent).
        if let Some(playback) = self.player.view.as_mut().and_then(|v| v.video.as_mut()) {
            let shown = Shown::of(playback, self.store.download_progress(playback.file));
            if shown != playback.shown {
                playback.shown = shown;
                dirty = true;
            }
        }
        dirty
    }

    // -- the viewer -----------------------------------------------------------

    /// The viewer, if it is showing something this module knows about.
    pub(in crate::ui) fn render_media_viewer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let view = self.player.view.as_ref()?;
        let open = self.store.open.as_ref().filter(|o| o.chat_id == view.chat_id);
        let message = open.and_then(|o| o.index_of(view.message_id).map(|ix| &o.messages[ix]));
        let (previous, next) = match open {
            Some(open) => (neighbour(&open.messages, view.message_id, -1), neighbour(&open.messages, view.message_id, 1)),
            None => (None, None),
        };
        let is_video = view.video.is_some();
        let zoom = view.zoom;
        let zoomed = !is_video && !zoom.fitted();

        // What fills the stage.
        let stage: AnyElement = match (&view.video, message.map(|m| &m.content)) {
            (Some(playback), content) => self.render_viewer_stage(playback, content, cx),
            (None, Some(Content::Photo { picture: Some(picture), .. })) => {
                let photo = match (self.store.file_path(picture.file), picture.mini.clone()) {
                    (Some(path), _) => img(PathBuf::from(path.as_ref())).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                    (None, Some(mini)) => img(mini).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                    (None, None) => div().into_any_element(),
                };
                if zoomed {
                    // The stage, scaled and moved; the photo fits it as before.
                    div()
                        .absolute()
                        .left(relative(zoom.x))
                        .top(relative(zoom.y))
                        .w(relative(zoom.scale))
                        .h(relative(zoom.scale))
                        .child(photo)
                        .into_any_element()
                } else {
                    photo
                }
            }
            // The photo's chat is no longer on screen: the old way draws it.
            (None, _) => return None,
        };

        let controls = view.video.as_ref().map(|playback| self.render_movie_controls(playback, cx));
        let arrow = |id: &'static str, glyph: &'static str, target: Option<i64>, step: i32| {
            target.map(|_| {
                div()
                    .id(id)
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .when(step < 0, |d| d.left(px(14.)))
                    .when(step > 0, |d| d.right(px(14.)))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id((id, 1usize))
                            .map(crate::ui::widgets::tab_button)
                            .size(px(44.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(theme::hexa(0xffffff, 0.08))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::hexa(0xffffff, 0.16)))
                            .active(|s| s.opacity(0.7))
                            .child(icon(glyph, 22., gpui::white()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.step_media_viewer(step, cx);
                            })),
                    )
            })
        };

        let (left, right) = (arrow("viewer-previous", ic::CHEVRON_LEFT, previous, -1), arrow("viewer-next", ic::CHEVRON_RIGHT, next, 1));
        let focus = self.player.focus.clone();
        let viewer = div()
            .id("viewer")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::scrim())
            .cursor_pointer()
            .when_some(focus, |viewer, focus| viewer.track_focus(&focus).tab_group())
            .on_action(cx.listener(|this, _: &crate::ui::Dismiss, window, cx| this.close_media_viewer(window, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                let keys = &event.keystroke;
                let shift = keys.modifiers.shift;
                if keys.modifiers.platform || keys.modifiers.control || keys.modifiers.alt {
                    return;
                }
                match keys.key.as_str() {
                    "space" if this.player.focus.as_ref().is_some_and(|f| f.is_focused(window)) => this.toggle_movie(cx),
                    "left" if is_video && !shift => this.skip_movie(-5., cx),
                    "right" if is_video && !shift => this.skip_movie(5., cx),
                    "left" => this.step_media_viewer(-1, cx),
                    "right" => this.step_media_viewer(1, cx),
                    "up" if is_video => this.set_movie_volume(this.player.volume + 0.1, cx),
                    "down" if is_video => this.set_movie_volume(this.player.volume - 0.1, cx),
                    "m" if is_video => this.toggle_movie_mute(cx),
                    "f" => window.toggle_fullscreen(),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_click(cx.listener(|this, _, window, cx| this.close_media_viewer(window, cx)))
            .child(
                div()
                    .id("viewer-stage")
                    .absolute()
                    .top(px(STAGE_EDGE))
                    .bottom(px(if is_video { 104. } else { STAGE_EDGE }))
                    .left(px(STAGE_SIDE))
                    .right(px(STAGE_SIDE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(zoomed, |stage| stage.overflow_hidden())
                    .child(stage)
                    .when(!is_video, |stage| {
                        stage
                            .on_mouse_down(gpui::MouseButton::Right, cx.listener(|this, event: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_photo_menu(event.position, window, cx);
                            }))
                            .on_pinch(cx.listener(|this, event: &PinchEvent, window, cx| {
                                cx.stop_propagation();
                                this.pinch_photo(event, window, cx);
                            }))
                            // A double click on the photo zooms; a click
                            // beside it still closes the viewer.
                            .on_click(cx.listener(|this, event: &gpui::ClickEvent, window, cx| {
                                if this.photo_clicked(event.position(), event.click_count(), window, cx) {
                                    cx.stop_propagation();
                                }
                            }))
                    })
                    // A click on a video plays or pauses it.
                    .when(is_video, |stage| {
                        stage.on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_movie(cx);
                        }))
                    }),
            )
            .children(left)
            .children(right)
            .child(
                div().absolute().top(px(12.)).right(px(14.)).child(
                    viewer_button("viewer-close", ic::CLOSE, 36.).on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_media_viewer(window, cx);
                    })),
                ),
            )
            .children(controls)
            .children(self.notice_overlay())
            .children(view.photo_menu.and_then(|position| self.render_photo_menu(position, cx)));
        Some(motion::animate(viewer, "viewer-in", motion::MEDIUM, |viewer, t| viewer.opacity(t)))
    }

    /// The video, or its thumbnail with a ring while there is nothing to show.
    fn render_viewer_stage(&self, playback: &Playback, content: Option<&Content>, cx: &mut Context<Self>) -> AnyElement {
        let thumb = match content {
            Some(Content::Video { thumb: Some(thumb), .. }) => Some(thumb),
            _ => None,
        };
        let picture: AnyElement = match &playback.picture {
            Some(picture) => surface(picture.clone()).size_full().object_fit(ObjectFit::Contain).into_any_element(),
            None => match thumb.map(|t| (self.store.file_path_if_ready(t.file), t.mini.clone())) {
                Some((Some(path), _)) => img(PathBuf::from(path.as_ref())).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                Some((None, Some(mini))) => img(mini).size_full().object_fit(ObjectFit::Contain).into_any_element(),
                _ => div().into_any_element(),
            },
        };
        let waiting = playback.movie.as_ref().is_none_or(|m| m.stalled() || (m.is_playing() && playback.picture.is_none()));
        let paused = playback.movie.as_ref().is_some_and(|m| !m.is_playing()) || (playback.movie.is_none() && !playback.autoplay);
        let progress = self.store.download_progress(playback.file);
        let badge = if playback.movie.is_none() && playback.stalled {
            Some(
                div()
                    .id("viewer-retry")
                    .map(crate::ui::widgets::tab_button)
                    .h(px(40.))
                    .px(px(18.))
                    .gap(px(8.))
                    .rounded_full()
                    .bg(theme::hexa(0x000000, 0.6))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hexa(0x000000, 0.75)))
                    .active(|s| s.opacity(0.8))
                    .text_size(px(13.))
                    .text_color(gpui::white())
                    .child(icon(ic::DOWNLOAD, 18., gpui::white()))
                    .child("Download stopped. Try again")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.retry_movie_download(cx);
                    }))
                    .into_any_element(),
            )
        } else if waiting && !paused {
            Some(
                div()
                    .size(px(56.))
                    .relative()
                    .rounded_full()
                    .bg(theme::hexa(0x000000, 0.5))
                    .child(ring(progress.unwrap_or(0.).max(0.04), 3., theme::hex(0xffffff), 4.).absolute().top_0().left_0().size_full())
                    .into_any_element(),
            )
        } else if paused {
            Some(
                div()
                    .size(px(64.))
                    .rounded_full()
                    .bg(theme::hexa(0x000000, 0.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(div().pl(px(3.)).child(icon(ic::PLAY, 30., gpui::white())))
                    .into_any_element(),
            )
        } else {
            None
        };
        div()
            .size_full()
            .relative()
            .child(picture)
            .children(badge.map(|badge| div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(badge)))
            .into_any_element()
    }

    fn render_movie_controls(&self, playback: &Playback, cx: &mut Context<Self>) -> AnyElement {
        let movie = playback.movie.as_ref();
        let playing = movie.is_some_and(|m| m.is_playing());
        let duration = movie.and_then(|m| m.duration());
        let length = duration.unwrap_or(0.);
        let position = movie.map(|m| m.position()).unwrap_or(0.);
        let fraction = match self.player.seek {
            Some((Seek::Movie, at)) => at,
            _ => movie::share(position, length),
        };
        let loaded = movie.and_then(|m| m.buffered()).map(|(from, to)| (movie::share(from, length), movie::share(to, length)));
        let shown = fraction as f64 * length;
        let elapsed: SharedString = util::duration(shown.floor() as i32).into();
        let left: SharedString = format!("-{}", util::duration((length - shown).ceil().max(0.) as i32)).into();
        let volume = match self.player.seek {
            Some((Seek::Volume, at)) => at,
            _ if self.player.muted => 0.,
            _ => self.player.volume,
        };

        let button = |id: &'static str| {
            div()
                .id(id)
                .map(tab_button)
                .size(px(34.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme::hexa(0xffffff, 0.1)))
                .active(|s| s.opacity(0.7))
        };
        let toggle = button("movie-toggle")
            .child(if playing {
                pause_glyph(theme::hex(0xffffff), 14.).into_any_element()
            } else {
                div().pl(px(2.)).child(icon(ic::PLAY, 20., gpui::white())).into_any_element()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_movie(cx);
            }));
        let mute = button("movie-mute")
            .child(if volume <= 0. {
                icon(ic::MUTE, 18., gpui::white()).into_any_element()
            } else {
                glyph(Glyph::Volume, 18., gpui::white()).into_any_element()
            })
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.toggle_movie_mute(cx);
            }));
        let speed = div()
            .id("movie-speed")
            .map(crate::ui::widgets::tab_button)
            .h(px(24.))
            .min_w(px(42.))
            .px(px(8.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::hexa(0xffffff, 0.1))
            .text_size(px(12.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(if (self.player.movie_speed - 1.).abs() < 0.01 { theme::hex(0xffffff) } else { theme::accent() })
            .cursor_pointer()
            .hover(|s| s.bg(theme::hexa(0xffffff, 0.16)))
            .active(|s| s.opacity(0.7))
            .child(speed_label(self.player.movie_speed))
            .on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.cycle_movie_speed(cx);
            }));
        let fullscreen = button("movie-fullscreen").child(glyph(Glyph::Fullscreen, 18., gpui::white())).on_click(
            cx.listener(|_, _, window, cx| {
                cx.stop_propagation();
                window.toggle_fullscreen();
            }),
        );
        let white: gpui::Hsla = gpui::white();
        let track = theme::hexa(0xffffff, 0.22);
        let time = |text: SharedString| {
            div().flex_none().min_w(px(44.)).text_size(px(12.)).text_color(theme::hexa(0xffffff, 0.85)).child(text)
        };

        div()
            .absolute()
            .left_0()
            .right_0()
            .bottom(px(28.))
            .flex()
            .justify_center()
            .child(
                div()
                    .id("movie-controls")
                    .w(px(720.))
                    .max_w(gpui::relative(0.86))
                    .h(px(52.))
                    .px(px(10.))
                    .gap(px(8.))
                    .rounded_full()
                    .bg(theme::hexa(0x1c1c1f, 0.92))
                    .border_1()
                    .border_color(theme::hexa(0xffffff, 0.06))
                    .flex()
                    .items_center()
                    .cursor_default()
                    // Clicks between the buttons don't reach the backdrop.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .child(toggle)
                    .child(time(elapsed).text_right())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(80.))
                            .h(px(20.))
                            .child(seek_bar(Seek::Movie, fraction, loaded, white, track.into(), true, cx).size_full()),
                    )
                    .child(time(left))
                    .child(mute)
                    .child(div().w(px(72.)).h(px(20.)).flex_none().child(seek_bar(Seek::Volume, volume, None, white, track.into(), true, cx).size_full()))
                    .child(speed)
                    .child(fullscreen),
            )
            .into_any_element()
    }

    // -- the bubble -----------------------------------------------------------

    /// A video in a message: thumbnail, play button, length and size; a
    /// click opens it in the viewer, playing (streamed when it can be).
    pub(in crate::ui) fn video_tile(&self, message: &Message, id: ElementId, cx: &mut Context<Self>) -> Stateful<gpui::Div> {
        let Content::Video { thumb, file, duration, size, .. } = &message.content else { return div().id(id) };
        let (file, size, message_id) = (*file, *size, message.id);
        let store = &self.store;
        let (w, h) = thumb.as_ref().map(|p| fit(p.width, p.height, 320., 380.)).unwrap_or((240., 160.));
        let image: Option<AnyElement> = match (thumb.as_ref().and_then(|p| store.file_path(p.file)), thumb.as_ref().and_then(|p| p.mini.clone())) {
            (Some(path), _) => Some(
                img(PathBuf::from(path.as_ref())).size_full().rounded(px(theme::RADIUS_MEDIA)).object_fit(ObjectFit::Cover).into_any_element(),
            ),
            (None, Some(mini)) => Some(img(mini).size_full().rounded(px(theme::RADIUS_MEDIA)).object_fit(ObjectFit::Cover).into_any_element()),
            (None, None) => None,
        };
        let progress = store.download_progress(file);
        let ready = store.file_path_if_ready(file).is_some();
        let sizes: Option<SharedString> = match progress {
            Some(done) if size > 0 => Some(format!("{} / {}", util::file_size((done as f64 * size as f64) as i64), util::file_size(size)).into()),
            _ if size > 0 && !ready => Some(util::file_size(size).into()),
            _ => None,
        };
        let badge = |text: SharedString| {
            div()
                .px(px(7.))
                .h(px(20.))
                .rounded_full()
                .bg(theme::hexa(0x000000, 0.5))
                .text_size(px(11.))
                .line_height(px(20.))
                .text_color(gpui::white())
                .child(text)
        };

        div()
            .id(id)
            .w(px(w))
            .h(px(h))
            .relative()
            .rounded(px(theme::RADIUS_MEDIA))
            .overflow_hidden()
            .bg(theme::raised())
            .cursor_pointer()
            .hover(|s| s.opacity(0.94))
            .active(|s| s.opacity(0.8))
            .children(image)
            .child(
                div().absolute().size_full().top_0().left_0().flex().items_center().justify_center().child(
                    div()
                        .size(px(48.))
                        .relative()
                        .rounded_full()
                        .bg(theme::hexa(0x000000, 0.55))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(div().pl(px(2.)).child(icon(ic::PLAY, 22., gpui::white())))
                        .when_some(progress, |button, done| {
                            button.child(ring(done.max(0.04), 2., theme::hex(0xffffff), 3.).absolute().top_0().left_0().size_full())
                        }),
                ),
            )
            .child(
                div()
                    .absolute()
                    .top(px(8.))
                    .left(px(8.))
                    .flex()
                    .gap(px(5.))
                    .child(badge(util::duration(*duration).into()))
                    .children(sizes.map(badge)),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_media_viewer(message_id, window, cx);
            }))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::store::Store;

    #[test]
    fn movie_stalls_only_after_a_full_timeout_without_progress() {
        let start = Instant::now();
        let mut moved = (0., 0, start);
        assert!(!movie_stalled(&mut moved, 0., 0, false, start + STALL - Duration::from_millis(1)));
        assert!(movie_stalled(&mut moved, 0., 0, false, start + STALL));
    }

    #[test]
    fn download_and_buffered_playback_each_reset_the_timeout() {
        let start = Instant::now();
        let mut moved = (0., 0, start);
        assert!(!movie_stalled(&mut moved, 0.5, 0, false, start + STALL));
        assert!(!movie_stalled(&mut moved, 0.5, 1, false, start + STALL * 2));
        assert!(movie_stalled(&mut moved, 0.5, 1, false, start + STALL * 3));
    }

    #[test]
    fn pause_does_not_count_towards_a_stall() {
        let start = Instant::now();
        let mut moved = (0.5, 1, start);
        assert!(!movie_stalled(&mut moved, 0.5, 1, true, start + STALL * 2));
        assert!(!movie_stalled(&mut moved, 0.5, 1, false, start + STALL * 2 + Duration::from_secs(1)));
    }

    fn messages(kinds: &[(i64, &str)]) -> Vec<Message> {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        kinds
            .iter()
            .map(|(id, kind)| {
                let content: Value = match *kind {
                    "photo" => json!({"@type": "messagePhoto", "caption": {"text": ""}, "photo": {"sizes": [
                        {"type": "x", "width": 800, "height": 600, "photo": {"id": 3, "size": 100, "local": {"path": ""}}}]}}),
                    "video" => json!({"@type": "messageVideo", "caption": {"text": ""}, "video": {
                        "duration": 9, "width": 640, "height": 360, "supports_streaming": true,
                        "video": {"id": 5, "size": 4_000_000, "local": {"path": ""}}}}),
                    "gif" => json!({"@type": "messageAnimation", "caption": {"text": ""}, "animation": {
                        "duration": 2, "animation": {"id": 6, "size": 1000, "local": {"path": ""}}}}),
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
    fn the_viewer_steps_through_photos_and_videos_only() {
        let list = messages(&[(1, "photo"), (2, "text"), (3, "gif"), (4, "video"), (5, "text"), (6, "photo")]);
        assert!(viewable(&list[0]) && viewable(&list[3]) && !viewable(&list[2]) && !viewable(&list[1]));
        assert_eq!(neighbour(&list, 1, 1), Some(4));
        assert_eq!(neighbour(&list, 4, 1), Some(6));
        assert_eq!(neighbour(&list, 6, 1), None);
        assert_eq!(neighbour(&list, 6, -1), Some(4));
        assert_eq!(neighbour(&list, 4, -1), Some(1));
        assert_eq!(neighbour(&list, 1, -1), None);
        assert_eq!(neighbour(&list, 4, 0), None);
    }

    #[test]
    fn swipes_stay_inside_the_album_in_its_order() {
        let mut list = messages(&[(1, "photo"), (2, "photo"), (3, "text"), (4, "video"), (5, "photo"), (6, "photo")]);
        for ix in [1, 3, 4] {
            list[ix].album = 9;
        }
        assert_eq!(album_neighbour(&list, 2, 1), Some(4));
        assert_eq!(album_neighbour(&list, 4, 1), Some(5));
        assert_eq!(album_neighbour(&list, 5, 1), None);
        assert_eq!(album_neighbour(&list, 5, -1), Some(4));
        assert_eq!(album_neighbour(&list, 2, -1), None);
        assert_eq!(album_neighbour(&list, 4, 0), Some(4));
        // Not in an album: nothing to step to.
        assert_eq!(album_neighbour(&list, 1, 1), None);
        assert_eq!(album_neighbour(&list, 6, -1), None);
        assert_eq!(album_neighbour(&list, 77, 1), None);
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn a_fitted_photo_covers_its_share_of_the_stage() {
        assert_eq!(filled((800., 600.), (800., 600.)), (1., 1.));
        let (w, h) = filled((400., 400.), (800., 400.));
        assert!(near(w, 0.5) && near(h, 1.));
        assert_eq!(filled((0., 0.), (800., 600.)), (1., 1.));
    }

    #[test]
    fn zooming_keeps_the_point_under_the_cursor() {
        let full = (1., 1.);
        let at = (0.25, 0.75);
        let zoom = Zoom::default().scaled_at(2., at, full);
        assert!(!zoom.fitted() && near(zoom.scale, 2.));
        // What was under the cursor still is.
        assert!(near(zoom.x + at.0 * zoom.scale, at.0) && near(zoom.y + at.1 * zoom.scale, at.1));
        // And back out again lands exactly on fitted.
        assert_eq!(zoom.scaled_at(0.5, (0.9, 0.1), full), Zoom::default());
    }

    #[test]
    fn zoom_and_pan_are_clamped() {
        let full = (1., 1.);
        assert!(near(Zoom::default().scaled_at(100., (0.5, 0.5), full).scale, ZOOM_MAX));
        assert_eq!(Zoom::default().scaled_at(f32::NAN, (0.5, 0.5), full), Zoom::default());
        assert_eq!(Zoom::default().panned((0.4, -0.4), full), Zoom::default());
        // Zoomed in at a corner, then pushed far past every edge.
        let zoom = Zoom::default().scaled_at(2., (0., 0.), full);
        assert!(near(zoom.x, 0.) && near(zoom.y, 0.));
        let far = zoom.panned((-5., -5.), full);
        assert!(near(far.x, -1.) && near(far.y, -1.));
        let back = far.panned((5., 5.), full);
        assert!(near(back.x, 0.) && near(back.y, 0.));
    }

    #[test]
    fn a_photo_narrower_than_the_stage_stays_centred_until_it_outgrows_it() {
        // Half the stage wide: at 1.5x it is still narrower than the stage.
        let filled = (0.5, 1.);
        let zoom = Zoom::default().scaled_at(1.5, (0.1, 0.5), filled).panned((0.3, 0.), filled);
        assert!(near(zoom.x, -0.25));
        // At 4x it is twice the stage: it pans, edge to edge and no further.
        let zoom = Zoom::default().scaled_at(4., (0.5, 0.5), filled);
        assert!(near(zoom.panned((9., 0.), filled).x, -1.));
        assert!(near(zoom.panned((-9., 0.), filled).x, -2.));
    }

    #[test]
    fn clicks_tell_the_photo_from_the_bands_around_it() {
        let filled = (0.5, 1.);
        let fitted = Zoom::default();
        assert!(fitted.covers((0.5, 0.5), filled) && !fitted.covers((0.1, 0.5), filled) && !fitted.covers((0.9, 0.5), filled));
        let zoom = fitted.scaled_at(4., (0.5, 0.5), filled);
        assert!(zoom.covers((0.05, 0.5), filled) && zoom.covers((0.95, 0.95), filled));
    }

    #[test]
    fn videos_carry_what_streaming_needs() {
        let list = messages(&[(4, "video"), (3, "gif")]);
        let Content::Video { streaming, size, file, gif, .. } = &list[0].content else { panic!("not a video") };
        assert!(*streaming && !*gif);
        assert_eq!((*size, *file), (4_000_000, 5));
        assert!(matches!(&list[1].content, Content::Video { gif: true, streaming: false, .. }));
    }

    #[test]
    fn speed_and_skips() {
        assert_eq!(next_speed(1.), 1.25);
        assert_eq!(next_speed(2.), 0.5);
        assert_eq!(next_speed(0.5), 1.);
        assert_eq!(next_speed(0.8), 1.25);
        assert_eq!(skip(3., -5., Some(60.)), 0.);
        assert_eq!(skip(58., 5., Some(60.)), 60.);
        assert_eq!(skip(10., 5., None), 15.);
    }

    #[test]
    fn fitting_keeps_the_shape() {
        assert_eq!(fit(1920., 1080., 320., 380.), (320., 180.));
        assert_eq!(fit(0., 0., 320., 380.), (240., 160.));
    }
}
