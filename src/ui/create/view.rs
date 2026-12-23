//! Drawing for the "new" dialog.

use std::{ops::Range, path::PathBuf};

use crate::theme::px;
use gpui::{
    AnyElement, App, ClickEvent, Context, Div, ElementId, Focusable, FontWeight, KeyDownEvent, ObjectFit, Rgba,
    SharedString, Stateful, Window, deferred, div, img, prelude::*, uniform_list,
};

use super::{Check, Field, Link, Page, PhotoFor, Row, model};
use crate::{
    store::Status,
    theme,
    ui::{Hotline, motion, widgets::*},
    util,
};

const WIDTH: f32 = 440.;
const MAX_HEIGHT: f32 = 660.;
const ROW_HEIGHT: f32 = 52.;
const PHOTO_SIZE: f32 = 72.;

// ---------------------------------------------------------------------------
// Building blocks (the same look as Settings)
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

fn section_label(text: impl Into<SharedString>) -> Div {
    div()
        .px(px(16.))
        .pb(px(7.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_faint())
        .child(SharedString::from(text.into().to_uppercase()))
}

fn footnote(text: impl Into<SharedString>) -> Div {
    div().px(px(16.)).pt(px(8.)).text_size(px(12.)).line_height(px(17.)).text_color(theme::text_faint()).child(text.into())
}

/// A labelled card, optionally with an explanation underneath.
fn section(label: Option<&'static str>, rows: Vec<AnyElement>, note: Option<AnyElement>) -> Div {
    div().w_full().flex_none().flex().flex_col().children(label.map(section_label)).child(card(rows)).children(note)
}

/// A form row: a dim label on the left, the field taking the rest.
fn field_row(label: &'static str, input: impl IntoElement) -> AnyElement {
    row()
        .child(div().w(px(88.)).flex_none().text_color(theme::text_dim()).child(label))
        .child(div().flex_1().min_w_0().child(input))
        .into_any_element()
}

/// Title with a second line; takes the free width and truncates.
fn titled(title: impl Into<SharedString>, subtitle: impl Into<SharedString>, subtitle_color: Rgba) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title.into()))
        .child(div().text_size(px(12.5)).line_height(px(17.)).text_color(subtitle_color).truncate().child(subtitle.into()))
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

/// Small neutral pill button. A disabled one is dimmed and ignores clicks.
fn pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .when(enabled, crate::ui::widgets::tab_button)
        .h(px(30.))
        .px(px(14.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::raised())
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|b| {
            if enabled {
                b.cursor_pointer().hover(|s| s.bg(theme::badge_muted())).active(|s| s.opacity(0.75)).on_click(on_click)
            } else {
                b.opacity(0.45)
            }
        })
        .child(label.into())
}

/// Round tick: filled when chosen, an empty ring otherwise.
fn tick(on: bool) -> Div {
    let base = div().size(px(22.)).flex_none().rounded_full().flex().items_center().justify_center();
    if on {
        base.bg(theme::accent()).child(icon(ic::CHECK, 13., gpui::white()))
    } else {
        base.border_2().border_color(theme::badge_muted())
    }
}

/// Centered message filling the list area.
fn empty_state(glyph: &'static str, title: impl Into<SharedString>, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_1()
        .min_h_0()
        .px(px(40.))
        .pb(px(40.))
        .gap(px(6.))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .child(
            div()
                .size(px(52.))
                .mb(px(6.))
                .rounded_full()
                .bg(theme::field())
                .flex()
                .items_center()
                .justify_center()
                .child(icon(glyph, 24., theme::text_faint())),
        )
        .child(div().font_weight(FontWeight::MEDIUM).child(title.into()))
        .child(div().text_size(px(13.)).line_height(px(18.)).text_color(theme::text_dim()).text_center().child(detail.into()))
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

// ---------------------------------------------------------------------------
// Dialog
// ---------------------------------------------------------------------------

impl Hotline {
    /// The dialog, drawn over the whole window while open.
    pub(in crate::ui) fn render_create(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.create_housekeeping(window, cx);
        if !self.create.open {
            return None;
        }
        let page = self.create.page;
        let height = (window.viewport_size().height * 0.8).min(px(MAX_HEIGHT));

        let content = match page {
            Page::Start => self.start_page(window, cx),
            Page::GroupMembers | Page::ChannelMembers => self.picker_page(window, cx),
            Page::GroupDetails => self.group_details_page(cx),
            Page::ChannelDetails => self.channel_details_page(cx),
            Page::ChannelType => self.channel_type_page(cx),
            Page::Contact => self.contact_page(cx),
            Page::SecretPeople => self.secret_people_page(window, cx),
        };
        // Every page fills the same box, so the dialog keeps its place and
        // size (and its main button stays put) from one page to the next.
        let content = div().w_full().min_h_0().flex().flex_col().flex_1().child(content);

        let dialog = div()
            .id("create-dialog")
            .occlude()
            .w(px(WIDTH))
            .max_w_full()
            .h(height)
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::edge())
            .shadow_2xl()
            .track_focus(&self.create.focus)
            .tab_group()
            .capture_action(cx.listener(|this, _: &crate::input::Down, window, cx| {
                if this.create.search.focus_handle(cx).is_focused(window) {
                    this.create_tab(false, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| match event.keystroke.key.as_str() {
                "tab" | "up" | "down" => {
                    this.create_tab(event.keystroke.modifiers.shift || event.keystroke.key == "up", window, cx);
                    cx.stop_propagation();
                }
                // With a text field focused, the field itself reports Enter.
                "enter" if this.create.focus.is_focused(window) => {
                    this.create_submit(cx);
                    cx.stop_propagation();
                }
                _ => {}
            }))
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(self.create_header(cx))
            .child(motion::appear(content, ("create-page", self.create.page_seq), motion::FAST, 0.));

        let scrim = div()
            .id("create-scrim")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .p(px(24.))
            .flex()
            .items_center()
            .justify_center()
            .bg(theme::hexa(0x000000, 0.62))
            .on_click(cx.listener(|this, _, _, cx| this.create_scrim_clicked(cx)))
            .child(motion::appear(dialog, ("create-in", self.create.open_seq), motion::MEDIUM, 12.));
        let scrim = motion::fade(scrim, ("create-scrim", self.create.open_seq), motion::MEDIUM);
        Some(deferred(scrim).with_priority(1).into_any_element())
    }

    /// Things that need the window: moving focus, and opening the chat that
    /// was just made once the store has heard of it.
    fn create_housekeeping(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.create.refocus_app {
            self.create.refocus_app = false;
            let handle = self.keyboard.create_return.take().unwrap_or_else(|| self.focus.clone());
            cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
        }
        if let Some(chat_id) = self.create.pending_open.filter(|id| self.store.chats.contains_key(id)) {
            self.create.pending_open = None;
            cx.defer_in(window, move |this, window, cx| this.select_chat(chat_id, window, cx));
        }
        if !self.create.open {
            return;
        }
        if self.create.focus_pending {
            self.create.focus_pending = false;
            let handle = match self.create.fields().first() {
                Some(field) => self.create.input(*field).focus_handle(cx),
                None => self.create.focus.clone(),
            };
            cx.defer_in(window, move |_, window, cx| window.focus(&handle, cx));
        }
        if self.create.rows_dirty {
            self.rebuild_create_rows(cx);
        }
    }

    fn create_header(&self, cx: &mut Context<Self>) -> Div {
        let page = self.create.page;
        let can_go_back = !matches!(page, Page::Start | Page::ChannelType);
        let back = if can_go_back {
            icon_button("create-back", ic::CHEVRON_LEFT, 30.)
                .when(self.create.busy, |b| b.opacity(0.4))
                .on_click(cx.listener(|this, _, _, cx| this.close_create(cx)))
                .into_any_element()
        } else {
            div().size(px(30.)).flex_none().into_any_element()
        };
        div()
            .h(px(54.))
            .w_full()
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .child(back)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_center()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(page.title()),
            )
            .child(
                icon_button("create-close", ic::CLOSE, 30.)
                    .when(self.create.busy, |b| b.opacity(0.4))
                    .on_click(cx.listener(|this, _, _, cx| this.create_close_clicked(cx))),
            )
    }

    /// The error line and the page's main button.
    fn create_footer(&self, label: impl Into<SharedString>, enabled: bool, cx: &mut Context<Self>) -> Div {
        let enabled = enabled && !self.create.busy;
        div()
            .w_full()
            .flex_none()
            .px(px(16.))
            .pt(px(12.))
            .pb(px(16.))
            .gap(px(10.))
            .flex()
            .flex_col()
            .children(self.create_error())
            .child(
                primary_button("create-primary", label, !enabled)
                    .when(enabled, |button| button.on_click(cx.listener(|this, _, _, cx| this.create_primary(cx)))),
            )
    }

    fn create_error(&self) -> Option<Div> {
        self.create.error.clone().map(|error| {
            div().px(px(16.)).text_size(px(13.)).line_height(px(18.)).text_color(theme::danger()).child(error)
        })
    }

    // -- people -----------------------------------------------------------------

    fn create_search_field(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let focused = self.create.search.read(cx).focus_handle(cx).is_focused(window);
        let has_query = !self.create.search.read(cx).is_empty();
        div().w_full().flex_none().px(px(16.)).pb(px(8.)).child(
            div()
                .h(px(36.))
                .pl(px(13.))
                .pr(px(9.))
                .gap(px(8.))
                .rounded_full()
                .bg(theme::field())
                .border_1()
                .border_color(if focused { theme::focus_ring(0.6) } else { theme::field() })
                .flex()
                .items_center()
                .child(icon(ic::SEARCH, 15., theme::text_faint()))
                .child(div().flex_1().min_w_0().child(self.create.search.clone()))
                .when(has_query, |field| {
                    field.child(
                        div()
                            .id("create-clear-search")
                            .size(px(18.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(theme::raised())
                            .hover(|s| s.bg(theme::badge_muted()))
                            .active(|s| s.opacity(0.7))
                            .child(icon(ic::CLOSE, 11., theme::text_dim()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.create.search.update(cx, |input, cx| input.clear(cx));
                                this.create.focus_pending = true;
                                this.create_search_changed(cx);
                            })),
                    )
                }),
        )
    }

    /// The scrolling list of people, or what to say when it is empty.
    fn create_people(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let create = &self.create;
        let count = create.rows.len();
        if count > 0 {
            return uniform_list(
                "create-people",
                count,
                cx.processor(move |this, range: Range<usize>, _window, cx| {
                    let rows = this.create.rows.get(range.clone()).map(|rows| rows.to_vec()).unwrap_or_default();
                    rows.into_iter()
                        .enumerate()
                        .map(|(offset, row)| this.create_row(range.start + offset, row, cx))
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&create.scroll)
            .flex_1()
            .min_h_0()
            .pb(px(8.))
            .into_any_element();
        }

        let query = create.query(cx);
        if !query.is_empty() {
            return if create.searching {
                let label = div().text_color(theme::text_faint()).child("Searching…");
                div()
                    .flex_1()
                    .min_h_0()
                    .pb(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(motion::pulse(label, "create-searching"))
                    .into_any_element()
            } else {
                empty_state(ic::SEARCH, "No results", format!("Nobody found for “{query}”. Try a name, a phone number or an @username."))
                    .into_any_element()
            };
        }
        if let Some(error) = create.contacts_error.clone() {
            return empty_state(ic::ALERT, "Couldn't load your contacts", error)
                .child(div().pt(px(8.)).child(pill(
                    "create-retry-contacts",
                    "Try again",
                    !create.contacts_loading,
                    cx.listener(|this, _, _, cx| this.load_contacts(cx)),
                )))
                .into_any_element();
        }
        if create.contacts.is_none() {
            let label = div().text_color(theme::text_faint()).child("Loading contacts…");
            return div()
                .flex_1()
                .min_h_0()
                .pb(px(40.))
                .flex()
                .items_center()
                .justify_center()
                .child(motion::pulse(label, "create-loading"))
                .into_any_element();
        }
        let detail = if create.page.picks_people() {
            "Search for someone by @username, or continue and invite people later."
        } else {
            "Add someone by phone number with New Contact, or search for an @username."
        };
        empty_state(ic::USER, "No contacts yet", detail).into_any_element()
    }

    fn create_row(&self, ix: usize, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let create = &self.create;
        let shell = |content: Stateful<Div>| div().h(px(ROW_HEIGHT)).w_full().px(px(8.)).child(content).into_any_element();
        let line = || {
            div()
                .id(("create-row", ix))
                .map(crate::ui::widgets::tab_button)
                .size_full()
                .px(px(8.))
                .gap(px(11.))
                .rounded(px(12.))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme::hover()))
                .active(|s| s.bg(theme::field()))
                .on_click(cx.listener(move |this, _, _, cx| this.create_activate(row, cx)))
        };
        match row {
            Row::Header(label) => div()
                .h(px(ROW_HEIGHT))
                .w_full()
                .px(px(24.))
                .pb(px(6.))
                .flex()
                .items_end()
                .text_size(px(11.5))
                .line_height(px(15.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_faint())
                .child(label.to_uppercase())
                .into_any_element(),
            Row::Person(user_id) => {
                let Some(user) = self.store.users.get(&user_id) else {
                    return div().h(px(ROW_HEIGHT)).into_any_element();
                };
                let is_contact = create.contacts.as_ref().is_some_and(|contacts| contacts.contains(&user_id));
                let online = user.status == Status::Online && !user.is_bot;
                let subtitle: SharedString = if user.is_bot {
                    "bot".into()
                } else if !is_contact && !user.username.is_empty() {
                    format!("@{}", user.username).into()
                } else {
                    util::last_seen(user.status).into()
                };
                let trailing: Option<AnyElement> = if create.page.picks_people() {
                    Some(tick(create.selected.contains(&user_id)).into_any_element())
                } else if create.opening == Some(user_id) {
                    Some(motion::dots(("create-opening", ix), theme::text_faint()))
                } else {
                    None
                };
                shell(
                    line()
                        .child(avatar(&self.store, user.photo, user.accent, &user.name, 38.))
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
                                        .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(user.name.clone()))
                                        .children(name_badges(&self.store, user.badges(), 13.)),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .line_height(px(17.))
                                        .text_color(if online { theme::accent() } else { theme::text_dim() })
                                        .truncate()
                                        .child(subtitle),
                                ),
                        )
                        .children(trailing),
                )
            }
            Row::Chat(chat_id) => {
                let Some(chat) = self.store.chats.get(&chat_id) else {
                    return div().h(px(ROW_HEIGHT)).into_any_element();
                };
                let kind = if chat.is_channel() { "channel" } else { "group" };
                shell(
                    line()
                        .child(avatar(&self.store, chat.photo, chat.accent, &chat.title, 38.))
                        .child(titled(chat.title.clone(), kind, theme::text_dim()))
                        .child(icon(if chat.is_channel() { ic::MEGAPHONE } else { ic::GROUP }, 15., theme::text_faint())),
                )
            }
        }
    }

    /// The people ticked so far, each removable with a click.
    fn create_chips(&self, removable: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.create.selected.is_empty() {
            return None;
        }
        let chips = self.create.selected.iter().enumerate().map(|(ix, &user_id)| {
            let user = self.store.users.get(&user_id);
            let name: SharedString = user.map(|u| u.first_name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "Someone".into());
            let chip = div()
                .id(("create-chip", ix))
                .map(crate::ui::widgets::tab_button)
                .h(px(28.))
                .pl(px(3.))
                .pr(px(if removable { 7. } else { 10. }))
                .gap(px(6.))
                .flex_none()
                .max_w(px(180.))
                .rounded_full()
                .bg(theme::raised())
                .flex()
                .items_center()
                .text_size(px(13.))
                .child(avatar(
                    &self.store,
                    user.and_then(|u| u.photo),
                    user.map(|u| u.accent).unwrap_or(0),
                    user.map(|u| u.name.as_ref()).unwrap_or("?"),
                    22.,
                ))
                .child(div().min_w_0().truncate().child(name));
            if removable {
                chip.cursor_pointer()
                    .hover(|s| s.bg(theme::badge_muted()))
                    .active(|s| s.opacity(0.75))
                    .child(icon(ic::CLOSE, 10., theme::text_dim()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_selected(user_id, cx)))
            } else {
                chip
            }
        });
        Some(
            div()
                .id("create-chips")
                .w_full()
                .flex_none()
                .max_h(px(98.))
                .overflow_y_scroll()
                .px(px(16.))
                .pb(px(10.))
                .gap(px(6.))
                .flex()
                .flex_wrap()
                .children(chips)
                .into_any_element(),
        )
    }

    // -- pages ------------------------------------------------------------------

    fn start_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let choice = |ix: usize, glyph: &'static str, color: u32, label: &'static str, page: Page, cx: &mut Context<Self>| {
            div()
                .id(("create-choice", ix))
                .map(crate::ui::widgets::tab_button)
                .flex_1()
                .h(px(92.))
                .gap(px(9.))
                .rounded(px(14.))
                .bg(theme::field())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .active(|s| s.opacity(0.8))
                .child(icon_tile(glyph, theme::hex(color), 38.))
                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(label))
                .on_click(cx.listener(move |this, _, _, cx| this.create_go(page, cx)))
        };
        let choices = div()
            .w_full()
            .flex_none()
            .px(px(16.))
            .pb(px(14.))
            .gap(px(8.))
            .flex()
            .child(choice(0, ic::GROUP, 0x34c759, "New Group", Page::GroupMembers, cx))
            .child(choice(1, ic::MEGAPHONE, 0xff9f0a, "New Channel", Page::ChannelDetails, cx))
            .child(choice(2, ic::USER_ADD, 0x3b8bff, "New Contact", Page::Contact, cx))
            .child(choice(3, ic::LOCK, 0x45d483, "Secret Chat", Page::SecretPeople, cx));

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(choices)
            .child(self.create_search_field(window, cx))
            .child(self.create_people(cx))
            .children(self.create_error().map(|error| div().flex_none().px(px(16.)).pt(px(8.)).pb(px(14.)).child(error)))
            .into_any_element()
    }

    /// Choosing someone to start a secret chat with.
    fn secret_people_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .px(px(16.))
                    .pb(px(10.))
                    .text_size(px(12.5))
                    .line_height(px(17.))
                    .text_color(theme::text_dim())
                    .child("End-to-end encrypted, kept on this Mac and their device only. Nothing can be forwarded out of it."),
            )
            .child(self.create_search_field(window, cx))
            .child(self.create_people(cx))
            .children(self.create_error().map(|error| div().flex_none().px(px(16.)).pt(px(8.)).pb(px(14.)).child(error)))
            .into_any_element()
    }

    /// Ticking people for a group or a channel.
    fn picker_page(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let count = self.create.selected.len();
        let label: SharedString = match (self.create.page, count, self.create.busy) {
            (Page::ChannelMembers, _, true) => "Adding…".into(),
            (Page::ChannelMembers, 0, _) => "Skip".into(),
            (Page::ChannelMembers, n, _) => format!("Add {}", plural(n, "Subscriber", "Subscribers")).into(),
            (_, 0, _) => "Continue Without Members".into(),
            (_, n, _) => format!("Continue with {}", plural(n, "Member", "Members")).into(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(self.create_chips(true, cx))
            .child(self.create_search_field(window, cx))
            .child(self.create_people(cx))
            .child(self.create_footer(label, true, cx))
            .into_any_element()
    }

    /// The round photo picker next to a name field.
    fn photo_well(&self, target: PhotoFor, cx: &mut Context<Self>) -> AnyElement {
        let photo = match target {
            PhotoFor::Group => self.create.group_photo.clone(),
            PhotoFor::Channel => self.create.channel_photo.clone(),
        };
        let chosen = photo.is_some();
        let face = match photo {
            Some(path) => img(PathBuf::from(path.as_ref()))
                .size(px(PHOTO_SIZE))
                .rounded_full()
                .object_fit(ObjectFit::Cover)
                .into_any_element(),
            None => div()
                .size(px(PHOTO_SIZE))
                .rounded_full()
                .bg(theme::field())
                .flex()
                .items_center()
                .justify_center()
                .child(icon(ic::CAMERA, 26., theme::accent()))
                .into_any_element(),
        };
        div()
            .id("create-photo")
            .size(px(PHOTO_SIZE))
            .flex_none()
            .relative()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.opacity(0.85))
            .active(|s| s.opacity(0.7))
            .child(face)
            .on_click(cx.listener(move |this, _, _, cx| this.pick_create_photo(target, cx)))
            .when(chosen, |well| {
                well.child(
                    div()
                        .id("create-photo-remove")
                        .absolute()
                        .right(px(-2.))
                        .bottom(px(-2.))
                        .size(px(24.))
                        .rounded_full()
                        .bg(theme::raised())
                        .border_2()
                        .border_color(theme::surface())
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme::badge_muted()))
                        .child(icon(ic::CLOSE, 10., theme::text()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_create_photo(target, None);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                )
            })
            .into_any_element()
    }

    /// Photo picker beside the name field, with a counter near the limit.
    fn identity_row(&self, target: PhotoFor, field: Field, cx: &mut Context<Self>) -> Div {
        let used = self.create.text(field, cx).trim().chars().count();
        let left = model::TITLE_LIMIT as i64 - used as i64;
        let name = row()
            .min_h(px(48.))
            .child(div().flex_1().min_w_0().child(self.create.input(field).clone()))
            .when(left <= 20, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(if left < 0 { theme::danger() } else { theme::text_faint() })
                        .child(left.to_string()),
                )
            })
            .into_any_element();
        div()
            .w_full()
            .flex_none()
            .gap(px(14.))
            .flex()
            .items_center()
            .child(self.photo_well(target, cx))
            .child(div().flex_1().min_w_0().child(card(vec![name])))
    }

    /// Scrolling body of a form page.
    fn form(&self, sections: Vec<AnyElement>) -> Stateful<Div> {
        div()
            .id(("create-form", self.create.page as usize))
            .w_full()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.))
            .pt(px(4.))
            .pb(px(4.))
            .gap(px(20.))
            .flex()
            .flex_col()
            .children(sections)
    }

    fn group_details_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let create = &self.create;
        let title = create.text(Field::GroupTitle, cx);
        let ready = model::title_problem(&title).is_none();

        let selected = create.auto_delete;
        let presets = div().w_full().p(px(3.)).rounded_full().bg(theme::field()).flex().children(
            model::AUTO_DELETE.into_iter().enumerate().map(|(ix, (seconds, label))| {
                let active = seconds == selected;
                div()
                    .id(("create-auto-delete", ix))
                    .map(crate::ui::widgets::tab_button)
                    .flex_1()
                    .h(px(30.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .map(|segment| {
                        if active {
                            segment.bg(theme::accent()).text_color(gpui::white())
                        } else {
                            segment
                                .text_color(theme::text_dim())
                                .cursor_pointer()
                                .hover(|s| s.text_color(theme::text()))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.create.auto_delete = seconds;
                                    cx.notify();
                                }))
                        }
                    })
                    .child(label)
            }),
        );
        let auto_delete = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(section_label("Auto-delete messages"))
            .child(presets)
            .child(footnote(if selected == 0 {
                "Messages stay until someone deletes them."
            } else {
                "New messages in this group disappear for everyone after this long."
            }));

        let count = create.selected.len();
        let members = div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(section_label(if count == 0 { "Members".to_string() } else { plural(count, "member", "members") }))
            .map(|members| match self.create_chips(false, cx) {
                Some(chips) => members.child(chips),
                None => members.child(
                    div()
                        .px(px(16.))
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .text_color(theme::text_dim())
                        .child("Just you for now. You can add people or share an invite link later."),
                ),
            });

        let label = if self.create.busy { "Creating…" } else { "Create Group" };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.form(vec![
                self.identity_row(PhotoFor::Group, Field::GroupTitle, cx).into_any_element(),
                auto_delete.into_any_element(),
                members.into_any_element(),
            ]))
            .child(self.create_footer(label, ready, cx))
            .into_any_element()
    }

    fn channel_details_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let create = &self.create;
        let title = create.text(Field::ChannelTitle, cx);
        let about_left = model::ABOUT_LIMIT as i64 - create.text(Field::ChannelAbout, cx).trim().chars().count() as i64;
        let ready = model::title_problem(&title).is_none() && about_left >= 0;

        let about = div()
            .w_full()
            .px(px(16.))
            .py(px(12.))
            .gap(px(12.))
            .flex()
            .items_start()
            .child(div().flex_1().min_w_0().child(create.channel_about.clone()))
            .when(about_left <= 40, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(if about_left < 0 { theme::danger() } else { theme::text_faint() })
                        .child(about_left.to_string()),
                )
            })
            .into_any_element();
        let description = section(
            Some("Description"),
            vec![about],
            Some(footnote("Channels broadcast your posts to any number of subscribers. You choose who can find it next.").into_any_element()),
        );

        let label = if self.create.busy { "Creating…" } else { "Create Channel" };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.form(vec![
                self.identity_row(PhotoFor::Channel, Field::ChannelTitle, cx).into_any_element(),
                description.into_any_element(),
            ]))
            .child(self.create_footer(label, ready, cx))
            .into_any_element()
    }

    fn channel_type_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let create = &self.create;
        let public = create.public;
        let option = |ix: usize, glyph: &'static str, color: u32, title: &'static str, detail: &'static str, value: bool, cx: &mut Context<Self>| {
            row()
                .id(("create-type", ix))
                .map(crate::ui::widgets::tab_button)
                .py(px(10.))
                .cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .child(icon_tile(glyph, theme::hex(color), 30.))
                .child(titled(title, detail, theme::text_dim()))
                .child(tick(public == value))
                .on_click(cx.listener(move |this, _, _, cx| this.set_channel_public(value, cx)))
                .into_any_element()
        };
        let kinds = section(
            None,
            vec![
                option(0, ic::LOCK, 0x8e8e93, "Private", "Only people with an invite link can join", false, cx),
                option(1, ic::GLOBE, 0x3b8bff, "Public", "Anyone can find it in search and join", true, cx),
            ],
            None,
        );

        let details = if public {
            let name = model::normalize_username(&create.text(Field::Username, cx));
            let (status, color): (SharedString, Rgba) = match &create.check {
                Check::Idle => (
                    "People can find and share the channel with this link. Use at least 5 letters, digits or underscores.".into(),
                    theme::text_faint(),
                ),
                Check::Checking => ("Checking…".into(), theme::text_faint()),
                Check::Available => (format!("t.me/{name} is available.").into(), theme::online()),
                Check::Problem(problem) => (problem.clone(), theme::danger()),
            };
            section(
                Some("Public link"),
                vec![
                    row()
                        .gap(px(1.))
                        .child(div().flex_none().text_color(theme::text_dim()).child("t.me/"))
                        .child(div().flex_1().min_w_0().child(create.username.clone()))
                        .into_any_element(),
                ],
                Some(footnote(status).text_color(color).into_any_element()),
            )
        } else {
            let line = match &create.link {
                Link::Ready(link) => row()
                    .child(icon(ic::LINK, 16., theme::text_faint()))
                    .child(div().flex_1().min_w_0().truncate().child(link.clone()))
                    .child(pill(
                        "create-copy-link",
                        if create.copied { "Copied" } else { "Copy" },
                        true,
                        cx.listener(|this, _, _, cx| this.copy_invite_link(cx)),
                    ))
                    .into_any_element(),
                Link::Failed(problem) => row()
                    .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(theme::danger()).child(problem.clone()))
                    .child(pill("create-retry-link", "Try again", true, cx.listener(|this, _, _, cx| this.load_invite_link(cx))))
                    .into_any_element(),
                Link::Unknown | Link::Loading => {
                    row().text_size(px(13.)).text_color(theme::text_faint()).child("Creating the link…").into_any_element()
                }
            };
            section(
                Some("Invite link"),
                vec![line],
                Some(footnote("Anyone with this link can join. You can copy it again or replace it later from the channel's info.").into_any_element()),
            )
        };

        let label = if self.create.busy { "Saving…" } else { "Next" };
        let ready = !public || self.create.username_ready(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.form(vec![kinds.into_any_element(), details.into_any_element()]))
            .child(self.create_footer(label, ready, cx))
            .into_any_element()
    }

    fn contact_page(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let create = &self.create;
        let ready = model::contact_ready(&create.text(Field::FirstName, cx), &create.text(Field::Phone, cx));
        let name = section(
            Some("Name"),
            vec![field_row("First name", create.first_name.clone()), field_row("Last name", create.last_name.clone())],
            None,
        );
        let phone = section(
            Some("Phone"),
            vec![field_row("Number", create.phone.clone())],
            Some(
                footnote("Include the country code, like +1 or +44. If they use Telegram, you can start chatting right away.")
                    .into_any_element(),
            ),
        );
        let label = if self.create.busy { "Adding…" } else { "Add Contact" };
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(self.form(vec![name.into_any_element(), phone.into_any_element()]))
            .child(self.create_footer(label, ready, cx))
            .into_any_element()
    }
}
