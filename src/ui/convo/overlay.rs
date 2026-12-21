//! What the conversation extras draw: the pinned bar, the bars that replace
//! the composer, the mention list, and the dialogs over the window (forward
//! picker, invite preview, delete options).

use crate::theme::px;
use gpui::{
    AnyElement, Context, Div, ElementId, Focusable, FontWeight, MouseButton, MouseDownEvent, Rgba, SharedString, Stateful, Window,
    div, prelude::*,
};

use super::{BottomBar, Gone};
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
        .text_color(if danger { theme::DANGER } else { theme::TEXT })
        .bg(theme::hexa(0xffffff, 0.05))
        .hover(|s| s.bg(theme::hexa(0xffffff, 0.09)))
        .active(|s| s.bg(theme::hexa(0xffffff, 0.13)))
        .child(label.into())
}

impl Hotline {
    // -- under the header ---------------------------------------------------

    /// Slim bar showing the pinned message; clicking jumps to it.
    pub(in crate::ui) fn render_pinned_bar(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (pin, ix, count) = self.shown_pin()?;
        let title: SharedString = if count > 1 {
            // Newest is #count, like the official apps number them.
            format!("Pinned message #{}", count - ix).into()
        } else {
            "Pinned message".into()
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
                    .text_color(theme::ACCENT)
                    .child(title),
            )
            .child(div().truncate().text_size(px(13.)).line_height(px(18.)).text_color(theme::TEXT_DIM).child(pin.text.clone()));
        // Cycling to another pin slides its text in.
        let text = motion::appear(text, ElementId::NamedInteger("pin-text".into(), pin.id as u64), motion::FAST, 6.);
        let can_unpin = self.can_pin_here(chat);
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
            .border_color(theme::HAIRLINE)
            .cursor_pointer()
            .hover(|s| s.bg(theme::hexa(0xffffff, 0.025)))
            .child(icon(ic::PIN, 16., theme::ACCENT))
            .child(div().flex_1().min_w_0().flex().child(text))
            .when(can_unpin, |bar| {
                bar.child(
                    div()
                        .id("unpin")
                        .h(px(26.))
                        .px(px(10.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .text_size(px(12.5))
                        .text_color(theme::TEXT_DIM)
                        .hover(|s| s.bg(theme::hexa(0xffffff, 0.08)).text_color(theme::TEXT))
                        .active(|s| s.opacity(0.7))
                        .child("Unpin")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.unpin_shown(cx);
                        })),
                )
            })
            .child(icon_button("hide-pinned", ic::CLOSE, 28.).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.hide_pinned(cx);
            })))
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
                .text_color(theme::TEXT_DIM)
                .child(icon(glyph, 15., theme::TEXT_FAINT))
                .child(text)
        };
        let content: AnyElement = match bar {
            BottomBar::Composer => div().into_any_element(),
            BottomBar::Mute => {
                let muted = self.store.is_muted(chat);
                bar_button("channel-mute", if muted { "Unmute" } else { "Mute" }, theme::ACCENT)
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
                    bar_button("join", label, theme::ACCENT)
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
                            theme::DANGER,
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
                    row.child(bar_button("open-upgraded", "Open it", theme::ACCENT).on_click(cx.listener(
                        move |this, _, window, cx| this.open_upgraded(supergroup, window, cx),
                    )))
                })
                .into_any_element(),
            BottomBar::TopicClosed => quiet(ic::LOCK, "This topic is closed. Only admins can write here.".into()).into_any_element(),
            BottomBar::Secret => self.render_secret_bar(chat, cx),
        };
        // Keyed by what it says, so a change (joined, restricted) eases in.
        let key = match bar {
            BottomBar::Composer => 0,
            BottomBar::Mute => 1,
            BottomBar::Join { .. } => 2,
            BottomBar::Restricted { .. } => 3,
            BottomBar::Gone(_) => 4,
            BottomBar::Upgraded { .. } => 5,
            BottomBar::TopicClosed => 6,
            BottomBar::Secret => 7,
        };
        div()
            .flex_none()
            .min_h(px(60.))
            .px(px(16.))
            .py(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .child(motion::appear(
                div().flex().items_center().justify_center().child(content),
                ElementId::NamedInteger("bottom-bar".into(), (chat_id as u64) << 3 | key),
                motion::FAST,
                6.,
            ))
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
                .when(selected, |row| row.bg(theme::hexa(0xffffff, 0.09)))
                .hover(|s| s.bg(theme::hexa(0xffffff, 0.09)))
                .active(|s| s.bg(theme::hexa(0xffffff, 0.13)))
                .child(avatar(store, item.photo, item.accent, &item.name, 28.))
                .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(item.name.clone()))
                .when(!item.username.is_empty(), |row| {
                    row.child(
                        div()
                            .flex_none()
                            .text_size(px(13.))
                            .text_color(theme::TEXT_DIM)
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
            .bg(theme::RAISED)
            .border_1()
            .border_color(theme::EDGE)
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
                    .size(px(40.))
                    .rounded_full()
                    .bg(theme::RAISED)
                    .border_1()
                    .border_color(theme::EDGE)
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::BADGE_MUTED))
                    .active(|s| s.opacity(0.75))
                    .child(icon(ic::AT, 19., theme::TEXT))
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

    /// Dialogs drawn over the whole window.
    pub(in crate::ui) fn render_convo_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.convo.delete.is_some() {
            Some(self.render_delete_dialog(cx))
        } else if self.convo.invite.is_some() {
            Some(self.render_invite(cx))
        } else if self.convo.forward.is_some() {
            Some(self.render_forward(window, cx))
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
            .bg(theme::FIELD)
            .border_1()
            .border_color(theme::EDGE)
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
            .child(div().pb(px(6.)).text_size(px(13.5)).text_color(theme::TEXT_DIM).child(detail))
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
            .child(div().mt(px(2.)).text_size(px(13.)).text_color(theme::TEXT_DIM).child(about))
            .when(!invite.description.is_empty(), |card| {
                card.child(
                    div()
                        .mt(px(12.))
                        .max_h(px(96.))
                        .overflow_hidden()
                        .text_center()
                        .text_size(px(13.5))
                        .text_color(theme::TEXT_DIM)
                        .child(invite.description.clone()),
                )
            })
            .when(invite.request, |card| {
                card.child(
                    div()
                        .mt(px(10.))
                        .text_center()
                        .text_size(px(12.5))
                        .text_color(theme::TEXT_FAINT)
                        .child("An admin has to approve your request."),
                )
            })
            .when_some(invite.error.clone(), |card, error| {
                card.child(div().mt(px(10.)).text_center().text_size(px(13.)).text_color(theme::DANGER).child(error))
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
                    .when(ix == forward.selected, |row| row.bg(theme::hexa(0xffffff, 0.07)))
                    .hover(|s| s.bg(theme::hexa(0xffffff, 0.07)))
                    .active(|s| s.bg(theme::hexa(0xffffff, 0.11)))
                    .child(picture)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                            .when(!detail.is_empty(), |col| {
                                col.child(div().truncate().text_size(px(12.5)).line_height(px(16.)).text_color(theme::TEXT_DIM).child(detail))
                            }),
                    )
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
                        .when(ix == forward.selected, |row| row.bg(theme::hexa(0xffffff, 0.07)))
                        .hover(|s| s.bg(theme::hexa(0xffffff, 0.07)))
                        .active(|s| s.bg(theme::hexa(0xffffff, 0.11)))
                        .child(div().text_color(theme::TEXT_FAINT).child("#"))
                        .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(self.topic_name(forum, topic)))
                        .on_click(cx.listener(move |this, _, _, cx| this.forward_send(forum, Some(topic), cx)))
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

        let body: AnyElement = if rows.is_empty() {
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
                .text_color(theme::TEXT_FAINT)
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
                            .when(forward.forum.is_some(), |title| {
                                title.child(
                                    icon_button("forward-back", ic::CHEVRON_LEFT, 28.)
                                        .on_click(cx.listener(|this, _, _, cx| this.forward_back(cx))),
                                )
                            })
                            .child(div().truncate().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(match forward.forum {
                                Some(forum) => store.chats.get(&forum).map(|c| c.title.clone()).unwrap_or_else(|| "Choose a topic".into()),
                                None if forward.ids.len() == 1 => "Forward message".into(),
                                None => SharedString::from("Forward messages"),
                            })),
                    )
                    .child(icon_button("forward-close", ic::CLOSE, 32.).on_click(cx.listener(|this, _, window, cx| this.close_forward(window, cx)))),
            )
            .child(
                div().flex_none().px(px(12.)).pb(px(10.)).child(
                    div()
                        .h(px(38.))
                        .px(px(12.))
                        .gap(px(8.))
                        .rounded_full()
                        .bg(theme::SURFACE)
                        .border_1()
                        .border_color(if focused { theme::hexa(0x4c8dff, 0.55) } else { theme::SURFACE })
                        .flex()
                        .items_center()
                        .child(icon(ic::SEARCH, 15., theme::TEXT_FAINT))
                        .child(div().flex_1().min_w_0().child(self.convo.forward_search.clone())),
                ),
            )
            .when_some(forward.error.clone(), |card, error| {
                card.child(div().flex_none().px(px(18.)).pb(px(8.)).text_size(px(13.)).text_color(theme::DANGER).child(error))
            })
            .child(body)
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
