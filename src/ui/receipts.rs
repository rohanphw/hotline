//! Read receipts and reactions for the message context menu.
use super::*;
use crate::store::{ReactionKind, Sender, Sending};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Status {
    #[default]
    Unavailable,
    Loading,
    Ready,
    Failed,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Read {
    #[default]
    Unavailable,
    Loading,
    Unread,
    Hidden,
    At(i64),
    Failed,
}

impl Read {
    fn parse(answer: &Value) -> Self {
        match answer["@type"].as_str() {
            Some("messageReadDateRead") => answer["read_date"].as_i64().filter(|d| *d > 0).map_or(Self::Unavailable, Self::At),
            Some("messageReadDateUnread") => Self::Unread,
            Some("messageReadDateTooOld") => Self::Unavailable,
            Some("messageReadDateUserPrivacyRestricted" | "messageReadDateMyPrivacyRestricted") => Self::Hidden,
            _ => Self::Failed,
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    pub(super) id: i64,
    pub(super) read: Read,
    pub(super) viewers: Vec<(i64, i64)>,
    pub(super) viewer_status: Status,
    pub(super) reactions: Vec<(Sender, ReactionKind, i64)>,
    pub(super) reaction_status: Status,
    pub(super) has_more: bool,
    /// Inline disclosure in the GPUI menu.
    pub(super) detail: bool,
    chat: i64,
    epoch: u64,
    session: Arc<()>,
    offset: String,
}

impl State {
    fn live(&self, store: &Store) -> bool {
        self.id != 0 && store.window_is(self.chat, self.epoch)
            && store.find_message(self.id).is_some_and(|m| m.chat_id == self.chat && m.sending == Sending::Sent)
    }

    /// A finished fetch for this opening: same nonce, message, and account.
    pub(super) fn allows(&self, session: &Arc<()>, id: i64, epoch: u64, account: bool, locked: bool) -> bool {
        account && !locked && self.id == id && self.epoch == epoch && Arc::ptr_eq(&self.session, session)
    }

    fn settled(&self) -> bool {
        self.read != Read::Loading && self.viewer_status != Status::Loading && self.reaction_status != Status::Loading
    }

    /// Keep already loaded reaction pages when a later menu opening refreshes read state.
    fn carry_reactions(&mut self, from: &State) {
        self.reactions = from.reactions.clone();
        self.offset = from.offset.clone();
        self.has_more = from.has_more;
        self.reaction_status = from.reaction_status;
        self.detail = from.detail;
    }

    fn reaction_page(&mut self, answer: &Value) {
        let Some(items) = answer["reactions"].as_array() else {
            self.reaction_status = Status::Failed;
            return;
        };
        for item in items {
            let sender = &item["sender_id"];
            let actor = match sender["@type"].as_str() {
                Some("messageSenderUser") => sender["user_id"].as_i64().filter(|id| *id > 0).map(Sender::User),
                Some("messageSenderChat") => sender["chat_id"].as_i64().filter(|id| *id != 0).map(Sender::Chat),
                _ => None,
            };
            let (Some(actor), Some(kind)) = (actor, ReactionKind::parse(&item["type"])) else { continue };
            if kind == ReactionKind::Paid || self.reactions.iter().any(|(a, k, _)| *a == actor && *k == kind) {
                continue;
            }
            self.reactions.push((actor, kind, item["date"].as_i64().unwrap_or_default()));
        }
        let next = answer["next_offset"].as_str().unwrap_or_default();
        self.has_more = !next.is_empty() && next != self.offset;
        self.offset = next.to_owned();
        self.reaction_status = Status::Ready;
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Line {
    pub(super) name: String,
    pub(super) detail: String,
    pub(super) photo: Option<i32>,
    pub(super) emoji: Option<String>,
    pub(super) symbol: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Summary {
    pub(super) title: String,
    pub(super) symbol: &'static str,
    pub(super) photos: Vec<i32>,
    pub(super) lines: Vec<Line>,
    pub(super) more: bool,
}

pub(super) struct Snapshot {
    pub(super) outgoing: bool,
    pub(super) channel: bool,
    pub(super) group: bool,
    pub(super) peer: Option<i64>,
    pub(super) read_flag: bool,
    pub(super) read: Read,
    pub(super) viewers: Vec<(i64, i64)>,
    pub(super) viewer_status: Status,
    pub(super) reaction_count: i64,
    pub(super) listed: Vec<(Sender, ReactionKind, i64)>,
    pub(super) reaction_status: Status,
    pub(super) can_list: bool,
    pub(super) recent: Vec<(Sender, ReactionKind)>,
    pub(super) has_more: bool,
    pub(super) views: i32,
    pub(super) sent: i64,
}

fn when(date: i64) -> String {
    if date <= 0 {
        "Time unavailable".into()
    } else {
        format!("{} {}", crate::util::day_label(date), crate::util::clock(date))
    }
}

fn emoji_of(kind: &ReactionKind) -> Option<String> {
    match kind {
        ReactionKind::Emoji(text) => Some(text.to_string()),
        ReactionKind::Custom(_) => None,
        ReactionKind::Paid => None,
    }
}

impl Snapshot {
    pub(super) fn summarize(&self, mut who: impl FnMut(Sender) -> (String, Option<i32>)) -> Option<Summary> {
        // Hidden is not evidence of a read. Only an explicit time or the outbox cursor is.
        let known_read = match self.read {
            Read::At(_) => true,
            Read::Unread => false,
            _ => self.read_flag,
        };
        let count = if self.reaction_count > 0 { self.reaction_count } else { self.listed.len() as i64 };
        let show = self.outgoing || count > 0 || (self.channel && self.views > 0)
            || (self.can_list && self.reaction_status == Status::Failed);
        if !show {
            return None;
        }
        let mut lines = Vec::new();
        let mut photos = Vec::new();
        let mut push_face = |photo: Option<i32>| {
            if let Some(id) = photo.filter(|id| !photos.contains(id) && photos.len() < 3) {
                photos.push(id);
            }
        };
        let reactors: Vec<(Sender, ReactionKind, i64)> = if !self.listed.is_empty() {
            self.listed.clone()
        } else {
            self.recent.iter().map(|(s, k)| (*s, k.clone(), 0)).collect()
        };
        for (sender, kind, date) in &reactors {
            if *kind == ReactionKind::Paid {
                continue;
            }
            let (name, photo) = who(*sender);
            push_face(photo);
            let emoji = emoji_of(kind);
            let detail = match (date > &0, &emoji) {
                (true, Some(emoji)) => format!("{emoji}  {}", when(*date)),
                (true, None) => format!("Custom emoji  {}", when(*date)),
                (false, Some(emoji)) => emoji.clone(),
                (false, None) => "Custom emoji".into(),
            };
            lines.push(Line { name, detail, photo, emoji, symbol: "face.smiling" });
        }
        if self.group && !self.channel && self.outgoing {
            match self.viewer_status {
                Status::Ready => {
                    for &(id, date) in &self.viewers {
                        let (name, photo) = who(Sender::User(id));
                        push_face(photo);
                        lines.push(Line { name, detail: when(date), photo, emoji: None, symbol: "checkmark.circle" });
                    }
                    if self.viewers.is_empty() {
                        lines.push(Line {
                            name: if known_read { "Read" } else { "No readers yet" }.into(),
                            detail: if known_read { "Names unavailable".into() } else { String::new() },
                            photo: None,
                            emoji: None,
                            symbol: "checkmark",
                        });
                    }
                }
                Status::Failed => lines.push(Line {
                    name: "Couldn’t load readers".into(),
                    detail: String::new(),
                    photo: None,
                    emoji: None,
                    symbol: "exclamationmark.circle",
                }),
                Status::Unavailable => lines.push(Line {
                    name: "Readers aren’t shown".into(),
                    detail: String::new(),
                    photo: None,
                    emoji: None,
                    symbol: "eye.slash",
                }),
                Status::Loading => {}
            }
        } else if let Some(peer) = self.peer.filter(|_| self.outgoing && !self.channel && !self.group) {
            if known_read {
                let (name, photo) = who(Sender::User(peer));
                push_face(photo);
                let detail = match self.read {
                    Read::At(date) => when(date),
                    Read::Hidden => "Time hidden".into(),
                    Read::Failed => "Couldn’t load time".into(),
                    Read::Loading => "Checking read time".into(),
                    _ => "Time unavailable".into(),
                };
                lines.push(Line { name, detail, photo, emoji: None, symbol: "checkmark.circle" });
            }
        }
        if self.can_list && self.reaction_status == Status::Failed {
            lines.push(Line {
                name: "Couldn’t load reactions".into(),
                detail: String::new(),
                photo: None,
                emoji: None,
                symbol: "exclamationmark.circle",
            });
        }
        if self.channel && lines.is_empty() {
            lines.push(Line {
                name: "Viewers aren’t shown".into(),
                detail: if self.views > 0 { format!("{} views", self.views) } else { String::new() },
                photo: None,
                emoji: None,
                symbol: "eye",
            });
        }
        if lines.is_empty() && self.outgoing {
            lines.push(Line { name: "Sent".into(), detail: when(self.sent), photo: None, emoji: None, symbol: "checkmark" });
        }
        if lines.is_empty() {
            lines.push(Line { name: "Details unavailable".into(), detail: String::new(), photo: None, emoji: None, symbol: "info.circle" });
        }
        let (title, symbol) = if count > 0 {
            (if count == 1 { "1 Reacted".into() } else { format!("{count} Reacted") }, "face.smiling")
        } else if self.channel && self.views > 0 {
            (if self.views == 1 { "1 View".into() } else { format!("{} Views", self.views) }, "eye")
        } else if self.group && !self.channel && self.viewer_status == Status::Ready && !self.viewers.is_empty() {
            let n = self.viewers.len();
            (if n == 1 { "Read by 1".into() } else { format!("Read by {n}") }, "checkmark.circle")
        } else if known_read && self.peer.is_some() && !self.group && !self.channel {
            let (name, _) = who(Sender::User(self.peer.unwrap_or_default()));
            (if name.is_empty() { "Read".into() } else { name }, "checkmark.circle")
        } else if known_read && self.outgoing && !self.channel {
            ("Read".into(), "checkmark.circle")
        } else {
            ("Sent".into(), "checkmark")
        };
        let symbol = if photos.is_empty() { symbol } else { "" };
        Some(Summary { title, symbol, photos, lines, more: self.has_more && self.can_list && self.reaction_status != Status::Loading })
    }
}

enum Query {
    Properties,
    ReadDate,
    Viewers,
    Reactions,
}

impl Hotline {
    pub(super) fn receipts_pending(&self, id: i64) -> bool {
        self.receipts.id == id && !self.receipts.settled()
    }

    pub(super) fn receipt_snapshot(&self, id: i64) -> Option<Snapshot> {
        let message = self.store.find_message(id)?;
        let chat = self.store.chats.get(&message.chat_id)?;
        if message.sending != Sending::Sent {
            return None;
        }
        let open = self.store.open.as_ref()?;
        let own = self.receipts.id == id && self.receipts.chat == message.chat_id && self.receipts.epoch == open.epoch;
        let reaction_count = message.reactions.iter().filter(|r| r.kind != ReactionKind::Paid).map(|r| i64::from(r.count)).sum();
        let recent = message
            .reactions
            .iter()
            .filter(|r| r.kind != ReactionKind::Paid)
            .flat_map(|r| r.recent.iter().map(move |&sender| (sender, r.kind.clone())))
            .collect();
        Some(Snapshot {
            outgoing: message.outgoing,
            channel: chat.is_channel() || message.channel_post,
            group: chat.is_group(),
            peer: chat.user_id().filter(|user| *user != self.store.me),
            read_flag: message.outgoing && self.outbox_read(chat, message),
            read: if own { self.receipts.read } else { Read::Unavailable },
            viewers: if own { self.receipts.viewers.clone() } else { Vec::new() },
            viewer_status: if own { self.receipts.viewer_status } else { Status::Loading },
            reaction_count,
            listed: if own { self.receipts.reactions.clone() } else { Vec::new() },
            reaction_status: if own { self.receipts.reaction_status } else { Status::Loading },
            can_list: message.can_get_added_reactions,
            recent,
            has_more: own && self.receipts.has_more,
            views: message.views,
            sent: message.date,
        })
    }

    pub(super) fn receipt_summary(&self, id: i64) -> Option<Summary> {
        self.receipt_snapshot(id)?.summarize(|sender| self.receipt_who(sender))
    }

    pub(super) fn receipt_who(&self, sender: Sender) -> (String, Option<i32>) {
        let mut name = self.store.sender_name(sender).to_string();
        if sender == Sender::User(self.store.me) {
            name = "You".into();
        } else if name.is_empty() {
            name = "Name unavailable".into();
        }
        let photo = self.store.sender_photo(sender).0.filter(|id| self.store.file_path_if_ready(*id).is_some());
        (name, photo)
    }

    /// Refresh receipts for this menu opening. A new session ignores replies from the previous one.
    /// Reaction pages already loaded for this message are kept.
    pub(super) fn prime_receipts(&mut self, id: i64, cx: &mut Context<Self>) {
        if !self.account_active || self.app_lock.locked {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let Some(message) = self.store.find_message(id) else { return };
        if message.sending != Sending::Sent || message.chat_id != open.chat_id {
            return;
        }
        let epoch = open.epoch;
        let prior = (self.receipts.id == id && self.receipts.chat == message.chat_id && self.receipts.epoch == epoch)
            .then(|| std::mem::take(&mut self.receipts));
        self.receipts = State { id, chat: message.chat_id, epoch, ..State::default() };
        if let Some(prior) = prior.as_ref() {
            self.receipts.carry_reactions(prior);
        }
        if !self.receipts.live(&self.store) {
            self.receipts = State::default();
            return;
        }
        if message.outgoing {
            self.receipts.read = Read::Loading;
            self.receipts.viewer_status = Status::Loading;
            self.receipt_query(Query::Properties, cx);
        }
        let reactions_ready = self.receipts.reaction_status == Status::Ready;
        if message.can_get_added_reactions && !reactions_ready {
            if self.receipts.offset.is_empty() {
                self.receipts.has_more = true;
            }
            self.receipts.reaction_status = Status::Loading;
            self.receipt_query(Query::Reactions, cx);
        }
    }

    pub(super) fn load_more_receipts(&mut self, cx: &mut Context<Self>) {
        if !self.account_active || self.app_lock.locked || !self.receipts.live(&self.store) || !self.receipts.has_more
            || self.receipts.reaction_status == Status::Loading
        {
            return;
        }
        self.receipts.reaction_status = Status::Loading;
        self.receipt_query(Query::Reactions, cx);
        cx.notify();
    }

    fn receipt_query(&self, query: Query, cx: &mut Context<Self>) {
        let state = &self.receipts;
        let session = state.session.clone();
        let id = state.id;
        let epoch = state.epoch;
        let td = self.store.td.clone();
        let mut request = json!({"chat_id": state.chat, "message_id": state.id});
        request["@type"] = json!(match query {
            Query::Properties => "getMessageProperties",
            Query::ReadDate => "getMessageReadDate",
            Query::Viewers => "getMessageViewers",
            Query::Reactions => {
                request["reaction_type"] = Value::Null;
                request["offset"] = json!(state.offset);
                request["limit"] = json!(100);
                "getMessageAddedReactions"
            }
        });
        let answer = td.request(request);
        cx.spawn(async move |this, cx| {
            let answer = answer.await.unwrap_or_default();
            this.update(cx, |this, cx| {
                if !Arc::ptr_eq(&td, &this.store.td) || !this.receipts.allows(&session, id, epoch, this.account_active, this.app_lock.locked)
                    || !this.receipts.live(&this.store)
                {
                    return;
                }
                match query {
                    Query::Properties => {
                        let failed = answer["@type"] != "messageProperties";
                        if !failed && answer["can_get_read_date"] == true {
                            this.receipt_query(Query::ReadDate, cx);
                        } else {
                            this.receipts.read = if failed { Read::Failed } else { Read::Unavailable };
                        }
                        if !failed && answer["can_get_viewers"] == true {
                            this.receipt_query(Query::Viewers, cx);
                        } else {
                            this.receipts.viewer_status = if failed { Status::Failed } else { Status::Unavailable };
                        }
                    }
                    Query::ReadDate => this.receipts.read = Read::parse(&answer),
                    Query::Viewers => {
                        if let Some(items) = answer["viewers"].as_array() {
                            this.receipts.viewers = items.iter().filter_map(|v| {
                                let id = v["user_id"].as_i64()?;
                                (id > 0).then(|| (id, v["view_date"].as_i64().unwrap_or_default()))
                            }).collect();
                            this.receipts.viewer_status = Status::Ready;
                        } else {
                            this.receipts.viewer_status = Status::Failed;
                        }
                    }
                    Query::Reactions => this.receipts.reaction_page(&answer),
                }
                cx.notify();
            }).ok();
        }).detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap() -> Snapshot {
        Snapshot {
            outgoing: true,
            channel: false,
            group: false,
            peer: Some(3),
            read_flag: false,
            read: Read::Unavailable,
            viewers: vec![],
            viewer_status: Status::Unavailable,
            reaction_count: 0,
            listed: vec![],
            reaction_status: Status::Unavailable,
            can_list: false,
            recent: vec![],
            has_more: false,
            views: 0,
            sent: 50,
        }
    }

    fn ada(sender: Sender) -> (String, Option<i32>) {
        match sender {
            Sender::User(3) => ("Ada".into(), Some(9)),
            Sender::User(4) => ("Bo".into(), None),
            _ => ("Name unavailable".into(), None),
        }
    }

    #[test]
    fn read_time_requires_explicit_evidence() {
        for kind in ["messageReadDateUserPrivacyRestricted", "messageReadDateMyPrivacyRestricted"] {
            assert_eq!(Read::parse(&json!({"@type": kind, "read_date": 50})), Read::Hidden);
        }
        assert_eq!(Read::parse(&json!({"@type": "messageReadDateTooOld"})), Read::Unavailable);
        assert_eq!(Read::parse(&json!({"@type": "messageReadDateUnread"})), Read::Unread);
        assert_eq!(Read::parse(&json!({"@type": "messageReadDateRead", "read_date": 50})), Read::At(50));
        assert_eq!(Read::parse(&Value::Null), Read::Failed);
    }

    #[test]
    fn summary_shows_only_known_receipts() {
        let mut one = snap();
        one.reaction_count = 1;
        one.listed = vec![(Sender::User(3), ReactionKind::Emoji("👍".into()), 50)];
        one.can_list = true;
        one.has_more = true;
        one.reaction_status = Status::Ready;
        let summary = one.summarize(ada).unwrap();
        assert_eq!(summary.title, "1 Reacted");
        assert_eq!(summary.photos, vec![9]);
        assert_eq!(summary.lines[0].emoji.as_deref(), Some("👍"));
        assert!(summary.more);

        let mut readers = snap();
        readers.group = true;
        readers.peer = None;
        readers.viewer_status = Status::Ready;
        readers.viewers = vec![(3, 10), (4, 11)];
        readers.read_flag = true;
        let summary = readers.summarize(ada).unwrap();
        assert_eq!(summary.title, "Read by 2");
        assert_eq!(summary.photos, vec![9]);
        assert_eq!(summary.lines.len(), 2);
        let nameless = readers.summarize(|_| ("Bo".into(), None)).unwrap();
        assert_eq!(nameless.symbol, "checkmark.circle");

        let mut private = snap();
        private.read = Read::At(50);
        private.read_flag = true;
        let summary = private.summarize(ada).unwrap();
        assert_eq!(summary.title, "Ada");
        assert!(!summary.lines[0].detail.contains("hidden"));
        let named = private.summarize(|_| ("Ada".into(), None)).unwrap();
        assert_eq!(named.title, "Ada");
        assert_eq!(named.symbol, "checkmark.circle");

        let mut hidden = snap();
        hidden.read = Read::Hidden;
        hidden.read_flag = true;
        assert!(hidden.summarize(ada).unwrap().lines[0].detail.contains("hidden"));
        hidden.read_flag = false;
        let hidden = hidden.summarize(ada).unwrap();
        assert_eq!(hidden.title, "Sent");
        assert!(hidden.lines.iter().all(|line| line.name != "Ada"));

        for read in [Read::Failed, Read::Loading] {
            let mut pending = snap();
            pending.read = read;
            let summary = pending.summarize(ada).unwrap();
            assert_eq!(summary.title, "Sent");
            assert!(summary.lines.iter().all(|line| line.name != "Ada"));
        }

        let mut sent = snap();
        sent.read = Read::Unread;
        assert_eq!(sent.summarize(ada).unwrap().title, "Sent");

        let mut failed = snap();
        failed.group = true;
        failed.peer = None;
        failed.viewer_status = Status::Failed;
        assert!(failed.summarize(ada).unwrap().lines.iter().any(|l| l.name.contains("Couldn’t")));

        let mut empty = snap();
        empty.group = true;
        empty.peer = None;
        empty.viewer_status = Status::Ready;
        assert_eq!(empty.summarize(ada).unwrap().title, "Sent");

        let mut incoming = snap();
        incoming.outgoing = false;
        incoming.peer = None;
        assert!(incoming.summarize(ada).is_none());

        let mut channel = snap();
        channel.channel = true;
        channel.views = 4;
        channel.peer = None;
        let summary = channel.summarize(ada).unwrap();
        assert_eq!(summary.title, "4 Views");
        assert!(summary.lines.iter().any(|l| l.name.contains("aren’t shown")));
    }

    #[test]
    fn a_stale_receipt_fetch_is_ignored() {
        let current = State { id: 7, epoch: 1, ..State::default() };
        let session = current.session.clone();
        assert!(current.allows(&session, 7, 1, true, false));
        assert!(!current.allows(&session, 7, 1, false, false));
        assert!(!current.allows(&session, 7, 1, true, true));
        assert!(!current.allows(&session, 8, 1, true, false));
        assert!(!current.allows(&session, 7, 2, true, false));
        let other = State { id: 7, epoch: 1, ..State::default() };
        assert!(!other.allows(&session, 7, 1, true, false));
    }

    #[test]
    fn a_refresh_keeps_reaction_pages_and_drops_the_old_session() {
        let mut prior = State { id: 7, chat: 5, epoch: 1, ..State::default() };
        prior.reaction_page(&json!({"reactions":[{
            "sender_id":{"@type":"messageSenderUser","user_id":3},
            "type":{"@type":"reactionTypeEmoji","emoji":"👍"},"date":11
        }],"total_count":2,"next_offset":"abc"}));
        prior.read = Read::Loading;
        let old = prior.session.clone();
        let mut next = State { id: 7, chat: 5, epoch: 1, ..State::default() };
        next.carry_reactions(&prior);
        assert_eq!(next.offset, "abc");
        assert!(next.has_more && next.reactions.len() == 1);
        assert!(!next.allows(&old, 7, 1, true, false));
        assert!(next.allows(&next.session.clone(), 7, 1, true, false));
    }

    #[test]
    fn pagination_keeps_distinct_reactions_and_retries_the_failed_page() {
        let mut state = State::default();
        let user = json!({"sender_id":{"@type":"messageSenderUser","user_id":3},
            "type":{"@type":"reactionTypeEmoji","emoji":"👍"},"date":11});
        let chat = json!({"sender_id":{"@type":"messageSenderChat","chat_id":-10},
            "type":{"@type":"reactionTypeCustomEmoji","custom_emoji_id":"234"},"date":12});
        let anon = json!({"sender_id":{"@type":"messageSenderUser","user_id":0},
            "type":{"@type":"reactionTypeEmoji","emoji":"🔥"},"date":13});
        state.reaction_page(&json!({"reactions":[user],"total_count":2,"next_offset":"abc"}));
        state.reaction_page(&Value::Null);
        assert_eq!(state.reaction_status, Status::Failed);
        assert!(state.has_more && state.offset == "abc" && state.reactions.len() == 1);
        state.reaction_page(&json!({"reactions":[user, chat, anon],"total_count":2,"next_offset":""}));
        assert!(!state.has_more);
        assert_eq!(state.reactions, vec![
            (Sender::User(3), ReactionKind::Emoji("👍".into()), 11),
            (Sender::Chat(-10), ReactionKind::Custom(234), 12),
        ]);
    }
}
