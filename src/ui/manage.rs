//! Managing a group or channel: name, photo, type, links, permissions.
//!
//! This file holds the state and the actions; `view` draws it and `model`
//! holds the pure logic (rights, request building, parsing).

mod model;
mod view;

use std::{collections::HashSet, time::Duration};

use gpui::{ClipboardItem, Context, Entity, PathPromptOptions, SharedString, Subscription, Window, prelude::*};
use serde_json::{Value, json};

use self::model::{
    Abilities, BasicsPart, ChatInfo, Expiry, FullInfo, GroupInfo, InviteLink, JoinRequest, Kind, Target,
    UsernameCheck,
};
use super::Hotline;
use crate::{
    input::{InputEvent, TextInput},
    store::ChatKind,
    td::TdError,
    util,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    Main,
    Type,
    Links,
    LinkEdit,
    Requests,
    Permissions,
    Discussion,
}

impl Page {
    /// Where the back button leads.
    fn parent(self) -> Option<Page> {
        match self {
            Page::Main => None,
            Page::LinkEdit => Some(Page::Links),
            _ => Some(Page::Main),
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
    RemovePhoto,
    ResetLink,
    Revoke(String),
    DeleteLink(String),
    DeleteRevoked,
    ApproveAll,
    DeclineAll,
    Unlink,
    Leave,
    Delete,
    /// Turning a basic group into a supergroup, which can't be undone.
    Upgrade(Upgrade),
}

/// A change that only a supergroup can have, waiting for the click that
/// agrees to upgrading the basic group first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Upgrade {
    SlowMode(i32),
    History(bool),
    Switch(Toggle),
    Public,
    /// Linking this basic group to the managed channel.
    Discussion(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Toggle {
    Protect,
    Sign,
    ShowSender,
    AntiSpam,
    HideMembers,
    /// Index into `model::PERMISSIONS`.
    Permission(usize),
    LinkApproval,
    /// Saved by `set_reactions`; listed here so its knob can slide.
    Reactions,
}

/// A setting being saved; its control is inert until the answer arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Work {
    Type,
    ResetLink,
    Links,
    SlowMode,
    History,
    AutoDelete,
    Reactions,
    Discussion,
    Requests,
    Danger,
}

#[derive(Clone, Debug, PartialEq)]
enum UsernameState {
    Idle,
    Checking,
    Checked(UsernameCheck),
    Failed(SharedString),
}

/// The invite link being created or edited.
struct LinkDraft {
    existing: Option<InviteLink>,
    expiry: Expiry,
    approval: bool,
}

pub struct State {
    /// Chat being managed.
    pub open: Option<i64>,
    target: Option<Target>,
    page: Page,
    /// Bumped on every page change, so each one animates in.
    page_seq: u64,
    /// Bumped when the managed chat changes so late answers are dropped.
    generation: u64,

    title: Entity<TextInput>,
    description: Entity<TextInput>,
    username: Entity<TextInput>,
    link_name: Entity<TextInput>,
    link_limit: Entity<TextInput>,

    chat: Fetch<ChatInfo>,
    group: Fetch<GroupInfo>,
    full: Fetch<FullInfo>,

    // Basics
    base_title: String,
    /// What Telegram has; `None` until the full info has been fetched.
    base_description: Option<String>,
    basics_busy: bool,
    basics_error: Option<SharedString>,
    photo_busy: bool,

    // Type
    /// The choice on the Type page; saved with the Save button.
    public: bool,
    username_state: UsernameState,
    username_seq: u64,
    type_error: Option<SharedString>,

    // Links and join requests
    links: Fetch<Vec<InviteLink>>,
    revoked: Fetch<Vec<InviteLink>>,
    link_draft: Option<LinkDraft>,
    link_busy: bool,
    link_error: Option<SharedString>,
    requests: Fetch<Vec<JoinRequest>>,
    processing: HashSet<i64>,

    // Discussion
    suitable: Fetch<Vec<i64>>,

    working: HashSet<Work>,
    /// A basic group is being upgraded by a request made here.
    upgrading: bool,
    confirm: Option<Confirm>,
    confirm_seq: u64,
    /// The switch flipped last, so only its knob slides.
    toggled: Option<(Toggle, u64)>,
    toggle_seq: u64,

    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let title = cx.new(|cx| TextInput::new(cx, "Name"));
        let description = cx.new(|cx| TextInput::new(cx, "Description (optional)").multiline(6));
        let username = cx.new(|cx| TextInput::new(cx, "link"));
        let link_name = cx.new(|cx| TextInput::new(cx, "Link name (optional)"));
        let link_limit = cx.new(|cx| TextInput::new(cx, "No limit"));

        let mut subscriptions = Vec::new();
        for entity in [&title, &description] {
            subscriptions.push(cx.subscribe_in(entity, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    this.manage.basics_error = None;
                    cx.notify();
                }
                InputEvent::Submit => this.save_basics(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }));
        }
        subscriptions.push(cx.subscribe_in(&username, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.username_changed(cx),
            InputEvent::Submit => this.save_type(window, cx),
            InputEvent::Escape => this.dismiss(window, cx),
            InputEvent::UpWhenEmpty => {}
        }));
        for entity in [&link_name, &link_limit] {
            subscriptions.push(cx.subscribe_in(entity, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => {
                    this.manage.link_error = None;
                    cx.notify();
                }
                InputEvent::Submit => this.save_link(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }));
        }

        State {
            open: None,
            target: None,
            page: Page::Main,
            page_seq: 0,
            generation: 0,
            title,
            description,
            username,
            link_name,
            link_limit,
            chat: Fetch::default(),
            group: Fetch::default(),
            full: Fetch::default(),
            base_title: String::new(),
            base_description: None,
            basics_busy: false,
            basics_error: None,
            photo_busy: false,
            public: false,
            username_state: UsernameState::Idle,
            username_seq: 0,
            type_error: None,
            links: Fetch::default(),
            revoked: Fetch::default(),
            link_draft: None,
            link_busy: false,
            link_error: None,
            requests: Fetch::default(),
            processing: HashSet::new(),
            suitable: Fetch::default(),
            working: HashSet::new(),
            upgrading: false,
            confirm: None,
            confirm_seq: 0,
            toggled: None,
            toggle_seq: 0,
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.open = None;
        self.target = None;
        self.page = Page::Main;
        self.clear_fetched();
    }

    /// Drop everything known about the managed chat. Typed text stays.
    fn clear_fetched(&mut self) {
        self.generation += 1;
        self.chat = Fetch::default();
        self.group = Fetch::default();
        self.full = Fetch::default();
        self.base_title.clear();
        self.base_description = None;
        self.basics_busy = false;
        self.basics_error = None;
        self.photo_busy = false;
        self.username_state = UsernameState::Idle;
        self.username_seq += 1;
        self.type_error = None;
        self.links = Fetch::default();
        self.revoked = Fetch::default();
        self.link_busy = false;
        self.link_error = None;
        self.requests = Fetch::default();
        self.processing.clear();
        self.suitable = Fetch::default();
        self.working.clear();
        self.upgrading = false;
        self.confirm = None;
        self.toggled = None;
    }

    fn abilities(&self) -> Abilities {
        let (Some(target), Some(group)) = (self.target, self.group.data.as_ref()) else {
            return Abilities::default();
        };
        if !group.active {
            return Abilities::default();
        }
        let defaults = self.chat.data.as_ref().map(|chat| &chat.permissions).unwrap_or(&Value::Null);
        model::abilities(target.kind, group.role, defaults)
    }

    fn current_username(&self) -> &str {
        self.group.data.as_ref().map(|group| group.username.as_str()).unwrap_or("")
    }

    fn busy(&self, work: Work) -> bool {
        self.working.contains(&work)
    }
}

impl Hotline {
    pub(super) fn open_manage(&mut self, chat_id: i64, _window: &mut Window, cx: &mut Context<Self>) {
        let target = self.store.chats.get(&chat_id).and_then(|chat| Target::new(chat_id, chat.kind));
        let title = self.store.chats.get(&chat_id).map(|chat| chat.title.to_string()).unwrap_or_default();
        let manage = &mut self.manage;
        manage.clear_fetched();
        manage.open = Some(chat_id);
        manage.target = target;
        manage.page = Page::Main;
        manage.page_seq += 1;
        manage.link_draft = None;
        manage.public = false;
        manage.base_title = title.clone();
        manage.title.update(cx, |input, cx| input.set_text(title, cx));
        manage.description.update(cx, |input, cx| input.clear(cx));
        manage.username.update(cx, |input, cx| input.clear(cx));
        self.load_manage(cx);
        cx.notify();
    }

    pub(super) fn close_manage(&mut self, cx: &mut Context<Self>) {
        if self.manage.open.is_none() {
            return;
        }
        // Escape and the back button leave a sub-page before the panel.
        if let Some(parent) = self.manage.page.parent() {
            self.show_manage_page(parent, cx);
            return;
        }
        self.manage.open = None;
        self.manage.target = None;
        self.manage.clear_fetched();
        cx.notify();
    }

    /// Close the whole panel, whatever page it is on.
    pub(super) fn close_manage_fully(&mut self, cx: &mut Context<Self>) {
        self.manage.page = Page::Main;
        self.close_manage(cx);
    }

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn manage_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let kind = update["@type"].as_str().unwrap_or("");
        let for_chat = || model::int(&update["chat_id"]) == target.chat_id;
        let manage = &mut self.manage;
        match kind {
            "updateSupergroup" if target.kind != Kind::Basic && model::int(&update["supergroup"]["id"]) == target.group_id => {
                // The first update after login may carry less than a fetch does.
                if update["supergroup"]["status"].is_object() {
                    manage.group.data = Some(model::parse_supergroup(&update["supergroup"]));
                }
            }
            "updateBasicGroup" if target.kind == Kind::Basic && model::int(&update["basic_group"]["id"]) == target.group_id => {
                if update["basic_group"]["status"].is_object() {
                    manage.group.data = Some(model::parse_basic_group(&update["basic_group"]));
                }
                // Upgraded from another device: follow it to the new chat.
                let upgraded_to = model::int(&update["basic_group"]["upgraded_to_supergroup_id"]);
                if upgraded_to != 0 && !manage.upgrading {
                    let new = self.store.chats.values().find_map(|chat| match chat.kind {
                        ChatKind::Supergroup { id } if id == upgraded_to => Target::new(chat.id, chat.kind),
                        _ => None,
                    });
                    if let Some(new) = new {
                        self.adopt_upgraded(new, cx);
                    }
                }
            }
            "updateSupergroupFullInfo" if target.kind != Kind::Basic && model::int(&update["supergroup_id"]) == target.group_id => {
                manage.full.data = Some(model::parse_full(&update["supergroup_full_info"]));
                self.sync_description(cx);
            }
            "updateBasicGroupFullInfo" if target.kind == Kind::Basic && model::int(&update["basic_group_id"]) == target.group_id => {
                manage.full.data = Some(model::parse_full(&update["basic_group_full_info"]));
                self.sync_description(cx);
            }
            "updateChatTitle" if for_chat() => {
                let title = update["title"].as_str().unwrap_or("").to_string();
                // Follow the change unless the name is being edited right now.
                if manage.title.read(cx).text().as_ref() == manage.base_title {
                    manage.title.update(cx, |input, cx| input.set_text(title.clone(), cx));
                }
                manage.base_title = title;
            }
            "updateChatPermissions" if for_chat() => {
                if let Some(chat) = manage.chat.data.as_mut() {
                    chat.permissions = update["permissions"].clone();
                }
            }
            "updateChatMessageAutoDeleteTime" if for_chat() => {
                if let Some(chat) = manage.chat.data.as_mut() {
                    chat.auto_delete = model::int(&update["message_auto_delete_time"]) as i32;
                }
            }
            "updateChatHasProtectedContent" if for_chat() => {
                if let Some(chat) = manage.chat.data.as_mut() {
                    chat.protected = update["has_protected_content"].as_bool().unwrap_or(false);
                }
            }
            "updateChatAvailableReactions" if for_chat() => {
                if let Some(chat) = manage.chat.data.as_mut() {
                    chat.reactions = update["available_reactions"].clone();
                }
            }
            "updateChatPendingJoinRequests" if for_chat() => {
                let count = model::int(&update["pending_join_requests"]["total_count"]) as i32;
                let changed = manage.chat.data.as_ref().is_some_and(|chat| chat.pending_requests != count);
                if let Some(chat) = manage.chat.data.as_mut() {
                    chat.pending_requests = count;
                }
                if changed && manage.page == Page::Requests && !manage.busy(Work::Requests) && manage.processing.is_empty() {
                    self.load_join_requests(cx);
                }
            }
            _ => return,
        }
        cx.notify();
    }

    // -- plumbing ---------------------------------------------------------------

    /// Send a request and hand its answer to `apply` on the UI thread, unless
    /// the managed chat changed in the meantime.
    fn manage_request(
        &mut self,
        request: Value,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Result<Value, TdError>, &mut Context<Self>) + 'static,
    ) {
        let generation = self.manage.generation;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.manage.generation == generation {
                    apply(this, result, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Like `manage_request` for something only supergroups have. A basic
    /// group is upgraded first, and the request is then built for the chat it
    /// became.
    fn supergroup_request(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
        build: impl FnOnce(Target) -> Value + 'static,
        apply: impl FnOnce(&mut Self, Result<Value, TdError>, &mut Context<Self>) + 'static,
    ) {
        let Some(mut target) = self.manage.target else { return };
        if target.kind != Kind::Basic {
            self.manage_request(build(target), cx, apply);
            return;
        }
        // One upgrade at a time; callers check this before changing anything.
        if self.manage.upgrading {
            return;
        }
        let mut generation = self.manage.generation;
        let td = self.store.td.clone();
        self.manage.upgrading = true;
        cx.spawn_in(window, async move |this, cx| {
            let upgrade = json!({"@type": "upgradeBasicGroupChatToSupergroupChat", "chat_id": target.chat_id});
            let upgraded = td.request(upgrade).await.and_then(|chat| {
                Target::upgraded(&chat).ok_or(TdError { code: 0, message: "The group couldn't be upgraded.".into() })
            });
            let new = match upgraded {
                Ok(new) => new,
                Err(error) => {
                    this.update(cx, |this, cx| {
                        if this.manage.generation == generation {
                            this.manage.upgrading = false;
                            apply(this, Err(error), cx);
                            cx.notify();
                        }
                    })
                    .ok();
                    return;
                }
            };
            let moved = this.update_in(cx, |this, window, cx| {
                (this.manage.generation == generation).then(|| this.manage_migrated(target, new, window, cx))
            });
            let Ok(Some(new_generation)) = moved else { return };
            generation = new_generation;
            target = new;
            let result = td.request(build(target)).await;
            this.update(cx, |this, cx| {
                if this.manage.generation == generation {
                    apply(this, result, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The managed basic group became the supergroup `new`: follow it, and
    /// take the conversation and the info panel along. Returns the generation
    /// that requests for the new chat belong to.
    fn manage_migrated(&mut self, old: Target, new: Target, window: &mut Window, cx: &mut Context<Self>) -> u64 {
        // Opening the new chat and its info closes the panels of the old one,
        // this one included; it is put back on the page it was on.
        let page = self.manage.page;
        let had_info = self.info.open == Some(old.chat_id);
        if self.store.open.as_ref().is_some_and(|open| open.chat_id == old.chat_id) {
            self.select_chat(new.chat_id, window, cx);
        }
        if had_info {
            self.open_info(new.chat_id, window, cx);
        }
        self.manage.page = page;
        self.adopt_upgraded(new, cx);
        self.show_notice("This group was upgraded to a supergroup", cx);
        self.manage.generation
    }

    /// Point the panel at the supergroup a basic group became and refetch.
    fn adopt_upgraded(&mut self, new: Target, cx: &mut Context<Self>) {
        let manage = &mut self.manage;
        manage.clear_fetched();
        manage.open = Some(new.chat_id);
        manage.target = Some(new);
        manage.base_title = self.store.chats.get(&new.chat_id).map(|chat| chat.title.to_string()).unwrap_or_default();
        self.load_manage(cx);
        self.load_manage_page(cx);
        cx.notify();
    }

    /// Arm a destructive action; it disarms by itself after a few seconds.
    fn arm_manage(&mut self, confirm: Confirm, cx: &mut Context<Self>) {
        self.manage.confirm_seq += 1;
        let seq = self.manage.confirm_seq;
        self.manage.confirm = Some(confirm);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.manage.confirm_seq == seq && this.manage.confirm.take().is_some() {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether a change that only supergroups have may be sent now. Always
    /// for a supergroup. A basic group has to be upgraded first, for good:
    /// that takes a confirming click, and nothing more is started while an
    /// upgrade is underway.
    fn upgrade_confirmed(&mut self, change: Upgrade, cx: &mut Context<Self>) -> bool {
        let basic = self.manage.target.is_some_and(|target| target.kind == Kind::Basic);
        let armed = self.manage.confirm == Some(Confirm::Upgrade(change));
        match model::upgrade_gate(basic, self.manage.upgrading, armed) {
            model::Gate::Go => {
                self.manage.confirm = None;
                true
            }
            model::Gate::Ask => {
                self.arm_manage(Confirm::Upgrade(change), cx);
                false
            }
            model::Gate::Ignore => false,
        }
    }

    /// True when this click is the confirming one; otherwise arms and waits.
    fn manage_confirmed(&mut self, confirm: Confirm, cx: &mut Context<Self>) -> bool {
        if self.manage.confirm.as_ref() == Some(&confirm) {
            self.manage.confirm = None;
            true
        } else {
            self.arm_manage(confirm, cx);
            false
        }
    }

    fn show_manage_page(&mut self, page: Page, cx: &mut Context<Self>) {
        let manage = &mut self.manage;
        manage.page = page;
        manage.page_seq += 1;
        manage.confirm = None;
        manage.toggled = None;
        if page == Page::Type {
            // Start from what is saved.
            let name = manage.current_username().to_string();
            manage.public = !name.is_empty();
            manage.username_state = UsernameState::Idle;
            manage.username_seq += 1;
            manage.type_error = None;
            manage.username.update(cx, |input, cx| input.set_text(name, cx));
        }
        self.load_manage_page(cx);
        cx.notify();
    }

    // -- loading ----------------------------------------------------------------

    /// Fetch what every page builds on. Called every time the panel opens.
    fn load_manage(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let manage = &mut self.manage;
        manage.chat.begin();
        manage.group.begin();
        manage.full.begin();

        self.manage_request(json!({"@type": "getChat", "chat_id": target.chat_id}), cx, |this, result, _| {
            this.manage.chat.finish(result.map(|chat| model::parse_chat(&chat)));
        });

        let basic = target.kind == Kind::Basic;
        let group = if basic {
            json!({"@type": "getBasicGroup", "basic_group_id": target.group_id})
        } else {
            json!({"@type": "getSupergroup", "supergroup_id": target.group_id})
        };
        self.manage_request(group, cx, move |this, result, _| {
            let parse = if basic { model::parse_basic_group } else { model::parse_supergroup };
            this.manage.group.finish(result.map(|group| parse(&group)));
        });

        let full = if basic {
            json!({"@type": "getBasicGroupFullInfo", "basic_group_id": target.group_id})
        } else {
            json!({"@type": "getSupergroupFullInfo", "supergroup_id": target.group_id})
        };
        self.manage_request(full, cx, |this, result, cx| {
            this.manage.full.finish(result.map(|info| model::parse_full(&info)));
            this.sync_description(cx);
        });
    }

    /// Fetch what the current page shows on top of the basics.
    fn load_manage_page(&mut self, cx: &mut Context<Self>) {
        match self.manage.page {
            Page::Links => self.load_links(cx),
            Page::Requests => self.load_join_requests(cx),
            Page::Discussion => self.load_suitable_chats(cx),
            Page::Main | Page::Type | Page::LinkEdit | Page::Permissions => {}
        }
    }

    /// Put a description that arrived into the field, unless it is being edited.
    fn sync_description(&mut self, cx: &mut Context<Self>) {
        let manage = &mut self.manage;
        let Some(description) = manage.full.data.as_ref().map(|full| full.description.clone()) else { return };
        let untouched = match &manage.base_description {
            Some(base) => manage.description.read(cx).text().as_ref() == base,
            None => true,
        };
        if untouched {
            manage.description.update(cx, |input, cx| input.set_text(description.clone(), cx));
        }
        manage.base_description = Some(description);
    }

    // -- basics -----------------------------------------------------------------

    fn typed_basics(&self, cx: &Context<Self>) -> (String, String) {
        (self.manage.title.read(cx).text().to_string(), self.manage.description.read(cx).text().to_string())
    }

    /// Whether the name or description differs from what Telegram has.
    fn basics_dirty(&self, cx: &Context<Self>) -> bool {
        let (Some(target), Some(description)) = (self.manage.target, self.manage.base_description.as_ref()) else {
            return false;
        };
        let typed = self.typed_basics(cx);
        !model::basics_requests(target.chat_id, (&self.manage.base_title, description), (&typed.0, &typed.1)).is_empty()
    }

    fn save_basics(&mut self, cx: &mut Context<Self>) {
        let manage = &self.manage;
        if manage.basics_busy || manage.page != Page::Main || !manage.abilities().info {
            return;
        }
        let (Some(target), Some(description)) = (manage.target, manage.base_description.clone()) else { return };
        let typed = self.typed_basics(cx);
        let typed = (typed.0.trim().to_string(), typed.1.trim().to_string());
        let requests = model::basics_requests(target.chat_id, (&manage.base_title, &description), (&typed.0, &typed.1));
        if requests.is_empty() {
            return;
        }
        if let Some(problem) = model::validate_basics(&typed.0, &typed.1) {
            self.manage.basics_error = Some(problem.into());
            cx.notify();
            return;
        }
        self.manage.basics_busy = true;
        self.manage.basics_error = None;
        cx.notify();

        let generation = self.manage.generation;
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
                if this.manage.generation != generation {
                    return;
                }
                let manage = &mut this.manage;
                manage.basics_busy = false;
                // Remember what went through, so a retry only resends what failed.
                for part in saved {
                    match part {
                        BasicsPart::Title => manage.base_title = typed.0.clone(),
                        BasicsPart::Description => manage.base_description = Some(typed.1.clone()),
                    }
                }
                if failures.is_empty() {
                    this.show_notice("Changes saved", cx);
                } else {
                    this.manage.basics_error = Some(failures.join(" ").into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn pick_chat_photo(&mut self, cx: &mut Context<Self>) {
        if self.manage.photo_busy {
            return;
        }
        let generation = self.manage.generation;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = paths.await {
                if let Some(path) = paths.into_iter().next() {
                    this.update(cx, |this, cx| {
                        if this.manage.generation == generation {
                            this.set_chat_photo(Some(path.to_string_lossy().to_string()), cx);
                        }
                    })
                    .ok();
                }
            }
        })
        .detach();
    }

    fn remove_chat_photo(&mut self, cx: &mut Context<Self>) {
        if !self.manage.photo_busy && self.manage_confirmed(Confirm::RemovePhoto, cx) {
            self.set_chat_photo(None, cx);
        }
    }

    fn set_chat_photo(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        self.manage.photo_busy = true;
        self.manage.basics_error = None;
        cx.notify();
        let removing = path.is_none();
        self.manage_request(model::photo_request(target.chat_id, path.as_deref()), cx, move |this, result, cx| {
            this.manage.photo_busy = false;
            match result {
                Ok(_) => this.show_notice(if removing { "Photo removed" } else { "Photo updated" }, cx),
                Err(error) => this.manage.basics_error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    // -- type -------------------------------------------------------------------

    fn choose_public(&mut self, public: bool, cx: &mut Context<Self>) {
        self.manage.public = public;
        self.manage.type_error = None;
        if public {
            self.username_changed(cx);
        }
        cx.notify();
    }

    /// The typed link changed: ask Telegram about it once typing pauses.
    fn username_changed(&mut self, cx: &mut Context<Self>) {
        let manage = &mut self.manage;
        manage.username_seq += 1;
        manage.type_error = None;
        let seq = manage.username_seq;
        let name = model::normalize_username(manage.username.read(cx).text());
        let unchanged = name.eq_ignore_ascii_case(manage.current_username());
        if unchanged || model::username_problem(&name).is_some() {
            manage.username_state = UsernameState::Idle;
            cx.notify();
            return;
        }
        manage.username_state = UsernameState::Checking;
        cx.notify();
        let Some(target) = manage.target else { return };
        // A basic group has no supergroup to check against yet.
        let chat_id = if target.kind == Kind::Basic { 0 } else { target.chat_id };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(350)).await;
            this.update(cx, |this, cx| {
                if this.manage.username_seq != seq {
                    return;
                }
                this.manage_request(model::check_username_request(chat_id, &name), cx, move |this, result, _| {
                    if this.manage.username_seq != seq {
                        return;
                    }
                    this.manage.username_state = match result {
                        Ok(answer) => UsernameState::Checked(UsernameCheck::parse(&answer)),
                        Err(error) => UsernameState::Failed(model::friendly_error(&error).into()),
                    };
                });
            })
            .ok();
        })
        .detach();
    }

    /// The link to save, if the Type page holds a change that can be saved.
    fn type_change(&self, cx: &Context<Self>) -> Option<String> {
        let manage = &self.manage;
        let current = manage.current_username();
        if !manage.public {
            return (!current.is_empty()).then(String::new);
        }
        let name = model::normalize_username(manage.username.read(cx).text());
        let available = matches!(manage.username_state, UsernameState::Checked(check) if check.is_available());
        (!name.eq_ignore_ascii_case(current) && model::username_problem(&name).is_none() && available).then_some(name)
    }

    fn save_type(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let manage = &self.manage;
        if manage.busy(Work::Type) || manage.page != Page::Type || !manage.abilities().owner {
            return;
        }
        let Some(name) = self.type_change(cx) else { return };
        if !self.upgrade_confirmed(Upgrade::Public, cx) {
            return;
        }
        self.manage.working.insert(Work::Type);
        self.manage.type_error = None;
        cx.notify();
        let public = !name.is_empty();
        self.supergroup_request(
            window,
            cx,
            move |target| model::username_request(target.group_id, &name),
            move |this, result, cx| {
                this.manage.working.remove(&Work::Type);
                match result {
                    Ok(_) => {
                        this.show_notice(if public { "Public link saved" } else { "Made private" }, cx);
                        this.reload_group(cx);
                    }
                    Err(error) => this.manage.type_error = Some(model::friendly_error(&error).into()),
                }
            },
        );
    }

    /// Fetch the group again; its public link and settings may have changed.
    fn reload_group(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        if target.kind == Kind::Basic {
            return;
        }
        let request = json!({"@type": "getSupergroup", "supergroup_id": target.group_id});
        self.manage_request(request, cx, |this, result, _| {
            if let Ok(group) = result {
                this.manage.group.data = Some(model::parse_supergroup(&group));
                this.manage.username_state = UsernameState::Idle;
            }
        });
    }

    fn reload_full(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let request = if target.kind == Kind::Basic {
            json!({"@type": "getBasicGroupFullInfo", "basic_group_id": target.group_id})
        } else {
            json!({"@type": "getSupergroupFullInfo", "supergroup_id": target.group_id})
        };
        self.manage_request(request, cx, |this, result, cx| {
            if let Ok(info) = result {
                this.manage.full.data = Some(model::parse_full(&info));
                this.sync_description(cx);
            }
        });
    }

    // -- switches ---------------------------------------------------------------

    fn manage_toggle_value(&self, toggle: Toggle) -> Option<bool> {
        let manage = &self.manage;
        Some(match toggle {
            Toggle::Protect => manage.chat.data.as_ref()?.protected,
            Toggle::Sign => manage.group.data.as_ref()?.sign_messages,
            Toggle::ShowSender => manage.group.data.as_ref()?.show_sender,
            Toggle::AntiSpam => manage.full.data.as_ref()?.anti_spam,
            Toggle::HideMembers => manage.full.data.as_ref()?.hidden_members,
            Toggle::Permission(ix) => {
                model::permission(&manage.chat.data.as_ref()?.permissions, model::PERMISSIONS.get(ix)?.0)
            }
            Toggle::LinkApproval => manage.link_draft.as_ref()?.approval,
            Toggle::Reactions => model::parse_reactions(&manage.chat.data.as_ref()?.reactions) != model::Reactions::None,
        })
    }

    fn set_manage_toggle(&mut self, toggle: Toggle, value: bool) {
        let manage = &mut self.manage;
        match toggle {
            Toggle::Protect => {
                if let Some(chat) = manage.chat.data.as_mut() {
                    chat.protected = value;
                }
            }
            Toggle::Sign => {
                if let Some(group) = manage.group.data.as_mut() {
                    group.sign_messages = value;
                    group.show_sender &= value;
                }
            }
            Toggle::ShowSender => {
                if let Some(group) = manage.group.data.as_mut() {
                    group.show_sender = value;
                }
            }
            Toggle::AntiSpam => {
                if let Some(full) = manage.full.data.as_mut() {
                    full.anti_spam = value;
                }
            }
            Toggle::HideMembers => {
                if let Some(full) = manage.full.data.as_mut() {
                    full.hidden_members = value;
                }
            }
            Toggle::Permission(ix) => {
                if let (Some(chat), Some((key, _))) = (manage.chat.data.as_mut(), model::PERMISSIONS.get(ix)) {
                    chat.permissions = model::with_permission(&chat.permissions, key, value);
                }
            }
            Toggle::LinkApproval => {
                if let Some(draft) = manage.link_draft.as_mut() {
                    draft.approval = value;
                }
            }
            Toggle::Reactions => {}
        }
    }

    /// Flip a switch: show the new value at once, and put it back if Telegram refuses.
    fn flip_manage(&mut self, toggle: Toggle, window: &mut Window, cx: &mut Context<Self>) {
        if toggle == Toggle::Reactions {
            return;
        }
        let Some(before) = self.manage_toggle_value(toggle) else { return };
        let value = !before;
        if matches!(toggle, Toggle::AntiSpam | Toggle::HideMembers) && !self.upgrade_confirmed(Upgrade::Switch(toggle), cx) {
            return;
        }
        // Signing decides whether author profiles can be shown; remember both.
        let show_sender = self.manage.group.data.as_ref().is_some_and(|group| group.show_sender);
        self.manage.toggle_seq += 1;
        self.manage.toggled = Some((toggle, self.manage.toggle_seq));
        self.set_manage_toggle(toggle, value);
        cx.notify();

        let permissions = self.manage.chat.data.as_ref().map(|chat| chat.permissions.clone()).unwrap_or(Value::Null);
        let build = move |target: Target| match toggle {
            Toggle::Protect => {
                json!({"@type": "toggleChatHasProtectedContent", "chat_id": target.chat_id, "has_protected_content": value})
            }
            Toggle::Sign => json!({
                "@type": "toggleSupergroupSignMessages", "supergroup_id": target.group_id,
                "sign_messages": value, "show_message_sender": value && show_sender,
            }),
            Toggle::ShowSender => json!({
                "@type": "toggleSupergroupSignMessages", "supergroup_id": target.group_id,
                "sign_messages": true, "show_message_sender": value,
            }),
            Toggle::AntiSpam => json!({
                "@type": "toggleSupergroupHasAggressiveAntiSpamEnabled", "supergroup_id": target.group_id,
                "has_aggressive_anti_spam_enabled": value,
            }),
            Toggle::HideMembers => json!({
                "@type": "toggleSupergroupHasHiddenMembers", "supergroup_id": target.group_id,
                "has_hidden_members": value,
            }),
            Toggle::Permission(_) => model::permissions_request(target.chat_id, &permissions),
            Toggle::LinkApproval | Toggle::Reactions => Value::Null,
        };
        let apply = move |this: &mut Self, result: Result<Value, TdError>, cx: &mut Context<Self>| {
            if let Err(error) = result {
                // Put the switch back, unless it has been changed again since.
                if this.manage_toggle_value(toggle) == Some(value) {
                    this.set_manage_toggle(toggle, before);
                    if toggle == Toggle::Sign {
                        this.set_manage_toggle(Toggle::ShowSender, show_sender);
                    }
                    this.manage.toggled = None;
                }
                this.show_notice(model::friendly_error(&error), cx);
            }
        };
        let Some(target) = self.manage.target else { return };
        match toggle {
            Toggle::LinkApproval => {}
            // Only supergroups have these; a basic group is upgraded first.
            Toggle::AntiSpam | Toggle::HideMembers => self.supergroup_request(window, cx, build, apply),
            _ => self.manage_request(build(target), cx, apply),
        }
    }

    // -- choices ----------------------------------------------------------------

    fn set_slow_mode(&mut self, seconds: i32, window: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = self.manage.full.data.as_ref().map(|full| full.slow_mode) else { return };
        if before == seconds || self.manage.busy(Work::SlowMode) || !self.upgrade_confirmed(Upgrade::SlowMode(seconds), cx) {
            return;
        }
        self.manage.working.insert(Work::SlowMode);
        if let Some(full) = self.manage.full.data.as_mut() {
            full.slow_mode = seconds;
        }
        cx.notify();
        self.supergroup_request(
            window,
            cx,
            move |target| model::slow_mode_request(target.chat_id, seconds),
            move |this, result, cx| {
                this.manage.working.remove(&Work::SlowMode);
                match result {
                    Ok(_) => {
                        if let Some(full) = this.manage.full.data.as_mut() {
                            full.slow_mode = seconds;
                        }
                    }
                    Err(error) => {
                        if let Some(full) = this.manage.full.data.as_mut() {
                            full.slow_mode = before;
                        }
                        this.show_notice(model::friendly_error(&error), cx);
                    }
                }
            },
        );
    }

    fn set_history_visible(&mut self, visible: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(before) = self.manage.full.data.as_ref().map(|full| full.all_history) else { return };
        if before == visible || self.manage.busy(Work::History) || !self.upgrade_confirmed(Upgrade::History(visible), cx) {
            return;
        }
        self.manage.working.insert(Work::History);
        if let Some(full) = self.manage.full.data.as_mut() {
            full.all_history = visible;
        }
        cx.notify();
        self.supergroup_request(
            window,
            cx,
            move |target| {
                json!({
                    "@type": "toggleSupergroupIsAllHistoryAvailable", "supergroup_id": target.group_id,
                    "is_all_history_available": visible,
                })
            },
            move |this, result, cx| {
                this.manage.working.remove(&Work::History);
                match result {
                    Ok(_) => {
                        if let Some(full) = this.manage.full.data.as_mut() {
                            full.all_history = visible;
                        }
                    }
                    Err(error) => {
                        if let Some(full) = this.manage.full.data.as_mut() {
                            full.all_history = before;
                        }
                        this.show_notice(model::friendly_error(&error), cx);
                    }
                }
            },
        );
    }

    fn set_auto_delete(&mut self, seconds: i32, cx: &mut Context<Self>) {
        let (Some(target), Some(before)) = (self.manage.target, self.manage.chat.data.as_ref().map(|c| c.auto_delete)) else {
            return;
        };
        if before == seconds || self.manage.busy(Work::AutoDelete) {
            return;
        }
        self.manage.working.insert(Work::AutoDelete);
        if let Some(chat) = self.manage.chat.data.as_mut() {
            chat.auto_delete = seconds;
        }
        cx.notify();
        self.manage_request(model::auto_delete_request(target.chat_id, seconds), cx, move |this, result, cx| {
            this.manage.working.remove(&Work::AutoDelete);
            if let Err(error) = result {
                if let Some(chat) = this.manage.chat.data.as_mut() {
                    chat.auto_delete = before;
                }
                this.show_notice(model::friendly_error(&error), cx);
            }
        });
    }

    fn set_reactions(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let (Some(target), Some(before)) = (self.manage.target, self.manage.chat.data.as_ref().map(|c| c.reactions.clone()))
        else {
            return;
        };
        if self.manage.busy(Work::Reactions) {
            return;
        }
        let request = model::reactions_request(target.chat_id, target.is_channel(), enabled, &before);
        self.manage.working.insert(Work::Reactions);
        if let Some(chat) = self.manage.chat.data.as_mut() {
            chat.reactions = request["available_reactions"].clone();
        }
        cx.notify();
        self.manage_request(request, cx, move |this, result, cx| {
            this.manage.working.remove(&Work::Reactions);
            if let Err(error) = result {
                if let Some(chat) = this.manage.chat.data.as_mut() {
                    chat.reactions = before;
                }
                this.show_notice(model::friendly_error(&error), cx);
            }
        });
    }

    // -- invite links -----------------------------------------------------------

    fn load_links(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let me = self.store.me;
        self.manage.links.begin();
        self.manage.revoked.begin();
        self.manage_request(model::links_request(target.chat_id, me, false), cx, |this, result, _| {
            // The primary link has its own card.
            this.manage.links.finish(result.map(|answer| {
                model::parse_links(&answer).into_iter().filter(|link| !link.primary).collect()
            }));
        });
        self.manage_request(model::links_request(target.chat_id, me, true), cx, |this, result, _| {
            this.manage.revoked.finish(result.map(|answer| model::parse_links(&answer)));
        });
        self.reload_full(cx);
    }

    /// Replace the primary link (after a confirming click when one exists).
    fn reset_primary_link(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let exists = self.manage.full.data.as_ref().is_some_and(|full| full.primary_link.is_some());
        if self.manage.busy(Work::ResetLink) || (exists && !self.manage_confirmed(Confirm::ResetLink, cx)) {
            return;
        }
        self.manage.working.insert(Work::ResetLink);
        cx.notify();
        let request = json!({"@type": "replacePrimaryChatInviteLink", "chat_id": target.chat_id});
        self.manage_request(request, cx, move |this, result, cx| {
            this.manage.working.remove(&Work::ResetLink);
            match result {
                Ok(link) => {
                    if let Some(full) = this.manage.full.data.as_mut() {
                        full.primary_link = Some(model::parse_link(&link));
                    }
                    this.show_notice(if exists { "The old link no longer works" } else { "Invite link created" }, cx);
                    if exists {
                        this.load_links(cx);
                    }
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    fn copy_link(&mut self, link: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(link.to_string()));
        self.show_notice("Link copied", cx);
    }

    /// "Share": an invitation ready to paste anywhere.
    fn share_link(&mut self, link: &str, cx: &mut Context<Self>) {
        let title = self.manage.target.and_then(|t| self.store.chats.get(&t.chat_id)).map(|c| c.title.to_string());
        let text = model::invitation_text(title.as_deref().unwrap_or("us"), link);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.show_notice("Invitation copied; paste it anywhere", cx);
    }

    fn edit_link(&mut self, existing: Option<InviteLink>, cx: &mut Context<Self>) {
        let manage = &mut self.manage;
        let name = existing.as_ref().map(|link| link.name.clone()).unwrap_or_default();
        let limit = existing.as_ref().filter(|link| link.limit > 0).map(|link| link.limit.to_string()).unwrap_or_default();
        manage.link_name.update(cx, |input, cx| input.set_text(name, cx));
        manage.link_limit.update(cx, |input, cx| input.set_text(limit, cx));
        manage.link_draft = Some(LinkDraft {
            expiry: existing.as_ref().map(Expiry::of).unwrap_or(Expiry::Never),
            approval: existing.as_ref().is_some_and(|link| link.approval),
            existing,
        });
        manage.link_error = None;
        manage.link_busy = false;
        self.show_manage_page(Page::LinkEdit, cx);
    }

    fn set_link_expiry(&mut self, expiry: Expiry, cx: &mut Context<Self>) {
        if let Some(draft) = self.manage.link_draft.as_mut() {
            draft.expiry = expiry;
            cx.notify();
        }
    }

    fn save_link(&mut self, cx: &mut Context<Self>) {
        let manage = &self.manage;
        if manage.link_busy || manage.page != Page::LinkEdit {
            return;
        }
        let (Some(target), Some(draft)) = (manage.target, manage.link_draft.as_ref()) else { return };
        let limit = match model::parse_member_limit(manage.link_limit.read(cx).text()) {
            Ok(limit) => limit,
            Err(problem) => {
                self.manage.link_error = Some(problem.into());
                cx.notify();
                return;
            }
        };
        let editing = draft.existing.is_some();
        let request = model::link_request(
            target.chat_id,
            draft.existing.as_ref().map(|link| link.link.as_str()),
            manage.link_name.read(cx).text(),
            draft.expiry.date(util::now()),
            limit,
            draft.approval,
        );
        self.manage.link_busy = true;
        self.manage.link_error = None;
        cx.notify();
        self.manage_request(request, cx, move |this, result, cx| {
            this.manage.link_busy = false;
            match result {
                Ok(_) => {
                    this.show_notice(if editing { "Link updated" } else { "Link created" }, cx);
                    this.manage.link_draft = None;
                    this.show_manage_page(Page::Links, cx);
                }
                Err(error) => this.manage.link_error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    /// One of the link list's requests: confirm, send, then refetch the lists.
    fn link_action(&mut self, confirm: Confirm, request: Value, done: &'static str, cx: &mut Context<Self>) {
        if self.manage.busy(Work::Links) || !self.manage_confirmed(confirm, cx) {
            return;
        }
        self.manage.working.insert(Work::Links);
        cx.notify();
        self.manage_request(request, cx, move |this, result, cx| {
            this.manage.working.remove(&Work::Links);
            match result {
                Ok(_) => this.show_notice(done, cx),
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
            this.load_links(cx);
        });
    }

    fn revoke_link(&mut self, link: String, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let request = json!({"@type": "revokeChatInviteLink", "chat_id": target.chat_id, "invite_link": link});
        self.link_action(Confirm::Revoke(link), request, "Link revoked", cx);
    }

    fn delete_revoked_link(&mut self, link: String, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let request = json!({"@type": "deleteRevokedChatInviteLink", "chat_id": target.chat_id, "invite_link": link});
        self.link_action(Confirm::DeleteLink(link), request, "Link deleted", cx);
    }

    fn delete_all_revoked_links(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let request = json!({
            "@type": "deleteAllRevokedChatInviteLinks", "chat_id": target.chat_id, "creator_user_id": self.store.me,
        });
        self.link_action(Confirm::DeleteRevoked, request, "Revoked links deleted", cx);
    }

    // -- join requests ----------------------------------------------------------

    fn load_join_requests(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        self.manage.requests.begin();
        self.manage_request(model::join_requests_request(target.chat_id), cx, |this, result, _| {
            this.manage.requests.finish(result.map(|answer| model::parse_join_requests(&answer)));
            let count = this.manage.requests.data.as_ref().map(Vec::len);
            if let (Some(chat), Some(count), None) = (this.manage.chat.data.as_mut(), count, &this.manage.requests.error) {
                chat.pending_requests = count as i32;
            }
        });
    }

    fn process_join_request(&mut self, user_id: i64, approve: bool, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        if self.manage.busy(Work::Requests) || !self.manage.processing.insert(user_id) {
            return;
        }
        cx.notify();
        let request = json!({
            "@type": "processChatJoinRequest", "chat_id": target.chat_id, "user_id": user_id, "approve": approve,
        });
        self.manage_request(request, cx, move |this, result, cx| {
            let manage = &mut this.manage;
            manage.processing.remove(&user_id);
            match result {
                Ok(_) => {
                    if let Some(requests) = manage.requests.data.as_mut() {
                        requests.retain(|request| request.user_id != user_id);
                    }
                    if let Some(chat) = manage.chat.data.as_mut() {
                        chat.pending_requests = (chat.pending_requests - 1).max(0);
                    }
                }
                Err(error) => {
                    this.show_notice(model::friendly_error(&error), cx);
                    this.load_join_requests(cx);
                }
            }
        });
    }

    fn process_all_join_requests(&mut self, approve: bool, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        let confirm = if approve { Confirm::ApproveAll } else { Confirm::DeclineAll };
        if self.manage.busy(Work::Requests) || !self.manage.processing.is_empty() || !self.manage_confirmed(confirm, cx) {
            return;
        }
        self.manage.working.insert(Work::Requests);
        cx.notify();
        let request = json!({
            "@type": "processChatJoinRequests", "chat_id": target.chat_id, "invite_link": "", "approve": approve,
        });
        self.manage_request(request, cx, move |this, result, cx| {
            this.manage.working.remove(&Work::Requests);
            match result {
                Ok(_) => this.show_notice(if approve { "Everyone was approved" } else { "All requests declined" }, cx),
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
            this.load_join_requests(cx);
        });
    }

    // -- discussion group -------------------------------------------------------

    fn load_suitable_chats(&mut self, cx: &mut Context<Self>) {
        self.manage.suitable.begin();
        self.manage_request(json!({"@type": "getSuitableDiscussionChats"}), cx, |this, result, _| {
            this.manage.suitable.finish(result.map(|answer| {
                answer["chat_ids"].as_array().map(|ids| ids.iter().map(model::int).collect()).unwrap_or_default()
            }));
        });
        self.reload_full(cx);
    }

    /// Link `group_chat` as the channel's discussion group, or unlink with `None`.
    fn set_discussion_group(&mut self, group_chat: Option<i64>, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        if self.manage.busy(Work::Discussion) || (group_chat.is_none() && !self.manage_confirmed(Confirm::Unlink, cx)) {
            return;
        }
        let candidate = group_chat.and_then(|id| self.store.chats.get(&id)).and_then(|chat| Target::new(chat.id, chat.kind));
        // Linking a basic group upgrades it for good: ask first.
        if let Some(group) = candidate.filter(|group| group.kind == Kind::Basic) {
            if !self.manage_confirmed(Confirm::Upgrade(Upgrade::Discussion(group.chat_id)), cx) {
                return;
            }
        }
        self.manage.working.insert(Work::Discussion);
        cx.notify();

        let generation = self.manage.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let work = async {
                let mut discussion_chat_id = 0;
                if let Some(mut group) = candidate {
                    // A basic group has to become a supergroup, and the linked
                    // group must show its history to people who join.
                    if group.kind == Kind::Basic {
                        let upgrade = json!({"@type": "upgradeBasicGroupChatToSupergroupChat", "chat_id": group.chat_id});
                        let chat = td.request(upgrade).await?;
                        group = Target::upgraded(&chat)
                            .ok_or(TdError { code: 0, message: "The group couldn't be upgraded.".into() })?;
                    }
                    td.request(json!({
                        "@type": "toggleSupergroupIsAllHistoryAvailable", "supergroup_id": group.group_id,
                        "is_all_history_available": true,
                    }))
                    .await
                    .map_err(|error| TdError {
                        code: error.code,
                        message: format!(
                            "The group's history couldn't be made visible to new members, so it wasn't linked. {}",
                            model::friendly_error(&error)
                        ),
                    })?;
                    discussion_chat_id = group.chat_id;
                } else if let Some(chat_id) = group_chat {
                    discussion_chat_id = chat_id;
                }
                td.request(json!({
                    "@type": "setChatDiscussionGroup", "chat_id": target.chat_id, "discussion_chat_id": discussion_chat_id,
                }))
                .await
            };
            let result: Result<Value, TdError> = work.await;
            this.update(cx, |this, cx| {
                if this.manage.generation != generation {
                    return;
                }
                this.manage.working.remove(&Work::Discussion);
                match result {
                    Ok(_) => {
                        this.show_notice(if group_chat.is_some() { "Discussion group linked" } else { "Discussion group unlinked" }, cx);
                        this.load_suitable_chats(cx);
                        this.reload_group(cx);
                    }
                    Err(error) => this.show_notice(model::friendly_error(&error), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- danger zone ------------------------------------------------------------

    fn leave_managed_chat(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        if self.manage.busy(Work::Danger) || !self.manage_confirmed(Confirm::Leave, cx) {
            return;
        }
        self.manage.working.insert(Work::Danger);
        cx.notify();
        let generation = self.manage.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut result = td.request(json!({"@type": "leaveChat", "chat_id": target.chat_id})).await;
            // A basic group stays in the chat list after leaving; take it out.
            if result.is_ok() && target.kind == Kind::Basic {
                result = td
                    .request(json!({
                        "@type": "deleteChatHistory", "chat_id": target.chat_id,
                        "remove_from_chat_list": true, "revoke": false,
                    }))
                    .await;
            }
            this.update(cx, |this, cx| this.left_managed_chat(generation, target, result, "left", cx)).ok();
        })
        .detach();
    }

    fn delete_managed_chat(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.manage.target else { return };
        if self.manage.busy(Work::Danger) || !self.manage_confirmed(Confirm::Delete, cx) {
            return;
        }
        self.manage.working.insert(Work::Danger);
        cx.notify();
        let generation = self.manage.generation;
        let response = self.store.td.request(json!({"@type": "deleteChat", "chat_id": target.chat_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| this.left_managed_chat(generation, target, result, "deleted", cx)).ok();
        })
        .detach();
    }

    /// The chat is gone for this account: close its panels and conversation.
    fn left_managed_chat(
        &mut self,
        generation: u64,
        target: Target,
        result: Result<Value, TdError>,
        verb: &'static str,
        cx: &mut Context<Self>,
    ) {
        // The panel may have moved on to something else meanwhile; what
        // happened to the chat still has to show.
        let current = self.manage.generation == generation;
        if current {
            self.manage.working.remove(&Work::Danger);
        }
        match result {
            Ok(_) => {
                if current || self.manage.open == Some(target.chat_id) {
                    self.close_manage_fully(cx);
                }
                if self.info.open == Some(target.chat_id) {
                    self.close_info(cx);
                }
                if self.store.open.as_ref().is_some_and(|open| open.chat_id == target.chat_id) {
                    self.close_chat(cx);
                }
                self.show_notice(format!("You {verb} the {}", target.noun()), cx);
            }
            Err(error) => self.show_notice(model::friendly_error(&error), cx),
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::model;
    use serde_json::{Value, json};

    /// Every request this feature sends, addressed to the demo's chats.
    fn requests() -> Vec<Value> {
        let (group, channel, basic, me) = (20, 30, 50, 1);
        let supergroup = |kind: &str, field: &str, value: bool| {
            json!({"@type": kind, "supergroup_id": group, field: value})
        };
        let mut out = vec![
            json!({"@type": "getChat", "chat_id": group}),
            json!({"@type": "getChat", "chat_id": channel}),
            json!({"@type": "getChat", "chat_id": basic}),
            json!({"@type": "getSupergroup", "supergroup_id": group}),
            json!({"@type": "getSupergroup", "supergroup_id": channel}),
            json!({"@type": "getBasicGroup", "basic_group_id": basic}),
            json!({"@type": "getSupergroupFullInfo", "supergroup_id": group}),
            json!({"@type": "getSupergroupFullInfo", "supergroup_id": channel}),
            json!({"@type": "getBasicGroupFullInfo", "basic_group_id": basic}),
            model::photo_request(group, Some("/tmp/photo.png")),
            model::photo_request(group, None),
            model::check_username_request(group, "rustmacdevs"),
            model::check_username_request(0, "family_chat"),
            model::username_request(group, "rustmacdevs"),
            model::username_request(group, ""),
            json!({"@type": "toggleChatHasProtectedContent", "chat_id": group, "has_protected_content": true}),
            json!({"@type": "replacePrimaryChatInviteLink", "chat_id": group}),
            model::links_request(group, me, false),
            model::links_request(group, me, true),
            model::join_requests_request(group),
            json!({"@type": "processChatJoinRequest", "chat_id": group, "user_id": 9, "approve": true}),
            json!({"@type": "processChatJoinRequests", "chat_id": group, "invite_link": "", "approve": false}),
            model::permissions_request(group, &model::with_permission(&Value::Null, "can_send_polls", false)),
            model::slow_mode_request(group, 30),
            supergroup("toggleSupergroupIsAllHistoryAvailable", "is_all_history_available", true),
            model::auto_delete_request(group, 86_400),
            supergroup("toggleSupergroupHasAggressiveAntiSpamEnabled", "has_aggressive_anti_spam_enabled", true),
            supergroup("toggleSupergroupHasHiddenMembers", "has_hidden_members", true),
            json!({"@type": "toggleSupergroupSignMessages", "supergroup_id": channel, "sign_messages": true, "show_message_sender": true}),
            json!({"@type": "getSuitableDiscussionChats"}),
            json!({"@type": "setChatDiscussionGroup", "chat_id": channel, "discussion_chat_id": group}),
            json!({"@type": "setChatDiscussionGroup", "chat_id": channel, "discussion_chat_id": 0}),
            model::reactions_request(group, false, true, &Value::Null),
            model::reactions_request(channel, true, false, &Value::Null),
            json!({"@type": "upgradeBasicGroupChatToSupergroupChat", "chat_id": basic}),
            json!({"@type": "leaveChat", "chat_id": channel}),
            json!({"@type": "deleteChatHistory", "chat_id": basic, "remove_from_chat_list": true, "revoke": false}),
            json!({"@type": "deleteChat", "chat_id": group}),
        ];
        out.extend(model::basics_requests(group, ("a", "b"), ("Rust Mac Developers", "A new description")).into_iter().map(|(_, r)| r));
        out
    }

    #[test]
    fn every_request_has_a_demo_answer() {
        for request in requests() {
            let (answer, _) = crate::demo_ext::handle(&request)
                .unwrap_or_else(|| panic!("no demo answer for {}", request["@type"]));
            assert_ne!(answer["@type"], "error", "{request} was refused: {answer}");
            assert!(answer["@type"].is_string(), "{request} got an untyped answer");
        }
    }

    #[test]
    fn demo_invite_links_round_trip() {
        let chat = 30;
        let created = crate::demo_ext::handle(&model::link_request(chat, None, "Newsletter", 0, 25, false)).unwrap().0;
        let link = model::parse_link(&created);
        assert_eq!((link.name.as_str(), link.limit, link.revoked), ("Newsletter", 25, false));

        let edited = crate::demo_ext::handle(&model::link_request(chat, Some(&link.link), "Readers", 0, 0, true)).unwrap().0;
        let edited = model::parse_link(&edited);
        assert_eq!((edited.link.as_str(), edited.name.as_str(), edited.approval), (link.link.as_str(), "Readers", true));

        let listed = |revoked: bool| {
            model::parse_links(&crate::demo_ext::handle(&model::links_request(chat, 1, revoked)).unwrap().0)
        };
        assert!(listed(false).iter().any(|l| l.link == link.link));
        let revoke = json!({"@type": "revokeChatInviteLink", "chat_id": chat, "invite_link": link.link});
        crate::demo_ext::handle(&revoke).unwrap();
        assert!(!listed(false).iter().any(|l| l.link == link.link));
        assert!(listed(true).iter().any(|l| l.link == link.link && l.revoked));

        let delete = json!({"@type": "deleteRevokedChatInviteLink", "chat_id": chat, "invite_link": link.link});
        crate::demo_ext::handle(&delete).unwrap();
        assert!(!listed(true).iter().any(|l| l.link == link.link));
        let clear = json!({"@type": "deleteAllRevokedChatInviteLinks", "chat_id": chat, "creator_user_id": 1});
        assert_eq!(crate::demo_ext::handle(&clear).unwrap().0["@type"], "ok");
        assert!(listed(true).is_empty());
    }

    #[test]
    fn demo_reports_the_owner_and_username_checks() {
        let group = crate::demo_ext::handle(&json!({"@type": "getSupergroup", "supergroup_id": 30})).unwrap().0;
        assert_eq!(model::parse_supergroup(&group).role, model::Role::Owner);
        let check = |name: &str| {
            model::UsernameCheck::parse(&crate::demo_ext::handle(&model::check_username_request(30, name)).unwrap().0)
        };
        assert_eq!(check("lattice_news"), model::UsernameCheck::Available);
        assert_eq!(check("taken"), model::UsernameCheck::Occupied);
        assert_eq!(check("ab"), model::UsernameCheck::Invalid);
    }
}
