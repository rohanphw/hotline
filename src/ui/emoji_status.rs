//! Your own Premium emoji status, set from Settings › Account: a grid of
//! custom emoji (recently used first, then Telegram's suggestions), how long
//! it lasts, clearing it, and a repaint when a temporary one runs out.
//!
//! TDLib announces the change itself with `updateUser`; nothing is shown
//! before Telegram has accepted it.

use std::{path::PathBuf, time::Duration};

use gpui::{AnyElement, ClickEvent, Context, Div, ElementId, FontWeight, SharedString, Window, div, img, prelude::*};
use serde_json::{Value, json};

use super::{
    Hotline, stickers,
    widgets::{ic, icon, tab_button},
};
use crate::{
    store::{Auth, Store},
    td::TdError,
    theme::{self, px},
    util,
};

/// How long a new status lasts, in seconds. 0 keeps it until it is changed.
pub(super) const DURATIONS: [(&str, i64); 6] = [
    ("Until changed", 0),
    ("1 hour", 3_600),
    ("2 hours", 7_200),
    ("8 hours", 28_800),
    ("2 days", 172_800),
    ("7 days", 604_800),
];
const MAX_CHOICES: usize = 60;
const TILE: f32 = 32.;

#[derive(Default)]
pub struct State {
    open: bool,
    choices: Vec<i64>,
    loading: bool,
    error: Option<SharedString>,
    /// The emoji being set, or 0 while clearing.
    saving: Option<i64>,
    /// Index into `DURATIONS`.
    duration: usize,
    /// Bumped when the account signs out, so late answers are dropped.
    generation: u64,
    /// The end time a repaint is scheduled for.
    watching: i64,
}

impl State {
    pub fn reset(&mut self) {
        *self = State { generation: self.generation + 1, ..State::default() };
    }
}

fn id_of(value: &Value) -> i64 {
    value.as_i64().or_else(|| value.as_str()?.parse().ok()).unwrap_or(0)
}

/// Custom emoji ids from `emojiStatuses` and `emojiStatusCustomEmojis`
/// answers, in order and once each. Gift statuses can't be picked here.
pub(super) fn parse_choices(answers: &[&Value]) -> Vec<i64> {
    let mut ids = Vec::new();
    for answer in answers {
        let listed = answer["custom_emoji_ids"].as_array().into_iter().flatten().map(id_of);
        let used = answer["emoji_statuses"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|status| status["type"]["@type"] == "emojiStatusTypeCustomEmoji")
            .map(|status| id_of(&status["type"]["custom_emoji_id"]));
        for id in listed.chain(used) {
            if id != 0 && !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids.truncate(MAX_CHOICES);
    ids
}

/// `setEmojiStatus` for a custom emoji lasting `seconds` (0: until changed), or clearing it.
pub(crate) fn set_request(id: Option<i64>, seconds: i64, now: i64) -> Value {
    let status = id.map(|id| {
        json!({
            "@type": "emojiStatus",
            "type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": id.to_string()},
            "expiration_date": if seconds > 0 { now + seconds } else { 0 },
        })
    });
    json!({"@type": "setEmojiStatus", "emoji_status": status})
}

/// What is left of a status: "Until changed", "25 min left", "3 h left", "2 days left".
pub(super) fn remaining(expires: i64, now: i64) -> String {
    let left = (expires - now).max(0);
    match expires {
        0 => "Until changed".into(),
        _ if left < 3_600 => format!("{} min left", (left + 59) / 60),
        _ if left < 86_400 => format!("{} h left", (left + 3_599) / 3_600),
        _ => match (left + 86_399) / 86_400 {
            1 => "1 day left".into(),
            days => format!("{days} days left"),
        },
    }
}

/// How long until a temporary status has run out, if it still has to.
pub(super) fn refresh_after(expires: i64, now: i64) -> Option<Duration> {
    (expires > now).then(|| Duration::from_secs((expires - now) as u64 + 1))
}

pub(super) fn error_text(error: &TdError) -> SharedString {
    match error.message.as_str() {
        "PREMIUM_ACCOUNT_REQUIRED" => "Emoji statuses need Telegram Premium.".into(),
        "EMOJI_STATUS_INVALID" | "DOCUMENT_INVALID" => "That emoji can't be used as a status.".into(),
        _ => error.to_string().into(),
    }
}

/// An answer still belongs on screen: same sign-in, same account, still signed in.
pub(super) fn answer_applies(asked: (u64, i64), now: (u64, i64), ready: bool) -> bool {
    ready && asked.1 != 0 && asked == now
}

/// A custom emoji: its still picture (a quiet tile until downloaded), moving
/// when animated. `hover` plays it only under the pointer.
fn picture(store: &Store, id: i64, side: f32, hover: bool) -> AnyElement {
    let still = match store.custom_emoji_path(id) {
        Some(path) => img(PathBuf::from(path.as_ref())).size(px(side)).flex_none().into_any_element(),
        None => div().size(px(side)).flex_none().rounded(px(side * 0.3)).bg(theme::raised()).into_any_element(),
    };
    match store.custom_emoji_animated(id) {
        Some(animated) => stickers::sticker_icon(store, animated, still, side, hover),
        None => still,
    }
}

fn line() -> Div {
    div().w_full().min_h(px(46.)).px(px(16.)).py(px(7.)).gap(px(12.)).flex().items_center()
}

/// Small rounded button in the settings style; accent when `strong`.
fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    strong: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .bg(if strong { theme::accent() } else { theme::raised() })
        .text_color(if strong { theme::hex(0xffffff) } else { theme::text() })
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|b| if enabled { tab_button(b).cursor_pointer().hover(|s| s.opacity(0.85)).on_click(on_click) } else { b.opacity(0.45) })
        .child(label.into())
        .into_any_element()
}

impl Hotline {
    /// The signed-in account's status that is showing now: (emoji, end time).
    fn own_emoji_status(&self) -> Option<(i64, i64)> {
        let status = self.store.users.get(&self.store.me)?.emoji_status;
        Some((status.active(util::now())?, status.expires()))
    }

    fn emoji_status_allowed(&self) -> bool {
        self.premium() || self.demo
    }

    fn emoji_status_ticket(&self) -> (u64, i64) {
        (self.emoji_status.generation, self.store.me)
    }

    fn emoji_status_applies(&self, asked: (u64, i64)) -> bool {
        answer_applies(asked, self.emoji_status_ticket(), self.store.auth == Auth::Ready)
    }

    fn toggle_emoji_status_picker(&mut self, cx: &mut Context<Self>) {
        let open = !self.emoji_status.open && self.emoji_status_allowed_now();
        self.emoji_status.open = open;
        self.emoji_status.error = None;
        if open && !self.emoji_status.loading {
            self.load_emoji_statuses(cx);
        }
        cx.notify();
    }

    fn emoji_status_allowed_now(&self) -> bool {
        self.emoji_status_allowed() && self.store.auth == Auth::Ready && self.store.me != 0
    }

    fn load_emoji_statuses(&mut self, cx: &mut Context<Self>) {
        let asked = self.emoji_status_ticket();
        self.emoji_status.loading = true;
        self.emoji_status.error = None;
        let recent = self.store.td.request(json!({"@type": "getRecentEmojiStatuses"}));
        let defaults = self.store.td.request(json!({"@type": "getDefaultEmojiStatuses"}));
        cx.spawn(async move |this, cx| {
            let (recent, defaults) = (recent.await, defaults.await);
            this.update(cx, |this, cx| {
                if !this.emoji_status_applies(asked) {
                    return;
                }
                this.emoji_status.loading = false;
                match defaults {
                    // Without recent ones the suggestions still make a picker.
                    Ok(defaults) => {
                        let choices = parse_choices(&[&recent.unwrap_or_default(), &defaults]);
                        for id in &choices {
                            this.store.want_emoji_id(*id);
                        }
                        this.emoji_status.choices = choices;
                        this.fetch_custom_emoji(cx);
                    }
                    Err(error) => this.emoji_status.error = Some(error_text(&error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Set a custom emoji for the chosen duration, or clear with `None`.
    fn set_emoji_status(&mut self, id: Option<i64>, cx: &mut Context<Self>) {
        let allowed = if id.is_some() { self.emoji_status_allowed_now() } else { self.store.auth == Auth::Ready };
        if self.emoji_status.saving.is_some() || !allowed {
            return;
        }
        let seconds = DURATIONS.get(self.emoji_status.duration).map_or(0, |d| d.1);
        let response = self.store.td.request(set_request(id, seconds, util::now()));
        let asked = self.emoji_status_ticket();
        self.emoji_status.saving = Some(id.unwrap_or(0));
        self.emoji_status.error = None;
        cx.spawn(async move |this, cx| {
            let response = response.await;
            this.update(cx, |this, cx| {
                if !this.emoji_status_applies(asked) {
                    return;
                }
                this.emoji_status.saving = None;
                match response {
                    Ok(_) => this.emoji_status.open = false,
                    Err(error) => this.emoji_status.error = Some(error_text(&error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Repaint when the account's temporary status runs out. Cheap to call
    /// after every batch of updates: one timer per end time.
    pub(super) fn watch_emoji_status(&mut self, cx: &mut Context<Self>) {
        let Some((_, expires)) = self.own_emoji_status() else { return };
        if expires == self.emoji_status.watching {
            return;
        }
        let Some(delay) = refresh_after(expires, util::now()) else { return };
        self.emoji_status.watching = expires;
        let generation = self.emoji_status.generation;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            this.update(cx, |this, cx| {
                let state = &mut this.emoji_status;
                if state.generation == generation && state.watching == expires {
                    state.watching = 0;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Escape closes the picker first. True if it was open.
    pub(super) fn emoji_status_escape(&mut self, cx: &mut Context<Self>) -> bool {
        let open = std::mem::take(&mut self.emoji_status.open);
        if open {
            cx.notify();
        }
        open
    }

    /// Explanation under the Account page's emoji status card.
    pub(super) fn emoji_status_note(&self) -> Option<SharedString> {
        if !self.emoji_status_allowed() {
            Some("Emoji statuses need Telegram Premium. They show next to your name in chats and lists.".into())
        } else if self.emoji_status.open {
            Some("Pick how long it lasts, then an emoji. Hover to see animated ones move.".into())
        } else {
            None
        }
    }

    /// Rows of the Account page's emoji status card.
    pub(super) fn emoji_status_rows(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let state = &self.emoji_status;
        let current = self.own_emoji_status();
        let idle = state.saving.is_none();
        let preview = match current {
            Some((id, _)) => picture(&self.store, id, 26., false),
            None => icon(ic::STAR, 22., theme::hex(0xb07cff)).into_any_element(),
        };
        let subtitle: SharedString = match (current, state.saving) {
            (_, Some(0)) => "Clearing…".into(),
            (_, Some(_)) => "Saving…".into(),
            (Some((_, expires)), None) => remaining(expires, util::now()).into(),
            (None, None) => "None".into(),
        };
        let summary = line()
            .child(div().size(px(28.)).flex_none().flex().items_center().justify_center().child(preview))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().child("Emoji status"))
                    .child(div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).truncate().child(subtitle)),
            )
            .children(current.map(|_| {
                chip("emoji-status-clear", "Clear", false, idle, cx.listener(|this, _, _, cx| this.set_emoji_status(None, cx)))
            }))
            .child(chip(
                "emoji-status-change",
                if state.open { "Done" } else if current.is_some() { "Change" } else { "Choose" },
                !state.open,
                idle && (state.open || self.emoji_status_allowed_now()),
                cx.listener(|this, _, _, cx| this.toggle_emoji_status_picker(cx)),
            ))
            .into_any_element();
        let mut rows = vec![summary];
        if let Some(error) = state.error.clone() {
            rows.push(line().text_size(px(13.)).text_color(theme::danger()).child(error).into_any_element());
        }
        if !state.open {
            return rows;
        }

        let durations = DURATIONS.iter().enumerate().map(|(ix, (label, _))| {
            chip(("emoji-status-duration", ix), *label, ix == state.duration, idle, cx.listener(move |this, _, _, cx| {
                this.emoji_status.duration = ix;
                cx.notify();
            }))
        });
        rows.push(line().flex_wrap().gap(px(6.)).children(durations).into_any_element());

        if state.loading && state.choices.is_empty() {
            rows.push(line().text_size(px(13.)).text_color(theme::text_faint()).child("Loading…").into_any_element());
        } else if state.choices.is_empty() && state.error.is_none() {
            rows.push(line().text_size(px(13.)).text_color(theme::text_faint()).child("No emoji statuses to choose from.").into_any_element());
        }
        let selected = current.map(|(id, _)| id);
        let tiles = state.choices.iter().enumerate().map(|(ix, &id)| {
            div()
                .id(("emoji-status-choice", ix))
                .size(px(TILE + 10.))
                .flex_none()
                .rounded(px(10.))
                .flex()
                .items_center()
                .justify_center()
                .when(selected == Some(id) || state.saving == Some(id), |tile| tile.bg(theme::raised()))
                .map(|tile| {
                    if idle {
                        tab_button(tile)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::overlay(0.07)))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_emoji_status(Some(id), cx)))
                    } else {
                        tile.opacity(if state.saving == Some(id) { 1. } else { 0.45 })
                    }
                })
                .child(picture(&self.store, id, TILE, true))
        });
        if !state.choices.is_empty() {
            rows.push(line().flex_wrap().gap(px(4.)).py(px(10.)).children(tiles).into_any_element());
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_put_recent_first_once_each_and_skip_gifts() {
        let recent = json!({"@type": "emojiStatuses", "emoji_statuses": [
            {"type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": "30"}, "expiration_date": 0},
            {"type": {"@type": "emojiStatusTypeUpgradedGift", "model_custom_emoji_id": "99"}},
            {"type": {"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": 10}},
        ]});
        let defaults = json!({"@type": "emojiStatusCustomEmojis", "custom_emoji_ids": ["10", "20", "0", "bad", "30"]});
        assert_eq!(parse_choices(&[&recent, &defaults]), vec![30, 10, 20]);
        assert_eq!(parse_choices(&[&Value::Null, &defaults]), vec![10, 20, 30]);
        let many = json!({"custom_emoji_ids": (1..=200).map(|i| i.to_string()).collect::<Vec<_>>()});
        assert_eq!(parse_choices(&[&many]).len(), MAX_CHOICES);
    }

    #[test]
    fn set_requests_carry_the_end_time_or_clear() {
        let forever = set_request(Some(42), 0, 1_000);
        assert_eq!(forever["@type"], "setEmojiStatus");
        assert_eq!(forever["emoji_status"]["type"], json!({"@type": "emojiStatusTypeCustomEmoji", "custom_emoji_id": "42"}));
        assert_eq!(forever["emoji_status"]["expiration_date"], 0);
        for (_, seconds) in DURATIONS.iter().skip(1) {
            assert_eq!(set_request(Some(42), *seconds, 1_000)["emoji_status"]["expiration_date"], 1_000 + seconds);
        }
        let clear = set_request(None, 3_600, 1_000);
        assert!(clear.as_object().unwrap().contains_key("emoji_status"));
        assert!(clear["emoji_status"].is_null());
    }

    #[test]
    fn remaining_time_rounds_up_and_refresh_waits_past_the_end() {
        assert_eq!(remaining(0, 500), "Until changed");
        assert_eq!(remaining(1_030, 1_000), "1 min left");
        assert_eq!(remaining(1_000 + 3_600, 1_000), "1 h left");
        assert_eq!(remaining(1_000 + 3_601, 1_000), "2 h left");
        assert_eq!(remaining(1_000 + 86_400, 1_000), "1 day left");
        assert_eq!(remaining(1_000 + 7 * 86_400, 1_000), "7 days left");
        assert_eq!(refresh_after(0, 1_000), None);
        assert_eq!(refresh_after(1_000, 1_000), None);
        assert_eq!(refresh_after(1_060, 1_000), Some(Duration::from_secs(61)));
    }

    #[test]
    fn late_answers_from_another_sign_in_are_dropped() {
        assert!(answer_applies((3, 7), (3, 7), true));
        assert!(!answer_applies((3, 7), (4, 7), true), "signed out and back in");
        assert!(!answer_applies((3, 7), (3, 8), true), "another account");
        assert!(!answer_applies((3, 7), (3, 7), false), "not signed in");
        assert!(!answer_applies((3, 0), (3, 0), true), "no account yet");
        let mut state = State { open: true, saving: Some(5), choices: vec![1], generation: 3, ..State::default() };
        state.reset();
        assert_eq!((state.open, state.saving, state.choices.len(), state.generation), (false, None, 0, 4));
    }

    #[test]
    fn errors_read_as_sentences() {
        let error = |message: &str| TdError { code: 400, message: message.into() };
        assert_eq!(error_text(&error("PREMIUM_ACCOUNT_REQUIRED")).as_ref(), "Emoji statuses need Telegram Premium.");
        assert_eq!(error_text(&error("EMOJI_STATUS_INVALID")).as_ref(), "That emoji can't be used as a status.");
        assert!(!error_text(&error("FLOOD_WAIT_5")).is_empty());
    }
}
