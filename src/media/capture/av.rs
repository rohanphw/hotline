//! The macOS side of recording: permission, the microphone and camera
//! (AVCaptureSession), and writing video messages (AVAssetWriter).
//!
//! Everything here may be called from any thread. Starting and stopping a
//! capture session blocks for a moment, so callers do it off the main thread.

use std::{
    ffi::{c_char, c_void},
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::Duration,
};

use block2::RcBlock;
use objc2::{
    AnyThread, DefinedClass, Encode, Encoding, RefEncode, class, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject},
};
use objc2_foundation::NSString;

use super::{
    frame::{self, SIDE},
    voice::{Layout, Sink},
};

// ---------------------------------------------------------------------------
// System declarations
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
    const ENCODING: Encoding =
        Encoding::Struct("?", &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING]);
}

unsafe impl RefEncode for CMTime {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Self::ENCODING);
}

impl CMTime {
    fn seconds(self) -> f64 {
        if self.flags & 1 == 0 || self.timescale == 0 { 0. } else { self.value as f64 / f64::from(self.timescale) }
    }
}

/// A CMSampleBuffer, only ever handled by pointer.
#[repr(C)]
struct SampleBuffer {
    _opaque: [u8; 0],
}

unsafe impl RefEncode for SampleBuffer {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("opaqueCMSampleBuffer", &[]));
}

type Sample = *mut SampleBuffer;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

const FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const FORMAT_AAC: u32 = u32::from_be_bytes(*b"aac ");
const PIXEL_BGRA: u32 = u32::from_be_bytes(*b"BGRA");
const FLAG_FLOAT: u32 = 1;
const FLAG_BIG_ENDIAN: u32 = 2;
const FLAG_NON_INTERLEAVED: u32 = 32;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeVideo: &'static NSString;
    static AVMediaTypeAudio: &'static NSString;
    static AVFileTypeMPEG4: &'static NSString;
    static AVCaptureSessionPreset640x480: &'static NSString;
    static AVVideoCodecKey: &'static NSString;
    static AVVideoCodecTypeH264: &'static NSString;
    static AVVideoWidthKey: &'static NSString;
    static AVVideoHeightKey: &'static NSString;
    static AVVideoScalingModeKey: &'static NSString;
    static AVVideoScalingModeResizeAspectFill: &'static NSString;
    static AVVideoCompressionPropertiesKey: &'static NSString;
    static AVVideoAverageBitRateKey: &'static NSString;
    static AVVideoMaxKeyFrameIntervalKey: &'static NSString;
    static AVFormatIDKey: &'static NSString;
    static AVSampleRateKey: &'static NSString;
    static AVNumberOfChannelsKey: &'static NSString;
    static AVEncoderBitRateKey: &'static NSString;
    static AVLinearPCMBitDepthKey: &'static NSString;
    static AVLinearPCMIsFloatKey: &'static NSString;
    static AVLinearPCMIsBigEndianKey: &'static NSString;
    static AVLinearPCMIsNonInterleaved: &'static NSString;
}

#[link(name = "CoreMedia", kind = "framework")]
unsafe extern "C" {
    fn CMSampleBufferGetPresentationTimeStamp(sample: Sample) -> CMTime;
    fn CMSampleBufferGetImageBuffer(sample: Sample) -> *mut c_void;
    fn CMSampleBufferGetDataBuffer(sample: Sample) -> *mut c_void;
    fn CMSampleBufferGetFormatDescription(sample: Sample) -> *mut c_void;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(description: *mut c_void) -> *const AudioStreamBasicDescription;
    fn CMBlockBufferGetDataLength(block: *mut c_void) -> usize;
    fn CMBlockBufferCopyDataBytes(block: *mut c_void, offset: usize, length: usize, destination: *mut c_void) -> i32;
}

#[link(name = "CoreVideo", kind = "framework")]
unsafe extern "C" {
    static kCVPixelBufferPixelFormatTypeKey: &'static NSString;
    fn CVPixelBufferLockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferUnlockBaseAddress(buffer: *mut c_void, flags: u64) -> i32;
    fn CVPixelBufferGetBaseAddress(buffer: *mut c_void) -> *mut c_void;
    fn CVPixelBufferGetBytesPerRow(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetWidth(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetHeight(buffer: *mut c_void) -> usize;
    fn CVPixelBufferGetPixelFormatType(buffer: *mut c_void) -> u32;
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attributes: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

fn object(string: &NSString) -> &AnyObject {
    string.as_ref()
}

fn integer(value: i64) -> Retained<AnyObject> {
    unsafe { msg_send![class!(NSNumber), numberWithLongLong: value] }
}

fn real(value: f64) -> Retained<AnyObject> {
    unsafe { msg_send![class!(NSNumber), numberWithDouble: value] }
}

fn boolean(value: bool) -> Retained<AnyObject> {
    unsafe { msg_send![class!(NSNumber), numberWithBool: value] }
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

fn file_url(path: &Path) -> Retained<AnyObject> {
    let path = NSString::from_str(&path.to_string_lossy());
    unsafe { msg_send![class!(NSURL), fileURLWithPath: &*path] }
}

/// The description of an object's `error` property, if it has one.
fn error_text(owner: &AnyObject) -> Option<String> {
    unsafe {
        let error: Option<Retained<AnyObject>> = msg_send![owner, error];
        let text: Option<Retained<NSString>> = msg_send![&*error?, localizedDescription];
        text.map(|text| text.to_string())
    }
}

// ---------------------------------------------------------------------------
// Permission
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Microphone,
    Camera,
}

/// Where the user's decision about the microphone or camera stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Granted,
    /// Never asked: macOS will show its prompt when we ask.
    Undecided,
    /// Refused, or not allowed on this Mac at all.
    Denied,
}

fn media_type(media: Media) -> &'static NSString {
    unsafe {
        match media {
            Media::Microphone => AVMediaTypeAudio,
            Media::Camera => AVMediaTypeVideo,
        }
    }
}

pub fn access(media: Media) -> Access {
    let status: isize = unsafe { msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: media_type(media)] };
    match status {
        3 => Access::Granted,
        0 => Access::Undecided,
        _ => Access::Denied,
    }
}

/// Show the system's permission prompt. `done` runs on some other thread
/// once the user has answered.
pub fn request_access(media: Media, done: impl FnOnce(bool) + Send + 'static) {
    let done = Mutex::new(Some(done));
    let block = RcBlock::new(move |granted: Bool| {
        if let Some(done) = done.lock().unwrap().take() {
            done(granted.as_bool());
        }
    });
    unsafe {
        let _: () = msg_send![
            class!(AVCaptureDevice),
            requestAccessForMediaType: media_type(media),
            completionHandler: &*block
        ];
    }
}

// ---------------------------------------------------------------------------
// Capture session
// ---------------------------------------------------------------------------

type Handler = Box<dyn Fn(*mut AnyObject, Sample) + Send + Sync>;

struct DelegateState {
    handler: Handler,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "HotlineCaptureDelegate"]
    #[ivars = DelegateState]
    struct Delegate;

    impl Delegate {
        // Both the audio and the video output call this one method.
        #[unsafe(method(captureOutput:didOutputSampleBuffer:fromConnection:))]
        fn did_output(&self, output: *mut AnyObject, sample: Sample, _connection: *mut AnyObject) {
            // Called on the capture queue many times a second: release what
            // each sample's handling made right away.
            if !sample.is_null() {
                objc2::rc::autoreleasepool(|_| (self.ivars().handler)(output, sample));
            }
        }
    }
);

impl Delegate {
    fn new(handler: Handler) -> Retained<Self> {
        let this = Self::alloc().set_ivars(DelegateState { handler });
        unsafe { msg_send![super(this), init] }
    }
}

/// A running capture session. Dropping it stops the hardware (which blocks
/// for a moment).
struct Session {
    session: Retained<AnyObject>,
    outputs: Vec<Retained<AnyObject>>,
    _delegate: Retained<Delegate>,
    queue: *mut c_void,
}

// AVCaptureSession and its outputs may be used from any thread.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _: () = msg_send![&*self.session, stopRunning];
            for output in &self.outputs {
                let _: () = msg_send![&**output, setSampleBufferDelegate: null::<AnyObject>(), queue: null::<AnyObject>()];
            }
            dispatch_release(self.queue);
        }
    }
}

fn add_input(session: &AnyObject, media: Media) -> Result<(), String> {
    let missing = match media {
        Media::Microphone => "No microphone was found.",
        Media::Camera => "No camera was found.",
    };
    unsafe {
        let device: Option<Retained<AnyObject>> =
            msg_send![class!(AVCaptureDevice), defaultDeviceWithMediaType: media_type(media)];
        let device = device.ok_or(missing)?;
        let input: Option<Retained<AnyObject>> = msg_send![
            class!(AVCaptureDeviceInput),
            deviceInputWithDevice: &*device,
            error: null_mut::<*mut AnyObject>()
        ];
        let input = input.ok_or(match media {
            Media::Microphone => "The microphone could not be opened.",
            Media::Camera => "The camera could not be opened.",
        })?;
        let fits: bool = msg_send![session, canAddInput: &*input];
        if !fits {
            return Err(missing.into());
        }
        let _: () = msg_send![session, addInput: &*input];
    }
    Ok(())
}

fn add_output(session: &AnyObject, output: &AnyObject, delegate: &Delegate, queue: *mut c_void) -> Result<(), String> {
    unsafe {
        let fits: bool = msg_send![session, canAddOutput: output];
        if !fits {
            return Err("Recording could not be set up.".into());
        }
        let _: () = msg_send![session, addOutput: output];
        let _: () = msg_send![output, setSampleBufferDelegate: delegate, queue: queue.cast::<AnyObject>()];
    }
    Ok(())
}

fn new_queue() -> *mut c_void {
    unsafe { dispatch_queue_create(c"app.hotline.capture".as_ptr(), null()) }
}

/// The raw samples of an audio buffer and how they are laid out.
fn audio_block(sample: Sample) -> Option<(Layout, Vec<u8>)> {
    unsafe {
        let description = CMSampleBufferGetFormatDescription(sample);
        if description.is_null() {
            return None;
        }
        let format = CMAudioFormatDescriptionGetStreamBasicDescription(description).as_ref()?;
        if format.format_id != FORMAT_LINEAR_PCM || format.format_flags & FLAG_BIG_ENDIAN != 0 {
            return None;
        }
        let block = CMSampleBufferGetDataBuffer(sample);
        if block.is_null() {
            return None;
        }
        let mut bytes = vec![0u8; CMBlockBufferGetDataLength(block)];
        if bytes.is_empty() || CMBlockBufferCopyDataBytes(block, 0, bytes.len(), bytes.as_mut_ptr().cast()) != 0 {
            return None;
        }
        let layout = Layout {
            rate: format.sample_rate,
            channels: format.channels_per_frame as usize,
            bits: format.bits_per_channel,
            float: format.format_flags & FLAG_FLOAT != 0,
            interleaved: format.format_flags & FLAG_NON_INTERLEAVED == 0,
        };
        Some((layout, bytes))
    }
}

/// The centre square of a camera frame, as tightly packed BGRA.
fn video_square(sample: Sample, mirror: bool) -> Option<Vec<u8>> {
    unsafe {
        let image = CMSampleBufferGetImageBuffer(sample);
        if image.is_null() || CVPixelBufferGetPixelFormatType(image) != PIXEL_BGRA {
            return None;
        }
        const READ_ONLY: u64 = 1;
        if CVPixelBufferLockBaseAddress(image, READ_ONLY) != 0 {
            return None;
        }
        let base = CVPixelBufferGetBaseAddress(image);
        let (width, height) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
        let stride = CVPixelBufferGetBytesPerRow(image);
        let square = (!base.is_null() && height > 0).then(|| {
            let bytes = std::slice::from_raw_parts(base.cast::<u8>(), stride * height);
            frame::square(bytes, width, height, stride, SIDE, mirror)
        });
        CVPixelBufferUnlockBaseAddress(image, READ_ONLY);
        square
    }
}

/// The microphone, delivering audio to a voice recording's sink.
pub struct Microphone {
    _session: Session,
}

impl Microphone {
    /// Open the default input and start delivering audio. Blocks briefly.
    pub fn start(sink: Sink) -> Result<Microphone, String> {
        let session = Self::prepare(sink, true)?;
        unsafe {
            let _: () = msg_send![&*session.session, startRunning];
            let running: bool = msg_send![&*session.session, isRunning];
            if !running {
                return Err("The microphone could not be started.".into());
            }
        }
        Ok(Microphone { _session: session })
    }

    /// Build the session without starting it. `input` is false only when
    /// checking the configuration without touching the hardware.
    fn prepare(sink: Sink, input: bool) -> Result<Session, String> {
        unsafe {
            let session: Retained<AnyObject> = msg_send![class!(AVCaptureSession), new];
            if input {
                add_input(&session, Media::Microphone)?;
            }
            let output: Retained<AnyObject> = msg_send![class!(AVCaptureAudioDataOutput), new];
            // Ask for what the encoder wants; whatever arrives is converted anyway.
            let settings = dictionary(&[
                (object(AVFormatIDKey), &integer(i64::from(FORMAT_LINEAR_PCM))),
                (object(AVSampleRateKey), &real(48_000.)),
                (object(AVNumberOfChannelsKey), &integer(1)),
                (object(AVLinearPCMBitDepthKey), &integer(16)),
                (object(AVLinearPCMIsFloatKey), &boolean(false)),
                (object(AVLinearPCMIsBigEndianKey), &boolean(false)),
                (object(AVLinearPCMIsNonInterleaved), &boolean(false)),
            ]);
            let _: () = msg_send![&*output, setAudioSettings: &*settings];
            let delegate = Delegate::new(Box::new(move |_, sample| {
                if let Some((layout, bytes)) = audio_block(sample) {
                    sink.push(layout, &bytes);
                }
            }));
            let queue = new_queue();
            let session = Session { session, outputs: vec![output], _delegate: delegate, queue };
            add_output(&session.session, &session.outputs[0], &session._delegate, queue)?;
            Ok(session)
        }
    }
}

// ---------------------------------------------------------------------------
// Writing the video file
// ---------------------------------------------------------------------------

#[derive(Default)]
struct WriterState {
    /// Timestamp of the first video frame: where the file's timeline starts.
    start: Option<f64>,
    /// Timestamp of the latest video frame.
    latest: f64,
    frames: u64,
    closed: bool,
    failure: Option<String>,
}

/// Writes camera frames and microphone audio to an MP4: H.264 at 384x384
/// (the centre square, scaled by the encoder) with AAC sound.
pub struct Mp4Writer {
    writer: Retained<AnyObject>,
    video: Retained<AnyObject>,
    audio: Retained<AnyObject>,
    state: Mutex<WriterState>,
}

unsafe impl Send for Mp4Writer {}
unsafe impl Sync for Mp4Writer {}

impl Mp4Writer {
    pub fn create(path: &Path) -> Result<Mp4Writer, String> {
        std::fs::remove_file(path).ok();
        unsafe {
            let writer: Option<Retained<AnyObject>> = msg_send![
                class!(AVAssetWriter),
                assetWriterWithURL: &*file_url(path),
                fileType: AVFileTypeMPEG4,
                error: null_mut::<*mut AnyObject>()
            ];
            let writer = writer.ok_or("The video file could not be created.")?;
            // Put the index first so the video can start playing while it downloads.
            let _: () = msg_send![&*writer, setShouldOptimizeForNetworkUse: true];

            let compression = dictionary(&[
                (object(AVVideoAverageBitRateKey), &integer(1_000_000)),
                (object(AVVideoMaxKeyFrameIntervalKey), &integer(30)),
            ]);
            let video_settings = dictionary(&[
                (object(AVVideoCodecKey), object(AVVideoCodecTypeH264)),
                (object(AVVideoWidthKey), &integer(SIDE as i64)),
                (object(AVVideoHeightKey), &integer(SIDE as i64)),
                (object(AVVideoScalingModeKey), object(AVVideoScalingModeResizeAspectFill)),
                (object(AVVideoCompressionPropertiesKey), &compression),
            ]);
            let video: Retained<AnyObject> = msg_send![
                class!(AVAssetWriterInput),
                assetWriterInputWithMediaType: AVMediaTypeVideo,
                outputSettings: &*video_settings
            ];
            let audio_settings = dictionary(&[
                (object(AVFormatIDKey), &integer(i64::from(FORMAT_AAC))),
                (object(AVSampleRateKey), &real(48_000.)),
                (object(AVNumberOfChannelsKey), &integer(1)),
                (object(AVEncoderBitRateKey), &integer(64_000)),
            ]);
            let audio: Retained<AnyObject> = msg_send![
                class!(AVAssetWriterInput),
                assetWriterInputWithMediaType: AVMediaTypeAudio,
                outputSettings: &*audio_settings
            ];
            for input in [&video, &audio] {
                let _: () = msg_send![&**input, setExpectsMediaDataInRealTime: true];
                let fits: bool = msg_send![&*writer, canAddInput: &**input];
                if !fits {
                    return Err("The video file could not be set up.".into());
                }
                let _: () = msg_send![&*writer, addInput: &**input];
            }
            let started: bool = msg_send![&*writer, startWriting];
            if !started {
                return Err(error_text(&writer).unwrap_or_else(|| "The video file could not be started.".into()));
            }
            Ok(Mp4Writer { writer, video, audio, state: Mutex::default() })
        }
    }

    /// Whether the encoder can take another video frame right now.
    #[cfg(test)]
    fn ready(&self) -> bool {
        unsafe {
            let video: bool = msg_send![&*self.video, isReadyForMoreMediaData];
            let audio: bool = msg_send![&*self.audio, isReadyForMoreMediaData];
            video && audio
        }
    }

    /// Add a camera frame. Returns the length of the video so far, in
    /// milliseconds.
    fn video(&self, sample: Sample) -> Option<u64> {
        let mut state = self.state.lock().unwrap();
        if state.closed || state.failure.is_some() {
            return None;
        }
        unsafe {
            let time = CMSampleBufferGetPresentationTimeStamp(sample);
            let seconds = time.seconds();
            let start = match state.start {
                Some(start) => start,
                None => {
                    let _: () = msg_send![&*self.writer, startSessionAtSourceTime: time];
                    state.start = Some(seconds);
                    seconds
                }
            };
            let ready: bool = msg_send![&*self.video, isReadyForMoreMediaData];
            if ready {
                let appended: bool = msg_send![&*self.video, appendSampleBuffer: sample];
                if appended {
                    state.frames += 1;
                    state.latest = state.latest.max(seconds);
                } else {
                    state.failure = Some(error_text(&self.writer).unwrap_or_else(|| "The video could not be written.".into()));
                }
            }
            Some(((state.latest - start).max(0.) * 1000.) as u64)
        }
    }

    /// Add microphone audio. Sound from before the first frame is dropped.
    fn audio(&self, sample: Sample) {
        let state = self.state.lock().unwrap();
        let Some(start) = state.start else { return };
        if state.closed || state.failure.is_some() {
            return;
        }
        unsafe {
            if CMSampleBufferGetPresentationTimeStamp(sample).seconds() < start {
                return;
            }
            let ready: bool = msg_send![&*self.audio, isReadyForMoreMediaData];
            if ready {
                let _: bool = msg_send![&*self.audio, appendSampleBuffer: sample];
            }
        }
    }

    /// Close the file. Returns the video's length in milliseconds. Blocks
    /// until the file is complete.
    pub fn finish(&self) -> Result<u64, String> {
        let (frames, millis) = {
            let mut state = self.state.lock().unwrap();
            if state.closed {
                return Err("The recording already ended.".into());
            }
            state.closed = true;
            if let Some(failure) = state.failure.take() {
                unsafe {
                    let _: () = msg_send![&*self.writer, cancelWriting];
                }
                return Err(failure);
            }
            match state.start {
                // One more frame's worth: the last frame is shown too.
                Some(start) => (state.frames, ((state.latest - start).max(0.) * 1000.) as u64 + 33),
                None => (0, 0),
            }
        };
        unsafe {
            if frames == 0 {
                let _: () = msg_send![&*self.writer, cancelWriting];
                return Err("The camera didn't deliver any video.".into());
            }
            let _: () = msg_send![&*self.video, markAsFinished];
            let _: () = msg_send![&*self.audio, markAsFinished];
            let (sender, done) = mpsc::channel::<()>();
            let sender = Mutex::new(Some(sender));
            let block = RcBlock::new(move || {
                if let Some(sender) = sender.lock().unwrap().take() {
                    sender.send(()).ok();
                }
            });
            let _: () = msg_send![&*self.writer, finishWritingWithCompletionHandler: &*block];
            if done.recv_timeout(Duration::from_secs(20)).is_err() {
                return Err("The video took too long to save.".into());
            }
            const COMPLETED: isize = 2;
            let status: isize = msg_send![&*self.writer, status];
            if status != COMPLETED {
                return Err(error_text(&self.writer).unwrap_or_else(|| "The video could not be saved.".into()));
            }
        }
        Ok(millis)
    }

    /// Abandon the file (it is left for the caller to delete).
    fn cancel(&self) {
        let mut state = self.state.lock().unwrap();
        if !state.closed {
            state.closed = true;
            unsafe {
                let _: () = msg_send![&*self.writer, cancelWriting];
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Camera
// ---------------------------------------------------------------------------

/// What the interface reads while a video message is being recorded.
#[derive(Default)]
pub struct Viewfinder {
    /// The newest frame, mirrored, 384x384 BGRA. Taken by the interface.
    frame: Mutex<Option<Vec<u8>>>,
    /// The first frame as recorded (not mirrored), for the thumbnail.
    first: Mutex<Option<Vec<u8>>>,
    millis: AtomicU64,
}

impl Viewfinder {
    /// The newest frame, if one arrived since the last call.
    pub fn take_frame(&self) -> Option<Vec<u8>> {
        self.frame.lock().unwrap().take()
    }

    /// Length of the video recorded so far.
    pub fn millis(&self) -> u64 {
        self.millis.load(Ordering::Relaxed)
    }

    fn show(&self, sample: Sample) {
        if let Some(square) = video_square(sample, true) {
            *self.frame.lock().unwrap() = Some(square);
        }
        let mut first = self.first.lock().unwrap();
        if first.is_none() {
            *first = video_square(sample, false);
        }
    }
}

/// A finished video message, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct VideoNote {
    pub path: PathBuf,
    pub thumbnail: Option<PathBuf>,
    pub millis: u64,
}

/// The camera and microphone recording a video message. Dropping it without
/// [`finish`](Self::finish) discards the file.
pub struct Camera {
    session: Option<Session>,
    writer: Arc<Mp4Writer>,
    viewfinder: Arc<Viewfinder>,
    path: PathBuf,
    finished: bool,
}

impl Camera {
    /// Open the default camera and microphone and start recording to
    /// `path`. Blocks while the camera starts.
    pub fn start(path: &Path) -> Result<Camera, String> {
        let writer = Arc::new(Mp4Writer::create(path)?);
        let viewfinder = Arc::new(Viewfinder::default());
        let abandon = |error: String| {
            writer.cancel();
            std::fs::remove_file(path).ok();
            error
        };
        let session = Self::prepare(&writer, &viewfinder, true).map_err(abandon)?;
        unsafe {
            let _: () = msg_send![&*session.session, startRunning];
            let running: bool = msg_send![&*session.session, isRunning];
            if !running {
                return Err(abandon("The camera could not be started.".into()));
            }
        }
        Ok(Camera { session: Some(session), writer, viewfinder, path: path.to_path_buf(), finished: false })
    }

    /// Build the session without starting it. `inputs` is false only when
    /// checking the configuration without touching the hardware.
    fn prepare(writer: &Arc<Mp4Writer>, viewfinder: &Arc<Viewfinder>, inputs: bool) -> Result<Session, String> {
        unsafe {
            let session: Retained<AnyObject> = msg_send![class!(AVCaptureSession), new];
            let _: () = msg_send![&*session, beginConfiguration];
            // A small capture size is plenty for a 384-pixel video.
            let small: bool = msg_send![&*session, canSetSessionPreset: AVCaptureSessionPreset640x480];
            if small {
                let _: () = msg_send![&*session, setSessionPreset: AVCaptureSessionPreset640x480];
            }
            if inputs {
                add_input(&session, Media::Camera)?;
            }
            // A Mac without a microphone still records the picture.
            let has_sound = !inputs || add_input(&session, Media::Microphone).is_ok();

            let video: Retained<AnyObject> = msg_send![class!(AVCaptureVideoDataOutput), new];
            let settings = dictionary(&[(object(kCVPixelBufferPixelFormatTypeKey), &integer(i64::from(PIXEL_BGRA)))]);
            let _: () = msg_send![&*video, setVideoSettings: &*settings];
            let _: () = msg_send![&*video, setAlwaysDiscardsLateVideoFrames: true];
            let sound: Retained<AnyObject> = msg_send![class!(AVCaptureAudioDataOutput), new];

            let video_output = Retained::as_ptr(&video) as usize;
            let delegate = Delegate::new(Box::new({
                let (writer, viewfinder) = (writer.clone(), viewfinder.clone());
                move |output, sample| {
                    if output as usize == video_output {
                        if let Some(millis) = writer.video(sample) {
                            viewfinder.millis.store(millis, Ordering::Relaxed);
                        }
                        viewfinder.show(sample);
                    } else {
                        writer.audio(sample);
                    }
                }
            }));
            let queue = new_queue();
            let mut outputs = vec![video];
            if has_sound {
                outputs.push(sound);
            }
            let session = Session { session, outputs, _delegate: delegate, queue };
            for output in &session.outputs {
                add_output(&session.session, output, &session._delegate, queue)?;
            }
            let _: () = msg_send![&*session.session, commitConfiguration];
            Ok(session)
        }
    }

    pub fn viewfinder(&self) -> Arc<Viewfinder> {
        self.viewfinder.clone()
    }

    /// Stop the camera and complete the file. Blocks: call it off the main thread.
    pub fn finish(mut self) -> Result<VideoNote, String> {
        // Stops the hardware; frames still on their way are ignored once
        // the writer is closed.
        self.session.take();
        let millis = self.writer.finish()?;
        self.finished = true;
        let thumbnail = self.viewfinder.first.lock().unwrap().take().and_then(|first| {
            let path = self.path.with_extension("jpg");
            let bytes = frame::jpeg(&first, SIDE).ok()?;
            std::fs::write(&path, bytes).ok()?;
            Some(path)
        });
        Ok(VideoNote { path: self.path.clone(), thumbnail, millis })
    }
}

impl Drop for Camera {
    fn drop(&mut self) {
        self.session.take();
        if !self.finished {
            self.writer.cancel();
            std::fs::remove_file(&self.path).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[repr(C)]
    struct CMSampleTimingInfo {
        duration: CMTime,
        presentation: CMTime,
        decode: CMTime,
    }

    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        fn CMVideoFormatDescriptionCreateForImageBuffer(allocator: *const c_void, image: *mut c_void, out: *mut *mut c_void) -> i32;
        fn CMSampleBufferCreateReadyWithImageBuffer(
            allocator: *const c_void,
            image: *mut c_void,
            format: *mut c_void,
            timing: *const CMSampleTimingInfo,
            out: *mut *mut c_void,
        ) -> i32;
        fn CMAudioFormatDescriptionCreate(
            allocator: *const c_void,
            description: *const AudioStreamBasicDescription,
            layout_size: usize,
            layout: *const c_void,
            cookie_size: usize,
            cookie: *const c_void,
            extensions: *const c_void,
            out: *mut *mut c_void,
        ) -> i32;
        fn CMBlockBufferCreateWithMemoryBlock(
            allocator: *const c_void,
            memory: *mut c_void,
            length: usize,
            block_allocator: *const c_void,
            source: *const c_void,
            offset: usize,
            data_length: usize,
            flags: u32,
            out: *mut *mut c_void,
        ) -> i32;
        fn CMBlockBufferReplaceDataBytes(source: *const c_void, block: *mut c_void, offset: usize, length: usize) -> i32;
        fn CMAudioSampleBufferCreateReadyWithPacketDescriptions(
            allocator: *const c_void,
            data: *mut c_void,
            format: *mut c_void,
            samples: isize,
            time: CMTime,
            packets: *const c_void,
            out: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferCreate(
            allocator: *const c_void,
            width: usize,
            height: usize,
            format: u32,
            attributes: *const c_void,
            out: *mut *mut c_void,
        ) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    fn time(value: i64, timescale: i32) -> CMTime {
        CMTime { value, timescale, flags: 1, epoch: 0 }
    }

    /// A 640x480 camera-like frame: blue on the left, red on the right,
    /// with a white bar that moves down from frame to frame and a green
    /// strip at the far left, which the square crop cuts off.
    fn video_sample(index: i64) -> Sample {
        unsafe {
            let mut image = null_mut();
            assert_eq!(CVPixelBufferCreate(null(), 640, 480, PIXEL_BGRA, null(), &mut image), 0);
            assert_eq!(CVPixelBufferLockBaseAddress(image, 0), 0);
            let stride = CVPixelBufferGetBytesPerRow(image);
            let pixels = std::slice::from_raw_parts_mut(CVPixelBufferGetBaseAddress(image).cast::<u8>(), stride * 480);
            let bar = (index as usize * 6) % 460;
            for y in 0..480 {
                for x in 0..640 {
                    let pixel = if (bar..bar + 20).contains(&y) {
                        [255, 255, 255, 255]
                    } else if x < 60 {
                        // Outside the centre square: must never be seen.
                        [0, 255, 0, 255]
                    } else if x < 320 {
                        [255, 0, 0, 255]
                    } else {
                        [0, 0, 255, 255]
                    };
                    pixels[y * stride + x * 4..][..4].copy_from_slice(&pixel);
                }
            }
            CVPixelBufferUnlockBaseAddress(image, 0);
            let mut format = null_mut();
            assert_eq!(CMVideoFormatDescriptionCreateForImageBuffer(null(), image, &mut format), 0);
            let timing = CMSampleTimingInfo { duration: time(1, 30), presentation: time(1000 + index, 30), decode: CMTime::default() };
            let mut sample = null_mut();
            assert_eq!(CMSampleBufferCreateReadyWithImageBuffer(null(), image, format, &timing, &mut sample), 0);
            CFRelease(format);
            CFRelease(image);
            sample.cast()
        }
    }

    /// 1024 samples of a 440 Hz tone, 48 kHz mono 16-bit, starting at `start`.
    fn audio_sample(start: i64) -> Sample {
        let format = AudioStreamBasicDescription {
            sample_rate: 48_000.,
            format_id: FORMAT_LINEAR_PCM,
            format_flags: 4 | 8, // signed integer, packed
            bytes_per_packet: 2,
            frames_per_packet: 1,
            bytes_per_frame: 2,
            channels_per_frame: 1,
            bits_per_channel: 16,
            reserved: 0,
        };
        let pcm: Vec<u8> = (start..start + 1024)
            .flat_map(|ix| (((ix as f64 / 48_000. * 440. * std::f64::consts::TAU).sin() * 9000.) as i16).to_le_bytes())
            .collect();
        unsafe {
            let mut description = null_mut();
            assert_eq!(CMAudioFormatDescriptionCreate(null(), &format, 0, null(), 0, null(), null(), &mut description), 0);
            let mut block = null_mut();
            const ASSURE_MEMORY_NOW: u32 = 1;
            assert_eq!(
                CMBlockBufferCreateWithMemoryBlock(null(), null_mut(), pcm.len(), null(), null(), 0, pcm.len(), ASSURE_MEMORY_NOW, &mut block),
                0
            );
            assert_eq!(CMBlockBufferReplaceDataBytes(pcm.as_ptr().cast(), block, 0, pcm.len()), 0);
            let mut sample = null_mut();
            // The same clock as the video: frame 1000 of 30 per second.
            let at = time(1000 * 1600 + start, 48_000);
            assert_eq!(
                CMAudioSampleBufferCreateReadyWithPacketDescriptions(null(), block, description, 1024, at, null(), &mut sample),
                0
            );
            CFRelease(description);
            CFRelease(block);
            sample.cast()
        }
    }

    #[test]
    fn audio_buffers_are_read_with_their_layout() {
        let sample = audio_sample(0);
        let (layout, bytes) = audio_block(sample).unwrap();
        unsafe { CFRelease(sample.cast()) };
        assert_eq!(layout, Layout { rate: 48_000., channels: 1, bits: 16, float: false, interleaved: true });
        assert_eq!(bytes.len(), 2048);
        assert_eq!(i16::from_le_bytes([bytes[0], bytes[1]]), 0);
        assert!(i16::from_le_bytes([bytes[40], bytes[41]]) > 4000);
    }

    #[test]
    fn camera_frames_become_mirrored_squares() {
        let sample = video_sample(40);
        let straight = video_square(sample, false).unwrap();
        let mirrored = video_square(sample, true).unwrap();
        unsafe { CFRelease(sample.cast()) };
        assert_eq!(straight.len(), SIDE * SIDE * 4);
        let pixel = |square: &[u8], x: usize, y: usize| -> [u8; 4] { square[(y * SIDE + x) * 4..][..4].try_into().unwrap() };
        assert_eq!(pixel(&straight, 20, 20), [255, 0, 0, 255]);
        assert_eq!(pixel(&straight, SIDE - 20, 20), [0, 0, 255, 255]);
        assert_eq!(pixel(&mirrored, 20, 20), [0, 0, 255, 255]);
        // The bar at source rows 240..260 lands at 192..208.
        assert_eq!(pixel(&straight, 20, 200), [255, 255, 255, 255]);
    }

    #[test]
    fn writes_a_square_mp4_with_sound() {
        let dir = std::env::temp_dir().join(format!("hotline-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("note.mp4");
        let writer = Mp4Writer::create(&path).unwrap();
        let mut heard = 0i64;
        let mut elapsed = 0;
        // Two seconds of video with the sound that goes with each frame.
        for index in 0..60 {
            let waited = std::time::Instant::now();
            while !writer.ready() && waited.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(2));
            }
            let sample = video_sample(index);
            elapsed = writer.video(sample).unwrap();
            unsafe { CFRelease(sample.cast()) };
            while heard < (index + 1) * 1600 {
                let sample = audio_sample(heard);
                writer.audio(sample);
                unsafe { CFRelease(sample.cast()) };
                heard += 1024;
            }
        }
        assert_eq!(elapsed, 1966);
        let millis = writer.finish().unwrap();
        assert_eq!(millis, 1999);
        // Finishing twice is refused, and later frames are ignored.
        assert!(writer.finish().is_err());
        let sample = video_sample(61);
        assert!(writer.video(sample).is_none());
        unsafe { CFRelease(sample.cast()) };

        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[4..8], b"ftyp");
        let has = |tag: &[u8]| bytes.windows(tag.len()).any(|window| window == tag);
        assert!(has(b"moov") && has(b"avc1") && has(b"mp4a"));
        // The index comes before the media, for playing while downloading.
        let find = |tag: &[u8]| bytes.windows(4).position(|window| window == tag).unwrap();
        assert!(find(b"moov") < find(b"mdat"));
        // Kept for inspection with other tools when asked.
        if let Ok(keep) = std::env::var("HOTLINE_TEST_MEDIA_DIR") {
            std::fs::copy(&path, Path::new(&keep).join("note.mp4")).unwrap();
        }
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_video_without_frames_is_an_error() {
        let dir = std::env::temp_dir().join(format!("hotline-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("empty.mp4");
        let writer = Mp4Writer::create(&path).unwrap();
        assert_eq!(writer.finish(), Err("The camera didn't deliver any video.".into()));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn capture_sessions_accept_our_configuration() {
        // Everything except the devices themselves: outputs, their formats,
        // the delegate and its queue. Nothing is started, so nothing prompts.
        let dir = std::env::temp_dir().join(format!("hotline-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (recording, sink) = super::super::voice::VoiceRecording::start(&dir.join("unused.ogg")).unwrap();
        let microphone = Microphone::prepare(sink, false).unwrap();
        assert_eq!(microphone.outputs.len(), 1);
        drop(microphone);
        drop(recording);

        let path = dir.join("unused.mp4");
        let writer = Arc::new(Mp4Writer::create(&path).unwrap());
        let viewfinder = Arc::new(Viewfinder::default());
        let camera = Camera::prepare(&writer, &viewfinder, false).unwrap();
        assert_eq!(camera.outputs.len(), 2);
        // The delegate answers the selector both outputs call, and routes
        // by which output is calling.
        let video = video_sample(0);
        let sound = audio_sample(0);
        unsafe {
            let delegate: &Delegate = &camera._delegate;
            let nobody = null::<AnyObject>();
            let _: () = msg_send![delegate, captureOutput: &*camera.outputs[0], didOutputSampleBuffer: video, fromConnection: nobody];
            let _: () = msg_send![delegate, captureOutput: &*camera.outputs[1], didOutputSampleBuffer: sound, fromConnection: nobody];
            CFRelease(video.cast());
            CFRelease(sound.cast());
        }
        assert!(viewfinder.take_frame().is_some());
        assert!(viewfinder.take_frame().is_none());
        assert_eq!(writer.state.lock().unwrap().frames, 1);
        drop(camera);
        writer.cancel();
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn permission_status_can_be_read() {
        // Reading never prompts; whatever this Mac says is one of the three.
        for media in [Media::Microphone, Media::Camera] {
            assert!(matches!(access(media), Access::Granted | Access::Undecided | Access::Denied));
        }
    }
}
