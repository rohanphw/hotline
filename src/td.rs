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

enum Backend {
    Tdlib { client_id: c_int },
    Demo(crate::demo::Demo),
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
        let demo = crate::demo::Demo::new();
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
        });
        (td, updates_rx)
    }

    /// Fire-and-forget request. Errors are logged by the receive loop.
    pub fn send(&self, request: Value) {
        match &self.backend {
            Backend::Tdlib { client_id } => send_raw(*client_id, &request),
            Backend::Demo(demo) => {
                let (_, updates) = demo.handle(&request);
                for update in updates {
                    let _ = self.updates_tx.try_send(update);
                }
            }
        }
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
                let (response, updates) = demo.handle(&request);
                for update in updates {
                    let _ = self.updates_tx.try_send(update);
                }
                let _ = tx.send(response);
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
                if updates_tx.send_blocking(value).is_err() || closed {
                    return;
                }
            }
            _ => {}
        }
    }
}
