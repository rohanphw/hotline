//! Call sounds: the ringtone, the ringback heard while the other side rings,
//! and short chimes when a call connects or ends. All of them are
//! synthesized here, so there are no audio files to ship.
//!
//! One sound plays at a time, on the system's default output device. A new
//! sound replaces the one playing; `stop` silences it at once.

use std::{
    f32::consts::TAU,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    /// An incoming call; repeats until answered, declined or missed.
    Ringtone,
    /// Our outgoing call is ringing on the other side; repeats.
    Ringback,
    /// The call connected.
    Connected,
    /// The call ended.
    Ended,
}

impl Tone {
    pub fn looping(self) -> bool {
        matches!(self, Tone::Ringtone | Tone::Ringback)
    }

    /// Length of one period (looping sounds) or of the whole sound, in seconds.
    pub fn seconds(self) -> f32 {
        match self {
            Tone::Ringtone => 3.2,
            Tone::Ringback => 4.5,
            Tone::Connected => 0.5,
            Tone::Ended => 0.6,
        }
    }
}

/// A plucked, bell-like note: a quick attack, an exponential decay and a
/// quiet octave above for warmth, mixed into `out` from `start` seconds.
fn note(out: &mut [f32], rate: u32, start: f32, hz: f32, length: f32, gain: f32) {
    let rate_f = rate as f32;
    let first = (start * rate_f) as usize;
    let count = (length * rate_f) as usize;
    let attack = 0.008 * rate_f;
    // Fade the last 30 ms out completely so nothing clicks.
    let release = 0.03 * rate_f;
    for i in 0..count {
        let Some(slot) = out.get_mut(first + i) else { break };
        let t = i as f32 / rate_f;
        let rise = (i as f32 / attack).min(1.);
        let fall = ((count - i) as f32 / release).min(1.);
        let decay = (-t * 5.5 / length).exp();
        let wave = (TAU * hz * t).sin() + 0.25 * (TAU * 2. * hz * t).sin();
        *slot += wave * gain * rise * fall * decay;
    }
}

/// A steady tone made of two frequencies, faded in and out.
fn steady(out: &mut [f32], rate: u32, start: f32, length: f32, low: f32, high: f32, gain: f32) {
    let rate_f = rate as f32;
    let first = (start * rate_f) as usize;
    let count = (length * rate_f) as usize;
    let fade = 0.04 * rate_f;
    for i in 0..count {
        let Some(slot) = out.get_mut(first + i) else { break };
        let t = i as f32 / rate_f;
        let envelope = (i as f32 / fade).min(1.).min((count - i) as f32 / fade);
        *slot += ((TAU * low * t).sin() + (TAU * high * t).sin()) * 0.5 * gain * envelope;
    }
}

/// One period of `tone` (or all of it), mono, at `rate` samples per second.
pub fn render(tone: Tone, rate: u32) -> Vec<f32> {
    let mut out = vec![0.; (tone.seconds() * rate as f32) as usize];
    // A5, C#6, E6: a bright, friendly A-major arpeggio.
    const ARPEGGIO: [f32; 3] = [880., 1108.73, 1318.51];
    match tone {
        Tone::Ringtone => {
            for (round, offset) in [0., 0.75].into_iter().enumerate() {
                for (ix, hz) in ARPEGGIO.into_iter().enumerate() {
                    let gain = if round == 0 { 0.2 } else { 0.17 };
                    note(&mut out, rate, offset + ix as f32 * 0.13, hz, 0.55, gain);
                }
            }
        }
        // The familiar two-tone ring, kept soft.
        Tone::Ringback => steady(&mut out, rate, 0., 1.5, 440., 480., 0.12),
        Tone::Connected => {
            note(&mut out, rate, 0., 784., 0.3, 0.18);
            note(&mut out, rate, 0.1, 1046.5, 0.4, 0.18);
        }
        Tone::Ended => {
            note(&mut out, rate, 0., 1046.5, 0.3, 0.16);
            note(&mut out, rate, 0.12, 784., 0.3, 0.16);
            note(&mut out, rate, 0.24, 523.25, 0.36, 0.16);
        }
    }
    out
}

struct Playing {
    tone: Tone,
    /// Dropping the sender ends the playing thread.
    _stop: mpsc::Sender<()>,
    silenced: Arc<AtomicBool>,
    finished: Arc<AtomicBool>,
}

static CURRENT: Mutex<Option<Playing>> = Mutex::new(None);

/// Start `tone`, replacing whatever plays. A looping tone that is already
/// playing carries on undisturbed.
pub fn play(tone: Tone) {
    let mut current = CURRENT.lock().unwrap();
    if current.as_ref().is_some_and(|p| p.tone == tone && tone.looping() && !p.finished.load(Ordering::Relaxed)) {
        return;
    }
    if let Some(old) = current.take() {
        old.silenced.store(true, Ordering::Relaxed);
    }
    let (stop, wait) = mpsc::channel();
    let silenced = Arc::new(AtomicBool::new(false));
    let finished = Arc::new(AtomicBool::new(false));
    let (quiet, done) = (silenced.clone(), finished.clone());
    // Tests never touch the audio hardware.
    if !cfg!(test) {
        std::thread::Builder::new()
            .name("call-tone".into())
            .spawn(move || {
                sound(tone, &wait, quiet);
                done.store(true, Ordering::Relaxed);
            })
            .ok();
    }
    *current = Some(Playing { tone, _stop: stop, silenced, finished });
}

/// Silence whatever plays, at once.
pub fn stop() {
    if let Some(playing) = CURRENT.lock().unwrap().take() {
        playing.silenced.store(true, Ordering::Relaxed);
    }
}

/// Silence a ringtone or ringback, letting a short chime finish.
pub fn stop_ringing() {
    let mut current = CURRENT.lock().unwrap();
    if current.as_ref().is_some_and(|p| p.tone.looping())
        && let Some(playing) = current.take()
    {
        playing.silenced.store(true, Ordering::Relaxed);
    }
}

/// The sound playing (or last started and not yet stopped).
#[cfg(test)]
fn playing() -> Option<Tone> {
    CURRENT.lock().unwrap().as_ref().filter(|p| !p.finished.load(Ordering::Relaxed)).map(|p| p.tone)
}

/// Play `tone` on the default output device until it ends, `wait`'s sender
/// goes away, or `silenced` is set.
fn sound(tone: Tone, wait: &mpsc::Receiver<()>, silenced: Arc<AtomicBool>) {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    let Some(device) = cpal::default_host().default_output_device() else { return };
    let Ok(supported) = device.default_output_config() else { return };
    if supported.sample_format() != cpal::SampleFormat::F32 {
        return;
    }
    let config: cpal::StreamConfig = supported.into();
    let (channels, rate) = (config.channels as usize, config.sample_rate);
    let clip = render(tone, rate);
    let looping = tone.looping();
    let length = clip.len();
    let quiet = silenced.clone();
    let mut at = 0;
    let Ok(stream) = device.build_output_stream(
        config,
        move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
            for frame in out.chunks_mut(channels.max(1)) {
                let sample = if quiet.load(Ordering::Relaxed) || at >= length {
                    0.
                } else {
                    let sample = clip[at];
                    at += 1;
                    if looping && at == length {
                        at = 0;
                    }
                    sample
                };
                frame.fill(sample);
            }
        },
        |_error| {},
        None,
    ) else {
        return;
    };
    if stream.play().is_err() {
        return;
    }
    // Rings are stopped by the call changing state; the cap only guards
    // against a call that somehow never does.
    let limit = if looping { Duration::from_secs(120) } else { Duration::from_secs_f32(tone.seconds() + 0.2) };
    let deadline = std::time::Instant::now() + limit;
    while !silenced.load(Ordering::Relaxed) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            break;
        }
        match wait.recv_timeout(left.min(Duration::from_millis(50))) {
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            _ => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Tone; 4] = [Tone::Ringtone, Tone::Ringback, Tone::Connected, Tone::Ended];

    #[test]
    fn sounds_last_as_long_as_they_say_at_any_rate() {
        for rate in [44_100, 48_000, 96_000] {
            for tone in ALL {
                assert_eq!(render(tone, rate).len(), (tone.seconds() * rate as f32) as usize, "{tone:?} at {rate}");
            }
        }
    }

    #[test]
    fn sounds_are_audible_never_clip_and_start_and_end_quietly() {
        for tone in ALL {
            let samples = render(tone, 48_000);
            let peak = samples.iter().fold(0f32, |peak, s| peak.max(s.abs()));
            assert!(peak > 0.05 && peak < 0.9, "{tone:?} peak {peak}");
            // No click at the loop point or the end.
            assert!(samples[0].abs() < 0.01, "{tone:?} starts at {}", samples[0]);
            assert!(samples.last().unwrap().abs() < 0.01, "{tone:?} ends at {}", samples.last().unwrap());
        }
    }

    #[test]
    fn rings_leave_room_for_silence() {
        // Ringing that never pauses is grating: at least half of each period is quiet.
        for tone in [Tone::Ringtone, Tone::Ringback] {
            let samples = render(tone, 48_000);
            let quiet = samples.iter().filter(|s| s.abs() < 0.001).count();
            assert!(quiet * 2 > samples.len(), "{tone:?}: {quiet} of {}", samples.len());
        }
    }

    #[test]
    fn the_player_keeps_one_sound_and_stops_on_request() {
        // One test drives the shared player so parallel tests can't interleave.
        play(Tone::Ringtone);
        assert_eq!(playing(), Some(Tone::Ringtone));
        play(Tone::Ringtone);
        assert_eq!(playing(), Some(Tone::Ringtone));
        play(Tone::Ringback);
        assert_eq!(playing(), Some(Tone::Ringback));
        stop_ringing();
        assert_eq!(playing(), None);
        play(Tone::Ended);
        stop_ringing();
        assert_eq!(playing(), Some(Tone::Ended), "a chime is left to finish");
        stop();
        assert_eq!(playing(), None);
    }
}
