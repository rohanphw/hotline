//! Feeding the system player a video that is still downloading.
//!
//! The player is given an address with a scheme of our own, so it asks this
//! loader for every stretch of bytes it wants. The loader answers from the
//! part of the file Telegram has written so far and keeps the rest of each
//! request waiting until the bytes arrive; the UI looks at what is waited
//! for ([`Source::wanted`]) and points the download there.
//!
//! The player calls in on a queue of its own; the UI thread hands over new
//! download progress with [`Source::update`]. Both go through one lock.

use std::{
    ffi::{c_char, c_void},
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::PathBuf,
    ptr::null,
    sync::{Arc, Mutex, MutexGuard},
};

use objc2::{
    AnyThread, DefinedClass, class, define_class, msg_send,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, Bool, NSObject},
};
use objc2_foundation::NSString;

use super::stream::{self, Ranges, Serve};

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attributes: *const c_void) -> *mut c_void;
    fn dispatch_release(object: *mut c_void);
}

/// The most handed over in one go, so a call from the UI thread stays short.
const BUDGET: i64 = 4 << 20;
/// Reads of bytes the download says are on disk that may fail in a row
/// (file shorter than claimed, moved, cache cleared) before the waiting
/// requests are failed rather than kept waiting for ever.
const READ_FAILURES: u32 = 3;

struct Pending {
    request: Retained<AnyObject>,
    /// The file's type and length have been given (when it asked for them).
    described: bool,
}

struct Inner {
    path: Option<PathBuf>,
    /// Open handle on `path`.
    file: Option<(PathBuf, File)>,
    total: i64,
    ranges: Ranges,
    complete: bool,
    pending: Vec<Pending>,
    scratch: Vec<u8>,
    /// Failed reads in a row.
    read_failures: u32,
    /// The player is gone: everything is answered with an error.
    closed: bool,
}

/// What is known about one file being streamed, shared with the player's
/// loader.
pub struct Source {
    inner: Mutex<Inner>,
}

// The loading requests are only touched under the lock, and the system
// allows answering them from any thread.
unsafe impl Send for Source {}
unsafe impl Sync for Source {}

impl Source {
    pub fn new(total: i64) -> Arc<Source> {
        Arc::new(Source {
            inner: Mutex::new(Inner {
                path: None,
                file: None,
                total,
                ranges: Ranges::new(),
                complete: false,
                pending: Vec::new(),
                scratch: Vec::new(),
                read_failures: 0,
                closed: false,
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// New download progress: where the (partial) file is, which bytes of it
    /// are written, and whether it is finished. Answers whatever can now be.
    pub fn update(&self, path: Option<&str>, ranges: &Ranges, complete: bool, total: i64) {
        let mut inner = self.lock();
        if inner.closed {
            return;
        }
        let path = path.filter(|p| !p.is_empty()).map(PathBuf::from);
        if path.is_some() && path != inner.path {
            inner.path = path;
            inner.read_failures = 0;
        }
        if inner.ranges != *ranges {
            inner.ranges = ranges.clone();
            inner.read_failures = 0;
        }
        inner.complete |= complete;
        if total > 0 {
            inner.total = total;
        }
        inner.pump();
    }

    /// The byte the player is waiting for, if it is waiting: the most recent
    /// request's (after a seek, that is the one that matters).
    pub fn wanted(&self) -> Option<i64> {
        let inner = self.lock();
        if inner.complete {
            return None;
        }
        inner.pending.iter().rev().find_map(|pending| {
            let data: Option<Retained<AnyObject>> = unsafe { msg_send![&*pending.request, dataRequest] };
            let current: i64 = unsafe { msg_send![&*data?, currentOffset] };
            (inner.ranges.end_from(current) <= current).then_some(current)
        })
    }

    fn add(&self, request: Retained<AnyObject>) {
        let mut inner = self.lock();
        if inner.closed {
            unsafe { fail(&request) };
            return;
        }
        inner.pending.push(Pending { request, described: false });
        inner.pump();
    }

    fn cancel(&self, request: *mut AnyObject) {
        // The player may cancel from inside a call made under the lock; then
        // the next pass drops the request instead (it checks for that).
        if let Ok(mut inner) = self.inner.try_lock() {
            inner.pending.retain(|pending| !std::ptr::eq(&*pending.request, request));
        }
    }

    /// Give up on everything still waiting (the player is going away).
    /// Calling it again does nothing.
    pub fn close(&self) {
        let mut inner = self.lock();
        inner.closed = true;
        inner.fail_all();
        inner.file = None;
    }

    #[cfg(test)]
    fn pending(&self) -> usize {
        self.lock().pending.len()
    }
}

/// End a loading request with an error, unless the player has already
/// finished or cancelled it. (`finishLoading` would be wrong for a request
/// whose content type was never given: AVFoundation throws, which aborts.)
unsafe fn fail(request: &AnyObject) {
    unsafe {
        let (finished, cancelled): (bool, bool) = (msg_send![request, isFinished], msg_send![request, isCancelled]);
        if finished || cancelled {
            return;
        }
        let domain = NSString::from_str("app.hotline.stream");
        // NSURLErrorCancelled for a player going away; the same code reads
        // fine for a file that can no longer be read.
        let error: Retained<AnyObject> =
            msg_send![class!(NSError), errorWithDomain: &*domain, code: -999isize, userInfo: null::<AnyObject>()];
        let _: () = msg_send![request, finishLoadingWithError: &*error];
    }
}

impl Inner {
    fn fail_all(&mut self) {
        for pending in self.pending.drain(..) {
            unsafe { fail(&pending.request) };
        }
    }

    /// Answer the waiting requests as far as the file allows.
    fn pump(&mut self) {
        if self.closed {
            self.fail_all();
            return;
        }
        let mut budget = BUDGET;
        let mut ix = 0;
        while ix < self.pending.len() {
            let request = self.pending[ix].request.clone();
            let (finished, cancelled): (bool, bool) = unsafe { (msg_send![&*request, isFinished], msg_send![&*request, isCancelled]) };
            if finished || cancelled {
                // Over on the player's side; finishing it again is an error.
                self.pending.remove(ix);
            } else if self.answer(&request, ix, &mut budget) {
                unsafe {
                    let _: () = msg_send![&*request, finishLoading];
                }
                self.pending.remove(ix);
            } else {
                ix += 1;
            }
            if self.read_failures >= READ_FAILURES {
                // The bytes said to be there can't be read: nothing waiting
                // will be answered by waiting longer.
                self.fail_all();
                return;
            }
        }
    }

    /// Serve one request. True once it has had everything it asked for.
    fn answer(&mut self, request: &AnyObject, ix: usize, budget: &mut i64) -> bool {
        unsafe {

            if !self.pending[ix].described {
                let info: Option<Retained<AnyObject>> = msg_send![request, contentInformationRequest];
                match info {
                    Some(info) => {
                        // The length is known up front; the type needs the
                        // file's first bytes.
                        if self.total <= 0 || !(self.complete || self.ranges.contains(0, 12)) {
                            return false;
                        }
                        let mut head = [0u8; 12];
                        let read = self.read(0, &mut head);
                        if !read && self.read_failures >= READ_FAILURES {
                            return false;
                        }
                        let kind = if read { stream::content_type(&head) } else { stream::content_type(&[]) };
                        let kind = NSString::from_str(kind);
                        let _: () = msg_send![&*info, setContentType: &*kind];
                        let _: () = msg_send![&*info, setContentLength: self.total];
                        let _: () = msg_send![&*info, setByteRangeAccessSupported: true];
                        self.pending[ix].described = true;
                    }
                    None => self.pending[ix].described = true,
                }
            }

            let data: Option<Retained<AnyObject>> = msg_send![request, dataRequest];
            let Some(data) = data else { return true };
            let offset: i64 = msg_send![&*data, requestedOffset];
            let length: isize = msg_send![&*data, requestedLength];
            let to_end: bool = msg_send![&*data, requestsAllDataToEndOfResource];
            let end = if to_end || self.total > 0 && offset + length as i64 > self.total { self.total } else { offset + length as i64 };
            loop {
                let current: i64 = msg_send![&*data, currentOffset];
                match stream::serve(&self.ranges, self.complete, self.total, current, end) {
                    Serve::Done => return true,
                    Serve::Wait => return false,
                    Serve::Data { start, end } => {
                        if *budget <= 0 {
                            return false;
                        }
                        let mut bytes = std::mem::take(&mut self.scratch);
                        bytes.resize((end - start) as usize, 0);
                        let mut read = self.read(start, &mut bytes);
                        // Reopened each time: the file may have just been replaced.
                        while !read && self.read_failures < READ_FAILURES {
                            read = self.read(start, &mut bytes);
                        }
                        if read {
                            let chunk: Retained<AnyObject> =
                                msg_send![class!(NSData), dataWithBytes: bytes.as_ptr().cast::<c_void>(), length: bytes.len()];
                            let _: () = msg_send![&*data, respondWithData: &*chunk];
                            *budget -= end - start;
                        }
                        self.scratch = bytes;
                        if !read {
                            return false;
                        }
                    }
                }
            }
        }
    }

    /// Fill `into` from the file at `offset`. False if that failed.
    fn read(&mut self, offset: i64, into: &mut [u8]) -> bool {
        let Some(path) = self.path.clone() else { return false };
        if self.file.as_ref().is_none_or(|(open, _)| *open != path) {
            self.file = File::open(&path).ok().map(|file| (path.clone(), file));
        }
        let read = match self.file.as_mut() {
            Some((_, file)) => file.seek(SeekFrom::Start(offset.max(0) as u64)).is_ok() && file.read_exact(into).is_ok(),
            None => false,
        };
        if read {
            self.read_failures = 0;
        } else {
            self.read_failures += 1;
            // Open it afresh next time: it may have been replaced.
            self.file = None;
        }
        read
    }
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class does
    // not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[name = "HotlineStreamLoader"]
    #[ivars = Arc<Source>]
    struct Delegate;

    impl Delegate {
        #[unsafe(method(resourceLoader:shouldWaitForLoadingOfRequestedResource:))]
        fn should_wait(&self, _loader: *mut AnyObject, request: *mut AnyObject) -> Bool {
            // Called on a queue of the player's: objects made while answering
            // are released here, not whenever that queue's thread gets to it.
            autoreleasepool(|_| match unsafe { Retained::retain(request) } {
                Some(request) => {
                    self.ivars().add(request);
                    Bool::YES
                }
                None => Bool::NO,
            })
        }

        #[unsafe(method(resourceLoader:didCancelLoadingRequest:))]
        fn did_cancel(&self, _loader: *mut AnyObject, request: *mut AnyObject) {
            autoreleasepool(|_| self.ivars().cancel(request));
        }
    }
);

/// A player item that reads through a [`Source`]. Keep it alive as long as
/// the item: the system holds the loader only weakly.
pub struct Streamed {
    pub item: Retained<AnyObject>,
    asset: Retained<AnyObject>,
    _delegate: Retained<Delegate>,
    queue: *mut c_void,
    pub source: Arc<Source>,
}

impl Streamed {
    pub fn open(file_id: i32, source: Arc<Source>) -> Option<Streamed> {
        let delegate = Delegate::alloc().set_ivars(source.clone());
        let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
        let address = NSString::from_str(&stream::stream_url(file_id));
        unsafe {
            let url: Option<Retained<AnyObject>> = msg_send![class!(NSURL), URLWithString: &*address];
            let asset: Option<Retained<AnyObject>> =
                msg_send![class!(AVURLAsset), URLAssetWithURL: &*url?, options: null::<AnyObject>()];
            let asset = asset?;
            let loader: Retained<AnyObject> = msg_send![&*asset, resourceLoader];
            let queue = dispatch_queue_create(c"app.hotline.stream".as_ptr(), null());
            let _: () = msg_send![&*loader, setDelegate: &*delegate, queue: queue.cast::<AnyObject>()];
            let item: Option<Retained<AnyObject>> = msg_send![class!(AVPlayerItem), playerItemWithAsset: &*asset];
            let Some(item) = item else {
                dispatch_release(queue);
                return None;
            };
            Some(Streamed { item, asset, _delegate: delegate, queue, source })
        }
    }
}

impl Drop for Streamed {
    fn drop(&mut self) {
        unsafe {
            let loader: Retained<AnyObject> = msg_send![&*self.asset, resourceLoader];
            let _: () = msg_send![&*loader, setDelegate: null::<AnyObject>(), queue: null::<AnyObject>()];
            self.source.close();
            dispatch_release(self.queue);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

    use super::*;

    fn clip() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/clip.mp4")
    }

    /// The system's verdict on the asset's length: (status, seconds).
    /// AVKeyValueStatus: 2 loaded, 3 failed.
    fn duration_status(asset: &AnyObject) -> (isize, f64) {
        let key = NSString::from_str("duration");
        unsafe {
            let status: isize = msg_send![asset, statusOfValueForKey: &*key, error: std::ptr::null_mut::<*mut AnyObject>()];
            if status != 2 {
                return (status, 0.);
            }
            #[repr(C, packed(4))]
            #[derive(Clone, Copy)]
            struct Time(i64, i32, u32, i64);
            unsafe impl objc2::Encode for Time {
                const ENCODING: objc2::Encoding = objc2::Encoding::Struct(
                    "?",
                    &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
                );
            }
            let time: Time = msg_send![asset, duration];
            let Time(value, scale, ..) = time;
            (status, value as f64 / scale.max(1) as f64)
        }
    }

    fn start_loading(asset: &AnyObject) {
        let keys: Retained<AnyObject> = unsafe {
            let key = NSString::from_str("duration");
            msg_send![class!(NSArray), arrayWithObject: &*key]
        };
        unsafe {
            let _: () = msg_send![asset, loadValuesAsynchronouslyForKeys: &*keys, completionHandler: std::ptr::null::<AnyObject>()];
        }
    }

    fn wait(what: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(10) {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    #[test]
    fn the_player_reads_a_file_through_the_loader_as_it_arrives() {
        let path = clip();
        let total = std::fs::metadata(&path).unwrap().len() as i64;
        let source = Source::new(total);
        let streamed = Streamed::open(9005, source.clone()).expect("an item");
        start_loading(&streamed.asset);

        // Nothing on disk yet: the player waits, for the start of the file.
        assert!(wait(|| source.wanted() == Some(0)), "the loader was never asked for the start");
        assert_eq!(duration_status(&streamed.asset).0, 1, "loading");

        // The first half arrives: enough for a file laid out for streaming
        // to say how long it is.
        let mut ranges = Ranges::new();
        ranges.insert(0, total / 2);
        source.update(path.to_str(), &ranges, false, total);
        assert!(wait(|| duration_status(&streamed.asset).0 == 2), "never loaded: {:?}", duration_status(&streamed.asset));
        let (_, seconds) = duration_status(&streamed.asset);
        assert!((seconds - 6.).abs() < 0.1, "{seconds}");
        drop(streamed);
    }

    #[test]
    fn closing_fails_waiting_requests_once_without_finishing_them() {
        let path = clip();
        let total = std::fs::metadata(&path).unwrap().len() as i64;
        let source = Source::new(total);
        let streamed = Streamed::open(9006, source.clone()).expect("an item");
        start_loading(&streamed.asset);
        // Waiting for the first bytes, its content type never given:
        // `finishLoading` on it would throw.
        assert!(wait(|| source.pending() > 0), "never asked");
        source.close();
        assert_eq!(source.pending(), 0);
        assert!(wait(|| duration_status(&streamed.asset).0 == 3), "{:?}", duration_status(&streamed.asset));
        // Again (and once more when the item goes): nothing happens.
        source.close();
        source.update(path.to_str(), &Ranges::new(), true, total);
        drop(streamed);
        assert_eq!(source.pending(), 0);
    }

    #[test]
    fn bytes_that_cannot_be_read_fail_the_request_instead_of_waiting() {
        let path = clip();
        let total = std::fs::metadata(&path).unwrap().len() as i64;
        // The download claims the whole file, but the file on disk is short.
        let short = std::env::temp_dir().join(format!("hotline-short-{}.mp4", std::process::id()));
        std::fs::write(&short, &std::fs::read(&path).unwrap()[..64]).unwrap();
        let source = Source::new(total);
        let streamed = Streamed::open(9007, source.clone()).expect("an item");
        start_loading(&streamed.asset);
        assert!(wait(|| source.pending() > 0), "never asked");
        let mut ranges = Ranges::new();
        ranges.insert(0, total);
        source.update(short.to_str(), &ranges, false, total);
        assert!(wait(|| duration_status(&streamed.asset).0 == 3), "{:?}", duration_status(&streamed.asset));
        assert_eq!(source.pending(), 0);
        drop(streamed);
        std::fs::remove_file(short).ok();
    }

    #[test]
    fn something_that_is_not_a_video_fails_cleanly() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/demo/note.jpg");
        let total = std::fs::metadata(&path).unwrap().len() as i64;
        let source = Source::new(total);
        let streamed = Streamed::open(9004, source.clone()).expect("an item");
        start_loading(&streamed.asset);
        source.update(path.to_str(), &Ranges::new(), true, total);
        assert!(wait(|| duration_status(&streamed.asset).0 == 3), "{:?}", duration_status(&streamed.asset));
    }
}
