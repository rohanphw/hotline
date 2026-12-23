//! Update state and its UI. See `crate::update` for the work itself.

use std::time::{Duration, SystemTime};

use crate::theme::px;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, Div, FontWeight, Rgba, SharedString, div, prelude::*, relative,
};

use super::{
    Hotline, motion,
    widgets::{ic, icon, icon_button, primary_button, tab_button},
};
use crate::{theme, update, util};

const CHECK_INTERVAL: Duration = Duration::from_secs(30 * 60);

/// How long "Restarting…" stays up before the app quits, so the user sees
/// why the window is about to close.
const RESTART_PAUSE: Duration = Duration::from_millis(800);

#[derive(Clone, Debug, Default, PartialEq)]
enum Phase {
    /// Nothing has been checked yet.
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(String),
    Downloading {
        version: String,
        received: u64,
        total: u64,
    },
    Installing {
        version: String,
    },
    Restarting {
        version: String,
        bundle: std::path::PathBuf,
    },
    RestartRequired,
    /// `found` is true when a new version was on its way in when it failed,
    /// rather than the check itself failing.
    Failed {
        message: String,
        found: bool,
    },
}

impl Phase {
    /// What to do with the next event from the updater.
    fn after(&self, event: update::Event) -> Phase {
        use update::Event;
        match event {
            // A failed refresh must not erase a known offer.
            Event::Checking | Event::Failed(_) if matches!(self, Phase::Available(_)) => self.clone(),
            Event::Checking => Phase::Checking,
            Event::Available { version } => Phase::Available(version),
            Event::UpToDate => Phase::UpToDate,
            Event::Downloading { version, received, total } => Phase::Downloading { version, received, total },
            Event::Installing { version } => Phase::Installing { version },
            Event::Ready { version, bundle } => Phase::Restarting { version, bundle },
            Event::Failed(message) => {
                Phase::Failed { message, found: matches!(self, Phase::Downloading { .. } | Phase::Installing { .. }) }
            }
        }
    }
}

#[derive(Default)]
pub struct State {
    phase: Phase,
    /// A check is underway; a second one must not start alongside it.
    running: bool,
    /// The user asked for the current check, so its outcome is always shown.
    manual: bool,
    /// The user closed the failure card; the failure still shows in Settings.
    dismissed: bool,
    later: Option<String>,
    last_check: Option<SystemTime>,
}

impl State {
    fn due(&self, now: SystemTime) -> bool {
        !self.running && self.last_check.is_none_or(|last| {
            now.duration_since(last).map_or(true, |elapsed| elapsed >= CHECK_INTERVAL)
        })
    }

    fn offer(&self) -> Option<&str> {
        match &self.phase {
            Phase::Available(version) => Some(version),
            _ => None,
        }
    }

    fn prompt(&self) -> Option<&str> {
        self.offer().filter(|version| self.later.as_deref() != Some(*version))
    }
}

/// How much of the download has arrived, from 0 to 1.
fn fraction(received: u64, total: u64) -> f32 {
    if total == 0 { 0. } else { (received as f64 / total as f64).clamp(0., 1.) as f32 }
}

/// Whole percent, never showing 100 until every byte is in.
fn percent(received: u64, total: u64) -> u32 {
    let percent = (fraction(received, total) * 100.).floor() as u32;
    if received < total { percent.min(99) } else { percent }
}

fn status_line(phase: &Phase, current: &str) -> String {
    match phase {
        Phase::Idle => format!("Hotline {current}"),
        Phase::Checking => "Checking…".into(),
        Phase::Available(version) => format!("Hotline {version} is available"),
        Phase::UpToDate => format!("Hotline {current} is up to date"),
        Phase::Downloading { version, received, total } if *total > 0 => {
            format!("Downloading {version} — {}%", percent(*received, *total))
        }
        Phase::Downloading { version, .. } => format!("Downloading {version}…"),
        Phase::Installing { version } => format!("Installing {version}…"),
        Phase::Restarting { version, .. } => format!("Restarting into {version}…"),
        Phase::RestartRequired => "Update installed. Quit and reopen Hotline to finish.".into(),
        Phase::Failed { message, found: true } => format!("Update failed: {message}"),
        Phase::Failed { message, found: false } => format!("Couldn't check: {message}"),
    }
}

impl Hotline {
    pub(super) fn check_updates_if_due(&mut self, activation: bool, cx: &mut Context<Self>) {
        // The launch timer owns the first check. Wall time includes sleep.
        if activation && self.updater.last_check.is_none() {
            return;
        }
        if self.prefs.auto_update && self.updater.due(SystemTime::now()) {
            self.check_for_updates(false, cx);
        }
    }

    /// Look for a new version. `manual` is true when the user asked for it.
    pub(super) fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        if manual {
            self.updater.later = None;
        }
        self.start_update(manual, None, cx);
    }

    pub(super) fn offered_update(&self) -> Option<&str> {
        self.updater.offer()
    }

    pub(super) fn install_update(&mut self, version: &str, cx: &mut Context<Self>) {
        if self.updater.offer() != Some(version) || self.updater.running || self.app_lock.locked {
            return;
        }
        if self.store.call.is_some() || self.group_call_active() {
            self.show_notice("Finish your call before updating Hotline.", cx);
            return;
        }
        self.updater.later = None;
        self.start_update(true, Some(version.to_owned()), cx);
    }

    fn start_update(&mut self, manual: bool, approved: Option<String>, cx: &mut Context<Self>) {
        if self.updater.phase == Phase::RestartRequired {
            if manual {
                self.show_notice(self.update_status(), cx);
            }
            return;
        }
        if matches!(self.updater.phase, Phase::Restarting { .. }) {
            return;
        }
        if self.updater.running {
            // The check already underway will answer the user too.
            self.updater.manual |= manual;
            return;
        }
        self.updater.last_check = Some(SystemTime::now());
        self.updater.running = true;
        self.updater.manual = manual;
        self.updater.dismissed = false;
        if approved.is_some() || self.updater.offer().is_none() {
            self.updater.phase = Phase::Checking;
        }
        cx.notify();

        let events = update::run(approved);
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.on_update_event(event, cx)).is_err() {
                    return;
                }
            }
            // The channel closes when the updater is done, whatever the outcome.
            this.update(cx, |this, cx| {
                this.updater.running = false;
                cx.notify();
                if this.updater.phase == Phase::Checking {
                    this.on_update_event(update::Event::Failed("The updater stopped unexpectedly".into()), cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn on_update_event(&mut self, event: update::Event, cx: &mut Context<Self>) {
        // Debug builds narrate the update on stderr, minus the stream of progress.
        if cfg!(debug_assertions) && !matches!(event, update::Event::Downloading { received: 1.., .. }) {
            eprintln!("update: {event:?}");
        }
        if self.updater.manual && self.updater.offer().is_some() && let update::Event::Failed(message) = &event {
            self.show_notice(format!("Couldn't check for updates: {message}"), cx);
        }
        self.updater.phase = self.updater.phase.after(event);
        match &self.updater.phase {
            Phase::UpToDate if self.updater.manual => self.show_notice("You're on the latest version", cx),
            // A check that fails on its own is nobody's concern; one the user
            // asked for owes them an answer.
            Phase::Failed { message, found: false } if self.updater.manual => {
                self.show_notice(format!("Couldn't check for updates: {message}"), cx)
            }
            Phase::Restarting { bundle, .. } => {
                let bundle = bundle.clone();
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(RESTART_PAUSE).await;
                    this.update(cx, |this, cx| {
                        // Keep whatever is being typed: it comes back as a draft.
                        this.save_draft(cx);
                        if this.store.call.is_none() && !this.group_call_active() && update::relaunch_after_exit(&bundle).is_ok() {
                            cx.quit();
                        } else {
                            this.updater.phase = Phase::RestartRequired;
                            this.show_notice(this.update_status(), cx);
                            cx.notify();
                        }
                    })
                    .ok();
                })
                .detach();
            }
            _ => {}
        }
        cx.notify();
    }

    /// One line describing the updater's state, for the Settings page.
    pub(super) fn update_status(&self) -> SharedString {
        status_line(&self.updater.phase, &update::current_version()).into()
    }

    pub(super) fn render_update_toast(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let version = self.updater.prompt()?;
        if self.notice.is_some() || self.navigation_blocked() || self.store.call.is_some() || self.group_call_active() {
            return None;
        }
        let later = version.to_owned();
        let install = version.to_owned();
        let toast = div().occlude().flex().items_center().gap(px(10.)).pl(px(14.)).pr(px(9.)).py(px(9.))
            .rounded(px(theme::RADIUS_TOAST)).bg(theme::raised()).border_1().border_color(theme::edge()).shadow_lg()
            .text_size(px(13.))
            .child(badge(ic::DOWNLOAD, theme::link()))
            .child(div().max_w(px(280.)).truncate().font_weight(FontWeight::MEDIUM).child(format!("Hotline {version} is available")))
            .child(div().id("update-later").map(tab_button).px(px(8.)).py(px(5.)).cursor_pointer()
                .text_color(theme::text_dim()).hover(|s| s.text_color(theme::text())).child("Later")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.updater.later = Some(later.clone());
                    cx.notify();
                })))
            .child(primary_button("update-install", "Update", self.updater.running).w(px(78.)).h(px(30.))
                .on_click(cx.listener(move |this, _, _, cx| this.install_update(&install, cx))));
        Some(div().absolute().top(px(70.)).left_0().w_full().flex().justify_center()
            .child(motion::appear(toast, "update-toast", motion::MEDIUM, -10.)).into_any_element())
    }

    /// Progress strip shown under the chat list while an update is underway.
    pub(super) fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = match &self.updater.phase {
            Phase::Idle | Phase::Checking | Phase::Available(_) | Phase::UpToDate | Phase::Failed { found: false, .. } => return None,
            Phase::Failed { .. } if self.updater.dismissed => return None,
            Phase::Downloading { version, received, total } => {
                let known = *total > 0;
                let sizes = if known {
                    format!("{} of {}", util::file_size(*received as i64), util::file_size(*total as i64))
                } else {
                    util::file_size(*received as i64)
                };
                progress_card(
                    ic::DOWNLOAD,
                    format!("Updating to {version}"),
                    known.then(|| format!("{}%", percent(*received, *total))),
                    if known { Bar::Fraction(fraction(*received, *total)) } else { Bar::Busy },
                    sizes,
                )
            }
            Phase::Installing { version } => {
                progress_card(ic::DOWNLOAD, format!("Updating to {version}"), None, Bar::Busy, "Installing…".into())
            }
            Phase::Restarting { version, .. } => {
                progress_card(ic::REFRESH, format!("Updated to {version}"), None, Bar::Fraction(1.), "Restarting…".into())
            }
            Phase::RestartRequired => progress_card(
                ic::REFRESH, "Update installed".into(), None, Bar::Fraction(1.), "Quit and reopen Hotline to finish.".into(),
            ),
            Phase::Failed { message, .. } => self.failure_card(message, cx),
        };
        // One entrance for the progress card as it moves through its stages,
        // and another if it turns into the failure card.
        let id = if matches!(self.updater.phase, Phase::Failed { .. }) { "update-failed" } else { "update-banner" };
        Some(
            div()
                .flex_none()
                .px(px(10.))
                .pt(px(6.))
                .pb(px(10.))
                .child(motion::appear(card, id, motion::MEDIUM, 10.))
                .into_any_element(),
        )
    }

    fn failure_card(&self, message: &str, cx: &mut Context<Self>) -> Div {
        card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .child(badge(ic::ALERT, theme::danger()))
                    .child(title("Update failed".into()))
                    .child(icon_button("update-dismiss", ic::CLOSE, 24.).on_click(cx.listener(|this, _, _, cx| {
                        this.updater.dismissed = true;
                        cx.notify();
                    }))),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme::text_dim())
                            .line_clamp(3)
                            .child(SharedString::from(message.to_string())),
                    )
                    .child(
                        div()
                            .id("update-retry")
                            .flex_none()
                            .h(px(26.))
                            .px(px(12.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .bg(theme::accent_soft())
                            .text_size(px(12.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::accent())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::accent_alpha(0.26)))
                            .child("Retry")
                            .on_click(cx.listener(|this, _, _, cx| this.check_for_updates(true, cx))),
                    ),
            )
    }
}

enum Bar {
    /// Filled this far, from 0 to 1.
    Fraction(f32),
    /// Working, with no way to say how far along.
    Busy,
}

fn card() -> Div {
    div().w_full().px(px(12.)).py(px(11.)).rounded(px(14.)).bg(theme::field()).flex().flex_col().gap(px(9.))
}

/// Small round tinted icon that leads the card.
fn badge(path: &'static str, color: Rgba) -> Div {
    div()
        .size(px(24.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(Rgba { a: 0.16, ..color })
        .child(icon(path, 14., color))
}

fn title(text: SharedString) -> Div {
    div().flex_1().min_w_0().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(text)
}

fn progress_card(path: &'static str, heading: String, trailing: Option<String>, bar: Bar, detail: String) -> Div {
    let track = div().w_full().h(px(4.)).rounded_full().bg(theme::overlay(0.08)).overflow_hidden();
    let fill = || div().h_full().rounded_full().bg(theme::accent());
    let track = match bar {
        // Never narrower than the bar is tall, so the start reads as a dot
        // rather than nothing.
        Bar::Fraction(part) => track.child(fill().w(relative(part.clamp(0.02, 1.)))),
        Bar::Busy if motion::reduced() => track.child(fill().w_full().opacity(0.55)),
        // A short run of accent sliding across the track, over and over.
        Bar::Busy => track.relative().child(
            fill().absolute().top_0().w(relative(0.36)).with_animation(
                "update-busy",
                Animation::new(Duration::from_millis(1100)).repeat().with_easing(gpui::ease_in_out),
                |fill, t| fill.left(relative(-0.36 + 1.36 * t)),
            ),
        ),
    };
    card()
        .child(
            div().flex().items_center().gap(px(9.)).child(badge(path, theme::accent())).child(title(heading.into())).children(
                trailing.map(|text| {
                    div().flex_none().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(theme::text_dim()).child(text)
                }),
            ),
        )
        .child(track)
        .child(div().text_size(px(11.5)).text_color(theme::text_dim()).child(detail))
}

#[cfg(test)]
mod tests {
    use super::{Phase, State, fraction, percent, status_line};
    use crate::update::Event;

    fn downloading(received: u64, total: u64) -> Phase {
        Phase::Downloading { version: "0.2.0".into(), received, total }
    }

    #[test]
    fn background_checks_are_due_after_thirty_minutes_including_sleep() {
        let start = super::SystemTime::UNIX_EPOCH;
        let mut state = State::default();
        assert!(state.due(start));
        state.last_check = Some(start);
        assert!(!state.due(start + super::Duration::from_secs(1799)));
        assert!(state.due(start + super::Duration::from_secs(1800)));
        let wake = start + super::Duration::from_secs(86400);
        assert!(state.due(wake));
        state.running = true;
        assert!(!state.due(wake));
        state.running = false;
        state.last_check = Some(wake);
        assert!(!state.due(wake));
    }

    #[test]
    fn later_hides_only_this_version_and_preserves_the_settings_action() {
        let available = |v: &str| Event::Available { version: v.to_owned() };
        let mut state = State { phase: Phase::Checking.after(available("2")), ..State::default() };
        assert_eq!(state.prompt(), Some("2"));
        state.later = Some("2".into());
        state.phase = state.phase.after(Event::Checking).after(Event::Failed("offline".into()));
        assert_eq!(state.offer(), Some("2"));
        state.phase = state.phase.after(available("2"));
        assert_eq!(state.prompt(), None);
        state.phase = state.phase.after(available("3"));
        assert_eq!(state.prompt(), Some("3"));
        state.phase = state.phase.after(Event::UpToDate);
        assert_eq!(state.offer(), None);
    }

    #[test]
    fn progress_is_clamped_and_honest() {
        assert_eq!(fraction(0, 0), 0.);
        assert_eq!(fraction(50, 100), 0.5);
        assert_eq!(fraction(150, 100), 1.);
        assert_eq!(percent(42, 100), 42);
        assert_eq!(percent(999, 1000), 99);
        assert_eq!(percent(1000, 1000), 100);
        assert_eq!(percent(5, 0), 0);
    }

    #[test]
    fn status_lines() {
        assert!(status_line(&Phase::RestartRequired, "0.1.0").contains("Quit and reopen"));
        assert_eq!(status_line(&Phase::Idle, "0.1.0"), "Hotline 0.1.0");
        assert_eq!(status_line(&Phase::Checking, "0.1.0"), "Checking…");
        assert_eq!(status_line(&Phase::UpToDate, "0.1.0"), "Hotline 0.1.0 is up to date");
        assert_eq!(status_line(&downloading(42, 100), "0.1.0"), "Downloading 0.2.0 — 42%");
        assert_eq!(status_line(&downloading(42, 0), "0.1.0"), "Downloading 0.2.0…");
        let failed = Phase::Failed { message: "offline".into(), found: false };
        assert_eq!(status_line(&failed, "0.1.0"), "Couldn't check: offline");
    }

    #[test]
    fn failures_remember_whether_an_update_was_found() {
        let failed = |from: Phase| from.after(Event::Failed("x".into()));
        assert_eq!(failed(Phase::Checking), Phase::Failed { message: "x".into(), found: false });
        assert_eq!(failed(downloading(1, 2)), Phase::Failed { message: "x".into(), found: true });
        assert_eq!(
            failed(Phase::Installing { version: "0.2.0".into() }),
            Phase::Failed { message: "x".into(), found: true }
        );
        assert_eq!(
            Phase::Installing { version: "0.2.0".into() }.after(Event::Ready { version: "0.2.0".into(), bundle: "Hotline.app".into() }),
            Phase::Restarting { version: "0.2.0".into(), bundle: "Hotline.app".into() }
        );
    }
}
