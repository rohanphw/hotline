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

use std::sync::OnceLock;

use async_channel::{Receiver, Sender};
use gpui::{App, Context, Window, WindowHandle};

use super::{Hotline, accounts::Accounts, convo::logic};
use crate::store::Auth;

/// Longest link accepted. Real Telegram links are far shorter.
const MAX_LEN: usize = 2048;
/// Links taken from one open request; the rest are dropped.
const MAX_BATCH: usize = 4;
/// Links waiting for the window. Extra ones are dropped, never blocking AppKit.
const QUEUE: usize = 8;
const PREFIX: &str = "link:";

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
        match outcome(url, self.store.auth == Auth::Ready) {
            Outcome::Unsupported => self.show_notice("Hotline can’t open this kind of Telegram link.", cx),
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
