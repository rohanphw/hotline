//! Private bot commands and TDLib's active chat reply keyboard.
use std::collections::HashMap;

use crate::theme::px;
use gpui::{AnyElement, Context, Div, PromptLevel, SharedString, Stateful, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{
    Hotline,
    bot_requests::{ChatRule, UsersRule, contact_content},
    convo::BottomBar,
    inline::https_url,
    widgets::*,
};
use crate::{
    store::{BotInfo, Chat, ChatKind},
    theme,
};

#[derive(Default)]
pub(super) struct Bots {
    menu: Option<u64>,
    dismissed: Option<(u64, SharedString)>,
    // A new keyboard message supersedes any manual choice for the previous one.
    visible: HashMap<i64, (i64, bool)>,
    placeholder: Option<(u64, String)>,
}

impl Bots {
    fn shown(&self, chat: i64, id: i64, markup: &Value) -> bool {
        self.visible
            .get(&chat)
            .filter(|(mid, _)| *mid == id)
            .map_or(markup["is_personal"] == true, |(_, shown)| *shown)
    }
}

fn command_prefix(text: &str) -> Option<&str> {
    let prefix = text.strip_prefix('/')?;
    prefix
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || c == b'_')
        .then_some(prefix)
}

fn button_text(button: &Value) -> Option<&str> {
    // Never interpret a request for a contact, location, etc. as plain text.
    if button["type"]["@type"] != "keyboardButtonTypeText" {
        return None;
    }
    button["text"].as_str().filter(|s| !s.trim().is_empty())
}

/// A key that asks for something (phone, location, people, a chat) and
/// goes through its own confirmation first.
fn request_key(button: &Value) -> bool {
    let kind = &button["type"];
    matches!(
        kind["@type"].as_str(),
        Some("keyboardButtonTypeRequestPhoneNumber" | "keyboardButtonTypeRequestLocation" | "keyboardButtonTypeRequestPoll")
    ) || UsersRule::parse(kind).is_some()
        || ChatRule::parse(kind).is_some()
}

fn keyboard_has(markup: &Value, button: &Value) -> bool {
    markup["rows"]
        .as_array()
        .is_some_and(|rows| rows.iter().filter_map(Value::as_array).flatten().any(|b| b == button))
}

struct BotTooltip(&'static str);

impl Render for BotTooltip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .px(px(10.))
            .py(px(5.))
            .text_size(px(12.))
            .text_color(theme::text())
            .child(self.0)
    }
}

fn control(id: &'static str, path: &'static str, label: &'static str, selected: bool) -> Stateful<Div> {
    icon_button(id, path, 40.)
        .when(selected, |button| button.bg(theme::accent_soft()))
        .tooltip(move |_, cx| cx.new(|_| BotTooltip(label)).into())
}

fn command_row(id: impl Into<gpui::ElementId>, title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .map(tab_button)
        .flex()
        .items_center()
        .gap(px(12.))
        .h(px(36.))
        .px(px(10.))
        .rounded(px(theme::RADIUS_MENU_ITEM))
        .cursor_pointer()
        .hover(|s| s.bg(theme::field()))
        .child(div().text_color(theme::accent()).child(title.into()))
        .child(div().truncate().text_color(theme::text_dim()).child(detail.into()))
}

impl Hotline {
    fn bot_info(&self, chat: &Chat) -> Option<&BotInfo> {
        let ChatKind::Private { user_id } = chat.kind else {
            return None;
        };
        self.store.users.get(&user_id).filter(|u| u.is_bot)?;
        self.store.bot_info.get(&user_id)
    }

    fn keyboard(&self) -> Option<&(i64, Value)> {
        let open = self.store.open.as_ref()?;
        if open.thread.is_some() || open.topic_list || self.editing.is_some() {
            return None;
        }
        self.store.reply_keyboards.get(&open.chat_id)
    }

    pub(super) fn sync_bot_placeholder(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.store.open.as_ref() else { return };
        let text = self.composer.read(cx).text();
        if !text.is_empty() || self.bots.menu != Some(open.epoch) {
            self.bots.menu = None;
        }
        if self
            .bots
            .dismissed
            .as_ref()
            .is_some_and(|(epoch, s)| *epoch != open.epoch || s != text)
        {
            self.bots.dismissed = None;
        }

        let hint = self.keyboard().and_then(|(id, markup)| {
            let active = match markup["@type"].as_str()? {
                "replyMarkupShowKeyboard" => self.bots.shown(open.chat_id, *id, markup),
                "replyMarkupForceReply" => self.reply_to == Some(*id),
                _ => false,
            };
            active
                .then(|| markup["input_field_placeholder"].as_str())
                .flatten()
                .filter(|s| !s.is_empty())
        });
        // Chat and thread navigation already install their own default placeholders.
        let previous = self.bots.placeholder.as_ref().filter(|(epoch, _)| *epoch == open.epoch);
        if previous.map(|(_, s)| s.as_str()) != hint {
            let value = hint.unwrap_or("Message").to_owned();
            self.composer.update(cx, |input, cx| input.set_placeholder(value, cx));
            self.bots.placeholder = hint.map(|s| (open.epoch, s.to_owned()));
        }
    }

    pub(super) fn render_bot_start(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let ChatKind::Private { user_id } = chat.kind else {
            return None;
        };
        let open = self.store.open.as_ref()?;
        if !self.store.users.get(&user_id)?.is_bot
            || !open.reached_top
            || !open.at_tail
            || !open.messages.is_empty()
            || chat.last.is_some()
            || !self.composer.read(cx).is_empty()
            || self.editing.is_some()
            || self.reply_to.is_some()
        {
            return None;
        }
        let id = chat.id;
        Some(
            div()
                .p(px(12.))
                .child(
                    primary_button("bot-start", "Start", false).on_click(cx.listener(move |this, _, _, cx| {
                        if this.bot_can_send(id) && this.store.open.as_ref().is_some_and(|o| o.messages.is_empty()) {
                            this.request_logged(
                                json!({"@type":"sendBotStartMessage", "bot_user_id":user_id, "chat_id":id, "parameter":""}),
                                cx,
                            );
                        }
                    })),
                )
                .into_any_element(),
        )
    }

    pub(super) fn bot_can_send(&self, id: i64) -> bool {
        self.editing.is_none()
            && self
                .store
                .open
                .as_ref()
                .is_some_and(|o| o.chat_id == id && o.thread.is_none() && !o.topic_list)
            && self
                .store
                .chats
                .get(&id)
                .is_some_and(|c| self.bottom_bar(c) == BottomBar::Composer)
    }

    /// The key is still on the chat's current keyboard and may be used.
    pub(super) fn bot_key_live(&self, id: i64, mid: i64, button: &Value) -> bool {
        self.bot_can_send(id) && self.keyboard().is_some_and(|(msg, markup)| *msg == mid && keyboard_has(markup, button))
    }

    /// A one-time keyboard hides once one of its keys did its job.
    pub(super) fn bot_key_used(&mut self, id: i64, mid: i64, cx: &mut Context<Self>) {
        if self
            .store
            .reply_keyboards
            .get(&id)
            .is_some_and(|(msg, markup)| *msg == mid && markup["one_time"] == true)
        {
            self.bots.visible.insert(id, (mid, false));
            cx.notify();
        }
    }

    /// Sends what a request key asked for, answering its keyboard message.
    pub(super) fn send_bot_key(&mut self, id: i64, mid: i64, content: Value, cx: &mut Context<Self>) {
        let Some(kind) = self.store.chats.get(&id).map(|c| c.kind) else { return };
        let Some((_, markup)) = self.keyboard().filter(|(msg, _)| *msg == mid) else { return };
        let request = keyboard_send(id, kind, mid, markup, content);
        self.bot_key_used(id, mid, cx);
        self.request_logged(request, cx);
        self.scroll_to_bottom(cx);
        cx.notify();
    }

    fn bot_request_key(&mut self, id: i64, mid: i64, button: &Value, window: &mut Window, cx: &mut Context<Self>) {
        let kind = &button["type"];
        match kind["@type"].as_str() {
            Some("keyboardButtonTypeRequestPhoneNumber") => self.share_phone(id, mid, button.clone(), window, cx),
            Some("keyboardButtonTypeRequestLocation") => self.request_bot_location(id, mid, button.clone(), cx),
            // The user writes and sends the poll in the composer, which is consent enough.
            // It answers the keyboard like any other key, as the kind the bot asked for.
            Some("keyboardButtonTypeRequestPoll") => {
                let Some(chat_kind) = self.store.chats.get(&id).map(|c| c.kind) else { return };
                let Some((_, markup)) = self.keyboard().filter(|(msg, _)| *msg == mid) else { return };
                let base = keyboard_send(id, chat_kind, mid, markup, Value::Null);
                self.polls_open_for_bot_key(id, mid, button.clone(), base, window, cx);
            }
            _ => {
                if let Some(rule) = UsersRule::parse(kind) {
                    self.request_bot_users(id, mid, button.clone(), rule, cx);
                } else if let Some(rule) = ChatRule::parse(kind) {
                    self.request_bot_chat(id, mid, button.clone(), rule, cx);
                } else {
                    self.show_notice("This keyboard action is unavailable in Hotline.", cx);
                }
            }
        }
    }

    /// Our own contact card, only after the user agrees to this one share.
    fn share_phone(&mut self, id: i64, mid: i64, button: Value, window: &mut Window, cx: &mut Context<Self>) {
        let Some(epoch) = self.store.open.as_ref().filter(|o| o.chat_id == id).map(|o| o.epoch) else {
            return;
        };
        if !self.bot_foreground() {
            return;
        }
        let Some(phone) = self
            .store
            .users
            .get(&self.store.me)
            .map(|u| u.phone.to_string())
            .filter(|p| !p.is_empty())
        else {
            self.show_notice("Your phone number isn’t available yet.", cx);
            return;
        };
        let shown = if phone.starts_with('+') { phone } else { format!("+{phone}") };
        let detail = format!("{} will receive your name and phone number {shown}.", self.bot_label(id, mid));
        let confirm = window.prompt(PromptLevel::Info, "Share your phone number?", Some(detail.as_str()), &["Share", "Cancel"], cx);
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            if confirm.await != Ok(0) {
                return;
            }
            this.update(cx, |this, cx| {
                // Consent was for this account, chat window and key, with Hotline in front.
                if !this.bot_still(&td, id, epoch) || !this.bot_key_live(id, mid, &button) {
                    return;
                }
                let Some(content) = this.store.users.get(&this.store.me).map(|me| contact_content(this.store.me, me)) else {
                    return;
                };
                this.send_bot_key(id, mid, content, cx);
            })
            .ok();
        })
        .detach();
    }

    fn bot_commands<'a>(&'a self, cx: &'a Context<Self>) -> Option<(&'a BotInfo, &'a str)> {
        let open = self.store.open.as_ref()?;
        let info = self.bot_info(self.store.chats.get(&open.chat_id)?)?;
        if self.editing.is_some() || self.bots.dismissed.is_some() {
            return None;
        }
        let text = self.composer.read(cx).text();
        let prefix = if self.bots.menu == Some(open.epoch) {
            ""
        } else {
            command_prefix(text)?
        };
        Some((info, prefix))
    }

    pub(super) fn dismiss_bot_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((info, prefix)) = self.bot_commands(cx) else {
            return false;
        };
        if self.bots.menu.is_none() && !info.commands.iter().any(|(name, _)| name.starts_with(prefix)) {
            return false;
        }
        self.bots.menu = None;
        self.bots.dismissed = self
            .store
            .open
            .as_ref()
            .map(|o| (o.epoch, self.composer.read(cx).text().clone()));
        cx.notify();
        true
    }

    pub(super) fn bot_complete(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((info, prefix)) = self.bot_commands(cx) else {
            return false;
        };
        let Some((name, _)) = info.commands.iter().find(|(name, _)| name.starts_with(prefix)) else {
            return false;
        };
        let completed = format!("/{name} ");
        self.composer.update(cx, |input, cx| input.set_text(completed, cx));
        self.bots.menu = None;
        cx.notify();
        true
    }

    pub(super) fn bot_controls(&self, chat: &Chat, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut controls = Vec::new();
        if self.editing.is_some() {
            return controls;
        }
        let id = chat.id;
        let menu_open = self.bots.menu.is_some();
        if self
            .bot_info(chat)
            .is_some_and(|i| !i.commands.is_empty() || i.menu.as_ref().is_some_and(|(_, url)| https_url(url)))
            && self.composer.read(cx).is_empty()
        {
            controls.push(
                control(
                    "bot-menu",
                    if menu_open { ic::CLOSE } else { "icons/bot-menu.svg" },
                    if menu_open { "Close bot menu" } else { "Open bot menu" },
                    menu_open,
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    let Some(open) = this.store.open.as_ref().filter(|o| o.chat_id == id) else {
                        return;
                    };
                    this.bots.menu = (this.bots.menu != Some(open.epoch)).then_some(open.epoch);
                    this.bots.dismissed = None;
                    this.focus_composer(window, cx);
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        if let Some(&(mid, ref markup)) = self.keyboard() {
            let force = markup["@type"] == "replyMarkupForceReply";
            let shown = !force && !menu_open && self.bots.shown(id, mid, markup);
            if !force || self.reply_to != Some(mid) {
                controls.push(
                    control(
                        "bot-keyboard",
                        if force { ic::REPLY } else { "icons/keyboard.svg" },
                        if force {
                            "Reply to bot"
                        } else if shown {
                            "Hide bot keyboard"
                        } else {
                            "Show bot keyboard"
                        },
                        shown,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.bot_can_send(id) || !this.keyboard().is_some_and(|(msg, _)| *msg == mid) {
                            return;
                        }
                        if force {
                            this.start_reply(mid, window, cx);
                        } else {
                            this.bots.visible.insert(id, (mid, !shown));
                            this.bots.menu = None;
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
                );
            }
        }
        controls
    }

    pub(super) fn render_bot_commands(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (info, prefix) = self.bot_commands(cx)?;
        let id = chat.id;
        let mut rows = Vec::new();
        if let Some((label, url)) = info
            .menu
            .as_ref()
            .filter(|(_, url)| self.bots.menu.is_some() && https_url(url))
        {
            let url = url.clone();
            rows.push(
                command_row("bot-web", label.clone(), "Open app")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.bot_can_send(id) {
                            this.bots.menu = None;
                            match this.mini_app_bot(id) {
                                Some(bot) => this.open_mini_app(super::mini_app::Launch::menu(id, bot, url.clone()), window, cx),
                                None => this.bot_link(&url, window, cx),
                            }
                            cx.notify();
                        }
                    }))
                    .into_any_element(),
            );
        }
        for (ix, (name, description)) in info
            .commands
            .iter()
            .enumerate()
            .filter(|(_, (name, _))| name.starts_with(prefix))
        {
            let command = format!("/{name}");
            rows.push(
                command_row(("bot-command", ix), command.clone(), description.clone())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.bot_can_send(id)
                            || !this
                                .bot_commands(cx)
                                .is_some_and(|(_, prefix)| command[1..].starts_with(prefix))
                        {
                            return;
                        }
                        this.bots.menu = None;
                        this.composer.update(cx, |input, cx| input.set_text(command.clone(), cx));
                        this.send_composed(None, cx);
                    }))
                    .into_any_element(),
            );
        }
        (!rows.is_empty()).then(|| {
            div()
                .id("bot-commands")
                .max_h(px(180.))
                .overflow_y_scroll()
                .p(px(4.))
                .mb(px(8.))
                .text_size(px(14.))
                .rounded(px(theme::RADIUS_MENU))
                .bg(theme::raised())
                .children(rows)
                .into_any_element()
        })
    }

    pub(super) fn render_bot_keyboard(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let &(mid, ref markup) = self.keyboard()?;
        let id = chat.id;
        if !self.bots.shown(id, mid, markup) || self.bots.menu.is_some() {
            return None;
        }
        let rows = markup["rows"].as_array()?.iter().enumerate().map(|(r, row)| {
            let keys = row.as_array().into_iter().flatten().enumerate().map(|(c, button)| {
                let button = button.clone();
                let web = button["type"]["@type"] == "keyboardButtonTypeWebApp"
                    && button["type"]["url"].as_str().is_some_and(https_url);
                div()
                    .id(("bot-key", c))
                    .map(tab_button)
                    .flex_1()
                    .min_w_0()
                    .px(px(6.))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(theme::RADIUS_INSET))
                    .bg(theme::field())
                    .cursor_pointer()
                    .when(!web && button_text(&button).is_none() && !request_key(&button), |key| {
                        key.text_color(theme::text_faint())
                    })
                    .hover(|s| s.bg(theme::raised()))
                    .child(div().truncate().child(button["text"].as_str().unwrap_or_default().to_owned()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !this.bot_can_send(id) {
                            return;
                        }
                        let Some((_, current)) = this.keyboard().filter(|(msg, _)| *msg == mid) else {
                            return;
                        };
                        if current["rows"][r][c] != button {
                            return;
                        }
                        if web {
                            let url = button["type"]["url"].as_str().unwrap_or_default().to_owned();
                            // Telegram offers these in private chats with the bot only.
                            match this.mini_app_bot(id) {
                                Some(bot) => {
                                    let text = button["text"].as_str().unwrap_or_default().to_owned();
                                    this.open_mini_app(super::mini_app::Launch::keyboard(id, bot, url, text), window, cx);
                                }
                                None => this.bot_link(&url, window, cx),
                            }
                            return;
                        }
                        let Some(text) = button_text(&button) else {
                            this.bot_request_key(id, mid, &button, window, cx);
                            return;
                        };
                        let request = keyboard_request(id, this.store.chats[&id].kind, mid, current, text);
                        if current["one_time"] == true {
                            this.bots.visible.insert(id, (mid, false));
                        }
                        this.request_logged(request, cx);
                        this.scroll_to_bottom(cx);
                        cx.notify();
                    }))
            });
            div().id(("bot-row", r)).flex().gap(px(6.)).pt(px(6.)).children(keys)
        });
        Some(
            div()
                .id("bot-keys")
                .max_h(px(170.))
                .overflow_y_scroll()
                .text_size(px(14.))
                .children(rows)
                .into_any_element(),
        )
    }
}

fn keyboard_request(id: i64, kind: ChatKind, mid: i64, markup: &Value, text: &str) -> Value {
    let content = json!({
        "@type": "inputMessageText", "text": {"@type": "formattedText", "text": text, "entities": []}
    });
    keyboard_send(id, kind, mid, markup, content)
}

fn keyboard_send(id: i64, kind: ChatKind, mid: i64, markup: &Value, content: Value) -> Value {
    let mut request = json!({"@type": "sendMessage", "chat_id": id, "input_message_content": content});
    if markup["force_reply"] == true || matches!(kind, ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. }) {
        request["reply_to"] = json!({"@type": "inputMessageReplyToMessage", "message_id": mid});
    }
    request
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suggestions_only_replace_a_single_slash_command() {
        assert_eq!(command_prefix("/"), Some(""));
        assert_eq!(command_prefix("/start_2"), Some("start_2"));
        for other in ["", "a /cmd", "/start arg", "/cmd@other", "/cmd\n", "//"] {
            assert_eq!(command_prefix(other), None);
        }
    }

    #[test]
    fn keyboard_visibility_is_per_chat_and_message() {
        let mut bots = Bots::default();
        let personal = json!({"is_personal":true});
        assert!(bots.shown(1, 42, &personal));
        assert!(!bots.shown(1, 42, &json!({"is_personal":false})));
        bots.visible.insert(1, (42, false));
        assert!(!bots.shown(1, 42, &personal));
        assert!(bots.shown(1, 43, &personal));
        assert!(bots.shown(2, 42, &personal));
    }

    #[test]
    fn only_plain_keyboard_buttons_send_text() {
        for kind in [
            "keyboardButtonTypeRequestPhoneNumber",
            "keyboardButtonTypeRequestLocation",
            "keyboardButtonTypeWebApp",
            "unknown",
        ] {
            assert_eq!(button_text(&json!({"text":"Share","type":{"@type":kind}})), None);
        }
        assert_eq!(
            button_text(&json!({"text":"**1**","type":{"@type":"keyboardButtonTypeText"}})),
            Some("**1**")
        );
    }

    #[test]
    fn keyboard_request_targets_the_active_chat_and_keeps_literal_text() {
        let kind = ChatKind::Private { user_id: 7 };
        let send = keyboard_request(7, kind, 42, &json!({}), "**1**");
        assert_eq!(send["chat_id"], 7);
        assert_eq!(send["input_message_content"]["text"]["text"], "**1**");
        assert!(send["reply_to"].is_null());
        let forced = keyboard_request(7, kind, 42, &json!({"force_reply": true}), "Yes");
        assert_eq!(forced["reply_to"]["message_id"], 42);
        let group = keyboard_request(-8, ChatKind::BasicGroup { id: 8 }, 21, &json!({}), "Yes");
        assert_eq!(group["chat_id"], -8);
        assert_eq!(group["reply_to"]["message_id"], 21);
    }

    #[test]
    fn request_keys_need_their_own_consent_and_reply_like_text() {
        for kind in [
            json!({"@type":"keyboardButtonTypeRequestPhoneNumber"}),
            json!({"@type":"keyboardButtonTypeRequestLocation"}),
            json!({"@type":"keyboardButtonTypeRequestPoll","force_regular":false,"force_quiz":false}),
            json!({"@type":"keyboardButtonTypeRequestUsers","id":1,"max_quantity":1}),
            json!({"@type":"keyboardButtonTypeRequestChat","id":2,"chat_is_channel":false}),
        ] {
            let button = json!({"text":"Share","type":kind});
            assert!(request_key(&button));
            assert_eq!(button_text(&button), None);
        }
        for kind in ["keyboardButtonTypeRequestManagedBot", "keyboardButtonTypeWebApp", "keyboardButtonTypeText"] {
            assert!(!request_key(&json!({"text":"x","type":{"@type":kind}})));
        }
        let content = json!({"@type":"inputMessageLocation"});
        let group = keyboard_send(-8, ChatKind::Supergroup { id: 8 }, 21, &json!({}), content.clone());
        assert_eq!(group["input_message_content"], content);
        assert_eq!(group["reply_to"]["message_id"], 21);
        assert!(keyboard_send(7, ChatKind::Private { user_id: 7 }, 21, &json!({}), content)["reply_to"].is_null());
    }

    #[test]
    fn keys_are_matched_on_the_current_keyboard() {
        let button = json!({"text":"Where","type":{"@type":"keyboardButtonTypeRequestLocation"}});
        let markup = json!({"rows":[[{"text":"a","type":{"@type":"keyboardButtonTypeText"}}],[button.clone()]]});
        assert!(keyboard_has(&markup, &button));
        assert!(!keyboard_has(&json!({"rows":[]}), &button));
    }

    #[test]
    fn web_menu_requires_https() {
        assert!(https_url("https://example.org/app?x=1"));
        for url in [
            "tg://resolve",
            "file:///etc",
            "http://example.org",
            "https://example.org@other",
            "javascript:alert(1)",
        ] {
            assert!(!https_url(url));
        }
    }
}
