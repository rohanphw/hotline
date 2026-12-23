//! Inline Telegram bot keyboards attached to individual messages.

use crate::theme::px;
use gpui::{ClipboardItem, Context, Div, FontWeight, PromptLevel, Window, div, http_client::Url, prelude::*};
use serde_json::{Value, json};

use super::{
    Hotline,
    bot_requests::{TargetTypes, game_name, inline_bot},
    convo::logic::parse_link,
    widgets::{ic, icon},
};
use crate::{store::Sender, theme};

#[derive(Debug, PartialEq)]
enum Action {
    Callback(String),
    /// Asks for the 2-Step Verification password first.
    CallbackPassword(String),
    Game,
    /// Telegram Login for a website; `id` is the button id.
    Login { url: String, id: i64 },
    SwitchInline { query: String, target: Value },
    Buy,
    /// A Mini App, opened in Hotline's web app window.
    WebApp(String),
    Link(String),
    Copy(String),
    User(i64),
    Unsupported,
}

fn action(kind: &Value) -> Action {
    match kind["@type"].as_str() {
        Some("inlineKeyboardButtonTypeCallback") => kind["data"].as_str().map(|s| Action::Callback(s.into())),
        Some("inlineKeyboardButtonTypeWebApp") => kind["url"].as_str().filter(|s| https_url(s)).map(|s| Action::WebApp(s.into())),
        Some("inlineKeyboardButtonTypeUrl") => kind["url"].as_str().map(|s| Action::Link(s.into())),
        Some("inlineKeyboardButtonTypeCopyText") => kind["text"].as_str().map(|s| Action::Copy(s.into())),
        Some("inlineKeyboardButtonTypeUser") => kind["user_id"].as_i64().filter(|id| *id > 0).map(Action::User),
        Some("inlineKeyboardButtonTypeCallbackWithPassword") => {
            kind["data"].as_str().map(|s| Action::CallbackPassword(s.into()))
        }
        Some("inlineKeyboardButtonTypeCallbackGame") => Some(Action::Game),
        Some("inlineKeyboardButtonTypeLoginUrl") => kind["id"]
            .as_i64()
            .map(|id| Action::Login { url: kind["url"].as_str().unwrap_or_default().into(), id }),
        Some("inlineKeyboardButtonTypeSwitchInline") => Some(Action::SwitchInline {
            query: kind["query"].as_str().unwrap_or_default().into(),
            target: kind["target_chat"].clone(),
        }),
        Some("inlineKeyboardButtonTypeBuy") => Some(Action::Buy),
        _ => None,
    }
    .unwrap_or(Action::Unsupported)
}

fn callback(chat: i64, message: i64, payload: Value) -> Value {
    json!({"@type": "getCallbackQueryAnswer", "chat_id": chat, "message_id": message, "payload": payload})
}

fn data_payload(data: &str) -> Value {
    // TDLib's bytes are already base64 in JSON.
    json!({"@type": "callbackQueryPayloadData", "data": data})
}

fn game_payload(name: &str) -> Value {
    json!({"@type": "callbackQueryPayloadGame", "game_short_name": name})
}

pub(super) fn password_callback(chat: i64, message: i64, password: &str, data: &str) -> Value {
    callback(
        chat,
        message,
        json!({"@type": "callbackQueryPayloadDataWithPassword", "password": password, "data": data}),
    )
}

fn get_message(chat: i64, message: i64) -> Value {
    json!({"@type": "getMessage", "chat_id": chat, "message_id": message})
}

#[derive(Debug, PartialEq)]
enum Login {
    Open { url: String, direct: bool },
    Confirm { url: String, domain: String, bot: i64, write: bool },
    Invalid,
}

fn login_info(info: &Value) -> Login {
    let url = info["url"].as_str().unwrap_or_default().to_owned();
    match info["@type"].as_str() {
        Some("loginUrlInfoOpen") if !url.is_empty() => Login::Open { url, direct: info["skip_confirmation"] == true },
        Some("loginUrlInfoRequestConfirmation") => Login::Confirm {
            url,
            domain: info["domain"].as_str().unwrap_or_default().to_owned(),
            bot: info["bot_user_id"].as_i64().unwrap_or_default(),
            write: info["request_write_access"] == true,
        },
        _ => Login::Invalid,
    }
}

#[derive(Debug, PartialEq)]
enum LoginChoice {
    LogIn { write: bool },
    Open,
    Cancel,
}

fn login_buttons(write: bool) -> &'static [&'static str] {
    if write {
        &["Log In", "Log In and Allow Messages", "Open Without Logging In", "Cancel"]
    } else {
        &["Log In", "Open Without Logging In", "Cancel"]
    }
}

fn login_choice(write: bool, answer: Option<usize>) -> LoginChoice {
    match (write, answer) {
        (_, Some(0)) => LoginChoice::LogIn { write: false },
        (true, Some(1)) => LoginChoice::LogIn { write: true },
        (true, Some(2)) | (false, Some(1)) => LoginChoice::Open,
        _ => LoginChoice::Cancel,
    }
}

fn login_url_request(chat: i64, message: i64, button: i64, write: bool) -> Value {
    json!({
        "@type": "getLoginUrl", "chat_id": chat, "message_id": message,
        "button_id": button, "allow_write_access": write
    })
}

/// Where a login prompt came from, rechecked once it is answered.
#[derive(Clone, Copy)]
struct LoginTarget {
    chat: i64,
    epoch: u64,
    message: i64,
    button: i64,
}

pub(super) fn https_url(raw: &str) -> bool {
    web_url(raw).is_some_and(|url| url.scheme() == "https")
}

fn web_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (matches!(url.scheme(), "https" | "http") && url.has_host() && url.username().is_empty() && url.password().is_none())
        .then_some(url)
}

impl Hotline {
    pub(super) fn inline_keyboard(&self, chat: i64, message: i64, cx: &mut Context<Self>) -> Option<Div> {
        let rows = self.store.inline_keyboards.get(&(chat, message))?["rows"].as_array()?;
        let mut keyboard = div().flex().flex_col().gap(px(4.)).w(px(320.)).max_w_full();
        for (r, buttons) in rows.iter().enumerate() {
            let mut row = div().flex().gap(px(4.));
            for (c, button) in buttons.as_array()?.iter().enumerate() {
                let kind = &button["type"];
                let action = action(kind);
                let glyph = match action {
                    Action::Copy(_) => Some(ic::COPY),
                    Action::Link(_) | Action::Login { .. } | Action::WebApp(_) => Some(ic::LINK),
                    _ => None,
                };
                let cell = div()
                    .id(format!("bot-{chat}-{message}-{r}-{c}"))
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .px(px(6.))
                    .h(px(34.))
                    .rounded(px(theme::RADIUS_INSET))
                    .bg(theme::in_tint())
                    .text_color(theme::text())
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(div().min_w_0().truncate().child(button["text"].as_str()?.to_owned()))
                    .children(glyph.map(|path| icon(path, 13., theme::text_dim())));
                let cell = if kind["@type"] == "inlineKeyboardButtonTypeDisabled" {
                    cell.opacity(0.5)
                } else {
                    cell.cursor_pointer()
                        .hover(|s| s.bg(theme::accent_soft()))
                        .active(|s| s.opacity(0.7))
                        .on_click(cx.listener(move |this, _, window, cx| match &action {
                            Action::Copy(text) => {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                this.show_notice("Text copied", cx);
                            }
                            Action::User(id) => this.open_profile(Sender::User(*id), cx),
                            Action::Link(url) => this.bot_link(url, window, cx),
                            Action::WebApp(url) => {
                                // Target and topic are fixed at the click.
                                let topic = this.mini_app_topic(chat);
                                let launch = super::mini_app::Launch::inline(chat, message, url.clone(), topic);
                                this.open_mini_app(launch, window, cx);
                            }
                            Action::Callback(data) => this.bot_callback(chat, message, data_payload(data), window, cx),
                            Action::CallbackPassword(data) => {
                                if this.inline_epoch(chat).is_some() {
                                    this.request_callback_password(chat, message, data.clone(), cx);
                                }
                            }
                            Action::Game => this.bot_game(chat, message, window, cx),
                            Action::Login { url, id } => this.bot_login(chat, message, *id, url.clone(), window, cx),
                            Action::SwitchInline { query, target } => {
                                this.bot_switch_inline(chat, message, query.clone(), target.clone(), cx)
                            }
                            Action::Buy => this.open_invoice(chat, message, cx),
                            Action::Unsupported => this.show_notice("Hotline doesn’t support this bot button yet.", cx),
                        }))
                };
                row = row.child(cell);
            }
            keyboard = keyboard.child(row);
        }
        (!rows.is_empty()).then_some(keyboard)
    }

    pub(super) fn bot_link(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        // Callers may be finishing asynchronous work: never prompt or navigate in the background.
        if !self.bot_foreground() {
            return;
        }
        if parse_link(raw).is_some() {
            self.open_link(raw, false, cx);
            return;
        }
        let Some(url) = web_url(raw) else {
            self.show_notice("Hotline can’t open this bot link.", cx);
            return;
        };
        let confirm = window.prompt(
            PromptLevel::Info,
            "Open link in browser?",
            Some(url.as_str()),
            &["Open", "Cancel"],
            cx,
        );
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            if confirm.await == Ok(0) {
                this.update(cx, |this, cx| {
                    if this.bot_foreground() && std::sync::Arc::ptr_eq(&td, &this.store.td) {
                        cx.open_url(url.as_str());
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    /// The open window of `chat`, while this account is in front and unlocked.
    fn inline_epoch(&self, chat: i64) -> Option<u64> {
        self.store
            .open
            .as_ref()
            .filter(|o| o.chat_id == chat && self.bot_foreground())
            .map(|o| o.epoch)
    }

    fn bot_callback(&mut self, chat: i64, message: i64, payload: Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(epoch) = self.inline_epoch(chat) else {
            return;
        };
        let handle = window.window_handle();
        let td = self.store.td.clone();
        let response = td.request(callback(chat, message, payload));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !this.bot_still(&td, chat, epoch) {
                            return;
                        }
                        match result {
                            Ok(answer) => this.show_callback_answer(&answer, window, cx),
                            Err(error) => this.show_notice(error.to_string(), cx),
                        }
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn show_callback_answer(&mut self, answer: &Value, window: &mut Window, cx: &mut Context<Self>) {
        if !self.bot_foreground() {
            return;
        }
        let text = answer["text"].as_str().unwrap_or_default();
        if !text.is_empty() && answer["show_alert"] == true {
            let _alert = window.prompt(PromptLevel::Info, "Bot response", Some(text), &["OK"], cx);
        } else if !text.is_empty() {
            self.show_notice(text.to_owned(), cx);
        }
        if let Some(url) = answer["url"].as_str().filter(|s| !s.is_empty()) {
            self.bot_link(url, window, cx);
        }
    }

    /// Opens a web page the user already chose to open.
    fn open_web(&mut self, raw: &str, cx: &mut Context<Self>) {
        if !self.bot_foreground() {
            return;
        }
        match web_url(raw) {
            Some(url) => cx.open_url(url.as_str()),
            None => self.show_notice("Hotline can’t open this bot link.", cx),
        }
    }

    /// Games are callbacks naming the game; the answer's URL opens after the usual prompt.
    fn bot_game(&mut self, chat: i64, message: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(epoch) = self.inline_epoch(chat) else {
            return;
        };
        let handle = window.window_handle();
        let td = self.store.td.clone();
        let response = td.request(get_message(chat, message));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !this.bot_still(&td, chat, epoch) {
                            return;
                        }
                        match result.ok().as_ref().and_then(game_name) {
                            Some(name) => this.bot_callback(chat, message, game_payload(name), window, cx),
                            None => this.show_notice("This game is unavailable.", cx),
                        }
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    fn bot_login(&mut self, chat: i64, message: i64, button: i64, fallback: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(epoch) = self.inline_epoch(chat) else {
            return;
        };
        let target = LoginTarget { chat, epoch, message, button };
        let handle = window.window_handle();
        let td = self.store.td.clone();
        let response = td.request(json!({
            "@type": "getLoginUrlInfo", "chat_id": chat, "message_id": message, "button_id": button
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !this.bot_still(&td, chat, epoch) {
                            return;
                        }
                        let info = match result {
                            Ok(info) => info,
                            Err(error) => return this.show_notice(error.to_string(), cx),
                        };
                        match login_info(&info) {
                            Login::Open { url, direct: true } => this.open_web(&url, cx),
                            Login::Open { url, direct: false } => this.bot_link(&url, window, cx),
                            Login::Confirm { url, domain, bot, write } => {
                                this.confirm_bot_login(target, url, domain, bot, write, window, cx)
                            }
                            Login::Invalid if !fallback.is_empty() => this.bot_link(&fallback, window, cx),
                            Login::Invalid => this.show_notice("Hotline can’t open this bot link.", cx),
                        }
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    /// Nothing about the account reaches the site unless the user picks a log-in button.
    #[allow(clippy::too_many_arguments)]
    fn confirm_bot_login(
        &mut self,
        target: LoginTarget,
        url: String,
        domain: String,
        bot: i64,
        write: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.bot_still(&self.store.td.clone(), target.chat, target.epoch) {
            return;
        }
        let bot_name = self
            .store
            .users
            .get(&bot)
            .map(|u| u.name.to_string())
            .unwrap_or_else(|| "The bot".into());
        let me = self.store.users.get(&self.store.me).map(|u| u.name.to_string()).unwrap_or_default();
        let title = format!("Log in to {domain}?");
        let mut detail = if me.is_empty() {
            format!("{bot_name} will sign you in with your Telegram name, username and profile photo.")
        } else {
            format!("{bot_name} will sign you in to {domain} as {me}, sharing your Telegram name, username and profile photo.")
        };
        if write {
            detail.push_str(" “Log In and Allow Messages” also lets the bot message you.");
        }
        let answer = window.prompt(PromptLevel::Info, &title, Some(detail.as_str()), login_buttons(write), cx);
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let choice = login_choice(write, answer.await.ok());
            let request = this
                .update(cx, |this, cx| {
                    if !this.bot_still(&td, target.chat, target.epoch) {
                        return None;
                    }
                    match choice {
                        LoginChoice::LogIn { write } => {
                            Some(td.request(login_url_request(target.chat, target.message, target.button, write)))
                        }
                        LoginChoice::Open => {
                            this.open_web(&url, cx);
                            None
                        }
                        LoginChoice::Cancel => None,
                    }
                })
                .ok()
                .flatten();
            let Some(request) = request else { return };
            let result = request.await;
            this.update(cx, |this, cx| {
                // The login URL is personal: only open it where the user asked for it.
                if !this.bot_still(&td, target.chat, target.epoch) {
                    return;
                }
                match result {
                    Ok(value) => match value["url"].as_str().filter(|s| !s.is_empty()) {
                        Some(url) => this.open_web(url, cx),
                        None => this.show_notice("Hotline can’t open this bot link.", cx),
                    },
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Starts the bot's inline query here, or in a chat the user picks.
    fn bot_switch_inline(&mut self, chat: i64, message: i64, query: String, target: Value, cx: &mut Context<Self>) {
        let types = TargetTypes::parse(&target);
        if target["@type"] != "targetChatCurrent" && types.is_none() {
            return self.show_notice("Hotline doesn’t support this bot button yet.", cx);
        }
        let Some(epoch) = self.inline_epoch(chat) else {
            return;
        };
        let td = self.store.td.clone();
        let response = td.request(get_message(chat, message));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !this.bot_still(&td, chat, epoch) {
                    return;
                }
                let Some(bot) = result.ok().as_ref().and_then(inline_bot) else {
                    return this.show_notice("This bot is unavailable.", cx);
                };
                match types {
                    Some(types) => this.choose_inline_target(chat, bot, query, types, cx),
                    None if this.store.open.as_ref().is_some_and(|o| !o.topic_list) => this.switch_inline_bot(bot, query, cx),
                    None => {}
                }
            })
            .ok();
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn callback_keeps_source_and_binary_payload() {
        let Action::Callback(data) = action(&json!({"@type":"inlineKeyboardButtonTypeCallback","data":"AP8="})) else {
            panic!()
        };
        assert_eq!(
            callback(-12, 4718592, data_payload(&data)),
            json!({
                "@type":"getCallbackQueryAnswer", "chat_id":-12, "message_id":4718592,
                "payload":{"@type":"callbackQueryPayloadData","data":"AP8="}
            })
        );
    }

    #[test]
    fn copy_uses_payload_and_sensitive_actions_never_fall_back() {
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeCopyText","text":" 123 "})),
            Action::Copy(" 123 ".into())
        );
        // Password and login buttons get their own consent flows, never a plain callback or link.
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeCallbackWithPassword","data":"AP8="})),
            Action::CallbackPassword("AP8=".into())
        );
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeLoginUrl","url":"https://example.org","id":9})),
            Action::Login { url: "https://example.org".into(), id: 9 }
        );
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeLoginUrl","url":"https://example.org"})),
            Action::Unsupported
        );
    }

    #[test]
    fn specialised_buttons_map_to_their_actions() {
        assert_eq!(action(&json!({"@type":"inlineKeyboardButtonTypeBuy"})), Action::Buy);
        assert_eq!(action(&json!({"@type":"inlineKeyboardButtonTypeCallbackGame"})), Action::Game);
        let target = json!({"@type":"targetChatCurrent"});
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeSwitchInline","query":"cats","target_chat":target})),
            Action::SwitchInline { query: "cats".into(), target }
        );
        assert_eq!(
            password_callback(1, 2, "pw", "AP8=")["payload"],
            json!({"@type":"callbackQueryPayloadDataWithPassword","password":"pw","data":"AP8="})
        );
        assert_eq!(game_payload("tetris"), json!({"@type":"callbackQueryPayloadGame","game_short_name":"tetris"}));
    }

    #[test]
    fn login_needs_an_explicit_choice() {
        assert_eq!(
            login_info(&json!({"@type":"loginUrlInfoOpen","url":"https://a.test","skip_confirmation":true})),
            Login::Open { url: "https://a.test".into(), direct: true }
        );
        assert_eq!(login_info(&json!({"@type":"loginUrlInfoOpen","url":""})), Login::Invalid);
        assert_eq!(
            login_info(&json!({
                "@type":"loginUrlInfoRequestConfirmation","url":"https://a.test","domain":"a.test",
                "bot_user_id":5,"request_write_access":true
            })),
            Login::Confirm { url: "https://a.test".into(), domain: "a.test".into(), bot: 5, write: true }
        );
        assert_eq!(login_buttons(true).len(), 4);
        assert_eq!(login_choice(true, Some(0)), LoginChoice::LogIn { write: false });
        assert_eq!(login_choice(true, Some(1)), LoginChoice::LogIn { write: true });
        assert_eq!(login_choice(true, Some(2)), LoginChoice::Open);
        assert_eq!(login_choice(true, Some(3)), LoginChoice::Cancel);
        assert_eq!(login_choice(false, Some(1)), LoginChoice::Open);
        assert_eq!(login_choice(false, Some(2)), LoginChoice::Cancel);
        assert_eq!(login_choice(false, None), LoginChoice::Cancel);
        let request = login_url_request(-1, 2, 3, true);
        assert_eq!(request["@type"], "getLoginUrl");
        assert_eq!(request["button_id"], 3);
        assert_eq!(request["allow_write_access"], true);
    }

    #[test]
    fn web_app_buttons_open_only_https_mini_apps() {
        let web_app = |url: &str| action(&json!({"@type":"inlineKeyboardButtonTypeWebApp","url":url}));
        assert_eq!(web_app("https://app.example.org/?a=1"), Action::WebApp("https://app.example.org/?a=1".into()));
        for url in ["http://app.example.org", "javascript:alert(1)", "https://u@app.example.org", "tg://x"] {
            assert_eq!(web_app(url), Action::Unsupported);
        }
        // A plain URL button still goes through the browser prompt.
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeUrl","url":"https://example.org"})),
            Action::Link("https://example.org".into())
        );
    }

    #[test]
    fn only_web_links_can_reach_the_browser() {
        assert!(web_url("https://example.org/test").is_some());
        for raw in [
            "file:///tmp/x",
            "javascript:alert(1)",
            "https://trusted.org@evil.test",
            "tg://settings",
            "bad",
        ] {
            assert!(web_url(raw).is_none());
        }
    }
}
