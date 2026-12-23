//! Login flow. Covers everything Telegram can ask for when signing in:
//! API credentials (first run), QR code or phone number, the login code (with
//! resend), login e-mail, two-step password (with e-mail recovery) and
//! registering a brand-new account.

use crate::theme::px;
use gpui::{
    AnyElement, Focusable, Context, Div, Entity, FontWeight, SharedString, Stateful, Window, canvas, div,
    fill, point, prelude::*, size,
};
use serde_json::json;

use super::{Config, Hotline, motion, widgets::*};
use crate::{input::TextInput, store::Auth, theme};

impl Hotline {
    /// Which login step is on screen, accounting for missing API credentials.
    fn auth_step(&self) -> Auth {
        if self.config.is_none() && !self.demo {
            return Auth::WaitParameters;
        }
        self.store.auth.clone()
    }

    /// Whether the phone-number form is showing (by state, or because the
    /// user chose it over the QR code / wants to change the number).
    fn showing_phone(&self, step: &Auth) -> bool {
        match step {
            Auth::WaitPhone => true,
            Auth::WaitQr { .. } | Auth::WaitCode { .. } => self.use_phone,
            _ => false,
        }
    }

    pub(super) fn submit_auth(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.auth_busy {
            return;
        }
        let step = self.auth_step();
        if self.showing_phone(&step) {
            let phone: String = self
                .phone
                .read(cx)
                .text()
                .chars()
                .filter(|c| c.is_ascii_digit() || *c == '+')
                .collect();
            if phone.trim_start_matches('+').len() < 6 {
                self.auth_error = Some("Enter your phone number with the country code, like +1 555 010 1234.".into());
                cx.notify();
                return;
            }
            self.auth_request(json!({"@type": "setAuthenticationPhoneNumber", "phone_number": phone}), cx);
            return;
        }

        match step {
            Auth::WaitParameters if self.config.is_none() => {
                let id = self.api_id.read(cx).text().trim().parse::<i64>().ok().filter(|id| *id > 0);
                let hash = self.api_hash.read(cx).text().trim().to_string();
                let (Some(api_id), false) = (id, hash.is_empty()) else {
                    self.auth_error = Some("Enter both the numeric API ID and the API hash.".into());
                    cx.notify();
                    return;
                };
                let config = Config { api_id, api_hash: hash };
                if let Err(error) = config.save() {
                    self.auth_error = Some(format!("Couldn't save settings: {error}").into());
                    cx.notify();
                    return;
                }
                self.config = Some(config);
                self.api_hash.update(cx, |input, cx| input.clear(cx));
                if self.store.auth == Auth::WaitParameters {
                    self.send_parameters(cx);
                }
                cx.notify();
            }
            Auth::WaitCode { .. } => {
                let code = self.code.read(cx).text().trim().to_string();
                if !code.is_empty() {
                    self.auth_request(json!({"@type": "checkAuthenticationCode", "code": code}), cx);
                }
            }
            Auth::WaitPassword { .. } if self.recovering => {
                let code = self.code.read(cx).text().trim().to_string();
                if !code.is_empty() {
                    // Empty new password: recovery removes two-step verification.
                    self.auth_request(
                        json!({
                            "@type": "recoverAuthenticationPassword",
                            "recovery_code": code, "new_password": "", "new_hint": "",
                        }),
                        cx,
                    );
                }
            }
            Auth::WaitPassword { .. } => {
                let password = self.password.read(cx).text().to_string();
                if !password.is_empty() {
                    self.auth_request(json!({"@type": "checkAuthenticationPassword", "password": password}), cx);
                }
            }
            Auth::WaitEmailAddress => {
                let email = self.email.read(cx).text().trim().to_string();
                if !email.contains('@') {
                    self.auth_error = Some("Enter a valid e-mail address.".into());
                    cx.notify();
                    return;
                }
                self.auth_request(json!({"@type": "setAuthenticationEmailAddress", "email_address": email}), cx);
            }
            Auth::WaitEmailCode { .. } => {
                let code = self.code.read(cx).text().trim().to_string();
                if !code.is_empty() {
                    self.auth_request(
                        json!({
                            "@type": "checkAuthenticationEmailCode",
                            "code": {"@type": "emailAddressAuthenticationCode", "code": code},
                        }),
                        cx,
                    );
                }
            }
            Auth::WaitRegistration => {
                let first = self.first_name.read(cx).text().trim().to_string();
                let last = self.last_name.read(cx).text().trim().to_string();
                if first.is_empty() {
                    self.auth_error = Some("Enter your first name.".into());
                    cx.notify();
                    return;
                }
                self.auth_request(
                    json!({
                        "@type": "registerUser", "first_name": first, "last_name": last,
                        "disable_notification": false,
                    }),
                    cx,
                );
            }
            _ => {}
        }
    }

    fn request_qr(&mut self, cx: &mut Context<Self>) {
        self.use_phone = false;
        self.auth_request(json!({"@type": "requestQrCodeAuthentication", "other_user_ids": []}), cx);
    }

    fn resend_code(&mut self, cx: &mut Context<Self>) {
        self.auth_note = Some("Sent again, using the next available method.".into());
        self.auth_request(
            json!({"@type": "resendAuthenticationCode", "reason": {"@type": "resendCodeReasonUserRequest"}}),
            cx,
        );
    }

    fn start_recovery(&mut self, cx: &mut Context<Self>) {
        self.recovering = true;
        self.code.update(cx, |input, cx| input.clear(cx));
        self.auth_note = Some("We e-mailed a recovery code to your recovery address.".into());
        self.auth_request(json!({"@type": "requestAuthenticationPasswordRecovery"}), cx);
    }

    fn field(&self, input: &Entity<TextInput>, window: &Window, cx: &Context<Self>) -> Div {
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        div()
            .h(px(44.))
            .w_full()
            .px(px(16.))
            .rounded(px(theme::RADIUS_FIELD))
            .bg(theme::field())
            .border_1()
            .border_color(if focused { theme::focus_ring(0.7) } else { theme::border() })
            .flex()
            .items_center()
            .text_size(px(15.))
            .child(input.clone())
    }

    pub(super) fn render_auth(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let step = self.auth_step();
        let show_phone = self.showing_phone(&step);

        // Move keyboard focus to the first field of the current step, once.
        let focus_key = (step.clone(), show_phone, self.recovering);
        if self.focused_auth.as_ref() != Some(&focus_key) {
            let target = match &step {
                _ if show_phone => Some(&self.phone),
                Auth::WaitParameters if self.config.is_none() => Some(&self.api_id),
                Auth::WaitCode { .. } | Auth::WaitEmailCode { .. } => Some(&self.code),
                Auth::WaitPassword { .. } if self.recovering => Some(&self.code),
                Auth::WaitPassword { .. } => Some(&self.password),
                Auth::WaitEmailAddress => Some(&self.email),
                Auth::WaitRegistration => Some(&self.first_name),
                _ => None,
            };
            match target {
                Some(input) => window.focus(&input.read(cx).focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            }
            self.focused_auth = Some(focus_key);
        }

        let busy = self.auth_busy;
        let submit = |cx: &mut Context<Self>, label: &'static str, busy_label: &'static str| {
            primary_button("continue", if busy { busy_label } else { label }, busy)
                .on_click(cx.listener(|this, _, window, cx| this.submit_auth(window, cx)))
        };

        // The logo stays put; everything under it belongs to the current step.
        let logo = div().mb(px(20.)).child(super::widgets::logo(96.));
        let mut card = div().w_full().flex().flex_col().items_center().gap(px(12.));

        card = if show_phone {
            card.child(heading("Sign in", "Enter your phone number, including the country code."))
                .child(self.field(&self.phone, window, cx))
                .child(submit(cx, "Continue", "Sending code…"))
                .child(link("use-qr", "Log in with QR code instead").on_click(cx.listener(|this, _, _, cx| this.request_qr(cx))))
        } else {
            match &step {
                Auth::WaitParameters if self.config.is_none() => card
                    .child(heading(
                        theme::APP_NAME,
                        "Telegram requires every third-party app to use its own API credentials. Create them once, for free, then paste them here.",
                    ))
                    .child(self.field(&self.api_id, window, cx))
                    .child(self.field(&self.api_hash, window, cx))
                    .child(submit(cx, "Continue", "Connecting…"))
                    .child(link("get-keys", "Get credentials at my.telegram.org").on_click(|_, _, cx| {
                        cx.open_url("https://my.telegram.org/apps")
                    })),
                Auth::WaitQr { link: url } => card
                    .child(heading(
                        "Scan to log in",
                        "On your phone, open Telegram → Settings → Devices → Link Desktop Device, then point it at this code.",
                    ))
                    .child(qr_code(url))
                    .child(link("use-phone", "Log in with phone number instead").on_click(cx.listener(|this, _, _, cx| {
                        this.use_phone = true;
                        this.auth_error = None;
                        cx.notify();
                    }))),
                Auth::WaitCode { phone, via, can_resend } => {
                    let number = if phone.is_empty() {
                        "your number".to_string()
                    } else {
                        crate::td::format_phone(phone)
                    };
                    card.child(heading("Enter the code", format!("We sent a login code for {number} {via}.")))
                        .child(self.field(&self.code, window, cx))
                        .child(submit(cx, "Continue", "Checking…"))
                        .when(*can_resend, |card| {
                            card.child(link("resend", "Didn't get it? Send the code another way").on_click(
                                cx.listener(|this, _, _, cx| this.resend_code(cx)),
                            ))
                        })
                        .child(link("change-number", "Use a different phone number").on_click(cx.listener(|this, _, _, cx| {
                            this.use_phone = true;
                            this.auth_error = None;
                            this.auth_note = None;
                            cx.notify();
                        })))
                }
                Auth::WaitPassword { .. } if self.recovering => card
                    .child(heading(
                        "Reset your password",
                        "Enter the recovery code we e-mailed you. This turns off two-step verification so you can sign in.",
                    ))
                    .child(self.field(&self.code, window, cx))
                    .child(submit(cx, "Reset and sign in", "Checking…"))
                    .child(link("back-to-password", "Back to password").on_click(cx.listener(|this, _, _, cx| {
                        this.recovering = false;
                        this.auth_error = None;
                        this.auth_note = None;
                        cx.notify();
                    }))),
                Auth::WaitPassword { hint, can_recover } => card
                    .child(heading(
                        "Two-step verification",
                        if hint.is_empty() {
                            "Your account is protected with a password. Enter it to finish signing in.".to_string()
                        } else {
                            format!("Enter your account password. Hint: {hint}")
                        },
                    ))
                    .child(self.field(&self.password, window, cx))
                    .child(submit(cx, "Continue", "Checking…"))
                    .when(*can_recover, |card| {
                        card.child(link("forgot", "Forgot password?").on_click(
                            cx.listener(|this, _, _, cx| this.start_recovery(cx)),
                        ))
                    }),
                Auth::WaitEmailAddress => card
                    .child(heading(
                        "Add a login e-mail",
                        "Telegram wants an e-mail address for this account so it can send login codes there.",
                    ))
                    .child(self.field(&self.email, window, cx))
                    .child(submit(cx, "Continue", "Sending code…")),
                Auth::WaitEmailCode { pattern } => card
                    .child(heading(
                        "Check your e-mail",
                        if pattern.is_empty() {
                            "Enter the code we sent to your e-mail address.".to_string()
                        } else {
                            format!("Enter the code we sent to {pattern}.")
                        },
                    ))
                    .child(self.field(&self.code, window, cx))
                    .child(submit(cx, "Continue", "Checking…")),
                Auth::WaitRegistration => card
                    .child(heading(
                        "Create your account",
                        "This number isn't on Telegram yet. Add your name to sign up; by continuing you accept Telegram's Terms of Service.",
                    ))
                    .child(self.field(&self.first_name, window, cx))
                    .child(self.field(&self.last_name, window, cx))
                    .child(submit(cx, "Sign up", "Creating account…")),
                Auth::Unsupported(kind) => card.child(heading(
                    "One more step needed",
                    format!(
                        "Telegram asked for a step {} can't complete yet ({kind}). Finish it in the official app, then sign in here again.",
                        theme::APP_NAME
                    ),
                )),
                Auth::LoggingOut | Auth::Closed => card.child(heading("Signing out…", "")),
                _ => card.child(heading(theme::APP_NAME, "Connecting to Telegram…")),
            }
        };

        if offer_account_return(!self.other_accounts(cx).is_empty(), self.switch_blocked()) {
            card = card.child(link("return-accounts", "Back to your other account").on_click(cx.listener(|this, _, _, cx| {
                this.request_return(cx);
            })));
        }

        if let Some(error) = &self.auth_error {
            card = card.child(
                div()
                    .w_full()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(theme::RADIUS_FIELD))
                    .bg(theme::hexa(0xff6b6b, 0.12))
                    .text_color(theme::danger())
                    .text_size(px(13.))
                    .child(error.clone()),
            );
        } else if let Some(note) = &self.auth_note {
            card = card.child(
                div().w_full().text_center().text_color(theme::text_dim()).text_size(px(13.)).child(note.clone()),
            );
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(drag_strip())
            .child(
                div().flex_1().flex().items_center().justify_center().pb(px(60.)).child(
                    div()
                        .w(px(340.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(logo)
                        // Each step fades and rises in; typing within a step
                        // keeps the same key, so it never replays mid-step.
                        .child(motion::appear(card, ("auth-step", step_key(&step, show_phone, self.recovering)), motion::MEDIUM, 10.)),
                ),
            )
            .into_any_element()
    }
}

/// Identifies the form on screen, so a new one animates in.
fn step_key(step: &Auth, phone: bool, recovering: bool) -> u64 {
    if phone {
        return 100;
    }
    match step {
        Auth::Starting => 0,
        Auth::WaitParameters => 1,
        Auth::WaitPhone => 2,
        Auth::WaitCode { .. } => 3,
        Auth::WaitPassword { .. } if recovering => 4,
        Auth::WaitPassword { .. } => 5,
        Auth::WaitQr { .. } => 6,
        Auth::WaitEmailAddress => 7,
        Auth::WaitEmailCode { .. } => 8,
        Auth::WaitRegistration => 9,
        Auth::Unsupported(_) => 10,
        Auth::Ready => 11,
        Auth::LoggingOut => 12,
        Auth::Closed => 13,
    }
}

fn heading(title: &'static str, subtitle: impl Into<SharedString>) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .mb(px(10.))
        .child(div().text_size(px(24.)).line_height(px(30.)).font_weight(FontWeight::BOLD).child(title))
        .child(
            div()
                .w_full()
                .text_color(theme::text_dim())
                .text_center()
                .line_height(px(21.))
                .child(subtitle.into()),
        )
}

fn link(id: &'static str, label: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .mt(px(4.))
        .text_color(theme::accent())
        .cursor_pointer()
        .hover(|s| s.opacity(0.8))
        .active(|s| s.opacity(0.6))
        .child(label)
}

/// Invisible bar under the traffic lights that moves the window when dragged.
pub(super) fn drag_strip() -> Stateful<Div> {
    div()
        .id("drag-strip")
        .h(px(38.))
        .w_full()
        .flex_none()
        .on_mouse_down(gpui::MouseButton::Left, |event, window, _| {
            if event.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

fn qr_code(link: &str) -> AnyElement {
    let Ok(code) = qrcode::QrCode::new(link.as_bytes()) else {
        return div().text_color(theme::danger()).child("Couldn't draw the QR code. Use your phone number instead.").into_any_element();
    };
    let width = code.width();
    let modules: Vec<bool> = code.to_colors().into_iter().map(|c| c == qrcode::Color::Dark).collect();
    div()
        .size(px(232.))
        .p(px(16.))
        .rounded(px(24.))
        .bg(gpui::white())
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    let cell = bounds.size.width / width as f32;
                    for (ix, dark) in modules.iter().enumerate() {
                        if !*dark {
                            continue;
                        }
                        let (x, y) = ((ix % width) as f32, (ix / width) as f32);
                        // Overdraw by a hair so adjacent modules never show seams.
                        window.paint_quad(fill(
                            gpui::Bounds::new(
                                point(bounds.left() + cell * x, bounds.top() + cell * y),
                                size(cell + px(0.5), cell + px(0.5)),
                            ),
                            theme::hex(0x0d0f13),
                        ));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Switch and add stay quiet while a recording or call owns this session.
pub(in crate::ui) fn account_switch_enabled(blocked: bool) -> bool {
    !blocked
}

/// Login offers a way back only when another slot exists and this one can leave.
pub(in crate::ui) fn offer_account_return(other_slots: bool, blocked: bool) -> bool {
    other_slots && !blocked
}

#[cfg(test)]
mod account_switch_tests {
    use super::{account_switch_enabled, offer_account_return};

    #[test]
    fn recording_or_call_blocks_account_changes() {
        assert!(account_switch_enabled(false));
        assert!(!account_switch_enabled(true));
        assert!(offer_account_return(true, false));
        assert!(!offer_account_return(true, true));
        assert!(!offer_account_return(false, false));
    }
}
