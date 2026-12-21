//! Animated pictures (stickers, custom emoji, message effects and GIFs):
//! decoding them off the UI thread, keeping their frames within a memory
//! budget, and deciding which frame shows when.
//!
//! Nothing here touches the UI: `ui::stickers` asks for frames, paints them
//! and schedules the next repaint.

mod mp4;
mod webm;

use std::{
    collections::{HashMap, VecDeque},
    path::Path,
    sync::{Arc, Condvar, Mutex, OnceLock},
    time::{Duration, Instant},
};

use gpui::RenderImage;

use super::lottie;

// ---------------------------------------------------------------------------
// Sources and decoders
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// TGS: gzip-compressed Lottie.
    Lottie,
    /// WebM with VP9 (and an alpha channel).
    Webm,
    /// MP4 ("GIFs").
    Video,
    /// A still picture (WebP, PNG, JPEG): custom emoji that don't move.
    Still,
}

/// A file to animate.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Source {
    pub path: Arc<str>,
    pub kind: Kind,
}

impl Source {
    pub fn new(path: &str, kind: Kind) -> Source {
        Source { path: path.into(), kind }
    }

    /// Whether this build can play it at all.
    pub fn supported(&self) -> bool {
        match self.kind {
            Kind::Lottie | Kind::Video | Kind::Still => true,
            Kind::Webm => webm::AVAILABLE,
        }
    }
}

/// A source drawn at one size: frames are cached per key.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub source: Source,
    /// The box the frames must fit in, in pixels.
    pub width: u32,
    pub height: u32,
}

impl Key {
    /// Frames are drawn at the size they are shown, at most at 2x, with the
    /// box rounded up a little so sizes that differ by a pixel share frames.
    pub fn new(source: Source, width: f32, height: f32, scale: f32) -> Key {
        let scale = scale.clamp(1., 2.);
        let px = |v: f32| (((v * scale).ceil() as u32).div_ceil(8) * 8).clamp(8, 1024);
        Key { source, width: px(width), height: px(height) }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    pub frames: usize,
    pub frame_time: Duration,
    /// Pixel size of every frame (fits the key's box, keeping the aspect).
    pub width: u32,
    pub height: u32,
}

/// Animations are shown at up to 30 frames a second.
pub const MAX_FPS: f32 = 30.;

/// One way of producing frames. Frames are straight-alpha BGRA, `Info`
/// sized. Sequential formats decode fastest when asked in order.
pub trait Decoder: Send {
    fn info(&self) -> Info;
    fn frame(&mut self, index: usize) -> Option<Vec<u8>>;
}

/// Fit `w` x `h` inside a box, keeping the aspect ratio.
pub fn fit_in(w: f32, h: f32, box_w: u32, box_h: u32) -> (u32, u32) {
    if w <= 0. || h <= 0. {
        return (box_w.max(1), box_h.max(1));
    }
    let scale = (box_w as f32 / w).min(box_h as f32 / h);
    (((w * scale).round() as u32).max(1), ((h * scale).round() as u32).max(1))
}

/// Every how many of the file's frames one is shown, to stay at or under 30 fps.
pub fn frame_step(fps: f32) -> usize {
    if fps <= MAX_FPS + 0.5 { 1 } else { (fps / MAX_FPS).round().max(1.) as usize }
}

struct LottieDecoder {
    animation: lottie::Animation,
    step: usize,
    info: Info,
}

impl LottieDecoder {
    fn open(bytes: &[u8], box_w: u32, box_h: u32) -> Option<LottieDecoder> {
        let animation = lottie::load(bytes)?;
        let step = frame_step(animation.frame_rate);
        let frames = ((animation.frames() / step as f32).ceil() as usize).clamp(1, 1200);
        let (width, height) = fit_in(animation.width, animation.height, box_w, box_h);
        // `load` only accepts sane frame rates; this never panics regardless.
        let frame_time = Duration::try_from_secs_f32(step as f32 / animation.frame_rate)
            .ok()
            .filter(|t| *t >= Duration::from_millis(1) && *t <= Duration::from_secs(10))?;
        Some(LottieDecoder { info: Info { frames, frame_time, width, height }, animation, step })
    }
}

impl Decoder for LottieDecoder {
    fn info(&self) -> Info {
        self.info
    }

    fn frame(&mut self, index: usize) -> Option<Vec<u8>> {
        let frame = self.animation.in_point + (index * self.step) as f32;
        let pixmap = lottie::render(&self.animation, frame, self.info.width, self.info.height)?;
        Some(premultiplied_rgba_to_bgra(pixmap.take()))
    }
}

struct StillDecoder {
    info: Info,
    bgra: Vec<u8>,
}

impl StillDecoder {
    fn open(path: &Path, box_w: u32, box_h: u32) -> Option<StillDecoder> {
        let mut picture = image::open(path).ok()?.into_rgba8();
        for px in picture.chunks_exact_mut(4) {
            px.swap(0, 2);
        }
        let (w, h) = picture.dimensions();
        let (width, height) = fit_in(w as f32, h as f32, box_w, box_h);
        let bgra = resize_bgra(picture.as_raw(), w, h, width, height);
        Some(StillDecoder { info: Info { frames: 1, frame_time: Duration::ZERO, width, height }, bgra })
    }
}

impl Decoder for StillDecoder {
    fn info(&self) -> Info {
        self.info
    }

    fn frame(&mut self, _index: usize) -> Option<Vec<u8>> {
        Some(self.bgra.clone())
    }
}

/// tiny-skia's premultiplied RGBA to the straight BGRA images use.
pub fn premultiplied_rgba_to_bgra(mut data: Vec<u8>) -> Vec<u8> {
    for px in data.chunks_exact_mut(4) {
        let a = px[3];
        let (r, g, b) = (px[0], px[1], px[2]);
        let un = |c: u8| if a == 0 { 0 } else { ((c as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8 };
        px[0] = un(b);
        px[1] = un(g);
        px[2] = un(r);
    }
    data
}

/// Shrink (or stretch) a straight-alpha BGRA picture by averaging the source
/// pixels under each target pixel. Colours are weighted by alpha so edges
/// don't darken.
pub fn resize_bgra(src: &[u8], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<u8> {
    if sw == dw && sh == dh {
        return src.to_vec();
    }
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let (fx, fy) = (sw as f32 / dw as f32, sh as f32 / dh as f32);
    for y in 0..dh {
        let y0 = (y as f32 * fy) as u32;
        let y1 = (((y + 1) as f32 * fy).ceil() as u32).clamp(y0 + 1, sh);
        for x in 0..dw {
            let x0 = (x as f32 * fx) as u32;
            let x1 = (((x + 1) as f32 * fx).ceil() as u32).clamp(x0 + 1, sw);
            let (mut b, mut g, mut r, mut a, mut n) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for sy in y0..y1 {
                let row = (sy * sw) as usize * 4;
                for sx in x0..x1 {
                    let p = &src[row + sx as usize * 4..][..4];
                    let alpha = p[3] as u32;
                    b += p[0] as u32 * alpha;
                    g += p[1] as u32 * alpha;
                    r += p[2] as u32 * alpha;
                    a += alpha;
                    n += 1;
                }
            }
            let o = ((y * dw + x) * 4) as usize;
            if a > 0 {
                out[o] = (b / a) as u8;
                out[o + 1] = (g / a) as u8;
                out[o + 2] = (r / a) as u8;
                out[o + 3] = (a / n.max(1)) as u8;
            }
        }
    }
    out
}

/// Open a decoder for a source, sized for its key.
pub fn open(key: &Key) -> Option<Box<dyn Decoder>> {
    #[cfg(test)]
    if key.source.path.as_ref() == tests::PANICS {
        panic!("a decoder bug");
    }
    let path = Path::new(key.source.path.as_ref());
    match key.source.kind {
        Kind::Lottie => {
            let bytes = std::fs::read(path).ok()?;
            Some(Box::new(LottieDecoder::open(&bytes, key.width, key.height)?))
        }
        Kind::Webm => webm::open(path, key.width, key.height),
        Kind::Still => StillDecoder::open(path, key.width, key.height).map(|d| Box::new(d) as Box<dyn Decoder>),
        Kind::Video => mp4::open(path, key.width, key.height),
    }
}

fn to_image(info: &Info, bgra: Vec<u8>) -> Option<Arc<RenderImage>> {
    let buffer = image::RgbaImage::from_raw(info.width, info.height, bgra)?;
    Some(Arc::new(RenderImage::new(smallvec::SmallVec::from_elem(image::Frame::new(buffer), 1))))
}

// ---------------------------------------------------------------------------
// Background decoding
// ---------------------------------------------------------------------------

/// Decoders kept open at once (MP4 readers hold a little system memory):
/// at least this many, more when more animations are on screen at once…
const MIN_DECODERS: usize = 12;
/// …but never more than this.
const MAX_DECODERS: usize = 48;
/// A decoder used this recently belongs to something on screen.
const RECENT: Duration = Duration::from_secs(2);
/// Queued jobs looked through for one whose decoder is already open.
const LOOKAHEAD: usize = 8;
const WORKERS: usize = 2;

pub enum Done {
    /// The file was read (or could not be: `None`).
    Opened(Key, Option<Info>),
    Frame(Key, usize, Arc<RenderImage>),
    /// The file has fewer frames than it said: only this many.
    Truncated(Key, usize),
    /// The job ended: the key may be asked again.
    Finished(Key),
}

struct Job {
    key: Key,
    from: usize,
    count: usize,
}

type Shared = Arc<Mutex<Option<Box<dyn Decoder>>>>;

/// Open decoders, least recently used first.
struct Decoders {
    open: Vec<(Key, Shared, Instant)>,
}

impl Decoders {
    fn has(&self, key: &Key) -> bool {
        self.open.iter().any(|(k, _, _)| k == key)
    }

    /// The decoder slot for `key` (new: true when it must be opened), after
    /// closing the least recently used ones beyond the limit.
    fn take(&mut self, key: &Key, now: Instant) -> (Shared, bool) {
        if let Some(ix) = self.open.iter().position(|(k, _, _)| k == key) {
            let (key, shared, _) = self.open.remove(ix);
            self.open.push((key, shared.clone(), now));
            return (shared, false);
        }
        let shared: Shared = Arc::new(Mutex::new(None));
        self.open.push((key.clone(), shared.clone(), now));
        let limit = self.limit(now);
        while self.open.len() > limit {
            self.open.remove(0);
        }
        (shared, true)
    }

    /// As many as were in use lately (what is on screen), within bounds.
    fn limit(&self, now: Instant) -> usize {
        let recent = self.open.iter().filter(|(_, _, used)| now.saturating_duration_since(*used) < RECENT).count();
        (recent + 4).clamp(MIN_DECODERS, MAX_DECODERS)
    }

    fn remove(&mut self, key: &Key) {
        self.open.retain(|(k, _, _)| k != key);
    }
}

/// The next job to run: the first one whose decoder is already open, among
/// the first few, so a reopen does not push out a decoder about to be used;
/// else the oldest.
fn pick(queue: &mut VecDeque<Job>, decoders: &Decoders) -> Option<Job> {
    let ix = queue.iter().take(LOOKAHEAD).position(|job| decoders.has(&job.key)).unwrap_or(0);
    queue.remove(ix)
}

struct Pool {
    queue: Mutex<VecDeque<Job>>,
    wake: Condvar,
    decoders: Mutex<Decoders>,
    out: async_channel::Sender<Done>,
}

static POOL: OnceLock<(Arc<Pool>, async_channel::Receiver<Done>)> = OnceLock::new();

fn pool() -> &'static (Arc<Pool>, async_channel::Receiver<Done>) {
    POOL.get_or_init(|| {
        let (out, results) = async_channel::unbounded();
        let pool = Arc::new(Pool {
            queue: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            decoders: Mutex::new(Decoders { open: Vec::new() }),
            out,
        });
        for ix in 0..WORKERS {
            let pool = pool.clone();
            std::thread::Builder::new()
                .name(format!("anim-{ix}"))
                .spawn(move || pool.run())
                .ok();
        }
        (pool, results)
    })
}

/// Results of background decoding, for the UI to pick up.
pub fn results() -> async_channel::Receiver<Done> {
    pool().1.clone()
}

/// Decode `count` frames of `key` from `from` on, in the background.
pub fn request(key: Key, from: usize, count: usize) {
    let pool = &pool().0;
    let mut queue = pool.queue.lock().unwrap_or_else(|e| e.into_inner());
    queue.push_back(Job { key, from, count });
    pool.wake.notify_one();
}

/// The UI no longer shows this key: drop its queued work and its decoder.
pub fn forget(key: &Key) {
    let Some((pool, _)) = POOL.get() else { return };
    pool.queue.lock().unwrap_or_else(|e| e.into_inner()).retain(|job| job.key != *key);
    pool.decoders.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
}

impl Pool {
    fn run(&self) {
        loop {
            let job = {
                let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    let picked = {
                        let decoders = self.decoders.lock().unwrap_or_else(|e| e.into_inner());
                        pick(&mut queue, &decoders)
                    };
                    if let Some(job) = picked {
                        break job;
                    }
                    queue = self.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
                }
            };
            self.run_job(job);
        }
    }

    /// Run one job so that nothing in it can take the thread down: a panic
    /// in a decoder (a damaged file finding a bug) marks the file as
    /// unplayable, and Objective-C objects made along the way are released
    /// when the job ends rather than piling up for the whole session.
    fn run_job(&self, job: Job) {
        let key = job.key.clone();
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            objc2::rc::autoreleasepool(|_| self.work(job));
        }));
        if ran.is_err() {
            self.decoders.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            self.out.send_blocking(Done::Opened(key.clone(), None)).ok();
            self.out.send_blocking(Done::Finished(key)).ok();
        }
    }

    fn work(&self, job: Job) {
        let (shared, fresh) = self.decoders.lock().unwrap_or_else(|e| e.into_inner()).take(&job.key, Instant::now());
        let mut slot = shared.lock().unwrap_or_else(|e| e.into_inner());
        if fresh {
            *slot = open(&job.key);
            let info = slot.as_ref().map(|d| d.info());
            self.out.send_blocking(Done::Opened(job.key.clone(), info)).ok();
        }
        if let Some(decoder) = slot.as_mut() {
            let info = decoder.info();
            for index in (job.from..job.from + job.count).map(|ix| ix % info.frames.max(1)) {
                let Some(image) = decoder.frame(index).and_then(|bgra| to_image(&info, bgra)) else {
                    self.out.send_blocking(Done::Truncated(job.key.clone(), index)).ok();
                    break;
                };
                if self.out.send_blocking(Done::Frame(job.key.clone(), index, image)).is_err() {
                    return;
                }
            }
        }
        drop(slot);
        self.out.send_blocking(Done::Finished(job.key)).ok();
    }
}

// ---------------------------------------------------------------------------
// Frame cache
// ---------------------------------------------------------------------------

/// Total size of decoded frames kept around.
pub const BUDGET: usize = 64 << 20;
/// An entry painted this recently is on screen.
const IN_USE_MS: u64 = 400;

pub struct Entry<T> {
    pub info: Option<Info>,
    pub failed: bool,
    /// A decode job is running for this key.
    pub busy: bool,
    frames: Vec<Option<T>>,
    last_used: u64,
    playhead: usize,
}

impl<T> Entry<T> {
    fn new(now: u64) -> Self {
        Entry { info: None, failed: false, busy: false, frames: Vec::new(), last_used: now, playhead: 0 }
    }

    fn frame_bytes(&self) -> usize {
        self.info.map(|i| (i.width * i.height * 4) as usize).unwrap_or(0)
    }

    fn held(&self) -> usize {
        self.frames.iter().filter(|f| f.is_some()).count()
    }

    pub fn has(&self, index: usize) -> bool {
        self.frames.get(index).is_some_and(Option::is_some)
    }
}

/// Decoded frames of everything animated, under one memory budget. `T` is
/// the frame type (images in the app, plain numbers under test); times are
/// milliseconds on any monotonic clock.
pub struct FrameCache<T> {
    entries: HashMap<Key, Entry<T>>,
    bytes: usize,
    budget: usize,
}

impl<T: Clone> FrameCache<T> {
    pub fn new(budget: usize) -> Self {
        FrameCache { entries: HashMap::new(), bytes: 0, budget }
    }

    #[cfg(test)]
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn entry(&mut self, key: &Key, now: u64) -> &mut Entry<T> {
        self.entries.entry(key.clone()).or_insert_with(|| Entry::new(now))
    }

    pub fn get_entry(&self, key: &Key) -> Option<&Entry<T>> {
        self.entries.get(key)
    }

    pub fn set_info(&mut self, key: &Key, info: Option<Info>, now: u64) {
        let entry = self.entry(key, now);
        match info {
            Some(info) => {
                entry.info = Some(info);
                entry.frames.resize_with(info.frames, || None);
            }
            None => entry.failed = true,
        }
    }

    /// The file ended early: it has only `frames` frames (none: unplayable).
    pub fn truncate(&mut self, key: &Key, frames: usize, now: u64) {
        let entry = self.entry(key, now);
        let Some(info) = entry.info.as_mut() else { return };
        if frames == 0 {
            entry.failed = true;
        }
        if frames >= info.frames {
            return;
        }
        info.frames = frames.max(1);
        let size = entry.frame_bytes();
        let dropped = entry.frames.drain(frames.max(1)..).filter(|f| f.is_some()).count();
        self.bytes -= dropped * size;
    }

    /// Mark a key as painted now, showing `playhead`.
    pub fn touch(&mut self, key: &Key, playhead: usize, now: u64) {
        if let Some(entry) = self.entries.get_mut(key) {
            entry.last_used = now;
            entry.playhead = playhead;
        }
    }

    /// The frame to paint for `index`: that one if decoded, else the closest
    /// earlier one, else any.
    pub fn frame(&self, key: &Key, index: usize) -> Option<(usize, T)> {
        let frames = &self.entries.get(key)?.frames;
        let index = index.min(frames.len().checked_sub(1)?);
        (0..=index)
            .rev()
            .chain(index + 1..frames.len())
            .find_map(|ix| frames[ix].clone().map(|frame| (ix, frame)))
    }

    /// First frame not yet decoded among the `ahead` frames from `from` on
    /// (wrapping around the loop), with how many in a row are missing.
    pub fn missing(&self, key: &Key, from: usize, ahead: usize) -> Option<(usize, usize)> {
        let entry = self.entries.get(key)?;
        let count = entry.frames.len();
        if count == 0 {
            return None;
        }
        let ahead = ahead.min(count);
        let skip = (0..ahead).find(|k| !entry.has((from + k) % count))?;
        let run = (skip..ahead).take_while(|k| !entry.has((from + k) % count)).count();
        Some(((from + skip) % count, run.max(1)))
    }

    /// Keep a decoded frame, making room if needed. Returns false when the
    /// budget is spent on frames in use and the frame was not kept.
    pub fn insert(&mut self, key: &Key, index: usize, frame: T, now: u64) -> bool {
        let Some(entry) = self.entries.get(key) else { return false };
        if index >= entry.frames.len() || entry.has(index) {
            return false;
        }
        let size = entry.frame_bytes();
        if self.bytes + size > self.budget && !self.make_room(size, key, now) {
            return false;
        }
        if let Some(entry) = self.entries.get_mut(key) {
            entry.frames[index] = Some(frame);
            self.bytes += size;
        }
        true
    }

    fn drop_frames(&mut self, key: &Key, keep: impl Fn(usize) -> bool) -> usize {
        let Some(entry) = self.entries.get_mut(key) else { return 0 };
        let size = entry.frame_bytes();
        let mut freed = 0;
        for (ix, frame) in entry.frames.iter_mut().enumerate() {
            if frame.is_some() && !keep(ix) {
                *frame = None;
                freed += size;
            }
        }
        self.bytes -= freed;
        freed
    }

    /// Free at least `need` bytes: first the frames of animations not on
    /// screen (all but their first frame, then those too), then frames of
    /// animations on screen that are far from what they show.
    fn make_room(&mut self, need: usize, for_key: &Key, now: u64) -> bool {
        let target = self.budget.saturating_sub(need);
        let mut idle: Vec<(u64, Key)> = self
            .entries
            .iter()
            .filter(|(_, e)| now.saturating_sub(e.last_used) > IN_USE_MS && e.held() > 0)
            .map(|(k, e)| (e.last_used, k.clone()))
            .collect();
        idle.sort_by_key(|(used, _)| *used);
        for (_, key) in &idle {
            if self.bytes <= target {
                return true;
            }
            self.drop_frames(key, |ix| ix == 0);
        }
        for (_, key) in &idle {
            if self.bytes <= target {
                return true;
            }
            self.drop_frames(key, |_| false);
        }
        // On screen: frames already shown this loop go first, then frames
        // well ahead of the playhead. The first frame always stays.
        let mut busy: Vec<(Key, usize, usize)> = self
            .entries
            .iter()
            .filter(|(_, e)| e.held() > 1)
            .map(|(k, e)| (k.clone(), e.playhead, e.frames.len()))
            .collect();
        // The animation asking for room gives last.
        busy.sort_by_key(|(k, _, _)| k == for_key);
        for (key, playhead, _) in &busy {
            if self.bytes <= target {
                return true;
            }
            let playhead = *playhead;
            self.drop_frames(key, move |ix| ix == 0 || ix >= playhead);
        }
        for (key, playhead, _) in &busy {
            if self.bytes <= target {
                return true;
            }
            let playhead = *playhead;
            self.drop_frames(key, move |ix| ix == 0 || (ix >= playhead && ix < playhead + 4));
        }
        self.bytes <= target
    }

    /// Forget animations not painted for `idle_ms`. Returns their keys.
    pub fn sweep(&mut self, now: u64, idle_ms: u64) -> Vec<Key> {
        let stale: Vec<Key> = self
            .entries
            .iter()
            .filter(|(_, e)| now.saturating_sub(e.last_used) > idle_ms && !e.busy)
            .map(|(k, _)| k.clone())
            .collect();
        for key in &stale {
            self.drop_frames(key, |_| false);
            self.entries.remove(key);
        }
        stale
    }
}

// ---------------------------------------------------------------------------
// Playback rules
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Play this many times, then rest on the first frame; keeps looping
    /// while the pointer is over it, and plays again when pointed at.
    Loops(u32),
    /// Rest on the first frame; play while the pointer is over it.
    OnHover,
    /// Loop for as long as it is shown.
    Forever,
}

/// Where one shown animation is in its playback.
#[derive(Clone, Copy, Debug)]
pub struct Play {
    /// When the current run started; `None` while resting.
    start: Option<Instant>,
    /// Runs to play before resting (0: no limit).
    limit: u32,
    hovered: bool,
    pub last_seen: Instant,
}

impl Play {
    pub fn new(mode: Mode, now: Instant) -> Play {
        let (start, limit) = match mode {
            Mode::Loops(n) => (Some(now), n.max(1)),
            Mode::OnHover => (None, 1),
            Mode::Forever => (Some(now), 0),
        };
        Play { start, limit, hovered: false, last_seen: now }
    }

    /// The frame to show at `now`, and when the next one is due (`None`
    /// when resting: nothing to repaint).
    pub fn frame(&mut self, now: Instant, frames: usize, frame_time: Duration) -> (usize, Option<Instant>) {
        let Some(start) = self.start else { return (0, None) };
        if frames <= 1 || frame_time.is_zero() {
            return (0, None);
        }
        let elapsed = now.saturating_duration_since(start);
        let step = (elapsed.as_nanos() / frame_time.as_nanos()) as u64;
        let run = step / frames as u64;
        if self.limit > 0 && run >= self.limit as u64 && !self.hovered {
            self.start = None;
            return (0, None);
        }
        let index = (step % frames as u64) as usize;
        let next = start + frame_time * (step as u32 + 1);
        (index, Some(next))
    }

    /// The pointer moved onto or off the animation. Returns whether the
    /// picture may change because of it.
    pub fn hover(&mut self, hovered: bool, now: Instant, frames: usize, frame_time: Duration) -> bool {
        if hovered == self.hovered {
            return false;
        }
        self.hovered = hovered;
        if hovered {
            if self.start.is_none() {
                self.start = Some(now);
                self.limit = 1;
            }
            return true;
        }
        // Leaving: finish the run under way, then rest.
        if let (Some(start), true) = (self.start, self.limit > 0) {
            if frames > 0 && !frame_time.is_zero() {
                let step = now.saturating_duration_since(start).as_nanos() / frame_time.as_nanos();
                self.limit = self.limit.max((step / frames as u128) as u32 + 1);
            }
        }
        false
    }

    pub fn resting(&self) -> bool {
        self.start.is_none()
    }

    /// Play again from the start (a click on a message effect, say).
    pub fn restart(&mut self, now: Instant) {
        self.start = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A path whose decoder panics, standing in for a decoder bug.
    pub const PANICS: &str = "/test/panics.tgs";

    #[test]
    fn a_panicking_decoder_does_not_take_its_worker_down() {
        let (out, results) = async_channel::unbounded();
        let pool = Pool { queue: Mutex::new(VecDeque::new()), wake: Condvar::new(), decoders: Mutex::new(Decoders { open: Vec::new() }), out };
        let bad = Key { source: Source::new(PANICS, Kind::Lottie), width: 8, height: 8 };
        pool.run_job(Job { key: bad.clone(), from: 0, count: 3 });
        // Reported as unplayable, and finished so it may be asked again.
        assert!(matches!(results.try_recv(), Ok(Done::Opened(k, None)) if k == bad));
        assert!(matches!(results.try_recv(), Ok(Done::Finished(k)) if k == bad));
        assert!(!pool.decoders.lock().unwrap().has(&bad));
        // The same worker carries on with the next file.
        let json = br#"{"w":10,"h":10,"ip":0,"op":4,"fr":30,"layers":[]}"#;
        let path = std::env::temp_dir().join(format!("hotline-anim-test-{}.json", std::process::id()));
        std::fs::write(&path, json).unwrap();
        let good = Key { source: Source::new(path.to_str().unwrap(), Kind::Lottie), width: 8, height: 8 };
        pool.run_job(Job { key: good.clone(), from: 0, count: 2 });
        assert!(matches!(results.try_recv(), Ok(Done::Opened(_, Some(_)))));
        assert!(matches!(results.try_recv(), Ok(Done::Frame(_, 0, _))));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn hostile_frame_rates_and_lengths_are_refused() {
        for (fr, op) in [("1e-30", "10"), ("0", "10"), ("-5", "10"), ("1e30", "10"), ("30", "1e30"), ("1e-7", "1e-6")] {
            let json = format!(r#"{{"w":10,"h":10,"ip":0,"op":{op},"fr":{fr},"layers":[]}}"#);
            assert!(LottieDecoder::open(json.as_bytes(), 8, 8).is_none(), "fr {fr} op {op}");
        }
    }

    #[test]
    fn damaged_stickers_fail_without_panicking() {
        let json = crate::demo_ext::stickers::star_lottie().to_string();
        let tgs = crate::demo_ext::stickers::tgs(&crate::demo_ext::stickers::star_lottie());
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let hostile = ["1e-30", "1e30", "-1", "0", "4096", "99999999", "[]", "{}", "null", "\"x\"", "[1e38,1e38]"];
        let try_open = |bytes: &[u8]| {
            if let Some(mut decoder) = LottieDecoder::open(bytes, 32, 32) {
                let frames = decoder.info().frames;
                for index in [0, 1, frames / 2, frames.saturating_sub(1)] {
                    let _ = decoder.frame(index);
                }
            }
        };
        for round in 0..400 {
            match round % 4 {
                // A compressed file cut short or with bytes changed.
                0 => try_open(&tgs[..next() as usize % tgs.len()]),
                1 => {
                    let mut bytes = tgs.clone();
                    let at = next() as usize % bytes.len();
                    bytes[at] ^= 1 << (next() % 8);
                    try_open(&bytes);
                }
                // A number in the JSON swapped for something hostile.
                _ => {
                    let digits: Vec<usize> = json.match_indices(|c: char| c.is_ascii_digit()).map(|(at, _)| at).collect();
                    let at = digits[next() as usize % digits.len()];
                    let end = json[at..].find(|c: char| !c.is_ascii_digit() && c != '.').map_or(json.len(), |n| at + n);
                    let mutated = format!("{}{}{}", &json[..at], hostile[next() as usize % hostile.len()], &json[end..]);
                    try_open(mutated.as_bytes());
                }
            }
        }
    }

    fn key(name: &str) -> Key {
        Key { source: Source::new(name, Kind::Lottie), width: 10, height: 10 }
    }

    fn info(frames: usize) -> Info {
        // 400 bytes a frame.
        Info { frames, frame_time: Duration::from_millis(33), width: 10, height: 10 }
    }

    #[test]
    fn keys_round_sizes_and_cap_the_scale() {
        let source = Source::new("/a.tgs", Kind::Lottie);
        let a = Key::new(source.clone(), 160., 160., 2.);
        assert_eq!((a.width, a.height), (320, 320));
        // A pixel off still shares frames; 3x screens draw at 2x.
        assert_eq!(Key::new(source.clone(), 159.5, 160., 3.), a);
        assert_eq!(Key::new(source, 20., 20., 1.).width, 24);
        assert_eq!(fit_in(512., 256., 100, 100), (100, 50));
        assert_eq!(frame_step(60.), 2);
        assert_eq!(frame_step(30.), 1);
        assert_eq!(frame_step(25.), 1);
    }

    #[test]
    fn cache_keeps_frames_within_budget_and_evicts_idle_ones_first() {
        let mut cache: FrameCache<u32> = FrameCache::new(4000);
        let (a, b) = (key("a"), key("b"));
        cache.set_info(&a, Some(info(10)), 0);
        cache.set_info(&b, Some(info(10)), 0);
        for ix in 0..10 {
            assert!(cache.insert(&a, ix, ix as u32, 0));
        }
        assert_eq!(cache.bytes(), 4000);
        // Later, only b is on screen: a gives up all but its first frame.
        cache.touch(&b, 0, 1000);
        assert!(cache.insert(&b, 0, 100, 1000));
        assert!(cache.get_entry(&a).unwrap().has(0));
        assert!(!cache.get_entry(&a).unwrap().has(5));
        assert!(cache.bytes() <= 4000);
        // Asking for a missing frame falls back to the nearest earlier one.
        assert_eq!(cache.frame(&a, 7), Some((0, 0)));
        assert_eq!(cache.missing(&b, 0, 4), Some((1, 3)));
        assert_eq!(cache.missing(&b, 9, 3), Some((9, 1)));
    }

    #[test]
    fn frames_on_screen_go_from_behind_the_playhead() {
        let mut cache: FrameCache<u32> = FrameCache::new(2000);
        let a = key("a");
        cache.set_info(&a, Some(info(10)), 0);
        for ix in 0..5 {
            assert!(cache.insert(&a, ix, ix as u32, 0));
        }
        cache.touch(&a, 3, 10);
        // Frame 5 needs room: 1 and 2 (already shown) are dropped, 0 stays.
        assert!(cache.insert(&a, 5, 5, 10));
        let entry = cache.get_entry(&a).unwrap();
        assert!(entry.has(0) && entry.has(3) && entry.has(4) && entry.has(5));
        assert!(!entry.has(1));
        // A file shorter than it claimed.
        cache.truncate(&a, 4, 10);
        assert_eq!(cache.get_entry(&a).unwrap().info.unwrap().frames, 4);
        assert!(!cache.get_entry(&a).unwrap().has(5));
        // Frames 0 and 3 are left.
        assert_eq!(cache.bytes(), 2 * 400);
        // Idle long enough: forgotten entirely.
        assert_eq!(cache.sweep(10_000, 5000), vec![a.clone()]);
        assert_eq!(cache.bytes(), 0);
        assert!(cache.get_entry(&a).is_none());
    }

    #[test]
    fn stickers_loop_a_few_times_then_rest_unless_pointed_at() {
        let t0 = Instant::now();
        let ft = Duration::from_millis(100);
        let mut play = Play::new(Mode::Loops(2), t0);
        assert_eq!(play.frame(t0, 10, ft), (0, Some(t0 + ft)));
        assert_eq!(play.frame(t0 + Duration::from_millis(1250), 10, ft).0, 2);
        // Two runs of a second each, then rest on the first frame.
        assert_eq!(play.frame(t0 + Duration::from_millis(2050), 10, ft), (0, None));
        assert!(play.resting());
        // Pointing at it plays it again, and it keeps going while pointed at.
        let t1 = t0 + Duration::from_secs(5);
        assert!(play.hover(true, t1, 10, ft));
        assert_eq!(play.frame(t1 + Duration::from_millis(3450), 10, ft).0, 4);
        // Leaving finishes the run under way.
        play.hover(false, t1 + Duration::from_millis(3450), 10, ft);
        assert_eq!(play.frame(t1 + Duration::from_millis(3950), 10, ft).0, 9);
        assert_eq!(play.frame(t1 + Duration::from_millis(4050), 10, ft), (0, None));
    }

    #[test]
    fn hover_only_and_forever_modes() {
        let t0 = Instant::now();
        let ft = Duration::from_millis(50);
        let mut cell = Play::new(Mode::OnHover, t0);
        assert_eq!(cell.frame(t0 + Duration::from_secs(1), 20, ft), (0, None));
        cell.hover(true, t0 + Duration::from_secs(1), 20, ft);
        assert_eq!(cell.frame(t0 + Duration::from_millis(1100), 20, ft).0, 2);
        let mut gif = Play::new(Mode::Forever, t0);
        assert_eq!(gif.frame(t0 + Duration::from_secs(100) + Duration::from_millis(60), 20, ft).0, 1);
        // A still picture never asks for a repaint.
        assert_eq!(Play::new(Mode::Forever, t0).frame(t0, 1, ft), (0, None));
    }

    #[test]
    fn pixels_convert_and_shrink() {
        // Half-transparent red, premultiplied.
        assert_eq!(premultiplied_rgba_to_bgra(vec![128, 0, 0, 128]), vec![0, 0, 255, 128]);
        // 2x2 → 1x1: a transparent pixel doesn't darken the colour.
        let src = [0, 0, 200, 255, 0, 0, 200, 255, 0, 0, 0, 0, 0, 0, 200, 255];
        assert_eq!(resize_bgra(&src, 2, 2, 1, 1), vec![0, 0, 200, 191]);
    }

    #[test]
    fn lottie_decoder_caps_the_frame_rate() {
        let json = br#"{"w":100,"h":50,"ip":0,"op":180,"fr":60,"layers":[]}"#;
        let mut decoder = LottieDecoder::open(json, 64, 64).unwrap();
        let info = decoder.info();
        assert_eq!((info.frames, info.width, info.height), (90, 64, 32));
        assert_eq!(info.frame_time, Duration::from_secs_f32(2. / 60.));
        assert_eq!(decoder.frame(3).map(|f| f.len()), Some(64 * 32 * 4));
    }
}
