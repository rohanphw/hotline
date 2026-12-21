//! Message details are scoped to one opening of the dialog.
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
    pub(super) reaction_total: usize,
    pub(super) has_more: bool,
    chat: i64,
    epoch: u64,
    session: Arc<()>,
    offset: String,
}

impl State {
    fn matches(&self, store: &Store) -> bool {
        self.id != 0 && store.window_is(self.chat, self.epoch)
            && store.find_message(self.id).is_some_and(|m| {
                m.chat_id == self.chat && m.sending == Sending::Sent
                    && (m.can_get_added_reactions || (m.outgoing && self.reaction_status == Status::Unavailable))
            })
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
        self.reaction_total = (answer["total_count"].as_u64().unwrap_or_default() as usize).max(self.reactions.len());
        let next = answer["next_offset"].as_str().unwrap_or_default();
        self.has_more = !next.is_empty() && next != self.offset;
        self.offset = next.to_owned();
        self.reaction_status = Status::Ready;
    }
}

enum Query {
    Properties,
    ReadDate,
    Viewers,
    Reactions,
}

impl Hotline {
    pub(super) fn receipts_open(&self) -> bool {
        self.receipts.matches(&self.store)
    }

    pub(super) fn close_receipts(&mut self, cx: &mut Context<Self>) {
        self.receipts = State::default();
        cx.notify();
    }

    pub(super) fn open_receipts(&mut self, id: i64, cx: &mut Context<Self>) {
        let Some(open) = &self.store.open else { return };
        let Some(message) = self.store.find_message(id) else { return };
        self.receipts = State { id, chat: message.chat_id, epoch: open.epoch, ..State::default() };
        if !self.receipts_open() {
            self.close_receipts(cx);
            return;
        }
        let reactions = message.can_get_added_reactions;
        if message.outgoing {
            self.receipts.read = Read::Loading;
            self.receipts.viewer_status = Status::Loading;
            self.receipt_query(Query::Properties, cx);
        }
        if reactions {
            self.receipts.has_more = true;
            self.load_more_receipts(cx);
        }
        cx.notify();
    }

    pub(super) fn load_more_receipts(&mut self, cx: &mut Context<Self>) {
        if !self.receipts_open() || !self.receipts.has_more || self.receipts.reaction_status == Status::Loading {
            return;
        }
        self.receipts.reaction_status = Status::Loading;
        self.receipt_query(Query::Reactions, cx);
        cx.notify();
    }

    fn receipt_query(&self, query: Query, cx: &mut Context<Self>) {
        let state = &self.receipts;
        let session = state.session.clone();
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
                if !Arc::ptr_eq(&session, &this.receipts.session) || !Arc::ptr_eq(&td, &this.store.td) || !this.receipts_open() {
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
    fn only_the_original_message_window_can_show_receipts() {
        let mut store = Store::new(Td::start_demo().0);
        let page = json!({"messages": [{"id": 7, "chat_id": 5, "is_outgoing": true,
            "content": {"@type":"messageText", "text":{"text":"hello"}}}]});
        store.open_chat(5);
        store.replace_window(5, &page);
        let mut state = State { id: 7, chat: 5, epoch: store.open.as_ref().unwrap().epoch, ..State::default() };
        assert!(state.matches(&store));
        state.id = 8;
        assert!(!state.matches(&store));
        state.id = 7;
        state.reaction_status = Status::Loading;
        assert!(!state.matches(&store));
        state.reaction_status = Status::Unavailable;
        store.replace_window(5, &page);
        assert!(!state.matches(&store));
    }

    #[test]
    fn pagination_keeps_distinct_reactions_and_retries_the_failed_page() {
        let mut state = State::default();
        let user = json!({"sender_id":{"@type":"messageSenderUser","user_id":3},
            "type":{"@type":"reactionTypeEmoji","emoji":"👍"},"date":11});
        let chat = json!({"sender_id":{"@type":"messageSenderChat","chat_id":-10},
            "type":{"@type":"reactionTypeCustomEmoji","custom_emoji_id":"234"},"date":12});
        state.reaction_page(&json!({"reactions":[user],"total_count":2,"next_offset":"abc"}));
        state.reaction_page(&Value::Null);
        assert_eq!(state.reaction_status, Status::Failed);
        assert!(state.has_more && state.offset == "abc" && state.reactions.len() == 1);
        state.reaction_page(&json!({"reactions":[user,chat],"total_count":2,"next_offset":""}));
        assert!(!state.has_more);
        assert_eq!(state.reactions, vec![
            (Sender::User(3), ReactionKind::Emoji("👍".into()), 11),
            (Sender::Chat(-10), ReactionKind::Custom(234), 12),
        ]);
    }
}
