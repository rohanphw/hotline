//! Per-account notification tags and the Dock badge sum.
//!
//! Slot 0 keeps the historical unprefixed tags (`chat-…`, `call-…`). Every
//! other slot is `a{id}:` plus that same tag, so a click can be routed back
//! to the account that posted it.

use std::sync::Mutex;

static SLOTS: Mutex<Vec<(u32, i32)>> = Mutex::new(Vec::new());

fn slots() -> std::sync::MutexGuard<'static, Vec<(u32, i32)>> {
    SLOTS.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn total(slots: &[(u32, i32)]) -> i32 {
    slots.iter().fold(0i32, |sum, (_, count)| sum.saturating_add((*count).max(0)))
}

/// `a{id}:rest` for a positive slot. An unprefixed tag is slot 0. Empty
/// input and a positive slot with nothing after the colon are rejected.
pub(super) fn split_tag(tag: &str) -> Option<(u32, &str)> {
    if tag.is_empty() {
        return None;
    }
    if let Some(rest) = tag.strip_prefix('a')
        && let Some((digits, inner)) = rest.split_once(':')
        && !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
        && !inner.is_empty()
        && let Ok(id) = digits.parse::<u32>()
        && id > 0
    {
        return Some((id, inner));
    }
    Some((0, tag))
}

fn scope(account: u32, bare: String) -> String {
    if account == 0 { bare } else { format!("a{account}:{bare}") }
}

pub(super) fn message_tag(account: u32, chat_id: i64, topic: i32) -> String {
    let bare = if topic == 0 { format!("chat-{chat_id}") } else { format!("chat-{chat_id}:{topic}") };
    scope(account, bare)
}

pub(super) fn call_tag(account: u32, call_id: i32) -> String {
    scope(account, format!("call-{call_id}"))
}

pub(super) fn message_destination(tag: &str) -> Option<(i64, i32)> {
    let (_, inner) = split_tag(tag)?;
    let id = inner.strip_prefix("chat-")?;
    let (chat, topic) = id.split_once(':').unwrap_or((id, "0"));
    Some((chat.parse().ok()?, topic.parse().ok()?))
}

/// Titles and bodies that must not name a chat while App Lock is on.
pub(super) fn message_banner(redact: bool, title: impl AsRef<str>, body: impl AsRef<str>) -> (String, String) {
    if redact { ("Hotline".into(), "New message".into()) } else { (title.as_ref().to_string(), body.as_ref().to_string()) }
}

/// A call name is hidden for a background account, a locked screen, or App Lock.
pub(super) fn call_identity_hidden(account_active: bool, locked: bool, lock_enabled: bool, shared_redact: bool) -> bool {
    !account_active || locked || lock_enabled || shared_redact
}

/// Only the account the user has switched to, and only while unlocked, may raise the window.
pub(super) fn call_may_take_focus(account_active: bool, locked: bool) -> bool {
    account_active && !locked
}

pub(super) fn call_title(redact: bool, name: impl AsRef<str>) -> String {
    if redact { "Hotline".into() } else { name.as_ref().to_string() }
}

/// Remember this account's unread count and return the sum across slots.
pub(super) fn remember_badge(id: u32, count: i32) -> i32 {
    let mut slots = slots();
    if let Some(slot) = slots.iter_mut().find(|(slot, _)| *slot == id) {
        slot.1 = count;
    } else {
        slots.push((id, count));
    }
    total(&slots)
}

/// Drop a closed account so its unread count leaves the Dock total.
pub(super) fn forget_badge(id: u32) {
    let badge = {
        let mut slots = slots();
        slots.retain(|(slot, _)| *slot != id);
        total(&slots)
    };
    super::set_dock_badge(badge);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_tags_stay_on_slot_zero_and_other_slots_round_trip() {
        for target in [(5, 0), (-100, 1), (-100, 8)] {
            let tag = message_tag(0, target.0, target.1);
            assert_eq!(split_tag(&tag), Some((0, tag.as_str())));
            assert_eq!(message_destination(&tag), Some(target));
            let scoped = message_tag(4, target.0, target.1);
            assert_eq!(split_tag(&scoped), Some((4, tag.as_str())));
            assert_eq!(message_destination(&scoped), Some(target));
        }
        assert_eq!(message_destination("chat--100:bad"), None);
        assert_eq!(message_destination("a2:chat--100:bad"), None);
        assert_eq!(split_tag(""), None);
        assert_eq!(split_tag("a0:chat-1"), Some((0, "a0:chat-1")));
        assert_eq!(split_tag("a2:"), Some((0, "a2:")));
        let call = call_tag(0, 9);
        assert_eq!(call, "call-9");
        assert_eq!(split_tag(&call_tag(7, 9)), Some((7, call.as_str())));
    }

    #[test]
    fn banners_drop_names_only_while_redacted() {
        assert_eq!(message_banner(true, "Ada", "hello"), ("Hotline".into(), "New message".into()));
        assert_eq!(message_banner(false, "Ada", "hello"), ("Ada".into(), "hello".into()));
        assert_eq!(call_title(true, "Ada"), "Hotline");
        assert_eq!(call_title(false, "Ada"), "Ada");
        assert!(call_identity_hidden(false, false, false, false));
        assert!(call_identity_hidden(true, true, false, false));
        assert!(call_identity_hidden(true, false, true, false));
        assert!(call_identity_hidden(true, false, false, true));
        assert!(!call_identity_hidden(true, false, false, false));
        assert!(!call_may_take_focus(false, false));
        assert!(!call_may_take_focus(true, true));
        assert!(call_may_take_focus(true, false));
    }

    #[test]
    fn badges_add_per_slot_and_forget_removes_one() {
        let marker = u32::MAX - 20;
        let base = remember_badge(marker, 0);
        let both = remember_badge(marker + 1, 5);
        assert_eq!(both.saturating_sub(base), 5);
        assert_eq!(remember_badge(marker + 1, 5), both);
        forget_badge(marker + 1);
        assert_eq!(remember_badge(marker, 0), base);
        forget_badge(marker);
    }
}
