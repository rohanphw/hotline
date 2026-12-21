//! Thin, zero-overhead bridge to TDLib's JSON interface (libtdjson).
//!
//! One process-wide thread blocks in `td_receive` (it must not run twice) and
//! parses JSON off the UI thread. Each object carries `@client_id`; that routes
//! it to the matching client's pending map and update channel. Requests carry
//! an `@extra` id, unique per client, so responses return to the awaiting future.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_double, c_int},
    sync::{
        Arc, Mutex, Once, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use futures::channel::oneshot;
use serde_json::{Value, json};

unsafe extern "C" {
    fn td_create_client_id() -> c_int;
    fn td_receive(timeout: c_double) -> *const c_char;
    fn td_execute(request: *const c_char) -> *const c_char;
}

#[cfg(not(test))]
unsafe extern "C" {
    fn td_send(client_id: c_int, request: *const c_char);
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

struct Route {
    pending: Pending,
    updates_tx: async_channel::Sender<Value>,
    /// Set while the pending lock is held so `request` cannot insert after cancel.
    retired: Arc<AtomicBool>,
    /// `close` already sent because the update receiver was dropped.
    close_sent: AtomicBool,
}

/// Live TDLib clients. `td_receive` is process-wide, so one thread demuxes by `@client_id`.
fn routes() -> &'static Mutex<HashMap<c_int, Route>> {
    static ROUTES: OnceLock<Mutex<HashMap<c_int, Route>>> = OnceLock::new();
    ROUTES.get_or_init(|| Mutex::new(HashMap::new()))
}

static RECEIVER: Once = Once::new();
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
    if !QUITTING.swap(true, Ordering::SeqCst) {
        let ids: Vec<c_int> = routes().lock().unwrap().keys().copied().collect();
        if ids.is_empty() {
            CLOSED.store(true, Ordering::SeqCst);
        } else {
            for client_id in ids {
                send_raw(client_id, &json!({"@type": "close"}));
            }
        }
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
    retired: Arc<AtomicBool>,
}

impl Td {
    /// Start the real TDLib client. Returns the handle and the stream of updates.
    pub fn start() -> (Arc<Td>, async_channel::Receiver<Value>) {
        execute(&json!({"@type": "setLogVerbosityLevel", "new_verbosity_level": 1}));
        let client_id = unsafe { td_create_client_id() };
        let (td, updates_rx) = register_client(client_id);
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
            retired: Arc::new(AtomicBool::new(false)),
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
            Backend::Tdlib { client_id } => {
                // Hold the pending lock so this cannot pass a retire that is clearing waiters.
                let _pending = self.pending.lock().unwrap();
                if !self.retired.load(Ordering::SeqCst) {
                    send_raw(*client_id, &request);
                }
            }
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
                // Same lock as `retire`, so a closed client cannot accept a new waiter.
                let mut pending = self.pending.lock().unwrap();
                if !self.retired.load(Ordering::SeqCst) {
                    let id = self.next_id.fetch_add(1, Ordering::Relaxed);
                    request["@extra"] = json!(id);
                    pending.insert(id, tx);
                    send_raw(*client_id, &request);
                }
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

#[cfg(test)]
static SENT: Mutex<Vec<(c_int, String)>> = Mutex::new(Vec::new());

fn send_raw(client_id: c_int, request: &Value) {
    #[cfg(test)]
    {
        // Unit tests must not enter TDLib. Record the call instead.
        SENT.lock().unwrap().push((
            client_id,
            request["@type"].as_str().unwrap_or("").to_string(),
        ));
        return;
    }
    // serde_json never emits interior NULs (they're escaped as \u0000).
    #[cfg(not(test))]
    {
        let Ok(text) = CString::new(request.to_string()) else {
            return;
        };
        unsafe { td_send(client_id, text.as_ptr()) };
    }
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

fn register_client(client_id: c_int) -> (Arc<Td>, async_channel::Receiver<Value>) {
    ensure_receiver();
    let (updates_tx, updates_rx) = async_channel::unbounded();
    let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
    let retired = Arc::new(AtomicBool::new(false));
    routes().lock().unwrap().insert(
        client_id,
        Route {
            pending: pending.clone(),
            updates_tx: updates_tx.clone(),
            retired: retired.clone(),
            close_sent: AtomicBool::new(false),
        },
    );
    let td = Arc::new(Td {
        backend: Backend::Tdlib { client_id },
        next_id: AtomicU64::new(1),
        pending,
        updates_tx,
        retired,
    });
    (td, updates_rx)
}

fn ensure_receiver() {
    RECEIVER.call_once(|| {
        std::thread::Builder::new()
            .name("tdlib-receive".into())
            .spawn(receive_loop)
            .expect("failed to spawn TDLib receive thread");
    });
}

fn receive_loop() {
    loop {
        let ptr = unsafe { td_receive(10.0) };
        if ptr.is_null() {
            continue;
        }
        // The pointer is valid until the next td_receive call on this thread.
        let bytes = unsafe { CStr::from_ptr(ptr) }.to_bytes();
        let Ok(value) = serde_json::from_slice::<Value>(bytes) else {
            continue;
        };
        dispatch(value);
    }
}

/// Route one `td_receive` object to the client named by `@client_id`.
fn dispatch(mut value: Value) {
    let Some(client_id) = value.get("@client_id").and_then(Value::as_i64).and_then(|id| c_int::try_from(id).ok())
    else {
        return;
    };
    let (pending, updates_tx) = {
        let routes = routes().lock().unwrap();
        let Some(route) = routes.get(&client_id) else {
            return;
        };
        (route.pending.clone(), route.updates_tx.clone())
    };

    if let Some(extra) = value.get("@extra").and_then(Value::as_u64) {
        if let Some(tx) = pending.lock().unwrap().remove(&extra) {
            if let Some(object) = value.as_object_mut() {
                object.remove("@extra");
            }
            let _ = tx.send(value);
        }
        return;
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
            if closed {
                if !QUITTING.load(Ordering::SeqCst) {
                    let _ = updates_tx.send_blocking(value);
                }
                // Logout removes only this client. The receive thread stays up.
                retire(client_id);
                return;
            }
            if updates_tx.send_blocking(value).is_err() && mark_close_sent(client_id) {
                // Receiver is gone but TDLib may still be open. Keep the route so
                // shutdown can wait for authorizationStateClosed.
                send_raw(client_id, &json!({"@type": "close"}));
            }
        }
        _ => {}
    }
}

/// First dropped receiver asks TDLib to close. Later updates must not send again.
fn mark_close_sent(client_id: c_int) -> bool {
    let routes = routes().lock().unwrap();
    match routes.get(&client_id) {
        Some(route) => !route.close_sent.swap(true, Ordering::SeqCst),
        None => false,
    }
}

fn retire(client_id: c_int) {
    let mut routes = routes().lock().unwrap();
    if let Some(route) = routes.remove(&client_id) {
        let mut pending = route.pending.lock().unwrap();
        route.retired.store(true, Ordering::SeqCst);
        pending.clear();
    }
    if QUITTING.load(Ordering::SeqCst) && routes.is_empty() {
        CLOSED.store(true, Ordering::SeqCst);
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
    use std::sync::{Mutex, atomic::Ordering};

    use futures::channel::oneshot;
    use serde_json::json;

    use super::{Pending, format_phone};

    fn isolation() -> std::sync::MutexGuard<'static, ()> {
        static GATE: Mutex<()> = Mutex::new(());
        let guard = GATE.lock().unwrap();
        super::routes().lock().unwrap().clear();
        super::QUITTING.store(false, Ordering::SeqCst);
        super::CLOSED.store(false, Ordering::SeqCst);
        super::SENT.lock().unwrap().clear();
        guard
    }

    fn push_route(
        client_id: i32,
    ) -> (Pending, async_channel::Receiver<serde_json::Value>, std::sync::Arc<std::sync::atomic::AtomicBool>) {
        let (updates_tx, updates_rx) = async_channel::unbounded();
        let pending: Pending = std::sync::Arc::new(Mutex::new(std::collections::HashMap::new()));
        let retired = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        super::routes().lock().unwrap().insert(
            client_id,
            super::Route {
                pending: pending.clone(),
                updates_tx,
                retired: retired.clone(),
                close_sent: std::sync::atomic::AtomicBool::new(false),
            },
        );
        (pending, updates_rx, retired)
    }

    fn await_one(pending: &Pending, extra: u64) -> oneshot::Receiver<serde_json::Value> {
        let (tx, rx) = oneshot::channel();
        pending.lock().unwrap().insert(extra, tx);
        rx
    }

    #[test]
    fn same_extra_stays_on_its_own_client() {
        let _guard = isolation();
        let (pending_a, updates_a, _) = push_route(1);
        let (pending_b, updates_b, _) = push_route(2);
        let mut wait_a = await_one(&pending_a, 7);
        let mut wait_b = await_one(&pending_b, 7);

        super::dispatch(json!({"@type": "user", "@client_id": 2, "@extra": 7, "id": 2}));
        super::dispatch(json!({"@type": "user", "@client_id": 1, "@extra": 7, "id": 1}));
        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 1, "message": {"id": 11}}));
        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 2, "message": {"id": 22}}));

        let response_b = wait_b.try_recv().unwrap().unwrap();
        let response_a = wait_a.try_recv().unwrap().unwrap();
        assert_eq!(response_b["id"], 2);
        assert_eq!(response_a["id"], 1);
        assert!(response_a.get("@extra").is_none());
        assert_eq!(updates_a.try_recv().unwrap()["message"]["id"], 11);
        assert_eq!(updates_b.try_recv().unwrap()["message"]["id"], 22);
        assert!(updates_a.try_recv().is_err());
        assert!(updates_b.try_recv().is_err());
    }

    #[test]
    fn closing_one_client_leaves_the_other_running() {
        let _guard = isolation();
        let (pending_a, updates_a, _) = push_route(1);
        let (pending_b, updates_b, _) = push_route(2);
        let mut wait_a = await_one(&pending_a, 5);
        let mut wait_b = await_one(&pending_b, 5);

        super::dispatch(json!({
            "@type": "updateAuthorizationState",
            "@client_id": 1,
            "authorization_state": {"@type": "authorizationStateClosed"}
        }));
        assert!(updates_a.try_recv().unwrap()["authorization_state"]["@type"] == "authorizationStateClosed");
        assert!(!super::CLOSED.load(Ordering::SeqCst));
        assert!(!super::routes().lock().unwrap().contains_key(&1));

        // A late reply for the closed client must not satisfy the other client's same @extra.
        super::dispatch(json!({"@type": "user", "@client_id": 1, "@extra": 5, "id": 1}));
        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 1, "message": {"id": 11}}));
        super::dispatch(json!({"@type": "user", "@client_id": 2, "@extra": 5, "id": 2}));
        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 2, "message": {"id": 22}}));

        assert!(wait_a.try_recv().is_err());
        assert_eq!(wait_b.try_recv().unwrap().unwrap()["id"], 2);
        assert!(updates_a.try_recv().is_err());
        assert_eq!(updates_b.try_recv().unwrap()["message"]["id"], 22);

        // A new client can start after the previous one logged out.
        let (_pending_c, updates_c, _) = push_route(3);
        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 3, "message": {"id": 33}}));
        assert_eq!(updates_c.try_recv().unwrap()["message"]["id"], 33);
        assert!(updates_b.try_recv().is_err());
    }

    #[test]
    fn quit_closes_every_client_before_the_process_is_done() {
        let _guard = isolation();
        let (_pending_a, _updates_a, _) = push_route(1);
        let (_pending_b, _updates_b, _) = push_route(2);
        super::QUITTING.store(true, Ordering::SeqCst);

        super::dispatch(json!({
            "@type": "updateAuthorizationState",
            "@client_id": 1,
            "authorization_state": {"@type": "authorizationStateClosed"}
        }));
        assert!(!super::CLOSED.load(Ordering::SeqCst));
        assert!(super::routes().lock().unwrap().contains_key(&2));

        super::dispatch(json!({
            "@type": "updateAuthorizationState",
            "@client_id": 2,
            "authorization_state": {"@type": "authorizationStateClosed"}
        }));
        assert!(super::CLOSED.load(Ordering::SeqCst));
        assert!(super::routes().lock().unwrap().is_empty());
    }

    #[test]
    fn retire_cancels_waiters_and_a_dropped_receiver_keeps_the_route() {
        let _guard = isolation();
        let (pending, updates, retired) = push_route(8);
        let mut waiting = await_one(&pending, 4);
        drop(updates);

        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 8, "message": {"id": 1}}));
        super::dispatch(json!({"@type": "updateNewMessage", "@client_id": 8, "message": {"id": 2}}));
        assert_eq!(super::SENT.lock().unwrap().as_slice(), &[(8, "close".to_string())]);
        assert!(super::routes().lock().unwrap().contains_key(&8));
        assert!(!retired.load(Ordering::SeqCst));
        assert!(waiting.try_recv().unwrap().is_none());

        super::dispatch(json!({
            "@type": "updateAuthorizationState",
            "@client_id": 8,
            "authorization_state": {"@type": "authorizationStateClosed"}
        }));
        assert!(waiting.try_recv().is_err());
        assert!(retired.load(Ordering::SeqCst));
        assert!(!super::routes().lock().unwrap().contains_key(&8));

        let (updates_tx, _updates_rx) = async_channel::unbounded();
        let td = super::Td {
            backend: super::Backend::Tdlib { client_id: 8 },
            next_id: std::sync::atomic::AtomicU64::new(1),
            pending,
            updates_tx,
            retired,
        };
        td.send(json!({"@type": "getOption", "name": "version"}));
        let mut request = std::pin::pin!(td.request(json!({"@type": "getMe"})));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let polled = request.as_mut().poll(&mut cx);
        assert!(matches!(polled, std::task::Poll::Ready(Err(error)) if error.message == "Telegram connection closed"));
        assert!(td.pending.lock().unwrap().is_empty());
        assert_eq!(super::SENT.lock().unwrap().as_slice(), &[(8, "close".to_string())]);
    }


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
