//! What the conversation extras draw: the pinned bar, the bars that replace
//! the composer, the mention list, and the dialogs over the window (forward
//! picker, invite preview, delete options).

use crate::theme::px;
use gpui::{
    AnyElement, Context, Div, ElementId, Focusable, FontWeight, MouseButton, MouseDownEvent, Rgba, SharedString, Stateful, Window,
    anchored, deferred, div, prelude::*,
};

use super::{BottomBar, Gone, logic};
use crate::{
    store::{Chat, ChatKind},
    theme,
    ui::{Hotline, motion, widgets::*},
    util,
};

/// "Today at 14:05", "December 24 at 09:00".
fn until_text(until: i32) -> String {
    format!("{} at {}", util::day_label(until as i64), util::clock(until as i64))
}

/// Soft accent pill used for the single action of a bottom bar.
pub(in crate::ui) fn bar_button(id: &'static str, label: impl Into<SharedString>, color: Rgba) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .px(px(18.))
        .h(px(36.))
        .rounded_full()
        .flex()
        .items_center()
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(Rgba { a: 0.1, ..color })
        .hover(move |s| s.bg(Rgba { a: 0.16, ..color }))
        .active(|s| s.opacity(0.75))
        .child(label.into())
}

/// Row of a dialog that acts when clicked.
pub(in crate::ui) fn dialog_row(id: &'static str, label: impl Into<SharedString>, danger: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .h(px(40.))
        .px(px(14.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if danger { theme::danger() } else { theme::text() })
        .bg(theme::overlay(0.05))
        .hover(|s| s.bg(theme::overlay(0.09)))
        .active(|s| s.bg(theme::overlay(0.13)))
        .child(label.into())
}

fn forward_option(id: &'static str, label: &'static str, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(36.))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .child(
            div()
                .flex_none()
                .size(px(18.))
                .rounded(px(5.))
                .border_1()
                .border_color(if on { theme::accent() } else { theme::text_dim() })
                .flex()
                .items_center()
                .justify_center()
                .when(on, |mark| mark.bg(theme::accent()).child(icon(ic::CHECK, 12., theme::hex(0xffffff)))),
        )
        .child(div().text_size(px(13.)).child(label))
}

/// Quiet "Unpin" beside a pinned message.
fn unpin_button(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .h(px(26.))
        .px(px(10.))
        .rounded_full()
        .flex()
        .items_center()
        .text_size(px(12.5))
        .text_color(theme::text_dim())
        .hover(|s| s.bg(theme::overlay(0.08)).text_color(theme::text()))
        .active(|s| s.opacity(0.7))
        .child("Unpin")
}

impl Hotline {
    // -- in and under the header --------------------------------------------

    /// What the pinned preview is made of, in the header's capsule or in the
    /// bar under a narrow header: the position among the pins, two lines of
    /// text, and the controls after them.
    fn pinned_parts(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<(AnyElement, AnyElement, Vec<AnyElement>)> {
        let (pin, ix, _) = self.shown_pin()?;
        // Counts the pins not loaded yet too.
        let count = self.pinned_count();
        let title: SharedString = if count > 1 {
            // Newest is #count, like the official apps number them.
            format!("Pinned message #{}", count.saturating_sub(ix)).into()
        } else {
            "Pinned message".into()
        };
        // One segment per pin, the shown one lit; the newest is at the bottom.
        let leading = if count > 1 {
            let (shown, lit) = logic::pin_segments(ix, count, 4);
            div()
                .flex_none()
                .w(px(3.))
                .h(px(30.))
                .gap(px(2.))
                .flex()
                .flex_col()
                .children((0..shown).map(|segment| {
                    div().flex_1().w_full().rounded_full().bg(if segment == lit { theme::accent() } else { theme::accent_alpha(0.3) })
                }))
                .into_any_element()
        } else {
            icon(ic::PIN, 16., theme::accent()).into_any_element()
        };
        let text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .truncate()
                    .text_size(px(12.5))
                    .line_height(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::accent())
                    .child(title),
            )
            .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme::text_dim()).child(pin.text.clone()));
        // Cycling to another pin slides its text in; opening a chat doesn't.
        motion::observe("pin-text", Some(pin.id as u64));
        let cycled = motion::recent("pin-text", motion::FAST)
            .flatten()
            .is_some_and(|previous| self.convo.pinned.iter().any(|p| p.id as u64 == previous));
        let text = if cycled {
            motion::appear(text, ElementId::NamedInteger("pin-text".into(), pin.id as u64), motion::FAST, 6.)
        } else {
            text.into_any_element()
        };
        let mut controls: Vec<AnyElement> = Vec::new();
        if count > 1 {
            // Several pins: the list of them all, where each can be unpinned.
            controls.push(
                icon_button("all-pins", ic::PIN_LIST, 30.)
                    .tooltip(tip("All Pinned Messages"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_pins(cx);
                    }))
                    .into_any_element(),
            );
        } else if self.can_pin_here(chat) {
            controls.push(
                unpin_button("unpin")
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.unpin_shown(cx);
                    }))
                    .into_any_element(),
            );
        }
        controls.push(
            icon_button("hide-pinned", ic::CLOSE, 28.)
                .tooltip(tip("Hide Pinned Message"))
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.hide_pinned(cx);
                }))
                .into_any_element(),
        );
        Some((leading, text, controls))
    }

    /// The pinned preview as the header's middle capsule. A click shows the
    /// pinned message and moves on to the next older one.
    pub(in crate::ui) fn render_pinned_capsule(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (leading, text, controls) = self.pinned_parts(chat, cx)?;
        let capsule = crate::ui::chat::header_capsule()
            .id("pinned-bar")
            .w_full()
            .max_w(px(480.))
            .min_w_0()
            .pl(px(16.))
            .pr(px(8.))
            .gap(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.085)))
            // Keep clicks on it from starting a window drag.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(leading)
            .child(div().flex_1().min_w_0().flex().child(text))
            .children(controls)
            .on_click(cx.listener(|this, _, _, cx| this.pinned_clicked(cx)));
        Some(capsule.into_any_element())
    }

    /// The pinned preview as a slim bar of its own, where the header is too
    /// narrow to hold it; clicking jumps to the message.
    pub(in crate::ui) fn render_pinned_bar(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (leading, text, controls) = self.pinned_parts(chat, cx)?;
        let bar = div()
            .id("pinned-bar")
            .flex_none()
            .h(px(46.))
            .pl(px(16.))
            .pr(px(8.))
            .gap(px(10.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::hairline())
            .cursor_pointer()
            .hover(|s| s.bg(theme::overlay(0.025)))
            .child(leading)
            .child(div().flex_1().min_w_0().flex().child(text))
            .children(controls)
            .on_click(cx.listener(|this, _, _, cx| this.pinned_clicked(cx)));
        Some(bar.into_any_element())
    }

    // -- in place of the composer -------------------------------------------

    /// The bar shown when the conversation has no composer: join, mute, or
    /// an explanation of why writing isn't possible.
    pub(in crate::ui) fn render_bottom_bar(&self, chat: &Chat, bar: BottomBar, cx: &mut Context<Self>) -> AnyElement {
        let chat_id = chat.id;
        let channel = chat.is_channel();
        let noun = if channel { "channel" } else { "group" };
        let quiet = |glyph: &'static str, text: SharedString| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .text_size(px(13.5))
                .text_color(theme::text_dim())
                .child(icon(glyph, 15., theme::text_faint()))
                .child(text)
        };
        let content: AnyElement = match bar {
            BottomBar::Composer => div().into_any_element(),
            BottomBar::Mute => {
                let muted = self.store.is_muted(chat);
                bar_button("channel-mute", if muted { "Unmute" } else { "Mute" }, theme::accent())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_mute(chat_id, cx)))
                    .into_any_element()
            }
            BottomBar::Join { request } => {
                if self.convo.joining == Some(chat_id) {
                    motion::pulse(quiet(ic::CLOCK, "Joining…".into()), "joining")
                } else {
                    let label = match (request, channel) {
                        (true, _) => "Request to Join",
                        (false, true) => "Join Channel",
                        (false, false) => "Join Group",
                    };
                    bar_button("join", label, theme::accent())
                        .on_click(cx.listener(move |this, _, _, cx| this.join_chat(chat_id, cx)))
                        .into_any_element()
                }
            }
            BottomBar::Restricted { until } => {
                let text: SharedString = if until > 0 {
                    format!("You can't send messages here until {}.", until_text(until)).into()
                } else if self.store.group(chat).is_some_and(|g| matches!(g.status, crate::store::Membership::Restricted { .. })) {
                    "The admins have restricted you from sending messages here.".into()
                } else {
                    "Sending messages isn't allowed in this group.".into()
                };
                quiet(ic::LOCK, text).into_any_element()
            }
            BottomBar::Gone(reason) => {
                let text: SharedString = match reason {
                    Gone::Left => format!("You left this {noun}.").into(),
                    Gone::Removed => format!("You were removed from this {noun}.").into(),
                    Gone::Banned { until } if until > 0 => {
                        format!("You are banned from this {noun} until {}.", until_text(until)).into()
                    }
                    Gone::Banned { .. } => format!("You were banned from this {noun}.").into(),
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(quiet(ic::BAN, text))
                    .child(
                        bar_button(
                            "delete-chat",
                            if self.convo.delete_chat_armed == Some(chat_id) { "Delete for good?" } else { "Delete chat" },
                            theme::danger(),
                        )
                            .on_click(cx.listener(move |this, _, _, cx| this.delete_chat(chat_id, cx))),
                    )
                    .into_any_element()
            }
            BottomBar::Upgraded { supergroup } => div()
                .flex()
                .items_center()
                .gap(px(14.))
                .child(quiet(ic::GROUP, "This group was upgraded to a supergroup.".into()))
                .when(supergroup != 0, |row| {
                    row.child(bar_button("open-upgraded", "Open it", theme::accent()).on_click(cx.listener(
                        move |this, _, window, cx| this.open_upgraded(supergroup, window, cx),
                    )))
                })
                .into_any_element(),
            BottomBar::TopicClosed => quiet(ic::LOCK, "This topic is closed. Only admins can write here.".into()).into_any_element(),
            BottomBar::Secret => self.render_secret_bar(chat, cx),
        };
        // Keyed by what it says, so a change (joined, restricted) eases in.
        // Opening another chat shows its bar at once.
        let key = (chat_id as u64) << 3 | match bar {
            BottomBar::Composer => 0,
            BottomBar::Mute => 1,
            BottomBar::Join { .. } => 2,
            BottomBar::Restricted { .. } => 3,
            BottomBar::Gone(_) => 4,
            BottomBar::Upgraded { .. } => 5,
            BottomBar::TopicClosed => 6,
            BottomBar::Secret => 7,
        };
        motion::observe("bottom-bar", Some(key));
        let content = div().flex().items_center().justify_center().child(content);
        let content = if motion::changed_in_place("bottom-bar", motion::FAST) {
            motion::appear(content, ElementId::NamedInteger("bottom-bar".into(), key), motion::FAST, 6.)
        } else {
            content.into_any_element()
        };
        div()
            .flex_none()
            .min_h(px(60.))
            .px(px(16.))
            .py(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .child(content)
            .into_any_element()
    }

    // -- above the composer -------------------------------------------------

    /// Members matching the "@name" being typed.
    pub(in crate::ui) fn render_mention_popup(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let popup = self.convo.mention.as_ref().filter(|p| !p.items.is_empty())?;
        let store = &self.store;
        let rows = popup.items.iter().enumerate().map(|(ix, item)| {
            let selected = ix == popup.selected;
            div()
                .id(("mention", ix))
                .h(px(40.))
                .px(px(8.))
                .gap(px(10.))
                .rounded(px(theme::RADIUS_MENU_ITEM))
                .flex()
                .items_center()
                .cursor_pointer()
                .when(selected, |row| row.bg(theme::overlay(0.09)))
                .hover(|s| s.bg(theme::overlay(0.09)))
                .active(|s| s.bg(theme::overlay(0.13)))
                .child(avatar(store, item.photo, item.accent, &item.name, 28.))
                .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(item.name.clone()))
                .when(!item.username.is_empty(), |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(13.))
                            .text_color(theme::text_dim())
                            .child(SharedString::from(format!("@{}", item.username))),
                    )
                })
                // Keep the caret in the composer: act on press, not on click.
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        window.prevent_default();
                        this.mention_pick(ix, cx);
                    }),
                )
        });
        let list = div()
            .mb(px(8.))
            .p(px(4.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_lg()
            .flex()
            .flex_col()
            .children(rows);
        Some(motion::appear(list, "mention-popup", motion::FAST, 8.))
    }

    /// The "@" button above jump-to-bottom: go to the next unread mention.
    pub(in crate::ui) fn render_mention_button(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        if chat.mentions <= 0 || self.store.open.as_ref().is_none_or(|o| o.thread.is_some()) {
            return None;
        }
        let button = div()
            .relative()
            .child(
                div()
                    .id("jump-mention")
                    .map(tab_button)
                    .tooltip(tip("Next Mention"))
                    .size(px(40.))
                    .rounded_full()
                    .bg(theme::raised())
                    .border_1()
                    .border_color(theme::edge())
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::badge_muted()))
                    .active(|s| s.opacity(0.75))
                    .child(icon(ic::AT, 19., theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| this.jump_to_mention(cx)))
                    // Right-click: mark every mention as read.
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _: &MouseDownEvent, _, cx| this.read_all_mentions(cx)),
                    ),
            )
            .child(div().absolute().top(px(-8.)).right(px(-4.)).child(badge(chat.mentions, false)));
        Some(motion::appear(button, "mention-jump-in", motion::FAST, 10.))
    }

    // -- dialogs ------------------------------------------------------------

    pub(in crate::ui) fn render_find_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let results = self.convo.find_results.as_ref()?;
        let active = super::find::searching(&results.query, results.sender, results.content);
        let day_text = results.day.map(|(start, _)| util::day_label(start as i64)).unwrap_or_default();
        let label = match super::find::find_status(results.loading, results.failed, active, results.day_empty, results.ids.is_empty(), results.current, results.total) {
            super::find::FindStatus::Searching => "Searching…".to_owned(),
            super::find::FindStatus::Retry => "Enter to retry".to_owned(),
            super::find::FindStatus::NoMessages => "No messages".to_owned(),
            super::find::FindStatus::NoMatches => "No matches".to_owned(),
            super::find::FindStatus::Count { shown, total } => {
                let more = results.day.is_some() && results.next != 0;
                if more { format!("{shown} of {total}+") } else { format!("{shown} of {total}") }
            }
            super::find::FindStatus::Idle => day_text.clone(),
        };
        let sender_name = results.sender_name.clone();
        let content = results.content;
        let has_day = results.day.is_some();
        let panel = self.convo.find_panel;
        let arrow = |older: bool, cx: &mut Context<Self>| {
            let (name, path) = if older {
                ("find-older", "icons/chevron-up.svg")
            } else {
                ("find-newer", ic::CHEVRON_DOWN)
            };
            let enabled = !results.loading && (results.failed || results.ids.len() > 1 || results.next != 0)
                && (older || results.current > 0 || results.next == 0);
            if enabled {
                icon_button(name, path, 28.)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.step_find(older, cx);
                        window.focus(&this.convo.find_input.focus_handle(cx), cx);
                    }))
                    .into_any_element()
            } else {
                div().size(px(28.)).flex_none().flex().items_center().justify_center()
                    .child(icon(path, 15., theme::text_faint())).into_any_element()
            }
        };
        let filtered = !sender_name.is_empty() || content != super::find::ContentFilter::Any || has_day;
        let chip = |id: &'static str, text: SharedString, clear: fn(&mut Hotline, &mut Context<Hotline>)| {
            div().id(id).h(px(22.)).min_w_0().max_w(px(160.)).flex_1().px(px(8.)).rounded_full()
                .flex().items_center().gap(px(4.))
                .bg(theme::accent_soft()).text_color(theme::accent()).text_size(px(12.)).cursor_pointer()
                .hover(|s| s.opacity(0.8))
                .child(div().min_w_0().flex_1().truncate().child(text))
                .child(icon(ic::CLOSE, 10., theme::accent()))
                .on_click(cx.listener(move |this, _, _, cx| clear(this, cx)))
                .into_any_element()
        };
        let tool = |id: &'static str, path: &'static str, on: bool, panel: super::FindPanel| {
            div().id(id).size(px(26.)).flex_none().rounded_full().flex().items_center().justify_center().cursor_pointer()
                .when(on, |b| b.bg(theme::accent_soft()))
                .hover(|s| s.bg(theme::overlay(0.08)))
                .child(icon(path, 14., if on { theme::accent() } else { theme::text_dim() }))
                .on_mouse_down(MouseButton::Left, cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.toggle_find_panel(panel, event.position, window, cx);
                }))
                .into_any_element()
        };
        let count = if has_day && !active && !results.day_empty && !results.loading && !results.failed { String::new() } else { label };
        let field = div()
            .flex().items_center().flex_1().min_w_0().h(px(32.))
            .rounded_full().bg(theme::field()).pl(px(12.)).pr(px(10.)).gap(px(8.))
            .child(icon(ic::SEARCH, 15., theme::text_dim()))
            .child(div().flex_1().min_w_0().child(self.convo.find_input.clone()))
            .when(!count.is_empty(), |row| {
                row.child(div().flex_none().text_color(theme::text_dim()).text_size(px(12.)).child(count))
            })
            .capture_action(cx.listener(|this, _: &crate::input::Newline, _, cx| {
                cx.stop_propagation();
                this.step_find(false, cx);
            }));
        let filters = filtered.then(|| {
            div().flex().items_center().w_full().min_w_0().h(px(super::FIND_FILTERS)).px(px(12.)).pb(px(4.)).gap(px(4.)).overflow_hidden()
                .when(!sender_name.is_empty(), |row| row.child(chip("find-sender-chip", sender_name.clone(), Hotline::clear_find_sender)))
                .when(content != super::find::ContentFilter::Any, |row| {
                    row.child(chip("find-content-chip", content.label().into(), Hotline::clear_find_content))
                })
                .when(has_day, |row| row.child(chip("find-day-chip", day_text.into(), Hotline::clear_find_day)))
        });
        Some(div().flex().flex_col().flex_none().w_full()
            .child(div().flex().items_center().flex_none().h(px(super::FIND_HEIGHT)).px(px(12.)).pb(px(6.)).gap(px(3.))
                .child(field)
                .child(tool("find-sender", ic::USER, results.sender.is_some() || panel == super::FindPanel::Sender, super::FindPanel::Sender))
                .child(tool("find-content", ic::IMAGE, content != super::find::ContentFilter::Any || panel == super::FindPanel::Content, super::FindPanel::Content))
                .child(tool("find-date", ic::CLOCK, has_day || panel == super::FindPanel::Date, super::FindPanel::Date))
                .child(arrow(true, cx))
                .child(arrow(false, cx))
                .child(icon_button("find-close", ic::CLOSE, 28.)
                    .on_click(cx.listener(|this, _, window, cx| this.close_find(window, cx)))))
            .children(filters)
            .children(self.render_find_panel(cx))
            .into_any_element())
    }

    fn render_find_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.convo.find_panel == super::FindPanel::Closed {
            return None;
        }
        let card = div().occlude()
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, window, cx| this.close_find(window, cx)))
            .rounded(px(theme::RADIUS_MENU)).bg(theme::raised()).border_1().border_color(theme::edge()).shadow_lg().p(px(4.));
        let body = match self.convo.find_panel {
            super::FindPanel::Closed => return None,
            super::FindPanel::Sender => {
                let rows = self.convo.find_senders.iter().enumerate().map(|(ix, person)| {
                    let name = person.name.clone();
                    div().id(("find-person", ix)).h(px(36.)).px(px(8.)).gap(px(8.)).rounded(px(theme::RADIUS_MENU_ITEM))
                        .flex().items_center().cursor_pointer()
                        .hover(|s| s.bg(theme::overlay(0.09)))
                        .child(avatar(&self.store, person.photo, person.accent, &name, 24.))
                        .child(div().min_w_0().truncate().text_size(px(13.)).child(name))
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.pick_find_sender(ix, window, cx);
                        }))
                        .into_any_element()
                });
                card.w(px(240.)).flex().flex_col().child(
                    div().id("find-anyone").h(px(32.)).px(px(8.)).rounded(px(theme::RADIUS_MENU_ITEM)).flex().items_center()
                        .text_size(px(13.)).text_color(theme::text_dim()).cursor_pointer()
                        .hover(|s| s.bg(theme::overlay(0.09)))
                        .child("Anyone")
                        .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            this.clear_find_sender(cx);
                            window.focus(&this.convo.find_input.focus_handle(cx), cx);
                        })),
                ).child(div().px(px(4.)).pb(px(4.)).child(self.convo.find_sender_input.clone()))
                .child(div().id("find-people").max_h(px(240.)).overflow_y_scroll().flex().flex_col().children(rows))
                .into_any_element()
            }
            super::FindPanel::Content => {
                let rows = super::find::ContentFilter::ALL.into_iter().enumerate().map(|(ix, filter)| {
                    let on = self.convo.find_results.as_ref().is_some_and(|r| r.content == filter);
                    div().id(("find-kind", ix)).h(px(32.)).px(px(8.)).rounded(px(theme::RADIUS_MENU_ITEM))
                        .flex().items_center().justify_between().cursor_pointer().text_size(px(13.))
                        .when(on, |row| row.text_color(theme::accent()))
                        .hover(|s| s.bg(theme::overlay(0.09)))
                        .child(filter.label())
                        .when(on, |row| row.child(icon(ic::CHECK, 14., theme::accent())))
                        .on_click(cx.listener(move |this, _, _, cx| this.set_find_content(filter, cx)))
                        .into_any_element()
                });
                card.w(px(168.)).flex().flex_col().children(rows).into_any_element()
            }
            super::FindPanel::Date => card.child(self.convo.find_calendar.render(
                |this, calendar, cx| {
                    this.convo.find_calendar = calendar;
                    cx.notify();
                },
                |this, start, end, cx| this.jump_find_day(start, end, cx),
                cx,
            )).into_any_element(),
        };
        let at = self.convo.find_popup_at;
        Some(deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(body)).with_priority(1).into_any_element())
    }

    /// Dialogs drawn over the whole window.
    pub(in crate::ui) fn render_convo_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.convo.delete.is_some() {
            Some(self.render_delete_dialog(cx))
        } else if self.convo.invite.is_some() {
            Some(self.render_invite(cx))
        } else if self.convo.forward.is_some() {
            Some(self.render_forward(window, cx))
        } else if self.convo.pins_open {
            Some(self.render_pins_dialog(window, cx))
        } else {
            None
        }
    }

    /// A card centered over a dimmed window; a click outside it runs `close`.
    pub(in crate::ui) fn dialog(
        &self,
        name: &'static str,
        card: Div,
        close: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let card = card
            .id(name)
            .track_focus(&self.keyboard.dialog).tab_group()
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::field())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let backdrop = div()
            .id("convo-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::hexa(0x000000, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, _: &MouseDownEvent, window, cx| close(this, window, cx)))
            .child(motion::appear(card, ElementId::Name(name.into()), motion::MEDIUM, 10.));
        motion::fade(backdrop, ElementId::Name(format!("{name}-backdrop").into()), motion::FAST)
    }

    /// Every pinned message of the conversation, newest first; a row shows
    /// its message in the chat.
    fn render_pins_dialog(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let convo = &self.convo;
        let can_unpin = self.store.chats.get(&convo.chat_id).is_some_and(|chat| self.can_pin_here(chat));
        let shown = self.shown_pin().map(|(pin, ..)| pin.id);
        let count = self.pinned_count();

        let mut rows: Vec<AnyElement> = convo
            .pinned
            .iter()
            .map(|pin| {
                let id = pin.id;
                let date: SharedString = format!("{} at {}", util::day_label(pin.date), util::clock(pin.date)).into();
                div()
                    .id(ElementId::NamedInteger("pin-row".into(), id as u64))
                    .map(crate::ui::widgets::tab_button)
                    .flex_none()
                    .h(px(52.))
                    .pl(px(12.))
                    .pr(px(6.))
                    .gap(px(12.))
                    .rounded(px(theme::RADIUS_INSET))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::overlay(0.07)))
                    .active(|s| s.bg(theme::overlay(0.11)))
                    // The one the header shows is the lit one.
                    .child(icon(ic::PIN, 16., if shown == Some(id) { theme::accent() } else { theme::text_faint() }))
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
                                    .gap(px(8.))
                                    .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(pin.sender.clone()))
                                    .child(div().flex_none().text_size(px(12.)).text_color(theme::text_faint()).child(date)),
                            )
                            .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme::text_dim()).child(pin.text.clone())),
                    )
                    .when(can_unpin, |row| {
                        row.child(unpin_button(ElementId::NamedInteger("pin-row-unpin".into(), id as u64)).on_click(cx.listener(
                            move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.unpin_message(id, cx);
                            },
                        )))
                    })
                    .on_click(cx.listener(move |this, _, _, cx| this.pins_jump(id, cx)))
                    .into_any_element()
            })
            .collect();
        // Telegram hands the pins out a page at a time.
        if convo.pinned_next != 0 {
            let busy = convo.pinned_more_busy;
            rows.push(
                div()
                    .id("pins-more")
                    .map(crate::ui::widgets::tab_button)
                    .flex_none()
                    .h(px(40.))
                    .rounded(px(theme::RADIUS_INSET))
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if busy { theme::text_faint() } else { theme::accent() })
                    .when(!busy, |row| row.cursor_pointer().hover(|s| s.bg(theme::overlay(0.07))).active(|s| s.opacity(0.75)))
                    .child(if busy { "Loading…" } else { "Show older pinned messages" })
                    .on_click(cx.listener(|this, _, _, cx| this.load_more_pinned(cx)))
                    .into_any_element(),
            );
        }

        let body: AnyElement = if rows.is_empty() {
            div()
                .h(px(120.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_faint())
                .child("No pinned messages")
                .into_any_element()
        } else {
            div()
                .id("pins-list")
                .min_h_0()
                .max_h(px(420.))
                .overflow_y_scroll()
                .track_scroll(&convo.pins_scroll)
                .px(px(8.))
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element()
        };
        let title: SharedString = match count {
            0 => "Pinned messages".into(),
            1 => "1 pinned message".into(),
            n => format!("{n} pinned messages").into(),
        };
        let card = div()
            .w(px(420.))
            .max_h(window.viewport_size().height - px(40.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(52.))
                    .flex_none()
                    .pl(px(18.))
                    .pr(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(icon_button("pins-close", ic::CLOSE, 32.).on_click(cx.listener(|this, _, _, cx| this.close_pins(cx)))),
            )
            .child(body);
        self.dialog("pins-dialog", card, |this, _, cx| this.close_pins(cx), cx)
    }

    fn render_delete_dialog(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(dialog) = &self.convo.delete else { return div().into_any_element() };
        let private = self.store.chats.get(&dialog.chat_id).is_some_and(|c| c.user_id().is_some());
        let detail: SharedString = if dialog.for_all && dialog.for_self {
            "Delete it for everyone in this chat, or only from your own history?".into()
        } else if private {
            "This can't be undone.".into()
        } else {
            "It will be deleted for everyone. This can't be undone.".into()
        };
        let card = div()
            .w(px(340.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Delete message?"))
            .child(div().pb(px(6.)).text_size(px(13.5)).text_color(theme::text_dim()).child(detail))
            .when(dialog.for_all, |card| {
                card.child(
                    dialog_row("delete-for-all", "Delete for everyone", true)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(true, cx))),
                )
            })
            .when(dialog.for_self, |card| {
                card.child(
                    dialog_row("delete-for-me", "Delete just for me", !dialog.for_all)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_delete(false, cx))),
                )
            })
            .when_some(dialog.sender.as_ref(), |card, (_, name)| {
                let label: SharedString =
                    if name.is_empty() { "Delete all from this member".into() } else { format!("Delete all from {name}").into() };
                card.child(
                    dialog_row("delete-all-from", label, true)
                        .on_click(cx.listener(|this, _, _, cx| this.confirm_delete_all_from_sender(cx))),
                )
            })
            .child(dialog_row("delete-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| this.close_delete(cx))));
        self.dialog("delete-dialog", card, |this, _, cx| this.close_delete(cx), cx)
    }

    fn render_invite(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(invite) = &self.convo.invite else { return div().into_any_element() };
        let kind = if invite.channel { "Channel" } else { "Group" };
        let about: SharedString = if invite.members > 0 {
            format!("{kind} · {}", util::members_label(invite.members, invite.channel)).into()
        } else {
            kind.into()
        };
        let label: SharedString = match (invite.busy, invite.request, invite.channel) {
            (true, _, _) => "Joining…".into(),
            (false, true, _) => "Request to Join".into(),
            (false, false, true) => "Join Channel".into(),
            (false, false, false) => "Join Group".into(),
        };
        let card = div()
            .w(px(340.))
            .p(px(22.))
            .flex()
            .flex_col()
            .items_center()
            .child(avatar(&self.store, invite.photo, invite.accent, &invite.title, 76.))
            .child(
                div()
                    .mt(px(14.))
                    .max_w_full()
                    .text_center()
                    .text_size(px(17.))
                    .line_height(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(invite.title.clone()),
            )
            .child(div().mt(px(2.)).text_size(px(13.)).text_color(theme::text_dim()).child(about))
            .when(!invite.description.is_empty(), |card| {
                card.child(
                    div()
                        .mt(px(12.))
                        .max_h(px(96.))
                        .overflow_hidden()
                        .text_center()
                        .text_size(px(13.5))
                        .text_color(theme::text_dim())
                        .child(invite.description.clone()),
                )
            })
            .when(invite.request, |card| {
                card.child(
                    div()
                        .mt(px(10.))
                        .text_center()
                        .text_size(px(12.5))
                        .text_color(theme::text_faint())
                        .child("An admin has to approve your request."),
                )
            })
            .when_some(invite.error.clone(), |card, error| {
                card.child(div().mt(px(10.)).text_center().text_size(px(13.)).text_color(theme::danger()).child(error))
            })
            .child(
                div()
                    .mt(px(18.))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(primary_button("invite-join", label, invite.busy).on_click(cx.listener(|this, _, _, cx| this.accept_invite(cx))))
                    .child(dialog_row("invite-cancel", "Cancel", false).rounded_full().on_click(cx.listener(|this, _, _, cx| this.close_invite(cx)))),
            );
        self.dialog("invite-dialog", card, |this, _, cx| this.close_invite(cx), cx)
    }

    fn render_forward(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(forward) = &self.convo.forward else { return div().into_any_element() };
        let store = &self.store;
        let shown = forward.shown();
        let focused = self.convo.forward_search.read(cx).focus_handle(cx).is_focused(window);

        let rows = shown.iter().enumerate().filter_map(|(ix, chat_id)| {
            let chat_id = *chat_id;
            let chat = store.chats.get(&chat_id)?;
            let saved = chat_id == store.me;
            let title: SharedString = if saved { "Saved Messages".into() } else { chat.title.clone() };
            let detail: SharedString = match chat.kind {
                _ if saved => "Keep it for yourself".into(),
                ChatKind::Private { user_id } | ChatKind::Secret { user_id } => {
                    if store.users.get(&user_id).is_some_and(|u| u.is_bot) { "bot".into() } else { "".into() }
                }
                ChatKind::Channel { .. } => "channel".into(),
                _ => "group".into(),
            };
            let picture = if saved { saved_avatar(38.) } else { avatar(store, chat.photo, chat.accent, &chat.title, 38.) };
            Some(
                div()
                    .id(ElementId::NamedInteger("forward-to".into(), chat_id as u64))
                    .flex_none()
                    .h(px(52.))
                    .px(px(8.))
                    .gap(px(11.))
                    .rounded(px(theme::RADIUS_INSET))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .when(ix == forward.selected, |row| row.bg(theme::overlay(0.07)))
                    .hover(|s| s.bg(theme::overlay(0.07)))
                    .active(|s| s.bg(theme::overlay(0.11)))
                    .child(picture)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                            .when(!detail.is_empty(), |col| {
                                col.child(div().truncate().text_size(px(12.5)).line_height(px(16.)).text_color(theme::text_dim()).child(detail))
                            }),
                    )
                    .when(self.forward_dest_chosen((chat_id, None)), |row| row.child(icon(ic::CHECK, 16., theme::accent())))
                    .on_click(cx.listener(move |this, _, _, cx| this.forward_to(chat_id, cx))),
            )
        });
        let mut rows: Vec<AnyElement> = rows.map(IntoElement::into_any_element).collect();
        // A forum was picked: its topics instead, General first.
        if let Some(forum) = forward.forum {
            let topics = self.forward_topics().unwrap_or_default();
            rows = topics
                .into_iter()
                .enumerate()
                .map(|(ix, topic)| {
                    div()
                        .id(ElementId::NamedInteger("forward-topic".into(), topic as u64))
                        .flex_none()
                        .h(px(44.))
                        .px(px(12.))
                        .gap(px(10.))
                        .rounded(px(theme::RADIUS_INSET))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .when(ix == forward.selected, |row| row.bg(theme::overlay(0.07)))
                        .hover(|s| s.bg(theme::overlay(0.07)))
                        .active(|s| s.bg(theme::overlay(0.11)))
                        .child(div().text_color(theme::text_faint()).child("#"))
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(self.topic_name(forum, topic)))
                        .when(self.forward_dest_chosen((forum, Some(topic))), |row| row.child(icon(ic::CHECK, 16., theme::accent())))
                        .on_click(cx.listener(move |this, _, _, cx| this.forward_toggle_topic(forum, topic, cx)))
                        .into_any_element()
                })
                .collect();
            if self.topics_pick_more(forum) {
                rows.push(
                    div()
                        .id("forward-more-topics")
                        .flex_none()
                        .p(px(12.))
                        .cursor_pointer()
                        .child("Load more topics")
                        .on_click(cx.listener(move |this, _, _, cx| this.topics_load_more(forum, cx)))
                        .into_any_element(),
                );
            }
        }

        let body: AnyElement = if forward.review {
            let hide = forward.hide_sender || forward.remove_caption;
            let lines: Vec<SharedString> = forward
                .items
                .iter()
                .take(3)
                .map(|item| logic::forward_line(item, hide, forward.remove_caption).into())
                .collect();
            let places: Vec<SharedString> = forward.dests.iter().take(4).map(|(chat, topic)| self.forward_place_name(*chat, *topic).into()).collect();
            let more = forward.dests.len().saturating_sub(places.len());
            let send_label: SharedString = if forward.error.is_some() { "Try again".into() } else { "Forward".into() };
            div()
                .px(px(18.))
                .pb(px(4.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(lines.into_iter().map(|line| div().truncate().text_size(px(13.)).text_color(theme::text_dim()).child(line)))
                .children(places.into_iter().map(|place| div().truncate().font_weight(FontWeight::MEDIUM).child(place)))
                .when(more > 0, |col| col.child(div().text_size(px(12.5)).text_color(theme::text_faint()).child(SharedString::from(format!("{more} more")))))
                .child(
                    forward_option("forward-hide-sender", "Hide sender", forward.hide_sender || forward.remove_caption)
                        .on_click(cx.listener(|this, _, _, cx| this.forward_toggle_hide(cx))),
                )
                .child(
                    forward_option("forward-remove-caption", "Remove caption", forward.remove_caption)
                        .on_click(cx.listener(|this, _, _, cx| this.forward_toggle_caption(cx))),
                )
                .child(primary_button("forward-send", send_label, forward.sending).on_click(cx.listener(|this, _, _, cx| this.forward_confirm(cx))))
                .into_any_element()
        } else if rows.is_empty() {
            let text = match forward.forum {
                Some(forum) if self.topics_pick_loading(forum) => "Loading topics…",
                Some(_) => "No topics found",
                None if forward.results.is_some() => "No chats found",
                None => "No chats to forward to yet",
            };
            div()
                .h(px(120.))
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_faint())
                .child(text)
                .into_any_element()
        } else {
            div()
                .id("forward-list")
                .min_h_0()
                .max_h(px(364.))
                .overflow_y_scroll()
                .track_scroll(&forward.scroll)
                .px(px(8.))
                .flex()
                .flex_col()
                .children(rows)
                .into_any_element()
        };

        let card = div()
            .w(px(400.))
            .max_h(window.viewport_size().height - px(40.))
            .pb(px(8.))
            .flex()
            .flex_col()
            .when(forward.sending, |card| card.opacity(0.7))
            .child(
                div()
                    .h(px(52.))
                    .flex_none()
                    .pl(px(18.))
                    .pr(px(10.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .min_w_0()
                            .when(forward.review || forward.forum.is_some(), |title| {
                                title.child(
                                    icon_button("forward-back", ic::CHEVRON_LEFT, 28.)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if this.convo.forward.as_ref().is_some_and(|f| f.review) {
                                                this.forward_leave_review(cx);
                                            } else {
                                                this.forward_back(cx);
                                            }
                                        })),
                                )
                            })
                            .child(div().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(if forward.review {
                                SharedString::from("Forward")
                            } else {
                                match forward.forum {
                                    Some(forum) => store.chats.get(&forum).map(|c| c.title.clone()).unwrap_or_else(|| "Choose a topic".into()),
                                    None if forward.ids.len() == 1 => "Forward message".into(),
                                    None => SharedString::from("Forward messages"),
                                }
                            })),
                    )
                    .child(icon_button("forward-close", ic::CLOSE, 32.).on_click(cx.listener(|this, _, window, cx| this.close_forward(window, cx)))),
            )
            .when(!forward.review, |card| card.child(
                div().flex_none().px(px(12.)).pb(px(10.)).child(
                    div()
                        .h(px(38.))
                        .px(px(12.))
                        .gap(px(8.))
                        .rounded_full()
                        .bg(theme::surface())
                        .border_1()
                        .border_color(if focused { theme::focus_ring(0.55) } else { theme::surface() })
                        .flex()
                        .items_center()
                        .child(icon(ic::SEARCH, 15., theme::text_faint()))
                        .child(div().flex_1().min_w_0().child(self.convo.forward_search.clone())),
                ),
            ))
            .when_some(forward.error.clone(), |card, error| {
                card.child(div().flex_none().px(px(18.)).pb(px(8.)).text_size(px(13.)).text_color(theme::danger()).child(error))
            })
            .child(body)
            .when(!forward.review && !forward.dests.is_empty(), |card| {
                let n = forward.dests.len();
                let label: SharedString = if n == 1 { "Review".into() } else { format!("Review · {n}").into() };
                card.child(
                    div().flex_none().px(px(12.)).pt(px(6.)).child(
                        primary_button("forward-review", label, false)
                            .on_click(cx.listener(|this, _, _, cx| this.forward_open_review(cx))),
                    ),
                )
            })
            // Arrow keys move through the list while the search field has focus.
            .capture_action(cx.listener(|this, _: &crate::input::Up, _, cx| {
                cx.stop_propagation();
                this.forward_move(-1, cx);
            }))
            .capture_action(cx.listener(|this, _: &crate::input::Down, _, cx| {
                cx.stop_propagation();
                this.forward_move(1, cx);
            }));
        self.dialog("forward-dialog", card, |this, window, cx| this.close_forward(window, cx), cx)
    }
}
