//! GIFs: Telegram sends them as short silent MP4s. The system decodes them
//! (in hardware where it can) through an asset reader on a background
//! thread; pictures come out in order, so going back means starting over.

use std::{
    ffi::{CStr, c_void},
    path::Path,
    sync::OnceLock,
    time::Duration,
};

use objc2::{Encode, Encoding, RefEncode, class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::NSString;

use super::{Decoder, Info, fit_in, frame_step, resize_bgra};

/// 'BGRA'
const PIXEL_FORMAT_BGRA: u32 = 0x4247_5241;
const LOCK_READ_ONLY: u64 = 1;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct Time {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

unsafe impl Encode for Time {
    const ENCODING: Encoding = Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

unsafe impl RefEncode for Time {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// `CMSampleBufferRef`'s pointee, so the message's return type matches what
/// the runtime declares (debug builds check).
#[repr(C)]
struct OpaqueSampleBuffer {
    _private: [u8; 0],
}

unsafe impl RefEncode for OpaqueSampleBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

/// `CMTimeRange`.
#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct TimeRange {
    start: Time,
    duration: Time,
}

unsafe impl Encode for TimeRange {
    const ENCODING: Encoding = Encoding::Struct("?", &[Time::ENCODING, Time::ENCODING]);
}

/// `kCMTimeFlags_Valid`, and with `kCMTimeFlags_PositiveInfinity`.
const TIME_VALID: u32 = 1;
const TIME_INFINITE: u32 = 1 | 4;
/// Time units per second for the reader's start time.
const TIMESCALE: i32 = 600;

/// Where a reader that should first hand out picture `index` starts: half
/// a picture early, so rounding never skips it.
fn start_time(index: usize, fps: f32) -> Time {
    let seconds = ((index as f64 - 0.5) / fps.max(1.) as f64).max(0.);
    Time { value: (seconds * TIMESCALE as f64).round() as i64, timescale: TIMESCALE, flags: TIME_VALID, epoch: 0 }
}

/// Going forward by fewer pictures than this reads through them; further
/// (or backwards) starts a new reader at the right time.
const SEEK_AFTER: usize = 15;

/// Core Media and Core Video calls, looked up once at run time (the
/// frameworks are linked by the video player already).
struct Calls {
    image_buffer: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    lock: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    unlock: unsafe extern "C" fn(*mut c_void, u64) -> i32,
    base: unsafe extern "C" fn(*mut c_void) -> *const u8,
    stride: unsafe extern "C" fn(*mut c_void) -> usize,
    width: unsafe extern "C" fn(*mut c_void) -> usize,
    height: unsafe extern "C" fn(*mut c_void) -> usize,
    release: unsafe extern "C" fn(*mut c_void),
}

fn calls() -> Option<&'static Calls> {
    static CALLS: OnceLock<Option<Calls>> = OnceLock::new();
    CALLS
        .get_or_init(|| unsafe {
            let find = |name: &CStr| {
                let symbol = libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr());
                (!symbol.is_null()).then_some(symbol)
            };
            Some(Calls {
                image_buffer: std::mem::transmute::<*mut c_void, _>(find(c"CMSampleBufferGetImageBuffer")?),
                lock: std::mem::transmute::<*mut c_void, _>(find(c"CVPixelBufferLockBaseAddress")?),
                unlock: std::mem::transmute::<*mut c_void, _>(find(c"CVPixelBufferUnlockBaseAddress")?),
                base: std::mem::transmute::<*mut c_void, _>(find(c"CVPixelBufferGetBaseAddress")?),
                stride: std::mem::transmute::<*mut c_void, _>(find(c"CVPixelBufferGetBytesPerRow")?),
                width: std::mem::transmute::<*mut c_void, _>(find(c"CVPixelBufferGetWidth")?),
                height: std::mem::transmute::<*mut c_void, _>(find(c"CVPixelBufferGetHeight")?),
                release: std::mem::transmute::<*mut c_void, _>(find(c"CFRelease")?),
            })
        })
        .as_ref()
}

struct Mp4 {
    asset: Retained<AnyObject>,
    track: Retained<AnyObject>,
    reader: Option<(Retained<AnyObject>, Retained<AnyObject>)>,
    /// Index of the next picture the reader will hand out.
    next: usize,
    step: usize,
    /// Pictures in the file.
    count: usize,
    fps: f32,
    info: Info,
}

// The objects are only used by the thread holding the decoder's lock.
unsafe impl Send for Mp4 {}

pub fn open(path: &Path, box_w: u32, box_h: u32) -> Option<Box<dyn Decoder>> {
    calls()?;
    let path = NSString::from_str(path.to_str()?);
    unsafe {
        let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
        let asset: Option<Retained<AnyObject>> = msg_send![class!(AVURLAsset), URLAssetWithURL: &*url, options: std::ptr::null::<AnyObject>()];
        let asset = asset?;
        let media = NSString::from_str("vide");
        let tracks: Option<Retained<AnyObject>> = msg_send![&*asset, tracksWithMediaType: &*media];
        let track: Option<Retained<AnyObject>> = msg_send![&*tracks?, firstObject];
        let track = track?;
        let fps: f32 = msg_send![&*track, nominalFrameRate];
        let fps = if fps.is_finite() && fps > 1. { fps } else { 25. };
        let duration: Time = msg_send![&*asset, duration];
        let (value, timescale) = (duration.value, duration.timescale);
        let seconds = if timescale > 0 { value as f64 / timescale as f64 } else { 0. };
        let count = ((seconds * fps as f64).round() as usize).clamp(1, 3000);
        let step = frame_step(fps);
        let mut decoder = Mp4 {
            asset,
            track,
            reader: None,
            next: 0,
            step,
            count,
            fps,
            info: Info { frames: count.div_ceil(step), frame_time: Duration::from_secs_f32(step as f32 / fps), width: 1, height: 1 },
        };
        // The first picture tells the real size.
        let (w, h, _) = decoder.read_next(true)?;
        let (width, height) = fit_in(w as f32, h as f32, box_w, box_h);
        decoder.info.width = width;
        decoder.info.height = height;
        decoder.reader = None;
        decoder.next = 0;
        Some(Box::new(decoder))
    }
}

impl Mp4 {
    /// A new reader whose first picture is number `from`.
    fn start(&mut self, from: usize) -> Option<()> {
        unsafe {
            let reader: Option<Retained<AnyObject>> =
                msg_send![class!(AVAssetReader), assetReaderWithAsset: &*self.asset, error: std::ptr::null_mut::<*mut AnyObject>()];
            let reader = reader?;
            let format: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithUnsignedInt: PIXEL_FORMAT_BGRA];
            let key = NSString::from_str("PixelFormatType");
            let settings: Retained<AnyObject> = msg_send![class!(NSDictionary), dictionaryWithObject: &*format, forKey: &*key];
            let output: Option<Retained<AnyObject>> =
                msg_send![class!(AVAssetReaderTrackOutput), assetReaderTrackOutputWithTrack: &*self.track, outputSettings: &*settings];
            let output = output?;
            let _: () = msg_send![&*output, setAlwaysCopiesSampleData: false];
            let can_add: bool = msg_send![&*reader, canAddOutput: &*output];
            if !can_add {
                return None;
            }
            let _: () = msg_send![&*reader, addOutput: &*output];
            if from > 0 {
                let range = TimeRange { start: start_time(from, self.fps), duration: Time { value: 0, timescale: 0, flags: TIME_INFINITE, epoch: 0 } };
                let _: () = msg_send![&*reader, setTimeRange: range];
            }
            let started: bool = msg_send![&*reader, startReading];
            if !started {
                return None;
            }
            self.reader = Some((reader, output));
            self.next = from;
            Some(())
        }
    }

    /// Take the next picture from the reader; copy its pixels if `keep`.
    fn read_next(&mut self, keep: bool) -> Option<(u32, u32, Vec<u8>)> {
        let calls = calls()?;
        if self.reader.is_none() {
            self.start(0)?;
        }
        let (_, output) = self.reader.as_ref()?;
        unsafe {
            let sample: *mut OpaqueSampleBuffer = msg_send![&**output, copyNextSampleBuffer];
            let sample = sample.cast::<c_void>();
            if sample.is_null() {
                return None;
            }
            self.next += 1;
            let picture = if keep {
                let buffer = (calls.image_buffer)(sample);
                if buffer.is_null() { None } else { copy_pixels(calls, buffer) }
            } else {
                Some((0, 0, Vec::new()))
            };
            (calls.release)(sample);
            picture
        }
    }
}

unsafe fn copy_pixels(calls: &Calls, buffer: *mut c_void) -> Option<(u32, u32, Vec<u8>)> {
    unsafe {
        if (calls.lock)(buffer, LOCK_READ_ONLY) != 0 {
            return None;
        }
        let (width, height, stride) = ((calls.width)(buffer), (calls.height)(buffer), (calls.stride)(buffer));
        let base = (calls.base)(buffer);
        let ok = !base.is_null() && width > 0 && height > 0 && stride >= width * 4 && width <= 4096 && height <= 4096;
        let picture = ok.then(|| {
            let mut bgra = Vec::with_capacity(width * height * 4);
            for row in 0..height {
                bgra.extend_from_slice(std::slice::from_raw_parts(base.add(row * stride), width * 4));
            }
            (width as u32, height as u32, bgra)
        });
        (calls.unlock)(buffer, LOCK_READ_ONLY);
        picture
    }
}

impl Decoder for Mp4 {
    fn info(&self) -> Info {
        self.info
    }

    fn frame(&mut self, index: usize) -> Option<Vec<u8>> {
        let target = (index * self.step).min(self.count.saturating_sub(1));
        if target < self.next || target >= self.next + SEEK_AFTER || self.reader.is_none() {
            // Start where the picture is rather than decoding everything before it.
            self.reader = None;
            if self.start(target).is_none() {
                self.start(0)?;
            }
        }
        while self.next < target {
            self.read_next(false)?;
        }
        let (w, h, bgra) = self.read_next(true)?;
        Some(resize_bgra(&bgra, w, h, self.info.width, self.info.height))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/clip.mp4")
    }

    fn difference(a: &[u8], b: &[u8]) -> f64 {
        a.iter().zip(b).map(|(x, y)| x.abs_diff(*y) as f64).sum::<f64>() / a.len().max(1) as f64
    }

    #[test]
    fn jumping_ahead_or_back_starts_a_reader_where_the_picture_is() {
        let mut sequential = open(&clip(), 64, 64).unwrap();
        let frames = sequential.info().frames;
        assert!(frames > SEEK_AFTER + 5, "{frames}");
        let far = frames - 3;
        let mut expected = Vec::new();
        for index in 0..=far {
            let frame = sequential.frame(index).unwrap();
            if index == far || index == 2 {
                expected.push(frame);
            }
        }
        // Straight to a late picture, then back to an early one.
        let mut jumping = open(&clip(), 64, 64).unwrap();
        let late = jumping.frame(far).unwrap();
        let early = jumping.frame(2).unwrap();
        assert!(difference(&late, &expected[1]) < 6., "{}", difference(&late, &expected[1]));
        assert!(difference(&early, &expected[0]) < 6., "{}", difference(&early, &expected[0]));
    }

    #[test]
    fn start_times_land_half_a_picture_early() {
        let t = start_time(10, 25.);
        assert_eq!({ t.value }, 228);
        assert_eq!({ t.timescale }, TIMESCALE);
        assert_eq!({ start_time(0, 25.).value }, 0);
    }
}
