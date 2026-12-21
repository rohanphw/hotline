//! Info panel for a chat: the person, group or channel, and its members.
//!
//! This file holds the state and the actions; `view` draws it and `model`
//! holds the pure logic (statuses, rights, what is allowed, request building).

mod gallery;
mod model;
mod view;

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use gpui::{ClipboardItem, Context, Entity, Focusable, SharedString, Subscription, UniformListScrollHandle, Window, prelude::*};
use serde_json::Value;

use self::model::{Filter, GroupKind, Member, MemberId, Perms, Rights, Role};
use super::Hotline;
use crate::{
    input::{InputEvent, TextInput},
    store::{ChatKind, Status},
    td::TdError,
    theme, util,
    ui::calendar::Calendar,
};

/// Members fetched per request.
const PAGE: usize = 50;
/// Members kept in memory for one list; beyond this, search narrows it down.
const MAX_MEMBERS: usize = 5000;
/// Screens kept for the back button.
const MAX_DEPTH: usize = 12;
/// Members shown on a group's first page before "See all".
const PREVIEW: usize = 6;
/// Longest tag (custom title) Telegram accepts.
const TAG_LIMIT: usize = 16;

/// One step of navigation inside the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    /// A group or channel.
    Chat(i64),
    /// A person: their private chat if there is one, and the group they were
    /// opened from, whose member actions are offered.
    User { user_id: i64, chat: Option<i64>, via: Option<i64> },
    Members(i64),
    Add(i64),
    Promote { chat_id: i64, user_id: i64 },
    Restrict { chat_id: i64, user_id: i64 },
    /// Photos, videos, files, links, music and voice from one chat.
    Gallery(i64),
}

/// A destructive action waiting for its second click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Confirm {
    Leave,
    DeleteChat,
    Block,
    DeleteContact,
    Remove,
    Ban,
    Demote,
    Unban(MemberId),
}

/// Something done to a member of a group from their profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MemberAction {
    Remove,
    Ban,
    Unban,
    Unrestrict,
    Demote,
}

struct Profile {
    user_id: i64,
    chat_id: Option<i64>,
    via: Option<i64>,
    token: u64,
    bio: SharedString,
    /// Blocked according to the full profile and according to the chat.
    blocked_full: bool,
    blocked_chat: bool,
    loading: bool,
    error: Option<SharedString>,
    common: Vec<i64>,
    common_loading: bool,
    /// Their membership in the `via` group.
    membership: Option<Member>,
    membership_loading: bool,
    membership_error: Option<SharedString>,
    busy: bool,
}

impl Profile {
    fn blocked(&self) -> bool {
        self.blocked_full || self.blocked_chat
    }
}

struct Group {
    chat_id: i64,
    kind: GroupKind,
    /// Basic group id or supergroup id, as the group requests want it.
    raw_id: i64,
    token: u64,
    /// The signed-in user's status; `None` until Telegram answered.
    role: Option<Role>,
    username: SharedString,
    is_forum: bool,
    description: SharedString,
    invite_link: SharedString,
    can_get_members: bool,
    admin_count: i32,
    /// What plain members may do.
    defaults: Perms,
    /// Whether `defaults` is Telegram's answer rather than a placeholder.
    defaults_loaded: bool,
    loading: bool,
    loaded: bool,
    error: Option<SharedString>,
    /// Everyone in a basic group (it arrives whole with the full info).
    basic_members: Vec<Member>,
    leaving: bool,
}

struct Members {
    token: u64,
    filter: Filter,
    query: String,
    items: Vec<Member>,
    /// Indexes into `items` when the list is narrowed on this side.
    view: Option<Vec<usize>>,
    total: i32,
    loading: bool,
    done: bool,
    error: Option<SharedString>,
}

impl Members {
    fn new() -> Members {
        Members {
            token: 0,
            filter: Filter::Recent,
            query: String::new(),
            items: Vec::new(),
            view: None,
            total: 0,
            loading: false,
            done: false,
            error: None,
        }
    }

    fn len(&self) -> usize {
        self.view.as_ref().map_or(self.items.len(), Vec::len)
    }

    fn get(&self, ix: usize) -> Option<&Member> {
        match &self.view {
            Some(view) => self.items.get(*view.get(ix)?),
            None => self.items.get(ix),
        }
    }
}

#[derive(Default)]
struct Picker {
    token: u64,
    contacts: Vec<i64>,
    /// Search results; `None` shows the contacts.
    results: Option<Vec<i64>>,
    selected: Vec<i64>,
    loading: bool,
    busy: bool,
    error: Option<SharedString>,
}

struct RightsEdit {
    /// What the member holds now (nothing for a new administrator).
    current: Rights,
    chosen: Rights,
    offered: Vec<usize>,
    was_admin: bool,
    can_tag: bool,
    tag: String,
    busy: bool,
    error: Option<SharedString>,
}

struct RestrictEdit {
    perms: Perms,
    /// Index into `model::UNTIL`.
    until: usize,
    in_chat: bool,
    was_restricted: bool,
    busy: bool,
    error: Option<SharedString>,
}

pub struct State {
    /// Chat whose info panel is showing.
    pub open: Option<i64>,
    root: i64,
    stack: Vec<Screen>,
    /// Bumped when the account changes so late answers are dropped.
    generation: u64,
    /// Bumped on every navigation; keys the entrance animation.
    epoch: u64,
    /// Source of tokens that tie an answer to the load that asked for it.
    seq: u64,

    profile: Option<Profile>,
    group: Option<Group>,
    members: Members,
    picker: Picker,
    rights_edit: Option<RightsEdit>,
    restrict_edit: Option<RestrictEdit>,
    gallery: Option<gallery::Session>,
    gallery_calendar: Calendar,
    gallery_calendar_open: bool,

    /// Users known to be contacts (from `updateUser`).
    contacts: HashSet<i64>,
    /// Online member counts of chats opened recently.
    online: HashMap<i64, i32>,

    confirm: Option<Confirm>,
    confirm_seq: u64,
    /// The switch flipped last, so only its knob slides.
    toggled: Option<(usize, u64)>,
    toggle_seq: u64,
    search_seq: u64,

    member_search: Entity<TextInput>,
    picker_search: Entity<TextInput>,
    tag_input: Entity<TextInput>,
    members_scroll: UniformListScrollHandle,
    gallery_scroll: UniformListScrollHandle,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let member_search = cx.new(|cx| TextInput::new(cx, "Search"));
        let picker_search = cx.new(|cx| TextInput::new(cx, "Search people"));
        let tag_input = cx.new(|cx| TextInput::new(cx, "Custom title"));
    let mut gallery_calendar = Calendar::default();
    gallery_calendar.id = "gallery".into();

        let subscriptions = vec![
            cx.subscribe_in(&member_search, window, |this, input, event, _, cx| match event {
                InputEvent::Changed => this.member_query_changed(cx),
                InputEvent::Escape => {
                    if input.read(cx).is_empty() {
                        this.info_back(cx);
                    } else {
                        input.update(cx, |input, cx| input.clear(cx));
                        this.member_query_changed(cx);
                    }
                }
                InputEvent::Submit | InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&picker_search, window, |this, input, event, _, cx| match event {
                InputEvent::Changed => this.picker_query_changed(cx),
                InputEvent::Escape => {
                    if input.read(cx).is_empty() {
                        this.info_back(cx);
                    } else {
                        input.update(cx, |input, cx| input.clear(cx));
                        this.picker_query_changed(cx);
                    }
                }
                InputEvent::Submit => this.add_selected(cx),
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&tag_input, window, |this, _, event, _, cx| match event {
                InputEvent::Changed => {
                    if let Some(edit) = this.info.rights_edit.as_mut() {
                        edit.error = None;
                    }
                    cx.notify();
                }
                InputEvent::Submit => this.save_rights(cx),
                InputEvent::Escape => this.info_back(cx),
                InputEvent::UpWhenEmpty => {}
            }),
        ];

        State {
            open: None,
            root: 0,
            stack: Vec::new(),
            generation: 0,
            epoch: 0,
            seq: 0,
            profile: None,
            group: None,
            members: Members::new(),
            picker: Picker::default(),
            rights_edit: None,
            restrict_edit: None,
            gallery: None,
            gallery_calendar,
            gallery_calendar_open: false,
            contacts: HashSet::new(),
            online: HashMap::new(),
            confirm: None,
            confirm_seq: 0,
            toggled: None,
            toggle_seq: 0,
            search_seq: 0,
            member_search,
            picker_search,
            tag_input,
            members_scroll: UniformListScrollHandle::new(),
            gallery_scroll: UniformListScrollHandle::new(),
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.generation += 1;
        self.contacts.clear();
        self.online.clear();
        self.clear();
    }

    /// Drop what was fetched for the panel that just closed.
    fn clear(&mut self) {
        self.open = None;
        self.root = 0;
        self.stack.clear();
        self.profile = None;
        self.group = None;
        self.members = Members::new();
        self.picker = Picker::default();
        self.rights_edit = None;
        self.restrict_edit = None;
        self.gallery = None;
        self.gallery_calendar_open = false;
        self.gallery_calendar.selected = None;
        self.confirm = None;
        self.toggled = None;
    }

    fn token(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// The profile a load with this token asked about, if still on screen.
    fn profile_for(&mut self, token: u64) -> Option<&mut Profile> {
        self.profile.as_mut().filter(|p| p.token == token)
    }

    fn group_for(&mut self, token: u64) -> Option<&mut Group> {
        self.group.as_mut().filter(|g| g.token == token)
    }

    fn screen(&self) -> Option<Screen> {
        self.stack.last().copied()
    }

    /// The chat the panel is about right now, for the shell.
    fn sync_open(&mut self) {
        let chat = self.stack.iter().rev().find_map(|screen| match *screen {
            Screen::Chat(id) | Screen::Members(id) | Screen::Add(id) => Some(id),
            Screen::Promote { chat_id, .. } | Screen::Restrict { chat_id, .. } | Screen::Gallery(chat_id) => {
                Some(chat_id)
            }
            Screen::User { chat, via, .. } => chat.or(via),
        });
        self.open = Some(chat.unwrap_or(self.root));
    }
}

impl Hotline {
    // -- navigation -----------------------------------------------------------

    pub(super) fn open_info(&mut self, chat_id: i64, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.chats.contains_key(&chat_id) {
            return;
        }
        // Management covers this panel; asking for info means seeing it.
        self.close_manage_fully(cx);
        let Some(chat) = self.store.chats.get(&chat_id) else { return };
        let root = match chat.kind {
            ChatKind::Private { user_id } | ChatKind::Secret { user_id } => {
                Screen::User { user_id, chat: Some(chat_id), via: None }
            }
            _ => Screen::Chat(chat_id),
        };
        self.info.clear();
        self.info.root = chat_id;
        self.info.stack.push(root);
        self.enter_info_screen(true, cx);
    }

    pub(super) fn close_info(&mut self, cx: &mut Context<Self>) {
        self.info.clear();
        cx.notify();
    }

    fn info_push(&mut self, screen: Screen, cx: &mut Context<Self>) {
        if self.info.screen() == Some(screen) {
            return;
        }
        self.info.stack.push(screen);
        if self.info.stack.len() > MAX_DEPTH {
            self.info.stack.remove(1);
        }
        self.enter_info_screen(true, cx);
    }

    /// One step back; closes the panel from its first screen.
    pub(super) fn info_back(&mut self, cx: &mut Context<Self>) {
        self.info.stack.pop();
        if self.info.stack.is_empty() {
            self.close_info(cx);
        } else {
            self.enter_info_screen(false, cx);
        }
    }

    /// Fetch what the screen on top shows. `fresh` is false when coming back
    /// to it, which keeps lists and scroll positions where they were.
    fn enter_info_screen(&mut self, fresh: bool, cx: &mut Context<Self>) {
        self.info.epoch += 1;
        self.info.confirm = None;
        self.info.toggled = None;
        self.info.sync_open();
        match self.info.screen() {
            Some(Screen::Chat(chat_id)) => {
                self.load_group(chat_id, cx);
                // The first page previews the plain member list.
                let members = &mut self.info.members;
                let narrowed = members.filter != Filter::Recent || !members.query.is_empty();
                members.filter = Filter::Recent;
                members.query.clear();
                self.info.member_search.update(cx, |input, cx| input.clear(cx));
                self.reload_members(!narrowed, cx);
            }
            Some(Screen::User { user_id, chat, via }) => {
                // Back from another group: member actions need this one again.
                if let Some(via) = via.filter(|via| self.info.group.as_ref().is_none_or(|g| g.chat_id != *via)) {
                    self.load_group(via, cx);
                    self.reload_members(false, cx);
                }
                self.load_info_profile(user_id, chat, via, cx);
            }
            Some(Screen::Add(_)) if fresh => self.load_picker(cx),
            Some(Screen::Gallery(chat_id)) => self.enter_gallery(chat_id, fresh, cx),
            _ => {}
        }
        cx.notify();
    }

    /// Send a request and hand its answer to `apply` on the UI thread, unless
    /// the account changed in the meantime.
    fn info_request(
        &mut self,
        request: Value,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Result<Value, TdError>, &mut Context<Self>) + 'static,
    ) {
        let generation = self.info.generation;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.info.generation == generation {
                    apply(this, result, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// True when this click is the confirming one; otherwise arms the action,
    /// which disarms by itself after a few seconds.
    fn info_confirmed(&mut self, confirm: Confirm, cx: &mut Context<Self>) -> bool {
        if self.info.confirm == Some(confirm) {
            self.info.confirm = None;
            return true;
        }
        self.info.confirm_seq += 1;
        let seq = self.info.confirm_seq;
        self.info.confirm = Some(confirm);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            this.update(cx, |this, cx| {
                if this.info.confirm_seq == seq && this.info.confirm.take().is_some() {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        false
    }

    fn copy_to_clipboard(&mut self, text: SharedString, what: &'static str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
        self.show_notice(format!("{what} copied"), cx);
    }

    /// The private chat with a person, if this account has one.
    fn private_chat_with(&self, user_id: i64) -> Option<i64> {
        // Telegram uses the user's id for their private chat.
        if matches!(self.store.chats.get(&user_id).map(|c| c.kind), Some(ChatKind::Private { user_id: id }) if id == user_id) {
            return Some(user_id);
        }
        self.store.chats.values().find(|c| c.kind == ChatKind::Private { user_id }).map(|c| c.id)
    }

    fn open_member(&mut self, user_id: i64, via: i64, cx: &mut Context<Self>) {
        let chat = self.private_chat_with(user_id);
        self.info_push(Screen::User { user_id, chat, via: Some(via) }, cx);
    }

    /// Show a group the person shares with us, in the panel and behind it.
    fn open_common_group(&mut self, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.chats.contains_key(&chat_id) {
            return;
        }
        self.info_push(Screen::Chat(chat_id), cx);
        if window.viewport_size().width >= crate::theme::px(theme::THREE_COLUMN_MIN) {
            self.select_chat(chat_id, window, cx);
        }
    }

    // -- people ---------------------------------------------------------------

    fn load_info_profile(&mut self, user_id: i64, chat_id: Option<i64>, via: Option<i64>, cx: &mut Context<Self>) {
        let token = self.info.token();
        let me = self.store.me;
        let same = self.info.profile.as_ref().is_some_and(|p| p.user_id == user_id && p.via == via);
        if same {
            // Coming back: keep what is shown while it refreshes.
            if let Some(profile) = self.info.profile.as_mut() {
                profile.token = token;
                profile.chat_id = chat_id;
                profile.error = None;
                profile.membership_error = None;
            }
        } else {
            self.info.profile = Some(Profile {
                user_id,
                chat_id,
                via,
                token,
                bio: SharedString::default(),
                blocked_full: false,
                blocked_chat: false,
                loading: true,
                error: None,
                common: Vec::new(),
                common_loading: user_id != me,
                membership: None,
                membership_loading: via.is_some(),
                membership_error: None,
                busy: false,
            });
        }
        self.info_request(model::user_full(user_id), cx, move |this, result, _| {
            let Some(profile) = this.info.profile_for(token) else { return };
            profile.loading = false;
            match result {
                Ok(full) => {
                    let bio = match model::text(&full["bio"]["text"]) {
                        "" => model::text(&full["bot_info"]["short_description"]),
                        bio => bio,
                    };
                    profile.bio = bio.to_string().into();
                    profile.blocked_full = full["block_list"].is_object();
                    profile.error = None;
                }
                Err(error) => profile.error = Some(model::friendly_error(&error).into()),
            }
        });
        self.info_request(model::get_user(user_id), cx, move |this, result, _| {
            if let Ok(user) = result {
                this.note_contact(&user);
            }
        });
        if let Some(chat_id) = chat_id {
            self.info_request(model::get_chat(chat_id), cx, move |this, result, _| {
                if let (Some(profile), Ok(chat)) = (this.info.profile_for(token), result) {
                    profile.blocked_chat = chat["block_list"].is_object();
                }
            });
        }
        if user_id != me {
            self.info_request(model::groups_in_common(user_id, 100), cx, move |this, result, _| {
                let Some(profile) = this.info.profile_for(token) else { return };
                profile.common_loading = false;
                if let Ok(chats) = result {
                    profile.common =
                        chats["chat_ids"].as_array().into_iter().flatten().map(model::int).filter(|id| *id != 0).collect();
                }
            });
        }
        self.load_membership(cx);
    }

    /// Ask Telegram what the person on screen is in the group they were opened from.
    fn load_membership(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.info.profile.as_mut() else { return };
        let Some(via) = profile.via else { return };
        let (user_id, token) = (profile.user_id, profile.token);
        profile.membership_loading = true;
        self.info_request(model::get_member(via, MemberId::User(user_id)), cx, move |this, result, _| {
            let Some(profile) = this.info.profile_for(token) else { return };
            profile.membership_loading = false;
            match result {
                Ok(member) => {
                    profile.membership = Some(Member::parse(&member));
                    profile.membership_error = None;
                }
                Err(error) => {
                    profile.membership = None;
                    profile.membership_error = Some(model::friendly_error(&error).into());
                }
            }
        });
    }

    fn note_contact(&mut self, user: &Value) {
        let id = model::int(&user["id"]);
        if id == 0 || !user["is_contact"].is_boolean() {
            return;
        }
        if user["is_contact"] == true {
            self.info.contacts.insert(id);
        } else {
            self.info.contacts.remove(&id);
        }
    }

    /// Open the conversation with the person on screen.
    fn message_profile(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(profile) = self.info.profile.as_ref() else { return };
        let user_id = profile.user_id;
        if let Some(chat_id) = profile.chat_id.filter(|id| self.store.chats.contains_key(id)) {
            self.show_conversation(chat_id, window, cx);
            return;
        }
        let generation = self.info.generation;
        let response = self.store.td.request(model::private_chat(user_id));
        cx.spawn_in(window, async move |this, cx| {
            let result = response.await;
            this.update_in(cx, |this, window, cx| {
                if this.info.generation != generation {
                    return;
                }
                match result {
                    Ok(chat) => this.show_conversation(model::int(&chat["id"]), window, cx),
                    Err(error) => this.show_notice(model::friendly_error(&error), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_conversation(&mut self, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if !self.store.chats.contains_key(&chat_id) {
            self.show_notice("That chat isn't available yet. Try again in a moment.", cx);
            return;
        }
        // In a narrow window the panel covers the conversation: get out of the way.
        if window.viewport_size().width < crate::theme::px(theme::THREE_COLUMN_MIN) {
            self.close_info(cx);
        } else if let (Some(Screen::User { user_id, chat: None, .. }), Some(ChatKind::Private { user_id: with })) =
            (self.info.screen(), self.store.chats.get(&chat_id).map(|c| c.kind))
        {
            // The profile on screen just got its conversation: it is now
            // about that chat, so opening the chat keeps the panel.
            if user_id == with {
                if let Some(Screen::User { chat, .. }) = self.info.stack.last_mut() {
                    *chat = Some(chat_id);
                }
                self.info.sync_open();
            }
        }
        self.select_chat(chat_id, window, cx);
    }

    fn toggle_blocked(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.info.profile.as_ref() else { return };
        if profile.busy {
            return;
        }
        let (user_id, token, block) = (profile.user_id, profile.token, !profile.blocked());
        if block && !self.info_confirmed(Confirm::Block, cx) {
            return;
        }
        if let Some(profile) = self.info.profile.as_mut() {
            profile.busy = true;
        }
        cx.notify();
        self.info_request(model::set_blocked(user_id, block), cx, move |this, result, cx| {
            if let Some(profile) = this.info.profile_for(token) {
                profile.busy = false;
                if result.is_ok() {
                    profile.blocked_full = block;
                    profile.blocked_chat = block;
                }
            }
            match result {
                Ok(_) => this.show_notice(if block { "Blocked" } else { "Unblocked" }, cx),
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    fn toggle_contact(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.info.profile.as_ref() else { return };
        if profile.busy {
            return;
        }
        let (user_id, token) = (profile.user_id, profile.token);
        let add = !self.info.contacts.contains(&user_id);
        if !add && !self.info_confirmed(Confirm::DeleteContact, cx) {
            return;
        }
        let request = if add {
            let user = self.store.users.get(&user_id);
            model::add_contact(
                user_id,
                user.map(|u| u.first_name.as_ref()).unwrap_or(""),
                user.map(|u| u.last_name.as_ref()).unwrap_or(""),
                user.map(|u| u.phone.as_ref()).unwrap_or(""),
            )
        } else {
            model::remove_contact(user_id)
        };
        if let Some(profile) = self.info.profile.as_mut() {
            profile.busy = true;
        }
        cx.notify();
        self.info_request(request, cx, move |this, result, cx| {
            if let Some(profile) = this.info.profile_for(token) {
                profile.busy = false;
            }
            match result {
                Ok(_) => {
                    if add {
                        this.info.contacts.insert(user_id);
                    } else {
                        this.info.contacts.remove(&user_id);
                    }
                    this.show_notice(if add { "Added to contacts" } else { "Contact deleted" }, cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    fn delete_profile_chat(&mut self, cx: &mut Context<Self>) {
        let Some(profile) = self.info.profile.as_ref() else { return };
        let Some(chat_id) = profile.chat_id else { return };
        let (busy, token) = (profile.busy, profile.token);
        if busy || !self.info_confirmed(Confirm::DeleteChat, cx) {
            return;
        }
        // A secret chat is ended first; that area does both steps.
        if self.store.chats.get(&chat_id).is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. })) {
            self.delete_secret_chat(chat_id, cx);
            return;
        }
        if let Some(profile) = self.info.profile.as_mut() {
            profile.busy = true;
        }
        cx.notify();
        self.info_request(model::delete_chat(chat_id), cx, move |this, result, cx| {
            if let Some(profile) = this.info.profile_for(token) {
                profile.busy = false;
            }
            match result {
                Ok(_) => {
                    this.chat_gone(chat_id, cx);
                    this.show_notice("Chat deleted", cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    /// A chat was left or deleted: stop showing it.
    fn chat_gone(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.store.open.as_ref().is_some_and(|open| open.chat_id == chat_id) {
            self.close_chat(cx);
        }
        if self.info.open == Some(chat_id) || self.info.root == chat_id {
            self.close_info(cx);
        }
    }

    // -- groups and channels ----------------------------------------------------

    fn load_group(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let Some(chat) = self.store.chats.get(&chat_id) else { return };
        let (kind, raw_id) = match chat.kind {
            ChatKind::BasicGroup { id } => (GroupKind::Basic, id),
            ChatKind::Supergroup { id } => (GroupKind::Super, id),
            ChatKind::Channel { id } => (GroupKind::Channel, id),
            ChatKind::Private { .. } | ChatKind::Secret { .. } => return,
        };
        let token = self.info.token();
        match self.info.group.as_mut().filter(|g| g.chat_id == chat_id) {
            Some(group) => {
                group.token = token;
                group.loading = true;
                group.error = None;
            }
            None => {
                self.info.group = Some(Group {
                    chat_id,
                    kind,
                    raw_id,
                    token,
                    role: None,
                    username: SharedString::default(),
                    is_forum: false,
                    description: SharedString::default(),
                    invite_link: SharedString::default(),
                    can_get_members: kind == GroupKind::Basic,
                    admin_count: 0,
                    defaults: Perms::default(),
                    defaults_loaded: false,
                    loading: true,
                    loaded: false,
                    error: None,
                    basic_members: Vec::new(),
                    leaving: false,
                });
                self.info.members = Members::new();
            }
        }
        let (about, full) = match kind {
            GroupKind::Basic => (model::get_basic_group(raw_id), model::basic_group_full(raw_id)),
            _ => (model::get_supergroup(raw_id), model::supergroup_full(raw_id)),
        };
        self.info_request(about, cx, move |this, result, _| {
            if let (Some(group), Ok(about)) = (this.info.group_for(token), result) {
                apply_group(group, &about);
            }
        });
        self.info_request(model::get_chat(chat_id), cx, move |this, result, _| {
            if let (Some(group), Ok(chat)) = (this.info.group_for(token), result) {
                if chat["permissions"].is_object() {
                    group.defaults = Perms::parse(&chat["permissions"]);
                    group.defaults_loaded = true;
                }
            }
        });
        self.info_request(full, cx, move |this, result, _| {
            let Some(group) = this.info.group_for(token) else { return };
            group.loading = false;
            match result {
                Ok(full) => {
                    apply_group_full(group, &full);
                    if kind == GroupKind::Basic {
                        this.rebuild_basic_members();
                    }
                }
                Err(error) => group.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    fn leave_group(&mut self, cx: &mut Context<Self>) {
        let Some(group) = self.info.group.as_ref() else { return };
        let (chat_id, token, channel) = (group.chat_id, group.token, group.kind == GroupKind::Channel);
        if group.leaving || !self.info_confirmed(Confirm::Leave, cx) {
            return;
        }
        if let Some(group) = self.info.group.as_mut() {
            group.leaving = true;
        }
        cx.notify();
        self.info_request(model::leave(chat_id), cx, move |this, result, cx| {
            if let Some(group) = this.info.group_for(token) {
                group.leaving = false;
            }
            match result {
                Ok(_) => {
                    this.chat_gone(chat_id, cx);
                    this.show_notice(if channel { "You left the channel" } else { "You left the group" }, cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    // -- member lists -----------------------------------------------------------

    /// Fetch the member list from its start. `keep` leaves the rows on screen
    /// until the answer replaces them.
    fn reload_members(&mut self, keep: bool, cx: &mut Context<Self>) {
        let Some(group) = self.info.group.as_ref() else { return };
        let basic = group.kind == GroupKind::Basic;
        let token = self.info.token();
        let members = &mut self.info.members;
        members.token = token;
        members.error = None;
        if basic {
            self.rebuild_basic_members();
            return;
        }
        if !keep {
            members.items.clear();
            members.view = None;
            members.total = 0;
        }
        members.done = false;
        members.loading = false;
        self.load_member_page(0, cx);
    }

    fn load_member_page(&mut self, offset: usize, cx: &mut Context<Self>) {
        let Some(group) = self.info.group.as_ref() else { return };
        let members = &mut self.info.members;
        if members.loading || (members.done && offset > 0) || group.kind == GroupKind::Basic {
            return;
        }
        members.loading = true;
        let token = members.token;
        let query = if members.filter.searches_on_server() { members.query.as_str() } else { "" };
        let request = model::supergroup_members(group.raw_id, members.filter, query, offset, PAGE);
        self.info_request(request, cx, move |this, result, _| {
            let members = &mut this.info.members;
            if members.token != token {
                return;
            }
            members.loading = false;
            match result {
                Ok(page) => {
                    let (total, list) = model::parse_members(&page);
                    let empty = list.is_empty();
                    if offset == 0 {
                        members.items = list;
                    } else {
                        // A member who moved between pages must not show twice.
                        let known: HashSet<MemberId> = members.items.iter().map(|m| m.id).collect();
                        members.items.extend(list.into_iter().filter(|m| !known.contains(&m.id)));
                    }
                    members.total = total.max(members.items.len() as i32);
                    members.done =
                        empty || members.items.len() as i32 >= total || members.items.len() >= MAX_MEMBERS;
                    members.error = None;
                    this.refilter_members();
                }
                Err(error) => {
                    if offset == 0 {
                        members.items.clear();
                        members.view = None;
                    }
                    members.done = true;
                    members.error = Some(model::friendly_error(&error).into());
                }
            }
        });
    }

    /// A basic group's members arrive all at once; order them owner, admins,
    /// then whoever was around most recently.
    fn rebuild_basic_members(&mut self) {
        let Some(group) = self.info.group.as_ref().filter(|g| g.kind == GroupKind::Basic) else { return };
        let users = &self.store.users;
        let mut items = group.basic_members.clone();
        items.sort_by_cached_key(|member| {
            let user = member.id.user().and_then(|id| users.get(&id));
            let seen = match user.map(|u| u.status) {
                Some(Status::Online) => i64::MAX,
                Some(Status::Offline(at)) => at,
                Some(Status::Recently) => 3,
                Some(Status::LastWeek) => 2,
                Some(Status::LastMonth) => 1,
                _ => 0,
            };
            (member.role.rank(), std::cmp::Reverse(seen))
        });
        let members = &mut self.info.members;
        members.total = items.len() as i32;
        members.items = items;
        members.loading = false;
        members.done = true;
        self.refilter_members();
    }

    /// Narrow the loaded list on this side where Telegram doesn't search it.
    fn refilter_members(&mut self) {
        let Some(group) = self.info.group.as_ref() else { return };
        let basic = group.kind == GroupKind::Basic;
        let users = &self.store.users;
        let members = &mut self.info.members;
        let local_search = basic || !members.filter.searches_on_server();
        if !basic && (members.query.is_empty() || !local_search) {
            members.view = None;
            return;
        }
        let (filter, query) = (members.filter, members.query.clone());
        let view = members
            .items
            .iter()
            .enumerate()
            .filter(|(_, member)| {
                let user = member.id.user().and_then(|id| users.get(&id));
                let name = user.map(|u| u.name.as_ref()).unwrap_or("");
                let username = user.map(|u| u.username.as_ref()).unwrap_or("");
                (!basic || filter.admits(member, user.is_some_and(|u| u.is_bot)))
                    && model::name_matches(name, username, &query)
            })
            .map(|(ix, _)| ix)
            .collect();
        members.view = Some(view);
    }

    fn set_member_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        if self.info.members.filter == filter {
            return;
        }
        self.info.members.filter = filter;
        self.info.confirm = None;
        self.info.members_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.reload_members(false, cx);
        cx.notify();
    }

    fn member_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.info.member_search.read(cx).text().trim().to_string();
        if query == self.info.members.query {
            return;
        }
        self.info.members.query = query;
        let basic = self.info.group.as_ref().is_some_and(|g| g.kind == GroupKind::Basic);
        if basic || !self.info.members.filter.searches_on_server() {
            self.refilter_members();
            cx.notify();
            return;
        }
        // Wait for a pause in typing before asking Telegram.
        self.info.search_seq += 1;
        let seq = self.info.search_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            this.update(cx, |this, cx| {
                if this.info.search_seq == seq {
                    this.info.members_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                    this.reload_members(false, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn open_members(&mut self, chat_id: i64, filter: Filter, window: &mut Window, cx: &mut Context<Self>) {
        self.info.member_search.update(cx, |input, cx| input.clear(cx));
        self.info.members.query.clear();
        if self.info.members.filter != filter {
            self.info.members.filter = filter;
            self.reload_members(false, cx);
        } else {
            self.refilter_members();
        }
        self.info.members_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.info_push(Screen::Members(chat_id), cx);
        window.focus(&self.info.member_search.focus_handle(cx), cx);
    }

    /// Refresh everything that shows a member's status after it changed.
    fn member_changed(&mut self, cx: &mut Context<Self>) {
        self.load_membership(cx);
        self.reload_members(true, cx);
        if let Some(chat_id) = self.info.group.as_ref().map(|g| g.chat_id) {
            self.load_group(chat_id, cx);
        }
    }

    // -- member administration ----------------------------------------------------

    /// The group and member the profile on screen is administered in.
    fn admin_target(&self) -> Option<(&Group, &Profile, &Member)> {
        let profile = self.info.profile.as_ref()?;
        let group = self.info.group.as_ref().filter(|g| Some(g.chat_id) == profile.via)?;
        let member = profile.membership.as_ref()?;
        Some((group, profile, member))
    }

    /// What may be done to the member on screen.
    fn admin_allowed(&self) -> model::Allowed {
        match self.admin_target() {
            Some((group, _, member)) => match &group.role {
                Some(role) => model::allowed(group.kind, role, self.store.me, member),
                None => model::Allowed::default(),
            },
            None => model::Allowed::default(),
        }
    }

    fn member_action(&mut self, action: MemberAction, cx: &mut Context<Self>) {
        let allowed = self.admin_allowed();
        let Some((group, profile, member)) = self.admin_target() else { return };
        if profile.busy {
            return;
        }
        let (permitted, confirm, status, done) = match action {
            MemberAction::Remove => (allowed.remove, Some(Confirm::Remove), model::status_left(), "Removed"),
            MemberAction::Ban => (allowed.ban, Some(Confirm::Ban), model::status_banned(0), "Removed and banned"),
            MemberAction::Unban => (allowed.unban, None, model::status_left(), "Unbanned"),
            MemberAction::Unrestrict => (
                allowed.unrestrict,
                None,
                if member.role.in_chat() { model::status_member() } else { model::status_left() },
                "Restrictions lifted",
            ),
            MemberAction::Demote => (allowed.demote, Some(Confirm::Demote), model::status_member(), "No longer an admin"),
        };
        if !permitted {
            return;
        }
        // Removing or banning an administrator takes a demotion first.
        let requests = match action {
            MemberAction::Remove | MemberAction::Ban => model::removal_requests(group.kind, group.chat_id, member, status),
            _ => vec![model::set_status(group.chat_id, member.id, status)],
        };
        let token = profile.token;
        if let Some(confirm) = confirm {
            if !self.info_confirmed(confirm, cx) {
                return;
            }
        }
        if let Some(profile) = self.info.profile.as_mut() {
            profile.busy = true;
        }
        cx.notify();
        let generation = self.info.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut outcome = Ok(());
            let mut sent = 0;
            for request in requests {
                match td.request(request).await {
                    Ok(_) => sent += 1,
                    Err(error) => {
                        outcome = Err(model::friendly_error(&error));
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| {
                if this.info.generation != generation {
                    return;
                }
                if let Some(profile) = this.info.profile_for(token) {
                    profile.busy = false;
                }
                match outcome {
                    Ok(()) => {
                        this.show_notice(done, cx);
                        this.member_changed(cx);
                    }
                    // The demotion went through but the removal did not.
                    Err(error) if sent > 0 => {
                        this.show_notice(format!("No longer an admin, but still in the chat: {error}"), cx);
                        this.member_changed(cx);
                    }
                    Err(error) => this.show_notice(error, cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Unban a channel or group that was banned as a sender, from the list.
    fn unban_listed(&mut self, member: MemberId, cx: &mut Context<Self>) {
        let Some(group) = self.info.group.as_ref() else { return };
        let chat_id = group.chat_id;
        if !self.info_confirmed(Confirm::Unban(member), cx) {
            return;
        }
        self.info_request(model::set_status(chat_id, member, model::status_left()), cx, move |this, result, cx| {
            match result {
                Ok(_) => {
                    this.show_notice("Unbanned", cx);
                    this.reload_members(true, cx);
                }
                Err(error) => this.show_notice(model::friendly_error(&error), cx),
            }
        });
    }

    fn open_rights(&mut self, cx: &mut Context<Self>) {
        let allowed = self.admin_allowed();
        let Some((group, profile, member)) = self.admin_target() else { return };
        if !(allowed.promote || allowed.edit_admin) {
            return;
        }
        let Some(role) = group.role.as_ref() else { return };
        let (chat_id, user_id) = (group.chat_id, profile.user_id);
        let offered = model::offered_rights(group.kind, role, group.is_forum);
        let was_admin = matches!(member.role, Role::Admin { .. });
        let current = if was_admin { member.role.rights() } else { Rights::default() };
        let chosen = if was_admin {
            current
        } else {
            // A new administrator starts with the everyday rights; appointing
            // other admins and anonymity are opt-in.
            let everyday = offered
                .iter()
                .filter(|ix| !matches!(model::RIGHTS[**ix].key, "can_promote_members" | "is_anonymous"))
                .fold(0u32, |bits, ix| bits | 1 << ix);
            Rights(everyday)
        };
        let tag = member.tag.to_string();
        // A title can be set along with the rights when tags are ours to manage,
        // or when this very promotion grants that right.
        let can_tag = allowed.tag || (group.kind == GroupKind::Super && role.rights().has("can_manage_tags"));
        self.info.tag_input.update(cx, |input, cx| input.set_text(tag.clone(), cx));
        self.info.rights_edit =
            Some(RightsEdit { current, chosen, offered, was_admin, can_tag, tag, busy: false, error: None });
        self.info_push(Screen::Promote { chat_id, user_id }, cx);
    }

    fn toggle_right(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(edit) = self.info.rights_edit.as_mut().filter(|e| !e.busy) else { return };
        edit.chosen.0 ^= 1 << ix;
        edit.error = None;
        self.info.toggle_seq += 1;
        self.info.toggled = Some((ix, self.info.toggle_seq));
        cx.notify();
    }

    fn save_rights(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Promote { chat_id, user_id }) = self.info.screen() else { return };
        let basic = self.info.group.as_ref().is_some_and(|g| g.kind == GroupKind::Basic);
        let typed = self.info.tag_input.read(cx).text().trim().to_string();
        let Some(edit) = self.info.rights_edit.as_mut().filter(|e| !e.busy) else { return };
        if edit.can_tag && typed.chars().count() > TAG_LIMIT {
            edit.error = Some(format!("Keep the title to {TAG_LIMIT} characters.").into());
            cx.notify();
            return;
        }
        let rights = if basic { Rights::ALL } else { model::merged_rights(edit.current, edit.chosen, &edit.offered) };
        let mut requests = vec![model::set_status(chat_id, MemberId::User(user_id), model::status_admin(rights))];
        if edit.can_tag && typed != edit.tag {
            requests.push(model::set_tag(chat_id, user_id, &typed));
        }
        edit.busy = true;
        edit.error = None;
        cx.notify();

        let generation = self.info.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut outcome = Ok(());
            let mut sent = 0;
            for request in requests {
                match td.request(request).await {
                    Ok(_) => sent += 1,
                    Err(error) => {
                        outcome = Err(model::friendly_error(&error));
                        break;
                    }
                }
            }
            this.update(cx, |this, cx| {
                if this.info.generation != generation {
                    return;
                }
                let on_screen = this.info.screen() == Some(Screen::Promote { chat_id, user_id });
                if let Some(edit) = this.info.rights_edit.as_mut() {
                    edit.busy = false;
                }
                match outcome {
                    Ok(()) => {
                        this.show_notice("Admin rights saved", cx);
                        if on_screen {
                            this.info.rights_edit = None;
                            this.info_back(cx);
                        }
                        this.member_changed(cx);
                    }
                    Err(error) => {
                        // The rights may have gone through before the title failed.
                        if sent > 0 {
                            this.member_changed(cx);
                        }
                        match this.info.rights_edit.as_mut().filter(|_| on_screen) {
                            Some(edit) => edit.error = Some(error.into()),
                            None => this.show_notice(error, cx),
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn open_restrict(&mut self, cx: &mut Context<Self>) {
        let allowed = self.admin_allowed();
        let Some((group, profile, member)) = self.admin_target() else { return };
        if !allowed.restrict {
            return;
        }
        let (chat_id, user_id) = (group.chat_id, profile.user_id);
        let (perms, was_restricted) = match member.role {
            Role::Restricted { perms, .. } => (perms, true),
            // Start from what members may do, so switching things off restricts.
            // Until that is known the sheet would start with everything off.
            _ if !group.defaults_loaded => {
                self.show_notice("Still loading this group's permissions. Try again in a moment.", cx);
                return;
            }
            _ => (group.defaults, false),
        };
        self.info.restrict_edit =
            Some(RestrictEdit { perms, until: 0, in_chat: member.role.in_chat(), was_restricted, busy: false, error: None });
        self.info_push(Screen::Restrict { chat_id, user_id }, cx);
    }

    fn toggle_permission(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(edit) = self.info.restrict_edit.as_mut().filter(|e| !e.busy) else { return };
        edit.perms.0 ^= 1 << ix;
        edit.error = None;
        self.info.toggle_seq += 1;
        self.info.toggled = Some((ix, self.info.toggle_seq));
        cx.notify();
    }

    fn set_restrict_until(&mut self, preset: usize, cx: &mut Context<Self>) {
        if let Some(edit) = self.info.restrict_edit.as_mut().filter(|e| !e.busy) {
            edit.until = preset;
            cx.notify();
        }
    }

    fn save_restrict(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Restrict { chat_id, user_id }) = self.info.screen() else { return };
        let Some(edit) = self.info.restrict_edit.as_mut().filter(|e| !e.busy) else { return };
        let status = model::status_restricted(edit.in_chat, model::until_date(edit.until, util::now()), edit.perms);
        edit.busy = true;
        edit.error = None;
        cx.notify();
        let request = model::set_status(chat_id, MemberId::User(user_id), status);
        self.info_request(request, cx, move |this, result, cx| {
            let on_screen = this.info.screen() == Some(Screen::Restrict { chat_id, user_id });
            if let Some(edit) = this.info.restrict_edit.as_mut() {
                edit.busy = false;
            }
            match result {
                Ok(_) => {
                    this.show_notice("Restrictions saved", cx);
                    if on_screen {
                        this.info.restrict_edit = None;
                        this.info_back(cx);
                    }
                    this.member_changed(cx);
                }
                Err(error) => {
                    let text = model::friendly_error(&error);
                    match this.info.restrict_edit.as_mut().filter(|_| on_screen) {
                        Some(edit) => edit.error = Some(text.into()),
                        None => this.show_notice(text, cx),
                    }
                }
            }
        });
    }

    // -- adding members -----------------------------------------------------------

    fn open_add(&mut self, chat_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.info_push(Screen::Add(chat_id), cx);
        window.focus(&self.info.picker_search.focus_handle(cx), cx);
    }

    fn load_picker(&mut self, cx: &mut Context<Self>) {
        let token = self.info.token();
        self.info.picker = Picker { token, loading: true, ..Picker::default() };
        self.info.picker_search.update(cx, |input, cx| input.clear(cx));
        self.info_request(model::contacts(), cx, move |this, result, _| {
            let picker = &mut this.info.picker;
            if picker.token != token {
                return;
            }
            picker.loading = false;
            match result {
                Ok(users) => {
                    picker.contacts = users["user_ids"].as_array().into_iter().flatten().map(model::int).collect();
                    picker.error = None;
                }
                Err(error) => picker.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    fn picker_query_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.info.picker_search.read(cx).text().trim().to_string();
        self.info.search_seq += 1;
        let seq = self.info.search_seq;
        if query.is_empty() {
            self.info.picker.results = None;
            self.info.picker.loading = false;
            cx.notify();
            return;
        }
        let generation = self.info.generation;
        let token = self.info.picker.token;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(200)).await;
            let wanted = this.update(cx, |this, _| this.info.search_seq == seq && this.info.generation == generation);
            if !wanted.unwrap_or(false) {
                return;
            }
            let contacts = td.request(model::search_contacts(&query)).await;
            let chats = td.request(model::search_chats(&query)).await;
            this.update(cx, |this, cx| {
                if this.info.search_seq != seq || this.info.picker.token != token || this.info.generation != generation {
                    return;
                }
                let mut found: Vec<i64> = contacts
                    .map(|users| users["user_ids"].as_array().into_iter().flatten().map(model::int).collect())
                    .unwrap_or_default();
                // People we talk to but never saved as contacts.
                let talked_to = chats
                    .map(|chats| chats["chat_ids"].as_array().into_iter().flatten().map(model::int).collect::<Vec<_>>())
                    .unwrap_or_default();
                for chat_id in talked_to {
                    if let Some(ChatKind::Private { user_id }) = this.store.chats.get(&chat_id).map(|c| c.kind) {
                        if !found.contains(&user_id) {
                            found.push(user_id);
                        }
                    }
                }
                this.info.picker.results = Some(found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// People the picker lists: search results or contacts, minus those who
    /// can't be added.
    fn picker_candidates(&self) -> Vec<i64> {
        let picker = &self.info.picker;
        let me = self.store.me;
        picker
            .results
            .as_ref()
            .unwrap_or(&picker.contacts)
            .iter()
            .copied()
            .filter(|id| *id != me && self.store.users.get(id).is_some_and(|u| !u.is_deleted))
            .take(200)
            .collect()
    }

    fn toggle_picked(&mut self, user_id: i64, cx: &mut Context<Self>) {
        let picker = &mut self.info.picker;
        if picker.busy {
            return;
        }
        match picker.selected.iter().position(|id| *id == user_id) {
            Some(ix) => {
                picker.selected.remove(ix);
            }
            None => picker.selected.push(user_id),
        }
        picker.error = None;
        cx.notify();
    }

    fn add_selected(&mut self, cx: &mut Context<Self>) {
        let Some(Screen::Add(chat_id)) = self.info.screen() else { return };
        let Some(kind) = self.info.group.as_ref().filter(|g| g.chat_id == chat_id).map(|g| g.kind) else { return };
        let picker = &mut self.info.picker;
        if picker.busy || picker.selected.is_empty() {
            return;
        }
        let selected = picker.selected.clone();
        let token = picker.token;
        picker.busy = true;
        picker.error = None;
        cx.notify();

        // Each request with the people it carries, so a failure names them.
        let batches: Vec<(Vec<i64>, Value)> = match kind {
            GroupKind::Basic => selected.iter().map(|id| (vec![*id], model::add_members(kind, chat_id, &[*id]).remove(0))).collect(),
            _ => model::add_members(kind, chat_id, &selected).into_iter().map(|request| (selected.clone(), request)).collect(),
        };
        let generation = self.info.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let mut refused: Vec<i64> = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            let mut added = 0usize;
            for (users, request) in batches {
                match td.request(request).await {
                    Ok(answer) => {
                        let failed = model::failed_to_add(&answer);
                        added += users.len().saturating_sub(failed.len());
                        refused.extend(failed);
                    }
                    Err(error) => {
                        let text = model::friendly_error(&error);
                        if !errors.contains(&text) {
                            errors.push(text);
                        }
                    }
                }
            }
            this.update(cx, |this, cx| {
                if this.info.generation != generation {
                    return;
                }
                let names: Vec<String> = refused
                    .iter()
                    .map(|id| this.store.users.get(id).map(|u| u.first_name.to_string()).unwrap_or_else(|| "Someone".into()))
                    .collect();
                let summary = model::add_summary(added, &names, &errors);
                let on_screen = this.info.picker.token == token && this.info.screen() == Some(Screen::Add(chat_id));
                if this.info.picker.token == token {
                    this.info.picker.busy = false;
                }
                if added > 0 {
                    this.show_notice(summary, cx);
                    if on_screen {
                        this.info_back(cx);
                    }
                    this.reload_members(true, cx);
                } else if on_screen {
                    this.info.picker.error = Some(summary.into());
                } else {
                    this.show_notice(summary, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // -- shared media ---------------------------------------------------------------

    /// Topic of `chat_id` when that conversation is on screen.
    /// `None` means another chat is open, so the gallery keeps its scope.
    fn gallery_topic(&self, chat_id: i64) -> Option<Option<i32>> {
        let open = self.store.open.as_ref()?;
        if open.chat_id != chat_id {
            return None;
        }
        if open.topic_list {
            return Some(None);
        }
        Some(match open.thread.as_ref().map(|thread| thread.topic).unwrap_or(0) {
            0 => None,
            topic => Some(topic),
        })
    }

    fn open_shared_media(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.store.chats.contains_key(&chat_id) {
            self.info_push(Screen::Gallery(chat_id), cx);
        }
    }

    fn enter_gallery(&mut self, chat_id: i64, fresh: bool, cx: &mut Context<Self>) {
        let topic = self.gallery_topic(chat_id);
        let replace = fresh || self.info.gallery.as_ref().is_none_or(|session| session.chat_id != chat_id);
        if replace {
            let mut session = gallery::Session::new(chat_id, topic.unwrap_or(None));
            let launch = session.open();
            self.info.gallery = Some(session);
            self.info.gallery_calendar_open = false;
            self.info.gallery_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
            self.launch_gallery(launch, cx);
        } else if let Some(topic) = topic {
            self.retarget_gallery(topic, cx);
        }
    }

    fn retarget_gallery(&mut self, topic: Option<i32>, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_mut() else { return };
        let Some(launch) = session.change_topic(topic) else { return };
        self.info.gallery_calendar_open = false;
        self.info.gallery_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.launch_gallery(Some(launch), cx);
    }

    fn set_gallery_kind(&mut self, kind: gallery::MediaKind, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_mut() else { return };
        let Some(launch) = session.change_kind(kind) else { return };
        self.info.gallery_calendar_open = false;
        self.info.gallery_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.launch_gallery(Some(launch), cx);
        cx.notify();
    }

    fn toggle_gallery_calendar(&mut self, cx: &mut Context<Self>) {
        self.info.gallery_calendar_open = !self.info.gallery_calendar_open;
        cx.notify();
    }

    fn gallery_month_changed(&mut self, mut calendar: Calendar, cx: &mut Context<Self>) {
        calendar.id = self.info.gallery_calendar.id.clone();
        self.info.gallery_calendar = calendar;
        cx.notify();
    }

    fn gallery_select_date(&mut self, start: i32, end: i32, cx: &mut Context<Self>) {
        let day = util::local(i64::from(start));
        if self.info.gallery_calendar.year == day.year && u32::from(self.info.gallery_calendar.month) == day.month {
            self.info.gallery_calendar.selected = Some(day.day as u8);
        }
        self.info.gallery_calendar_open = false;
        let Some(session) = self.info.gallery.as_mut() else { return };
        let Some(launch) = session.choose_range(start, end) else {
            cx.notify();
            return;
        };
        self.info.gallery_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.launch_gallery(Some(launch), cx);
        cx.notify();
    }

    fn gallery_clear_date(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_mut() else { return };
        let Some(launch) = session.clear_range() else { return };
        self.info.gallery_calendar.selected = None;
        self.info.gallery_scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
        self.launch_gallery(Some(launch), cx);
        cx.notify();
    }

    fn gallery_retry(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_mut() else { return };
        let Some(launch) = session.retry() else { return };
        self.launch_gallery(Some(launch), cx);
        cx.notify();
    }

    fn load_gallery_more(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_mut() else { return };
        let Some(from) = session.more() else { return };
        let token = session.search_token;
        self.request_gallery_search(from, token, cx);
    }

    /// Open the message the gallery row came from, in its own topic.
    fn open_gallery_message(&mut self, chat_id: i64, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if message_id == 0 {
            return;
        }
        if window.viewport_size().width < crate::theme::px(theme::THREE_COLUMN_MIN) {
            self.close_info(cx);
        }
        self.jump_to_message(chat_id, message_id, cx);
    }

    fn launch_gallery(&mut self, follow: Option<gallery::Follow>, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_ref() else { return };
        let token = session.search_token;
        match follow {
            Some(gallery::Follow::Search(from)) => self.request_gallery_search(from, token, cx),
            Some(gallery::Follow::Date(end)) => self.request_gallery_date(end, token, cx),
            None => {}
        }
    }

    fn request_gallery_search(&mut self, from: i64, token: u64, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_ref() else { return };
        if session.search_token != token {
            return;
        }
        let kind = session.kind;
        let request = gallery::search_request(session.chat_id, session.topic, kind, from);
        self.info_request(request, cx, move |this, result, cx| {
            let launch = match result {
                Ok(value) => {
                    this.note_gallery_files(&value, kind);
                    let found = gallery::parse_found(&value, kind);
                    match this.info.gallery.as_mut() {
                        Some(session) => session.ingest_search(token, from, found),
                        None => None,
                    }
                }
                Err(error) => {
                    let message = model::friendly_error(&error);
                    if let Some(session) = this.info.gallery.as_mut() {
                        session.fail_search(token, message);
                    }
                    None
                }
            };
            this.launch_gallery(launch, cx);
        });
    }

    fn request_gallery_date(&mut self, end: i32, token: u64, cx: &mut Context<Self>) {
        let Some(session) = self.info.gallery.as_ref() else { return };
        if session.search_token != token {
            return;
        }
        let request = gallery::message_by_date(session.chat_id, end);
        self.info_request(request, cx, move |this, result, cx| {
            let reply = match result {
                Ok(value) => gallery::DateReply::Message {
                    id: model::int(&value["id"]),
                    date: model::int(&value["date"]),
                },
                Err(error) if gallery::date_missing(error.code) => gallery::DateReply::Missing,
                Err(error) => gallery::DateReply::Failed(model::friendly_error(&error).into()),
            };
            let follow = this.info.gallery.as_mut().and_then(|session| session.ingest_date(token, reply));
            this.launch_gallery(follow, cx);
        });
    }

    fn note_gallery_files(&mut self, page: &Value, kind: gallery::MediaKind) {
        for message in page["messages"].as_array().into_iter().flatten() {
            gallery::each_file(message, kind, |file| {
                self.store.register_file(file);
            });
        }
    }

    // -- updates ------------------------------------------------------------------

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn info_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        let info = &mut self.info;
        let changed = match model::text(&update["@type"]) {
            "updateUser" => {
                self.note_contact(&update["user"]);
                false
            }
            "updateChatOnlineMemberCount" => {
                if info.online.len() >= 64 {
                    info.online.clear();
                }
                info.online.insert(model::int(&update["chat_id"]), model::int(&update["online_member_count"]) as i32);
                info.open.is_some()
            }
            "updateSupergroup" => {
                let about = &update["supergroup"];
                let id = model::int(&about["id"]);
                match info.group.as_mut().filter(|g| g.kind != GroupKind::Basic && g.raw_id == id) {
                    Some(group) => {
                        apply_group(group, about);
                        true
                    }
                    None => false,
                }
            }
            "updateBasicGroup" => {
                let about = &update["basic_group"];
                let id = model::int(&about["id"]);
                match info.group.as_mut().filter(|g| g.kind == GroupKind::Basic && g.raw_id == id) {
                    Some(group) => {
                        apply_group(group, about);
                        true
                    }
                    None => false,
                }
            }
            "updateSupergroupFullInfo" => {
                let id = model::int(&update["supergroup_id"]);
                match info.group.as_mut().filter(|g| g.kind != GroupKind::Basic && g.raw_id == id) {
                    Some(group) => {
                        apply_group_full(group, &update["supergroup_full_info"]);
                        true
                    }
                    None => false,
                }
            }
            "updateBasicGroupFullInfo" => {
                let id = model::int(&update["basic_group_id"]);
                match info.group.as_mut().filter(|g| g.kind == GroupKind::Basic && g.raw_id == id) {
                    Some(group) => {
                        apply_group_full(group, &update["basic_group_full_info"]);
                        self.rebuild_basic_members();
                        true
                    }
                    None => false,
                }
            }
            "updateUserFullInfo" => {
                let id = model::int(&update["user_id"]);
                match info.profile.as_mut().filter(|p| p.user_id == id) {
                    Some(profile) => {
                        let full = &update["user_full_info"];
                        profile.bio = model::text(&full["bio"]["text"]).to_string().into();
                        profile.blocked_full = full["block_list"].is_object();
                        true
                    }
                    None => false,
                }
            }
            "updateChatBlockList" => {
                let chat_id = model::int(&update["chat_id"]);
                match info.profile.as_mut().filter(|p| p.chat_id == Some(chat_id)) {
                    Some(profile) => {
                        let blocked = update["block_list"].is_object();
                        profile.blocked_chat = blocked;
                        profile.blocked_full = blocked;
                        true
                    }
                    None => false,
                }
            }
            "updateDeleteMessages" => {
                if update["from_cache"] == true {
                    false
                } else {
                    let chat_id = model::int(&update["chat_id"]);
                    let ids: Vec<i64> = update["message_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(model::int)
                        .filter(|id| *id != 0)
                        .collect();
                    self.info.gallery.as_mut().is_some_and(|session| session.chat_id == chat_id && session.forget(&ids))
                }
            }
            "updateChatPermissions" => {
                let chat_id = model::int(&update["chat_id"]);
                match info.group.as_mut().filter(|g| g.chat_id == chat_id) {
                    Some(group) => {
                        group.defaults = Perms::parse(&update["permissions"]);
                        group.defaults_loaded = true;
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        };
        if changed {
            cx.notify();
        }
        let continue_gallery = self.info.gallery.as_ref().is_some_and(|session| {
            session.items.is_empty() && !session.done && !session.loading && session.error.is_none() && !session.pending_range
        });
        if continue_gallery {
            self.load_gallery_more(cx);
        }
    }
}

/// Fold a `supergroup` or `basicGroup` object into what the panel knows.
fn apply_group(group: &mut Group, about: &Value) {
    if about["status"].is_object() {
        group.role = Some(Role::parse(&about["status"]));
    }
    if group.kind != GroupKind::Basic {
        group.username = model::group_username(about).to_string().into();
        group.is_forum = about["is_forum"] == true;
    }
}

/// Fold a `supergroupFullInfo` or `basicGroupFullInfo` object in.
fn apply_group_full(group: &mut Group, full: &Value) {
    group.loaded = true;
    group.error = None;
    group.description = model::text(&full["description"]).to_string().into();
    group.invite_link = model::text(&full["invite_link"]["invite_link"]).to_string().into();
    if group.kind == GroupKind::Basic {
        let (_, members) = model::parse_members(full);
        group.admin_count = members.iter().filter(|m| m.role.is_admin()).count() as i32;
        group.basic_members = members;
        group.can_get_members = true;
    } else {
        group.admin_count = model::int(&full["administrator_count"]) as i32;
        group.can_get_members = full["can_get_members"] == true;
    }
}
