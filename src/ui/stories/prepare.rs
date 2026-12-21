//! Getting a chosen file into the shape Telegram wants for a story: a photo
//! becomes a 1080x1920 JPEG (the picture fitted in, the rest filled with a
//! blurred, darkened copy of it), and a video that isn't already a 720x1280
//! MPEG-4 is converted to one (H.264, a key frame every second, index first
//! so it can stream).
//!
//! Runs off the main thread. What it writes goes into one temporary folder,
//! which the caller empties once the upload is over.

use std::{
    ffi::c_void,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{Mutex, mpsc},
    time::Duration,
};

use block2::RcBlock;
use objc2::{
    Encode, Encoding, RefEncode, class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::AnyObject,
};
use objc2_core_video::{kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange};
use objc2_foundation::NSString;

pub const PHOTO_W: u32 = 1080;
pub const PHOTO_H: u32 = 1920;
pub const PHOTO_MAX_BYTES: u64 = 10 * 1024 * 1024;
pub const VIDEO_W: u32 = 720;
pub const VIDEO_H: u32 = 1280;
/// A little over 60 s, for rounding in the file's own duration.
pub const VIDEO_MAX_SECONDS: f64 = 60.5;
const VIDEO_FPS: i32 = 30;
const VIDEO_BITRATE: i64 = 2_500_000;

/// A file ready to post.
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    pub path: PathBuf,
    /// Written here; to be deleted once posted.
    pub temporary: bool,
    /// Seconds, for a video.
    pub duration: f64,
}

// ---------------------------------------------------------------------------
// Geometry and checks
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

fn scaled(w: f64, h: f64, frame_w: f64, frame_h: f64, scale: f64) -> Rect {
    let (sw, sh) = (w * scale, h * scale);
    Rect { x: (frame_w - sw) / 2., y: (frame_h - sh) / 2., w: sw, h: sh }
}

/// A `w` x `h` picture scaled to fit inside the frame, keeping its shape,
/// centred (larger or smaller as needed).
pub fn fit(w: f64, h: f64, frame_w: f64, frame_h: f64) -> Rect {
    if w <= 0. || h <= 0. {
        return Rect { x: 0., y: 0., w: frame_w, h: frame_h };
    }
    scaled(w, h, frame_w, frame_h, (frame_w / w).min(frame_h / h))
}

/// The same picture scaled to cover the whole frame (for the backdrop).
pub fn cover(w: f64, h: f64, frame_w: f64, frame_h: f64) -> Rect {
    if w <= 0. || h <= 0. {
        return Rect { x: 0., y: 0., w: frame_w, h: frame_h };
    }
    scaled(w, h, frame_w, frame_h, (frame_w / w).max(frame_h / h))
}

/// Whether the fitted picture leaves bands to fill.
pub fn needs_backdrop(fitted: Rect, frame_w: f64, frame_h: f64) -> bool {
    fitted.w < frame_w - 0.5 || fitted.h < frame_h - 0.5
}

/// Whether a photo can be posted as it is: a JPEG of exactly the story size,
/// upright, within the size limit.
pub fn photo_conformant(jpeg: bool, width: u32, height: u32, upright: bool, bytes: u64) -> bool {
    jpeg && upright && width == PHOTO_W && height == PHOTO_H && bytes <= PHOTO_MAX_BYTES
}

/// What is known of a video file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoFacts {
    /// An MPEG-4 file (not QuickTime).
    pub mp4: bool,
    /// The picture's codec, as a four-character code.
    pub codec: u32,
    /// Stored size, before any rotation.
    pub width: u32,
    pub height: u32,
    /// Stored sideways or flipped, to be turned when played.
    pub rotated: bool,
    pub seconds: f64,
}

/// Whether a video can be posted as it is: an upright 720x1280 MPEG-4 in
/// H.264 or H.265 within 60 seconds. (How often it has key frames can't be
/// read cheaply; files that pass are taken as they are.)
pub fn video_conformant(facts: &VideoFacts) -> bool {
    let codec_ok = [*b"avc1", *b"hvc1", *b"hev1"].iter().any(|c| u32::from_be_bytes(*c) == facts.codec);
    facts.mp4
        && codec_ok
        && !facts.rotated
        && facts.width == VIDEO_W
        && facts.height == VIDEO_H
        && facts.seconds <= VIDEO_MAX_SECONDS
}

pub fn is_mp4(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_lowercase().as_str(), "mp4" | "m4v"))
}

/// A 2D affine transform as Core Graphics lays it out: a point (x, y) goes
/// to (a·x + c·y + tx, b·x + d·y + ty).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub tx: f64,
    pub ty: f64,
}

unsafe impl Encode for Affine {
    const ENCODING: Encoding = Encoding::Struct("CGAffineTransform", &[f64::ENCODING; 6]);
}

unsafe impl RefEncode for Affine {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

impl Affine {
    pub const IDENTITY: Affine = Affine { a: 1., b: 0., c: 0., d: 1., tx: 0., ty: 0. };

    pub fn apply(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.tx, self.b * x + self.d * y + self.ty)
    }

    /// This transform, then `next`.
    pub fn then(&self, next: &Affine) -> Affine {
        Affine {
            a: self.a * next.a + self.b * next.c,
            b: self.a * next.b + self.b * next.d,
            c: self.c * next.a + self.d * next.c,
            d: self.c * next.b + self.d * next.d,
            tx: self.tx * next.a + self.ty * next.c + next.tx,
            ty: self.tx * next.b + self.ty * next.d + next.ty,
        }
    }

    fn is_identity_turn(&self) -> bool {
        self.a == 1. && self.b == 0. && self.c == 0. && self.d == 1.
    }
}

/// Where a `w` x `h` rectangle lands under `t`.
pub fn bounds(t: &Affine, w: f64, h: f64) -> Rect {
    let corners = [t.apply(0., 0.), t.apply(w, 0.), t.apply(0., h), t.apply(w, h)];
    let min_x = corners.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let max_x = corners.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    let min_y = corners.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let max_y = corners.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    Rect { x: min_x, y: min_y, w: max_x - min_x, h: max_y - min_y }
}

/// The transform that turns a video track upright (its own `preferred`
/// transform) and fits it, centred, into a `frame_w` x `frame_h` picture.
pub fn place_video(natural_w: f64, natural_h: f64, preferred: &Affine, frame_w: f64, frame_h: f64) -> Affine {
    let upright = bounds(preferred, natural_w, natural_h);
    let to_origin = Affine { tx: -upright.x, ty: -upright.y, ..Affine::IDENTITY };
    let fitted = fit(upright.w, upright.h, frame_w, frame_h);
    let scale = if upright.w > 0. { fitted.w / upright.w } else { 1. };
    let place = Affine { a: scale, d: scale, tx: fitted.x, ty: fitted.y, ..Affine::IDENTITY };
    preferred.then(&to_origin).then(&place)
}

// ---------------------------------------------------------------------------
// Temporary files
// ---------------------------------------------------------------------------

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join(format!("{}-stories", crate::theme::APP_NAME))
}

fn temp_file(extension: &str) -> Result<PathBuf, String> {
    let dir = temp_dir();
    std::fs::create_dir_all(&dir).map_err(|_| "There is no room to prepare the story.".to_string())?;
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    Ok(dir.join(format!("story-{stamp}.{extension}")))
}

/// Remove what earlier posts left behind.
pub fn clear_temp() {
    if let Ok(entries) = std::fs::read_dir(temp_dir()) {
        for entry in entries.flatten() {
            std::fs::remove_file(entry.path()).ok();
        }
    }
}

/// Delete a prepared file once it is no longer needed.
pub fn discard(prepared: &Prepared) {
    if prepared.temporary {
        std::fs::remove_file(&prepared.path).ok();
    }
}

/// Prepare a chosen file for posting. `video` says which kind it is.
pub fn prepare(path: &Path, video: bool) -> Result<Prepared, String> {
    clear_temp();
    autoreleasepool(|_| if video { prepare_video(path) } else { prepare_photo(path) })
}

// ---------------------------------------------------------------------------
// Photos (ImageIO and Core Graphics)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

impl From<Rect> for CGRect {
    fn from(r: Rect) -> CGRect {
        CGRect { x: r.x, y: r.y, w: r.w, h: r.h }
    }
}

type Ref = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
    fn CFURLCreateFromFileSystemRepresentation(allocator: Ref, buffer: *const u8, length: isize, directory: bool) -> Ref;
    fn CFNumberCreate(allocator: Ref, kind: isize, value: *const c_void) -> Ref;
    fn CFNumberGetValue(number: Ref, kind: isize, value: *mut c_void) -> bool;
    fn CFDictionaryCreate(allocator: Ref, keys: *const Ref, values: *const Ref, count: isize, key_callbacks: Ref, value_callbacks: Ref) -> Ref;
    fn CFDictionaryGetValue(dictionary: Ref, key: Ref) -> Ref;
    fn CFStringCompare(a: Ref, b: Ref, options: usize) -> isize;
    static kCFTypeDictionaryKeyCallBacks: u8;
    static kCFTypeDictionaryValueCallBacks: u8;
    static kCFBooleanTrue: Ref;
}

#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageSourceCreateWithURL(url: Ref, options: Ref) -> Ref;
    fn CGImageSourceGetType(source: Ref) -> Ref;
    fn CGImageSourceCopyPropertiesAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
    fn CGImageSourceCreateThumbnailAtIndex(source: Ref, index: usize, options: Ref) -> Ref;
    fn CGImageDestinationCreateWithURL(url: Ref, kind: Ref, count: usize, options: Ref) -> Ref;
    fn CGImageDestinationAddImage(destination: Ref, image: Ref, properties: Ref);
    fn CGImageDestinationFinalize(destination: Ref) -> bool;
    static kCGImageSourceCreateThumbnailFromImageAlways: Ref;
    static kCGImageSourceCreateThumbnailWithTransform: Ref;
    static kCGImageSourceThumbnailMaxPixelSize: Ref;
    static kCGImagePropertyPixelWidth: Ref;
    static kCGImagePropertyPixelHeight: Ref;
    static kCGImagePropertyOrientation: Ref;
    static kCGImageDestinationLossyCompressionQuality: Ref;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: Ref) -> usize;
    fn CGImageGetHeight(image: Ref) -> usize;
    fn CGImageRelease(image: Ref);
    fn CGColorSpaceCreateDeviceRGB() -> Ref;
    fn CGColorSpaceRelease(space: Ref);
    fn CGBitmapContextCreate(data: *mut c_void, width: usize, height: usize, bits: usize, row: usize, space: Ref, info: u32) -> Ref;
    fn CGBitmapContextCreateImage(context: Ref) -> Ref;
    fn CGContextRelease(context: Ref);
    fn CGContextDrawImage(context: Ref, rect: CGRect, image: Ref);
    fn CGContextSetInterpolationQuality(context: Ref, quality: i32);
    fn CGContextSetRGBFillColor(context: Ref, r: f64, g: f64, b: f64, a: f64);
    fn CGContextFillRect(context: Ref, rect: CGRect);
}

const NUMBER_SINT32: isize = 3;
const NUMBER_FLOAT64: isize = 6;
/// RGB with an unused fourth byte.
const IMAGE_NONE_SKIP_LAST: u32 = 5;
const INTERPOLATION_HIGH: i32 = 3;
/// How small the backdrop is drawn before being stretched: small enough to
/// come out as a soft blur.
const BACKDROP: (usize, usize) = (18, 32);

/// A Core Foundation object released when dropped.
struct Owned(Ref);

impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn cf_url(path: &Path) -> Owned {
    let bytes = path.as_os_str().as_encoded_bytes();
    Owned(unsafe { CFURLCreateFromFileSystemRepresentation(null(), bytes.as_ptr(), bytes.len() as isize, false) })
}

fn cf_dictionary(pairs: &[(Ref, Ref)]) -> Owned {
    let keys: Vec<Ref> = pairs.iter().map(|p| p.0).collect();
    let values: Vec<Ref> = pairs.iter().map(|p| p.1).collect();
    Owned(unsafe {
        CFDictionaryCreate(
            null(),
            keys.as_ptr(),
            values.as_ptr(),
            pairs.len() as isize,
            &raw const kCFTypeDictionaryKeyCallBacks as Ref,
            &raw const kCFTypeDictionaryValueCallBacks as Ref,
        )
    })
}

fn cf_int(dictionary: Ref, key: Ref) -> Option<i32> {
    let number = unsafe { CFDictionaryGetValue(dictionary, key) };
    let mut value: i32 = 0;
    (!number.is_null() && unsafe { CFNumberGetValue(number, NUMBER_SINT32, (&raw mut value).cast()) }).then_some(value)
}

/// Read the displayed size without decoding the image, including HEIC and rotated JPEGs.
pub(in crate::ui) fn photo_dimensions(path: &Path) -> Option<(i32, i32)> {
    unsafe {
        let url = cf_url(path);
        if url.0.is_null() { return None; }
        let source = Owned(CGImageSourceCreateWithURL(url.0, null()));
        if source.0.is_null() { return None; }
        let properties = Owned(CGImageSourceCopyPropertiesAtIndex(source.0, 0, null()));
        if properties.0.is_null() { return None; }
        let w = cf_int(properties.0, kCGImagePropertyPixelWidth)?;
        let h = cf_int(properties.0, kCGImagePropertyPixelHeight)?;
        if w <= 0 || h <= 0 { return None; }
        Some(match cf_int(properties.0, kCGImagePropertyOrientation) {
            Some(5..=8) => (h, w),
            _ => (w, h),
        })
    }
}

#[test]
fn photo_size_accounts_for_exif_rotation() {
    let jpeg = include_bytes!("../../../assets/demo/clip.jpg");
    // Insert an EXIF APP1 segment with orientation 6 (90 degrees clockwise).
    let exif = b"\xff\xe1\x00\x22Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
    let file = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(file.path(), [&jpeg[..2], exif, &jpeg[2..]].concat()).unwrap();
    assert_eq!(photo_dimensions(file.path()), Some((180, 320)));
}

fn prepare_photo(path: &Path) -> Result<Prepared, String> {
    const UNREADABLE: &str = "That picture couldn't be read. Try a JPEG, PNG or HEIC photo.";
    const UNWRITABLE: &str = "The photo couldn't be prepared for posting.";
    unsafe {
        let url = cf_url(path);
        let source = Owned(CGImageSourceCreateWithURL(url.0, null()));
        if url.0.is_null() || source.0.is_null() {
            return Err(UNREADABLE.into());
        }
        // Already the right kind of file: post it as it is.
        let jpeg = NSString::from_str("public.jpeg");
        let kind = CGImageSourceGetType(source.0);
        let is_jpeg = !kind.is_null() && CFStringCompare(kind, Retained::as_ptr(&jpeg).cast(), 0) == 0;
        let properties = Owned(CGImageSourceCopyPropertiesAtIndex(source.0, 0, null()));
        if properties.0.is_null() {
            return Err(UNREADABLE.into());
        }
        let width = cf_int(properties.0, kCGImagePropertyPixelWidth).unwrap_or(0).max(0) as u32;
        let height = cf_int(properties.0, kCGImagePropertyPixelHeight).unwrap_or(0).max(0) as u32;
        let upright = cf_int(properties.0, kCGImagePropertyOrientation).is_none_or(|o| o == 1);
        let bytes = std::fs::metadata(path).map(|m| m.len()).unwrap_or(u64::MAX);
        if photo_conformant(is_jpeg, width, height, upright, bytes) {
            return Ok(Prepared { path: path.to_path_buf(), temporary: false, duration: 0. });
        }

        // The picture, turned upright, no larger than needed.
        let max_side: i32 = (PHOTO_H * 2) as i32;
        let max_side = Owned(CFNumberCreate(null(), NUMBER_SINT32, (&raw const max_side).cast()));
        let options = cf_dictionary(&[
            (kCGImageSourceCreateThumbnailFromImageAlways, kCFBooleanTrue),
            (kCGImageSourceCreateThumbnailWithTransform, kCFBooleanTrue),
            (kCGImageSourceThumbnailMaxPixelSize, max_side.0),
        ]);
        let image = CGImageSourceCreateThumbnailAtIndex(source.0, 0, options.0);
        if image.is_null() {
            return Err(UNREADABLE.into());
        }
        let (w, h) = (CGImageGetWidth(image) as f64, CGImageGetHeight(image) as f64);
        let (frame_w, frame_h) = (PHOTO_W as f64, PHOTO_H as f64);

        let space = CGColorSpaceCreateDeviceRGB();
        let context = CGBitmapContextCreate(null_mut(), PHOTO_W as usize, PHOTO_H as usize, 8, 0, space, IMAGE_NONE_SKIP_LAST);
        if context.is_null() {
            CGColorSpaceRelease(space);
            CGImageRelease(image);
            return Err(UNWRITABLE.into());
        }
        let whole = CGRect { x: 0., y: 0., w: frame_w, h: frame_h };
        CGContextSetRGBFillColor(context, 0., 0., 0., 1.);
        CGContextFillRect(context, whole);
        CGContextSetInterpolationQuality(context, INTERPOLATION_HIGH);
        let fitted = fit(w, h, frame_w, frame_h);
        if needs_backdrop(fitted, frame_w, frame_h) {
            // The bands: the same picture covering the frame, drawn tiny and
            // stretched back up (a cheap blur), then darkened.
            let (bw, bh) = BACKDROP;
            let small = CGBitmapContextCreate(null_mut(), bw, bh, 8, 0, space, IMAGE_NONE_SKIP_LAST);
            if !small.is_null() {
                CGContextSetInterpolationQuality(small, INTERPOLATION_HIGH);
                CGContextDrawImage(small, cover(w, h, bw as f64, bh as f64).into(), image);
                let blurred = CGBitmapContextCreateImage(small);
                if !blurred.is_null() {
                    CGContextDrawImage(context, whole, blurred);
                    CGImageRelease(blurred);
                }
                CGContextRelease(small);
                CGContextSetRGBFillColor(context, 0., 0., 0., 0.35);
                CGContextFillRect(context, whole);
            }
        }
        CGContextDrawImage(context, fitted.into(), image);
        let story = CGBitmapContextCreateImage(context);
        CGContextRelease(context);
        CGColorSpaceRelease(space);
        CGImageRelease(image);
        if story.is_null() {
            return Err(UNWRITABLE.into());
        }

        let out = temp_file("jpg");
        let result = out.and_then(|out| {
            // Lower the quality until it fits the limit (it nearly always
            // does at once at this size).
            for quality in [0.9f64, 0.8, 0.65] {
                let url = cf_url(&out);
                let destination = Owned(CGImageDestinationCreateWithURL(url.0, Retained::as_ptr(&jpeg).cast(), 1, null()));
                if destination.0.is_null() {
                    return Err(UNWRITABLE.to_string());
                }
                let quality = Owned(CFNumberCreate(null(), NUMBER_FLOAT64, (&raw const quality).cast()));
                let properties = cf_dictionary(&[(kCGImageDestinationLossyCompressionQuality, quality.0)]);
                CGImageDestinationAddImage(destination.0, story, properties.0);
                if !CGImageDestinationFinalize(destination.0) {
                    return Err(UNWRITABLE.to_string());
                }
                drop(destination);
                if std::fs::metadata(&out).is_ok_and(|m| m.len() <= PHOTO_MAX_BYTES) {
                    return Ok(Prepared { path: out, temporary: true, duration: 0. });
                }
            }
            std::fs::remove_file(&out).ok();
            Err("The photo is too large for a story even after shrinking it.".to_string())
        });
        CGImageRelease(story);
        result
    }
}

// ---------------------------------------------------------------------------
// Videos (AVFoundation)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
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

impl CMTime {
    const VALID: u32 = 1;

    fn zero() -> CMTime {
        CMTime { value: 0, timescale: 1, flags: CMTime::VALID, epoch: 0 }
    }

    fn seconds(self) -> f64 {
        if self.flags & CMTime::VALID == 0 || self.timescale <= 0 { 0. } else { self.value as f64 / f64::from(self.timescale) }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CMTimeRange {
    start: CMTime,
    duration: CMTime,
}

unsafe impl Encode for CMTimeRange {
    const ENCODING: Encoding = Encoding::Struct("?", &[CMTime::ENCODING, CMTime::ENCODING]);
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

unsafe impl Encode for CGSize {
    const ENCODING: Encoding = Encoding::Struct("CGSize", &[f64::ENCODING, f64::ENCODING]);
}

/// A CMSampleBuffer, only ever handled by pointer.
#[repr(C)]
struct SampleBuffer {
    _opaque: [u8; 0],
}

unsafe impl RefEncode for SampleBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: &'static NSString;
    static AVMediaTypeAudio: &'static NSString;
    static AVFileTypeMPEG4: &'static NSString;
    static AVVideoCodecKey: &'static NSString;
    static AVVideoCodecTypeH264: &'static NSString;
    static AVVideoWidthKey: &'static NSString;
    static AVVideoHeightKey: &'static NSString;
    static AVVideoCompressionPropertiesKey: &'static NSString;
    static AVVideoAverageBitRateKey: &'static NSString;
    static AVVideoMaxKeyFrameIntervalKey: &'static NSString;
    static AVVideoMaxKeyFrameIntervalDurationKey: &'static NSString;
    static AVVideoProfileLevelKey: &'static NSString;
    static AVVideoProfileLevelH264HighAutoLevel: &'static NSString;
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
    static AVEncoderBitRateKey: &'static NSString;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMFormatDescriptionGetMediaSubType(description: *const c_void) -> u32;
}

const FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FORMAT_AAC: u32 = u32::from_be_bytes(*b"aac ");

fn object(string: &NSString) -> &AnyObject {
    string.as_ref()
}

fn integer(value: i64) -> Retained<AnyObject> {
    unsafe { msg_send![class!(NSNumber), numberWithLongLong: value] }
}

fn real(value: f64) -> Retained<AnyObject> {
    unsafe { msg_send![class!(NSNumber), numberWithDouble: value] }
}

fn dictionary(pairs: &[(&AnyObject, &AnyObject)]) -> Retained<AnyObject> {
    unsafe {
        let dictionary: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), new];
        for (key, value) in pairs {
            let _: () = msg_send![&*dictionary, setObject: *value, forKey: *key];
        }
        dictionary
    }
}

fn array(items: &[&AnyObject]) -> Retained<AnyObject> {
    unsafe {
        let array: Retained<AnyObject> = msg_send![class!(NSMutableArray), new];
        for item in items {
            let _: () = msg_send![&*array, addObject: *item];
        }
        array
    }
}

fn error_text(object: &AnyObject) -> Option<String> {
    unsafe {
        let error: Option<Retained<AnyObject>> = msg_send![object, error];
        let text: Option<Retained<NSString>> = msg_send![&*error?, localizedDescription];
        text.map(|t| t.to_string())
    }
}

fn prepare_video(path: &Path) -> Result<Prepared, String> {
    const UNREADABLE: &str = "That video couldn't be read.";
    unsafe {
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*ns_path];
        let asset: Option<Retained<AnyObject>> = msg_send![class!(AVURLAsset), URLAssetWithURL: &*url, options: null::<AnyObject>()];
        let asset = asset.ok_or(UNREADABLE)?;
        let videos: Retained<AnyObject> = msg_send![&*asset, tracksWithMediaType: AVMediaTypeVideo];
        let count: usize = msg_send![&*videos, count];
        if count == 0 {
            return Err(UNREADABLE.into());
        }
        let track: Retained<AnyObject> = msg_send![&*videos, objectAtIndex: 0usize];
        let natural: CGSize = msg_send![&*track, naturalSize];
        let preferred: Affine = msg_send![&*track, preferredTransform];
        let duration: CMTime = msg_send![&*asset, duration];
        let seconds = duration.seconds();
        if seconds > VIDEO_MAX_SECONDS {
            return Err("Videos in stories can be up to 60 seconds long.".into());
        }
        let descriptions: Retained<AnyObject> = msg_send![&*track, formatDescriptions];
        let described: usize = msg_send![&*descriptions, count];
        let codec = if described > 0 {
            let first: *mut AnyObject = msg_send![&*descriptions, objectAtIndex: 0usize];
            CMFormatDescriptionGetMediaSubType(first as *const c_void)
        } else {
            0
        };
        let facts = VideoFacts {
            mp4: is_mp4(path),
            codec,
            width: natural.width.round().max(0.) as u32,
            height: natural.height.round().max(0.) as u32,
            rotated: !preferred.is_identity_turn(),
            seconds,
        };
        if video_conformant(&facts) {
            return Ok(Prepared { path: path.to_path_buf(), temporary: false, duration: seconds });
        }
        let out = temp_file("mp4")?;
        match transcode(&asset, &track, natural, &preferred, duration, &out) {
            Ok(()) => Ok(Prepared { path: out, temporary: true, duration: seconds }),
            Err(why) => {
                std::fs::remove_file(&out).ok();
                Err(format!("The video couldn't be converted for stories. {why}"))
            }
        }
    }
}

/// What a local video or audio file says of itself without decoding it: the
/// picture's displayed size (zero for sound alone) and its whole seconds.
pub(in crate::ui) fn av_facts(path: &Path) -> Option<(i32, i32, i32)> {
    autoreleasepool(|_| unsafe {
        let ns_path = NSString::from_str(path.to_str()?);
        let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*ns_path];
        let asset: Option<Retained<AnyObject>> = msg_send![class!(AVURLAsset), URLAssetWithURL: &*url, options: null::<AnyObject>()];
        let asset = asset?;
        let duration: CMTime = msg_send![&*asset, duration];
        let seconds = duration.seconds().round().max(0.) as i32;
        let videos: Option<Retained<AnyObject>> = msg_send![&*asset, tracksWithMediaType: AVMediaTypeVideo];
        let count: usize = match &videos {
            Some(videos) => msg_send![&**videos, count],
            None => 0,
        };
        let (width, height) = if let Some(videos) = videos.as_ref().filter(|_| count > 0) {
            let track: Retained<AnyObject> = msg_send![&**videos, objectAtIndex: 0usize];
            let natural: CGSize = msg_send![&*track, naturalSize];
            let preferred: Affine = msg_send![&*track, preferredTransform];
            let shown = bounds(&preferred, natural.width, natural.height);
            (shown.w.round().max(0.) as i32, shown.h.round().max(0.) as i32)
        } else {
            (0, 0)
        };
        (seconds > 0 || (width > 0 && height > 0)).then_some((width, height, seconds))
    })
}

/// Re-encode a video to 720x1280 H.264 with AAC sound, a key frame every
/// second, and its index at the front.
unsafe fn transcode(
    asset: &AnyObject,
    track: &AnyObject,
    natural: CGSize,
    preferred: &Affine,
    duration: CMTime,
    out: &Path,
) -> Result<(), String> {
    unsafe {
        // The picture: turned upright, fitted into the story frame on black.
        let composition: Retained<AnyObject> = msg_send![class!(AVMutableVideoComposition), videoComposition];
        let _: () = msg_send![&*composition, setRenderSize: CGSize { width: VIDEO_W as f64, height: VIDEO_H as f64 }];
        let frame = CMTime { value: 1, timescale: VIDEO_FPS, flags: CMTime::VALID, epoch: 0 };
        let _: () = msg_send![&*composition, setFrameDuration: frame];
        let instruction: Retained<AnyObject> = msg_send![class!(AVMutableVideoCompositionInstruction), videoCompositionInstruction];
        let _: () = msg_send![&*instruction, setTimeRange: CMTimeRange { start: CMTime::zero(), duration }];
        let layer: Retained<AnyObject> =
            msg_send![class!(AVMutableVideoCompositionLayerInstruction), videoCompositionLayerInstructionWithAssetTrack: track];
        let placed = place_video(natural.width, natural.height, preferred, VIDEO_W as f64, VIDEO_H as f64);
        let _: () = msg_send![&*layer, setTransform: placed, atTime: CMTime::zero()];
        let _: () = msg_send![&*instruction, setLayerInstructions: &*array(&[&layer])];
        let _: () = msg_send![&*composition, setInstructions: &*array(&[&instruction])];

        let reader: Option<Retained<AnyObject>> =
            msg_send![class!(AVAssetReader), assetReaderWithAsset: asset, error: null_mut::<*mut AnyObject>()];
        let reader = reader.ok_or("It couldn't be opened.")?;
        let format = integer(i64::from(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange));
        let format_key: &AnyObject = &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const AnyObject);
        let pixels = dictionary(&[(format_key, &format)]);
        let video_out: Retained<AnyObject> = msg_send![
            class!(AVAssetReaderVideoCompositionOutput),
            assetReaderVideoCompositionOutputWithVideoTracks: &*array(&[track]),
            videoSettings: &*pixels
        ];
        let _: () = msg_send![&*video_out, setVideoComposition: &*composition];
        let can: bool = msg_send![&*reader, canAddOutput: &*video_out];
        if !can {
            return Err("Its picture couldn't be read.".into());
        }
        let _: () = msg_send![&*reader, addOutput: &*video_out];

        let sounds: Retained<AnyObject> = msg_send![asset, tracksWithMediaType: AVMediaTypeAudio];
        let sound_count: usize = msg_send![&*sounds, count];
        let audio_out: Option<Retained<AnyObject>> = if sound_count > 0 {
            let pcm = dictionary(&[(object(AVFormatIDKey), &integer(i64::from(FORMAT_LINEAR_PCM)))]);
            let output: Retained<AnyObject> =
                msg_send![class!(AVAssetReaderAudioMixOutput), assetReaderAudioMixOutputWithAudioTracks: &*sounds, audioSettings: &*pcm];
            let can: bool = msg_send![&*reader, canAddOutput: &*output];
            if can {
                let _: () = msg_send![&*reader, addOutput: &*output];
                Some(output)
            } else {
                None
            }
        } else {
            None
        };

        std::fs::remove_file(out).ok();
        let out_url = {
            let path = NSString::from_str(&out.to_string_lossy());
            let url: Retained<AnyObject> = msg_send![class!(NSURL), fileURLWithPath: &*path];
            url
        };
        let writer: Option<Retained<AnyObject>> = msg_send![
            class!(AVAssetWriter),
            assetWriterWithURL: &*out_url,
            fileType: AVFileTypeMPEG4,
            error: null_mut::<*mut AnyObject>()
        ];
        let writer = writer.ok_or("The new file couldn't be created.")?;
        // The index first, so the story can start playing while it loads.
        let _: () = msg_send![&*writer, setShouldOptimizeForNetworkUse: true];
        let compression = dictionary(&[
            (object(AVVideoAverageBitRateKey), &integer(VIDEO_BITRATE)),
            (object(AVVideoMaxKeyFrameIntervalKey), &integer(i64::from(VIDEO_FPS))),
            (object(AVVideoMaxKeyFrameIntervalDurationKey), &real(1.)),
            (object(AVVideoProfileLevelKey), object(AVVideoProfileLevelH264HighAutoLevel)),
        ]);
        let video_settings = dictionary(&[
            (object(AVVideoCodecKey), object(AVVideoCodecTypeH264)),
            (object(AVVideoWidthKey), &integer(i64::from(VIDEO_W))),
            (object(AVVideoHeightKey), &integer(i64::from(VIDEO_H))),
            (object(AVVideoCompressionPropertiesKey), &compression),
        ]);
        let video_in: Retained<AnyObject> =
            msg_send![class!(AVAssetWriterInput), assetWriterInputWithMediaType: AVMediaTypeVideo, outputSettings: &*video_settings];
        let audio_in: Option<Retained<AnyObject>> = audio_out.as_ref().map(|_| {
            let settings = dictionary(&[
                (object(AVFormatIDKey), &integer(i64::from(FORMAT_AAC))),
                (object(AVSampleRateKey), &real(44_100.)),
                (object(AVNumberOfChannelsKey), &integer(2)),
                (object(AVEncoderBitRateKey), &integer(128_000)),
            ]);
            let input: Retained<AnyObject> =
                msg_send![class!(AVAssetWriterInput), assetWriterInputWithMediaType: AVMediaTypeAudio, outputSettings: &*settings];
            input
        });
        for input in std::iter::once(&video_in).chain(audio_in.as_ref()) {
            let _: () = msg_send![&**input, setExpectsMediaDataInRealTime: false];
            let can: bool = msg_send![&*writer, canAddInput: &**input];
            if !can {
                return Err("The new file couldn't be set up.".into());
            }
            let _: () = msg_send![&*writer, addInput: &**input];
        }

        let started: bool = msg_send![&*reader, startReading];
        if !started {
            return Err(error_text(&reader).unwrap_or_else(|| "It couldn't be read.".into()));
        }
        let started: bool = msg_send![&*writer, startWriting];
        if !started {
            let _: () = msg_send![&*reader, cancelReading];
            return Err(error_text(&writer).unwrap_or_else(|| "The new file couldn't be started.".into()));
        }
        let _: () = msg_send![&*writer, startSessionAtSourceTime: CMTime::zero()];

        // Move samples across, picture and sound side by side, as each
        // encoder is ready for more.
        let mut lanes: Vec<(&AnyObject, &AnyObject, bool)> = vec![(&video_out, &video_in, false)];
        if let (Some(output), Some(input)) = (audio_out.as_ref(), audio_in.as_ref()) {
            lanes.push((output, input, false));
        }
        const READER_FAILED: isize = 3;
        const WRITER_FAILED: isize = 3;
        while lanes.iter().any(|lane| !lane.2) {
            let mut moved = false;
            for (output, input, done) in lanes.iter_mut().filter(|lane| !lane.2) {
                let ready: bool = msg_send![*input, isReadyForMoreMediaData];
                if !ready {
                    continue;
                }
                let sample: *mut SampleBuffer = msg_send![*output, copyNextSampleBuffer];
                if sample.is_null() {
                    let _: () = msg_send![*input, markAsFinished];
                    *done = true;
                    continue;
                }
                let appended: bool = msg_send![*input, appendSampleBuffer: sample];
                CFRelease(sample as *const c_void);
                if !appended {
                    let _: () = msg_send![&*reader, cancelReading];
                    let _: () = msg_send![&*writer, cancelWriting];
                    return Err(error_text(&writer).unwrap_or_else(|| "Writing the new file failed.".into()));
                }
                moved = true;
            }
            let reader_status: isize = msg_send![&*reader, status];
            let writer_status: isize = msg_send![&*writer, status];
            if reader_status == READER_FAILED || writer_status == WRITER_FAILED {
                let why = if reader_status == READER_FAILED { error_text(&reader) } else { error_text(&writer) };
                let _: () = msg_send![&*reader, cancelReading];
                let _: () = msg_send![&*writer, cancelWriting];
                return Err(why.unwrap_or_else(|| "Converting it failed.".into()));
            }
            if !moved {
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        let (sender, done) = mpsc::channel::<()>();
        let sender = Mutex::new(Some(sender));
        let block = RcBlock::new(move || {
            if let Some(sender) = sender.lock().unwrap().take() {
                sender.send(()).ok();
            }
        });
        let _: () = msg_send![&*writer, finishWritingWithCompletionHandler: &*block];
        if done.recv_timeout(Duration::from_secs(60)).is_err() {
            return Err("Saving the new file took too long.".into());
        }
        const COMPLETED: isize = 2;
        let status: isize = msg_send![&*writer, status];
        if status != COMPLETED {
            return Err(error_text(&writer).unwrap_or_else(|| "The new file couldn't be saved.".into()));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn pictures_fit_the_story_frame() {
        // Landscape: full width, centred vertically.
        let r = fit(4000., 3000., 1080., 1920.);
        assert!(close(r.w, 1080.) && close(r.h, 810.) && close(r.x, 0.) && close(r.y, 555.));
        assert!(needs_backdrop(r, 1080., 1920.));
        // Taller than 9:16: full height, centred horizontally.
        let r = fit(1000., 2000., 1080., 1920.);
        assert!(close(r.h, 1920.) && close(r.w, 960.) && close(r.x, 60.) && close(r.y, 0.));
        // Exactly 9:16, small: scaled up to fill, no bands.
        let r = fit(540., 960., 1080., 1920.);
        assert_eq!(r, Rect { x: 0., y: 0., w: 1080., h: 1920. });
        assert!(!needs_backdrop(r, 1080., 1920.));
        // The backdrop covers everything, overflowing on one side.
        let c = cover(4000., 3000., 1080., 1920.);
        assert!(close(c.h, 1920.) && close(c.w, 2560.) && close(c.x, -740.) && close(c.y, 0.));
        // Nothing to go by: the whole frame.
        assert_eq!(fit(0., 10., 1080., 1920.), Rect { x: 0., y: 0., w: 1080., h: 1920. });
    }

    #[test]
    fn videos_are_turned_upright_and_fitted() {
        // A phone video stored sideways (1920x1080) with a quarter turn.
        let turn = Affine { a: 0., b: 1., c: -1., d: 0., tx: 1080., ty: 0. };
        let placed = place_video(1920., 1080., &turn, 720., 1280.);
        let b = bounds(&placed, 1920., 1080.);
        assert!(close(b.x, 0.) && close(b.y, 0.) && close(b.w, 720.) && close(b.h, 1280.), "{b:?}");
        // A landscape video: full width, centred, bands above and below.
        let placed = place_video(1280., 720., &Affine::IDENTITY, 720., 1280.);
        let b = bounds(&placed, 1280., 720.);
        assert!(close(b.w, 720.) && close(b.h, 405.) && close(b.x, 0.) && close(b.y, 437.5), "{b:?}");
        // Already the right shape: untouched apart from scale.
        let placed = place_video(1080., 1920., &Affine::IDENTITY, 720., 1280.);
        assert!(close(placed.a, 2. / 3.) && close(placed.d, 2. / 3.) && close(placed.tx, 0.) && close(placed.ty, 0.));
    }

    #[test]
    fn a_photo_becomes_a_story_sized_jpeg() {
        let source = std::env::temp_dir().join(format!("{}-story-source-test.jpg", crate::theme::APP_NAME));
        image::RgbImage::from_pixel(400, 300, image::Rgb([200, 40, 40])).save(&source).unwrap();
        let prepared = prepare(&source, false).unwrap();
        assert!(prepared.temporary && prepared.path != source);
        let out = image::open(&prepared.path).unwrap();
        assert_eq!((out.width(), out.height()), (PHOTO_W, PHOTO_H));
        // The picture sits in the middle; the bands are a darker blur of it.
        let middle = out.to_rgb8().get_pixel(540, 960).0;
        let band = out.to_rgb8().get_pixel(540, 60).0;
        assert!(middle[0] > 150 && middle[1] < 90, "{middle:?}");
        assert!(band[0] > 60 && band[0] < middle[0], "{band:?}");
        // A file already in shape goes as it is.
        let shaped = std::env::temp_dir().join(format!("{}-story-shaped-test.jpg", crate::theme::APP_NAME));
        std::fs::copy(&prepared.path, &shaped).unwrap();
        discard(&prepared);
        assert!(!prepared.path.exists());
        let again = prepare(&shaped, false).unwrap();
        assert_eq!(again, Prepared { path: shaped.clone(), temporary: false, duration: 0. });
        std::fs::remove_file(&shaped).ok();
        std::fs::remove_file(&source).ok();
        assert!(prepare(Path::new("/nonexistent/x.jpg"), false).is_err());
    }

    #[test]
    fn conformant_files_go_as_they_are() {
        assert!(photo_conformant(true, 1080, 1920, true, 2_000_000));
        assert!(!photo_conformant(false, 1080, 1920, true, 2_000_000));
        assert!(!photo_conformant(true, 1920, 1080, true, 2_000_000));
        assert!(!photo_conformant(true, 1080, 1920, false, 2_000_000));
        assert!(!photo_conformant(true, 1080, 1920, true, PHOTO_MAX_BYTES + 1));

        let ok = VideoFacts { mp4: true, codec: u32::from_be_bytes(*b"avc1"), width: 720, height: 1280, rotated: false, seconds: 12. };
        assert!(video_conformant(&ok));
        assert!(video_conformant(&VideoFacts { codec: u32::from_be_bytes(*b"hvc1"), ..ok }));
        assert!(!video_conformant(&VideoFacts { mp4: false, ..ok }));
        assert!(!video_conformant(&VideoFacts { codec: u32::from_be_bytes(*b"ap4h"), ..ok }));
        assert!(!video_conformant(&VideoFacts { width: 1080, height: 1920, ..ok }));
        assert!(!video_conformant(&VideoFacts { rotated: true, ..ok }));
        assert!(!video_conformant(&VideoFacts { seconds: 75., ..ok }));
        assert!(is_mp4(Path::new("/a/b.MP4")) && is_mp4(Path::new("x.m4v")) && !is_mp4(Path::new("x.mov")));
    }
}
