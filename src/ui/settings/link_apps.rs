//! Settings for `tg:` links: which app macOS opens them with.
//!
//! What is shown is always what macOS reports, never what was asked for: the
//! user may decline a change in the system's own dialog, or make one elsewhere.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use gpui::{AnyElement, Context, SharedString, div, prelude::*};

use super::{
    Page,
    view::{Pill, pill, row, section, titled, value_text},
};
use crate::{
    launch_services::{self, ChangeError, LinkApp, LinkApps},
    theme,
    theme::px,
    ui::{Hotline, widgets::*},
};

/// The default app belongs to the Mac, not to an account, and every account
/// has its own `State`. So the turn to change it is shared by all of them.
static CHANGING: AtomicBool = AtomicBool::new(false);

/// Held until macOS has answered a change; no other can start meanwhile.
struct Turn;

impl Turn {
    fn take() -> Option<Self> {
        // Built only when free: dropping a `Turn` gives the turn back.
        (!CHANGING.swap(true, Ordering::AcqRel)).then(|| Turn)
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        CHANGING.store(false, Ordering::Release);
    }
}

#[derive(Default)]
pub struct State {
    /// What macOS last reported.
    apps: Option<LinkApps>,
    /// Number of the last read started.
    started: u64,
    /// Number of the read in `apps`. One started earlier never replaces it.
    shown: u64,
    /// The choice macOS hasn't answered yet. Kept while Settings is closed.
    pending: Option<Pick>,
    error: Option<SharedString>,
}

impl State {
    fn start_read(&mut self) -> u64 {
        self.started += 1;
        self.started
    }

    fn land(&mut self, read: u64, apps: LinkApps) {
        if read > self.shown {
            self.shown = read;
            self.apps = Some(apps);
        }
    }

    /// Start a change and its first read. `None` while another is unanswered.
    fn begin(&mut self, pick: Pick) -> Option<(Turn, u64)> {
        if self.pending.is_some() {
            return None;
        }
        let Some(turn) = Turn::take() else {
            self.error = Some("macOS hasn’t answered a change made from another account yet.".into());
            return None;
        };
        self.error = None;
        self.pending = Some(pick);
        Some((turn, self.start_read()))
    }

    /// The change was answered. True when the choice is in effect, judged by
    /// the newest report, which may be later than the one that came with it.
    fn finish(&mut self, pick: &Pick, read: u64, apps: LinkApps, result: Result<(), ChangeError>) -> bool {
        self.pending = None;
        self.land(read, apps);
        let default = self.apps.as_ref().and_then(|apps| apps.default.as_ref());
        let done = in_effect(pick, default);
        self.error = if done { None } else { Some(explain(result, default).into()) };
        done
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pick {
    Hotline,
    /// Hotline is the default app and asks which app opens each link.
    Ask,
    App(LinkApp),
}

/// The choice in effect. Asking only counts while links come to Hotline.
fn current(default: Option<&LinkApp>, ask: bool) -> Option<Pick> {
    let app = default?;
    Some(match (app.is_hotline(), ask) {
        (true, true) => Pick::Ask,
        (true, false) => Pick::Hotline,
        (false, _) => Pick::App(app.clone()),
    })
}

/// Whether macOS already sends links where `pick` needs them.
fn in_effect(pick: &Pick, default: Option<&LinkApp>) -> bool {
    default.is_some_and(|app| match pick {
        Pick::Hotline | Pick::Ask => app.is_hotline(),
        Pick::App(wanted) => wanted.same(app),
    })
}

/// The installed app to make the default, looked up again at the click.
fn target(pick: &Pick, apps: &LinkApps) -> Option<LinkApp> {
    match pick {
        Pick::Hotline | Pick::Ask => apps.hotline.clone(),
        Pick::App(wanted) => apps.others.iter().find(|app| app.same(wanted)).cloned(),
    }
}

/// Why the choice didn't take, and what is true instead.
fn explain(result: Result<(), ChangeError>, default: Option<&LinkApp>) -> String {
    let reason = match result {
        Err(ChangeError::Canceled) => "Canceled.",
        Err(ChangeError::Missing) => "That app is no longer where it was.",
        Err(ChangeError::Failed) | Ok(()) => "macOS didn’t make the change.",
    };
    match default {
        Some(app) => format!("{reason} {} still opens Telegram links.", app.name()),
        None => format!("{reason} No app opens Telegram links."),
    }
}

impl Hotline {
    /// The page opened. A change macOS hasn't answered is still waiting.
    pub(super) fn load_link_apps(&mut self, cx: &mut Context<Self>) {
        self.settings.link_apps.error = None;
        self.read_link_apps(cx);
    }

    /// Back in front with the page open: show what macOS says now.
    pub(in crate::ui) fn refresh_link_apps(&mut self, cx: &mut Context<Self>) {
        if self.settings.open && self.settings.page == Page::General {
            self.read_link_apps(cx);
        }
    }

    fn read_link_apps(&mut self, cx: &mut Context<Self>) {
        let read = self.settings.link_apps.start_read();
        cx.spawn(async move |this, cx| {
            let apps = cx.background_executor().spawn(async { launch_services::link_apps() }).await;
            this.update(cx, |this, cx| {
                this.settings.link_apps.land(read, apps);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// A row was clicked: the only place that changes the default app. Clicks
    /// are ignored until macOS has answered the previous one.
    fn choose_link_app(&mut self, pick: Pick, cx: &mut Context<Self>) {
        if self.demo {
            return;
        }
        let begun = self.settings.link_apps.begin(pick.clone());
        cx.notify();
        let Some((turn, mut read)) = begun else { return };
        cx.spawn(async move |this, cx| {
            let _turn = turn;
            let mut apps = cx.background_executor().spawn(async { launch_services::link_apps() }).await;
            let mut result = Ok(());
            if !in_effect(&pick, apps.default.as_ref()) {
                result = match target(&pick, &apps) {
                    Some(app) => launch_services::set_default_link_app(&app).await,
                    None => Err(ChangeError::Missing),
                };
                // An accepted change can take a moment to show up.
                for attempt in 0..4 {
                    if attempt > 0 {
                        cx.background_executor().timer(Duration::from_millis(250)).await;
                    }
                    let Ok(next) = this.update(cx, |this, _| this.settings.link_apps.start_read()) else { return };
                    read = next;
                    apps = cx.background_executor().spawn(async { launch_services::link_apps() }).await;
                    if result.is_err() || in_effect(&pick, apps.default.as_ref()) {
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| this.link_app_answered(pick, read, apps, result, cx)).ok();
        })
        .detach();
    }

    fn link_app_answered(
        &mut self,
        pick: Pick,
        read: u64,
        apps: LinkApps,
        result: Result<(), ChangeError>,
        cx: &mut Context<Self>,
    ) {
        let done = self.settings.link_apps.finish(&pick, read, apps, result);
        // Asking starts or stops only once links really go where it needs them.
        let ask = pick == Pick::Ask;
        if done && self.prefs.ask_link_app != ask {
            self.prefs.ask_link_app = ask;
            self.prefs.save();
            self.share_prefs(cx);
        }
        cx.notify();
    }

    pub(super) fn link_apps_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        const LABEL: &str = "Telegram Links";
        let copied = row()
            .child(titled("Open a copied link", Some("For t.me links that open in your browser or another app".into())))
            .child(pill("open-copied-link", "Open", Pill::Neutral, true, cx.listener(|this, _, _, cx| this.open_copied_link(cx))))
            .into_any_element();
        let state = &self.settings.link_apps;
        let Some(apps) = &state.apps else {
            let loading = row().text_size(px(13.)).text_color(theme::text_faint()).child("Loading…").into_any_element();
            return section(Some(LABEL), vec![loading, copied], None);
        };

        let default = apps.default.as_ref();
        let selected = current(default, self.prefs.ask_link_app);
        let summary = default.map_or_else(|| "None".to_string(), LinkApp::name);
        let mut rows = vec![row().child(titled("Default app now", None)).child(value_text(summary)).into_any_element()];

        // Only an installed copy can become the default. If one already is,
        // asking can still be switched on or off from here.
        let ours = apps.hotline.is_some() || default.is_some_and(LinkApp::is_hotline);
        let own = |subtitle: &'static str| Some(if ours { subtitle } else { "Move Hotline to Applications first" }.into());
        let mut options: Vec<(Pick, String, Option<SharedString>, bool)> = vec![
            (Pick::Hotline, "Hotline".into(), own("Open links here"), ours),
            (Pick::Ask, "Ask Every Time".into(), own("Links come to Hotline, which asks which app to use"), ours),
        ];
        options.extend(
            launch_services::labels(&apps.others)
                .into_iter()
                .zip(&apps.others)
                .map(|(label, app)| (Pick::App(app.clone()), label, None, true)),
        );
        for (ix, (pick, label, subtitle, available)) in options.into_iter().enumerate() {
            let chosen = match (&selected, &pick) {
                (Some(Pick::App(app)), Pick::App(other)) => app.same(other),
                (selected, pick) => selected.as_ref() == Some(pick),
            };
            let waiting = state.pending.as_ref() == Some(&pick);
            rows.push(
                row()
                    .id(("link-app", ix))
                    .pl(px(28.))
                    .child(titled(label, subtitle))
                    .children(waiting.then(|| value_text("Waiting for macOS…")))
                    .children(chosen.then(|| icon(ic::CHECK, 14., theme::accent())))
                    // One change at a time: the other rows wait for the answer.
                    .when(state.pending.is_some() && !waiting, |row| row.opacity(0.5))
                    .map(|row| {
                        if available && !self.demo {
                            tab_button(row)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::hover()))
                                .on_click(cx.listener(move |this, _, _, cx| this.choose_link_app(pick.clone(), cx)))
                        } else {
                            row.opacity(0.5)
                        }
                    })
                    .into_any_element(),
            );
        }
        if let Some(error) = state.error.clone() {
            let text = div().flex_1().min_w_0().text_size(px(13.)).text_color(theme::danger()).child(error);
            rows.push(row().child(text).into_any_element());
        }
        rows.push(copied);
        let note = if self.demo {
            "Changing the default app is unavailable in demo mode."
        } else {
            "Applies to tg:// links, which web pages use to open a Telegram app. macOS may ask you to confirm a change. \
             Links to t.me are web links: macOS opens them in your browser or an associated app. To open one in Hotline, copy it \
             and use Open a copied link. Hotline never changes your default browser."
        };
        section(Some(LABEL), rows, Some(note.into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(id: &str, name: &str) -> LinkApp {
        LinkApp { id: id.into(), path: format!("/Applications/{name}.app").into() }
    }

    fn hotline() -> LinkApp {
        app("app.hotline.mac", "Hotline")
    }

    fn telegram() -> LinkApp {
        app("ru.keepcoder.Telegram", "Telegram")
    }

    #[test]
    fn the_shown_choice_follows_macos_not_the_saved_one() {
        assert_eq!(current(Some(&hotline()), false), Some(Pick::Hotline));
        assert_eq!(current(Some(&hotline()), true), Some(Pick::Ask));
        // Changed elsewhere while Hotline was set to ask.
        assert_eq!(current(Some(&telegram()), true), Some(Pick::App(telegram())));
        assert_eq!(current(None, true), None);
    }

    #[test]
    fn a_choice_counts_only_once_macos_reports_it() {
        for pick in [Pick::Hotline, Pick::Ask] {
            assert!(in_effect(&pick, Some(&hotline())));
            assert!(!in_effect(&pick, Some(&telegram())));
            assert!(!in_effect(&pick, None));
        }
        // macOS may report the identifier in another case, or another copy.
        let elsewhere = LinkApp { id: "ru.keepcoder.telegram".into(), path: "/Users/someone/Applications/Telegram.app".into() };
        assert!(in_effect(&Pick::App(telegram()), Some(&elsewhere)));
        assert!(!in_effect(&Pick::App(telegram()), Some(&hotline())));
    }

    #[test]
    fn a_stale_row_is_looked_up_again() {
        let moved = LinkApp { path: "/Users/someone/Applications/Telegram.app".into(), ..telegram() };
        let apps = LinkApps { default: None, hotline: None, others: vec![moved.clone()] };
        assert_eq!(target(&Pick::App(telegram()), &apps), Some(moved));
        assert_eq!(target(&Pick::App(app("com.example.gone", "Gone")), &apps), None);
        // This copy isn't installed, so it can't be made the default.
        assert_eq!(target(&Pick::Ask, &apps), None);
        let installed = LinkApps { hotline: Some(hotline()), ..apps };
        assert_eq!(target(&Pick::Ask, &installed), Some(hotline()));
    }

    fn opened_by(default: LinkApp) -> LinkApps {
        LinkApps { default: Some(default), hotline: Some(hotline()), others: vec![telegram()] }
    }

    /// The turn is shared by the whole process, so only this test takes it.
    #[test]
    fn one_change_at_a_time_across_accounts() {
        let (mut first, mut second) = (State::default(), State::default());
        let (turn, read) = first.begin(Pick::Ask).expect("nothing is pending");
        // Another row, or the same one, waits for the answer.
        assert!(first.begin(Pick::App(telegram())).is_none());
        assert!(first.begin(Pick::Ask).is_none());
        assert_eq!(first.pending, Some(Pick::Ask));
        // So does another account's page, which says why.
        assert!(second.begin(Pick::Hotline).is_none());
        assert!(second.pending.is_none() && second.error.is_some());

        assert!(first.finish(&Pick::Ask, read, opened_by(hotline()), Ok(())));
        assert!(first.pending.is_none() && first.error.is_none());
        drop(turn);
        assert!(second.begin(Pick::Hotline).is_some());
        assert!(second.error.is_none());
    }

    #[test]
    fn an_older_read_never_replaces_a_newer_one() {
        let mut state = State::default();
        let (old, new) = (state.start_read(), state.start_read());
        state.land(new, opened_by(telegram()));
        state.land(old, opened_by(hotline()));
        assert_eq!(state.apps, Some(opened_by(telegram())));
        let next = state.start_read();
        state.land(next, opened_by(hotline()));
        assert_eq!(state.apps, Some(opened_by(hotline())));
    }

    #[test]
    fn a_change_is_judged_by_the_newest_report() {
        let mut state = State { pending: Some(Pick::Ask), ..State::default() };
        let change = state.start_read();
        let refresh = state.start_read();
        // Changed again in another app before this answer arrived.
        state.land(refresh, opened_by(telegram()));
        assert!(!state.finish(&Pick::Ask, change, opened_by(hotline()), Ok(())));
        assert_eq!(state.apps, Some(opened_by(telegram())));
        assert!(state.pending.is_none() && state.error.is_some());
    }

    #[test]
    fn a_failed_change_says_what_still_applies() {
        let text = explain(Err(ChangeError::Canceled), Some(&telegram()));
        assert_eq!(text, "Canceled. Telegram still opens Telegram links.");
        // macOS reported success, but nothing changed.
        assert!(explain(Ok(()), None).starts_with("macOS didn’t make the change."));
    }
}
