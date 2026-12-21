//! Playing a video message: the system player decodes it and plays its
//! sound, and hands over each picture as plain pixels for the UI to draw.
//!
//! Main thread only, like the player it wraps.

use std::{ffi::c_void, path::Path, ptr};

use objc2::{
    Encode, Encoding, RefEncode, class, msg_send,
    rc::Retained,
    runtime::AnyObject,
};
use objc2_foundation::NSString;

#[link(name = "AVFoundation", kind = "framework")]
#[link(name = "CoreMedia", kind = "framework")]
#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    fn CMTimeGetSeconds(time: CMTime) -> f64;
    fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: *mut c_void) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetWidth(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(buffer: *mut c_void) -> usize;
    fn CVPixelBufferRelease(buffer: *mut CVBuffer);
    static kCVPixelBufferPixelFormatTypeKey: *const AnyObject;
}

/// The system's picture buffer, only ever handled by pointer.
#[repr(C)]
struct CVBuffer {
    _opaque: [u8; 0],
}

unsafe impl RefEncode for CVBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("__CVBuffer", &[]));
}

/// 'BGRA'
const PIXEL_FORMAT_BGRA: u32 = 0x4247_5241;
const LOCK_READ_ONLY: u64 = 1;

#[repr(C, packed(4))]
#[derive(Clone, Copy)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

unsafe impl Encode for CMTime {
    const ENCODING: Encoding = Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

unsafe impl RefEncode for CMTime {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

/// One picture of the video: `width` x `height` pixels, four bytes each in
/// blue, green, red, alpha order.
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

pub struct Video {
    player: Retained<AnyObject>,
    output: Retained<AnyObject>,
    /// What was asked for: the player's own rate drops to zero at the end.
    playing: bool,
}

impl Video {
    /// Open a video file, paused at its start. None if the path is unusable.
    pub fn open(path: &Path) -> Option<Video> {
        let path = NSString::from_str(path.to_str()?);
        unsafe {
            let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
            let item: Option<Retained<AnyObject>> = msg_send![class!(AVPlayerItem), playerItemWithURL: &*url];
            let item = item?;
            // Pictures as BGRA, the layout the UI's images use.
            let format: Retained<AnyObject> = msg_send![class!(NSNumber), numberWithUnsignedInt: PIXEL_FORMAT_BGRA];
            let attributes: Retained<AnyObject> =
                msg_send![class!(NSDictionary), dictionaryWithObject: &*format, forKey: kCVPixelBufferPixelFormatTypeKey];
            let output: Option<Retained<AnyObject>> =
                msg_send![msg_send![class!(AVPlayerItemVideoOutput), alloc], initWithPixelBufferAttributes: &*attributes];
            let output = output?;
            let _: () = msg_send![&*item, addOutput: &*output];
            let player: Option<Retained<AnyObject>> = msg_send![class!(AVPlayer), playerWithPlayerItem: &*item];
            Some(Video { player: player?, output, playing: false })
        }
    }

    pub fn play(&mut self) {
        self.playing = true;
        unsafe {
            let _: () = msg_send![&*self.player, play];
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

    fn now(&self) -> CMTime {
        unsafe { msg_send![&*self.player, currentTime] }
    }

    /// Seconds played so far.
    pub fn position(&self) -> f64 {
        let seconds = unsafe { CMTimeGetSeconds(self.now()) };
        if seconds.is_finite() { seconds.max(0.) } else { 0. }
    }

    /// Length in seconds, once the file has been read far enough to know.
    pub fn duration(&self) -> Option<f64> {
        unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![&*self.player, currentItem];
            let duration: CMTime = msg_send![&*item?, duration];
            let seconds = CMTimeGetSeconds(duration);
            (seconds.is_finite() && seconds > 0.).then_some(seconds)
        }
    }

    /// True once playback ran to the end (or the file turned out unplayable).
    pub fn ended(&self) -> bool {
        if !self.playing {
            return false;
        }
        let rate: f32 = unsafe { msg_send![&*self.player, rate] };
        if rate != 0. {
            return false;
        }
        // The player stops itself at the end; a failed item never starts.
        let failed = unsafe {
            let item: Option<Retained<AnyObject>> = msg_send![&*self.player, currentItem];
            match item {
                Some(item) => {
                    let status: isize = msg_send![&*item, status];
                    status == 2
                }
                None => true,
            }
        };
        failed || self.duration().is_some_and(|duration| self.position() >= duration - 0.25)
    }

    /// The picture to show now, if it changed since the last call.
    pub fn frame(&self) -> Option<Frame> {
        unsafe {
            let time = self.now();
            let fresh: bool = msg_send![&*self.output, hasNewPixelBufferForItemTime: time];
            if !fresh {
                return None;
            }
            let buffer: *mut CVBuffer =
                msg_send![&*self.output, copyPixelBufferForItemTime: time, itemTimeForDisplay: ptr::null_mut::<CMTime>()];
            if buffer.is_null() {
                return None;
            }
            let frame = copy_pixels(buffer.cast());
            CVPixelBufferRelease(buffer);
            frame
        }
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.player, pause];
            let _: () = msg_send![&*self.player, replaceCurrentItemWithPlayerItem: ptr::null::<AnyObject>()];
        }
    }
}

unsafe fn copy_pixels(buffer: *mut c_void) -> Option<Frame> {
    unsafe {
        if CVPixelBufferLockBaseAddress(buffer, LOCK_READ_ONLY) != 0 {
            return None;
        }
        let (width, height) = (CVPixelBufferGetWidth(buffer), CVPixelBufferGetHeight(buffer));
        let stride = CVPixelBufferGetBytesPerRow(buffer);
        let base = CVPixelBufferGetBaseAddress(buffer).cast::<u8>();
        let frame = (!base.is_null() && width > 0 && height > 0 && stride >= width * 4 && width <= 4096 && height <= 4096).then(|| {
            // Rows may be padded: copy the picture part of each.
            let mut bgra = Vec::with_capacity(width * height * 4);
            for row in 0..height {
                bgra.extend_from_slice(std::slice::from_raw_parts(base.add(row * stride), width * 4));
            }
            Frame { width: width as u32, height: height as u32, bgra }
        });
        CVPixelBufferUnlockBaseAddress(buffer, LOCK_READ_ONLY);
        frame
    }
}
