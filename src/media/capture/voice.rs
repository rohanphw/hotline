//! Turning microphone samples into a voice message file: Opus in Ogg, with
//! the waveform and duration Telegram wants alongside.

use std::{
    collections::VecDeque,
    fs::File,
    io::BufWriter,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    thread,
};

use super::{
    ogg::OpusStream,
    opus::{self, Encoder, FRAME},
    waveform,
};

/// A finished voice message, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct VoiceNote {
    pub path: PathBuf,
    /// Length of the recording in milliseconds.
    pub millis: u64,
    /// The 100 bars, packed 5 bits each.
    pub waveform: Vec<u8>,
}

/// Encodes 48 kHz mono samples into an Ogg Opus file as they arrive.
pub struct VoiceEncoder {
    encoder: Encoder,
    stream: OpusStream<BufWriter<File>>,
    pre_skip: u64,
    /// Samples that don't fill a frame yet.
    partial: Vec<i16>,
    /// Samples received so far.
    samples: u64,
    /// Samples handed to the encoder so far (whole frames). A player gets
    /// exactly this many back, the first `pre_skip` of which it drops.
    encoded: u64,
    /// Loudest sample of each frame.
    peaks: Vec<u16>,
    path: PathBuf,
}

impl VoiceEncoder {
    pub fn create(path: &Path) -> Result<VoiceEncoder, String> {
        let encoder = Encoder::voice()?;
        let pre_skip = encoder.lookahead();
        let file = File::create(path).map_err(|e| format!("could not create the recording: {e}"))?;
        // Any number identifies the stream; it only has to differ between
        // streams in the same file, and there is one.
        let serial = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() ^ d.as_secs() as u32)
            .unwrap_or(1);
        let stream = OpusStream::begin(BufWriter::new(file), serial, pre_skip, opus::RATE)
            .map_err(|e| format!("could not write the recording: {e}"))?;
        Ok(VoiceEncoder {
            encoder,
            stream,
            pre_skip: u64::from(pre_skip),
            partial: Vec::with_capacity(FRAME),
            samples: 0,
            encoded: 0,
            peaks: Vec::new(),
            path: path.to_path_buf(),
        })
    }

    /// Add samples (48 kHz, mono). Returns the peak of each frame completed.
    pub fn push(&mut self, mut pcm: &[i16]) -> Result<Vec<u16>, String> {
        self.samples += pcm.len() as u64;
        let mut completed = Vec::new();
        while !pcm.is_empty() {
            let take = (FRAME - self.partial.len()).min(pcm.len());
            self.partial.extend_from_slice(&pcm[..take]);
            pcm = &pcm[take..];
            if self.partial.len() == FRAME {
                completed.push(self.frame()?);
            }
        }
        Ok(completed)
    }

    fn frame(&mut self) -> Result<u16, String> {
        let peak = self.partial.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0).min(i16::MAX as u16);
        let packet = self.encoder.encode(&self.partial)?;
        self.partial.clear();
        self.encoded += FRAME as u64;
        self.peaks.push(peak);
        self.stream
            .packet(packet, self.encoded)
            .map_err(|e| format!("could not write the recording: {e}"))?;
        Ok(peak)
    }

    /// Finish the file: the last partial frame is padded with silence and
    /// the stream's final position says where the real audio ends.
    pub fn finish(mut self) -> Result<VoiceNote, String> {
        let recorded = self.samples;
        if !self.partial.is_empty() {
            self.partial.resize(FRAME, 0);
            self.frame()?;
        }
        // The encoder's lookahead delays the audio by `pre_skip` samples, so
        // the tail of the recording is still inside it: push it out.
        while self.encoded < recorded + self.pre_skip {
            self.partial.resize(FRAME, 0);
            self.frame()?;
            self.peaks.pop();
        }
        self.stream.end(self.pre_skip + recorded).map_err(|e| format!("could not write the recording: {e}"))?;
        Ok(VoiceNote {
            path: self.path,
            millis: millis(recorded),
            waveform: waveform::pack(&waveform::bars(&self.peaks)),
        })
    }
}

/// Length of `samples` at 48 kHz in milliseconds.
pub fn millis(samples: u64) -> u64 {
    samples * 1000 / u64::from(opus::RATE)
}

/// The whole seconds Telegram shows for a recording: rounded, never zero.
pub fn seconds(millis: u64) -> i32 {
    ((millis + 500) / 1000).max(1) as i32
}

// ---------------------------------------------------------------------------
// Sample conversion
// ---------------------------------------------------------------------------

/// How a block of captured audio is laid out.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub rate: f64,
    pub channels: usize,
    pub bits: u32,
    pub float: bool,
    /// Channels follow each other sample by sample (otherwise each channel
    /// has its own run of samples and only the first is used).
    pub interleaved: bool,
}

/// Converts whatever the microphone delivers to 48 kHz mono 16-bit, keeping
/// its place between blocks so there are no clicks at the seams.
#[derive(Default)]
pub struct Converter {
    /// Position of the next output sample, in input samples, relative to
    /// the start of the next block. Negative: between the last sample of
    /// the previous block and the first of the next.
    position: f64,
    last: f32,
    primed: bool,
}

impl Converter {
    pub fn convert(&mut self, layout: Layout, bytes: &[u8]) -> Vec<i16> {
        let mono = mono(layout, bytes);
        if mono.is_empty() || layout.rate <= 0. {
            return Vec::new();
        }
        let to_i16 = |sample: f32| (sample.clamp(-1., 1.) * 32767.).round() as i16;
        if (layout.rate - f64::from(opus::RATE)).abs() < 0.5 {
            return mono.into_iter().map(to_i16).collect();
        }
        // Linear interpolation: plenty for speech going into a 32 kbit/s codec.
        if !self.primed {
            self.primed = true;
            self.last = mono[0];
            self.position = 0.;
        }
        let step = layout.rate / f64::from(opus::RATE);
        let mut out = Vec::with_capacity((mono.len() as f64 / step) as usize + 2);
        let at = |ix: isize| if ix < 0 { self.last } else { mono[ix as usize] };
        while self.position < (mono.len() - 1) as f64 {
            let base = self.position.floor();
            let fraction = (self.position - base) as f32;
            let ix = base as isize;
            out.push(to_i16(at(ix) + (at(ix + 1) - at(ix)) * fraction));
            self.position += step;
        }
        self.position -= mono.len() as f64;
        self.last = mono[mono.len() - 1];
        out
    }
}

/// Mix a block down to mono floats in -1..1.
fn mono(layout: Layout, bytes: &[u8]) -> Vec<f32> {
    let width = (layout.bits / 8) as usize;
    let channels = layout.channels.max(1);
    if width == 0 {
        return Vec::new();
    }
    let sample = |chunk: &[u8]| -> f32 {
        match (layout.float, width) {
            (true, 4) => f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]),
            (true, 8) => f64::from_le_bytes(chunk[..8].try_into().unwrap()) as f32,
            (false, 2) => f32::from(i16::from_le_bytes([chunk[0], chunk[1]])) / 32768.,
            (false, 3) => (i32::from_le_bytes([0, chunk[0], chunk[1], chunk[2]]) >> 8) as f32 / 8_388_608.,
            (false, 4) => i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as f32 / 2_147_483_648.,
            _ => 0.,
        }
    };
    if layout.interleaved {
        bytes
            .chunks_exact(width * channels)
            .map(|frame| frame.chunks_exact(width).map(sample).sum::<f32>() / channels as f32)
            .collect()
    } else {
        // Separate runs per channel: the first one is the block we were given.
        let frames = bytes.len() / width / channels;
        bytes[..frames * width].chunks_exact(width).map(sample).collect()
    }
}

// ---------------------------------------------------------------------------
// Recording on a background thread
// ---------------------------------------------------------------------------

/// What the interface reads while a recording runs. Cheap to poll.
#[derive(Default)]
pub struct Meter {
    /// Samples recorded so far (48 kHz); pauses don't count.
    samples: AtomicU64,
    paused: AtomicBool,
    failed: Mutex<Option<String>>,
    levels: Mutex<Levels>,
}

/// Recent loudness for the live waveform: one value (0..1) per
/// [`FRAMES_PER_LEVEL`] audio frames, plus the frames not yet summed up.
#[derive(Default)]
struct Levels {
    recent: VecDeque<f32>,
    loudest: u16,
    frames: usize,
}

/// One waveform bar per 60 ms.
const FRAMES_PER_LEVEL: usize = 3;
/// How much loudness history is kept for the live waveform.
const LEVEL_HISTORY: usize = 400;

impl Meter {
    pub fn millis(&self) -> u64 {
        millis(self.samples.load(Ordering::Relaxed))
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    /// Something went wrong while encoding; the recording cannot be sent.
    pub fn failure(&self) -> Option<String> {
        self.failed.lock().unwrap().clone()
    }

    /// The most recent `count` loudness values (one per 60 ms), oldest first.
    pub fn levels(&self, count: usize) -> Vec<f32> {
        let levels = self.levels.lock().unwrap();
        levels.recent.iter().skip(levels.recent.len().saturating_sub(count)).copied().collect()
    }

    fn add_levels(&self, peaks: &[u16]) {
        let mut levels = self.levels.lock().unwrap();
        for peak in peaks {
            levels.loudest = levels.loudest.max(*peak);
            levels.frames += 1;
            if levels.frames == FRAMES_PER_LEVEL {
                // Quiet speech should still move the bars: a square-root curve.
                let level = (f32::from(levels.loudest) / 32767.).sqrt().min(1.);
                levels.recent.push_back(level);
                levels.loudest = 0;
                levels.frames = 0;
            }
        }
        while levels.recent.len() > LEVEL_HISTORY {
            levels.recent.pop_front();
        }
    }
}

enum Message {
    Audio(Vec<i16>),
    Finish(mpsc::Sender<Result<VoiceNote, String>>),
}

/// Where captured audio goes. Cloneable and callable from any thread: the
/// audio callback hands blocks over and returns at once.
#[derive(Clone)]
pub struct Sink {
    sender: mpsc::Sender<Message>,
    meter: Arc<Meter>,
    converter: Arc<Mutex<Converter>>,
}

impl Sink {
    pub fn push(&self, layout: Layout, bytes: &[u8]) {
        if self.meter.paused() {
            return;
        }
        let pcm = self.converter.lock().unwrap().convert(layout, bytes);
        if !pcm.is_empty() {
            self.sender.send(Message::Audio(pcm)).ok();
        }
    }
}

/// A voice recording in progress: an encoder thread fed through a [`Sink`].
/// Dropping it without [`finish`](Self::finish) discards the file.
pub struct VoiceRecording {
    sender: Option<mpsc::Sender<Message>>,
    meter: Arc<Meter>,
    path: PathBuf,
    worker: Option<thread::JoinHandle<()>>,
}

impl VoiceRecording {
    /// Start the encoder thread writing to `path`.
    pub fn start(path: &Path) -> Result<(VoiceRecording, Sink), String> {
        let mut encoder = VoiceEncoder::create(path)?;
        let (sender, receiver) = mpsc::channel::<Message>();
        let meter = Arc::new(Meter::default());
        let worker = {
            let meter = meter.clone();
            let path = path.to_path_buf();
            thread::Builder::new()
                .name("voice-encoder".into())
                .spawn(move || {
                    loop {
                        match receiver.recv() {
                            Ok(Message::Audio(pcm)) => match encoder.push(&pcm) {
                                Ok(peaks) => {
                                    meter.samples.fetch_add(pcm.len() as u64, Ordering::Relaxed);
                                    meter.add_levels(&peaks);
                                }
                                Err(error) => {
                                    *meter.failed.lock().unwrap() = Some(error);
                                }
                            },
                            Ok(Message::Finish(reply)) => {
                                let failed = meter.failed.lock().unwrap().clone();
                                let result = match failed {
                                    Some(error) => Err(error),
                                    None => encoder.finish(),
                                };
                                if result.is_err() {
                                    std::fs::remove_file(&path).ok();
                                }
                                reply.send(result).ok();
                                return;
                            }
                            // Every sender is gone: the recording was cancelled.
                            Err(_) => {
                                drop(encoder);
                                std::fs::remove_file(&path).ok();
                                return;
                            }
                        }
                    }
                })
                .map_err(|e| format!("could not start recording: {e}"))?
        };
        let sink = Sink { sender: sender.clone(), meter: meter.clone(), converter: Arc::default() };
        Ok((VoiceRecording { sender: Some(sender), meter, path: path.to_path_buf(), worker: Some(worker) }, sink))
    }

    pub fn meter(&self) -> Arc<Meter> {
        self.meter.clone()
    }

    /// Encode what is left and close the file. Blocks briefly: call it off
    /// the main thread. The audio source must have been stopped first.
    pub fn finish(mut self) -> Result<VoiceNote, String> {
        let (reply, result) = mpsc::channel();
        let sender = self.sender.take().ok_or("the recording already ended")?;
        sender.send(Message::Finish(reply)).map_err(|_| "the recording stopped unexpectedly".to_string())?;
        let note = result.recv().map_err(|_| "the recording stopped unexpectedly".to_string())?;
        if let Some(worker) = self.worker.take() {
            worker.join().ok();
        }
        note
    }
}

impl Drop for VoiceRecording {
    fn drop(&mut self) {
        // Still holding the sender means nobody asked to finish: discard.
        // The file goes even if a source somewhere still holds a sink.
        if self.sender.take().is_some() {
            std::fs::remove_file(&self.path).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ogg::read, opus::Decoder};
    use super::*;

    fn sine(rate: f64, hz: f64, samples: usize, amplitude: f64) -> Vec<f64> {
        (0..samples).map(|ix| (ix as f64 / rate * hz * std::f64::consts::TAU).sin() * amplitude).collect()
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("hotline-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    /// Decode a file the way a player would: drop the pre-skip, stop at the
    /// final position.
    fn decode(bytes: &[u8]) -> (Vec<i16>, u16) {
        let pages = read::pages(bytes);
        assert!(pages.iter().all(|p| p.checksum_ok), "a page has a bad checksum");
        assert!(pages.windows(2).all(|w| w[1].sequence == w[0].sequence + 1 && w[1].serial == w[0].serial));
        assert_eq!(pages[0].flags, 0x02);
        assert_eq!(pages.last().unwrap().flags, 0x04);
        assert!(pages[1..pages.len() - 1].iter().all(|p| p.flags == 0));
        let head = &pages[0].packets[0];
        let pre_skip = u16::from_le_bytes([head[10], head[11]]);
        let mut decoder = Decoder::mono();
        let mut pcm = Vec::new();
        let mut position = 0u64;
        for page in &pages[2..] {
            for packet in &page.packets {
                let decoded = decoder.decode(packet);
                position += decoded.len() as u64;
                pcm.extend(decoded);
            }
            // A page's position is the stream position after its last packet
            // (the last page may stop short of it to trim padding).
            assert!(page.position <= position);
            if page.flags == 0 {
                assert_eq!(page.position, position);
            }
        }
        let end = pages.last().unwrap().position as usize;
        pcm.truncate(end);
        (pcm.split_off(pre_skip as usize), pre_skip)
    }

    #[test]
    fn a_sine_survives_the_round_trip() {
        let path = temp("sine.ogg");
        // 2.345 s: deliberately not a whole number of frames.
        let samples = 112_560;
        let input: Vec<i16> = sine(48_000., 440., samples, 12_000.).into_iter().map(|s| s as i16).collect();
        let mut encoder = VoiceEncoder::create(&path).unwrap();
        // Fed in uneven blocks, as a microphone would.
        for block in input.chunks(1111) {
            encoder.push(block).unwrap();
        }
        let note = encoder.finish().unwrap();
        assert_eq!(note.millis, 2345);
        assert_eq!(note.waveform.len(), 63);
        // A steady tone: every bar is tall.
        assert!(waveform::unpack(&note.waveform, 100).iter().all(|b| *b >= 28));

        let bytes = std::fs::read(&path).unwrap();
        let (decoded, pre_skip) = decode(&bytes);
        assert!(pre_skip > 0);
        assert_eq!(decoded.len(), samples);
        // The tone is still there at about the same loudness (skip the
        // codec's first moments).
        let peak = decoded[4800..].iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((9_000..=15_000).contains(&peak), "peak {peak}");
        // And at the same pitch: count zero crossings over the last second.
        let tail = &decoded[samples - 48_000..];
        let crossings = tail.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
        assert!((870..=890).contains(&crossings), "{crossings} crossings");
        // About 32 kbit/s.
        let bitrate = bytes.len() as f64 * 8. / 2.345;
        assert!((16_000. ..48_000.).contains(&bitrate), "{bitrate} bit/s");
        // Kept for inspection with other tools when asked.
        if let Ok(keep) = std::env::var("HOTLINE_TEST_MEDIA_DIR") {
            std::fs::copy(&path, Path::new(&keep).join("sine.ogg")).unwrap();
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn an_empty_recording_is_still_a_valid_file() {
        let path = temp("empty.ogg");
        let note = VoiceEncoder::create(&path).unwrap().finish().unwrap();
        assert_eq!(note.millis, 0);
        let (decoded, _) = decode(&std::fs::read(&path).unwrap());
        assert!(decoded.is_empty());
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn durations() {
        assert_eq!(millis(48_000), 1000);
        assert_eq!(millis(112_560), 2345);
        assert_eq!(millis(0), 0);
        // Whole seconds are rounded and never zero.
        assert_eq!(seconds(0), 1);
        assert_eq!(seconds(400), 1);
        assert_eq!(seconds(1499), 1);
        assert_eq!(seconds(1500), 2);
        assert_eq!(seconds(59_600), 60);
        assert_eq!(seconds(3_600_000), 3600);
    }

    fn bytes_f32(samples: &[f64]) -> Vec<u8> {
        samples.iter().flat_map(|s| (*s as f32).to_le_bytes()).collect()
    }

    #[test]
    fn converter_passes_48k_mono_through() {
        let layout = Layout { rate: 48_000., channels: 1, bits: 16, float: false, interleaved: true };
        let bytes: Vec<u8> = [0i16, 1000, -1000, 32767, -32768].iter().flat_map(|s| s.to_le_bytes()).collect();
        assert_eq!(Converter::default().convert(layout, &bytes), [0, 1000, -1000, 32766, -32767]);
    }

    #[test]
    fn converter_resamples_and_mixes_down() {
        // One second of 44.1 kHz stereo float in uneven blocks: one second out.
        let layout = Layout { rate: 44_100., channels: 2, bits: 32, float: true, interleaved: true };
        let mono = sine(44_100., 440., 44_100, 0.5);
        let stereo: Vec<f64> = mono.iter().flat_map(|s| [*s, *s]).collect();
        let mut converter = Converter::default();
        let mut out = Vec::new();
        for block in stereo.chunks(2 * 441) {
            out.extend(converter.convert(layout, &bytes_f32(block)));
        }
        assert!((out.len() as i64 - 48_000).abs() <= 2, "{} samples", out.len());
        let peak = out.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((16_000..=16_500).contains(&peak), "peak {peak}");
        let crossings = out.windows(2).filter(|w| (w[0] < 0) != (w[1] < 0)).count();
        assert!((876..=884).contains(&crossings), "{crossings} crossings");
        // No clicks where blocks meet: neighbouring samples stay close.
        let jump = out.windows(2).map(|w| (i32::from(w[0]) - i32::from(w[1])).abs()).max().unwrap();
        assert!(jump < 1200, "jump {jump}");
    }

    #[test]
    fn converter_reads_separate_channel_runs() {
        let layout = Layout { rate: 48_000., channels: 2, bits: 32, float: true, interleaved: false };
        // The first channel's run, then the second's (ignored).
        let bytes = bytes_f32(&[0.5, -0.5, 0.9, 0.9]);
        assert_eq!(Converter::default().convert(layout, &bytes), [16384, -16384]);
    }

    #[test]
    fn recording_thread_writes_pauses_and_finishes() {
        let path = temp("thread.ogg");
        let (recording, sink) = VoiceRecording::start(&path).unwrap();
        let meter = recording.meter();
        let layout = Layout { rate: 48_000., channels: 1, bits: 32, float: true, interleaved: true };
        let block = bytes_f32(&sine(48_000., 300., 4800, 0.4));
        for _ in 0..10 {
            sink.push(layout, &block);
        }
        // Paused audio is dropped.
        meter.set_paused(true);
        sink.push(layout, &block);
        meter.set_paused(false);
        for _ in 0..5 {
            sink.push(layout, &block);
        }
        let note = recording.finish().unwrap();
        assert_eq!(note.millis, 1500);
        assert_eq!(meter.millis(), 1500);
        assert_eq!(meter.levels(1000).len(), 25);
        assert!(meter.levels(10).iter().all(|l| (0.5..0.8).contains(l)));
        let (decoded, _) = decode(&std::fs::read(&path).unwrap());
        assert_eq!(decoded.len(), 72_000);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_cancelled_recording_leaves_no_file() {
        let path = temp("cancelled.ogg");
        let (recording, sink) = VoiceRecording::start(&path).unwrap();
        let layout = Layout { rate: 48_000., channels: 1, bits: 16, float: false, interleaved: true };
        sink.push(layout, &[0u8; 9600]);
        assert!(path.exists());
        drop(recording);
        assert!(!path.exists());
        // A source that is slow to stop can't bring the file back.
        sink.push(layout, &[0u8; 9600]);
        drop(sink);
        assert!(!path.exists());
    }
}
