//! Settings: profile, notifications, privacy, devices, storage.
//!
//! This file holds the state and the actions; `view` draws it and `model`
//! holds the pure logic (request building, privacy-rule merging, parsing).

mod folders;
mod model;
mod security;
mod view;

use std::{collections::HashSet, time::Duration};

use gpui::{Context, Entity, PathPromptOptions, SharedString, Subscription, Window, prelude::*};
use serde_json::{Value, json};

use self::model::{Base, ProfileFields, ProfilePart, Session, Storage};
use super::{Hotline, motion};
use crate::{
    input::{InputEvent, TextInput},
    td::TdError,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Profile,
    General,
    Notifications,
    Privacy,
    Devices,
    Storage,
    Account,
    /// Sub-pages of Privacy and Security.
    Blocked,
    Password,
    Folders,
    /// Sub-page of Folders: one folder being created or edited.
    FolderEdit,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Profile => "Edit Profile",
            Page::General => "General",
            Page::Notifications => "Notifications",
            Page::Privacy => "Privacy and Security",
            Page::Devices => "Devices",
            Page::Storage => "Data and Storage",
            Page::Account => "Account",
            Page::Blocked => "Blocked Users",
            Page::Password => "Two-Step Verification",
            Page::Folders => "Chat Folders",
            Page::FolderEdit => "Folder",
        }
    }

    /// The page a sub-page is reached from.
    fn parent(self) -> Option<Page> {
        match self {
            Page::Blocked | Page::Password => Some(Page::Privacy),
            Page::FolderEdit => Some(Page::Folders),
            _ => None,
        }
    }
}

/// Something fetched from Telegram: the last good value, plus whether a
/// request is underway and how the last one failed.
struct Fetch<T> {
    data: Option<T>,
    loading: bool,
    error: Option<SharedString>,
}

impl<T> Default for Fetch<T> {
    fn default() -> Self {
        Fetch { data: None, loading: false, error: None }
    }
}

impl<T> Fetch<T> {
    fn begin(&mut self) {
        self.loading = true;
        self.error = None;
    }

    fn finish(&mut self, result: Result<T, TdError>) {
        self.loading = false;
        match result {
            Ok(data) => {
                self.data = Some(data);
                self.error = None;
            }
            Err(error) => self.error = Some(model::friendly_error(&error).into()),
        }
    }
}

/// A destructive action waiting for its second click.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Confirm {
    Session(String),
    AllSessions,
    ClearCache,
    LogOut,
    Folder(i32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toggle {
    AutoUpdate,
    ReduceMotion,
    TwelveHour,
    Banners,
    DockBadge,
    DockBounce,
    LoopStickers,
    CallSounds,
    ScopeEnabled(usize),
    ScopePreview(usize),
}

#[derive(Default)]
struct PrivacyRow {
    rules: Fetch<Vec<Value>>,
    saving: bool,
}

pub struct State {
    pub open: bool,
    page: Page,
    /// Bumped when the account changes so late answers are dropped.
    generation: u64,

    // Profile
    first_name: Entity<TextInput>,
    last_name: Entity<TextInput>,
    bio: Entity<TextInput>,
    username: Entity<TextInput>,
    /// What Telegram currently has; `None` until the bio has been fetched.
    profile_base: Option<ProfileFields>,
    profile_loading: bool,
    profile_load_error: Option<SharedString>,
    profile_busy: bool,
    profile_error: Option<SharedString>,
    photo_busy: bool,

    // Telegram-side settings
    scopes: [Fetch<Value>; 3],
    privacy: Vec<PrivacyRow>,
    sessions: Fetch<Vec<Session>>,
    terminating: HashSet<String>,
    terminating_all: bool,
    storage: Fetch<Storage>,
    clearing: bool,
    security: security::State,
    folders: folders::State,

    confirm: Option<Confirm>,
    confirm_seq: u64,
    /// The switch flipped last, so only its knob slides.
    toggled: Option<(Toggle, u64)>,
    toggle_seq: u64,

    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let first_name = cx.new(|cx| TextInput::new(cx, "First name"));
        let last_name = cx.new(|cx| TextInput::new(cx, "Last name"));
        let bio = cx.new(|cx| TextInput::new(cx, "A few words about you").multiline(4));
        let username = cx.new(|cx| TextInput::new(cx, "username"));

        let mut subscriptions = Vec::new();
        for entity in [&first_name, &last_name, &bio, &username] {
            subscriptions.push(cx.subscribe_in(entity, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    this.settings.profile_error = None;
                    cx.notify();
                }
                InputEvent::Submit => this.save_profile(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }));
        }

        State {
            open: false,
            page: Page::General,
            generation: 0,
            first_name,
            last_name,
            bio,
            username,
            profile_base: None,
            profile_loading: false,
            profile_load_error: None,
            profile_busy: false,
            profile_error: None,
            photo_busy: false,
            scopes: Default::default(),
            privacy: model::PRIVACY.iter().map(|_| PrivacyRow::default()).collect(),
            sessions: Fetch::default(),
            terminating: HashSet::new(),
            terminating_all: false,
            storage: Fetch::default(),
            clearing: false,
            security: security::State::new(window, cx),
            folders: folders::State::new(window, cx),
            confirm: None,
            confirm_seq: 0,
            toggled: None,
            toggle_seq: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything fetched for the current account.
    pub(super) fn reset(&mut self) {
        self.generation += 1;
        self.page = Page::General;
        self.profile_base = None;
        self.profile_loading = false;
        self.profile_load_error = None;
        self.profile_busy = false;
        self.profile_error = None;
        self.photo_busy = false;
        self.scopes = Default::default();
        for row in &mut self.privacy {
            *row = PrivacyRow::default();
        }
        self.sessions = Fetch::default();
        self.terminating.clear();
        self.terminating_all = false;
        self.storage = Fetch::default();
        self.clearing = false;
        self.security.reset();
        self.folders.reset();
        self.confirm = None;
        self.toggled = None;
    }

    fn typed_profile(&self, cx: &Context<Hotline>) -> ProfileFields {
        ProfileFields {
            first_name: self.first_name.read(cx).text().to_string(),
            last_name: self.last_name.read(cx).text().to_string(),
            bio: self.bio.read(cx).text().to_string(),
            username: self.username.read(cx).text().to_string(),
        }
    }
}

impl Hotline {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open {
            return;
        }
        // Settings takes the place of the side panels; left open underneath
        // they would swallow Escape without anything visibly closing.
        self.close_manage_fully(cx);
        self.close_info(cx);
        self.keyboard.settings_return = window.focused(cx);
        window.focus(&self.focus, cx);
        self.settings.open = true;
        self.close_password_form(cx);
        self.clear_password_inputs(cx);
        self.settings.confirm = None;
        self.settings.toggled = None;
        self.load_settings_page(cx);
        cx.notify();
    }

    /// Escape inside Settings: leave an open form, then a sub-page, then Settings.
    pub(super) fn settings_escape(&mut self, cx: &mut Context<Self>) {
        if self.app_lock.choosing {
            self.app_lock.choosing = false;
            cx.notify();
            return;
        }
        if self.close_password_form(cx) || self.close_folder_picker(cx) {
            return;
        }
        match self.settings.page.parent() {
            Some(parent) => self.select_settings_page(parent, cx),
            None => self.close_settings(cx),
        }
    }

    pub(super) fn close_settings(&mut self, cx: &mut Context<Self>) {
        self.close_password_form(cx);
        self.app_lock.choosing = false;
        self.settings.open = false;
        self.settings.confirm = None;
        cx.notify();
    }

    fn select_settings_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.settings.confirm = None;
        self.settings.toggled = None;
        self.app_lock.choosing = false;
        if self.settings.page == page {
            // Already here: refresh what is shown, but keep unsaved profile edits.
            if page != Page::Profile {
                self.load_settings_page(cx);
            }
            cx.notify();
            return;
        }
        self.close_password_form(cx);
        self.settings.page = page;
        self.load_settings_page(cx);
        cx.notify();
    }

    /// Fetch what the current page shows. Called every time a page opens.
    fn load_settings_page(&mut self, cx: &mut Context<Self>) {
        match self.settings.page {
            Page::Profile => self.load_profile(cx),
            Page::Notifications => (0..model::SCOPES.len()).for_each(|ix| self.load_scope(ix, cx)),
            Page::Privacy => {
                self.app_lock.available = !self.demo && crate::local_auth::touch_id_available();
                self.app_lock.error = None;
                (0..model::PRIVACY.len()).for_each(|ix| self.load_privacy(ix, cx));
                self.load_blocked(cx);
                self.load_password_state(cx);
            }
            Page::Blocked => self.load_blocked(cx),
            Page::Password => self.load_password_state(cx),
            Page::Devices => self.load_sessions(cx),
            Page::Storage => self.load_storage(cx),
            Page::General | Page::Account | Page::Folders | Page::FolderEdit => {}
        }
    }

    /// Send a request and hand its answer to `apply` on the UI thread, unless
    /// the account changed in the meantime.
    fn settings_request(
        &mut self,
        request: Value,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Result<Value, TdError>, &mut Context<Self>) + 'static,
    ) {
        let generation = self.settings.generation;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.settings.generation == generation {
                    apply(this, result, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Arm a destructive action; it disarms by itself after a few seconds.
    fn arm(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        self.settings.confirm_seq += 1;
        let seq = self.settings.confirm_seq;
        self.settings.confirm = Some(confirm);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.settings.confirm_seq == seq && this.settings.confirm.take().is_some() {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// True when this click is the confirming one; otherwise arms and waits.
    fn confirmed(&mut self, confirm: Confirm, cx: &mut Context<Self>) -> bool {
        if self.settings.confirm.as_ref() == Some(&confirm) {
            self.settings.confirm = None;
            true
        } else {
            self.arm(confirm, cx);
            false
        }
    }

    // -- profile --------------------------------------------------------------

    fn load_profile(&mut self, cx: &mut Context<Self>) {
        let me = self.store.me;
        let user = self.store.users.get(&me);
        let known = ProfileFields {
            first_name: user.map(|u| u.first_name.to_string()).unwrap_or_default(),
            last_name: user.map(|u| u.last_name.to_string()).unwrap_or_default(),
            bio: String::new(),
            username: user.map(|u| u.username.to_string()).unwrap_or_default(),
        };
        let settings = &mut self.settings;
        settings.first_name.update(cx, |input, cx| input.set_text(known.first_name.clone(), cx));
        settings.last_name.update(cx, |input, cx| input.set_text(known.last_name.clone(), cx));
        settings.username.update(cx, |input, cx| input.set_text(known.username.clone(), cx));
        settings.bio.update(cx, |input, cx| input.clear(cx));
        settings.profile_base = None;
        settings.profile_error = None;
        settings.profile_load_error = None;
        settings.profile_loading = true;

        self.settings_request(json!({"@type": "getUserFullInfo", "user_id": me}), cx, move |this, result, cx| {
            let settings = &mut this.settings;
            settings.profile_loading = false;
            match result {
                Ok(info) => {
                    let bio = info["bio"]["text"].as_str().unwrap_or("").to_string();
                    settings.bio.update(cx, |input, cx| input.set_text(bio.clone(), cx));
                    settings.profile_base = Some(ProfileFields { bio, ..known });
                }
                Err(error) => settings.profile_load_error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    /// Whether the form differs from what Telegram has.
    fn profile_dirty(&self, cx: &Context<Self>) -> bool {
        match &self.settings.profile_base {
            Some(base) => !model::profile_requests(base, &self.settings.typed_profile(cx)).is_empty(),
            None => false,
        }
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        if self.settings.profile_busy {
            return;
        }
        let Some(base) = self.settings.profile_base.clone() else { return };
        let typed = self.settings.typed_profile(cx).normalized();
        let requests = model::profile_requests(&base, &typed);
        if requests.is_empty() {
            return;
        }
        if let Some(problem) = model::validate_profile(&typed) {
            self.settings.profile_error = Some(problem.into());
            cx.notify();
            return;
        }
        self.settings.profile_busy = true;
        self.settings.profile_error = None;
        cx.notify();

        let generation = self.settings.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut saved = Vec::new();
            let mut failures = Vec::new();
            for (part, request) in requests {
                match td.request(request).await {
                    Ok(_) => saved.push(part),
                    Err(error) => failures.push(model::friendly_error(&error)),
                }
            }
            this.update(cx, |this, cx| {
                if this.settings.generation == generation {
                    this.profile_saved(typed, saved, failures, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn profile_saved(
        &mut self,
        typed: ProfileFields,
        saved: Vec<ProfilePart>,
        failures: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let settings = &mut self.settings;
        settings.profile_busy = false;
        // Remember what went through, so a retry only resends what failed.
        if let Some(base) = settings.profile_base.as_mut() {
            for part in saved {
                match part {
                    ProfilePart::Name => {
                        base.first_name = typed.first_name.clone();
                        base.last_name = typed.last_name.clone();
                    }
                    ProfilePart::Bio => base.bio = typed.bio.clone(),
                    ProfilePart::Username => base.username = typed.username.clone(),
                }
            }
        }
        if failures.is_empty() {
            self.show_notice("Profile updated", cx);
        } else {
            self.settings.profile_error = Some(failures.join(" ").into());
        }
        cx.notify();
    }

    fn pick_profile_photo(&mut self, cx: &mut Context<Self>) {
        if self.settings.photo_busy {
            return;
        }
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |this, cx| this.set_profile_photo(path.to_string_lossy().to_string(), cx)).ok();
                }
            }
        })
        .detach();
    }

    fn set_profile_photo(&mut self, path: String, cx: &mut Context<Self>) {
        self.settings.photo_busy = true;
        self.settings.profile_error = None;
        cx.notify();
        self.settings_request(model::photo_request(&path), cx, |this, result, cx| {
            this.settings.photo_busy = false;
            match result {
                Ok(_) => this.show_notice("Profile photo updated", cx),
                Err(error) => this.settings.profile_error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    // -- switches -------------------------------------------------------------

    fn toggle_value(&self, toggle: Toggle) -> Option<bool> {
        let scope = |ix: usize| self.settings.scopes.get(ix).and_then(|s| s.data.as_ref());
        Some(match toggle {
            Toggle::AutoUpdate => self.prefs.auto_update,
            Toggle::TwelveHour => self.prefs.twelve_hour,
            Toggle::ReduceMotion => self.prefs.reduce_motion,
            Toggle::Banners => self.prefs.banners,
            Toggle::DockBadge => self.prefs.dock_badge,
            Toggle::DockBounce => self.prefs.dock_bounce,
            Toggle::LoopStickers => self.prefs.loop_stickers,
            Toggle::CallSounds => self.prefs.call_sounds,
            Toggle::ScopeEnabled(ix) => model::scope_enabled(scope(ix)?),
            Toggle::ScopePreview(ix) => model::scope_preview(scope(ix)?),
        })
    }

    fn flip(&mut self, toggle: Toggle, cx: &mut Context<Self>) {
        let Some(value) = self.toggle_value(toggle) else { return };
        let value = !value;
        self.settings.toggle_seq += 1;
        self.settings.toggled = Some((toggle, self.settings.toggle_seq));
        match toggle {
            Toggle::AutoUpdate => self.prefs.auto_update = value,
            Toggle::TwelveHour => {
                self.prefs.twelve_hour = value;
                crate::util::set_twelve_hour(value);
            }
            Toggle::ReduceMotion => {
                self.prefs.reduce_motion = value;
                motion::set_reduced(value);
            }
            Toggle::Banners => self.prefs.banners = value,
            Toggle::DockBadge => {
                self.prefs.dock_badge = value;
                self.refresh_dock_badge();
            }
            Toggle::DockBounce => self.prefs.dock_bounce = value,
            Toggle::LoopStickers => {
                self.prefs.loop_stickers = value;
                super::stickers::set_loop(value);
            }
            Toggle::CallSounds => {
                self.prefs.call_sounds = value;
                if !value {
                    crate::media::tones::stop();
                }
            }
            Toggle::ScopeEnabled(ix) | Toggle::ScopePreview(ix) => {
                self.change_scope(ix, toggle, value, cx);
                cx.notify();
                return;
            }
        }
        self.prefs.save();
        self.share_prefs(cx);
        cx.notify();
    }

    // -- notification scopes ----------------------------------------------------

    fn load_scope(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some((scope, _)) = model::SCOPES.get(ix) else { return };
        self.settings.scopes[ix].begin();
        let request = json!({"@type": "getScopeNotificationSettings", "scope": {"@type": scope}});
        self.settings_request(request, cx, move |this, result, _| this.settings.scopes[ix].finish(result));
    }

    fn change_scope(&mut self, ix: usize, toggle: Toggle, value: bool, cx: &mut Context<Self>) {
        let Some(before) = self.settings.scopes[ix].data.clone() else { return };
        let after = match toggle {
            Toggle::ScopeEnabled(_) => model::with_scope_enabled(&before, value),
            _ => model::with_scope_preview(&before, value),
        };
        self.settings.scopes[ix].data = Some(after.clone());
        let request = model::scope_request(model::SCOPES[ix].0, &after);
        self.settings_request(request, cx, move |this, result, cx| {
            if let Err(error) = result {
                // Put the switch back, unless it has been changed again since.
                let scope = &mut this.settings.scopes[ix];
                if scope.data.as_ref() == Some(&after) {
                    scope.data = Some(before);
                    this.settings.toggled = None;
                }
                this.show_notice(model::friendly_error(&error), cx);
            }
        });
    }

    // -- privacy ----------------------------------------------------------------

    fn load_privacy(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some((setting, _)) = model::PRIVACY.get(ix) else { return };
        self.settings.privacy[ix].rules.begin();
        self.settings_request(model::privacy_get(setting), cx, move |this, result, _| {
            let row = &mut this.settings.privacy[ix];
            // An answer that raced with a change in flight would undo it on screen.
            if row.saving {
                row.rules.loading = false;
                return;
            }
            row.rules.finish(result.map(|v| v["rules"].as_array().cloned().unwrap_or_default()));
        });
    }

    fn set_privacy(&mut self, ix: usize, base: Base, cx: &mut Context<Self>) {
        let Some((setting, _)) = model::PRIVACY.get(ix) else { return };
        let row = &mut self.settings.privacy[ix];
        if row.saving {
            return;
        }
        let Some(before) = row.rules.data.clone() else { return };
        if model::base_of(&before) == base {
            return;
        }
        let after = model::with_base(&before, base);
        let request = model::privacy_set(setting, &after);
        row.rules.data = Some(after);
        row.rules.error = None;
        row.saving = true;
        cx.notify();
        self.settings_request(request, cx, move |this, result, cx| {
            let row = &mut this.settings.privacy[ix];
            row.saving = false;
            match result {
                // Read back what Telegram stored; it may normalize the rules.
                Ok(_) => this.load_privacy(ix, cx),
                Err(error) => {
                    row.rules.data = Some(before);
                    let text = model::friendly_error(&error);
                    row.rules.error = Some(text.clone().into());
                    this.show_notice(text, cx);
                }
            }
        });
    }

    // -- devices ----------------------------------------------------------------

    fn load_sessions(&mut self, cx: &mut Context<Self>) {
        self.settings.sessions.begin();
        self.settings_request(json!({"@type": "getActiveSessions"}), cx, |this, result, _| {
            this.settings.sessions.finish(result.map(|v| model::parse_sessions(&v)));
        });
    }

    fn terminate_session(&mut self, id: String, cx: &mut Context<Self>) {
        if self.settings.terminating.contains(&id) || !self.confirmed(Confirm::Session(id.clone()), cx) {
            return;
        }
        self.settings.terminating.insert(id.clone());
        cx.notify();
        let request = json!({"@type": "terminateSession", "session_id": id});
        self.settings_request(request, cx, move |this, result, cx| {
            this.settings.terminating.remove(&id);
            match result {
                Ok(_) => {
                    if let Some(sessions) = this.settings.sessions.data.as_mut() {
                        sessions.retain(|s| s.id != id);
                    }
                    this.show_notice("Session terminated", cx);
                    this.load_sessions(cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    fn terminate_other_sessions(&mut self, cx: &mut Context<Self>) {
        if self.settings.terminating_all || !self.confirmed(Confirm::AllSessions, cx) {
            return;
        }
        self.settings.terminating_all = true;
        cx.notify();
        self.settings_request(json!({"@type": "terminateAllOtherSessions"}), cx, |this, result, cx| {
            this.settings.terminating_all = false;
            match result {
                Ok(_) => {
                    if let Some(sessions) = this.settings.sessions.data.as_mut() {
                        sessions.retain(|s| s.current);
                    }
                    this.show_notice("All other sessions terminated", cx);
                    this.load_sessions(cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    // -- storage ----------------------------------------------------------------

    fn load_storage(&mut self, cx: &mut Context<Self>) {
        self.settings.storage.begin();
        self.settings_request(json!({"@type": "getStorageStatisticsFast"}), cx, |this, result, _| {
            this.settings.storage.finish(result.map(|v| model::parse_storage(&v)));
        });
    }

    fn clear_cache(&mut self, cx: &mut Context<Self>) {
        if self.settings.clearing || !self.confirmed(Confirm::ClearCache, cx) {
            return;
        }
        self.settings.clearing = true;
        cx.notify();
        self.settings_request(model::clear_cache_request(), cx, |this, result, cx| {
            this.settings.clearing = false;
            match result {
                Ok(_) => {
                    this.show_notice("Cache cleared", cx);
                    this.load_storage(cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    // -- account ----------------------------------------------------------------

    fn log_out_from_settings(&mut self, cx: &mut Context<Self>) {
        if !self.confirmed(Confirm::LogOut, cx) {
            return;
        }
        self.close_settings(cx);
        self.log_out(cx);
    }
}
