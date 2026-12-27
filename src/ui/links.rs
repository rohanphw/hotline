//! Telegram links that macOS hands to Hotline: `tg://…` (registered in the
//! bundle by scripts/bundle.sh) and `t.me` / `telegram.me` URLs.
//!
//! Links are queued here as they arrive, possibly before the window exists,
//! and delivered to the account on screen. They ride the same path as a
//! banner click, so a locked session holds the link until it is unlocked and
//! never changes accounts. Only what the in-app parser recognises is acted
//! on: chats, posts and profiles just open; an invite shows the existing join
//! confirmation. Nothing is ever sent or joined without the user's click, and
//! nothing is passed on to the browser (that could bounce a `tg:` link back).
//!
//! With "Ask Every Time" chosen in Settings, a `tg:` link first shows a sheet
//! listing the installed Telegram apps. The link goes only to the one picked,
//! by name, never back to the system default. The sheet says what kind of link
//! it is, not where it leads: the app may lock while it is up. A `tg:` link
//! Hotline can't open gets the same sheet whatever the setting, with Cancel
//! first. Switching accounts drops the sheet's answer and any links behind it.

use std::{collections::VecDeque, sync::OnceLock};

use async_channel::{Receiver, Sender};
use gpui::{App, Context, PromptLevel, Window, WindowHandle};

use super::{Hotline, accounts::Accounts, convo::logic};
use crate::{
    launch_services::{self, LinkApp},
    store::Auth,
};

/// Longest link accepted. Real Telegram links are far shorter.
const MAX_LEN: usize = 2048;
/// Links taken from one open request; the rest are dropped.
const MAX_BATCH: usize = 4;
/// Links waiting for the window. Extra ones are dropped, never blocking AppKit.
const QUEUE: usize = 8;
const PREFIX: &str = "link:";
/// Other apps offered in the sheet, which has no room to scroll.
const MAX_APPS: usize = 6;

#[derive(Default)]
pub(super) struct State {
    /// Links waiting for a choice of app; the first one is on screen. A new
    /// link joins the end, so the sheet never changes under the pointer.
    asks: VecDeque<String>,
    /// Meant for Hotline, but it arrived while the account was still loading.
    waiting: Option<String>,
    /// Bumped when the account leaves the window, so a sheet it left behind
    /// no longer counts, not even once the account is back.
    epoch: u64,
}

/// What an answer from the sheet is still good for.
#[derive(Debug, PartialEq, Eq)]
enum Standing {
    Current,
    /// Same account, now locked: ask again after unlocking.
    Locked,
    /// The account was switched since: discard.
    Stale,
}

impl State {
    /// The account left the window: nothing opens by itself on its return.
    pub(super) fn leave(&mut self) {
        self.waiting = None;
        self.asks.clear();
        self.epoch += 1;
    }

    fn standing(&self, epoch: u64, active: bool, locked: bool) -> Standing {
        if !active || epoch != self.epoch {
            Standing::Stale
        } else if locked {
            Standing::Locked
        } else {
            Standing::Current
        }
    }
}

fn inbox() -> &'static (Sender<String>, Receiver<String>) {
    static INBOX: OnceLock<(Sender<String>, Receiver<String>)> = OnceLock::new();
    INBOX.get_or_init(|| async_channel::bounded(QUEUE))
}

/// For `Application::on_open_urls`, which runs without an app context.
pub fn receive(urls: Vec<String>) {
    for url in accept(urls) {
        let _ = inbox().0.try_send(url);
    }
}

/// Deliver queued and future links to the window, each one raising it.
pub fn deliver_to(window: WindowHandle<Accounts>, cx: &mut App) {
    let links = inbox().1.clone();
    cx.spawn(async move |cx| {
        while let Ok(url) = links.recv().await {
            let _ = cx.update(|cx| {
                super::lifecycle::show(window, cx);
                let _ = window.update(cx, |accounts, window, cx| accounts.open_link(&url, window, cx));
            });
        }
    })
    .detach();
}

/// Plausible links only: a Telegram scheme or web host, bounded in length,
/// without control characters. Duplicates in one request collapse.
fn accept(urls: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for url in urls {
        let url = url.trim();
        if url.is_empty() || url.len() > MAX_LEN || url.chars().any(char::is_control) {
            continue;
        }
        let lower = url.to_ascii_lowercase();
        let telegram = lower.starts_with("tg:")
            || ["http://", "https://"].iter().any(|scheme| {
                lower.strip_prefix(scheme).is_some_and(|rest| {
                    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
                    let host = host.strip_prefix("www.").unwrap_or(host);
                    matches!(host, "t.me" | "telegram.me" | "telegram.dog") || host.ends_with(".t.me")
                })
            });
        if telegram && !out.iter().any(|have| have == url) {
            out.push(url.to_string());
        }
        if out.len() == MAX_BATCH {
            break;
        }
    }
    out
}

/// Tag for the account router: slot 0 unprefixed, like message tags.
pub(super) fn link_tag(account: u32, url: &str) -> String {
    if account == 0 { format!("{PREFIX}{url}") } else { format!("a{account}:{PREFIX}{url}") }
}

/// The link inside an account-stripped tag.
pub(super) fn link_url(inner: &str) -> Option<&str> {
    inner.strip_prefix(PREFIX)
}

/// What to do with a received link.
#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Open,
    SignInFirst,
    Unsupported,
}

fn outcome(url: &str, signed_in: bool) -> Outcome {
    if logic::parse_link(url).is_none() {
        Outcome::Unsupported
    } else if !signed_in {
        Outcome::SignInFirst
    } else {
        Outcome::Open
    }
}

/// Whether sign-in is still loading, so "not signed in" isn't known yet. A
/// link that launches Hotline arrives here first.
fn loading(auth: &Auth, configured: bool) -> bool {
    match auth {
        Auth::Starting => true,
        Auth::WaitParameters => configured,
        _ => false,
    }
}

/// Only `tg:` links have a default app to choose; web links reach Hotline when
/// someone sends them here on purpose. One Hotline can't open always asks, as
/// another app may be able to.
fn asks_for_app(url: &str, ask: bool) -> bool {
    url.get(..3).is_some_and(|scheme| scheme.eq_ignore_ascii_case("tg:")) && (ask || logic::parse_link(url).is_none())
}

/// The Telegram link in copied text, with or without its `https://`.
pub(super) fn copied_link(text: &str) -> Option<String> {
    let text = text.trim();
    accept(vec![text.to_string()]).pop().or_else(|| accept(vec![format!("https://{text}")]).pop())
}

/// What the user picked in the sheet.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Answer {
    Canceled,
    Hotline,
    App(LinkApp),
}

/// The sheet's buttons. Hotline is offered only for links it can open. For the
/// rest Cancel comes first, so a stray Return can't pass the link to another app.
fn choices(url: &str, others: &[LinkApp]) -> Vec<(String, Answer)> {
    let cancel = ("Cancel".to_string(), Answer::Canceled);
    let apps = launch_services::labels(others).into_iter().zip(others).take(MAX_APPS);
    let apps = apps.map(|(label, app)| (label, Answer::App(app.clone())));
    if logic::parse_link(url).is_none() {
        return std::iter::once(cancel).chain(apps).collect();
    }
    let mut out = vec![("Hotline".to_string(), Answer::Hotline)];
    out.extend(apps);
    out.push(cancel);
    out
}

/// The kind of link, without names, invite codes or anything else from it.
fn describe(url: &str) -> &'static str {
    match logic::parse_link(url) {
        Some(logic::TgLink::Chat { .. }) => "The link leads to a chat, group or channel.",
        Some(logic::TgLink::Invite(_)) => "The link is an invitation to a group or channel.",
        Some(logic::TgLink::PrivatePost(_)) => "The link leads to a message in a private chat.",
        Some(logic::TgLink::User(_)) => "The link leads to someone’s profile.",
        None => "Hotline can’t open this kind of link, but another app may.",
    }
}

/// Links to present again once the session is unlocked. An unanswered or
/// answered one counts, a canceled one doesn't. It goes last because the lock
/// screen keeps only the latest link.
fn ask_again(rest: VecDeque<String>, url: String, answer: Option<&Answer>) -> Vec<String> {
    let mut again = Vec::from(rest);
    if answer != Some(&Answer::Canceled) {
        again.push(url);
    }
    again
}

/// Hand links back to the shell, which defers them while locked and otherwise
/// gives them to the account on screen.
fn reroute(urls: Vec<String>, window: &Window, cx: &mut Context<Hotline>) {
    if urls.is_empty() {
        return;
    }
    let handle = window.window_handle();
    // After this update returns, so no entity is leased twice.
    cx.defer(move |cx| {
        handle
            .update(cx, |_, window, cx| {
                if let Some(Some(root)) = window.root::<Accounts>() {
                    root.update(cx, |accounts, cx| {
                        for url in &urls {
                            accounts.open_link(url, window, cx);
                        }
                    });
                }
            })
            .ok();
    });
}

impl Accounts {
    /// A link from macOS goes to the account on screen.
    pub fn open_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        let tag = link_tag(self.visible_slot(), url);
        self.open_notification(&tag, window, cx);
    }
}

impl Hotline {
    /// Called once the session is unlocked and this account is in front.
    pub(super) fn open_external_link(&mut self, url: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        if !asks_for_app(url, self.prefs.ask_link_app) {
            self.open_link_here(url, cx);
            return;
        }
        let asks = &mut self.links.asks;
        if asks.len() == QUEUE || asks.iter().any(|have| have == url) {
            return;
        }
        asks.push_back(url.to_string());
        if asks.len() == 1 {
            self.ask_next_link(window, cx);
        }
    }

    /// Ask which app opens the first waiting link.
    fn ask_next_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(url) = self.links.asks.front().cloned() else { return };
        let epoch = self.links.epoch;
        cx.spawn_in(window, async move |this, cx| {
            let apps = cx.background_executor().spawn(async { launch_services::link_apps() }).await;
            let asked = this
                .update_in(cx, |this, window, cx| {
                    if this.links.standing(epoch, this.account_active, this.app_lock.locked) != Standing::Current {
                        return None;
                    }
                    let choices = choices(&url, &apps.others);
                    if choices.len() == 1 {
                        this.show_notice("Hotline can’t open this kind of link, and no other Telegram app is installed.", cx);
                        return None;
                    }
                    let labels: Vec<&str> = choices.iter().map(|(label, _)| label.as_str()).collect();
                    let reply = window.prompt(PromptLevel::Info, "Open Telegram link with", Some(describe(&url)), &labels, cx);
                    Some((reply, choices))
                })
                .ok()
                .flatten();
            let answer = match asked {
                Some((reply, choices)) => {
                    let picked = reply.await.ok().and_then(|ix| choices.into_iter().nth(ix));
                    Some(picked.map_or(Answer::Canceled, |(_, answer)| answer))
                }
                None => None,
            };
            this.update_in(cx, |this, window, cx| this.link_answered(url, epoch, answer, window, cx)).ok();
        })
        .detach();
    }

    /// `answer` is `None` when the sheet could not be shown.
    fn link_answered(&mut self, url: String, epoch: u64, answer: Option<Answer>, window: &mut Window, cx: &mut Context<Self>) {
        let standing = self.links.standing(epoch, self.account_active, self.app_lock.locked);
        // The account was switched while the sheet was up: the answer opens
        // nothing, here or elsewhere. Any links queued now came later.
        if standing == Standing::Stale {
            return;
        }
        self.links.asks.pop_front();
        // Locked while the sheet was up: nothing opens or leaves until the
        // session is unlocked and the user chooses again.
        if standing == Standing::Locked {
            let rest = std::mem::take(&mut self.links.asks);
            reroute(ask_again(rest, url, answer.as_ref()), window, cx);
            return;
        }
        match answer {
            Some(Answer::Hotline) => self.open_link_here(&url, cx),
            Some(Answer::App(app)) => {
                cx.spawn(async move |this, cx| {
                    if !launch_services::open_in(&url, &app).await {
                        this.update(cx, |this, cx| this.show_notice(format!("Couldn’t open the link in {}.", app.name()), cx)).ok();
                    }
                })
                .detach();
            }
            Some(Answer::Canceled) | None => {}
        }
        self.ask_next_link(window, cx);
    }

    /// Settings: open the Telegram link on the clipboard, read only on this click.
    pub(super) fn open_copied_link(&mut self, cx: &mut Context<Self>) {
        match cx.read_from_clipboard().and_then(|item| item.text()).and_then(|text| copied_link(&text)) {
            Some(url) => self.open_link_here(&url, cx),
            None => self.show_notice("Copy a Telegram link first, such as t.me/telegram.", cx),
        }
    }

    /// Called on every frame of an unlocked account in front.
    pub(super) fn open_waiting_link(&mut self, cx: &mut Context<Self>) {
        if self.links.waiting.is_none() || loading(&self.store.auth, self.config.is_some()) {
            return;
        }
        if let Some(url) = self.links.waiting.take() {
            self.open_link_here(&url, cx);
        }
    }

    fn open_link_here(&mut self, url: &str, cx: &mut Context<Self>) {
        match outcome(url, self.store.auth == Auth::Ready) {
            Outcome::Unsupported => self.show_notice("Hotline can’t open this kind of Telegram link.", cx),
            Outcome::SignInFirst if loading(&self.store.auth, self.config.is_some()) => {
                self.links.waiting = Some(url.to_string());
            }
            Outcome::SignInFirst => self.show_notice("Sign in to open Telegram links.", cx),
            Outcome::Open => {
                self.viewer = None;
                self.menu = None;
                self.settings.open = false;
                self.open_link(url, false, cx);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::account_notifications::split_tag;

    fn strings(urls: &[&str]) -> Vec<String> {
        urls.iter().map(|url| url.to_string()).collect()
    }

    #[test]
    fn only_bounded_telegram_links_are_queued() {
        let got = accept(strings(&[
            " tg://resolve?domain=durov ",
            "TG://join?invite=AbCd",
            "https://t.me/durov",
            "https://t.me/durov",
            "http://www.telegram.me/durov",
        ]));
        assert_eq!(got, ["tg://resolve?domain=durov", "TG://join?invite=AbCd", "https://t.me/durov", "http://www.telegram.me/durov"]);
        for bad in [
            "",
            "https://evil.com/t.me/durov",
            "https://t.me.evil.com/durov",
            "https://nott.me/durov",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "mailto:durov@t.me",
            "tg://resolve?domain=du\nrov",
        ] {
            assert!(accept(strings(&[bad])).is_empty(), "{bad}");
        }
        let long = format!("https://t.me/{}", "a".repeat(MAX_LEN));
        assert!(accept(vec![long]).is_empty());
        let many: Vec<String> = (0..10).map(|n| format!("https://t.me/durov/{}", n + 1)).collect();
        assert_eq!(accept(many).len(), MAX_BATCH);
        assert_eq!(accept(strings(&["https://durov.t.me"])).len(), 1);
    }

    #[test]
    fn link_tags_route_to_the_visible_account_and_keep_the_url() {
        let url = "https://t.me/durov/5?single#x";
        let zero = link_tag(0, url);
        assert_eq!(split_tag(&zero), Some((0, zero.as_str())));
        assert_eq!(link_url(split_tag(&zero).unwrap().1), Some(url));
        let other = link_tag(3, url);
        let (slot, inner) = split_tag(&other).unwrap();
        assert_eq!(slot, 3);
        assert_eq!(link_url(inner), Some(url));
        // Never mistaken for a banner.
        assert_eq!(crate::ui::account_notifications::message_destination(&other), None);
        assert_eq!(link_url("chat-5"), None);
    }

    fn app(id: &str, path: &str) -> LinkApp {
        LinkApp { id: id.into(), path: path.into() }
    }

    #[test]
    fn only_tg_links_ask_when_chosen_or_when_hotline_cannot_open_them() {
        for url in ["tg://resolve?domain=durov", "TG:join?invite=AbCd", "tg://user?id=777"] {
            assert!(asks_for_app(url, true), "{url}");
            assert!(!asks_for_app(url, false), "{url} opens by itself");
        }
        for url in ["tg://settings", "TG:proxy?server=x&port=1", "tg://resolve?domain=somebot&start=abc"] {
            assert!(asks_for_app(url, true) && asks_for_app(url, false), "{url}");
        }
        for url in ["https://t.me/durov", "http://t.me/durov", "https://t.me/share/url?url=x", "", "é"] {
            assert!(!asks_for_app(url, true) && !asks_for_app(url, false), "{url}");
        }
    }

    #[test]
    fn a_sheet_left_behind_by_an_account_switch_opens_nothing() {
        let mut state = State {
            asks: VecDeque::from(strings(&["tg://user?id=1", "tg://user?id=2"])),
            waiting: Some("tg://user?id=3".into()),
            ..State::default()
        };
        let epoch = state.epoch;
        assert_eq!(state.standing(epoch, true, false), Standing::Current);
        assert_eq!(state.standing(epoch, true, true), Standing::Locked);
        state.leave();
        assert!(state.asks.is_empty() && state.waiting.is_none());
        // While away and after coming back, locked or not.
        for (active, locked) in [(false, false), (false, true), (true, false), (true, true)] {
            assert_eq!(state.standing(epoch, active, locked), Standing::Stale);
        }
        // A link that arrives after the return is asked about as usual.
        assert_eq!(state.standing(state.epoch, true, false), Standing::Current);
    }

    #[test]
    fn the_sheet_offers_each_app_once_and_always_a_way_out() {
        let others = [app("ru.keepcoder.Telegram", "/Applications/Telegram.app")];
        let got = choices("tg://resolve?domain=durov", &others);
        assert_eq!(
            got,
            [
                ("Hotline".to_string(), Answer::Hotline),
                ("Telegram".to_string(), Answer::App(others[0].clone())),
                ("Cancel".to_string(), Answer::Canceled),
            ]
        );
        // A link Hotline can't open can still go to another app, but Cancel leads.
        let got = choices("tg://proxy?server=x&port=1", &others);
        assert_eq!(got, [("Cancel".to_string(), Answer::Canceled), ("Telegram".to_string(), Answer::App(others[0].clone()))]);
        assert_eq!(choices("tg://settings", &[]), [("Cancel".to_string(), Answer::Canceled)]);
        let many: Vec<LinkApp> = (0..20).map(|n| app(&format!("a.{n}"), &format!("/Applications/{n}.app"))).collect();
        assert_eq!(choices("tg://settings", &many).len(), MAX_APPS + 1);
    }

    #[test]
    fn the_sheet_never_shows_what_is_in_the_link() {
        for url in [
            "tg://resolve?domain=secretname",
            "tg://join?invite=secretname",
            "tg://login?token=secretname",
            "tg://privatepost?channel=123&post=4",
        ] {
            let text = describe(url);
            assert!(!text.contains("secretname") && !text.contains("123"), "{url}");
        }
    }

    #[test]
    fn a_choice_made_while_locked_is_asked_again_and_a_cancel_is_final() {
        let rest = || VecDeque::from(strings(&["tg://user?id=1"]));
        let url = || "tg://user?id=2".to_string();
        let both = ["tg://user?id=1", "tg://user?id=2"];
        assert_eq!(ask_again(rest(), url(), None), both);
        assert_eq!(ask_again(rest(), url(), Some(&Answer::Hotline)), both);
        assert_eq!(ask_again(rest(), url(), Some(&Answer::App(app("a.b", "/A.app")))), both);
        assert_eq!(ask_again(rest(), url(), Some(&Answer::Canceled)), both[..1]);
    }

    #[test]
    fn copied_links_may_lack_a_scheme_but_must_be_telegram() {
        assert_eq!(copied_link(" t.me/durov\n").as_deref(), Some("https://t.me/durov"));
        assert_eq!(copied_link("https://t.me/+AbCd").as_deref(), Some("https://t.me/+AbCd"));
        assert_eq!(copied_link("tg://resolve?domain=durov").as_deref(), Some("tg://resolve?domain=durov"));
        for text in ["", "hello", "example.com/t.me", "https://example.com", "javascript:alert(1)", "see t.me/durov", "t.me/a\nt.me/b"] {
            assert_eq!(copied_link(text), None, "{text}");
        }
    }

    #[test]
    fn a_link_that_launches_hotline_waits_for_sign_in_to_load() {
        assert!(loading(&Auth::Starting, false));
        assert!(loading(&Auth::WaitParameters, true));
        // The user still has to enter an app key.
        assert!(!loading(&Auth::WaitParameters, false));
        assert!(!loading(&Auth::WaitPhone, true) && !loading(&Auth::Ready, true));
    }

    #[test]
    fn deep_links_that_act_are_refused_and_invites_wait_for_a_click() {
        // Bot starts, sticker sets, proxies and shares would act on the
        // user's behalf; they are not opened.
        for url in [
            "tg://resolve?domain=somebot&start=abc",
            "https://t.me/somebot?startgroup=1",
            "tg://addstickers?set=Animals",
            "tg://proxy?server=x&port=1",
            "tg://msg?text=hi",
            "https://t.me/share/url?url=x",
            "tg://settings",
        ] {
            assert_eq!(outcome(url, true), Outcome::Unsupported, "{url}");
        }
        assert_eq!(outcome("tg://resolve?domain=durov", true), Outcome::Open);
        assert_eq!(outcome("https://t.me/durov/12", true), Outcome::Open);
        assert_eq!(outcome("https://t.me/c/1234567/89", true), Outcome::Open);
        assert_eq!(outcome("tg://user?id=777", true), Outcome::Open);
        // Invites open only the join confirmation (Convo::open_invite).
        assert_eq!(logic::parse_link("tg://join?invite=AbCd"), Some(logic::TgLink::Invite("https://t.me/+AbCd".into())));
        assert_eq!(outcome("tg://join?invite=AbCd", true), Outcome::Open);
        assert_eq!(outcome("tg://join?invite=AbCd", false), Outcome::SignInFirst);
    }
}
