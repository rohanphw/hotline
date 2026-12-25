//! Local UI lock. TDLib stays connected, but no chat or settings views are
//! mounted while locked. Only macOS evaluates the user's credentials.
use super::*;
use crate::theme::px;
use gpui::{AnyElement, FontWeight};
use std::{
    fs, io,
    path::Path,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::SystemTime,
};

// Shared so a background account redacts too, once any account has turned
// the lock on. Turning it off is an explicit write; loading a demo account
// must not clear it.
static REDACT: AtomicBool = AtomicBool::new(false);

pub(super) fn notifications_redacted() -> bool {
    REDACT.load(Ordering::Relaxed)
}

fn publish_redaction(enabled: bool) {
    REDACT.store(enabled, Ordering::Relaxed);
}

/// Enabled, idle timeout, and whether the session is currently locked.
/// Every slot reads this. Only the account mounted in the window writes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Policy {
    pub enabled: bool,
    pub minutes: u64,
    pub locked: bool,
}

static POLICY: Mutex<Option<Policy>> = Mutex::new(None);

pub(super) fn current_policy() -> Option<Policy> {
    *POLICY.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Whether the window's session is locked right now, as the account on screen
/// last published it. Readable from a background account without borrowing
/// the shell or the visible account.
pub(super) fn session_locked() -> bool {
    current_policy().is_some_and(|policy| policy.locked)
}

pub(super) fn publish_policy(state: &State) {
    let policy = Policy { enabled: state.enabled, minutes: state.minutes, locked: state.enabled && state.locked };
    *POLICY.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(policy);
    publish_redaction(policy.enabled);
}

/// An in-flight Touch ID prompt may commit only for the account that started
/// it, and only while that account is still the one in the window.
pub(super) fn commit_allowed(account_active: bool, generation: u64, current: u64, busy: bool) -> bool {
    account_active && busy && generation == current
}

pub(super) const DELAYS: &[(u64, &str)] = &[(1, "1 minute"), (5, "5 minutes"), (15, "15 minutes"), (60, "1 hour"), (0, "Never")];

// The presence of this file enables the lock. An unreadable setting must
// never silently turn protection off. Its only content is the idle timeout.
fn load(path: &Path) -> Option<u64> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        result => {
            Some(result.ok().and_then(|s| s.parse().ok()).filter(|n| DELAYS.iter().any(|(minutes, _)| minutes == n)).unwrap_or(1))
        }
    }
}

fn save(path: &Path, minutes: u64) -> io::Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let file = tempfile::NamedTempFile::new_in(dir)?;
    fs::write(file.path(), minutes.to_string())?;
    file.persist(path)?;
    Ok(())
}

#[derive(Default)]
pub(super) struct State {
    pub enabled: bool,
    pub locked: bool,
    pub available: bool,
    pub busy: bool,
    pub error: Option<&'static str>,
    pub notification: Option<String>,
    pub minutes: u64,
    pub choosing: bool,
    last_activity: Option<SystemTime>,
    timer: Option<gpui::Task<()>>,
    generation: u64,
}

impl State {
    pub fn new(demo: bool) -> Self {
        if let Some(policy) = current_policy() {
            publish_redaction(policy.enabled);
            return Self { enabled: policy.enabled, locked: policy.locked, minutes: policy.minutes, ..Self::default() };
        }
        let minutes = if demo { None } else { load(&data_dir().join("app-lock")) };
        let state = Self::from_setting(minutes);
        publish_policy(&state);
        state
    }

    fn from_setting(minutes: Option<u64>) -> Self {
        if minutes.is_some() {
            publish_redaction(true);
        }
        Self { enabled: minutes.is_some(), locked: minutes.is_some(), minutes: minutes.unwrap_or(1), ..Self::default() }
    }

    fn automatic(&self) -> bool {
        self.enabled && !self.locked && self.minutes != 0
    }

    fn remaining(&self, now: SystemTime) -> Option<Duration> {
        if !self.automatic() {
            return None;
        }
        let elapsed = now.duration_since(self.last_activity?).unwrap_or(Duration::MAX);
        Some(Duration::from_secs(60 * self.minutes).saturating_sub(elapsed))
    }

    fn invalidate(&mut self) {
        self.generation += 1;
        self.busy = false;
        self.error = None;
    }

    fn begin(&mut self) -> Option<u64> {
        if self.busy {
            return None;
        }
        self.invalidate();
        self.busy = true;
        Some(self.generation)
    }

    /// Drop a background slot's timer and any Touch ID prompt so it cannot
    /// commit the shared lock.
    pub(super) fn suspend_background(&mut self) {
        self.invalidate();
        self.timer = None;
    }

    /// Copy a policy from the active slot. Drops any Touch ID prompt started
    /// against the previous enabled / locked pair.
    pub(super) fn mirror_settings(&mut self, enabled: bool, minutes: u64, locked: bool) {
        self.invalidate();
        self.timer = None;
        self.choosing = false;
        self.enabled = enabled;
        self.minutes = minutes;
        self.locked = enabled && locked;
        publish_redaction(self.enabled);
    }

    fn finish(&mut self, generation: u64, result: Result<(), &'static str>, path: &Path) {
        if !self.busy || generation != self.generation {
            return;
        }
        self.busy = false;
        if let Err(error) = result {
            self.error = Some(error);
        } else if self.locked {
            self.locked = false;
        } else {
            let change = if self.enabled { fs::remove_file(path) } else { save(path, self.minutes) };
            if change.is_ok() {
                self.enabled = !self.enabled;
                publish_redaction(self.enabled);
                self.choosing = false;
            } else {
                self.error = Some("Couldn’t save the app lock setting. Try again.");
            }
        }
    }
}

impl Hotline {
    pub(super) fn lock_now(&mut self, cx: &mut Context<Self>) {
        self.app_lock.invalidate();
        self.app_lock.timer = None;
        self.app_lock.choosing = false;
        if !self.app_lock.enabled || self.app_lock.locked {
            cx.notify();
            return;
        }
        self.app_lock.locked = true;
        self.selection = None;
        self.open_when_ready.clear();
        self.menu = None;
        // Moderation never waits behind the lock screen for a confirming click.
        self.close_admin(cx);
        self.receipts = Default::default();
        self.notice = None;
        self.stop_playback(cx);
        self.pause_for_lock(cx);
        self.close_viewer(cx);
        // A Mini App window would stay readable over the lock screen.
        self.close_mini_app(cx);
        // Bot dialogs may hold a typed password or a pending share.
        self.close_bot_request(cx);
        // A shown position or phone number; live locations pause until unlock.
        self.close_sharing(cx);
        // Recent calls list who was called; in-flight replies are dropped.
        self.close_call_history();
        // An unsaved background choice is dropped too.
        self.close_colour_picker();
        if self.account_active {
            publish_policy(&self.app_lock);
            self.announced_lock = None;
        }
        cx.notify();
    }

    fn clear_lock_notifications(&mut self, cx: &mut Context<Self>) {
        for ((chat, topic), _) in self.notified.drain() {
            cx.dismiss_system_notification(&super::account_notifications::message_tag(self.account_id, chat, topic)).detach();
        }
        self.clear_call_notification(cx);
    }

    pub(super) fn lock_on_hide(&mut self, cx: &mut Context<Self>) {
        if !self.account_active {
            self.app_lock.invalidate();
            self.app_lock.timer = None;
            return;
        }
        if self.app_lock.automatic() {
            self.lock_now(cx);
        } else if self.app_lock.busy {
            self.app_lock.invalidate();
            cx.notify();
        }
    }

    pub(super) fn change_auto_lock(&mut self, minutes: u64, cx: &mut Context<Self>) {
        if !self.account_active || self.app_lock.locked || !self.app_lock.enabled || self.app_lock.busy {
            return;
        }
        self.app_lock.choosing = false;
        if save(&data_dir().join("app-lock"), minutes).is_ok() {
            self.app_lock.minutes = minutes;
            self.app_lock.error = None;
            publish_policy(&self.app_lock);
            self.announced_lock = None;
            self.arm_auto_lock(cx);
        } else {
            self.app_lock.error = Some("Couldn’t save the auto-lock setting.");
        }
        cx.notify();
    }

    // One timer per unlocked session. Input only advances the deadline.
    pub(super) fn arm_auto_lock(&mut self, cx: &mut Context<Self>) {
        self.app_lock.timer = None;
        if !self.account_active {
            return;
        }
        self.app_lock.last_activity = Some(SystemTime::now());
        let Some(mut wait) = self.app_lock.remaining(SystemTime::now()) else { return };
        self.app_lock.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(wait).await;
                let Ok(Some(remaining)) = this.update(cx, |this, cx| {
                    if !this.account_active {
                        return None;
                    }
                    let remaining = this.app_lock.remaining(SystemTime::now())?;
                    if remaining.is_zero() {
                        this.lock_now(cx);
                        return None;
                    }
                    Some(remaining)
                }) else {
                    break;
                };
                wait = remaining;
            }
        }));
    }

    pub(super) fn lock_activity(&mut self, cx: &mut Context<Self>) {
        if !self.account_active {
            return;
        }
        let now = SystemTime::now();
        if let Some(remaining) = self.app_lock.remaining(now) {
            if remaining.is_zero() {
                self.lock_now(cx);
            } else {
                self.app_lock.last_activity = Some(now);
            }
        }
    }

    pub(super) fn authenticate_lock(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.demo || !self.account_active {
            return;
        }
        let Some(generation) = self.app_lock.begin() else { return };
        let unlocking = self.app_lock.locked;
        let enabling = !self.app_lock.enabled;
        let reason = if unlocking {
            "Unlock Hotline"
        } else if enabling {
            "Enable Touch ID for Hotline"
        } else {
            "Turn off the Hotline app lock"
        };
        let handle = window.window_handle();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = crate::local_auth::authenticate(reason, enabling).await;
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !commit_allowed(this.account_active, generation, this.app_lock.generation, this.app_lock.busy) {
                            return;
                        }
                        this.app_lock.finish(generation, result, &data_dir().join("app-lock"));
                        if this.app_lock.error.is_none() {
                            publish_policy(&this.app_lock);
                            this.announced_lock = None;
                            this.window_active = window.is_window_active();
                            this.arm_auto_lock(cx);
                            if enabling {
                                this.clear_lock_notifications(cx);
                            }
                            if unlocking {
                                // Open on the next frame, once the lock screen is gone.
                                if let Some(tag) = this.app_lock.notification.take() {
                                    this.queued_notification = Some(tag);
                                } else if this.window_active && !this.settings.open && !this.call_in_front() {
                                    if this.at_bottom {
                                        this.store.mark_open_chat_read();
                                    }
                                    if this.store.open.is_some() {
                                        this.focus_composer(window, cx);
                                    }
                                }
                            }
                        }
                        cx.notify();
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    pub(super) fn lock_screen(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        }
        let busy = self.app_lock.busy;
        div()
            .size_full()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(".SystemUIFont")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &Quit, _, cx| cx.quit()))
            .on_action(cx.listener(|this, _: &HideApp, _, cx| {
                this.lock_now(cx);
                cx.hide();
            }))
            .on_action(cx.listener(|this, _: &Minimize, window, cx| {
                this.lock_now(cx);
                window.minimize_window();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "enter" && !event.keystroke.modifiers.modified() {
                    this.authenticate_lock(window, cx);
                    cx.stop_propagation();
                }
            }))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(auth::drag_strip().absolute().top_0().left_0())
            .when(self.store.call.is_some() || self.group_call_active(), |screen| {
                screen.child(
                    div()
                        .absolute()
                        .top(px(46.))
                        .text_size(px(13.))
                        .text_color(theme::accent())
                        .child("Unlock to access call controls"),
                )
            })
            .child(widgets::logo(88.))
            .child(div().mt(px(8.)).text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child("Hotline is locked"))
            .child(
                div()
                    .mt(px(10.))
                    .text_size(px(14.))
                    .text_color(theme::text_dim())
                    .child("Use Touch ID or your Mac password to continue."),
            )
            .child(
                div().mt(px(24.)).w(px(200.)).child(
                    widgets::primary_button("unlock", if busy { "Authenticating…" } else { "Unlock with Touch ID" }, busy)
                        .on_click(cx.listener(|this, _, window, cx| this.authenticate_lock(window, cx))),
                ),
            )
            .children(
                self.app_lock.error.map(|error| div().mt(px(14.)).text_size(px(13.)).text_color(theme::text_dim()).child(error)),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enable_unlock_and_disable_require_successful_authentication() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-lock");
        let mut state = State::from_setting(load(&path));
        assert!(!state.enabled && !state.locked);
        for step in 0..3 {
            let token = state.begin().unwrap();
            assert_eq!(state.begin(), None);
            let before = (state.enabled, state.locked, load(&path));
            state.finish(token, Err("cancel"), &path);
            assert_eq!(before, (state.enabled, state.locked, load(&path)));
            let token = state.begin().unwrap();
            state.finish(token, Ok(()), &path);
            match step {
                0 => {
                    assert!(state.enabled && !state.locked);
                    assert_eq!(load(&path), Some(1));
                    state = State::from_setting(load(&path));
                    assert!(state.locked);
                }
                1 => assert!(state.enabled && !state.locked),
                _ => assert!(!state.enabled && !state.locked && load(&path).is_none()),
            }
        }
    }

    #[test]
    fn stale_success_does_not_unlock_or_disable_protection() {
        let mut state = State::from_setting(Some(5));
        let token = state.begin().unwrap();
        state.invalidate();
        let next = state.begin().unwrap();
        state.finish(token, Ok(()), Path::new("unused"));
        assert!(state.busy && state.locked);
        state.finish(next, Err("cancel"), Path::new("unused"));
        assert!(state.locked && !state.busy);
    }

    #[test]
    fn never_disables_idle_and_close_lock_but_launch_stays_locked() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-lock");
        save(&path, 0).unwrap();
        let mut state = State::from_setting(load(&path));
        assert!(state.enabled && state.locked);
        state.locked = false;
        state.last_activity = Some(SystemTime::UNIX_EPOCH);
        assert!(!state.automatic());
        assert_eq!(state.remaining(SystemTime::now()), None);
    }

    #[test]
    fn timeouts_persist_and_activity_moves_the_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app-lock");
        for &(minutes, _) in DELAYS.iter().filter(|(m, _)| *m > 0) {
            save(&path, minutes).unwrap();
            let mut state = State::from_setting(load(&path));
            state.locked = false;
            let start = SystemTime::now();
            state.last_activity = Some(start);
            let end = start + Duration::from_secs(minutes * 60);
            assert_eq!(state.remaining(end), Some(Duration::ZERO));
            state.last_activity = Some(start + Duration::from_secs(3));
            assert_eq!(state.remaining(end), Some(Duration::from_secs(3)));
            assert_eq!(state.remaining(start), Some(Duration::ZERO));
        }
        fs::write(&path, "invalid").unwrap();
        assert_eq!(load(&path), Some(1));
    }

    #[test]
    fn persistence_failure_never_reports_success() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = State::from_setting(None);
        let token = state.begin().unwrap();
        state.finish(token, Ok(()), dir.path());
        assert!(state.error.is_some() && !state.enabled);
    }

    #[test]
    fn mirroring_copies_enabled_minutes_and_locked_and_drops_stale_prompts() {
        let mut state = State::from_setting(None);
        let token = state.begin().unwrap();
        state.mirror_settings(true, 15, true);
        assert!(state.enabled && state.locked && state.minutes == 15 && !state.busy);
        state.finish(token, Ok(()), Path::new("unused"));
        assert!(state.enabled && state.locked && state.minutes == 15);

        state.mirror_settings(true, 0, false);
        assert!(state.enabled && !state.locked && state.minutes == 0);
        assert!(!state.automatic());

        state.locked = false;
        state.mirror_settings(false, 1, true);
        assert!(!state.enabled && !state.locked && state.minutes == 1);
    }

    #[test]
    fn inactive_auth_cannot_commit() {
        let state = State::from_setting(Some(5));
        assert!(!commit_allowed(false, 1, 1, true));
        assert!(!commit_allowed(true, 1, 2, true));
        assert!(!commit_allowed(true, 1, 1, false));
        assert!(commit_allowed(true, state.generation, state.generation, true));
    }
}
