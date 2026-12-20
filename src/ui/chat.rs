//! Right column: chat header, message list, composer, plus overlays
//! (context menu, photo viewer).

use std::{cell::Cell, path::PathBuf};

use gpui::{
    AnyElement, Focusable, Context, Div, DragMoveEvent, ElementId, ExternalPaths, FontWeight, MouseButton,
    MouseDownEvent, ObjectFit, Rgba, SharedString, Stateful, Window, anchored, deferred, div, img,
    list, prelude::*, px,
};

use super::{Hotline, Menu, MenuTarget, auth::drag_strip, motion, widgets::*};
use crate::{
    store::{Chat, ChatKind, Content, Message, Picture, Sender, Sending, Store, preview_text},
    theme, util,
};

const BUBBLE_MAX: f32 = 460.;
const MEDIA_MAX_W: f32 = 320.;
const MEDIA_MAX_H: f32 = 380.;
const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "🔥", "😮", "😢"];

thread_local! {
    /// The open chat and its newest message as of the last render, to tell a
    /// message that just arrived from history that was merely loaded.
    static TAIL: Cell<Option<(i64, i64)>> = const { Cell::new(None) };
}

impl Hotline {
    /// Note what changed since the last render that should animate: which chat
    /// is open, and which messages just arrived in it. Called once per render.
    pub(super) fn track_motion(&self) {
        let open = self.store.open.as_ref();
        motion::observe("open-chat", open.map(|o| o.chat_id as u64));

        let tail = open.and_then(|o| o.messages.last().map(|m| (o.chat_id, m.id)));
        let previous = TAIL.replace(tail);
        let (Some(open), Some((chat_id, last)), Some((previous_chat, previous_last))) = (open, tail, previous) else {
            return;
        };
        // Opening a chat or loading older history never moves the tail of the
        // same chat, so neither is mistaken for an arrival.
        if chat_id != previous_chat || last == previous_last {
            return;
        }
        match open.index_of(previous_last) {
            // Everything after the old tail is new. A burst (say, after the
            // window was hidden) animates only its last few messages.
            Some(ix) => {
                for message in open.messages[ix + 1..].iter().rev().take(4) {
                    motion::mark_fresh(message.id);
                }
            }
            // The old tail is gone. Usually that is our own message swapping
            // its temporary id for the final one: carry its animation over.
            None => {
                let Some(message) = open.messages.last() else { return };
                if message.outgoing && message.sending != Sending::Pending {
                    motion::carry_fresh(previous_last, message.id);
                } else if last > previous_last {
                    motion::mark_fresh(message.id);
                }
            }
        }
    }

    pub(super) fn render_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // A file drag that left the window ends without a final move event.
        if self.drop_hover && !cx.has_active_drag() {
            self.drop_hover = false;
        }
        // Transparent: the shell draws the panel this sits on.
        let pane = div().flex_1().h_full().min_w_0().flex().flex_col().relative();
        let Some(open) = &self.store.open else {
            let keycap = |keys: &'static str, label: &'static str| {
                div()
                    .h(px(26.))
                    .pl(px(9.))
                    .pr(px(11.))
                    .gap(px(7.))
                    .rounded_full()
                    .bg(theme::FIELD)
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .child(div().text_color(theme::TEXT_DIM).font_weight(FontWeight::MEDIUM).child(keys))
                    .child(div().text_color(theme::TEXT_FAINT).child(label))
            };
            let empty = pane.child(drag_strip()).child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .pb(px(48.))
                    .child(
                        div()
                            .size(px(72.))
                            .rounded(px(24.))
                            .bg(theme::ACCENT_SOFT)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic::BOLT, 32., theme::ACCENT)),
                    )
                    .child(
                        div()
                            .mt(px(18.))
                            .text_size(px(16.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("No chat selected"),
                    )
                    .child(div().mt(px(4.)).text_color(theme::TEXT_DIM).child("Select a chat to start messaging"))
                    .child(
                        div()
                            .mt(px(18.))
                            .flex()
                            .gap(px(8.))
                            .child(keycap("⌘K", "Search"))
                            .child(keycap("⌥↑ ⌥↓", "Switch chats")),
                    ),
            );
            return motion::appear(empty, "chat-empty", motion::MEDIUM, 8.);
        };
        let chat_id = open.chat_id;
        let Some(chat) = self.store.chats.get(&chat_id) else {
            return pane.child(drag_strip()).into_any_element();
        };

        let messages: AnyElement = if open.messages.is_empty() {
            let loading = !open.reached_top;
            let label = div().text_color(theme::TEXT_FAINT).child(if loading { "Loading…" } else { "No messages here yet" });
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(if loading { motion::pulse(label, "history-loading") } else { label.into_any_element() })
                .into_any_element()
        } else {
            list(open.list.clone(), cx.processor(|this, ix: usize, _window, cx| this.render_message(ix, cx)))
                .flex_1()
                .w_full()
                .into_any_element()
        };

        // Jump-to-bottom floats up into place when the user scrolls away.
        let jump = (!self.at_bottom && !open.messages.is_empty()).then(|| {
            let button = div()
                .relative()
                .child(
                    div()
                        .id("jump")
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
                        .child(icon(ic::CHEVRON_DOWN, 20., theme::TEXT))
                        .on_click(cx.listener(|this, _, _, cx| this.scroll_to_bottom(cx))),
                )
                .when(chat.unread > 0, |wrap| {
                    wrap.child(div().absolute().top(px(-8.)).right(px(-4.)).child(badge(chat.unread, false)))
                });
            div().absolute().right(px(18.)).bottom(px(80.)).child(motion::appear(button, "jump-in", motion::FAST, 10.))
        });

        // Toast for errors and confirmations: drops in from under the header.
        // Keyed by its sequence number so a new notice animates again.
        let notice = self.notice.clone().map(|text| {
            let toast = div()
                .max_w(px(460.))
                .px(px(16.))
                .py(px(8.))
                .rounded(px(theme::RADIUS_TOAST))
                .bg(theme::RAISED)
                .border_1()
                .border_color(theme::EDGE)
                .shadow_lg()
                .text_size(px(13.))
                .child(text);
            div().absolute().top(px(70.)).left_0().w_full().px(px(16.)).flex().justify_center().child(motion::appear(
                toast,
                ElementId::NamedInteger("notice-in".into(), self.notice_seq),
                motion::MEDIUM,
                -10.,
            ))
        });

        // Shown while files are dragged over the conversation.
        let drop_target = self.drop_hover.then(|| {
            let target: SharedString = if chat_id == self.store.me {
                "Files go to Saved Messages".into()
            } else {
                format!("Files go to {}", chat.title).into()
            };
            motion::fade(
                div().absolute().top_0().left_0().size_full().p(px(10.)).child(
                    div()
                        .size_full()
                        .rounded(px(theme::RADIUS_PANEL - 6.))
                        .bg(theme::hexa(0x0c0c0e, 0.88))
                        .border_2()
                        .border_color(theme::hexa(0x3b8bff, 0.55))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .size(px(64.))
                                .rounded_full()
                                .bg(theme::ACCENT_SOFT)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(ic::ATTACH, 28., theme::ACCENT)),
                        )
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child("Drop to send"))
                        .child(div().text_size(px(13.)).text_color(theme::TEXT_DIM).child(target)),
                ),
                "drop-in",
                motion::FAST,
            )
        });

        let pane = pane
            .child(self.render_header(chat, cx))
            .children(notice)
            .child(messages)
            .child(self.render_composer(chat, window, cx))
            .children(jump)
            .children(drop_target)
            .on_drag_move::<ExternalPaths>(cx.listener(|this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let inside = event.bounds.contains(&event.event.position);
                if this.drop_hover != inside {
                    this.drop_hover = inside;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| this.dropped(paths, cx)));

        // Switching chats: the whole conversation fades and rises in.
        motion::appear(pane, ElementId::NamedInteger("conversation".into(), chat_id as u64), motion::MEDIUM, 8.)
    }

    fn render_header(&self, chat: &Chat, _cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let saved = chat.id == store.me;
        let title: SharedString = if saved { "Saved Messages".into() } else { chat.title.clone() };

        let typing = store.typing_text(chat.id);
        let is_typing = typing.is_some();
        let (subtitle, highlight): (SharedString, bool) = if let Some(typing) = typing {
            (typing, true)
        } else {
            match chat.kind {
                _ if saved => ("".into(), false),
                ChatKind::Private { user_id } | ChatKind::Secret { user_id } => match store.users.get(&user_id) {
                    Some(user) if user.is_bot => ("bot".into(), false),
                    Some(user) if user.is_deleted => ("".into(), false),
                    Some(user) => (
                        util::last_seen(user.status).into(),
                        user.status == crate::store::Status::Online,
                    ),
                    None => ("".into(), false),
                },
                ChatKind::BasicGroup { id } => (member_text(store.member_counts.get(&id), false), false),
                ChatKind::Supergroup { id } => (member_text(store.member_counts.get(&-id), false), false),
                ChatKind::Channel { id } => (member_text(store.member_counts.get(&-id), true), false),
            }
        };

        let picture = if saved { saved_avatar(38.) } else { avatar(store, chat.photo, chat.accent, &chat.title, 38.) };
        let (premium, verified) = store.chat_badges(chat);
        drag_strip()
            .h(px(60.))
            .px(px(16.))
            .gap(px(12.))
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme::HAIRLINE)
            .child(picture)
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
                            .gap(px(5.))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(title))
                            .children(name_badges(premium, verified, 15.)),
                    )
                    .when(!subtitle.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12.5))
                                .line_height(px(16.))
                                .text_color(if highlight { theme::ACCENT } else { theme::TEXT_DIM })
                                // Rippling dots for as long as someone is typing.
                                .when(is_typing, |line| line.child(motion::dots("typing-dots", theme::ACCENT)))
                                .child(div().min_w_0().truncate().child(subtitle)),
                        )
                    }),
            )
            .when(store.is_muted(chat), |bar| bar.child(icon(ic::MUTE, 16., theme::TEXT_FAINT)))
            .into_any_element()
    }

    fn render_composer(&self, chat: &Chat, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let chat_id = chat.id;

        // Read-only channels get a mute toggle instead of a text box.
        if let ChatKind::Channel { id } = chat.kind {
            if !store.can_post.get(&id).copied().unwrap_or(false) {
                let muted = store.is_muted(chat);
                return div()
                    .flex_none()
                    .h(px(60.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("channel-mute")
                            .px(px(18.))
                            .h(px(36.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .text_color(theme::ACCENT)
                            .font_weight(FontWeight::MEDIUM)
                            .cursor_pointer()
                            .bg(theme::hexa(0x3b8bff, 0.1))
                            .hover(|s| s.bg(theme::ACCENT_SOFT))
                            .active(|s| s.opacity(0.75))
                            .child(if muted { "Unmute" } else { "Mute" })
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_mute(chat_id, cx))),
                    )
                    .into_any_element();
            }
        }

        let focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let empty = self.composer.read(cx).is_empty();

        let context = self.editing.or(self.reply_to).and_then(|id| store.find_message(id)).map(|message| {
            let editing = self.editing.is_some();
            let label: SharedString = if editing {
                "Edit message".into()
            } else {
                format!("Reply to {}", display_sender(store, message)).into()
            };
            let bar = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(10.))
                .pr(px(4.))
                .pb(px(8.))
                .child(icon(if editing { ic::EDIT } else { ic::REPLY }, 18., theme::ACCENT))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(10.))
                        .pr(px(10.))
                        .py(px(4.))
                        .rounded(px(theme::RADIUS_INSET))
                        .bg(theme::hexa(0x3b8bff, 0.1))
                        .border_l_2()
                        .border_color(theme::ACCENT)
                        .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::ACCENT).child(label))
                        .child(div().truncate().text_size(px(13.)).text_color(theme::TEXT_DIM).child(preview_text(&message.content))),
                )
                .child(icon_button("cancel-context", ic::CLOSE, 30.).on_click(cx.listener(|this, _, _, cx| this.cancel_compose_mode(cx))));
            // Rises into place; replays when the target message or mode changes.
            let key = message.id as u64 ^ if editing { 1 << 63 } else { 0 };
            motion::appear(bar, ElementId::NamedInteger("compose-context".into(), key), motion::FAST, 8.)
        });

        div()
            .flex_none()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(12.))
            .children(context)
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(icon_button("attach", ic::ATTACH, 40.).on_click(cx.listener(|this, _, _, cx| this.pick_files(cx))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(40.))
                            .px(px(14.))
                            .py(px(9.))
                            .rounded(px(20.))
                            .bg(theme::FIELD)
                            .border_1()
                            .border_color(if focused { theme::hexa(0x4c8dff, 0.55) } else { theme::FIELD })
                            .text_size(px(14.5))
                            .line_height(px(20.))
                            .child(self.composer.clone()),
                    )
                    .child(
                        div()
                            .id("send")
                            .size(px(40.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|button| {
                                if empty {
                                    button.bg(theme::FIELD).child(icon(ic::SEND, 18., theme::TEXT_FAINT))
                                } else {
                                    button
                                        .bg(theme::accent_gradient())
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .active(|s| s.opacity(0.7))
                                        .child(icon(if self.editing.is_some() { ic::CHECK } else { ic::SEND }, 18., gpui::white()))
                                }
                            })
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
            .into_any_element()
    }

    // -- messages -----------------------------------------------------------

    fn render_message(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let empty = || div().into_any_element();
        let Some(open) = &store.open else { return empty() };
        let Some(message) = open.messages.get(ix) else { return empty() };
        let Some(chat) = store.chats.get(&open.chat_id) else { return empty() };

        let previous = ix.checked_sub(1).and_then(|i| open.messages.get(i));
        let next = open.messages.get(ix + 1);
        let new_day = previous.is_none_or(|p| !util::same_day(p.date, message.date));
        let joins = |a: &Message, b: &Message| {
            a.sender == b.sender
                && a.outgoing == b.outgoing
                && !a.is_service()
                && !b.is_service()
                && (b.date - a.date).abs() < 300
                && util::same_day(a.date, b.date)
        };
        let first_in_group = previous.is_none_or(|p| !joins(p, message));
        let last_in_group = next.is_none_or(|n| !joins(message, n));

        let mut column = div()
            .w_full()
            .px(px(16.))
            .pt(px(if first_in_group { 8. } else { 2. }))
            .when(next.is_none(), |c| c.pb(px(10.)))
            .flex()
            .flex_col();

        if ix == 0 && open.reached_top {
            column = column.pt(px(16.));
        }
        if new_day {
            column = column.child(pill(util::day_label(message.date)).mb(px(8.)).mt(px(4.)));
        }

        if let Content::Service(text) = &message.content {
            let line: SharedString = if chat.is_channel() || text.contains("joined the group") || text.contains("was created") {
                text.clone()
            } else {
                let who = display_sender(store, message);
                if who.is_empty() { text.clone() } else { format!("{who}: {text}").into() }
            };
            return column.child(arrive(pill(line), message.id)).into_any_element();
        }

        // Channels show every post on the left, like a feed.
        let outgoing = message.outgoing && !chat.is_channel();
        let show_avatars = chat.is_group() && !outgoing;
        let bubble = self.render_bubble(chat, message, outgoing, first_in_group && show_avatars, last_in_group, cx);

        let mut row = div().flex().items_end().gap(px(8.)).when(outgoing, |r| r.justify_end());
        if show_avatars {
            row = row.child(if last_in_group {
                let (photo, accent) = store.sender_photo(message.sender);
                avatar(store, photo, accent, &store.sender_name(message.sender), 32.)
            } else {
                div().w(px(32.)).flex_none()
            });
        }
        column.child(arrive(row.child(bubble), message.id)).into_any_element()
    }

    fn render_bubble(
        &self,
        chat: &Chat,
        message: &Message,
        outgoing: bool,
        show_name: bool,
        tail: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = &self.store;
        let id = message.id;
        let dim: Rgba = if outgoing { theme::OUT_DIM } else { theme::TEXT_DIM };
        let tint: Rgba = if outgoing { theme::OUT_TINT } else { theme::IN_TINT };
        let accent: Rgba = if outgoing { theme::hex(0xffffff) } else { theme::ACCENT };
        let element_id = |tag: &'static str| ElementId::NamedInteger(tag.into(), id as u64);

        let footer = |on_media: bool| {
            let color: Rgba = if on_media { theme::hex(0xffffff) } else if outgoing { theme::OUT_DIM } else { theme::TEXT_FAINT };
            let state = (message.outgoing && !chat.is_channel() && chat.id != store.me).then(|| match message.sending {
                Sending::Pending => (ic::CLOCK, color),
                Sending::Failed => (ic::ALERT, theme::DANGER),
                Sending::Sent if id <= chat.last_read_outbox => (ic::CHECKS, color),
                Sending::Sent => (ic::CHECK, color),
            });
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(3.))
                .h(px(16.))
                .text_size(px(11.))
                .line_height(px(16.))
                .text_color(color)
                .when(on_media, |f| f.px(px(7.)).h(px(20.)).rounded_full().bg(theme::hexa(0x000000, 0.5)))
                .when(message.views > 0 && chat.is_channel(), |f| {
                    f.child(icon(ic::EYE, 12., color))
                        .child(SharedString::from(util::compact_count(message.views)))
                        .child(div().w(px(3.)))
                })
                .when(message.edited, |f| f.child("edited"))
                .child(SharedString::from(util::clock(message.date)))
                .when_some(state, |f, (path, color)| f.child(icon(path, 14., color)))
        };

        // Text block: body and timestamp share a line when they fit.
        let text_block = |text: &crate::store::RichText, tag: &'static str| {
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_end()
                .gap_x(px(10.))
                .child(div().flex_1().min_w_0().child(rich_text(element_id(tag), text, outgoing)))
                .child(footer(false))
        };

        let mut header = Vec::<AnyElement>::new();
        if show_name {
            let (_, accent_id) = store.sender_photo(message.sender);
            let (premium, verified) = match message.sender {
                Sender::User(id) => store.users.get(&id).map(|u| (u.premium, u.verified)).unwrap_or_default(),
                Sender::Chat(_) => (false, false),
            };
            header.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::name_color(accent_id))
                            .child(store.sender_name(message.sender)),
                    )
                    .children(name_badges(premium, verified, 13.))
                    .into_any_element(),
            );
        }
        if !message.forwarded_from.is_empty() {
            header.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(13.))
                    .text_color(accent)
                    .child(icon(ic::FORWARD, 13., accent))
                    .child(div().truncate().child(SharedString::from(format!("Forwarded from {}", message.forwarded_from))))
                    .into_any_element(),
            );
        }
        if let Some(reply) = &message.reply {
            let target = reply.same_chat.then(|| store.find_message(reply.message_id)).flatten();
            let name: SharedString = if !reply.origin.is_empty() {
                reply.origin.clone()
            } else {
                target.map(|m| display_sender(store, m)).unwrap_or_else(|| "Reply".into())
            };
            let quote: SharedString = if !reply.quote.is_empty() {
                reply.quote.clone()
            } else {
                target.map(|m| preview_text(&m.content)).unwrap_or_else(|| "Message".into())
            };
            let reply_id = reply.message_id;
            header.push(
                div()
                    .id(element_id("reply"))
                    .my(px(2.))
                    .pl(px(9.))
                    .pr(px(10.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_INSET - 2.))
                    .bg(tint)
                    .border_l_2()
                    .border_color(accent)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .active(|s| s.opacity(0.7))
                    .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(accent).child(name))
                    .child(div().truncate().text_size(px(13.)).text_color(dim).child(quote))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(open) = &this.store.open {
                            if let Some(ix) = open.index_of(reply_id) {
                                open.list.scroll_to_reveal_item(ix);
                                cx.notify();
                            }
                        }
                    }))
                    .into_any_element(),
            );
        }

        let padded = |children: Vec<AnyElement>| div().px(px(13.)).pt(px(8.)).pb(px(7.)).flex().flex_col().gap(px(2.)).children(children);

        let mut bare = false;
        let body: Div = match &message.content {
            Content::Text(text) => {
                header.push(text_block(text, "text").into_any_element());
                padded(header)
            }
            Content::Photo { picture, caption } => {
                let media = self.media(picture.as_ref(), None, None, element_id("photo"), cx);
                media_bubble(header, media, caption.is_empty().then(|| footer(true)), (!caption.is_empty()).then(|| text_block(caption, "caption")))
            }
            Content::Video { thumb, file, duration, gif, caption } => {
                let label: SharedString = if *gif { "GIF".into() } else { util::duration(*duration).into() };
                let media = self.media(thumb.as_ref(), Some(*file), Some(label), element_id("video"), cx);
                media_bubble(header, media, caption.is_empty().then(|| footer(true)), (!caption.is_empty()).then(|| text_block(caption, "caption")))
            }
            Content::VideoNote { thumb, file, duration } => {
                let media = self.media(thumb.as_ref(), Some(*file), Some(util::duration(*duration).into()), element_id("note"), cx);
                media_bubble(header, media, Some(footer(true)), None)
            }
            Content::Sticker { picture, emoji } => {
                bare = true;
                let sticker: AnyElement = match picture {
                    Some(picture) => {
                        let (w, h) = fit(picture.width, picture.height, 168., 168.);
                        match store.file_path(picture.file) {
                            Some(path) => img(PathBuf::from(path.as_ref())).w(px(w)).h(px(h)).object_fit(ObjectFit::Contain).into_any_element(),
                            None => div().w(px(w)).h(px(h)).into_any_element(),
                        }
                    }
                    None => div().text_size(px(72.)).line_height(px(88.)).child(emoji.clone()).into_any_element(),
                };
                div().flex().flex_col().items_end().gap(px(4.)).child(sticker).child(footer(true))
            }
            Content::Document { name, size, file, caption } => {
                let downloading = store.is_downloading(*file);
                let detail: SharedString = if downloading { "Downloading…".into() } else { util::file_size(*size).into() };
                header.push(self.attachment(ic::FILE, name.clone(), detail, *file, outgoing, element_id("file"), cx));
                header.push(if caption.is_empty() { div().flex().justify_end().child(footer(false)).into_any_element() } else { text_block(caption, "caption").into_any_element() });
                padded(header)
            }
            Content::Audio { title, performer, duration, file, caption } => {
                let detail: SharedString = if performer.is_empty() {
                    util::duration(*duration).into()
                } else {
                    format!("{performer} · {}", util::duration(*duration)).into()
                };
                header.push(self.attachment(ic::MUSIC, title.clone(), detail, *file, outgoing, element_id("audio"), cx));
                header.push(if caption.is_empty() { div().flex().justify_end().child(footer(false)).into_any_element() } else { text_block(caption, "caption").into_any_element() });
                padded(header)
            }
            Content::Voice { duration, file, caption, transcript, transcribing } => {
                let voice = self.attachment(ic::MIC, "Voice message".into(), util::duration(*duration).into(), *file, outgoing, element_id("voice"), cx);
                let idle = transcript.is_empty() && !*transcribing;
                header.push(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(14.))
                        .child(voice)
                        .when(idle, |row| {
                            row.child(
                                div()
                                    .id(element_id("transcribe"))
                                    .size(px(30.))
                                    .flex_none()
                                    .rounded(px(theme::RADIUS_INSET))
                                    .bg(tint)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.8))
                                    .active(|s| s.opacity(0.6))
                                    .child(icon(ic::TEXT, 16., accent))
                                    .on_click(cx.listener(move |this, _, _, cx| this.transcribe(id, cx))),
                            )
                        })
                        .into_any_element(),
                );
                if !idle {
                    let text: SharedString = if transcript.is_empty() { "Transcribing…".into() } else { transcript.clone() };
                    let line = div()
                        .max_w(px(300.))
                        .pt(px(2.))
                        .text_size(px(13.5))
                        .text_color(if *transcribing { dim } else if outgoing { theme::hex(0xffffff) } else { theme::TEXT })
                        .child(text);
                    // Breathes while the transcript is still being produced.
                    header.push(if *transcribing { motion::pulse(line, element_id("transcribing")) } else { line.into_any_element() });
                }
                header.push(if caption.is_empty() { div().flex().justify_end().child(footer(false)).into_any_element() } else { text_block(caption, "caption").into_any_element() });
                padded(header)
            }
            Content::Location => {
                header.push(info_row(ic::LOCATION, "Location".into(), "Open in the official app to view the map".into(), outgoing));
                header.push(div().flex().justify_end().child(footer(false)).into_any_element());
                padded(header)
            }
            Content::Contact { name, phone } => {
                header.push(info_row(ic::USER, name.clone(), phone.clone(), outgoing));
                header.push(div().flex().justify_end().child(footer(false)).into_any_element());
                padded(header)
            }
            Content::Call { video, duration, missed } => {
                let title: SharedString = match (*missed, message.outgoing, *video) {
                    (true, true, _) => "Cancelled call".into(),
                    (true, false, _) => "Missed call".into(),
                    (false, true, true) => "Outgoing video call".into(),
                    (false, true, false) => "Outgoing call".into(),
                    (false, false, true) => "Incoming video call".into(),
                    (false, false, false) => "Incoming call".into(),
                };
                let detail: SharedString = if *duration > 0 { util::duration(*duration).into() } else { "No answer".into() };
                header.push(info_row(ic::PHONE, title, detail, outgoing));
                header.push(div().flex().justify_end().child(footer(false)).into_any_element());
                padded(header)
            }
            Content::Poll { question, options, voters, closed } => {
                header.push(div().font_weight(FontWeight::SEMIBOLD).child(question.clone()).into_any_element());
                header.push(
                    div()
                        .text_size(px(12.))
                        .text_color(dim)
                        .child(if *closed { "Final results" } else { "Poll" })
                        .into_any_element(),
                );
                for option in options {
                    header.push(
                        div()
                            .mt(px(6.))
                            .w(px(280.))
                            .max_w_full()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().w(px(36.)).flex_none().font_weight(FontWeight::SEMIBOLD).text_size(px(13.)).child(SharedString::from(format!("{}%", option.percent))))
                                    .child(div().flex_1().min_w_0().child(option.text.clone()))
                                    .when(option.chosen, |row| row.child(icon(ic::CHECK, 14., accent))),
                            )
                            .child(
                                div().ml(px(44.)).h(px(6.)).rounded_full().bg(tint).child(
                                    div()
                                        .h_full()
                                        .rounded_full()
                                        .bg(accent)
                                        .w(gpui::relative((option.percent as f32 / 100.).clamp(0.02, 1.))),
                                ),
                            )
                            .into_any_element(),
                    );
                }
                header.push(
                    div()
                        .mt(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(div().text_size(px(12.)).text_color(dim).child(SharedString::from(format!("{voters} vote{}", if *voters == 1 { "" } else { "s" }))))
                        .child(footer(false))
                        .into_any_element(),
                );
                padded(header)
            }
            Content::Unsupported(label) => {
                header.push(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_end()
                        .justify_end()
                        .gap_x(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .text_color(dim)
                                .italic()
                                .child(SharedString::from(format!("{label}. Open the official app to view it."))),
                        )
                        .child(footer(false))
                        .into_any_element(),
                );
                padded(header)
            }
            Content::Service(_) => div(),
        };

        let reactions = (!message.reactions.is_empty()).then(|| {
            div().flex().flex_wrap().gap(px(4.)).px(px(if bare { 0. } else { 10. })).pb(px(8.)).children(
                message.reactions.iter().enumerate().map(|(ix, reaction)| {
                    let emoji = reaction.emoji.clone();
                    div()
                        .id(ElementId::NamedInteger(format!("reaction-{ix}").into(), id as u64))
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(5.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(13.))
                        .hover(|s| s.opacity(0.85))
                        .active(|s| s.opacity(0.65))
                        .map(|chip| match (reaction.chosen, outgoing || bare) {
                            (true, true) => chip.bg(theme::hex(0xffffff)).text_color(theme::BUBBLE_OUT),
                            (true, false) => chip.bg(theme::ACCENT).text_color(theme::hex(0xffffff)),
                            (false, _) => chip.bg(if bare { theme::BUBBLE_IN } else { tint }),
                        })
                        .map(|chip| match store.custom_emoji_path(reaction.custom) {
                            Some(path) => chip.child(img(PathBuf::from(path.as_ref())).size(px(18.)).object_fit(ObjectFit::Contain)),
                            None => chip.child(reaction.emoji.clone()),
                        })
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(12.)).child(SharedString::from(util::compact_count(reaction.count))))
                        .on_click(cx.listener(move |this, _, _, cx| this.react(id, emoji.clone(), cx)))
                }),
            )
        });

        let (big, small) = (px(theme::RADIUS_BUBBLE), px(theme::RADIUS_BUBBLE_TAIL));
        div()
            .id(element_id("bubble"))
            .max_w(px(BUBBLE_MAX))
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(!bare, |b| {
                b.bg(if outgoing { theme::BUBBLE_OUT } else { theme::BUBBLE_IN })
                    .rounded(big)
                    .when(tail && outgoing, |b| b.rounded_br(small))
                    .when(tail && !outgoing, |b| b.rounded_bl(small))
            })
            .child(body)
            .children(reactions)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.menu = Some(Menu { position: event.position, target: MenuTarget::Message(id) });
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                if event.click_count() == 2 {
                    this.start_reply(id, window, cx);
                }
            }))
            .into_any_element()
    }

    /// Photo or video thumbnail. With `file`, clicking downloads and opens it
    /// in the default player; without, it opens the in-app viewer.
    fn media(
        &self,
        picture: Option<&Picture>,
        file: Option<i32>,
        label: Option<SharedString>,
        id: ElementId,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let store = &self.store;
        let (w, h) = picture.map(|p| fit(p.width, p.height, MEDIA_MAX_W, MEDIA_MAX_H)).unwrap_or((240., 160.));
        let path = picture.and_then(|p| store.file_path(p.file));
        let image: Option<AnyElement> = match (&path, picture.and_then(|p| p.mini.clone())) {
            (Some(path), _) => Some(
                img(PathBuf::from(path.as_ref()))
                    .size_full()
                    .rounded(px(theme::RADIUS_MEDIA))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element(),
            ),
            (None, Some(mini)) => {
                Some(img(mini).size_full().rounded(px(theme::RADIUS_MEDIA)).object_fit(ObjectFit::Cover).into_any_element())
            }
            (None, None) => None,
        };
        let busy = file.is_some_and(|f| store.is_downloading(f));

        div()
            .id(id)
            .w(px(w))
            .h(px(h))
            .relative()
            .rounded(px(theme::RADIUS_MEDIA))
            .overflow_hidden()
            .bg(theme::RAISED)
            .cursor_pointer()
            .hover(|s| s.opacity(0.94))
            .active(|s| s.opacity(0.8))
            .children(image)
            .when(file.is_some(), |m| {
                m.child(
                    div().absolute().size_full().top_0().left_0().flex().items_center().justify_center().child(
                        div()
                            .size(px(48.))
                            .rounded_full()
                            .bg(theme::hexa(0x000000, 0.55))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(if busy { ic::DOWNLOAD } else { ic::PLAY }, 22., gpui::white())),
                    ),
                )
            })
            .when_some(label, |m, label| {
                m.child(
                    div()
                        .absolute()
                        .top(px(8.))
                        .left(px(8.))
                        .px(px(7.))
                        .h(px(20.))
                        .rounded_full()
                        .bg(theme::hexa(0x000000, 0.5))
                        .text_size(px(11.))
                        .line_height(px(20.))
                        .text_color(gpui::white())
                        .child(label),
                )
            })
            .on_click(cx.listener(move |this, _, _, cx| match file {
                Some(file) => this.open_file(file, cx),
                None => {
                    if let Some(path) = path.clone() {
                        this.viewer = Some(path);
                        cx.notify();
                    }
                }
            }))
    }

    /// Row for a downloadable attachment (document, audio, voice).
    fn attachment(
        &self,
        glyph: &'static str,
        title: SharedString,
        detail: SharedString,
        file: i32,
        outgoing: bool,
        id: ElementId,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ready = self.store.file_path_if_ready(file).is_some();
        let glyph = if ready || file == 0 { glyph } else { ic::DOWNLOAD };
        div()
            .id(id)
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(2.))
            .cursor_pointer()
            .hover(|s| s.opacity(0.88))
            .active(|s| s.opacity(0.7))
            .child(circle_icon(glyph, outgoing))
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().text_size(px(12.5)).text_color(if outgoing { theme::OUT_DIM } else { theme::TEXT_DIM }).child(detail)),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_file(file, cx)))
            .into_any_element()
    }

    // -- overlays -----------------------------------------------------------

    pub(super) fn render_menu(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu?;
        let store = &self.store;
        let mut panel = div()
            .id("menu")
            .occlude()
            .w(px(232.))
            .p(px(6.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::RAISED)
            .border_1()
            .border_color(theme::EDGE)
            .shadow_xl()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));

        match menu.target {
            MenuTarget::Message(id) => {
                let message = store.find_message(id)?;
                let chat = store.chats.get(&message.chat_id)?;
                let can_copy = !message.copy_text().is_empty();
                let can_edit = message.outgoing && message.is_text() && !chat.is_channel();
                let can_delete = message.outgoing || chat.user_id().is_some();

                panel = panel
                    .child(div().flex().justify_between().px(px(2.)).pb(px(4.)).children(QUICK_REACTIONS.iter().enumerate().map(|(ix, emoji)| {
                        let emoji: SharedString = (*emoji).into();
                        div()
                            .id(("quick-reaction", ix))
                            .size(px(33.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(19.))
                            .cursor_pointer()
                            .hover(|s| s.bg(theme::hexa(0xffffff, 0.1)))
                            .active(|s| s.bg(theme::hexa(0xffffff, 0.16)).opacity(0.8))
                            .child(emoji.clone())
                            .on_click(cx.listener(move |this, _, _, cx| this.react(id, emoji.clone(), cx)))
                    })))
                    .child(div().h(px(1.)).mx(px(4.)).my(px(4.)).bg(theme::hexa(0xffffff, 0.07)))
                    .child(menu_item("reply", ic::REPLY, "Reply", false).on_click(cx.listener(move |this, _, window, cx| this.start_reply(id, window, cx))))
                    .when(can_copy, |p| p.child(menu_item("copy", ic::COPY, "Copy Text", false).on_click(cx.listener(move |this, _, _, cx| this.copy_message(id, cx)))))
                    .when(can_edit, |p| p.child(menu_item("edit", ic::EDIT, "Edit", false).on_click(cx.listener(move |this, _, window, cx| this.start_edit(id, window, cx)))))
                    .when(can_delete, |p| p.child(menu_item("delete", ic::TRASH, "Delete", true).on_click(cx.listener(move |this, _, _, cx| this.delete_message(id, cx)))));
            }
            MenuTarget::Chat(id) => {
                let chat = store.chats.get(&id)?;
                let pinned = chat.is_pinned(self.list_key);
                let muted = store.is_muted(chat);
                let unread = chat.unread > 0 || chat.marked_unread;
                let archived = self.list_key == crate::store::ListKey::Archive;
                panel = panel
                    .child(menu_item("pin", ic::PIN, if pinned { "Unpin" } else { "Pin" }, false).on_click(cx.listener(move |this, _, _, cx| this.toggle_pin(id, cx))))
                    .child(menu_item("mute", ic::MUTE, if muted { "Unmute" } else { "Mute" }, false).on_click(cx.listener(move |this, _, _, cx| this.toggle_mute(id, cx))))
                    .child(menu_item("read", ic::UNREAD, if unread { "Mark as Read" } else { "Mark as Unread" }, false).on_click(cx.listener(move |this, _, _, cx| this.toggle_read(id, cx))))
                    .child(menu_item("archive", ic::ARCHIVE, if archived { "Unarchive" } else { "Archive" }, false).on_click(cx.listener(move |this, _, _, cx| this.toggle_archive(id, cx))));
            }
        }

        // Fades in, settling down from the pointer. Keyed by where it opened,
        // so a menu opened elsewhere animates again.
        let key = (f32::from(menu.position.x) as u64) << 20 | f32::from(menu.position.y) as u64;
        let panel = motion::appear(panel, ElementId::NamedInteger("menu-in".into(), key), motion::FAST, -6.);
        Some(
            deferred(anchored().position(menu.position).snap_to_window_with_margin(px(8.)).child(panel))
                .with_priority(1)
                .into_any_element(),
        )
    }

    pub(super) fn render_viewer(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let path = self.viewer.clone()?;
        let viewer = div()
            .id("viewer")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .p(px(48.))
            .bg(theme::SCRIM)
            .cursor_pointer()
            .child(img(PathBuf::from(path.as_ref())).size_full().rounded(px(theme::RADIUS_ROW)).object_fit(ObjectFit::Contain))
            .on_click(cx.listener(|this, _, _, cx| {
                this.viewer = None;
                cx.notify();
            }));
        // The scrim fades in while the photo grows the last few percent into
        // place (the padding around it shrinks).
        let viewer = motion::animate(viewer, "viewer-in", motion::MEDIUM, |viewer, t| {
            viewer.opacity(t).p(px(48. + 28. * (1. - t)))
        });
        Some(deferred(viewer).with_priority(2).into_any_element())
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn member_text(count: Option<&i32>, channel: bool) -> SharedString {
    match count {
        Some(count) if *count > 0 => util::members_label(*count, channel).into(),
        _ if channel => "channel".into(),
        _ => "group".into(),
    }
}

/// Name to show for a message's author ("You" for our own).
fn display_sender(store: &Store, message: &Message) -> SharedString {
    if message.sender == Sender::User(store.me) {
        "You".into()
    } else {
        store.sender_name(message.sender)
    }
}

/// Entrance for a message that arrived or was sent a moment ago: it fades in
/// and rises a little. Messages that are merely scrolled into view, or loaded
/// as history, were never marked fresh and are returned untouched.
fn arrive(element: Div, message_id: i64) -> AnyElement {
    match motion::fresh(message_id, motion::MEDIUM) {
        Some(key) => motion::appear(element, ElementId::NamedInteger("arrive".into(), key), motion::MEDIUM, 12.),
        None => element.into_any_element(),
    }
}

/// Scale (w, h) to fit inside a box, keeping aspect ratio and a sane minimum.
fn fit(width: f32, height: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if width <= 0. || height <= 0. {
        return (max_w.min(240.), max_h.min(160.));
    }
    let scale = (max_w / width).min(max_h / height);
    ((width * scale).round().max(96.), (height * scale).round().max(60.))
}

/// Centered rounded label used for dates and service messages.
fn pill(text: impl Into<SharedString>) -> Div {
    div().w_full().flex().justify_center().child(
        div()
            .max_w(px(420.))
            .px(px(11.))
            .py(px(3.))
            .rounded_full()
            .bg(theme::PILL)
            .text_size(px(12.5))
            .line_height(px(18.))
            .text_color(theme::TEXT_DIM)
            .font_weight(FontWeight::MEDIUM)
            .text_center()
            .child(text.into()),
    )
}

fn circle_icon(glyph: &'static str, outgoing: bool) -> Div {
    div()
        .size(px(42.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .map(|c| if outgoing { c.bg(theme::hex(0xffffff)) } else { c.bg(theme::ACCENT) })
        .child(icon(glyph, 20., if outgoing { theme::BUBBLE_OUT } else { theme::hex(0xffffff) }))
}

/// Non-interactive attachment-style row (contact, location, call).
fn info_row(glyph: &'static str, title: SharedString, detail: SharedString, outgoing: bool) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .py(px(2.))
        .child(circle_icon(glyph, outgoing))
        .child(
            div()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().font_weight(FontWeight::MEDIUM).child(title))
                .child(div().text_size(px(12.5)).text_color(if outgoing { theme::OUT_DIM } else { theme::TEXT_DIM }).child(detail)),
        )
        .into_any_element()
}

/// Bubble layout for media: image flush to the edges, optional caption below.
fn media_bubble(header: Vec<AnyElement>, media: Stateful<Div>, overlay: Option<Div>, caption: Option<Div>) -> Div {
    let has_header = !header.is_empty();
    div()
        .flex()
        .flex_col()
        .when(has_header, |b| b.child(div().px(px(13.)).pt(px(8.)).pb(px(5.)).flex().flex_col().gap(px(2.)).children(header)))
        .child(
            div().p(px(4.)).child(
                media.when_some(overlay, |m, overlay| m.child(div().absolute().right(px(7.)).bottom(px(7.)).child(overlay))),
            ),
        )
        .when_some(caption, |b, caption| b.child(div().px(px(13.)).pt(px(3.)).pb(px(7.)).max_w(px(MEDIA_MAX_W + 8.)).child(caption)))
}

fn menu_item(id: &'static str, glyph: &'static str, label: &'static str, danger: bool) -> Stateful<Div> {
    let color: Rgba = if danger { theme::DANGER } else { theme::TEXT };
    div()
        .id(id)
        .h(px(34.))
        .px(px(10.))
        .gap(px(11.))
        .rounded(px(theme::RADIUS_MENU_ITEM))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_color(color)
        .hover(|s| s.bg(theme::hexa(0xffffff, 0.08)))
        .active(|s| s.bg(theme::hexa(0xffffff, 0.13)))
        .child(icon(glyph, 16., if danger { theme::DANGER } else { theme::TEXT_DIM }))
        .child(label)
}
