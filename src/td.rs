//! Thin, zero-overhead bridge to TDLib's JSON interface (libtdjson).
//!
//! A dedicated thread blocks in `td_receive`, parses JSON off the UI thread and
//! forwards updates over a channel. Requests carry an `@extra` id so responses
//! can be routed back to the awaiting future.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_double, c_int},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

use futures::channel::oneshot;
use serde_json::{Value, json};

unsafe extern "C" {
    fn td_create_client_id() -> c_int;
    fn td_send(client_id: c_int, request: *const c_char);
    fn td_receive(timeout: c_double) -> *const c_char;
    fn td_execute(request: *const c_char) -> *const c_char;
}

#[derive(Debug, Clone)]
pub struct TdError {
    pub code: i64,
    pub message: String,
}

impl std::fmt::Display for TdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", humanize_error(&self.message))
    }
}

/// Turn TDLib's SCREAMING_SNAKE error codes into something a person can read.
pub fn humanize_error(message: &str) -> String {
    match message {
        "PHONE_NUMBER_INVALID" => "That phone number isn't valid. Include the country code.".into(),
        "PHONE_CODE_INVALID" => "That code isn't right. Check it and try again.".into(),
        "PHONE_CODE_EXPIRED" => "That code has expired. Request a new one.".into(),
        "PASSWORD_HASH_INVALID" => "Wrong password. Try again.".into(),
        "API_ID_INVALID" => "The API ID or hash is invalid. Check my.telegram.org.".into(),
        "PHONE_NUMBER_BANNED" => "This phone number is banned from Telegram.".into(),
        "PHONE_NUMBER_FLOOD" | "PHONE_PASSWORD_FLOOD" => {
            "Too many attempts. Wait a while before trying again.".into()
        }
        "USER_PRIVACY_RESTRICTED" => "This person doesn't accept calls from you.".into(),
        "USER_IS_BLOCKED" => "You can't call someone you have blocked.".into(),
        "PARTICIPANT_VERSION_OUTDATED" => "Their Telegram app is too old for calls.".into(),
        other => {
            if let Some(secs) = other.strip_prefix("Too Many Requests: retry after ") {
                format!("Too many attempts. Try again in {secs} seconds.")
            } else {
                other.to_string()
            }
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

/// The live TDLib client, so the quit hook can close it without a handle.
static ACTIVE_CLIENT: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
static QUITTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static CLOSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Close TDLib cleanly and end the process.
///
/// TDLib keeps running on its own threads, so a normal `exit` (which tears
/// down C++ statics while those threads are still using them) can crash.
/// Instead: ask TDLib to close, give it a moment to flush its database, then
/// leave without running static destructors.
pub fn shutdown() -> ! {
    // Never cut an update off while it is swapping the app bundle.
    let patience = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while crate::update::INSTALLING.load(Ordering::SeqCst) && std::time::Instant::now() < patience {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let client_id = ACTIVE_CLIENT.load(Ordering::SeqCst);
    if client_id != 0 && !QUITTING.swap(true, Ordering::SeqCst) {
        send_raw(client_id, &json!({"@type": "close"}));
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(2500);
        while !CLOSED.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    unsafe { libc::_exit(0) }
}

enum Backend {
    Tdlib { client_id: c_int },
    Demo(Arc<crate::demo::Demo>),
}

pub struct Td {
    backend: Backend,
    next_id: AtomicU64,
    pending: Pending,
    updates_tx: async_channel::Sender<Value>,
}

impl Td {
    /// Start the real TDLib client. Returns the handle and the stream of updates.
    pub fn start() -> (Arc<Td>, async_channel::Receiver<Value>) {
        execute(&json!({"@type": "setLogVerbosityLevel", "new_verbosity_level": 1}));
        let client_id = unsafe { td_create_client_id() };
        ACTIVE_CLIENT.store(client_id, Ordering::SeqCst);
        let (updates_tx, updates_rx) = async_channel::unbounded();
        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));

        let td = Arc::new(Td {
            backend: Backend::Tdlib { client_id },
            next_id: AtomicU64::new(1),
            pending: pending.clone(),
            updates_tx: updates_tx.clone(),
        });

        std::thread::Builder::new()
            .name("tdlib-receive".into())
            .spawn(move || receive_loop(pending, updates_tx))
            .expect("failed to spawn TDLib receive thread");

        // TDLib does nothing until it receives its first request.
        td.send(json!({"@type": "getOption", "name": "version"}));
        (td, updates_rx)
    }

    /// Start an offline client that serves canned data, for UI work and screenshots.
    pub fn start_demo() -> (Arc<Td>, async_channel::Receiver<Value>) {
        let (updates_tx, updates_rx) = async_channel::unbounded();
        let demo = Arc::new(crate::demo::Demo::new());
        for update in demo.initial_updates() {
            let _ = updates_tx.try_send(update);
        }
        let td = Arc::new(Td {
            backend: Backend::Demo(demo),
            next_id: AtomicU64::new(1),
            pending: Arc::new(Mutex::new(HashMap::new())),
            updates_tx: updates_tx.clone(),
        });

        // A little life: someone types, then a message arrives.
        let weak = Arc::downgrade(&td);
        std::thread::spawn(move || {
            for (delay, typing) in [(6, true), (3, false)] {
                std::thread::sleep(std::time::Duration::from_secs(delay));
                let Some(td) = weak.upgrade() else { return };
                let Backend::Demo(demo) = &td.backend else { return };
                for update in if typing { demo.typing() } else { demo.incoming() } {
                    let _ = updates_tx.send_blocking(update);
                }
            }
            // Then a call comes in, and goes unanswered after a while.
            std::thread::sleep(std::time::Duration::from_secs(7));
            let Some(td) = weak.upgrade() else { return };
            let Backend::Demo(demo) = &td.backend else { return };
            let Some((call_id, updates)) = demo.incoming_call() else { return };
            let demo = demo.clone();
            drop(td);
            for update in updates {
                let _ = updates_tx.send_blocking(update);
            }
            std::thread::sleep(std::time::Duration::from_secs(25));
            for update in demo.call_step(call_id, crate::demo::CallStep::Missed) {
                let _ = updates_tx.send_blocking(update);
            }
        });

        // People in the demo video chat take turns speaking while we are in it.
        let weak = Arc::downgrade(&td);
        let updates_tx = td.updates_tx.clone();
        std::thread::spawn(move || {
            for step in 0.. {
                std::thread::sleep(std::time::Duration::from_millis(1200));
                let Some(td) = weak.upgrade() else { return };
                let Backend::Demo(demo) = &td.backend else { return };
                for update in demo.video_chat_tick(step) {
                    let _ = updates_tx.try_send(update);
                }
            }
        });
        (td, updates_rx)
    }

    /// Fire-and-forget request. Errors are logged by the receive loop.
    pub fn send(&self, request: Value) {
        match &self.backend {
            Backend::Tdlib { client_id } => send_raw(*client_id, &request),
            Backend::Demo(demo) => {
                self.demo_handle(demo, &request);
            }
        }
    }

    /// Serve a request from canned data, queueing its updates (some on a timer).
    fn demo_handle(&self, demo: &Arc<crate::demo::Demo>, request: &Value) -> Value {
        let (response, updates) = demo.handle(request);
        for update in updates {
            let _ = self.updates_tx.try_send(update);
        }
        let script = demo.call_script(request);
        if !script.is_empty() {
            let (demo, updates_tx) = (demo.clone(), self.updates_tx.clone());
            std::thread::spawn(move || {
                let mut elapsed = 0;
                for (at, call_id, step) in script {
                    std::thread::sleep(std::time::Duration::from_millis(at.saturating_sub(elapsed)));
                    elapsed = at;
                    for update in demo.call_step(call_id, step) {
                        let _ = updates_tx.send_blocking(update);
                    }
                }
            });
        }
        response
    }

    /// Send a request and await its response.
    pub fn request(
        &self,
        mut request: Value,
    ) -> impl Future<Output = Result<Value, TdError>> + Send + 'static + use<> {
        let (tx, rx) = oneshot::channel();
        match &self.backend {
            Backend::Tdlib { client_id } => {
                let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                request["@extra"] = json!(id);
                self.pending.lock().unwrap().insert(id, tx);
                send_raw(*client_id, &request);
            }
            Backend::Demo(demo) => {
                let _ = tx.send(self.demo_handle(demo, &request));
            }
        }
        async move {
            let value = rx.await.map_err(|_| TdError {
                code: 0,
                message: "Telegram connection closed".into(),
            })?;
            if value["@type"] == "error" {
                Err(TdError {
                    code: value["code"].as_i64().unwrap_or(0),
                    message: value["message"].as_str().unwrap_or("Unknown error").to_string(),
                })
            } else {
                Ok(value)
            }
        }
    }
}

fn send_raw(client_id: c_int, request: &Value) {
    // serde_json never emits interior NULs (they're escaped as \u0000).
    let Ok(text) = CString::new(request.to_string()) else {
        return;
    };
    unsafe { td_send(client_id, text.as_ptr()) };
}

/// Synchronous TDLib call for the handful of methods that support it.
pub fn execute(request: &Value) -> Option<Value> {
    let text = CString::new(request.to_string()).ok()?;
    let ptr = unsafe { td_execute(text.as_ptr()) };
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
    serde_json::from_slice(bytes).ok()
}

fn receive_loop(pending: Pending, updates_tx: async_channel::Sender<Value>) {
    loop {
        let ptr = unsafe { td_receive(10.0) };
        if ptr.is_null() {
            continue;
        }
        // The pointer is valid until the next td_receive call on this thread.
        let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
        let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else {
            continue;
        };

        if let Some(extra) = value.get("@extra").and_then(Value::as_u64) {
            if let Some(tx) = pending.lock().unwrap().remove(&extra) {
                if let Some(object) = value.as_object_mut() {
                    object.remove("@extra");
                }
                let _ = tx.send(value);
            }
            continue;
        }

        match value["@type"].as_str() {
            // Responses to fire-and-forget requests.
            Some("ok") | Some("optionValueString") | Some("optionValueEmpty") => {}
            Some("error") => {
                eprintln!(
                    "tdlib error {}: {}",
                    value["code"],
                    value["message"].as_str().unwrap_or("")
                );
            }
            Some(kind) if kind.starts_with("update") => {
                let closed = kind == "updateAuthorizationState"
                    && value["authorization_state"]["@type"] == "authorizationStateClosed";
                if closed && QUITTING.load(Ordering::SeqCst) {
                    // The app is quitting: stop touching TDLib and let `shutdown` finish.
                    CLOSED.store(true, Ordering::SeqCst);
                    return;
                }
                if updates_tx.send_blocking(value).is_err() || closed {
                    return;
                }
            }
            _ => {}
        }
    }
}

/// Format a phone number the way its country writes it, e.g. "+91 90505 71190".
///
/// Uses TDLib's built-in table of country codes and number patterns, so it
/// works before login and offline. Partial numbers are formatted as far as
/// they go, which makes this usable while typing.
pub fn format_phone(raw: &str) -> String {
    use std::cell::RefCell;
    thread_local! {
        static CACHE: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
    }

    let digits: String = raw.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        return if raw.trim_start().starts_with('+') { "+".into() } else { String::new() };
    }
    if let Some(hit) = CACHE.with(|cache| cache.borrow().get(&digits).cloned()) {
        return hit;
    }

    let info = execute(&json!({"@type": "getPhoneNumberInfoSync", "language_code": "en", "phone_number_prefix": digits}));
    let code = info.as_ref().and_then(|i| i["country_calling_code"].as_str()).unwrap_or("");
    // Digits not typed yet come back as '-' placeholders; drop them.
    let local: String = info
        .as_ref()
        .and_then(|i| i["formatted_phone_number"].as_str())
        .unwrap_or("")
        .chars()
        .filter(|c| *c != '-')
        .collect();
    let local = local.trim();

    let formatted = if code.is_empty() || !digits.starts_with(code) {
        format!("+{digits}")
    } else if local.is_empty() {
        // Country known but no pattern (or nothing after the code yet).
        let rest = &digits[code.len()..];
        if rest.is_empty() { format!("+{code}") } else { format!("+{code} {rest}") }
    } else {
        format!("+{code} {local}")
    };

    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if cache.len() > 512 {
            cache.clear();
        }
        cache.insert(digits, formatted.clone());
    });
    formatted
}

#[cfg(test)]
mod tests {
    use super::format_phone;

    #[test]
    fn formats_phone_numbers_by_country() {
        assert_eq!(format_phone("919050571190"), "+91 90505 71190");
        assert_eq!(format_phone("+91 9050571190"), "+91 90505 71190");
        assert_eq!(format_phone("14155550123"), "+1 415 555 0123");
        assert_eq!(format_phone("+33612345678"), "+33 6 12 34 56 78");
    }

    #[test]
    fn formats_partial_numbers_while_typing() {
        assert_eq!(format_phone(""), "");
        assert_eq!(format_phone("+"), "+");
        assert_eq!(format_phone("+9"), "+9");
        assert_eq!(format_phone("+91"), "+91");
        assert_eq!(format_phone("+91905"), "+91 905");
        assert_eq!(format_phone("+919050"), "+91 9050");
        assert_eq!(format_phone("+9190505 7"), "+91 90505 7");
    }

    #[test]
    fn keeps_every_digit() {
        for number in ["919050571190", "14155550123999", "4915112345678", "999999999999", "79161234567"] {
            let digits: String = format_phone(number).chars().filter(char::is_ascii_digit).collect();
            assert_eq!(digits, number);
        }
    }
}
