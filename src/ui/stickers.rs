//! Animated stickers, GIFs, custom emoji and message effects on screen.
//!
//! Frames are decoded in the background (`media::anim`) and painted by a
//! small canvas. Cost rules, because hover and scrolling must stay smooth:
//!
//! * Painting a frame is one image draw; decoding never happens here.
//! * One timer for the whole window wakes the view when the earliest
//!   visible animation needs its next frame (at most 30 times a second).
//!   Nothing animating on screen means no timer and no extra frames.
//! * Animations rest on their first frame after a few loops, when motion
//!   is reduced, and while the window is in the background.

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    hash::{Hash, Hasher},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use crate::theme::px;
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, Context, Corners, Div, ElementId, EntityId, Hitbox, HitboxBehavior, Hsla, MouseMoveEvent,
    ObjectFit, Pixels, RenderImage, SharedString, Stateful, TextLayout, WeakEntity, Window, canvas, div, img, point, prelude::*,
    size,
};
use serde_json::json;

use super::{Hotline, motion, widgets::icon};
use crate::{
    media::anim::{self, Done, FrameCache, Key, Kind, Mode, Play, Source},
    store::{Animated, Message, Picture, RichText, Store},
    theme, util,
};

/// Frames decoded ahead of the one on screen.
const AHEAD: usize = 6;
/// Loops a sticker plays before resting, with "Loop animated stickers" on.
const LOOPS: u32 = 3;
/// Side of a message effect's animation.
const EFFECT_SIZE: f32 = 220.;

static LOOP_STICKERS: AtomicBool = AtomicBool::new(true);
/// Last seen display scale, times 100 (frames are sized for it).
static SCALE: AtomicU32 = AtomicU32::new(200);

pub fn set_loop(on: bool) {
    LOOP_STICKERS.store(on, Ordering::Relaxed);
}

fn scale() -> f32 {
    SCALE.load(Ordering::Relaxed) as f32 / 100.
}

/// How a sticker in a message plays.
fn sticker_mode() -> Mode {
    Mode::Loops(if LOOP_STICKERS.load(Ordering::Relaxed) { LOOPS } else { 1 })
}

struct Engine {
    epoch: Instant,
    cache: FrameCache<Arc<RenderImage>>,
    plays: HashMap<u64, Play>,
    /// Keys that had nothing at all to show when last painted, and the views
    /// (columns) they were painted in, to redraw when a frame arrives.
    starving: HashMap<Key, HashSet<EntityId>>,
    /// The pending repaint of each view (column) with animations in it.
    wake: HashMap<EntityId, Instant>,
    last_sweep: Instant,
    /// Message effects already played (they play once by themselves).
    effects_done: HashSet<i64>,
}

thread_local! {
    static ENGINE: RefCell<Engine> = RefCell::new(Engine {
        epoch: Instant::now(),
        cache: FrameCache::new(anim::BUDGET),
        plays: HashMap::new(),
        starving: HashMap::new(),
        wake: HashMap::new(),
        last_sweep: Instant::now(),
        effects_done: HashSet::new(),
    });
}

impl Engine {
    fn ms(&self, at: Instant) -> u64 {
        at.saturating_duration_since(self.epoch).as_millis() as u64
    }

    /// Take a background result; adds the views that should redraw for it.
    fn receive(&mut self, done: Done, redraw: &mut HashSet<EntityId>) {
        let now = self.ms(Instant::now());
        let fed = match done {
            Done::Opened(key, info) => {
                let failed = info.is_none();
                self.cache.set_info(&key, info, now);
                failed.then_some(key)
            }
            Done::Frame(key, index, image) => {
                self.cache.insert(&key, index, image, now);
                Some(key)
            }
            Done::Truncated(key, frames) => {
                self.cache.truncate(&key, frames, now);
                (frames == 0).then_some(key)
            }
            Done::Finished(key) => {
                self.cache.entry(&key, now).busy = false;
                None
            }
        };
        if let Some(views) = fed.and_then(|key| self.starving.remove(&key)) {
            redraw.extend(views);
        }
    }

    fn sweep(&mut self, now: Instant) {
        if now.duration_since(self.last_sweep) < Duration::from_secs(2) {
            return;
        }
        self.last_sweep = now;
        // Scrolled away: forget where it was, so it plays again when back.
        self.plays.retain(|_, play| now.duration_since(play.last_seen) < Duration::from_millis(1500));
        let ms = self.ms(now);
        for key in self.cache.sweep(ms, 15_000) {
            self.starving.remove(&key);
            anim::forget(&key);
        }
    }
}

/// Start picking up decoded frames. Called once when the window opens.
/// A frame that was waited for redraws only the view (column) that waited.
pub(super) fn install(cx: &mut Context<Hotline>) {
    let results = anim::results();
    cx.spawn(async move |this, cx| {
        while let Ok(first) = results.recv().await {
            let mut redraw = HashSet::new();
            ENGINE.with_borrow_mut(|engine| engine.receive(first, &mut redraw));
            while let Ok(more) = results.try_recv() {
                ENGINE.with_borrow_mut(|engine| engine.receive(more, &mut redraw));
            }
            if this.upgrade().is_none() {
                break;
            }
            if !redraw.is_empty() {
                cx.update(|cx| redraw.into_iter().for_each(|view| cx.notify(view)));
            }
        }
    })
    .detach();
}

/// Repaints for animation happen on one shared 30 Hz beat, so several
/// animations out of step still cost at most 30 frames a second.
const BEAT: Duration = Duration::from_nanos(1_000_000_000 / 30);

/// The first beat at or after `due`.
fn on_beat(epoch: Instant, due: Instant) -> Instant {
    let since = due.saturating_duration_since(epoch).as_nanos();
    let beat = BEAT.as_nanos();
    epoch + Duration::from_nanos((since.div_ceil(beat) * beat) as u64)
}

/// Whether a repaint at `due` is needed, given the ones pending: one per
/// view, kept for the earliest time asked.
fn claim_wake(wake: &mut HashMap<EntityId, Instant>, view: EntityId, due: Instant) -> bool {
    if wake.get(&view).is_some_and(|pending| *pending <= due) {
        return false;
    }
    wake.insert(view, due);
    true
}

/// Ask for a repaint of `view` (the column the animation is drawn in, which
/// GPUI redraws alone) at `due`, unless one of that view comes sooner anyway.
fn schedule(due: Instant, view: EntityId, window: &mut Window, cx: &mut App) {
    let due = ENGINE.with_borrow_mut(|engine| {
        let due = on_beat(engine.epoch, due);
        claim_wake(&mut engine.wake, view, due).then_some(due)
    });
    let Some(due) = due else { return };
    window
        .spawn(cx, async move |cx| {
            let wait = due.saturating_duration_since(Instant::now());
            cx.background_executor().timer(wait).await;
            let current = ENGINE.with_borrow_mut(|engine| {
                let current = engine.wake.get(&view) == Some(&due);
                if current {
                    engine.wake.remove(&view);
                }
                current
            });
            if current {
                cx.update(|_, cx| cx.notify(view)).ok();
            }
        })
        .detach();
}

/// Whether the first frame of a source is ready at this size: until then
/// callers show a still picture instead.
pub(super) fn ready(source: &Source, w: f32, h: f32) -> bool {
    let key = Key::new(source.clone(), w, h, scale());
    ENGINE.with_borrow(|engine| engine.cache.frame(&key, 0).is_some())
}

/// Whether a source turned out unplayable here.
fn failed(source: &Source, w: f32, h: f32) -> bool {
    let key = Key::new(source.clone(), w, h, scale());
    ENGINE.with_borrow(|engine| engine.cache.get_entry(&key).is_some_and(|e| e.failed))
}

/// Fit a picture of `w` x `h` in `bounds`, centered.
fn contain(bounds: Bounds<Pixels>, w: f32, h: f32) -> Bounds<Pixels> {
    let (bw, bh) = (f32::from(bounds.size.width) / crate::theme::scale(), f32::from(bounds.size.height) / crate::theme::scale());
    if w <= 0. || h <= 0. {
        return bounds;
    }
    let scale = (bw / w).min(bh / h);
    let (dw, dh) = (w * scale, h * scale);
    Bounds::new(
        point(bounds.origin.x + px((bw - dw) / 2.), bounds.origin.y + px((bh - dh) / 2.)),
        size(px(dw), px(dh)),
    )
}

/// What one paint of an animation did.
struct Painted {
    drew: bool,
    resting: bool,
}

/// Paint the current frame of an animation into `bounds`, and arrange for
/// the next one.
#[allow(clippy::too_many_arguments)]
fn paint(
    source: &Source,
    instance: u64,
    mode: Mode,
    bounds: Bounds<Pixels>,
    hitbox: Option<Hitbox>,
    hide_at_rest: bool,
    window: &mut Window,
    cx: &mut App,
) -> Painted {
    let scale_factor = window.scale_factor();
    SCALE.store((scale_factor * 100.) as u32, Ordering::Relaxed);
    let key = Key::new(source.clone(), f32::from(bounds.size.width), f32::from(bounds.size.height), scale_factor);
    let now = Instant::now();
    let visible = window.content_mask().bounds.intersects(&bounds);
    let still = motion::reduced() || !visible;
    let view = window.current_view();

    let (image, due, resting) = ENGINE.with_borrow_mut(|engine| {
        engine.sweep(now);
        let ms = engine.ms(now);
        // Laid out but scrolled out of sight (a long list, a picker grid):
        // nothing is decoded for it until it shows.
        if !visible && engine.cache.get_entry(&key).is_none_or(|e| e.info.is_none()) {
            return (None, None, true);
        }
        let entry = engine.cache.entry(&key, ms);
        if entry.failed {
            return (None, None, true);
        }
        let Some(info) = entry.info else {
            if !entry.busy {
                entry.busy = true;
                anim::request(key.clone(), 0, AHEAD);
            }
            engine.starving.entry(key.clone()).or_default().insert(view);
            return (None, None, false);
        };
        let play = engine.plays.entry(instance).or_insert_with(|| Play::new(mode, now));
        play.last_seen = now;
        let (index, due) = if still { (0, None) } else { play.frame(now, info.frames, info.frame_time) };
        let resting = play.resting();
        let shown = engine.cache.frame(&key, index);
        engine.cache.touch(&key, index, ms);
        let ahead = if due.is_some() { AHEAD } else { 1 };
        let missing = if visible { engine.cache.missing(&key, index, ahead) } else { None };
        if let Some((first, run)) = missing {
            let entry = engine.cache.entry(&key, ms);
            if !entry.busy {
                entry.busy = true;
                anim::request(key.clone(), first, run.max(if due.is_some() { AHEAD } else { 1 }));
            }
        }
        if shown.is_none() {
            engine.starving.entry(key.clone()).or_default().insert(view);
        }
        (shown.map(|(_, image)| image), due, resting)
    });

    // A message effect is gone once played (and isn't played at all with
    // reduced motion).
    let image = image.filter(|_| !(hide_at_rest && (resting || still)));
    let drew = image.is_some();
    if let Some(image) = image {
        let frame = image.size(0);
        let target = contain(bounds, frame.width.0 as f32, frame.height.0 as f32);
        window.paint_image(target, target, Corners::default(), image, 0, false).ok();
    }
    if let Some(due) = due {
        schedule(due, view, window, cx);
    }
    if let Some(hitbox) = hitbox {
        let source = key.clone();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if !phase.bubble() {
                return;
            }
            let hovered = hitbox.is_hovered(window);
            let changed = ENGINE.with_borrow_mut(|engine| {
                let info = engine.cache.get_entry(&source).and_then(|e| e.info);
                let (Some(play), Some(info)) = (engine.plays.get_mut(&instance), info) else { return false };
                play.hover(hovered, Instant::now(), info.frames, info.frame_time)
            });
            if changed {
                cx.notify(view);
            }
        });
    }
    Painted { drew, resting }
}

/// A canvas that plays `source` at its size. With `hover`, pointing at it
/// plays it (see `Mode`).
pub(super) fn animation(source: Source, instance: u64, mode: Mode, hover: bool) -> gpui::Canvas<Option<Hitbox>> {
    canvas(
        move |bounds, window, _| hover.then(|| window.insert_hitbox(bounds, HitboxBehavior::Normal)),
        move |bounds, hitbox, window, cx| {
            paint(&source, instance, mode, bounds, hitbox, false, window, cx);
        },
    )
}

fn instance_id(parts: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut hasher);
    hasher.finish()
}

/// The playable source for an animated sticker, once its file is here.
pub(super) fn source_of(store: &Store, animated: &Animated) -> Option<Source> {
    let path = store.file_path(animated.file)?;
    let source = Source::new(&path, animated.kind);
    source.supported().then_some(source)
}

/// Fit (w, h) inside a box, keeping the aspect ratio.
fn fit_box(w: f32, h: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if w <= 0. || h <= 0. {
        return (max_w, max_h);
    }
    let scale = (max_w / w).min(max_h / h);
    ((w * scale).round(), (h * scale).round())
}

/// A still picture: the file if downloaded, else its tiny inline preview.
fn still(store: &Store, picture: Option<&Picture>) -> Option<AnyElement> {
    let picture = picture?;
    match (store.file_path(picture.file), picture.mini.clone()) {
        (Some(path), _) => Some(img(PathBuf::from(path.as_ref())).size_full().object_fit(ObjectFit::Contain).into_any_element()),
        (None, Some(mini)) => Some(img(mini).size_full().object_fit(ObjectFit::Contain).into_any_element()),
        (None, None) => None,
    }
}

/// A sticker in a message: moving when it can, else its still picture,
/// else its emoji.
pub(super) fn sticker(
    store: &Store,
    picture: Option<&Picture>,
    emoji: &SharedString,
    animated: Option<&Animated>,
    message_id: i64,
    max: f32,
) -> AnyElement {
    let (w, h) = match (animated, picture) {
        (Some(a), _) => fit_box(a.width, a.height, max, max),
        (None, Some(p)) => fit_box(p.width, p.height, max, max),
        (None, None) => (max, max),
    };
    let source = animated.and_then(|a| source_of(store, a));
    let playing = source.as_ref().is_some_and(|s| ready(s, w, h));
    let unplayable = source.as_ref().is_some_and(|s| failed(s, w, h));
    let fallback = if playing {
        None
    } else {
        still(store, picture).or_else(|| {
            (animated.is_none() || unplayable || picture.is_none()).then(|| {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px((h * 0.6).round()))
                    .line_height(px(h))
                    .child(emoji.clone())
                    .into_any_element()
            })
        })
    };
    div()
        .w(px(w))
        .h(px(h))
        .relative()
        .children(fallback)
        .when_some(source.filter(|_| !unplayable), |el, source| {
            el.child(
                animation(source, instance_id(("sticker", message_id)), sticker_mode(), true)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
        })
        .into_any_element()
}

// ---------------------------------------------------------------------------
// GIFs
// ---------------------------------------------------------------------------

const GIF_MAX_W: f32 = 320.;
const GIF_MAX_H: f32 = 380.;
/// GIFs up to this size download by themselves once on screen; larger ones
/// wait for a click.
pub const GIF_AUTO_BYTES: i64 = 3 << 20;

/// How a GIF that isn't downloaded yet is handled.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GifFetch {
    /// Small enough: fetched as soon as it is on screen.
    WhenShown,
    /// Too large to fetch unasked: a thumbnail and its size until clicked.
    OnClick,
}

pub fn gif_fetch(size: i64) -> GifFetch {
    // An unknown size is treated as small: GIFs nearly always are.
    if size <= GIF_AUTO_BYTES { GifFetch::WhenShown } else { GifFetch::OnClick }
}

/// An invisible layer that starts downloading `file` the first time it is
/// painted inside the visible part of the window (not merely laid out in a
/// scrolled list or grid).
fn fetch_when_shown(file: i32, hotline: WeakEntity<Hotline>) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, cx| {
            if file != 0 && window.content_mask().bounds.intersects(&bounds) {
                let hotline = hotline.clone();
                cx.defer(move |cx| {
                    hotline.update(cx, |this, _| this.store.download(file, 8)).ok();
                });
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// The size of a GIF too large to play by itself, with a download glyph
/// (or its progress while it comes).
fn size_badge(size: i64, progress: Option<f32>) -> Div {
    let text: SharedString = match progress {
        Some(done) => format!("{} / {}", util::file_size((done as f64 * size as f64) as i64), util::file_size(size)).into(),
        None => util::file_size(size).into(),
    };
    div()
        .absolute()
        .bottom(px(8.))
        .left(px(8.))
        .h(px(22.))
        .px(px(7.))
        .gap(px(4.))
        .rounded_full()
        .flex()
        .items_center()
        .bg(theme::hexa(0x000000, 0.55))
        .text_size(px(11.))
        .text_color(gpui::white())
        .child(icon(super::widgets::ic::DOWNLOAD, 12., gpui::white()))
        .child(text)
}

impl Hotline {
    /// A GIF in a message: plays silently, on repeat, while it is on screen.
    /// Small ones download once they show; larger ones show their size and
    /// download on a click. A click on one that is here opens the file.
    pub(super) fn gif_media(&self, thumb: Option<&Picture>, file: i32, id: ElementId, message_id: i64, cx: &mut Context<Self>) -> Stateful<Div> {
        let store = &self.store;
        let (w, h) = thumb
            .map(|p| {
                let (w, h) = fit_box(p.width, p.height, GIF_MAX_W, GIF_MAX_H);
                (w.max(96.), h.max(60.))
            })
            .unwrap_or((240., 160.));
        let size = match store.find_message(message_id).map(|m| &m.content) {
            Some(crate::store::Content::Video { size, .. }) => *size,
            _ => 0,
        };
        let path = store.file_path_if_ready(file);
        let fetch = (path.is_none() && file != 0).then(|| gif_fetch(size));
        let source = path.map(|path| Source::new(&path, Kind::Video));
        let playing = source.as_ref().is_some_and(|s| ready(s, w, h));
        let unplayable = source.as_ref().is_some_and(|s| failed(s, w, h));
        let cover = (!playing).then(|| still(store, thumb)).flatten();
        let progress = store.download_progress(file);
        let hotline = cx.weak_entity();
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
            .children(cover)
            .when_some(source.filter(|_| !unplayable), |m, source| {
                m.child(
                    animation(source, instance_id(("gif", message_id)), Mode::Forever, false)
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                )
            })
            .child(gif_label())
            .when(fetch == Some(GifFetch::WhenShown), |m| m.child(fetch_when_shown(file, hotline)))
            .when(fetch == Some(GifFetch::OnClick), |m| m.child(size_badge(size, progress)))
            .on_click(cx.listener(move |this, _, _, cx| match fetch {
                // Here already, or coming by itself: open it.
                None | Some(GifFetch::WhenShown) => this.open_file(file, cx),
                // Large: the click fetches it, and it plays when here.
                Some(GifFetch::OnClick) => {
                    this.store.download(file, 16);
                    cx.notify();
                }
            }))
    }

    /// Ask Telegram what the message effects seen lately look like.
    pub(super) fn fetch_effects(&mut self, cx: &mut Context<Self>) {
        for id in self.store.take_wanted_effects() {
            let response = self.store.td.request(effect_request(id));
            cx.spawn(async move |this, cx| {
                if let Ok(effect) = response.await {
                    this.update(cx, |this, cx| {
                        this.store.note_effect(&effect);
                        cx.notify();
                    })
                    .ok();
                }
            })
            .detach();
        }
    }
}

pub fn effect_request(id: i64) -> serde_json::Value {
    json!({"@type": "getMessageEffect", "effect_id": id.to_string()})
}

fn gif_label() -> Div {
    div()
        .absolute()
        .top(px(8.))
        .left(px(8.))
        .px(px(7.))
        .h(px(20.))
        .rounded_full()
        .bg(theme::hexa(0x000000, 0.5))
        .text_size(px(11.))
        .line_height(px(20.))
        .text_color(gpui::white())
        .child("GIF")
}

/// A GIF tile in the picker: plays while shown. Only tiles scrolled into
/// view fetch anything (their thumbnail, and the GIF if it is small).
pub(super) fn picker_gif(store: &Store, gif: &super::picker::Gif, thumb: Option<AnyElement>, w: f32, h: f32, hotline: WeakEntity<Hotline>) -> Vec<AnyElement> {
    let file = gif.file;
    let path = store.file_path_if_ready(file);
    let source = path.map(|path| Source::new(&path, Kind::Video));
    let playing = source.as_ref().is_some_and(|s| ready(s, w, h));
    let mut out: Vec<AnyElement> = Vec::new();
    let has_thumb = thumb.is_some();
    if !playing {
        out.extend(thumb);
    }
    if !has_thumb && gif.thumb != 0 {
        out.push(fetch_when_shown(gif.thumb, hotline.clone()));
    }
    if source.is_none() {
        match gif_fetch(gif.size) {
            GifFetch::WhenShown => out.push(fetch_when_shown(file, hotline)),
            GifFetch::OnClick => out.push(size_badge(gif.size, None).into_any_element()),
        }
    }
    if let Some(source) = source {
        out.push(
            animation(source, instance_id(("picker-gif", file)), Mode::Forever, false)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .into_any_element(),
        );
    }
    out
}

/// An animated sticker in the picker: rests until pointed at.
pub(super) fn picker_sticker(store: &Store, animated: &Animated, picture: AnyElement, side: f32) -> AnyElement {
    sticker_icon(store, animated, picture, side, true)
}

pub(super) fn sticker_icon(store: &Store, animated: &Animated, picture: AnyElement, side: f32, hover: bool) -> AnyElement {
    let Some(source) = source_of(store, animated).filter(|source| !failed(source, side, side)) else {
        return picture;
    };
    let playing = ready(&source, side, side);
    div()
        .flex_none()
        .size(px(side))
        .relative()
        .when(!playing, |el| el.child(picture))
        .child(
            animation(source, instance_id(("icon", animated.file, hover)), if hover { Mode::OnHover } else { sticker_mode() }, hover)
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
        )
        .into_any_element()
}

// ---------------------------------------------------------------------------
// Custom emoji in text
// ---------------------------------------------------------------------------

/// A custom emoji to draw over its placeholder in a piece of text.
#[derive(Clone)]
pub(super) struct InlineEmoji {
    pub range: std::ops::Range<usize>,
    source: Source,
    instance: u64,
    /// Its picture is ready: hide the placeholder glyph.
    pub ready: bool,
}

/// Side of the box a custom emoji is decoded for (text is 14 px on 20 px lines).
const EMOJI_BOX: f32 = 20.;

/// Custom emoji of `text` that can be drawn now (others show their emoji).
pub(super) fn inline_emoji(store: &Store, text: &RichText, owner: impl Hash) -> Vec<InlineEmoji> {
    if text.custom_emoji.is_empty() {
        return Vec::new();
    }
    let owner = instance_id(owner);
    text.custom_emoji
        .iter()
        .filter_map(|(range, id)| {
            let source = match store.custom_emoji_animated(*id) {
                Some(animated) => source_of(store, animated)?,
                None if store.custom_emoji_known(*id) => Source::new(&store.custom_emoji_path(*id)?, Kind::Still),
                None => return None,
            };
            let ready = ready(&source, EMOJI_BOX, EMOJI_BOX);
            Some(InlineEmoji { range: range.clone(), source, instance: instance_id((owner, range.start)), ready })
        })
        .collect()
}

/// Paints custom emoji over their placeholders, using the text's layout.
/// Goes after the text in the same parent.
pub(super) fn emoji_overlay(layout: TextLayout, emoji: Vec<InlineEmoji>) -> AnyElement {
    canvas(
        |_, _, _| (),
        move |_, _, window, cx| {
            let line = f32::from(layout.line_height());
            for item in &emoji {
                let (Some(start), Some(end)) = (layout.position_for_index(item.range.start), layout.position_for_index(item.range.end)) else {
                    continue;
                };
                // The glyph's width when the emoji doesn't end a line.
                let advance = if end.y == start.y { f32::from(end.x - start.x) } else { line };
                let side = advance.clamp(line * 0.6, line);
                let bounds = Bounds::new(point(start.x, start.y + px((line - side) / 2.)), size(px(side), px(side)));
                paint(&item.source, item.instance, sticker_mode(), bounds, None, false, window, cx);
            }
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// Ranges of `emoji` whose placeholder glyph should be invisible.
pub(super) fn hidden_ranges(emoji: &[InlineEmoji]) -> Vec<std::ops::Range<usize>> {
    emoji.iter().filter(|e| e.ready).map(|e| e.range.clone()).collect()
}

pub(super) fn transparent() -> Hsla {
    Hsla::transparent_black()
}

// ---------------------------------------------------------------------------
// Big emoji
// ---------------------------------------------------------------------------

/// A lone emoji Telegram animates: drawn large and moving, like a sticker.
pub(super) fn big_emoji(store: &Store, message: &Message, text: &RichText) -> Option<AnyElement> {
    let animated = message.big_emoji.as_ref()?;
    // Edited into something else since.
    if text.text.chars().count() > 3 || text.text.is_empty() || message.preview.is_some() {
        return None;
    }
    source_of(store, animated)?;
    Some(sticker(store, None, &text.text, Some(animated), message.id, 112.))
}

// ---------------------------------------------------------------------------
// Message effects
// ---------------------------------------------------------------------------

/// Small icon by the time on a message sent with an effect. Clicking it
/// plays the effect again.
pub(super) fn effect_badge(store: &Store, message: &Message, color: impl Into<Hsla>) -> Option<AnyElement> {
    if message.effect_id == 0 {
        return None;
    }
    let effect = store.effects.get(&message.effect_id);
    let icon_path = effect.and_then(|e| (e.icon != 0).then(|| store.file_path(e.icon)).flatten());
    let face: AnyElement = match (icon_path, effect) {
        (Some(path), _) => img(PathBuf::from(path.as_ref())).size(px(13.)).object_fit(ObjectFit::Contain).into_any_element(),
        (None, Some(effect)) if !effect.emoji.is_empty() => {
            div().text_size(px(10.)).line_height(px(13.)).child(effect.emoji.clone()).into_any_element()
        }
        _ => icon("icons/sticker.svg", 12., color.into()).into_any_element(),
    };
    let message_id = message.id;
    Some(
        div()
            .id(ElementId::NamedInteger("effect-badge".into(), message_id as u64))
            .size(px(14.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.opacity(0.75))
            .child(face)
            .on_click(move |_, window, _| {
                replay_effect(message_id);
                window.refresh();
            })
            .into_any_element(),
    )
}

fn replay_effect(message_id: i64) {
    ENGINE.with_borrow_mut(|engine| {
        engine.effects_done.remove(&message_id);
        if let Some(play) = engine.plays.get_mut(&instance_id(("effect", message_id))) {
            play.restart(Instant::now());
        }
    });
}

/// Wrap a message bubble so its effect plays over it once, when first seen.
pub(super) fn with_effect(store: &Store, message: &Message, bubble: AnyElement) -> AnyElement {
    if message.effect_id == 0 {
        return bubble;
    }
    let Some(animated) = store.effects.get(&message.effect_id).and_then(|e| e.animation.as_ref()) else {
        return bubble;
    };
    let message_id = message.id;
    if ENGINE.with_borrow(|engine| engine.effects_done.contains(&message_id)) {
        return bubble;
    }
    let Some(source) = source_of(store, animated) else { return bubble };
    let outgoing = message.outgoing;
    let instance = instance_id(("effect", message_id));
    let anchor = canvas(
        move |bounds, window, cx| {
            // Drawn after everything else and outside the bubble, but kept
            // inside the message list.
            let mask = window.content_mask();
            let center = bounds.center();
            let side = px(EFFECT_SIZE);
            // Leans into the conversation from the bubble's outer edge.
            let x = if outgoing { bounds.origin.x + bounds.size.width - side * 0.75 } else { bounds.origin.x - side * 0.25 };
            let origin = point(x, center.y - side / 2.);
            let source = source.clone();
            let mut effect = canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    let painted = paint(&source, instance, Mode::Loops(1), bounds, None, true, window, cx);
                    if !painted.drew && painted.resting {
                        ENGINE.with_borrow_mut(|engine| engine.effects_done.insert(message_id));
                    }
                },
            )
            .w(side)
            .h(side)
            .into_any_element();
            // Laid out here, on its own, since it is drawn apart from the tree.
            effect.layout_as_root(size(AvailableSpace::Definite(side), AvailableSpace::Definite(side)), window, cx);
            window.defer_draw(effect, origin, 1, Some(mask));
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full();
    div().relative().child(bubble).child(anchor).into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effects_are_asked_for_by_id() {
        assert_eq!(effect_request(5104841245755180586), json!({"@type": "getMessageEffect", "effect_id": "5104841245755180586"}));
    }

    #[test]
    fn small_gifs_fetch_themselves_and_large_ones_wait() {
        assert_eq!(gif_fetch(0), GifFetch::WhenShown);
        assert_eq!(gif_fetch(800_000), GifFetch::WhenShown);
        assert_eq!(gif_fetch(GIF_AUTO_BYTES), GifFetch::WhenShown);
        assert_eq!(gif_fetch(GIF_AUTO_BYTES + 1), GifFetch::OnClick);
    }

    #[test]
    fn each_view_keeps_its_own_wake() {
        // Two columns with animations: each gets its repaint.
        let (a, b) = (EntityId::from(1u64), EntityId::from(2u64));
        let t0 = Instant::now();
        let mut wake = HashMap::new();
        assert!(claim_wake(&mut wake, a, t0 + BEAT));
        assert!(claim_wake(&mut wake, b, t0 + BEAT));
        // A later one for the same view rides on the pending one; an
        // earlier one replaces it.
        assert!(!claim_wake(&mut wake, a, t0 + BEAT * 2));
        assert!(claim_wake(&mut wake, a, t0));
        assert_eq!(wake.len(), 2);
    }

    #[test]
    fn repaints_share_one_beat() {
        let epoch = Instant::now();
        let a = on_beat(epoch, epoch + Duration::from_millis(10));
        let b = on_beat(epoch, epoch + Duration::from_millis(30));
        assert_eq!(a, b);
        assert_eq!(a, epoch + BEAT);
        assert_eq!(on_beat(epoch, epoch + BEAT), epoch + BEAT);
        assert!(on_beat(epoch, epoch + Duration::from_millis(40)) > b);
    }

    #[test]
    fn pictures_fit_and_center_in_their_box() {
        assert_eq!(fit_box(512., 256., 168., 168.), (168., 84.));
        let b = contain(Bounds::new(point(px(10.), px(10.)), size(px(100.), px(100.))), 200., 100.);
        assert_eq!((f32::from(b.origin.y), f32::from(b.size.height)), (35., 50.));
    }
}
