//! Telegram Mini Apps: a bot's web app in its own native window.
//!
//! TDLib supplies the signed launch URL (`openWebApp` or `getWebAppUrl`) and
//! is told when the app closes (`closeWebApp`). The page runs in a WKWebView
//! with an ephemeral, per-account website data store, its main frame pinned
//! to the exact launch origin (other sites open outside it), and no camera,
//! microphone, file or download access. A small bridge, live only on that
//! origin, answers
//! Telegram's `postEvent` protocol; anything Hotline doesn't support is
//! answered as cancelled or unsupported so pages never wait on it.
//!
//! The window closes whenever the account leaves the window, signs out or
//! App Lock engages. Results of a launch are dropped if any of that happened
//! (or another launch started) while TDLib was answering.

mod native;
mod permissions;

use std::{
    collections::HashSet,
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{Context, PromptLevel, Rgba, Window};
use serde_json::{Value, json};

use super::{
    Hotline,
    bot_requests::inline_bot,
    convo::logic::{parse_link, thread_topic},
    inline::https_url,
};
use crate::{store::ChatKind, theme};

/// Name of the WebKit script message handler the bridge posts to.
const HANDLER: &str = "hotline";
/// Largest bridge message accepted from a page.
const MAX_MESSAGE: usize = 64 * 1024;
/// Telegram's limit for `web_app_data_send`.
const MAX_DATA: usize = 4096;
const CONSENT: &str = "The bot will receive your name, username, language and theme colors. \
                       The app opens in its own window and can ask Hotline to open links.";

/// Installed at document start in the main frame only. Telegram's
/// `telegram-web-app.js` looks for `window.TelegramWebviewProxy`.
const BRIDGE_SCRIPT: &str = r#"(function () {
  if (window.TelegramWebviewProxy) return;
  var handlers = window.webkit && window.webkit.messageHandlers;
  var handler = handlers && handlers.hotline;
  if (!handler) return;
  var proxy = Object.freeze({
    postEvent: function (eventType, eventData) {
      try {
        handler.postMessage(JSON.stringify([String(eventType), eventData == null ? '' : String(eventData)]));
      } catch (e) {}
    }
  });
  Object.defineProperty(window, 'TelegramWebviewProxy', { value: proxy, writable: false, configurable: false });
})();"#;

/// What the native window reports back, in order, on the main thread.
#[derive(Debug)]
enum Event {
    /// A `postEvent` from the page's main frame: the JSON `[type, data]` pair.
    Bridge(String),
    /// A link the page asked to leave for.
    External(String),
    Closed,
    /// The person's own input in the window: it became key, or AppKit
    /// delivered a key, click or scroll to it or a sheet on it (throttled).
    Activity,
    Resized,
    MainButton,
    Popup(Option<String>),
}

/// One way into a Mini App, captured when the button was clicked.
pub(super) struct Launch {
    chat: i64,
    /// The message whose button opened it, to find the bot when unknown.
    message: Option<i64>,
    bot: Option<i64>,
    url: String,
    topic: Option<Value>,
    /// Text of the reply keyboard button: such apps may send data back once.
    data_button: Option<String>,
}

impl Launch {
    /// The menu button of a private chat with a bot.
    pub(super) fn menu(chat: i64, bot: i64, url: String) -> Self {
        Launch { chat, message: None, bot: Some(bot), url, topic: None, data_button: None }
    }

    /// An inline keyboard button under a message.
    pub(super) fn inline(chat: i64, message: i64, url: String, topic: Option<Value>) -> Self {
        Launch { chat, message: Some(message), bot: None, url, topic, data_button: None }
    }

    /// A reply keyboard button in a private chat with a bot.
    pub(super) fn keyboard(chat: i64, bot: i64, url: String, text: String) -> Self {
        Launch { chat, message: None, bot: Some(bot), url, topic: None, data_button: Some(text) }
    }
}

fn launch_request(launch: &Launch, bot: i64, parameters: Value) -> Value {
    if launch.data_button.is_some() {
        return json!({"@type": "getWebAppUrl", "bot_user_id": bot, "url": launch.url, "parameters": parameters});
    }
    let mut request = json!({
        "@type": "openWebApp", "chat_id": launch.chat, "bot_user_id": bot, "url": launch.url,
        "reply_to": null, "parameters": parameters,
    });
    if let Some(topic) = &launch.topic {
        request["topic_id"] = topic.clone();
    }
    request
}

#[derive(Debug, PartialEq)]
struct Opened {
    /// Set for `openWebApp`; TDLib must hear `closeWebApp` with it.
    launch: Option<i64>,
    /// The page always stays on this URL's origin, whatever
    /// `require_same_origin` says: the bridge must never reach another site.
    url: String,
}

/// `webAppInfo` from `openWebApp` or `webAppUrl` from `getWebAppUrl`.
fn launched(response: &Value) -> Option<Opened> {
    let (launch, url) = match response["@type"].as_str()? {
        "webAppInfo" => (Some(int64(&response["launch_id"]).filter(|id| *id != 0)?), &response["url"]),
        "webAppUrl" => (None, response),
        _ => return None,
    };
    Some(Opened { launch, url: url["url"].as_str()?.to_owned() })
}

/// Whether an event keeps App Lock's idle timer awake. Only input AppKit
/// delivered from the person counts; a page can post bridge messages, ask
/// for links or resize itself on a timer without anyone there.
fn user_activity(event: &Event) -> bool {
    matches!(event, Event::Activity)
}

fn int64(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| value.as_str()?.parse().ok())
}

fn close_request(launch: i64) -> Value {
    json!({"@type": "closeWebApp", "web_app_launch_id": launch.to_string()})
}

fn rgb(color: Rgba) -> u32 {
    let channel = |v: f32| (v.clamp(0., 1.) * 255.).round() as u32;
    channel(color.r) << 16 | channel(color.g) << 8 | channel(color.b)
}

/// TDLib's `themeParameters` field, the page's `theme_params` key, the color.
fn theme_colors() -> [(&'static str, &'static str, u32); 15] {
    [
        ("background_color", "bg_color", rgb(theme::surface())),
        ("secondary_background_color", "secondary_bg_color", rgb(theme::bg())),
        ("header_background_color", "header_bg_color", rgb(theme::sidebar())),
        ("bottom_bar_background_color", "bottom_bar_bg_color", rgb(theme::surface())),
        ("section_background_color", "section_bg_color", rgb(theme::raised())),
        ("section_separator_color", "section_separator_color", rgb(theme::border())),
        ("text_color", "text_color", rgb(theme::text())),
        ("accent_text_color", "accent_text_color", rgb(theme::accent())),
        ("section_header_text_color", "section_header_text_color", rgb(theme::accent())),
        ("subtitle_text_color", "subtitle_text_color", rgb(theme::text_dim())),
        ("destructive_text_color", "destructive_text_color", rgb(theme::danger())),
        ("hint_color", "hint_color", rgb(theme::text_faint())),
        ("link_color", "link_color", rgb(theme::link())),
        ("button_color", "button_color", rgb(theme::accent())),
        ("button_text_color", "button_text_color", 0xffffff),
    ]
}

fn open_parameters(colors: &[(&str, &str, u32)]) -> Value {
    let mut theme = json!({"@type": "themeParameters"});
    for (field, _, color) in colors {
        theme[*field] = json!(*color as i32);
    }
    json!({
        "@type": "webAppOpenParameters", "theme": theme, "application_name": "Hotline",
        "mode": {"@type": "webAppOpenModeFullSize"},
    })
}

fn theme_params(colors: &[(&str, &str, u32)]) -> Value {
    let mut params = json!({});
    for (_, key, color) in colors {
        params[*key] = json!(format!("#{color:06x}"));
    }
    params
}

fn parse_hex(raw: &str) -> Option<u32> {
    let hex = raw.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(hex, 16).ok())?
}

/// JavaScript delivering one event to the page.
fn script(event: &str, data: &Value) -> String {
    let name = Value::from(event);
    format!("(function(){{var w=window.Telegram&&window.Telegram.WebView;if(w&&w.receiveEvent)w.receiveEvent({name},{data});}})();")
}

/// The `[type, data]` pair the bridge script posts.
fn parse_message(body: &str) -> Option<(String, Value)> {
    if body.len() > MAX_MESSAGE {
        return None;
    }
    let [name, data]: [String; 2] = serde_json::from_str::<Vec<String>>(body).ok()?.try_into().ok()?;
    let valid = (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    valid.then(|| (name, serde_json::from_str(&data).unwrap_or(Value::Null)))
}

#[derive(Clone, Debug, Default, PartialEq)]
struct MainButton {
    visible: bool,
    active: bool,
    progress: bool,
    text: String,
    color: Option<u32>,
}

impl MainButton {
    fn parse(data: &Value) -> Self {
        let text: String = data["text"].as_str().unwrap_or_default().trim().chars().take(64).collect();
        MainButton {
            visible: data["is_visible"] == true && !text.is_empty(),
            active: data["is_active"] != false,
            progress: data["is_progress_visible"] == true,
            color: data["color"].as_str().and_then(parse_hex),
            text,
        }
    }
}

#[derive(Debug, PartialEq)]
struct PopupButton {
    id: String,
    label: String,
    destructive: bool,
}

#[derive(Debug, PartialEq)]
struct Popup {
    title: String,
    message: String,
    buttons: Vec<PopupButton>,
}

impl Popup {
    /// Telegram's limits: a message of 1–256 characters and 1–3 buttons.
    fn parse(data: &Value) -> Option<Self> {
        let message = data["message"].as_str()?;
        let title = data["title"].as_str().unwrap_or_default();
        if message.trim().is_empty() || message.chars().count() > 256 || title.chars().count() > 64 {
            return None;
        }
        let close = [json!({"type": "close"})];
        let buttons = match data["buttons"].as_array() {
            Some(list) => list.as_slice(),
            None => &close[..],
        };
        if !(1..=3).contains(&buttons.len()) {
            return None;
        }
        let buttons = buttons
            .iter()
            .map(|button| {
                let id = button["id"].as_str().unwrap_or_default();
                let text = button["text"].as_str().unwrap_or_default().trim();
                let kind = button["type"].as_str().unwrap_or("default");
                let label = match kind {
                    "ok" => "OK",
                    "close" => "Close",
                    "cancel" => "Cancel",
                    "default" | "destructive" if !text.is_empty() && text.chars().count() <= 64 => text,
                    _ => return None,
                };
                (id.len() <= 64).then(|| PopupButton { id: id.to_owned(), label: label.to_owned(), destructive: kind == "destructive" })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Popup { title: title.to_owned(), message: message.to_owned(), buttons })
    }
}

#[derive(Debug, PartialEq)]
enum Request {
    Ignore,
    Close,
    Theme,
    Viewport,
    Reply(&'static str, Value),
    OpenLink(String),
    TgLink(String),
    SendData(String),
    MainButton(MainButton),
    Popup(Popup),
    ConfirmClose(bool),
    /// Asks the person first; see `permissions`.
    Permission(permissions::Kind),
    Custom(permissions::Custom),
}

/// What a page's `postEvent` asks for. Unsupported abilities answer at once
/// so the page's callbacks run.
fn request(name: &str, data: &Value) -> Request {
    let id = || data["req_id"].clone();
    let insets = || json!({"top": 0, "bottom": 0, "left": 0, "right": 0});
    match name {
        "web_app_close" => Request::Close,
        "web_app_request_theme" => Request::Theme,
        "web_app_request_viewport" => Request::Viewport,
        "web_app_request_safe_area" => Request::Reply("safe_area_changed", insets()),
        "web_app_request_content_safe_area" => Request::Reply("content_safe_area_changed", insets()),
        "web_app_open_link" => data["url"].as_str().filter(|url| https_url(url)).map_or(Request::Ignore, |url| Request::OpenLink(url.to_owned())),
        "web_app_open_tg_link" => data["path_full"]
            .as_str()
            .filter(|path| path.starts_with('/') && !path.starts_with("//"))
            .map_or(Request::Ignore, |path| Request::TgLink(format!("https://t.me{path}"))),
        "web_app_data_send" => data["data"]
            .as_str()
            .filter(|d| !d.is_empty() && d.len() <= MAX_DATA)
            .map_or(Request::Ignore, |d| Request::SendData(d.to_owned())),
        "web_app_setup_main_button" => Request::MainButton(MainButton::parse(data)),
        "web_app_open_popup" => Popup::parse(data).map_or(Request::Reply("popup_closed", json!({})), Request::Popup),
        "web_app_setup_closing_behavior" => Request::ConfirmClose(data["need_confirmation"] == true),
        "web_app_request_phone" => Request::Permission(permissions::Kind::Phone),
        "web_app_request_write_access" => Request::Permission(permissions::Kind::WriteAccess),
        "web_app_request_emoji_status_access" => Request::Reply("emoji_status_access_requested", json!({"status": "cancelled"})),
        "web_app_set_emoji_status" => Request::Reply("emoji_status_failed", json!({"error": "UNSUPPORTED"})),
        "web_app_open_invoice" => Request::Reply("invoice_closed", json!({"slug": data["slug"].clone(), "status": "failed"})),
        "web_app_open_scan_qr_popup" => Request::Reply("scan_qr_popup_closed", json!({})),
        // Answered without the text: the page never reads the clipboard.
        "web_app_read_text_from_clipboard" => Request::Reply("clipboard_text_received", json!({"req_id": id()})),
        "web_app_invoke_custom_method" => permissions::custom_request(data),
        "web_app_biometry_get_info" => Request::Reply("biometry_info_received", json!({"available": false})),
        "web_app_request_fullscreen" => Request::Reply("fullscreen_failed", json!({"error": "UNSUPPORTED"})),
        "web_app_check_location" => Request::Reply("location_checked", json!({"available": false})),
        "web_app_request_location" => Request::Reply("location_requested", json!({"available": false})),
        "web_app_request_file_download" => Request::Reply("file_download_requested", json!({"status": "cancelled"})),
        "web_app_check_home_screen" => Request::Reply("home_screen_checked", json!({"status": "unsupported"})),
        "web_app_device_storage_save_key" | "web_app_device_storage_get_key" | "web_app_device_storage_clear" => {
            Request::Reply("device_storage_failed", json!({"req_id": id(), "error": "UNSUPPORTED"}))
        }
        "web_app_secure_storage_save_key" | "web_app_secure_storage_get_key" | "web_app_secure_storage_restore_key" | "web_app_secure_storage_clear" => {
            Request::Reply("secure_storage_failed", json!({"req_id": id(), "error": "UNSUPPORTED"}))
        }
        _ => Request::Ignore,
    }
}

struct Session {
    seq: u64,
    bot: i64,
    title: String,
    launch: Option<i64>,
    data_button: Option<String>,
    native: native::Native,
}

#[derive(Default)]
pub(super) struct State {
    /// Bumped by every launch and close; stale answers compare against it.
    seq: u64,
    session: Option<Session>,
    /// Bots this account agreed to open in this session.
    consent: HashSet<i64>,
    last_link: Option<Instant>,
    permissions: permissions::Permissions,
}

impl Hotline {
    fn mini_app_allowed(&self) -> bool {
        self.account_active && !self.app_lock.locked && self.signed_in()
    }

    fn mini_app_current(&self, td: &Arc<crate::td::Td>, seq: u64) -> bool {
        Arc::ptr_eq(td, &self.store.td) && self.mini_app.seq == seq && self.mini_app_allowed()
    }

    /// The bot of a private chat, for menu and reply keyboard apps.
    pub(super) fn mini_app_bot(&self, chat: i64) -> Option<i64> {
        let ChatKind::Private { user_id } = self.store.chats.get(&chat)?.kind else { return None };
        self.store.users.get(&user_id).filter(|u| u.is_bot).map(|_| user_id)
    }

    /// The topic or comment thread on screen in `chat`, for inline buttons.
    pub(super) fn mini_app_topic(&self, chat: i64) -> Option<Value> {
        let open = self.store.open.as_ref().filter(|o| o.chat_id == chat)?;
        open.thread.as_ref().map(|t| thread_topic(t.thread_id, t.topic))
    }

    pub(super) fn open_mini_app(&mut self, launch: Launch, window: &mut Window, cx: &mut Context<Self>) {
        if !self.mini_app_allowed() {
            return;
        }
        if !https_url(&launch.url) {
            self.show_notice("Hotline can’t open this Mini App.", cx);
            return;
        }
        self.mini_app.seq += 1;
        let seq = self.mini_app.seq;
        if let Some(bot) = launch.bot {
            self.mini_app_consent(seq, launch, bot, window, cx);
            return;
        }
        let Some(message) = launch.message else { return };
        let td = self.store.td.clone();
        let response = td.request(json!({"@type": "getMessage", "chat_id": launch.chat, "message_id": message}));
        cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update_in(cx, |this, window, cx| {
                if !this.mini_app_current(&td, seq) {
                    return;
                }
                let bot = result
                    .ok()
                    .and_then(|m| inline_bot(&m))
                    .filter(|bot| this.store.users.get(bot).is_none_or(|u| u.is_bot));
                match bot {
                    Some(bot) => this.mini_app_consent(seq, launch, bot, window, cx),
                    // A channel post names no bot: offer the page in the browser.
                    None => this.bot_link(&launch.url, window, cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn mini_app_consent(&mut self, seq: u64, launch: Launch, bot: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.mini_app.consent.contains(&bot) {
            self.mini_app_request(seq, launch, bot, window, cx);
            return;
        }
        let name = self.mini_app_title(bot);
        let td = self.store.td.clone();
        let answer = window.prompt(PromptLevel::Info, &format!("Open {name}?"), Some(CONSENT), &["Open", "Cancel"], cx);
        cx.spawn_in(window, async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            this.update_in(cx, |this, window, cx| {
                if this.mini_app_current(&td, seq) {
                    this.mini_app.consent.insert(bot);
                    this.mini_app_request(seq, launch, bot, window, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn mini_app_title(&self, bot: i64) -> String {
        self.store
            .users
            .get(&bot)
            .map(|u| u.name.to_string())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Mini App".into())
    }

    fn mini_app_request(&mut self, seq: u64, launch: Launch, bot: i64, window: &mut Window, cx: &mut Context<Self>) {
        let td = self.store.td.clone();
        let response = td.request(launch_request(&launch, bot, open_parameters(&theme_colors())));
        cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update_in(cx, |this, window, cx| {
                let opened = match result {
                    Ok(answer) => launched(&answer),
                    Err(error) => {
                        if this.mini_app_current(&td, seq) {
                            this.show_notice(error.to_string(), cx);
                        }
                        return;
                    }
                };
                let Some(opened) = opened else {
                    if this.mini_app_current(&td, seq) {
                        this.show_notice("Hotline can’t open this Mini App.", cx);
                    }
                    return;
                };
                if !this.mini_app_current(&td, seq) {
                    if let Some(id) = opened.launch {
                        td.send(close_request(id));
                    }
                    return;
                }
                this.mini_app_show(seq, launch, bot, opened, window, cx);
            })
            .ok();
        })
        .detach();
    }

    fn mini_app_show(&mut self, seq: u64, launch: Launch, bot: i64, opened: Opened, window: &mut Window, cx: &mut Context<Self>) {
        let title = self.mini_app_title(bot);
        // One Mini App at a time, as in Telegram.
        self.end_mini_app();
        let (tx, rx) = async_channel::unbounded();
        // Refuses anything but an HTTPS URL with a host.
        let native = native::Native::open(self.account_id, &title, &opened.url, !theme::is_light(), rgb(theme::surface()), tx);
        let Some(native) = native else {
            if let Some(id) = opened.launch {
                self.store.td.send(close_request(id));
            }
            self.show_notice("Hotline can’t open this Mini App.", cx);
            return;
        };
        self.mini_app.session = Some(Session { seq, bot, title, launch: opened.launch, data_button: launch.data_button, native });
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(event) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.mini_app_event(seq, event, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    /// Close the window and tell TDLib. Also cancels launches in flight.
    pub(super) fn close_mini_app(&mut self, cx: &mut Context<Self>) {
        self.mini_app.seq += 1;
        if self.end_mini_app() {
            cx.notify();
        }
    }

    /// Signed out: nothing from this account's Mini Apps outlives it.
    pub(super) fn reset_mini_apps(&mut self, cx: &mut Context<Self>) {
        self.close_mini_app(cx);
        self.mini_app.consent.clear();
        native::forget_account(self.account_id);
    }

    fn end_mini_app(&mut self) -> bool {
        let Some(session) = self.mini_app.session.take() else { return false };
        if let Some(id) = session.launch {
            self.store.td.send(close_request(id));
        }
        drop(session);
        true
    }

    pub(super) fn mini_app_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        self.mini_app_permission_update(update);
        if update["@type"] != "updateWebAppMessageSent" {
            return;
        }
        let id = int64(&update["web_app_launch_id"]);
        if id.is_some() && self.mini_app.session.as_ref().is_some_and(|s| s.launch == id) {
            self.close_mini_app(cx);
        }
    }

    fn mini_app_event(&mut self, seq: u64, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        if self.mini_app.session.as_ref().is_none_or(|s| s.seq != seq) {
            return;
        }
        if !self.mini_app_allowed() {
            self.close_mini_app(cx);
            return;
        }
        if user_activity(&event) {
            // Locks instead, closing this window, if the deadline already passed.
            self.lock_activity(cx);
        }
        match event {
            Event::Closed => self.close_mini_app(cx),
            Event::Activity => {}
            Event::Resized => self.mini_app_viewport(),
            Event::MainButton => self.mini_app_emit("main_button_pressed", &json!({})),
            Event::Popup(id) => {
                if self.mini_app_permission_closed(id.as_deref(), cx) {
                    return;
                }
                let data = id.map_or_else(|| json!({}), |id| json!({"button_id": id}));
                self.mini_app_emit("popup_closed", &data);
            }
            Event::External(url) => self.mini_app_link(&url, window, cx),
            Event::Bridge(body) => {
                if let Some((name, data)) = parse_message(&body) {
                    self.mini_app_bridge(request(&name, &data), window, cx);
                }
            }
        }
    }

    fn mini_app_emit(&self, event: &str, data: &Value) {
        if let Some(session) = &self.mini_app.session {
            session.native.run(&script(event, data));
        }
    }

    fn mini_app_viewport(&self) {
        if let Some(session) = &self.mini_app.session {
            let height = session.native.height().round();
            session.native.run(&script(
                "viewport_changed",
                &json!({"height": height, "is_expanded": true, "is_state_stable": true}),
            ));
        }
    }

    fn mini_app_bridge(&mut self, request: Request, window: &mut Window, cx: &mut Context<Self>) {
        match request {
            Request::Ignore => {}
            Request::Close => self.close_mini_app(cx),
            Request::Theme => self.mini_app_emit("theme_changed", &json!({"theme_params": theme_params(&theme_colors())})),
            Request::Viewport => self.mini_app_viewport(),
            Request::Reply(event, data) => self.mini_app_emit(event, &data),
            Request::OpenLink(url) | Request::TgLink(url) => self.mini_app_link(&url, window, cx),
            Request::SendData(data) => {
                // Only apps opened from a reply keyboard button may send data.
                let Some((bot, text)) = self.mini_app.session.as_ref().and_then(|s| Some((s.bot, s.data_button.clone()?))) else {
                    return;
                };
                self.request_logged(json!({"@type": "sendWebAppData", "bot_user_id": bot, "button_text": text, "data": data}), cx);
                self.close_mini_app(cx);
            }
            Request::MainButton(button) => {
                if let Some(session) = &self.mini_app.session {
                    session.native.set_main_button(&button);
                }
                self.mini_app_viewport();
            }
            Request::Popup(popup) => {
                // One sheet at a time, shared with permission prompts.
                match self.mini_app_popup_gate() {
                    permissions::Gate::Open => {}
                    permissions::Gate::Busy => return,
                    permissions::Gate::Refuse => return self.mini_app_emit("popup_closed", &json!({})),
                }
                let shown = self.mini_app.session.as_ref().is_some_and(|s| {
                    let title = if popup.title.is_empty() { s.title.as_str() } else { popup.title.as_str() };
                    s.native.popup(title, &popup)
                });
                if shown {
                    self.mini_app_page_popup_opened();
                } else {
                    self.mini_app_emit("popup_closed", &json!({}));
                }
            }
            Request::Permission(kind) => self.mini_app_permission(kind, cx),
            Request::Custom(call) => self.mini_app_custom(call, cx),
            Request::ConfirmClose(on) => {
                if let Some(session) = &self.mini_app.session {
                    session.native.set_confirm_close(on);
                }
            }
        }
    }

    /// A link from the page: Telegram links open here, web links in the
    /// browser. At most one a second, so a page can't flood either.
    fn mini_app_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let now = Instant::now();
        if self.mini_app.last_link.is_some_and(|last| now.duration_since(last) < Duration::from_secs(1)) {
            return;
        }
        if parse_link(url).is_some() {
            self.mini_app.last_link = Some(now);
            self.open_link(url, false, cx);
            cx.activate(true);
            window.activate_window();
        } else if https_url(url) {
            self.mini_app.last_link = Some(now);
            cx.open_url(url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launches_keep_their_captured_target() {
        let params = json!({"@type": "webAppOpenParameters"});
        let topic = thread_topic(7, 7);
        let inline = launch_request(&Launch::inline(-100, 55, "https://a.example/".into(), Some(topic.clone())), 9, params.clone());
        assert_eq!(inline["@type"], "openWebApp");
        assert_eq!((inline["chat_id"].as_i64(), inline["bot_user_id"].as_i64()), (Some(-100), Some(9)));
        assert_eq!(inline["topic_id"], topic);
        assert!(inline["reply_to"].is_null());
        assert_eq!(inline["parameters"], params);

        let menu = launch_request(&Launch::menu(9, 9, "https://a.example/".into()), 9, params.clone());
        assert_eq!(menu["@type"], "openWebApp");
        assert!(menu.get("topic_id").is_none());

        let keyboard = launch_request(&Launch::keyboard(9, 9, "https://a.example/k".into(), "Order".into()), 9, params);
        assert_eq!(keyboard["@type"], "getWebAppUrl");
        assert_eq!((keyboard["bot_user_id"].as_i64(), keyboard["url"].as_str()), (Some(9), Some("https://a.example/k")));
    }

    #[test]
    fn launch_answers_and_close_use_the_launch_id() {
        let info = json!({"@type": "webAppInfo", "launch_id": "9007199254740993",
            "url": {"@type": "webAppUrl", "url": "https://a.example/#tgWebAppData=x", "require_same_origin": true}});
        assert_eq!(
            launched(&info),
            Some(Opened { launch: Some(9007199254740993), url: "https://a.example/#tgWebAppData=x".into() })
        );
        let url = json!({"@type": "webAppUrl", "url": "https://a.example/k", "require_same_origin": false});
        assert_eq!(launched(&url), Some(Opened { launch: None, url: "https://a.example/k".into() }));
        assert_eq!(launched(&json!({"@type": "webAppInfo", "launch_id": "0", "url": {"url": "https://a"}})), None);
        assert_eq!(launched(&json!({"@type": "ok"})), None);
        assert_eq!(close_request(9007199254740993), json!({"@type": "closeWebApp", "web_app_launch_id": "9007199254740993"}));
    }

    #[test]
    fn bridge_messages_are_bounded_and_named_plainly() {
        assert_eq!(
            parse_message(r#"["web_app_open_link","{\"url\":\"https://a.example\"}"]"#),
            Some(("web_app_open_link".into(), json!({"url": "https://a.example"})))
        );
        assert_eq!(parse_message(r#"["web_app_ready",""]"#), Some(("web_app_ready".into(), Value::Null)));
        for body in [r#"["Web-App",""]"#, r#"["a"]"#, r#"["a","b","c"]"#, "{}", "", r#"["",""]"#] {
            assert_eq!(parse_message(body), None, "{body}");
        }
        let huge = format!(r#"["web_app_data_send","{}"]"#, "x".repeat(MAX_MESSAGE));
        assert_eq!(parse_message(&huge), None);
    }

    #[test]
    fn bridge_requests_are_validated_and_unsupported_ones_answered() {
        assert_eq!(request("web_app_close", &Value::Null), Request::Close);
        assert_eq!(request("web_app_open_link", &json!({"url": "https://a.example/x"})), Request::OpenLink("https://a.example/x".into()));
        for url in ["http://a.example", "javascript:alert(1)", "file:///etc"] {
            assert_eq!(request("web_app_open_link", &json!({"url": url})), Request::Ignore);
        }
        assert_eq!(request("web_app_open_tg_link", &json!({"path_full": "/durov"})), Request::TgLink("https://t.me/durov".into()));
        assert_eq!(request("web_app_open_tg_link", &json!({"path_full": "//evil.test"})), Request::Ignore);
        assert_eq!(request("web_app_data_send", &json!({"data": "x".repeat(MAX_DATA + 1)})), Request::Ignore);
        assert_eq!(request("web_app_data_send", &json!({"data": "ok"})), Request::SendData("ok".into()));
        assert_eq!(
            request("web_app_read_text_from_clipboard", &json!({"req_id": "r1"})),
            Request::Reply("clipboard_text_received", json!({"req_id": "r1"}))
        );
        assert_eq!(request("web_app_request_phone", &Value::Null), Request::Permission(permissions::Kind::Phone));
        assert_eq!(request("web_app_request_write_access", &json!({})), Request::Permission(permissions::Kind::WriteAccess));
        assert!(matches!(
            request("web_app_invoke_custom_method", &json!({"req_id": "r", "method": "getStorageKeys", "params": {}})),
            Request::Custom(_)
        ));
        assert_eq!(request("web_app_invoke_custom_method", &json!({"method": "m"})), Request::Ignore);
        assert_eq!(request("web_app_setup_closing_behavior", &json!({"need_confirmation": true})), Request::ConfirmClose(true));
        assert_eq!(request("web_app_trigger_haptic_feedback", &json!({})), Request::Ignore);
    }

    #[test]
    fn only_the_persons_input_keeps_app_lock_awake() {
        assert!(user_activity(&Event::Activity));
        // Anything a page can do on its own, e.g. posting on a timer.
        for body in [r#"["web_app_ready",""]"#, r#"["web_app_request_theme",""]"#, r#"["web_app_setup_main_button","{}"]"#, "junk"] {
            assert!(!user_activity(&Event::Bridge(body.into())), "{body}");
        }
        assert!(!user_activity(&Event::External("https://a.example/".into())));
        assert!(!user_activity(&Event::Resized));
        assert!(!user_activity(&Event::Closed));
        // Clicks on these arrive as Activity from the input monitor already.
        assert!(!user_activity(&Event::MainButton));
        assert!(!user_activity(&Event::Popup(Some("ok".into()))));
    }

    #[test]
    fn popups_and_main_button_follow_telegram_limits() {
        let popup = Popup::parse(&json!({"message": "Delete?", "buttons": [
            {"id": "yes", "type": "destructive", "text": "Delete"}, {"id": "no", "type": "cancel"}]}))
        .unwrap();
        assert_eq!(popup.buttons[0], PopupButton { id: "yes".into(), label: "Delete".into(), destructive: true });
        assert_eq!(popup.buttons[1].label, "Cancel");
        assert_eq!(Popup::parse(&json!({"message": "Hi"})).unwrap().buttons[0].label, "Close");
        assert_eq!(Popup::parse(&json!({"message": " "})), None);
        assert_eq!(Popup::parse(&json!({"message": "x".repeat(257)})), None);
        assert_eq!(Popup::parse(&json!({"message": "Hi", "buttons": []})), None);
        assert_eq!(Popup::parse(&json!({"message": "Hi", "buttons": [{"type": "default", "text": ""}]})), None);
        assert_eq!(request("web_app_open_popup", &json!({})), Request::Reply("popup_closed", json!({})));

        let button = MainButton::parse(&json!({"is_visible": true, "text": " Pay ", "color": "#2481cc", "is_active": false}));
        assert_eq!(button, MainButton { visible: true, active: false, progress: false, text: "Pay".into(), color: Some(0x2481cc) });
        assert!(!MainButton::parse(&json!({"is_visible": true, "text": "  "})).visible);
        assert_eq!(MainButton::parse(&json!({"color": "red"})).color, None);
    }

    #[test]
    fn theme_reaches_tdlib_as_integers_and_the_page_as_hex() {
        let colors = [("background_color", "bg_color", 0x112233), ("text_color", "text_color", 0xffffff)];
        let params = open_parameters(&colors);
        assert_eq!(params["theme"]["background_color"], 0x112233);
        assert_eq!(params["theme"]["@type"], "themeParameters");
        assert_eq!(params["mode"]["@type"], "webAppOpenModeFullSize");
        assert_eq!(theme_params(&colors), json!({"bg_color": "#112233", "text_color": "#ffffff"}));
        assert_eq!(rgb(Rgba { r: 1., g: 0.5, b: 0., a: 1. }), 0xff8000);
        assert_eq!(theme_colors().len(), 15);
    }

    #[test]
    fn page_events_are_json_encoded() {
        let js = script("popup_closed", &json!({"button_id": "</script>'\"\u{2028}"}));
        assert!(js.contains(r#"receiveEvent("popup_closed",{"button_id":"</script>'\"#));
        assert!(BRIDGE_SCRIPT.contains(HANDLER) && BRIDGE_SCRIPT.contains("TelegramWebviewProxy"));
    }
}
