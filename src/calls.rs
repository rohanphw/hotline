//! Calls: the bridge between TDLib's call signalling and the media engine
//! that carries audio and video.
//!
//! The engine (WebRTC with Telegram's call library) is linked into this
//! process when it has been built with `scripts/calls-engine.sh`. Without it
//! the app still builds and runs; calling is simply unavailable.

use objc2_core_foundation::CFRetained;
use objc2_core_video::CVPixelBuffer;
use serde_json::{Value, json};

pub mod devices;

/// Whether this build can place and receive calls.
pub fn available() -> bool {
    cfg!(calls_engine)
}

/// The call protocol we speak, sent to Telegram when creating or accepting a call.
pub fn protocol() -> Value {
    let (versions, max_layer) = engine::versions();
    json!({
        "@type": "callProtocol",
        "udp_p2p": true,
        "udp_reflector": true,
        "min_layer": 65,
        "max_layer": max_layer,
        "library_versions": versions,
    })
}

/// A decoded video frame, ready to hand to the renderer.
#[derive(Clone)]
pub struct Frame(pub CFRetained<CVPixelBuffer>);

// Pixel buffers are immutable once delivered and CoreVideo retains/releases atomically.
unsafe impl Send for Frame {}
unsafe impl Sync for Frame {}

/// State of the media connection.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Link {
    Connecting,
    Established,
    Reconnecting,
    Failed,
}

/// What the engine reports while a call runs. Delivered on a channel so the
/// UI can handle it on its own thread.
#[derive(Debug)]
pub enum Event {
    Link(Link),
    /// Data to pass to the other side through Telegram.
    Signaling(Vec<u8>),
    /// The other side's microphone and camera.
    RemoteMedia { audio: bool, video: bool },
    /// A new video frame is available from `Session::remote_frame` / `local_frame`.
    Frame,
    /// Screen sharing stopped on its own (the screen or window went away).
    ScreenEnded,
}

/// A screen or window that can be shared.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureSource {
    /// What `Session::set_screen` / `GroupSession::start_screen` take.
    pub key: String,
    /// The window's title; empty for a whole screen.
    pub title: String,
    pub window: bool,
}

impl CaptureSource {
    /// How the source reads in the picker. `screens` is how many screens there are.
    pub fn label(&self, index: usize, screens: usize) -> String {
        match (self.window, screens) {
            (true, _) => self.title.clone(),
            (false, 0 | 1) => "Entire screen".into(),
            (false, _) => format!("Screen {}", index + 1),
        }
    }
}

/// The endpoint under which our own screen share's frames arrive in a group call.
pub const SCREEN_ENDPOINT: &str = "#screen";

pub use engine::{capture_sources, screen_access};

/// TDLib requests for video chats and screen sharing, built in one place so
/// the demo backend's tests use the very same shapes.
pub mod requests {
    use serde_json::{Value, json};

    /// Start a video chat in a group or channel right away.
    pub fn create_video_chat(chat_id: i64) -> Value {
        json!({"@type": "createVideoChat", "chat_id": chat_id, "title": "", "start_date": 0, "is_rtmp_stream": false})
    }

    /// Ask Telegram to carry our screen share, with the engine's join payload.
    pub fn screen_sharing(call_id: i32, audio_source: u32, payload: &str) -> Value {
        // TDLib's audio source ids are the same 32 bits, read as signed.
        json!({"@type": "startGroupCallScreenSharing", "group_call_id": call_id,
               "audio_source_id": audio_source as i32, "payload": payload})
    }

    /// A video chat title as Telegram takes it: trimmed, at most 64 characters.
    pub fn clean_title(title: &str) -> String {
        title.trim().chars().take(64).collect()
    }
}

/// One relay or STUN/TURN server from `callStateReady`.
#[derive(Debug, PartialEq)]
struct Server {
    id: u8,
    host: String,
    port: u16,
    login: String,
    password: String,
    turn: bool,
    tcp: bool,
}

/// Translate TDLib's server list into what the engine expects. Telegram's own
/// reflectors act as TURN servers whose password is the hex peer tag, and are
/// numbered by the order of their ids.
fn servers(ready: &Value) -> Vec<Server> {
    use base64::Engine as _;
    let list: Vec<&Value> = ready["servers"].as_array().into_iter().flatten().collect();
    let id_of = |server: &Value| match &server["id"] {
        Value::String(text) => text.parse::<i64>().unwrap_or(0),
        other => other.as_i64().unwrap_or(0),
    };
    let mut reflector_ids: Vec<i64> = list
        .iter()
        .filter(|server| server["type"]["@type"] == "callServerTypeTelegramReflector")
        .map(|server| id_of(server))
        .collect();
    reflector_ids.sort_unstable();
    reflector_ids.dedup();

    let mut result = Vec::new();
    for server in list {
        let hosts = [server["ip_address"].as_str().unwrap_or(""), server["ipv6_address"].as_str().unwrap_or("")];
        let port = server["port"].as_u64().unwrap_or(0) as u16;
        let kind = &server["type"];
        let mut push = |id: u8, login: &str, password: &str, turn: bool, tcp: bool| {
            for host in hosts.iter().filter(|host| !host.is_empty()) {
                result.push(Server {
                    id,
                    host: host.to_string(),
                    port,
                    login: login.to_string(),
                    password: password.to_string(),
                    turn,
                    tcp,
                });
            }
        };
        match kind["@type"].as_str() {
            Some("callServerTypeTelegramReflector") => {
                let tag = base64::engine::general_purpose::STANDARD
                    .decode(kind["peer_tag"].as_str().unwrap_or(""))
                    .unwrap_or_default();
                let password: String = tag.iter().map(|byte| format!("{byte:02x}")).collect();
                let index = reflector_ids.iter().position(|id| *id == id_of(server)).unwrap_or(0);
                push((index + 1) as u8, "reflector", &password, true, kind["is_tcp"].as_bool().unwrap_or(false));
            }
            Some("callServerTypeWebrtc") => {
                if kind["supports_stun"].as_bool().unwrap_or(false) {
                    push(0, "", "", false, false);
                }
                let (login, password) = (kind["username"].as_str().unwrap_or(""), kind["password"].as_str().unwrap_or(""));
                if kind["supports_turn"].as_bool().unwrap_or(false) && !login.is_empty() && !password.is_empty() {
                    push(0, login, password, true, false);
                }
            }
            _ => {}
        }
    }
    result
}

/// What the engine reports while in a group call.
#[derive(Debug)]
pub enum GroupEvent {
    /// The media connection to Telegram's servers went up or down.
    Connected(bool),
    /// What to send to Telegram to join (or rejoin) the call.
    JoinPayload { audio_source: u32, json: String },
    /// New audio levels or video frames are waiting to be read.
    Activity,
    /// What to send to Telegram to start screen sharing.
    ScreenPayload { audio_source: u32, json: String },
    /// Screen sharing stopped on its own.
    ScreenEnded,
}

/// A participant's video stream to receive.
pub struct VideoChannel {
    pub endpoint: String,
    pub audio_source: u32,
    pub participant_id: i64,
    pub groups: Vec<(String, Vec<u32>)>,
    /// 0 thumbnail, 1 medium, 2 full.
    pub quality: i32,
}

pub use engine::{GroupSession, Session};

#[cfg(calls_engine)]
mod engine {
    use std::{
        ffi::{CStr, CString, c_char, c_int, c_void},
        ptr::NonNull,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    use objc2_core_foundation::CFRetained;
    use objc2_core_video::CVPixelBuffer;
    use serde_json::Value;

    use std::collections::HashMap;

    use super::{Event, Frame, GroupEvent, Link, VideoChannel};

    #[repr(C)]
    struct HcEvents {
        ctx: *mut c_void,
        state: extern "C" fn(*mut c_void, c_int),
        signaling: extern "C" fn(*mut c_void, *const u8, usize),
        remote_media: extern "C" fn(*mut c_void, c_int, c_int),
        signal_bars: extern "C" fn(*mut c_void, c_int),
        frame: extern "C" fn(*mut c_void, c_int, *mut c_void),
        stopped: extern "C" fn(*mut c_void),
        screen_ended: extern "C" fn(*mut c_void),
    }

    #[repr(C)]
    struct HcCaptureSource {
        key: [c_char; 64],
        title: [c_char; 192],
        is_window: c_int,
        id: i64,
    }

    #[repr(C)]
    struct HcServer {
        id: u8,
        host: *const c_char,
        port: u16,
        login: *const c_char,
        password: *const c_char,
        is_turn: c_int,
        is_tcp: c_int,
    }

    #[repr(C)]
    struct HcConfig {
        version: *const c_char,
        key: *const u8,
        is_outgoing: c_int,
        allow_p2p: c_int,
        max_layer: c_int,
        custom_parameters: *const c_char,
        servers: *const HcServer,
        server_count: usize,
        log_path: *const c_char,
        video: c_int,
        silent: c_int,
    }

    #[repr(C)]
    struct HcCall {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        fn hc_versions() -> *const c_char;
        fn hc_max_layer() -> c_int;
        fn hc_request_access(video: c_int);
        fn hc_call_start(config: *const HcConfig, events: *const HcEvents) -> *mut HcCall;
        fn hc_call_receive_signaling(call: *mut HcCall, data: *const u8, len: usize);
        fn hc_call_set_muted(call: *mut HcCall, muted: c_int);
        fn hc_call_set_video(call: *mut HcCall, enabled: c_int);
        fn hc_call_set_screen(call: *mut HcCall, source_key: *const c_char, camera: c_int);
        fn hc_call_relay_id(call: *mut HcCall) -> i64;
        fn hc_screen_access(request: c_int) -> c_int;
        fn hc_capture_sources(out: *mut HcCaptureSource, capacity: usize) -> usize;
        fn hc_call_stop(call: *mut HcCall);
        fn hc_media_devices(kind: c_int, out: *mut HcDevice, capacity: usize) -> usize;
        fn hc_media_set(media: *const HcMedia);
    }

    #[repr(C)]
    struct HcDevice {
        id: [c_char; 256],
        name: [c_char; 256],
        is_default: c_int,
    }

    #[repr(C)]
    struct HcMedia {
        audio_input: *const c_char,
        audio_output: *const c_char,
        camera: *const c_char,
        noise_suppression: c_int,
    }

    /// Connected devices of one kind, as CoreAudio or AVFoundation see them.
    pub fn media_devices(kind: super::devices::Kind) -> Vec<super::devices::Device> {
        const CAPACITY: usize = 32;
        let mut raw: Vec<HcDevice> = Vec::with_capacity(CAPACITY);
        let count = unsafe { hc_media_devices(kind.code(), raw.as_mut_ptr(), CAPACITY) }.min(CAPACITY);
        unsafe { raw.set_len(count) };
        let text = |chars: &[c_char]| unsafe { CStr::from_ptr(chars.as_ptr()) }.to_string_lossy().into_owned();
        raw.iter()
            .map(|device| super::devices::Device {
                id: text(&device.id),
                name: text(&device.name),
                default: device.is_default != 0,
            })
            .collect()
    }

    /// Hand the engine the devices and processing to use, now and for later calls.
    pub fn set_media(prefs: &super::devices::MediaPrefs) {
        let text = |value: &str| CString::new(value).unwrap_or_default();
        let (input, output, camera) = (text(&prefs.microphone.id), text(&prefs.speakers.id), text(&prefs.camera.id));
        let media = HcMedia {
            audio_input: input.as_ptr(),
            audio_output: output.as_ptr(),
            camera: camera.as_ptr(),
            noise_suppression: prefs.noise_suppression as c_int,
        };
        unsafe { hc_media_set(&media) }
    }

    /// Whether the app may record the screen; `request` shows macOS's prompt
    /// if the user has not decided yet.
    pub fn screen_access(request: bool) -> bool {
        unsafe { hc_screen_access(request as c_int) != 0 }
    }

    /// Screens, then titled windows, that can be shared.
    pub fn capture_sources() -> Vec<super::CaptureSource> {
        const CAPACITY: usize = 64;
        let mut raw: Vec<HcCaptureSource> = Vec::with_capacity(CAPACITY);
        let count = unsafe { hc_capture_sources(raw.as_mut_ptr(), CAPACITY) }.min(CAPACITY);
        unsafe { raw.set_len(count) };
        let text = |chars: &[c_char]| unsafe { CStr::from_ptr(chars.as_ptr()) }.to_string_lossy().into_owned();
        raw.iter()
            .map(|source| super::CaptureSource {
                key: text(&source.key),
                title: text(&source.title),
                window: source.is_window != 0,
            })
            .collect()
    }

    pub fn versions() -> (Vec<String>, i32) {
        let joined = unsafe { CStr::from_ptr(hc_versions()) }.to_string_lossy().into_owned();
        (joined.split(',').map(str::to_string).collect(), unsafe { hc_max_layer() })
    }

    /// What engine threads share with the UI.
    struct Shared {
        events: async_channel::Sender<Event>,
        remote: Mutex<Option<Frame>>,
        local: Mutex<Option<Frame>>,
        /// A `Frame` event is already queued; no need for another.
        frame_queued: AtomicBool,
    }

    fn shared<'a>(ctx: *mut c_void) -> &'a Shared {
        unsafe { &*(ctx as *const Shared) }
    }

    extern "C" fn on_state(ctx: *mut c_void, state: c_int) {
        let link = match state {
            1 => Link::Established,
            2 => Link::Failed,
            3 => Link::Reconnecting,
            _ => Link::Connecting,
        };
        let _ = shared(ctx).events.try_send(Event::Link(link));
    }

    extern "C" fn on_signaling(ctx: *mut c_void, data: *const u8, len: usize) {
        let data = unsafe { std::slice::from_raw_parts(data, len) }.to_vec();
        let _ = shared(ctx).events.try_send(Event::Signaling(data));
    }

    extern "C" fn on_remote_media(ctx: *mut c_void, audio: c_int, video: c_int) {
        let _ = shared(ctx).events.try_send(Event::RemoteMedia { audio: audio != 0, video: video != 0 });
    }

    extern "C" fn on_signal_bars(_ctx: *mut c_void, _bars: c_int) {}

    extern "C" fn on_frame(ctx: *mut c_void, source: c_int, pixels: *mut c_void) {
        let Some(pixels) = NonNull::new(pixels as *mut CVPixelBuffer) else { return };
        // The engine hands over its reference.
        let frame = Frame(unsafe { CFRetained::from_raw(pixels) });
        let shared = shared(ctx);
        let slot = if source == 0 { &shared.remote } else { &shared.local };
        *slot.lock().unwrap() = Some(frame);
        if !shared.frame_queued.swap(true, Ordering::AcqRel) {
            let _ = shared.events.try_send(Event::Frame);
        }
    }

    extern "C" fn on_screen_ended(ctx: *mut c_void) {
        let _ = shared(ctx).events.try_send(Event::ScreenEnded);
    }

    extern "C" fn on_stopped(ctx: *mut c_void) {
        // The engine is done with the context: release its reference.
        drop(unsafe { Arc::from_raw(ctx as *const Shared) });
    }

    /// A running call's media. Dropping it hangs up the media side.
    pub struct Session {
        raw: *mut HcCall,
        shared: Arc<Shared>,
    }

    impl Session {
        /// Start media for a call that reached `callStateReady`.
        pub fn start(ready: &Value, outgoing: bool, video: bool) -> Option<(Session, async_channel::Receiver<Event>)> {
            use base64::Engine as _;
            let key = base64::engine::general_purpose::STANDARD
                .decode(ready["encryption_key"].as_str().unwrap_or(""))
                .ok()
                .filter(|key| key.len() == 256)?;
            let protocol = &ready["protocol"];
            let version = protocol["library_versions"].as_array().and_then(|v| v.first()).and_then(Value::as_str)?;
            let text = |value: &str| CString::new(value).unwrap_or_default();
            let version = text(version);
            let custom = text(ready["custom_parameters"].as_str().unwrap_or(""));
            // Set HOTLINE_CALL_LOG to a file path to capture the engine's log.
            let log_path = text(&std::env::var("HOTLINE_CALL_LOG").unwrap_or_default());

            let servers = super::servers(ready);
            let strings: Vec<(CString, CString, CString)> =
                servers.iter().map(|s| (text(&s.host), text(&s.login), text(&s.password))).collect();
            let raw_servers: Vec<HcServer> = servers
                .iter()
                .zip(&strings)
                .map(|(server, (host, login, password))| HcServer {
                    id: server.id,
                    host: host.as_ptr(),
                    port: server.port,
                    login: login.as_ptr(),
                    password: password.as_ptr(),
                    is_turn: server.turn as c_int,
                    is_tcp: server.tcp as c_int,
                })
                .collect();

            let (events, receiver) = async_channel::unbounded();
            let shared = Arc::new(Shared {
                events,
                remote: Mutex::new(None),
                local: Mutex::new(None),
                frame_queued: AtomicBool::new(false),
            });
            let config = HcConfig {
                version: version.as_ptr(),
                key: key.as_ptr(),
                is_outgoing: outgoing as c_int,
                allow_p2p: ready["allow_p2p"].as_bool().unwrap_or(false) as c_int,
                max_layer: protocol["max_layer"].as_i64().unwrap_or(92) as c_int,
                custom_parameters: custom.as_ptr(),
                servers: raw_servers.as_ptr(),
                server_count: raw_servers.len(),
                log_path: log_path.as_ptr(),
                video: video as c_int,
                // The loopback test runs without touching the microphone.
                silent: cfg!(test) as c_int,
            };
            // One reference for the engine, released in `on_stopped`.
            let ctx = Arc::into_raw(shared.clone()) as *mut c_void;
            let table = HcEvents {
                ctx,
                state: on_state,
                signaling: on_signaling,
                remote_media: on_remote_media,
                signal_bars: on_signal_bars,
                frame: on_frame,
                stopped: on_stopped,
                screen_ended: on_screen_ended,
            };
            if !cfg!(test) {
                unsafe { hc_request_access(video as c_int) };
            }
            super::devices::apply();
            let raw = unsafe { hc_call_start(&config, &table) };
            if raw.is_null() {
                drop(unsafe { Arc::from_raw(ctx as *const Shared) });
                return None;
            }
            Some((Session { raw, shared }, receiver))
        }

        pub fn receive_signaling(&self, data: &[u8]) {
            unsafe { hc_call_receive_signaling(self.raw, data.as_ptr(), data.len()) }
        }

        pub fn set_muted(&self, muted: bool) {
            unsafe { hc_call_set_muted(self.raw, muted as c_int) }
        }

        pub fn set_video(&self, enabled: bool) {
            if enabled {
                unsafe { hc_request_access(1) };
            } else {
                *self.shared.local.lock().unwrap() = None;
            }
            unsafe { hc_call_set_video(self.raw, enabled as c_int) }
        }

        /// Send a screen or window instead of the camera; `None` stops sharing
        /// and puts the camera back as `camera` says.
        pub fn set_screen(&self, source: Option<&str>, camera: bool) {
            if source.is_none() && !camera {
                *self.shared.local.lock().unwrap() = None;
            }
            let key = CString::new(source.unwrap_or("")).unwrap_or_default();
            unsafe { hc_call_set_screen(self.raw, key.as_ptr(), camera as c_int) }
        }

        /// The relay the call ended up using, reported to Telegram on hang-up.
        pub fn relay_id(&self) -> i64 {
            unsafe { hc_call_relay_id(self.raw) }
        }

        /// The latest frame from the other side. Call after an `Event::Frame`.
        pub fn remote_frame(&self) -> Option<Frame> {
            self.shared.frame_queued.store(false, Ordering::Release);
            self.shared.remote.lock().unwrap().clone()
        }

        /// The latest frame from our own camera.
        pub fn local_frame(&self) -> Option<Frame> {
            self.shared.local.lock().unwrap().clone()
        }

        pub fn clear_remote_frame(&self) {
            *self.shared.remote.lock().unwrap() = None;
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            unsafe { hc_call_stop(self.raw) }
        }
    }

    // -- group calls -----------------------------------------------------------

    #[repr(C)]
    struct HcLevel {
        ssrc: u32,
        level: f32,
        voice: c_int,
    }

    #[repr(C)]
    struct HcGroupEvents {
        ctx: *mut c_void,
        connected: extern "C" fn(*mut c_void, c_int),
        join_payload: extern "C" fn(*mut c_void, u32, *const c_char),
        levels: extern "C" fn(*mut c_void, *const HcLevel, usize),
        resolve: extern "C" fn(*mut c_void, u32) -> i64,
        frame: extern "C" fn(*mut c_void, *const c_char, *mut c_void),
        stopped: extern "C" fn(*mut c_void),
        screen_payload: extern "C" fn(*mut c_void, u32, *const c_char),
        screen_ended: extern "C" fn(*mut c_void),
    }

    #[repr(C)]
    struct HcSsrcGroup {
        semantics: *const c_char,
        ssrcs: *const u32,
        count: usize,
    }

    #[repr(C)]
    struct HcVideoChannel {
        endpoint: *const c_char,
        audio_ssrc: u32,
        participant_id: i64,
        groups: *const HcSsrcGroup,
        group_count: usize,
        quality: c_int,
    }

    #[repr(C)]
    struct HcGroup {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        fn hc_group_start(events: *const HcGroupEvents, log_path: *const c_char, silent: c_int) -> *mut HcGroup;
        fn hc_group_emit_join_payload(group: *mut HcGroup);
        fn hc_group_stream_part(group: *mut HcGroup, timestamp: i64, duration: i32, audio: *const u8, audio_size: usize,
                                video: *const u8, video_size: usize);
        fn hc_group_set_join_response(group: *mut HcGroup, json: *const c_char);
        fn hc_group_set_muted(group: *mut HcGroup, muted: c_int);
        fn hc_group_set_video(group: *mut HcGroup, enabled: c_int);
        fn hc_group_set_video_channels(group: *mut HcGroup, channels: *const HcVideoChannel, count: usize);
        fn hc_group_participants_changed(group: *mut HcGroup);
        fn hc_group_screen_start(group: *mut HcGroup, source_key: *const c_char);
        fn hc_group_screen_set_join_response(group: *mut HcGroup, json: *const c_char);
        fn hc_group_screen_stop(group: *mut HcGroup);
        fn hc_group_stop(group: *mut HcGroup);
    }

    struct GroupShared {
        events: async_channel::Sender<GroupEvent>,
        /// Audio source -> participant id, for the engine to look up.
        sources: Mutex<HashMap<u32, i64>>,
        /// Latest level per audio source (0 is our microphone): (level, is speech).
        levels: Mutex<HashMap<u32, (f32, bool)>>,
        /// Latest frame per video endpoint ("" is our camera).
        frames: Mutex<HashMap<String, Frame>>,
        activity_queued: AtomicBool,
        /// Our screen is being shared: its preview frames are wanted.
        sharing: AtomicBool,
    }

    impl GroupShared {
        fn activity(&self) {
            if !self.activity_queued.swap(true, Ordering::AcqRel) {
                let _ = self.events.try_send(GroupEvent::Activity);
            }
        }
    }

    fn group_shared<'a>(ctx: *mut c_void) -> &'a GroupShared {
        unsafe { &*(ctx as *const GroupShared) }
    }

    extern "C" fn group_connected(ctx: *mut c_void, connected: c_int) {
        let _ = group_shared(ctx).events.try_send(GroupEvent::Connected(connected != 0));
    }

    extern "C" fn group_join_payload(ctx: *mut c_void, audio_source: u32, json: *const c_char) {
        let json = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
        let _ = group_shared(ctx).events.try_send(GroupEvent::JoinPayload { audio_source, json });
    }

    extern "C" fn group_levels(ctx: *mut c_void, levels: *const HcLevel, count: usize) {
        let shared = group_shared(ctx);
        let levels = unsafe { std::slice::from_raw_parts(levels, count) };
        {
            let mut latest = shared.levels.lock().unwrap();
            for level in levels {
                latest.insert(level.ssrc, (level.level, level.voice != 0));
            }
        }
        shared.activity();
    }

    extern "C" fn group_resolve(ctx: *mut c_void, ssrc: u32) -> i64 {
        group_shared(ctx).sources.lock().unwrap().get(&ssrc).copied().unwrap_or(0)
    }

    extern "C" fn group_frame(ctx: *mut c_void, endpoint: *const c_char, pixels: *mut c_void) {
        let Some(pixels) = NonNull::new(pixels as *mut CVPixelBuffer) else { return };
        let frame = Frame(unsafe { CFRetained::from_raw(pixels) });
        let endpoint = unsafe { CStr::from_ptr(endpoint) }.to_string_lossy().into_owned();
        let shared = group_shared(ctx);
        // A frame of a share that has just been stopped, still on its way.
        if endpoint == super::SCREEN_ENDPOINT && !shared.sharing.load(Ordering::Acquire) {
            return;
        }
        shared.frames.lock().unwrap().insert(endpoint, frame);
        shared.activity();
    }

    extern "C" fn group_screen_payload(ctx: *mut c_void, audio_source: u32, json: *const c_char) {
        let json = unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned();
        let _ = group_shared(ctx).events.try_send(GroupEvent::ScreenPayload { audio_source, json });
    }

    extern "C" fn group_screen_ended(ctx: *mut c_void) {
        let _ = group_shared(ctx).events.try_send(GroupEvent::ScreenEnded);
    }

    extern "C" fn group_stopped(ctx: *mut c_void) {
        drop(unsafe { Arc::from_raw(ctx as *const GroupShared) });
    }

    /// Media for a group call. Dropping it leaves the media side of the call.
    pub struct GroupSession {
        raw: *mut HcGroup,
        shared: Arc<GroupShared>,
    }

    impl GroupSession {
        pub fn start() -> Option<(GroupSession, async_channel::Receiver<GroupEvent>)> {
            let (events, receiver) = async_channel::unbounded();
            let shared = Arc::new(GroupShared {
                events,
                sources: Mutex::new(HashMap::new()),
                levels: Mutex::new(HashMap::new()),
                frames: Mutex::new(HashMap::new()),
                activity_queued: AtomicBool::new(false),
                sharing: AtomicBool::new(false),
            });
            let ctx = Arc::into_raw(shared.clone()) as *mut c_void;
            let table = HcGroupEvents {
                ctx,
                connected: group_connected,
                join_payload: group_join_payload,
                levels: group_levels,
                resolve: group_resolve,
                frame: group_frame,
                stopped: group_stopped,
                screen_payload: group_screen_payload,
                screen_ended: group_screen_ended,
            };
            let log_path = CString::new(std::env::var("HOTLINE_CALL_LOG").unwrap_or_default()).unwrap_or_default();
            if !cfg!(test) {
                unsafe { hc_request_access(0) };
            }
            super::devices::apply();
            let raw = unsafe { hc_group_start(&table, log_path.as_ptr(), cfg!(test) as c_int) };
            if raw.is_null() {
                drop(unsafe { Arc::from_raw(ctx as *const GroupShared) });
                return None;
            }
            Some((GroupSession { raw, shared }, receiver))
        }

        /// Ask for a join payload; it arrives as `GroupEvent::JoinPayload`.
        pub fn request_join_payload(&self) {
            unsafe { hc_group_emit_join_payload(self.raw) }
        }

        /// Queue a broadcast segment on the media engine's decoder thread.
        pub fn stream_part(&self, timestamp: i64, duration: i32, audio: &[u8], video: &[u8]) {
            unsafe {
                hc_group_stream_part(self.raw, timestamp, duration, audio.as_ptr(), audio.len(), video.as_ptr(), video.len())
            }
        }

        /// Hand over Telegram's answer to our join request.
        pub fn set_join_response(&self, json: &str) {
            if let Ok(json) = CString::new(json) {
                unsafe { hc_group_set_join_response(self.raw, json.as_ptr()) }
            }
        }

        pub fn set_muted(&self, muted: bool) {
            unsafe { hc_group_set_muted(self.raw, muted as c_int) }
        }

        pub fn set_video(&self, enabled: bool) {
            if enabled {
                unsafe { hc_request_access(1) };
            } else {
                self.shared.frames.lock().unwrap().remove("");
            }
            unsafe { hc_group_set_video(self.raw, enabled as c_int) }
        }

        /// Start sharing a screen or window; the join payload arrives as
        /// `GroupEvent::ScreenPayload`.
        pub fn start_screen(&self, source: &str) {
            if let Ok(key) = CString::new(source) {
                self.shared.sharing.store(true, Ordering::Release);
                unsafe { hc_group_screen_start(self.raw, key.as_ptr()) }
            }
        }

        /// Hand over Telegram's answer to `startGroupCallScreenSharing`.
        pub fn set_screen_response(&self, json: &str) {
            if let Ok(json) = CString::new(json) {
                unsafe { hc_group_screen_set_join_response(self.raw, json.as_ptr()) }
            }
        }

        pub fn stop_screen(&self) {
            // Frames still in flight are dropped from here on, so the
            // preview is not brought back by one arriving late.
            self.shared.sharing.store(false, Ordering::Release);
            unsafe { hc_group_screen_stop(self.raw) }
            self.shared.frames.lock().unwrap().remove(super::SCREEN_ENDPOINT);
        }

        /// Tell the engine who is behind each audio source.
        pub fn set_sources(&self, sources: HashMap<u32, i64>) {
            *self.shared.sources.lock().unwrap() = sources;
            unsafe { hc_group_participants_changed(self.raw) }
        }

        /// The participant videos to receive; any others stop.
        pub fn set_video_channels(&self, channels: &[VideoChannel]) {
            let text = |value: &str| CString::new(value).unwrap_or_default();
            let endpoints: Vec<CString> = channels.iter().map(|c| text(&c.endpoint)).collect();
            let semantics: Vec<Vec<CString>> =
                channels.iter().map(|c| c.groups.iter().map(|(name, _)| text(name)).collect()).collect();
            let groups: Vec<Vec<HcSsrcGroup>> = channels
                .iter()
                .zip(&semantics)
                .map(|(channel, names)| {
                    channel
                        .groups
                        .iter()
                        .zip(names)
                        .map(|((_, ssrcs), name)| HcSsrcGroup { semantics: name.as_ptr(), ssrcs: ssrcs.as_ptr(), count: ssrcs.len() })
                        .collect()
                })
                .collect();
            let raw: Vec<HcVideoChannel> = channels
                .iter()
                .zip(&endpoints)
                .zip(&groups)
                .map(|((channel, endpoint), groups)| HcVideoChannel {
                    endpoint: endpoint.as_ptr(),
                    audio_ssrc: channel.audio_source,
                    participant_id: channel.participant_id,
                    groups: groups.as_ptr(),
                    group_count: groups.len(),
                    quality: channel.quality,
                })
                .collect();
            {
                let wanted: std::collections::HashSet<&str> = channels.iter().map(|c| c.endpoint.as_str()).collect();
                self.shared.frames.lock().unwrap().retain(|endpoint, _| {
                    endpoint.is_empty() || endpoint == super::SCREEN_ENDPOINT || wanted.contains(endpoint.as_str())
                });
            }
            unsafe { hc_group_set_video_channels(self.raw, raw.as_ptr(), raw.len()) }
        }

        /// Latest audio levels by source (0 is our microphone). Call after `GroupEvent::Activity`.
        pub fn levels(&self) -> HashMap<u32, (f32, bool)> {
            self.shared.activity_queued.store(false, Ordering::Release);
            self.shared.levels.lock().unwrap().clone()
        }

        /// Latest frame for a video endpoint ("" is our own camera).
        pub fn frame(&self, endpoint: &str) -> Option<Frame> {
            self.shared.frames.lock().unwrap().get(endpoint).cloned()
        }
    }

    impl Drop for GroupSession {
        fn drop(&mut self) {
            unsafe { hc_group_stop(self.raw) }
        }
    }

    #[cfg(test)]
    mod tests {
        /// Two engines in this process call each other over the loopback
        /// network, with this test standing in for Telegram's signalling.
        /// Uses the local network, so it is not part of the normal run:
        /// `cargo test loopback -- --ignored --nocapture`
        #[test]
        #[ignore]
        fn loopback_call_connects() {
            use super::super::{Event, Link};
            use base64::Engine as _;
            let key: Vec<u8> = (0..256u32).map(|i| (i * 7 + 3) as u8).collect();
            let version = std::env::var("HOTLINE_CALL_VERSION").unwrap_or_else(|_| super::versions().0[0].clone());
            let ready = serde_json::json!({
                "protocol": {"library_versions": [version], "max_layer": super::versions().1},
                "servers": [], "allow_p2p": true, "custom_parameters": "",
                "encryption_key": base64::engine::general_purpose::STANDARD.encode(&key),
            });
            let video = std::env::var("HOTLINE_CALL_VIDEO").is_ok();
            let (caller, caller_events) = super::Session::start(&ready, true, video).expect("caller starts");
            let (callee, callee_events) = super::Session::start(&ready, false, false).expect("callee starts");
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            let (mut caller_up, mut callee_up, mut frames) = (false, false, 0);
            while std::time::Instant::now() < deadline && !(caller_up && callee_up && (!video || frames > 5)) {
                for (events, other, up, name) in
                    [(&caller_events, &callee, &mut caller_up, "caller"), (&callee_events, &caller, &mut callee_up, "callee")]
                {
                    while let Ok(event) = events.try_recv() {
                        match event {
                            Event::Signaling(data) => other.receive_signaling(&data),
                            Event::Link(link) => {
                                eprintln!("{name}: {link:?}");
                                *up = link == Link::Established;
                            }
                            Event::Frame => {
                                if name == "callee" && callee.remote_frame().is_some() {
                                    frames += 1;
                                }
                                caller.remote_frame();
                            }
                            other => eprintln!("{name}: {other:?}"),
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            eprintln!("relay ids: {} {}; remote frames at callee: {frames}", caller.relay_id(), callee.relay_id());
            drop(caller);
            drop(callee);
            std::thread::sleep(std::time::Duration::from_millis(500));
            assert!(caller_up && callee_up, "both sides should connect");
            assert!(!video || frames > 5, "callee should receive video frames");
        }

        /// The group engine starts without audio devices and produces a join payload.
        #[test]
        fn group_engine_emits_join_payload() {
            use super::super::GroupEvent;
            let (session, events) = super::GroupSession::start().expect("group engine starts");
            session.request_join_payload();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let mut payload = None;
            while payload.is_none() && std::time::Instant::now() < deadline {
                match events.try_recv() {
                    Ok(GroupEvent::JoinPayload { audio_source, json }) => payload = Some((audio_source, json)),
                    _ => std::thread::sleep(std::time::Duration::from_millis(10)),
                }
            }
            let (audio_source, json) = payload.expect("join payload arrives");
            let parsed: serde_json::Value = serde_json::from_str(&json).expect("payload is JSON");
            assert!(audio_source != 0);
            assert!(parsed["ufrag"].is_string() && parsed["fingerprints"].is_array(), "{json}");
            drop(session);
            std::thread::sleep(std::time::Duration::from_millis(300));
        }

        #[test]
        fn engine_reports_versions() {
            let (versions, max_layer) = super::versions();
            assert!(versions.iter().any(|v| v == "13.0.0"), "{versions:?}");
            assert!(max_layer >= 92);
        }
    }
}

#[cfg(not(calls_engine))]
mod engine {
    use std::collections::HashMap;

    use serde_json::Value;

    use super::{CaptureSource, Event, Frame, GroupEvent, VideoChannel};

    pub fn versions() -> (Vec<String>, i32) {
        (vec!["13.0.0".into()], 92)
    }

    pub fn screen_access(_: bool) -> bool {
        false
    }

    pub fn capture_sources() -> Vec<CaptureSource> {
        Vec::new()
    }

    pub fn media_devices(_: super::devices::Kind) -> Vec<super::devices::Device> {
        Vec::new()
    }

    pub fn set_media(_: &super::devices::MediaPrefs) {}

    /// Stand-in for builds without the media engine; never constructed.
    pub struct GroupSession(());

    impl GroupSession {
        pub fn start() -> Option<(GroupSession, async_channel::Receiver<GroupEvent>)> {
            None
        }
        pub fn request_join_payload(&self) {}
        pub fn stream_part(&self, _: i64, _: i32, _: &[u8], _: &[u8]) {}
        pub fn set_join_response(&self, _: &str) {}
        pub fn set_muted(&self, _: bool) {}
        pub fn set_video(&self, _: bool) {}
        pub fn set_sources(&self, _: HashMap<u32, i64>) {}
        pub fn start_screen(&self, _: &str) {}
        pub fn set_screen_response(&self, _: &str) {}
        pub fn stop_screen(&self) {}
        pub fn set_video_channels(&self, _: &[VideoChannel]) {}
        pub fn levels(&self) -> HashMap<u32, (f32, bool)> {
            HashMap::new()
        }
        pub fn frame(&self, _: &str) -> Option<Frame> {
            None
        }
    }

    /// Stand-in for builds without the media engine; never constructed.
    pub struct Session(());

    impl Session {
        pub fn start(_: &Value, _: bool, _: bool) -> Option<(Session, async_channel::Receiver<Event>)> {
            None
        }
        pub fn receive_signaling(&self, _: &[u8]) {}
        pub fn set_muted(&self, _: bool) {}
        pub fn set_video(&self, _: bool) {}
        pub fn set_screen(&self, _: Option<&str>, _: bool) {}
        pub fn relay_id(&self) -> i64 {
            0
        }
        pub fn remote_frame(&self) -> Option<Frame> {
            None
        }
        pub fn local_frame(&self) -> Option<Frame> {
            None
        }
        pub fn clear_remote_frame(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflectors_become_numbered_turn_servers() {
        let ready = json!({"servers": [
            {"id": "900", "ip_address": "10.0.0.2", "ipv6_address": "", "port": 598,
             "type": {"@type": "callServerTypeTelegramReflector", "peer_tag": "AAEC/w==", "is_tcp": false}},
            {"id": "100", "ip_address": "10.0.0.1", "ipv6_address": "fe80::1", "port": 599,
             "type": {"@type": "callServerTypeTelegramReflector", "peer_tag": "", "is_tcp": true}},
            {"id": "5", "ip_address": "10.0.0.3", "ipv6_address": "", "port": 3478,
             "type": {"@type": "callServerTypeWebrtc", "username": "u", "password": "p", "supports_turn": true, "supports_stun": true}},
        ]});
        let servers = servers(&ready);
        assert_eq!(servers.len(), 5);
        assert_eq!((servers[0].id, servers[0].login.as_str(), servers[0].password.as_str()), (2, "reflector", "000102ff"));
        assert!(servers[0].turn && !servers[0].tcp);
        assert_eq!((servers[1].id, servers[1].host.as_str(), servers[1].tcp), (1, "10.0.0.1", true));
        assert_eq!(servers[2].host, "fe80::1");
        assert_eq!((servers[3].turn, servers[3].login.as_str()), (false, ""));
        assert_eq!((servers[4].turn, servers[4].login.as_str(), servers[4].password.as_str()), (true, "u", "p"));
    }

    #[test]
    fn video_chat_requests_match_tdlib() {
        let create = requests::create_video_chat(-100);
        assert_eq!(create, json!({"@type": "createVideoChat", "chat_id": -100, "title": "", "start_date": 0, "is_rtmp_stream": false}));
        // Engine source ids above i32::MAX travel as negative numbers.
        let share = requests::screen_sharing(5, 0xffff_fff0, "{\"ufrag\":\"x\"}");
        assert_eq!(share["audio_source_id"], -16);
        assert_eq!((share["@type"].as_str(), share["group_call_id"].as_i64()), (Some("startGroupCallScreenSharing"), Some(5)));
        assert_eq!(requests::clean_title("  Friday sync \n"), "Friday sync");
        assert_eq!(requests::clean_title(&"é".repeat(80)).chars().count(), 64);
    }

    #[test]
    fn capture_sources_are_labelled_for_the_picker() {
        let screen = CaptureSource { key: "desktop_capturer_screen_1".into(), title: String::new(), window: false };
        let window = CaptureSource { key: "desktop_capturer_window_9".into(), title: "Notes".into(), window: true };
        assert_eq!(screen.label(0, 1), "Entire screen");
        assert_eq!(screen.label(1, 2), "Screen 2");
        assert_eq!(window.label(3, 2), "Notes");
    }
}
