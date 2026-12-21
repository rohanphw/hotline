//! Turning audio files into 48 kHz samples: mono for voice messages,
//! interleaved stereo for music.
//!
//! Telegram voice messages are Opus in an Ogg container, which the system
//! frameworks cannot open, so those are unpacked and decoded here (libopus is
//! compiled in). Anything else (old MP3 or AAC voice messages) goes through
//! the system's audio file reader.

use std::{
    fs::File,
    io::{BufReader, Read, Seek, SeekFrom},
    path::Path,
};

use super::RATE;

#[derive(Debug, PartialEq)]
pub enum DecodeError {
    /// The file could not be read at all.
    Io(String),
    /// Not a format that can be played here.
    Unsupported,
    /// The file is damaged.
    Corrupt(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DecodeError::Io(error) => write!(f, "couldn't read the file: {error}"),
            DecodeError::Unsupported => write!(f, "unsupported audio format"),
            DecodeError::Corrupt(error) => write!(f, "damaged audio file: {error}"),
        }
    }
}

/// Receives decoded samples (48 kHz; mono, or interleaved left/right when
/// stereo was asked for) in order. Returning false stops the decoder early.
pub type Sink<'a> = &'a mut dyn FnMut(&[i16]) -> bool;

fn is_ogg(path: &Path) -> std::io::Result<bool> {
    let mut magic = [0u8; 4];
    let read = File::open(path)?.read(&mut magic)?;
    Ok(read == 4 && &magic == b"OggS")
}

/// Number of samples `decode` will produce, without decoding. None when it
/// cannot be told cheaply.
pub fn total_samples(path: &Path) -> Option<u64> {
    if is_ogg(path).ok()? { opus_total(path) } else { system::total(path) }
}

/// Decode a whole file to mono, handing samples to `sink` as they are produced.
pub fn decode(path: &Path, sink: Sink) -> Result<(), DecodeError> {
    decode_channels(path, 1, sink)
}

/// Decode a whole file to `channels` (1, or 2 for interleaved stereo; a mono
/// file is then the same on both sides).
pub fn decode_channels(path: &Path, channels: usize, sink: Sink) -> Result<(), DecodeError> {
    decode_from(path, channels, 0, sink)
}

/// Decode from `from` (in 48 kHz frames) to the end. The system reader
/// jumps there directly; Opus is decoded from the start and the audio
/// before `from` dropped (there is no index to jump with).
pub fn decode_from(path: &Path, channels: usize, from: u64, sink: Sink) -> Result<(), DecodeError> {
    let channels = channels.clamp(1, 2);
    if is_ogg(path).map_err(|e| DecodeError::Io(e.to_string()))? {
        let mut skip = from as usize * channels;
        decode_opus(path, channels, &mut |chunk| {
            let dropped = skip.min(chunk.len());
            skip -= dropped;
            chunk.len() == dropped || sink(&chunk[dropped..])
        })
    } else {
        system::decode(path, channels, from, sink)
    }
}

// -- Ogg Opus ----------------------------------------------------------------

struct OpusHead {
    channels: u8,
    /// Samples at the start of the stream that are decoder warm-up.
    pre_skip: u64,
    /// Volume adjustment in 1/256 dB.
    gain: i16,
}

fn parse_head(packet: &[u8]) -> Result<OpusHead, DecodeError> {
    if packet.len() < 19 || &packet[..8] != b"OpusHead" {
        return Err(DecodeError::Unsupported);
    }
    let channels = packet[9];
    // Family 0 is plain mono or stereo, which is all a voice message is.
    if packet[18] != 0 || !(1..=2).contains(&channels) {
        return Err(DecodeError::Unsupported);
    }
    Ok(OpusHead {
        channels,
        pre_skip: u16::from_le_bytes([packet[10], packet[11]]) as u64,
        gain: i16::from_le_bytes([packet[16], packet[17]]),
    })
}

/// Position of the last sample in the stream, read from the final page.
fn last_granule(file: &mut File) -> Option<u64> {
    let length = file.metadata().ok()?.len();
    // A page is at most ~65 KB, so the final one starts within this window.
    let window = length.min(70_000);
    file.seek(SeekFrom::Start(length - window)).ok()?;
    let mut tail = Vec::with_capacity(window as usize);
    file.read_to_end(&mut tail).ok()?;
    let at = tail.windows(4).rposition(|w| w == b"OggS")?;
    let granule = tail.get(at + 6..at + 14)?;
    Some(u64::from_le_bytes(granule.try_into().ok()?))
}

fn opus_total(path: &Path) -> Option<u64> {
    let mut file = File::open(path).ok()?;
    let end = last_granule(&mut file)?;
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut reader = ogg::PacketReader::new(BufReader::new(file));
    let head = parse_head(&reader.read_packet().ok()??.data).ok()?;
    // A nonsense length (damaged file) is as good as none.
    Some(end.saturating_sub(head.pre_skip)).filter(|total| *total < RATE as u64 * 86_400)
}

fn decode_opus(path: &Path, wanted: usize, sink: Sink) -> Result<(), DecodeError> {
    let mut file = File::open(path).map_err(|e| DecodeError::Io(e.to_string()))?;
    let end = last_granule(&mut file);
    file.seek(SeekFrom::Start(0)).map_err(|e| DecodeError::Io(e.to_string()))?;
    let mut reader = ogg::PacketReader::new(BufReader::new(file));
    let corrupt = |e: ogg::OggReadError| DecodeError::Corrupt(e.to_string());

    let first = reader.read_packet().map_err(corrupt)?.ok_or(DecodeError::Unsupported)?;
    let head = parse_head(&first.data)?;
    let stream = first.stream_serial();
    let channels = head.channels as usize;
    let mut decoder = opus::Decoder::new(RATE, if channels == 2 { opus::Channels::Stereo } else { opus::Channels::Mono })
        .map_err(|e| DecodeError::Corrupt(e.to_string()))?;
    if head.gain != 0 {
        decoder.set_gain(head.gain as i32).ok();
    }

    // What is left to drop at the start, and to deliver in total.
    let mut skip = head.pre_skip as usize;
    let mut remaining = end.map(|end| end.saturating_sub(head.pre_skip)).unwrap_or(u64::MAX);
    // The longest Opus packet is 120 ms.
    let mut pcm = vec![0i16; 5760 * channels];
    let mut mixed = Vec::with_capacity(5760 * 2);
    let mut seen_tags = false;
    let mut decoded_any = false;

    while remaining > 0 {
        let packet = match reader.read_packet() {
            Ok(Some(packet)) => packet,
            Ok(None) => break,
            // A file cut short still plays as far as it goes.
            Err(error) if !decoded_any => return Err(corrupt(error)),
            Err(_) => break,
        };
        if packet.stream_serial() != stream {
            continue;
        }
        if !seen_tags {
            // The second packet holds comments, not audio.
            seen_tags = true;
            if packet.data.starts_with(b"OpusTags") {
                continue;
            }
        }
        let frames = match decoder.decode(&packet.data, &mut pcm, false) {
            Ok(frames) => frames,
            // One bad packet becomes a moment of silence rather than the end.
            Err(_) => match decoder.decode(&[], &mut pcm, false) {
                Ok(frames) => frames,
                Err(_) => continue,
            },
        };
        decoded_any = true;
        let drop = skip.min(frames);
        skip -= drop;
        let keep = ((frames - drop) as u64).min(remaining) as usize;
        if keep == 0 {
            continue;
        }
        remaining = remaining.saturating_sub(keep as u64);
        let kept = &pcm[drop * channels..(drop + keep) * channels];
        let delivered = if channels == wanted {
            sink(kept)
        } else if channels == 2 {
            mixed.clear();
            mixed.extend(kept.chunks_exact(2).map(|pair| ((pair[0] as i32 + pair[1] as i32) / 2) as i16));
            sink(&mixed)
        } else {
            mixed.clear();
            mixed.extend(kept.iter().flat_map(|s| [*s, *s]));
            sink(&mixed)
        };
        if !delivered {
            break;
        }
    }
    if decoded_any { Ok(()) } else { Err(DecodeError::Corrupt("no audio in the file".into())) }
}

// -- everything else, through the system ------------------------------------

/// Linear resampler that keeps its place between chunks. Works on
/// interleaved frames of one or two channels.
struct Resampler {
    /// Input frames consumed per output frame.
    step: f64,
    /// Position of the next output frame, relative to the start of the
    /// chunk about to be fed (-1 is the last frame of the previous chunk).
    at: f64,
    last: [f32; 2],
    channels: usize,
}

impl Resampler {
    #[cfg(test)]
    fn new(from: f64) -> Self {
        Resampler::with_channels(from, 1)
    }

    fn with_channels(from: f64, channels: usize) -> Self {
        Resampler { step: from / RATE as f64, at: 0., last: [0.; 2], channels: channels.clamp(1, 2) }
    }

    fn feed(&mut self, input: &[f32], out: &mut Vec<i16>) {
        let channels = self.channels;
        let frames = input.len() / channels;
        if frames == 0 {
            return;
        }
        let last = self.last;
        let sample = |frame: isize, channel: usize| if frame < 0 { last[channel] } else { input[frame as usize * channels + channel] };
        while self.at < (frames - 1) as f64 {
            let base = self.at.floor();
            let t = (self.at - base) as f32;
            for channel in 0..channels {
                let value = sample(base as isize, channel) * (1. - t) + sample(base as isize + 1, channel) * t;
                out.push((value.clamp(-1., 1.) * 32767.) as i16);
            }
            self.at += self.step;
        }
        self.at -= frames as f64;
        for channel in 0..channels {
            self.last[channel] = input[(frames - 1) * channels + channel];
        }
    }
}

mod system {
    use std::{path::Path, ptr};

    use objc2::{
        class, msg_send,
        rc::{Retained, autoreleasepool},
        runtime::AnyObject,
    };
    use objc2_foundation::NSString;

    use super::{DecodeError, Resampler, Sink};
    use crate::media::playback::RATE;

    #[link(name = "AVFAudio", kind = "framework")]
    unsafe extern "C" {}

    struct Reader {
        file: Retained<AnyObject>,
        format: Retained<AnyObject>,
        rate: f64,
        channels: usize,
        frames: i64,
    }

    fn open(path: &Path) -> Option<Reader> {
        let path = NSString::from_str(path.to_str()?);
        unsafe {
            let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
            let file: Option<Retained<AnyObject>> = msg_send![
                msg_send![class!(AVAudioFile), alloc],
                initForReading: &*url,
                error: ptr::null_mut::<*mut AnyObject>(),
            ];
            let file = file?;
            let format: Retained<AnyObject> = msg_send![&*file, processingFormat];
            let rate: f64 = msg_send![&*format, sampleRate];
            let channels: u32 = msg_send![&*format, channelCount];
            let frames: i64 = msg_send![&*file, length];
            (rate > 0. && channels > 0).then_some(Reader { file, format, rate, channels: channels as usize, frames })
        }
    }

    pub fn total(path: &Path) -> Option<u64> {
        autoreleasepool(|_| {
            let reader = open(path)?;
            Some((reader.frames.max(0) as f64 * RATE as f64 / reader.rate).round() as u64)
        })
    }

    pub fn decode(path: &Path, wanted: usize, from: u64, sink: Sink) -> Result<(), DecodeError> {
        autoreleasepool(|_| {
            let reader = open(path).ok_or(DecodeError::Unsupported)?;
            if from > 0 {
                let position = ((from as f64 * reader.rate / RATE as f64).round() as i64).min(reader.frames.max(0));
                let _: () = unsafe { msg_send![&*reader.file, setFramePosition: position] };
            }
            const CHUNK: u32 = 16_384;
            let buffer: Option<Retained<AnyObject>> = unsafe {
                msg_send![
                    msg_send![class!(AVAudioPCMBuffer), alloc],
                    initWithPCMFormat: &*reader.format,
                    frameCapacity: CHUNK,
                ]
            };
            let buffer = buffer.ok_or(DecodeError::Unsupported)?;
            let mut resampler = Resampler::with_channels(reader.rate, wanted);
            let mut mixed = Vec::with_capacity(CHUNK as usize * wanted);
            let mut out = Vec::with_capacity(CHUNK as usize * 2 * wanted);
            let mut decoded_any = false;
            loop {
                // A chunk at a time, released as it goes: the decoder may
                // run as long as the track plays.
                let more = autoreleasepool(|_| -> Result<bool, DecodeError> {
                    let ok: bool =
                        unsafe { msg_send![&*reader.file, readIntoBuffer: &*buffer, error: ptr::null_mut::<*mut AnyObject>()] };
                    let frames: u32 = unsafe { msg_send![&*buffer, frameLength] };
                    if !ok || frames == 0 {
                        return Ok(false);
                    }
                    // The reader's working format is float, one buffer per channel.
                    let planes: *const *mut f32 = unsafe { msg_send![&*buffer, floatChannelData] };
                    if planes.is_null() {
                        return Err(DecodeError::Unsupported);
                    }
                    mixed.clear();
                    let plane = |channel: usize| unsafe { std::slice::from_raw_parts(*planes.add(channel) as *const f32, frames as usize) };
                    if wanted == 2 {
                        // Left and right as they are (a mono file on both sides).
                        let (left, right) = (plane(0), plane(if reader.channels > 1 { 1 } else { 0 }));
                        mixed.extend(left.iter().zip(right).flat_map(|(l, r)| [*l, *r]));
                    } else {
                        mixed.resize(frames as usize, 0f32);
                        for channel in 0..reader.channels {
                            for (sum, sample) in mixed.iter_mut().zip(plane(channel)) {
                                *sum += sample / reader.channels as f32;
                            }
                        }
                    }
                    out.clear();
                    resampler.feed(&mixed, &mut out);
                    decoded_any = true;
                    Ok(sink(&out))
                })?;
                if !more {
                    break;
                }
            }
            if decoded_any { Ok(()) } else { Err(DecodeError::Unsupported) }
        })
    }
}

// -- waveform -----------------------------------------------------------------

/// Unpack the loudness outline Telegram stores with a voice message: values
/// of 0..=31, five bits each, packed back to back starting from the low bits.
pub fn unpack_waveform(packed: &[u8]) -> Vec<u8> {
    let count = packed.len() * 8 / 5;
    (0..count)
        .map(|ix| {
            let bit = ix * 5;
            let (byte, shift) = (bit / 8, bit % 8);
            let low = packed[byte] as u16;
            let high = packed.get(byte + 1).copied().unwrap_or(0) as u16;
            (((high << 8 | low) >> shift) & 31) as u8
        })
        .collect()
}

/// The reverse of [`unpack_waveform`].
pub fn pack_waveform(values: &[u8]) -> Vec<u8> {
    let mut packed = vec![0u8; (values.len() * 5).div_ceil(8)];
    for (ix, value) in values.iter().enumerate() {
        let bit = ix * 5;
        let (byte, shift) = (bit / 8, bit % 8);
        let spread = ((*value & 31) as u16) << shift;
        packed[byte] |= spread as u8;
        if spread > 0xff {
            packed[byte + 1] |= (spread >> 8) as u8;
        }
    }
    packed
}

/// Outline of decoded audio in the same form: `bars` peak levels, 0..=31.
pub fn waveform_of(samples: &[i16], bars: usize) -> Vec<u8> {
    if samples.is_empty() || bars == 0 {
        return Vec::new();
    }
    let peaks: Vec<i32> = (0..bars)
        .map(|bar| {
            let (from, to) = (bar * samples.len() / bars, ((bar + 1) * samples.len() / bars).max(bar * samples.len() / bars + 1));
            samples[from..to.min(samples.len())].iter().map(|s| (*s as i32).abs()).max().unwrap_or(0)
        })
        .collect();
    let loudest = peaks.iter().copied().max().unwrap_or(0).max(1);
    peaks.iter().map(|peak| (peak * 31 / loudest) as u8).collect()
}

/// Squeeze or stretch an outline to exactly `bars` values, keeping peaks.
pub fn resample_waveform(values: &[u8], bars: usize) -> Vec<u8> {
    if values.is_empty() || bars == 0 {
        return vec![0; bars];
    }
    (0..bars)
        .map(|bar| {
            let from = bar * values.len() / bars;
            let to = ((bar + 1) * values.len() / bars).max(from + 1).min(values.len());
            values[from..to].iter().copied().max().unwrap_or(0)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn demo(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo").join(name)
    }

    #[test]
    fn waveform_values_are_five_bits_each() {
        // 1, 2, 3 packed from the low bits: 00001 00010 00011 -> 0x41 0x0c.
        assert_eq!(unpack_waveform(&[0b0100_0001, 0b0000_1100]), vec![1, 2, 3]);
        assert_eq!(unpack_waveform(&[0xff, 0xff, 0xff, 0xff, 0xff]), vec![31; 8]);
        assert_eq!(unpack_waveform(&[]), Vec::<u8>::new());
        // Telegram sends 100 values in 63 bytes.
        assert_eq!(unpack_waveform(&[0; 63]).len(), 100);
    }

    #[test]
    fn waveform_packing_round_trips() {
        let values: Vec<u8> = (0..100).map(|i| (i * 7 % 32) as u8).collect();
        let packed = pack_waveform(&values);
        assert_eq!(packed.len(), 63);
        assert_eq!(&unpack_waveform(&packed)[..100], &values[..]);
    }

    #[test]
    fn waveform_is_fitted_to_the_bars_available() {
        assert_eq!(resample_waveform(&[1, 9, 2, 3, 31, 0], 3), vec![9, 3, 31]);
        assert_eq!(resample_waveform(&[4, 8], 4), vec![4, 4, 8, 8]);
        assert_eq!(resample_waveform(&[], 3), vec![0, 0, 0]);
        assert_eq!(waveform_of(&[0, 100, -200, 50], 2), vec![15, 31]);
    }

    #[test]
    fn opus_voice_message_decodes_to_its_exact_length() {
        // 7.37 s of audio: the stream's last granule minus its pre-skip.
        let path = demo("voice1.oga");
        assert_eq!(total_samples(&path), Some(353_760));
        let mut samples = Vec::new();
        decode(&path, &mut |chunk| {
            samples.extend_from_slice(chunk);
            true
        })
        .unwrap();
        assert_eq!(samples.len(), 353_760);
        // Real audio, not silence.
        assert!(samples.iter().any(|s| s.abs() > 4000));

        let path = demo("voice2.oga");
        let mut count = 0;
        decode(&path, &mut |chunk| {
            count += chunk.len();
            true
        })
        .unwrap();
        assert_eq!(count, 222_720);
        assert_eq!(total_samples(&path), Some(222_720));
    }

    #[test]
    fn decoding_stops_when_the_listener_goes_away() {
        let mut calls = 0;
        decode(&demo("voice1.oga"), &mut |_| {
            calls += 1;
            false
        })
        .unwrap();
        assert_eq!(calls, 1);
    }

    #[test]
    fn other_formats_go_through_the_system_decoder() {
        // The demo video's soundtrack is AAC at 44.1 kHz: 5 s once resampled.
        let path = demo("note.mp4");
        let mut count = 0usize;
        decode(&path, &mut |chunk| {
            count += chunk.len();
            true
        })
        .unwrap();
        let expected = 5 * RATE as usize;
        assert!(count.abs_diff(expected) < 4800, "{count}");
        let total = total_samples(&path).unwrap() as usize;
        assert!(total.abs_diff(count) < 64, "{total} vs {count}");
    }

    #[test]
    fn files_that_are_not_audio_are_refused() {
        let path = demo("note.jpg");
        assert_eq!(decode(&path, &mut |_| true), Err(DecodeError::Unsupported));
        assert!(matches!(decode(Path::new("/nonexistent/voice.oga"), &mut |_| true), Err(DecodeError::Io(_))));
    }

    #[test]
    fn stereo_is_kept_or_made() {
        // A stereo file: left and right differ.
        let mut samples = Vec::new();
        decode_channels(&demo("track1.m4a"), 2, &mut |chunk| {
            samples.extend_from_slice(chunk);
            true
        })
        .unwrap();
        assert_eq!(samples.len() % 2, 0);
        let frames = samples.len() / 2;
        assert!(frames.abs_diff(12 * RATE as usize) < 4800, "{frames}");
        assert_eq!(total_samples(&demo("track1.m4a")).map(|t| (t as usize).abs_diff(frames) < 64), Some(true));
        assert!(samples.chunks(2).skip(RATE as usize).take(1000).any(|f| f[0] != f[1]));
        // A mono voice message comes out the same on both sides.
        let mut voice = Vec::new();
        decode_channels(&demo("voice2.oga"), 2, &mut |chunk| {
            voice.extend_from_slice(chunk);
            true
        })
        .unwrap();
        assert_eq!(voice.len(), 2 * 222_720);
        assert!(voice.chunks(2).all(|f| f[0] == f[1]));
    }

    #[test]
    fn decoding_can_start_part_way_in() {
        for (name, channels) in [("voice1.oga", 1), ("track1.m4a", 2)] {
            let path = demo(name);
            let mut whole = Vec::new();
            decode_channels(&path, channels, &mut |chunk| {
                whole.extend_from_slice(chunk);
                true
            })
            .unwrap();
            let from = 2 * RATE as usize;
            let mut rest = Vec::new();
            decode_from(&path, channels, from as u64, &mut |chunk| {
                rest.extend_from_slice(chunk);
                true
            })
            .unwrap();
            let expected = &whole[from * channels..];
            // Same length, give or take resampler rounding.
            assert!(rest.len().abs_diff(expected.len()) <= 64 * channels, "{name}: {} vs {}", rest.len(), expected.len());
            // And the same audio: compare a stretch a second further on.
            let at = RATE as usize * channels;
            let error: f64 = (0..2000).map(|i| (rest[at + i] as f64 - expected[at + i] as f64).abs()).sum::<f64>() / 2000.;
            assert!(error < 300., "{name}: {error}");
        }
    }

    #[test]
    fn stereo_resampling_keeps_the_sides_apart() {
        let mut resampler = Resampler::with_channels(44_100., 2);
        let mut out = Vec::new();
        let input: Vec<f32> = (0..4410).flat_map(|_| [0.5f32, -0.25]).collect();
        for _ in 0..10 {
            resampler.feed(&input, &mut out);
        }
        assert!((out.len() / 2).abs_diff(48_000) <= 2, "{}", out.len());
        assert!(out.chunks(2).skip(1).all(|f| (f[0] - 16383).abs() <= 1 && (f[1] + 8191).abs() <= 1));
    }

    #[test]
    fn resampling_keeps_duration_across_chunks() {
        let mut resampler = Resampler::new(44_100.);
        let mut out = Vec::new();
        let input = vec![0.5f32; 4410];
        for _ in 0..10 {
            resampler.feed(&input, &mut out);
        }
        assert!(out.len().abs_diff(48_000) <= 2, "{}", out.len());
        assert!(out.iter().skip(1).all(|s| (*s - 16383).abs() <= 1));
    }
}
