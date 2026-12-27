//! Conversation features beyond plain messages: membership, pinned messages,
//! jumping to a message, forwarding, mentions, Telegram links, comment
//! threads and delete options. Rendering of the dialogs lives in `overlay`.

pub(crate) mod logic;
mod find;
pub(super) mod overlay;

use std::{collections::HashMap, ops::Range, sync::Arc, time::Duration};

use crate::theme::px;
use gpui::{AnyWindowHandle, App, AppContext, Context, Entity, Focusable, ListOffset, ScrollHandle, SharedString, Subscription, Window};
use serde_json::{Value, json};

use logic::TgLink;
pub(super) use logic::{BottomBar, Gone};
pub(super) use overlay::dialog_row;
pub(super) const FIND_HEIGHT: f32 = 42.;
const FIND_FILTERS: f32 = 26.;

/// Toast offset for the find bar. The filter chips add a row only while one is set.
pub(super) fn find_bar_height(filtered: bool) -> f32 {
    FIND_HEIGHT + if filtered { FIND_FILTERS } else { 0. }
}

use super::Hotline;
use crate::{
    input::{InputEvent, TextInput},
    store::{Chat, ChatKind, ListKey, Membership, Message, Origin, Sender, Sending, Thread},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum FindPanel {
    #[default]
    Closed,
    Sender,
    Content,
    Date,
}

#[derive(Default)]
struct SearchResults {
    query: String,
    ids: Vec<i64>,
    current: usize,
    total: usize,
    next: i64,
    loading: bool,
    failed: bool,
    sender: Option<find::FindSender>,
    sender_name: SharedString,
    content: find::ContentFilter,
    /// Inclusive local Unix seconds for the day to jump to or keep.
    day: Option<(i32, i32)>,
    day_empty: bool,
}

struct FindPerson {
    sender: Option<find::FindSender>,
    name: SharedString,
    photo: Option<i32>,
    accent: i32,
}

/// A message summary for the pinned bar and pin list.
pub(super) struct Pin {
    pub id: i64,
    pub text: SharedString,
    pub sender: SharedString,
    pub date: i64,
}

pub(super) struct MentionItem {
    pub user_id: i64,
    pub name: SharedString,
    pub first_name: SharedString,
    pub username: SharedString,
    pub photo: Option<i32>,
    pub accent: i32,
}

/// The member list offered while an "@name" is being typed.
pub(super) struct MentionPopup {
    /// Bytes of the composer text from the "@" to the caret.
    range: Range<usize>,
    query: String,
    pub items: Vec<MentionItem>,
    pub selected: usize,
}

pub(super) struct Forward {
    from_chat: i64,
    ids: Vec<i64>,
    /// Saved Messages, then recent chats that can be written to.
    base: Vec<i64>,
    results: Option<Vec<i64>>,
    selected: usize,
    scroll: ScrollHandle,
    seq: u64,
    /// Bumped when the dialog is replaced or the account changes.
    generation: u64,
    sending: bool,
    error: Option<SharedString>,
    /// Chats and forum topics chosen, in pick order.
    pub(super) dests: Vec<logic::ForwardDest>,
    /// Source messages captured when the dialog opened, so a later chat does not change the preview.
    pub(super) items: Vec<logic::ForwardItem>,
    /// Source ids already accepted at each destination. A retry sends only the rest.
    accepted: Vec<(logic::ForwardDest, Vec<i64>)>,
    /// `send_copy` and `remove_caption` from the first send. Later tries keep them.
    locked: Option<(bool, bool)>,
    pub(super) hide_sender: bool,
    pub(super) remove_caption: bool,
    /// The chosen destinations, with the send options, before anything is sent.
    pub(super) review: bool,
    /// A forum was picked: its topics are offered next.
    pub(super) forum: Option<i64>,
    /// The search text while topics are offered, lower case.
    pub(super) topic_query: String,
}

impl Forward {
    fn shown(&self) -> &[i64] {
        self.results.as_deref().unwrap_or(&self.base)
    }
}

/// What an invite link leads to, before joining.
pub(super) struct Invite {
    link: String,
    title: SharedString,
    description: SharedString,
    photo: Option<i32>,
    accent: i32,
    members: i32,
    channel: bool,
    /// Joining sends a request an admin has to approve.
    request: bool,
    busy: bool,
    error: Option<SharedString>,
}

pub(super) struct DeleteDialog {
    chat_id: i64,
    message_id: i64,
    for_all: bool,
    for_self: bool,
    /// Offer to delete everything this member sent (group admins only).
    sender: Option<(i64, SharedString)>,
}

/// What Telegram allows for one message.
#[derive(Clone, Copy)]
pub(super) struct Props {
    pub edit: bool,
    pub pin: bool,
    pub forward: bool,
    pub copy: bool,
    pub reply: bool,
    pub delete_self: bool,
    pub delete_all: bool,
    /// The message has text Telegram can translate.
    pub translate: bool,
    /// `getMessageLink` is allowed for this message.
    pub link: bool,
    /// `reportChat` may be offered.
    pub report: bool,
    /// `reportSupergroupSpam` may be offered.
    pub spam: bool,
}

/// Names picked from the member list for a text not sent yet, and that text.
#[derive(Default)]
pub(super) struct PickedMentions(Vec<logic::PendingMention>, String);

pub struct State {
    window: AnyWindowHandle,
    /// Chat the per-chat state below belongs to.
    chat_id: i64,

    /// Newest first.
    pub(super) pinned: Vec<Pin>,
    pub(super) pinned_ix: usize,
    pinned_seq: u64,
    /// How many messages are pinned, loaded or not.
    pinned_total: usize,
    /// Where the next page of pins starts; 0 once all are loaded.
    pub(super) pinned_next: i64,
    pub(super) pinned_more_busy: bool,
    /// The list of all pinned messages is open.
    pub(super) pins_open: bool,
    find_input: Entity<TextInput>,
    find_results: Option<SearchResults>,
    find_seq: u64,
    find_panel: FindPanel,
    find_popup_at: gpui::Point<gpui::Pixels>,
    find_calendar: super::calendar::Calendar,
    find_sender_input: Entity<TextInput>,
    find_sender_seq: u64,
    find_senders: Vec<FindPerson>,
    pub(super) pins_scroll: ScrollHandle,
    /// (Chat, topic) -> newest pinned message when the user hid the bar.
    pinned_hidden: HashMap<logic::PinPlace, i64>,

    /// Administrators of the open group: user -> title to show.
    admins: HashMap<i64, SharedString>,

    /// A message to show once its chat is open.
    pending_jump: Option<(i64, i64)>,
    jump_seq: u64,
    /// Message that was just jumped to; it flashes briefly.
    pub(super) highlight: Option<i64>,
    highlight_seq: u64,

    pub(super) mention: Option<MentionPopup>,
    mention_seq: u64,
    /// Names inserted for people without usernames, who they stand for and
    /// where in the composer text they are.
    text_mentions: Vec<logic::PendingMention>,
    /// The composer text those positions refer to.
    mention_text: String,
    composer_sub: Option<Subscription>,
    mention_jump_busy: bool,

    pub(super) forward: Option<Forward>,
    forward_gen: u64,
    forward_search: Entity<TextInput>,
    pub(super) invite: Option<Invite>,
    pub(super) delete: Option<DeleteDialog>,

    /// Properties of the message the context menu is open on.
    props: Option<(i64, Props)>,
    /// A notice that offers to open a chat: (notice number, chat).
    notice_action: Option<(u64, i64)>,
    pub(super) joining: Option<i64>,
    comments_busy: bool,
    /// "Delete chat" under a chat we are no longer in was clicked once and
    /// waits for its confirming click.
    pub(super) delete_chat_armed: Option<i64>,
    delete_chat_seq: u64,
    deleting_chat: Option<i64>,
    /// Bumped when a chat opens; its first fetches wait a moment for it.
    opened_seq: u64,
    /// Chat whose pinned messages are about to be fetched again.
    pinned_reload: Option<i64>,

    _subscriptions: Vec<Subscription>,
}

impl State {
    pub fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let find_input = cx.new(|cx| TextInput::new(cx, "Search messages"));
        let find_sub = cx.subscribe_in(&find_input, window, |this, _, event, window, cx| {
            if this.convo.find_results.is_some() {
                match event {
                    InputEvent::Changed => this.find_messages(0, cx),
                    InputEvent::Submit => this.step_find(true, cx),
                    InputEvent::Escape => this.close_find(window, cx),
                    InputEvent::UpWhenEmpty => {}
                }
            }
        });
        let find_sender_input = cx.new(|cx| TextInput::new(cx, "Search people"));
        let sender_sub = cx.subscribe_in(&find_sender_input, window, |this, _, event, window, cx| {
            if this.convo.find_panel != FindPanel::Sender {
                return;
            }
            match event {
                InputEvent::Changed => this.refresh_find_senders(cx),
                InputEvent::Submit => this.pick_find_sender(this.convo.find_senders.iter().position(|p| p.sender.is_some()).unwrap_or(0), window, cx),
                InputEvent::Escape => {
                    this.convo.find_panel = FindPanel::Closed;
                    this.convo.find_sender_seq += 1;
                    window.focus(&this.convo.find_input.focus_handle(cx), cx);
                    cx.notify();
                }
                InputEvent::UpWhenEmpty => {}
            }
        });
        let forward_search = cx.new(|cx| TextInput::new(cx, "Search chats"));
        let subscription = cx.subscribe_in(&forward_search, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.forward_search_changed(cx),
            InputEvent::Submit => {
                if this.convo.forward.as_ref().is_some_and(|f| f.review) {
                    this.forward_confirm(cx);
                } else {
                    this.forward_pick_selected(cx);
                }
            }
            InputEvent::Escape => {
                if this.convo.forward.as_ref().is_some_and(|f| f.review) {
                    this.forward_leave_review(cx);
                } else if this.convo.forward.as_ref().is_some_and(|f| f.forum.is_some()) {
                    this.forward_back(cx);
                } else {
                    this.close_forward(window, cx);
                }
            }
            InputEvent::UpWhenEmpty => {}
        });
        State {
            window: window.window_handle(),
            chat_id: 0,
            pinned: Vec::new(),
            pinned_ix: 0,
            pinned_seq: 0,
            pinned_total: 0,
            pinned_next: 0,
            pinned_more_busy: false,
            pins_open: false,
            find_input,
            find_results: None,
            find_seq: 0,
            find_panel: FindPanel::Closed,
            find_popup_at: gpui::point(crate::theme::px(0.), crate::theme::px(0.)),
            find_calendar: super::calendar::Calendar::default(),
            find_sender_input,
            find_sender_seq: 0,
            find_senders: Vec::new(),
            pins_scroll: ScrollHandle::new(),
            pinned_hidden: HashMap::new(),
            admins: HashMap::new(),
            pending_jump: None,
            jump_seq: 0,
            highlight: None,
            highlight_seq: 0,
            mention: None,
            mention_seq: 0,
            text_mentions: Vec::new(),
            mention_text: String::new(),
            composer_sub: None,
            mention_jump_busy: false,
            forward: None,
            forward_gen: 0,
            forward_search,
            invite: None,
            delete: None,
            props: None,
            notice_action: None,
            joining: None,
            comments_busy: false,
            delete_chat_armed: None,
            delete_chat_seq: 0,
            deleting_chat: None,
            opened_seq: 0,
            pinned_reload: None,
            _subscriptions: vec![subscription, find_sub, sender_sub],
        }
    }

    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.chat_id = 0;
        self.pinned.clear();
        self.pinned_ix = 0;
        self.pinned_seq += 1;
        self.forget_pinned_pages();
        self.pins_open = false;
        self.find_results = None;
        self.find_seq += 1;
        self.find_panel = FindPanel::Closed;
        self.find_sender_seq += 1;
        self.find_senders.clear();
        self.pinned_hidden.clear();
        self.admins.clear();
        self.pending_jump = None;
        self.jump_seq += 1;
        self.highlight = None;
        self.mention = None;
        self.mention_seq += 1;
        self.text_mentions.clear();
        self.mention_jump_busy = false;
        self.forward = None;
        self.forward_gen += 1;
        self.invite = None;
        self.delete = None;
        self.props = None;
        self.notice_action = None;
        self.joining = None;
        self.comments_busy = false;
        self.delete_chat_armed = None;
        self.delete_chat_seq += 1;
        self.deleting_chat = None;
        self.opened_seq += 1;
        self.pinned_reload = None;
    }

    /// The pins are gone or about to be fetched afresh: so is their paging.
    fn forget_pinned_pages(&mut self) {
        self.pinned_total = 0;
        self.pinned_next = 0;
        self.pinned_more_busy = false;
    }
}

/// How long a chat has to stay open before its extras are fetched, and how
/// long a burst of pin changes is gathered into one reload.
const SETTLE: Duration = Duration::from_millis(150);

/// Small helpers on JSON that TDLib returns.
fn int(v: &Value) -> i64 {
    match v {
        Value::Number(n) => n.as_i64().unwrap_or(0),
        Value::String(s) => s.parse().unwrap_or(0),
        _ => 0,
    }
}

impl Hotline {
    // -- plumbing -----------------------------------------------------------

    /// Run `f` with the window, from somewhere that has none (a finished
    /// request, an update). Runs on the next turn of the event loop.
    /// A switch or lock in between drops the window work so a hidden account
    /// cannot focus or navigate the shared window. A queued jump is cleared
    /// with it; other state belongs to the caller, ahead of this call.
    pub(super) fn in_window(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let handle = self.convo.window;
        cx.spawn(async move |this, cx| {
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !account_in_front(this.account_active, this.app_lock.locked) {
                            this.convo.pending_jump = None;
                            return;
                        }
                        f(this, window, cx);
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    /// Sees every TDLib update, after the store has applied it.
    pub(super) fn convo_update(&mut self, update: &Value, cx: &mut Context<Self>) {
        let Some(kind) = update["@type"].as_str() else { return };
        match kind {
            "updateMessageIsPinned" => {
                if int(&update["chat_id"]) == self.convo.chat_id && self.pins_here() {
                    self.reload_pinned_soon(cx);
                }
            }
            "updateMessageContent" => {
                let id = int(&update["message_id"]);
                if int(&update["chat_id"]) == self.convo.chat_id && self.convo.pinned.iter().any(|p| p.id == id) {
                    self.load_pinned(cx);
                }
            }
            "updateDeleteMessages" => {
                if int(&update["chat_id"]) == self.convo.chat_id && !update["from_cache"].as_bool().unwrap_or(false) {
                    let deleted: Vec<i64> = update["message_ids"].as_array().into_iter().flatten().map(int).collect();
                    if !self.convo.pinned.is_empty() {
                        let before = self.convo.pinned.len();
                        self.convo.pinned.retain(|p| !deleted.contains(&p.id));
                        if self.convo.pinned.len() != before {
                            let gone = before - self.convo.pinned.len();
                            self.convo.pinned_total = self.convo.pinned_total.saturating_sub(gone);
                            self.convo.pinned_ix = self.convo.pinned_ix.min(self.convo.pinned.len().saturating_sub(1));
                            cx.notify();
                        }
                    }
                    match self.find_sources_deleted(&deleted, cx) {
                        Some(find::DeletedFind::Moved(id)) => self.jump_in_open(id, cx),
                        Some(find::DeletedFind::Empty) => self.show_notice("That message is no longer available.", cx),
                        _ => {}
                    }
                }
            }
            "updateNewMessage" => {
                // Our own message while looking at old history: go to it.
                let message = &update["message"];
                let detached = self.store.open.as_ref().is_some_and(|o| {
                    o.chat_id == int(&message["chat_id"])
                        && !o.at_tail
                        && !o.topic_list
                        && o.thread.as_ref().is_none_or(|t| logic::in_thread(message, t.thread_id, t.topic))
                });
                if detached && message["is_outgoing"].as_bool().unwrap_or(false) {
                    self.jump_to_latest(cx);
                }
            }
            _ => {}
        }
    }

    /// Escape: close whatever this area has open. True if something closed.
    pub(super) fn convo_dismiss(&mut self, cx: &mut Context<Self>) -> bool {
        if self.convo.delete.take().is_some() || self.convo.invite.take().is_some() || std::mem::take(&mut self.convo.pins_open) {
            cx.notify();
            return true;
        }
        if self.convo.forward.is_some() {
            // Clear the sheet now. Focusing the composer waits, and only if this
            // account is still the one on screen.
            self.convo.forward = None;
            cx.notify();
            self.in_window(cx, |this, window, cx| {
                if this.store.open.is_some() {
                    this.focus_composer(window, cx);
                }
            });
            return true;
        }
        if self.inline_bot_dismiss(cx) {
            return true;
        }
        // A list with no matches isn't on screen: nothing to close.
        let listed = self.convo.mention.take().is_some_and(|popup| !popup.items.is_empty());
        self.convo.mention_seq += 1;
        if listed {
            cx.notify();
            return true;
        }
        // In a comment thread, Escape goes back to the channel once nothing
        // else is left to close.
        let in_thread = self.store.open.as_ref().is_some_and(|o| o.thread.is_some());
        let nothing_else = self.manage.open.is_none()
            && self.info.open.is_none()
            && !self.settings.open
            && self.reply_to.is_none()
            && self.editing.is_none()
            && self.results.is_none()
            && self.search.read(cx).is_empty();
        if in_thread && nothing_else {
            self.in_window(cx, |this, window, cx| this.close_thread(window, cx));
            return true;
        }
        false
    }

    /// Whether the open conversation is a chat's own history (not a thread,
    /// nor a forum's list of topics).
    fn shows_whole_chat(&self) -> bool {
        self.store.open.as_ref().is_some_and(|o| o.thread.is_none() && !o.topic_list)
    }

    /// Whether the conversation on screen has pinned messages of its own: a
    /// chat's history or one forum topic, but not a comment thread.
    pub(super) fn pins_here(&self) -> bool {
        self.shows_whole_chat() || self.shown_topic().is_some()
    }

    /// The forum topic on screen, if one is.
    pub(super) fn shown_topic(&self) -> Option<i32> {
        self.store.open.as_ref().and_then(|o| o.thread.as_ref()).map(|t| t.topic).filter(|topic| *topic != 0)
    }

    /// A chat (or comment thread) was just put on screen.
    pub(super) fn convo_chat_opened(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        let convo = &mut self.convo;
        convo.chat_id = chat_id;
        convo.pinned.clear();
        convo.pinned_ix = 0;
        convo.pinned_seq += 1;
        convo.forget_pinned_pages();
        convo.pins_open = false;
        convo.find_results = None;
        convo.find_seq += 1;
        convo.find_panel = FindPanel::Closed;
        convo.find_sender_seq += 1;
        convo.find_senders.clear();
        convo.admins.clear();
        convo.mention = None;
        convo.mention_seq += 1;
        convo.text_mentions.clear();
        convo.mention_jump_busy = false;
        convo.props = None;
        convo.highlight = None;
        convo.jump_seq += 1;
        if convo.pinned_hidden.len() > 256 {
            convo.pinned_hidden.clear();
        }
        if convo.composer_sub.is_none() {
            let composer = self.composer.clone();
            convo.composer_sub = Some(cx.subscribe(&composer, |this, _, event, cx| {
                if matches!(event, InputEvent::Changed) {
                    this.mention_refresh(cx);
                }
            }));
        }
        convo.delete_chat_armed = None;
        convo.pinned_reload = None;
        // Pinned messages and admin titles wait until the chat has stayed
        // open for a moment, so stepping through chats doesn't fetch them
        // for every chat passed on the way.
        convo.opened_seq += 1;
        let seq = convo.opened_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| {
                if this.convo.opened_seq != seq || this.convo.chat_id != chat_id {
                    return;
                }
                let Some(chat) = this.store.chats.get(&chat_id) else { return };
                let (group, secret) = (chat.is_group(), matches!(chat.kind, ChatKind::Secret { .. }));
                if this.pins_here() && !secret {
                    this.load_pinned(cx);
                }
                if group {
                    this.load_admins(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Pins changed: fetch them again shortly, once for a burst of changes.
    fn reload_pinned_soon(&mut self, cx: &mut Context<Self>) {
        let chat_id = self.convo.chat_id;
        if self.convo.pinned_reload == Some(chat_id) {
            return;
        }
        self.convo.pinned_reload = Some(chat_id);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SETTLE).await;
            this.update(cx, |this, cx| {
                if this.convo.pinned_reload != Some(chat_id) {
                    return;
                }
                this.convo.pinned_reload = None;
                if this.convo.chat_id == chat_id && this.pins_here() {
                    this.load_pinned(cx);
                }
            })
            .ok();
        })
        .detach();
    }

    /// Whether one of this area's dialogs covers the window.
    pub(super) fn convo_overlay_open(&self) -> bool {
        self.convo.delete.is_some() || self.convo.invite.is_some() || self.convo.forward.is_some() || self.convo.pins_open
    }

    // -- membership ---------------------------------------------------------

    /// What belongs under the messages of the open conversation.
    pub(super) fn bottom_bar(&self, chat: &Chat) -> BottomBar {
        if self.secret_blocks_composer(chat) {
            return BottomBar::Secret;
        }
        let group = self.store.group(chat);
        let bar = logic::bottom_bar(chat.kind, group, chat.permissions);
        // Comments are open to everyone unless the group insists on joining.
        let thread = self.store.open.as_ref().is_some_and(|o| o.chat_id == chat.id && o.thread.is_some());
        if thread && matches!(bar, BottomBar::Join { .. } | BottomBar::Gone(Gone::Left)) && group.is_some_and(|g| !g.join_to_send) {
            return BottomBar::Composer;
        }
        // A closed topic takes messages only from its creator and admins.
        if bar == BottomBar::Composer && self.topic_closed_to_me(chat.id) {
            return BottomBar::TopicClosed;
        }
        bar
    }

    /// Whether messages can be sent to a chat (for the forward picker).
    fn can_write(&self, chat: &Chat) -> bool {
        logic::bottom_bar(chat.kind, self.store.group(chat), chat.permissions) == BottomBar::Composer
            && !self.secret_blocks_composer(chat)
    }

    pub(super) fn can_pin_here(&self, chat: &Chat) -> bool {
        self.pins_here() && logic::can_pin(chat.kind, self.store.group(chat), chat.permissions)
    }

    pub(super) fn join_chat(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.convo.joining.is_some() {
            return;
        }
        self.convo.joining = Some(chat_id);
        let by_request = self.store.chats.get(&chat_id).and_then(|c| self.store.group(c)).is_some_and(|g| g.join_by_request);
        let response = self.store.td.request(json!({"@type": "joinChat", "chat_id": chat_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.convo.joining = None;
                match result {
                    Ok(_) if by_request => this.show_notice("Join request sent. An admin has to approve it.", cx),
                    Ok(_) => {}
                    Err(error) if error.message.contains("INVITE_REQUEST_SENT") => {
                        this.show_notice("Join request sent. An admin has to approve it.", cx)
                    }
                    Err(error) => this.show_notice(join_error(&error.message), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Remove a chat we are no longer part of from this account. The first
    /// click arms the button, which disarms by itself after a few seconds;
    /// the second one deletes.
    pub(super) fn delete_chat(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if self.convo.deleting_chat.is_some() {
            return;
        }
        if self.convo.delete_chat_armed != Some(chat_id) {
            self.convo.delete_chat_seq += 1;
            let seq = self.convo.delete_chat_seq;
            self.convo.delete_chat_armed = Some(chat_id);
            cx.notify();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_secs(5)).await;
                this.update(cx, |this, cx| {
                    if this.convo.delete_chat_seq == seq && this.convo.delete_chat_armed.take().is_some() {
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        self.convo.delete_chat_armed = None;
        self.convo.deleting_chat = Some(chat_id);
        let seq = self.convo.delete_chat_seq;
        let response = self.store.td.request(json!({
            "@type": "deleteChatHistory", "chat_id": chat_id, "remove_from_chat_list": true, "revoke": false,
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // The account changed meanwhile: nothing here is about it.
                if this.convo.delete_chat_seq != seq {
                    return;
                }
                this.convo.deleting_chat = None;
                match result {
                    // The chat goes away only once Telegram has removed it.
                    Ok(_) => {
                        if this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id) {
                            this.close_chat(cx);
                        }
                    }
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Open the supergroup a basic group was upgraded to.
    pub(super) fn open_upgraded(&mut self, supergroup_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        match self.store.supergroup_chat(supergroup_id) {
            Some(chat_id) => self.select_chat(chat_id, window, cx),
            None => {
                // Not loaded yet: ask Telegram for the chat, then open it.
                let response = self.store.td.request(json!({
                    "@type": "createSupergroupChat", "supergroup_id": supergroup_id, "force": false,
                }));
                cx.spawn(async move |this, cx| {
                    let result = response.await;
                    this.update(cx, |this, cx| match result {
                        Ok(chat) => this.open_chat_when_known(int(&chat["id"]), None, cx),
                        Err(error) => this.show_notice(error.to_string(), cx),
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    // -- header -------------------------------------------------------------

    /// "1,284 members, 37 online" / "48,210 subscribers".
    pub(super) fn group_subtitle(&self, chat: &Chat) -> SharedString {
        let channel = chat.is_channel();
        let count = self.store.member_count(chat);
        if count <= 0 {
            return if channel { "channel".into() } else { "group".into() };
        }
        let members = crate::util::members_label(count, channel);
        match self.store.online_counts.get(&chat.id).copied().filter(|n| *n > 0 && !channel) {
            Some(online) => format!("{members}, {} online", crate::util::compact_count(online)).into(),
            None => members.into(),
        }
    }

    // -- administrators -----------------------------------------------------

    fn load_admins(&mut self, cx: &mut Context<Self>) {
        let chat_id = self.convo.chat_id;
        let response = self.store.td.request(json!({"@type": "getChatAdministrators", "chat_id": chat_id}));
        cx.spawn(async move |this, cx| {
            let Ok(found) = response.await else { return };
            this.update(cx, |this, cx| {
                if this.convo.chat_id != chat_id {
                    return;
                }
                this.convo.admins = found["administrators"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|admin| {
                        let title = match admin["custom_title"].as_str().unwrap_or("") {
                            "" if admin["is_owner"].as_bool().unwrap_or(false) => "owner".to_string(),
                            "" => "admin".to_string(),
                            custom => custom.to_string(),
                        };
                        (int(&admin["user_id"]), title.into())
                    })
                    .collect();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Tag shown beside a sender's name in a group: their admin title, or
    /// what kind of sender this is when it is not a person.
    pub(super) fn sender_tag(&self, chat: &Chat, message: &Message) -> Option<SharedString> {
        if !message.tag.is_empty() {
            return Some(message.tag.clone());
        }
        match message.sender {
            Sender::User(id) => self.convo.admins.get(&id).cloned(),
            // Posted as the group itself: an anonymous admin.
            Sender::Chat(id) if id == chat.id => Some("admin".into()),
            Sender::Chat(id) => self.store.chats.get(&id).filter(|c| c.is_channel()).map(|_| "channel".into()),
        }
    }

    // -- pinned messages ----------------------------------------------------

    fn message_summaries(&mut self, found: &Value) -> Vec<Pin> {
        let me = Sender::User(self.store.me);
        let mut page: Vec<Pin> = Vec::new();
        for message in found["messages"].as_array().into_iter().flatten().filter(|m| m.is_object()) {
            let message = self.store.parse_message(message);
            let sender = if message.sender == me { "You".into() } else { self.store.sender_name(message.sender) };
            page.push(Pin { id: message.id, text: crate::store::message_snippet(&message, false), sender, date: message.date });
        }
        page
    }

    pub(super) fn find_open(&self) -> bool {
        self.convo.find_results.is_some()
    }

    pub(super) fn open_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pins_here() || self.navigation_blocked() || self.settings.open {
            return;
        }
        let input = self.convo.find_input.clone();
        self.convo.find_panel = FindPanel::Closed;
        if self.convo.find_results.is_none() {
            self.convo.find_seq += 1;
            input.update(cx, |field, cx| field.clear(cx));
            self.convo.find_results = Some(SearchResults::default());
        }
        window.focus(&input.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn clear_find(&mut self) {
        if self.convo.find_results.take().is_some() {
            self.convo.find_seq += 1;
            self.convo.jump_seq += 1;
        }
        self.convo.find_panel = FindPanel::Closed;
        self.convo.find_sender_seq += 1;
        self.convo.find_senders.clear();
    }

    pub(super) fn close_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.convo.find_panel != FindPanel::Closed {
            self.convo.find_panel = FindPanel::Closed;
            self.convo.find_sender_seq += 1;
            if !self.convo.find_input.focus_handle(cx).is_focused(window) {
                window.focus(&self.convo.find_input.focus_handle(cx), cx);
            }
            cx.notify();
            return;
        }
        self.clear_find();
        if self.convo.find_input.focus_handle(cx).is_focused(window) {
            self.focus_composer(window, cx);
        }
        cx.notify();
    }

    pub(super) fn find_query(&self) -> Option<&str> {
        self.convo.find_results.as_ref().map(|r| r.query.as_str()).filter(|q| !q.is_empty())
    }

    pub(super) fn current_match(&self) -> Option<i64> {
        let r = self.convo.find_results.as_ref()?;
        r.ids.get(r.current).copied()
    }

    fn step_find(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(r) = &mut self.convo.find_results else { return };
        if r.loading { return; }
        if r.failed {
            let from = r.next;
            self.find_messages(from, cx);
            return;
        }
        let Some(index) = logic::search_step(r.current, r.ids.len(), r.next != 0, older) else { return };
        if let Some(&id) = r.ids.get(index) {
            r.current = index;
            self.jump_in_open(id, cx);
        } else {
            let from = r.next;
            self.find_messages(from, cx);
        }
        cx.notify();
    }

    fn find_ticket(&self, seq: u64, from: i64) -> Option<find::FindTicket> {
        if self.convo.find_seq != seq {
            return None;
        }
        let results = self.convo.find_results.as_ref()?;
        Some(find::FindTicket {
            seq,
            chat: self.convo.chat_id,
            topic: self.shown_topic().unwrap_or(0),
            query: results.query.clone(),
            sender: results.sender,
            content: results.content,
            day: results.day,
            from,
        })
    }

    fn find_messages(&mut self, from: i64, cx: &mut Context<Self>) {
        let typed = self.convo.find_input.read(cx).text().trim().to_owned();
        let Some(results) = &mut self.convo.find_results else { return };
        if from == 0 {
            results.query = typed;
            results.ids.clear();
            results.current = 0;
            results.total = 0;
            results.next = 0;
            results.failed = false;
            results.day_empty = false;
            self.convo.jump_seq += 1;
        }
        self.convo.find_seq += 1;
        let seq = self.convo.find_seq;
        let day = results.day;
        let active = find::searching(&results.query, results.sender, results.content);
        results.loading = active || (from == 0 && day.is_some());
        results.failed = false;
        cx.notify();
        if from == 0 && day.is_some() {
            self.request_find_day(seq, cx);
            return;
        }
        if !active {
            if let Some(results) = &mut self.convo.find_results {
                results.loading = false;
            }
            return;
        }
        self.request_find_page(seq, from, cx);
    }

    fn request_find_day(&mut self, seq: u64, cx: &mut Context<Self>) {
        let Some(ticket) = self.find_ticket(seq, 0) else { return };
        let Some((start, end)) = ticket.day else { return };
        let request = find::message_by_date(ticket.chat, end);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(220)).await;
            let Ok(Some(response)) = this.update(cx, |this, _| {
                this.find_ticket(seq, 0).filter(|live| find::find_reply_applies(&ticket, live)).map(|_| this.store.td.request(request))
            }) else { return };
            let result = response.await;
            this.update(cx, |this, cx| {
                let Some(live) = this.find_ticket(seq, 0) else { return };
                if !find::find_reply_applies(&ticket, &live) {
                    return;
                }
                let active = find::searching(&live.query, live.sender, live.content);
                let topic = live.topic;
                enum AfterDay { Search(i64), Topic(i64), Jump(i64), Empty, Failed }
                let after = match result {
                    Err(error) if find::date_missing(error.code) => AfterDay::Empty,
                    Err(_) => AfterDay::Failed,
                    Ok(message) => match find::message_on_day(int(&message["id"]), int(&message["date"]), start, end) {
                        find::DayHit::Found(id) if active => AfterDay::Search(id),
                        find::DayHit::Found(id) if topic != 0 => AfterDay::Topic(id),
                        find::DayHit::Found(id) => AfterDay::Jump(id),
                        find::DayHit::None => AfterDay::Empty,
                    },
                };
                {
                    let Some(results) = &mut this.convo.find_results else { return };
                    match after {
                        AfterDay::Search(_) | AfterDay::Topic(_) => results.loading = true,
                        AfterDay::Jump(_) => {
                            results.loading = false;
                            results.day_empty = false;
                        }
                        AfterDay::Empty => {
                            results.loading = false;
                            results.day_empty = true;
                            results.ids.clear();
                            results.total = 0;
                            results.next = 0;
                        }
                        AfterDay::Failed => {
                            results.loading = false;
                            results.failed = true;
                        }
                    }
                }
                match after {
                    AfterDay::Search(id) => this.request_find_page(seq, id, cx),
                    AfterDay::Topic(id) => this.request_topic_day(seq, id, start, end, cx),
                    AfterDay::Jump(id) => this.jump_in_open(id, cx),
                    AfterDay::Empty if !active => this.show_notice("Nothing on that day.", cx),
                    AfterDay::Empty | AfterDay::Failed => {}
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    /// Day jump inside a topic: history from the chat-wide anchor, not an empty search.
    fn request_topic_day(&mut self, seq: u64, from: i64, start: i32, end: i32, cx: &mut Context<Self>) {
        let Some(ticket) = self.find_ticket(seq, from) else { return };
        if ticket.topic == 0 {
            return;
        }
        let request = find::topic_day_page(ticket.chat, ticket.topic, from);
        cx.spawn(async move |this, cx| {
            let Ok(Some(response)) = this.update(cx, |this, _| {
                this.find_ticket(seq, from).filter(|live| find::find_reply_applies(&ticket, live)).map(|_| this.store.td.request(request))
            }) else { return };
            let result = response.await;
            this.update(cx, |this, cx| {
                let Some(live) = this.find_ticket(seq, from) else { return };
                if !find::find_reply_applies(&ticket, &live) {
                    return;
                }
                let hit = match result {
                    Ok(page) => {
                        let messages: Vec<(i64, i64)> = page["messages"].as_array().into_iter().flatten()
                            .map(|message| (int(&message["id"]), int(&message["date"]))).collect();
                        find::newest_on_day(&messages, start, end)
                    }
                    Err(error) if find::date_missing(error.code) => find::DayHit::None,
                    Err(_) => {
                        if let Some(results) = &mut this.convo.find_results {
                            results.loading = false;
                            results.failed = true;
                        }
                        cx.notify();
                        return;
                    }
                };
                if let Some(results) = &mut this.convo.find_results {
                    results.loading = false;
                    results.day_empty = matches!(hit, find::DayHit::None);
                    if results.day_empty {
                        results.ids.clear();
                        results.total = 0;
                        results.next = 0;
                    }
                }
                match hit {
                    find::DayHit::Found(id) => this.jump_in_open(id, cx),
                    find::DayHit::None => this.show_notice("Nothing on that day.", cx),
                }
                cx.notify();
            }).ok();
        }).detach();
    }

    fn request_find_page(&mut self, seq: u64, from: i64, cx: &mut Context<Self>) {
        let Some(ticket) = self.find_ticket(seq, from) else { return };
        let topic = (ticket.topic != 0).then_some(ticket.topic);
        let request = find::filtered_search(ticket.chat, topic, &ticket.query, ticket.sender, ticket.content, from);
        cx.spawn(async move |this, cx| {
            if from == 0 {
                cx.background_executor().timer(Duration::from_millis(220)).await;
            }
            let Ok(Some(response)) = this.update(cx, |this, _| {
                this.find_ticket(seq, from).filter(|live| find::find_reply_applies(&ticket, live)).map(|_| this.store.td.request(request))
            }) else { return };
            let result = response.await;
            this.update(cx, |this, cx| {
                let Some(live) = this.find_ticket(seq, from) else { return };
                if !find::find_reply_applies(&ticket, &live) {
                    return;
                }
                this.apply_find_page(seq, from, result, cx);
            }).ok();
        }).detach();
    }

    fn apply_find_page(&mut self, seq: u64, from: i64, result: Result<Value, crate::td::TdError>, cx: &mut Context<Self>) {
        enum Next { Follow(i64), Reveal(i64), Stay }
        let next = {
            let Some(results) = &mut self.convo.find_results else { return };
            results.loading = false;
            match result {
                Ok(found) => {
                    let page: Vec<(i64, i64)> = found["messages"].as_array().into_iter().flatten()
                        .map(|message| (int(&message["id"]), int(&message["date"]))).collect();
                    let mut hits = find::FindHits {
                        ids: std::mem::take(&mut results.ids),
                        current: results.current,
                        total: results.total,
                        next: results.next,
                    };
                    find::push_find_page(&mut hits, &page, int(&found["next_from_message_id"]), int(&found["total_count"]), results.day, from);
                    results.ids = hits.ids;
                    results.current = hits.current;
                    results.total = hits.total;
                    results.next = hits.next;
                    results.failed = false;
                    if results.ids.is_empty() && results.next != 0 {
                        let next = results.next;
                        results.loading = true;
                        Next::Follow(next)
                    } else if let Some(&id) = results.ids.get(results.current) {
                        Next::Reveal(id)
                    } else {
                        Next::Stay
                    }
                }
                Err(_) => {
                    results.failed = true;
                    Next::Stay
                }
            }
        };
        match next {
            Next::Follow(next) => self.request_find_page(seq, next, cx),
            Next::Reveal(id) => self.jump_in_open(id, cx),
            Next::Stay => {}
        }
        cx.notify();
    }

    fn find_sources_deleted(&mut self, deleted: &[i64], cx: &mut Context<Self>) -> Option<find::DeletedFind> {
        let results = self.convo.find_results.as_mut()?;
        if deleted.is_empty() || results.ids.is_empty() {
            return None;
        }
        let mut hits = find::FindHits {
            ids: std::mem::take(&mut results.ids),
            current: results.current,
            total: results.total,
            next: results.next,
        };
        let outcome = find::drop_deleted_hits(&mut hits, deleted);
        results.ids = hits.ids;
        results.current = hits.current;
        results.total = hits.total;
        results.next = hits.next;
        if !matches!(outcome, find::DeletedFind::Unchanged) {
            cx.notify();
        }
        Some(outcome)
    }

    fn find_source_missing(&mut self, message_id: i64, cx: &mut Context<Self>) {
        match self.find_sources_deleted(&[message_id], cx) {
            Some(find::DeletedFind::Moved(id)) => self.jump_in_open(id, cx),
            _ => self.show_notice("That message is no longer available.", cx),
        }
    }

    pub(super) fn jump_find_day(&mut self, start: i32, end: i32, cx: &mut Context<Self>) {
        let Some(results) = &mut self.convo.find_results else { return };
        let (start, end) = if start <= end { (start, end) } else { (end, start) };
        results.day = Some((start, end));
        let local = crate::util::local(start as i64);
        self.convo.find_calendar.year = local.year;
        self.convo.find_calendar.month = local.month as u8;
        self.convo.find_calendar.selected = Some(local.day as u8);
        self.convo.find_panel = FindPanel::Closed;
        self.find_messages(0, cx);
    }

    pub(super) fn set_find_content(&mut self, content: find::ContentFilter, cx: &mut Context<Self>) {
        let Some(results) = &mut self.convo.find_results else { return };
        results.content = content;
        self.convo.find_panel = FindPanel::Closed;
        self.find_messages(0, cx);
    }

    pub(super) fn clear_find_content(&mut self, cx: &mut Context<Self>) {
        self.set_find_content(find::ContentFilter::Any, cx);
    }

    pub(super) fn clear_find_sender(&mut self, cx: &mut Context<Self>) {
        let Some(results) = &mut self.convo.find_results else { return };
        results.sender = None;
        results.sender_name = SharedString::default();
        self.convo.find_panel = FindPanel::Closed;
        self.find_messages(0, cx);
    }

    pub(super) fn clear_find_day(&mut self, cx: &mut Context<Self>) {
        let Some(results) = &mut self.convo.find_results else { return };
        results.day = None;
        results.day_empty = false;
        self.convo.find_calendar.selected = None;
        self.find_messages(0, cx);
    }

    pub(super) fn find_has_filters(&self) -> bool {
        self.convo.find_results.as_ref().is_some_and(|results| {
            results.sender.is_some() || results.content != find::ContentFilter::Any || results.day.is_some()
        })
    }

    fn toggle_find_panel(&mut self, panel: FindPanel, at: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.convo.find_panel == panel {
            self.convo.find_panel = FindPanel::Closed;
            self.convo.find_sender_seq += 1;
            window.focus(&self.convo.find_input.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        self.convo.find_popup_at = at;
        self.convo.find_panel = panel;
        if panel == FindPanel::Sender {
            self.convo.find_sender_input.update(cx, |field, cx| field.clear(cx));
            window.focus(&self.convo.find_sender_input.focus_handle(cx), cx);
            self.refresh_find_senders(cx);
        } else {
            self.convo.find_sender_seq += 1;
            window.focus(&self.convo.find_input.focus_handle(cx), cx);
        }
        cx.notify();
    }

    fn find_person(&self, sender: find::FindSender, you: bool) -> Option<FindPerson> {
        match sender {
            find::FindSender::User(id) => {
                let user = self.store.users.get(&id);
                if !you && user.is_none_or(|user| user.is_deleted) {
                    return None;
                }
                Some(FindPerson {
                    sender: Some(sender),
                    name: if you { "You".into() } else { user.map(|user| user.name.clone()).unwrap_or_default() },
                    photo: user.and_then(|user| user.photo),
                    accent: user.map(|user| user.accent).unwrap_or(0),
                })
            }
            find::FindSender::Chat(id) => {
                let chat = self.store.chats.get(&id)?;
                Some(FindPerson { sender: Some(sender), name: chat.title.clone(), photo: chat.photo, accent: chat.accent })
            }
        }
    }

    fn local_find_senders(&self, query: &str) -> Vec<FindPerson> {
        let mut rows = Vec::new();
        let me = self.store.users.get(&self.store.me);
        let me_name = me.map(|u| u.name.as_ref()).unwrap_or("");
        let me_user = me.map(|u| u.username.as_ref()).unwrap_or("");
        if find::text_matches(query, &["you", me_name, me_user]) {
            if let Some(person) = self.find_person(find::FindSender::User(self.store.me), true) {
                rows.push(person);
            }
        }
        let Some(chat) = self.store.chats.get(&self.convo.chat_id) else { return rows };
        if let Some(user_id) = chat.user_id() {
            if let Some(user) = self.store.users.get(&user_id) {
                if find::text_matches(query, &[user.name.as_ref(), user.first_name.as_ref(), user.username.as_ref()]) {
                    if let Some(person) = self.find_person(find::FindSender::User(user_id), false) {
                        rows.push(person);
                    }
                }
            }
        }
        if chat.is_channel() && find::text_matches(query, &[chat.title.as_ref()]) {
            if let Some(person) = self.find_person(find::FindSender::Chat(chat.id), false) {
                rows.push(person);
            }
        }
        rows
    }

    fn refresh_find_senders(&mut self, cx: &mut Context<Self>) {
        if self.convo.find_panel != FindPanel::Sender {
            return;
        }
        let query = self.convo.find_sender_input.read(cx).text().trim().to_string();
        let private = self.store.chats.get(&self.convo.chat_id).is_some_and(|c| c.user_id().is_some());
        if private {
            self.convo.find_sender_seq += 1;
            self.convo.find_senders = self.local_find_senders(&query);
            cx.notify();
            return;
        }
        self.convo.find_sender_seq += 1;
        let seq = self.convo.find_sender_seq;
        let chat_id = self.convo.chat_id;
        let request = json!({
            "@type": "searchChatMembers", "chat_id": chat_id, "query": query, "limit": 20,
            "filter": {"@type": "chatMembersFilterMembers"},
        });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(180)).await;
            let Ok(Some(response)) = this.update(cx, |this, _| {
                (this.convo.find_sender_seq == seq && this.convo.find_panel == FindPanel::Sender)
                    .then(|| this.store.td.request(request))
            }) else { return };
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.convo.find_sender_seq != seq || this.convo.find_panel != FindPanel::Sender || this.convo.chat_id != chat_id {
                    return;
                }
                let query = this.convo.find_sender_input.read(cx).text().trim().to_string();
                let mut rows = this.local_find_senders(&query);
                let members = result.ok().and_then(|found| found["members"].as_array().cloned()).unwrap_or_default();
                for member in &members {
                    let sender = match member["member_id"]["@type"].as_str() {
                        Some("messageSenderUser") => find::FindSender::User(int(&member["member_id"]["user_id"])),
                        Some("messageSenderChat") => find::FindSender::Chat(int(&member["member_id"]["chat_id"])),
                        _ => continue,
                    };
                    if rows.iter().any(|row| row.sender == Some(sender)) {
                        continue;
                    }
                    let you = matches!(sender, find::FindSender::User(id) if id == this.store.me);
                    if let Some(person) = this.find_person(sender, you) {
                        rows.push(person);
                    }
                }
                this.convo.find_senders = rows;
                cx.notify();
            }).ok();
        }).detach();
        cx.notify();
    }

    fn pick_find_sender(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(person) = self.convo.find_senders.get(ix) else { return };
        let sender = person.sender;
        let name = person.name.clone();
        if let Some(results) = &mut self.convo.find_results {
            results.sender = sender;
            results.sender_name = if sender.is_some() { name } else { SharedString::default() };
        }
        self.convo.find_panel = FindPanel::Closed;
        self.convo.find_sender_seq += 1;
        window.focus(&self.convo.find_input.focus_handle(cx), cx);
        self.find_messages(0, cx);
    }

    /// A page of the pinned messages on screen, from `from` towards older
    /// ones (0 starts at the newest).
    fn pinned_request(&self, from: i64) -> Value {
        let mut request = json!({
            "@type": "searchChatMessages", "chat_id": self.convo.chat_id, "query": "", "from_message_id": from,
            "offset": 0, "limit": 50, "filter": {"@type": "searchMessagesFilterPinned"},
        });
        // In a forum topic, only what is pinned in that topic.
        if let Some(topic) = self.shown_topic() {
            request["topic_id"] = logic::thread_topic(0, topic);
        }
        request
    }

    /// Take in a page of pinned messages: the first one (`fresh`) replaces
    /// what was known, a later one adds to it. The pin on show stays on show.
    fn take_pinned(&mut self, fresh: bool, found: &Value) {
        let shown = self.convo.pinned.get(self.convo.pinned_ix).map(|p| p.id);
        let mut pins = if fresh { Vec::new() } else { std::mem::take(&mut self.convo.pinned) };
        let before = pins.len();
        let page = self.message_summaries(found);
        logic::merge_pinned(&mut pins, page, |p| p.id);
        // A page that brought nothing new is the last one, whatever it says.
        self.convo.pinned_next = if pins.len() == before { 0 } else { int(&found["next_from_message_id"]) };
        self.convo.pinned_total = logic::pinned_total(int(&found["total_count"]), pins.len());
        let ids: Vec<i64> = pins.iter().map(|p| p.id).collect();
        self.convo.pinned_ix = logic::keep_pinned(shown, &ids);
        self.convo.pinned = pins;
    }

    fn load_pinned(&mut self, cx: &mut Context<Self>) {
        let chat_id = self.convo.chat_id;
        self.convo.pinned_seq += 1;
        // A page still on its way belongs to the list this one replaces.
        self.convo.pinned_more_busy = false;
        let seq = self.convo.pinned_seq;
        let response = self.store.td.request(self.pinned_request(0));
        cx.spawn(async move |this, cx| {
            let Ok(found) = response.await else { return };
            this.update(cx, |this, cx| {
                if this.convo.pinned_seq != seq || this.convo.chat_id != chat_id {
                    return;
                }
                this.take_pinned(true, &found);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Fetch the pins after the ones loaded so far, if there are more.
    pub(super) fn load_more_pinned(&mut self, cx: &mut Context<Self>) {
        let from = self.convo.pinned_next;
        if from == 0 || self.convo.pinned_more_busy || !self.pins_here() {
            return;
        }
        self.convo.pinned_more_busy = true;
        let (chat_id, seq) = (self.convo.chat_id, self.convo.pinned_seq);
        let response = self.store.td.request(self.pinned_request(from));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // The pins were fetched afresh meanwhile, or another chat is open.
                if this.convo.pinned_seq != seq || this.convo.chat_id != chat_id {
                    return;
                }
                this.convo.pinned_more_busy = false;
                match result {
                    Ok(found) => this.take_pinned(false, &found),
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// How many messages are pinned here, loaded or not.
    pub(super) fn pinned_count(&self) -> usize {
        self.convo.pinned_total.max(self.convo.pinned.len())
    }

    /// Width of the conversation column, in interface points.
    pub(super) fn column_width(&self, window: &Window) -> f32 {
        let width = window.viewport_size().width;
        // The info panel beside the conversation takes its share.
        let side = !self.settings.open && (self.manage.open.is_some() || self.info.open.is_some());
        let roomy = width >= px(crate::theme::THREE_COLUMN_MIN);
        logic::conversation_width(f32::from(width) / crate::theme::scale(), side && roomy)
    }

    /// Whether the header has room for the pinned preview; otherwise it is a
    /// bar of its own under the header.
    pub(super) fn pin_inline(&self, window: &Window) -> bool {
        logic::pin_inline(self.column_width(window))
    }

    /// Whether secondary header and composer buttons move into their menus.
    pub(super) fn compact(&self, window: &Window) -> bool {
        logic::compact(self.column_width(window))
    }

    /// The chat and topic whose pins the bar shows.
    fn pin_place(&self) -> logic::PinPlace {
        (self.convo.chat_id, self.shown_topic().unwrap_or(0))
    }

    /// The pin the bar shows right now, with its position ("2 of 3"), unless
    /// the bar is hidden or there is nothing pinned.
    pub(super) fn shown_pin(&self) -> Option<(&Pin, usize, usize)> {
        let convo = &self.convo;
        let newest = convo.pinned.first()?;
        if !self.pins_here() || logic::pin_bar_hidden(&convo.pinned_hidden, self.pin_place(), newest.id) {
            return None;
        }
        let ix = convo.pinned_ix.min(convo.pinned.len() - 1);
        Some((&convo.pinned[ix], ix, convo.pinned.len()))
    }

    /// Clicking the bar shows the pinned message, then offers the next older one.
    pub(super) fn pinned_clicked(&mut self, cx: &mut Context<Self>) {
        let Some((pin, ix, count)) = self.shown_pin() else { return };
        let id = pin.id;
        self.convo.pinned_ix = logic::next_pinned(ix, count);
        // Nearly through the loaded ones: have the older ones ready.
        if ix + 2 >= count {
            self.load_more_pinned(cx);
        }
        self.jump_to_message(self.convo.chat_id, id, cx);
    }

    /// The list of every pinned message, from the button beside the preview.
    pub(super) fn open_pins(&mut self, cx: &mut Context<Self>) {
        if self.shown_pin().is_none() {
            return;
        }
        self.convo.pins_open = true;
        self.convo.pins_scroll = ScrollHandle::new();
        cx.notify();
    }

    pub(super) fn close_pins(&mut self, cx: &mut Context<Self>) {
        self.convo.pins_open = false;
        cx.notify();
    }

    /// A row of that list was picked: show the message, and it in the preview.
    pub(super) fn pins_jump(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.convo.pins_open = false;
        if let Some(ix) = self.convo.pinned.iter().position(|p| p.id == message_id) {
            self.convo.pinned_ix = ix;
        }
        self.jump_to_message(self.convo.chat_id, message_id, cx);
        cx.notify();
    }

    /// Hide the bar until something newer is pinned.
    pub(super) fn hide_pinned(&mut self, cx: &mut Context<Self>) {
        if let Some(newest) = self.convo.pinned.first() {
            let place = self.pin_place();
            self.convo.pinned_hidden.insert(place, newest.id);
        }
        cx.notify();
    }

    pub(super) fn unpin_shown(&mut self, cx: &mut Context<Self>) {
        let Some((pin, ..)) = self.shown_pin() else { return };
        let id = pin.id;
        self.unpin_message(id, cx);
    }

    /// Unpin one of the pinned messages on screen.
    pub(super) fn unpin_message(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let request = json!({"@type": "unpinChatMessage", "chat_id": self.convo.chat_id, "message_id": message_id});
        self.request_logged(request, cx);
    }

    /// Context menu: pin a message (quietly, for everyone) or unpin it.
    pub(super) fn toggle_message_pin(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(message) = self.store.find_message(message_id) else { return };
        let chat_id = message.chat_id;
        let request = if message.pinned {
            json!({"@type": "unpinChatMessage", "chat_id": chat_id, "message_id": message_id})
        } else {
            // A fresh pin should be seen even if the bar was hidden before.
            self.convo.pinned_hidden.retain(|(chat, _), _| *chat != chat_id);
            json!({
                "@type": "pinChatMessage", "chat_id": chat_id, "message_id": message_id,
                "disable_notification": true, "only_for_self": false,
            })
        };
        self.request_logged(request, cx);
        cx.notify();
    }

    // -- jumping to a message -----------------------------------------------

    /// Show a message, wherever it is: switch chats if needed, scroll to it
    /// if it is loaded, otherwise load the history around it.
    pub(super) fn jump_to_message(&mut self, chat_id: i64, message_id: i64, cx: &mut Context<Self>) {
        // A forum's messages are only ever shown inside their topic.
        if self.topics_jump(chat_id, message_id, cx) {
            return;
        }
        let here = self.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.is_none());
        if here {
            self.jump_in_open(message_id, cx);
            return;
        }
        self.convo.pending_jump = Some((chat_id, message_id));
        self.in_window(cx, move |this, window, cx| {
            this.select_chat(chat_id, window, cx);
            if let Some((chat, message)) = this.convo.pending_jump.take() {
                if this.store.open.as_ref().is_some_and(|o| o.chat_id == chat) {
                    this.jump_in_open(message, cx);
                }
            }
        });
    }

    /// Jump within the conversation on screen (a chat or a comment thread).
    pub(super) fn jump_in_open(&mut self, message_id: i64, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        self.convo.jump_seq += 1;
        if let Some(ix) = open.index_of(message_id) {
            self.reveal(ix, message_id, false, cx);
            return;
        }
        let chat_id = open.chat_id;
        let request = match &open.thread {
            Some(thread) => logic::thread_history(chat_id, thread.thread_id, thread.topic, message_id, -25, 50),
            None => json!({
                "@type": "getChatHistory", "chat_id": chat_id, "from_message_id": message_id,
                "offset": -25, "limit": 50, "only_local": false,
            }),
        };
        let seq = self.convo.jump_seq;
        cx.spawn(async move |this, cx| {
            // TDLib may answer the first request with only what it has
            // cached; one more try gets the page from the server.
            for attempt in 0..2 {
                let Ok(response) = this.update(cx, |this, _| this.store.td.request(request.clone())) else { return };
                let result = response.await;
                let done = this.update(cx, |this, cx| {
                    if this.convo.jump_seq != seq || this.store.open.as_ref().is_none_or(|o| o.chat_id != chat_id) {
                        return true;
                    }
                    let page = result.unwrap_or(Value::Null);
                    let messages = page["messages"].as_array();
                    let found = messages.is_some_and(|m| m.iter().any(|m| int(&m["id"]) == message_id));
                    let partial = messages.is_some_and(|m| !m.is_empty());
                    // It may have arrived by other means while we were asking.
                    if let Some(ix) = this.store.open.as_ref().and_then(|o| o.index_of(message_id)) {
                        this.reveal(ix, message_id, false, cx);
                        return true;
                    }
                    if !found {
                        if attempt == 0 && partial {
                            return false;
                        }
                        this.find_source_missing(message_id, cx);
                        return true;
                    }
                    this.store.replace_window(chat_id, &page);
                    this.fetch_custom_emoji(cx);
                    let Some(open) = this.store.open.as_mut() else { return true };
                    // Older comments are paged from the oldest one loaded.
                    if let Some(thread) = open.thread.as_mut() {
                        let roots: Vec<i64> = thread.root.iter().map(|m| m.id).collect();
                        thread.oldest = open.messages.iter().map(|m| m.id).find(|id| !roots.contains(id)).unwrap_or(0);
                    }
                    let count = open.messages.len();
                    if let Some(ix) = open.index_of(message_id) {
                        this.reveal(ix, message_id, true, cx);
                        // A short page may not fill the view, and then no
                        // scrolling would ever ask for the rest.
                        if ix < 12 || count < 40 {
                            this.load_history(cx);
                        }
                        if ix + 12 >= count {
                            this.convo_load_newer(cx);
                        }
                    }
                    true
                });
                if done.unwrap_or(true) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Scroll a loaded message into view and flash it. `fresh` says the
    /// messages were only just loaded, so nothing about them is measured yet.
    fn reveal(&mut self, ix: usize, message_id: i64, fresh: bool, cx: &mut Context<Self>) {
        if let Some(open) = &self.store.open {
            // A little context above it rather than hard against the top.
            open.list.scroll_to(ListOffset { item_ix: ix.saturating_sub(1), offset_in_item: px(0.) });
            // Scrolling from code raises no scroll event, so work out here
            // whether the bottom is still in view. If the message was within
            // the last screenful anyway, stay pinned to the bottom so new
            // messages keep scrolling in.
            let to_end = f32::from(open.list.max_offset_for_scrollbar().y) + f32::from(open.list.scroll_px_offset_for_scrollbar().y);
            self.at_bottom = !fresh && open.at_tail && to_end < 16.;
            if self.at_bottom {
                open.list.scroll_to_end();
            }
        }
        self.convo.highlight = Some(message_id);
        self.convo.highlight_seq += 1;
        let seq = self.convo.highlight_seq;
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(1600)).await;
            this.update(cx, |this, cx| {
                if this.convo.highlight_seq == seq {
                    this.convo.highlight = None;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// The list scrolled near its end: if newer history exists that isn't
    /// loaded (after a jump to an old message), page it in.
    pub(super) fn convo_load_newer(&mut self, cx: &mut Context<Self>) {
        let Some(open) = self.store.open.as_mut() else { return };
        if open.at_tail || open.loading_newer {
            return;
        }
        let Some(last) = open.messages.last().map(|m| m.id) else { return };
        open.loading_newer = true;
        let (chat_id, epoch) = (open.chat_id, open.epoch);
        let request = match &open.thread {
            Some(thread) => logic::thread_history(chat_id, thread.thread_id, thread.topic, last, -49, 50),
            None => json!({
                "@type": "getChatHistory", "chat_id": chat_id, "from_message_id": last,
                "offset": -49, "limit": 50, "only_local": false,
            }),
        };
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                // A stale answer: the conversation changed or was reloaded.
                let current = this.store.open.as_ref().is_some_and(|o| {
                    o.chat_id == chat_id && o.epoch == epoch && o.loading_newer && o.messages.last().is_some_and(|m| m.id == last)
                });
                if !current {
                    return;
                }
                let page = result.unwrap_or(Value::Null);
                if !page["messages"].is_array() {
                    if let Some(open) = this.store.open.as_mut() {
                        open.loading_newer = false;
                    }
                    cx.notify();
                    return;
                }
                let added = this.store.merge_page(chat_id, &page);
                this.fetch_custom_emoji(cx);
                let newest = this.store.chats.get(&chat_id).and_then(|c| c.last.as_ref()).map(|m| m.id);
                if let Some(open) = this.store.open.as_mut() {
                    open.loading_newer = false;
                    let reached = open.messages.last().map(|m| m.id);
                    // In a thread the chat's newest message says nothing.
                    let caught_up = open.thread.is_none() && newest.is_some() && reached >= newest;
                    if added == 0 || caught_up {
                        open.at_tail = true;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The jump-to-bottom button: scroll down, reloading the newest history
    /// first if what is loaded doesn't reach it.
    pub(super) fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        if self.store.open.as_ref().is_some_and(|o| !o.at_tail) {
            self.store.reset_window();
            self.at_bottom = true;
            self.load_history(cx);
            cx.notify();
        } else {
            self.scroll_to_bottom(cx);
        }
    }

    // -- unread mentions ----------------------------------------------------

    /// Go to the oldest unread mention in the open chat and mark it read.
    pub(super) fn jump_to_mention(&mut self, cx: &mut Context<Self>) {
        if self.convo.mention_jump_busy || !self.shows_whole_chat() {
            return;
        }
        let chat_id = self.convo.chat_id;
        self.convo.mention_jump_busy = true;
        let response = self.store.td.request(json!({
            "@type": "searchChatMessages", "chat_id": chat_id, "query": "", "from_message_id": 0,
            "offset": 0, "limit": 100, "filter": {"@type": "searchMessagesFilterUnreadMention"},
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.convo.mention_jump_busy = false;
                if !account_in_front(this.account_active, this.app_lock.locked) || this.convo.chat_id != chat_id {
                    return;
                }
                let oldest = result
                    .ok()
                    .and_then(|found| found["messages"].as_array().map(|m| m.iter().map(|m| int(&m["id"])).filter(|id| *id != 0).min()))
                    .flatten();
                match oldest {
                    Some(message_id) => {
                        this.jump_in_open(message_id, cx);
                        this.store.td.send(json!({
                            "@type": "viewMessages", "chat_id": chat_id, "message_ids": [message_id], "force_read": true,
                        }));
                    }
                    // The counter was stale: nothing is unread after all.
                    None => this.read_all_mentions(cx),
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn read_all_mentions(&mut self, cx: &mut Context<Self>) {
        let request = json!({"@type": "readAllChatMentions", "chat_id": self.convo.chat_id});
        self.request_logged(request, cx);
    }

    // -- mentions while typing ----------------------------------------------

    /// The composer text changed: open, update or close the member list.
    fn mention_refresh(&mut self, cx: &mut Context<Self>) {
        let (text, caret) = {
            let input = self.composer.read(cx);
            (input.text().clone(), input.caret())
        };
        // Keep picked names tied to where they are in the text.
        logic::track_mentions(&mut self.convo.text_mentions, &self.convo.mention_text, &text);
        if self.convo.mention_text != text.as_ref() {
            self.convo.mention_text = text.to_string();
        }
        let chat_id = self.store.open.as_ref().map(|o| o.chat_id);
        let group = chat_id.and_then(|id| self.store.chats.get(&id)).is_some_and(|c| c.is_group());
        let Some((range, query)) = logic::mention_query(&text, caret).filter(|_| group) else {
            if self.convo.mention.take().is_some() {
                self.convo.mention_seq += 1;
                cx.notify();
            }
            return;
        };
        let Some(chat_id) = chat_id else { return };
        match &mut self.convo.mention {
            Some(popup) if popup.query == query => {
                popup.range = range;
                return;
            }
            // Keep the old rows until the new ones arrive, to avoid a flicker.
            Some(popup) => {
                popup.range = range;
                popup.query = query.to_string();
            }
            None => {
                self.convo.mention =
                    Some(MentionPopup { range, query: query.to_string(), items: Vec::new(), selected: 0 })
            }
        }
        self.convo.mention_seq += 1;
        let seq = self.convo.mention_seq;
        let response = self.store.td.request(json!({
            "@type": "searchChatMembers", "chat_id": chat_id, "query": query, "limit": 12,
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if this.convo.mention_seq != seq {
                    return;
                }
                let me = this.store.me;
                let items: Vec<MentionItem> = result
                    .ok()
                    .and_then(|found| found["members"].as_array().cloned())
                    .unwrap_or_default()
                    .iter()
                    .filter(|member| member["member_id"]["@type"] == "messageSenderUser")
                    .map(|member| int(&member["member_id"]["user_id"]))
                    .filter(|id| *id != me)
                    .filter_map(|id| {
                        let user = this.store.users.get(&id).filter(|u| !u.is_deleted)?;
                        Some(MentionItem {
                            user_id: id,
                            name: user.name.clone(),
                            first_name: if user.first_name.is_empty() { user.name.clone() } else { user.first_name.clone() },
                            username: user.username.clone(),
                            photo: user.photo,
                            accent: user.accent,
                        })
                    })
                    .take(6)
                    .collect();
                if let Some(popup) = this.convo.mention.as_mut() {
                    popup.selected = 0;
                    popup.items = items;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Arrow keys in the composer while the member list is showing.
    pub(super) fn mention_move(&mut self, delta: isize, cx: &mut Context<Self>) -> bool {
        let Some(popup) = self.convo.mention.as_mut().filter(|p| !p.items.is_empty()) else { return false };
        let count = popup.items.len() as isize;
        popup.selected = (popup.selected as isize + delta).rem_euclid(count) as usize;
        cx.notify();
        true
    }

    /// Enter or Tab: take the highlighted member. False if no list is showing.
    pub(super) fn mention_pick_selected(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(selected) = self.convo.mention.as_ref().filter(|p| !p.items.is_empty()).map(|p| p.selected) else {
            return false;
        };
        self.mention_pick(selected, cx);
        true
    }

    pub(super) fn mention_pick(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(popup) = self.convo.mention.take() else { return };
        self.convo.mention_seq += 1;
        let Some(item) = popup.items.get(ix) else { return };
        let by_name = item.username.is_empty();
        let inserted = if by_name { format!("{} ", item.first_name) } else { format!("@{} ", item.username) };
        let range = popup.range.clone();
        let at = range.start;
        self.composer.update(cx, |input, cx| input.replace_range(range, &inserted, cx));
        // Follow the edit right away, so the new name's place is recorded
        // against the text it is in.
        let text = self.composer.read(cx).text().to_string();
        let convo = &mut self.convo;
        logic::track_mentions(&mut convo.text_mentions, &convo.mention_text, &text);
        // No username: the name itself becomes the mention when sent.
        if by_name && convo.text_mentions.len() < 32 && text.get(at..).is_some_and(|rest| rest.starts_with(inserted.as_str())) {
            convo.text_mentions.push(logic::PendingMention { name: item.first_name.to_string(), user_id: item.user_id, at });
        }
        convo.mention_text = text;
        cx.notify();
    }

    /// Enter in the composer: true if it was used up choosing a mention.
    pub(super) fn convo_intercept_submit(&mut self, cx: &mut Context<Self>) -> bool {
        self.mention_pick_selected(cx) || self.inline_bot_submit(cx)
    }

    /// Final touches to parsed outgoing text: turn names picked from the
    /// member list into real mentions.
    pub(super) fn convo_outgoing_text(&mut self, formatted: Value) -> Value {
        self.convo.mention = None;
        self.convo.mention_seq += 1;
        let mentions = std::mem::take(&mut self.convo.text_mentions);
        logic::merge_mentions(formatted, &self.convo.mention_text, &mentions)
    }

    /// The same for an edit, which keeps the picked names: an edit Telegram
    /// refuses stays in the composer to be sent again.
    pub(super) fn convo_edited_text(&mut self, formatted: Value) -> Value {
        self.convo.mention = None;
        self.convo.mention_seq += 1;
        logic::merge_mentions(formatted, &self.convo.mention_text, &self.convo.text_mentions)
    }

    /// Take the names picked in the composer's text out with it, so they can
    /// come back when that text does.
    pub(super) fn convo_take_mentions(&mut self) -> PickedMentions {
        self.convo.mention = None;
        self.convo.mention_seq += 1;
        PickedMentions(std::mem::take(&mut self.convo.text_mentions), self.convo.mention_text.clone())
    }

    /// Put back names taken with `convo_take_mentions`, along with the text
    /// they sit in, which the composer holds again.
    pub(super) fn convo_restore_mentions(&mut self, picked: PickedMentions) {
        self.convo.mention = None;
        self.convo.mention_seq += 1;
        self.convo.text_mentions = picked.0;
        self.convo.mention_text = picked.1;
    }

    /// Route a message being sent into the comment thread or forum topic on
    /// screen.
    pub(super) fn convo_decorate_send(&self, request: &mut Value) {
        let Some(thread) = self.store.open.as_ref().and_then(|o| o.thread.as_ref()) else { return };
        logic::decorate_thread_send(request, thread.thread_id, thread.topic);
    }

    // -- profiles and links -------------------------------------------------

    /// Show the info panel for whoever sent a message.
    pub(super) fn open_profile(&mut self, sender: Sender, cx: &mut Context<Self>) {
        match sender {
            Sender::Chat(chat_id) => self.open_info_when_known(chat_id, cx),
            Sender::User(user_id) => {
                // The profile is the info panel of the private chat with them.
                let existing = self
                    .store
                    .chats
                    .values()
                    .find(|c| matches!(c.kind, ChatKind::Private { user_id: id } if id == user_id))
                    .map(|c| c.id);
                if let Some(chat_id) = existing {
                    self.open_info_when_known(chat_id, cx);
                    return;
                }
                let response = self.store.td.request(json!({"@type": "createPrivateChat", "user_id": user_id, "force": false}));
                cx.spawn(async move |this, cx| {
                    let result = response.await;
                    this.update(cx, |this, cx| match result {
                        Ok(chat) => this.open_info_when_known(int(&chat["id"]), cx),
                        Err(error) => this.show_notice(error.to_string(), cx),
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// Run `f` once the store has heard of a chat. The answer to a request can
    /// arrive a moment before the update that describes the chat it names.
    fn when_chat_known(
        &self,
        chat_id: i64,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let handle = self.convo.window;
        cx.spawn(async move |this, cx| {
            for _ in 0..40 {
                let known = this.update(cx, |this, _| this.store.chats.contains_key(&chat_id)).unwrap_or(true);
                if known {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(25)).await;
            }
            handle
                .update(cx, |_, window, cx| {
                    this.update(cx, |this, cx| {
                        if !account_in_front(this.account_active, this.app_lock.locked) {
                            return;
                        }
                        if this.store.chats.contains_key(&chat_id) {
                            f(this, window, cx);
                        } else {
                            this.show_notice("Couldn't open that chat.", cx);
                        }
                    })
                    .ok();
                })
                .ok();
        })
        .detach();
    }

    fn open_info_when_known(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        self.when_chat_known(chat_id, cx, move |this, window, cx| this.open_info(chat_id, window, cx));
    }

    /// Open a chat, at a message if one is given.
    pub(super) fn open_chat_when_known(&mut self, chat_id: i64, message_id: Option<i64>, cx: &mut Context<Self>) {
        self.when_chat_known(chat_id, cx, move |this, window, cx| match message_id {
            Some(message_id) => this.jump_to_message(chat_id, message_id, cx),
            None => this.select_chat(chat_id, window, cx),
        });
    }

    /// A link in a message was clicked. Telegram links open here; the rest
    /// go to the browser. `mention` is set for "@username" in message text,
    /// which shows the profile rather than opening the conversation.
    pub(super) fn open_link(&mut self, url: &str, mention: bool, cx: &mut Context<Self>) {
        // An "@name" in a message is a username whatever its length.
        let mentioned = url.strip_prefix("https://t.me/").filter(|name| mention && !name.is_empty() && !name.contains('/'));
        let link = match mentioned {
            Some(name) => TgLink::Chat { username: name.to_string(), post: None },
            None => match logic::parse_link(url) {
                Some(link) => link,
                None => {
                    cx.open_url(url);
                    return;
                }
            },
        };
        match link {
            TgLink::User(user_id) => self.open_profile(Sender::User(user_id), cx),
            TgLink::Chat { username, post } => {
                let response = self.store.td.request(json!({"@type": "searchPublicChat", "username": username}));
                cx.spawn(async move |this, cx| {
                    let result = response.await;
                    this.update(cx, |this, cx| match result {
                        Ok(chat) => {
                            let chat_id = int(&chat["id"]);
                            if mention && post.is_none() {
                                this.open_info_when_known(chat_id, cx);
                            } else {
                                this.open_chat_when_known(chat_id, post.map(|post| post * logic::POST_ID_STEP), cx);
                            }
                        }
                        Err(_) => this.show_notice(format!("Couldn't find @{username} on Telegram."), cx),
                    })
                    .ok();
                })
                .detach();
            }
            TgLink::PrivatePost(url) => {
                let response = self.store.td.request(json!({"@type": "getMessageLinkInfo", "url": url}));
                cx.spawn(async move |this, cx| {
                    let result = response.await;
                    this.update(cx, |this, cx| {
                        let info = result.unwrap_or(Value::Null);
                        let chat_id = int(&info["chat_id"]);
                        if chat_id == 0 {
                            this.show_notice("That message is in a chat you don't have access to.", cx);
                            return;
                        }
                        let message_id = Some(int(&info["message"]["id"])).filter(|id| *id != 0);
                        // A link to a forum topic rather than to a message in it.
                        let topic = (info["topic_id"]["@type"] == "messageTopicForum").then(|| int(&info["topic_id"]["forum_topic_id"]) as i32);
                        match (message_id, topic) {
                            (None, Some(topic)) => {
                                this.when_chat_known(chat_id, cx, move |this, window, cx| this.open_topic(chat_id, topic, window, cx))
                            }
                            _ => this.open_chat_when_known(chat_id, message_id, cx),
                        }
                    })
                    .ok();
                })
                .detach();
            }
            TgLink::Invite(link) => self.open_invite(link, cx),
        }
    }

    fn open_invite(&mut self, link: String, cx: &mut Context<Self>) {
        let response = self.store.td.request(json!({"@type": "checkChatInviteLink", "invite_link": link}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let info = match result {
                    Ok(info) => info,
                    Err(error) => {
                        this.show_notice(join_error(&error.message), cx);
                        return;
                    }
                };
                // Already inside: just open the chat.
                let chat_id = int(&info["chat_id"]);
                let member = this.store.chats.get(&chat_id).is_some_and(|chat| {
                    !matches!(this.bottom_bar(chat), BottomBar::Join { .. } | BottomBar::Gone(_))
                });
                if member {
                    this.open_chat_when_known(chat_id, None, cx);
                    return;
                }
                let photo = this.store.note_photo(&info["photo"]);
                this.convo.invite = Some(Invite {
                    link,
                    title: info["title"].as_str().unwrap_or("").to_string().into(),
                    description: info["description"].as_str().unwrap_or("").to_string().into(),
                    photo,
                    accent: int(&info["accent_color_id"]) as i32,
                    members: int(&info["member_count"]) as i32,
                    channel: info["type"]["@type"] == "inviteLinkChatTypeChannel",
                    request: info["creates_join_request"].as_bool().unwrap_or(false),
                    busy: false,
                    error: None,
                });
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn accept_invite(&mut self, cx: &mut Context<Self>) {
        let Some(invite) = self.convo.invite.as_mut().filter(|i| !i.busy) else { return };
        invite.busy = true;
        invite.error = None;
        let response = self.store.td.request(json!({"@type": "joinChatByInviteLink", "invite_link": invite.link}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(chat) => {
                        this.convo.invite = None;
                        this.open_chat_when_known(int(&chat["id"]), None, cx);
                    }
                    Err(error) if error.message.contains("INVITE_REQUEST_SENT") => {
                        this.convo.invite = None;
                        this.show_notice("Join request sent. An admin has to approve it.", cx);
                    }
                    Err(error) => {
                        if let Some(invite) = this.convo.invite.as_mut() {
                            invite.busy = false;
                            invite.error = Some(join_error(&error.message).into());
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn close_invite(&mut self, cx: &mut Context<Self>) {
        self.convo.invite = None;
        cx.notify();
    }

    /// Where a "Forwarded from" header leads.
    pub(super) fn open_origin(&mut self, origin: Origin, cx: &mut Context<Self>) {
        match origin {
            Origin::User(user_id) => self.open_profile(Sender::User(user_id), cx),
            Origin::Chat(chat_id, 0) => self.open_chat_when_known(chat_id, None, cx),
            Origin::Chat(chat_id, message_id) => self.open_chat_when_known(chat_id, Some(message_id), cx),
            Origin::Unknown => {}
        }
    }

    // -- notices with an action ---------------------------------------------

    fn show_notice_with_chat(&mut self, text: impl Into<SharedString>, chat_id: i64, cx: &mut Context<Self>) {
        self.show_notice(text, cx);
        self.convo.notice_action = Some((self.notice_seq, chat_id));
    }

    /// The chat the notice on screen offers to open, if it offers one.
    pub(super) fn notice_chat(&self) -> Option<i64> {
        self.convo.notice_action.filter(|(seq, _)| *seq == self.notice_seq).map(|(_, chat_id)| chat_id)
    }

    pub(super) fn open_notice_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(chat_id) = self.notice_chat() else { return };
        self.notice = None;
        self.select_chat(chat_id, window, cx);
        self.scroll_to_bottom(cx);
    }

    // -- message properties and deleting ------------------------------------

    /// Best guess at what a message allows, until Telegram answers.
    fn guess_props(&self, message: &Message) -> Props {
        let chat = self.store.chats.get(&message.chat_id);
        let sent = message.sending == Sending::Sent;
        let open = chat.is_some_and(|c| !c.protected) && message.can_be_saved;
        let admin = chat.and_then(|c| self.store.group(c)).is_some_and(|g| match g.status {
            Membership::Creator { .. } => true,
            Membership::Admin { can_delete, .. } => can_delete,
            _ => false,
        });
        let private = chat.is_some_and(|c| c.user_id().is_some());
        let basic = chat.is_some_and(|c| matches!(c.kind, ChatKind::BasicGroup { .. }));
        let tools = super::message_tools::fallback_tools(super::message_tools::ToolChat {
            secret: chat.is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. })),
            protected: chat.is_some_and(|c| c.protected),
            sent,
            service: message.is_service(),
            has_text: !message.copy_text().is_empty(),
        });
        Props {
            edit: sent && message.outgoing && message.can_edit_text() && !chat.is_some_and(|c| c.is_channel()),
            pin: sent && !message.is_service() && chat.is_some_and(|c| self.can_pin_here(c)),
            forward: sent && open && !message.is_service(),
            copy: open,
            reply: sent && !message.is_service(),
            delete_self: private || basic,
            delete_all: message.outgoing || private || admin,
            translate: tools.translate,
            link: false,
            report: false,
            spam: false,
        }
    }

    /// What the context menu may offer for a message: Telegram's answer if
    /// it has arrived, a sensible guess until then.
    pub(super) fn message_props(&self, message: &Message) -> Props {
        let props = match self.convo.props {
            Some((id, props)) if id == message.id => props,
            _ => self.guess_props(message),
        };
        self.secret_props(message.chat_id, props)
    }

    /// Telegram's answer to `getMessageProperties`, as what a message allows.
    pub(super) fn props_from(&self, found: &Value, message: &Message) -> Props {
        let flag = |name: &str| found[name].as_bool().unwrap_or(false);
        let chat = self.store.chats.get(&message.chat_id);
        let tools = super::message_tools::answered_tools(super::message_tools::ToolAnswer {
            secret: chat.is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. })),
            protected: chat.is_some_and(|c| c.protected),
            service: message.is_service(),
            has_text: !message.copy_text().is_empty(),
            can_get_link: flag("can_get_link"),
            can_report: flag("can_report_chat"),
            can_spam: flag("can_report_supergroup_spam"),
        });
        Props {
            edit: flag("can_be_edited") && message.can_edit_text(),
            pin: flag("can_be_pinned") && self.pins_here(),
            forward: flag("can_be_forwarded"),
            copy: flag("can_be_copied"),
            reply: flag("can_be_replied"),
            delete_self: flag("can_be_deleted_only_for_self"),
            delete_all: flag("can_be_deleted_for_all_users"),
            translate: tools.translate,
            link: tools.link,
            report: tools.report,
            spam: tools.spam,
        }
    }

    /// Ask Telegram what the message under the context menu allows.
    pub(super) fn fetch_props(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.convo.props = None;
        let poll_ticket = self.polls_forget_props();
        let Some(message) = self.store.find_message(message_id).filter(|m| m.sending == Sending::Sent) else { return };
        let Some(open) = &self.store.open else { return };
        let (chat, epoch) = (open.chat_id, open.epoch);
        let response = self.store.td.request(json!({
            "@type": "getMessageProperties", "chat_id": message.chat_id, "message_id": message_id,
        }));
        cx.spawn(async move |this, cx| {
            let Ok(found) = response.await else { return };
            this.update(cx, |this, cx| {
                if !this.store.window_is(chat, epoch) { return; }
                let Some(message) = this.store.find_message(message_id) else { return };
                let props = this.props_from(&found, message);
                this.convo.props = Some((message_id, props));
                this.polls_note_props(poll_ticket, message_id, &found);
                if this.menu.is_some() {
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn resend_message(&mut self, chat_id: i64, message_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let Some(request) = self.store.find_message(message_id).filter(|m| m.chat_id == chat_id).and_then(Message::resend_request) else {
            return;
        };
        let response = self.store.td.request(request);
        cx.spawn(async move |this, cx| {
            // TDLib replaces the failed bubble via updates. A null entry means it declined the retry.
            if !response.await.is_ok_and(|result| result["messages"][0].is_object()) {
                this.update(cx, |this, cx| this.show_notice("Couldn’t resend this message.", cx)).ok();
            }
        })
        .detach();
    }

    /// Context menu "Delete": ask how, when there is a choice to make.
    pub(super) fn delete_asking(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        let Some(message) = self.store.find_message(message_id) else { return };
        let chat_id = message.chat_id;
        // Unsent messages are simply discarded.
        if message.sending != Sending::Sent {
            self.delete_message(message_id, cx);
            return;
        }
        let props = self.message_props(message);
        // A group admin may also wipe everything a member sent.
        let moderator = self
            .store
            .chats
            .get(&chat_id)
            .filter(|c| matches!(c.kind, ChatKind::Supergroup { .. }))
            .and_then(|c| self.store.group(c))
            .is_some_and(|g| matches!(g.status, Membership::Creator { .. } | Membership::Admin { can_delete: true, .. }));
        let sender = match message.sender {
            Sender::User(id) if moderator && id != self.store.me => {
                Some((id, self.store.users.get(&id).map(|u| u.first_name.clone()).unwrap_or_default()))
            }
            _ => None,
        };
        match (props.delete_all, props.delete_self) {
            (false, false) => self.show_notice("This message can't be deleted.", cx),
            (true, false) if sender.is_none() => self.delete_messages(chat_id, message_id, true, cx),
            (false, true) => self.delete_messages(chat_id, message_id, false, cx),
            (for_all, for_self) => {
                self.convo.delete = Some(DeleteDialog { chat_id, message_id, for_all, for_self, sender });
            }
        }
    }

    fn delete_messages(&mut self, chat_id: i64, message_id: i64, revoke: bool, cx: &mut Context<Self>) {
        self.request_logged(
            json!({"@type": "deleteMessages", "chat_id": chat_id, "message_ids": [message_id], "revoke": revoke}),
            cx,
        );
    }

    /// A choice in the delete dialog.
    pub(super) fn confirm_delete(&mut self, revoke: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = self.convo.delete.take() {
            self.delete_messages(dialog.chat_id, dialog.message_id, revoke, cx);
        }
        cx.notify();
    }

    pub(super) fn confirm_delete_all_from_sender(&mut self, cx: &mut Context<Self>) {
        if let Some(DeleteDialog { chat_id, sender: Some((user_id, _)), .. }) = self.convo.delete.take() {
            self.request_logged(
                json!({
                    "@type": "deleteChatMessagesBySender", "chat_id": chat_id,
                    "sender_id": {"@type": "messageSenderUser", "user_id": user_id},
                }),
                cx,
            );
        }
        cx.notify();
    }

    pub(super) fn close_delete(&mut self, cx: &mut Context<Self>) {
        self.convo.delete = None;
        cx.notify();
    }

    // -- forwarding ---------------------------------------------------------

    fn forward_same_source(&self, from_chat: i64) -> bool {
        self.store.open.as_ref().is_some_and(|open| open.chat_id == from_chat)
    }

    fn forward_item(store: &crate::store::Store, message: &Message) -> logic::ForwardItem {
        use crate::store::{Content, safe_preview};
        let chat_user = store.chats.get(&message.chat_id).and_then(|chat| chat.user_id());
        let service = crate::store::message_telegram_service(message, chat_user);
        let shown = |caption: &crate::store::RichText| safe_preview(caption, service).to_string();
        let (label, caption) = match &message.content {
            Content::Photo { caption, .. } => ("Photo".into(), shown(caption)),
            Content::Video { gif: true, caption, .. } => ("GIF".into(), shown(caption)),
            Content::Video { caption, .. } => ("Video".into(), shown(caption)),
            Content::Document { name, caption, .. } => (name.to_string(), shown(caption)),
            Content::Audio { title, caption, .. } => (title.to_string(), shown(caption)),
            Content::Voice { caption, .. } => ("Voice message".into(), shown(caption)),
            _ => (crate::store::message_snippet(message, false).to_string(), String::new()),
        };
        logic::ForwardItem { sender: store.sender_name(message.sender).to_string(), label, caption }
    }

    /// Context menu "Forward": pick where the message should go.
    pub(super) fn start_forward(&mut self, message_id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.start_forward_many(vec![message_id], window, cx);
    }

    /// Selection "Forward": the same dialog, for every message that may leave this chat.
    pub(super) fn start_forward_many(&mut self, ids: Vec<i64>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let mut ids = logic::sorted_forward_ids(ids);
        let Some(from_chat) = ids.iter().find_map(|id| {
            let message = self.store.find_message(*id)?;
            self.message_props(&message).forward.then_some(message.chat_id)
        }) else {
            return;
        };
        ids.retain(|id| {
            self.store.find_message(*id).is_some_and(|m| m.chat_id == from_chat && self.message_props(&m).forward)
        });
        if ids.is_empty() {
            return;
        }
        let me = self.store.me;
        let recent: Vec<i64> = self.store.chat_list(ListKey::Main).iter().copied().take(80).collect();
        let mut base = vec![me];
        base.extend(recent.into_iter().filter(|id| *id != me));
        base.retain(|id| *id == me || self.store.chats.get(id).is_some_and(|c| self.can_write(c)));
        self.convo.forward_gen += 1;
        let items = ids.iter().filter_map(|id| self.store.find_message(*id).map(|m| Self::forward_item(&self.store, m))).collect();
        self.convo.forward = Some(Forward {
            from_chat,
            ids,
            base,
            results: None,
            selected: 0,
            scroll: ScrollHandle::new(),
            seq: 0,
            generation: self.convo.forward_gen,
            sending: false,
            error: None,
            dests: Vec::new(),
            items,
            accepted: Vec::new(),
            locked: None,
            hide_sender: false,
            remove_caption: false,
            review: false,
            forum: None,
            topic_query: String::new(),
        });
        // Saved Messages heads the list; make sure Telegram has told us of it.
        if !self.store.chats.contains_key(&me) {
            self.store.td.send(json!({"@type": "createPrivateChat", "user_id": me, "force": false}));
        }
        let search = self.convo.forward_search.clone();
        search.update(cx, |input, cx| input.clear(cx));
        window.focus(&search.focus_handle(cx), cx);
        cx.notify();
    }

    pub(super) fn close_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.convo.forward.take().is_some() && self.store.open.is_some() {
            self.focus_composer(window, cx);
        }
        cx.notify();
    }

    fn forward_search_changed(&mut self, cx: &mut Context<Self>) {
        let query = self.convo.forward_search.read(cx).text().trim().to_string();
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.review && !f.sending) else { return };
        forward.seq += 1;
        forward.selected = 0;
        forward.scroll.scroll_to_item(0);
        forward.error = None;
        // Choosing a topic: the search narrows the topics.
        if forward.forum.is_some() {
            forward.topic_query = query.to_lowercase();
            cx.notify();
            return;
        }
        let seq = forward.seq;
        let generation = forward.generation;
        if query.is_empty() {
            forward.results = None;
            cx.notify();
            return;
        }
        // Saved Messages is found by its name too.
        let me = self.store.me;
        let saved = "saved messages".contains(&query.to_lowercase());
        forward.results = Some(if saved { vec![me] } else { Vec::new() });
        for kind in ["searchChats", "searchChatsOnServer"] {
            let response = self.store.td.request(json!({"@type": kind, "query": query, "limit": 30}));
            cx.spawn(async move |this, cx| {
                let Ok(found) = response.await else { return };
                this.update(cx, |this, cx| {
                    let ids: Vec<i64> = found["chat_ids"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_i64)
                        .filter(|id| *id == me || this.store.chats.get(id).is_some_and(|c| this.can_write(c)))
                        .collect();
                    let Some(forward) = this.convo.forward.as_mut().filter(|f| f.seq == seq && f.generation == generation) else { return };
                    let results = forward.results.get_or_insert_with(Vec::new);
                    for id in ids {
                        if !results.contains(&id) {
                            results.push(id);
                        }
                    }
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }
        cx.notify();
    }

    pub(super) fn forward_move(&mut self, delta: isize, cx: &mut Context<Self>) {
        let topics = self.forward_topics().map(|t| t.len());
        let Some(forward) = self.convo.forward.as_mut() else { return };
        let count = topics.unwrap_or(forward.shown().len()) as isize;
        if count > 0 {
            forward.selected = (forward.selected as isize + delta).clamp(0, count - 1) as usize;
            forward.scroll.scroll_to_item(forward.selected);
            cx.notify();
        }
    }

    fn forward_pick_selected(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_ref().filter(|f| !f.sending && !f.review) else { return };
        let selected = forward.selected;
        if let Some(forum) = forward.forum {
            if let Some(topic) = self.forward_topics().and_then(|t| t.get(selected).copied()) {
                self.forward_toggle_topic(forum, topic, cx);
            }
            return;
        }
        if let Some(chat_id) = forward.shown().get(selected).copied() {
            self.forward_to(chat_id, cx);
        }
    }

    /// The topics offered while a forum is being sent to.
    pub(super) fn forward_topics(&self) -> Option<Vec<i32>> {
        let forward = self.convo.forward.as_ref()?;
        Some(self.topics_pick_view(forward.forum?, &forward.topic_query))
    }

    /// A chat was picked. A forum asks for topics; anything else is toggled.
    pub(super) fn forward_to(&mut self, chat_id: i64, cx: &mut Context<Self>) {
        if !self.is_forum(chat_id) {
            self.forward_toggle((chat_id, None), cx);
            return;
        }
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending && !f.review) else { return };
        forward.forum = Some(chat_id);
        forward.topic_query.clear();
        forward.selected = 0;
        forward.scroll.scroll_to_item(0);
        forward.error = None;
        self.convo.forward_search.update(cx, |input, cx| input.clear(cx));
        self.topics_pick(chat_id, "", cx);
        cx.notify();
    }

    /// From the topics back to the chats.
    pub(super) fn forward_back(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending) else { return };
        forward.forum = None;
        forward.topic_query.clear();
        forward.selected = 0;
        forward.scroll.scroll_to_item(0);
        forward.error = None;
        self.convo.forward_search.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    pub(super) fn forward_toggle_topic(&mut self, chat_id: i64, topic: i32, cx: &mut Context<Self>) {
        self.forward_toggle((chat_id, Some(topic)), cx);
    }

    fn forward_toggle(&mut self, dest: logic::ForwardDest, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending && !f.review) else { return };
        logic::toggle_dest(&mut forward.dests, dest);
        forward.error = None;
        cx.notify();
    }

    pub(super) fn forward_open_review(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending && !f.dests.is_empty()) else { return };
        forward.review = true;
        forward.error = None;
        cx.notify();
    }

    pub(super) fn forward_leave_review(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending) else { return };
        forward.review = false;
        cx.notify();
    }

    pub(super) fn forward_toggle_hide(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending && !f.remove_caption) else { return };
        forward.hide_sender = !forward.hide_sender;
        cx.notify();
    }

    pub(super) fn forward_toggle_caption(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| !f.sending) else { return };
        forward.remove_caption = !forward.remove_caption;
        if forward.remove_caption {
            forward.hide_sender = true;
        }
        cx.notify();
    }

    pub(super) fn forward_dest_chosen(&self, dest: logic::ForwardDest) -> bool {
        self.convo.forward.as_ref().is_some_and(|f| f.dests.contains(&dest))
    }

    fn forward_place_name(&self, chat_id: i64, topic: Option<i32>) -> String {
        let name = if chat_id == self.store.me {
            "Saved Messages".to_string()
        } else {
            self.store.chats.get(&chat_id).map(|c| c.title.to_string()).unwrap_or_default()
        };
        match topic {
            Some(topic) => format!("{} · {name}", self.topic_name(chat_id, topic)),
            None => name,
        }
    }

    /// Send to each destination still waiting. A late answer for another dialog or account is dropped.
    pub(super) fn forward_confirm(&mut self, cx: &mut Context<Self>) {
        let Some(forward) = self.convo.forward.as_mut().filter(|f| f.review && !f.sending) else { return };
        if forward.locked.is_none() {
            let (send_copy, remove_caption) = logic::forward_copy_flags(forward.hide_sender, forward.remove_caption);
            forward.locked = Some((send_copy, remove_caption));
        }
        let (send_copy, remove_caption) = forward.locked.unwrap_or((false, false));
        let pending = logic::pending_forward(&forward.dests, &forward.ids, &forward.accepted);
        if pending.is_empty() {
            return;
        }
        forward.sending = true;
        forward.error = None;
        let from = forward.from_chat;
        let generation = forward.generation;
        let account = self.account_id;
        let td = Arc::clone(&self.store.td);
        cx.spawn(async move |this, cx| {
            for (chat_id, topic, ids) in pending.into_iter().map(|(dest, ids)| (dest.0, dest.1, ids)) {
                let mut request = logic::forward_request(chat_id, topic, from, &ids, false, false);
                request["send_copy"] = json!(send_copy);
                request["remove_caption"] = json!(remove_caption);
                let response = match this.update(cx, |this, cx| {
                    if this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) {
                        return None;
                    }
                    let same_source = this.forward_same_source(from);
                    let Some(forward) = this.convo.forward.as_mut() else { return None };
                    if forward.generation != generation || forward.from_chat != from {
                        return None;
                    }
                    if !same_source {
                        forward.sending = false;
                        forward.error = Some("Switch back to the original chat before forwarding".into());
                        cx.notify();
                        return None;
                    }
                    Some(this.store.td.request(request))
                }) {
                    Ok(Some(response)) => response,
                    _ => return,
                };
                match response.await {
                    Ok(value) => {
                        let keep = this.update(cx, |this, cx| {
                            if this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) {
                                return false;
                            }
                            let Some(forward) = this.convo.forward.as_mut().filter(|f| f.generation == generation && f.from_chat == from) else {
                                return false;
                            };
                            match logic::classify_forward(&ids, &value) {
                                Some((accepted, failed)) => {
                                    logic::remember_accepted(&mut forward.accepted, (chat_id, topic), &accepted);
                                    if !failed.is_empty() {
                                        forward.sending = false;
                                        forward.error = Some("Some messages were not forwarded".into());
                                        cx.notify();
                                        return false;
                                    }
                                }
                                None => {
                                    // Copies with no null holes cannot be paired, so they are not sent again.
                                    logic::remember_accepted(&mut forward.accepted, (chat_id, topic), &ids);
                                    forward.sending = false;
                                    forward.error = Some("Some messages could not be matched and were not sent again".into());
                                    cx.notify();
                                    return false;
                                }
                            }
                            cx.notify();
                            true
                        });
                        if !matches!(keep, Ok(true)) {
                            return;
                        }
                    }
                    Err(error) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) {
                                return;
                            }
                            let Some(forward) = this.convo.forward.as_mut().filter(|f| f.generation == generation && f.from_chat == from) else {
                                return;
                            };
                            forward.sending = false;
                            forward.error = Some(error.to_string().into());
                            cx.notify();
                        });
                        return;
                    }
                }
            }
            let _ = this.update(cx, |this, cx| {
                if this.account_id != account || !Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                let dests = {
                    let Some(forward) = this.convo.forward.as_ref().filter(|f| f.generation == generation && f.from_chat == from) else {
                        return;
                    };
                    if !logic::pending_forward(&forward.dests, &forward.ids, &forward.accepted).is_empty() {
                        return;
                    }
                    forward.dests.clone()
                };
                this.convo.forward = None;
                if account_in_front(this.account_active, this.app_lock.locked) {
                        let here = dests.len() == 1
                            && this.store.open.as_ref().is_some_and(|o| o.chat_id == dests[0].0 && o.thread.as_ref().map(|t| t.topic) == dests[0].1);
                        if here {
                            this.jump_to_latest(cx);
                        } else if dests.len() == 1 {
                            let (chat_id, topic) = dests[0];
                            this.show_notice_with_chat(format!("Forwarded to {}", this.forward_place_name(chat_id, topic)), chat_id, cx);
                        } else if let Some(&(chat_id, _)) = dests.first() {
                            this.show_notice_with_chat(format!("Forwarded to {} chats", dests.len()), chat_id, cx);
                        }
                        this.in_window(cx, |this, window, cx| {
                            if this.store.open.is_some() {
                                this.focus_composer(window, cx);
                            }
                        });
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    // -- comment threads ----------------------------------------------------

    /// Open the comments of a channel post in place of the channel.
    pub(super) fn open_comments(&mut self, channel_id: i64, post_id: i64, cx: &mut Context<Self>) {
        if self.convo.comments_busy {
            return;
        }
        self.convo.comments_busy = true;
        let response = self.store.td.request(json!({
            "@type": "getMessageThread", "chat_id": channel_id, "message_id": post_id,
        }));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                this.convo.comments_busy = false;
                let info = match result {
                    Ok(info) => info,
                    Err(error) => {
                        this.show_notice(error.to_string(), cx);
                        return;
                    }
                };
                // Still looking at that channel?
                if this.store.open.as_ref().is_none_or(|o| o.chat_id != channel_id) {
                    return;
                }
                let group_id = int(&info["chat_id"]);
                let thread_id = int(&info["message_thread_id"]);
                this.when_chat_known(group_id, cx, move |this, window, cx| {
                    let thread = Thread { thread_id, channel_id, post_id, oldest: 0, root: Vec::new(), topic: 0, last_read: 0 };
                    this.show_thread(group_id, thread, Some(&info), Default::default(), window, cx);
                });
            })
            .ok();
        })
        .detach();
    }

    /// Show a comment thread (`info` describes its post) or a forum topic
    /// (`draft` is what was left typed in it) in place of the chat.
    pub(super) fn show_thread(
        &mut self,
        group_id: i64,
        thread: Thread,
        info: Option<&Value>,
        draft: crate::store::RichText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_draft(cx);
        self.menu = None;
        let placeholder = if thread.topic != 0 { "Message" } else { "Comment" };
        self.store.open_thread(group_id, thread);
        self.recorder_cancel_if_moved(cx);
        // The post itself heads the thread.
        if let Some(info) = info {
            self.store.set_thread_root(group_id, info);
        }
        self.reply_to = None;
        self.reply_quote = None;
        self.selection = None;
        self.editing = None;
        self.at_bottom = true;
        self.composer.update(cx, |input, cx| {
            input.set_draft(draft, cx);
            input.set_placeholder(placeholder, cx);
        });
        // The thread's draft starts with preview defaults of its own.
        self.compose_links_reset();
        self.compose_links_refresh(cx);
        if let Some(open) = &self.store.open {
            let this = cx.weak_entity();
            open.list.set_scroll_handler(move |event, _window, cx| {
                let near_top = event.visible_range.start < 12;
                let near_bottom = event.visible_range.end + 12 >= event.count;
                let at_bottom = event.is_following_tail || event.visible_range.end + 1 >= event.count;
                this.update(cx, |this, cx| {
                    if near_top {
                        this.load_history(cx);
                    }
                    if near_bottom {
                        this.convo_load_newer(cx);
                    }
                    if this.at_bottom != at_bottom {
                        this.at_bottom = at_bottom;
                        if at_bottom && account_in_front(this.account_active, this.app_lock.locked) {
                            this.store.mark_open_chat_read();
                        }
                        cx.notify();
                    }
                })
                .ok();
            });
        }
        self.convo_chat_opened(group_id, cx);
        self.load_history(cx);
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// "Back to channel": return to the post the comments belong to. From a
    /// forum topic, back to the forum's list of topics.
    pub(super) fn close_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((chat_id, thread)) = self.store.open.as_ref().and_then(|o| Some((o.chat_id, o.thread.clone()?))) else { return };
        if thread.topic != 0 {
            self.close_topic(chat_id, window, cx);
            return;
        }
        // Leave nothing typed behind as the group's own draft.
        self.composer.update(cx, |input, cx| input.clear(cx));
        self.editing = None;
        self.select_chat(thread.channel_id, window, cx);
        if self.store.open.as_ref().is_some_and(|o| o.chat_id == thread.channel_id) {
            self.jump_in_open(thread.post_id, cx);
        }
    }

    /// History paging for a comment thread. Returns false for an ordinary
    /// chat, whose history the caller loads itself.
    pub(super) fn convo_load_history(&mut self, cx: &mut Context<Self>) -> bool {
        // A forum shows its topics, not one history of everything.
        if self.store.open.as_ref().is_some_and(|o| o.topic_list) {
            self.topics_load(cx);
            return true;
        }
        let Some(open) = self.store.open.as_mut() else { return false };
        let Some(thread) = open.thread.as_ref() else { return false };
        if open.loading_older || open.reached_top {
            return true;
        }
        open.loading_older = true;
        let (chat_id, epoch) = (open.chat_id, open.epoch);
        let (thread_id, from) = (thread.thread_id, thread.oldest);
        let response = self.store.td.request(logic::thread_history(chat_id, thread_id, thread.topic, from, 0, 50));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                let page = result.unwrap_or(Value::Null);
                let current = this.store.open.as_ref().is_some_and(|o| {
                    o.chat_id == chat_id && o.loading_older && o.thread.as_ref().is_some_and(|t| t.thread_id == thread_id && t.oldest == from)
                });
                if !current {
                    return;
                }
                let oldest = page["messages"].as_array().and_then(|m| m.iter().map(|m| int(&m["id"])).filter(|id| *id != 0).min());
                // The thread was reloaded or replaced meanwhile: stale.
                if this.store.merge_history(chat_id, epoch, &page).is_none() {
                    return;
                }
                this.fetch_custom_emoji(cx);
                let Some(open) = this.store.open.as_mut() else { return };
                match (oldest, open.thread.as_mut()) {
                    // Nothing older than what we have: the top is reached.
                    (Some(oldest), Some(thread)) if from == 0 || oldest < from => thread.oldest = oldest,
                    _ => open.reached_top = true,
                }
                if !open.reached_top && open.messages.len() < 40 {
                    this.convo_load_history(cx);
                }
                if account_in_front(this.account_active, this.app_lock.locked) && this.at_bottom && super::window_is_active(cx) {
                    this.store.mark_open_chat_read();
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        true
    }
}

/// The account on screen, and only while unlocked, may mark messages read
/// or move focus. A hidden slot keeps its own chats but must not touch the
/// shared window or send read receipts for them.
fn account_in_front(account_active: bool, locked: bool) -> bool {
    account_active && !locked
}

/// Handler for clicks on links inside message text.
pub(super) fn link_opener(
    this: gpui::WeakEntity<Hotline>,
) -> impl Fn(&SharedString, bool, &mut Window, &mut App) + Clone + 'static {
    move |url, mention, _window, cx| {
        this.update(cx, |this, cx| this.open_link(url, mention, cx)).ok();
    }
}

/// Explain why joining failed in plain words.
fn join_error(message: &str) -> String {
    match message {
        m if m.contains("INVITE_HASH_EXPIRED") || m.contains("INVITE_HASH_INVALID") => {
            "This invite link has expired or was revoked.".into()
        }
        m if m.contains("USER_ALREADY_PARTICIPANT") => "You're already a member.".into(),
        m if m.contains("CHANNELS_TOO_MUCH") => "You've joined too many groups and channels. Leave one first.".into(),
        m if m.contains("USERS_TOO_MUCH") => "This group is full.".into(),
        m if m.contains("USER_BANNED_IN_CHANNEL") || m.contains("CHANNEL_PRIVATE") => {
            "You can't join this chat.".into()
        }
        other => crate::td::humanize_error(other),
    }
}

#[cfg(test)]
mod tests {
    use super::{Hotline, account_in_front};
    use crate::store::{Content, Store};
    use serde_json::json;

    #[test]
    fn hidden_or_locked_account_does_not_mark_read_or_take_the_window() {
        assert!(account_in_front(true, false));
        assert!(!account_in_front(false, false));
        assert!(!account_in_front(true, true));
        assert!(!account_in_front(false, true));
    }

    #[test]
    fn pin_list_and_forward_review_mask_previews_without_changing_the_message() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        let photo = store.parse_message(&json!({
            "id": 1, "chat_id": 1, "sender_id": {"@type": "messageSenderUser", "user_id": 1},
            "content": {"@type": "messagePhoto", "caption": {"text": "see secret ✨", "entities": [
                {"offset": 4, "length": 6, "type": {"@type": "textEntityTypeSpoiler"}},
            ]}},
        }));
        assert_eq!(crate::store::message_snippet(&photo, false).as_ref(), "Photo, see ······ ✨");
        let item = Hotline::forward_item(&store, &photo);
        assert_eq!(item.label, "Photo");
        assert_eq!(item.caption, "see ······ ✨");
        let Content::Photo { caption, .. } = &photo.content else { panic!("photo") };
        assert_eq!(caption.text.as_ref(), "see secret ✨");

        let code = store.parse_message(&json!({
            "id": 2, "chat_id": 9, "sender_id": {"@type": "messageSenderUser", "user_id": 9},
            "forward_info": {"origin": {"@type": "messageOriginUser", "sender_user_id": 777000}},
            "content": {"@type": "messageText", "text": {"text": "Login code: 13579.", "entities": []}},
        }));
        assert_eq!(crate::store::message_snippet(&code, false).as_ref(), "Login code: ·····.");
        let item = Hotline::forward_item(&store, &code);
        assert_eq!(item.label, "Login code: ·····.");
        assert!(item.caption.is_empty());
        assert_eq!(code.copy_text().as_ref(), "Login code: 13579.");

        let service_photo = store.parse_message(&json!({
            "id": 3, "chat_id": 777000, "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
            "content": {"@type": "messagePhoto", "caption": {"text": "Login code: 12345.", "entities": []}},
        }));
        let item = Hotline::forward_item(&store, &service_photo);
        assert_eq!(item.caption, "Login code: ·····.");
        let Content::Photo { caption, .. } = &service_photo.content else { panic!("photo") };
        assert_eq!(caption.text.as_ref(), "Login code: 12345.");
    }
}
