//! Making polls and quizzes, and stopping them. Voting lives with the
//! message (`Store::poll_tap` and friends) and is left as it is.
//!
//! The poll composer captures where it will send (chat, topic or comment
//! thread, reply) when it opens, so nothing that happens behind it can
//! redirect the poll. Stopping asks first: it can't be undone.

use std::collections::{HashMap, HashSet};

use crate::theme::px;
use gpui::{
    AnyElement, App, Context, Div, Entity, EntityId, Focusable, FontWeight, SharedString, Stateful, Subscription, Window, div,
    prelude::*,
};
use serde_json::{Value, json};

use crate::{
    input::{InputEvent, TextInput},
    store::{Chat, ChatKind, Content, Membership, Message, Sending},
    theme,
    ui::{Hotline, convo, widgets::*},
};

// ---------------------------------------------------------------------------
// Rules (pure, tested)
// ---------------------------------------------------------------------------

/// Telegram's limits for polls made by people (bots may go further).
pub const QUESTION_MAX: usize = 255;
pub const OPTION_MAX: usize = 100;
pub const OPTIONS_MIN: usize = 2;
pub const OPTIONS_MAX: usize = 10;
pub const EXPLANATION_MAX: usize = 200;
/// A quiz explanation may break lines at most this often.
const EXPLANATION_BREAKS_MAX: usize = 2;

/// What the poll composer holds, as plain text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Draft {
    pub question: String,
    /// In the order shown; blank rows are left out when sending.
    pub options: Vec<String>,
    pub anonymous: bool,
    pub multiple: bool,
    pub quiz: bool,
    /// Indices into `options` marked correct (quiz only).
    pub correct: Vec<usize>,
    pub explanation: String,
}

impl Draft {
    #[cfg(test)]
    pub fn new() -> Draft {
        Draft { options: vec![String::new(); OPTIONS_MIN], anonymous: true, ..Draft::default() }
    }

    /// Nothing typed: closing loses nothing.
    pub fn is_blank(&self) -> bool {
        self.question.trim().is_empty() && self.options.iter().all(|o| o.trim().is_empty()) && self.explanation.trim().is_empty()
    }
}

fn formatted(text: &str) -> Value {
    json!({"@type": "formattedText", "text": text, "entities": []})
}

fn length(text: &str) -> usize {
    text.chars().count()
}

/// The `inputMessagePoll` for a draft, or why it can't be sent yet.
/// Channels only take anonymous polls.
pub fn build(draft: &Draft, channel: bool) -> Result<Value, &'static str> {
    let question = draft.question.trim();
    if question.is_empty() {
        return Err("Ask a question.");
    }
    if length(question) > QUESTION_MAX {
        return Err("The question is too long.");
    }
    // Blank rows are skipped; a quiz's marks follow their options.
    let mut options = Vec::new();
    let mut correct = Vec::new();
    for (ix, option) in draft.options.iter().enumerate() {
        let option = option.trim();
        if option.is_empty() {
            continue;
        }
        if length(option) > OPTION_MAX {
            return Err("An option is too long.");
        }
        if draft.correct.contains(&ix) {
            correct.push(options.len() as i32);
        }
        options.push(option);
    }
    if options.len() < OPTIONS_MIN {
        return Err("Add at least two options.");
    }
    if options.len() > OPTIONS_MAX {
        return Err("A poll can have at most 10 options.");
    }
    let mut unique = HashSet::new();
    if !options.iter().all(|o| unique.insert(*o)) {
        return Err("Options must be different.");
    }
    let kind = if draft.quiz {
        if correct.is_empty() {
            return Err("Mark the correct answer.");
        }
        if !draft.multiple && correct.len() > 1 {
            return Err("A quiz with one answer has one correct option.");
        }
        let explanation = draft.explanation.trim();
        if length(explanation) > EXPLANATION_MAX {
            return Err("The explanation is too long.");
        }
        if explanation.matches('\n').count() > EXPLANATION_BREAKS_MAX {
            return Err("The explanation can have at most three lines.");
        }
        json!({"@type": "inputPollTypeQuiz", "correct_option_ids": correct, "explanation": formatted(explanation)})
    } else {
        json!({"@type": "inputPollTypeRegular", "allow_adding_options": false})
    };
    let options: Vec<Value> = options.into_iter().map(|o| json!({"@type": "inputPollOption", "text": formatted(o)})).collect();
    Ok(json!({
        "@type": "inputMessagePoll",
        "question": formatted(question),
        "options": options,
        "is_anonymous": draft.anonymous || channel,
        "allows_multiple_answers": draft.multiple,
        // A quiz answer is final; a poll vote can be changed.
        "allows_revoting": !draft.quiz,
        "type": kind,
        "open_period": 0,
        "close_date": 0,
        "is_closed": false,
    }))
}

/// What kind of poll a bot's "request poll" key asks for
/// (`keyboardButtonTypeRequestPoll`). The user can't change a forced kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Forced {
    #[default]
    Free,
    Regular,
    Quiz,
}

impl Forced {
    /// The key's demand, or `None` when it asks for both kinds at once.
    pub fn from_key(kind: &Value) -> Option<Forced> {
        let flag = |key: &str| kind[key].as_bool().unwrap_or(false);
        match (flag("force_regular"), flag("force_quiz")) {
            (false, false) => Some(Forced::Free),
            (true, false) => Some(Forced::Regular),
            (false, true) => Some(Forced::Quiz),
            (true, true) => None,
        }
    }

    /// Quiz mode when the composer opens.
    pub fn starts_as_quiz(self) -> bool {
        self == Forced::Quiz
    }

    /// Quiz mode after the switch is flipped: only a free choice moves.
    pub fn flip(self, quiz: bool) -> bool {
        match self {
            Forced::Free => !quiz,
            Forced::Regular => false,
            Forced::Quiz => true,
        }
    }

    pub fn allows(self, quiz: bool) -> bool {
        match self {
            Forced::Free => true,
            Forced::Regular => !quiz,
            Forced::Quiz => quiz,
        }
    }
}

/// Tapping an option's mark in a quiz: one correct answer, or several when
/// the quiz takes several answers.
pub fn toggle_correct(correct: &mut Vec<usize>, ix: usize, multiple: bool) {
    if let Some(at) = correct.iter().position(|c| *c == ix) {
        correct.remove(at);
    } else if multiple {
        correct.push(ix);
        correct.sort_unstable();
    } else {
        *correct = vec![ix];
    }
}

/// An option row went away: the marks after it move up with their options.
pub fn remove_correct(correct: &mut Vec<usize>, removed: usize) {
    correct.retain(|c| *c != removed);
    for c in correct.iter_mut() {
        if *c > removed {
            *c -= 1;
        }
    }
}

/// Whether the context menu offers "Stop Poll". Telegram's answer to
/// `getMessageProperties` (`can_be_edited`) decides; until it arrives,
/// `guess` (our own poll, or a channel we may edit posts in) stands in.
pub fn stoppable(open_poll: bool, sent: bool, guess: bool, answer: Option<bool>) -> bool {
    open_poll && sent && answer.unwrap_or(guess)
}

/// Telegram's `can_be_edited` for the message under the latest context
/// menu. Each menu takes a fresh ticket, so an answer for an earlier menu
/// is dropped, and an answer only speaks for its own chat and message.
#[derive(Default)]
pub struct PropsCache {
    ticket: u64,
    /// (Chat, message, may stop).
    answer: Option<(i64, i64, bool)>,
}

impl PropsCache {
    /// A context menu opens: forget the last answer.
    pub fn forget(&mut self) -> u64 {
        self.ticket += 1;
        self.answer = None;
        self.ticket
    }

    pub fn note(&mut self, ticket: u64, chat_id: i64, message_id: i64, can_stop: bool) {
        if ticket == self.ticket {
            self.answer = Some((chat_id, message_id, can_stop));
        }
    }

    pub fn get(&self, chat_id: i64, message_id: i64) -> Option<bool> {
        self.answer.filter(|(chat, id, _)| *chat == chat_id && *id == message_id).map(|(_, _, can)| can)
    }
}

/// Whether polls may be sent in each chat: the group's defaults and our own
/// restrictions, as Telegram reports them.
#[derive(Default)]
pub struct Rules {
    chats: HashMap<i64, bool>,
    /// Restrictions on us, keyed like the store's groups: a basic group by
    /// its id, a supergroup by its negated id.
    restricted: HashMap<i64, bool>,
}

fn polls_allowed(permissions: &Value) -> bool {
    // A chat described without permissions allows everything.
    !permissions.is_object() || permissions["can_send_polls"].as_bool().unwrap_or(false)
}

impl Rules {
    pub fn apply(&mut self, update: &Value) {
        match update["@type"].as_str().unwrap_or("") {
            "updateNewChat" => {
                if let Some(id) = update["chat"]["id"].as_i64() {
                    self.chats.insert(id, polls_allowed(&update["chat"]["permissions"]));
                }
            }
            "updateChatPermissions" => {
                if let Some(id) = update["chat_id"].as_i64() {
                    self.chats.insert(id, polls_allowed(&update["permissions"]));
                }
            }
            "updateSupergroup" => self.member(-update["supergroup"]["id"].as_i64().unwrap_or(0), &update["supergroup"]["status"]),
            "updateBasicGroup" => self.member(update["basic_group"]["id"].as_i64().unwrap_or(0), &update["basic_group"]["status"]),
            _ => {}
        }
    }

    fn member(&mut self, key: i64, status: &Value) {
        if key == 0 {
            return;
        }
        if status["@type"] == "chatMemberStatusRestricted" {
            self.restricted.insert(key, polls_allowed(&status["permissions"]));
        } else {
            self.restricted.remove(&key);
        }
    }

    /// Polls may be sent here, given our standing (for groups).
    pub fn allowed(&self, chat_id: i64, kind: ChatKind, status: Option<Membership>) -> bool {
        let key = match kind {
            // Secret chats don't carry polls.
            ChatKind::Secret { .. } => return false,
            ChatKind::Private { .. } => return true,
            // Whoever may post in a channel may post a poll.
            ChatKind::Channel { .. } => return true,
            ChatKind::BasicGroup { id } => id,
            ChatKind::Supergroup { id } => -id,
        };
        if matches!(status, Some(Membership::Creator { .. } | Membership::Admin { .. })) {
            return true;
        }
        let defaults = self.chats.get(&chat_id).copied().unwrap_or(true);
        let ours = self.restricted.get(&key).copied().unwrap_or(true);
        defaults && ours
    }

    pub fn clear(&mut self) {
        self.chats.clear();
        self.restricted.clear();
    }
}

/// How the demo backend shows a poll it was sent.
pub(crate) fn demo_poll(content: &Value) -> Value {
    let options: Vec<Value> = content["options"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|o| json!({"@type": "pollOption", "text": o["text"], "voter_count": 0, "vote_percentage": 0,
                        "is_chosen": false, "is_being_chosen": false}))
        .collect();
    let quiz = content["type"]["@type"] == "inputPollTypeQuiz";
    let kind = if quiz {
        json!({"@type": "pollTypeQuiz", "correct_option_ids": content["type"]["correct_option_ids"],
               "explanation": content["type"]["explanation"]})
    } else {
        json!({"@type": "pollTypeRegular", "allow_adding_options": false})
    };
    json!({"@type": "messagePoll", "poll": {
        "@type": "poll", "id": "0", "question": content["question"], "options": options,
        "total_voter_count": 0, "recent_voter_ids": [], "can_get_voters": false, "can_see_results": false,
        "is_anonymous": content["is_anonymous"], "allows_multiple_answers": content["allows_multiple_answers"],
        "allows_revoting": content["allows_revoting"], "members_only": false, "type": kind,
        "open_period": 0, "close_date": 0, "is_closed": false,
    }})
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// The open poll composer and where it sends.
struct Composer {
    seq: u64,
    chat_id: i64,
    /// `sendMessage` without its content: chat, topic or thread, reply.
    base: Value,
    reply_to: Option<i64>,
    channel: bool,
    /// What a bot's key demands; `Free` from the composer button.
    forced: Forced,
    /// The bot keyboard key this poll answers: (keyboard message, key).
    bot_key: Option<(i64, Value)>,
    question: Entity<TextInput>,
    options: Vec<Entity<TextInput>>,
    explanation: Entity<TextInput>,
    anonymous: bool,
    multiple: bool,
    quiz: bool,
    correct: Vec<usize>,
    busy: bool,
    error: Option<SharedString>,
    _subscriptions: Vec<Subscription>,
}

#[derive(Clone, Copy)]
struct StopConfirm {
    chat_id: i64,
    message_id: i64,
}

#[derive(Default)]
pub struct State {
    composer: Option<Composer>,
    stop: Option<StopConfirm>,
    /// `can_be_edited` from the last menu's `getMessageProperties`.
    answered: PropsCache,
    /// Polls with a `stopPoll` on its way.
    stopping: HashSet<(i64, i64)>,
    rules: Rules,
    seq: u64,
    /// Bumped when the account changes, so late answers are dropped.
    account_seq: u64,
}

impl State {
    /// Forget everything; the account changed.
    pub fn reset(&mut self) {
        self.composer = None;
        self.stop = None;
        self.answered.forget();
        self.stopping.clear();
        self.rules.clear();
        self.account_seq += 1;
    }
}

// ---------------------------------------------------------------------------
// Behaviour
// ---------------------------------------------------------------------------

impl Hotline {
    pub(super) fn polls_update(&mut self, update: &Value) {
        self.polls.rules.apply(update);
    }

    pub(super) fn polls_open(&self) -> bool {
        self.polls.composer.is_some() || self.polls.stop.is_some()
    }

    /// Escape: the stop question, then the composer. True if something closed.
    pub(super) fn polls_dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.polls.stop.take().is_some() {
            cx.notify();
            return true;
        }
        if self.polls.composer.is_some() {
            self.polls_close(window, cx);
            return true;
        }
        false
    }

    /// Polls may be made from the composer of this chat right now.
    pub(super) fn polls_can_create(&self, chat: &Chat) -> bool {
        let Some(open) = self.store.open.as_ref().filter(|o| o.chat_id == chat.id) else { return false };
        // Comments take text only.
        let comments = open.thread.as_ref().is_some_and(|t| t.topic == 0);
        let status = self.store.group(chat).map(|g| g.status);
        self.editing.is_none() && !comments && self.polls.rules.allowed(chat.id, chat.kind, status)
    }

    /// A context menu is opening: its properties request gets this ticket.
    pub(super) fn polls_forget_props(&mut self) -> u64 {
        self.polls.answered.forget()
    }

    /// Note Telegram's answer about the message under the context menu.
    pub(super) fn polls_note_props(&mut self, ticket: u64, message_id: i64, found: &Value) {
        let Some(chat_id) = self.store.find_message(message_id).map(|m| m.chat_id) else { return };
        self.polls.answered.note(ticket, chat_id, message_id, found["can_be_edited"].as_bool().unwrap_or(false));
    }

    pub(super) fn polls_can_stop(&self, message: &Message) -> bool {
        let open_poll = matches!(message.content, Content::Poll { closed: false, .. });
        let chat = self.store.chats.get(&message.chat_id);
        let secret = chat.is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. }));
        // The native menu can be built before Telegram answers. In a channel,
        // the owner and admins who may edit posts can stop any poll there
        // (a channel admin's `can_pin` is its edit right).
        let channel_editor = chat.filter(|c| matches!(c.kind, ChatKind::Channel { .. })).and_then(|c| self.store.group(c)).is_some_and(|g| {
            matches!(g.status, Membership::Creator { .. } | Membership::Admin { can_pin: true, .. })
        });
        let answer = self.polls.answered.get(message.chat_id, message.id);
        !secret
            && !self.polls.stopping.contains(&(message.chat_id, message.id))
            && stoppable(open_poll, message.sending == Sending::Sent, message.outgoing || channel_editor, answer)
    }

    /// Context menu "Stop Poll": ask first. A menu built from a guess may
    /// offer it before Telegram said no; then say so.
    pub(super) fn polls_ask_stop(&mut self, message_id: i64, cx: &mut Context<Self>) {
        self.menu = None;
        let Some(message) = self.store.find_message(message_id) else { return };
        if self.polls_can_stop(message) {
            self.polls.stop = Some(StopConfirm { chat_id: message.chat_id, message_id });
        } else if matches!(message.content, Content::Poll { closed: false, .. }) {
            self.show_notice("This poll can't be stopped.", cx);
        }
        cx.notify();
    }

    fn polls_confirm_stop(&mut self, cx: &mut Context<Self>) {
        let Some(StopConfirm { chat_id, message_id }) = self.polls.stop.take() else { return };
        cx.notify();
        // It may have closed, or gone, while we asked.
        if !self.store.find_message(message_id).is_some_and(|m| m.chat_id == chat_id && self.polls_can_stop(m)) {
            return;
        }
        self.polls.stopping.insert((chat_id, message_id));
        let (td, account) = (self.store.td.clone(), self.polls.account_seq);
        let response = td.request(json!({"@type": "stopPoll", "chat_id": chat_id, "message_id": message_id}));
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || this.polls.account_seq != account {
                    return;
                }
                // The final results arrive as an edit of the message.
                this.polls.stopping.remove(&(chat_id, message_id));
                if let Err(error) = result {
                    this.show_notice(error.to_string(), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Open the poll composer for the conversation on screen.
    pub(super) fn polls_open_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.polls_open_with(None, Forced::Free, window, cx);
    }

    /// A bot keyboard's "request poll" key. `base` is the `sendMessage`
    /// (without content) the key's answer goes out as, from the keyboard
    /// code: it answers the keyboard message where Telegram expects that.
    pub(super) fn polls_open_for_bot_key(
        &mut self,
        chat_id: i64,
        mid: i64,
        button: Value,
        base: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(forced) = Forced::from_key(&button["type"]) else {
            self.show_notice("This bot asks for a poll Hotline can't make.", cx);
            return;
        };
        if base["chat_id"].as_i64() != Some(chat_id) || !self.bot_key_live(chat_id, mid, &button) {
            return;
        }
        self.polls_open_with(Some((base, mid, button)), forced, window, cx);
        if !self.polls_open() {
            self.show_notice("Hotline can’t create a poll in this chat.", cx);
        }
    }

    fn polls_open_with(&mut self, bot: Option<(Value, i64, Value)>, forced: Forced, window: &mut Window, cx: &mut Context<Self>) {
        // The sticker picker sits beside the button: making a poll takes over from it.
        self.close_picker(window, cx);
        if self.navigation_blocked() || self.polls_open() {
            return;
        }
        let Some(chat) = self.store.open.as_ref().and_then(|o| self.store.chats.get(&o.chat_id)) else { return };
        if !self.polls_can_create(chat) {
            return;
        }
        let (chat_id, channel) = (chat.id, chat.is_channel());
        // Where it goes is settled now; nothing behind the dialog changes it.
        let (base, reply_to, bot_key) = match bot {
            // The keyboard decides the reply; the composer's own reply stays put.
            Some((base, mid, button)) if base["chat_id"].as_i64() == Some(chat_id) => (base, None, Some((mid, button))),
            Some(_) => return,
            None => {
                let mut base = json!({"@type": "sendMessage", "chat_id": chat_id});
                let reply_to = self.reply_to;
                if let Some(reply) = reply_to {
                    base["reply_to"] = super::reply_target(reply, self.reply_quote.as_ref());
                }
                self.convo_decorate_send(&mut base);
                (base, reply_to, None)
            }
        };

        let question = cx.new(|cx| TextInput::new(cx, "Ask a question"));
        let explanation = cx.new(|cx| TextInput::new(cx, "Explanation (optional)"));
        let mut subscriptions = vec![
            cx.subscribe_in(&question, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.polls_edited(cx),
                InputEvent::Submit => this.polls_focus_option(0, window, cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
            cx.subscribe_in(&explanation, window, |this, _, event, window, cx| match event {
                InputEvent::Changed => this.polls_edited(cx),
                InputEvent::Submit => this.polls_create(cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }),
        ];
        let mut options = Vec::new();
        for _ in 0..OPTIONS_MIN {
            let (input, subscription) = Self::polls_option_input(window, cx);
            options.push(input);
            subscriptions.push(subscription);
        }
        self.polls.seq += 1;
        window.focus(&question.focus_handle(cx), cx);
        self.polls.composer = Some(Composer {
            seq: self.polls.seq,
            chat_id,
            base,
            reply_to,
            channel,
            forced,
            bot_key,
            question,
            options,
            explanation,
            anonymous: true,
            multiple: false,
            quiz: forced.starts_as_quiz(),
            correct: Vec::new(),
            busy: false,
            error: None,
            _subscriptions: subscriptions,
        });
        cx.notify();
    }

    fn polls_option_input(window: &mut Window, cx: &mut Context<Self>) -> (Entity<TextInput>, Subscription) {
        let input = cx.new(|cx| TextInput::new(cx, "Add an option"));
        let subscription = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            let id = input.entity_id();
            match event {
                InputEvent::Changed => this.polls_option_changed(id, window, cx),
                InputEvent::Submit => this.polls_option_submitted(id, window, cx),
                InputEvent::Escape => this.dismiss(window, cx),
                InputEvent::UpWhenEmpty => {}
            }
        });
        (input, subscription)
    }

    fn polls_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.polls.composer = None;
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// A click outside closes the composer only when nothing would be lost.
    fn polls_close_if_blank(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.polls.composer.as_ref().is_some_and(|c| !c.busy && Self::polls_draft(c, cx).is_blank()) {
            self.polls_close(window, cx);
        }
    }

    fn polls_draft(composer: &Composer, cx: &App) -> Draft {
        let text = |input: &Entity<TextInput>| input.read(cx).text().to_string();
        Draft {
            question: text(&composer.question),
            options: composer.options.iter().map(text).collect(),
            anonymous: composer.anonymous,
            multiple: composer.multiple,
            quiz: composer.quiz,
            correct: composer.correct.clone(),
            explanation: text(&composer.explanation),
        }
    }

    fn polls_edited(&mut self, cx: &mut Context<Self>) {
        if let Some(composer) = self.polls.composer.as_mut().filter(|c| c.error.is_some()) {
            composer.error = None;
            cx.notify();
        }
    }

    /// Typing in the last option makes room for one more, as Telegram does.
    fn polls_option_changed(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        self.polls_edited(cx);
        let Some(composer) = self.polls.composer.as_ref() else { return };
        let last = composer.options.last().is_some_and(|o| o.entity_id() == id && !o.read(cx).text().trim().is_empty());
        if last && composer.options.len() < OPTIONS_MAX {
            let (input, subscription) = Self::polls_option_input(window, cx);
            if let Some(composer) = self.polls.composer.as_mut() {
                composer.options.push(input);
                composer._subscriptions.push(subscription);
            }
            cx.notify();
        }
    }

    /// Return in an option moves to the next one; in the last, it sends.
    fn polls_option_submitted(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(composer) = self.polls.composer.as_ref() else { return };
        let Some(ix) = composer.options.iter().position(|o| o.entity_id() == id) else { return };
        // The empty row kept at the end is room to grow, not a next option.
        let next = composer.options.get(ix + 1);
        let blank_tail = ix + 2 == composer.options.len() && next.is_some_and(|o| o.read(cx).text().trim().is_empty());
        if next.is_some() && !blank_tail {
            self.polls_focus_option(ix + 1, window, cx);
        } else if composer.quiz {
            let explanation = composer.explanation.clone();
            window.focus(&explanation.focus_handle(cx), cx);
        } else {
            self.polls_create(cx);
        }
    }

    fn polls_focus_option(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.polls.composer.as_ref().and_then(|c| c.options.get(ix)).cloned() {
            window.focus(&input.focus_handle(cx), cx);
        }
    }

    fn polls_remove_option(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(composer) = self.polls.composer.as_mut().filter(|c| !c.busy) else { return };
        if composer.options.len() <= OPTIONS_MIN || ix >= composer.options.len() {
            return;
        }
        composer.options.remove(ix);
        remove_correct(&mut composer.correct, ix);
        composer.error = None;
        cx.notify();
    }

    fn polls_toggle(&mut self, which: Toggle, cx: &mut Context<Self>) {
        let Some(composer) = self.polls.composer.as_mut().filter(|c| !c.busy) else { return };
        match which {
            Toggle::Anonymous if !composer.channel => composer.anonymous = !composer.anonymous,
            Toggle::Anonymous => {}
            Toggle::Multiple => {
                composer.multiple = !composer.multiple;
                if !composer.multiple {
                    composer.correct.truncate(1);
                }
            }
            Toggle::Quiz => composer.quiz = composer.forced.flip(composer.quiz),
        }
        composer.error = None;
        cx.notify();
    }

    fn polls_mark_correct(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(composer) = self.polls.composer.as_mut().filter(|c| c.quiz && !c.busy) else { return };
        toggle_correct(&mut composer.correct, ix, composer.multiple);
        composer.error = None;
        cx.notify();
    }

    fn polls_create(&mut self, cx: &mut Context<Self>) {
        let Some(composer) = self.polls.composer.as_ref().filter(|c| !c.busy) else { return };
        let draft = Self::polls_draft(composer, cx);
        // A bot's key answers only while it is on the keyboard, with the kind it asked for.
        let refusal = if !composer.forced.allows(draft.quiz) {
            Some("The bot asked for a different kind of poll.")
        } else if composer.bot_key.as_ref().is_some_and(|(mid, button)| !self.bot_key_live(composer.chat_id, *mid, button)) {
            Some("The bot’s keyboard has changed.")
        } else {
            None
        };
        let content = match refusal.map_or_else(|| build(&draft, composer.channel), Err) {
            Ok(content) => content,
            Err(why) => {
                if let Some(composer) = self.polls.composer.as_mut() {
                    composer.error = Some(why.into());
                }
                cx.notify();
                return;
            }
        };
        let mut request = composer.base.clone();
        request["input_message_content"] = content;
        let (seq, chat_id, reply_to) = (composer.seq, composer.chat_id, composer.reply_to);
        let key_message = composer.bot_key.as_ref().map(|(mid, _)| *mid);
        if let Some(composer) = self.polls.composer.as_mut() {
            composer.busy = true;
            composer.error = None;
        }
        let (td, account) = (self.store.td.clone(), self.polls.account_seq);
        let response = td.request(request);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || this.polls.account_seq != account {
                    return;
                }
                let current = this.polls.composer.as_ref().is_some_and(|c| c.seq == seq);
                match result {
                    Ok(_) => {
                        if current {
                            this.polls.composer = None;
                        }
                        // A one-time keyboard hides once its key did its job.
                        if let Some(mid) = key_message {
                            this.bot_key_used(chat_id, mid, cx);
                        }
                        // The reply went with the poll, if it is still the one set.
                        if reply_to.is_some() && this.reply_to == reply_to && this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id) {
                            this.reply_to = None;
                            this.reply_quote = None;
                        }
                        if this.store.open.as_ref().is_some_and(|o| o.chat_id == chat_id) {
                            this.scroll_to_bottom(cx);
                        }
                        if current {
                            this.in_window(cx, |this, window, cx| {
                                if !this.polls_open() {
                                    this.focus_composer(window, cx);
                                }
                            });
                        }
                    }
                    Err(error) => match this.polls.composer.as_mut().filter(|c| c.seq == seq) {
                        Some(composer) => {
                            composer.busy = false;
                            composer.error = Some(error.to_string().into());
                        }
                        None => this.show_notice(error.to_string(), cx),
                    },
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

#[derive(Clone, Copy)]
enum Toggle {
    Anonymous,
    Multiple,
    Quiz,
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

/// Telegram's poll mark: three bars of a chart.
fn poll_glyph(color: gpui::Rgba) -> Div {
    let bar = |height: f32| div().w(px(3.)).h(px(height)).rounded(px(1.5)).bg(color);
    div().h(px(14.)).flex().items_end().gap(px(2.)).child(bar(8.)).child(bar(14.)).child(bar(11.))
}

fn switch(on: bool) -> Div {
    div()
        .w(px(36.))
        .h(px(22.))
        .flex_none()
        .relative()
        .rounded_full()
        .bg(if on { theme::accent() } else { theme::badge_muted() })
        .child(div().absolute().top(px(2.)).left(px(if on { 16. } else { 2. })).size(px(18.)).rounded_full().bg(gpui::white()))
}

fn toggle_row(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .h(px(36.))
        .px(px(4.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::overlay(0.05)))
        .child(div().flex_1().text_size(px(13.5)).child(label))
        .child(switch(on))
}

fn section(label: &'static str) -> Div {
    div().pt(px(4.)).text_size(px(12.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::text_dim()).child(label)
}

fn field(input: &Entity<TextInput>, window: &Window, cx: &App) -> Div {
    let focused = input.read(cx).focus_handle(cx).is_focused(window);
    div()
        .flex_1()
        .min_w_0()
        .min_h(px(38.))
        .px(px(12.))
        .py(px(9.))
        .rounded(px(theme::RADIUS_FIELD))
        .bg(theme::overlay(0.05))
        .border_1()
        .border_color(if focused { theme::focus_ring(0.6) } else { theme::overlay(0.05) })
        .text_size(px(14.))
        .flex()
        .items_center()
        .child(div().flex_1().min_w_0().child(input.clone()))
}

impl Hotline {
    /// The poll button inside the message field.
    pub(super) fn polls_compose_button(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.polls_can_create(chat) {
            return None;
        }
        Some(
            div()
                .id("poll-create")
                .map(crate::ui::widgets::tab_button)
                .size(px(28.))
                .flex_none()
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme::overlay(0.08)))
                .active(|s| s.opacity(0.7))
                .child(poll_glyph(theme::text_dim()))
                .tooltip(tip("Poll"))
                .on_click(cx.listener(|this, _, window, cx| this.polls_open_composer(window, cx)))
                .into_any_element(),
        )
    }

    pub(super) fn render_polls(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.polls.stop.is_some() {
            Some(self.render_poll_stop(cx))
        } else if self.polls.composer.is_some() {
            Some(self.render_poll_composer(window, cx))
        } else {
            None
        }
    }

    fn render_poll_stop(&self, cx: &mut Context<Self>) -> AnyElement {
        let card = div()
            .w(px(340.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Stop poll?"))
            .child(
                div()
                    .pb(px(6.))
                    .text_size(px(13.5))
                    .text_color(theme::text_dim())
                    .child("The results will be final, and no one will be able to vote anymore. This can't be undone."),
            )
            .child(convo::dialog_row("poll-stop-confirm", "Stop Poll", true).on_click(cx.listener(|this, _, _, cx| this.polls_confirm_stop(cx))))
            .child(convo::dialog_row("poll-stop-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                this.polls.stop = None;
                cx.notify();
            })));
        self.dialog(
            "poll-stop-dialog",
            card,
            |this, _, cx| {
                this.polls.stop = None;
                cx.notify();
            },
            cx,
        )
    }

    fn render_poll_composer(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(composer) = self.polls.composer.as_ref() else { return div().into_any_element() };
        let (quiz, multiple, busy) = (composer.quiz, composer.multiple, composer.busy);
        let count = composer.options.len();

        let rows = composer.options.iter().enumerate().map(|(ix, input)| {
            let blank_tail = ix + 1 == count && input.read(cx).text().trim().is_empty();
            let removable = count > OPTIONS_MIN && !blank_tail;
            let chosen = composer.correct.contains(&ix);
            let mark = quiz.then(|| {
                div()
                    .id(("poll-correct", ix))
                    .map(crate::ui::widgets::tab_button)
                    .size(px(22.))
                    .flex_none()
                    .rounded_full()
                    .border_2()
                    .border_color(if chosen { theme::accent() } else { theme::text_faint() })
                    .bg(if chosen { theme::accent() } else { theme::overlay(0.0) })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .when(chosen, |m| m.child(icon(ic::CHECK, 12., gpui::white())))
                    .on_click(cx.listener(move |this, _, _, cx| this.polls_mark_correct(ix, cx)))
            });
            let remove = removable.then(|| {
                icon_button(("poll-remove-option", ix), ic::CLOSE, 28.).on_click(cx.listener(move |this, _, _, cx| this.polls_remove_option(ix, cx)))
            });
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(mark)
                .child(field(input, window, cx))
                .child(div().w(px(28.)).flex_none().children(remove))
        }).collect::<Vec<_>>();
        let filled = composer.options.iter().filter(|o| !o.read(cx).text().trim().is_empty()).count();
        let left = OPTIONS_MAX.saturating_sub(filled);
        let hint: SharedString = if quiz {
            if multiple { "Mark every correct answer.".into() } else { "Mark the correct answer.".into() }
        } else if left == 0 {
            "You have added the maximum number of options.".into()
        } else {
            format!("You can add {left} more option{}.", if left == 1 { "" } else { "s" }).into()
        };

        let toggles = div()
            .flex()
            .flex_col()
            .when(!composer.channel, |list| {
                list.child(toggle_row("poll-anonymous", "Anonymous Voting", composer.anonymous).on_click(
                    cx.listener(|this, _, _, cx| this.polls_toggle(Toggle::Anonymous, cx)),
                ))
            })
            .child(toggle_row("poll-multiple", "Multiple Answers", multiple).on_click(cx.listener(|this, _, _, cx| this.polls_toggle(Toggle::Multiple, cx))))
            .map(|list| match composer.forced {
                Forced::Free => list.child(toggle_row("poll-quiz", "Quiz Mode", quiz).on_click(cx.listener(|this, _, _, cx| this.polls_toggle(Toggle::Quiz, cx)))),
                // The bot chose the kind; it can't be switched here.
                Forced::Regular => list.child(div().px(px(4.)).py(px(6.)).text_size(px(12.)).text_color(theme::text_faint()).child("The bot asks for a regular poll.")),
                Forced::Quiz => list.child(div().px(px(4.)).py(px(6.)).text_size(px(12.)).text_color(theme::text_faint()).child("The bot asks for a quiz.")),
            });

        let explanation = quiz.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(section("EXPLANATION"))
                .child(field(&composer.explanation, window, cx))
                .child(div().text_size(px(12.)).text_color(theme::text_faint()).child("Shown to people who answer wrong."))
        });

        let card = div()
            .w(px(400.))
            .max_h(window.viewport_size().height - px(80.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(if quiz { "New Quiz" } else { "New Poll" }))
            .child(
                div()
                    .id("poll-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section("QUESTION"))
                    .child(div().flex().child(field(&composer.question, window, cx)))
                    .child(section("OPTIONS"))
                    .children(rows)
                    .child(div().text_size(px(12.)).text_color(theme::text_faint()).child(hint))
                    .child(toggles)
                    .children(explanation),
            )
            .children(composer.error.clone().map(|error| div().text_size(px(13.)).text_color(theme::danger()).child(error)))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(8.))
                    .child(convo::dialog_row("poll-cancel", "Cancel", false).flex_1().on_click(cx.listener(|this, _, window, cx| {
                        if this.polls.composer.as_ref().is_some_and(|c| !c.busy) {
                            this.polls_close(window, cx);
                        }
                    })))
                    .child(
                        convo::dialog_row("poll-send", if busy { "Sending…" } else { "Create" }, false)
                            .flex_1()
                            .text_color(theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.polls_create(cx))),
                    ),
            );
        self.dialog("poll-composer", card, |this, window, cx| this.polls_close_if_blank(window, cx), cx)
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(question: &str, options: &[&str]) -> Draft {
        Draft { question: question.into(), options: options.iter().map(|o| o.to_string()).collect(), ..Draft::new() }
    }

    #[test]
    fn regular_poll_trims_and_skips_blank_options() {
        let content = build(&draft("  Lunch?  ", &["Pizza ", "", "  Soup", " "]), false).unwrap();
        assert_eq!(content["@type"], "inputMessagePoll");
        assert_eq!(content["question"], json!({"@type": "formattedText", "text": "Lunch?", "entities": []}));
        let options: Vec<&str> = content["options"].as_array().unwrap().iter().map(|o| o["text"]["text"].as_str().unwrap()).collect();
        assert_eq!(options, ["Pizza", "Soup"]);
        assert!(content["options"].as_array().unwrap().iter().all(|o| o["@type"] == "inputPollOption"));
        assert_eq!(content["is_anonymous"], true);
        assert_eq!(content["allows_multiple_answers"], false);
        assert_eq!(content["allows_revoting"], true);
        assert_eq!(content["type"], json!({"@type": "inputPollTypeRegular", "allow_adding_options": false}));
        assert_eq!(content["is_closed"], false);
    }

    #[test]
    fn invalid_drafts_explain_why() {
        assert_eq!(build(&draft(" ", &["a", "b"]), false), Err("Ask a question."));
        assert_eq!(build(&draft("Q", &["a", " "]), false), Err("Add at least two options."));
        assert_eq!(build(&draft("Q", &["a", "a "]), false), Err("Options must be different."));
        let long = "x".repeat(QUESTION_MAX + 1);
        assert_eq!(build(&draft(&long, &["a", "b"]), false), Err("The question is too long."));
        // Limits count characters, so emoji aren't penalised.
        let emoji = "😀".repeat(QUESTION_MAX);
        assert!(build(&draft(&emoji, &["a", "b"]), false).is_ok());
        let option = "y".repeat(OPTION_MAX + 1);
        assert_eq!(build(&draft("Q", &["a", &option]), false), Err("An option is too long."));
        let many: Vec<String> = (0..=OPTIONS_MAX).map(|i| i.to_string()).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(build(&draft("Q", &many), false), Err("A poll can have at most 10 options."));
        assert!(build(&draft("Q", &many[..OPTIONS_MAX]), false).is_ok());
    }

    #[test]
    fn public_and_multiple_choice_flags_carry_over_except_in_channels() {
        let mut public = draft("Q", &["a", "b"]);
        public.anonymous = false;
        public.multiple = true;
        let content = build(&public, false).unwrap();
        assert_eq!(content["is_anonymous"], false);
        assert_eq!(content["allows_multiple_answers"], true);
        // Channels only take anonymous polls.
        assert_eq!(build(&public, true).unwrap()["is_anonymous"], true);
    }

    #[test]
    fn quiz_marks_follow_their_options() {
        let mut quiz = draft("2 + 2?", &["3", "", "4", "5"]);
        quiz.quiz = true;
        assert_eq!(build(&quiz, false), Err("Mark the correct answer."));
        // The blank row before it is dropped: "4" is option 1 when sent.
        quiz.correct = vec![2];
        quiz.explanation = "  Basic arithmetic. ".into();
        let content = build(&quiz, false).unwrap();
        assert_eq!(content["allows_revoting"], false);
        assert_eq!(content["type"]["@type"], "inputPollTypeQuiz");
        assert_eq!(content["type"]["correct_option_ids"], json!([1]));
        assert_eq!(content["type"]["explanation"]["text"], "Basic arithmetic.");
        // A mark on a blank row counts for nothing.
        quiz.correct = vec![1];
        assert_eq!(build(&quiz, false), Err("Mark the correct answer."));
        // One answer, one correct option; several when several are allowed.
        quiz.correct = vec![0, 2];
        assert!(build(&quiz, false).is_err());
        quiz.multiple = true;
        assert_eq!(build(&quiz, false).unwrap()["type"]["correct_option_ids"], json!([0, 1]));
        quiz.explanation = "e".repeat(EXPLANATION_MAX + 1);
        assert_eq!(build(&quiz, false), Err("The explanation is too long."));
        quiz.explanation = "a\nb\nc\nd".into();
        assert!(build(&quiz, false).is_err());
        quiz.explanation = "a\nb\nc".into();
        assert!(build(&quiz, false).is_ok());
    }

    #[test]
    fn correct_marks_toggle_and_shift_with_removed_rows() {
        let mut correct = Vec::new();
        toggle_correct(&mut correct, 2, false);
        toggle_correct(&mut correct, 0, false);
        assert_eq!(correct, [0]);
        toggle_correct(&mut correct, 0, false);
        assert!(correct.is_empty());
        toggle_correct(&mut correct, 3, true);
        toggle_correct(&mut correct, 1, true);
        assert_eq!(correct, [1, 3]);
        remove_correct(&mut correct, 1);
        assert_eq!(correct, [2]);
        remove_correct(&mut correct, 0);
        assert_eq!(correct, [1]);
    }

    #[test]
    fn blank_drafts_can_be_dropped_quietly() {
        assert!(Draft::new().is_blank());
        assert!(draft("  ", &["", " "]).is_blank());
        assert!(!draft("", &["", "x"]).is_blank());
        assert_eq!(Draft::new().options.len(), OPTIONS_MIN);
    }

    #[test]
    fn only_open_sent_polls_telegram_allows_can_be_stopped() {
        // Until Telegram answers, our own polls.
        assert!(stoppable(true, true, true, None));
        assert!(!stoppable(true, true, false, None));
        // Its answer decides: an admin may stop someone's poll, and an
        // old poll of ours may be out of reach.
        assert!(stoppable(true, true, false, Some(true)));
        assert!(!stoppable(true, true, true, Some(false)));
        // Closed, or not sent yet: nothing to stop.
        assert!(!stoppable(false, true, true, Some(true)));
        assert!(!stoppable(true, false, true, Some(true)));
    }

    #[test]
    fn bot_poll_keys_fix_the_kind_they_ask_for() {
        let key = |regular: bool, quiz: bool| json!({"@type": "keyboardButtonTypeRequestPoll", "force_regular": regular, "force_quiz": quiz});
        assert_eq!(Forced::from_key(&key(false, false)), Some(Forced::Free));
        assert_eq!(Forced::from_key(&key(true, false)), Some(Forced::Regular));
        assert_eq!(Forced::from_key(&key(false, true)), Some(Forced::Quiz));
        // Asking for both at once can't be honoured.
        assert_eq!(Forced::from_key(&key(true, true)), None);
        // Older or partial descriptions leave the choice free.
        assert_eq!(Forced::from_key(&json!({"@type": "keyboardButtonTypeRequestPoll"})), Some(Forced::Free));

        // The composer opens in the forced kind, and the switch can't leave it.
        assert!(!Forced::Free.starts_as_quiz() && !Forced::Regular.starts_as_quiz() && Forced::Quiz.starts_as_quiz());
        assert!(Forced::Free.flip(false) && !Forced::Free.flip(true));
        assert!(!Forced::Regular.flip(false) && !Forced::Regular.flip(true));
        assert!(Forced::Quiz.flip(true) && Forced::Quiz.flip(false));

        // Sending checks the kind once more.
        assert!(Forced::Free.allows(true) && Forced::Free.allows(false));
        assert!(Forced::Regular.allows(false) && !Forced::Regular.allows(true));
        assert!(Forced::Quiz.allows(true) && !Forced::Quiz.allows(false));
        let mut quiz = draft("Q", &["a", "b"]);
        quiz.quiz = Forced::Quiz.starts_as_quiz();
        quiz.correct = vec![0];
        assert_eq!(build(&quiz, false).unwrap()["type"]["@type"], "inputPollTypeQuiz");
    }

    #[test]
    fn stop_permission_is_scoped_to_its_chat_message_and_menu() {
        let mut cache = PropsCache::default();
        let first = cache.forget();
        // An admin's answer for message 10 of one group…
        cache.note(first, -1001, 10, true);
        assert_eq!(cache.get(-1001, 10), Some(true));
        // …says nothing about message 10 of another group, or another message.
        assert_eq!(cache.get(-1002, 10), None);
        assert_eq!(cache.get(-1001, 11), None);
        assert!(!stoppable(true, true, false, cache.get(-1002, 10)));

        // A new menu forgets it, and the old menu's late answer is dropped.
        let second = cache.forget();
        assert_eq!(cache.get(-1001, 10), None);
        cache.note(first, -1002, 10, true);
        assert_eq!(cache.get(-1002, 10), None);
        cache.note(second, -1002, 10, false);
        assert_eq!(cache.get(-1002, 10), Some(false));
        // Telegram's "no" overrides the guess for our own poll.
        assert!(!stoppable(true, true, true, cache.get(-1002, 10)));

        // A logout forgets too.
        cache.forget();
        assert_eq!(cache.get(-1002, 10), None);
    }

    const GROUP: ChatKind = ChatKind::Supergroup { id: 7 };

    #[test]
    fn group_permissions_decide_who_may_create_polls() {
        let mut rules = Rules::default();
        let member = Some(Membership::Member);
        assert!(rules.allowed(-1007, GROUP, member));
        rules.apply(&json!({"@type": "updateNewChat", "chat": {"id": -1007, "permissions": {"can_send_polls": false}}}));
        assert!(!rules.allowed(-1007, GROUP, member));
        // Admins and the owner are not bound by the defaults.
        assert!(rules.allowed(-1007, GROUP, Some(Membership::Creator { is_member: true })));
        let admin = Membership::Admin { can_post: false, can_pin: false, can_delete: false, can_restrict: false };
        assert!(rules.allowed(-1007, GROUP, Some(admin)));
        rules.apply(&json!({"@type": "updateChatPermissions", "chat_id": -1007, "permissions": {"can_send_polls": true}}));
        assert!(rules.allowed(-1007, GROUP, member));
        // Our own restriction applies on top.
        rules.apply(&json!({"@type": "updateSupergroup", "supergroup": {"id": 7, "status": {
            "@type": "chatMemberStatusRestricted", "permissions": {"can_send_polls": false}}}}));
        assert!(!rules.allowed(-1007, GROUP, member));
        rules.apply(&json!({"@type": "updateSupergroup", "supergroup": {"id": 7, "status": {"@type": "chatMemberStatusMember"}}}));
        assert!(rules.allowed(-1007, GROUP, member));
        rules.apply(&json!({"@type": "updateBasicGroup", "basic_group": {"id": 9, "status": {
            "@type": "chatMemberStatusRestricted", "permissions": {"can_send_polls": false}}}}));
        assert!(!rules.allowed(-9, ChatKind::BasicGroup { id: 9 }, member));
        // People and channels take polls; secret chats don't.
        assert!(rules.allowed(5, ChatKind::Private { user_id: 5 }, None));
        assert!(rules.allowed(-1008, ChatKind::Channel { id: 8 }, None));
        assert!(!rules.allowed(-5, ChatKind::Secret { user_id: 5 }, None));
        rules.clear();
        assert!(rules.allowed(-9, ChatKind::BasicGroup { id: 9 }, member));
    }

    #[test]
    fn demo_shows_a_sent_poll_as_the_store_reads_polls() {
        let mut quiz = draft("Q", &["a", "b"]);
        quiz.quiz = true;
        quiz.correct = vec![1];
        let message = demo_poll(&build(&quiz, false).unwrap());
        assert_eq!(message["@type"], "messagePoll");
        assert_eq!(message["poll"]["question"]["text"], "Q");
        assert_eq!(message["poll"]["options"][1]["text"]["text"], "b");
        assert_eq!(message["poll"]["type"]["@type"], "pollTypeQuiz");
        assert_eq!(message["poll"]["allows_revoting"], false);
        assert_eq!(message["poll"]["is_closed"], false);
    }
}
