//! Playing an ordinary video in the media viewer: the system player decodes
//! it, keeps sound and picture in step and plays the sound; each picture is
//! handed over as the system's own buffer, which the UI draws directly (no
//! copying of pixels).
//!
//! The file is either on disk or still downloading ([`Movie::stream`]),
//! read through [`super::loader`].
//!
//! Main thread only, like the player it wraps.

use std::{path::Path, ptr, sync::Arc};

use objc2::{
    Encode, Encoding, RefEncode, class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool},
};
use objc2_core_foundation::CFRetained;
use objc2_core_video::{
    CVPixelBuffer, kCVPixelBufferMetalCompatibilityKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
};
use objc2_foundation::NSString;

use super::loader::{Source, Streamed};

#[link(name = "AVFoundation", kind = "framework")]
#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {}

/// The system's picture buffer, as the player's methods declare it.
#[repr(C)]
struct PixelBuffer {
    _opaque: [u8; 0],
}

unsafe impl RefEncode for PixelBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
}

/// CoreMedia's time: `value / timescale` seconds.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

const TIME_VALID: u32 = 1;

impl Time {
    fn seconds(self) -> Option<f64> {
        let (value, scale, flags) = (self.value, self.timescale, self.flags);
        // Valid, and not indefinite or infinite (bits 1 to 4).
        (flags & TIME_VALID != 0 && flags & 0b1_1110 == 0 && scale > 0).then(|| value as f64 / scale as f64)
    }

    fn at(seconds: f64) -> Time {
        const SCALE: i32 = 600;
        Time { value: (seconds.max(0.) * SCALE as f64).round() as i64, timescale: SCALE, flags: TIME_VALID, epoch: 0 }
    }

    fn zero() -> Time {
        Time { value: 0, timescale: 1, flags: TIME_VALID, epoch: 0 }
    }
}

unsafe impl Encode for Time {
    const ENCODING: Encoding = Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

unsafe impl RefEncode for Time {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

#[repr(C)]
#[derive(Clone, Copy)]
struct TimeRange {
    start: Time,
    duration: Time,
}

unsafe impl Encode for TimeRange {
    const ENCODING: Encoding = Encoding::Struct("?", &[Time::ENCODING, Time::ENCODING]);
}

/// A decoded picture, ready for the UI's `surface` element.
pub type Picture = CFRetained<CVPixelBuffer>;

pub struct Movie {
    player: Retained<AnyObject>,
    output: Retained<AnyObject>,
    /// Present while the file is read through the loader.
    streamed: Option<Streamed>,
    /// What was asked for: the player's own rate drops to zero at the end
    /// and while it waits for data.
    playing: bool,
    speed: f32,
}

impl Movie {
    /// A video file on disk, paused at its start.
    pub fn open(path: &Path) -> Option<Movie> {
        let path = NSString::from_str(path.to_str()?);
        unsafe {
            let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
            let item: Option<Retained<AnyObject>> = msg_send![class!(AVPlayerItem), playerItemWithURL: &*url];
            Movie::with_item(item?, None)
        }
    }

    /// A video that is still downloading, read through `source` as it
    /// arrives.
    pub fn stream(file_id: i32, source: Arc<Source>) -> Option<Movie> {
        let streamed = Streamed::open(file_id, source)?;
        let item = streamed.item.clone();
        Movie::with_item(item, Some(streamed))
    }

    fn with_item(item: Retained<AnyObject>, streamed: Option<Streamed>) -> Option<Movie> {
        unsafe {
            // Pictures in the layout the UI's video surface draws (two-plane
            // YCbCr), in buffers the GPU can read without a copy.
            let format: Retained<AnyObject> =
                msg_send![class!(NSNumber), numberWithUnsignedInt: kCVPixelFormatType_420YpCbCr8BiPlanarFullRange];
            let yes: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithBool: true];
            let format_key: &AnyObject = &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const AnyObject);
            let metal_key: &AnyObject = &*(kCVPixelBufferMetalCompatibilityKey as *const _ as *const AnyObject);
            let attributes: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), dictionary];
            let _: () = msg_send![&*attributes, setObject: &*format, forKey: format_key];
            let _: () = msg_send![&*attributes, setObject: &*yes, forKey: metal_key];
            let output: Option<Retained<AnyObject>> =
                msg_send![msg_send![class!(AVPlayerItemVideoOutput), alloc], initWithPixelBufferAttributes: &*attributes];
            let output = output?;
            let _: () = msg_send![&*item, addOutput: &*output];
            let player: Option<Retained<AnyObject>> = msg_send![class!(AVPlayer), playerWithPlayerItem: &*item];
            let player = player?;
            // Start as soon as there is enough to play, rather than waiting
            // for a margin AVFoundation picks (it is far too cautious for a
            // download it doesn't know is coming).
            let _: () = msg_send![&*player, setAutomaticallyWaitsToMinimizeStalling: streamed.is_none()];
            Some(Movie { player, output, streamed, playing: false, speed: 1. })
        }
    }

    pub fn play(&mut self) {
        self.playing = true;
        // Played to the end: start over.
        if self.duration().is_some_and(|duration| self.position() >= duration - 0.05) {
            self.seek(0.);
        }
        unsafe {
            let _: () = msg_send![&*self.player, setRate: self.speed];
        }
    }

    pub fn pause(&mut self) {
        self.playing = false;
        unsafe {
            let _: () = msg_send![&*self.player, pause];
        }
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn set_speed(&mut self, speed: f32) {
        self.speed = speed.clamp(0.5, 2.);
        if self.playing {
            unsafe {
                let _: () = msg_send![&*self.player, setRate: self.speed];
            }
        }
    }

    /// 0 to 1.
    pub fn set_volume(&mut self, volume: f32) {
        unsafe {
            let _: () = msg_send![&*self.player, setVolume: volume.clamp(0., 1.)];
        }
    }

    pub fn set_muted(&mut self, muted: bool) {
        unsafe {
            let _: () = msg_send![&*self.player, setMuted: Bool::new(muted)];
        }
    }

    /// Jump to `seconds` in, exactly (not to the nearest key frame).
    pub fn seek(&mut self, seconds: f64) {
        let target = Time::at(seconds);
        unsafe {
            let _: () = msg_send![&*self.player, seekToTime: target, toleranceBefore: Time::zero(), toleranceAfter: Time::zero()];
        }
    }

    /// Seconds played so far.
    pub fn position(&self) -> f64 {
        let now: Time = unsafe { msg_send![&*self.player, currentTime] };
        now.seconds().unwrap_or(0.).max(0.)
    }

    fn item(&self) -> Option<Retained<AnyObject>> {
        unsafe { msg_send![&*self.player, currentItem] }
    }

    /// Length in seconds, once the file has been read far enough to know.
    pub fn duration(&self) -> Option<f64> {
        let item = self.item()?;
        let duration: Time = unsafe { msg_send![&*item, duration] };
        duration.seconds().filter(|d| d.is_finite() && *d > 0.)
    }

    /// The stretch around the play position the player has loaded, in
    /// seconds (start, end).
    pub fn buffered(&self) -> Option<(f64, f64)> {
        let item = self.item()?;
        let position = self.position();
        unsafe {
            let ranges: Retained<AnyObject> = msg_send![&*item, loadedTimeRanges];
            let count: usize = msg_send![&*ranges, count];
            let mut best: Option<(f64, f64)> = None;
            for ix in 0..count {
                let value: Retained<AnyObject> = msg_send![&*ranges, objectAtIndex: ix];
                let range: TimeRange = msg_send![&*value, CMTimeRangeValue];
                let (Some(start), Some(length)) = (range.start.seconds(), range.duration.seconds()) else { continue };
                let span = (start, start + length);
                // The one holding the play position, else the first after it.
                let better = match best {
                    None => true,
                    Some(current) => span.0 <= position && position <= span.1 && !(current.0 <= position && position <= current.1),
                };
                if better {
                    best = Some(span);
                }
            }
            best
        }
    }

    /// The file turned out not to be playable here.
    pub fn failed(&self) -> bool {
        match self.item() {
            Some(item) => {
                let status: isize = unsafe { msg_send![&*item, status] };
                status == 2
            }
            None => true,
        }
    }

    /// Played to the end (and stopped there).
    pub fn ended(&self) -> bool {
        if !self.playing {
            return false;
        }
        let rate: f32 = unsafe { msg_send![&*self.player, rate] };
        rate == 0. && self.duration().is_some_and(|duration| self.position() >= duration - 0.05)
    }

    /// Waiting for more of the file to arrive.
    pub fn stalled(&self) -> bool {
        // AVPlayerTimeControlStatusWaitingToPlayAtSpecifiedRate
        let status: isize = unsafe { msg_send![&*self.player, timeControlStatus] };
        self.playing && status == 1
    }

    /// The picture for now, if it changed since the last call.
    pub fn picture(&self) -> Option<Picture> {
        unsafe {
            let item_time: Time = msg_send![&*self.output, itemTimeForHostTime: host_time()];
            let fresh: bool = msg_send![&*self.output, hasNewPixelBufferForItemTime: item_time];
            if !fresh {
                return None;
            }
            let buffer: *mut PixelBuffer = msg_send![
                &*self.output,
                copyPixelBufferForItemTime: item_time,
                itemTimeForDisplay: ptr::null_mut::<Time>()
            ];
            // The copy is ours to release, which CFRetained does.
            ptr::NonNull::new(buffer.cast::<CVPixelBuffer>()).map(|buffer| CFRetained::from_raw(buffer))
        }
    }

    /// The loader's view of the file, when streaming.
    pub fn source(&self) -> Option<&Arc<Source>> {
        self.streamed.as_ref().map(|s| &s.source)
    }
}

/// The current host clock, as the video output wants it.
fn host_time() -> f64 {
    unsafe extern "C" {
        fn CACurrentMediaTime() -> f64;
    }
    unsafe { CACurrentMediaTime() }
}

#[link(name = "QuartzCore", kind = "framework")]
unsafe extern "C" {}

impl Drop for Movie {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.player, pause];
            let _: () = msg_send![&*self.player, replaceCurrentItemWithPlayerItem: ptr::null::<AnyObject>()];
        }
        // The loader goes after the player has let go of the item.
        self.streamed = None;
    }
}

/// Fraction of `duration` that `seconds` is, for drawing.
pub fn share(seconds: f64, duration: f64) -> f32 {
    if duration <= 0. { 0. } else { (seconds / duration).clamp(0., 1.) as f32 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_convert_both_ways() {
        let t = Time::at(2.5);
        assert_eq!(t.seconds(), Some(2.5));
        assert_eq!(Time::at(-3.).seconds(), Some(0.));
        assert_eq!(Time::zero().seconds(), Some(0.));
        // Invalid and indefinite times have no value in seconds.
        assert_eq!(Time { value: 10, timescale: 1, flags: 0, epoch: 0 }.seconds(), None);
        assert_eq!(Time { value: 0, timescale: 0, flags: TIME_VALID | 0b1_0000, epoch: 0 }.seconds(), None);
        assert_eq!(share(5., 20.), 0.25);
        assert_eq!(share(5., 0.), 0.);
        assert_eq!(share(50., 20.), 1.);
    }

    /// Every call the viewer makes, short of playing (which would make a
    /// sound), is one the system player takes. (Its loading is reported on
    /// the main thread's run loop, which tests don't run, so what it has
    /// loaded is not checked here; the loader's tests read the file.)
    #[test]
    fn a_video_opens_and_answers_without_playing() {
        let clip = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/clip.mp4");
        let mut movie = Movie::open(&clip).expect("a player");
        movie.set_volume(0.);
        movie.set_muted(true);
        movie.set_speed(1.5);
        movie.seek(2.);
        assert!(!movie.is_playing() && !movie.ended() && !movie.stalled());
        assert!(!movie.failed());
        assert!(movie.duration().is_none_or(|d| (d - 6.).abs() < 0.1));
        assert!(movie.position() >= 0.);
        let _ = (movie.buffered(), movie.picture());
        assert!(movie.source().is_none());
        drop(movie);

        let total = std::fs::metadata(&clip).unwrap().len() as i64;
        let streamed = Movie::stream(9005, Source::new(total)).expect("a streamed player");
        assert!(streamed.source().is_some() && !streamed.failed());
    }
}
