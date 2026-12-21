//! Translate a message, copy its t.me link, or report it.
//! Reporting follows `reportChat` until Telegram says the report is filed.
//! Nothing here sends a chat message.

use crate::theme::px;
use gpui::{AnyElement, ClipboardItem, Context, ElementId, Entity, FocusHandle, Focusable, SharedString, Stateful, Window, deferred, div, prelude::*};
use gpui::Div;
use serde_json::{Value, json};

use super::Hotline;
use crate::{input::TextInput, store::ChatKind, theme};

/// Languages the translate dialog offers. The code is what TDLib receives.
pub(super) const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("es", "Spanish"),
    ("fr", "French"),
    ("de", "German"),
    ("pt", "Portuguese"),
    ("it", "Italian"),
    ("ru", "Russian"),
    ("uk", "Ukrainian"),
    ("ar", "Arabic"),
    ("hi", "Hindi"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
    ("ko", "Korean"),
    ("tr", "Turkish"),
    ("id", "Indonesian"),
];

const REPORT_TEXT_MAX: usize = 1024;
/// Automatic `reportChat` continuations. A stuck reply cannot loop.
const REPORT_HOPS: u8 = 4;

/// What the menu may guess before `getMessageProperties` returns.
#[derive(Clone, Copy)]
pub(super) struct ToolChat {
    pub secret: bool,
    pub protected: bool,
    pub sent: bool,
    pub service: bool,
    pub has_text: bool,
}

/// What Telegram's property flags allow, plus content checks for translation.
#[derive(Clone, Copy)]
pub(super) struct ToolAnswer {
    pub secret: bool,
    pub protected: bool,
    pub service: bool,
    pub has_text: bool,
    pub can_get_link: bool,
    pub can_report: bool,
    pub can_spam: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ToolFlags {
    pub translate: bool,
    pub link: bool,
    pub report: bool,
    pub spam: bool,
}

pub(super) fn fallback_tools(chat: ToolChat) -> ToolFlags {
    let visible = chat.sent && !chat.service && !chat.secret;
    ToolFlags {
        translate: visible && chat.has_text && !chat.protected,
        // Link, report, and spam wait for getMessageProperties.
        link: false,
        report: false,
        spam: false,
    }
}

pub(super) fn answered_tools(chat: ToolAnswer) -> ToolFlags {
    let hidden = chat.secret;
    ToolFlags {
        translate: !hidden && !chat.protected && !chat.service && chat.has_text,
        link: !hidden && chat.can_get_link,
        report: !hidden && chat.can_report,
        spam: !hidden && chat.can_spam,
    }
}

pub(super) fn language_ok(code: &str) -> bool {
    LANGUAGES.iter().any(|(known, _)| *known == code)
}

pub(super) fn translate_request(chat_id: i64, message_id: i64, code: &str) -> Option<Value> {
    if !language_ok(code) {
        return None;
    }
    Some(json!({
        "@type": "translateMessageText",
        "chat_id": chat_id,
        "message_id": message_id,
        "to_language_code": code,
        "tone": "",
    }))
}

pub(super) fn link_request(chat_id: i64, message_id: i64, in_thread: bool) -> Value {
    json!({
        "@type": "getMessageLink",
        "chat_id": chat_id,
        "message_id": message_id,
        "media_timestamp": 0,
        "checklist_task_id": 0,
        "poll_option_id": "",
        "for_album": false,
        "in_message_thread": in_thread,
    })
}

pub(super) fn spam_request(supergroup_id: i64, message_id: i64) -> Value {
    json!({
        "@type": "reportSupergroupSpam",
        "supergroup_id": supergroup_id,
        "message_ids": [message_id],
    })
}

/// A link may be written only while the account is signed in and the app is unlocked.
pub(super) fn may_write_link(locked: bool, ready: bool) -> bool {
    !locked && ready
}

/// `true` while the chat the action started in is still the open window.
pub(super) fn chat_fresh(open: Option<(i64, u64)>, chat_id: i64, epoch: u64) -> bool {
    open == Some((chat_id, epoch))
}

pub(super) fn link_url(value: &Value) -> Option<String> {
    let link = value["link"].as_str()?.trim();
    if link.starts_with("https://") || link.starts_with("http://") { Some(link.to_string()) } else { None }
}

pub(super) fn translated_text(value: &Value) -> Option<String> {
    let text = value["text"].as_str()?.trim();
    if text.is_empty() { None } else { Some(text.to_string()) }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReportOption {
    pub id: String,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ReportStep {
    Options { title: String, options: Vec<ReportOption> },
    Text { option_id: String, optional: bool },
    Messages,
    Done,
    Failed(String),
}

pub(super) fn report_step(value: &Value) -> ReportStep {
    match value["@type"].as_str() {
        Some("reportChatResultOk") => ReportStep::Done,
        Some("reportChatResultOptionRequired") => {
            let options = value["options"].as_array().map(|rows| {
                rows.iter().filter_map(|row| {
                    let id = row["id"].as_str()?.to_string();
                    let text = row["text"].as_str()?.to_string();
                    if id.is_empty() || text.is_empty() { None } else { Some(ReportOption { id, text }) }
                }).collect::<Vec<_>>()
            }).unwrap_or_default();
            if options.is_empty() {
                ReportStep::Failed("Telegram didn’t offer a report reason.".into())
            } else {
                ReportStep::Options { title: value["title"].as_str().unwrap_or("Report").to_string(), options }
            }
        }
        Some("reportChatResultTextRequired") => ReportStep::Text {
            option_id: value["option_id"].as_str().unwrap_or("").to_string(),
            optional: value["is_optional"].as_bool().unwrap_or(false),
        },
        Some("reportChatResultMessagesRequired") => ReportStep::Messages,
        Some("error") => ReportStep::Failed(value["message"].as_str().unwrap_or("Couldn’t report this message.").to_string()),
        _ => ReportStep::Failed("Couldn’t report this message.".into()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ReportDraft {
    pub option_id: String,
    pub text: String,
    /// Already continued once for `reportChatResultMessagesRequired`.
    pub asked_messages: bool,
    pub hops: u8,
}

impl ReportDraft {
    pub(super) fn start() -> Self {
        Self { option_id: String::new(), text: String::new(), asked_messages: false, hops: 0 }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ReportContinue {
    /// Send this `reportChat` body. The caller must already have confirmed.
    Request(Value),
    Wait,
    Finish,
    Stop(String),
}

pub(super) fn report_body(chat_id: i64, message_id: i64, draft: &ReportDraft) -> Value {
    json!({
        "@type": "reportChat",
        "chat_id": chat_id,
        "option_id": draft.option_id,
        "message_ids": [message_id],
        "text": draft.text,
    })
}

/// Apply one `reportChat` result. `message_id` is the message the user confirmed.
pub(super) fn after_report(step: ReportStep, mut draft: ReportDraft, chat_id: i64, message_id: i64) -> (ReportDraft, ReportContinue) {
    match step {
        ReportStep::Done => (draft, ReportContinue::Finish),
        ReportStep::Failed(reason) => (draft, ReportContinue::Stop(reason)),
        ReportStep::Options { .. } | ReportStep::Text { .. } => (draft, ReportContinue::Wait),
        ReportStep::Messages => {
            if draft.asked_messages || draft.hops >= REPORT_HOPS {
                return (draft, ReportContinue::Stop("Telegram kept asking for the message.".into()));
            }
            draft.asked_messages = true;
            draft.hops += 1;
            let body = report_body(chat_id, message_id, &draft);
            (draft, ReportContinue::Request(body))
        }
    }
}

/// User picked a reason. That click is the confirmation for the next call.
pub(super) fn choose_option(mut draft: ReportDraft, option_id: &str, chat_id: i64, message_id: i64) -> Option<(ReportDraft, Value)> {
    if option_id.is_empty() || draft.hops >= REPORT_HOPS {
        return None;
    }
    draft.option_id = option_id.to_string();
    draft.text.clear();
    draft.hops += 1;
    let body = report_body(chat_id, message_id, &draft);
    Some((draft, body))
}

/// User submitted the details field, including an explicit empty optional note.
pub(super) fn submit_details(mut draft: ReportDraft, text: &str, optional: bool, chat_id: i64, message_id: i64) -> Result<(ReportDraft, Value), &'static str> {
    let text = text.trim();
    if text.is_empty() && !optional {
        return Err("Add a short description.");
    }
    if text.chars().count() > REPORT_TEXT_MAX {
        return Err("That description is too long.");
    }
    if draft.hops >= REPORT_HOPS {
        return Err("Couldn’t report this message.");
    }
    draft.text = text.to_string();
    draft.hops += 1;
    let body = report_body(chat_id, message_id, &draft);
    Ok((draft, body))
}

enum Session {
    Translate {
        chat_id: i64,
        epoch: u64,
        message_id: i64,
        language: usize,
        busy: bool,
        result: Option<String>,
        error: Option<String>,
    },
    Report {
        chat_id: i64,
        epoch: u64,
        message_id: i64,
        draft: ReportDraft,
        phase: ReportPhase,
        busy: bool,
    },
    Spam {
        chat_id: i64,
        epoch: u64,
        supergroup_id: i64,
        message_id: i64,
        busy: bool,
    },
}

enum ReportPhase {
    Confirm,
    Options { title: String, options: Vec<ReportOption> },
    Text { optional: bool },
}

pub(super) struct State {
    session: Option<Session>,
    /// Bumped on open, cancel, and each accepted reply so a late reply is ignored.
    seq: u64,
    focus: FocusHandle,
    /// Focus to restore when the dialog closes.
    return_focus: Option<FocusHandle>,
    /// Focus the panel once, until the details field should take it.
    focus_dialog: bool,
    pub(super) note: Entity<TextInput>,
    focus_note: bool,
}

impl State {
    pub(super) fn new(cx: &mut Context<Hotline>) -> Self {
        Self {
            session: None,
            seq: 0,
            focus: cx.focus_handle(),
            return_focus: None,
            focus_dialog: false,
            note: cx.new(|cx| TextInput::new(cx, "Add details").multiline(4)),
            focus_note: false,
        }
    }
}

impl Hotline {
    pub(super) fn message_tools_open(&self) -> bool {
        self.message_tools.session.is_some()
    }

    pub(super) fn close_message_tools(&mut self, cx: &mut Context<Self>) {
        if self.message_tools.session.take().is_some() {
            self.message_tools.seq += 1;
            self.message_tools.note.update(cx, |input, cx| input.clear(cx));
            cx.notify();
        }
    }

    pub(super) fn confirm_message_tool(&mut self, cx: &mut Context<Self>) {
        match self.message_tools.session {
            Some(Session::Translate { .. }) => self.run_translate(cx),
            Some(Session::Report { phase: ReportPhase::Confirm, .. }) => self.begin_report(cx),
            Some(Session::Report { phase: ReportPhase::Text { optional }, .. }) => self.send_report_text(optional, cx),
            Some(Session::Spam { .. }) => self.confirm_spam(cx),
            _ => {}
        }
    }

    pub(super) fn open_translate(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some((chat_id, epoch)) = self.tool_target(message_id, |props| props.translate) else { return };
        self.menu = None;
        self.arm_tool_focus();
        self.message_tools.seq += 1;
        self.message_tools.note.update(cx, |input, cx| input.clear(cx));
        self.message_tools.session = Some(Session::Translate {
            chat_id, epoch, message_id, language: 0, busy: false, result: None, error: None,
        });
        cx.notify();
    }

    pub(super) fn copy_message_link(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some((chat_id, epoch)) = self.tool_target(message_id, |props| props.link) else { return };
        self.menu = None;
        let in_thread = self.store.open.as_ref().is_some_and(|open| open.thread.is_some());
        let response = self.store.td.request(link_request(chat_id, message_id, in_thread));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = response.await.ok();
            this.update(cx, |this, cx| {
                if !may_write_link(this.app_lock.locked, this.store.auth == crate::store::Auth::Ready) {
                    return;
                }
                if !this.tool_still(chat_id, epoch, message_id, |props| props.link) {
                    return;
                }
                let Some(url) = found.as_ref().and_then(link_url) else {
                    this.show_notice("Couldn’t copy a link to this message.", cx);
                    return;
                };
                cx.write_to_clipboard(ClipboardItem::new_string(url));
                this.show_notice("Message link copied.", cx);
            }).ok();
        }).detach();
    }

    pub(super) fn open_report(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some((chat_id, epoch)) = self.tool_target(message_id, |props| props.report) else { return };
        self.menu = None;
        self.arm_tool_focus();
        self.message_tools.seq += 1;
        self.message_tools.note.update(cx, |input, cx| input.clear(cx));
        self.message_tools.session = Some(Session::Report {
            chat_id, epoch, message_id, draft: ReportDraft::start(), phase: ReportPhase::Confirm, busy: false,
        });
        cx.notify();
    }

    pub(super) fn open_spam_report(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some((chat_id, epoch)) = self.tool_target(message_id, |props| props.spam) else { return };
        let Some(supergroup_id) = self.store.chats.get(&chat_id).and_then(|chat| match chat.kind {
            ChatKind::Supergroup { id } => Some(id),
            _ => None,
        }) else {
            return;
        };
        self.menu = None;
        self.arm_tool_focus();
        self.message_tools.seq += 1;
        self.message_tools.session = Some(Session::Spam { chat_id, epoch, supergroup_id, message_id, busy: false });
        cx.notify();
    }

    fn run_translate(&mut self, cx: &mut Context<Self>) {
        let Some(Session::Translate { chat_id, epoch, message_id, language, busy, .. }) = &self.message_tools.session else { return };
        if *busy { return; }
        let (chat_id, epoch, message_id, language) = (*chat_id, *epoch, *message_id, *language);
        if !self.tool_still(chat_id, epoch, message_id, |props| props.translate) {
            self.close_message_tools(cx);
            return;
        }
        let Some(code) = LANGUAGES.get(language).map(|(code, _)| *code) else { return };
        let Some(body) = translate_request(chat_id, message_id, code) else { return };
        if let Some(Session::Translate { busy, error, .. }) = &mut self.message_tools.session {
            *busy = true;
            *error = None;
        }
        let seq = self.message_tools.seq;
        let response = self.store.td.request(body);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = response.await;
            this.update(cx, |this, cx| {
                if this.message_tools.seq != seq { return; }
                if !this.tool_still(chat_id, epoch, message_id, |props| props.translate) {
                    this.close_message_tools(cx);
                    return;
                }
                let text = found.ok().as_ref().and_then(translated_text);
                let Some(Session::Translate { busy, result, error, .. }) = &mut this.message_tools.session else { return };
                *busy = false;
                match text {
                    Some(text) => { *result = Some(text); *error = None; }
                    None => *error = Some("Couldn’t translate this message.".into()),
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    fn begin_report(&mut self, cx: &mut Context<Self>) {
        let Some(Session::Report { chat_id, epoch, message_id, busy, phase: ReportPhase::Confirm, .. }) = &self.message_tools.session else { return };
        if *busy { return; }
        let (chat_id, epoch, message_id) = (*chat_id, *epoch, *message_id);
        if !self.tool_still(chat_id, epoch, message_id, |props| props.report) {
            self.close_message_tools(cx);
            return;
        }
        let body = {
            let Some(Session::Report { draft, .. }) = &self.message_tools.session else { return };
            report_body(chat_id, message_id, draft)
        };
        self.send_report(chat_id, epoch, message_id, body, cx);
    }

    fn pick_report_option(&mut self, option_id: String, cx: &mut Context<Self>) {
        let Some(Session::Report { chat_id, epoch, message_id, draft, busy, phase: ReportPhase::Options { .. } }) = &self.message_tools.session else { return };
        if *busy { return; }
        let (chat_id, epoch, message_id) = (*chat_id, *epoch, *message_id);
        let Some((next, body)) = choose_option(draft.clone(), &option_id, chat_id, message_id) else { return };
        if !self.tool_still(chat_id, epoch, message_id, |props| props.report) {
            self.close_message_tools(cx);
            return;
        }
        if let Some(Session::Report { draft, .. }) = &mut self.message_tools.session {
            *draft = next;
        }
        self.send_report(chat_id, epoch, message_id, body, cx);
    }

    fn send_report_text(&mut self, optional: bool, cx: &mut Context<Self>) {
        let Some(Session::Report { chat_id, epoch, message_id, draft, busy, .. }) = &self.message_tools.session else { return };
        if *busy { return; }
        let (chat_id, epoch, message_id) = (*chat_id, *epoch, *message_id);
        let note = self.message_tools.note.read(cx).text().to_string();
        let draft = draft.clone();
        match submit_details(draft, &note, optional, chat_id, message_id) {
            Ok((next, body)) => {
                if !self.tool_still(chat_id, epoch, message_id, |props| props.report) {
                    self.close_message_tools(cx);
                    return;
                }
                if let Some(Session::Report { draft, .. }) = &mut self.message_tools.session {
                    *draft = next;
                }
                self.send_report(chat_id, epoch, message_id, body, cx);
            }
            Err(reason) => self.show_notice(reason, cx),
        }
    }

    fn send_report(&mut self, chat_id: i64, epoch: u64, message_id: i64, body: Value, cx: &mut Context<Self>) {
        if !matches!(body.get("@type").and_then(|t| t.as_str()), Some("reportChat")) {
            return;
        }
        if let Some(Session::Report { busy, .. }) = &mut self.message_tools.session {
            *busy = true;
        }
        let seq = self.message_tools.seq;
        let response = self.store.td.request(body);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = response.await;
            this.update(cx, |this, cx| {
                if this.message_tools.seq != seq { return; }
                if !this.tool_still(chat_id, epoch, message_id, |props| props.report) {
                    this.close_message_tools(cx);
                    return;
                }
                let value = match found {
                    Ok(value) => value,
                    Err(error) => json!({"@type": "error", "message": error.message}),
                };
                this.apply_report(chat_id, epoch, message_id, report_step(&value), cx);
            }).ok();
        }).detach();
    }

    fn apply_report(&mut self, chat_id: i64, epoch: u64, message_id: i64, step: ReportStep, cx: &mut Context<Self>) {
        let Some(Session::Report { draft, .. }) = &self.message_tools.session else { return };
        let (draft, next) = after_report(step.clone(), draft.clone(), chat_id, message_id);
        let mut focus_note = false;
        if let Some(Session::Report { draft: slot, busy, phase, .. }) = &mut self.message_tools.session {
            *slot = draft;
            *busy = false;
            match &step {
                ReportStep::Options { title, options } => {
                    *phase = ReportPhase::Options { title: title.clone(), options: options.clone() };
                }
                ReportStep::Text { option_id, optional } => {
                    slot.option_id = option_id.clone();
                    *phase = ReportPhase::Text { optional: *optional };
                    focus_note = true;
                }
                _ => {}
            }
        }
        self.message_tools.focus_note = focus_note;
        match next {
            ReportContinue::Wait => cx.notify(),
            ReportContinue::Finish => {
                self.close_message_tools(cx);
                self.show_notice("Report sent.", cx);
            }
            ReportContinue::Stop(reason) => {
                self.close_message_tools(cx);
                self.show_notice(reason, cx);
            }
            ReportContinue::Request(body) => self.send_report(chat_id, epoch, message_id, body, cx),
        }
    }

    fn confirm_spam(&mut self, cx: &mut Context<Self>) {
        let Some(Session::Spam { chat_id, epoch, supergroup_id, message_id, busy }) = &self.message_tools.session else { return };
        if *busy { return; }
        let (chat_id, epoch, supergroup_id, message_id) = (*chat_id, *epoch, *supergroup_id, *message_id);
        if !self.tool_still(chat_id, epoch, message_id, |props| props.spam) {
            self.close_message_tools(cx);
            return;
        }
        let still_group = self.store.chats.get(&chat_id).is_some_and(|chat| matches!(chat.kind, ChatKind::Supergroup { id } if id == supergroup_id));
        if !still_group {
            self.close_message_tools(cx);
            return;
        }
        if let Some(Session::Spam { busy, .. }) = &mut self.message_tools.session {
            *busy = true;
        }
        let seq = self.message_tools.seq;
        let response = self.store.td.request(spam_request(supergroup_id, message_id));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let ok = response.await.is_ok();
            this.update(cx, |this, cx| {
                if this.message_tools.seq != seq { return; }
                if !this.tool_still(chat_id, epoch, message_id, |props| props.spam) {
                    this.close_message_tools(cx);
                    return;
                }
                this.close_message_tools(cx);
                this.show_notice(if ok { "Reported as spam." } else { "Couldn’t report this message." }, cx);
            }).ok();
        }).detach();
    }

    /// Menu permission and the open chat, captured before any request.
    fn tool_target(&self, message_id: i64, allow: impl Fn(crate::ui::convo::Props) -> bool) -> Option<(i64, u64)> {
        let message = self.store.find_message(message_id)?;
        if !allow(self.message_props(message)) { return None; }
        let open = self.store.open.as_ref()?;
        if open.chat_id != message.chat_id { return None; }
        Some((open.chat_id, open.epoch))
    }

    fn tool_still(&self, chat_id: i64, epoch: u64, message_id: i64, allow: impl Fn(crate::ui::convo::Props) -> bool) -> bool {
        if !chat_fresh(self.store.open.as_ref().map(|open| (open.chat_id, open.epoch)), chat_id, epoch) {
            return false;
        }
        self.store.find_message(message_id).filter(|message| message.chat_id == chat_id).is_some_and(|message| allow(self.message_props(message)))
    }

    fn arm_tool_focus(&mut self) {
        self.message_tools.return_focus = None;
        self.message_tools.focus_dialog = true;
    }

    fn restore_tool_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.message_tools.return_focus.take().filter(|handle| handle.is_rendered(window)) {
            window.focus(&handle, cx);
        }
    }

    /// The dialog belongs to one open chat. A switch drops it before another frame.
    fn tools_current(&self) -> bool {
        let Some(session) = &self.message_tools.session else { return true };
        let (chat_id, epoch) = match session {
            Session::Translate { chat_id, epoch, .. } | Session::Report { chat_id, epoch, .. } | Session::Spam { chat_id, epoch, .. } => (*chat_id, *epoch),
        };
        chat_fresh(self.store.open.as_ref().map(|open| (open.chat_id, open.epoch)), chat_id, epoch)
    }

    pub(super) fn render_message_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.tools_current() {
            self.close_message_tools(cx);
        }
        if self.message_tools.session.is_none() {
            self.restore_tool_focus(window, cx);
            return None;
        }
        if self.message_tools.return_focus.is_none() {
            self.message_tools.return_focus = window.focused(cx);
        }
        if self.message_tools.focus_note {
            self.message_tools.focus_note = false;
            self.message_tools.focus_dialog = false;
            let note = self.message_tools.note.read(cx).focus_handle(cx);
            cx.defer_in(window, move |_, window, cx| window.focus(&note, cx));
        } else if self.message_tools.focus_dialog {
            self.message_tools.focus_dialog = false;
            let focus = self.message_tools.focus.clone();
            cx.defer_in(window, move |_, window, cx| window.focus(&focus, cx));
        }
        let seq = self.message_tools.seq;
        let (title, body) = self.message_tool_body(cx);
        let panel = div()
            .id("message-tools")
            .occlude()
            .w(px(360.))
            .max_h(px(520.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::SURFACE)
            .border_1()
            .border_color(theme::EDGE)
            .shadow_2xl()
            .track_focus(&self.message_tools.focus)
            .on_click(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                if this.message_tools.seq != seq { return; }
                match event.keystroke.key.as_str() {
                    "escape" => {
                        this.close_message_tools(cx);
                        cx.stop_propagation();
                    }
                    "enter" => {
                        this.confirm_message_tool(cx);
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }))
            .child(div().text_size(px(16.)).font_weight(gpui::FontWeight::SEMIBOLD).child(title))
            .child(body);
        let scrim = div()
            .id("message-tools-scrim")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::hexa(0x000000, 0.62))
            .on_mouse_down(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| this.close_message_tools(cx)))
            .child(panel);
        Some(deferred(scrim).with_priority(2).into_any_element())
    }

    fn message_tool_body(&self, cx: &mut Context<Self>) -> (SharedString, AnyElement) {
        let cancel = tool_row("message-tools-cancel", "Cancel", false)
            .on_click(cx.listener(|this, _, _, cx| this.close_message_tools(cx)));
        match &self.message_tools.session {
            Some(Session::Translate { language, busy, result, error, .. }) => {
                let selected = *language;
                let busy = *busy;
                let mut list = div().id("message-tools-langs").flex().flex_col().gap(px(4.)).max_h(px(280.)).overflow_y_scroll();
                for (index, (_, name)) in LANGUAGES.iter().enumerate() {
                    let mark = if index == selected { "● " } else { "" };
                    list = list.child(
                        tool_row(("message-tools-lang", index as u64), format!("{mark}{name}"), false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(Session::Translate { language, result, error, busy, .. }) = &mut this.message_tools.session {
                                    if *busy { return; }
                                    *language = index;
                                    *result = None;
                                    *error = None;
                                    cx.notify();
                                }
                            })),
                    );
                }
                let mut column = div().flex().flex_col().gap(px(8.)).child(list);
                if let Some(text) = result {
                    column = column.child(div().text_size(px(13.)).child(text.clone()));
                }
                if let Some(text) = error {
                    column = column.child(div().text_size(px(12.)).text_color(theme::DANGER).child(text.clone()));
                }
                column = column.child(
                    tool_row("message-tools-translate", if busy { "Translating…" } else { "Translate" }, false)
                        .on_click(cx.listener(|this, _, _, cx| this.run_translate(cx))),
                ).child(cancel);
                ("Translate".into(), column.into_any_element())
            }
            Some(Session::Report { phase: ReportPhase::Confirm, busy, .. }) => {
                let label: SharedString = if *busy { "Sending…".into() } else { "Report".into() };
                let column = div().flex().flex_col().gap(px(8.))
                    .child("Report this message to Telegram? Nothing is sent until you confirm.")
                    .child(tool_row("message-tools-report", label, true)
                        .on_click(cx.listener(|this, _, _, cx| this.begin_report(cx))))
                    .child(cancel);
                ("Report".into(), column.into_any_element())
            }
            Some(Session::Report { phase: ReportPhase::Options { title, options }, busy, .. }) => {
                let busy = *busy;
                let mut column = div().flex().flex_col().gap(px(4.));
                for (index, option) in options.iter().cloned().enumerate() {
                    let id = option.id.clone();
                    column = column.child(
                        tool_row(("message-tools-reason", index as u64), option.text, false)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if busy { return; }
                                this.pick_report_option(id.clone(), cx);
                            })),
                    );
                }
                column = column.child(cancel);
                (title.clone().into(), column.into_any_element())
            }
            Some(Session::Report { phase: ReportPhase::Text { optional }, busy, .. }) => {
                let optional = *optional;
                let label: SharedString = if *busy { "Sending…".into() } else if optional { "Submit".into() } else { "Submit details".into() };
                let column = div().flex().flex_col().gap(px(8.))
                    .child(if optional { "Add details, or submit with none." } else { "Describe the problem. This is sent with the report." })
                    .child(div().min_h(px(72.)).child(self.message_tools.note.clone()))
                    .child(tool_row("message-tools-details", label, true)
                        .on_click(cx.listener(move |this, _, _, cx| this.send_report_text(optional, cx))))
                    .child(cancel);
                ("Report details".into(), column.into_any_element())
            }
            Some(Session::Spam { busy, .. }) => {
                let label: SharedString = if *busy { "Sending…".into() } else { "Report spam".into() };
                let column = div().flex().flex_col().gap(px(8.))
                    .child("Report this message as spam? Nothing is sent until you confirm.")
                    .child(tool_row("message-tools-spam", label, true)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_spam(cx))))
                    .child(cancel);
                ("Report spam".into(), column.into_any_element())
            }
            None => ("".into(), div().into_any_element()),
        }
    }
}

fn tool_row(id: impl Into<ElementId>, label: impl Into<SharedString>, danger: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .h(px(40.))
        .px(px(14.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(if danger { theme::DANGER } else { theme::TEXT })
        .bg(theme::hexa(0xffffff, 0.05))
        .hover(|style| style.bg(theme::hexa(0xffffff, 0.09)))
        .child(label.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chat(secret: bool, protected: bool) -> ToolChat {
        ToolChat { secret, protected, sent: true, service: false, has_text: true }
    }

    #[test]
    fn fallback_hides_secret_protected_and_service_messages() {
        let open = fallback_tools(chat(false, false));
        assert!(open.translate && !open.link && !open.report && !open.spam);
        assert_eq!(fallback_tools(chat(true, false)), ToolFlags { translate: false, link: false, report: false, spam: false });
        assert!(!fallback_tools(chat(false, true)).translate);
        let mut service = chat(false, false);
        service.service = true;
        assert_eq!(fallback_tools(service), ToolFlags { translate: false, link: false, report: false, spam: false });
    }

    #[test]
    fn answered_flags_follow_telegram_and_content() {
        let allowed = answered_tools(ToolAnswer {
            secret: false, protected: false, service: false, has_text: true,
            can_get_link: true, can_report: true, can_spam: true,
        });
        assert_eq!(allowed, ToolFlags { translate: true, link: true, report: true, spam: true });
        let denied = answered_tools(ToolAnswer {
            secret: false, protected: true, service: true, has_text: false,
            can_get_link: false, can_report: false, can_spam: false,
        });
        assert_eq!(denied, ToolFlags { translate: false, link: false, report: false, spam: false });
        let secret = answered_tools(ToolAnswer {
            secret: true, protected: false, service: false, has_text: true,
            can_get_link: true, can_report: true, can_spam: true,
        });
        assert_eq!(secret, ToolFlags { translate: false, link: false, report: false, spam: false });
    }

    #[test]
    fn translate_accepts_only_listed_languages() {
        let body = translate_request(4, 9, "ja").unwrap();
        assert_eq!(body["@type"], "translateMessageText");
        assert_eq!(body["to_language_code"], "ja");
        assert_eq!(body["tone"], "");
        assert!(translate_request(4, 9, "zz").is_none());
        assert!(translated_text(&json!({"text": " こんにちは "})).unwrap() == "こんにちは");
        assert!(translated_text(&json!({"text": "  "})).is_none());
    }

    #[test]
    fn link_request_does_not_send_and_parses_url() {
        let body = link_request(3, 8, true);
        assert_eq!(body["@type"], "getMessageLink");
        assert_eq!(body["in_message_thread"], true);
        assert!(body.get("text").is_none());
        assert_eq!(link_url(&json!({"link": "https://t.me/hotline/8"})).unwrap(), "https://t.me/hotline/8");
        assert!(link_url(&json!({"link": "javascript:alert(1)"})).is_none());
    }

    #[test]
    fn report_walks_options_text_and_messages_once() {
        let step = report_step(&json!({
            "@type": "reportChatResultOptionRequired",
            "title": "Why?",
            "options": [{"id": "YQ==", "text": "Spam"}, {"id": "", "text": "Skip"}]
        }));
        let ReportStep::Options { options, .. } = step else { panic!("options") };
        assert_eq!(options.len(), 1);
        let (draft, body) = choose_option(ReportDraft::start(), &options[0].id, 7, 11).unwrap();
        assert_eq!(body["@type"], "reportChat");
        assert_eq!(body["option_id"], "YQ==");
        assert_eq!(body["message_ids"], json!([11]));
        assert_eq!(report_body(7, 11, &ReportDraft::start())["message_ids"], json!([11]));
        assert!(body.get("message").is_none());

        let (draft, next) = after_report(ReportStep::Messages, draft, 7, 11);
        let ReportContinue::Request(body) = next else { panic!("continue") };
        assert_eq!(body["message_ids"], json!([11]));
        let (_, stuck) = after_report(ReportStep::Messages, draft.clone(), 7, 11);
        assert!(matches!(stuck, ReportContinue::Stop(_)));

        let text = report_step(&json!({"@type": "reportChatResultTextRequired", "option_id": "Yg==", "is_optional": false}));
        assert_eq!(text, ReportStep::Text { option_id: "Yg==".into(), optional: false });
        assert!(submit_details(draft.clone(), "  ", false, 7, 11).is_err());
        let (filed, body) = submit_details(draft, " unwanted ", true, 7, 11).unwrap();
        assert_eq!(body["text"], "unwanted");
        assert_eq!(filed.text, "unwanted");
        let long = "x".repeat(1025);
        assert!(submit_details(ReportDraft::start(), &long, true, 7, 11).is_err());

        let (_, done) = after_report(ReportStep::Done, ReportDraft::start(), 7, 11);
        assert_eq!(done, ReportContinue::Finish);
        let failed = report_step(&json!({"@type": "error", "message": "CHAT_ADMIN_REQUIRED"}));
        assert_eq!(failed, ReportStep::Failed("CHAT_ADMIN_REQUIRED".into()));
    }

    #[test]
    fn spam_request_and_stale_chat_guard() {
        let body = spam_request(15, 22);
        assert_eq!(body["@type"], "reportSupergroupSpam");
        assert_eq!(body["supergroup_id"], 15);
        assert_eq!(body["message_ids"], json!([22]));
        assert!(chat_fresh(Some((4, 2)), 4, 2));
        assert!(!chat_fresh(Some((4, 3)), 4, 2));
        assert!(!chat_fresh(None, 4, 2));
        assert!(choose_option(ReportDraft { hops: REPORT_HOPS, ..ReportDraft::start() }, "YQ==", 1, 2).is_none());
        assert!(may_write_link(false, true));
        assert!(!may_write_link(true, true));
        assert!(!may_write_link(false, false));
    }
}
