//! Timed mutes, per-chat notification sounds, and the exceptions list.
//!
//! Edits always start from a fresh `getChat` and change only the mute or sound
//! fields. A reset sets every `use_default_*` flag and leaves the rest of the
//! object intact. In-flight replies carry an epoch and are dropped when the
//! sheet, account, or TDLib client has moved on.

use std::sync::Arc;

use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*};
use serde_json::{Value, json};

use super::convo::overlay::dialog_row;
use super::widgets::{primary_button, tab_button};
use super::*;
use crate::theme::{self, px};
use crate::util;

const FOREVER: i32 = i32::MAX;

const DEFAULT_FLAGS: [&str; 8] = [
    "use_default_mute_for",
    "use_default_sound",
    "use_default_show_preview",
    "use_default_mute_stories",
    "use_default_story_sound",
    "use_default_show_story_poster",
    "use_default_disable_pinned_message_notifications",
    "use_default_disable_mention_notifications",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MutePick {
    Seconds(i32),
    Forever,
    Unmute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SoundPick {
    Default,
    Id(i64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SavedSound {
    pub id: i64,
    pub title: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Closed,
    Mute,
    Custom,
    Until,
    Sounds,
}

pub(super) struct State {
    screen: Screen,
    ids: Vec<i64>,
    epoch: u64,
    busy: bool,
    hours: u32,
    minutes: u32,
    year: i32,
    month: u8,
    day: u8,
    hour: u32,
    minute: u32,
    sounds: Vec<SavedSound>,
    sounds_ready: bool,
    sounds_error: Option<String>,
    current_sound: Option<i64>,
    sound_is_default: bool,
    list: Vec<i64>,
    list_ready: bool,
    list_error: Option<String>,
    list_inflight: bool,
    list_epoch: u64,
    list_account: u32,
    list_td: usize,
}

impl Default for State {
    fn default() -> Self {
        Self {
            screen: Screen::Closed,
            ids: Vec::new(),
            epoch: 0,
            busy: false,
            hours: 1,
            minutes: 0,
            year: 1970,
            month: 1,
            day: 1,
            hour: 12,
            minute: 0,
            sounds: Vec::new(),
            sounds_ready: false,
            sounds_error: None,
            current_sound: None,
            sound_is_default: true,
            list: Vec::new(),
            list_ready: false,
            list_error: None,
            list_inflight: false,
            list_epoch: 0,
            list_account: u32::MAX,
            list_td: 0,
        }
    }
}

impl State {
    pub(super) fn open(&self) -> bool {
        self.screen != Screen::Closed
    }
}

pub(super) fn unique_ids(ids: &[i64]) -> Vec<i64> {
    let mut out = Vec::new();
    for id in ids {
        if *id != 0 && !out.contains(id) {
            out.push(*id);
        }
    }
    out
}

/// Seconds of a custom mute. Zero, a minute past 59, and anything that does
/// not fit under the permanent mute value are rejected.
pub(super) fn duration_seconds(hours: u32, minutes: u32) -> Option<i32> {
    if minutes > 59 {
        return None;
    }
    let secs = u64::from(hours).checked_mul(3600)?.checked_add(u64::from(minutes) * 60)?;
    let secs = i32::try_from(secs).ok()?;
    if secs <= 0 || secs >= FOREVER {
        None
    } else {
        Some(secs)
    }
}

/// Local civil time as Unix seconds. A date `mktime` rewrites (31 Feb, or an
/// hour skipped by DST) is `None`.
pub(super) fn civil_unix(year: i32, month: u8, day: u8, hour: u32, minute: u32) -> Option<i64> {
    if month == 0 || month > 12 || day == 0 || day > 31 || hour > 23 || minute > 59 {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = i32::from(month) - 1;
    tm.tm_mday = i32::from(day);
    tm.tm_hour = hour as i32;
    tm.tm_min = minute as i32;
    tm.tm_isdst = -1;
    let stamp = unsafe { libc::mktime(&mut tm) };
    let same = tm.tm_year == year - 1900
        && tm.tm_mon == i32::from(month) - 1
        && tm.tm_mday == i32::from(day)
        && tm.tm_hour == hour as i32
        && tm.tm_min == minute as i32;
    if !same || stamp < 0 {
        return None;
    }
    Some(stamp as i64)
}

/// `mute_for` seconds from `now` until a future local instant. A span that
/// would overflow into the permanent mute value is rejected.
pub(super) fn until_seconds(stamp: i64, now: i64) -> Option<i32> {
    let delta = stamp.checked_sub(now)?;
    if delta <= 0 || delta >= i64::from(FOREVER) {
        return None;
    }
    i32::try_from(delta).ok()
}

pub(super) fn apply_mute(settings: &mut Value, pick: MutePick) -> bool {
    if settings["@type"] != "chatNotificationSettings" {
        return false;
    }
    let mute_for = match pick {
        MutePick::Seconds(secs) if secs > 0 && secs < FOREVER => secs,
        MutePick::Forever => FOREVER,
        MutePick::Unmute => 0,
        MutePick::Seconds(_) => return false,
    };
    settings["use_default_mute_for"] = json!(false);
    settings["mute_for"] = json!(mute_for);
    true
}

pub(super) fn apply_sound(settings: &mut Value, pick: SoundPick) -> bool {
    if settings["@type"] != "chatNotificationSettings" {
        return false;
    }
    match pick {
        SoundPick::Default => settings["use_default_sound"] = json!(true),
        SoundPick::Id(id) => {
            settings["use_default_sound"] = json!(false);
            settings["sound_id"] = json_i64(id);
        }
    }
    true
}

/// Clear the exception by opting every known field back into the scope default.
pub(super) fn reset_exception(settings: &mut Value) -> bool {
    if settings["@type"] != "chatNotificationSettings" {
        return false;
    }
    for key in DEFAULT_FLAGS {
        settings[key] = json!(true);
    }
    true
}

pub(super) fn failure_note(updated: usize, failed: usize) -> Option<String> {
    if failed == 0 {
        None
    } else if updated == 0 {
        Some(format!(
            "Couldn’t update {failed} {}.",
            if failed == 1 { "chat" } else { "chats" }
        ))
    } else {
        Some(format!(
            "Updated {updated}. {failed} {}.",
            if failed == 1 { "failed" } else { "failed" }
        ))
    }
}

pub(super) fn response_current(epoch: u64, current: u64, account_ok: bool, client_ok: bool) -> bool {
    epoch == current && account_ok && client_ok
}

pub(super) fn parse_exception_ids(value: &Value) -> Vec<i64> {
    let list = value["chat_ids"].as_array().or_else(|| value["chat_ids"].as_array());
    unique_ids(&list.map(|rows| rows.iter().map(json_i64_loose).collect::<Vec<_>>()).unwrap_or_default())
}

pub(super) fn parse_sounds(value: &Value) -> Vec<SavedSound> {
    let Some(rows) = value["notification_sounds"].as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for row in rows {
        let id = json_i64_loose(&row["id"]);
        if id == 0 || out.iter().any(|sound: &SavedSound| sound.id == id) {
            continue;
        }
        let title = row["title"].as_str().unwrap_or("").trim();
        out.push(SavedSound {
            id,
            title: if title.is_empty() { format!("Sound {id}") } else { title.to_string() },
        });
    }
    out
}

pub(super) fn exceptions_request() -> Value {
    json!({"@type": "getChatNotificationSettingsExceptions", "compare_sound": true})
}

pub(super) fn sounds_request() -> Value {
    json!({"@type": "getSavedNotificationSounds"})
}

pub(super) fn get_chat_request(chat_id: i64) -> Value {
    json!({"@type": "getChat", "chat_id": chat_id})
}

pub(super) fn set_chat_request(chat_id: i64, notification_settings: Value) -> Value {
    json!({
        "@type": "setChatNotificationSettings",
        "chat_id": chat_id,
        "notification_settings": notification_settings,
    })
}

fn json_i64(n: i64) -> Value {
    const LIMIT: i64 = 9_007_199_254_740_991;
    if n > LIMIT || n < -LIMIT { json!(n.to_string()) } else { json!(n) }
}

fn json_i64_loose(value: &Value) -> i64 {
    value
        .as_i64()
        .or_else(|| value.as_u64().and_then(|n| i64::try_from(n).ok()))
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
        .unwrap_or(0)
}

fn preset_seconds(hours: u32) -> i32 {
    duration_seconds(hours, 0).unwrap_or(3600)
}

impl Hotline {
    pub(super) fn open_chat_alerts(&mut self, ids: Vec<i64>, cx: &mut Context<Self>) {
        if !self.alerts_allowed() {
            return;
        }
        let ids = unique_ids(&ids);
        if ids.is_empty() {
            return;
        }
        self.alerts.epoch = self.alerts.epoch.wrapping_add(1);
        self.alerts.ids = ids;
        self.alerts.busy = false;
        self.alerts.screen = Screen::Mute;
        self.alerts.hours = 1;
        self.alerts.minutes = 0;
        self.prime_until();
        cx.notify();
    }

    pub(super) fn chat_alerts_open(&self) -> bool {
        self.alerts.open()
    }

    /// Escape: leave a sub-screen, then close the sheet. Returns whether it handled the key.
    pub(super) fn chat_alerts_escape(&mut self, cx: &mut Context<Self>) -> bool {
        match self.alerts.screen {
            Screen::Closed => false,
            Screen::Custom | Screen::Until => {
                self.alerts.screen = Screen::Mute;
                cx.notify();
                true
            }
            Screen::Mute | Screen::Sounds => {
                self.close_chat_alerts();
                cx.notify();
                true
            }
        }
    }

    pub(super) fn render_chat_alerts(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.alerts_allowed() {
            return None;
        }
        match self.alerts.screen {
            Screen::Closed => None,
            Screen::Mute => Some(self.alerts_mute(cx)),
            Screen::Custom => Some(self.alerts_custom(cx)),
            Screen::Until => Some(self.alerts_until(cx)),
            Screen::Sounds => Some(self.alerts_sounds(cx)),
        }
    }

    pub(super) fn alert_exceptions_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        self.ensure_alert_exceptions(cx);
        let rows = self.alert_exception_rows(cx);
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(16.))
                    .pb(px(7.))
                    .text_size(px(11.5))
                    .line_height(px(15.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_faint())
                    .child("EXCEPTIONS"),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(14.))
                    .bg(theme::field())
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .children(rows),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(8.))
                    .text_size(px(12.))
                    .line_height(px(17.))
                    .text_color(theme::text_faint())
                    .child("Chats that override the account defaults. Editing one setting leaves the others as they are."),
            )
            .into_any_element()
    }

    fn alerts_allowed(&self) -> bool {
        self.account_active && !self.app_lock.locked && self.store.auth == crate::store::Auth::Ready
    }

    pub(super) fn close_chat_alerts(&mut self) {
        self.alerts.epoch = self.alerts.epoch.wrapping_add(1);
        self.alerts.screen = Screen::Closed;
        self.alerts.busy = false;
        self.alerts.ids.clear();
    }

    fn prime_until(&mut self) {
        let ahead = util::local(util::now().saturating_add(3600));
        self.alerts.year = ahead.year;
        self.alerts.month = ahead.month as u8;
        self.alerts.day = ahead.day as u8;
        self.alerts.hour = ahead.hour;
        self.alerts.minute = ahead.minute;
    }

    fn alerts_live(&self, epoch: u64) -> bool {
        response_current(
            epoch,
            self.alerts.epoch,
            self.account_active && !self.app_lock.locked && self.store.auth == crate::store::Auth::Ready,
            true,
        )
    }

    fn open_chat_sound(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.alerts_allowed() || id == 0 {
            return;
        }
        self.alerts.epoch = self.alerts.epoch.wrapping_add(1);
        self.alerts.ids = vec![id];
        self.alerts.busy = false;
        self.alerts.screen = Screen::Sounds;
        self.alerts.sounds.clear();
        self.alerts.sounds_ready = false;
        self.alerts.sounds_error = None;
        self.alerts.current_sound = None;
        self.alerts.sound_is_default = true;
        self.load_sounds(cx);
    }

    fn alerts_mute(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let count = self.alerts.ids.len();
        let title: SharedString = if count == 1 {
            self.store
                .chats
                .get(&self.alerts.ids[0])
                .map(|chat| chat.title.clone())
                .unwrap_or_else(|| "Chat".into())
        } else {
            format!("{count} chats").into()
        };
        let busy = self.alerts.busy;
        let card = div()
            .w(px(300.))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().px(px(10.)).pt(px(6.)).pb(px(8.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(self.mute_choice("mute-1h", "For 1 hour", MutePick::Seconds(preset_seconds(1)), busy, cx))
            .child(self.mute_choice("mute-8h", "For 8 hours", MutePick::Seconds(preset_seconds(8)), busy, cx))
            .child(self.mute_choice("mute-2d", "For 2 days", MutePick::Seconds(preset_seconds(48)), busy, cx))
            .child(dialog_row("mute-custom", "Custom duration", false).when(!busy, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.alerts.screen = Screen::Custom;
                    cx.notify();
                }))
            }))
            .child(dialog_row("mute-until", "Until date and time", false).when(!busy, |row| {
                row.on_click(cx.listener(|this, _, _, cx| {
                    this.prime_until();
                    this.alerts.screen = Screen::Until;
                    cx.notify();
                }))
            }))
            .child(self.mute_choice("mute-forever", "Forever", MutePick::Forever, busy, cx))
            .child(self.mute_choice("mute-off", "Unmute", MutePick::Unmute, busy, cx));
        self.dialog("chat-alerts", card, |this, _, cx| {
            this.close_chat_alerts();
            cx.notify();
        }, cx)
    }

    fn mute_choice(&mut self, id: &'static str, label: &'static str, pick: MutePick, busy: bool, cx: &mut Context<Self>) -> AnyElement {
        dialog_row(id, label, false)
            .when(!busy, |row| row.on_click(cx.listener(move |this, _, _, cx| this.commit_mute(pick, cx))))
            .into_any_element()
    }

    fn alerts_custom(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let hours = self.alerts.hours;
        let minutes = self.alerts.minutes;
        let ready = duration_seconds(hours, minutes).is_some() && !self.alerts.busy;
        let card = div()
            .w(px(300.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child("Mute for"))
            .child(self.stepper("hours", "Hours", hours, 0, 9999, cx, |this, next| this.alerts.hours = next))
            .child(self.stepper("minutes", "Minutes", minutes, 0, 59, cx, |this, next| this.alerts.minutes = next))
            .child(primary_button("mute-custom-go", "Mute", !ready).on_click(cx.listener(|this, _, _, cx| {
                let Some(secs) = duration_seconds(this.alerts.hours, this.alerts.minutes) else {
                    this.show_notice("Enter a duration shorter than forever.", cx);
                    return;
                };
                this.commit_mute(MutePick::Seconds(secs), cx);
            })));
        self.dialog("chat-alerts-custom", card, |this, _, cx| {
            this.alerts.screen = Screen::Mute;
            cx.notify();
        }, cx)
    }

    fn alerts_until(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let year = self.alerts.year;
        let month = self.alerts.month;
        let day = self.alerts.day;
        let hour = self.alerts.hour;
        let minute = self.alerts.minute;
        let twelve = self.prefs.twelve_hour;
        let stamp = civil_unix(year, month, day, hour, minute).and_then(|stamp| until_seconds(stamp, util::now()));
        let shown = if twelve { (hour + 11) % 12 + 1 } else { hour };
        let clock = if twelve {
            format!("{shown}:{:02} {}", minute, if hour < 12 { "AM" } else { "PM" })
        } else {
            format!("{hour:02}:{minute:02}")
        };
        let month_label = month_label(year, month);
        let card = div()
            .w(px(300.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child("Mute until"))
            .child(self.until_row("month", &month_label, cx, |this, dir| this.shift_month(dir)))
            .child(self.until_row("day", &day.to_string(), cx, |this, dir| this.shift_day(dir)))
            .child(self.until_row("clock", &clock, cx, |this, dir| this.shift_clock(dir)))
            .child(primary_button("mute-until-go", "Mute until then", stamp.is_none() || self.alerts.busy).on_click(
                cx.listener(|this, _, _, cx| {
                    let Some(secs) = civil_unix(this.alerts.year, this.alerts.month, this.alerts.day, this.alerts.hour, this.alerts.minute)
                        .and_then(|stamp| until_seconds(stamp, util::now()))
                    else {
                        this.show_notice("That time isn’t in the future.", cx);
                        return;
                    };
                    this.commit_mute(MutePick::Seconds(secs), cx);
                }),
            ));
        self.dialog("chat-alerts-until", card, |this, _, cx| {
            this.alerts.screen = Screen::Mute;
            cx.notify();
        }, cx)
    }

    fn until_row(
        &mut self,
        key: &'static str,
        label: &str,
        cx: &mut Context<Self>,
        shift: impl Fn(&mut Self, i32) + 'static,
    ) -> AnyElement {
        let shift = std::rc::Rc::new(shift);
        let back = shift.clone();
        let minus = self.nudge(key, -1, "−", cx, move |this| back.as_ref()(this, -1));
        let plus = self.nudge(key, 1, "+", cx, move |this| shift.as_ref()(this, 1));
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(minus)
            .child(div().flex_1().text_center().font_weight(FontWeight::SEMIBOLD).child(label.to_string()))
            .child(plus)
            .into_any_element()
    }

    fn nudge(
        &mut self,
        key: &'static str,
        dir: i32,
        label: &'static str,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self) + 'static,
    ) -> AnyElement {
        let id = SharedString::from(format!("alert-{key}-{dir}"));
        div()
            .id(id)
            .map(tab_button)
            .size(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.07)))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                apply(this);
                cx.notify();
            }))
            .into_any_element()
    }

    fn stepper(
        &mut self,
        key: &'static str,
        label: &'static str,
        value: u32,
        low: u32,
        high: u32,
        cx: &mut Context<Self>,
        apply: impl Fn(&mut Self, u32) + 'static,
    ) -> AnyElement {
        let apply = std::rc::Rc::new(apply);
        let down = apply.clone();
        let minus = self.nudge(key, -1, "−", cx, move |this| {
            if value > low {
                down.as_ref()(this, value - 1);
            }
        });
        let plus = self.nudge(key, 1, "+", cx, move |this| {
            if value < high {
                apply.as_ref()(this, value + 1);
            }
        });
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().w(px(72.)).text_color(theme::text_dim()).child(label))
            .child(minus)
            .child(div().min_w(px(36.)).text_center().font_weight(FontWeight::SEMIBOLD).child(value.to_string()))
            .child(plus)
            .into_any_element()
    }

    fn shift_month(&mut self, dir: i32) {
        let index = i32::from(self.alerts.month) - 1 + dir;
        let year = self.alerts.year + index.div_euclid(12);
        let month = (index.rem_euclid(12) + 1) as u8;
        let today = util::local(util::now());
        if (year, u32::from(month)) < (today.year, today.month) || year > today.year + 2 {
            return;
        }
        self.alerts.year = year;
        self.alerts.month = month;
        let last = (1..=31).rev().find(|day| civil_unix(year, month, *day, 0, 0).is_some()).unwrap_or(1);
        if self.alerts.day > last {
            self.alerts.day = last;
        }
    }

    fn shift_day(&mut self, dir: i32) {
        let day = i32::from(self.alerts.day) + dir;
        if dir > 0 && civil_unix(self.alerts.year, self.alerts.month, day as u8, 0, 0).is_none() {
            return;
        }
        if day < 1 {
            return;
        }
        self.alerts.day = day as u8;
    }

    fn shift_clock(&mut self, dir: i32) {
        let total = self.alerts.hour as i32 * 60 + self.alerts.minute as i32 + dir * 15;
        let total = total.rem_euclid(24 * 60);
        self.alerts.hour = (total / 60) as u32;
        self.alerts.minute = (total % 60) as u32;
    }

    fn alerts_sounds(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let ready = self.alerts.sounds_ready;
        let error = self.alerts.sounds_error.clone();
        let sounds = self.alerts.sounds.clone();
        let current = self.alerts.current_sound;
        let sound_default = self.alerts.sound_is_default;
        let busy = self.alerts.busy;
        let mut list = div().id("alert-sounds").flex().flex_col().gap(px(2.)).max_h(px(320.)).overflow_y_scroll();
        if let Some(error) = error {
            list = list.child(div().px(px(10.)).py(px(8.)).text_color(theme::danger()).child(error));
        } else if !ready {
            list = list.child(div().px(px(10.)).py(px(8.)).text_color(theme::text_faint()).child("Loading sounds…"));
        } else {
            list = list.child(self.sound_choice("sound-default", "Default", SoundPick::Default, sound_default, busy, cx));
            for sound in sounds {
                let pick = SoundPick::Id(sound.id);
                let on = !sound_default && current == Some(sound.id);
                let label: SharedString = sound.title.into();
                let id = SharedString::from(format!("sound-{}", sound.id));
                list = list.child(self.sound_choice_owned(id, label, pick, on, busy, cx));
            }
        }
        let card = div()
            .w(px(300.))
            .p(px(8.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().px(px(10.)).pt(px(6.)).pb(px(8.)).font_weight(FontWeight::SEMIBOLD).child("Notification sound"))
            .child(list);
        self.dialog("chat-alerts-sounds", card, |this, _, cx| {
            this.close_chat_alerts();
            cx.notify();
        }, cx)
    }

    fn sound_choice(
        &mut self,
        id: &'static str,
        label: &'static str,
        pick: SoundPick,
        on: bool,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        dialog_row(id, label, false)
            .when(on, |row| row.bg(theme::accent_soft()))
            .when(!busy, |row| row.on_click(cx.listener(move |this, _, _, cx| this.commit_sound(pick, cx))))
            .into_any_element()
    }

    fn sound_choice_owned(
        &mut self,
        id: SharedString,
        label: SharedString,
        pick: SoundPick,
        on: bool,
        busy: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(id)
            .map(tab_button)
            .h(px(36.))
            .px(px(10.))
            .rounded(px(8.))
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.06)))
            .when(on, |row| row.bg(theme::accent_soft()))
            .child(label)
            .when(!busy, |row| row.on_click(cx.listener(move |this, _, _, cx| this.commit_sound(pick, cx))))
            .into_any_element()
    }

    fn alert_exception_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if let Some(error) = self.alerts.list_error.clone() {
            return vec![self.exception_line(
                "exceptions-error",
                error,
                vec![("exceptions-retry", "Try again", ExceptionAction::Reload)],
                cx,
            )];
        }
        if !self.alerts.list_ready {
            return vec![
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .text_size(px(13.))
                    .text_color(theme::text_faint())
                    .child("Loading…")
                    .into_any_element(),
            ];
        }
        if self.alerts.list.is_empty() {
            return vec![
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .text_size(px(13.))
                    .text_color(theme::text_dim())
                    .child("No chats with their own notification settings.")
                    .into_any_element(),
            ];
        }
        let ids = self.alerts.list.clone();
        ids.into_iter()
            .map(|id| {
                let title = self
                    .store
                    .chats
                    .get(&id)
                    .map(|chat| chat.title.to_string())
                    .unwrap_or_else(|| format!("Chat {id}"));
                let muted = self.store.chats.get(&id).is_some_and(|chat| self.store.is_muted(chat));
                let subtitle = if muted { "Muted" } else { "Custom sound or preview" };
                self.exception_line(
                    &format!("exception-{id}"),
                    format!("{title} · {subtitle}"),
                    vec![
                        ("edit", "Mute", ExceptionAction::Mute(id)),
                        ("sound", "Sound", ExceptionAction::Sound(id)),
                        ("reset", "Reset", ExceptionAction::Reset(id)),
                    ],
                    cx,
                )
            })
            .collect()
    }

    fn exception_line(
        &mut self,
        id: &str,
        label: String,
        actions: Vec<(&'static str, &'static str, ExceptionAction)>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div()
            .px(px(16.))
            .py(px(8.))
            .gap(px(8.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::border())
            .child(div().flex_1().min_w_0().truncate().child(label));
        for (key, title, action) in actions {
            let element_id = SharedString::from(format!("{id}-{key}"));
            row = row.child(
                div()
                    .id(element_id)
                    .map(tab_button)
                    .h(px(26.))
                    .px(px(10.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .cursor_pointer()
                    .bg(theme::raised())
                    .child(title)
                    .on_click(cx.listener(move |this, _, _, cx| this.exception_action(action, cx))),
            );
        }
        row.into_any_element()
    }

    fn exception_action(&mut self, action: ExceptionAction, cx: &mut Context<Self>) {
        match action {
            ExceptionAction::Reload => {
                self.alerts.list_ready = false;
                self.alerts.list_error = None;
                self.alerts.list_inflight = false;
                self.ensure_alert_exceptions(cx);
            }
            ExceptionAction::Mute(id) => self.open_chat_alerts(vec![id], cx),
            ExceptionAction::Sound(id) => self.open_chat_sound(id, cx),
            ExceptionAction::Reset(id) => self.commit_reset(id, cx),
        }
    }

    fn ensure_alert_exceptions(&mut self, cx: &mut Context<Self>) {
        if !self.alerts_allowed() {
            return;
        }
        let token = Arc::as_ptr(&self.store.td) as usize;
        let same = self.alerts.list_account == self.account_id && self.alerts.list_td == token;
        if self.alerts.list_inflight || (same && (self.alerts.list_ready || self.alerts.list_error.is_some())) {
            return;
        }
        self.alerts.list_inflight = true;
        self.alerts.list_error = None;
        self.alerts.list_epoch = self.alerts.list_epoch.wrapping_add(1);
        let epoch = self.alerts.list_epoch;
        let account = self.account_id;
        let td = self.store.td.clone();
        let response = td.request(exceptions_request());
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let token = Arc::as_ptr(&td) as usize;
                let current = response_current(
                    epoch,
                    this.alerts.list_epoch,
                    this.account_id == account && this.account_active && !this.app_lock.locked,
                    Arc::ptr_eq(&td, &this.store.td),
                );
                if !current {
                    return;
                }
                this.alerts.list_inflight = false;
                this.alerts.list_account = account;
                this.alerts.list_td = token;
                match result {
                    Ok(value) => {
                        this.alerts.list = parse_exception_ids(&value);
                        this.alerts.list_ready = true;
                        this.alerts.list_error = None;
                    }
                    Err(error) => {
                        this.alerts.list_ready = false;
                        this.alerts.list_error = Some(error.to_string());
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn reload_alert_exceptions(&mut self, cx: &mut Context<Self>) {
        self.alerts.list_ready = false;
        self.alerts.list_error = None;
        self.alerts.list_inflight = false;
        self.alerts.list_account = u32::MAX;
        self.ensure_alert_exceptions(cx);
    }

    fn load_sounds(&mut self, cx: &mut Context<Self>) {
        let epoch = self.alerts.epoch;
        let account = self.account_id;
        let td = self.store.td.clone();
        let chat_id = self.alerts.ids.first().copied().unwrap_or(0);
        let sounds = td.request(sounds_request());
        let chat = td.request(get_chat_request(chat_id));
        cx.spawn(async move |this, cx| {
            let sounds = sounds.await;
            let chat = chat.await;
            this.update(cx, |this, cx| {
                if !this.alerts_live(epoch) || this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                if this.alerts.screen != Screen::Sounds {
                    return;
                }
                match sounds {
                    Ok(value) => {
                        this.alerts.sounds = parse_sounds(&value);
                        this.alerts.sounds_ready = true;
                        this.alerts.sounds_error = None;
                    }
                    Err(error) => {
                        this.alerts.sounds_ready = true;
                        this.alerts.sounds_error = Some(error.to_string());
                    }
                }
                if let Ok(chat) = chat {
                    let settings = &chat["notification_settings"];
                    this.alerts.sound_is_default = settings["use_default_sound"].as_bool().unwrap_or(true);
                    let id = json_i64_loose(&settings["sound_id"]);
                    this.alerts.current_sound = (id != 0).then_some(id);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn commit_mute(&mut self, pick: MutePick, cx: &mut Context<Self>) {
        if self.alerts.busy || !self.alerts_allowed() {
            return;
        }
        let ids = self.alerts.ids.clone();
        self.spawn_patch(ids, cx, move |settings| apply_mute(settings, pick));
    }

    fn commit_sound(&mut self, pick: SoundPick, cx: &mut Context<Self>) {
        if self.alerts.busy || !self.alerts_allowed() || self.alerts.ids.len() != 1 {
            return;
        }
        let ids = self.alerts.ids.clone();
        self.spawn_patch(ids, cx, move |settings| apply_sound(settings, pick));
    }

    fn commit_reset(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.alerts_allowed() || id == 0 {
            return;
        }
        self.alerts.epoch = self.alerts.epoch.wrapping_add(1);
        self.spawn_patch(vec![id], cx, reset_exception);
    }

    fn spawn_patch(&mut self, ids: Vec<i64>, cx: &mut Context<Self>, patch: impl Fn(&mut Value) -> bool + Send + 'static) {
        self.alerts.busy = true;
        let epoch = self.alerts.epoch;
        let account = self.account_id;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut updated = 0usize;
            let mut failed = 0usize;
            for id in ids {
                let proceed = this
                    .update(cx, |this, _| {
                        this.alerts_live(epoch) && this.account_id == account && Arc::ptr_eq(&td, &this.store.td)
                    })
                    .unwrap_or(false);
                if !proceed {
                    return;
                }
                let chat = match td.request(get_chat_request(id)).await {
                    Ok(chat) => chat,
                    Err(_) => {
                        failed += 1;
                        continue;
                    }
                };
                let proceed = this
                    .update(cx, |this, _| {
                        this.alerts_live(epoch) && this.account_id == account && Arc::ptr_eq(&td, &this.store.td)
                    })
                    .unwrap_or(false);
                if !proceed {
                    return;
                }
                let mut settings = chat["notification_settings"].clone();
                if !patch(&mut settings) {
                    failed += 1;
                    continue;
                }
                match td.request(set_chat_request(id, settings)).await {
                    Ok(_) => updated += 1,
                    Err(_) => failed += 1,
                }
            }
            this.update(cx, |this, cx| {
                if !this.alerts_live(epoch) || this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                this.alerts.busy = false;
                if let Some(text) = failure_note(updated, failed) {
                    this.show_notice(text, cx);
                }
                if failed == 0 {
                    this.close_chat_alerts();
                }
                this.reload_alert_exceptions(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

#[derive(Clone, Copy)]
enum ExceptionAction {
    Reload,
    Mute(i64),
    Sound(i64),
    Reset(i64),
}

fn month_label(year: i32, month: u8) -> String {
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
        "November", "December",
    ];
    let name = MONTHS.get(month as usize - 1).copied().unwrap_or("Month");
    format!("{name} {year}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Value {
        json!({
            "@type": "chatNotificationSettings",
            "use_default_mute_for": true,
            "mute_for": 60,
            "use_default_sound": false,
            "sound_id": "42",
            "use_default_show_preview": false,
            "show_preview": false,
            "disable_mention_notifications": true,
            "mute_stories": true
        })
    }

    #[test]
    fn mute_and_sound_leave_unrelated_fields() {
        let mut muted = sample();
        assert!(apply_mute(&mut muted, MutePick::Seconds(3600)));
        assert_eq!(muted["mute_for"], json!(3600));
        assert_eq!(muted["use_default_mute_for"], json!(false));
        assert_eq!(muted["sound_id"], json!("42"));
        assert_eq!(muted["show_preview"], json!(false));
        assert_eq!(muted["disable_mention_notifications"], json!(true));
        assert!(!apply_mute(&mut muted, MutePick::Seconds(0)));
        assert!(!apply_mute(&mut muted, MutePick::Seconds(FOREVER)));
        assert_eq!(muted["mute_for"], json!(3600));
        assert!(apply_mute(&mut muted, MutePick::Forever));
        assert_eq!(muted["mute_for"], json!(FOREVER));
        assert!(apply_mute(&mut muted, MutePick::Unmute));
        assert_eq!(muted["mute_for"], json!(0));
        assert_eq!(muted["use_default_sound"], json!(false));

        let mut sound = sample();
        assert!(apply_sound(&mut sound, SoundPick::Id(99)));
        assert_eq!(sound["use_default_sound"], json!(false));
        assert_eq!(sound["sound_id"], json!(99));
        assert_eq!(sound["mute_for"], json!(60));
        assert_eq!(sound["use_default_mute_for"], json!(true));
        assert!(apply_sound(&mut sound, SoundPick::Default));
        assert_eq!(sound["use_default_sound"], json!(true));
        assert_eq!(sound["sound_id"], json!(99));
        assert!(apply_sound(&mut sound, SoundPick::Id(i64::MAX)));
        assert_eq!(sound["sound_id"], json!(i64::MAX.to_string()));

        let mut broken = json!({"@type": "error", "sound_id": "7"});
        assert!(!apply_mute(&mut broken, MutePick::Unmute));
        assert!(!apply_sound(&mut broken, SoundPick::Default));
        assert!(!reset_exception(&mut broken));
        assert_eq!(broken["sound_id"], json!("7"));
    }

    #[test]
    fn reset_opts_into_defaults_without_dropping_fields() {
        let mut settings = sample();
        assert!(reset_exception(&mut settings));
        for key in DEFAULT_FLAGS {
            assert_eq!(settings[key], json!(true), "{key}");
        }
        assert_eq!(settings["show_preview"], json!(false));
        assert_eq!(settings["sound_id"], json!("42"));
        assert_eq!(settings["mute_stories"], json!(true));
        assert_eq!(settings["disable_mention_notifications"], json!(true));
    }

    #[test]
    fn durations_and_until_reject_bad_spans() {
        assert_eq!(duration_seconds(1, 0), Some(3600));
        assert_eq!(duration_seconds(48, 0), Some(48 * 3600));
        assert_eq!(duration_seconds(0, 0), None);
        assert_eq!(duration_seconds(1, 60), None);
        assert_eq!(duration_seconds(u32::MAX, 0), None);
        assert_eq!(until_seconds(2_000, 1_000), Some(1_000));
        assert_eq!(until_seconds(1_000, 1_000), None);
        assert_eq!(until_seconds(1_000, 2_000), None);
        assert_eq!(until_seconds(i64::from(FOREVER) + 10, 0), None);
    }

    #[test]
    fn civil_time_rejects_impossible_dates_and_dst_gaps() {
        assert!(civil_unix(2026, 2, 31, 12, 0).is_none());
        assert!(civil_unix(2026, 4, 31, 0, 0).is_none());
        assert!(civil_unix(2026, 1, 1, 24, 0).is_none());
        assert!(civil_unix(2026, 13, 1, 0, 0).is_none());
        let noon = civil_unix(2026, 6, 15, 12, 30).unwrap();
        let back = util::local(noon);
        assert_eq!((back.year, back.month, back.day, back.hour, back.minute), (2026, 6, 15, 12, 30));

        let mut saw_gap = false;
        for day in 1..=31 {
            for hour in 0..24 {
                let mut tm: libc::tm = unsafe { std::mem::zeroed() };
                tm.tm_year = 2026 - 1900;
                tm.tm_mon = 2;
                tm.tm_mday = day;
                tm.tm_hour = hour;
                tm.tm_min = 30;
                tm.tm_isdst = -1;
                let stamp = unsafe { libc::mktime(&mut tm) };
                let shifted = tm.tm_hour != hour || tm.tm_mday != day || tm.tm_mon != 2;
                let parsed = civil_unix(2026, 3, day as u8, hour as u32, 30);
                if shifted || stamp < 0 {
                    assert!(parsed.is_none());
                    saw_gap = true;
                } else if let Some(parsed) = parsed {
                    let back = util::local(parsed);
                    assert_eq!((back.hour, back.minute), (hour as u32, 30));
                }
            }
        }
        let _ = saw_gap;
    }

    #[test]
    fn partial_failures_and_stale_replies_are_distinct() {
        assert_eq!(failure_note(2, 0), None);
        assert_eq!(failure_note(0, 1).as_deref(), Some("Couldn’t update 1 chat."));
        assert_eq!(failure_note(0, 2).as_deref(), Some("Couldn’t update 2 chats."));
        assert_eq!(failure_note(3, 1).as_deref(), Some("Updated 3. 1 failed."));
        assert!(response_current(4, 4, true, true));
        assert!(!response_current(4, 5, true, true));
        assert!(!response_current(4, 4, false, true));
        assert!(!response_current(4, 4, true, false));
    }

    #[test]
    fn parsers_keep_ids_and_drop_duplicates() {
        let ids = parse_exception_ids(&json!({"@type": "chats", "chat_ids": [5, "5", 0, -3, "-3"]}));
        assert_eq!(ids, vec![5, -3]);
        let sounds = parse_sounds(&json!({
            "@type": "notificationSounds",
            "notification_sounds": [
                {"@type": "notificationSound", "id": "99", "title": " Glass "},
                {"id": 99, "title": "again"},
                {"id": 0, "title": "none"},
                {"id": 7, "title": "   "}
            ]
        }));
        assert_eq!(sounds.len(), 2);
        assert_eq!(sounds[0].title, "Glass");
        assert_eq!(sounds[1].title, "Sound 7");
        assert_eq!(unique_ids(&[1, 1, 0, 2]), vec![1, 2]);
        assert_eq!(exceptions_request()["compare_sound"], json!(true));
        assert_eq!(sounds_request()["@type"], "getSavedNotificationSounds");
        let set = set_chat_request(3, json!({"@type": "chatNotificationSettings"}));
        assert_eq!(set["chat_id"], json!(3));
        assert_eq!(set["notification_settings"]["@type"], "chatNotificationSettings");
    }
}
