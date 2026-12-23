//! Drawing for the group and channel management panel.

use std::time::Duration;

use crate::theme::px;
use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, Div, ElementId, FontWeight, MouseButton, Rgba,
    SharedString, Stateful, Window, div, ease_out_quint, prelude::*,
};

use super::{
    Confirm, Page, Toggle, Upgrade, UsernameState, Work,
    model::{self, Expiry, InviteLink, Kind, Reactions, Target},
};
use crate::{
    theme,
    ui::{Hotline, auth::drag_strip, motion, widgets::*},
    util,
};

const CONTENT_WIDTH: f32 = 520.;
const GREEN: u32 = 0x34c759;

// ---------------------------------------------------------------------------
// Building blocks
// ---------------------------------------------------------------------------

/// Rounded group of rows, separated by hairlines inset from the left.
fn card(rows: Vec<AnyElement>) -> Div {
    let mut card = div().w_full().rounded(px(14.)).bg(theme::field()).flex().flex_col().overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        if ix > 0 {
            card = card.child(div().h(px(1.)).flex_none().ml(px(16.)).bg(theme::border()));
        }
        card = card.child(row);
    }
    card
}

fn row() -> Div {
    div().w_full().min_h(px(46.)).px(px(16.)).py(px(7.)).gap(px(12.)).flex().items_center()
}

fn section_label(text: &'static str) -> Div {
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
fn section(label: Option<&'static str>, rows: Vec<AnyElement>, note: Option<SharedString>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .children(label.map(section_label))
        .child(card(rows))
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

/// Like `titled`, but the second line wraps: for explanations.
fn explained(title: impl Into<SharedString>, explanation: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(title.into()))
        .children(explanation.map(|text| div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).child(text)))
}

fn value_text(text: impl Into<SharedString>) -> Div {
    div().flex_none().max_w(px(150.)).truncate().text_color(theme::text_dim()).child(text.into())
}

/// Small rounded-square icon on a solid color.
fn icon_tile(glyph: &'static str, color: Rgba, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px((size * 0.3).round()))
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(glyph, (size * 0.58).round(), gpui::white()))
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
                ("manage-switch-knob", seq),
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

/// One of a set of choices; the chosen one is filled.
fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(28.))
        .px(px(12.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .text_size(px(12.5))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|chip| {
            if active {
                chip.bg(theme::accent()).text_color(gpui::white())
            } else {
                chip.bg(theme::raised()).text_color(theme::text_dim())
            }
        })
        .when(!enabled, |chip| chip.opacity(0.5))
        .when(enabled && !active, |chip| {
            chip.cursor_pointer().hover(|s| s.text_color(theme::text())).active(|s| s.opacity(0.7)).on_click(on_click)
        })
        .child(label.into())
}

/// A row holding a title, an explanation and a wrapping line of chips.
fn choice_row(title: &'static str, explanation: Option<SharedString>, chips: Vec<AnyElement>) -> AnyElement {
    div()
        .w_full()
        .px(px(16.))
        .py(px(11.))
        .gap(px(9.))
        .flex()
        .flex_col()
        .child(explained(title, explanation).flex_none())
        .child(div().w_full().flex().flex_wrap().gap(px(6.)).children(chips))
        .into_any_element()
}

/// Quiet line for "Loading…" and failures, with a retry for the latter.
fn status_row(
    id: impl Into<ElementId>,
    loading: bool,
    error: Option<SharedString>,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if let Some(error) = error {
        return Some(
            row()
                .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(theme::danger()).child(error))
                .child(pill(id, "Try again", Pill::Neutral, !loading, retry))
                .into_any_element(),
        );
    }
    loading.then(|| row().text_size(px(13.)).text_color(theme::text_faint()).child("Loading…").into_any_element())
}

fn quiet_row(text: impl Into<SharedString>) -> AnyElement {
    row().text_size(px(13.)).text_color(theme::text_dim()).child(text.into()).into_any_element()
}

/// Line of red text under a form.
fn error_line(error: Option<SharedString>) -> Option<AnyElement> {
    error.map(|error| {
        div()
            .w_full()
            .px(px(16.))
            .text_size(px(13.))
            .line_height(px(18.))
            .text_color(theme::danger())
            .child(error)
            .into_any_element()
    })
}

/// A row that opens a sub-page. A disabled one explains why underneath.
fn nav_row(
    id: &'static str,
    glyph: &'static str,
    color: u32,
    title: &'static str,
    value: Option<SharedString>,
    blocked: Option<&'static str>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let enabled = blocked.is_none();
    row()
        .id(id)
        .child(icon_tile(glyph, theme::hex(color), 28.))
        .child(explained(title, blocked.map(Into::into)))
        .children(value.filter(|_| enabled).map(value_text))
        .map(|row| {
            if enabled {
                row.child(icon(ic::CHEVRON_RIGHT, 14., theme::text_faint()))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::raised()))
                    .active(|s| s.opacity(0.8))
                    .on_click(on_click)
            } else {
                row.opacity(0.55)
            }
        })
        .into_any_element()
}

fn toggle_key(toggle: Toggle) -> usize {
    match toggle {
        Toggle::Protect => 0,
        Toggle::Sign => 1,
        Toggle::ShowSender => 2,
        Toggle::AntiSpam => 3,
        Toggle::HideMembers => 4,
        Toggle::LinkApproval => 5,
        Toggle::Reactions => 6,
        Toggle::Permission(ix) => 10 + ix,
    }
}

/// A button inside the drag strip must not start a window move.
fn in_strip<E: InteractiveElement>(element: E) -> E {
    element.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

// ---------------------------------------------------------------------------
// Panel
// ---------------------------------------------------------------------------

impl Hotline {
    /// Contents of the management panel; shown in place of the info panel.
    pub(in crate::ui) fn render_manage_panel(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let manage = &self.manage;
        let page = manage.page;
        let target = manage.target;
        let noun = target.map(Target::noun_title).unwrap_or("Chat");
        let title: SharedString = match page {
            Page::Main => format!("Manage {noun}").into(),
            Page::Type => format!("{noun} Type").into(),
            Page::Links => "Invite Links".into(),
            Page::LinkEdit => match manage.link_draft.as_ref().and_then(|draft| draft.existing.as_ref()) {
                Some(_) => "Edit Link".into(),
                None => "New Link".into(),
            },
            Page::Requests => "Join Requests".into(),
            Page::Permissions => "Permissions".into(),
            Page::Discussion => "Discussion".into(),
        };

        // The page's main action sits in the strip, where it never scrolls away.
        let action: Option<AnyElement> = match page {
            Page::Main if manage.abilities().info => {
                let busy = manage.basics_busy;
                Some(
                    in_strip(pill(
                        "manage-save",
                        if busy { "Saving…" } else { "Save" },
                        Pill::Accent,
                        !busy && self.basics_dirty(cx),
                        cx.listener(|this, _, _, cx| this.save_basics(cx)),
                    ))
                    .into_any_element(),
                )
            }
            Page::Type if manage.abilities().owner => {
                let busy = manage.busy(Work::Type);
                let armed = manage.confirm == Some(Confirm::Upgrade(Upgrade::Public));
                Some(
                    in_strip(pill(
                        "manage-save-type",
                        if busy {
                            "Saving…"
                        } else if armed {
                            "Upgrade and save"
                        } else {
                            "Save"
                        },
                        Pill::Accent,
                        !busy && self.type_change(cx).is_some(),
                        cx.listener(|this, _, window, cx| this.save_type(window, cx)),
                    ))
                    .into_any_element(),
                )
            }
            Page::LinkEdit => {
                let busy = manage.link_busy;
                let editing = manage.link_draft.as_ref().is_some_and(|draft| draft.existing.is_some());
                Some(
                    in_strip(pill(
                        "manage-save-link",
                        match (busy, editing) {
                            (true, _) => "Saving…",
                            (false, true) => "Save",
                            (false, false) => "Create",
                        },
                        Pill::Accent,
                        !busy,
                        cx.listener(|this, _, _, cx| this.save_link(cx)),
                    ))
                    .into_any_element(),
                )
            }
            _ => None,
        };

        let header = drag_strip()
            .h(px(48.))
            .px(px(8.))
            .gap(px(6.))
            .flex()
            .items_center()
            .child(in_strip(
                icon_button("manage-back", ic::CHEVRON_LEFT, 32.).on_click(cx.listener(|this, _, _, cx| this.close_manage(cx))),
            ))
            .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(title))
            .children(action);

        let sections = match page {
            Page::Main => self.manage_main_page(cx),
            Page::Type => self.manage_type_page(cx),
            Page::Links => self.manage_links_page(cx),
            Page::LinkEdit => self.manage_link_edit_page(cx),
            Page::Requests => self.manage_requests_page(cx),
            Page::Permissions => self.manage_permissions_page(cx),
            Page::Discussion => self.manage_discussion_page(cx),
        };
        let content = div()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(22.))
            .px(px(16.))
            .pt(px(6.))
            .pb(px(40.))
            .children(sections);

        // Shown while a change that would upgrade a basic group waits for
        // its second click; it sits above the page so it can't scroll away.
        let upgrade_warning = matches!(manage.confirm, Some(Confirm::Upgrade(_))).then(|| {
            div().w_full().flex_none().px(px(16.)).pb(px(8.)).child(
                div()
                    .w_full()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(10.))
                    .bg(theme::hexa(0xff5a52, 0.14))
                    .text_color(theme::danger())
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .child("This turns the group into a supergroup. It can't be undone. Click again to go ahead."),
            )
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .children(upgrade_warning)
            .child(
                div()
                    .id(("manage-scroll", page as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(motion::appear(content, ("manage-page", self.manage.page_seq), motion::MEDIUM, 8.)),
            )
            .into_any_element()
    }

    /// A row with a switch on the right. Dimmed and inert while its value is
    /// unknown or when `blocked` says why it can't be changed.
    fn manage_toggle_row(
        &self,
        title: &'static str,
        explanation: Option<SharedString>,
        toggle: Toggle,
        blocked: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = self.manage_toggle_value(toggle);
        let slide = self.manage.toggled.filter(|(which, _)| *which == toggle).map(|(_, seq)| seq);
        let explanation = blocked.map(Into::into).or(explanation);
        row()
            .id(("manage-toggle", toggle_key(toggle)))
            .child(explained(title, explanation))
            .child(switch(value.unwrap_or(false), slide))
            .map(|row| match value {
                Some(_) if blocked.is_none() => row
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| this.flip_manage(toggle, window, cx))),
                _ => row.opacity(0.5),
            })
            .into_any_element()
    }

    /// A destructive pill that asks for a second click.
    fn confirm_pill(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        armed_label: &'static str,
        confirm: &Confirm,
        enabled: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Stateful<Div> {
        let armed = self.manage.confirm.as_ref() == Some(confirm);
        pill(
            id,
            if armed { armed_label } else { label },
            if armed { Pill::DangerSolid } else { Pill::Danger },
            enabled,
            on_click,
        )
    }

    fn chat_row_parts(&self, chat_id: i64) -> (Div, SharedString) {
        match self.store.chats.get(&chat_id) {
            Some(chat) => (avatar(&self.store, chat.photo, chat.accent, &chat.title, 36.), chat.title.clone()),
            None => (avatar(&self.store, None, 0, "?", 36.), "Unknown chat".into()),
        }
    }

    // -- main -------------------------------------------------------------------

    fn manage_main_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        let Some(target) = manage.target else {
            return vec![section(None, vec![quiet_row("There is nothing to manage in this chat.")], None)];
        };
        let abilities = manage.abilities();
        let chat = self.store.chats.get(&target.chat_id);
        let name: SharedString = chat.map(|c| c.title.clone()).unwrap_or_default();
        let photo = chat.and_then(|c| c.photo);
        let noun = target.noun();

        // Header: photo, name, size.
        let count_key = if target.kind == Kind::Basic { target.group_id } else { -target.group_id };
        let members = self.store.member_counts.get(&count_key).copied().filter(|count| *count > 0);
        let kind_label = match (target.kind, manage.current_username().is_empty()) {
            (Kind::Channel, true) => "Private channel",
            (Kind::Channel, false) => "Public channel",
            (_, true) => "Private group",
            (_, false) => "Public group",
        };
        let subtitle = match members {
            Some(count) => format!("{kind_label} · {}", util::members_label(count, target.is_channel())),
            None => kind_label.to_string(),
        };
        let picture = div()
            .id("manage-photo")
            .relative()
            .flex_none()
            .child(avatar(&self.store, photo, chat.map(|c| c.accent).unwrap_or(5), &name, 88.))
            .when(abilities.info, |picture| {
                picture
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.))
                            .bottom(px(-2.))
                            .size(px(30.))
                            .rounded_full()
                            .bg(theme::accent())
                            .border_2()
                            .border_color(theme::surface())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic::CAMERA, 15., gpui::white())),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.pick_chat_photo(cx)))
            });
        let mut head = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.))
            .pt(px(4.))
            .child(picture)
            .child(
                div()
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(
                        div()
                            .max_w_full()
                            .truncate()
                            .text_size(px(19.))
                            .line_height(px(25.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    )
                    .child(div().text_size(px(13.)).line_height(px(18.)).text_color(theme::text_dim()).child(subtitle)),
            );
        if abilities.info {
            let busy = manage.photo_busy;
            head = head.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(pill(
                        "manage-photo-change",
                        if busy { "Uploading…" } else { "Change photo" },
                        Pill::Neutral,
                        !busy,
                        cx.listener(|this, _, _, cx| this.pick_chat_photo(cx)),
                    ))
                    .when(photo.is_some(), |buttons| {
                        buttons.child(self.confirm_pill(
                            "manage-photo-remove",
                            "Remove",
                            "Confirm remove",
                            &Confirm::RemovePhoto,
                            !busy,
                            cx.listener(|this, _, _, cx| this.remove_chat_photo(cx)),
                        ))
                    }),
            );
        }
        let mut out = vec![head.into_any_element()];

        // Until my own status is known there is nothing safe to offer.
        let Some(group) = manage.group.data.as_ref() else {
            let status = status_row(
                "manage-retry",
                true,
                manage.group.error.clone(),
                cx.listener(|this, _, _, cx| this.load_manage(cx)),
            )
            .unwrap_or_else(|| row().into_any_element());
            out.push(section(None, vec![status], None));
            return out;
        };
        if !group.active {
            out.push(section(
                None,
                vec![quiet_row("This group is no longer active.")],
                Some("It was upgraded to a supergroup or closed. Open the new group to manage it.".into()),
            ));
            return out;
        }

        // Name and description.
        if abilities.info {
            let left = model::DESCRIPTION_LIMIT as i64 - manage.description.read(cx).text().trim().chars().count() as i64;
            let description = if manage.base_description.is_some() {
                div()
                    .w_full()
                    .px(px(16.))
                    .py(px(12.))
                    .gap(px(12.))
                    .flex()
                    .items_start()
                    .child(div().flex_1().min_w_0().child(manage.description.clone()))
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(if left < 0 { theme::danger() } else { theme::text_faint() })
                            .child(left.to_string()),
                    )
                    .into_any_element()
            } else {
                status_row(
                    "manage-full-retry",
                    true,
                    manage.full.error.clone(),
                    cx.listener(|this, _, _, cx| this.load_manage(cx)),
                )
                .unwrap_or_else(|| row().into_any_element())
            };
            out.push(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section(
                        Some("Name and description"),
                        vec![
                            row().child(div().flex_1().min_w_0().child(manage.title.clone())).into_any_element(),
                            description,
                        ],
                        None,
                    ))
                    .children(error_line(manage.basics_error.clone()))
                    .into_any_element(),
            );
        } else if abilities.any() {
            out.push(
                footnote(format!("You can't change this {noun}'s name, photo or description.")).pt(px(0.)).into_any_element(),
            );
        }

        if !abilities.any() {
            out.push(section(
                None,
                vec![quiet_row(format!("Only admins can change this {noun}'s settings."))],
                None,
            ));
        } else {
            out.push(self.manage_settings_section(target, cx));
            out.push(self.manage_messages_section(target, cx));
        }
        out.extend(self.manage_danger_section(target, cx));
        out
    }

    /// Rows leading to the sub-pages.
    fn manage_settings_section(&self, target: Target, cx: &mut Context<Self>) -> AnyElement {
        let manage = &self.manage;
        let abilities = manage.abilities();
        let channel = target.is_channel();
        fn open(page: Page, cx: &mut Context<Hotline>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
            cx.listener(move |this, _, _, cx| this.show_manage_page(page, cx))
        }
        let mut rows = Vec::new();

        let type_blocked = if !abilities.owner {
            Some("Only the owner can change this")
        } else {
            None
        };
        let public = !manage.current_username().is_empty();
        rows.push(nav_row(
            "manage-nav-type",
            if public { ic::GLOBE } else { ic::LOCK },
            0x30b0c7,
            if channel { "Channel type" } else { "Group type" },
            Some(if public { "Public" } else { "Private" }.into()),
            type_blocked,
            open(Page::Type, cx),
        ));

        rows.push(nav_row(
            "manage-nav-links",
            ic::LINK,
            0x3b8bff,
            "Invite links",
            None,
            (!abilities.links).then_some("Needs the admin right to invite people"),
            open(Page::Links, cx),
        ));

        let pending = manage.chat.data.as_ref().map(|chat| chat.pending_requests).unwrap_or(0);
        if pending > 0 && abilities.links {
            rows.push(nav_row(
                "manage-nav-requests",
                ic::USER_ADD,
                0xff9f0a,
                "Join requests",
                Some(pending.to_string().into()),
                None,
                open(Page::Requests, cx),
            ));
        }

        if !channel {
            rows.push(nav_row(
                "manage-nav-permissions",
                ic::KEY,
                0x34c759,
                "Permissions",
                None,
                (!abilities.restrict && !abilities.history).then_some("Needs the admin right to restrict members"),
                open(Page::Permissions, cx),
            ));
        }

        let linked = manage.full.data.as_ref().map(|full| full.linked_chat_id).unwrap_or(0);
        let linked_title: Option<SharedString> =
            (linked != 0).then(|| self.store.chats.get(&linked).map(|c| c.title.clone()).unwrap_or_else(|| "Linked".into()));
        if channel {
            rows.push(nav_row(
                "manage-nav-discussion",
                ic::COMMENT,
                0x5e5ce6,
                "Discussion",
                Some(linked_title.unwrap_or_else(|| "None".into())),
                (!abilities.discussion).then_some("Needs the admin right to change channel info"),
                open(Page::Discussion, cx),
            ));
        } else if let Some(title) = linked_title {
            rows.push(
                row()
                    .child(icon_tile(ic::MEGAPHONE, theme::hex(0x5e5ce6), 28.))
                    .child(titled("Linked channel", Some("Its posts appear here for discussion".into())))
                    .child(value_text(title))
                    .into_any_element(),
            );
        }
        section(Some("Settings"), rows, None)
    }

    /// Reactions, auto-delete and, for channels, signatures.
    fn manage_messages_section(&self, target: Target, cx: &mut Context<Self>) -> AnyElement {
        let manage = &self.manage;
        let abilities = manage.abilities();
        let channel = target.is_channel();
        let mut rows = Vec::new();

        let Some(chat) = manage.chat.data.as_ref() else {
            let status = status_row(
                "manage-chat-retry",
                true,
                manage.chat.error.clone(),
                cx.listener(|this, _, _, cx| this.load_manage(cx)),
            )
            .unwrap_or_else(|| row().into_any_element());
            return section(Some("Messages"), vec![status], None);
        };

        // Reactions.
        let reactions = model::parse_reactions(&chat.reactions);
        let on = reactions != Reactions::None;
        let explanation: SharedString = match reactions {
            _ if !abilities.reactions => "You can't change this".into(),
            Reactions::All => "People can react with any emoji".into(),
            Reactions::Some(1) => "One chosen reaction is allowed".into(),
            Reactions::Some(count) => format!("{count} chosen reactions are allowed").into(),
            Reactions::None => "Nobody can react to messages".into(),
        };
        let slide = manage.toggled.filter(|(which, _)| *which == Toggle::Reactions).map(|(_, seq)| seq);
        let reactions_enabled = abilities.reactions && !manage.busy(Work::Reactions);
        rows.push(
            row()
                .id("manage-reactions")
                .child(explained("Reactions", Some(explanation)))
                .child(switch(on, slide))
                .map(|row| {
                    if reactions_enabled {
                        row.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| {
                            this.manage.toggle_seq += 1;
                            this.manage.toggled = Some((Toggle::Reactions, this.manage.toggle_seq));
                            this.set_reactions(!on, cx);
                        }))
                    } else {
                        row.opacity(0.5)
                    }
                })
                .into_any_element(),
        );

        // Auto-delete.
        let current = chat.auto_delete;
        let can = abilities.auto_delete && !manage.busy(Work::AutoDelete);
        let mut options: Vec<i32> = model::AUTO_DELETE.to_vec();
        if !options.contains(&current) {
            options.push(current);
            options.sort_unstable();
        }
        let chips = options
            .into_iter()
            .enumerate()
            .map(|(ix, seconds)| {
                chip(
                    ("manage-auto-delete", ix),
                    model::span_label(seconds),
                    seconds == current,
                    can,
                    cx.listener(move |this, _, _, cx| this.set_auto_delete(seconds, cx)),
                )
                .into_any_element()
            })
            .collect();
        rows.push(choice_row(
            "Auto-delete messages",
            Some(if abilities.auto_delete {
                "New messages disappear for everyone after this long".into()
            } else {
                format!("Needs the admin right to change {} info", target.noun()).into()
            }),
            chips,
        ));

        if channel {
            let blocked = (!abilities.sign).then_some("Needs the admin right to change channel info");
            rows.push(self.manage_toggle_row(
                "Sign messages",
                Some("Show the name of the admin who posted".into()),
                Toggle::Sign,
                blocked,
                cx,
            ));
            if manage.group.data.as_ref().is_some_and(|group| group.sign_messages) {
                rows.push(self.manage_toggle_row(
                    "Show author profiles",
                    Some("Link each post to its author's profile".into()),
                    Toggle::ShowSender,
                    blocked,
                    cx,
                ));
            }
        }
        // Topics, which only the owner of a supergroup can switch.
        if let Some((chat_id, on)) = self.manage.open.and_then(|id| self.topics_forum_switch(id)) {
            rows.push(
                row()
                    .id("manage-topics")
                    .child(explained("Topics", Some("Organise the group's messages into topics".into())))
                    .child(switch(on, None))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| this.topics_ask_forum(chat_id, !on, cx)))
                    .into_any_element(),
            );
        }
        section(Some("Messages"), rows, None)
    }

    fn manage_danger_section(&self, target: Target, cx: &mut Context<Self>) -> Option<AnyElement> {
        let manage = &self.manage;
        let abilities = manage.abilities();
        let noun = target.noun();
        let busy = manage.busy(Work::Danger);
        let can_delete = manage.chat.data.as_ref().is_some_and(|chat| chat.can_delete_for_all);
        let mut rows = Vec::new();
        if abilities.leave {
            rows.push(
                row()
                    .child(icon(ic::LOGOUT, 18., theme::danger()))
                    .child(titled(if target.is_channel() { "Leave channel" } else { "Leave group" }, None).text_color(theme::danger()))
                    .child(self.confirm_pill(
                        "manage-leave",
                        "Leave",
                        "Confirm leave",
                        &Confirm::Leave,
                        !busy,
                        cx.listener(|this, _, _, cx| this.leave_managed_chat(cx)),
                    ))
                    .into_any_element(),
            );
        }
        if can_delete {
            rows.push(
                row()
                    .child(icon(ic::TRASH, 18., theme::danger()))
                    .child(
                        titled(if target.is_channel() { "Delete channel" } else { "Delete group" }, None)
                            .text_color(theme::danger()),
                    )
                    .child(self.confirm_pill(
                        "manage-delete",
                        "Delete",
                        "Confirm delete",
                        &Confirm::Delete,
                        !busy,
                        cx.listener(|this, _, _, cx| this.delete_managed_chat(cx)),
                    ))
                    .into_any_element(),
            );
        }
        if rows.is_empty() {
            return None;
        }
        let note = if can_delete {
            format!("Deleting removes the {noun} and all of its messages for every member. This can't be undone.")
        } else {
            format!("You will stop receiving messages from this {noun}.")
        };
        Some(section(Some("Danger zone"), rows, Some(note.into())))
    }

    // -- type -------------------------------------------------------------------

    fn manage_type_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        let Some(target) = manage.target else { return Vec::new() };
        let abilities = manage.abilities();
        let noun = target.noun();
        if !abilities.owner {
            return vec![section(None, vec![quiet_row(format!("Only the owner can change the {noun} type."))], None)];
        }
        let busy = manage.busy(Work::Type);
        let current = manage.current_username().to_string();
        let public = manage.public;

        let option = |id: &'static str, glyph: &'static str, title: &'static str, text: String, value: bool, cx: &mut Context<Self>| {
            let chosen = public == value;
            row()
                .id(id)
                .py(px(10.))
                .child(icon_tile(glyph, if chosen { theme::accent() } else { theme::badge_muted() }, 30.))
                .child(explained(title, Some(text.into())))
                .child(div().w(px(18.)).flex_none().when(chosen, |slot| slot.child(icon(ic::CHECK, 18., theme::accent()))))
                .when(!busy, |row| {
                    row.cursor_pointer()
                        .hover(|s| s.bg(theme::raised()))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_public(value, cx)))
                })
                .into_any_element()
        };
        let mut out = vec![section(
            Some(if target.is_channel() { "Channel type" } else { "Group type" }),
            vec![
                option(
                    "manage-type-private",
                    ic::LOCK,
                    "Private",
                    format!("Only people with an invite link can find and join this {noun}"),
                    false,
                    cx,
                ),
                option(
                    "manage-type-public",
                    ic::GLOBE,
                    "Public",
                    format!("Anyone can find this {noun} in search and join"),
                    true,
                    cx,
                ),
            ],
            (target.kind == Kind::Basic).then(|| {
                "Making this group public upgrades it to a supergroup. Members and messages are kept.".into()
            }),
        )];

        if public {
            let typed = model::normalize_username(manage.username.read(cx).text());
            let (status, color): (SharedString, Rgba) = if typed.is_empty() {
                ("People will be able to open the group with this link.".into(), theme::text_faint())
            } else if !current.is_empty() && typed.eq_ignore_ascii_case(&current) {
                ("This is the current link.".into(), theme::text_faint())
            } else if let Some(problem) = model::username_problem(&typed) {
                (problem.into(), theme::danger())
            } else {
                match &manage.username_state {
                    UsernameState::Idle | UsernameState::Checking => ("Checking…".into(), theme::text_faint()),
                    UsernameState::Checked(check) if check.is_available() => (check.message().into(), theme::hex(GREEN)),
                    UsernameState::Checked(check) => (check.message().into(), theme::danger()),
                    UsernameState::Failed(error) => (error.clone(), theme::danger()),
                }
            };
            out.push(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(section_label("Public link"))
                    .child(card(vec![
                        row()
                            .gap(px(1.))
                            .child(div().flex_none().text_color(theme::text_dim()).child("t.me/"))
                            .child(div().flex_1().min_w_0().child(manage.username.clone()))
                            .into_any_element(),
                    ]))
                    .child(footnote(status).text_color(color))
                    .into_any_element(),
            );
        } else if !current.is_empty() {
            out.push(
                footnote(format!("t.me/{current} will stop working once you save, and someone else can take the name."))
                    .pt(px(0.))
                    .into_any_element(),
            );
        }
        out.extend(error_line(manage.type_error.clone()));

        out.push(section(
            Some("Content"),
            vec![self.manage_toggle_row("Restrict saving content", None, Toggle::Protect, None, cx)],
            Some("Members won't be able to copy, save or forward messages.".into()),
        ));
        out
    }

    // -- invite links -----------------------------------------------------------

    fn manage_links_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        let Some(target) = manage.target else { return Vec::new() };
        let noun = target.noun();
        if !manage.abilities().links {
            return vec![section(None, vec![quiet_row("You need the admin right to invite people to manage links.")], None)];
        }
        let now = util::now();
        let mut out = Vec::new();

        let username = manage.current_username();
        if !username.is_empty() {
            let link = format!("https://t.me/{username}");
            out.push(section(
                Some("Public link"),
                vec![
                    row()
                        .child(icon_tile(ic::GLOBE, theme::hex(0x30b0c7), 28.))
                        .child(titled(format!("t.me/{username}"), Some("Anyone can join with it".into())))
                        .child(
                            icon_button("manage-copy-public", ic::COPY, 30.)
                                .on_click(cx.listener(move |this, _, _, cx| this.copy_link(&link, cx))),
                        )
                        .into_any_element(),
                ],
                None,
            ));
        }

        // Primary link.
        let resetting = manage.busy(Work::ResetLink);
        let primary_rows = match manage.full.data.as_ref() {
            None => vec![
                status_row(
                    "manage-links-full-retry",
                    true,
                    manage.full.error.clone(),
                    cx.listener(|this, _, _, cx| this.load_links(cx)),
                )
                .unwrap_or_else(|| row().into_any_element()),
            ],
            Some(full) => match &full.primary_link {
                Some(primary) => {
                    let (copy, share) = (primary.link.clone(), primary.link.clone());
                    vec![
                        row()
                            .py(px(10.))
                            .child(icon_tile(ic::LINK, theme::accent(), 28.))
                            .child(titled(primary.short().to_string(), Some(primary.summary(now).into())))
                            .into_any_element(),
                        row()
                            .gap(px(8.))
                            .flex_wrap()
                            .child(pill(
                                "manage-primary-copy",
                                "Copy",
                                Pill::Accent,
                                true,
                                cx.listener(move |this, _, _, cx| this.copy_link(&copy, cx)),
                            ))
                            .child(pill(
                                "manage-primary-share",
                                "Share",
                                Pill::Neutral,
                                true,
                                cx.listener(move |this, _, _, cx| this.share_link(&share, cx)),
                            ))
                            .child(self.confirm_pill(
                                "manage-primary-reset",
                                if resetting { "Resetting…" } else { "Reset" },
                                "Confirm reset",
                                &Confirm::ResetLink,
                                !resetting,
                                cx.listener(|this, _, _, cx| this.reset_primary_link(cx)),
                            ))
                            .into_any_element(),
                    ]
                }
                None => vec![
                    row()
                        .child(titled("No invite link yet", None).text_color(theme::text_dim()))
                        .child(pill(
                            "manage-primary-create",
                            if resetting { "Creating…" } else { "Create link" },
                            Pill::Accent,
                            !resetting,
                            cx.listener(|this, _, _, cx| this.reset_primary_link(cx)),
                        ))
                        .into_any_element(),
                ],
            },
        };
        out.push(section(
            Some("Primary link"),
            primary_rows,
            Some(format!("Anyone with this link can join the {noun}. Resetting it stops the old link from working.").into()),
        ));

        // Additional links.
        let working = manage.busy(Work::Links);
        let mut rows = vec![
            row()
                .id("manage-link-new")
                .child(icon_tile(ic::PLUS, theme::accent(), 28.))
                .child(div().flex_1().text_color(theme::accent()).font_weight(FontWeight::MEDIUM).child("Create a new link"))
                .cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .active(|s| s.opacity(0.8))
                .on_click(cx.listener(|this, _, _, cx| this.edit_link(None, cx)))
                .into_any_element(),
        ];
        for (ix, link) in manage.links.data.iter().flatten().enumerate() {
            rows.push(self.manage_link_row(ix, link, now, working, cx));
        }
        rows.extend(status_row(
            "manage-links-retry",
            manage.links.loading && manage.links.data.is_none(),
            manage.links.error.clone(),
            cx.listener(|this, _, _, cx| this.load_links(cx)),
        ));
        out.push(section(
            Some("Additional links"),
            rows,
            Some("Give a link a time limit, a member limit, or have admins approve everyone who uses it.".into()),
        ));

        // Revoked links.
        let revoked = manage.revoked.data.as_deref().unwrap_or(&[]);
        if !revoked.is_empty() {
            let mut rows: Vec<AnyElement> = revoked
                .iter()
                .enumerate()
                .map(|(ix, link)| {
                    let address = link.link.clone();
                    let title = if link.name.is_empty() { link.short().to_string() } else { link.name.clone() };
                    row()
                        .py(px(9.))
                        .child(icon_tile(ic::LINK, theme::badge_muted(), 28.))
                        .child(titled(title, Some(link.summary(now).into())))
                        .child(self.confirm_pill(
                            ("manage-revoked-delete", ix),
                            "Delete",
                            "Confirm",
                            &Confirm::DeleteLink(link.link.clone()),
                            !working,
                            cx.listener(move |this, _, _, cx| this.delete_revoked_link(address.clone(), cx)),
                        ))
                        .into_any_element()
                })
                .collect();
            rows.push(
                row()
                    .justify_center()
                    .child(self.confirm_pill(
                        "manage-revoked-clear",
                        "Delete all revoked links",
                        "Confirm: delete all",
                        &Confirm::DeleteRevoked,
                        !working,
                        cx.listener(|this, _, _, cx| this.delete_all_revoked_links(cx)),
                    ))
                    .into_any_element(),
            );
            out.push(section(Some("Revoked links"), rows, Some("Revoked links no longer let anyone in.".into())));
        } else if let Some(status) = status_row(
            "manage-revoked-retry",
            false,
            manage.revoked.error.clone(),
            cx.listener(|this, _, _, cx| this.load_links(cx)),
        ) {
            out.push(section(Some("Revoked links"), vec![status], None));
        }
        out
    }

    fn manage_link_row(&self, ix: usize, link: &InviteLink, now: i64, working: bool, cx: &mut Context<Self>) -> AnyElement {
        let title = if link.name.is_empty() { link.short().to_string() } else { link.name.clone() };
        let usable = link.usable(now);
        let confirm = Confirm::Revoke(link.link.clone());
        let armed = self.manage.confirm.as_ref() == Some(&confirm);
        let (copy, revoke, edit) = (link.link.clone(), link.link.clone(), link.clone());
        row()
            .py(px(9.))
            .child(icon_tile(ic::LINK, if usable { theme::hex(GREEN) } else { theme::badge_muted() }, 28.))
            .child(titled(title, Some(link.summary(now).into())))
            .map(|row| {
                if armed {
                    // The confirming click replaces the quiet icons.
                    row.child(pill(
                        ("manage-link-revoke-confirm", ix),
                        "Revoke?",
                        Pill::DangerSolid,
                        !working,
                        cx.listener(move |this, _, _, cx| this.revoke_link(revoke.clone(), cx)),
                    ))
                } else {
                    row.child(
                        div()
                            .flex_none()
                            .flex()
                            .child(
                                icon_button(("manage-link-copy", ix), ic::COPY, 30.)
                                    .on_click(cx.listener(move |this, _, _, cx| this.copy_link(&copy, cx))),
                            )
                            .child(
                                icon_button(("manage-link-edit", ix), ic::EDIT, 30.)
                                    .on_click(cx.listener(move |this, _, _, cx| this.edit_link(Some(edit.clone()), cx))),
                            )
                            .child(
                                icon_button(("manage-link-revoke", ix), ic::TRASH, 30.)
                                    .on_click(cx.listener(move |this, _, _, cx| this.revoke_link(revoke.clone(), cx))),
                            ),
                    )
                }
            })
            .into_any_element()
    }

    fn manage_link_edit_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        let Some(draft) = manage.link_draft.as_ref() else { return Vec::new() };
        let now = util::now();
        let busy = manage.link_busy;
        let mut out = Vec::new();

        if let Some(existing) = &draft.existing {
            out.push(section(
                None,
                vec![
                    row()
                        .py(px(10.))
                        .child(icon_tile(ic::LINK, theme::accent(), 28.))
                        .child(titled(existing.short().to_string(), Some(existing.summary(now).into())))
                        .into_any_element(),
                ],
                None,
            ));
        }

        out.push(section(
            Some("Name"),
            vec![row().child(div().flex_1().min_w_0().child(manage.link_name.clone())).into_any_element()],
            Some("Only admins see the name. It helps tell links apart.".into()),
        ));

        // Expiry: the presets, plus the date an edited link already has.
        let mut choices: Vec<(Expiry, SharedString)> =
            Expiry::PRESETS.iter().map(|preset| (*preset, preset.label().into())).collect();
        if let Some(date) = draft.existing.as_ref().map(|link| link.expires).filter(|date| *date != 0) {
            let label = if date <= now { "Expired".to_string() } else { format!("In {}", model::remaining_label(date - now)) };
            choices.insert(1, (Expiry::Keep(date), label.into()));
        }
        let chips = choices
            .into_iter()
            .enumerate()
            .map(|(ix, (choice, label))| {
                chip(
                    ("manage-link-expiry", ix),
                    label,
                    draft.expiry == choice,
                    !busy,
                    cx.listener(move |this, _, _, cx| this.set_link_expiry(choice, cx)),
                )
                .into_any_element()
            })
            .collect();
        out.push(section(
            Some("Expires"),
            vec![choice_row("Link stops working", None, chips)],
            Some("Counted from the moment you save.".into()),
        ));

        out.push(section(
            Some("Joining"),
            vec![self.manage_toggle_row(
                "Request admin approval",
                Some("People wait until an admin lets them in".into()),
                Toggle::LinkApproval,
                None,
                cx,
            )],
            None,
        ));

        if !draft.approval {
            out.push(section(
                Some("Member limit"),
                vec![
                    row()
                        .child(div().flex_none().text_color(theme::text_dim()).child("Up to"))
                        .child(div().flex_1().min_w_0().child(manage.link_limit.clone()))
                        .child(div().flex_none().text_color(theme::text_dim()).child("people"))
                        .into_any_element(),
                ],
                Some("The link stops working once this many people have joined with it. Leave empty for no limit.".into()),
            ));
        }
        out.extend(error_line(manage.link_error.clone()));
        out
    }

    // -- join requests ----------------------------------------------------------

    fn manage_requests_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        let retry = cx.listener(|this, _, _, cx| this.load_join_requests(cx));
        let Some(requests) = manage.requests.data.as_ref() else {
            let status = status_row("manage-requests-retry", true, manage.requests.error.clone(), retry)
                .unwrap_or_else(|| row().into_any_element());
            return vec![section(None, vec![status], None)];
        };
        let all_busy = manage.busy(Work::Requests);
        if requests.is_empty() {
            return vec![section(
                None,
                vec![quiet_row("No one is waiting to join.")],
                Some("People who use a link that asks for approval appear here.".into()),
            )];
        }

        let mut rows: Vec<AnyElement> = requests
            .iter()
            .map(|request| {
                let user_id = request.user_id;
                let user = self.store.users.get(&user_id);
                let name: SharedString = user.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
                let detail = if request.bio.is_empty() {
                    format!("Asked {}", util::list_time(request.date))
                } else {
                    request.bio.clone()
                };
                let busy = all_busy || manage.processing.contains(&user_id);
                row()
                    .py(px(9.))
                    .child(avatar(&self.store, user.and_then(|u| u.photo), user.map(|u| u.accent).unwrap_or(0), &name, 36.))
                    .child(titled(name.clone(), Some(detail.into())))
                    .child(pill(
                        ("manage-request-approve", user_id as usize),
                        "Approve",
                        Pill::Accent,
                        !busy,
                        cx.listener(move |this, _, _, cx| this.process_join_request(user_id, true, cx)),
                    ))
                    .child(
                        icon_button(("manage-request-decline", user_id as usize), ic::CLOSE, 30.)
                            .when(busy, |button| button.opacity(0.45))
                            .on_click(cx.listener(move |this, _, _, cx| this.process_join_request(user_id, false, cx))),
                    )
                    .into_any_element()
            })
            .collect();
        rows.extend(status_row("manage-requests-retry", false, manage.requests.error.clone(), retry));

        let mut out = vec![section(
            Some("Waiting to join"),
            rows,
            Some("Approve to add someone as a member; the cross declines the request.".into()),
        )];
        if requests.len() > 1 {
            let enabled = !all_busy && manage.processing.is_empty();
            out.push(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .justify_center()
                    .gap(px(8.))
                    .child({
                        let armed = manage.confirm == Some(Confirm::ApproveAll);
                        pill(
                            "manage-requests-approve-all",
                            if armed { "Confirm: approve all" } else { "Approve all" },
                            if armed { Pill::Accent } else { Pill::Neutral },
                            enabled,
                            cx.listener(|this, _, _, cx| this.process_all_join_requests(true, cx)),
                        )
                    })
                    .child(self.confirm_pill(
                        "manage-requests-decline-all",
                        "Decline all",
                        "Confirm: decline all",
                        &Confirm::DeclineAll,
                        enabled,
                        cx.listener(|this, _, _, cx| this.process_all_join_requests(false, cx)),
                    ))
                    .into_any_element(),
            );
        }
        out
    }

    // -- permissions ------------------------------------------------------------

    fn manage_permissions_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        let Some(target) = manage.target else { return Vec::new() };
        let abilities = manage.abilities();
        let basic = target.kind == Kind::Basic;
        let retry = cx.listener(|this, _, _, cx| this.load_manage(cx));
        let (Some(_), Some(full), Some(group)) = (manage.chat.data.as_ref(), manage.full.data.as_ref(), manage.group.data.as_ref())
        else {
            let error = manage.chat.error.clone().or_else(|| manage.full.error.clone());
            let status = status_row("manage-permissions-retry", true, error, retry).unwrap_or_else(|| row().into_any_element());
            return vec![section(None, vec![status], None)];
        };
        // What a basic group can only do once it is a supergroup.
        let needs_owner = (basic && !abilities.upgrade).then_some("Only the owner can turn this on for a small group");
        let upgrade_note = |text: &str| -> SharedString {
            if basic { format!("{text} Changing this upgrades the group to a supergroup.").into() } else { text.to_string().into() }
        };
        let mut out = Vec::new();

        if abilities.restrict {
            let rows = model::PERMISSIONS
                .iter()
                .enumerate()
                .filter(|(_, (key, _))| *key != "can_create_topics" || group.is_forum)
                .map(|(ix, (_, label))| self.manage_toggle_row(*label, None, Toggle::Permission(ix), None, cx))
                .collect();
            out.push(section(
                Some("What members can do"),
                rows,
                Some("These apply to every member who has no exceptions of their own. Admins are not affected.".into()),
            ));

            // Slow mode.
            let current = model::nearest_slow_mode(full.slow_mode);
            let can = needs_owner.is_none() && !manage.busy(Work::SlowMode);
            let chips = model::SLOW_MODE
                .iter()
                .enumerate()
                .map(|(ix, seconds)| {
                    let seconds = *seconds;
                    chip(
                        ("manage-slow-mode", ix),
                        model::span_label(seconds),
                        seconds == current,
                        can,
                        cx.listener(move |this, _, window, cx| this.set_slow_mode(seconds, window, cx)),
                    )
                    .into_any_element()
                })
                .collect();
            out.push(section(
                Some("Slow mode"),
                vec![choice_row("Wait between messages", needs_owner.map(Into::into), chips)],
                Some(upgrade_note("Members can send one message per interval. Admins are not slowed down.")),
            ));
        }

        if abilities.history {
            let public = !group.username.is_empty();
            let forced = if public {
                Some("Public groups always show their history")
            } else if group.has_linked_chat {
                Some("Groups linked to a channel always show their history")
            } else {
                needs_owner
            };
            let visible = full.all_history || public || group.has_linked_chat;
            let can = forced.is_none() && !manage.busy(Work::History);
            let chips = [("Visible", true), ("Hidden", false)]
                .into_iter()
                .enumerate()
                .map(|(ix, (label, value))| {
                    chip(
                        ("manage-history", ix),
                        label,
                        visible == value,
                        can,
                        cx.listener(move |this, _, window, cx| this.set_history_visible(value, window, cx)),
                    )
                    .into_any_element()
                })
                .collect();
            out.push(section(
                Some("Chat history for new members"),
                vec![choice_row("Earlier messages", forced.map(Into::into), chips)],
                Some(upgrade_note(
                    "When hidden, people who join only see messages sent after they joined (and the last 100 before).",
                )),
            ));
        }

        if abilities.restrict {
            let anti_spam = needs_owner.or((!full.can_toggle_anti_spam).then_some("Available once the group has enough members"));
            let hide = needs_owner.or((!full.can_hide_members).then_some("Available once the group has enough members"));
            out.push(section(
                Some("Protection"),
                vec![
                    self.manage_toggle_row(
                        "Aggressive anti-spam",
                        Some("Telegram removes messages that look like spam".into()),
                        Toggle::AntiSpam,
                        anti_spam,
                        cx,
                    ),
                    self.manage_toggle_row(
                        "Hide members",
                        Some("Only admins can see the list of members".into()),
                        Toggle::HideMembers,
                        hide,
                        cx,
                    ),
                ],
                None,
            ));
        }
        if out.is_empty() {
            out.push(section(None, vec![quiet_row("You need the admin right to restrict members.")], None));
        }
        out
    }

    // -- discussion -------------------------------------------------------------

    fn manage_discussion_page(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let manage = &self.manage;
        if !manage.abilities().discussion {
            return vec![section(None, vec![quiet_row("You need the admin right to change channel info.")], None)];
        }
        let busy = manage.busy(Work::Discussion);
        let linked = manage.full.data.as_ref().map(|full| full.linked_chat_id).unwrap_or(0);
        let mut out = Vec::new();

        let current = if linked != 0 {
            let (picture, title) = self.chat_row_parts(linked);
            row()
                .py(px(9.))
                .child(picture)
                .child(titled(title, Some("Comments on posts go here".into())))
                .child(self.confirm_pill(
                    "manage-discussion-unlink",
                    if busy { "Working…" } else { "Unlink" },
                    "Confirm unlink",
                    &Confirm::Unlink,
                    !busy,
                    cx.listener(|this, _, _, cx| this.set_discussion_group(None, cx)),
                ))
                .into_any_element()
        } else if manage.full.data.is_none() {
            status_row(
                "manage-discussion-full-retry",
                true,
                manage.full.error.clone(),
                cx.listener(|this, _, _, cx| this.load_suitable_chats(cx)),
            )
            .unwrap_or_else(|| row().into_any_element())
        } else {
            quiet_row("No discussion group is linked.")
        };
        out.push(section(
            Some("Linked group"),
            vec![current],
            Some("Every post in the channel is forwarded to the linked group, where people can comment on it.".into()),
        ));

        let retry = cx.listener(|this, _, _, cx| this.load_suitable_chats(cx));
        let rows: Vec<AnyElement> = match manage.suitable.data.as_ref() {
            None => vec![
                status_row("manage-suitable-retry", true, manage.suitable.error.clone(), retry)
                    .unwrap_or_else(|| row().into_any_element()),
            ],
            Some(chats) => {
                let mut rows: Vec<AnyElement> = chats
                    .iter()
                    .filter(|chat_id| **chat_id != linked)
                    .map(|chat_id| {
                        let chat_id = *chat_id;
                        let (picture, title) = self.chat_row_parts(chat_id);
                        row()
                            .py(px(9.))
                            .child(picture)
                            .child(titled(title, None))
                            .child(pill(
                                ("manage-discussion-link", chat_id as usize),
                                if manage.confirm == Some(Confirm::Upgrade(Upgrade::Discussion(chat_id))) {
                                    "Upgrade and link"
                                } else {
                                    "Link"
                                },
                                Pill::Neutral,
                                !busy,
                                cx.listener(move |this, _, _, cx| this.set_discussion_group(Some(chat_id), cx)),
                            ))
                            .into_any_element()
                    })
                    .collect();
                if rows.is_empty() {
                    rows.push(quiet_row("You don't own another group that can be linked."));
                }
                rows.extend(status_row("manage-suitable-retry", false, manage.suitable.error.clone(), retry));
                rows
            }
        };
        out.push(section(
            Some("Choose a group"),
            rows,
            Some("Linking makes the group's earlier messages visible to new members. A small group is upgraded to a supergroup first.".into()),
        ));
        out
    }
}
