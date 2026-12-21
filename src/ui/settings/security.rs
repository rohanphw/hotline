//! Privacy sub-pages: blocked users and two-step verification.

use crate::theme::px;
use gpui::{AnyElement, Context, Entity, Focusable, FontWeight, SharedString, Subscription, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{
    Fetch, Page, model,
    view::{Pill, icon_tile, pill, row, section, status_row, titled, value_text},
};
use crate::{
    input::{InputEvent, TextInput},
    store::Sender,
    theme,
    ui::{Hotline, widgets::*},
};

// ---------------------------------------------------------------------------
// Pure logic
// ---------------------------------------------------------------------------

fn st(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn sender_json(sender: Sender) -> Value {
    match sender {
        Sender::User(id) => json!({"@type": "messageSenderUser", "user_id": id}),
        Sender::Chat(id) => json!({"@type": "messageSenderChat", "chat_id": id}),
    }
}

pub fn parse_senders(v: &Value) -> Vec<Sender> {
    v["senders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| match st(&s["@type"]) {
            "messageSenderUser" => s["user_id"].as_i64().map(Sender::User),
            "messageSenderChat" => s["chat_id"].as_i64().map(Sender::Chat),
            _ => None,
        })
        .collect()
}

pub fn blocked_request() -> Value {
    json!({"@type": "getBlockedMessageSenders", "block_list": {"@type": "blockListMain"}, "offset": 0, "limit": 100})
}

/// Block (`true`) or unblock a sender. Unblocking is an absent block list.
pub fn block_request(sender: Sender, block: bool) -> Value {
    let mut request = json!({"@type": "setMessageSenderBlockList", "sender_id": sender_json(sender)});
    if block {
        request["block_list"] = json!({"@type": "blockListMain"});
    }
    request
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PasswordState {
    pub has_password: bool,
    pub hint: String,
    pub has_recovery_email: bool,
    /// Masked address a confirmation code was sent to, while unconfirmed.
    pub pending_email: Option<String>,
}

pub fn parse_password_state(v: &Value) -> PasswordState {
    let info = &v["recovery_email_address_code_info"];
    PasswordState {
        has_password: v["has_password"].as_bool().unwrap_or(false),
        hint: st(&v["password_hint"]).to_string(),
        has_recovery_email: v["has_recovery_email_address"].as_bool().unwrap_or(false),
        pending_email: info.is_object().then(|| st(&info["email_address_pattern"]).to_string()),
    }
}

/// What the password form is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Closed,
    Create,
    Change,
    Remove,
    Email,
}

#[derive(Clone, Debug, Default)]
pub struct Typed {
    pub current: String,
    pub new: String,
    pub confirm: String,
    pub hint: String,
    pub email: String,
}

fn valid_email(email: &str) -> bool {
    match email.split_once('@') {
        Some((name, host)) => !name.is_empty() && host.contains('.') && !email.contains(' '),
        None => false,
    }
}

/// The request a filled-in form stands for, or what is wrong with it.
pub fn form_request(form: Form, typed: &Typed) -> Result<Value, &'static str> {
    let email = typed.email.trim();
    let hint = typed.hint.trim();
    let new_password = || -> Result<(), &'static str> {
        if typed.new.is_empty() {
            return Err("Enter a password.");
        }
        if typed.new != typed.confirm {
            return Err("The two passwords don't match.");
        }
        if !hint.is_empty() && hint == typed.new {
            return Err("The hint can't be the password itself.");
        }
        Ok(())
    };
    let current = || if typed.current.is_empty() { Err("Enter your current password.") } else { Ok(()) };
    match form {
        Form::Closed => Err(""),
        Form::Create => {
            new_password()?;
            if !email.is_empty() && !valid_email(email) {
                return Err("That email address doesn't look right.");
            }
            Ok(json!({
                "@type": "setPassword", "old_password": "", "new_password": typed.new, "new_hint": hint,
                "set_recovery_email_address": !email.is_empty(), "new_recovery_email_address": email,
            }))
        }
        Form::Change => {
            current()?;
            new_password()?;
            Ok(json!({
                "@type": "setPassword", "old_password": typed.current, "new_password": typed.new, "new_hint": hint,
                "set_recovery_email_address": false, "new_recovery_email_address": "",
            }))
        }
        Form::Remove => {
            current()?;
            Ok(json!({
                "@type": "setPassword", "old_password": typed.current, "new_password": "", "new_hint": "",
                "set_recovery_email_address": false, "new_recovery_email_address": "",
            }))
        }
        Form::Email => {
            current()?;
            if !valid_email(email) {
                return Err("That email address doesn't look right.");
            }
            Ok(json!({"@type": "setRecoveryEmailAddress", "password": typed.current, "new_recovery_email_address": email}))
        }
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub(super) struct State {
    blocked: Fetch<Vec<Sender>>,
    /// Senders with a block or unblock request in flight.
    busy_senders: Vec<Sender>,
    search: Entity<TextInput>,
    results: Vec<i64>,
    search_seq: u64,

    password: Fetch<PasswordState>,
    form: Form,
    current: Entity<TextInput>,
    new: Entity<TextInput>,
    confirm: Entity<TextInput>,
    hint: Entity<TextInput>,
    email: Entity<TextInput>,
    code: Entity<TextInput>,
    busy: bool,
    error: Option<SharedString>,

    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search people to block"));
        let current = cx.new(|cx| TextInput::new(cx, "Current password").masked());
        let new = cx.new(|cx| TextInput::new(cx, "New password").masked());
        let confirm = cx.new(|cx| TextInput::new(cx, "Repeat password").masked());
        let hint = cx.new(|cx| TextInput::new(cx, "Optional"));
        let email = cx.new(|cx| TextInput::new(cx, "you@example.com"));
        let code = cx.new(|cx| TextInput::new(cx, "Code"));

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.search_people_to_block(cx),
            InputEvent::Escape => this.dismiss(window, cx),
            _ => {}
        }));
        for entity in [&current, &new, &confirm, &hint, &email] {
            subscriptions.push(cx.subscribe_in(entity, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    if this.settings.security.error.take().is_some() {
                        cx.notify();
                    }
                }
                InputEvent::Submit => this.submit_password_form(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }));
        }
        subscriptions.push(cx.subscribe_in(&code, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => {
                if this.settings.security.error.take().is_some() {
                    cx.notify();
                }
            }
            InputEvent::Submit => this.confirm_recovery_email(cx),
            InputEvent::Escape => this.dismiss(window, cx),
            InputEvent::UpWhenEmpty => {}
        }));

        State {
            blocked: Fetch::default(),
            busy_senders: Vec::new(),
            search,
            results: Vec::new(),
            search_seq: 0,
            password: Fetch::default(),
            form: Form::Closed,
            current,
            new,
            confirm,
            hint,
            email,
            code,
            busy: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything that belongs to the signed-in account. Typed
    /// passwords are wiped by `clear_password_inputs`.
    pub(super) fn reset(&mut self) {
        self.blocked = Fetch::default();
        self.busy_senders.clear();
        self.results.clear();
        self.search_seq += 1;
        self.password = Fetch::default();
        self.form = Form::Closed;
        self.busy = false;
        self.error = None;
    }

    fn typed(&self, cx: &Context<Hotline>) -> Typed {
        let read = |input: &Entity<TextInput>| input.read(cx).text().to_string();
        Typed {
            current: read(&self.current),
            new: read(&self.new),
            confirm: read(&self.confirm),
            hint: read(&self.hint),
            email: read(&self.email),
        }
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

impl Hotline {
    pub(super) fn load_blocked(&mut self, cx: &mut Context<Self>) {
        self.settings.security.blocked.begin();
        self.settings_request(blocked_request(), cx, |this, result, _| {
            this.settings.security.blocked.finish(result.map(|v| parse_senders(&v)));
        });
    }

    fn set_blocked(&mut self, sender: Sender, block: bool, cx: &mut Context<Self>) {
        let security = &mut self.settings.security;
        if security.busy_senders.contains(&sender) {
            return;
        }
        security.busy_senders.push(sender);
        cx.notify();
        self.settings_request(block_request(sender, block), cx, move |this, result, cx| {
            let security = &mut this.settings.security;
            security.busy_senders.retain(|s| *s != sender);
            match result {
                Ok(_) => {
                    if let Some(list) = security.blocked.data.as_mut() {
                        list.retain(|s| *s != sender);
                        if block {
                            list.insert(0, sender);
                        }
                    }
                    if block {
                        security.results.clear();
                        security.search_seq += 1;
                        security.search.update(cx, |input, cx| input.clear(cx));
                    }
                    let name = this.store.sender_name(sender);
                    this.show_notice(format!("{name} {}", if block { "blocked" } else { "unblocked" }), cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    /// People matching the search field, from contacts and existing chats.
    fn search_people_to_block(&mut self, cx: &mut Context<Self>) {
        let security = &mut self.settings.security;
        let query = security.search.read(cx).text().trim().to_string();
        security.search_seq += 1;
        let seq = security.search_seq;
        security.results.clear();
        cx.notify();
        if query.is_empty() {
            return;
        }
        for request in [
            json!({"@type": "searchContacts", "query": query, "limit": 20}),
            json!({"@type": "searchChats", "query": query, "limit": 20}),
        ] {
            self.settings_request(request, cx, move |this, result, _| {
                let Ok(found) = result else { return };
                if this.settings.security.search_seq != seq {
                    return;
                }
                let ids = |key: &str| found[key].as_array().into_iter().flatten().filter_map(Value::as_i64).collect::<Vec<_>>();
                let mut users = ids("user_ids");
                users.extend(ids("chat_ids").into_iter().filter_map(|chat| match this.store.chats.get(&chat)?.kind {
                    crate::store::ChatKind::Private { user_id } => Some(user_id),
                    _ => None,
                }));
                let me = this.store.me;
                let results = &mut this.settings.security.results;
                for id in users {
                    if id != me && !results.contains(&id) {
                        results.push(id);
                    }
                }
            });
        }
    }

    pub(super) fn load_password_state(&mut self, cx: &mut Context<Self>) {
        self.settings.security.password.begin();
        self.settings_request(json!({"@type": "getPasswordState"}), cx, |this, result, _| {
            this.settings.security.password.finish(result.map(|v| parse_password_state(&v)));
        });
    }

    /// Typed passwords never outlive the form they were typed into.
    pub(super) fn clear_password_inputs(&mut self, cx: &mut Context<Self>) {
        let security = &self.settings.security;
        for input in [&security.current, &security.new, &security.confirm, &security.hint, &security.email, &security.code] {
            input.update(cx, |input, cx| input.clear(cx));
        }
    }

    fn open_password_form(&mut self, form: Form, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_password_inputs(cx);
        let security = &mut self.settings.security;
        security.form = form;
        security.error = None;
        let first = match form {
            Form::Closed => None,
            Form::Create => Some(&security.new),
            _ => Some(&security.current),
        };
        if let Some(input) = first {
            window.focus(&input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// Leave the password form, if one is open. Returns whether it was.
    pub(super) fn close_password_form(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.security.form == Form::Closed {
            return false;
        }
        self.clear_password_inputs(cx);
        self.settings.security.form = Form::Closed;
        self.settings.security.error = None;
        cx.notify();
        true
    }

    fn submit_password_form(&mut self, cx: &mut Context<Self>) {
        let security = &mut self.settings.security;
        if security.busy || security.form == Form::Closed {
            return;
        }
        let form = security.form;
        let request = match form_request(form, &security.typed(cx)) {
            Ok(request) => request,
            Err(problem) => {
                security.error = Some(problem.into());
                cx.notify();
                return;
            }
        };
        security.busy = true;
        security.error = None;
        cx.notify();
        self.settings_request(request, cx, move |this, result, cx| {
            this.settings.security.busy = false;
            match result {
                Ok(state) => {
                    let state = parse_password_state(&state);
                    let pending = state.pending_email.is_some();
                    this.settings.security.password.finish(Ok(state));
                    this.close_password_form(cx);
                    this.show_notice(
                        match form {
                            Form::Remove => "Two-step verification turned off",
                            _ if pending => "Check your email for a confirmation code",
                            Form::Create => "Two-step verification turned on",
                            Form::Change => "Password changed",
                            _ => "Recovery email updated",
                        },
                        cx,
                    );
                }
                Err(error) => this.settings.security.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    /// Requests about the emailed code all answer with the new password state.
    fn recovery_email_request(&mut self, request: Value, done: &'static str, cx: &mut Context<Self>) {
        if self.settings.security.busy {
            return;
        }
        self.settings.security.busy = true;
        self.settings.security.error = None;
        cx.notify();
        self.settings_request(request, cx, move |this, result, cx| {
            this.settings.security.busy = false;
            match result {
                Ok(state) => {
                    this.settings.security.password.finish(Ok(parse_password_state(&state)));
                    this.settings.security.code.update(cx, |input, cx| input.clear(cx));
                    this.show_notice(done, cx);
                }
                Err(error) => this.settings.security.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    fn confirm_recovery_email(&mut self, cx: &mut Context<Self>) {
        let code = self.settings.security.code.read(cx).text().trim().to_string();
        if code.is_empty() {
            return;
        }
        self.recovery_email_request(
            json!({"@type": "checkRecoveryEmailAddressCode", "code": code}),
            "Recovery email confirmed",
            cx,
        );
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

impl Hotline {
    /// Rows on the Privacy page that lead to the two sub-pages.
    pub(super) fn security_links(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let security = &self.settings.security;
        let blocked: SharedString = match &security.blocked.data {
            Some(list) if list.is_empty() => "None".into(),
            Some(list) => list.len().to_string().into(),
            None => "".into(),
        };
        let password: SharedString = match &security.password.data {
            Some(state) if state.has_password => "On".into(),
            Some(_) => "Off".into(),
            None => "".into(),
        };
        let link = |id: &'static str, glyph: &'static str, color: u32, title: &'static str, value: SharedString, page: Page, cx: &mut Context<Self>| {
            row()
                .id(id)
                .map(crate::ui::widgets::tab_button)
                .cursor_pointer()
                .hover(|s| s.bg(theme::hexa(0xffffff, 0.03)))
                .child(icon_tile(glyph, theme::hex(color), 28.))
                .child(titled(title, None))
                .child(value_text(value))
                .child(icon(ic::CHEVRON_RIGHT, 14., theme::TEXT_FAINT))
                .on_click(cx.listener(move |this, _, _, cx| this.select_settings_page(page, cx)))
                .into_any_element()
        };
        section(
            Some("Security"),
            vec![
                link("open-blocked", "icons/block.svg", 0xff453a, "Blocked users", blocked, Page::Blocked, cx),
                link("open-password", ic::LOCK, 0x34c759, "Two-step verification", password, Page::Password, cx),
            ],
            None,
        )
    }

    pub(super) fn blocked_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let store = &self.store;
        let security = &self.settings.security;
        let person = |sender: Sender| -> (AnyElement, SharedString, Option<SharedString>) {
            match sender {
                Sender::User(id) => {
                    let user = store.users.get(&id);
                    let name: SharedString = user.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Unknown user".into());
                    let detail = user.and_then(|u| {
                        if !u.username.is_empty() {
                            Some(format!("@{}", u.username).into())
                        } else if !u.phone.is_empty() {
                            Some(crate::td::format_phone(&u.phone).into())
                        } else {
                            None
                        }
                    });
                    let picture = avatar(store, user.and_then(|u| u.photo), user.map(|u| u.accent).unwrap_or(0), &name, 36.);
                    (picture.into_any_element(), name, detail)
                }
                Sender::Chat(id) => {
                    let chat = store.chats.get(&id);
                    let name: SharedString = chat.map(|c| c.title.clone()).unwrap_or_else(|| "Unknown chat".into());
                    let picture = avatar(store, chat.and_then(|c| c.photo), chat.map(|c| c.accent).unwrap_or(0), &name, 36.);
                    (picture.into_any_element(), name, None)
                }
            }
        };

        // Find someone to block.
        let query = security.search.read(cx).text().trim().to_string();
        let mut finder = vec![
            row()
                .child(icon(ic::SEARCH, 15., theme::TEXT_FAINT))
                .child(div().flex_1().min_w_0().child(security.search.clone()))
                .into_any_element(),
        ];
        let blocked_now = security.blocked.data.clone().unwrap_or_default();
        for (ix, user_id) in security.results.iter().copied().enumerate() {
            let sender = Sender::User(user_id);
            let (picture, name, detail) = person(sender);
            let already = blocked_now.contains(&sender);
            let busy = security.busy_senders.contains(&sender);
            finder.push(
                row()
                    .py(px(9.))
                    .child(picture)
                    .child(titled(name, detail))
                    .child(pill(
                        ("block", ix),
                        if already { "Blocked" } else if busy { "Blocking…" } else { "Block" },
                        Pill::Danger,
                        !already && !busy,
                        cx.listener(move |this, _, _, cx| this.set_blocked(sender, true, cx)),
                    ))
                    .into_any_element(),
            );
        }
        if !query.is_empty() && security.results.is_empty() {
            finder.push(row().text_size(px(13.)).text_color(theme::TEXT_FAINT).child("No people found").into_any_element());
        }
        let mut out = vec![section(
            Some("Block someone"),
            finder,
            Some("Blocked people can't message or call you, and won't see your last seen time or profile photo.".into()),
        )];

        let retry = cx.listener(|this, _, _, cx| this.load_blocked(cx));
        let rows: Vec<AnyElement> = match &security.blocked.data {
            None => vec![
                status_row("blocked-retry", true, security.blocked.error.clone(), retry).unwrap_or_else(|| row().into_any_element()),
            ],
            Some(list) if list.is_empty() => {
                vec![row().text_color(theme::TEXT_DIM).child("You haven't blocked anyone.").into_any_element()]
            }
            Some(list) => list
                .iter()
                .copied()
                .enumerate()
                .map(|(ix, sender)| {
                    let (picture, name, detail) = person(sender);
                    let busy = security.busy_senders.contains(&sender);
                    row()
                        .py(px(9.))
                        .child(picture)
                        .child(titled(name, detail))
                        .child(pill(
                            ("unblock", ix),
                            if busy { "Unblocking…" } else { "Unblock" },
                            Pill::Neutral,
                            !busy,
                            cx.listener(move |this, _, _, cx| this.set_blocked(sender, false, cx)),
                        ))
                        .into_any_element()
                })
                .collect(),
        };
        out.push(section(Some("Blocked users"), rows, None));
        out
    }

    pub(super) fn password_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let security = &self.settings.security;
        let retry = cx.listener(|this, _, _, cx| this.load_password_state(cx));
        let Some(state) = security.password.data.clone() else {
            let status = status_row("password-retry", true, security.password.error.clone(), retry)
                .unwrap_or_else(|| row().into_any_element());
            return vec![section(Some("Two-step verification"), vec![status], None)];
        };
        let busy = security.busy;
        let form = security.form;

        let summary: SharedString = if !state.has_password {
            "Off".into()
        } else if state.hint.is_empty() {
            "On".into()
        } else {
            format!("On · hint: {}", state.hint).into()
        };
        let status = row()
            .py(px(10.))
            .child(icon_tile(ic::LOCK, if state.has_password { theme::hex(0x34c759) } else { theme::BADGE_MUTED }, 34.))
            .child(titled("Additional password", Some(summary)))
            .when(!state.has_password && form == Form::Closed, |row| {
                row.child(pill(
                    "password-create",
                    "Set password",
                    Pill::Accent,
                    true,
                    cx.listener(|this, _, window, cx| this.open_password_form(Form::Create, window, cx)),
                ))
            })
            .into_any_element();
        let mut out = vec![section(
            Some("Two-step verification"),
            vec![status],
            Some("When you log in on a new device, Telegram asks for this password as well as the login code. If you forget it and have no recovery email, the account has to be reset.".into()),
        )];

        let field = |label: &'static str, input: &Entity<TextInput>| {
            row()
                .child(div().w(px(132.)).flex_none().text_color(theme::TEXT_DIM).child(label))
                .child(div().flex_1().min_w_0().child(input.clone()))
                .into_any_element()
        };
        let error_line = |error: Option<SharedString>| {
            div().flex_1().min_w_0().pl(px(16.)).text_size(px(13.)).line_height(px(18.)).text_color(theme::DANGER).children(error)
        };

        // A recovery address waiting for its emailed code.
        if let Some(pattern) = &state.pending_email {
            let code_row = row()
                .child(div().w(px(132.)).flex_none().text_color(theme::TEXT_DIM).child("Code"))
                .child(div().flex_1().min_w_0().child(security.code.clone()))
                .into_any_element();
            out.push(section(
                Some("Confirm recovery email"),
                vec![code_row],
                Some(format!("Enter the code Telegram sent to {pattern}. Until it is confirmed, the address is not saved.").into()),
            ));
            out.push(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(error_line(if form == Form::Closed { security.error.clone() } else { None }))
                    .child(pill(
                        "email-cancel",
                        "Cancel",
                        Pill::Neutral,
                        !busy,
                        cx.listener(|this, _, _, cx| {
                            this.recovery_email_request(
                                json!({"@type": "cancelRecoveryEmailAddressVerification"}),
                                "Recovery email not changed",
                                cx,
                            )
                        }),
                    ))
                    .child(pill(
                        "email-resend",
                        "Resend code",
                        Pill::Neutral,
                        !busy,
                        cx.listener(|this, _, _, cx| {
                            this.recovery_email_request(json!({"@type": "resendRecoveryEmailAddressCode"}), "Code sent again", cx)
                        }),
                    ))
                    .child(pill(
                        "email-confirm",
                        if busy { "Checking…" } else { "Confirm" },
                        Pill::Accent,
                        !busy,
                        cx.listener(|this, _, _, cx| this.confirm_recovery_email(cx)),
                    ))
                    .into_any_element(),
            );
        }

        if form == Form::Closed {
            if state.has_password {
                let action = |id: &'static str, title: &'static str, subtitle: Option<SharedString>, label: &'static str, kind: Pill, form: Form, cx: &mut Context<Self>| {
                    row()
                        .child(titled(title, subtitle))
                        .child(pill(id, label, kind, true, cx.listener(move |this, _, window, cx| this.open_password_form(form, window, cx))))
                        .into_any_element()
                };
                let email_state: SharedString = if state.has_recovery_email { "Set".into() } else { "Not set".into() };
                out.push(section(
                    None,
                    vec![
                        action("password-change", "Change password", None, "Change", Pill::Neutral, Form::Change, cx),
                        action(
                            "password-email",
                            "Recovery email",
                            Some(email_state),
                            if state.has_recovery_email { "Change" } else { "Add" },
                            Pill::Neutral,
                            Form::Email,
                            cx,
                        ),
                        action("password-remove", "Turn off", Some("Stop asking for a password at login".into()), "Turn off", Pill::Danger, Form::Remove, cx),
                    ],
                    None,
                ));
            }
            return out;
        }

        let security = &self.settings.security;
        let (label, rows, note, save, kind): (&'static str, Vec<AnyElement>, &'static str, &'static str, Pill) = match form {
            Form::Create => (
                "Set a password",
                vec![
                    field("Password", &security.new),
                    field("Repeat password", &security.confirm),
                    field("Hint", &security.hint),
                    field("Recovery email", &security.email),
                ],
                "The hint is shown on the login screen. A recovery email lets you reset the password if you forget it; Telegram sends a code to confirm the address.",
                "Set password",
                Pill::Accent,
            ),
            Form::Change => (
                "Change password",
                vec![
                    field("Current password", &security.current),
                    field("New password", &security.new),
                    field("Repeat password", &security.confirm),
                    field("Hint", &security.hint),
                ],
                "Your recovery email stays as it is.",
                "Change password",
                Pill::Accent,
            ),
            Form::Remove => (
                "Turn off two-step verification",
                vec![field("Current password", &security.current)],
                "New logins will only need the code sent to your phone or other devices.",
                "Turn off",
                Pill::DangerSolid,
            ),
            _ => (
                "Recovery email",
                vec![field("Current password", &security.current), field("New email", &security.email)],
                "Telegram sends a code to the new address to confirm it.",
                "Save",
                Pill::Accent,
            ),
        };
        out.push(section(Some(label), rows, Some(note.into())));
        out.push(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(error_line(security.error.clone()))
                .child(pill("password-cancel", "Cancel", Pill::Neutral, !busy, cx.listener(|this, _, _, cx| {
                    this.close_password_form(cx);
                })))
                .child(
                    pill("password-save", if busy { "Saving…" } else { save }, kind, !busy, cx.listener(|this, _, _, cx| this.submit_password_form(cx)))
                        .font_weight(FontWeight::MEDIUM),
                )
                .into_any_element(),
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn senders_parse_and_block_requests() {
        let v = json!({"total_count": 3, "senders": [
            {"@type": "messageSenderUser", "user_id": 11},
            {"@type": "messageSenderChat", "chat_id": -1001},
            {"@type": "somethingNew"},
        ]});
        assert_eq!(parse_senders(&v), [Sender::User(11), Sender::Chat(-1001)]);

        let block = block_request(Sender::User(11), true);
        assert_eq!(block["block_list"]["@type"], "blockListMain");
        assert_eq!(block["sender_id"], json!({"@type": "messageSenderUser", "user_id": 11}));
        let unblock = block_request(Sender::Chat(-1001), false);
        assert!(unblock.get("block_list").is_none());
        assert_eq!(unblock["sender_id"]["chat_id"], -1001);
    }

    #[test]
    fn password_state_parses() {
        let off = parse_password_state(&json!({"has_password": false, "password_hint": ""}));
        assert_eq!(off, PasswordState::default());
        let pending = parse_password_state(&json!({
            "has_password": true, "password_hint": "pet", "has_recovery_email_address": false,
            "recovery_email_address_code_info": {"email_address_pattern": "a***@example.com", "length": 6},
        }));
        assert!(pending.has_password && !pending.has_recovery_email);
        assert_eq!(pending.hint, "pet");
        assert_eq!(pending.pending_email.as_deref(), Some("a***@example.com"));
    }

    fn typed(current: &str, new: &str, confirm: &str, hint: &str, email: &str) -> Typed {
        Typed { current: current.into(), new: new.into(), confirm: confirm.into(), hint: hint.into(), email: email.into() }
    }

    #[test]
    fn forms_validate_before_asking() {
        assert!(form_request(Form::Create, &typed("", "", "", "", "")).is_err());
        assert!(form_request(Form::Create, &typed("", "abc", "abd", "", "")).is_err());
        assert!(form_request(Form::Create, &typed("", "abc", "abc", "abc", "")).is_err());
        assert!(form_request(Form::Create, &typed("", "abc", "abc", "", "not-an-email")).is_err());
        assert!(form_request(Form::Change, &typed("", "abc", "abc", "", "")).is_err());
        assert!(form_request(Form::Remove, &typed("", "", "", "", "")).is_err());
        assert!(form_request(Form::Email, &typed("old", "", "", "", "nope")).is_err());
    }

    #[test]
    fn forms_build_requests() {
        let create = form_request(Form::Create, &typed("", "s3cret", "s3cret", " pet ", " ada@example.com ")).unwrap();
        assert_eq!(create["@type"], "setPassword");
        assert_eq!(create["old_password"], "");
        assert_eq!(create["new_password"], "s3cret");
        assert_eq!(create["new_hint"], "pet");
        assert_eq!(create["set_recovery_email_address"], true);
        assert_eq!(create["new_recovery_email_address"], "ada@example.com");

        let plain = form_request(Form::Create, &typed("", "s3cret", "s3cret", "", "")).unwrap();
        assert_eq!(plain["set_recovery_email_address"], false);

        // Changing the password must not touch the recovery address.
        let change = form_request(Form::Change, &typed("old", "new", "new", "", "ignored@example.com")).unwrap();
        assert_eq!(change["old_password"], "old");
        assert_eq!(change["set_recovery_email_address"], false);

        let remove = form_request(Form::Remove, &typed("old", "left over", "", "", "")).unwrap();
        assert_eq!(remove["new_password"], "");
        assert_eq!(remove["old_password"], "old");

        let email = form_request(Form::Email, &typed("old", "", "", "", "ada@example.com")).unwrap();
        assert_eq!(email["@type"], "setRecoveryEmailAddress");
        assert_eq!(email["password"], "old");
    }

    /// The offline backend walks the same paths as Telegram.
    #[test]
    fn demo_backend_round_trips() {
        let demo = crate::demo::Demo::new();
        let ask = |request: Value| demo.handle(&request).0;

        let blocked = parse_senders(&ask(blocked_request()));
        assert_eq!(blocked, [Sender::User(11), Sender::User(12)]);
        assert_eq!(ask(block_request(Sender::User(11), false))["@type"], "ok");
        assert_eq!(ask(block_request(Sender::User(7), true))["@type"], "ok");
        assert_eq!(parse_senders(&ask(blocked_request())), [Sender::User(7), Sender::User(12)]);
        assert_eq!(ask(json!({"@type": "searchContacts", "query": "le", "limit": 20}))["user_ids"], json!([7]));

        let state = |v: &Value| parse_password_state(v);
        assert!(!state(&ask(json!({"@type": "getPasswordState"}))).has_password);
        let create = form_request(Form::Create, &typed("", "s3cret", "s3cret", "pet", "ada@example.com")).unwrap();
        let after = state(&ask(create));
        assert!(after.has_password && !after.has_recovery_email);
        assert_eq!(after.pending_email.as_deref(), Some("a***@example.com"));
        assert_eq!(ask(json!({"@type": "checkRecoveryEmailAddressCode", "code": "00000"}))["message"], "CODE_INVALID");
        let confirmed = state(&ask(json!({"@type": "checkRecoveryEmailAddressCode", "code": "24680"})));
        assert!(confirmed.has_recovery_email && confirmed.pending_email.is_none());

        let wrong = form_request(Form::Change, &typed("nope", "next", "next", "", "")).unwrap();
        assert_eq!(ask(wrong)["message"], "PASSWORD_HASH_INVALID");
        let change = form_request(Form::Change, &typed("s3cret", "next", "next", "", "")).unwrap();
        assert!(state(&ask(change)).has_recovery_email);
        let remove = form_request(Form::Remove, &typed("next", "", "", "", "")).unwrap();
        assert_eq!(state(&ask(remove)), PasswordState::default());
    }
}
