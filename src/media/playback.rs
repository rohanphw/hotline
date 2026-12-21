//! Playing voice messages and music.
//!
//! One [`Player`] plays one track at a time: mono for voice messages,
//! stereo for music. Three threads are involved, none
//! of them the UI's:
//!
//! * a decoder thread per track, which keeps a window of decoded audio
//!   around the play position: it decodes up to [`AHEAD`] past it, then
//!   waits for playback to catch up, and drops audio more than [`BEHIND`]
//!   before it. A jump outside the window starts a new decoder there. So a
//!   track of any length holds at most about 38 s of samples: 7.3 MB for
//!   stereo, 3.6 MB for a voice message (less when the file is shorter);
//! * the output thread, which owns the system audio stream. The stream only
//!   exists while something is playing, so an idle app holds no audio device;
//! * the system's audio callback, which calls [`Shared::render`] to turn the
//!   decoded samples into output: speed change, then conversion to whatever
//!   rate the device runs at.
//!
//! The UI thread only flips flags and reads the position.

pub mod decode;
pub mod loader;
pub mod movie;
pub mod nowplaying;
pub mod stream;
pub mod video;

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

/// Everything is decoded to this rate (Opus's own).
pub const RATE: u32 = 48_000;

/// Decoded audio kept ahead of the play position, in seconds.
pub const AHEAD: usize = 30;
/// Decoded audio kept behind it, for short jumps back.
pub const BEHIND: usize = 5;
/// Audio behind the play position beyond [`BEHIND`] that may pile up before
/// it is dropped (so it is dropped a stretch at a time).
const SLACK: usize = 2;
/// How often a decoder with nothing to do looks again.
const IDLE: std::time::Duration = std::time::Duration::from_millis(25);

/// Speeds offered, in the order the button cycles through them.
pub const SPEEDS: [f32; 3] = [1., 1.5, 2.];

/// The speed after `speed` in the cycle.
pub fn next_speed(speed: f32) -> f32 {
    let at = SPEEDS.iter().position(|s| (s - speed).abs() < 0.01).unwrap_or(0);
    SPEEDS[(at + 1) % SPEEDS.len()]
}

// Faster playback keeps the pitch: the audio is cut into short overlapping
// pieces which are laid down closer together, each nudged to where it lines
// up best with the one before (WSOLA).
/// Output produced per piece.
const HOP: usize = 960;
/// Length of the crossfade between pieces.
const OVERLAP: usize = 480;
/// How far a piece may be nudged either way.
const SEARCH: usize = 480;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// Nothing loaded.
    Idle,
    Playing,
    Paused,
    /// Played to the end.
    Finished,
    /// The file could not be decoded, or there is no audio output.
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub status: Status,
    /// Seconds into the track.
    pub position: f64,
    /// Length of the track in seconds (0 until known).
    pub duration: f64,
}

/// Positions and lengths are counted in frames: one sample per channel,
/// from the start of the track.
struct Track {
    /// 1 (voice) or 2 (music, interleaved left/right).
    channels: usize,
    /// The decoded window: frames from `base` on, interleaved.
    samples: VecDeque<i16>,
    /// Frame number of the first frame held.
    base: usize,
    /// Length in frames once decoding finishes, when the file says so up front.
    expected: usize,
    /// The decoder has reached the end of the file.
    complete: bool,
    /// Frames decoded ahead of the cursor before the decoder waits.
    ahead: usize,
    /// Frames kept behind the cursor.
    behind: usize,
    /// Next frame to play.
    cursor: usize,
    /// Start of the piece after the one last laid down, for lining up the next.
    tail: Option<usize>,
    /// Speed-adjusted audio waiting to go out, left and right.
    queue: VecDeque<[f32; 2]>,
    /// How far between queue[0] and queue[1] the next output frame falls.
    phase: f64,
}

impl Track {
    fn empty() -> Self {
        Track::with_channels(1)
    }

    fn with_channels(channels: usize) -> Self {
        Track {
            channels: channels.clamp(1, 2),
            samples: VecDeque::new(),
            base: 0,
            expected: 0,
            complete: true,
            ahead: AHEAD * RATE as usize,
            behind: BEHIND * RATE as usize,
            cursor: 0,
            tail: None,
            queue: VecDeque::new(),
            phase: 0.,
        }
    }

    /// Frame number just past the last one decoded.
    fn decoded(&self) -> usize {
        self.base + self.samples.len() / self.channels
    }

    /// Whether `frame` can be played from what is held (or is on its way:
    /// at the decoder's edge, or just past it while it is still running).
    fn holds(&self, frame: usize) -> bool {
        let soon = if self.complete { 0 } else { RATE as usize * 3 };
        frame >= self.base && frame <= self.decoded() + soon
    }

    /// Room for another `frames` without going past the window ahead.
    fn has_room(&self) -> bool {
        self.decoded() < self.cursor + self.ahead
    }

    /// Drop audio well behind the cursor (and behind the piece being
    /// crossfaded from, which may lag it).
    fn trim(&mut self) {
        let keep_from = self.cursor.min(self.tail.unwrap_or(usize::MAX)).saturating_sub(self.behind);
        if keep_from > self.base + SLACK * RATE as usize {
            let drop = (keep_from - self.base).min(self.samples.len() / self.channels);
            self.samples.drain(..drop * self.channels);
            self.base += drop;
        }
    }

    /// Start the window afresh at `frame` (a new decoder fills it).
    fn restart_at(&mut self, frame: usize) {
        self.samples.clear();
        self.base = frame;
        self.complete = false;
        self.jump(frame);
    }

    /// Room for the whole window up front, so the buffer is not moved while
    /// it is being played.
    fn reserve(&mut self) {
        let window = self.ahead + self.behind + SLACK * RATE as usize + RATE as usize;
        let wanted = if self.expected > 0 { self.expected.saturating_sub(self.base).min(window) } else { window };
        self.samples.reserve_exact((wanted * self.channels).saturating_sub(self.samples.len()));
    }

    fn length(&self) -> usize {
        if self.complete { self.decoded() } else { self.expected.max(self.decoded()) }
    }

    fn jump(&mut self, frame: usize) {
        let length = self.length();
        self.cursor = if self.complete || self.expected > 0 { frame.min(length) } else { frame };
        self.tail = None;
        self.queue.clear();
        self.phase = 0.;
    }

    /// Frame `at` as left and right levels (a mono frame on both sides).
    fn frame(&self, at: usize) -> [f32; 2] {
        let level = |s: i16| s as f32 / 32768.;
        let at = at - self.base;
        if self.channels == 1 {
            let value = level(self.samples[at]);
            [value, value]
        } else {
            [level(self.samples[at * 2]), level(self.samples[at * 2 + 1])]
        }
    }

    fn queue_frames(&mut self, from: usize, to: usize) {
        for at in from..to {
            let frame = self.frame(at);
            self.queue.push_back(frame);
        }
    }

    /// Queue the next stretch of audio. False when there is nothing to add:
    /// the decoder hasn't got that far yet, or the track is over.
    fn refill(&mut self, speed: f32) -> bool {
        let available = self.decoded();
        if (speed - 1.).abs() < 0.01 {
            self.tail = None;
            let end = (self.cursor + HOP).min(available);
            if end <= self.cursor {
                return false;
            }
            self.queue_frames(self.cursor, end);
            self.cursor = end;
            return true;
        }

        let advance = (HOP as f32 * speed).round() as usize;
        // A piece and the audio after it (the next crossfade's other half)
        // must be decoded, wherever the search puts it.
        if self.cursor + SEARCH + HOP + OVERLAP > available {
            if !self.complete {
                return false;
            }
            // The last few milliseconds go out as they are.
            if self.cursor >= available {
                return false;
            }
            self.queue_frames(self.cursor, available);
            self.cursor = available;
            self.tail = None;
            return true;
        }
        let start = match self.tail {
            None => self.cursor,
            Some(tail) => {
                let start = best_match(&self.samples, self.base, self.channels, tail, self.cursor);
                for i in 0..OVERLAP {
                    let t = i as f32 / OVERLAP as f32;
                    let (from, to) = (self.frame(tail + i), self.frame(start + i));
                    self.queue.push_back([from[0] * (1. - t) + to[0] * t, from[1] * (1. - t) + to[1] * t]);
                }
                start
            }
        };
        let skip = if self.tail.is_some() { OVERLAP } else { 0 };
        self.queue_frames(start + skip, start + HOP);
        self.tail = Some(start + HOP);
        self.cursor += advance;
        true
    }
}

/// Where near `around` the audio best continues what starts at `tail`
/// (frames of `channels` interleaved samples from frame `base` on; judged on
/// their sum).
fn best_match(samples: &VecDeque<i16>, base: usize, channels: usize, tail: usize, around: usize) -> usize {
    let from = around.saturating_sub(SEARCH).max(base);
    let to = around + SEARCH;
    let mid = |frame: usize| -> f32 {
        let at = (frame - base) * channels;
        (0..channels).map(|c| samples[at + c] as f32).sum()
    };
    // The candidates overlap heavily. Mix each frame once so the search
    // fits in the audio callback, without allocating on the audio thread.
    let mut reference = [0.; OVERLAP / 2];
    for (i, sample) in reference.iter_mut().enumerate() {
        *sample = mid(tail + 2 * i);
    }
    let mut window = [0.; 2 * SEARCH + OVERLAP];
    for (i, sample) in window[..to - from + OVERLAP].iter_mut().enumerate() {
        *sample = mid(from + i);
    }
    let mut best = (f32::MIN, around);
    for start in from..=to {
        let (mut dot, mut energy) = (0f32, 1f32);
        // Every other frame is plenty to judge alignment.
        let mut i = 0;
        while i < reference.len() {
            let b = window[start - from + 2 * i];
            dot += reference[i] * b;
            energy += b * b;
            i += 1;
        }
        let score = dot / energy.sqrt();
        if score > best.0 {
            best = (score, start);
        }
    }
    best.1
}

/// State shared between the UI, the decoder and the audio callback.
pub struct Shared {
    track: Mutex<Track>,
    /// Which load the track belongs to; a decoder for an older one stops.
    generation: AtomicU64,
    playing: AtomicBool,
    finished: AtomicBool,
    failed: AtomicBool,
    loaded: AtomicBool,
    speed: AtomicU32,
    volume: AtomicU32,
    /// Mirror of the track's cursor, readable without the lock.
    position: AtomicU64,
    /// Frames handed to the audio device since the stream was opened.
    frames_out: AtomicU64,
}

impl Shared {
    fn new() -> Self {
        Shared {
            track: Mutex::new(Track::empty()),
            generation: AtomicU64::new(0),
            playing: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            loaded: AtomicBool::new(false),
            speed: AtomicU32::new(1f32.to_bits()),
            volume: AtomicU32::new(1f32.to_bits()),
            position: AtomicU64::new(0),
            frames_out: AtomicU64::new(0),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Track> {
        // A panic elsewhere must not silence playback for good.
        self.track.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn speed(&self) -> f32 {
        f32::from_bits(self.speed.load(Ordering::Relaxed))
    }

    /// Fill `out` (interleaved, `channels` per frame, `rate` Hz) with the
    /// next audio. Called by the system on its audio thread.
    pub fn render(&self, out: &mut [f32], channels: usize, rate: u32) {
        out.fill(0.);
        self.frames_out.fetch_add((out.len() / channels.max(1)) as u64, Ordering::Relaxed);
        if !self.playing.load(Ordering::Relaxed) {
            return;
        }
        let speed = self.speed();
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let step = RATE as f64 / rate.max(1) as f64;
        let mut track = self.lock();
        let mut starved = false;
        for frame in out.chunks_mut(channels.max(1)) {
            while track.queue.len() < 2 {
                if !track.refill(speed) {
                    starved = true;
                    break;
                }
            }
            if starved {
                break;
            }
            let t = track.phase as f32;
            let (a, b) = (track.queue[0], track.queue[1]);
            let left = (a[0] * (1. - t) + b[0] * t) * volume;
            let right = (a[1] * (1. - t) + b[1] * t) * volume;
            match frame {
                [only] => *only = (left + right) / 2.,
                // Extra speakers (surround) stay quiet.
                [l, r, ..] => {
                    *l = left;
                    *r = right;
                }
                [] => {}
            }
            track.phase += step;
            while track.phase >= 1. && !track.queue.is_empty() {
                track.queue.pop_front();
                track.phase -= 1.;
            }
        }
        self.position.store(track.cursor as u64, Ordering::Relaxed);
        // Out of audio with the decoder done: that was the end.
        if starved && track.complete && track.cursor >= track.decoded() {
            self.playing.store(false, Ordering::Relaxed);
            self.finished.store(true, Ordering::Relaxed);
        }
    }
}

enum Command {
    /// Make sure the output stream is running.
    Start,
    /// Let go of the audio device.
    Halt,
    /// The device went away or changed: open the current one.
    Reopen,
    /// The player is gone.
    Quit,
}

/// Handle to the playback engine. Cheap calls only; safe on the UI thread.
pub struct Player {
    shared: Arc<Shared>,
    output: Option<mpsc::Sender<Command>>,
    /// The file playing and its channels, for decoding from elsewhere in it.
    source: Option<(PathBuf, usize)>,
    /// Frames kept ahead of and behind the play position.
    window: (usize, usize),
}

impl Player {
    pub fn new() -> Self {
        Player { shared: Arc::new(Shared::new()), output: None, source: None, window: (AHEAD * RATE as usize, BEHIND * RATE as usize) }
    }

    fn command(&mut self, command: Command) {
        if self.output.is_none() {
            // Nothing to stop if nothing was ever started.
            if matches!(command, Command::Halt) {
                return;
            }
            let (tx, rx) = mpsc::channel();
            let shared = self.shared.clone();
            let wake = tx.clone();
            std::thread::Builder::new()
                .name("audio-output".into())
                .spawn(move || output_thread(rx, wake, shared))
                .ok();
            self.output = Some(tx);
        }
        if let Some(output) = &self.output {
            output.send(command).ok();
        }
    }

    /// Start playing a file from `from` seconds in, in mono. Decoding
    /// happens on its own thread; this returns at once.
    pub fn load(&mut self, path: PathBuf, from: f64) {
        self.load_with(path, from, 1);
    }

    /// Start playing a piece of music (in stereo) from `from` seconds in.
    pub fn load_music(&mut self, path: PathBuf, from: f64) {
        self.load_with(path, from, 2);
    }

    fn load_with(&mut self, path: PathBuf, from: f64, channels: usize) {
        let shared = &self.shared;
        let start = (from.max(0.) * RATE as f64) as usize;
        {
            let mut track = shared.lock();
            *track = Track::with_channels(channels);
            (track.ahead, track.behind) = self.window;
            track.restart_at(start);
        }
        shared.finished.store(false, Ordering::Relaxed);
        shared.failed.store(false, Ordering::Relaxed);
        shared.loaded.store(true, Ordering::Relaxed);
        shared.position.store(start as u64, Ordering::Relaxed);
        shared.playing.store(true, Ordering::Relaxed);
        self.source = Some((path, channels));
        if self.start_decoder(None) {
            self.command(Command::Start);
        }
    }

    /// Start a decoder filling the track's window from where it starts.
    /// `expected` is the track's length when already known. False when no
    /// thread could be started.
    fn start_decoder(&mut self, expected: Option<usize>) -> bool {
        let Some((path, channels)) = self.source.clone() else { return false };
        let generation = self.shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new().name("audio-decode".into()).spawn(move || {
            let current = || shared.generation.load(Ordering::SeqCst) == generation;
            let expected = expected.unwrap_or_else(|| decode::total_samples(&path).unwrap_or(0) as usize);
            let from = {
                let mut track = shared.lock();
                if !current() {
                    return;
                }
                track.expected = expected;
                if expected > 0 && track.base > expected {
                    // Asked to start past the end.
                    track.restart_at(expected);
                }
                track.reserve();
                track.base
            };
            let result = decode::decode_from(&path, channels, from as u64, &mut |chunk| {
                // A quarter second at a time, so the window never runs far over.
                for piece in chunk.chunks(RATE as usize / 4 * channels) {
                    loop {
                        let mut track = shared.lock();
                        if !current() {
                            return false;
                        }
                        track.trim();
                        if track.has_room() {
                            track.samples.extend(piece);
                            break;
                        }
                        // Far enough ahead: wait for playback to catch up.
                        drop(track);
                        std::thread::sleep(IDLE);
                    }
                }
                true
            });
            let mut track = shared.lock();
            if !current() {
                return;
            }
            track.complete = true;
            if result.is_err() && track.samples.is_empty() && track.base == 0 {
                shared.playing.store(false, Ordering::Relaxed);
                shared.failed.store(true, Ordering::Relaxed);
            }
        });
        if spawned.is_err() {
            self.shared.playing.store(false, Ordering::Relaxed);
            self.shared.failed.store(true, Ordering::Relaxed);
            return false;
        }
        true
    }

    /// Move to `frame`: within the decoded window that is just a jump;
    /// elsewhere the window starts again there with a new decoder.
    fn go_to(&mut self, frame: usize) {
        let restart = {
            let mut track = self.shared.lock();
            if track.holds(frame) || track.complete && track.base == 0 {
                track.jump(frame);
                None
            } else {
                let target = if track.expected > 0 { frame.min(track.expected) } else { frame };
                track.restart_at(target);
                Some(track.expected)
            }
        };
        if let Some(expected) = restart {
            self.start_decoder((expected > 0).then_some(expected));
        }
        self.shared.position.store(self.shared.lock().cursor as u64, Ordering::Relaxed);
    }

    pub fn play(&mut self) {
        if !self.shared.loaded.load(Ordering::Relaxed) || self.shared.failed.load(Ordering::Relaxed) {
            return;
        }
        // Playing again after the end starts over.
        if self.shared.finished.swap(false, Ordering::Relaxed) {
            self.go_to(0);
        }
        self.shared.playing.store(true, Ordering::Relaxed);
        self.command(Command::Start);
    }

    pub fn pause(&mut self) {
        self.shared.playing.store(false, Ordering::Relaxed);
        self.command(Command::Halt);
    }

    /// Jump to `seconds` into the track.
    pub fn seek(&mut self, seconds: f64) {
        self.go_to((seconds.max(0.) * RATE as f64) as usize);
        let track = self.shared.lock();
        // Seeking back from the end makes the track playable again.
        if track.cursor < track.length() {
            self.shared.finished.store(false, Ordering::Relaxed);
        }
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.shared.speed.store(speed.clamp(0.5, 2.).to_bits(), Ordering::Relaxed);
    }

    pub fn speed(&self) -> f32 {
        self.shared.speed()
    }

    #[cfg(test)]
    fn set_volume(&mut self, volume: f32) {
        self.shared.volume.store(volume.to_bits(), Ordering::Relaxed);
    }

    /// Stop and forget the track, and release the audio device.
    pub fn stop(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.playing.store(false, Ordering::Relaxed);
        self.shared.finished.store(false, Ordering::Relaxed);
        self.shared.failed.store(false, Ordering::Relaxed);
        self.shared.loaded.store(false, Ordering::Relaxed);
        self.shared.position.store(0, Ordering::Relaxed);
        *self.shared.lock() = Track::empty();
        self.source = None;
        self.command(Command::Halt);
    }

    pub fn snapshot(&self) -> Snapshot {
        let shared = &self.shared;
        let status = if shared.failed.load(Ordering::Relaxed) {
            Status::Failed
        } else if shared.finished.load(Ordering::Relaxed) {
            Status::Finished
        } else if shared.playing.load(Ordering::Relaxed) {
            Status::Playing
        } else if shared.loaded.load(Ordering::Relaxed) {
            Status::Paused
        } else {
            Status::Idle
        };
        let length = shared.lock().length();
        Snapshot {
            status,
            position: shared.position.load(Ordering::Relaxed) as f64 / RATE as f64,
            duration: length as f64 / RATE as f64,
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        // Ends the decoder and the output thread.
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.playing.store(false, Ordering::Relaxed);
        if let Some(output) = &self.output {
            output.send(Command::Quit).ok();
        }
    }
}

/// Owns the audio stream, which must stay on the thread that made it.
fn output_thread(commands: mpsc::Receiver<Command>, wake: mpsc::Sender<Command>, shared: Arc<Shared>) {
    let mut stream: Option<cpal::Stream> = None;
    while let Ok(command) = commands.recv() {
        match command {
            Command::Start => {}
            Command::Halt => {
                stream = None;
                continue;
            }
            Command::Reopen => stream = None,
            Command::Quit => break,
        }
        if stream.is_some() || !shared.playing.load(Ordering::Relaxed) {
            continue;
        }
        stream = open_stream(&shared, &wake);
        if stream.is_none() {
            shared.playing.store(false, Ordering::Relaxed);
            shared.failed.store(true, Ordering::Relaxed);
        }
    }
}

fn open_stream(shared: &Arc<Shared>, wake: &mpsc::Sender<Command>) -> Option<cpal::Stream> {
    let device = cpal::default_host().default_output_device()?;
    // The device's own format: asking for another rate would retune the
    // whole system's output.
    let supported = device.default_output_config().ok()?;
    if supported.sample_format() != cpal::SampleFormat::F32 {
        return None;
    }
    let config: cpal::StreamConfig = supported.into();
    let (channels, rate) = (config.channels as usize, config.sample_rate);
    let source = shared.clone();
    let wake = Mutex::new(wake.clone());
    shared.frames_out.store(0, Ordering::Relaxed);
    let stream = device
        .build_output_stream(
            config,
            move |out: &mut [f32], _: &cpal::OutputCallbackInfo| source.render(out, channels, rate),
            move |_error| {
                // Headphones unplugged, output switched: follow the default device.
                if let Ok(wake) = wake.lock() {
                    wake.send(Command::Reopen).ok();
                }
            },
            None,
        )
        .ok()?;
    stream.play().ok()?;
    Some(stream)
}

/// Fraction of the way through, for progress displays.
pub fn fraction(position: f64, duration: f64) -> f32 {
    if duration <= 0. { 0. } else { (position / duration).clamp(0., 1.) as f32 }
}

/// Seconds into a track of `duration` for a click at `x` on a bar that
/// starts at `left` and is `width` wide.
pub fn seek_target(x: f32, left: f32, width: f32, duration: f64) -> f64 {
    if width <= 0. {
        return 0.;
    }
    ((x - left) / width).clamp(0., 1.) as f64 * duration
}

#[cfg(test)]
mod tests {
    use super::*;

    fn demo(name: &str) -> PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo").join(name)
    }

    /// A player with `samples` loaded, playing, and no audio device involved.
    fn loaded(samples: Vec<i16>) -> Player {
        let mut player = Player::new();
        {
            let mut track = player.shared.lock();
            track.expected = samples.len();
            track.samples = samples.into();
            track.complete = true;
        }
        player.shared.loaded.store(true, Ordering::Relaxed);
        player.shared.playing.store(true, Ordering::Relaxed);
        // No audio device: the tests pull the audio themselves.
        player.output = Some(mpsc::channel().0);
        player
    }

    fn sine(hz: f32, seconds: f32) -> Vec<i16> {
        (0..(seconds * RATE as f32) as usize)
            .map(|i| ((i as f32 * hz * std::f32::consts::TAU / RATE as f32).sin() * 12_000.) as i16)
            .collect()
    }

    /// Render `seconds` of mono output at `rate`.
    fn render(player: &Player, seconds: f32, rate: u32) -> Vec<f32> {
        let mut out = Vec::new();
        let mut block = vec![0f32; 512];
        let mut left = (seconds * rate as f32) as usize;
        while left > 0 {
            let n = left.min(block.len());
            player.shared.render(&mut block[..n], 1, rate);
            out.extend_from_slice(&block[..n]);
            left -= n;
        }
        out
    }

    fn crossings(samples: &[f32]) -> usize {
        samples.windows(2).filter(|w| w[0] <= 0. && w[1] > 0.).count()
    }

    #[test]
    fn position_follows_the_audio_played() {
        let player = loaded(sine(440., 4.));
        let out = render(&player, 1., RATE);
        let snapshot = player.snapshot();
        assert_eq!(snapshot.status, Status::Playing);
        assert!((snapshot.position - 1.).abs() < 0.03, "{}", snapshot.position);
        assert!((snapshot.duration - 4.).abs() < 1e-6);
        // What came out is the tone itself.
        assert!((crossings(&out) as i32 - 440).abs() <= 2);
        assert!(out.iter().any(|s| s.abs() > 0.3));
    }

    #[test]
    fn output_is_converted_to_the_device_rate() {
        for rate in [44_100, 96_000] {
            let player = loaded(sine(440., 4.));
            let out = render(&player, 1., rate);
            let position = player.snapshot().position;
            assert!((position - 1.).abs() < 0.03, "{rate}: {position}");
            assert!((crossings(&out) as i32 - 440).abs() <= 2, "{rate}");
        }
    }

    #[test]
    fn stereo_devices_get_the_same_audio_on_both_sides() {
        let player = loaded(sine(440., 1.));
        let mut out = vec![0f32; 2048];
        player.shared.render(&mut out, 2, RATE);
        assert!(out.chunks(2).all(|frame| frame[0] == frame[1]));
        assert!(out.iter().any(|s| s.abs() > 0.1));
    }

    #[test]
    fn faster_playback_covers_more_audio_at_the_same_pitch() {
        for speed in [1.5f32, 2.] {
            let mut player = loaded(sine(440., 8.));
            player.set_speed(speed);
            let out = render(&player, 2., RATE);
            let position = player.snapshot().position;
            assert!((position - 2. * speed as f64).abs() < 0.08, "{speed}x: {position}");
            // Still 440 Hz, not 440 x speed.
            let hz = crossings(&out) as f32 / 2.;
            assert!((hz - 440.).abs() < 6., "{speed}x: {hz} Hz");
            // The crossfades leave no holes or clicks in a steady tone.
            let peak = out.iter().fold(0f32, |m, s| m.max(s.abs()));
            assert!(peak < 0.45 && peak > 0.3, "{peak}");
            let jump = out.windows(2).fold(0f32, |m, w| m.max((w[1] - w[0]).abs()));
            assert!(jump < 0.05, "{jump}");
        }
    }

    #[test]
    fn double_speed_render_keeps_up_with_the_device() {
        let mut player = loaded(sine(440., 2.));
        render(&player, 0.1, RATE);
        player.set_speed(2.);
        // The device requests one block at a time. A slow refill can miss
        // its deadline even if the average throughput is high enough.
        let mut block = [0.; 512];
        let deadline = std::time::Duration::from_secs_f64(block.len() as f64 / RATE as f64);
        let mut missed = 0;
        for _ in 0..50 {
            let start = std::time::Instant::now();
            player.shared.render(&mut block, 1, RATE);
            if start.elapsed() > deadline {
                missed += 1;
            }
        }
        assert!(missed < 5, "missed {missed} of 50 audio deadlines");
    }

    #[test]
    fn speeds_cycle() {
        assert_eq!(next_speed(1.), 1.5);
        assert_eq!(next_speed(1.5), 2.);
        assert_eq!(next_speed(2.), 1.);
        assert_eq!(next_speed(0.7), 1.5);
    }

    #[test]
    fn playback_ends_at_the_end_of_the_track() {
        for (speed, expected) in [(1f32, 1.0f32), (2., 0.5)] {
            let mut player = loaded(sine(300., 1.));
            player.set_speed(speed);
            let mut seconds = 0.;
            while player.snapshot().status == Status::Playing && seconds < 3. {
                render(&player, 0.01, RATE);
                seconds += 0.01;
            }
            let snapshot = player.snapshot();
            assert_eq!(snapshot.status, Status::Finished, "{speed}x");
            assert!((seconds - expected).abs() < 0.06, "{speed}x ended after {seconds}s");
            assert!((snapshot.position - 1.).abs() < 1e-6);
            // Afterwards: silence.
            assert!(render(&player, 0.05, RATE).iter().all(|s| *s == 0.));
        }
    }

    #[test]
    fn play_after_the_end_starts_over() {
        let mut player = loaded(sine(300., 0.2));
        render(&player, 0.5, RATE);
        assert_eq!(player.snapshot().status, Status::Finished);
        player.play();
        assert_eq!(player.snapshot().status, Status::Playing);
        render(&player, 0.1, RATE);
        assert!((player.snapshot().position - 0.1).abs() < 0.03);
    }

    #[test]
    fn seeking_moves_the_position_and_is_clamped() {
        let mut player = loaded(sine(440., 4.));
        player.seek(2.5);
        assert!((player.snapshot().position - 2.5).abs() < 1e-6);
        render(&player, 0.5, RATE);
        assert!((player.snapshot().position - 3.).abs() < 0.03);
        player.seek(-3.);
        assert_eq!(player.snapshot().position, 0.);
        player.seek(99.);
        assert_eq!(player.snapshot().position, 4.);
        // From the end, one more block finishes the track.
        render(&player, 0.02, RATE);
        assert_eq!(player.snapshot().status, Status::Finished);
        // Seeking back makes it playable again.
        player.seek(1.);
        assert_eq!(player.snapshot().status, Status::Paused);
    }

    #[test]
    fn seek_maths() {
        assert_eq!(seek_target(150., 100., 200., 40.), 10.);
        assert_eq!(seek_target(50., 100., 200., 40.), 0.);
        assert_eq!(seek_target(900., 100., 200., 40.), 40.);
        assert_eq!(seek_target(10., 0., 0., 40.), 0.);
        assert_eq!(fraction(10., 40.), 0.25);
        assert_eq!(fraction(50., 40.), 1.);
        assert_eq!(fraction(1., 0.), 0.);
    }

    #[test]
    fn paused_playback_produces_silence_and_holds_its_place() {
        let player = loaded(sine(440., 2.));
        render(&player, 0.5, RATE);
        player.shared.playing.store(false, Ordering::Relaxed);
        let before = player.snapshot().position;
        assert!(render(&player, 0.2, RATE).iter().all(|s| *s == 0.));
        assert_eq!(player.snapshot().position, before);
        assert_eq!(player.snapshot().status, Status::Paused);
    }

    #[test]
    fn audio_waits_for_the_decoder_instead_of_ending() {
        let player = loaded(sine(440., 0.1));
        player.shared.lock().complete = false;
        render(&player, 0.5, RATE);
        // Ran out, but more is coming: still playing, parked at the edge.
        assert_eq!(player.snapshot().status, Status::Playing);
        assert!((player.snapshot().position - 0.1).abs() < 1e-6);
        player.shared.lock().complete = true;
        render(&player, 0.02, RATE);
        assert_eq!(player.snapshot().status, Status::Finished);
    }

    /// Interleaved left/right: a tone on the left, another on the right.
    fn stereo(left: f32, right: f32, seconds: f32) -> Vec<i16> {
        sine(left, seconds).into_iter().zip(sine(right, seconds)).flat_map(|(l, r)| [l, r]).collect()
    }

    fn stereo_player(samples: Vec<i16>) -> Player {
        let player = loaded(Vec::new());
        {
            let mut track = player.shared.lock();
            *track = Track::with_channels(2);
            track.expected = samples.len() / 2;
            track.samples = samples.into();
        }
        player
    }

    #[test]
    fn music_keeps_its_left_and_right() {
        let player = stereo_player(stereo(440., 220., 3.));
        assert!((player.snapshot().duration - 3.).abs() < 1e-6);
        let mut out = vec![0f32; 2 * 48_000];
        player.shared.render(&mut out, 2, RATE);
        let left: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        let right: Vec<f32> = out.chunks(2).map(|f| f[1]).collect();
        assert!((crossings(&left) as i32 - 440).abs() <= 2, "{}", crossings(&left));
        assert!((crossings(&right) as i32 - 220).abs() <= 2, "{}", crossings(&right));
        assert!((player.snapshot().position - 1.).abs() < 0.03);
        // A one-speaker device gets both sides mixed.
        let mut mono = vec![0f32; 4800];
        player.shared.render(&mut mono, 1, RATE);
        assert!(mono.iter().any(|s| s.abs() > 0.2));
    }

    #[test]
    fn faster_music_stays_in_tune_on_both_sides() {
        let mut player = stereo_player(stereo(440., 330., 8.));
        player.set_speed(1.5);
        let mut out = vec![0f32; 2 * 96_000];
        player.shared.render(&mut out, 2, RATE);
        let left: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        let right: Vec<f32> = out.chunks(2).map(|f| f[1]).collect();
        assert!((crossings(&left) as f32 / 2. - 440.).abs() < 6.);
        assert!((crossings(&right) as f32 / 2. - 330.).abs() < 6.);
        assert!((player.snapshot().position - 3.).abs() < 0.08, "{}", player.snapshot().position);
    }

    /// A track holding only frames `base..` of `samples` (as after a jump).
    fn windowed(samples: Vec<i16>, base: usize) -> Player {
        let player = loaded(Vec::new());
        {
            let mut track = player.shared.lock();
            track.expected = samples.len();
            track.samples = samples[base..].iter().copied().collect();
            track.base = base;
            track.complete = true;
            track.jump(base);
        }
        player
    }

    #[test]
    fn a_window_part_way_into_the_track_plays_at_every_speed() {
        for speed in [1f32, 1.5, 2.] {
            let mut player = windowed(sine(440., 6.), 3 * RATE as usize);
            player.set_speed(speed);
            let out = render(&player, 1., RATE);
            let position = player.snapshot().position;
            assert!((position - 3. - speed as f64).abs() < 0.08, "{speed}x: {position}");
            let hz = crossings(&out) as f32;
            assert!((hz - 440.).abs() < 6., "{speed}x: {hz} Hz");
            // The length is the track's, not the window's.
            assert!((player.snapshot().duration - 6.).abs() < 1e-6);
        }
    }

    #[test]
    fn jumps_inside_the_window_stay_and_jumps_outside_start_it_again() {
        let mut player = windowed(sine(440., 6.), 3 * RATE as usize);
        // Inside: the samples stay.
        player.seek(4.);
        assert_eq!(player.shared.lock().base, 3 * RATE as usize);
        assert!((player.snapshot().position - 4.).abs() < 1e-6);
        // Before it: the window starts again there, empty, waiting for a
        // decoder (none here: no file).
        player.seek(1.);
        {
            let track = player.shared.lock();
            assert_eq!((track.base, track.cursor, track.samples.len(), track.complete), (RATE as usize, RATE as usize, 0, false));
        }
        assert!((player.snapshot().position - 1.).abs() < 1e-6);
        assert!((player.snapshot().duration - 6.).abs() < 1e-6);
        // Nothing to play yet: it waits rather than ending.
        render(&player, 0.1, RATE);
        assert_eq!(player.snapshot().status, Status::Playing);
    }

    #[test]
    fn audio_well_behind_the_cursor_is_dropped() {
        let mut track = Track::with_channels(2);
        track.behind = RATE as usize;
        track.samples = vec![0i16; 2 * 10 * RATE as usize].into();
        track.complete = false;
        track.cursor = 2 * RATE as usize;
        track.trim();
        // Within the slack: kept.
        assert_eq!(track.base, 0);
        track.cursor = 9 * RATE as usize;
        track.trim();
        assert_eq!(track.base, 8 * RATE as usize);
        assert_eq!(track.decoded(), 10 * RATE as usize);
        assert_eq!(track.samples.len(), 2 * 2 * RATE as usize);
        // A crossfade still reading from further back holds it there.
        track.cursor = 20 * RATE as usize;
        track.tail = Some(8 * RATE as usize + 10);
        track.trim();
        assert_eq!(track.base, 8 * RATE as usize);
    }

    #[test]
    fn long_tracks_are_decoded_a_window_at_a_time() {
        let mut player = Player::new();
        player.output = Some(mpsc::channel().0);
        // One second ahead and half a second behind, instead of 30 and 5.
        player.window = (RATE as usize, RATE as usize / 2);
        player.load_music(demo("track1.m4a"), 0.);
        let most = 2 * (RATE as usize + RATE as usize / 2 + SLACK * RATE as usize + RATE as usize / 4 + 4800);
        // The decoder fills the window, then waits.
        assert!(wait_until(|| player.shared.lock().decoded() >= RATE as usize));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert!(!player.shared.lock().complete);
        assert!(player.shared.lock().samples.len() <= most);
        // Play through the whole track: it never holds more than the window.
        let mut left = Vec::new();
        while player.snapshot().status == Status::Playing {
            let mut out = vec![0f32; 2 * 4800];
            player.shared.render(&mut out, 2, RATE);
            left.extend(out.chunks(2).map(|f| f[0]));
            assert!(player.shared.lock().samples.len() <= most, "{}", player.shared.lock().samples.len());
            if left.len() > 30 * RATE as usize {
                panic!("never ended");
            }
            // Wait for the decoder to be ahead again (a real device plays in
            // real time, far slower than decoding; a busy machine must not
            // put silence into what this test measures).
            assert!(wait_until(|| {
                let track = player.shared.lock();
                track.complete || track.decoded() >= track.cursor + 2 * 4800
            }));
        }
        assert_eq!(player.snapshot().status, Status::Finished);
        assert!((player.snapshot().position - 12.).abs() < 0.1, "{}", player.snapshot().position);
        // 330 Hz on the left all the way.
        let second = &left[5 * RATE as usize..6 * RATE as usize];
        assert!((crossings(second) as i32 - 330).abs() <= 3, "{}", crossings(second));

        // A jump far back starts a decoder there.
        player.seek(1.);
        assert!(wait_until(|| player.shared.lock().decoded() >= 2 * RATE as usize));
        assert_eq!(player.shared.lock().base, RATE as usize);
        player.play();
        let mut out = vec![0f32; 2 * 48_000];
        player.shared.render(&mut out, 2, RATE);
        let left: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        let right: Vec<f32> = out.chunks(2).map(|f| f[1]).collect();
        assert!((crossings(&left) as i32 - 330).abs() <= 3, "{}", crossings(&left));
        assert!((crossings(&right) as i32 - 440).abs() <= 3, "{}", crossings(&right));
        assert!((player.snapshot().position - 2.).abs() < 0.03, "{}", player.snapshot().position);
        // And a voice message (Opus, decoded from its start and skipped).
        player.load(demo("voice1.oga"), 0.);
        player.seek(5.);
        assert!(wait_until(|| player.shared.lock().decoded() > 5 * RATE as usize + 4800));
        assert_eq!(player.shared.lock().base, 5 * RATE as usize);
        assert!((player.snapshot().duration - 353_760. / 48_000.).abs() < 1e-6);
    }

    #[test]
    fn music_is_decoded_in_stereo() {
        let mut player = Player::new();
        player.output = Some(mpsc::channel().0);
        player.load_music(demo("track1.m4a"), 1.);
        assert!(wait_until(|| player.shared.lock().complete));
        let snapshot = player.snapshot();
        assert!((snapshot.duration - 12.).abs() < 0.1, "{}", snapshot.duration);
        assert!((snapshot.position - 1.).abs() < 1e-6);
        assert_eq!(player.shared.lock().channels, 2);
        // 330 Hz on the left, 440 Hz on the right.
        let mut out = vec![0f32; 2 * 48_000];
        player.shared.render(&mut out, 2, RATE);
        let left: Vec<f32> = out.chunks(2).map(|f| f[0]).collect();
        let right: Vec<f32> = out.chunks(2).map(|f| f[1]).collect();
        assert!((crossings(&left) as i32 - 330).abs() <= 3, "{}", crossings(&left));
        assert!((crossings(&right) as i32 - 440).abs() <= 3, "{}", crossings(&right));
    }

    fn wait_until(what: impl Fn() -> bool) -> bool {
        for _ in 0..400 {
            if what() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn a_missing_or_broken_file_fails_cleanly() {
        let mut player = Player::new();
        // No output stream is needed to find out the file is bad.
        player.output = Some(mpsc::channel().0);
        player.load(demo("note.jpg"), 0.);
        assert!(wait_until(|| player.snapshot().status == Status::Failed));
        player.stop();
        assert_eq!(player.snapshot().status, Status::Idle);
    }

    #[test]
    fn a_file_is_decoded_in_the_background_from_the_requested_position() {
        let mut player = Player::new();
        player.output = Some(mpsc::channel().0);
        player.load(demo("voice1.oga"), 2.);
        assert!(wait_until(|| player.shared.lock().complete));
        let snapshot = player.snapshot();
        assert!((snapshot.duration - 353_760. / 48_000.).abs() < 1e-6);
        assert!((snapshot.position - 2.).abs() < 1e-6);
        render(&player, 1., 44_100);
        assert!((player.snapshot().position - 3.).abs() < 0.03);
        // Loading something else replaces it.
        player.load(demo("voice2.oga"), 0.);
        assert!(wait_until(|| player.shared.lock().complete));
        assert!((player.snapshot().duration - 222_720. / 48_000.).abs() < 1e-6);
    }

    /// Plays the demo voice message through the default output device, very
    /// quietly, and checks that the device really pulled audio. Run with
    /// `cargo test -- --ignored real_device`.
    #[test]
    #[ignore = "needs an audio output device and makes a (quiet) sound"]
    fn real_device_plays_and_reports_progress() {
        let mut player = Player::new();
        player.set_volume(0.03);
        player.load(demo("voice1.oga"), 0.);
        assert!(wait_until(|| player.shared.frames_out.load(Ordering::Relaxed) > 0), "the device never asked for audio");
        std::thread::sleep(std::time::Duration::from_millis(600));
        let first = player.snapshot();
        assert_eq!(first.status, Status::Playing);
        assert!(first.position > 0.3 && first.position < 1.5, "{}", first.position);

        // Twice the speed covers about twice the audio in the same time.
        player.set_speed(2.);
        std::thread::sleep(std::time::Duration::from_millis(500));
        let second = player.snapshot();
        let covered = second.position - first.position;
        assert!(covered > 0.75 && covered < 1.4, "{covered}");

        // Paused: the device is released and the position holds.
        player.pause();
        std::thread::sleep(std::time::Duration::from_millis(150));
        let held = player.snapshot();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(player.snapshot().position, held.position);
        assert_eq!(held.status, Status::Paused);

        // Seek near the end and let it run out.
        player.set_speed(1.);
        player.seek(held.duration - 0.3);
        player.play();
        assert!(wait_until(|| player.snapshot().status == Status::Finished), "never reached the end");
        println!(
            "played through the default device: {} frames pulled after the last resume, track {:.2}s",
            player.shared.frames_out.load(Ordering::Relaxed),
            held.duration
        );
        player.stop();
    }
}
