//! Inline search in the open chat or topic: who sent it, what kind of
//! message, and which day. Installed `searchChatMessages` has no date fields,
//! so a day is a jump (`getChatMessageByDate` / `getChatMessageCalendar`) and
//! a bound on the pages that come back.

use serde_json::{Value, json};

use super::logic::{self, history_search};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ContentFilter {
    #[default]
    Any,
    Photo,
    Video,
    File,
    Link,
    Music,
    Voice,
}

impl ContentFilter {
    pub const ALL: [ContentFilter; 7] = [
        ContentFilter::Any,
        ContentFilter::Photo,
        ContentFilter::Video,
        ContentFilter::File,
        ContentFilter::Link,
        ContentFilter::Music,
        ContentFilter::Voice,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ContentFilter::Any => "Any",
            ContentFilter::Photo => "Photos",
            ContentFilter::Video => "Videos",
            ContentFilter::File => "Files",
            ContentFilter::Link => "Links",
            ContentFilter::Music => "Music",
            ContentFilter::Voice => "Voice",
        }
    }

    /// TDLib filter. `Any` stays omitted so a plain query is not a pin search.
    pub fn td_type(self) -> Option<&'static str> {
        match self {
            ContentFilter::Any => None,
            ContentFilter::Photo => Some("searchMessagesFilterPhoto"),
            ContentFilter::Video => Some("searchMessagesFilterVideo"),
            ContentFilter::File => Some("searchMessagesFilterDocument"),
            ContentFilter::Link => Some("searchMessagesFilterUrl"),
            ContentFilter::Music => Some("searchMessagesFilterAudio"),
            ContentFilter::Voice => Some("searchMessagesFilterVoiceNote"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindSender {
    User(i64),
    Chat(i64),
}

impl FindSender {
    pub fn json(self) -> Value {
        match self {
            FindSender::User(id) => json!({"@type": "messageSenderUser", "user_id": id}),
            FindSender::Chat(id) => json!({"@type": "messageSenderChat", "chat_id": id}),
        }
    }
}

/// A text query, a sender, or a content filter needs `searchChatMessages`.
/// A day by itself only jumps.
pub fn searching(query: &str, sender: Option<FindSender>, content: ContentFilter) -> bool {
    !query.is_empty() || sender.is_some() || content != ContentFilter::Any
}

pub fn filtered_search(
    chat: i64,
    topic: Option<i32>,
    query: &str,
    sender: Option<FindSender>,
    content: ContentFilter,
    from: i64,
) -> Value {
    let mut request = history_search(chat, topic, query, from);
    if let Some(sender) = sender {
        request["sender_id"] = sender.json();
    }
    if let Some(kind) = content.td_type() {
        request["filter"] = json!({"@type": kind});
    }
    request
}

/// Chat-wide last message on or before `end`. The installed API has no topic
/// or local-day field, so this id is only an upper anchor.
pub fn message_by_date(chat: i64, end: i32) -> Value {
    json!({"@type": "getChatMessageByDate", "chat_id": chat, "date": end})
}

/// A day with no message is a 404, not a failed search.
pub fn date_missing(code: i64) -> bool {
    code == 404
}

/// `id` is usable when its Unix date sits in the inclusive local day.
pub fn message_on_day(id: i64, date: i64, start: i32, end: i32) -> DayHit {
    if id != 0 && date >= start as i64 && date <= end as i64 { DayHit::Found(id) } else { DayHit::None }
}

/// Empty `searchChatMessages` is not a day jump inside a topic. One page of
/// that topic's history, from the chat-wide anchor toward older messages.
pub fn topic_day_page(chat: i64, topic: i32, from: i64) -> Value {
    logic::thread_history(chat, 0, topic, from, 0, 50)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FindTicket {
    pub seq: u64,
    pub chat: i64,
    pub topic: i32,
    pub query: String,
    pub sender: Option<FindSender>,
    pub content: ContentFilter,
    pub day: Option<(i32, i32)>,
    pub from: i64,
}

/// False once the open chat, topic, query, filters, page, or generation moved on.
pub fn find_reply_applies(sent: &FindTicket, now: &FindTicket) -> bool {
    sent == now
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FindHits {
    pub ids: Vec<i64>,
    pub current: usize,
    pub total: usize,
    pub next: i64,
}

/// Newest-first page. `day` is inclusive Unix seconds. A message older than
/// the day ends the search; a page of only newer messages keeps `next`.
pub fn push_find_page(
    hits: &mut FindHits,
    page: &[(i64, i64)],
    next_from: i64,
    reported: i64,
    day: Option<(i32, i32)>,
    requested_from: i64,
) {
    let before = hits.ids.len();
    let mut kept = Vec::new();
    let mut newer = false;
    let mut older = false;
    for &(id, date) in page {
        if id == 0 {
            continue;
        }
        if let Some((start, end)) = day {
            if date > end as i64 {
                newer = true;
                continue;
            }
            if date < start as i64 {
                older = true;
                continue;
            }
        }
        kept.push(id);
    }
    logic::merge_pinned(&mut hits.ids, kept, |id| *id);
    let grew = hits.ids.len() > before;
    hits.next = if older || next_from == 0 || next_from == requested_from {
        0
    } else if grew || newer {
        next_from
    } else {
        0
    };
    // A day still paging only knows how many matches are loaded. That count is
    // a lower bound until `next` runs out, then it is exact.
    hits.total = if hits.next == 0 || day.is_some() {
        hits.ids.len()
    } else {
        logic::pinned_total(reported, hits.ids.len())
    };
    hits.current = if before < hits.ids.len() { before } else { 0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeletedFind {
    Unchanged,
    Kept,
    Moved(i64),
    Empty,
}

/// Drop deleted ids. The current hit moves to the next older one, then the
/// newer one, when it was the message that disappeared.
pub fn drop_deleted_hits(hits: &mut FindHits, deleted: &[i64]) -> DeletedFind {
    if deleted.is_empty() || hits.ids.iter().all(|id| !deleted.contains(id)) {
        return DeletedFind::Unchanged;
    }
    let current_id = hits.ids.get(hits.current).copied();
    let older = hits.ids.get(hits.current.saturating_add(1)).copied();
    let newer = hits.current.checked_sub(1).and_then(|ix| hits.ids.get(ix)).copied();
    let removed = hits.ids.iter().filter(|id| deleted.contains(id)).count();
    hits.ids.retain(|id| !deleted.contains(id));
    if hits.ids.is_empty() {
        hits.current = 0;
        hits.total = 0;
        hits.next = 0;
        return DeletedFind::Empty;
    }
    hits.total = if hits.next == 0 {
        hits.ids.len()
    } else {
        hits.total.saturating_sub(removed).max(hits.ids.len())
    };
    let current_gone = current_id.is_some_and(|id| deleted.contains(&id));
    let landed = if current_gone {
        older.filter(|id| hits.ids.contains(id)).or(newer.filter(|id| hits.ids.contains(id)))
    } else {
        current_id.filter(|id| hits.ids.contains(id))
    }
    .or(hits.ids.first().copied());
    hits.current = landed.and_then(|id| hits.ids.iter().position(|other| *other == id)).unwrap_or(0);
    if current_gone { DeletedFind::Moved(hits.ids[hits.current]) } else { DeletedFind::Kept }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DayHit {
    Found(i64),
    None,
}

/// Newest message whose date falls in the inclusive local day.
pub fn newest_on_day(messages: &[(i64, i64)], start: i32, end: i32) -> DayHit {
    messages
        .iter()
        .filter(|(id, date)| *id != 0 && *date >= start as i64 && *date <= end as i64)
        .max_by_key(|(id, date)| (*date, *id))
        .map(|(id, _)| DayHit::Found(*id))
        .unwrap_or(DayHit::None)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindStatus {
    Searching,
    Retry,
    NoMessages,
    Idle,
    NoMatches,
    Count { shown: usize, total: usize },
}

pub fn find_status(
    loading: bool,
    failed: bool,
    active: bool,
    day_empty: bool,
    ids_empty: bool,
    current: usize,
    total: usize,
) -> FindStatus {
    if loading {
        FindStatus::Searching
    } else if failed {
        FindStatus::Retry
    } else if !active && day_empty {
        FindStatus::NoMessages
    } else if !active {
        FindStatus::Idle
    } else if ids_empty {
        FindStatus::NoMatches
    } else {
        FindStatus::Count { shown: current + 1, total }
    }
}

pub fn text_matches(query: &str, fields: &[&str]) -> bool {
    if query.is_empty() {
        return true;
    }
    let query = query.to_lowercase();
    fields.iter().any(|field| field.to_lowercase().contains(&query))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticket(topic: i32, query: &str) -> FindTicket {
        FindTicket {
            seq: 4,
            chat: -7,
            topic,
            query: query.into(),
            sender: None,
            content: ContentFilter::Any,
            day: None,
            from: 0,
        }
    }

    #[test]
    fn stale_topic_or_query_drops_the_page() {
        let sent = ticket(4, "hello");
        assert!(find_reply_applies(&sent, &sent));
        let mut topic = sent.clone();
        topic.topic = 9;
        assert!(!find_reply_applies(&sent, &topic));
        let mut query = sent.clone();
        query.query = "hell".to_string();
        assert!(!find_reply_applies(&sent, &query));
        let mut seq = sent.clone();
        seq.seq += 1;
        assert!(!find_reply_applies(&sent, &seq));
        let mut sender = sent.clone();
        sender.sender = Some(FindSender::User(3));
        assert!(!find_reply_applies(&sent, &sender));
        let mut page = sent.clone();
        page.from = 50;
        assert!(!find_reply_applies(&sent, &page));
        let mut day = sent.clone();
        day.day = Some((10, 20));
        assert!(!find_reply_applies(&sent, &day));
    }

    #[test]
    fn pagination_appends_older_matches_and_stops() {
        let mut hits = FindHits::default();
        push_find_page(&mut hits, &[(50, 500), (40, 400)], 30, 4, None, 0);
        assert_eq!(hits.ids, vec![50, 40]);
        assert_eq!(hits.current, 0);
        assert_eq!(hits.next, 30);
        assert_eq!(hits.total, 4);

        push_find_page(&mut hits, &[(20, 200), (10, 100)], 0, 4, None, 30);
        assert_eq!(hits.ids, vec![50, 40, 20, 10]);
        assert_eq!(hits.current, 2);
        assert_eq!(hits.next, 0);
        assert_eq!(hits.total, 4);

        let mut again = FindHits { ids: vec![50], current: 0, total: 1, next: 40 };
        push_find_page(&mut again, &[(50, 500)], 40, 5, None, 40);
        assert_eq!(again.ids, vec![50]);
        assert_eq!(again.next, 0);

        let mut day = FindHits::default();
        push_find_page(&mut day, &[(9, 300), (8, 250), (7, 150), (6, 50)], 5, 100, Some((100, 260)), 0);
        assert_eq!(day.ids, vec![8, 7]);
        assert_eq!(day.next, 0);
        assert_eq!(day.total, 2);

        let mut newer = FindHits::default();
        push_find_page(&mut newer, &[(9, 500), (8, 400)], 7, 10, Some((100, 200)), 0);
        assert!(newer.ids.is_empty());
        assert_eq!(newer.next, 7);
        assert_eq!(newer.total, 0);

        let mut open = FindHits::default();
        push_find_page(&mut open, &[(50, 150), (40, 120)], 30, 100, Some((100, 200)), 0);
        assert_eq!(open.next, 30);
        assert_eq!(open.total, open.ids.len());

        let mut stuck = FindHits::default();
        push_find_page(&mut stuck, &[(9, 500)], 3, 10, Some((100, 200)), 3);
        assert_eq!(stuck.next, 0);
    }

    #[test]
    fn deleted_source_leaves_a_neighbor_or_nothing() {
        let mut hits = FindHits { ids: vec![30, 20, 10], current: 1, total: 3, next: 0 };
        assert_eq!(drop_deleted_hits(&mut hits, &[20]), DeletedFind::Moved(10));
        assert_eq!(hits.ids, vec![30, 10]);
        assert_eq!(hits.current, 1);
        assert_eq!(hits.total, 2);

        let mut hits = FindHits { ids: vec![30, 20, 10], current: 0, total: 3, next: 0 };
        assert_eq!(drop_deleted_hits(&mut hits, &[30]), DeletedFind::Moved(20));
        assert_eq!(hits.current, 0);

        // Partial page: three ids loaded, two still unseen, so deleting one leaves total 4.
        let mut hits = FindHits { ids: vec![30, 20, 10], current: 2, total: 5, next: 5 };
        assert_eq!(drop_deleted_hits(&mut hits, &[10]), DeletedFind::Moved(20));
        assert_eq!(hits.ids, vec![30, 20]);
        assert_eq!(hits.total, 4);

        let mut hits = FindHits { ids: vec![30, 20, 10], current: 1, total: 3, next: 0 };
        assert_eq!(drop_deleted_hits(&mut hits, &[30]), DeletedFind::Kept);
        assert_eq!(hits.ids, vec![20, 10]);
        assert_eq!(hits.current, 0);

        let mut hits = FindHits { ids: vec![20], current: 0, total: 1, next: 0 };
        assert_eq!(drop_deleted_hits(&mut hits, &[20]), DeletedFind::Empty);
        assert!(hits.ids.is_empty());
        assert_eq!(drop_deleted_hits(&mut hits, &[99]), DeletedFind::Unchanged);
    }

    #[test]
    fn date_jump_runs_without_a_query_and_filters_shape_the_request() {
        assert!(!searching("", None, ContentFilter::Any));
        assert!(searching("", None, ContentFilter::Photo));
        assert!(searching("a", None, ContentFilter::Any));
        assert!(searching("", Some(FindSender::User(1)), ContentFilter::Any));
        assert_eq!(find_status(false, false, false, false, true, 0, 0), FindStatus::Idle);
        assert_eq!(find_status(false, false, false, true, true, 0, 0), FindStatus::NoMessages);
        assert_eq!(find_status(false, false, true, true, true, 0, 0), FindStatus::NoMatches);

        let jump = message_by_date(-5, 1_700_000_000);
        assert_eq!(jump["@type"], "getChatMessageByDate");
        assert_eq!(jump["date"], 1_700_000_000);
        assert!(jump["query"].is_null());
        assert!(jump["topic_id"].is_null());
        assert!(jump["min_date"].is_null());
        assert!(date_missing(404));
        assert!(!date_missing(500));
        assert_eq!(message_on_day(8, 20, 10, 30), DayHit::Found(8));
        assert_eq!(message_on_day(8, 5, 10, 30), DayHit::None);
        assert_eq!(message_on_day(0, 20, 10, 30), DayHit::None);
        assert_eq!(newest_on_day(&[(4, 100), (9, 150), (3, 400)], 100, 200), DayHit::Found(9));
        assert_eq!(newest_on_day(&[(4, 50)], 100, 200), DayHit::None);
        let topic_page = topic_day_page(-5, 3, 80);
        assert_eq!(topic_page["@type"], "getForumTopicHistory");
        assert_eq!(topic_page["forum_topic_id"], 3);
        assert_eq!(topic_page["from_message_id"], 80);
        assert!(topic_page["query"].is_null());

        let plain = filtered_search(7, None, "hello", None, ContentFilter::Any, 0);
        assert!(plain["filter"].is_null());
        assert!(plain["sender_id"].is_null());
        assert_eq!(plain["query"], "hello");
        let scoped = filtered_search(-7, Some(42), "hello", Some(FindSender::Chat(-9)), ContentFilter::Voice, 99);
        assert_eq!(scoped["sender_id"]["@type"], "messageSenderChat");
        assert_eq!(scoped["sender_id"]["chat_id"], -9);
        assert_eq!(scoped["filter"]["@type"], "searchMessagesFilterVoiceNote");
        assert_eq!(scoped["topic_id"], logic::thread_topic(0, 42));
        assert_eq!(scoped["from_message_id"], 99);
        assert!(scoped["min_date"].is_null());
    }
}
