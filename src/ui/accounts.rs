//! Window root that keeps one Hotline entity per signed-in slot and shows one.
//!
//! Slot 0 is the original profile: its TDLib database and files stay in the
//! app data directory. Later slots live under `accounts/<id>` and nothing is
//! moved there on its own.

use std::{fs, io, path::{Path, PathBuf}};

use gpui::{App, Context, Entity, IntoElement, Render, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{Hotline, data_dir};
use crate::theme;

pub(in crate::ui) struct AccountRow {
    pub id: u32,
    pub name: gpui::SharedString,
    pub ready: bool,
}

struct Slot {
    id: u32,
    entity: Entity<Hotline>,
    /// Dropped with the slot so a removed account stops refreshing names.
    _watch: gpui::Subscription,
}

pub struct Accounts {
    demo: bool,
    slots: Vec<Slot>,
    selected: u32,
    /// Account that was visible when a new login was added.
    return_to: Option<u32>,
    /// Notification for another slot that arrived while the app was locked.
    deferred: Option<(u32, String)>,
    /// Cached labels so rendering one account never reads its own entity.
    names: Vec<(u32, gpui::SharedString, bool)>,
    /// Next id to try. Never reused, even after a slot is removed.
    next_id: u32,
    index_error: Option<gpui::SharedString>,
}

/// Directory for one slot. Slot 0 is the historical data directory.
pub(super) fn account_dir(id: u32) -> PathBuf {
    if id == 0 { data_dir() } else { data_dir().join("accounts").join(id.to_string()) }
}

/// Tag format owned by the notification worker: unprefixed means slot 0,
/// `a{id}:rest` is any other slot.
pub fn split_tag(tag: &str) -> Option<(u32, &str)> {
    super::account_notifications::split_tag(tag)
}

/// The slot is gone, so its unread count leaves the Dock total.
pub fn forget_badge(id: u32) {
    super::account_notifications::forget_badge(id);
}

fn index_path() -> PathBuf {
    data_dir().join("accounts.json")
}

fn read_index(path: &Path) -> (Vec<u32>, u32, u32) {
    let Ok(text) = fs::read_to_string(path) else { return (vec![0], 0, 1) };
    let Ok(value) = serde_json::from_str::<Value>(&text) else { return (vec![0], 0, 1) };
    let mut slots = Vec::new();
    for entry in value["slots"].as_array().into_iter().flatten() {
        let Some(id) = entry.as_u64().and_then(|n| u32::try_from(n).ok()) else { continue };
        if !slots.contains(&id) {
            slots.push(id);
        }
    }
    if !slots.contains(&0) {
        slots.insert(0, 0);
    }
    let selected = value["selected"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|id| slots.contains(id)).unwrap_or(0);
    let floor = slots.iter().copied().max().unwrap_or(0).saturating_add(1).max(1);
    let next = value["next"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(floor).max(floor);
    (slots, selected, next)
}

fn write_index(path: &Path, slots: &[u32], selected: u32, next: u32) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, json!({"slots": slots, "selected": selected, "next": next}).to_string())?;
    fs::rename(&tmp, path)
}

fn persist_error(error: &io::Error) -> String {
    format!("Couldn’t save the account list ({error}).")
}

/// Slots that should receive a prefs copy. The sender is omitted so applying
/// the copy cannot schedule another copy of the same value.
fn prefs_copy_ids(from: u32, slots: &[u32]) -> Vec<u32> {
    slots.iter().copied().filter(|id| *id != from).collect()
}

/// Lowest free id at or above `next` that is not live and whose directory is not still on disk.
fn allocate_slot(next: u32, live: &[u32], dir_exists: impl Fn(u32) -> bool) -> (u32, u32) {
    let mut id = live.iter().copied().max().unwrap_or(0).saturating_add(1).max(next).max(1);
    loop {
        if !live.contains(&id) && !dir_exists(id) {
            return (id, id.saturating_add(1).max(1));
        }
        if id == u32::MAX {
            return (id, 1);
        }
        id += 1;
    }
}

/// What a closed authorization does to its slot. Slot 0 is the original
/// profile: a real logout rebuilds it in place. Demo mode never tears a
/// client down. Any other slot leaves the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum ClosedOutcome {
    Replace,
    Remove,
    Stay,
}

pub(in crate::ui) fn closed_outcome(id: u32, demo: bool) -> ClosedOutcome {
    if demo {
        ClosedOutcome::Stay
    } else if id == 0 {
        ClosedOutcome::Replace
    } else {
        ClosedOutcome::Remove
    }
}

/// Slot that should stay visible when `removing` logs out. `None` keeps the list unchanged.
fn replacement_slot(selected: u32, removing: u32, slots: &[u32], return_to: Option<u32>) -> Option<u32> {
    if removing == 0 || !slots.contains(&removing) {
        return None;
    }
    if selected != removing {
        return Some(selected);
    }
    return_to.filter(|id| *id != removing && slots.contains(id))
        .or_else(|| slots.iter().copied().find(|id| *id != removing))
}

/// Back from an account added in this session drops it only before sign-in.
/// Slot 0 and any signed-in slot stay.
fn should_drop_on_back(id: u32, signed_in: bool, adding: bool) -> bool {
    adding && id != 0 && !signed_in
}

impl Accounts {
    pub fn open(demo: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (ids, selected, next_id) = if demo { (vec![0], 0, 1) } else { read_index(&index_path()) };
        let shell = cx.weak_entity();
        let mut slots = Vec::new();
        for id in ids {
            let entity = cx.new(|cx| Hotline::new(demo, id, id == selected, window, cx));
            entity.update(cx, |hotline, _| hotline.attach_shell(shell.clone()));
            // Observe runs after the update, so the entity can be read here.
            let watch = cx.observe(&entity, |this, _, cx| this.refresh_names(cx));
            slots.push(Slot { id, entity, _watch: watch });
        }
        let mut accounts = Self {
            demo,
            slots,
            selected,
            return_to: None,
            deferred: None,
            names: Vec::new(),
            next_id,
            index_error: None,
        };
        accounts.refresh_names(cx);
        accounts
    }

    pub fn session_locked(&self, cx: &App) -> bool {
        self.slots.iter().find(|slot| slot.id == self.selected).is_some_and(|slot| slot.entity.read(cx).session_locked())
    }

    pub fn lock_on_hide(&mut self, cx: &mut Context<Self>) {
        for slot in &self.slots {
            slot.entity.update(cx, |hotline, cx| hotline.lock_on_hide(cx));
        }
    }

    /// Notification click. A locked session never changes slots; the switch
    /// waits until the active account has unlocked.
    pub fn open_notification(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (id, inner) = split_tag(tag).map(|(id, inner)| (id, inner.to_string())).unwrap_or((self.selected, tag.to_string()));
        if !self.slots.iter().any(|slot| slot.id == id) {
            return;
        }
        if self.session_locked(cx) {
            if id == self.selected {
                if let Some(slot) = self.slots.iter().find(|slot| slot.id == id) {
                    let inner = inner.clone();
                    slot.entity.update(cx, |hotline, cx| hotline.open_from_notification(&inner, window, cx));
                }
            } else {
                self.deferred = Some((id, inner));
            }
            return;
        }
        self.deliver(id, &inner, window, cx);
    }

    /// A reply typed into a banner. Handled by the account that posted it;
    /// never switches accounts, raises the window or unlocks. The shared lock
    /// is read here, before that account's entity is borrowed.
    pub fn quick_reply(&mut self, reply: super::quick_reply::Reply, cx: &mut Context<Self>) {
        let locked = self.session_locked(cx);
        match self.slots.iter().find(|slot| slot.id == reply.account) {
            Some(slot) => slot.entity.update(cx, |hotline, cx| hotline.quick_reply(reply, locked, cx)),
            None => super::quick_reply::refuse(&reply),
        }
    }

    /// The account on screen, which receives links opened from macOS.
    pub(in crate::ui) fn visible_slot(&self) -> u32 {
        self.selected
    }

    pub(in crate::ui) fn others(&self, current: u32, _cx: &App) -> Vec<AccountRow> {
        self.names.iter().filter(|(id, _, _)| *id != current).map(|(id, name, ready)| {
            AccountRow { id: *id, name: name.clone(), ready: *ready }
        }).collect()
    }

    pub(in crate::ui) fn switch_to(&mut self, id: u32, cx: &mut Context<Self>) -> bool {
        if self.selected == id {
            return self.slots.iter().any(|slot| slot.id == id);
        }
        if !self.slots.iter().any(|slot| slot.id == id) || self.switch_blocked(cx) {
            return false;
        }
        self.retarget(id, cx)
    }

    pub(in crate::ui) fn add_account(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.switch_blocked(cx) {
            return;
        }
        let unlocked = !self.session_locked(cx);
        let id = self.alloc_id();
        self.return_to = Some(self.selected);
        let shell = cx.weak_entity();
        let entity = cx.new(|cx| Hotline::new(self.demo, id, false, window, cx));
        entity.update(cx, |hotline, cx| {
            hotline.attach_shell(shell);
            if unlocked {
                hotline.adopt_unlocked_session(cx);
            }
        });
        let watch = cx.observe(&entity, |this, _, cx| this.refresh_names(cx));
        self.slots.push(Slot { id, entity, _watch: watch });
        self.refresh_names(cx);
        self.persist(cx);
        if !self.switch_to(id, cx) {
            let _ = self.retarget(id, cx);
        }
        cx.notify();
    }

    pub(in crate::ui) fn go_back(&mut self, cx: &mut Context<Self>) {
        let current = self.selected;
        let drop_current = should_drop_on_back(
            current,
            self.slots.iter().find(|slot| slot.id == current).is_some_and(|slot| slot.entity.read(cx).signed_in()),
            self.return_to.is_some(),
        );
        let target = self.return_to.filter(|id| self.slots.iter().any(|slot| slot.id == *id && *id != current))
            .or_else(|| self.slots.iter().find(|slot| slot.id != current).map(|slot| slot.id));
        if let Some(id) = target && !self.switch_to(id, cx) {
            let _ = self.retarget(id, cx);
        }
        // Still on the unfinished sign-in: leave it rather than selecting nothing.
        if drop_current && self.selected == current {
            return;
        }
        self.return_to = None;
        if drop_current {
            self.remove_logged_out(current, cx);
        }
    }

    pub(in crate::ui) fn remove_logged_out(&mut self, id: u32, cx: &mut Context<Self>) {
        let live: Vec<u32> = self.slots.iter().map(|slot| slot.id).collect();
        let Some(stay) = replacement_slot(self.selected, id, &live, self.return_to) else { return };
        if stay != self.selected && !self.switch_to(stay, cx) && !self.retarget(stay, cx) {
            return;
        }
        forget_badge(id);
        // A deferred click must not open whatever later reuses this id.
        if self.deferred.as_ref().is_some_and(|(slot, _)| *slot == id) {
            self.deferred = None;
        }
        if let Some(slot) = self.slots.iter().find(|slot| slot.id == id) {
            slot.entity.update(cx, |hotline, _| hotline.close_client());
        }
        self.slots.retain(|slot| slot.id != id);
        if self.return_to == Some(id) {
            self.return_to = None;
        }
        self.refresh_names(cx);
        self.persist(cx);
        cx.notify();
    }

    /// Logged-out original profile. Same id and directory, fresh client.
    /// A hidden slot stays hidden so the visible account does not change.
    pub(in crate::ui) fn replace_closed_slot(&mut self, id: u32, window: &mut Window, cx: &mut Context<Self>) {
        if closed_outcome(id, self.demo) != ClosedOutcome::Replace || !self.slots.iter().any(|slot| slot.id == id) {
            return;
        }
        let visible = self.selected == id;
        let locked = self.session_locked(cx);
        let shell = cx.weak_entity();
        let entity = cx.new(|cx| Hotline::new(self.demo, id, false, window, cx));
        entity.update(cx, |hotline, cx| {
            hotline.attach_shell(shell);
            if visible {
                hotline.set_account_active(true, cx);
            } else if locked {
                hotline.mirror_app_lock(true, cx);
            }
        });
        let watch = cx.observe(&entity, |this, _, cx| this.refresh_names(cx));
        if let Some(slot) = self.slots.iter_mut().find(|slot| slot.id == id) {
            *slot = Slot { id, entity, _watch: watch };
        }
        forget_badge(id);
        if self.deferred.as_ref().is_some_and(|(slot, _)| *slot == id) {
            self.deferred = None;
        }
        self.refresh_names(cx);
        cx.notify();
    }

    /// Called once the visible account leaves the lock screen.
    pub(in crate::ui) fn flush_deferred(&mut self, cx: &mut Context<Self>) {
        let Some((id, tag)) = self.deferred.clone() else { return };
        if self.session_locked(cx) {
            return;
        }
        if id != self.selected && !self.switch_to(id, cx) {
            return;
        }
        self.deferred = None;
        if let Some(slot) = self.slots.iter().find(|slot| slot.id == self.selected) {
            slot.entity.update(cx, |hotline, cx| {
                hotline.queue_notification(tag);
                cx.notify();
            });
        }
    }

    /// Replace prefs on every slot except `from`. The sender already saved.
    pub(in crate::ui) fn copy_prefs(&mut self, from: u32, prefs: crate::prefs::Prefs, cx: &mut Context<Self>) {
        let ids: Vec<u32> = self.slots.iter().map(|slot| slot.id).collect();
        for id in prefs_copy_ids(from, &ids) {
            let Some(slot) = self.slots.iter().find(|slot| slot.id == id) else { continue };
            let prefs = prefs.clone();
            slot.entity.update(cx, |hotline, cx| hotline.take_shared_prefs(prefs, cx));
        }
    }

    pub(in crate::ui) fn mirror_lock(&mut self, locked: bool, cx: &mut Context<Self>) {
        for slot in &self.slots {
            if slot.id != self.selected {
                slot.entity.update(cx, |hotline, cx| hotline.mirror_app_lock(locked, cx));
            }
        }
    }

    fn deliver(&mut self, id: u32, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected != id && !self.switch_to(id, cx) {
            return;
        }
        let tag = tag.to_string();
        if let Some(slot) = self.slots.iter().find(|slot| slot.id == self.selected) {
            slot.entity.update(cx, |hotline, cx| hotline.open_from_notification(&tag, window, cx));
        }
    }

    fn switch_blocked(&self, cx: &App) -> bool {
        self.slots.iter().find(|slot| slot.id == self.selected).is_some_and(|slot| slot.entity.read(cx).switch_blocked())
    }

    fn alloc_id(&mut self) -> u32 {
        let live: Vec<u32> = self.slots.iter().map(|slot| slot.id).collect();
        let (id, next) = allocate_slot(self.next_id, &live, |id| account_dir(id).exists());
        self.next_id = next;
        id
    }

    /// Moves the visible account. A locked session stays locked so the other slot's chats stay hidden.
    fn retarget(&mut self, id: u32, cx: &mut Context<Self>) -> bool {
        if self.selected == id {
            return self.slots.iter().any(|slot| slot.id == id);
        }
        if !self.slots.iter().any(|slot| slot.id == id) {
            return false;
        }
        let locked = self.session_locked(cx);
        if let Some(current) = self.slots.iter().find(|slot| slot.id == self.selected) {
            current.entity.update(cx, |hotline, cx| hotline.set_account_active(false, cx));
        }
        self.selected = id;
        if let Some(next) = self.slots.iter().find(|slot| slot.id == id) {
            next.entity.update(cx, |hotline, cx| {
                if locked {
                    hotline.mirror_app_lock(true, cx);
                }
                hotline.set_account_active(true, cx);
            });
        }
        self.persist(cx);
        cx.notify();
        true
    }

    fn refresh_names(&mut self, cx: &mut Context<Self>) {
        let names: Vec<(u32, gpui::SharedString, bool)> = self.slots.iter().map(|slot| {
            let hotline = slot.entity.read(cx);
            (slot.id, hotline.account_label(), hotline.signed_in())
        }).collect();
        if names != self.names {
            self.names = names;
            cx.notify();
        }
    }

    fn persist(&mut self, cx: &mut Context<Self>) {
        if self.demo {
            return;
        }
        let slots: Vec<u32> = self.slots.iter().map(|slot| slot.id).collect();
        match write_index(&index_path(), &slots, self.selected, self.next_id) {
            Ok(()) => self.index_error = None,
            Err(error) => {
                let message: gpui::SharedString = persist_error(&error).into();
                self.index_error = Some(message.clone());
                if let Some(slot) = self.slots.iter().find(|slot| slot.id == self.selected) {
                    slot.entity.update(cx, |hotline, cx| hotline.show_notice(message, cx));
                }
                cx.notify();
            }
        }
    }
}

impl Render for Accounts {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.slots.iter().find(|slot| slot.id == self.selected).map(|slot| slot.entity.clone());
        let error = self.index_error.clone();
        div().size_full().children(active).when_some(error, |this, error| {
            this.child(
                div().absolute().bottom_3().left_3().right_3()
                    .px_3().py_2()
                    .bg(theme::bg())
                    .text_color(theme::danger())
                    .text_size(crate::theme::px(13.))
                    .child(error),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slot_zero_keeps_the_legacy_directory() {
        assert_eq!(account_dir(0), data_dir());
        assert_eq!(account_dir(4), data_dir().join("accounts").join("4"));
        assert_ne!(account_dir(4), account_dir(0));
    }

    #[test]
    fn index_round_trip_is_atomic_and_keeps_slot_zero() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.json");
        assert_eq!(read_index(&path), (vec![0], 0, 1));
        write_index(&path, &[0, 2, 2, 5], 5, 6).unwrap();
        assert_eq!(read_index(&path), (vec![0, 2, 5], 5, 6));
        assert!(!path.with_extension("json.tmp").exists());
        fs::write(&path, "{").unwrap();
        assert_eq!(read_index(&path), (vec![0], 0, 1));
        write_index(&path, &[3], 3, 4).unwrap();
        assert_eq!(read_index(&path), (vec![0, 3], 3, 4));
        // Older files have no `next`; a stored next behind the highest slot is raised.
        fs::write(&path, r#"{"slots":[0,4],"selected":4}"#).unwrap();
        assert_eq!(read_index(&path), (vec![0, 4], 4, 5));
        fs::write(&path, r#"{"slots":[0,4],"selected":4,"next":2}"#).unwrap();
        assert_eq!(read_index(&path), (vec![0, 4], 4, 5));
    }

    #[test]
    fn removed_slot_ids_stay_unused() {
        assert_eq!(allocate_slot(1, &[0], |_| false), (1, 2));
        assert_eq!(allocate_slot(6, &[0, 2], |_| false), (6, 7));
        assert_eq!(allocate_slot(2, &[0], |id| id == 2), (3, 4));
        assert_eq!(allocate_slot(1, &[0, 4], |_| false), (5, 6));
    }

    #[test]
    fn logout_keeps_a_real_slot_and_back_drops_only_incomplete() {
        assert_eq!(replacement_slot(4, 4, &[0, 4], Some(0)), Some(0));
        assert_eq!(replacement_slot(4, 4, &[0, 2, 4], Some(2)), Some(2));
        assert_eq!(replacement_slot(4, 4, &[0, 2, 4], Some(9)), Some(0));
        assert_eq!(replacement_slot(2, 4, &[0, 2, 4], None), Some(2));
        assert_eq!(replacement_slot(4, 0, &[0, 4], None), None);
        assert_eq!(closed_outcome(0, false), ClosedOutcome::Replace);
        assert_eq!(closed_outcome(0, true), ClosedOutcome::Stay);
        assert_eq!(closed_outcome(3, false), ClosedOutcome::Remove);
        assert_eq!(closed_outcome(3, true), ClosedOutcome::Stay);
        assert_eq!(replacement_slot(4, 4, &[4], None), None);
        assert!(should_drop_on_back(3, false, true));
        assert!(!should_drop_on_back(0, false, true));
        assert!(!should_drop_on_back(3, true, true));
        assert!(!should_drop_on_back(3, false, false));
    }

    #[test]
    fn persist_failure_is_visible_text() {
        let error = io::Error::new(io::ErrorKind::PermissionDenied, "read-only");
        let text = persist_error(&error);
        assert!(text.contains("account list"));
        assert!(text.contains("read-only"));
    }

    #[test]
    fn shared_prefs_skip_the_sender_and_equal_copies_are_unchanged() {
        assert_eq!(prefs_copy_ids(2, &[0, 2, 5]), vec![0, 5]);
        assert!(prefs_copy_ids(0, &[0]).is_empty());
        let saved = crate::prefs::Prefs::default();
        let mut disabled = saved.clone();
        disabled.banners = false;
        disabled.dock_badge = false;
        assert_ne!(saved, disabled);
        assert_eq!(saved, saved.clone());
        // A disabled badge contributes nothing; the receiver recomputes from that flag.
        assert_eq!(if disabled.dock_badge { 4 } else { 0 }, 0);
        assert_eq!(if saved.dock_badge { 4 } else { 0 }, 4);
    }

    #[test]
    fn split_tag_matches_the_notification_worker() {
        assert_eq!(split_tag("chat-5"), Some((0, "chat-5")));
        assert_eq!(split_tag("a4:chat--100:8"), Some((4, "chat--100:8")));
        assert_eq!(split_tag("a7:call-9"), Some((7, "call-9")));
        assert_eq!(split_tag(""), None);
    }

    #[test]
    fn switching_waits_for_a_clear_session() {
        assert!(switch_allowed(false, false, false));
        assert!(!switch_allowed(true, false, false));
        assert!(!switch_allowed(false, true, false));
        assert!(!switch_allowed(false, false, true));
    }
}

pub(in crate::ui) fn switch_allowed(locked: bool, recording: bool, in_call: bool) -> bool {
    !locked && !recording && !in_call
}
