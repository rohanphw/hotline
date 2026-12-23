//! Inline Telegram bot keyboards attached to individual messages.

use crate::theme::px;
use gpui::{ClipboardItem, Context, Div, FontWeight, PromptLevel, Window, div, http_client::Url, prelude::*};
use serde_json::{Value, json};

use super::{
    Hotline,
    convo::logic::parse_link,
    widgets::{ic, icon},
};
use crate::{store::Sender, theme};

#[derive(Debug, PartialEq)]
enum Action {
    Callback(String),
    Link(String),
    Copy(String),
    User(i64),
    Unsupported,
}

fn action(kind: &Value) -> Action {
    match kind["@type"].as_str() {
        Some("inlineKeyboardButtonTypeCallback") => kind["data"].as_str().map(|s| Action::Callback(s.into())),
        Some("inlineKeyboardButtonTypeWebApp") => kind["url"].as_str().filter(|s| https_url(s)).map(|s| Action::Link(s.into())),
        Some("inlineKeyboardButtonTypeUrl") => kind["url"].as_str().map(|s| Action::Link(s.into())),
        Some("inlineKeyboardButtonTypeCopyText") => kind["text"].as_str().map(|s| Action::Copy(s.into())),
        Some("inlineKeyboardButtonTypeUser") => kind["user_id"].as_i64().filter(|id| *id > 0).map(Action::User),
        _ => None,
    }
    .unwrap_or(Action::Unsupported)
}

fn callback(chat: i64, message: i64, data: &str) -> Value {
    // TDLib's bytes are already base64 in JSON.
    json!({
        "@type": "getCallbackQueryAnswer", "chat_id": chat, "message_id": message,
        "payload": {"@type": "callbackQueryPayloadData", "data": data}
    })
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
                    Action::Link(_) => Some(ic::LINK),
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
                            Action::Callback(data) => this.bot_callback(chat, message, data, window, cx),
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
        cx.spawn(async move |this, cx| {
            if confirm.await == Ok(0) {
                this.update(cx, |_, cx| cx.open_url(url.as_str())).ok();
            }
        })
        .detach();
    }

    fn bot_callback(&mut self, chat: i64, message: i64, data: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.store.open.as_ref().filter(|o| o.chat_id == chat) else {
            return;
        };
        let epoch = open.epoch;
        let handle = window.window_handle();
        let td = self.store.td.clone();
        let response = td.request(callback(chat, message, data));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.store.window_is(chat, epoch) {
                            return;
                        }
                        let answer = match result {
                            Ok(value) => value,
                            Err(error) => return this.show_notice(error.to_string(), cx),
                        };
                        let text = answer["text"].as_str().unwrap_or_default();
                        if !text.is_empty() && answer["show_alert"] == true {
                            let _alert = window.prompt(PromptLevel::Info, "Bot response", Some(text), &["OK"], cx);
                        } else if !text.is_empty() {
                            this.show_notice(text.to_owned(), cx);
                        }
                        if let Some(url) = answer["url"].as_str().filter(|s| !s.is_empty()) {
                            this.bot_link(url, window, cx);
                        }
                    })
                    .ok();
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
            callback(-12, 4718592, &data),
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
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeCallbackWithPassword","data":"AP8="})),
            Action::Unsupported
        );
        assert_eq!(
            action(&json!({"@type":"inlineKeyboardButtonTypeLoginUrl","url":"https://example.org"})),
            Action::Unsupported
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
