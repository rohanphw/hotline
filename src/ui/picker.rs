//! Sticker, GIF, emoji and effect picker: a panel that opens above the composer.
//!
//! Stickers come from the recently used ones and the installed sets; GIFs
//! from the saved ones, or from Telegram's GIF search. Animated stickers and
//! GIFs are shown as still pictures here.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

use crate::theme::px;
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, ObjectFit, SharedString, Subscription, Window, div, img,
    prelude::*,
};
use serde_json::{Value, json};

use super::{Hotline, motion, stickers, widgets::*};
use crate::{
    input::{InputEvent, TextInput},
    store::{Animated, ChatKind, Store},
    theme,
};

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

/// A thumbnail GPUI can decode, as a file id; 0 if there is none.
fn still(store: &mut Store, thumbnail: &Value) -> i32 {
    let raster = matches!(
        st(&thumbnail["format"]["@type"]),
        "thumbnailFormatJpeg" | "thumbnailFormatPng" | "thumbnailFormatWebp" | "thumbnailFormatGif"
    );
    if raster { store.register_file(&thumbnail["file"]) } else { 0 }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Sticker {
    /// The sticker itself, to send.
    pub file: i32,
    pub custom_id: i64,
    /// What to draw: the sticker if it is a still image, else its thumbnail.
    pub image: i32,
    pub emoji: SharedString,
    pub width: i32,
    pub height: i32,
    /// The moving form, for TGS and WebM stickers.
    pub animated: Option<Animated>,
}

pub fn parse_sticker(store: &mut Store, v: &Value) -> Sticker {
    let file = store.register_file(&v["sticker"]);
    let image = if st(&v["format"]["@type"]) == "stickerFormatWebp" { file } else { still(store, &v["thumbnail"]) };
    Sticker {
        custom_id: int(&v["full_type"]["custom_emoji_id"]),
        file,
        image,
        emoji: st(&v["emoji"]).to_string().into(),
        width: int(&v["width"]) as i32,
        height: int(&v["height"]) as i32,
        animated: store.animated_sticker(v),
    }
}

pub fn parse_stickers(store: &mut Store, v: &Value) -> Vec<Sticker> {
    v["stickers"].as_array().into_iter().flatten().map(|s| parse_sticker(store, s)).filter(|s| s.file != 0).collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Set {
    /// 64-bit id, kept in TDLib's string form.
    pub id: String,
    pub title: SharedString,
    /// The first sticker stands for the set in the strip.
    pub cover: Option<Sticker>,
}

pub fn parse_sets(store: &mut Store, v: &Value) -> Vec<Set> {
    v["sets"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|set| Set {
            id: match &set["id"] {
                Value::String(id) => id.clone(),
                other => int(other).to_string(),
            },
            title: st(&set["title"]).to_string().into(),
            cover: set["covers"].as_array().and_then(|covers| covers.first()).map(|cover| parse_sticker(store, cover)),
        })
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Gif {
    pub file: i32,
    pub thumb: i32,
    pub width: i32,
    pub height: i32,
    pub duration: i32,
    /// Size of the file in bytes (0 if unknown).
    pub size: i64,
    /// For a search result: the query and result ids it is sent by.
    pub result: Option<(String, String)>,
}

pub fn parse_gif(store: &mut Store, v: &Value) -> Gif {
    Gif {
        file: store.register_file(&v["animation"]),
        thumb: still(store, &v["thumbnail"]),
        width: int(&v["width"]) as i32,
        height: int(&v["height"]) as i32,
        duration: int(&v["duration"]) as i32,
        size: int(&v["animation"]["size"]).max(int(&v["animation"]["expected_size"])),
        result: None,
    }
}

pub fn parse_saved_gifs(store: &mut Store, v: &Value) -> Vec<Gif> {
    v["animations"].as_array().into_iter().flatten().map(|a| parse_gif(store, a)).filter(|g| g.file != 0).collect()
}

/// GIFs among the results of an inline query to the GIF search bot.
pub fn parse_gif_results(store: &mut Store, v: &Value) -> Vec<Gif> {
    let query = match &v["inline_query_id"] {
        Value::String(id) => id.clone(),
        other => int(other).to_string(),
    };
    v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| st(&r["@type"]) == "inlineQueryResultAnimation")
        .map(|r| Gif { result: Some((query.clone(), st(&r["id"]).to_string())), ..parse_gif(store, &r["animation"]) })
        .collect()
}

pub fn sticker_content(sticker: &Sticker) -> Value {
    json!({
        "@type": "inputMessageSticker",
        "sticker": {
            "@type": "inputSticker",
            "sticker": {"@type": "inputFileId", "id": sticker.file},
            "width": sticker.width, "height": sticker.height,
        },
        "emoji": sticker.emoji.to_string(),
    })
}

pub fn gif_content(gif: &Gif) -> Value {
    json!({
        "@type": "inputMessageAnimation",
        "animation": {
            "@type": "inputAnimation",
            "animation": {"@type": "inputFileId", "id": gif.file},
            "added_sticker_file_ids": [],
            "duration": gif.duration, "width": gif.width, "height": gif.height,
        },
        "caption": {"@type": "formattedText", "text": ""},
    })
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Stickers,
    Gifs,
    Emoji,
    Effects,
}

pub(super) fn effect_options(id: i64) -> Value {
    json!({"@type": "messageSendOptions", "effect_id": id.to_string()})
}

fn emoji_request(chat_id: i64, query: &str) -> Value {
    json!({"@type": "getStickers", "sticker_type": {"@type": "stickerTypeCustomEmoji"},
        "query": query, "limit": 60, "chat_id": chat_id})
}

pub struct State {
    /// The chat the picker is open for, if it is open.
    open_for: Option<i64>,
    tab: Tab,
    search: Entity<TextInput>,
    loaded: bool,
    recent: Vec<Sticker>,
    sets: Vec<Set>,
    /// The set being shown; `None` is the recently used stickers.
    set: Option<String>,
    set_stickers: HashMap<String, Vec<Sticker>>,
    found_stickers: Option<Vec<Sticker>>,
    saved_gifs: Vec<Gif>,
    found_gifs: Option<Vec<Gif>>,
    /// Telegram's GIF search bot, once looked up.
    gif_bot: Option<i64>,
    searching: bool,
    seq: u64,
    opened_seq: u64,
    /// When it last closed: a click on the button that closed it by landing
    /// outside the panel must not open it straight back up.
    closed_at: Option<Instant>,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search"));
        let subscriptions = vec![cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.picker_search(cx),
            InputEvent::Escape => this.dismiss(window, cx),
            _ => {}
        })];
        State {
            open_for: None,
            tab: Tab::Stickers,
            search,
            loaded: false,
            recent: Vec::new(),
            sets: Vec::new(),
            set: None,
            set_stickers: HashMap::new(),
            found_stickers: None,
            saved_gifs: Vec::new(),
            found_gifs: None,
            gif_bot: None,
            searching: false,
            seq: 0,
            opened_seq: 0,
            closed_at: None,
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything that belongs to the signed-in account.
    pub fn reset(&mut self) {
        self.open_for = None;
        self.loaded = false;
        self.recent.clear();
        self.sets.clear();
        self.set = None;
        self.set_stickers.clear();
        self.found_stickers = None;
        self.saved_gifs.clear();
        self.found_gifs = None;
        self.gif_bot = None;
        self.searching = false;
        self.seq += 1;
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

impl Hotline {
    fn picker_chat(&self) -> Option<i64> {
        let open = self.store.open.as_ref()?;
        (self.picker.open_for == Some(open.chat_id)).then_some(open.chat_id)
    }

    pub(super) fn picker_is_open(&self) -> bool {
        self.picker_chat().is_some()
    }

    pub(super) fn toggle_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.close_picker(window, cx) {
            return;
        }
        if self.picker.closed_at.is_some_and(|at| at.elapsed() < Duration::from_millis(300)) {
            return;
        }
        let Some(chat_id) = self.store.open.as_ref().map(|o| o.chat_id) else { return };
        self.keyboard.popup_return = window.focused(cx);
        window.focus(&self.picker.search.focus_handle(cx), cx);
        self.picker.open_for = Some(chat_id);
        self.picker.opened_seq += 1;
        self.picker.found_stickers = None;
        self.picker.found_gifs = None;
        self.picker.search.update(cx, |input, cx| input.clear(cx));
        self.load_sticker_picker(cx);
        self.load_picker_tab(cx);
        cx.notify();
    }

    /// Close the picker and restore focus to the control that opened it.
    pub(super) fn close_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.picker.open_for.take().is_none() {
            return false;
        }
        self.picker.seq += 1;
        self.picker.searching = false;
        self.picker.closed_at = Some(Instant::now());
        self.restore_popup_focus(window, cx);
        cx.notify();
        true
    }

    fn picker_request(
        &mut self,
        request: Value,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Result<Value, crate::td::TdError>, &mut Context<Self>) + 'static,
    ) {
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                apply(this, result, cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fetch recent stickers, installed sets and saved GIFs. Recent ones are
    /// refreshed every time the picker opens: sending a sticker reorders them.
    fn load_sticker_picker(&mut self, cx: &mut Context<Self>) {
        self.picker_request(json!({"@type": "getRecentStickers", "is_attached": false}), cx, |this, result, _| {
            if let Ok(found) = result {
                this.picker.recent = parse_stickers(&mut this.store, &found);
            }
        });
        self.picker_request(json!({"@type": "getSavedAnimations"}), cx, |this, result, _| {
            if let Ok(found) = result {
                this.picker.saved_gifs = parse_saved_gifs(&mut this.store, &found);
            }
        });
        if self.picker.loaded {
            return;
        }
        let request = json!({"@type": "getInstalledStickerSets", "sticker_type": {"@type": "stickerTypeRegular"}});
        self.picker_request(request, cx, |this, result, cx| {
            if let Ok(found) = result {
                this.picker.sets = parse_sets(&mut this.store, &found);
                this.picker.loaded = true;
                // Nothing used recently: start on the first set instead.
                if this.picker.tab == Tab::Stickers && this.picker.recent.is_empty() && this.picker.set.is_none() {
                    if let Some(first) = this.picker.sets.first().map(|set| set.id.clone()) {
                        this.select_picker_set(Some(first), cx);
                    }
                }
            }
        });
    }

    fn select_picker_set(&mut self, set: Option<String>, cx: &mut Context<Self>) {
        self.picker.set = set.clone();
        self.picker.found_stickers = None;
        cx.notify();
        let Some(id) = set else { return };
        if self.picker.set_stickers.contains_key(&id) {
            return;
        }
        self.picker_request(json!({"@type": "getStickerSet", "set_id": id}), cx, move |this, result, cx| match result {
            Ok(found) => {
                let stickers = parse_stickers(&mut this.store, &found);
                this.picker.set_stickers.insert(id, stickers);
            }
            Err(error) => this.show_notice(error.to_string(), cx),
        });
    }

    fn select_picker_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if self.picker.tab != tab {
            self.picker.tab = tab;
            self.load_picker_tab(cx);
        }
    }

    fn load_picker_tab(&mut self, cx: &mut Context<Self>) {
        if self.picker.tab == Tab::Effects && self.effect_hint(cx).is_none() {
            for id in self.store.available_effects.clone() {
                if !self.store.effects.contains_key(&id) {
                    self.picker_request(stickers::effect_request(id), cx, |this, result, _| {
                        if let Ok(effect) = result {
                            this.store.note_effect(&effect);
                        }
                    });
                }
            }
        }
        self.picker_search(cx);
    }

    fn picker_search(&mut self, cx: &mut Context<Self>) {
        let Some(chat_id) = self.picker_chat() else { return };
        let query = self.picker.search.read(cx).text().trim().to_string();
        self.picker.seq += 1;
        let seq = self.picker.seq;
        self.picker.searching = !query.is_empty();
        cx.notify();
        self.picker.found_stickers = None;
        if self.picker.tab == Tab::Effects {
            self.picker.searching = false;
            return;
        }
        if query.is_empty() && self.picker.tab != Tab::Emoji {
            self.picker.found_gifs = None;
            return;
        }
        match self.picker.tab {
            Tab::Effects => unreachable!(),
            Tab::Stickers | Tab::Emoji => {
                self.picker.searching = true;
                let request = if self.picker.tab == Tab::Emoji {
                    emoji_request(chat_id, if query.is_empty() { "✨" } else { &query })
                } else {
                    json!({
                        "@type": "getStickers", "sticker_type": {"@type": "stickerTypeRegular"},
                        "query": query, "limit": 60, "chat_id": chat_id,
                    })
                };
                self.picker_request(request, cx, move |this, result, _| {
                    if this.picker.seq != seq {
                        return;
                    }
                    this.picker.searching = false;
                    this.picker.found_stickers = Some(result.map(|found| parse_stickers(&mut this.store, &found)).unwrap_or_default());
                });
            }
            Tab::Gifs => self.search_gifs(chat_id, query, seq, cx),
        }
    }

    /// GIF search goes through Telegram's GIF bot as an inline query.
    fn search_gifs(&mut self, chat_id: i64, query: String, seq: u64, cx: &mut Context<Self>) {
        let failed = move |this: &mut Self, cx: &mut Context<Self>| {
            if this.picker.seq == seq {
                this.picker.searching = false;
                this.picker.found_gifs = Some(Vec::new());
                this.show_notice("GIF search isn't available right now.", cx);
            }
        };
        let Some(bot) = self.picker.gif_bot else {
            // Look the bot up once, then run the search again.
            let td = self.store.td.clone();
            cx.spawn(async move |this, cx| {
                let name = td.request(json!({"@type": "getOption", "name": "animation_search_bot_username"})).await;
                let name = name.ok().and_then(|v| v["value"].as_str().map(str::to_string)).unwrap_or_else(|| "gif".into());
                let chat = td.request(json!({"@type": "searchPublicChat", "username": name})).await;
                this.update(cx, |this, cx| {
                    match chat.ok().and_then(|chat| chat["type"]["user_id"].as_i64()) {
                        Some(bot) => {
                            this.picker.gif_bot = Some(bot);
                            if this.picker.seq == seq {
                                this.search_gifs(chat_id, query, seq, cx);
                            }
                        }
                        None => failed(this, cx),
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
            return;
        };
        let request = json!({
            "@type": "getInlineQueryResults", "bot_user_id": bot, "chat_id": chat_id, "query": query, "offset": "",
        });
        self.picker_request(request, cx, move |this, result, cx| {
            if this.picker.seq != seq {
                return;
            }
            match result {
                Ok(found) => {
                    this.picker.searching = false;
                    this.picker.found_gifs = Some(parse_gif_results(&mut this.store, &found));
                }
                Err(_) => failed(this, cx),
            }
        });
    }

    /// Send into the open conversation, as a reply if one is being written.
    fn picker_send(&mut self, mut request: Value, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(reply) = self.reply_to.take() {
            request["reply_to"] = super::reply_target(reply, self.reply_quote.take().as_ref());
        }
        self.convo_decorate_send(&mut request);
        self.request_logged(request, cx);
        self.close_picker(window, cx);
        self.scroll_to_bottom(cx);
    }

    pub(super) fn premium(&self) -> bool {
        self.store.users.get(&self.store.me).is_some_and(|user| user.premium)
    }

    pub(super) fn reaction_stickers(&mut self, chat_id: i64, message_id: i64, cx: &mut Context<Self>) {
        let Some(open) = self.store.open.as_ref() else { return };
        if open.chat_id != chat_id || !(self.demo || self.premium()) {
            return;
        }
        let (td, epoch) = (self.store.td.clone(), open.epoch);
        self.picker_request(emoji_request(chat_id, ""), cx, move |this, result, cx| {
            let Ok(found) = result else { return };
            if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.store.window_is(chat_id, epoch) {
                return;
            }
            this.store.note_custom_emoji(&found);
            let ids = found["stickers"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| int(&s["full_type"]["custom_emoji_id"]))
                .filter(|&id| id != 0)
                .collect();
            this.add_reaction_stickers(chat_id, message_id, ids, cx);
        });
    }

    fn effect_hint(&self, cx: &Context<Self>) -> Option<&'static str> {
        let chat = self.picker_chat().and_then(|id| self.store.chats.get(&id));
        if !matches!(chat.map(|c| c.kind), Some(ChatKind::Private { user_id }) if user_id != self.store.me) {
            Some("Effects are available in private chats")
        } else if self.editing.is_some() {
            Some("Effects are available for new messages")
        } else if self.composer.read(cx).text().trim().is_empty() {
            Some("Type a message first, then choose an effect")
        } else {
            None
        }
    }

    fn send_sticker(&mut self, sticker: Sticker, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.picker_chat() else { return };
        if self.picker.tab == Tab::Emoji {
            if sticker.custom_id != 0 && !sticker.emoji.is_empty() && (self.premium() || self.demo || chat_id == self.store.me) {
                self.composer.update(cx, |input, cx| input.insert_custom_emoji(&sticker.emoji, sticker.custom_id, cx));
                self.close_picker(window, cx);
                self.focus_composer(window, cx);
            }
            return;
        }
        let request = json!({"@type": "sendMessage", "chat_id": chat_id, "input_message_content": sticker_content(&sticker)});
        self.picker_send(request, window, cx);
    }

    fn send_gif(&mut self, gif: Gif, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.picker_chat() else { return };
        let request = match &gif.result {
            Some((query, result)) => json!({
                "@type": "sendInlineQueryResultMessage", "chat_id": chat_id,
                "query_id": query, "result_id": result, "hide_via_bot": true,
            }),
            None => json!({"@type": "sendMessage", "chat_id": chat_id, "input_message_content": gif_content(&gif)}),
        };
        self.picker_send(request, window, cx);
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

const PANEL_W: f32 = 372.;
const PANEL_H: f32 = 400.;
const CELL: f32 = 68.;

impl Hotline {
    /// The button that opens the picker; sits inside the message field.
    pub(super) fn picker_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.picker_is_open();
        div()
            .id("picker-toggle")
            .map(crate::ui::widgets::tab_button)
            .size(px(28.))
            .flex_none()
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .when(open, |button| button.bg(theme::accent_soft()))
            .hover(|s| s.bg(theme::overlay(0.08)))
            .active(|s| s.opacity(0.7))
            .child(icon("icons/sticker.svg", 19., if open { theme::accent() } else { theme::text_dim() }))
            .tooltip(tip("Stickers, GIFs and Emoji"))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_picker(window, cx)))
            .into_any_element()
    }

    fn picture(&self, file: i32, size: f32, fallback: SharedString) -> AnyElement {
        // Asking for the path starts the download; the cell fills in later.
        match self.store.file_path(file) {
            Some(path) => img(PathBuf::from(path.as_ref())).size(px(size)).object_fit(ObjectFit::Contain).into_any_element(),
            None => div()
                .size(px(size))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px((size * 0.62).round()))
                .line_height(px(size))
                .child(fallback)
                .into_any_element(),
        }
    }

    pub(super) fn render_picker(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat_id = self.picker_chat()?;
        let picker = &self.picker;
        let tab = picker.tab;

        let tab_button = |id: &'static str, label: &'static str, target: Tab, cx: &mut Context<Self>| {
            let active = tab == target;
            div()
                .id(id)
                .map(crate::ui::widgets::tab_button)
                .h(px(28.))
                .px(px(13.))
                .rounded_full()
                .flex()
                .items_center()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .map(|b| if active { b.bg(theme::accent()).text_color(gpui::white()) } else { b.text_color(theme::text_dim()).cursor_pointer().hover(|s| s.text_color(theme::text())) })
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| this.select_picker_tab(target, cx)))
        };
        let header = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .p(px(2.))
                    .rounded_full()
                    .bg(theme::bg())
                    .flex()
                    .child(tab_button("picker-stickers", "Stickers", Tab::Stickers, cx))
                    .justify_center()
                    .child(tab_button("picker-gifs", "GIFs", Tab::Gifs, cx))
                    .child(tab_button("picker-emoji", "Emoji", Tab::Emoji, cx))
                    .child(tab_button("picker-effects", "Effects", Tab::Effects, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .min_w_0()
                    .h(px(32.))
                    .px(px(11.))
                    .gap(px(7.))
                    .rounded_full()
                    .bg(theme::field())
                    .flex()
                    .items_center()
                    .child(icon(ic::SEARCH, 14., theme::text_faint()))
                    .child(div().flex_1().min_w_0().text_size(px(13.5)).child(picker.search.clone())),
            );

        let note = |text: &'static str| {
            div().size_full().flex().items_center().justify_center().text_size(px(13.)).text_color(theme::text_faint()).child(text)
        };
        let mut body = div().id(("picker-body", tab as usize)).flex_1().min_h_0().overflow_y_scroll();
        let mut strip = None;

        match tab {
            Tab::Effects => {
                let query = picker.search.read(cx).text().trim();
                let effects: Vec<_> = self.store.available_effects.iter().filter_map(|&id| {
                    let effect = self.store.effects.get(&id)?;
                    effect.emoji.contains(query).then_some((id, effect))
                }).collect();
                if let Some(hint) = self.effect_hint(cx) {
                    body = body.child(note(hint));
                } else if effects.is_empty() {
                    body = body.child(note("No effects available"));
                } else {
                    body = body.child(div().text_size(px(13.)).text_color(theme::text_dim()).child("Choose an effect to send your message"))
                        .child(div().flex().flex_wrap().children(effects.into_iter().enumerate().map(|(ix, (id, effect))| {
                            let locked = effect.premium && !self.premium();
                            div().id(("effect", ix)).map(crate::ui::widgets::tab_button)
                                .size(px(CELL)).rounded(px(theme::RADIUS_INSET)).flex().flex_col().items_center()
                                .justify_center().cursor_pointer().hover(|s| s.bg(theme::accent_soft()))
                                .child(self.picture(effect.icon, 40., effect.emoji.clone()))
                                .when(locked, |cell| cell.text_size(px(11.)).text_color(theme::text_dim()).child("Premium"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if locked {
                                        this.show_notice("This effect requires Telegram Premium", cx);
                                    } else if this.effect_hint(cx).is_none() {
                                        this.close_picker(window, cx);
                                        this.send_composed(Some(id), cx);
                                    }
                                }))
                        })));
                }
            }
            Tab::Emoji if !(self.premium() || self.demo || chat_id == self.store.me) => {
                body = body.child(note("Custom emoji require Premium outside Saved Messages"));
            }
            Tab::Stickers | Tab::Emoji => {
                let searching = picker.found_stickers.is_some() || picker.searching;
                let (stickers, empty): (Vec<Sticker>, &'static str) = match (&picker.found_stickers, &picker.set) {
                    (Some(found), _) if tab == Tab::Emoji => (found.clone(), "Try searching for an emoji"),
                    (Some(found), _) => (found.clone(), "No stickers found"),
                    (None, _) if picker.searching => (Vec::new(), "Searching…"),
                    (None, None) => (picker.recent.clone(), "Stickers you send will show up here"),
                    (None, Some(id)) => match picker.set_stickers.get(id) {
                        Some(stickers) => (stickers.clone(), "This set is empty"),
                        None => (Vec::new(), "Loading…"),
                    },
                };
                body = if stickers.is_empty() {
                    body.child(note(empty))
                } else {
                    body.child(div().flex().flex_wrap().children(stickers.into_iter().enumerate().map(|(ix, sticker)| {
                        let picture = self.picture(sticker.image, CELL - 12., sticker.emoji.clone());
                        // Animated ones move while pointed at.
                        let picture = match &sticker.animated {
                            Some(animated) => stickers::picker_sticker(&self.store, animated, picture, CELL - 12.),
                            None => picture,
                        };
                        div()
                            .id(("sticker", ix))
                            .map(crate::ui::widgets::tab_button)
                            .size(px(CELL))
                            .flex_none()
                            .rounded(px(theme::RADIUS_INSET))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::overlay(0.07)))
                            .active(|s| s.opacity(0.7))
                            .child(picture)
                            .on_click(cx.listener(move |this, _, window, cx| this.send_sticker(sticker.clone(), window, cx)))
                    })))
                };
                if !searching {
                    let chip = |ix: usize, selected: bool| {
                        div()
                            .id(("picker-set", ix))
                            .map(crate::ui::widgets::tab_button)
                            .size(px(36.))
                            .flex_none()
                            .rounded(px(theme::RADIUS_INSET))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .when(selected, |chip| chip.bg(theme::accent_soft()))
                            .when(!selected, |chip| chip.hover(|s| s.bg(theme::overlay(0.07))))
                    };
                    let mut chips = vec![
                        chip(0, picker.set.is_none())
                            .child(icon(ic::CLOCK, 18., if picker.set.is_none() { theme::accent() } else { theme::text_dim() }))
                            .on_click(cx.listener(|this, _, _, cx| this.select_picker_set(None, cx))),
                    ];
                    for (ix, set) in picker.sets.iter().enumerate() {
                        let id = set.id.clone();
                        let fallback: SharedString = set.title.chars().next().map(|c| c.to_string()).unwrap_or_default().into();
                        let (image, fallback) = match &set.cover {
                            Some(cover) if !cover.emoji.is_empty() => (cover.image, cover.emoji.clone()),
                            Some(cover) => (cover.image, fallback),
                            None => (0, fallback),
                        };
                        chips.push(
                            chip(ix + 1, picker.set.as_deref() == Some(set.id.as_str()))
                                .child(self.picture(image, 26., fallback))
                                .on_click(cx.listener(move |this, _, _, cx| this.select_picker_set(Some(id.clone()), cx))),
                        );
                    }
                    strip = Some(div().id("picker-sets").flex_none().flex().gap(px(4.)).overflow_x_scroll().children(chips));
                }
            }
            Tab::Gifs => {
                let (gifs, empty): (Vec<Gif>, &'static str) = match &picker.found_gifs {
                    Some(found) => (found.clone(), "No GIFs found"),
                    None if picker.searching => (Vec::new(), "Searching…"),
                    None => (picker.saved_gifs.clone(), "GIFs you save will show up here. Search to find more."),
                };
                body = if gifs.is_empty() {
                    body.child(note(empty))
                } else {
                    let width = (PANEL_W - 24. - 6.) / 2.;
                    body.child(div().flex().flex_wrap().gap(px(6.)).children(gifs.into_iter().enumerate().map(|(ix, gif)| {
                        let tile = div()
                            .id(("gif", ix))
                            .map(crate::ui::widgets::tab_button)
                            .w(px(width))
                            .h(px(104.))
                            .flex_none()
                            .relative()
                            .rounded(px(theme::RADIUS_INSET))
                            .overflow_hidden()
                            .bg(theme::field())
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.88))
                            .active(|s| s.opacity(0.7));
                        // Nothing is fetched for tiles scrolled out of sight.
                        let thumb = self.store.file_path_if_ready(gif.thumb).map(|path| {
                            img(PathBuf::from(path.as_ref())).size_full().rounded(px(theme::RADIUS_INSET)).object_fit(ObjectFit::Cover).into_any_element()
                        });
                        // Plays while the picker shows it.
                        let tile = tile.children(stickers::picker_gif(&self.store, &gif, thumb, width, 104., cx.weak_entity()));
                        tile.child(
                            div()
                                .absolute()
                                .top(px(6.))
                                .left(px(6.))
                                .px(px(6.))
                                .h(px(18.))
                                .rounded_full()
                                .bg(theme::hexa(0x000000, 0.5))
                                .text_size(px(10.5))
                                .line_height(px(18.))
                                .text_color(gpui::white())
                                .child("GIF"),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| this.send_gif(gif.clone(), window, cx)))
                    })))
                };
            }
        }

        let panel = div()
            .id("picker")
            .track_focus(&self.keyboard.popup)
            .tab_group()
            .occlude()
            .w(px(PANEL_W))
            // The smallest windows leave less than that.
            .max_w_full()
            .h(px(PANEL_H))
            .p(px(12.))
            .gap(px(10.))
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .flex()
            .flex_col()
            .capture_action(cx.listener(|this, _: &crate::input::Down, window, cx| {
                this.move_focus(false, window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &crate::input::Up, window, cx| {
                this.move_focus(true, window, cx);
                cx.stop_propagation();
            }))
            .child(header)
            .children(strip)
            .child(body)
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.close_picker(window, cx);
            }));
        // Rises out of the composer; replays each time it is opened.
        Some(
            div()
                .absolute()
                .left_0()
                .w_full()
                .px(px(12.))
                .flex()
                .justify_end()
                .bottom(px(68.))
                .child(motion::appear(panel, ("picker-in", self.picker.opened_seq as usize), motion::FAST, 10.))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        Store::new(crate::td::Td::start_demo().0)
    }

    fn file(id: i32) -> Value {
        json!({"id": id, "local": {"is_downloading_completed": false, "path": ""}})
    }

    fn sticker(id: i32, format: &str, thumb: &str) -> Value {
        json!({
            "width": 512, "height": 480, "emoji": "😀", "format": {"@type": format}, "sticker": file(id),
            "thumbnail": {"format": {"@type": thumb}, "file": file(id + 1000)},
        })
    }

    #[test]
    fn stickers_draw_themselves_or_a_still_thumbnail() {
        let mut store = store();
        let still = parse_sticker(&mut store, &sticker(7, "stickerFormatWebp", "thumbnailFormatWebp"));
        assert_eq!((still.file, still.image, still.width, still.height), (7, 7, 512, 480));
        assert_eq!(still.emoji.as_ref(), "😀");
        // Animated formats can't be drawn directly: use the thumbnail.
        let animated = parse_sticker(&mut store, &sticker(8, "stickerFormatTgs", "thumbnailFormatWebp"));
        assert_eq!((animated.file, animated.image), (8, 1008));
        // ...and moves on its own when it can.
        let moving = animated.animated.as_ref().unwrap();
        assert_eq!((moving.kind, moving.file, moving.width, moving.height), (crate::media::anim::Kind::Lottie, 8, 512., 480.));
        assert!(still.animated.is_none());
        // ...and if even that is animated, fall back to the emoji.
        let video = parse_sticker(&mut store, &sticker(9, "stickerFormatWebm", "thumbnailFormatWebm"));
        assert_eq!((video.file, video.image), (9, 0));

        let list = json!({"stickers": [sticker(7, "stickerFormatWebp", "thumbnailFormatWebp"), {"emoji": "x"}]});
        assert_eq!(parse_stickers(&mut store, &list).len(), 1);
    }

    #[test]
    fn sets_keep_long_ids_and_a_cover() {
        let mut store = store();
        let sets = parse_sets(&mut store, &json!({"sets": [
            {"id": "9007199254740993", "title": "Cats", "covers": [sticker(3, "stickerFormatWebp", "thumbnailFormatWebp")]},
            {"id": 5, "title": "Empty", "covers": []},
        ]}));
        assert_eq!(sets[0].id, "9007199254740993");
        assert_eq!(sets[0].cover.as_ref().map(|c| c.image), Some(3));
        assert_eq!(sets[1].id, "5");
        assert!(sets[1].cover.is_none());
    }

    #[test]
    fn gifs_parse_from_saved_and_search() {
        let mut store = store();
        let animation = json!({"duration": 3, "width": 320, "height": 180, "animation": file(21),
            "thumbnail": {"format": {"@type": "thumbnailFormatJpeg"}, "file": file(22)}});
        let saved = parse_saved_gifs(&mut store, &json!({"animations": [animation.clone()]}));
        assert_eq!(saved, [Gif { file: 21, thumb: 22, width: 320, height: 180, duration: 3, size: 0, result: None }]);

        let found = parse_gif_results(&mut store, &json!({"inline_query_id": "771", "results": [
            {"@type": "inlineQueryResultAnimation", "id": "a1", "animation": animation},
            {"@type": "inlineQueryResultPhoto", "id": "p1"},
        ]}));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].result, Some(("771".into(), "a1".into())));
    }

    #[test]
    fn content_uses_the_wrapped_input_types() {
        let sticker = Sticker { custom_id: 0, file: 7, image: 7, emoji: "😀".into(), width: 512, height: 480, animated: None };
        let content = sticker_content(&sticker);
        assert_eq!(content["@type"], "inputMessageSticker");
        assert_eq!(content["sticker"]["@type"], "inputSticker");
        assert_eq!(content["sticker"]["sticker"], json!({"@type": "inputFileId", "id": 7}));
        assert_eq!(content["emoji"], "😀");

        let gif = Gif { file: 21, thumb: 22, width: 320, height: 180, duration: 3, size: 0, result: None };
        let content = gif_content(&gif);
        assert_eq!(content["animation"]["@type"], "inputAnimation");
        assert_eq!(content["animation"]["animation"]["id"], 21);
        assert_eq!(content["animation"]["duration"], 3);
    }

    #[test]
    fn custom_emoji_and_effect_round_trip() {
        let demo = crate::demo::Demo::new();
        let mut store = store();
        let update = demo.initial_updates().into_iter().find(|u| u["@type"] == "updateAvailableMessageEffects").unwrap();
        store.apply(&update, &mut Default::default());
        let effect = store.available_effects[0];
        let found = demo.handle(&emoji_request(10, "")).0;
        let emoji = parse_stickers(&mut store, &found).remove(0);
        assert_eq!(emoji.custom_id, crate::demo_ext::stickers::SPARKLE_EMOJI_ID);
        let raw = "  😀 **yes** ✨";
        let text = super::super::format_with_emoji(raw, &[(raw.find('✨').unwrap()..raw.len(), emoji.custom_id)]);
        let (sent, _) = demo.handle(&json!({"@type": "sendMessage", "chat_id": 10, "options": effect_options(effect),
            "input_message_content": {"@type": "inputMessageText", "text": text}}));
        assert_eq!(sent["effect_id"], effect.to_string());
        assert_eq!(text["text"], "😀 yes ✨");
        assert_eq!(text["entities"][1]["offset"], 7);
        assert_eq!(text["entities"][1]["type"]["custom_emoji_id"], emoji.custom_id.to_string());
    }

    /// The offline backend has stickers to pick and shows what was sent.
    #[test]
    fn demo_backend_round_trips() {
        let demo = crate::demo::Demo::new();
        let mut store = store();
        let ask = |request: Value| demo.handle(&request);

        let recent = parse_stickers(&mut store, &ask(json!({"@type": "getRecentStickers", "is_attached": false})).0);
        assert!(!recent.is_empty());
        let sets = parse_sets(&mut store, &ask(json!({"@type": "getInstalledStickerSets", "sticker_type": {"@type": "stickerTypeRegular"}})).0);
        assert!(sets.len() >= 2 && sets[0].cover.is_some());
        let set = parse_stickers(&mut store, &ask(json!({"@type": "getStickerSet", "set_id": sets[0].id})).0);
        assert!(set.len() >= 6);
        let found = parse_stickers(&mut store, &ask(json!({"@type": "getStickers", "query": set[0].emoji.to_string(), "limit": 60, "chat_id": 10})).0);
        assert!(found.iter().any(|s| s.file == set[0].file));
        assert!(!parse_saved_gifs(&mut store, &ask(json!({"@type": "getSavedAnimations"})).0).is_empty());

        let (sent, updates) = ask(json!({"@type": "sendMessage", "chat_id": 10, "input_message_content": sticker_content(&set[0])}));
        assert_eq!(sent["content"]["@type"], "messageSticker");
        assert_eq!(sent["content"]["sticker"]["emoji"], set[0].emoji.to_string());
        assert_eq!(updates[0]["@type"], "updateNewMessage");
        // The sticker just sent leads the recent ones.
        let recent = parse_stickers(&mut store, &ask(json!({"@type": "getRecentStickers", "is_attached": false})).0);
        assert_eq!(recent[0].file, set[0].file);

        let gif = Gif { file: 901, thumb: 0, width: 320, height: 180, duration: 2, size: 0, result: None };
        let (sent, _) = ask(json!({"@type": "sendMessage", "chat_id": 10, "input_message_content": gif_content(&gif)}));
        assert_eq!(sent["content"]["@type"], "messageAnimation");
    }
}
