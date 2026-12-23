//! One privacy setting in detail: who it applies to, the people and groups
//! that are always or never allowed, and Last Seen's read-time option.

use crate::theme::px;
use gpui::{AnyElement, Context, Entity, Focusable, SharedString, Subscription, Window, div, prelude::*};
use serde_json::{Value, json};

use super::{
    Fetch, Page,
    model::{self, Base},
    security::person,
    view::{Pill, pill, row, section, status_row, switch, titled},
};
use crate::{
    input::{InputEvent, TextInput},
    store::{ChatKind, ListKey, Sender, Store},
    theme,
    ui::{Hotline, widgets::*},
};

// ---------------------------------------------------------------------------
// Pure logic
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum List {
    Allow,
    Never,
}

impl List {
    pub const ALL: [List; 2] = [List::Allow, List::Never];

    fn other(self) -> List {
        match self {
            List::Allow => List::Never,
            List::Never => List::Allow,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            List::Allow => "Always allow",
            List::Never => "Never allow",
        }
    }

    fn kind(self, chats: bool) -> &'static str {
        match (self, chats) {
            (List::Allow, false) => "userPrivacySettingRuleAllowUsers",
            (List::Allow, true) => "userPrivacySettingRuleAllowChatMembers",
            (List::Never, false) => "userPrivacySettingRuleRestrictUsers",
            (List::Never, true) => "userPrivacySettingRuleRestrictChatMembers",
        }
    }
}

/// The list a rule feeds and whether it names groups rather than people.
fn slot(rule: &Value) -> Option<(List, bool)> {
    Some(match rule["@type"].as_str()? {
        "userPrivacySettingRuleAllowUsers" => (List::Allow, false),
        "userPrivacySettingRuleAllowChatMembers" => (List::Allow, true),
        "userPrivacySettingRuleRestrictUsers" => (List::Never, false),
        "userPrivacySettingRuleRestrictChatMembers" => (List::Never, true),
        _ => return None,
    })
}

fn key(chats: bool) -> &'static str {
    if chats { "chat_ids" } else { "user_ids" }
}

/// People first, then groups, in rule order and each once.
pub fn members(rules: &[Value], list: List) -> Vec<Sender> {
    let mut out = Vec::new();
    for chats in [false, true] {
        for rule in rules.iter().filter(|rule| slot(rule) == Some((list, chats))) {
            for id in rule[key(chats)].as_array().into_iter().flatten().filter_map(Value::as_i64) {
                let member = if chats { Sender::Chat(id) } else { Sender::User(id) };
                if !out.contains(&member) {
                    out.push(member);
                }
            }
        }
    }
    out
}

/// Rewrite one list. Its first people rule and first group rule keep their
/// places; the audience, the other list and everything this app doesn't edit
/// (Premium users, bots, rules from newer apps) stay as they were.
pub fn with_members(rules: &[Value], list: List, members: &[Sender]) -> Vec<Value> {
    let wanted = |chats: bool| -> Vec<i64> {
        members
            .iter()
            .filter_map(|member| match *member {
                Sender::User(id) if !chats => Some(id),
                Sender::Chat(id) if chats => Some(id),
                _ => None,
            })
            .collect()
    };
    let mut placed = [false; 2];
    let mut out = Vec::new();
    for rule in rules {
        match slot(rule) {
            Some((found, chats)) if found == list => {
                let ids = wanted(chats);
                if !std::mem::replace(&mut placed[chats as usize], true) && !ids.is_empty() {
                    let mut rule = rule.clone();
                    rule[key(chats)] = json!(ids);
                    out.push(rule);
                }
            }
            _ => out.push(rule.clone()),
        }
    }
    // New exceptions go ahead of the audience rule, which would otherwise decide first.
    let mut at = out.iter().position(model::is_base_rule).unwrap_or(out.len());
    for chats in [false, true] {
        let ids = wanted(chats);
        if !placed[chats as usize] && !ids.is_empty() {
            let mut rule = json!({"@type": list.kind(chats)});
            rule[key(chats)] = json!(ids);
            out.insert(at, rule);
            at += 1;
        }
    }
    out
}

/// Put `member` on `list`, taking it off the other one, or take it off.
pub fn with_member(rules: &[Value], list: List, member: Sender, on: bool) -> Vec<Value> {
    let mut out = rules.to_vec();
    let other = members(&out, list.other());
    if on && other.contains(&member) {
        let rest: Vec<Sender> = other.into_iter().filter(|m| *m != member).collect();
        out = with_members(&out, list.other(), &rest);
    }
    let mine = members(&out, list);
    if mine.contains(&member) != on {
        let mut next: Vec<Sender> = mine.into_iter().filter(|m| *m != member).collect();
        if on {
            next.push(member);
        }
        out = with_members(&out, list, &next);
    }
    out
}

/// Rules shown but not edited here, described for the reader.
pub fn kept_rules(rules: &[Value]) -> Vec<&'static str> {
    rules
        .iter()
        .filter(|rule| !model::is_base_rule(rule) && slot(rule).is_none())
        .map(|rule| match rule["@type"].as_str().unwrap_or("") {
            "userPrivacySettingRuleAllowPremiumUsers" => "Telegram Premium users are allowed",
            "userPrivacySettingRuleAllowBots" => "Bots are allowed",
            "userPrivacySettingRuleRestrictBots" => "Bots are not allowed",
            "userPrivacySettingRuleRestrictContacts" => "Contacts are not allowed",
            _ => "A rule from a newer Telegram app",
        })
        .collect()
}

/// Only Last Seen carries the read-time option.
pub fn has_read_time(ix: usize) -> bool {
    model::PRIVACY.get(ix).is_some_and(|(setting, _)| *setting == "userPrivacySettingShowStatus")
}

/// Telegram offers to hide read times once last seen is hidden from someone,
/// and keeps the switch reachable while read times are hidden.
pub fn read_time_offered(rules: &[Value], show_read_date: bool) -> bool {
    !show_read_date || model::base_of(rules) != Base::Everybody || !members(rules, List::Never).is_empty()
}

pub fn parse_read_date(v: &Value) -> bool {
    v["show_read_date"].as_bool().unwrap_or(true)
}

pub fn read_date_request(show: bool) -> Value {
    json!({
        "@type": "setReadDatePrivacySettings",
        "settings": {"@type": "readDatePrivacySettings", "show_read_date": show},
    })
}

/// Who a chat stands for in an exception: its person, or a group's members.
fn candidate(store: &Store, chat_id: i64) -> Option<Sender> {
    let member = match store.chats.get(&chat_id)?.kind {
        ChatKind::Private { user_id } | ChatKind::Secret { user_id } => Sender::User(user_id),
        ChatKind::BasicGroup { .. } | ChatKind::Supergroup { .. } => Sender::Chat(chat_id),
        ChatKind::Channel { .. } => return None,
    };
    let usable = match member {
        Sender::User(id) => id != store.me && !store.users.get(&id).is_some_and(|u| u.is_deleted),
        Sender::Chat(_) => true,
    };
    usable.then_some(member)
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

pub(super) struct State {
    /// The setting on the detail page, an index into `model::PRIVACY`.
    ix: usize,
    picking: Option<List>,
    search: Entity<TextInput>,
    results: Vec<Sender>,
    search_seq: u64,
    read_date: Fetch<bool>,
    read_saving: bool,
    /// Fresh id while the read-time switch should slide.
    read_slide: Option<u64>,
    slide_seq: u64,
    _subscriptions: Vec<Subscription>,
}

impl State {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Hotline>) -> Self {
        let search = cx.new(|cx| TextInput::new(cx, "Search people and groups"));
        let subscriptions = vec![cx.subscribe_in(&search, window, |this, _, event, window, cx| match event {
            InputEvent::Changed => this.search_privacy_candidates(cx),
            InputEvent::Submit => this.add_first_candidate(cx),
            InputEvent::Escape => this.dismiss(window, cx),
            InputEvent::UpWhenEmpty => {}
        })];
        State {
            ix: 0,
            picking: None,
            search,
            results: Vec::new(),
            search_seq: 0,
            read_date: Fetch::default(),
            read_saving: false,
            read_slide: None,
            slide_seq: 0,
            _subscriptions: subscriptions,
        }
    }

    pub(super) fn reset(&mut self) {
        self.picking = None;
        self.results.clear();
        self.search_seq += 1;
        self.read_date = Fetch::default();
        self.read_saving = false;
        self.read_slide = None;
    }
}

// ---------------------------------------------------------------------------
// Actions
// ---------------------------------------------------------------------------

impl Hotline {
    pub(super) fn open_privacy_rule(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix >= model::PRIVACY.len() {
            return;
        }
        self.close_privacy_picker(cx);
        self.settings.privacy_edit.ix = ix;
        self.settings.privacy_edit.read_slide = None;
        self.select_settings_page(Page::PrivacyRule, cx);
    }

    pub(super) fn load_privacy_rule(&mut self, cx: &mut Context<Self>) {
        let ix = self.settings.privacy_edit.ix;
        self.load_privacy(ix, cx);
        if has_read_time(ix) {
            self.load_read_date(cx);
        }
    }

    fn load_read_date(&mut self, cx: &mut Context<Self>) {
        if self.settings.privacy_edit.read_saving {
            return;
        }
        self.settings.privacy_edit.read_date.begin();
        self.settings_request(json!({"@type": "getReadDatePrivacySettings"}), cx, |this, result, _| {
            let edit = &mut this.settings.privacy_edit;
            // A change made meanwhile is newer than this answer.
            if edit.read_saving {
                edit.read_date.loading = false;
                return;
            }
            edit.read_date.finish(result.map(|v| parse_read_date(&v)));
        });
    }

    fn set_read_time_hidden(&mut self, hide: bool, cx: &mut Context<Self>) {
        let edit = &mut self.settings.privacy_edit;
        let Some(before) = edit.read_date.data else { return };
        if edit.read_saving || before == !hide {
            return;
        }
        edit.read_saving = true;
        edit.read_date.data = Some(!hide);
        edit.slide_seq += 1;
        edit.read_slide = Some(edit.slide_seq);
        cx.notify();
        self.settings_request(read_date_request(!hide), cx, move |this, result, cx| {
            let edit = &mut this.settings.privacy_edit;
            edit.read_saving = false;
            if let Err(error) = result {
                edit.read_date.data = Some(before);
                edit.read_slide = None;
                this.show_notice(model::friendly_error(&error), cx);
            }
        });
    }

    fn set_exception(&mut self, list: List, member: Sender, on: bool, cx: &mut Context<Self>) {
        let ix = self.settings.privacy_edit.ix;
        let Some(before) = self.settings.privacy.get(ix).and_then(|row| row.rules.data.as_deref()) else { return };
        let after = with_member(before, list, member, on);
        if after != before {
            self.save_privacy_rules(ix, after, cx);
        }
    }

    fn toggle_privacy_picker(&mut self, list: List, window: &mut Window, cx: &mut Context<Self>) {
        let edit = &mut self.settings.privacy_edit;
        let open = edit.picking != Some(list);
        edit.search_seq += 1;
        edit.results.clear();
        edit.picking = open.then_some(list);
        edit.search.update(cx, |input, cx| input.clear(cx));
        if open {
            window.focus(&edit.search.focus_handle(cx), cx);
        }
        cx.notify();
    }

    /// Close the people picker, if open. Returns whether it was.
    pub(super) fn close_privacy_picker(&mut self, cx: &mut Context<Self>) -> bool {
        let edit = &mut self.settings.privacy_edit;
        if edit.picking.take().is_none() {
            return false;
        }
        edit.search_seq += 1;
        edit.results.clear();
        edit.search.update(cx, |input, cx| input.clear(cx));
        cx.notify();
        true
    }

    /// People and groups matching the search field, from contacts and chats.
    fn search_privacy_candidates(&mut self, cx: &mut Context<Self>) {
        let edit = &mut self.settings.privacy_edit;
        let query = edit.search.read(cx).text().trim().to_string();
        edit.search_seq += 1;
        let seq = edit.search_seq;
        edit.results.clear();
        cx.notify();
        if query.is_empty() || edit.picking.is_none() {
            return;
        }
        for request in [
            json!({"@type": "searchContacts", "query": query, "limit": 20}),
            json!({"@type": "searchChats", "query": query, "limit": 20}),
        ] {
            self.settings_request(request, cx, move |this, result, _| {
                let Ok(found) = result else { return };
                if this.settings.privacy_edit.search_seq != seq {
                    return;
                }
                let ids = |key: &str| found[key].as_array().into_iter().flatten().filter_map(Value::as_i64).collect::<Vec<_>>();
                let me = this.store.me;
                let mut found: Vec<Sender> = ids("user_ids").into_iter().filter(|id| *id != me).map(Sender::User).collect();
                found.extend(ids("chat_ids").into_iter().filter_map(|chat| candidate(&this.store, chat)));
                let results = &mut this.settings.privacy_edit.results;
                for member in found {
                    if !results.contains(&member) {
                        results.push(member);
                    }
                }
            });
        }
    }

    /// Return in the search field adds the top match.
    fn add_first_candidate(&mut self, cx: &mut Context<Self>) {
        let edit = &self.settings.privacy_edit;
        let (Some(list), Some(&member)) = (edit.picking, edit.results.first()) else { return };
        self.set_exception(list, member, true, cx);
    }

    /// Recent people and groups, offered before anything is typed.
    fn privacy_suggestions(&mut self) -> Vec<Sender> {
        let ids = self.store.chat_list(ListKey::Main).to_vec();
        let mut out = Vec::new();
        for member in ids.into_iter().filter_map(|id| candidate(&self.store, id)) {
            if !out.contains(&member) {
                out.push(member);
            }
            if out.len() == 8 {
                break;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// View
// ---------------------------------------------------------------------------

impl Hotline {
    pub(super) fn privacy_rule_title(&self) -> &'static str {
        model::PRIVACY.get(self.settings.privacy_edit.ix).map_or("Privacy", |(_, label)| *label)
    }

    pub(super) fn privacy_rule_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let ix = self.settings.privacy_edit.ix;
        let Some(&(_, label)) = model::PRIVACY.get(ix) else { return Vec::new() };
        let picking = self.settings.privacy_edit.picking;
        let query = self.settings.privacy_edit.search.read(cx).text().trim().to_string();
        let candidates =
            if picking.is_some() && query.is_empty() { self.privacy_suggestions() } else { self.settings.privacy_edit.results.clone() };

        let state = &self.settings.privacy[ix];
        let Some(rules) = state.rules.data.clone() else {
            let retry = cx.listener(move |this, _, _, cx| this.load_privacy(ix, cx));
            let status = status_row(("privacy-rule-retry", ix), state.rules.loading, state.rules.error.clone(), retry)
                .unwrap_or_else(|| row().into_any_element());
            return vec![section(Some(label), vec![status], None)];
        };
        // Edits wait for fresh rules: never while saving, refetching or after a failed refresh.
        let locked = !state.editable();
        let refresh = status_row(
            ("privacy-rule-refresh", ix),
            state.rules.loading,
            state.rules.error.clone().map(|error| format!("Couldn't refresh this setting. {error}").into()),
            cx.listener(move |this, _, _, cx| this.load_privacy(ix, cx)),
        )
        .filter(|_| state.rules.error.is_some());
        let base = model::base_of(&rules);
        let hover = |s: gpui::StyleRefinement| s.bg(theme::overlay(0.03));

        let audience = Base::ALL
            .into_iter()
            .enumerate()
            .map(|(n, option)| {
                row()
                    .id(("privacy-base", n))
                    .child(titled(option.label(), None))
                    .when(option == base, |row| row.child(icon(ic::CHECK, 18., theme::accent())))
                    .map(|row| {
                        if locked {
                            row.opacity(0.5)
                        } else if option != base {
                            tab_button(row)
                                .cursor_pointer()
                                .hover(hover)
                                .on_click(cx.listener(move |this, _, _, cx| this.set_privacy(ix, option, cx)))
                        } else {
                            row
                        }
                    })
                    .into_any_element()
            })
            .collect::<Vec<_>>();
        let mut out = vec![section(
            Some(label),
            refresh.into_iter().chain(audience).collect(),
            Some("The lists below make exceptions for particular people and for members of groups.".into()),
        )];

        if has_read_time(ix) {
            let edit = &self.settings.privacy_edit;
            match edit.read_date.data {
                Some(show) if read_time_offered(&rules, show) => {
                    let busy = edit.read_saving;
                    let toggle = row()
                        .id("hide-read-time")
                        .child(titled("Hide read time", None))
                        .child(switch(!show, edit.read_slide))
                        .map(|row| {
                            if busy {
                                row.opacity(0.5)
                            } else {
                                tab_button(row).cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.set_read_time_hidden(show, cx)))
                            }
                        })
                        .into_any_element();
                    out.push(section(
                        Some("Read time"),
                        vec![toggle],
                        Some("People who can't see your last seen won't see when you read their messages either. In return you won't see theirs, unless you have Telegram Premium.".into()),
                    ));
                }
                Some(_) => {}
                None => {
                    let retry = cx.listener(|this, _, _, cx| this.load_read_date(cx));
                    if let Some(status) = status_row("read-time-retry", edit.read_date.loading, edit.read_date.error.clone(), retry)
                        .filter(|_| edit.read_date.error.is_some())
                    {
                        out.push(section(Some("Read time"), vec![status], None));
                    }
                }
            }
        }

        for list in List::ALL {
            let mine = members(&rules, list);
            let mut rows: Vec<AnyElement> = Vec::new();
            for (n, member) in mine.iter().copied().enumerate() {
                let (picture, name, detail) = person(&self.store, member);
                let detail = detail.or_else(|| matches!(member, Sender::Chat(_)).then(|| "Group members".into()));
                rows.push(
                    row()
                        .py(px(9.))
                        .child(picture)
                        .child(titled(name, detail))
                        .child(pill(
                            ("privacy-remove", list as usize * 100_000 + n),
                            "Remove",
                            Pill::Neutral,
                            !locked,
                            cx.listener(move |this, _, _, cx| this.set_exception(list, member, false, cx)),
                        ))
                        .into_any_element(),
                );
            }
            let open = picking == Some(list);
            rows.push(
                row()
                    .id(("privacy-add", list as usize))
                    .map(tab_button)
                    .cursor_pointer()
                    .hover(hover)
                    .child(icon(if open { ic::CLOSE } else { ic::USER_ADD }, 18., theme::accent()))
                    .child(div().flex_1().text_color(theme::accent()).child(if open { "Done" } else { "Add people or groups" }))
                    .on_click(cx.listener(move |this, _, window, cx| this.toggle_privacy_picker(list, window, cx)))
                    .into_any_element(),
            );
            if open {
                let edit = &self.settings.privacy_edit;
                rows.push(
                    row()
                        .child(icon(ic::SEARCH, 15., theme::text_faint()))
                        .child(div().flex_1().min_w_0().child(edit.search.clone()))
                        .into_any_element(),
                );
                for (n, member) in candidates.iter().copied().enumerate() {
                    let (picture, name, detail) = person(&self.store, member);
                    let detail = detail.or_else(|| matches!(member, Sender::Chat(_)).then(|| "Group members".into()));
                    let added = mine.contains(&member);
                    let moving = !added && members(&rules, list.other()).contains(&member);
                    let detail: Option<SharedString> =
                        if moving { Some(format!("Listed under {}", list.other().label()).into()) } else { detail };
                    rows.push(
                        row()
                            .py(px(9.))
                            .child(picture)
                            .child(titled(name, detail))
                            .child(pill(
                                ("privacy-pick", list as usize * 100_000 + n),
                                if added { "Added" } else if moving { "Move here" } else { "Add" },
                                Pill::Accent,
                                !added && !locked,
                                cx.listener(move |this, _, _, cx| this.set_exception(list, member, true, cx)),
                            ))
                            .into_any_element(),
                    );
                }
                if !query.is_empty() && candidates.is_empty() {
                    rows.push(row().text_size(px(13.)).text_color(theme::text_faint()).child("No people or groups found").into_any_element());
                }
            }
            let note = match (list, base) {
                (List::Allow, Base::Everybody) => "Everybody is allowed already, so this list has no effect while that is the setting.",
                (List::Never, Base::Nobody) => "Nobody is allowed already, so this list has no effect while that is the setting.",
                (List::Allow, _) => "These people and group members are allowed whatever the setting above says.",
                (List::Never, _) => "These people and group members are never allowed, whatever the setting above says.",
            };
            out.push(section(Some(list.label()), rows, Some(note.into())));
        }

        let kept = kept_rules(&rules);
        if !kept.is_empty() {
            out.push(section(
                Some("Set in another app"),
                kept.into_iter().map(|text| row().text_color(theme::text_dim()).child(text).into_any_element()).collect(),
                Some("These stay in place when you change this setting here.".into()),
            ));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(rules: &[Value]) -> Vec<&str> {
        rules.iter().map(|r| r["@type"].as_str().unwrap()).collect()
    }

    fn sample() -> Vec<Value> {
        vec![
            json!({"@type": "userPrivacySettingRuleAllowUsers", "user_ids": [2, 3]}),
            json!({"@type": "userPrivacySettingRuleAllowPremiumUsers"}),
            json!({"@type": "userPrivacySettingRuleRestrictChatMembers", "chat_ids": [-100]}),
            json!({"@type": "userPrivacySettingRuleAllowContacts"}),
            json!({"@type": "userPrivacySettingRuleSomethingNew", "flag": true}),
        ]
    }

    #[test]
    fn lists_parse_people_then_groups() {
        let mut rules = sample();
        rules.insert(0, json!({"@type": "userPrivacySettingRuleAllowChatMembers", "chat_ids": [-5]}));
        rules.push(json!({"@type": "userPrivacySettingRuleAllowUsers", "user_ids": [3, 4]}));
        assert_eq!(members(&rules, List::Allow), [Sender::User(2), Sender::User(3), Sender::User(4), Sender::Chat(-5)]);
        assert_eq!(members(&rules, List::Never), [Sender::Chat(-100)]);
        assert!(members(&[], List::Never).is_empty());
    }

    #[test]
    fn adding_keeps_other_rules_in_place() {
        let rules = sample();
        let added = with_member(&rules, List::Allow, Sender::User(9), true);
        assert_eq!(kinds(&added), kinds(&rules));
        assert_eq!(added[0]["user_ids"], json!([2, 3, 9]));
        assert_eq!(added[4], rules[4]);

        // A list without a rule yet gets one just before the audience rule.
        let never = with_member(&rules, List::Never, Sender::User(7), true);
        assert_eq!(
            kinds(&never),
            [
                "userPrivacySettingRuleAllowUsers",
                "userPrivacySettingRuleAllowPremiumUsers",
                "userPrivacySettingRuleRestrictChatMembers",
                "userPrivacySettingRuleRestrictUsers",
                "userPrivacySettingRuleAllowContacts",
                "userPrivacySettingRuleSomethingNew",
            ]
        );
        assert_eq!(never[3]["user_ids"], json!([7]));
        assert_eq!(members(&never, List::Never), [Sender::User(7), Sender::Chat(-100)]);

        let group = with_member(&[json!({"@type": "userPrivacySettingRuleRestrictAll"})], List::Allow, Sender::Chat(-20), true);
        assert_eq!(group[0], json!({"@type": "userPrivacySettingRuleAllowChatMembers", "chat_ids": [-20]}));
        assert_eq!(model::base_of(&group), Base::Nobody);

        // Already there: nothing changes.
        assert_eq!(with_member(&rules, List::Allow, Sender::User(2), true), rules);
    }

    #[test]
    fn moving_and_removing() {
        let rules = sample();
        let moved = with_member(&rules, List::Never, Sender::User(2), true);
        assert_eq!(members(&moved, List::Allow), [Sender::User(3)]);
        assert_eq!(members(&moved, List::Never), [Sender::User(2), Sender::Chat(-100)]);

        // Emptied lists drop their rule; nothing else moves.
        let removed = with_member(&with_member(&rules, List::Allow, Sender::User(2), false), List::Allow, Sender::User(3), false);
        assert_eq!(
            kinds(&removed),
            [
                "userPrivacySettingRuleAllowPremiumUsers",
                "userPrivacySettingRuleRestrictChatMembers",
                "userPrivacySettingRuleAllowContacts",
                "userPrivacySettingRuleSomethingNew",
            ]
        );
        assert_eq!(with_member(&rules, List::Never, Sender::User(42), false), rules);
    }

    #[test]
    fn audience_changes_keep_edited_exceptions() {
        let edited = with_member(&sample(), List::Never, Sender::User(7), true);
        for base in Base::ALL {
            let changed = model::with_base(&edited, base);
            assert_eq!(model::base_of(&changed), base);
            assert_eq!(members(&changed, List::Allow), members(&edited, List::Allow));
            assert_eq!(members(&changed, List::Never), members(&edited, List::Never));
            assert_eq!(kept_rules(&changed), ["Telegram Premium users are allowed", "A rule from a newer Telegram app"]);
        }
    }

    #[test]
    fn read_time() {
        assert!(has_read_time(0));
        assert!((1..model::PRIVACY.len()).all(|ix| !has_read_time(ix)));
        assert!(!has_read_time(99));
        let everybody = [json!({"@type": "userPrivacySettingRuleAllowAll"})];
        assert!(!read_time_offered(&everybody, true));
        assert!(read_time_offered(&everybody, false));
        assert!(read_time_offered(&with_member(&everybody, List::Never, Sender::User(4), true), true));
        assert!(read_time_offered(&[json!({"@type": "userPrivacySettingRuleAllowContacts"})], true));
        assert!(!parse_read_date(&json!({"@type": "readDatePrivacySettings", "show_read_date": false})));
        assert_eq!(read_date_request(false)["settings"], json!({"@type": "readDatePrivacySettings", "show_read_date": false}));
    }

    /// The offline backend stores what is sent and reads it back.
    #[test]
    fn demo_backend_round_trips() {
        let demo = crate::demo::Demo::new();
        let ask = |request: Value| demo.handle(&request).0;
        let setting = model::PRIVACY[0].0;
        let rules = |ask: &dyn Fn(Value) -> Value| ask(model::privacy_get(setting))["rules"].as_array().cloned().unwrap();

        let before = rules(&ask);
        let after = with_member(&with_member(&before, List::Allow, Sender::Chat(20), true), List::Allow, Sender::User(7), true);
        assert_eq!(ask(model::privacy_set(setting, &after))["@type"], "ok");
        let stored = rules(&ask);
        assert_eq!(members(&stored, List::Allow), [Sender::User(7), Sender::Chat(20)]);
        assert!(members(&stored, List::Never).is_empty());
        assert_eq!(model::base_of(&stored), model::base_of(&before));

        assert!(parse_read_date(&ask(json!({"@type": "getReadDatePrivacySettings"}))));
        assert_eq!(ask(read_date_request(false))["@type"], "ok");
        assert!(!parse_read_date(&ask(json!({"@type": "getReadDatePrivacySettings"}))));
        assert_eq!(ask(json!({"@type": "setReadDatePrivacySettings"}))["@type"], "error");
    }
}
