//! Silent sends, scheduled sends, and Saved Messages reminders. A reminder is
//! the same `messageSchedulingStateSendAtDate` on the self chat. Dates reuse
//! `calendar::day_bounds` (the shared month grid only selects the past).
//! Queued messages stay here, loaded with `getChatScheduledMessages`, and
//! are not written into `Store`.

use gpui::{AnyElement, ElementId, FontWeight, SharedString, div, prelude::*};

use super::calendar;
use super::convo::overlay::dialog_row;
use super::widgets::{ic, icon_button, primary_button, tab_button};
use super::*;
use crate::theme::px;

/// Options merged onto `messageSendOptions` without dropping an effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Delivery {
    pub silent: bool,
    pub when: When,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum When {
    Now,
    At(i32),
    Online,
}

impl Delivery {
    pub(super) fn now() -> Self {
        Self { silent: false, when: When::Now }
    }

    pub(super) fn shows_in_history(self) -> bool {
        self.when == When::Now
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Target {
    Text,
    Files,
    Move { chat: i64, message: i64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Closed,
    Menu(Target),
    When(Target),
    Queue,
    Confirm(i64),
}

#[derive(Clone, Debug)]
struct Queued {
    id: i64,
    when: When,
    preview: String,
}

pub(super) struct State {
    screen: Screen,
    chat: i64,
    /// Forum topic (`Some`) or comment thread (`None` topic, `Some` thread).
    topic: Option<i32>,
    thread: Option<i64>,
    items: Vec<Queued>,
    loaded: bool,
    seq: u64,
    /// Open-chat epoch captured with the sheet, so a reopen cannot inherit it.
    epoch: u64,
    /// Attachment preview this sheet was opened for. Text and queue leave it unset.
    preview: Option<u64>,
    year: i32,
    month: u8,
    day: Option<u8>,
    hour: u32,
    minute: u32,
    silent: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            screen: Screen::Closed,
            chat: 0,
            topic: None,
            thread: None,
            items: Vec::new(),
            loaded: false,
            seq: 0,
            epoch: 0,
            preview: None,
            year: 1970,
            month: 1,
            day: None,
            hour: 12,
            minute: 0,
            silent: false,
        }
    }
}

impl State {
    pub(super) fn open(&self) -> bool {
        !matches!(self.screen, Screen::Closed)
    }
}

/// Local civil time as a TDLib `int32` unix date, only when it is still ahead.
pub(super) fn local_stamp(year: i32, month: u8, day: u8, hour: u32, minute: u32) -> Option<i32> {
    if hour > 23 || minute > 59 {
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
    if !same {
        return None;
    }
    let stamp = stamp as i64;
    if stamp <= util::now() {
        return None;
    }
    i32::try_from(stamp).ok()
}

pub(super) fn decorate(request: &mut Value, delivery: Delivery) {
    if !delivery.silent && delivery.when == When::Now {
        return;
    }
    if !request["options"].is_object() {
        request["options"] = json!({"@type": "messageSendOptions"});
    }
    if delivery.silent {
        request["options"]["disable_notification"] = json!(true);
    }
    let state = match delivery.when {
        When::Now => return,
        When::At(send_date) => json!({
            "@type": "messageSchedulingStateSendAtDate",
            "send_date": send_date,
            "repeat_period": 0,
        }),
        When::Online => json!({"@type": "messageSchedulingStateSendWhenOnline"}),
    };
    request["options"]["scheduling_state"] = state;
}

pub(super) fn edit_schedule(chat: i64, message: i64, when: When) -> Value {
    let state = match when {
        When::Now => Value::Null,
        When::At(send_date) => json!({
            "@type": "messageSchedulingStateSendAtDate",
            "send_date": send_date,
            "repeat_period": 0,
        }),
        When::Online => json!({"@type": "messageSchedulingStateSendWhenOnline"}),
    };
    json!({
        "@type": "editMessageSchedulingState",
        "chat_id": chat,
        "message_id": message,
        "scheduling_state": state,
    })
}

pub(super) fn delete_scheduled(chat: i64, message: i64) -> Value {
    json!({"@type": "deleteMessages", "chat_id": chat, "message_ids": [message], "revoke": true})
}

/// Keep messages that belong to the open topic or comment thread.
pub(super) fn in_view(message: &Value, topic: Option<i32>, thread: Option<i64>) -> bool {
    let kind = message["topic_id"]["@type"].as_str();
    let forum = message["topic_id"]["forum_topic_id"].as_i64().unwrap_or(0) as i32;
    let threaded = message["topic_id"]["message_thread_id"].as_i64().unwrap_or(0);
    match (topic, thread) {
        (None, None) => true,
        // General is forum topic 1. A missing topic is the legacy form of that view.
        (Some(1), _) => match kind {
            None => true,
            Some("messageTopicForum") => forum <= 1,
            _ => false,
        },
        (Some(id), _) => kind == Some("messageTopicForum") && forum == id,
        (None, Some(id)) => kind == Some("messageTopicThread") && threaded == id,
    }
}

fn queued_from(messages: &[Value], topic: Option<i32>, thread: Option<i64>) -> Vec<Queued> {
    messages
        .iter()
        .filter(|message| in_view(message, topic, thread))
        .filter_map(|message| {
            let when = match message["scheduling_state"]["@type"].as_str() {
                Some("messageSchedulingStateSendAtDate") => {
                    When::At(message["scheduling_state"]["send_date"].as_i64().unwrap_or(0) as i32)
                }
                Some("messageSchedulingStateSendWhenOnline") => When::Online,
                _ => return None,
            };
            Some(Queued { id: message["id"].as_i64().unwrap_or(0), when, preview: preview(&message["content"]) })
        })
        .collect()
}

fn preview(content: &Value) -> String {
    let text = content["text"]["text"].as_str().or_else(|| content["caption"]["text"].as_str()).unwrap_or("").trim();
    if !text.is_empty() {
        return text.chars().take(80).collect();
    }
    match content["@type"].as_str().unwrap_or("") {
        "messagePhoto" => "Photo",
        "messageVideo" => "Video",
        "messageAnimation" => "GIF",
        "messageDocument" => "File",
        "messageAudio" => "Audio",
        "messageVoiceNote" => "Voice message",
        "messageSticker" => "Sticker",
        _ => "Message",
    }
    .to_string()
}

/// Place captured when the sheet opened. Clicks compare it to the open chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Captured {
    epoch: u64,
    chat: i64,
    topic: Option<i32>,
    thread: Option<i64>,
    preview: Option<u64>,
}

/// True when this account is in front, unlocked, and still on the captured chat.
fn context_held(
    captured: Captured,
    open: Option<(u64, i64)>,
    scope: (Option<i32>, Option<i64>),
    current_preview: Option<u64>,
    active: bool,
    locked: bool,
) -> bool {
    if !active || locked {
        return false;
    }
    let Some((epoch, chat)) = open else { return false };
    captured.epoch == epoch
        && captured.chat == chat
        && captured.topic == scope.0
        && captured.thread == scope.1
        && captured.preview == current_preview
}

fn still_present(ids: &[i64], id: i64) -> bool {
    ids.contains(&id)
}

/// A queued load applies only for the client and sheet generation that started it.
fn queue_result_current(seq_now: u64, seq: u64, chat_now: i64, chat: i64, same_client: bool) -> bool {
    same_client && seq_now == seq && chat_now == chat
}

/// Enter in the composer or caption must not send while a schedule sheet is up.
pub(super) fn immediate_send_allowed(schedule_open: bool) -> bool {
    !schedule_open
}

/// Clock fields for a message already scheduled at a unix date. Online has none.
fn parts_of(when: When) -> Option<(i32, u8, u8, u32, u32)> {
    match when {
        When::At(stamp) => {
            let t = util::local(i64::from(stamp));
            Some((t.year, t.month as u8, t.day as u8, t.hour, t.minute))
        }
        When::Now | When::Online => None,
    }
}

fn day_selectable(year: i32, month: u8, day: u8) -> bool {
    let Some((start, end)) = calendar::day_bounds(year, month, day) else { return false };
    let now = util::now();
    i64::from(end) > now && i64::from(start) < now + 366 * 86_400
}

fn month_index(year: i32, month: u8) -> i32 {
    year * 12 + i32::from(month) - 1
}

impl Hotline {
    pub(super) fn schedule_open(&self) -> bool {
        self.schedule.open()
    }

    /// Drop the sheet when the open chat or topic is no longer the one it captured.
    pub(super) fn schedule_follow_chat(&mut self) {
        if !self.schedule.open() {
            return;
        }
        let (topic, thread) = self.schedule_scope();
        let same = self.store.open.as_ref().is_some_and(|open| {
            open.chat_id == self.schedule.chat && open.epoch == self.schedule.epoch
        }) && topic == self.schedule.topic
            && thread == self.schedule.thread;
        if !same {
            self.close_schedule_sheet();
        }
    }

    /// Escape closes the schedule sheet before the composer or attachment preview.
    pub(super) fn schedule_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        match self.schedule.screen {
            Screen::Closed => false,
            Screen::Confirm(_) => {
                self.schedule.screen = Screen::Queue;
                cx.notify();
                true
            }
            Screen::When(_) | Screen::Menu(_) | Screen::Queue => {
                self.close_schedule_sheet();
                cx.notify();
                true
            }
        }
    }

    pub(super) fn schedule_on_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        if !matches!(self.schedule.screen, Screen::Queue | Screen::Confirm(_)) {
            return;
        }
        let kind = update["@type"].as_str().unwrap_or("");
        if !matches!(
            kind,
            "updateNewMessage" | "updateDeleteMessages" | "updateMessageSendSucceeded" | "updateMessageContent"
        ) {
            return;
        }
        let chat = update["chat_id"].as_i64().or_else(|| update["message"]["chat_id"].as_i64());
        if chat == Some(self.schedule.chat) {
            self.load_queue(cx);
        }
    }

    pub(super) fn open_send_menu(&mut self, target: Target, cx: &mut Context<Self>) {
        if self.editing.is_some() || !self.account_active || self.app_lock.locked || !self.capture_schedule(cx) {
            return;
        }
        self.schedule.preview = match target {
            Target::Files => self.attachments.as_ref().filter(|p| !p.sending).map(|p| p.id()),
            Target::Text | Target::Move { .. } => None,
        };
        if matches!(target, Target::Files) && self.schedule.preview.is_none() {
            return;
        }
        self.schedule.screen = Screen::Menu(target);
        cx.notify();
    }

    pub(super) fn open_schedule_queue(&mut self, cx: &mut Context<Self>) {
        if !self.account_active || self.app_lock.locked || !self.capture_schedule(cx) {
            return;
        }
        self.schedule.preview = None;
        self.schedule.loaded = false;
        self.schedule.items.clear();
        self.schedule.screen = Screen::Queue;
        self.load_queue(cx);
        cx.notify();
    }

    fn capture_schedule(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(open) = &self.store.open else { return false };
        let chat_id = open.chat_id;
        let epoch = open.epoch;
        let secret = self.store.chats.get(&chat_id).is_some_and(|chat| matches!(chat.kind, crate::store::ChatKind::Secret { .. }));
        if secret {
            self.show_notice("Secret chats send immediately.", cx);
            return false;
        }
        let (topic, thread) = self.schedule_scope();
        self.schedule.chat = chat_id;
        self.schedule.topic = topic;
        self.schedule.thread = thread;
        self.schedule.epoch = epoch;
        true
    }

    fn captured(&self) -> Captured {
        Captured {
            epoch: self.schedule.epoch,
            chat: self.schedule.chat,
            topic: self.schedule.topic,
            thread: self.schedule.thread,
            preview: self.schedule.preview,
        }
    }

    fn current_preview(&self, target: Target) -> Option<u64> {
        match target {
            Target::Files => self.attachments.as_ref().map(|preview| preview.id()),
            Target::Text | Target::Move { .. } => None,
        }
    }

    /// Active, unlocked, and still the chat, topic, thread, and file selection captured at open.
    fn context_ok(&self, target: Target) -> bool {
        let open = self.store.open.as_ref().map(|open| (open.epoch, open.chat_id));
        context_held(
            self.captured(),
            open,
            self.schedule_scope(),
            self.current_preview(target),
            self.account_active,
            self.app_lock.locked,
        )
    }

    fn close_schedule_sheet(&mut self) {
        if matches!(self.schedule.screen, Screen::Closed) {
            return;
        }
        self.schedule.screen = Screen::Closed;
        self.schedule.seq = self.schedule.seq.wrapping_add(1);
        self.schedule.loaded = false;
    }

    fn refuse_stale(&mut self, cx: &mut Context<Self>) {
        self.close_schedule_sheet();
        self.show_notice("Conversation changed. Try again.", cx);
    }

    fn seed_when(&mut self, when: When) {
        if let Some((year, month, day, hour, minute)) = parts_of(when) {
            self.schedule.year = year;
            self.schedule.month = month;
            self.schedule.day = Some(day);
            self.schedule.hour = hour;
            self.schedule.minute = minute;
            self.schedule.silent = false;
        } else {
            self.prime_clock();
        }
    }

    fn schedule_scope(&self) -> (Option<i32>, Option<i64>) {
        match self.store.open.as_ref().and_then(|open| open.thread.as_ref()) {
            Some(thread) if thread.topic != 0 => (Some(thread.topic), None),
            Some(thread) => (None, Some(thread.thread_id)),
            None => (None, None),
        }
    }

    fn saved_here(&self) -> bool {
        self.store.chats.get(&self.schedule.chat).is_some_and(|chat| saved_messages(self.store.me, chat.kind))
    }

    fn online_eligible(&self) -> bool {
        if self.saved_here() {
            return false;
        }
        let Some(chat) = self.store.chats.get(&self.schedule.chat) else { return false };
        let crate::store::ChatKind::Private { user_id } = chat.kind else { return false };
        send_when_online(self.store.me, user_id, self.store.users.get(&user_id))
    }

    fn prime_clock(&mut self) {
        let t = util::local(util::now().saturating_add(3600));
        self.schedule.year = t.year;
        self.schedule.month = t.month as u8;
        self.schedule.day = Some(t.day as u8);
        self.schedule.hour = t.hour;
        self.schedule.minute = 0;
        self.schedule.silent = false;
    }

    fn chosen_stamp(&self) -> Option<i32> {
        let day = self.schedule.day?;
        local_stamp(self.schedule.year, self.schedule.month, day, self.schedule.hour, self.schedule.minute)
    }

    fn fire(&mut self, target: Target, delivery: Delivery, cx: &mut Context<Self>) {
        if !self.context_ok(target) {
            self.refuse_stale(cx);
            return;
        }
        let secret = self.store.chats.get(&self.schedule.chat).is_some_and(|chat| {
            matches!(chat.kind, crate::store::ChatKind::Secret { .. })
        });
        let sending = matches!(target, Target::Files) && self.attachments.as_ref().is_some_and(|preview| preview.sending);
        if secret || sending {
            self.refuse_stale(cx);
            return;
        }
        let Some(delivery) = normalize_delivery(self.saved_here(), delivery) else {
            self.show_notice("Pick a time for the reminder.", cx);
            return;
        };
        if let Target::Move { message, .. } = target {
            let ids: Vec<i64> = self.schedule.items.iter().map(|item| item.id).collect();
            if !still_present(&ids, message) {
                self.show_notice("That scheduled message is no longer available.", cx);
                self.schedule.screen = Screen::Queue;
                self.load_queue(cx);
                return;
            }
        }
        if matches!(target, Target::Text) && self.composer.read(cx).text().trim().is_empty() {
            self.show_notice("Write a message first.", cx);
            return;
        }
        self.close_schedule_sheet();
        match target {
            Target::Text => self.dispatch_text(None, delivery, cx),
            Target::Files => self.send_attachments(delivery, cx),
            Target::Move { chat, message } => self.ask_schedule(edit_schedule(chat, message, delivery.when), cx),
        }
    }

    fn ask_schedule(&mut self, request: Value, cx: &mut Context<Self>) {
        let td = self.store.td.clone();
        let account = self.account_id;
        let seq = self.schedule.seq;
        let chat = self.schedule.chat;
        let response = td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let same = this.account_id == account && std::sync::Arc::ptr_eq(&td, &this.store.td);
                if !queue_result_current(this.schedule.seq, seq, this.schedule.chat, chat, same) {
                    return;
                }
                match result {
                    Ok(_) => {
                        if matches!(this.schedule.screen, Screen::Queue | Screen::Confirm(_)) {
                            this.load_queue(cx);
                        }
                        cx.notify();
                    }
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn load_queue(&mut self, cx: &mut Context<Self>) {
        let chat = self.schedule.chat;
        self.schedule.seq = self.schedule.seq.wrapping_add(1);
        let seq = self.schedule.seq;
        let topic = self.schedule.topic;
        let thread = self.schedule.thread;
        let td = self.store.td.clone();
        let account = self.account_id;
        let response = td.request(json!({"@type": "getChatScheduledMessages", "chat_id": chat}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let same = this.account_id == account && std::sync::Arc::ptr_eq(&td, &this.store.td);
                if !queue_result_current(this.schedule.seq, seq, this.schedule.chat, chat, same) {
                    return;
                }
                match result {
                    Ok(value) => {
                        let list = value["messages"].as_array().map(Vec::as_slice).unwrap_or(&[]);
                        this.schedule.items = queued_from(list, topic, thread);
                        this.schedule.loaded = true;
                        cx.notify();
                    }
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_schedule(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.schedule_follow_chat();
        match self.schedule.screen {
            Screen::Closed => None,
            Screen::Menu(target) => Some(self.schedule_menu(target, cx)),
            Screen::When(target) => Some(self.schedule_when(target, cx)),
            Screen::Queue => Some(self.schedule_queue(cx)),
            Screen::Confirm(id) => Some(self.schedule_confirm(id, cx)),
        }
    }

    fn schedule_menu(&mut self, target: Target, cx: &mut Context<Self>) -> AnyElement {
        let offers = send_offers(self.saved_here(), self.online_eligible());
        let mut card = div().w(px(280.)).p(px(8.)).flex().flex_col().gap(px(2.));
        for offer in offers {
            let row = dialog_row(offer_id(*offer), offer_label(*offer), false);
            card = card.child(match offer {
                Offer::Silent => row.on_click(cx.listener(move |this, _, _, cx| {
                    this.fire(target, Delivery { silent: true, when: When::Now }, cx);
                })),
                Offer::Schedule | Offer::Reminder => row.on_click(cx.listener(move |this, _, _, cx| {
                    if !this.context_ok(target) {
                        this.refuse_stale(cx);
                        return;
                    }
                    this.prime_clock();
                    this.schedule.screen = Screen::When(target);
                    cx.notify();
                })),
                Offer::Online => row.on_click(cx.listener(move |this, _, _, cx| {
                    this.fire(target, Delivery { silent: false, when: When::Online }, cx);
                })),
            });
        }
        self.dialog("send-menu", card, |this, _, cx| {
            this.close_schedule_sheet();
            cx.notify();
        }, cx)
    }

    fn schedule_when(&mut self, target: Target, cx: &mut Context<Self>) -> AnyElement {
        let year = self.schedule.year;
        let month = self.schedule.month;
        let selected = self.schedule.day;
        let twelve = self.prefs.twelve_hour;
        let silent = self.schedule.silent;
        let stamp = self.chosen_stamp();
        let moving = matches!(target, Target::Move { .. });
        let saved = self.saved_here();
        let (title, confirm) = when_copy(saved, moving);
        let grid = self.schedule_month(year, month, selected, cx);
        let mut card = div()
            .w(px(320.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child(title))
            .child(grid)
            .child(self.clock_row(twelve, cx));
        if show_silent_toggle(saved, moving) {
            card = card.child(
                dialog_row("schedule-silent", "Send silently", false)
                    .when(silent, |row| row.bg(theme::ACCENT_SOFT))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.schedule.silent = !this.schedule.silent;
                        cx.notify();
                    })),
            );
        }
        card = card.child(
            primary_button("schedule-confirm", confirm, stamp.is_none()).on_click(
                cx.listener(move |this, _, _, cx| {
                    let Some(send_date) = this.chosen_stamp() else {
                        this.show_notice("Pick a time in the future.", cx);
                        return;
                    };
                    let silent = this.schedule.silent && !matches!(target, Target::Move { .. });
                    this.fire(target, Delivery { silent, when: When::At(send_date) }, cx);
                }),
            ),
        );
        self.dialog("schedule-when", card, |this, _, cx| {
            this.close_schedule_sheet();
            cx.notify();
        }, cx)
    }

    fn schedule_month(&mut self, year: i32, month: u8, selected: Option<u8>, cx: &mut Context<Self>) -> AnyElement {
        let lead = calendar::day_bounds(year, month, 1)
            .map(|(start, _)| util::local(i64::from(start)).weekday)
            .unwrap_or(0) as i32;
        let days = (1..=31).filter(|day| calendar::day_bounds(year, month, *day).is_some()).count() as i32;
        let header = div().flex().items_center().child(self.month_step(-1, "‹", cx)).child(
            div().flex_1().text_center().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(month_name(year, month)),
        )        .child(self.month_step(1, "›", cx));
        let mut cells = Vec::new();
        for slot in 0..42 {
            let day = slot - lead + 1;
            if day < 1 || day > days {
                cells.push(div().size(px(32.)).into_any_element());
                continue;
            }
            let day = day as u8;
            let on = selected == Some(day);
            let ok = day_selectable(year, month, day);
            let id = SharedString::from(format!("sched-{year}-{month}-{day}"));
            let mut cell = div()
                .id(id)
                .size(px(32.))
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .text_size(px(12.))
                .child(day.to_string());
            if ok {
                cell = cell.map(tab_button).cursor_pointer().when(on, |s| s.bg(theme::ACCENT).text_color(gpui::white())).when(!on, |s| {
                    s.hover(|s| s.bg(theme::hexa(0xffffff, 0.07)))
                }).on_click(cx.listener(move |this, _, _, cx| {
                    this.schedule.day = Some(day);
                    cx.notify();
                }));
            } else {
                cell = cell.text_color(theme::TEXT_FAINT);
            }
            cells.push(cell.into_any_element());
        }
        div().flex().flex_col().gap(px(4.)).child(header).child(div().flex().flex_wrap().w(px(224.)).children(cells)).into_any_element()
    }

    fn month_step(&mut self, delta: i32, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let year = self.schedule.year;
        let month = self.schedule.month;
        let next = month_index(year, month) + delta;
        let next_year = next.div_euclid(12);
        let next_month = (next.rem_euclid(12) + 1) as u8;
        let id = SharedString::from(format!("sched-month-{delta}"));
        div()
            .id(id)
            .map(tab_button)
            .size(px(28.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.schedule.year = next_year;
                this.schedule.month = next_month;
                this.schedule.day = None;
                cx.notify();
            }))
            .into_any_element()
    }

    fn clock_row(&mut self, twelve: bool, cx: &mut Context<Self>) -> AnyElement {
        let hour = self.schedule.hour;
        let minute = self.schedule.minute;
        let shown = if twelve { (hour + 11) % 12 + 1 } else { hour };
        let label = if twelve {
            format!("{shown}:{:02} {}", minute, if hour < 12 { "AM" } else { "PM" })
        } else {
            format!("{hour:02}:{minute:02}")
        };
        div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(step_button("sched-earlier", "−", cx, |this| bump_clock(this, -15)))
            .child(div().min_w(px(88.)).text_center().font_weight(FontWeight::SEMIBOLD).child(label))
            .child(step_button("sched-later", "+", cx, |this| bump_clock(this, 15)))
            .into_any_element()
    }

    fn schedule_queue(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let loaded = self.schedule.loaded;
        let items = self.schedule.items.clone();
        let copy = queue_copy(self.saved_here());
        let mut list = div().id("scheduled-list").flex().flex_col().gap(px(8.)).max_h(px(360.)).overflow_y_scroll();
        if !loaded {
            list = list.child(div().text_color(theme::TEXT_DIM).child(copy.loading));
        } else if items.is_empty() {
            list = list.child(div().text_color(theme::TEXT_DIM).child(copy.empty));
        }
        for item in items {
            let id = item.id;
            let when = match item.when {
                When::At(date) => util::full_timestamp(i64::from(date)),
                When::Online => "When online".to_string(),
                When::Now => continue,
            };
            list = list.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .py(px(6.))
                    .child(div().truncate().child(item.preview))
                    .child(div().text_size(px(12.)).text_color(theme::TEXT_DIM).child(when))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(text_button(ElementId::NamedInteger("sched-move".into(), id as u64), "Reschedule").on_click(cx.listener(move |this, _, _, cx| {
                                let target = Target::Move { chat: this.schedule.chat, message: id };
                                if !this.context_ok(target) {
                                    this.refuse_stale(cx);
                                    return;
                                }
                                let Some(when) = this.schedule.items.iter().find(|item| item.id == id).map(|item| item.when) else {
                                    this.show_notice("That scheduled message is no longer available.", cx);
                                    this.load_queue(cx);
                                    return;
                                };
                                this.seed_when(when);
                                this.schedule.screen = Screen::When(target);
                                cx.notify();
                            })))
                            .child(text_button(ElementId::NamedInteger("sched-now".into(), id as u64), "Send now").on_click(cx.listener(move |this, _, _, cx| {
                                let chat = this.schedule.chat;
                                let target = Target::Move { chat, message: id };
                                if !this.context_ok(target) {
                                    this.refuse_stale(cx);
                                    return;
                                }
                                if !this.schedule.items.iter().any(|item| item.id == id) {
                                    this.show_notice("That scheduled message is no longer available.", cx);
                                    this.load_queue(cx);
                                    return;
                                }
                                this.ask_schedule(edit_schedule(chat, id, When::Now), cx);
                            })))
                            .child(text_button(ElementId::NamedInteger("sched-delete".into(), id as u64), copy.destroy).on_click(cx.listener(move |this, _, _, cx| {
                                let target = Target::Move { chat: this.schedule.chat, message: id };
                                if !this.context_ok(target) {
                                    this.refuse_stale(cx);
                                    return;
                                }
                                if !this.schedule.items.iter().any(|item| item.id == id) {
                                    this.show_notice("That scheduled message is no longer available.", cx);
                                    this.load_queue(cx);
                                    return;
                                }
                                this.schedule.screen = Screen::Confirm(id);
                                cx.notify();
                            }))),
                    ),
            );
        }
        let card = div()
            .w(px(380.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div().flex().items_center().child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child(copy.title)).child(
                    icon_button("close-scheduled", ic::CLOSE, 28.).on_click(cx.listener(|this, _, _, cx| {
                        this.close_schedule_sheet();
                        cx.notify();
                    })),
                ),
            )
            .child(list);
        self.dialog("scheduled-queue", card, |this, _, cx| {
            this.close_schedule_sheet();
            cx.notify();
        }, cx)
    }

    fn schedule_confirm(&mut self, id: i64, cx: &mut Context<Self>) -> AnyElement {
        let copy = queue_copy(self.saved_here());
        let card = div()
            .w(px(320.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(copy.confirm))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(12.))
                    .child(text_button("sched-keep", "Keep").on_click(cx.listener(|this, _, _, cx| {
                        this.schedule.screen = Screen::Queue;
                        cx.notify();
                    })))
                    .child(text_button("sched-confirm-delete", copy.destroy).on_click(cx.listener(move |this, _, _, cx| {
                        let target = Target::Move { chat: this.schedule.chat, message: id };
                        if !this.context_ok(target) {
                            this.refuse_stale(cx);
                            return;
                        }
                        if !this.schedule.items.iter().any(|item| item.id == id) {
                            this.schedule.screen = Screen::Queue;
                            this.show_notice("That scheduled message is no longer available.", cx);
                            this.load_queue(cx);
                            return;
                        }
                        let chat = this.schedule.chat;
                        this.schedule.screen = Screen::Queue;
                        this.ask_schedule(delete_scheduled(chat, id), cx);
                    }))),
            );
        self.dialog("scheduled-delete", card, |this, _, cx| {
            this.schedule.screen = Screen::Queue;
            cx.notify();
        }, cx)
    }
}

fn bump_clock(this: &mut Hotline, minutes: i32) {
    let total = this.schedule.hour as i32 * 60 + this.schedule.minute as i32 + minutes;
    let total = total.rem_euclid(24 * 60);
    this.schedule.hour = (total / 60) as u32;
    this.schedule.minute = (total % 60) as u32;
}

fn step_button(
    id: &'static str,
    label: &'static str,
    cx: &mut Context<Hotline>,
    bump: impl Fn(&mut Hotline) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .map(tab_button)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .cursor_pointer()
        .hover(|s| s.bg(theme::hexa(0xffffff, 0.07)))
        .child(label)
        .on_click(cx.listener(move |this, _, _, cx| {
            bump(this);
            cx.notify();
        }))
}

fn text_button(id: impl Into<gpui::ElementId>, label: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .map(tab_button)
        .px(px(8.))
        .py(px(6.))
        .rounded(px(8.))
        .text_size(px(13.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::hexa(0xffffff, 0.07)))
        .child(label)
}

/// Saved Messages is the private chat with the signed-in user.
pub(super) fn saved_messages(me: i64, kind: crate::store::ChatKind) -> bool {
    matches!(kind, crate::store::ChatKind::Private { user_id } if user_id == me)
}

/// What the send menu may offer. Saved Messages is a dated reminder only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Offer {
    Silent,
    Schedule,
    Reminder,
    Online,
}

pub(super) fn send_offers(saved: bool, online: bool) -> &'static [Offer] {
    if saved {
        &[Offer::Reminder]
    } else if online {
        &[Offer::Silent, Offer::Schedule, Offer::Online]
    } else {
        &[Offer::Silent, Offer::Schedule]
    }
}

pub(super) fn offer_label(offer: Offer) -> &'static str {
    match offer {
        Offer::Silent => "Send silently",
        Offer::Schedule => "Schedule message",
        Offer::Reminder => "Set a reminder",
        Offer::Online => "Send when online",
    }
}

pub(super) fn offer_id(offer: Offer) -> &'static str {
    match offer {
        Offer::Silent => "send-silent",
        Offer::Schedule | Offer::Reminder => "send-schedule",
        Offer::Online => "send-online",
    }
}

/// Tooltip on the composer send button. Hidden while editing or when the field
/// is empty, because a left click then records or saves instead of sending.
pub(super) fn send_tooltip(saved: bool, editing: bool, empty: bool) -> Option<&'static str> {
    (saved && !editing && !empty).then_some("Right-click to set a reminder")
}

/// Caption beside the attachment Send button in Saved Messages.
pub(super) fn attachment_schedule_label(saved: bool) -> Option<&'static str> {
    saved.then_some("Right-click to set a reminder")
}

pub(super) struct QueueCopy {
    pub title: &'static str,
    pub loading: &'static str,
    pub empty: &'static str,
    pub confirm: &'static str,
    pub destroy: &'static str,
}

pub(super) fn queue_copy(saved: bool) -> QueueCopy {
    if saved {
        QueueCopy {
            title: "Reminders",
            loading: "Loading reminders…",
            empty: "No reminders",
            confirm: "Cancel this reminder?",
            destroy: "Cancel",
        }
    } else {
        QueueCopy {
            title: "Scheduled",
            loading: "Loading scheduled messages…",
            empty: "No scheduled messages",
            confirm: "Delete this scheduled message?",
            destroy: "Delete",
        }
    }
}

/// Title and confirm button for the date sheet.
pub(super) fn when_copy(saved: bool, moving: bool) -> (&'static str, &'static str) {
    if moving {
        ("Reschedule", "Reschedule")
    } else if saved {
        ("Set a reminder", "Set reminder")
    } else {
        ("Schedule message", "Schedule")
    }
}

pub(super) fn show_silent_toggle(saved: bool, moving: bool) -> bool {
    !saved && !moving
}

/// Drop silent and when-online for Saved Messages. Dated reminders stay.
pub(super) fn normalize_delivery(saved: bool, mut delivery: Delivery) -> Option<Delivery> {
    if !saved {
        return Some(delivery);
    }
    if matches!(delivery.when, When::Online) {
        return None;
    }
    delivery.silent = false;
    Some(delivery)
}

/// Send when online only for another person whose exact last-seen time is known.
fn send_when_online(me: i64, user_id: i64, user: Option<&crate::store::User>) -> bool {
    user_id != me
        && user.is_some_and(|user| {
            !user.is_bot
                && !user.is_deleted
                && matches!(user.status, crate::store::Status::Offline(seen) if seen > 0)
        })
}

fn month_name(year: i32, month: u8) -> String {
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September", "October",
        "November", "December",
    ];
    match MONTHS.get(month.wrapping_sub(1) as usize) {
        Some(name) => format!("{name} {year}"),
        None => format!("{year}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decorate_merges_effect_silent_and_schedule() {
        let mut request = json!({
            "@type": "sendMessage",
            "chat_id": 3,
            "options": {"@type": "messageSendOptions", "effect_id": "9"},
            "topic_id": {"@type": "messageTopicForum", "forum_topic_id": 4},
            "reply_to": {"@type": "inputMessageReplyToMessage", "message_id": 8},
        });
        decorate(&mut request, Delivery::now());
        assert!(request["options"]["scheduling_state"].is_null());
        assert_eq!(request["options"]["effect_id"], "9");
        decorate(&mut request, Delivery { silent: true, when: When::At(1_900_000_000) });
        assert_eq!(request["options"]["disable_notification"], true);
        assert_eq!(request["options"]["scheduling_state"]["@type"], "messageSchedulingStateSendAtDate");
        assert_eq!(request["options"]["scheduling_state"]["send_date"], 1_900_000_000);
        assert_eq!(request["options"]["effect_id"], "9");
        assert_eq!(request["topic_id"]["forum_topic_id"], 4);
        assert_eq!(request["reply_to"]["message_id"], 8);
        decorate(&mut request, Delivery { silent: false, when: When::Online });
        assert_eq!(request["options"]["scheduling_state"]["@type"], "messageSchedulingStateSendWhenOnline");
        assert_eq!(request["options"]["effect_id"], "9");
    }

    #[test]
    fn queue_keeps_the_open_topic_and_builds_actions() {
        let messages = vec![
            json!({"id": 1, "topic_id": {"@type": "messageTopicForum", "forum_topic_id": 7},
                "scheduling_state": {"@type": "messageSchedulingStateSendAtDate", "send_date": 1_900_000_000},
                "content": {"@type": "messageText", "text": {"text": "later"}}}),
            json!({"id": 2, "topic_id": {"@type": "messageTopicForum", "forum_topic_id": 1},
                "scheduling_state": {"@type": "messageSchedulingStateSendWhenOnline"},
                "content": {"@type": "messagePhoto", "caption": {"text": ""}}}),
            json!({"id": 3, "topic_id": {"@type": "messageTopicThread", "message_thread_id": 40},
                "scheduling_state": {"@type": "messageSchedulingStateSendAtDate", "send_date": 1_800_000_000},
                "content": {"@type": "messageText", "text": {"text": "thread"}}}),
            json!({"id": 4,
                "scheduling_state": {"@type": "messageSchedulingStateSendWhenOnline"},
                "content": {"@type": "messageText", "text": {"text": "legacy"}}}),
            json!({"id": 5, "topic_id": {"@type": "messageTopicDirectMessages", "direct_messages_chat_topic_id": 1},
                "scheduling_state": {"@type": "messageSchedulingStateSendWhenOnline"},
                "content": {"@type": "messageText", "text": {"text": "direct"}}}),
            json!({"id": 6, "topic_id": {"@type": "messageTopicSavedMessages", "saved_messages_topic_id": 1},
                "scheduling_state": {"@type": "messageSchedulingStateSendWhenOnline"},
                "content": {"@type": "messageText", "text": {"text": "saved"}}}),
        ];
        let topic = queued_from(&messages, Some(7), None);
        assert_eq!(topic.len(), 1);
        assert_eq!(topic[0].preview, "later");
        assert!(matches!(topic[0].when, When::At(1_900_000_000)));
        let general = queued_from(&messages, Some(1), None);
        assert_eq!(general.iter().map(|item| item.id).collect::<Vec<_>>(), [2, 4]);
        assert_eq!(general[0].preview, "Photo");
        let thread = queued_from(&messages, None, Some(40));
        assert_eq!(thread[0].id, 3);
        assert_eq!(edit_schedule(5, 1, When::Now)["scheduling_state"], Value::Null);
        assert_eq!(edit_schedule(5, 1, When::Now)["@type"], "editMessageSchedulingState");
        assert_eq!(delete_scheduled(5, 1)["message_ids"][0], 1);
        assert_eq!(delete_scheduled(5, 1)["revoke"], true);
    }

    #[test]
    fn send_when_online_needs_a_known_offline_person() {
        let mut person = crate::store::User {
            first_name: "Ada".into(),
            last_name: "".into(),
            name: "Ada".into(),
            username: "".into(),
            phone: "".into(),
            photo: None,
            accent: 0,
            status: crate::store::Status::Offline(1_700_000_000),
            is_bot: false,
            is_contact: false,
            is_deleted: false,
            premium: false,
            verified: false,
            emoji_status: Default::default(),
        };
        assert!(send_when_online(1, 2, Some(&person)));
        assert!(!send_when_online(2, 2, Some(&person)), "saved messages");
        person.is_bot = true;
        assert!(!send_when_online(1, 2, Some(&person)));
        person.is_bot = false;
        person.is_deleted = true;
        assert!(!send_when_online(1, 2, Some(&person)));
        person.is_deleted = false;
        for status in [
            crate::store::Status::Online,
            crate::store::Status::Offline(0),
            crate::store::Status::Offline(-1),
            crate::store::Status::Recently,
            crate::store::Status::LastWeek,
            crate::store::Status::LastMonth,
            crate::store::Status::Unknown,
        ] {
            person.status = status;
            assert!(!send_when_online(1, 2, Some(&person)));
        }
        assert!(!send_when_online(1, 2, None));
    }

    #[test]
    fn stamp_rejects_the_past_and_accepts_a_real_future_day() {
        assert!(local_stamp(1999, 1, 1, 12, 0).is_none());
        assert!(local_stamp(2035, 6, 15, 15, 45).is_some());
        assert!(local_stamp(2035, 2, 31, 0, 0).is_none());
    }

    fn sample() -> Captured {
        Captured { epoch: 4, chat: 10, topic: Some(7), thread: None, preview: None }
    }

    #[test]
    fn click_requires_the_captured_place_and_an_unlocked_account() {
        let captured = sample();
        let scope = (Some(7), None);
        assert!(context_held(captured, Some((4, 10)), scope, None, true, false));
        assert!(!context_held(captured, Some((5, 10)), scope, None, true, false), "reopened chat");
        assert!(!context_held(captured, Some((4, 11)), scope, None, true, false));
        assert!(!context_held(captured, Some((4, 10)), (Some(8), None), None, true, false));
        assert!(!context_held(captured, Some((4, 10)), (None, Some(3)), None, true, false));
        assert!(!context_held(captured, None, scope, None, true, false));
        assert!(!context_held(captured, Some((4, 10)), scope, None, false, false), "inactive account");
        assert!(!context_held(captured, Some((4, 10)), scope, None, true, true), "locked");
        let files = Captured { preview: Some(9), ..captured };
        assert!(context_held(files, Some((4, 10)), scope, Some(9), true, false));
        assert!(!context_held(files, Some((4, 10)), scope, Some(10), true, false), "new selection");
        assert!(!context_held(files, Some((4, 10)), scope, None, true, false));
    }

    #[test]
    fn reschedule_keeps_the_queued_date_and_ignores_a_missing_row() {
        let dated = When::At(1_900_000_000);
        let parts = parts_of(dated).unwrap();
        let local = util::local(1_900_000_000);
        assert_eq!(parts, (local.year, local.month as u8, local.day as u8, local.hour, local.minute));
        assert!(parts_of(When::Online).is_none());
        assert!(parts_of(When::At(1_800_000_000)) != Some(parts));
        assert!(still_present(&[1, 2], 2));
        assert!(!still_present(&[1, 2], 9));
        assert!(!still_present(&[], 1));
    }

    #[test]
    fn dismissed_or_switched_client_drops_a_queued_load() {
        assert!(queue_result_current(3, 3, 10, 10, true));
        assert!(!queue_result_current(4, 3, 10, 10, true), "dismiss bumps the generation");
        assert!(!queue_result_current(3, 3, 11, 10, true));
        assert!(!queue_result_current(3, 3, 10, 10, false));
        assert!(!immediate_send_allowed(true));
        assert!(immediate_send_allowed(false));
    }

    #[test]
    fn saved_messages_is_a_dated_reminder_only() {
        use crate::store::ChatKind;
        assert!(saved_messages(7, ChatKind::Private { user_id: 7 }));
        assert!(!saved_messages(7, ChatKind::Private { user_id: 8 }));
        assert!(!saved_messages(7, ChatKind::BasicGroup { id: 7 }));
        assert_eq!(send_offers(true, true), &[Offer::Reminder]);
        assert_eq!(offer_label(Offer::Reminder), "Set a reminder");
        assert_eq!(send_offers(false, true), &[Offer::Silent, Offer::Schedule, Offer::Online]);
        assert_eq!(send_offers(false, false), &[Offer::Silent, Offer::Schedule]);
        assert!(send_offers(false, false).iter().all(|offer| *offer != Offer::Reminder));
        assert_eq!(send_tooltip(true, false, false), Some("Right-click to set a reminder"));
        assert_eq!(send_tooltip(true, true, false), None);
        assert_eq!(send_tooltip(true, false, true), None);
        assert_eq!(send_tooltip(false, false, false), None);
        assert_eq!(attachment_schedule_label(true), Some("Right-click to set a reminder"));
        assert_eq!(attachment_schedule_label(false), None);
        assert_eq!(when_copy(true, false), ("Set a reminder", "Set reminder"));
        assert_eq!(when_copy(true, true), ("Reschedule", "Reschedule"));
        assert_eq!(when_copy(false, false), ("Schedule message", "Schedule"));
        assert!(!show_silent_toggle(true, false));
        assert!(show_silent_toggle(false, false));
        assert!(!show_silent_toggle(false, true));
        let dated = Delivery { silent: true, when: When::At(1_900_000_000) };
        let kept = normalize_delivery(true, dated).unwrap();
        assert!(!kept.silent);
        assert_eq!(kept.when, When::At(1_900_000_000));
        assert!(normalize_delivery(true, Delivery { silent: false, when: When::Online }).is_none());
        assert_eq!(normalize_delivery(false, dated), Some(dated));
        let reminders = queue_copy(true);
        assert_eq!(reminders.title, "Reminders");
        assert_eq!(reminders.empty, "No reminders");
        assert_eq!(reminders.confirm, "Cancel this reminder?");
        assert_eq!(reminders.destroy, "Cancel");
        let scheduled = queue_copy(false);
        assert_eq!(scheduled.title, "Scheduled");
        assert_eq!(scheduled.destroy, "Delete");
        assert_eq!(scheduled.confirm, "Delete this scheduled message?");
    }
}
