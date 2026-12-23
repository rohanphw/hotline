//! Drawing for the info panel.

use std::{ops::Range, path::PathBuf, time::Duration};

use crate::theme::px;
use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, Div, ElementId, Entity, FontWeight, ObjectFit, Rgba,
    SharedString, Stateful, Window, div, ease_out_quint, img, prelude::*, uniform_list,
};

use super::{
    Confirm, MemberAction, PREVIEW, Screen, TAG_LIMIT,
    gallery,
    model::{self, Filter, GroupKind, Member, MemberId, Role},
};
use crate::{
    input::TextInput,
    store::{ChatKind, Status},
    theme,
    ui::{Hotline, auth::drag_strip, motion, widgets::*},
    util,
};

const CONTENT_WIDTH: f32 = 520.;
const MEMBER_ROW: f32 = 56.;

// ---------------------------------------------------------------------------
// Building blocks (the same shapes as Settings)
// ---------------------------------------------------------------------------

/// Rounded group of rows, separated by hairlines inset from the left.
fn card(rows: Vec<AnyElement>, inset: f32) -> Div {
    let mut card = div().w_full().rounded(px(14.)).bg(theme::field()).flex().flex_col().overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        if ix > 0 {
            card = card.child(div().h(px(1.)).flex_none().ml(px(inset)).bg(theme::border()));
        }
        card = card.child(row);
    }
    card
}

fn row() -> Div {
    div().w_full().min_h(px(46.)).px(px(16.)).py(px(7.)).gap(px(12.)).flex().items_center()
}

/// A row that reacts to the pointer.
fn clickable(row: Stateful<Div>) -> Stateful<Div> {
    row.cursor_pointer().hover(|s| s.bg(theme::raised())).active(|s| s.bg(theme::row_active()))
}

fn section_label(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .px(px(16.))
        .pb(px(7.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_faint())
        .child(text.to_uppercase())
}

fn footnote(text: impl Into<SharedString>) -> Div {
    div().px(px(16.)).pt(px(8.)).text_size(px(12.)).line_height(px(17.)).text_color(theme::text_faint()).child(text.into())
}

/// A labelled card, optionally with an explanation underneath.
fn section(label: Option<SharedString>, rows: Vec<AnyElement>, inset: f32, note: Option<SharedString>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .children(label.map(section_label))
        .child(card(rows, inset))
        .children(note.map(footnote))
        .into_any_element()
}

/// Title with an optional second line; takes the free width and truncates.
fn titled(title: impl Into<SharedString>, subtitle: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(title.into()))
        .children(subtitle.map(|text| {
            div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).truncate().child(text)
        }))
}

/// Pill switch. `slide` carries a fresh id when the knob should animate into place.
fn switch(on: bool, slide: Option<u64>) -> Div {
    const OFF: f32 = 2.;
    const ON: f32 = 18.;
    let (from, to) = if on { (OFF, ON) } else { (ON, OFF) };
    let knob = div().absolute().top(px(2.)).left(px(to)).size(px(20.)).rounded_full().bg(gpui::white());
    let knob = match slide.filter(|_| !motion::reduced()) {
        Some(seq) => knob
            .with_animation(
                ("info-switch-knob", seq),
                Animation::new(Duration::from_millis(motion::FAST)).with_easing(ease_out_quint()),
                move |knob, t| knob.left(px(from + (to - from) * t)),
            )
            .into_any_element(),
        None => knob.into_any_element(),
    };
    div()
        .w(px(40.))
        .h(px(24.))
        .flex_none()
        .relative()
        .rounded_full()
        .bg(if on { theme::accent() } else { theme::badge_muted() })
        .child(knob)
}

#[derive(Clone, Copy, PartialEq)]
enum Pill {
    Accent,
    Neutral,
    Danger,
    DangerSolid,
}

/// Pill-shaped button. A disabled one is dimmed and ignores clicks.
fn pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Pill,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, fg): (Rgba, Rgba) = match kind {
        Pill::Accent => (theme::accent(), theme::hex(0xffffff)),
        Pill::Neutral => (theme::raised(), theme::text()),
        Pill::Danger => (theme::hexa(0xff5a52, 0.14), theme::danger()),
        Pill::DangerSolid => (theme::danger(), theme::hex(0xffffff)),
    };
    div()
        .id(id)
        .h(px(30.))
        .px(px(14.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|b| {
            if enabled {
                b.cursor_pointer().hover(|s| s.opacity(0.85)).active(|s| s.opacity(0.7)).on_click(on_click)
            } else {
                b.opacity(0.45)
            }
        })
        .child(label.into())
}

/// Quiet line for "Loading…" and failures, with a retry for the latter.
fn status_row(
    id: impl Into<ElementId>,
    loading: bool,
    error: Option<SharedString>,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    let id = id.into();
    if let Some(error) = error {
        return Some(
            row()
                .child(div().flex_1().min_w_0().text_size(px(13.)).line_height(px(18.)).text_color(theme::danger()).child(error))
                .child(pill(id, "Try again", Pill::Neutral, !loading, retry))
                .into_any_element(),
        );
    }
    loading.then(|| {
        let line = row().text_size(px(13.)).text_color(theme::text_faint()).child("Loading…");
        motion::pulse(line, ElementId::NamedChild(std::sync::Arc::new(id), "pulse".into()))
    })
}

fn quiet_row(text: impl Into<SharedString>) -> AnyElement {
    row().text_size(px(13.)).text_color(theme::text_faint()).child(text.into()).into_any_element()
}

/// Round button with a caption, for the row under the header.
fn quick_action(
    id: impl Into<ElementId>,
    glyph: &'static str,
    label: impl Into<SharedString>,
    danger: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let tint: Rgba = if danger { theme::danger() } else { theme::accent() };
    div()
        .id(id)
        .group("quick-action")
        .w(px(72.))
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(6.))
        .cursor_pointer()
        .active(|s| s.opacity(0.7))
        .child(
            div()
                .size(px(44.))
                .rounded_full()
                .bg(theme::field())
                .group_hover("quick-action", |s| s.bg(theme::raised()))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(glyph, 20., tint)),
        )
        .child(
            div()
                .max_w_full()
                .truncate()
                .text_size(px(11.5))
                .line_height(px(15.))
                .text_color(if danger { theme::danger() } else { theme::text_dim() })
                .child(label.into()),
        )
        .on_click(on_click)
}

/// Rounded search field around a text input.
fn search_field(input: &Entity<TextInput>) -> Div {
    div()
        .h(px(36.))
        .px(px(12.))
        .gap(px(8.))
        .flex_1()
        .min_w_0()
        .rounded_full()
        .bg(theme::field())
        .flex()
        .items_center()
        .child(icon(ic::SEARCH, 15., theme::text_faint()))
        .child(div().flex_1().min_w_0().child(input.clone()))
}

/// Small rounded label after a name ("owner", "admin", a custom title).
fn tag_chip(text: SharedString, strong: bool) -> Div {
    div()
        .flex_none()
        .max_w(px(120.))
        .h(px(20.))
        .px(px(8.))
        .rounded_full()
        .flex()
        .items_center()
        .text_size(px(11.5))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .map(|chip| {
            if strong {
                chip.bg(theme::accent_soft()).text_color(theme::accent())
            } else {
                chip.bg(theme::overlay(0.06)).text_color(theme::text_dim())
            }
        })
        .child(div().truncate().child(text))
}

/// "until 4 Mar", or nothing when a restriction has no end.
fn until_text(until: i64) -> String {
    if until <= 0 { String::new() } else { format!(" until {}", util::day_label(until)) }
}

fn role_line(role: &Role, kind: GroupKind) -> (&'static str, String) {
    match role {
        Role::Creator { .. } => (ic::CROWN, "Owner".into()),
        Role::Admin { .. } => (ic::SHIELD, "Administrator".into()),
        Role::Member if kind == GroupKind::Channel => (ic::USER, "Subscriber".into()),
        Role::Member => (ic::USER, "Member".into()),
        Role::Restricted { until, .. } => (ic::LOCK, format!("Restricted{}", until_text(*until))),
        Role::Banned { until } => (ic::BAN, format!("Removed and banned{}", until_text(*until))),
        Role::Left if kind == GroupKind::Channel => (ic::USER, "Not a subscriber".into()),
        Role::Left => (ic::USER, "Not a member".into()),
    }
}

// ---------------------------------------------------------------------------
// The panel
// ---------------------------------------------------------------------------

impl Hotline {
    /// Contents of the info panel (the shell draws the rounded panel).
    pub(in crate::ui) fn render_info_panel(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(Screen::Gallery(chat_id)) = self.info.screen() {
            if let Some(topic) = self.gallery_topic(chat_id) {
                self.retarget_gallery(topic, cx);
            }
        }
        let Some(screen) = self.info.screen() else {
            return div().size_full().child(drag_strip().h(px(48.))).into_any_element();
        };
        let epoch = self.info.epoch;
        let title = match screen {
            Screen::Chat(id) if self.store.chats.get(&id).is_some_and(|c| c.is_channel()) => "Channel Info",
            Screen::Chat(_) => "Group Info",
            Screen::User { .. } => "Info",
            Screen::Members(id) if self.store.chats.get(&id).is_some_and(|c| c.is_channel()) => "Subscribers",
            Screen::Members(_) => "Members",
            Screen::Add(id) if self.store.chats.get(&id).is_some_and(|c| c.is_channel()) => "Add Subscribers",
            Screen::Add(_) => "Add Members",
            Screen::Promote { .. } => "Admin Rights",
            Screen::Restrict { .. } => "Restrictions",
            Screen::Gallery(_) => "Shared Media",
        };
        let deep = self.info.stack.len() > 1;
        let strip = drag_strip()
            .h(px(48.))
            .px(px(8.))
            .flex()
            .items_center()
            .child(
                icon_button("info-back", if deep { ic::CHEVRON_LEFT } else { ic::CLOSE }, 32.)
                    .occlude()
                    .on_click(cx.listener(|this, _, _, cx| this.info_back(cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .justify_center()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(title)),
            )
            // Balances the button so the title stays centred.
            .child(div().size(px(32.)).flex_none());

        let body = match screen {
            Screen::Members(chat_id) => self.members_screen(chat_id, cx),
            Screen::Gallery(chat_id) => self.gallery_screen(chat_id, cx),
            _ => {
                let mut sections = match screen {
                    Screen::Chat(chat_id) => self.chat_page(chat_id, cx),
                    Screen::User { user_id, .. } => self.user_page(user_id, cx),
                    Screen::Add(chat_id) => self.add_page(chat_id, cx),
                    Screen::Promote { user_id, .. } => self.rights_page(user_id, cx),
                    Screen::Restrict { user_id, .. } => self.restrict_page(user_id, cx),
                    Screen::Members(_) | Screen::Gallery(_) => Vec::new(),
                };
                // Stories kept on the profile, under the header and actions.
                let profile = match screen {
                    Screen::Chat(id) | Screen::User { user_id: id, .. } => id,
                    _ => 0,
                };
                if let Some(row) = self.render_profile_stories(profile, cx) {
                    sections.insert(sections.len().min(2), row);
                }
                let content = div()
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .px(px(14.))
                    .pt(px(4.))
                    .pb(px(36.))
                    .children(sections);
                div()
                    .id(("info-scroll", epoch))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(motion::appear(content, ("info-page", epoch), motion::MEDIUM, 8.))
                    .into_any_element()
            }
        };

        div().size_full().min_w_0().flex().flex_col().child(strip).child(body).into_any_element()
    }

    // -- shared pieces ----------------------------------------------------------

    fn info_header(
        &self,
        picture: Div,
        name: SharedString,
        badges: crate::store::NameBadges,
        subtitle: SharedString,
        lively: bool,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.))
            .pt(px(4.))
            .child(div().pb(px(8.)).child(picture))
            .child(
                div()
                    .max_w_full()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(20.))
                            .line_height(px(26.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .children(name_badges(&self.store, badges, 16.)),
            )
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(if lively { theme::accent() } else { theme::text_dim() })
                    .child(subtitle),
            )
            .into_any_element()
    }

    /// A value with a small caption; clicking copies it.
    fn copy_row(
        &self,
        id: &'static str,
        glyph: &'static str,
        value: SharedString,
        caption: &'static str,
        copied: SharedString,
        what: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        clickable(row().id(id))
            .group("copy-row")
            .items_start()
            .py(px(9.))
            .child(div().pt(px(2.)).child(icon(glyph, 17., theme::text_dim())))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().w_full().line_height(px(20.)).child(value))
                    .child(div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_faint()).child(caption)),
            )
            .child(
                div()
                    .pt(px(2.))
                    .opacity(0.)
                    .group_hover("copy-row", |s| s.opacity(1.))
                    .child(icon(ic::COPY, 15., theme::text_faint())),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.copy_to_clipboard(copied.clone(), what, cx)))
            .into_any_element()
    }

    /// A row that leads to another screen.
    fn nav_row(
        &self,
        id: impl Into<ElementId>,
        glyph: &'static str,
        tint: Rgba,
        title: impl Into<SharedString>,
        value: Option<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        clickable(row().id(id))
            .child(icon(glyph, 18., tint))
            .child(titled(title, None))
            .children(value.map(|value| div().flex_none().text_size(px(13.)).text_color(theme::text_dim()).child(value)))
            .child(icon(ic::CHEVRON_RIGHT, 14., theme::text_faint()))
            .on_click(on_click)
            .into_any_element()
    }

    /// A row with a button for something that happens right here. When
    /// `confirm` is set the button asks for a second click.
    #[allow(clippy::too_many_arguments)]
    fn action_row(
        &self,
        id: &'static str,
        glyph: &'static str,
        title: &'static str,
        subtitle: Option<&'static str>,
        label: &'static str,
        confirm: Option<Confirm>,
        danger: bool,
        busy: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let armed = confirm.is_some() && self.info.confirm == confirm;
        let kind = match (danger, armed) {
            (_, true) => Pill::DangerSolid,
            (true, false) => Pill::Danger,
            (false, false) => Pill::Neutral,
        };
        row()
            .child(icon(glyph, 18., if danger { theme::danger() } else { theme::text_dim() }))
            .child(titled(title, subtitle.map(Into::into)).when(danger, |t| t.text_color(theme::danger())))
            .child(pill(id, if armed { "Confirm" } else { label }, kind, !busy, on_click))
            .into_any_element()
    }

    /// One member: picture, name, what they are up to, and their role.
    fn member_row(&self, id: ElementId, member: &Member, chat_id: i64, in_card: bool, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let base = div()
            .id(id)
            .w_full()
            .h(px(MEMBER_ROW))
            .flex_none()
            .px(px(if in_card { 14. } else { 10. }))
            .gap(px(11.))
            .flex()
            .items_center()
            .when(!in_card, |row| row.rounded(px(12.)));
        let hover: Rgba = if in_card { theme::raised() } else { theme::hover() };
        let role = model::role_tag(member);
        let owner = member.role.is_creator();
        let state = match member.role {
            Role::Restricted { until, .. } => Some(format!("restricted{}", until_text(until))),
            Role::Banned { until } => Some(format!("removed{}", until_text(until))),
            _ => None,
        };

        match member.id {
            MemberId::User(user_id) => {
                let user = store.users.get(&user_id);
                let name: SharedString =
                    user.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Unknown".into());
                let online = user.is_some_and(|u| u.status == Status::Online && !u.is_bot) && state.is_none();
                let line: SharedString = match (state, user) {
                    (Some(state), _) => state.into(),
                    (None, Some(u)) if u.is_bot => "bot".into(),
                    (None, Some(u)) if u.is_deleted => "deleted account".into(),
                    (None, Some(u)) => util::last_seen(u.status).into(),
                    (None, None) => SharedString::default(),
                };
                base.cursor_pointer()
                    .hover(move |s| s.bg(hover))
                    .active(|s| s.bg(theme::row_active()))
                    .child(avatar(store, user.and_then(|u| u.photo), user.map(|u| u.accent).unwrap_or(0), &name, 38.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(name.clone()))
                                    .children(name_badges(store, user.map(|u| u.badges()).unwrap_or_default(), 13.))
                                    .when(user_id == store.me && !name.eq_ignore_ascii_case("you"), |line| {
                                        line.child(div().flex_none().text_size(px(12.)).text_color(theme::text_faint()).child("you"))
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .line_height(px(17.))
                                    .text_color(if online { theme::accent() } else { theme::text_dim() })
                                    .child(line),
                            ),
                    )
                    .children(role.map(|role| tag_chip(role, owner)))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_member(user_id, chat_id, cx)))
                    .into_any_element()
            }
            MemberId::Chat(sender_chat) => {
                // A channel or group that was banned from writing here.
                let chat = store.chats.get(&sender_chat);
                let name: SharedString = chat.map(|c| c.title.clone()).unwrap_or_else(|| "Channel".into());
                let banned = matches!(member.role, Role::Banned { .. });
                let may_unban = banned
                    && self.info.group.as_ref().and_then(|g| g.role.as_ref()).is_some_and(|role| {
                        role.is_creator() || role.rights().has("can_restrict_members")
                    });
                let armed = self.info.confirm == Some(Confirm::Unban(member.id));
                let target = member.id;
                base.child(avatar(store, chat.and_then(|c| c.photo), chat.map(|c| c.accent).unwrap_or(0), &name, 38.))
                    .child(titled(name.clone(), Some(state.unwrap_or_else(|| "channel".into()).into())))
                    .when(may_unban, |row| {
                        row.child(pill(
                            ("unban-listed", sender_chat.unsigned_abs() as usize),
                            if armed { "Confirm" } else { "Unban" },
                            if armed { Pill::DangerSolid } else { Pill::Neutral },
                            true,
                            cx.listener(move |this, _, _, cx| this.unban_listed(target, cx)),
                        ))
                    })
                    .into_any_element()
            }
        }
    }

    /// Small header naming the member an editor is about.
    fn editor_header(&self, user_id: i64, caption: &'static str) -> AnyElement {
        let user = self.store.users.get(&user_id);
        let name: SharedString = user.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Unknown".into());
        card(
            vec![
                row()
                    .py(px(10.))
                    .child(avatar(&self.store, user.and_then(|u| u.photo), user.map(|u| u.accent).unwrap_or(0), &name, 40.))
                    .child(titled(name.clone(), Some(caption.into())).font_weight(FontWeight::MEDIUM))
                    .into_any_element(),
            ],
            16.,
        )
        .into_any_element()
    }

    // -- a group or channel -------------------------------------------------------

    fn chat_page(&mut self, chat_id: i64, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let store = &self.store;
        let Some(chat) = store.chats.get(&chat_id) else {
            return vec![quiet_row("This chat is no longer available.")];
        };
        let info = &self.info;
        let group = info.group.as_ref().filter(|g| g.chat_id == chat_id);
        let channel = chat.is_channel();
        let kind = group.map(|g| g.kind).unwrap_or(if channel { GroupKind::Channel } else { GroupKind::Super });
        let role = group.and_then(|g| g.role.as_ref());
        let defaults = group.map(|g| g.defaults).unwrap_or_default();
        let muted = store.is_muted(chat);

        // Header
        let count = match chat.kind {
            ChatKind::BasicGroup { id } => store.member_counts.get(&id).copied(),
            ChatKind::Supergroup { id } | ChatKind::Channel { id } => store.member_counts.get(&-id).copied(),
            _ => None,
        }
        .unwrap_or(0);
        let online = info.online.get(&chat_id).copied().unwrap_or_else(|| {
            // A basic group's members are all known: count who is around.
            group.filter(|g| g.kind == GroupKind::Basic).map_or(0, |g| {
                g.basic_members
                    .iter()
                    .filter_map(|m| m.id.user())
                    .filter(|id| store.users.get(id).is_some_and(|u| u.status == Status::Online && !u.is_bot))
                    .count() as i32
            })
        });
        let mut subtitle = if count > 0 {
            util::members_label(count, channel)
        } else if channel {
            "channel".to_string()
        } else {
            "group".to_string()
        };
        if online > 1 && !channel {
            subtitle = format!("{subtitle}, {online} online");
        }
        let mut out = vec![self.info_header(
            self.story_ring(chat_id, avatar(store, chat.photo, chat.accent, &chat.title, 92.), 92., cx),
            chat.title.clone(),
            store.chat_badges(chat),
            subtitle.into(),
            false,
        )];

        // Quick actions
        let may_invite = role.is_some_and(|role| model::can_invite(role, defaults));
        let may_edit = role.is_some_and(|role| model::can_edit_info(kind, role, defaults));
        let member_here = role.is_some_and(|role| role.in_chat());
        let leaving = group.is_some_and(|g| g.leaving);
        let leave_armed = info.confirm == Some(Confirm::Leave);
        let mut actions = vec![quick_action(
            "info-mute",
            if muted { ic::MUTE } else { ic::BELL },
            if muted { "Unmute" } else { "Mute" },
            false,
            cx.listener(move |this, _, _, cx| this.toggle_mute(chat_id, cx)),
        )];
        if may_invite {
            actions.push(quick_action(
                "info-add",
                ic::USER_ADD,
                "Add",
                false,
                cx.listener(move |this, _, window, cx| this.open_add(chat_id, window, cx)),
            ));
        }
        if may_edit {
            actions.push(quick_action(
                "info-manage",
                ic::EDIT,
                "Manage",
                false,
                cx.listener(move |this, _, window, cx| this.open_manage(chat_id, window, cx)),
            ));
        }
        if member_here {
            actions.push(
                quick_action(
                    "info-leave",
                    ic::LOGOUT,
                    if leaving {
                        "Leaving…"
                    } else if leave_armed {
                        "Confirm"
                    } else {
                        "Leave"
                    },
                    true,
                    cx.listener(|this, _, _, cx| this.leave_group(cx)),
                )
                .when(leave_armed, |action| action.font_weight(FontWeight::SEMIBOLD)),
            );
        }
        out.push(div().w_full().flex().justify_center().gap(px(8.)).children(actions).into_any_element());

        // Details
        let mut details = Vec::new();
        if let Some(group) = group {
            if !group.description.is_empty() {
                details.push(self.copy_row(
                    "info-description",
                    ic::INFO,
                    group.description.clone(),
                    "description",
                    group.description.clone(),
                    "Description",
                    cx,
                ));
            }
            if !group.username.is_empty() {
                let link: SharedString = format!("t.me/{}", group.username).into();
                details.push(self.copy_row(
                    "info-link",
                    ic::AT,
                    link.clone(),
                    "public link",
                    format!("https://{link}").into(),
                    "Link",
                    cx,
                ));
            }
            if !group.invite_link.is_empty() {
                let shown: SharedString = group.invite_link.trim_start_matches("https://").to_string().into();
                details.push(self.copy_row(
                    "info-invite",
                    ic::LINK,
                    shown,
                    "invite link",
                    group.invite_link.clone(),
                    "Invite link",
                    cx,
                ));
            }
            let retry = cx.listener(move |this, _, _, cx| this.load_group(chat_id, cx));
            if group.error.is_some() || (details.is_empty() && group.loading && !group.loaded) {
                details.extend(status_row("info-group-retry", group.loading, group.error.clone(), retry));
            }
        }
        if !details.is_empty() {
            out.push(section(None, details, 45., None));
        }
        out.push(self.shared_media_row(chat_id, cx));
        // Recent actions for admins, reporting for everyone but the owner.
        out.extend(self.admin_info_section(chat_id, cx));

        // Members
        let Some(group) = group else { return out };
        let is_admin = role.is_some_and(|role| role.is_admin());
        let members = &info.members;
        let previewing = members.filter == Filter::Recent && members.query.is_empty();
        // Subscribers of a channel are the business of its admins only.
        let listed = match kind {
            GroupKind::Channel => is_admin && group.can_get_members && members.error.is_none(),
            _ => true,
        };
        let mut rows = Vec::new();
        if may_invite {
            rows.push(self.nav_row(
                "info-add-row",
                ic::USER_ADD,
                theme::accent(),
                if channel { "Add subscribers" } else { "Add members" },
                None,
                cx.listener(move |this, _, window, cx| this.open_add(chat_id, window, cx)),
            ));
        }
        if listed {
            if is_admin || kind != GroupKind::Channel {
                rows.push(self.nav_row(
                    "info-admins-row",
                    ic::SHIELD,
                    theme::text_dim(),
                    "Administrators",
                    (group.admin_count > 0).then(|| group.admin_count.to_string().into()),
                    cx.listener(move |this, _, window, cx| this.open_members(chat_id, Filter::Admins, window, cx)),
                ));
            }
            let shown = if previewing { members.len().min(PREVIEW) } else { 0 };
            for ix in 0..shown {
                if let Some(member) = members.get(ix) {
                    rows.push(self.member_row(("info-preview", ix).into(), member, chat_id, true, cx));
                }
            }
            if shown == 0 {
                let retry = cx.listener(|this, _, _, cx| this.reload_members(false, cx));
                let waiting = members.loading || group.loading || !previewing;
                match status_row("info-members-retry", waiting, members.error.clone(), retry) {
                    Some(status) => rows.push(status),
                    None => rows.push(quiet_row(if channel { "No subscribers to show." } else { "No members to show." })),
                }
            } else {
                let total = members.total.max(count).max(shown as i32);
                rows.push(self.nav_row(
                    "info-all-members",
                    ic::GROUP,
                    theme::text_dim(),
                    if channel { "All subscribers" } else { "All members" },
                    Some(util::compact_count(total).into()),
                    cx.listener(move |this, _, window, cx| this.open_members(chat_id, Filter::Recent, window, cx)),
                ));
            }
        }
        if !rows.is_empty() {
            out.push(section(Some(if channel { "Subscribers".into() } else { "Members".into() }), rows, 63., None));
        }
        out
    }

    // -- the member list ------------------------------------------------------------

    fn members_screen(&mut self, chat_id: i64, cx: &mut Context<Self>) -> AnyElement {
        let info = &self.info;
        let channel = self.store.chats.get(&chat_id).is_some_and(|c| c.is_channel());
        let group = info.group.as_ref().filter(|g| g.chat_id == chat_id);
        let kind = group.map(|g| g.kind).unwrap_or(GroupKind::Super);
        let filters = match group.and_then(|g| g.role.as_ref()) {
            Some(role) => model::filters(kind, role),
            None => vec![Filter::Recent, Filter::Admins],
        };
        let members = &info.members;
        let active = members.filter;

        let chips = div().w_full().flex().flex_wrap().gap(px(6.)).children(filters.into_iter().enumerate().map(|(ix, filter)| {
            let selected = filter == active;
            div()
                .id(("member-filter", ix))
                .h(px(28.))
                .px(px(12.))
                .rounded_full()
                .flex()
                .items_center()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .whitespace_nowrap()
                .map(|chip| {
                    if selected {
                        chip.bg(theme::accent()).text_color(gpui::white())
                    } else {
                        chip.bg(theme::field())
                            .text_color(theme::text_dim())
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                            .active(|s| s.opacity(0.7))
                            .on_click(cx.listener(move |this, _, _, cx| this.set_member_filter(filter, cx)))
                    }
                })
                .child(filter.label(channel))
        }));

        let count = members.len();
        let list: AnyElement = if count == 0 {
            let text: SharedString = if let Some(error) = &members.error {
                error.clone()
            } else if members.loading || group.is_none_or(|g| g.loading && !g.loaded) {
                "Loading…".into()
            } else if !members.query.is_empty() {
                "Nobody found".into()
            } else {
                match active {
                    Filter::Recent if channel => "No subscribers yet",
                    Filter::Recent => "No members yet",
                    Filter::Admins => "No administrators",
                    Filter::Bots => "No bots here",
                    Filter::Restricted => "Nobody is restricted",
                    Filter::Banned => "Nobody was removed",
                }
                .into()
            };
            let failed = members.error.is_some();
            let waiting = members.loading && !failed;
            let label = div().text_size(px(13.)).text_color(if failed { theme::danger() } else { theme::text_faint() }).child(text);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.))
                .pt(px(48.))
                .px(px(24.))
                .child(if waiting { motion::pulse(label, "members-loading") } else { label.into_any_element() })
                .when(failed, |state| {
                    state.child(pill(
                        "members-retry",
                        "Try again",
                        Pill::Neutral,
                        true,
                        cx.listener(|this, _, _, cx| this.reload_members(false, cx)),
                    ))
                })
                .into_any_element()
        } else {
            uniform_list(
                "info-members",
                count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    // Page in more as the end of the list approaches.
                    if range.end + 15 >= count {
                        let loaded = this.info.members.items.len();
                        this.load_member_page(loaded, cx);
                    }
                    range
                        .filter_map(|ix| {
                            let member = this.info.members.get(ix)?;
                            Some(this.member_row(("member", ix).into(), member, chat_id, false, cx))
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&info.members_scroll)
            .flex_1()
            .w_full()
            .into_any_element()
        };

        let column = div()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .px(px(8.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .px(px(6.))
                    .pt(px(2.))
                    .pb(px(10.))
                    .child(div().flex().child(search_field(&info.member_search)))
                    .child(chips),
            )
            .child(list);
        div()
            .flex_1()
            .min_h_0()
            .pb(px(10.))
            .flex()
            .justify_center()
            .child(motion::appear(column, ("info-page", info.epoch), motion::MEDIUM, 8.))
            .into_any_element()
    }

    // -- a person -------------------------------------------------------------------

    fn user_page(&mut self, user_id: i64, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let store = &self.store;
        let info = &self.info;
        let me = store.me;
        let user = store.users.get(&user_id);
        let Some(profile) = info.profile.as_ref().filter(|p| p.user_id == user_id) else {
            return vec![quiet_row("Loading…")];
        };
        let myself = user_id == me;
        let is_bot = user.is_some_and(|u| u.is_bot);
        let deleted = user.is_some_and(|u| u.is_deleted);
        let name: SharedString = user.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Unknown".into());
        let chat = profile.chat_id.and_then(|id| store.chats.get(&id));
        let chat_id = chat.map(|c| c.id);
        let secret = chat.is_some_and(|c| matches!(c.kind, ChatKind::Secret { .. }));

        // Header
        let online = user.is_some_and(|u| u.status == Status::Online) && !is_bot && !myself;
        let subtitle: SharedString = if deleted {
            "deleted account".into()
        } else if is_bot {
            "bot".into()
        } else if myself {
            "this is you".into()
        } else {
            user.map(|u| util::last_seen(u.status)).unwrap_or_default().into()
        };
        let mut out = vec![self.info_header(
            self.story_ring(user_id, avatar(store, user.and_then(|u| u.photo), user.map(|u| u.accent).unwrap_or(0), &name, 92.), 92., cx),
            name.clone(),
            user.map(|u| u.badges()).unwrap_or_default(),
            subtitle,
            online,
        )];

        // Quick actions
        if !deleted {
            let mut actions = vec![quick_action(
                "info-message",
                ic::COMMENT,
                if myself { "Saved" } else { "Message" },
                false,
                cx.listener(|this, _, window, cx| this.message_profile(window, cx)),
            )];
            if let Some(chat) = chat.filter(|_| !myself) {
                let muted = store.is_muted(chat);
                let id = chat.id;
                actions.push(quick_action(
                    "info-mute",
                    if muted { ic::MUTE } else { ic::BELL },
                    if muted { "Unmute" } else { "Mute" },
                    false,
                    cx.listener(move |this, _, _, cx| this.toggle_mute(id, cx)),
                ));
            }
            if !myself && !is_bot && !secret {
                let label = if self.secret_starting(user_id) { "Starting…" } else { "Secret Chat" };
                actions.push(quick_action(
                    "info-secret-chat",
                    ic::LOCK,
                    label,
                    false,
                    cx.listener(move |this, _, _, cx| this.start_secret_chat(user_id, cx)),
                ));
            }
            out.push(div().w_full().flex().justify_center().gap(px(8.)).children(actions).into_any_element());
        }

        // Details
        let mut details = Vec::new();
        if let Some(user) = user {
            if !user.phone.is_empty() {
                let phone: SharedString = crate::td::format_phone(&user.phone).into();
                details.push(self.copy_row("info-phone", ic::PHONE, phone.clone(), "phone", phone, "Phone number", cx));
            }
            if !user.username.is_empty() {
                let username: SharedString = format!("@{}", user.username).into();
                details.push(self.copy_row("info-username", ic::AT, username.clone(), "username", username, "Username", cx));
            }
        }
        if !profile.bio.is_empty() {
            details.push(self.copy_row(
                "info-bio",
                ic::INFO,
                profile.bio.clone(),
                if is_bot { "about" } else { "bio" },
                profile.bio.clone(),
                if is_bot { "Description" } else { "Bio" },
                cx,
            ));
        }
        if let Some(chat_id) = chat_id.filter(|_| secret) {
            details.extend(self.secret_info_rows(chat_id, cx));
        }
        let retry = cx.listener(|this, _, _, cx| {
            if let Some(Screen::User { user_id, chat, via }) = this.info.screen() {
                this.load_info_profile(user_id, chat, via, cx);
            }
        });
        if profile.error.is_some() || (details.is_empty() && profile.loading) {
            details.extend(status_row("info-profile-retry", profile.loading, profile.error.clone(), retry));
        }
        if !details.is_empty() {
            out.push(section(None, details, 45., None));
        }
        if let Some(id) = chat_id {
            out.push(self.shared_media_row(id, cx));
        }

        // Their place in the group they were opened from
        if let Some(via) = profile.via {
            out.extend(self.membership_section(via, cx));
        }

        // Groups in common
        if !myself && !profile.common.is_empty() {
            let rows = profile
                .common
                .iter()
                .filter_map(|id| store.chats.get(id))
                .take(100)
                .enumerate()
                .map(|(ix, common)| {
                    let id = common.id;
                    let count = match common.kind {
                        ChatKind::BasicGroup { id } => store.member_counts.get(&id).copied(),
                        ChatKind::Supergroup { id } | ChatKind::Channel { id } => store.member_counts.get(&-id).copied(),
                        _ => None,
                    };
                    clickable(row().id(("info-common", ix)))
                        .py(px(8.))
                        .child(avatar(store, common.photo, common.accent, &common.title, 36.))
                        .child(titled(
                            common.title.clone(),
                            count.filter(|n| *n > 0).map(|n| util::members_label(n, common.is_channel()).into()),
                        ))
                        .child(icon(ic::CHEVRON_RIGHT, 14., theme::text_faint()))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_common_group(id, window, cx)))
                        .into_any_element()
                })
                .collect::<Vec<_>>();
            if !rows.is_empty() {
                let label = if rows.len() == 1 { "1 group in common".to_string() } else { format!("{} groups in common", rows.len()) };
                out.push(section(Some(label.into()), rows, 64., None));
            }
        }

        // Contact, block, delete
        if !myself && !deleted {
            let busy = profile.busy;
            let mut rows = Vec::new();
            if !is_bot {
                let contact = info.contacts.contains(&user_id);
                rows.push(if contact {
                    self.action_row(
                        "info-contact",
                        ic::USER_REMOVE,
                        "Delete contact",
                        None,
                        "Delete",
                        Some(Confirm::DeleteContact),
                        false,
                        busy,
                        cx.listener(|this, _, _, cx| this.toggle_contact(cx)),
                    )
                } else {
                    self.action_row(
                        "info-contact",
                        ic::USER_ADD,
                        "Add to contacts",
                        None,
                        "Add",
                        None,
                        false,
                        busy,
                        cx.listener(|this, _, _, cx| this.toggle_contact(cx)),
                    )
                });
            }
            rows.push(if profile.blocked() {
                self.action_row(
                    "info-block",
                    ic::BAN,
                    "Blocked",
                    Some(if is_bot { "This bot can't message you" } else { "They can't message or call you" }),
                    "Unblock",
                    None,
                    false,
                    busy,
                    cx.listener(|this, _, _, cx| this.toggle_blocked(cx)),
                )
            } else {
                self.action_row(
                    "info-block",
                    ic::BAN,
                    if is_bot { "Block bot" } else { "Block" },
                    None,
                    "Block",
                    Some(Confirm::Block),
                    true,
                    busy,
                    cx.listener(|this, _, _, cx| this.toggle_blocked(cx)),
                )
            });
            if chat_id.is_some() {
                rows.push(self.action_row(
                    "info-delete-chat",
                    ic::TRASH,
                    "Delete chat",
                    Some(if secret { "Ends the secret chat and removes it from this Mac" } else { "Removes the conversation from your chat list" }),
                    "Delete",
                    Some(Confirm::DeleteChat),
                    true,
                    busy,
                    cx.listener(|this, _, _, cx| this.delete_profile_chat(cx)),
                ));
            }
            out.push(section(None, rows, 46., None));
        }
        out
    }

    /// What the person is in the group they were opened from, and what the
    /// signed-in user may do about it.
    fn membership_section(&self, via: i64, cx: &mut Context<Self>) -> Option<AnyElement> {
        let info = &self.info;
        let profile = info.profile.as_ref()?;
        let chat = self.store.chats.get(&via)?;
        let channel = chat.is_channel();
        let kind = info.group.as_ref().filter(|g| g.chat_id == via).map(|g| g.kind).unwrap_or(if channel {
            GroupKind::Channel
        } else {
            GroupKind::Super
        });
        let label: SharedString = format!("In {}", chat.title).into();
        let retry = cx.listener(|this, _, _, cx| this.load_membership(cx));

        let Some(member) = profile.membership.as_ref() else {
            let status = status_row("info-membership-retry", profile.membership_loading, profile.membership_error.clone(), retry)?;
            return Some(section(Some(label), vec![status], 46., None));
        };
        let allowed = self.admin_allowed();
        let busy = profile.busy;
        let (glyph, line) = role_line(&member.role, kind);
        let mut rows = vec![
            row()
                .child(icon(glyph, 18., if member.role.is_admin() { theme::accent() } else { theme::text_dim() }))
                .child(titled(line, None))
                .children((!member.tag.is_empty()).then(|| tag_chip(member.tag.clone(), member.role.is_creator())))
                .into_any_element(),
        ];

        if allowed.promote || allowed.edit_admin {
            rows.push(self.nav_row(
                "member-rights",
                ic::SHIELD,
                theme::accent(),
                if allowed.edit_admin { "Edit admin rights" } else { "Make admin" },
                None,
                cx.listener(|this, _, _, cx| this.open_rights(cx)),
            ));
        }
        if allowed.demote {
            rows.push(self.action_row(
                "member-demote",
                ic::MINUS,
                "Dismiss admin",
                Some("They stay in the chat as a member"),
                "Dismiss",
                Some(Confirm::Demote),
                true,
                busy,
                cx.listener(|this, _, _, cx| this.member_action(MemberAction::Demote, cx)),
            ));
        }
        if allowed.restrict {
            rows.push(self.nav_row(
                "member-restrict",
                ic::LOCK,
                theme::text_dim(),
                if matches!(member.role, Role::Restricted { .. }) { "Edit restrictions" } else { "Restrict" },
                None,
                cx.listener(|this, _, _, cx| this.open_restrict(cx)),
            ));
        }
        if allowed.unrestrict {
            rows.push(self.action_row(
                "member-unrestrict",
                ic::KEY,
                "Lift restrictions",
                None,
                "Lift",
                None,
                false,
                busy,
                cx.listener(|this, _, _, cx| this.member_action(MemberAction::Unrestrict, cx)),
            ));
        }
        if allowed.unban {
            rows.push(self.action_row(
                "member-unban",
                ic::KEY,
                "Unban",
                Some("Lets them join again"),
                "Unban",
                None,
                false,
                busy,
                cx.listener(|this, _, _, cx| this.member_action(MemberAction::Unban, cx)),
            ));
        }
        if allowed.remove {
            rows.push(self.action_row(
                "member-remove",
                ic::USER_REMOVE,
                if channel { "Remove from channel" } else { "Remove from group" },
                (kind != GroupKind::Basic).then_some("They can come back with an invite"),
                "Remove",
                Some(Confirm::Remove),
                true,
                busy,
                cx.listener(|this, _, _, cx| this.member_action(MemberAction::Remove, cx)),
            ));
        }
        if allowed.ban {
            rows.push(self.action_row(
                "member-ban",
                ic::BAN,
                "Ban",
                Some("Removes them and keeps them out"),
                "Ban",
                Some(Confirm::Ban),
                true,
                busy,
                cx.listener(|this, _, _, cx| this.member_action(MemberAction::Ban, cx)),
            ));
        }
        if let Some(status) = status_row("info-membership-retry", false, profile.membership_error.clone(), retry) {
            rows.push(status);
        }
        Some(section(Some(label), rows, 46., None))
    }

    // -- administrator rights ---------------------------------------------------------

    fn rights_page(&mut self, user_id: i64, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let info = &self.info;
        let Some(edit) = info.rights_edit.as_ref() else {
            return vec![quiet_row("Nothing to edit.")];
        };
        let kind = info.group.as_ref().map(|g| g.kind).unwrap_or(GroupKind::Super);
        let mut out = vec![self.editor_header(user_id, if edit.was_admin { "Administrator" } else { "New administrator" })];

        if kind == GroupKind::Basic {
            out.push(section(
                None,
                vec![
                    row()
                        .child(icon(ic::SHIELD, 18., theme::accent()))
                        .child(titled("All administrator rights", None))
                        .into_any_element(),
                ],
                46.,
                Some("In a small group every administrator can change the group's info, remove members and delete messages.".into()),
            ));
        } else if edit.offered.is_empty() {
            out.push(section(None, vec![quiet_row("You have no rights to hand out here.")], 16., None));
        } else {
            let rows = edit
                .offered
                .iter()
                .map(|&ix| {
                    let on = edit.chosen.0 & (1 << ix) != 0;
                    let slide = info.toggled.filter(|(which, _)| *which == ix).map(|(_, seq)| seq);
                    row()
                        .id(("right", ix))
                        .cursor_pointer()
                        .child(titled(model::right_label(ix, kind), None))
                        .child(switch(on, slide))
                        .when(edit.busy, |row| row.opacity(0.5))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_right(ix, cx)))
                        .into_any_element()
                })
                .collect();
            let note = (edit.offered.len() < model::offered_rights(kind, &Role::Creator { is_member: true }, false).len())
                .then(|| "You can only hand out rights you hold yourself.".into());
            out.push(section(Some("What can this admin do?".into()), rows, 16., note));
        }

        if edit.can_tag {
            let left = TAG_LIMIT as i64 - info.tag_input.read(cx).text().trim().chars().count() as i64;
            out.push(section(
                Some("Custom title".into()),
                vec![
                    row()
                        .child(div().flex_1().min_w_0().child(info.tag_input.clone()))
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(if left < 0 { theme::danger() } else { theme::text_faint() })
                                .child(left.to_string()),
                        )
                        .into_any_element(),
                ],
                16.,
                Some("Shown next to their name in place of \u{201c}admin\u{201d}.".into()),
            ));
        }

        let label = if edit.busy {
            "Saving…"
        } else if edit.was_admin {
            "Save"
        } else {
            "Make admin"
        };
        out.push(self.save_bar(
            "rights-save",
            label,
            edit.error.clone(),
            !edit.busy,
            cx.listener(|this, _, _, cx| this.save_rights(cx)),
        ));
        out
    }

    /// Error text on the left, the accent button on the right.
    fn save_bar(
        &self,
        id: &'static str,
        label: &'static str,
        error: Option<SharedString>,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(16.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme::danger())
                    .children(error),
            )
            .child(pill(id, label, Pill::Accent, enabled, on_click).h(px(34.)).px(px(22.)))
            .into_any_element()
    }

    // -- restrictions -------------------------------------------------------------------

    fn restrict_page(&mut self, user_id: i64, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let info = &self.info;
        let Some(edit) = info.restrict_edit.as_ref() else {
            return vec![quiet_row("Nothing to edit.")];
        };
        let mut out = vec![self.editor_header(user_id, if edit.was_restricted { "Restricted member" } else { "Member" })];

        let rows = model::PERMS
            .iter()
            .enumerate()
            .map(|(ix, (_, label))| {
                let on = edit.perms.0 & (1 << ix) != 0;
                let slide = info.toggled.filter(|(which, _)| *which == ix).map(|(_, seq)| seq);
                row()
                    .id(("permission", ix))
                    .cursor_pointer()
                    .child(titled(*label, None))
                    .child(switch(on, slide))
                    .when(edit.busy, |row| row.opacity(0.5))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_permission(ix, cx)))
                    .into_any_element()
            })
            .collect();
        out.push(section(
            Some("What can this member do?".into()),
            rows,
            16.,
            Some("Nobody gets more than the group allows its members in general.".into()),
        ));

        let presets = div().w_full().flex().flex_wrap().gap(px(6.)).children(model::UNTIL.iter().enumerate().map(
            |(ix, (label, _))| {
                let selected = edit.until == ix;
                div()
                    .id(("restrict-until", ix))
                    .h(px(30.))
                    .px(px(13.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .map(|chip| {
                        if selected {
                            chip.bg(theme::accent()).text_color(gpui::white())
                        } else {
                            chip.bg(theme::field())
                                .text_color(theme::text_dim())
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::raised()).text_color(theme::text()))
                                .active(|s| s.opacity(0.7))
                                .on_click(cx.listener(move |this, _, _, cx| this.set_restrict_until(ix, cx)))
                        }
                    })
                    .child(*label)
            },
        ));
        out.push(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(section_label("For how long"))
                .child(presets)
                .into_any_element(),
        );

        let label = if edit.busy {
            "Saving…"
        } else if edit.was_restricted {
            "Save"
        } else {
            "Restrict"
        };
        out.push(self.save_bar(
            "restrict-save",
            label,
            edit.error.clone(),
            !edit.busy,
            cx.listener(|this, _, _, cx| this.save_restrict(cx)),
        ));
        out
    }

    // -- adding people ----------------------------------------------------------------------

    fn add_page(&mut self, chat_id: i64, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let store = &self.store;
        let picker = &self.info.picker;
        let channel = store.chats.get(&chat_id).is_some_and(|c| c.is_channel());
        let picked = picker.selected.len();
        let label: SharedString = if picker.busy {
            "Adding…".into()
        } else if picked == 0 {
            "Add".into()
        } else {
            format!("Add {picked}").into()
        };

        let bar = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(search_field(&self.info.picker_search))
            .child(
                pill("add-submit", label, Pill::Accent, picked > 0 && !picker.busy, cx.listener(|this, _, _, cx| this.add_selected(cx)))
                    .h(px(36.))
                    .px(px(18.)),
            )
            .into_any_element();
        let mut out = vec![bar];

        if let Some(error) = picker.error.clone() {
            out.push(
                div()
                    .w_full()
                    .px(px(16.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme::danger())
                    .child(error)
                    .into_any_element(),
            );
        }

        // People already picked stay visible when a search hides them.
        let candidates = self.picker_candidates();
        let mut listed: Vec<i64> = picker.selected.iter().copied().filter(|id| !candidates.contains(id)).collect();
        listed.extend(candidates);

        let rows: Vec<AnyElement> = listed
            .into_iter()
            .filter_map(|user_id| Some((user_id, store.users.get(&user_id)?)))
            .enumerate()
            .map(|(ix, (user_id, user))| {
                let chosen = picker.selected.contains(&user_id);
                let line: SharedString = if user.is_bot { "bot".into() } else { util::last_seen(user.status).into() };
                clickable(row().id(("add-candidate", ix)))
                    .py(px(8.))
                    .child(avatar(store, user.photo, user.accent, &user.name, 36.))
                    .child(titled(user.name.clone(), Some(line)))
                    .child(
                        div()
                            .size(px(22.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|mark| {
                                if chosen {
                                    mark.bg(theme::accent()).child(icon(ic::CHECK, 13., gpui::white()))
                                } else {
                                    mark.border_1().border_color(theme::badge_muted())
                                }
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_picked(user_id, cx)))
                    .into_any_element()
            })
            .collect();

        if rows.is_empty() {
            let text = if picker.loading {
                "Loading…"
            } else if picker.results.is_some() {
                "Nobody found"
            } else {
                "You have no contacts yet. Search for someone you have talked to."
            };
            out.push(section(None, vec![quiet_row(text)], 16., None));
        } else {
            let label = if picker.results.is_some() { "People" } else { "Contacts" };
            let note = if channel {
                "People whose privacy settings don't allow it can't be added; send them the channel's link instead."
            } else {
                "People whose privacy settings don't allow it can't be added; send them an invite link instead."
            };
            out.push(section(Some(label.into()), rows, 64., Some(note.into())));
        }
        out
    }

    fn shared_media_row(&self, chat_id: i64, cx: &mut Context<Self>) -> AnyElement {
        section(
            None,
            vec![self.nav_row(
                "info-media",
                ic::IMAGE,
                theme::accent(),
                "Shared media",
                None,
                cx.listener(move |this, _, _, cx| this.open_shared_media(chat_id, cx)),
            )],
            46.,
            None,
        )
    }

    fn gallery_screen(&mut self, chat_id: i64, cx: &mut Context<Self>) -> AnyElement {
        let snapshot = self.info.gallery.as_ref().filter(|session| session.chat_id == chat_id).map(|session| {
            (
                session.kind,
                session.error.clone(),
                session.loading || session.pending_range,
                session.done,
                session.range_empty,
                session.range,
                session.items.len(),
            )
        });
        let Some((kind, failed, loading, done, range_empty, range, count)) = snapshot else {
            return div().flex_1().child(quiet_row("Loading…")).into_any_element();
        };
        let grid = kind.grid();
        let cols = if grid { gallery::GRID } else { 1 };
        let rows = count.div_ceil(cols);
        let show_calendar = self.info.gallery_calendar_open;

        let chips = div().w_full().flex().flex_wrap().gap(px(6.)).children(gallery::KINDS.into_iter().enumerate().map(
            |(ix, filter)| {
                let selected = filter == kind;
                div()
                    .id(("gallery-kind", ix))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .map(|chip| {
                        if selected {
                            chip.bg(theme::accent()).text_color(gpui::white())
                        } else {
                            chip.bg(theme::field())
                                .text_color(theme::text_dim())
                                .cursor_pointer()
                                .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
                                .on_click(cx.listener(move |this, _, _, cx| this.set_gallery_kind(filter, cx)))
                        }
                    })
                    .child(filter.label())
            },
        ));

        let date_chip = range.map(|(start, _)| {
            div()
                .id("gallery-clear-date")
                .h(px(28.))
                .px(px(10.))
                .rounded_full()
                .flex()
                .items_center()
                .gap(px(4.))
                .bg(theme::accent_soft())
                .text_color(theme::accent())
                .text_size(px(12.5))
                .cursor_pointer()
                .child(util::day_label(start))
                .child(icon(ic::CLOSE, 12., theme::accent()))
                .on_click(cx.listener(|this, _, _, cx| this.gallery_clear_date(cx)))
        });

        let calendar = show_calendar.then(|| {
            self.info.gallery_calendar.clone().render(
                |this, calendar, cx| this.gallery_month_changed(calendar, cx),
                |this, start, end, cx| this.gallery_select_date(start, end, cx),
                cx,
            )
        });

        let list: AnyElement = if count == 0 {
            let text: SharedString = if let Some(error) = failed.clone() {
                error
            } else if loading {
                "Loading…".into()
            } else if range_empty {
                "Nothing on this date".into()
            } else {
                kind.empty().into()
            };
            let waiting = loading && failed.is_none();
            let label = div().text_size(px(13.)).text_color(if failed.is_some() { theme::danger() } else { theme::text_faint() }).child(text);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(12.))
                .pt(px(48.))
                .px(px(24.))
                .child(if waiting { motion::pulse(label, "gallery-loading") } else { label.into_any_element() })
                .when(failed.is_some(), |state| {
                    state.child(pill("gallery-retry", "Try again", Pill::Neutral, true, cx.listener(|this, _, _, cx| {
                        this.gallery_retry(cx);
                    })))
                })
                .when(range_empty, |state| {
                    state.child(pill("gallery-any-date", "All dates", Pill::Neutral, true, cx.listener(|this, _, _, cx| {
                        this.gallery_clear_date(cx);
                    })))
                })
                .into_any_element()
        } else {
            let row_h = if grid { 112. } else { 56. };
            uniform_list("info-gallery", rows, cx.processor(move |this, range: Range<usize>, _window, cx| {
                if range.end + 6 >= rows && !done {
                    this.load_gallery_more(cx);
                }
                range
                    .map(|row| {
                        if grid {
                            let tiles = (0..cols).filter_map(|col| {
                                let ix = row * cols + col;
                                let item = this.info.gallery.as_ref()?.items.get(ix).cloned()?;
                                Some(this.gallery_tile(chat_id, ix, &item, kind == gallery::MediaKind::Videos, cx))
                            });
                            div().w_full().h(px(row_h)).flex().gap(px(3.)).children(tiles).into_any_element()
                        } else {
                            let item = this.info.gallery.as_ref().and_then(|session| session.items.get(row).cloned());
                            match item {
                                Some(item) => this.gallery_row(chat_id, row, kind, &item, cx),
                                None => div().h(px(row_h)).into_any_element(),
                            }
                        }
                    })
                    .collect()
            }))
            .track_scroll(&self.info.gallery_scroll)
            .flex_1()
            .w_full()
            .into_any_element()
        };

        let column = div()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .h_full()
            .flex()
            .flex_col()
            .px(px(8.))
            .gap(px(8.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(chips)
                    .children(date_chip)
                    .child(
                        div()
                            .id("gallery-calendar")
                            .size(px(28.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(if show_calendar || range.is_some() { theme::accent_soft() } else { theme::field() })
                            .child(icon(ic::CLOCK, 15., if show_calendar || range.is_some() { theme::accent() } else { theme::text_dim() }))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_gallery_calendar(cx))),
                    ),
            )
            .children(calendar)
            .when(failed.is_some() && count > 0, |column| {
                column.child(
                    div()
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().text_size(px(12.5)).text_color(theme::danger()).child(failed.clone().unwrap_or_default()))
                        .child(pill("gallery-more-retry", "Try again", Pill::Neutral, true, cx.listener(|this, _, _, cx| {
                            this.gallery_retry(cx);
                        }))),
                )
            })
            .child(list);
        div()
            .flex_1()
            .min_h_0()
            .pb(px(10.))
            .flex()
            .justify_center()
            .child(motion::appear(column, ("info-page", self.info.epoch), motion::MEDIUM, 8.))
            .into_any_element()
    }

    fn gallery_tile(&self, chat_id: i64, index: usize, item: &gallery::MediaItem, video: bool, cx: &mut Context<Self>) -> AnyElement {
        let message_id = item.message_id;
        let duration = item.duration;
        div()
            .id(("gallery-tile", index))
            .flex_1()
            .h_full()
            .rounded(px(8.))
            .overflow_hidden()
            .relative()
            .cursor_pointer()
            .child(self.gallery_thumb(item, video, true))
            .when(video, |tile| {
                tile.child(div().absolute().top(px(6.)).left(px(6.)).child(icon(ic::PLAY, 14., gpui::white())))
            })
            .when(duration > 0, |tile| {
                tile.child(
                    div()
                        .absolute()
                        .bottom(px(4.))
                        .right(px(4.))
                        .px(px(4.))
                        .rounded(px(4.))
                        .bg(theme::hexa(0x000000, 0.55))
                        .text_size(px(10.))
                        .text_color(gpui::white())
                        .child(util::duration(duration)),
                )
            })
            .on_click(cx.listener(move |this, _, window, cx| this.open_gallery_message(chat_id, message_id, window, cx)))
            .into_any_element()
    }

    fn gallery_row(
        &self,
        chat_id: i64,
        index: usize,
        kind: gallery::MediaKind,
        item: &gallery::MediaItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let message_id = item.message_id;
        let (title, detail) = gallery::row_text(kind, item);
        let thumb = (item.thumb != 0 || item.mini.is_some()).then(|| self.gallery_thumb(item, false, false));
        clickable(row().id(("gallery-row", index)))
            .child(thumb.unwrap_or_else(|| icon(kind.glyph(), 18., theme::text_dim()).into_any_element()))
            .child(titled(title, Some(detail)))
            .on_click(cx.listener(move |this, _, window, cx| this.open_gallery_message(chat_id, message_id, window, cx)))
            .into_any_element()
    }

    /// Square thumbnail for the grid, or a small cover beside a row.
    fn gallery_thumb(&self, item: &gallery::MediaItem, video: bool, fill: bool) -> AnyElement {
        let side = if fill { None } else { Some(36.) };
        let mut frame = div().rounded(px(8.)).overflow_hidden().bg(theme::field()).flex().items_center().justify_center();
        frame = match side {
            Some(side) => frame.size(px(side)).flex_none(),
            None => frame.size_full(),
        };
        if let Some(path) = self.store.file_path(item.thumb) {
            frame
                .child(img(PathBuf::from(path.as_ref())).size_full().object_fit(ObjectFit::Cover))
                .into_any_element()
        } else if let Some(mini) = item.mini.clone() {
            frame.child(img(mini).size_full().object_fit(ObjectFit::Cover)).into_any_element()
        } else {
            frame.child(icon(if video { ic::VIDEO } else { ic::IMAGE }, if fill { 18. } else { 16. }, theme::text_faint())).into_any_element()
        }
    }
}
