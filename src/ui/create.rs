//! Starting something new: a private chat, a group, a channel or a contact.
//!
//! This file holds the state and the actions; `view` draws the dialog and
//! `model` holds the pure logic (request building, parsing, validation).

mod model;
mod view;

use std::time::Duration;

use gpui::{
    App, ClipboardItem, Context, Entity, FocusHandle, Focusable, PathPromptOptions, ScrollStrategy, SharedString,
    Subscription, UniformListScrollHandle, Window, prelude::*,
};
use serde_json::Value;

use super::Hotline;
use crate::{
    input::{InputEvent, TextInput},
    td::{self, TdError},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Page {
    /// The three choices and the contact list.
    Start,
    GroupMembers,
    GroupDetails,
    ChannelDetails,
    /// Private or public; the channel exists from here on.
    ChannelType,
    ChannelMembers,
    Contact,
    /// People to start a secret chat with.
    SecretPeople,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Page::Start => "New Message",
            Page::GroupMembers => "Add Members",
            Page::GroupDetails => "New Group",
            Page::ChannelDetails => "New Channel",
            Page::ChannelType => "Channel Type",
            Page::ChannelMembers => "Add Subscribers",
            Page::Contact => "New Contact",
            Page::SecretPeople => "New Secret Chat",
        }
    }

    /// Pages that are a searchable list of people.
    fn lists_people(self) -> bool {
        matches!(self, Page::Start | Page::GroupMembers | Page::ChannelMembers | Page::SecretPeople)
    }

    /// Pages where people are ticked rather than opened.
    fn picks_people(self) -> bool {
        matches!(self, Page::GroupMembers | Page::ChannelMembers)
    }
}

/// One line of the people list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Row {
    Header(&'static str),
    Person(i64),
    /// A public group or channel found by its username.
    Chat(i64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Field {
    Search,
    GroupTitle,
    ChannelTitle,
    ChannelAbout,
    Username,
    FirstName,
    LastName,
    Phone,
}

/// The invite link of the channel being set up.
#[derive(Clone, Debug, PartialEq)]
enum Link {
    Unknown,
    Loading,
    Ready(SharedString),
    Failed(SharedString),
}

/// What is known about the public link being typed.
#[derive(Clone, Debug, PartialEq)]
enum Check {
    Idle,
    Checking,
    Available,
    Problem(SharedString),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhotoFor {
    Group,
    Channel,
}

#[derive(Clone, Copy, Debug)]
struct Channel {
    chat_id: i64,
    supergroup_id: i64,
}

pub struct State {
    pub open: bool,
    page: Page,
    /// Bumped whenever the dialog closes so late answers are dropped.
    generation: u64,
    /// Bumped when the account changes. An answer that outlives the dialog
    /// but not the account still gets to show what it made.
    account: u64,
    /// Fresh ids for the entrance and page-change animations.
    open_seq: u64,
    page_seq: u64,
    /// Focus for pages without a text field, so keys still reach the dialog.
    focus: FocusHandle,
    /// Move focus to the page's first field on the next frame.
    focus_pending: bool,
    /// Give focus back to the app on the next frame (the dialog closed).
    refocus_app: bool,
    /// A chat to open as soon as the store knows it.
    pending_open: Option<i64>,

    search: Entity<TextInput>,
    group_title: Entity<TextInput>,
    channel_title: Entity<TextInput>,
    channel_about: Entity<TextInput>,
    username: Entity<TextInput>,
    first_name: Entity<TextInput>,
    last_name: Entity<TextInput>,
    phone: Entity<TextInput>,

    // People
    contacts: Option<Vec<i64>>,
    contacts_loading: bool,
    contacts_error: Option<SharedString>,
    /// Bumped on every keystroke in the search field.
    query_seq: u64,
    searching: bool,
    /// Contacts Telegram's own search matched for the current query.
    found: Vec<i64>,
    /// Chats found by username for the current query.
    global: Vec<i64>,
    rows: Vec<Row>,
    rows_dirty: bool,
    scroll: UniformListScrollHandle,
    /// People ticked for the group or channel, in the order they were picked.
    selected: Vec<i64>,
    /// The contact whose chat is being opened.
    opening: Option<i64>,
    /// Bumped on every page change, so an answer about a contact clicked on
    /// an earlier page is not acted on.
    opening_seq: u64,

    // Group
    group_photo: Option<SharedString>,
    auto_delete: i32,

    // Channel
    channel_photo: Option<SharedString>,
    channel: Option<Channel>,
    public: bool,
    link: Link,
    copied_seq: u64,
    copied: bool,
    check: Check,
    check_seq: u64,
    /// The public link the channel currently has on Telegram.
    username_set: String,

    busy: bool,
    error: Option<SharedString>,

    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search"));
        let group_title = cx.new(|cx| TextInput::new(cx, "Group name"));
        let channel_title = cx.new(|cx| TextInput::new(cx, "Channel name"));
        let channel_about = cx.new(|cx| TextInput::new(cx, "Description (optional)").multiline(4));
        let username = cx.new(|cx| TextInput::new(cx, "link"));
        let first_name = cx.new(|cx| TextInput::new(cx, "First name"));
        let last_name = cx.new(|cx| TextInput::new(cx, "Last name (optional)"));
        let phone = cx.new(|cx| TextInput::new(cx, "+1 555 010 0000"));

        let fields = [
            (Field::Search, &search),
            (Field::GroupTitle, &group_title),
            (Field::ChannelTitle, &channel_title),
            (Field::ChannelAbout, &channel_about),
            (Field::Username, &username),
            (Field::FirstName, &first_name),
            (Field::LastName, &last_name),
            (Field::Phone, &phone),
        ];
        let subscriptions = fields
            .into_iter()
            .map(|(field, entity)| {
                cx.subscribe_in(entity, window, move |this, _, event, window, cx| match event {
                    InputEvent::Changed => this.create_field_changed(field, cx),
                    InputEvent::Submit => this.create_submit(cx),
                    InputEvent::Escape => this.dismiss(window, cx),
                    InputEvent::UpWhenEmpty => {}
                })
            })
            .collect();

        State {
            open: false,
            page: Page::Start,
            generation: 0,
            account: 0,
            open_seq: 0,
            page_seq: 0,
            focus: cx.focus_handle(),
            focus_pending: false,
            refocus_app: false,
            pending_open: None,
            search,
            group_title,
            channel_title,
            channel_about,
            username,
            first_name,
            last_name,
            phone,
            contacts: None,
            contacts_loading: false,
            contacts_error: None,
            query_seq: 0,
            searching: false,
            found: Vec::new(),
            global: Vec::new(),
            rows: Vec::new(),
            rows_dirty: false,
            scroll: UniformListScrollHandle::new(),
            selected: Vec::new(),
            opening: None,
            opening_seq: 0,
            group_photo: None,
            auto_delete: 0,
            channel_photo: None,
            channel: None,
            public: false,
            link: Link::Unknown,
            copied_seq: 0,
            copied: false,
            check: Check::Idle,
            check_seq: 0,
            username_set: String::new(),
            busy: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.account += 1;
        self.open = false;
        self.pending_open = None;
        self.contacts = None;
        self.forget();
    }

    /// Drop everything typed, picked and in flight. The text fields are
    /// emptied separately (`clear_fields`), since that needs the app context.
    fn forget(&mut self) {
        self.generation += 1;
        self.page = Page::Start;
        self.focus_pending = false;
        self.contacts_loading = false;
        self.contacts_error = None;
        self.query_seq += 1;
        self.searching = false;
        self.found.clear();
        self.global.clear();
        self.rows.clear();
        self.rows_dirty = false;
        self.selected.clear();
        self.opening = None;
        self.opening_seq += 1;
        self.group_photo = None;
        self.auto_delete = 0;
        self.channel_photo = None;
        self.channel = None;
        self.public = false;
        self.link = Link::Unknown;
        self.copied = false;
        self.check = Check::Idle;
        self.check_seq += 1;
        self.username_set.clear();
        self.busy = false;
        self.error = None;
    }

    fn inputs(&self) -> [&Entity<TextInput>; 8] {
        [
            &self.search,
            &self.group_title,
            &self.channel_title,
            &self.channel_about,
            &self.username,
            &self.first_name,
            &self.last_name,
            &self.phone,
        ]
    }

    fn clear_fields(&self, cx: &mut App) {
        for input in self.inputs() {
            if !input.read(cx).is_empty() {
                input.update(cx, |input, cx| input.clear(cx));
            }
        }
    }

    fn input(&self, field: Field) -> &Entity<TextInput> {
        match field {
            Field::Search => &self.search,
            Field::GroupTitle => &self.group_title,
            Field::ChannelTitle => &self.channel_title,
            Field::ChannelAbout => &self.channel_about,
            Field::Username => &self.username,
            Field::FirstName => &self.first_name,
            Field::LastName => &self.last_name,
            Field::Phone => &self.phone,
        }
    }

    fn text(&self, field: Field, cx: &App) -> String {
        self.input(field).read(cx).text().to_string()
    }

    /// The text fields of the current page, in tab order.
    fn fields(&self) -> &'static [Field] {
        match self.page {
            Page::Start | Page::GroupMembers | Page::ChannelMembers | Page::SecretPeople => &[Field::Search],
            Page::GroupDetails => &[Field::GroupTitle],
            Page::ChannelDetails => &[Field::ChannelTitle, Field::ChannelAbout],
            Page::ChannelType if self.public => &[Field::Username],
            Page::ChannelType => &[],
            Page::Contact => &[Field::FirstName, Field::LastName, Field::Phone],
        }
    }

    fn query(&self, cx: &App) -> String {
        self.search.read(cx).text().trim().to_string()
    }

    /// Whether the public link typed is one the channel can take right now.
    fn username_ready(&self, cx: &App) -> bool {
        let name = model::normalize_username(&self.text(Field::Username, cx));
        self.check == Check::Available || (!name.is_empty() && name == self.username_set)
    }
}

impl Hotline {
    pub(super) fn open_create(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.create.open {
            return;
        }
        self.menu = None;
        self.create.forget();
        self.create.clear_fields(cx);
        self.create.pending_open = None;
        self.create.refocus_app = false;
        self.create.open = true;
        self.create.open_seq += 1;
        self.load_contacts(cx);
        self.create_go(Page::Start, cx);
    }

    /// Escape: step back one page, or close from the first one.
    pub(super) fn close_create(&mut self, cx: &mut Context<Self>) {
        if !self.create.open || self.create.busy {
            return;
        }
        match self.create.page {
            Page::Start => self.create_dismiss(cx),
            Page::GroupMembers | Page::ChannelDetails | Page::Contact | Page::SecretPeople => self.create_go(Page::Start, cx),
            Page::GroupDetails => self.create_go(Page::GroupMembers, cx),
            Page::ChannelMembers => self.create_go(Page::ChannelType, cx),
            // The channel already exists; leaving shows it.
            Page::ChannelType => self.create_dismiss(cx),
        }
    }

    /// Close the dialog whatever page it is on. A channel that was already
    /// created is opened rather than left for the user to find.
    fn create_dismiss(&mut self, cx: &mut Context<Self>) {
        if !self.create.open {
            return;
        }
        let made = self.create.channel.map(|channel| channel.chat_id);
        self.create.open = false;
        self.create.forget();
        self.create.clear_fields(cx);
        self.create.refocus_app = true;
        if made.is_some() {
            self.create.pending_open = made;
        }
        cx.notify();
    }

    /// The close button. Nothing is dismissed while a request is underway.
    fn create_close_clicked(&mut self, cx: &mut Context<Self>) {
        if !self.create.busy {
            self.create_dismiss(cx);
        }
    }

    /// A click beside the dialog closes it only from its first page, with
    /// nothing underway. Later pages hold work a stray click must not throw
    /// away.
    fn create_scrim_clicked(&mut self, cx: &mut Context<Self>) {
        let create = &self.create;
        if model::scrim_closes(create.page == Page::Start, create.busy, create.opening.is_some()) {
            self.create_dismiss(cx);
        }
    }

    /// Something was made by a request that outlived the dialog: show it.
    fn create_made_late(&mut self, chat_id: i64, notice: &'static str, cx: &mut Context<Self>) {
        self.create.pending_open = Some(chat_id);
        self.show_notice(notice, cx);
        cx.notify();
    }

    /// Close the dialog and land in a chat.
    fn create_finish(&mut self, chat_id: i64, notice: Option<String>, cx: &mut Context<Self>) {
        self.create_dismiss(cx);
        self.create.pending_open = Some(chat_id);
        if let Some(notice) = notice {
            self.show_notice(notice, cx);
        }
        cx.notify();
    }

    fn create_go(&mut self, page: Page, cx: &mut Context<Self>) {
        let create = &mut self.create;
        create.page = page;
        create.page_seq += 1;
        create.error = None;
        create.opening = None;
        create.opening_seq += 1;
        create.focus_pending = true;
        if page == Page::Start {
            create.selected.clear();
        }
        if page.lists_people() {
            // Each list starts unfiltered, at the top.
            create.query_seq += 1;
            create.searching = false;
            create.found.clear();
            create.global.clear();
            create.search.update(cx, |input, cx| input.clear(cx));
            create.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.rebuild_create_rows(cx);
        cx.notify();
    }

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn create_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        let kind = update["@type"].as_str().unwrap_or("");
        // People and chats named by an answer can reach the store just after
        // it. Only those the list shows are worth rebuilding it for.
        if self.create.open && !self.create.rows_dirty && matches!(kind, "updateUser" | "updateNewChat") {
            let create = &self.create;
            let listed = if kind == "updateUser" {
                let user_id = update["user"]["id"].as_i64().unwrap_or(0);
                model::lists_user(create.contacts.as_deref(), &create.found, user_id)
                    || create.global.iter().any(|chat| self.store.chats.get(chat).and_then(|c| c.user_id()) == Some(user_id))
            } else {
                create.global.contains(&update["chat"]["id"].as_i64().unwrap_or(0))
            };
            if listed {
                self.create.rows_dirty = true;
                cx.notify();
            }
        }
        if self.create.pending_open.is_some() && kind == "updateNewChat" {
            cx.notify();
        }
    }

    /// Send a request and hand its answer to `apply` on the UI thread, unless
    /// the dialog was closed in the meantime.
    fn create_request(
        &mut self,
        request: Value,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, Result<Value, TdError>, &mut Context<Self>) + 'static,
    ) {
        let generation = self.create.generation;
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.create.generation == generation {
                    apply(this, result, cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // -- people -----------------------------------------------------------------

    fn load_contacts(&mut self, cx: &mut Context<Self>) {
        self.create.contacts_loading = true;
        self.create.contacts_error = None;
        self.create_request(model::contacts(), cx, |this, result, cx| {
            this.create.contacts_loading = false;
            match result {
                Ok(users) => this.create.contacts = Some(model::user_ids(&users)),
                Err(error) => this.create.contacts_error = Some(model::friendly_error(&error).into()),
            }
            this.rebuild_create_rows(cx);
        });
    }

    /// Work out the lines of the people list from what is known right now.
    fn rebuild_create_rows(&mut self, cx: &App) {
        let create = &self.create;
        let (users, me) = (&self.store.users, self.store.me);
        let query = create.query(cx);
        let picking = create.page.picks_people();
        // Secret chats can't be had with bots, nor with groups.
        let secret = create.page == Page::SecretPeople;
        let no_bots = create.page == Page::ChannelMembers || secret;

        let contacts = create.contacts.as_deref().unwrap_or(&[]);
        let people = model::filter_people(contacts, &create.found, users, me, &query);
        let mut rows: Vec<Row> = people.iter().map(|id| Row::Person(*id)).collect();

        let mut global = Vec::new();
        for chat_id in &create.global {
            let Some(chat) = self.store.chats.get(chat_id) else { continue };
            let row = match chat.user_id() {
                Some(user) => {
                    let bot = users.get(&user).is_some_and(|u| u.is_bot);
                    if people.contains(&user) || !model::listable(users, me, user) || (no_bots && bot) {
                        continue;
                    }
                    Row::Person(user)
                }
                None if picking || secret => continue,
                None => Row::Chat(*chat_id),
            };
            if !global.contains(&row) {
                global.push(row);
            }
        }
        if !global.is_empty() {
            rows.push(Row::Header("Global search"));
            rows.extend(global);
        }
        self.create.rows = rows;
        self.create.rows_dirty = false;
    }

    fn create_search_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.create.query(cx);
        let create = &mut self.create;
        create.query_seq += 1;
        let seq = create.query_seq;
        let generation = create.generation;
        create.found.clear();
        create.global.clear();
        create.error = None;
        create.searching = !query.is_empty();
        create.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.rebuild_create_rows(cx);
        cx.notify();
        if query.is_empty() {
            return;
        }

        // Matching contacts are shown at once; Telegram's own search and the
        // public lookup follow once typing pauses.
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(180)).await;
            let current = move |this: &Self| this.create.query_seq == seq && this.create.generation == generation;
            if !this.update(cx, |this, _| current(this)).unwrap_or(false) {
                return;
            }
            let contacts = td.request(model::search_contacts(&query));
            let username = model::username_query(&query);
            let exact = username.as_ref().map(|name| td.request(model::public_chat(name)));
            let public = username.as_ref().map(|name| td.request(model::public_chats(name)));

            let found = contacts.await.map(|users| model::user_ids(&users)).unwrap_or_default();
            this.update(cx, |this, cx| {
                if current(this) {
                    this.create.found = found;
                    this.rebuild_create_rows(cx);
                    cx.notify();
                }
            })
            .ok();

            let mut global = Vec::new();
            if let Some(exact) = exact {
                if let Some((chat_id, _)) = exact.await.ok().and_then(|chat| model::chat_identity(&chat)) {
                    global.push(chat_id);
                }
            }
            if let Some(public) = public {
                for chat_id in public.await.map(|chats| model::chat_ids(&chats)).unwrap_or_default() {
                    if !global.contains(&chat_id) {
                        global.push(chat_id);
                    }
                }
            }
            this.update(cx, |this, cx| {
                if current(this) {
                    this.create.global = global;
                    this.create.searching = false;
                    this.rebuild_create_rows(cx);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// A line of the people list was clicked, or Enter chose the first one.
    fn create_activate(&mut self, row: Row, cx: &mut Context<Self>) {
        if self.create.busy {
            return;
        }
        match row {
            Row::Header(_) => {}
            Row::Chat(chat_id) => self.create_finish(chat_id, None, cx),
            Row::Person(user_id) if self.create.page.picks_people() => self.toggle_selected(user_id, cx),
            Row::Person(user_id) => self.open_person(user_id, cx),
        }
    }

    fn toggle_selected(&mut self, user_id: i64, cx: &mut Context<Self>) {
        let create = &mut self.create;
        create.error = None;
        match create.selected.iter().position(|id| *id == user_id) {
            Some(ix) => {
                create.selected.remove(ix);
            }
            None => create.selected.push(user_id),
        }
        // Picking someone answers the search that found them.
        if !create.search.read(cx).is_empty() {
            create.search.update(cx, |input, cx| input.clear(cx));
            self.create_search_changed(cx);
        }
        self.create.focus_pending = true;
        cx.notify();
    }

    fn open_person(&mut self, user_id: i64, cx: &mut Context<Self>) {
        if self.create.opening.is_some() {
            return;
        }
        self.create.opening = Some(user_id);
        self.create.error = None;
        cx.notify();
        let seq = self.create.opening_seq;
        let request = if self.create.page == Page::SecretPeople {
            Self::new_secret_chat_request(user_id)
        } else {
            model::private_chat(user_id)
        };
        self.create_request(request, cx, move |this, result, cx| {
            // The dialog moved to another page meanwhile: not wanted any more.
            if this.create.opening_seq != seq {
                return;
            }
            this.create.opening = None;
            match result.map(|chat| model::chat_identity(&chat)) {
                Ok(Some((chat_id, _))) => this.create_finish(chat_id, None, cx),
                Ok(None) => this.create.error = Some("Couldn't open that chat.".into()),
                Err(error) => this.create.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    // -- fields and keys ----------------------------------------------------------

    fn create_field_changed(&mut self, field: Field, cx: &mut Context<Self>) {
        if !self.create.open {
            return;
        }
        match field {
            Field::Search => return self.create_search_changed(cx),
            Field::Username => self.check_username(cx),
            Field::Phone => {
                // Space the number the way its country writes it, as it is typed.
                let current = self.create.text(Field::Phone, cx);
                let formatted = td::format_phone(&current);
                // Leave a trailing space alone so deleting across a gap works.
                if formatted != current && formatted != current.trim_end() {
                    self.create.phone.update(cx, |input, cx| input.set_text(formatted, cx));
                }
            }
            _ => {}
        }
        self.create.error = None;
        cx.notify();
    }

    /// Enter: the page's main action.
    fn create_submit(&mut self, cx: &mut Context<Self>) {
        if !self.create.open || self.create.busy {
            return;
        }
        let first = self.create.rows.iter().copied().find(|row| !matches!(row, Row::Header(_)));
        let typed = !self.create.query(cx).is_empty();
        match self.create.page {
            Page::Start | Page::SecretPeople => {
                if let Some(row) = first.filter(|_| typed) {
                    self.create_activate(row, cx);
                }
            }
            Page::GroupMembers | Page::ChannelMembers if typed => {
                if let Some(row) = first {
                    self.create_activate(row, cx);
                }
            }
            _ => self.create_primary(cx),
        }
    }

    /// The page's main button.
    fn create_primary(&mut self, cx: &mut Context<Self>) {
        if !self.create.open || self.create.busy {
            return;
        }
        match self.create.page {
            Page::Start | Page::SecretPeople => {}
            Page::GroupMembers => self.create_go(Page::GroupDetails, cx),
            Page::GroupDetails => self.create_group(cx),
            Page::ChannelDetails => self.create_channel(cx),
            Page::ChannelType => self.confirm_channel_type(cx),
            Page::ChannelMembers => self.add_subscribers(cx),
            Page::Contact => self.add_contact(cx),
        }
    }

    /// Tab and Shift-Tab move between the page's fields.
    fn create_tab(&mut self, backwards: bool, window: &mut Window, cx: &mut Context<Self>) {
        let fields = self.create.fields();
        if fields.is_empty() {
            return;
        }
        let focused = fields.iter().position(|field| self.create.input(*field).focus_handle(cx).is_focused(window));
        let next = match focused {
            Some(ix) if backwards => (ix + fields.len() - 1) % fields.len(),
            Some(ix) => (ix + 1) % fields.len(),
            None => 0,
        };
        window.focus(&self.create.input(fields[next]).focus_handle(cx), cx);
        cx.notify();
    }

    // -- photos -------------------------------------------------------------------

    fn pick_create_photo(&mut self, target: PhotoFor, cx: &mut Context<Self>) {
        if self.create.busy {
            return;
        }
        let generation = self.create.generation;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let path = path.to_string_lossy().to_string();
            this.update(cx, |this, cx| {
                if this.create.generation != generation {
                    return;
                }
                if model::is_photo_path(&path) {
                    this.create.error = None;
                    this.set_create_photo(target, Some(path.into()));
                } else {
                    this.create.error = Some("Choose a JPEG or PNG image.".into());
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn set_create_photo(&mut self, target: PhotoFor, photo: Option<SharedString>) {
        match target {
            PhotoFor::Group => self.create.group_photo = photo,
            PhotoFor::Channel => self.create.channel_photo = photo,
        }
    }

    // -- group --------------------------------------------------------------------

    fn create_group(&mut self, cx: &mut Context<Self>) {
        if self.create.busy {
            return;
        }
        let title = self.create.text(Field::GroupTitle, cx);
        if let Some(problem) = model::title_problem(&title) {
            self.create.error = Some(problem.into());
            cx.notify();
            return;
        }
        self.create.busy = true;
        self.create.error = None;
        cx.notify();

        let request = model::new_group(&title, &self.create.selected, self.create.auto_delete);
        let photo = self.create.group_photo.clone();
        let (generation, account) = (self.create.generation, self.create.account);
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let created = td.request(request).await;
            let mut photo_problem = None;
            if let (Ok(created), Some(path)) = (&created, &photo) {
                let chat_id = created["chat_id"].as_i64().unwrap_or(0);
                if let Err(error) = td.request(model::chat_photo(chat_id, path)).await {
                    photo_problem = Some(model::friendly_error(&error));
                }
            }
            this.update(cx, |this, cx| {
                if this.create.generation == generation {
                    this.group_created(created, photo_problem, cx);
                } else if this.create.account == account {
                    let made = created.ok().and_then(|created| created["chat_id"].as_i64()).filter(|id| *id != 0);
                    if let Some(chat_id) = made {
                        this.create_made_late(chat_id, "Group created", cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn group_created(&mut self, created: Result<Value, TdError>, photo_problem: Option<String>, cx: &mut Context<Self>) {
        self.create.busy = false;
        let created = match created {
            Ok(created) => created,
            Err(error) => {
                self.create.error = Some(model::friendly_error(&error).into());
                cx.notify();
                return;
            }
        };
        let Some(chat_id) = created["chat_id"].as_i64().filter(|id| *id != 0) else {
            self.create.error = Some("Telegram didn't say which group it created.".into());
            cx.notify();
            return;
        };
        let mut notes: Vec<String> = self.refused_notice(&created).into_iter().collect();
        if let Some(problem) = photo_problem {
            notes.push(format!("The group was created, but its photo wasn't set. {problem}"));
        }
        self.create_finish(chat_id, (!notes.is_empty()).then(|| notes.join(" ")), cx);
    }

    /// Names the people Telegram wouldn't add, if any.
    fn refused_notice(&self, answer: &Value) -> Option<String> {
        let names: Vec<String> = model::refused(answer)
            .iter()
            .map(|refused| match self.store.users.get(&refused.user_id) {
                Some(user) if !user.first_name.is_empty() => user.first_name.to_string(),
                _ => "someone".to_string(),
            })
            .collect();
        model::refused_notice(&names)
    }

    // -- channel ------------------------------------------------------------------

    fn create_channel(&mut self, cx: &mut Context<Self>) {
        if self.create.busy || self.create.channel.is_some() {
            return;
        }
        let title = self.create.text(Field::ChannelTitle, cx);
        let about = self.create.text(Field::ChannelAbout, cx);
        let problem = model::title_problem(&title)
            .or((about.trim().chars().count() > model::ABOUT_LIMIT).then_some("The description is too long."));
        if let Some(problem) = problem {
            self.create.error = Some(problem.into());
            cx.notify();
            return;
        }
        self.create.busy = true;
        self.create.error = None;
        cx.notify();

        let request = model::new_channel(&title, &about);
        let photo = self.create.channel_photo.clone();
        let (generation, account) = (self.create.generation, self.create.account);
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let created = td.request(request).await;
            let mut photo_problem = None;
            if let (Some((chat_id, _)), Some(path)) = (created.as_ref().ok().and_then(model::chat_identity), &photo) {
                if let Err(error) = td.request(model::chat_photo(chat_id, path)).await {
                    photo_problem = Some(model::friendly_error(&error));
                }
            }
            this.update(cx, |this, cx| {
                if this.create.generation == generation {
                    this.channel_created(created, photo_problem, cx);
                } else if this.create.account == account {
                    if let Some((chat_id, _)) = created.as_ref().ok().and_then(model::chat_identity) {
                        this.create_made_late(chat_id, "Channel created", cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    fn channel_created(&mut self, created: Result<Value, TdError>, photo_problem: Option<String>, cx: &mut Context<Self>) {
        self.create.busy = false;
        let identity = match created {
            Ok(chat) => model::chat_identity(&chat).filter(|(_, supergroup_id)| *supergroup_id != 0),
            Err(error) => {
                self.create.error = Some(model::friendly_error(&error).into());
                cx.notify();
                return;
            }
        };
        let Some((chat_id, supergroup_id)) = identity else {
            self.create.error = Some("Telegram didn't say which channel it created.".into());
            cx.notify();
            return;
        };
        self.create.channel = Some(Channel { chat_id, supergroup_id });
        self.create.public = false;
        self.create_go(Page::ChannelType, cx);
        if let Some(problem) = photo_problem {
            self.create.error = Some(format!("The channel was created, but its photo wasn't set. {problem}").into());
        }
        self.load_invite_link(cx);
    }

    /// The channel's invite link: the one it has, or a new one if it has none.
    fn load_invite_link(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.create.channel else { return };
        if self.create.link == Link::Loading {
            return;
        }
        self.create.link = Link::Loading;
        cx.notify();
        let generation = self.create.generation;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let known = td.request(model::full_info(channel.supergroup_id)).await.ok().and_then(|info| model::invite_link(&info));
            let link = match known {
                Some(link) => Link::Ready(link.into()),
                None => match td.request(model::primary_link(channel.chat_id)).await {
                    Ok(answer) => match model::invite_link(&answer) {
                        Some(link) => Link::Ready(link.into()),
                        None => Link::Failed("Telegram didn't return an invite link.".into()),
                    },
                    Err(error) => Link::Failed(model::friendly_error(&error).into()),
                },
            };
            this.update(cx, |this, cx| {
                if this.create.generation == generation {
                    this.create.link = link;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn copy_invite_link(&mut self, cx: &mut Context<Self>) {
        let Link::Ready(link) = &self.create.link else { return };
        cx.write_to_clipboard(ClipboardItem::new_string(link.to_string()));
        self.create.copied = true;
        self.create.copied_seq += 1;
        let seq = self.create.copied_seq;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            this.update(cx, |this, cx| {
                if this.create.copied_seq == seq && this.create.copied {
                    this.create.copied = false;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn set_channel_public(&mut self, public: bool, cx: &mut Context<Self>) {
        if self.create.busy || self.create.public == public {
            return;
        }
        self.create.public = public;
        self.create.error = None;
        self.create.focus_pending = true;
        if public {
            self.check_username(cx);
        } else if self.create.link == Link::Unknown || matches!(self.create.link, Link::Failed(_)) {
            self.load_invite_link(cx);
        }
        cx.notify();
    }

    /// Judge the public link being typed: first here, then by asking Telegram
    /// once typing pauses.
    fn check_username(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.create.channel else { return };
        let name = model::normalize_username(&self.create.text(Field::Username, cx));
        let create = &mut self.create;
        create.check_seq += 1;
        let seq = create.check_seq;
        let generation = create.generation;
        if name.is_empty() {
            create.check = Check::Idle;
            return;
        }
        if let Some(problem) = model::username_problem(&name) {
            create.check = Check::Problem(problem.into());
            return;
        }
        if name == create.username_set {
            create.check = Check::Available;
            return;
        }
        create.check = Check::Checking;
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(300)).await;
            let current = move |this: &Self| this.create.check_seq == seq && this.create.generation == generation;
            if !this.update(cx, |this, _| current(this)).unwrap_or(false) {
                return;
            }
            let verdict = td.request(model::check_username(channel.chat_id, &name)).await;
            this.update(cx, |this, cx| {
                if current(this) {
                    this.create.check = match verdict {
                        Ok(answer) => match model::username_verdict(&answer) {
                            Ok(()) => Check::Available,
                            Err(problem) => Check::Problem(problem.into()),
                        },
                        Err(error) => Check::Problem(model::friendly_error(&error).into()),
                    };
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// "Next" on the type page: make the channel public or private as chosen.
    fn confirm_channel_type(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.create.channel else { return };
        if self.create.busy {
            return;
        }
        let wanted = if self.create.public {
            let name = model::normalize_username(&self.create.text(Field::Username, cx));
            if let Some(problem) = model::username_problem(&name) {
                self.create.error = Some(problem.into());
                cx.notify();
                return;
            }
            if matches!(self.create.check, Check::Problem(_)) {
                return;
            }
            name
        } else {
            String::new()
        };
        if wanted == self.create.username_set {
            self.create_go(Page::ChannelMembers, cx);
            return;
        }
        self.create.busy = true;
        self.create.error = None;
        cx.notify();
        self.create_request(model::set_username(channel.supergroup_id, &wanted), cx, move |this, result, cx| {
            this.create.busy = false;
            match result {
                Ok(_) => {
                    this.create.username_set = wanted;
                    this.create_go(Page::ChannelMembers, cx);
                }
                Err(error) => this.create.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    /// "Add" or "Skip" on the subscribers page.
    fn add_subscribers(&mut self, cx: &mut Context<Self>) {
        let Some(channel) = self.create.channel else { return };
        if self.create.busy {
            return;
        }
        if self.create.selected.is_empty() {
            self.create_finish(channel.chat_id, None, cx);
            return;
        }
        self.create.busy = true;
        self.create.error = None;
        cx.notify();
        let request = model::add_members(channel.chat_id, &self.create.selected);
        self.create_request(request, cx, move |this, result, cx| {
            this.create.busy = false;
            match result {
                Ok(answer) => {
                    let notice = this.refused_notice(&answer);
                    this.create_finish(channel.chat_id, notice, cx);
                }
                Err(error) => this.create.error = Some(model::friendly_error(&error).into()),
            }
        });
    }

    // -- contact ------------------------------------------------------------------

    fn add_contact(&mut self, cx: &mut Context<Self>) {
        if self.create.busy {
            return;
        }
        let first = self.create.text(Field::FirstName, cx);
        let last = self.create.text(Field::LastName, cx);
        let phone = self.create.text(Field::Phone, cx);
        if first.trim().is_empty() {
            self.create.error = Some("Enter a first name.".into());
            cx.notify();
            return;
        }
        if !model::phone_plausible(&phone) {
            self.create.error = Some("Enter the full phone number, including the country code.".into());
            cx.notify();
            return;
        }
        self.create.busy = true;
        self.create.error = None;
        cx.notify();

        let request = model::import_contact(&first, &last, &phone);
        let (generation, account) = (self.create.generation, self.create.account);
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            // Ok(None): the number has no Telegram account.
            let outcome: Result<Option<i64>, TdError> = async {
                let imported = td.request(request).await?;
                let Some(user_id) = model::imported_user(&imported) else { return Ok(None) };
                let chat = td.request(model::private_chat(user_id)).await?;
                Ok(model::chat_identity(&chat).map(|(chat_id, _)| chat_id))
            }
            .await;
            this.update(cx, |this, cx| {
                if this.create.generation != generation {
                    if let (true, Ok(Some(chat_id))) = (this.create.account == account, outcome) {
                        this.create_made_late(chat_id, "Contact added", cx);
                    }
                    return;
                }
                this.create.busy = false;
                match outcome {
                    Ok(Some(chat_id)) => this.create_finish(chat_id, Some("Contact added".into()), cx),
                    Ok(None) => {
                        this.create.error =
                            Some("That number isn't on Telegram. Check it, including the country code.".into());
                    }
                    Err(error) => this.create.error = Some(model::friendly_error(&error).into()),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}
