//! The parts of recording that are plain decisions: what a press on the
//! button means, whether a chat takes voice or video messages, what to
//! say when one can't be sent.

use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};

use serde_json::Value;

use crate::store::{ChatKind, Membership};

/// Holding the button this long switches between voice and video.
pub const LONG_PRESS: Duration = Duration::from_millis(400);
/// Recordings shorter than this are slips, not messages.
pub const SHORTEST_MS: u64 = 700;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Voice,
    Video,
}

impl Mode {
    pub fn other(self) -> Mode {
        match self {
            Mode::Voice => Mode::Video,
            Mode::Video => Mode::Voice,
        }
    }
}

/// What a gesture on the record button amounts to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Nothing,
    /// A click: start recording in this mode.
    Record(Mode),
    /// A long press or right-click: the button now records this instead.
    Switched(Mode),
}

/// The record button: a click records, a long press or right-click switches
/// between voice and video. The mode is kept for the session.
pub struct Button {
    pub mode: Mode,
    /// The press in progress: its number and when it began.
    press: Option<(u64, Instant)>,
    presses: u64,
}

impl Default for Button {
    fn default() -> Self {
        Button { mode: Mode::Voice, press: None, presses: 0 }
    }
}

impl Button {
    /// The mouse went down on the button. Returns a ticket to hand back
    /// to [`held`](Self::held) once [`LONG_PRESS`] has passed.
    pub fn press(&mut self, now: Instant) -> u64 {
        self.presses += 1;
        self.press = Some((self.presses, now));
        self.presses
    }

    /// The long-press timer of press `ticket` ran out.
    pub fn held(&mut self, ticket: u64, now: Instant) -> Outcome {
        match self.press {
            Some((number, since)) if number == ticket && now.duration_since(since) >= LONG_PRESS => {
                self.press = None;
                self.switch()
            }
            _ => Outcome::Nothing,
        }
    }

    /// The mouse came up over the button.
    pub fn release(&mut self, now: Instant) -> Outcome {
        match self.press.take() {
            // Held long enough, but the timer hasn't reported yet.
            Some((_, since)) if now.duration_since(since) >= LONG_PRESS => self.switch(),
            Some(_) => Outcome::Record(self.mode),
            // The long press already switched (or the press began elsewhere).
            None => Outcome::Nothing,
        }
    }

    /// The mouse came up somewhere else: the press is abandoned.
    pub fn leave(&mut self) {
        self.press = None;
    }

    pub fn right_click(&mut self) -> Outcome {
        self.press = None;
        self.switch()
    }

    pub fn pressed(&self) -> bool {
        self.press.is_some()
    }

    fn switch(&mut self) -> Outcome {
        self.mode = self.mode.other();
        Outcome::Switched(self.mode)
    }
}

// ---------------------------------------------------------------------------
// Who accepts what
// ---------------------------------------------------------------------------

/// Whether voice and video messages may be sent somewhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Allowed {
    pub voice: bool,
    pub video: bool,
}

impl Allowed {
    pub const ALL: Allowed = Allowed { voice: true, video: true };
    pub const NONE: Allowed = Allowed { voice: false, video: false };

    fn parse(permissions: &Value) -> Allowed {
        // A chat described without permissions allows everything.
        if !permissions.is_object() {
            return Allowed::ALL;
        }
        Allowed {
            voice: permissions["can_send_voice_notes"].as_bool().unwrap_or(false),
            video: permissions["can_send_video_notes"].as_bool().unwrap_or(false),
        }
    }

    pub fn get(self, mode: Mode) -> bool {
        match mode {
            Mode::Voice => self.voice,
            Mode::Video => self.video,
        }
    }

    fn and(self, other: Allowed) -> Allowed {
        Allowed { voice: self.voice && other.voice, video: self.video && other.video }
    }
}

/// Why something can't be recorded here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The other person doesn't take voice or video messages (a privacy
    /// setting of Telegram Premium).
    Privacy,
    /// The group doesn't allow this kind of message.
    Group,
}

/// What Telegram has said about voice and video messages: each chat's
/// default permissions, our own restrictions, and people's privacy.
#[derive(Default)]
pub struct Rules {
    chats: HashMap<i64, Allowed>,
    /// Restrictions on us as a member, keyed the way the store keys groups:
    /// a basic group by its id, a supergroup by its negated id.
    restricted: HashMap<i64, Allowed>,
    private: HashSet<i64>,
}

impl Rules {
    pub fn apply(&mut self, update: &Value) {
        match update["@type"].as_str().unwrap_or("") {
            "updateNewChat" => {
                let chat = &update["chat"];
                if let Some(id) = chat["id"].as_i64() {
                    self.chats.insert(id, Allowed::parse(&chat["permissions"]));
                }
            }
            "updateChatPermissions" => {
                if let Some(id) = update["chat_id"].as_i64() {
                    self.chats.insert(id, Allowed::parse(&update["permissions"]));
                }
            }
            "updateSupergroup" => self.member(-update["supergroup"]["id"].as_i64().unwrap_or(0), &update["supergroup"]["status"]),
            "updateBasicGroup" => self.member(update["basic_group"]["id"].as_i64().unwrap_or(0), &update["basic_group"]["status"]),
            "updateUserFullInfo" => {
                if let Some(id) = update["user_id"].as_i64() {
                    self.person(id, &update["user_full_info"]);
                }
            }
            _ => {}
        }
    }

    fn member(&mut self, key: i64, status: &Value) {
        if key == 0 {
            return;
        }
        if status["@type"] == "chatMemberStatusRestricted" {
            self.restricted.insert(key, Allowed::parse(&status["permissions"]));
        } else {
            self.restricted.remove(&key);
        }
    }

    /// Note what a person's full profile says about voice messages.
    pub fn person(&mut self, user_id: i64, full_info: &Value) {
        if full_info["has_restricted_voice_and_video_note_messages"] == true {
            self.private.insert(user_id);
        } else {
            self.private.remove(&user_id);
        }
    }

    /// What may be recorded in a chat, given our standing in it (for groups).
    pub fn allowed(&self, chat_id: i64, kind: ChatKind, status: Option<Membership>) -> (Allowed, Option<Refusal>) {
        let key = match kind {
            ChatKind::Private { user_id } | ChatKind::Secret { user_id } => {
                return if self.private.contains(&user_id) {
                    (Allowed::NONE, Some(Refusal::Privacy))
                } else {
                    (Allowed::ALL, None)
                };
            }
            // Whoever may post in a channel may post anything.
            ChatKind::Channel { .. } => return (Allowed::ALL, None),
            ChatKind::BasicGroup { id } => id,
            ChatKind::Supergroup { id } => -id,
        };
        let defaults = self.chats.get(&chat_id).copied().unwrap_or(Allowed::ALL);
        let allowed = match status {
            // The group's defaults don't bind those who run it.
            Some(Membership::Creator { .. } | Membership::Admin { .. }) => Allowed::ALL,
            Some(Membership::Restricted { .. }) => {
                defaults.and(self.restricted.get(&key).copied().unwrap_or(Allowed::ALL))
            }
            _ => defaults,
        };
        (allowed, (allowed != Allowed::ALL).then_some(Refusal::Group))
    }
}

/// The mode the button offers when the chosen one isn't allowed but the
/// other is, and whether anything can be recorded at all.
pub fn offered(chosen: Mode, allowed: Allowed) -> (Mode, bool) {
    if allowed.get(chosen) {
        (chosen, true)
    } else if allowed.get(chosen.other()) {
        (chosen.other(), true)
    } else {
        (chosen, false)
    }
}

/// One line on why the button is disabled.
pub fn refusal_text(refusal: Refusal, mode: Mode, name: &str) -> String {
    match (refusal, mode) {
        (Refusal::Privacy, _) if name.is_empty() => "This person doesn't accept voice or video messages.".into(),
        (Refusal::Privacy, _) => format!("{name} doesn't accept voice or video messages."),
        (Refusal::Group, Mode::Voice) => "Voice messages aren't allowed in this group.".into(),
        (Refusal::Group, Mode::Video) => "Video messages aren't allowed in this group.".into(),
    }
}

/// Put Telegram's reason for refusing a voice or video message in plain words.
pub fn send_error_text(code: i64, message: &str, mode: Mode, name: &str) -> String {
    let what = match mode {
        Mode::Voice => "voice message",
        Mode::Video => "video message",
    };
    if message.contains("VOICE_MESSAGES_FORBIDDEN") {
        refusal_text(Refusal::Privacy, mode, name)
    } else if message.contains("CHAT_SEND_VOICES_FORBIDDEN") {
        refusal_text(Refusal::Group, Mode::Voice, name)
    } else if message.contains("CHAT_SEND_ROUNDVIDEOS_FORBIDDEN") {
        refusal_text(Refusal::Group, Mode::Video, name)
    } else if message.contains("CHAT_WRITE_FORBIDDEN") || message.contains("CHAT_RESTRICTED") {
        "You can't send messages to this chat.".into()
    } else if message.contains("USER_IS_BLOCKED") || message.contains("YOU_BLOCKED_USER") {
        format!("The {what} wasn't sent: one of you has blocked the other.")
    } else if message.contains("FLOOD") || code == 429 {
        format!("Too many messages at once. The {what} wasn't sent; try again in a moment.")
    } else if message.is_empty() {
        format!("The {what} couldn't be sent.")
    } else {
        format!("The {what} couldn't be sent: {message}")
    }
}

// ---------------------------------------------------------------------------
// Time
// ---------------------------------------------------------------------------

/// Elapsed time with tenths, the way a recording counts up: "0:07,3".
pub fn clock(millis: u64) -> String {
    let tenths = millis / 100;
    format!("{}:{:02},{}", tenths / 600, tenths / 10 % 60, tenths % 10)
}

/// Whole seconds: "0:07", "1:00".
pub fn clock_whole(millis: u64) -> String {
    let seconds = millis / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// How far along a recording with a time limit is, 0..=1.
pub fn progress(millis: u64, limit: u64) -> f32 {
    if limit == 0 { 1. } else { (millis as f32 / limit as f32).clamp(0., 1.) }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn at(start: Instant, millis: u64) -> Instant {
        start + Duration::from_millis(millis)
    }

    #[test]
    fn a_click_records_in_the_current_mode() {
        let start = Instant::now();
        let mut button = Button::default();
        assert_eq!(button.mode, Mode::Voice);
        let ticket = button.press(start);
        assert!(button.pressed());
        assert_eq!(button.release(at(start, 120)), Outcome::Record(Mode::Voice));
        assert!(!button.pressed());
        // The timer of that press fires later and finds nothing to do.
        assert_eq!(button.held(ticket, at(start, 400)), Outcome::Nothing);
        assert_eq!(button.mode, Mode::Voice);
    }

    #[test]
    fn a_long_press_switches_and_does_not_record() {
        let start = Instant::now();
        let mut button = Button::default();
        let ticket = button.press(start);
        assert_eq!(button.held(ticket, at(start, 400)), Outcome::Switched(Mode::Video));
        // Letting go afterwards is not a click.
        assert_eq!(button.release(at(start, 900)), Outcome::Nothing);
        assert_eq!(button.mode, Mode::Video);
        // In video mode a click records video; another long press goes back.
        button.press(at(start, 2000));
        assert_eq!(button.release(at(start, 2100)), Outcome::Record(Mode::Video));
        let ticket = button.press(at(start, 3000));
        assert_eq!(button.held(ticket, at(start, 3400)), Outcome::Switched(Mode::Voice));
    }

    #[test]
    fn a_release_past_the_threshold_counts_as_a_long_press() {
        // The timer is late: the release itself is already long enough.
        let start = Instant::now();
        let mut button = Button::default();
        let ticket = button.press(start);
        assert_eq!(button.release(at(start, 450)), Outcome::Switched(Mode::Video));
        assert_eq!(button.held(ticket, at(start, 460)), Outcome::Nothing);
        assert_eq!(button.mode, Mode::Video);
    }

    #[test]
    fn stale_timers_and_abandoned_presses_do_nothing() {
        let start = Instant::now();
        let mut button = Button::default();
        // A quick click, then a second press: the first press's timer must
        // not switch the mode halfway through the second.
        let first = button.press(start);
        button.release(at(start, 50));
        let second = button.press(at(start, 200));
        assert_eq!(button.held(first, at(start, 400)), Outcome::Nothing);
        assert_eq!(button.held(second, at(start, 600)), Outcome::Switched(Mode::Video));
        // A timer that fires early is ignored.
        let third = button.press(at(start, 1000));
        assert_eq!(button.held(third, at(start, 1100)), Outcome::Nothing);
        // Dragging off the button and letting go abandons the press.
        button.leave();
        assert_eq!(button.held(third, at(start, 1400)), Outcome::Nothing);
        assert_eq!(button.release(at(start, 1500)), Outcome::Nothing);
        assert_eq!(button.mode, Mode::Video);
    }

    #[test]
    fn a_right_click_switches_at_once() {
        let mut button = Button::default();
        assert_eq!(button.right_click(), Outcome::Switched(Mode::Video));
        assert_eq!(button.right_click(), Outcome::Switched(Mode::Voice));
        // Even in the middle of a left press, which it cancels.
        let start = Instant::now();
        let ticket = button.press(start);
        assert_eq!(button.right_click(), Outcome::Switched(Mode::Video));
        assert_eq!(button.held(ticket, at(start, 400)), Outcome::Nothing);
        assert_eq!(button.release(at(start, 500)), Outcome::Nothing);
    }

    const GROUP: ChatKind = ChatKind::Supergroup { id: 7 };
    const MEMBER: Option<Membership> = Some(Membership::Member);

    fn permissions(voice: bool, video: bool) -> Value {
        json!({"can_send_basic_messages": true, "can_send_voice_notes": voice, "can_send_video_notes": video})
    }

    #[test]
    fn group_permissions_decide_what_members_may_record() {
        let mut rules = Rules::default();
        // Nothing known yet: assume it is fine.
        assert_eq!(rules.allowed(-1007, GROUP, MEMBER), (Allowed::ALL, None));
        rules.apply(&json!({"@type": "updateNewChat", "chat": {"id": -1007, "permissions": permissions(false, true)}}));
        assert_eq!(rules.allowed(-1007, GROUP, MEMBER), (Allowed { voice: false, video: true }, Some(Refusal::Group)));
        // Admins and the owner are not bound by the defaults.
        let admin = Membership::Admin { can_post: true, can_pin: true, can_delete: true, can_restrict: true };
        assert_eq!(rules.allowed(-1007, GROUP, Some(admin)), (Allowed::ALL, None));
        assert_eq!(rules.allowed(-1007, GROUP, Some(Membership::Creator { is_member: true })), (Allowed::ALL, None));
        // The defaults change.
        rules.apply(&json!({"@type": "updateChatPermissions", "chat_id": -1007, "permissions": permissions(true, false)}));
        assert_eq!(rules.allowed(-1007, GROUP, MEMBER).0, Allowed { voice: true, video: false });
        // A chat described without permissions allows everything.
        rules.apply(&json!({"@type": "updateNewChat", "chat": {"id": 5}}));
        assert_eq!(rules.allowed(5, ChatKind::BasicGroup { id: 5 }, MEMBER), (Allowed::ALL, None));
    }

    #[test]
    fn our_own_restrictions_add_to_the_groups() {
        let mut rules = Rules::default();
        let restricted = Some(Membership::Restricted { is_member: true, until: 0, can_send: true, can_pin: false });
        rules.apply(&json!({"@type": "updateNewChat", "chat": {"id": -1007, "permissions": permissions(true, true)}}));
        rules.apply(&json!({"@type": "updateSupergroup", "supergroup": {"id": 7, "status": {
            "@type": "chatMemberStatusRestricted", "is_member": true, "permissions": permissions(false, true)}}}));
        assert_eq!(rules.allowed(-1007, GROUP, restricted).0, Allowed { voice: false, video: true });
        // Both must agree.
        rules.apply(&json!({"@type": "updateChatPermissions", "chat_id": -1007, "permissions": permissions(true, false)}));
        assert_eq!(rules.allowed(-1007, GROUP, restricted), (Allowed::NONE, Some(Refusal::Group)));
        // The restriction is lifted.
        rules.apply(&json!({"@type": "updateSupergroup", "supergroup": {"id": 7, "status": {"@type": "chatMemberStatusMember"}}}));
        assert_eq!(rules.allowed(-1007, GROUP, MEMBER).0, Allowed { voice: true, video: false });
        // Basic groups are keyed by their own id.
        rules.apply(&json!({"@type": "updateBasicGroup", "basic_group": {"id": 9, "status": {
            "@type": "chatMemberStatusRestricted", "is_member": true, "permissions": permissions(true, false)}}}));
        assert_eq!(rules.allowed(-9, ChatKind::BasicGroup { id: 9 }, restricted).0, Allowed { voice: true, video: false });
    }

    #[test]
    fn people_can_refuse_voice_messages() {
        let mut rules = Rules::default();
        let chat = ChatKind::Private { user_id: 42 };
        assert_eq!(rules.allowed(42, chat, None), (Allowed::ALL, None));
        rules.apply(&json!({"@type": "updateUserFullInfo", "user_id": 42,
            "user_full_info": {"has_restricted_voice_and_video_note_messages": true}}));
        assert_eq!(rules.allowed(42, chat, None), (Allowed::NONE, Some(Refusal::Privacy)));
        // They change their mind.
        rules.person(42, &json!({"has_restricted_voice_and_video_note_messages": false}));
        assert_eq!(rules.allowed(42, chat, None), (Allowed::ALL, None));
        // Channels take whatever their admins post.
        assert_eq!(rules.allowed(-100, ChatKind::Channel { id: 1 }, None), (Allowed::ALL, None));
    }

    #[test]
    fn the_button_offers_what_is_allowed() {
        assert_eq!(offered(Mode::Voice, Allowed::ALL), (Mode::Voice, true));
        assert_eq!(offered(Mode::Video, Allowed::ALL), (Mode::Video, true));
        assert_eq!(offered(Mode::Voice, Allowed { voice: false, video: true }), (Mode::Video, true));
        assert_eq!(offered(Mode::Video, Allowed { voice: true, video: false }), (Mode::Voice, true));
        assert_eq!(offered(Mode::Video, Allowed::NONE), (Mode::Video, false));
    }

    #[test]
    fn refusals_are_put_in_plain_words() {
        assert_eq!(refusal_text(Refusal::Privacy, Mode::Voice, "Maya"), "Maya doesn't accept voice or video messages.");
        assert_eq!(refusal_text(Refusal::Group, Mode::Video, "Maya"), "Video messages aren't allowed in this group.");
        assert_eq!(
            send_error_text(400, "VOICE_MESSAGES_FORBIDDEN", Mode::Voice, "Maya"),
            "Maya doesn't accept voice or video messages."
        );
        assert_eq!(
            send_error_text(403, "CHAT_SEND_VOICES_FORBIDDEN", Mode::Voice, ""),
            "Voice messages aren't allowed in this group."
        );
        assert_eq!(
            send_error_text(403, "CHAT_SEND_ROUNDVIDEOS_FORBIDDEN", Mode::Video, ""),
            "Video messages aren't allowed in this group."
        );
        assert!(send_error_text(429, "Too Many Requests: retry after 12", Mode::Video, "").starts_with("Too many messages"));
        assert_eq!(send_error_text(500, "", Mode::Voice, ""), "The voice message couldn't be sent.");
        assert_eq!(send_error_text(400, "Something odd", Mode::Video, ""), "The video message couldn't be sent: Something odd");
    }

    #[test]
    fn clocks_and_progress() {
        assert_eq!(clock(0), "0:00,0");
        assert_eq!(clock(7_349), "0:07,3");
        assert_eq!(clock(59_999), "0:59,9");
        assert_eq!(clock(60_000), "1:00,0");
        assert_eq!(clock(3_725_500), "62:05,5");
        assert_eq!(clock_whole(999), "0:00");
        assert_eq!(clock_whole(61_000), "1:01");
        assert_eq!(progress(0, 60_000), 0.);
        assert_eq!(progress(15_000, 60_000), 0.25);
        assert_eq!(progress(90_000, 60_000), 1.);
        assert_eq!(progress(5, 0), 1.);
    }
}
