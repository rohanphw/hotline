//! Right column: chat header, message list, composer, plus overlays
//! (context menu, photo viewer).

use std::{cell::Cell, path::PathBuf};

use crate::theme::px;
use gpui::{
    AnyElement, App, Focusable, Context, Div, DragMoveEvent, ElementId, ExternalPaths, FontStyle, FontWeight,
    HighlightStyle, Hsla, InteractiveText, KeyDownEvent, MouseButton, MouseDownEvent, ObjectFit, Rgba, SharedString,
    Stateful, StrikethroughStyle, StyledText, UnderlineStyle, Window, anchored, deferred, div, img, list, prelude::*,
};

use super::{Hotline, Menu, MenuTarget, auth::drag_strip, convo, motion, stickers, widgets::*};
use crate::{
    store::{
        Chat, ChatKind, Content, Entity, LinkPreview, Message, Origin, Picture, Reply, RichText, Sender, Sending, SidebarMedia, Store,
    },
    theme, util,
};

const BUBBLE_MAX: f32 = 460.;
const MEDIA_MAX_W: f32 = 320.;
const MEDIA_MAX_H: f32 = 380.;
/// Space between the cells of an album.
const ALBUM_GAP: f32 = 2.;
/// Width of the image in a link preview card.
const PREVIEW_W: f32 = 300.;
/// Padding of a text bubble, both sides together.
const BUBBLE_PAD: f32 = 26.;
/// Media stops shrinking here, however narrow the conversation is.
const ROOM_MIN: f32 = 120.;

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
        motion::observe("conversation", open.map(|o| conversation_key(o.chat_id, o.thread.as_ref().map(|t| t.thread_id))));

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
        self.sync_bot_placeholder(cx);
        // A file drag that left the window ends without a final move event.
        if self.drop_hover && !cx.has_active_drag() {
            self.drop_hover = false;
        }
        // Files can only be dropped where there is a composer to take them.
        let accepts_files = self.accepts_files();
        if !accepts_files {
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
                    .bg(theme::field())
                    .flex()
                    .items_center()
                    .text_size(px(12.))
                    .child(div().text_color(theme::text_dim()).font_weight(FontWeight::MEDIUM).child(keys))
                    .child(div().text_color(theme::text_faint()).child(label))
            };
            let empty = pane.child(drag_strip()).children(self.render_now_playing(cx)).child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .pb(px(48.))
                    .child(
                        super::widgets::logo(88.),
                    )
                    .child(
                        div()
                            .mt(px(18.))
                            .text_size(px(16.))
                            .line_height(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("No chat selected"),
                    )
                    .child(div().mt(px(4.)).text_color(theme::text_dim()).child("Select a chat to start messaging"))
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
        // This chat's wallpaper, bubbles and text size. A new text size remeasures the rows.
        let look = self.chat_look(chat_id);
        super::appearance::track(chat_id, look, &open.list);

        let messages: AnyElement = if open.messages.is_empty() {
            let loading = !open.reached_top;
            // Drawn straight on the wallpaper, so it takes a color that reads on it.
            let label = div()
                .text_color(look.ink().unwrap_or(theme::text_faint()))
                .child(if loading { "Loading…" } else { "No messages here yet" });
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .child(if loading { motion::waiting(label, "history-loading") } else { label.into_any_element() })
                .into_any_element()
        } else {
            list(open.list.clone(), cx.processor(|this, ix: usize, window, cx| this.render_message(ix, this.column_width(window), cx)))
                .flex_1()
                .w_full()
                .into_any_element()
        };
        // Switching chats or topics: only the messages ease in, in place. The
        // header, composer and wallpaper around them are there at once.
        let messages = motion::settle(
            div().flex_1().min_h_0().w_full().flex().flex_col().child(messages),
            ElementId::NamedInteger("messages".into(), conversation_key(chat_id, open.thread.as_ref().map(|t| t.thread_id))),
        );

        // The list invalidates this region on scroll. Read its anchor here so
        // prepending older history keeps the date attached to the same row.
        let top = open.list.logical_scroll_top();
        let floating_date = open.messages.get(top.item_ix).and_then(|message| {
            // An album's divider is drawn with the album, whichever of its rows is on top.
            let first = album_range(&open.messages, top.item_ix).start;
            let divider_visible = top.offset_in_item < px(26.)
                && (first == 0 || !util::same_day(open.messages[first - 1].date, open.messages[first].date));
            (!divider_visible && self.notice.is_none()).then(|| {
                pill(util::day_label(message.date)).absolute().top(px(6.)).left_0()
            })
        });
        // Message text inherits the chosen size, so selection and links hit-test the laid-out glyphs.
        let messages = div()
            .relative()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .text_size(px(look.text_size()))
            .line_height(px(look.line_height()))
            .child(messages)
            .children(floating_date);

        // Jump-to-bottom floats up into place when the user scrolls away (or
        // is looking at old history that doesn't reach the newest message).
        let jump = ((!self.at_bottom || !open.at_tail) && !open.messages.is_empty()).then(|| {
            let button = div()
                .relative()
                .child(
                    div()
                        .id("jump")
                        .map(crate::ui::widgets::tab_button)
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
                        .child(icon(ic::CHEVRON_DOWN, 20., theme::text()))
                        .tooltip(tip("Latest Messages"))
                        .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx))),
                )
                .when(chat.unread > 0 && open.thread.is_none(), |wrap| {
                    wrap.child(div().absolute().top(px(-8.)).right(px(-4.)).child(badge(chat.unread, false)))
                });
            motion::appear(button, "jump-in", motion::FAST, 10.)
        });
        // Above it, ways to the next unread mention and the next unseen reaction.
        let mention_jump = self.render_mention_button(chat, cx);
        let reaction_jump = self.render_reaction_button(cx);
        let floating = (jump.is_some() || mention_jump.is_some() || reaction_jump.is_some()).then(|| {
            div()
                .absolute()
                .right(px(18.))
                .bottom(px(20.))
                // Clicks stop here instead of also reaching the photo or link
                // underneath; scrolling still moves the messages.
                .block_mouse_except_scroll()
                .flex()
                .flex_col()
                .gap(px(12.))
                .children(reaction_jump)
                .children(mention_jump)
                .children(jump)
        });
        // Anchored to the messages, not the pane: the composer grows with a
        // reply, long text or a bot keyboard, and these must not cover it.
        let messages = messages.children(floating);

        // In a roomy header the pinned preview sits in it, not under it.
        let pin_inline = self.pin_inline(window);
        // Toast for errors and confirmations: drops in from under the header.
        // Keyed by its sequence number so a new notice animates again.
        let notice = self.notice.clone().map(|text| {
            // Some notices offer to open the chat they are about.
            let open_chat = self.notice_chat().map(|_| {
                div()
                    .id("notice-open")
                    .flex_none()
                    .h(px(24.))
                    .px(px(10.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .text_color(theme::accent())
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .bg(theme::accent_alpha(0.12))
                    .hover(|s| s.bg(theme::accent_soft()))
                    .active(|s| s.opacity(0.75))
                    .child("Open")
                    .on_click(cx.listener(|this, _, window, cx| this.open_notice_chat(window, cx)))
            });
            let toast = div()
                .occlude()
                .max_w(px(460.))
                .px(px(16.))
                .py(px(8.))
                .gap(px(12.))
                .flex()
                .items_center()
                .rounded(px(theme::RADIUS_TOAST))
                .bg(theme::raised())
                .border_1()
                .border_color(theme::edge())
                .shadow_lg()
                .text_size(px(13.))
                .child(div().min_w_0().child(text))
                .children(open_chat);
            // Below the header, and below the pinned bar when there is one.
            let top = if self.shown_pin().is_some() && !pin_inline { 116. } else { 70. } + if self.player.bar_visible() { super::player::BAR_HEIGHT } else { 0. };
            let top = top + if self.find_open() { super::convo::find_bar_height(self.find_has_filters()) } else { 0. };
            div().absolute().top(px(top)).left_0().w_full().px(px(16.)).flex().justify_center().child(motion::appear(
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
                        .bg(theme::drop_veil())
                        .border_2()
                        .border_color(theme::accent_alpha(0.55))
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(px(12.))
                        .child(
                            div()
                                .size(px(64.))
                                .rounded_full()
                                .bg(theme::accent_soft())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(ic::ATTACH, 28., theme::accent())),
                        )
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child("Drop to preview"))
                        .child(div().text_size(px(13.)).text_color(theme::text_dim()).child(target)),
                ),
                "drop-in",
                motion::FAST,
            )
        });

        // A forum shows its topics in place of the messages.
        if open.topic_list {
            let pane = pane
                .child(self.render_header(chat, window, cx))
                .children(self.render_now_playing(cx))
                .child(self.render_topic_list(chat, window, cx))
                .children(notice);
            return pane.into_any_element();
        }

        // The wallpaper lies under everything, rounded like the panel it fills.
        // Choosing another one fades it in; opening another chat doesn't.
        motion::observe("wallpaper", look.wallpaper.colors(false).map(u64::from));
        let wallpaper_fade = motion::changed_in_place("wallpaper", motion::MEDIUM)
            .then(|| ElementId::NamedInteger(look.wallpaper.key().into(), chat_id as u64));
        pane
            .children(super::appearance::backdrop(look.wallpaper, theme::RADIUS_PANEL, wallpaper_fade))
            .child(self.render_header(chat, window, cx))
            .children(self.render_find_bar(cx))
            .children(self.render_now_playing(cx))
            .children(if pin_inline { None } else { self.render_pinned_bar(chat, cx) })
            .child(messages)
            .child(self.render_composer(chat, window, cx))
            .children(notice)
            .children(self.render_recorder_overlay())
            .children(self.render_picker(cx))
            .children(drop_target)
            .on_drag_move::<ExternalPaths>(cx.listener(move |this, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                let inside = accepts_files && event.bounds.contains(&event.event.position);
                if this.drop_hover != inside {
                    this.drop_hover = inside;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                if accepts_files {
                    this.dropped(paths, cx);
                }
            }))
            .into_any_element()
    }

    fn render_header(&self, chat: &Chat, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let chat_id = chat.id;
        let saved = chat.id == store.me;
        // A comment thread is headed by the channel it belongs to.
        let thread = store.open.as_ref().and_then(|o| o.thread.as_ref());
        let channel = thread.and_then(|t| store.chats.get(&t.channel_id));
        // A forum topic is headed by the topic, under its forum's name.
        let topic = thread.map(|t| t.topic).filter(|topic| *topic != 0);
        let title: SharedString = if let Some(topic) = topic {
            self.topic_name(chat_id, topic)
        } else if thread.is_some() {
            "Comments".into()
        } else if saved {
            "Saved Messages".into()
        } else {
            chat.title.clone()
        };

        let typing = match topic {
            Some(topic) => self.topic_typing_text(chat_id, topic),
            None => store.typing_text(chat.id).filter(|_| thread.is_none()),
        };
        let is_typing = typing.is_some();
        let (subtitle, highlight): (SharedString, bool) = if let Some(typing) = typing {
            (typing, true)
        } else if let Some(topic) = topic {
            (self.topic_subtitle(chat, topic), false)
        } else if let Some(thread) = thread {
            let count = store.find_message(thread.thread_id).and_then(|m| m.replies).unwrap_or(0);
            let name = channel.map(|c| c.title.clone()).unwrap_or_default();
            let line = match count {
                0 => name.to_string(),
                1 => format!("1 comment · {name}"),
                n => format!("{} comments · {name}", util::compact_count(n)),
            };
            (line.into(), false)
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
                // "1,284 members, 37 online" / "48,210 subscribers".
                _ => (self.group_subtitle(chat), false),
            }
        };

        let shown = channel.unwrap_or(chat);
        let info_chat = shown.id;
        // A topic shows its own icon; a story ring belongs to the chat's picture.
        let picture = if let Some(topic) = topic {
            self.topic_icon(chat_id, topic, 38.)
        } else {
            let picture = if saved { saved_avatar(38.) } else { avatar(store, shown.photo, shown.accent, &shown.title, 38.) };
            self.story_ring(info_chat, picture, 38., cx)
        };
        let badges = if thread.is_some() { Default::default() } else { store.chat_badges(chat) };
        let secret = matches!(chat.kind, ChatKind::Secret { .. });
        // Clicking the picture or name opens the chat's info; the rest of
        // the header still moves the window.
        let identity = div()
            .id("chat-identity")
            .map(crate::ui::widgets::tab_button)
            .min_w_0()
            .gap(px(12.))
            .flex()
            .items_center()
            .cursor_pointer()
            .hover(|s| s.opacity(0.85))
            .active(|s| s.opacity(0.7))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| this.open_info(info_chat, window, cx)))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_chat_header_menu(chat_id, event, window, cx);
                }),
            )
            .child(picture)
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .when(secret, |line| line.child(icon(ic::LOCK, 14., super::secret::GREEN)))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).when(secret, |t| t.text_color(super::secret::GREEN)).child(title))
                            .children(name_badges(store, badges, 15.)),
                    )
                    .when(!subtitle.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .text_size(px(12.5))
                                .line_height(px(16.))
                                .text_color(if highlight { theme::accent() } else { theme::text_dim() })
                                .child(div().min_w_0().truncate().child(if is_typing {
                                    // The rippling dots stand in for the trailing ellipsis.
                                    SharedString::from(subtitle.trim_end_matches(['…', '.']).trim_end())
                                } else {
                                    subtitle
                                }))
                                .when(is_typing, |line| {
                                    line.gap(px(3.)).child(motion::dots(
                                        ElementId::NamedInteger("typing-dots".into(), chat_id as u64),
                                        theme::accent(),
                                    ))
                                }),
                        )
                    }),
            );
        // In a thread, the way back to the channel comes first.
        let back = thread.is_some().then(|| {
            div()
                .id("thread-back")
                .map(crate::ui::widgets::tab_button)
                .flex_none()
                .h(px(32.))
                .pl(px(6.))
                .pr(px(12.))
                .gap(px(2.))
                .rounded_full()
                .flex()
                .items_center()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::accent())
                .cursor_pointer()
                .bg(theme::accent_alpha(0.1))
                .hover(|s| s.bg(theme::accent_soft()))
                .active(|s| s.opacity(0.75))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(icon(ic::CHEVRON_LEFT, 16., theme::accent()))
                .child(if topic.is_some() { "Topics" } else { "Back to channel" })
                .on_click(cx.listener(|this, _, window, cx| this.close_thread(window, cx)))
        });
        // Three floating capsules: who this is, what is pinned, what can be
        // done. The space between them still moves the window.
        let identity = header_capsule()
            .min_w_0()
            .pl(px(if back.is_some() { 7. } else { 4. }))
            .pr(px(16.))
            .gap(px(10.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(back)
            .child(identity)
            .when(store.is_muted(chat) && thread.is_none(), |capsule| capsule.child(icon(ic::MUTE, 16., theme::text_faint())));
        // A header too narrow for it leaves the pinned preview to the bar below.
        let pinned = if self.pin_inline(window) { self.render_pinned_capsule(chat, cx) } else { None };
        // Narrower still, search and calls move into the chat's own menu
        // (a topic's menu doesn't have them), so the name stays readable.
        let folded = self.compact(window) && topic.is_none();
        // More actions: the topic's menu in a topic, else the chat's.
        let more = match topic {
            Some(topic) => self.topic_header_button(chat_id, topic, cx),
            None => icon_button("header-more", ic::MORE, 34.)
                .tooltip(tip("More"))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_chat_header_menu(chat_id, event, window, cx);
                    }),
                )
                // Enter or Space on the focused button. AppKit's menu opens at
                // the pointer, so the keyboard gets the one it can walk, here.
                .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                    if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                        this.menu = Some(Menu { position: event.position(), target: MenuTarget::Chat(chat_id) });
                        cx.notify();
                    }
                }))
                .into_any_element(),
        };
        let actions = header_capsule()
            .flex_none()
            .px(px(6.))
            .gap(px(4.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(self.secret_header_timer(chat, cx))
            .when_some(self.joinable_video_chat(chat).filter(|_| thread.is_none()), |bar, call_id| {
                let chat_id = chat.id;
                let here = self.in_group_call(call_id);
                let live = chat.video_chat_live || here;
                // Keep clicks on the pill from starting a window drag.
                bar.child(div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(
                    div()
                        .id("header-video-chat")
                        .map(crate::ui::widgets::tab_button)
                        .h(px(30.))
                        .px(px(12.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .cursor_pointer()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .map(|pill| {
                            if live {
                                pill.bg(theme::hexa(0x30d158, 0.16)).text_color(theme::hex(0x30d158))
                            } else {
                                pill.bg(theme::field()).text_color(theme::text_dim())
                            }
                        })
                        .hover(|s| s.opacity(0.85))
                        .child(icon(ic::VIDEO, 15., if live { theme::hex(0x30d158) } else { theme::text_dim() }))
                        .child(if here { "In call" } else if live { "Join" } else if call_id == 0 { "Start video chat" } else { "Video chat" })
                        .on_click(cx.listener(move |this, _, _, cx| this.join_group_call(chat_id, cx))),
                ))
            })
            .when_some(
                match chat.kind {
                    ChatKind::Private { user_id } if thread.is_none() && !folded && self.can_call(user_id) => Some(user_id),
                    _ => None,
                },
                |bar, user_id| {
                    bar.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            // Keep clicks on the buttons from starting a window drag.
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                icon_button("header-call", ic::PHONE, 34.)
                                    .tooltip(tip("Call"))
                                    .on_click(cx.listener(move |this, _, _, cx| this.start_call(user_id, false, cx))),
                            )
                            .child(
                                icon_button("header-video", ic::VIDEO, 34.)
                                    .tooltip(tip("Video Call"))
                                    .on_click(cx.listener(move |this, _, _, cx| this.start_call(user_id, true, cx))),
                            ),
                    )
                },
            )
            .when(saved && thread.is_none(), |bar| {
                bar.child(
                    icon_button("header-saved", ic::FOLDER, 34.)
                        .tooltip(tip("Browse Saved Messages"))
                        .on_click(cx.listener(|this, _, window, cx| this.open_saved(window, cx))),
                )
            })
            .when(self.pins_here() && !folded, |bar| bar.child(
                icon_button("header-search", ic::SEARCH, 34.)
                    .tooltip(keyed_tip("Search in Chat", "⌘F"))
                    .on_click(cx.listener(|this, _, window, cx| this.open_find(window, cx))),
            ))
            .child(more);
        drag_strip()
            .h(px(60.))
            .px(px(12.))
            .gap(px(10.))
            .flex()
            .items_center()
            .child(identity)
            // The preview keeps a readable width; a long name gives way first.
            .child(div().flex_1().min_w(px(if pinned.is_some() { 220. } else { 0. })).flex().justify_center().children(pinned))
            .child(actions)
            .into_any_element()
    }

    fn render_composer(&self, chat: &Chat, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let chat_id = chat.id;

        // Where we can't write there is no text box: a way to join or mute,
        // or a line saying why.
        let bar = self.bottom_bar(chat);
        if bar != convo::BottomBar::Composer {
            return self.render_bottom_bar(chat, bar, cx);
        }
        // While recording, the row shows the recording instead.
        if let Some(recording) = self.render_recording_bar(cx) {
            return recording;
        }
        if let Some(start) = self.render_bot_start(chat, cx) {
            return start;
        }
        // Comments take text only; files would land in the group itself.
        let in_thread = store.open.as_ref().is_some_and(|o| o.chat_id == chat_id && o.thread.as_ref().is_some_and(|t| t.topic == 0));

        let focused = self.composer.read(cx).focus_handle(cx).is_focused(window);
        let editing_caption = self.editing.and_then(|id| store.find_message(id)).is_some_and(|m| !m.is_text());
        let empty = self.composer.read(cx).is_empty() && !editing_caption;
        motion::observe("send-glyph", Some((empty as u64) << 1 | self.editing.is_some() as u64));
        // In a narrow conversation the poll and schedule buttons move into the
        // paperclip's menu: beside them the text would get a few letters a
        // line. Comments have no paperclip, so there they stay.
        let folded = self.compact(window) && !in_thread;
        let reminders = super::schedule::saved_messages(self.store.me, chat.kind);

        let context = self.editing.or(self.reply_to).and_then(|id| store.find_message(id)).map(|message| {
            let editing = self.editing.is_some();
            let quote = self.reply_quote.as_ref().and_then(|q| q["text"]["text"].as_str());
            let label: SharedString = if editing {
                (if message.is_text() { "Edit message" } else { "Edit caption" }).into()
            } else if quote.is_some() {
                format!("Quote from {}", display_sender(store, message)).into()
            } else {
                format!("Reply to {}", display_sender(store, message)).into()
            };
            let show_thumb = !chat.protected && !matches!(chat.kind, ChatKind::Secret { .. }) && message.can_be_saved;
            let media = show_thumb.then(|| message.thumb.clone()).flatten();
            let line = quote
                .map(|s| SharedString::from(s.replace('\n', " ")))
                .unwrap_or_else(|| crate::store::message_snippet(message, media.is_some()));
            let bar = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .pl(px(10.))
                .pr(px(4.))
                .pb(px(8.))
                .child(icon(if editing { ic::EDIT } else if quote.is_some() { ic::QUOTE } else { ic::REPLY }, 18., theme::accent()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(10.))
                        .pr(px(10.))
                        .py(px(4.))
                        .rounded(px(theme::RADIUS_INSET))
                        .bg(theme::accent_alpha(0.1))
                        .child(reply_block(store, media.as_ref(), Some(&message.content), label, theme::accent(), line, theme::text_dim())),
                )
                .child(icon_button("cancel-context", ic::CLOSE, 30.).tooltip(keyed_tip(if editing { "Cancel Edit" } else { "Cancel Reply" }, "esc")).on_click(cx.listener(|this, _, _, cx| this.cancel_compose_mode(cx))));
            // Rises into place; replays when the target message or mode changes.
            let key = message.id as u64 ^ if editing { 1 << 63 } else { 0 };
            motion::appear(bar, ElementId::NamedInteger("compose-context".into(), key), motion::FAST, 8.)
        });

        div()
            .flex_none()
            .px(px(12.))
            .pt(px(8.))
            .pb(px(12.))
            // While the member list is showing, the arrows and Tab drive it
            // instead of the text (Enter and Escape arrive as input events).
            .capture_action(cx.listener(|this, _: &crate::input::Up, _, cx| {
                if this.mention_move(-1, cx) || this.inline_bot_move(-1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|this, _: &crate::input::Down, _, cx| {
                if this.mention_move(1, cx) || this.inline_bot_move(1, cx) {
                    cx.stop_propagation();
                }
            }))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "tab" && !event.keystroke.modifiers.modified() && (this.mention_pick_selected(cx) || this.bot_complete(cx)) {
                    cx.stop_propagation();
                }
            }))
            .children(self.render_mention_popup(cx))
            .children(self.render_inline_bot(cx))
            .children(self.render_bot_commands(chat, cx))
            .children(context)
            .children(self.render_compose_links(cx))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .children(self.bot_controls(chat, cx))
                    .when(!in_thread && self.editing.is_none(), |row| {
                        row.child(icon_button("attach", ic::ATTACH, 40.).tooltip(tip("Attach")).on_click(cx.listener(|this, _, window, cx| this.sharing_attach_menu(window, cx))))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h(px(40.))
                            .px(px(14.))
                            .py(px(9.))
                            .rounded(px(20.))
                            .bg(theme::field())
                            .border_1()
                            .border_color(if focused { theme::focus_ring(0.55) } else { theme::field() })
                            .text_size(px(14.5))
                            .line_height(px(20.))
                            .flex()
                            .items_end()
                            .gap(px(6.))
                            .child(div().flex_1().min_w_0().child(self.composer.clone()))
                            // Stickers and GIFs; not while editing a message.
                            .when(self.editing.is_none(), |field| {
                                let poll = (!folded).then(|| self.polls_compose_button(chat, cx)).flatten();
                                field
                                    .children(poll.map(|b| div().flex_none().h(px(20.)).flex().items_center().child(b)))
                                    .child(div().flex_none().h(px(20.)).flex().items_center().mr(px(-6.)).child(self.picker_button(cx)))
                            }),
                    )
                    .when(self.editing.is_none() && !folded && !matches!(chat.kind, ChatKind::Secret { .. }), |row| {
                        row.child(
                            icon_button("scheduled-messages", ic::CLOCK, 40.)
                                .tooltip(tip(super::schedule::queue_copy(reminders).title))
                                .on_click(cx.listener(|this, _, _, cx| this.open_schedule_queue(cx))),
                        )
                    })
                    // Nothing typed: the button records a voice or video message.
                    .child(if empty && self.editing.is_none() {
                        self.render_record_button(chat, cx)
                    } else {
                        div()
                            .id("send")
                            .map(crate::ui::widgets::tab_button)
                            .size(px(40.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .map(|button| {
                                if empty {
                                    button.bg(theme::field()).child(icon(ic::SEND, 18., theme::text_faint()))
                                } else {
                                    // Lifts in as typing turns the microphone into
                                    // this button; further typing leaves it alone,
                                    // and so does opening a chat with a draft.
                                    let glyph = icon(if self.editing.is_some() { ic::CHECK } else { ic::SEND }, 18., gpui::white());
                                    let glyph = if motion::changed_in_place("send-glyph", motion::FAST) {
                                        motion::appear(glyph, ("send-glyph", self.editing.is_some() as usize), motion::FAST, 5.)
                                    } else {
                                        glyph.into_any_element()
                                    };
                                    button
                                        .bg(theme::accent_gradient())
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .active(|s| s.opacity(0.7))
                                        .child(glyph)
                                }
                            })
                            .when_some(super::schedule::send_tooltip(reminders, self.editing.is_some(), empty), |button, hint| {
                                button.tooltip(tip(hint))
                            })
                            .on_mouse_down(MouseButton::Right, cx.listener(|this, _: &MouseDownEvent, _, cx| {
                                if this.editing.is_none() {
                                    cx.stop_propagation();
                                    this.open_send_menu(super::schedule::Target::Text, cx);
                                }
                            }))
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
                            .into_any_element()
                    }),
            )
            .children(self.render_bot_keyboard(chat, cx))
            .into_any_element()
    }

    // -- messages -----------------------------------------------------------

    /// `column_width` is that of the conversation, in interface points.
    fn render_message(&self, ix: usize, column_width: f32, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let empty = || div().into_any_element();
        let Some(open) = &store.open else { return empty() };
        let Some(last) = open.messages.get(ix) else { return empty() };
        let Some(chat) = store.chats.get(&open.chat_id) else { return empty() };

        // An album is drawn once, in the row of its last message; the rows
        // before it stay empty. The list keeps one row per message, and a
        // jump to any of them lands on the album.
        let album = album_range(&open.messages, ix);
        if ix + 1 != album.end {
            return empty();
        }
        let album = &open.messages[album];
        let first = &album[0];
        // The one with the caption speaks for the album.
        let message = album.iter().find(|m| !m.copy_text().is_empty()).unwrap_or(first);

        let previous = (ix + 1).checked_sub(album.len() + 1).and_then(|i| open.messages.get(i));
        let next = open.messages.get(ix + 1);
        let new_day = previous.is_none_or(|p| !util::same_day(p.date, first.date));
        let joins = |a: &Message, b: &Message| {
            a.sender == b.sender
                && a.outgoing == b.outgoing
                && !a.is_service()
                && !b.is_service()
                && (b.date - a.date).abs() < 300
                && util::same_day(a.date, b.date)
        };
        let first_in_group = previous.is_none_or(|p| !joins(p, first));
        let last_in_group = next.is_none_or(|n| !joins(last, n));

        let mut column = div()
            .w_full()
            .px(px(16.))
            .pt(px(if first_in_group { 8. } else { 2. }))
            .when(next.is_none(), |c| c.pb(px(10.)))
            .flex()
            .flex_col();

        if previous.is_none() && open.reached_top {
            column = column.pt(px(16.));
        }
        // The message a jump landed on flashes briefly.
        if self.convo.highlight.is_some_and(|id| album.iter().any(|m| m.id == id)) {
            let glow = div().absolute().top_0().left_0().size_full().bg(theme::accent_alpha(0.18));
            // Holds for a moment, then fades (stays lit with reduced motion
            // until the highlight is cleared).
            column = column.relative().child(if motion::reduced() {
                glow.into_any_element()
            } else {
                motion::animate(glow, ElementId::NamedInteger("jump-glow".into(), message.id as u64), 1500, |glow, t| {
                    glow.opacity(1. - t * t * t)
                })
            });
        }
        if new_day {
            column = column.child(pill(util::day_label(first.date)).mb(px(8.)).mt(px(4.)));
        }

        if let Content::Service(text) = &message.content {
            // "Maya pinned “Agenda for Thursday”": leads to the pinned message.
            if message.pin_target != 0 {
                let target = message.pin_target;
                let who = if chat.is_channel() { SharedString::default() } else { display_sender(store, message) };
                let what = store.find_message(target).map(|m| shorten(&crate::store::message_snippet(m, false), 48));
                let line: SharedString = match (who.is_empty(), what) {
                    (true, Some(what)) => format!("Pinned “{what}”").into(),
                    (true, None) => "A message was pinned".into(),
                    (false, Some(what)) => format!("{who} pinned “{what}”").into(),
                    (false, None) => format!("{who} pinned a message").into(),
                };
                let line = div()
                    .id(ElementId::NamedInteger("pin-line".into(), message.id as u64))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .active(|s| s.opacity(0.65))
                    .child(pill(line))
                    .on_click(cx.listener(move |this, _, _, cx| this.jump_in_open(target, cx)));
                return column.child(arrive(div().child(line), message.id)).into_any_element();
            }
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
        let picking = self.bulk_live();
        let room = bubble_room(column_width, show_avatars, picking);
        let bubble = self.render_bubble(chat, message, album, outgoing, first_in_group && show_avatars, last_in_group, room, cx);

        let picked = picking && album.iter().any(|m| self.bulk_has(m.id));
        let mut row = div().flex().items_end().gap(px(8.)).when(outgoing, |r| r.justify_end()).when(picked, |r| {
            r.rounded(px(12.)).bg(theme::accent_soft())
        });
        if picking {
            let mark_id = message.id;
            let on = picked;
            row = row.child(
                div()
                    .id(ElementId::NamedInteger("bulk-mark".into(), mark_id as u64))
                    .mb(px(6.))
                    .size(px(22.))
                    .flex_none()
                    .rounded_full()
                    .border_1()
                    .border_color(if on { theme::accent() } else { theme::text_faint() })
                    .when(on, |mark| mark.bg(theme::accent()))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .children(on.then(|| icon(ic::CHECK, 12., gpui::white())))
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        cx.stop_propagation();
                        let mods = event.modifiers();
                        this.bulk_click(mark_id, mods.platform, mods.shift, cx);
                    })),
            );
        }
        if show_avatars {
            row = row.child(if last_in_group {
                let (photo, accent) = store.sender_photo(message.sender);
                let sender = message.sender;
                // The picture leads to the sender's profile.
                avatar(store, photo, accent, &store.sender_name(sender), 32.)
                    .id(ElementId::NamedInteger("sender-avatar".into(), message.id as u64))
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .active(|s| s.opacity(0.7))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_profile(sender, cx)))
                    .into_any_element()
            } else {
                div().w(px(32.)).flex_none().into_any_element()
            });
        }
        let bubble = match self.inline_keyboard(chat.id, message.id, cx) {
            Some(keyboard) => div()
                .flex()
                .flex_col()
                .min_w_0()
                .max_w(px(BUBBLE_MAX))
                .gap(px(4.))
                .child(bubble)
                .child(keyboard)
                .into_any_element(),
            None => bubble,
        };
        // Swipe to reply: the root swipe recognizer asks which row the
        // scroll was over. Each painted row notes its visible part; rows
        // scrolled away paint nothing, so they are never picked.
        let row = row.relative().child(bubble).when(!picking, |row| {
            let view = cx.entity();
            let target = message.id;
            row.child(
                gpui::canvas(
                    |_, _, _| (),
                    move |bounds, _, window, _| {
                        let visible = bounds.intersect(&window.content_mask().bounds);
                        window.on_mouse_event(move |event: &gpui::ScrollEvent, phase, _, cx| {
                            if phase == gpui::DispatchPhase::Capture && visible.contains(&event.position) {
                                view.update(cx, |this, _| this.keyboard.reply_row = Some((target, visible)));
                            }
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
        });
        let row = arrive(row, last.id);
        // The row a swipe replied to slides aside and back, once.
        let row = match self.keyboard.reply_nudge.filter(|(id, _)| album.iter().any(|m| m.id == *id)) {
            Some((_, seq)) if !motion::reduced() => motion::animate(
                div().relative().child(row),
                ElementId::NamedInteger("reply-nudge".into(), seq),
                motion::MEDIUM,
                |row, t| row.left(px(-28. * (t * std::f32::consts::PI).sin())),
            ),
            _ => row,
        };
        column.child(row).into_any_element()
    }

    pub(super) fn outbox_read(&self, chat: &Chat, message: &Message) -> bool {
        if message.topic != 0 {
            return self.topic(chat.id, message.topic).is_some_and(|topic| message.id <= topic.last_read_outbox);
        }
        message.id <= chat.last_read_outbox
    }

    /// A poll option was tapped: votes at once, or ticks it for "Vote".
    fn poll_tap(&mut self, chat_id: i64, message_id: i64, option: i32, cx: &mut Context<Self>) {
        let request = self.store.poll_tap(chat_id, message_id, option);
        self.poll_send(chat_id, message_id, request, cx);
    }

    /// "Vote" under a multiple-choice poll, or "Retract vote".
    fn poll_action(&mut self, chat_id: i64, message_id: i64, retract: bool, cx: &mut Context<Self>) {
        let request = if retract {
            self.store.poll_retract(chat_id, message_id)
        } else {
            self.store.poll_submit(chat_id, message_id)
        };
        self.poll_send(chat_id, message_id, request, cx);
    }

    /// The new results arrive on their own, as an edit of the message.
    fn poll_send(&mut self, chat_id: i64, message_id: i64, request: Option<serde_json::Value>, cx: &mut Context<Self>) {
        cx.notify();
        let Some(request) = request else { return };
        let td = self.store.td.clone();
        let response = td.request(request);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                this.store.poll_finished(chat_id, message_id, result.is_ok());
                if let Err(error) = result {
                    this.show_notice(error.to_string(), cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn render_bubble(
        &self,
        chat: &Chat,
        message: &Message,
        // The messages drawn in this bubble: `message`, or its whole album.
        album: &[Message],
        outgoing: bool,
        show_name: bool,
        tail: bool,
        // Widest the bubble can be here: media is sized to it.
        room: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let store = &self.store;
        let id = message.id;
        let look = self.chat_look(chat.id);
        // One tick for an album: an item still on its way speaks for all.
        let sent = album.iter().find(|m| m.sending != Sending::Sent).or(album.last()).unwrap_or(message);
        let dim: Rgba = if outgoing { theme::out_dim() } else { theme::text_dim() };
        let tint: Rgba = if outgoing { theme::out_tint() } else { theme::in_tint() };
        let accent: Rgba = if outgoing { theme::hex(0xffffff) } else { theme::accent() };
        let element_id = |tag: &'static str| ElementId::NamedInteger(tag.into(), id as u64);
        // Telegram links and mentions in the text open inside the app.
        let view = cx.weak_entity();
        let opener = convo::link_opener(view.clone());
        let thread_root = store.open.as_ref().and_then(|o| o.thread.as_ref()).map(|t| t.thread_id);

        let footer = |on_media: bool| {
            let color: Rgba = if on_media { theme::hex(0xffffff) } else if outgoing { theme::out_dim() } else { theme::text_faint() };
            let state = (message.outgoing && !chat.is_channel() && chat.id != store.me).then(|| match sent.sending {
                Sending::Pending => (ic::CLOCK, color),
                Sending::Failed => (ic::ALERT, theme::danger()),
                Sending::Sent if self.outbox_read(chat, sent) => (ic::CHECKS, color),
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
                // Who wrote a signed channel post.
                .when(!message.signature.is_empty() && message.channel_post, |f| {
                    f.child(div().max_w(px(140.)).truncate().child(message.signature.clone())).child(div().w(px(3.)))
                })
                .when(message.edited, |f| f.child("edited"))
                .children(stickers::effect_badge(store, message, color))
                .child({
                    let date = message.date;
                    div()
                        .id(element_id("message-time"))
                        .child(SharedString::from(util::clock(date)))
                        // Worked out only when it is shown.
                        .tooltip(move |window, cx| tip(util::full_timestamp(date))(window, cx))
                })
                .when_some(state, |f, (path, color)| f.child(icon(path, 14., color)))
        };

        // Text block: body and timestamp share a line when they fit.
        let text_block = |text: &crate::store::RichText, tag: &'static str| {
            let emoji = stickers::inline_emoji(store, text, (id, tag));
            div()
                .flex()
                .flex_wrap()
                .items_end()
                .justify_end()
                .gap_x(px(10.))
                .child(div().flex_1().min_w_0().child(linked_text(self, view.clone(), message, text, outgoing, emoji)))
                .child(footer(false))
        };

        let mut header = Vec::<AnyElement>::new();
        if show_name {
            let (_, accent_id) = store.sender_photo(message.sender);
            let badges = match message.sender {
                Sender::User(id) => store.users.get(&id).map(|u| u.badges()),
                Sender::Chat(id) => store.chats.get(&id).map(|chat| store.chat_badges(chat)),
            }.unwrap_or_default();
            let sender = message.sender;
            // Admin title, or what kind of sender this is.
            let tag = self.sender_tag(chat, message);
            header.push(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .id(element_id("sender-name"))
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::name_color(accent_id))
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.8))
                            .child(store.sender_name(sender))
                            .on_click(cx.listener(move |this, _, _, cx| this.open_profile(sender, cx))),
                    )
                    .children(name_badges(store, badges, 13.))
                    .when_some(tag, |row, tag| {
                        row.child(div().flex_1().min_w(px(10.)))
                            .child(div().flex_none().text_size(px(11.5)).text_color(theme::text_faint()).child(tag))
                    })
                    .into_any_element(),
            );
        }
        // A channel's own post copied into its discussion group already
        // names the channel as its sender.
        let own_post = matches!(message.forward_origin, Origin::Chat(chat_id, _) if message.sender == Sender::Chat(chat_id));
        if !message.forwarded_from.is_empty() && !own_post {
            let origin = message.forward_origin;
            let label = div()
                .id(element_id("forwarded"))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(13.))
                .text_color(accent)
                .child(icon(ic::FORWARD, 13., accent))
                .child(div().truncate().child(SharedString::from(format!("Forwarded from {}", message.forwarded_from))));
            // Leads to the original when Telegram says where it is.
            header.push(if origin == Origin::Unknown {
                label.into_any_element()
            } else {
                label
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.8))
                    .active(|s| s.opacity(0.65))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_origin(origin, cx)))
                    .into_any_element()
            });
        }
        // In a comment thread every message replies to the post: say so only
        // for replies to other comments.
        if let Some(reply) = message.reply.as_ref().filter(|r| Some(r.message_id) != thread_root || !r.quote.is_empty()) {
            let target = reply.same_chat.then(|| store.cached_in_chat(message.chat_id, reply.message_id)).flatten();
            let name: SharedString = if !reply.origin.is_empty() {
                reply.origin.clone()
            } else {
                target.map(|m| display_sender(store, m)).unwrap_or_else(|| "Reply".into())
            };
            let saved = target.map(|m| m.can_be_saved).unwrap_or(true);
            let show_thumb = !chat.protected && !matches!(chat.kind, ChatKind::Secret { .. }) && saved;
            let media = if !show_thumb {
                None
            } else if target.is_some() {
                target.and_then(|m| m.thumb.clone())
            } else {
                reply.thumb.clone()
            };
            let quote = reply_quote_text(reply, target, media.is_some());
            let reply_id = reply.message_id;
            let same_chat = reply.same_chat;
            header.push(
                div()
                    .id(element_id("reply"))
                    .my(px(2.))
                    .pl(px(9.))
                    .pr(px(10.))
                    .py(px(4.))
                    .rounded(px(theme::RADIUS_INSET - 2.))
                    .bg(tint)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .active(|s| s.opacity(0.7))
                    .child(reply_block(store, media.as_ref(), target.map(|m| &m.content), name, accent, quote, dim))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        // Loads the history around it if it isn't in memory.
                        if same_chat {
                            this.jump_in_open(reply_id, cx);
                        }
                    }))
                    .into_any_element(),
            );
        }

        let padded = |children: Vec<AnyElement>| div().px(px(13.)).pt(px(8.)).pb(px(7.)).flex().flex_col().gap(px(2.)).children(children);

        let mut bare = false;
        let body: Div = match &message.content {
            Content::Text(text) if header.is_empty() && stickers::big_emoji(store, message, text).is_some() => {
                // A lone animated emoji: drawn big, like a sticker.
                bare = true;
                let emoji = stickers::big_emoji(store, message, text).unwrap_or_else(|| div().into_any_element());
                div().flex().flex_col().items_end().gap(px(4.)).child(emoji).child(footer(true))
            }
            Content::Text(text) => {
                match &message.preview {
                    // With a link preview the card sits between the text and the time.
                    Some(preview) => {
                        let emoji = stickers::inline_emoji(store, text, (id, "text"));
                        header.push(linked_text(self, view.clone(), message, text, outgoing, emoji));
                        header.push(self.link_preview(preview, outgoing, PREVIEW_W.min(room - BUBBLE_PAD), element_id("preview"), opener.clone()));
                        header.push(div().flex().justify_end().child(footer(false)).into_any_element());
                    }
                    None => header.push(text_block(text, "text").into_any_element()),
                }
                padded(header)
            }
            Content::Photo { caption, .. } | Content::Video { caption, .. } => {
                // Media stands by itself, never on the bubble's colour.
                bare = true;
                let media = match &message.content {
                    _ if album.len() > 1 => self.album_grid(album, room, element_id("album"), cx),
                    Content::Photo { picture, .. } => self.media(id, picture.as_ref(), None, None, room, element_id("photo"), cx),
                    // GIFs play by themselves, silently and on repeat.
                    Content::Video { thumb, file, gif: true, .. } => {
                        narrow_video(self.gif_media(thumb.as_ref(), *file, element_id("video"), id, cx), thumb.as_ref(), room)
                    }
                    Content::Video { thumb, .. } => narrow_video(self.video_tile(message, element_id("video"), cx), thumb.as_ref(), room),
                    _ => self.video_tile(message, element_id("video"), cx),
                };
                let below = album.iter().any(|m| !m.reactions.is_empty() || m.replies.is_some());
                media_bubble(header, media, caption.is_empty().then(|| footer(true)), (!caption.is_empty()).then(|| text_block(caption, "caption")), outgoing)
                    .when(below, |b| b.pb(px(4.)))
            }
            Content::VideoNote { thumb, file, duration, viewed } => {
                // A bare circle that plays in place.
                bare = true;
                let note = self.video_note(message, thumb.as_ref(), *file, *duration, *viewed, cx);
                div().flex().flex_col().child(note.child(div().absolute().right(px(2.)).bottom(px(2.)).child(footer(true))))
            }
            Content::Sticker { picture, emoji, animated } => {
                bare = true;
                let sticker = stickers::sticker(store, picture.as_ref(), emoji, animated.as_ref(), id, 168.);
                div().flex().flex_col().items_end().gap(px(4.)).child(sticker).child(footer(true))
            }
            Content::Document { name, size, file, caption } => {
                let downloading = store.is_downloading(*file);
                let detail: SharedString = if downloading { "Downloading…".into() } else { util::file_size(*size).into() };
                header.push(self.attachment(ic::FILE, name.clone(), detail, *file, outgoing, element_id("file"), cx));
                header.push(if caption.is_empty() { div().flex().justify_end().child(footer(false)).into_any_element() } else { text_block(caption, "caption").into_any_element() });
                padded(header)
            }
            Content::Audio { caption, .. } => {
                header.push(self.music_row(message, outgoing, cx));
                header.push(if caption.is_empty() { div().flex().justify_end().child(footer(false)).into_any_element() } else { text_block(caption, "caption").into_any_element() });
                padded(header)
            }
            Content::Voice { caption, transcript, transcribing, .. } => {
                let voice = self.voice_row(message, outgoing, cx);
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
                        .text_color(if *transcribing { dim } else if outgoing { theme::hex(0xffffff) } else { theme::text() })
                        .child(text);
                    // Breathes while the transcript is still being produced.
                    header.push(if *transcribing { motion::pulse(line, element_id("transcribing")) } else { line.into_any_element() });
                }
                header.push(if caption.is_empty() { div().flex().justify_end().child(footer(false)).into_any_element() } else { text_block(caption, "caption").into_any_element() });
                padded(header)
            }
            Content::Location(place) => {
                header.push(self.sharing_location_row(place, message, outgoing, cx));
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
            Content::Poll { question, options, voters, closed, multiple, results, members_only, .. } => {
                let chat_id = message.chat_id;
                // One vote at a time: nothing can be tapped while one is on its way.
                let busy = store.poll_busy(chat_id, id) || options.iter().any(|o| o.choosing);
                let votable = message.poll_votable();
                let draft = store.poll_draft(chat_id, id);
                header.push(div().font_weight(FontWeight::SEMIBOLD).child(question.clone()).into_any_element());
                header.push(
                    div()
                        .text_size(px(12.))
                        .text_color(dim)
                        .child(SharedString::from(poll_caption(*closed, *multiple, *members_only)))
                        .into_any_element(),
                );
                for (ix, option) in options.iter().enumerate() {
                    let picked = option.chosen || option.choosing || (votable.is_some() && draft.contains(&(ix as i32)));
                    // Percentages once Telegram shares them; until then a
                    // radio button or checkbox to vote with.
                    let lead = if *results {
                        div().font_weight(FontWeight::SEMIBOLD).text_size(px(13.)).child(SharedString::from(format!("{}%", option.percent)))
                    } else {
                        div()
                            .mt(px(2.))
                            .size(px(16.))
                            .border_2()
                            .border_color(if picked { accent } else { dim })
                            .map(|mark| if *multiple { mark.rounded(px(4.)) } else { mark.rounded_full() })
                            .when(picked, |mark| mark.bg(accent))
                    };
                    header.push(
                        div()
                            .id(ElementId::NamedInteger(format!("poll-option-{ix}").into(), id as u64))
                            .mt(px(6.))
                            .w(px(280.))
                            .max_w_full()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .when(busy, |row| row.opacity(0.6))
                            .when(votable.is_some() && !busy, |row| {
                                row.cursor_pointer()
                                    .hover(|s| s.opacity(0.85))
                                    .active(|s| s.opacity(0.65))
                                    .on_click(cx.listener(move |this, _, _, cx| this.poll_tap(chat_id, id, ix as i32, cx)))
                            })
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(div().w(px(36.)).flex_none().child(lead))
                                    .child(div().flex_1().min_w_0().child(option.text.clone()))
                                    .when(*results && picked, |row| row.child(icon(ic::CHECK, 14., accent))),
                            )
                            .when(*results, |row| {
                                row.child(
                                    div().ml(px(44.)).h(px(6.)).rounded_full().bg(tint).child(
                                        div()
                                            .h_full()
                                            .rounded_full()
                                            .bg(accent)
                                            .w(gpui::relative((option.percent as f32 / 100.).clamp(0.02, 1.))),
                                    ),
                                )
                            })
                            .into_any_element(),
                    );
                }
                // Submit the ticked options, or take a vote back.
                let action = match votable {
                    Some(true) => Some(("Vote", false, !draft.is_empty() && !busy)),
                    _ if message.poll_retractable() => Some(("Retract vote", true, !busy)),
                    _ => None,
                };
                header.push(
                    div()
                        .mt(px(6.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(div().text_size(px(12.)).text_color(dim).child(SharedString::from(format!("{voters} vote{}", if *voters == 1 { "" } else { "s" }))))
                        .when_some(action, |row, (label, retract, enabled)| {
                            row.child(
                                div()
                                    .id(element_id("poll-action"))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(accent)
                                    .child(label)
                                    .when(!enabled, |b| b.opacity(0.45))
                                    .when(enabled, |b| {
                                        b.cursor_pointer()
                                            .hover(|s| s.opacity(0.8))
                                            .active(|s| s.opacity(0.6))
                                            .on_click(cx.listener(move |this, _, _, cx| this.poll_action(chat_id, id, retract, cx)))
                                    }),
                            )
                        })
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
                                .child(SharedString::from(super::view_once::unsupported_text(label))),
                        )
                        .child(footer(false))
                        .into_any_element(),
                );
                padded(header)
            }
            Content::Service(_) => div(),
        };

        // Every item of an album keeps its own reactions.
        let reactions = album.iter().any(|m| !m.reactions.is_empty()).then(|| {
            div().flex().flex_wrap().gap(px(4.)).px(px(if bare { 0. } else { 10. })).pb(px(8.)).children(
                album.iter().flat_map(|m| m.reactions.iter().enumerate().map(move |(ix, reaction)| (m, ix, reaction))).map(|(member, ix, reaction)| {
                    let kind = reaction.kind.clone();
                    let (chat_id, id) = (member.chat_id, member.id);
                    let interactive = kind != crate::store::ReactionKind::Paid
                        && self.secret_allows(chat.kind, super::secret::Feature::React);
                    div()
                        .id(ElementId::NamedInteger(format!("reaction-{ix}").into(), id as u64))
                        .h(px(26.))
                        .px(px(8.))
                        .gap(px(4.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .line_height(px(18.))
                        .when(interactive, |chip| chip.cursor_pointer().hover(|s| s.opacity(0.85)).active(|s| s.opacity(0.65)))
                        .map(|chip| match (reaction.chosen, outgoing || bare) {
                            (true, true) => chip.bg(theme::hex(0xffffff)).text_color(look.out()),
                            (true, false) => chip.bg(theme::accent()).text_color(theme::hex(0xffffff)),
                            (false, _) => chip.bg(if bare { theme::bubble_in() } else { tint }),
                        })
                        .child(
                            div()
                                .size(px(18.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(17.))
                                .line_height(px(17.))
                                .font_family("Apple Color Emoji")
                                .child(self.reaction_art(&kind, 18., false)),
                        )
                        .child(self.reaction_pill_tail(chat, reaction, if reaction.chosen && (outgoing || bare) {
                            theme::hex(0xffffff)
                        } else if reaction.chosen {
                            theme::accent()
                        } else if bare {
                            theme::bubble_in()
                        } else {
                            tint
                        }))
                        .when(interactive, |chip| chip.on_click(cx.listener(move |this, _, _, cx| this.tap_reaction(chat_id, id, kind.clone(), cx))))
                }),
            )
        });

        // Channel posts with a discussion: the way into their comments.
        let replies = album.iter().find_map(|m| Some((m.id, m.replies?)));
        let comments = replies.filter(|_| chat.is_channel() && thread_root.is_none() && sent.sending == Sending::Sent).map(|(id, count)| {
            let label: SharedString = match count {
                0 => "Leave a comment".into(),
                1 => "1 comment".into(),
                n => format!("{} comments", util::compact_count(n)).into(),
            };
            let chat_id = chat.id;
            div()
                .id(element_id("comments"))
                .mx(px(4.))
                .mb(px(4.))
                .h(px(34.))
                .pl(px(10.))
                .pr(px(8.))
                .gap(px(8.))
                .rounded(px(look.media_radius()))
                .bg(tint)
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(accent)
                .hover(|s| s.opacity(0.85))
                .active(|s| s.opacity(0.65))
                .child(icon(ic::COMMENT, 15., accent))
                .child(label)
                .child(div().flex_1().min_w(px(12.)))
                .child(icon(ic::CHEVRON_RIGHT, 14., dim))
                .on_click(cx.listener(move |this, _, _, cx| this.open_comments(chat_id, id, cx)))
        });

        let (big, small) = look.shape.radii();
        let (big, small) = (px(big), px(small));
        let bubble = div()
            .id(element_id("bubble"))
            .max_w(px(BUBBLE_MAX))
            .min_w_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .when(!bare, |b| {
                let (fill, ink) = bubble_colors(outgoing, &look);
                b.bg(fill)
                    .text_color(ink)
                    .rounded(big)
                    .when(tail && outgoing, |b| b.rounded_br(small))
                    .when(tail && !outgoing, |b| b.rounded_bl(small))
            })
            .child(body)
            .children(reactions)
            .children(comments)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    this.open_message_menu(id, event.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                let mods = event.modifiers();
                if this.bulk_click(id, mods.platform, mods.shift, cx) {
                    cx.stop_propagation();
                    return;
                }
                if event.click_count() == 2 {
                    this.message_double_clicked(id, window, cx);
                }
            }))
            .into_any_element();
        stickers::with_effect(store, message, bubble)
    }

    /// Photo or video thumbnail. With `file`, clicking downloads and opens it
    /// in the default player; without, it opens the in-app viewer.
    /// Card for a link: site, title, description and the page's image.
    fn link_preview(
        &self,
        preview: &LinkPreview,
        outgoing: bool,
        // Width of the card, unless longer text beside it makes it wider.
        card: f32,
        id: ElementId,
        open: impl Fn(&SharedString, bool, &mut Window, &mut App) + 'static,
    ) -> AnyElement {
        let accent: gpui::Hsla = if outgoing { gpui::white() } else { theme::accent().into() };
        let soft: gpui::Hsla = if outgoing { theme::out_dim().into() } else { theme::text_dim().into() };

        // `w` of None fills the card's width.
        let image = |picture: &Picture, w: Option<f32>, h: f32| -> AnyElement {
            // Asking for the path also starts the download.
            let frame = div().h(px(h)).flex_none().rounded(px(8.)).overflow_hidden().bg(theme::code_bg());
            let frame = match w {
                Some(w) => frame.w(px(w)),
                None => frame.w_full(),
            };
            match (self.store.file_path(picture.file), picture.mini.clone()) {
                (Some(path), _) => frame
                    .child(img(PathBuf::from(path.as_ref())).size_full().rounded(px(8.)).object_fit(ObjectFit::Cover))
                    .into_any_element(),
                (None, Some(mini)) => {
                    frame.child(img(mini).size_full().rounded(px(8.)).object_fit(ObjectFit::Cover)).into_any_element()
                }
                (None, None) => frame.into_any_element(),
            }
        };

        let mut text = div().flex_1().min_w_0().flex().flex_col().gap(px(1.));
        if !preview.site.is_empty() {
            text = text.child(
                div().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(accent).child(preview.site.clone()),
            );
        }
        if !preview.title.is_empty() {
            text = text.child(
                div()
                    .max_h(px(38.))
                    .overflow_hidden()
                    .line_clamp(2)
                    .text_ellipsis()
                    .text_size(px(13.5))
                    .line_height(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(preview.title.clone()),
            );
        }
        if !preview.description.is_empty() {
            text = text.child(
                div()
                    .max_h(px(54.))
                    .overflow_hidden()
                    .line_clamp(3)
                    .text_ellipsis()
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(soft)
                    .child(preview.description.clone()),
            );
        }

        let body = match &preview.picture {
            Some(picture) if preview.large => {
                let (_, h) = fit(picture.width, picture.height, card, 240.);
                div().flex().flex_col().gap(px(7.)).child(text).child(image(picture, None, h))
            }
            Some(picture) => div().flex().items_start().gap(px(10.)).child(text).child(image(picture, Some(54.), 54.)),
            None => div().flex().child(text),
        };

        let url = preview.url.clone();
        div()
            .id(id)
            .mt(px(5.))
            .mb(px(2.))
            .min_w(px(card))
            .flex()
            .rounded(px(theme::RADIUS_INSET))
            .overflow_hidden()
            .bg(if outgoing { theme::out_tint() } else { theme::in_tint() })
            .cursor_pointer()
            .hover(|s| s.opacity(0.92))
            .active(|s| s.opacity(0.8))
            .child(div().w(px(3.)).flex_none().bg(accent))
            .child(body.flex_1().min_w_0().pl(px(9.)).pr(px(11.)).pt(px(6.)).pb(px(9.)))
            .on_click(move |_, window, cx| open(&url, false, window, cx))
            .into_any_element()
    }

    fn media(
        &self,
        message_id: i64,
        picture: Option<&Picture>,
        file: Option<i32>,
        label: Option<SharedString>,
        room: f32,
        id: ElementId,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let store = &self.store;
        let path = picture.and_then(|p| store.file_path(p.file));
        // Not here yet (held by the download rules, or a spoiler): a click fetches it.
        let fetch = picture.map(|p| p.file).filter(|_| path.is_none());
        let (w, h) = within(photo_size(picture, path.as_deref()), room);
        // Corners follow the chat's bubble shape.
        let radius = px(super::appearance::current().media_radius());
        let image: Option<AnyElement> = match (&path, picture.and_then(|p| p.mini.clone())) {
            (Some(path), _) => Some(
                img(PathBuf::from(path.as_ref()))
                    .size_full()
                    .rounded(radius)
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
            ),
            (None, Some(mini)) => {
                Some(img(mini).size_full().rounded(radius).object_fit(ObjectFit::Contain).into_any_element())
            }
            (None, None) => None,
        };
        let busy = file.is_some_and(|f| store.is_downloading(f));

        div()
            .id(id)
            .w(px(w))
            .h(px(h))
            .relative()
            .rounded(radius)
            .overflow_hidden()
            .bg(theme::raised())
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
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                let mods = event.modifiers();
                if this.bulk_click(message_id, mods.platform, mods.shift, cx) {
                    cx.stop_propagation();
                    return;
                }
                match file {
                    Some(file) => this.open_file(file, cx),
                    None => {
                        if path.is_some() {
                            this.open_media_viewer(message_id, window, cx);
                        } else if let Some(file) = fetch {
                            this.store.download_asked(file, 32);
                            cx.notify();
                        }
                    }
                }
            }))
    }

    /// An album as one tight grid, its items in order, scaled down as a whole
    /// where there is less room than it asks for.
    fn album_grid(&self, album: &[Message], room: f32, id: ElementId, cx: &mut Context<Self>) -> Stateful<Div> {
        let sizes: Vec<(f32, f32)> = album
            .iter()
            .map(|m| match &m.content {
                Content::Photo { picture: Some(p), .. } | Content::Video { thumb: Some(p), .. } => (p.width, p.height),
                _ => (0., 0.),
            })
            .collect();
        let (cells, size) = album_layout(&sizes);
        let (width, height) = within(size, room);
        let scale = width / size.0;
        let tiles: Vec<_> =
            album.iter().zip(cells).map(|(message, cell)| self.album_tile(message, cell.map(|v| v * scale), (width, height), cx)).collect();
        div().id(id).relative().flex_none().w(px(width)).h(px(height)).children(tiles)
    }

    /// One cell of an album, cropped to fill it. A click opens that message
    /// in the viewer; a right-click, its own menu.
    fn album_tile(&self, message: &Message, [x, y, w, h]: [f32; 4], grid: (f32, f32), cx: &mut Context<Self>) -> Stateful<Div> {
        let id = message.id;
        let (picture, duration) = match &message.content {
            Content::Photo { picture, .. } => (picture.as_ref(), None),
            Content::Video { thumb, duration, .. } => (thumb.as_ref(), Some(*duration)),
            _ => (None, None),
        };
        // Asking for the path also starts the download.
        let path = picture.and_then(|p| self.store.file_path(p.file));
        // A photo opens once it is here; a video streams.
        let ready = duration.is_some() || path.is_some();
        // A photo held by the download rules (or a spoiler) is fetched by a click.
        let fetch = picture.map(|p| p.file).filter(|_| !ready);
        // Only the grid's own corners are round.
        let (left, top, right, bottom) = (x < 0.5, y < 0.5, x + w > grid.0 - 0.5, y + h > grid.1 - 0.5);
        let corner = super::appearance::current().media_radius();
        let radius = |on: bool| px(if on { corner } else { 0. });
        let corners = [radius(left && top), radius(top && right), radius(right && bottom), radius(bottom && left)];
        let image = match (&path, picture.and_then(|p| p.mini.clone())) {
            (Some(path), _) => Some(img(PathBuf::from(path.as_ref()))),
            (None, Some(mini)) => Some(img(mini)),
            (None, None) => None,
        };
        div()
            .id(ElementId::NamedInteger("album-tile".into(), id as u64))
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(w))
            .h(px(h))
            .map(|tile| round_corners(tile, corners))
            .overflow_hidden()
            .bg(theme::raised())
            .cursor_pointer()
            .hover(|s| s.opacity(0.94))
            .active(|s| s.opacity(0.8))
            .children(image.map(|image| round_corners(image.size_full().object_fit(ObjectFit::Cover), corners)))
            .when_some(duration, |tile, duration| {
                tile.child(
                    div().absolute().size_full().top_0().left_0().flex().items_center().justify_center().child(
                        div()
                            .size(px(40.))
                            .rounded_full()
                            .bg(theme::hexa(0x000000, 0.55))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic::PLAY, 18., gpui::white())),
                    ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .left(px(6.))
                        .px(px(7.))
                        .h(px(20.))
                        .rounded_full()
                        .bg(theme::hexa(0x000000, 0.5))
                        .text_size(px(11.))
                        .line_height(px(20.))
                        .text_color(gpui::white())
                        .child(SharedString::from(util::duration(duration))),
                )
            })
            .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
                cx.stop_propagation();
                let mods = event.modifiers();
                if this.bulk_click(id, mods.platform, mods.shift, cx) {
                    return;
                }
                if ready {
                    this.open_media_viewer(id, window, cx);
                } else if let Some(file) = fetch {
                    this.store.download_asked(file, 32);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_message_menu(id, event.position, window, cx);
                }),
            )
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
                    .child(div().text_size(px(12.5)).text_color(if outgoing { theme::out_dim() } else { theme::text_dim() }).child(detail)),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.open_file(file, cx)))
            .into_any_element()
    }

    /// Inline code was clicked: copy it, unless the message changed or may no
    /// longer be copied since it was drawn as `text`.
    fn copy_code(&mut self, chat_id: i64, id: i64, text: &str, span: &std::ops::Range<usize>, cx: &mut Context<Self>) {
        let Some(message) = self.store.find_message(id).filter(|m| m.chat_id == chat_id) else { return };
        let front = self.account_active && !self.app_lock.locked;
        let idle = self.plain_press && self.menu.is_none() && self.selection.is_none() && !self.bulk_live();
        let protected = self.store.chats.get(&chat_id).is_none_or(|chat| chat.protected);
        if !may_copy_code(front, idle, protected, self.message_props(message).copy) {
            return;
        }
        let Some(code) = message.code_slice(text, span).map(str::to_string) else { return };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(code));
        self.show_notice("Copied", cx);
    }

    // -- overlays -----------------------------------------------------------

    fn open_message_menu(&mut self, id: i64, position: gpui::Point<gpui::Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if self.present_bulk_menu(id, position, window, cx) {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let (chat, epoch) = (open.chat_id, open.epoch);
        let request = self.menu_request;
        self.fetch_props(id, cx);
        self.prime_receipts(id, cx);
        let choices = self.quick_reactions(chat, id);
        cx.spawn_in(window, async move |this, cx| {
            // One bounded wait for reactions and receipts. Opening never stacks a second delay.
            let started = std::time::Instant::now();
            let budget = std::time::Duration::from_millis(150);
            let timeout = cx.background_executor().timer(budget);
            let quick = match futures::future::select(Box::pin(choices), timeout).await {
                futures::future::Either::Left((list, _)) => list,
                futures::future::Either::Right(_) => None,
            };
            let remaining = budget.saturating_sub(started.elapsed());
            if !remaining.is_zero() {
                let pending = this.update(cx, |this, _| this.receipts_pending(id)).unwrap_or(false);
                if pending {
                    cx.background_executor().timer(remaining).await;
                }
            }
            this.update_in(cx, |this, window, cx| {
                if !this.account_active || this.app_lock.locked || this.menu_request != request || !this.store.window_is(chat, epoch) {
                    return;
                }
                if this.store.find_message(id).is_none() {
                    return;
                }
                let Some(actions) = this.message_actions(id) else { return };
                let fallback = Menu { position, target: MenuTarget::Message(id) };
                if let Some(quick) = quick {
                    use super::native_menu::{self, Item};
                    let mut items = Vec::new();
                    if !quick.is_empty() {
                        let mut palette: Vec<_> = quick.iter().map(|(key, emoji)| {
                            Item::new(key, if emoji.as_ref() == "❤" { "❤️" } else { emoji.as_ref() }, "")
                        }).collect();
                        palette.push(Item::new("more", "More Reactions", "chevron.down.circle"));
                        items.push(Item::palette(palette));
                    }
                    let mut placed = false;
                    for (key, title, symbol, _) in actions {
                        let item = Item::new(key, title, symbol);
                        if matches!(key, "copy" | "delete") && !items.is_empty() {
                            items.push(Item::separator());
                        }
                        if key == "delete" && !this.bulk_has(id) {
                            if let Some(receipt) = this.receipt_item(id) {
                                items.push(receipt);
                                placed = true;
                            }
                        }
                        items.push(match key {
                            "copy" => item.shortcut("c"),
                            "reply" => item.shortcut("r"),
                            "delete" => item.destructive(),
                            _ => item,
                        });
                    }
                    if !placed && !this.bulk_has(id) {
                        if let Some(receipt) = this.receipt_item(id) {
                            items.push(receipt);
                        }
                    }
                    let selected = this.selected_range(id);
                    if native_menu::popup(window, cx, items, move |this, key, window, cx| {
                        if !this.account_active || this.app_lock.locked || this.menu_request != request || !this.store.window_is(chat, epoch) || this.selected_range(id) != selected {
                            return;
                        }
                        if key == "receipt-more" {
                            this.menu = Some(fallback);
                            this.receipts.detail = true;
                            this.load_more_receipts(cx);
                            cx.notify();
                        } else if key == "more" {
                            this.menu = Some(fallback);
                            this.load_reactions(id, true, cx);
                            cx.notify();
                        } else if let Some((_, emoji)) = quick.into_iter().find(|(k, _)| *k == key) {
                            this.tap_reaction(chat, id, crate::store::ReactionKind::Emoji(emoji), cx);
                        } else {
                            this.message_action(id, key, window, cx);
                        }
                    }) {
                        return;
                    }
                }
                this.menu = Some(fallback);
                this.load_reactions(id, false, cx);
                cx.notify();
            }).ok();
        }).detach();
    }

    fn message_actions(&self, id: i64) -> Option<Vec<(&'static str, &'static str, &'static str, &'static str)>> {
        let message = self.store.find_message(id)?;
        let chat = self.store.chats.get(&message.chat_id)?;
        let props = self.message_props(message);
        let reply = self.bottom_bar(chat) == convo::BottomBar::Composer && props.reply;
        let selected = self.selected_range(id).is_some();
        let quote = selected && reply && !matches!(chat.kind, ChatKind::Secret { .. });
        if self.bulk_has(id) {
            return Some(self.bulk_action_rows());
        }
        let actions = [
            ("select", "Select", "checkmark.circle", ic::CHECK, !message.is_service()),
            ("resend", "Resend", "arrow.clockwise", ic::SEND, message.can_resend),
            ("quote", "Quote", "text.quote", ic::QUOTE, quote),
            ("reply", "Reply", "arrowshape.turn.up.left", ic::REPLY, reply),
            ("copy", if selected { "Copy Selected Text" } else { "Copy Text" }, "doc.on.doc", ic::COPY, props.copy && !message.copy_text().is_empty()),
            ("edit", "Edit", "pencil", ic::EDIT, props.edit),
            ("pin-message", if message.pinned { "Unpin" } else { "Pin" }, if message.pinned { "pin.slash" } else { "pin" }, ic::PIN, props.pin),
            ("translate", "Translate", "character.bubble", ic::TEXT, props.translate),
            ("copy-link", "Copy Message Link", "link", ic::LINK, props.link),
            ("report", "Report", "exclamationmark.bubble", ic::ALERT, props.report),
            ("report-spam", "Report Spam", "flag", ic::SHIELD, props.spam),
            ("moderate", "Ban or Restrict…", "hand.raised", ic::BAN, self.can_moderate_message(message)),
            ("forward", "Forward", "arrowshape.turn.up.right", ic::FORWARD, props.forward),
            ("stop-poll", "Stop Poll", "stop.circle", ic::BAN, self.polls_can_stop(message)),
            ("delete", "Delete", "trash", ic::TRASH, props.delete_all || props.delete_self),
        ];
        Some(actions.into_iter().filter_map(|(key, title, symbol, icon, show)| show.then_some((key, title, symbol, icon))).collect())
    }

    fn message_action(&mut self, id: i64, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        if key == "select" {
            if self.message_actions(id).is_some_and(|items| items.iter().any(|item| item.0 == key)) {
                self.bulk_begin(id, cx);
            }
            return;
        }
        if self.bulk_has(id) {
            self.bulk_dispatch(key, window, cx);
            return;
        }
        if !self.message_actions(id).is_some_and(|items| items.iter().any(|item| item.0 == key)) { return; }
        let Some(chat) = self.store.open.as_ref().map(|o| o.chat_id) else { return };
        match key {
            "resend" => self.resend_message(chat, id, cx),
            "quote" => self.start_quote(id, window, cx),
            "reply" => self.start_reply(id, window, cx),
            "copy" => self.copy_message(id, cx),
            "edit" => self.start_edit(id, window, cx),
            "pin-message" => self.toggle_message_pin(id, cx),
            "translate" => self.open_translate(id, cx),
            "copy-link" => self.copy_message_link(id, cx),
            "report" => self.open_report(id, cx),
            "report-spam" => self.open_spam_report(id, cx),
            "moderate" => self.open_moderation(id, cx),
            "forward" => self.start_forward(id, window, cx),
            "stop-poll" => self.polls_ask_stop(id, cx),
            "delete" => self.delete_asking(id, cx),
            _ => {}
        }
    }

    /// The open chat's header buttons a narrow header has no room for, as rows
    /// of the in-app menu. The native one adds its own (`open_chat_header_menu`).
    fn folded_actions(&self, id: i64, window: &Window) -> Vec<(&'static str, &'static str, &'static str)> {
        let here = self.store.open.as_ref().is_some_and(|open| open.chat_id == id);
        // A topic's header keeps its search button.
        if !here || !self.compact(window) || self.shown_topic().is_some() {
            return Vec::new();
        }
        let mut actions = Vec::new();
        if self.pins_here() {
            actions.push(("find", "Search", ic::SEARCH));
        }
        if self.folded_callee(id).is_some() {
            actions.push(("call", "Call", ic::PHONE));
            actions.push(("video-call", "Video Call", ic::VIDEO));
        }
        actions
    }

    fn folded_callee(&self, id: i64) -> Option<i64> {
        match self.store.chats.get(&id)?.kind {
            ChatKind::Private { user_id } if self.can_call(user_id) => Some(user_id),
            _ => None,
        }
    }

    fn folded_action(&mut self, id: i64, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        cx.notify();
        // Only for the chat the menu was opened on.
        if self.store.open.as_ref().is_none_or(|open| open.chat_id != id) {
            return;
        }
        if key == "find" {
            self.open_find(window, cx);
        } else if let Some(user_id) = self.folded_callee(id) {
            self.start_call(user_id, key == "video-call", cx);
        }
    }

    pub(super) fn render_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu?;
        if !self.call_in_front() && self.viewer.is_none() && !self.keyboard.popup.contains_focused(window, cx) {
            self.keyboard.popup_return = window.focused(cx);
            window.focus(&self.keyboard.popup, cx);
        }
        let store = &self.store;
        let mut panel = div()
            .id("menu")
            .track_focus(&self.keyboard.popup)
            .tab_group()
            .occlude()
            .w(px(232.))
            .p(px(6.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .flex()
            .flex_col()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.menu = None;
                cx.notify();
            }));

        match menu.target {
            MenuTarget::Message(id) => {
                let chat_id = store.find_message(id)?.chat_id;
                if !self.bulk_has(id) {
                    panel = panel.children(self.reaction_menu(chat_id, id, cx));
                }
                let actions = self.message_actions(id)?;
                let mut placed = false;
                for (key, label, _, icon) in actions {
                    if key == "delete" && !self.bulk_has(id) {
                        if let Some(receipt) = self.receipt_disclosure(id, cx) {
                            panel = panel.child(receipt);
                            placed = true;
                        }
                    }
                    panel = panel.child(menu_item(key, icon, label, key == "delete").on_click(cx.listener(move |this, _, window, cx| {
                        this.message_action(id, key, window, cx);
                    })));
                }
                if !placed && !self.bulk_has(id) {
                    if let Some(receipt) = self.receipt_disclosure(id, cx) {
                        panel = panel.child(receipt);
                    }
                }
            }
            MenuTarget::Chat(id) => {
                for (key, title, icon) in self.folded_actions(id, window) {
                    panel = panel.child(menu_item(key, icon, title, false).on_click(cx.listener(move |this, _, window, cx| {
                        this.folded_action(id, key, window, cx);
                    })));
                }
                for (key, title, _, icon) in self.chat_menu_items(id)? {
                    panel = panel.child(menu_item(key, icon, title, super::sidebar::destructive(key)).on_click(cx.listener(move |this, _, window, cx| {
                        this.chat_menu_action(id, key, window, cx);
                    })));
                }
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
        if self.viewer.is_none() {
            // Closed (Escape, a swipe, a notification): its player goes.
            self.release_media_viewer();
            return None;
        }
        if let Some(viewer) = self.render_media_viewer(cx) {
            return Some(deferred(viewer).with_priority(2).into_any_element());
        }
        let path = self.viewer.clone()?;
        let viewer = div()
            .id("viewer")
            .when_some(self.player.focus.clone(), |viewer, focus| viewer.track_focus(&focus).tab_group())
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .p(px(48.))
            .bg(theme::scrim())
            .cursor_pointer()
            .child(img(PathBuf::from(path.as_ref())).size_full().rounded(px(theme::RADIUS_ROW)).object_fit(ObjectFit::Contain))
            .on_click(cx.listener(|this, _, window, cx| this.close_media_viewer(window, cx)));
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

/// Cut text to at most `max` characters, with an ellipsis if it was longer.
fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.truncate(out.trim_end().len());
    out.push('…');
    out
}

/// Flatten the selection and the formatting together so a highlight can
/// cross links, code, and custom emoji without replacing their styles.
fn linked_text(
    this: &Hotline,
    view: gpui::WeakEntity<Hotline>,
    message: &Message,
    text: &RichText,
    outgoing: bool,
    emoji: Vec<stickers::InlineEmoji>,
) -> AnyElement {
    let id = message.id;
    let selectable = this.store.chats.get(&message.chat_id).is_some_and(|chat| !chat.protected)
        && this.message_props(message).copy;
    let selected = this.selected_range(id);
    // Custom emoji are drawn over their placeholder, which turns invisible
    // once the picture is ready.
    let hidden = stickers::hidden_ranges(&emoji);

    // Entities may nest or overlap; flatten into disjoint styled segments.
    let mut cuts: Vec<usize> = text.entities.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    cuts.extend(selected.iter().flat_map(|r| [r.start, r.end]));
    let found = this.find_query().map(|query| find_ranges(&text.text, query)).unwrap_or_default();
    let current = this.current_match() == Some(id);
    cuts.extend(found.iter().flat_map(|r| [r.start, r.end]));
    cuts.extend(hidden.iter().flat_map(|r| [r.start, r.end]));
    cuts.sort_unstable();
    cuts.dedup();

    let link_color: Hsla = if outgoing { gpui::white() } else { theme::link().into() };
    let mut highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = Vec::new();
    let mut code_ranges: Vec<std::ops::Range<usize>> = Vec::new();
    let mut links: Vec<(std::ops::Range<usize>, SharedString)> = Vec::new();

    for pair in cuts.windows(2) {
        let segment = pair[0]..pair[1];
        let mut style = HighlightStyle::default();
        let mut styled = false;
        let mut is_code = false;
        let mut is_spoiler = false;
        for (range, entity) in &text.entities {
            if range.start > segment.start || range.end < segment.end {
                continue;
            }
            styled = true;
            match entity {
                Entity::Bold => style.font_weight = Some(FontWeight::SEMIBOLD),
                Entity::Italic => style.font_style = Some(FontStyle::Italic),
                Entity::Underline => {
                    style.underline = Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false })
                }
                Entity::Strike => {
                    style.strikethrough = Some(StrikethroughStyle { thickness: px(1.), color: None })
                }
                Entity::Code | Entity::Pre => {
                    is_code = true;
                    style.background_color = Some(theme::code_bg().into());
                }
                Entity::Spoiler => {
                    is_spoiler = true;
                    style.background_color = Some(if outgoing { theme::out_tint().into() } else { theme::raised().into() });
                    style.fade_out = Some(0.85);
                }
                Entity::Quote => style.font_style = Some(FontStyle::Italic),
                Entity::DateTime(_) | Entity::Accent => style.color = Some(link_color),
                Entity::Link(url) => {
                    style.color = Some(link_color);
                    // Mentions read as names, not as underlined addresses.
                    if outgoing && !url.starts_with("tg://user") && !text.text[range.clone()].starts_with('@') {
                        style.underline = Some(UnderlineStyle { thickness: px(1.), color: None, wavy: false });
                    }
                    match links.last_mut() {
                        Some((last, last_url)) if last.end == segment.start && last_url == url => {
                            last.end = segment.end
                        }
                        _ => links.push((segment.clone(), url.clone())),
                    }
                }
            }
        }
        if hidden.iter().any(|r| r.start <= segment.start && segment.end <= r.end) {
            styled = true;
            style.color = Some(stickers::transparent());
        }
        let is_selected = selected.as_ref().is_some_and(|r| r.contains(&segment.start));
        let is_found = found.get(found.partition_point(|r| r.end <= segment.start)).is_some_and(|r| r.contains(&segment.start));
        // A match only tints the background, so links keep their colour and
        // their click ranges.
        if let Some(tint) = find_tint(is_found, current, is_spoiler, is_selected) {
            styled = true;
            style.background_color = Some(tint.into());
        }
        if is_selected {
            styled = true;
            style.background_color = Some(if outgoing { theme::hexa(0xffffff, 0.32) } else { theme::selection() }.into());
        }
        if styled {
            if is_code {
                code_ranges.push(segment.clone());
            }
            highlights.push((segment, style));
        }
    }

    let mut styled = StyledText::new(text.text.clone()).with_highlights(highlights);
    if !code_ranges.is_empty() {
        let overrides: Vec<(std::ops::Range<usize>, SharedString)> =
            code_ranges.into_iter().map(|range| (range, SharedString::from("Menlo"))).collect();
        styled = styled.with_font_family_overrides(overrides);
    }
    // "@name" in the text is a mention: it shows the profile.
    let targets: Vec<(SharedString, bool)> =
        links.iter().map(|(range, url)| (url.clone(), text.text[range.clone()].starts_with('@'))).collect();
    let mut ranges: Vec<_> = links.into_iter().map(|(range, _)| range).collect();
    // Inline code copies on click. Its ranges follow the links' and are whole
    // entities, never the segments drawn above.
    let codes = if selectable { text.code_spans() } else { Vec::new() };
    ranges.extend(codes.iter().cloned());
    let layout = styled.layout().clone();
    let child = if ranges.is_empty() {
        styled.into_any_element()
    } else {
        let target_view = view.clone();
        let chat_id = message.chat_id;
        let shown = text.text.clone();
        InteractiveText::new(ElementId::NamedInteger("message-text".into(), id as u64), styled)
            .on_click(ranges, move |ix, _, cx| {
                if let Some((url, mention)) = targets.get(ix) {
                    target_view.update(cx, |this, cx| {
                        if this.menu.is_none() && this.selected_range(id).is_none() {
                            this.open_link(url, *mention, cx);
                        }
                    }).ok();
                } else if let Some(span) = codes.get(ix - targets.len()) {
                    target_view.update(cx, |this, cx| this.copy_code(chat_id, id, &shown, span, cx)).ok();
                }
            })
            .into_any_element()
    };
    let child = if emoji.is_empty() {
        child
    } else {
        div().relative().child(child).child(stickers::emoji_overlay(layout.clone(), emoji)).into_any_element()
    };
    if !selectable {
        return child;
    }
    let active = this.selection.as_ref().is_some_and(|s| s.id == id);
    super::selection::selectable(view, id, text.text.clone(), layout, child, active)
}

/// Whether a click on inline code may copy it. `idle` is a plain click with
/// no menu, text selection or message selection in the way.
fn may_copy_code(front: bool, idle: bool, protected: bool, copy: bool) -> bool {
    front && idle && !protected && copy
}

/// Byte ranges of every occurrence of `query` in `text`, ignoring case.
/// Ranges never overlap and always fall on character boundaries of `text`.
fn find_ranges(text: &str, query: &str) -> Vec<std::ops::Range<usize>> {
    let needle: Vec<char> = query.chars().flat_map(char::to_lowercase).collect();
    let mut found = Vec::new();
    let mut start = 0;
    while !needle.is_empty() && start < text.len() {
        let mut matched = 0;
        let mut end = None;
        'scan: for (offset, ch) in text[start..].char_indices() {
            for lower in ch.to_lowercase() {
                if needle.get(matched) != Some(&lower) {
                    break 'scan;
                }
                matched += 1;
            }
            if matched == needle.len() {
                end = Some(start + offset + ch.len_utf8());
                break;
            }
        }
        match end {
            Some(end) => {
                found.push(start..end);
                start = end;
            }
            None => start += text[start..].chars().next().map_or(1, char::len_utf8),
        }
    }
    found
}

/// Background for a find match: strong in the focused result, subtle in the
/// others. Spoilers stay hidden and the selection keeps its own colour.
fn find_tint(found: bool, current: bool, spoiler: bool, selected: bool) -> Option<Rgba> {
    (found && !spoiler && !selected).then(|| theme::hexa(0xffd24a, if current { 0.55 } else { 0.22 }))
}

#[test]
fn find_ranges_are_case_insensitive_and_utf8_safe() {
    assert_eq!(find_ranges("Hello hELLo", "hello"), vec![0..5, 6..11]);
    assert_eq!(find_ranges("aaa", "aa"), vec![0..2]);
    assert!(find_ranges("abc", "").is_empty());
    let text = "Привет 👋 ПРИВЕТ, İstanbul straße";
    assert!(find_ranges("İ", "i").is_empty());
    for query in ["привет", "👋", "İ", "STRA", "ß", "е"] {
        let found = find_ranges(text, query);
        assert!(!found.is_empty(), "{query}");
        assert!(found.iter().all(|r| text.is_char_boundary(r.start) && text.is_char_boundary(r.end)), "{query}");
    }
    assert_eq!(find_ranges(text, "привет").len(), 2);
}

#[test]
fn code_click_copies_the_whole_span_across_find_and_selection_cuts() {
    use serde_json::json;
    let mut store = Store::new(crate::td::Td::start_demo().0);
    let message = store.parse_message(&json!({
        "id": 1, "chat_id": 1, "content": {"@type": "messageText", "text": {"text": "👋 cargo test", "entities": [
            {"offset": 3, "length": 10, "type": {"@type": "textEntityTypeCode"}},
        ]}},
    }));
    let Content::Text(text) = &message.content else { panic!("text") };
    let spans = text.code_spans();
    assert_eq!(spans, vec![5..15]);
    // Both a match and a selection cut the drawn segments inside the span.
    for cut in [find_ranges(&text.text, "go t").remove(0), 7..9] {
        assert!(spans[0].start < cut.start && cut.end < spans[0].end);
        assert!(spans[0].contains(&cut.start));
    }
    assert_eq!(message.code_slice(&text.text, &spans[0]), Some("cargo test"));
}

#[test]
fn code_click_needs_a_plain_click_and_permission() {
    assert!(may_copy_code(true, true, false, true));
    assert!(!may_copy_code(false, true, false, true), "locked or in the background");
    assert!(!may_copy_code(true, false, false, true), "menu, selection, bulk or not a plain click");
    assert!(!may_copy_code(true, true, true, true), "protected chat");
    assert!(!may_copy_code(true, true, false, false), "message can't be copied");
}

#[test]
fn reply_quote_prefers_quote_then_caption() {
    let reply = Reply {
        message_id: 1,
        same_chat: true,
        quote: "just this".into(),
        origin: SharedString::default(),
        thumb: None,
        summary: SharedString::default(),
        fallback: "Photo, caption".into(),
    };
    assert_eq!(reply_quote_text(&reply, None, true).as_ref(), "just this");
    let bare = Reply { quote: SharedString::default(), summary: "caption".into(), ..reply };
    assert_eq!(reply_quote_text(&bare, None, true).as_ref(), "caption");
    assert_eq!(reply_quote_text(&bare, None, false).as_ref(), "Photo, caption");
    let empty = Reply { summary: SharedString::default(), fallback: SharedString::default(), ..bare };
    assert_eq!(reply_quote_text(&empty, None, false).as_ref(), "Message");
}

#[test]
fn loaded_reply_and_pin_previews_use_message_snippet() {
    use serde_json::json;
    let mut store = Store::new(crate::td::Td::start_demo().0);
    let photo = store.parse_message(&json!({
        "id": 1, "chat_id": 1, "content": {"@type": "messagePhoto", "caption": {"text": "see secret ✨", "entities": [
            {"offset": 4, "length": 6, "type": {"@type": "textEntityTypeSpoiler"}},
        ]}},
    }));
    let reply = Reply {
        message_id: 1,
        same_chat: true,
        quote: SharedString::default(),
        origin: SharedString::default(),
        thumb: None,
        summary: SharedString::default(),
        fallback: SharedString::default(),
    };
    assert_eq!(reply_quote_text(&reply, Some(&photo), true).as_ref(), "see ······ ✨");
    assert_eq!(reply_quote_text(&reply, Some(&photo), false).as_ref(), "Photo, see ······ ✨");
    assert_eq!(shorten(&crate::store::message_snippet(&photo, false), 48), "Photo, see ······ ✨");
    let Content::Photo { caption, .. } = &photo.content else { panic!("photo") };
    assert_eq!(caption.text.as_ref(), "see secret ✨");

    let code = store.parse_message(&json!({
        "id": 2, "chat_id": 777000,
        "sender_id": {"@type": "messageSenderUser", "user_id": 777000},
        "content": {"@type": "messageText", "text": {"text": "Login code: 12345.", "entities": []}},
    }));
    assert_eq!(reply_quote_text(&reply, Some(&code), false).as_ref(), "Login code: ·····.");
    assert_eq!(code.copy_text().as_ref(), "Login code: 12345.");
}

#[test]
fn find_tint_respects_selection_and_spoilers() {
    let subtle = find_tint(true, false, false, false).unwrap();
    let strong = find_tint(true, true, false, false).unwrap();
    assert!(strong.a > subtle.a);
    assert_eq!(find_tint(false, true, false, false), None);
    assert_eq!(find_tint(true, true, true, false), None);
    assert_eq!(find_tint(true, true, false, true), None);
}

fn reply_quote_text(reply: &Reply, target: Option<&Message>, thumb: bool) -> SharedString {
    if !reply.quote.is_empty() {
        return reply.quote.clone();
    }
    if let Some(message) = target {
        return crate::store::message_snippet(message, thumb);
    }
    if thumb && !reply.summary.is_empty() {
        return reply.summary.clone();
    }
    if !reply.fallback.is_empty() {
        reply.fallback.clone()
    } else if !reply.summary.is_empty() {
        reply.summary.clone()
    } else {
        "Message".into()
    }
}

/// Sender above the caption. A thumbnail, when there is one, is a rounded square on the left of both lines.
fn reply_block(store: &Store, media: Option<&SidebarMedia>, kind: Option<&Content>, title: SharedString, title_color: Rgba, text: SharedString, text_color: Rgba) -> Div {
    // Fixed lines: the chat's text size scales message bodies, not quotes of them.
    let column = div()
        .min_w_0()
        .flex_1()
        .line_height(px(20.))
        .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(title_color).child(title))
        .child(div().truncate().text_size(px(13.)).text_color(text_color).child(text));
    let Some(media) = media else { return column };
    let path = store.file_path_if_ready(media.thumbnail)
        .or_else(|| store.file_path_if_ready(media.local_only))
        .or_else(|| if media.mini.is_none() { store.file_path(media.thumbnail) } else { None });
    let image = path.map(|path| img(PathBuf::from(path.as_ref()))).or_else(|| media.mini.clone().map(img));
    let square = div().flex_none().size(px(30.)).rounded(px(6.)).overflow_hidden();
    let square = if let Some(image) = image {
        square.child(image.size_full().object_fit(ObjectFit::Cover))
    } else {
        let glyph = match kind {
            Some(Content::Video { .. } | Content::VideoNote { .. }) => ic::VIDEO,
            Some(Content::Document { .. }) => ic::FILE,
            _ => ic::IMAGE,
        };
        square.flex().items_center().justify_center().child(icon(glyph, 16., text_color))
    };
    div().flex().items_center().gap(px(8.)).min_w_0().child(square).child(column)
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

fn photo_size(picture: Option<&Picture>, path: Option<&str>) -> (f32, f32) {
    let Some(picture) = picture else { return (240., 160.) };
    let fallback = (picture.width, picture.height);
    let (w, h) = match (&picture.local_size, path) {
        (Some(size), Some(path)) => *size.get_or_init(|| {
            super::stories::photo_dimensions(path.as_ref()).map(|(w, h)| (w as f32, h as f32)).unwrap_or(fallback)
        }),
        _ => fallback,
    };
    fit(w, h, MEDIA_MAX_W, MEDIA_MAX_H)
}

/// Scale (w, h) to fit inside a box, keeping aspect ratio.
fn fit(width: f32, height: f32, max_w: f32, max_h: f32) -> (f32, f32) {
    if width <= 0. || height <= 0. {
        return (max_w.min(240.), max_h.min(160.));
    }
    let scale = (max_w / width).min(max_h / height);
    ((width * scale).max(1.), (height * scale).max(1.))
}

/// One value per chat, and per topic or comment thread in it.
fn conversation_key(chat_id: i64, thread: Option<i64>) -> u64 {
    chat_id as u64 ^ (thread.unwrap_or(0) as u64).rotate_left(32)
}

/// Width left for a bubble in a conversation `column` points wide: the row's
/// padding, the sender's picture and the selection mark take theirs.
fn bubble_room(column: f32, avatars: bool, picking: bool) -> f32 {
    let taken = 32. + if avatars { 40. } else { 0. } + if picking { 30. } else { 0. };
    (column - taken).max(ROOM_MIN)
}

/// A size no wider than `room`, scaled as a whole so the picture is not cropped.
fn within((w, h): (f32, f32), room: f32) -> (f32, f32) {
    if w <= room { (w, h) } else { (room, (h * room / w).max(1.)) }
}

/// Video and GIF tiles size themselves for a roomy conversation; where there
/// is less room this scales them down.
fn narrow_video(tile: Stateful<Div>, thumb: Option<&Picture>, room: f32) -> Stateful<Div> {
    let size = thumb.map_or((240., 160.), |p| fit(p.width, p.height, MEDIA_MAX_W, MEDIA_MAX_H));
    if size.0 <= room {
        return tile;
    }
    let (w, h) = within(size, room);
    tile.w(px(w)).h(px(h))
}

#[test]
fn media_shrinks_to_a_narrow_conversation_in_proportion() {
    // Roomy: nothing changes.
    assert_eq!(bubble_room(560., true, true), 458.);
    assert_eq!(within((320., 180.), 458.), (320., 180.));
    // The smallest window leaves a 280 point column at 100%.
    let room = bubble_room(280., false, false);
    assert_eq!(room, 248.);
    assert_eq!(within((320., 160.), room), (248., 124.));
    assert_eq!(within((38., 380.), room), (38., 380.));
    assert_eq!(bubble_room(280., true, false), 208.);
    // Zoomed far in, it stops at a size that can still be made out.
    assert_eq!(bubble_room(40., true, true), ROOM_MIN);
}

#[test]
fn topics_and_threads_are_conversations_of_their_own() {
    let forum = -1001234567890;
    let keys = [
        conversation_key(forum, None),
        conversation_key(forum, Some(1)),
        conversation_key(forum, Some(7 << 20)),
        conversation_key(5, None),
    ];
    for (ix, key) in keys.iter().enumerate() {
        assert!(!keys[..ix].contains(key));
    }
}

#[test]
fn sent_photo_keeps_its_size_caption_and_local_file_in_demo() {
    use serde_json::json;
    let path = "assets/demo/clip.jpg";
    let content = super::attachment_content(path.as_ref(), json!({"@type": "formattedText", "text": "caption"}));
    assert_eq!(content["photo"]["width"], 320);
    assert_eq!(content["photo"]["height"], 180);
    let (message, _) = crate::demo::Demo::new().handle(&json!({
        "@type": "sendMessage", "chat_id": 2, "input_message_content": content,
    }));
    let mut store = Store::new(crate::td::Td::start_demo().0);
    let Content::Photo { picture: Some(p), caption } = store.parse_message(&message).content else { panic!() };
    assert_eq!(caption.text.as_ref(), "caption");
    assert_eq!(store.file_path(p.file).as_deref(), Some(path));
    assert_eq!(photo_size(Some(&p), None), (320., 180.));
}

#[test]
fn photo_without_dimensions_recovers_after_download() {
    use serde_json::json;
    let mut store = Store::new(crate::td::Td::start_demo().0);
    let content = json!({"@type": "messagePhoto", "photo": {"sizes": [{"width": 0, "height": 0, "photo": {"id": 77}}]}});
    let Content::Photo { picture: Some(p), .. } = store.parse_content(&content) else { panic!() };
    assert_eq!(photo_size(Some(&p), None), (240., 160.));
    store.register_file(&json!({"id": 77, "local": {"is_downloading_completed": true, "path": "assets/demo/clip.jpg"}}));
    assert_eq!(photo_size(Some(&p), store.file_path(p.file).as_deref()), (320., 180.));
    assert_eq!(fit(100., 1000., 320., 380.), (38., 380.));
    assert_eq!(fit(1000., 100., 320., 380.), (320., 32.));
}

/// The line under a poll's question: what kind of poll it is.
fn poll_caption(closed: bool, multiple: bool, members_only: bool) -> String {
    let kind = match (closed, multiple) {
        (true, _) => "Final results",
        (false, true) => "Poll · choose one or more",
        (false, false) => "Poll",
    };
    if members_only && !closed { format!("{kind} · members only") } else { kind.to_owned() }
}

/// One of the floating capsules the chat header is made of: a dark, faintly
/// glassy pill lifted off the panel.
pub(super) fn header_capsule() -> Div {
    div()
        .h(px(46.))
        .rounded_full()
        .bg(theme::overlay(0.055))
        .border_1()
        .border_color(theme::edge())
        .shadow_md()
        .flex()
        .items_center()
}

/// Centered rounded label used for dates and service messages.
fn pill(text: impl Into<SharedString>) -> Div {
    div().w_full().flex().justify_center().child(
        div()
            .max_w(px(420.))
            .px(px(11.))
            .py(px(3.))
            .rounded_full()
            .bg(theme::pill())
            .text_size(px(12.5))
            .line_height(px(18.))
            .text_color(theme::text_dim())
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
        .map(|c| if outgoing { c.bg(theme::hex(0xffffff)) } else { c.bg(theme::accent()) })
        .child(icon(glyph, 20., if outgoing { super::appearance::current().out() } else { theme::hex(0xffffff) }))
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
                .child(div().text_size(px(12.5)).text_color(if outgoing { theme::out_dim() } else { theme::text_dim() }).child(detail)),
        )
        .into_any_element()
}

/// Fill and text color of a bubble: white on the outgoing color in either
/// palette, the palette's own text on incoming.
fn bubble_colors(outgoing: bool, look: &super::appearance::Look) -> (Rgba, Rgba) {
    if outgoing { (look.out(), theme::hex(0xffffff)) } else { (theme::bubble_in(), theme::text()) }
}

#[test]
fn bubble_text_stays_readable_in_both_palettes() {
    let look = super::appearance::Look::default();
    for light in [false, true] {
        for accent in theme::Accent::ALL {
            theme::set_palette(light, accent);
            for outgoing in [true, false] {
                let (fill, ink) = bubble_colors(outgoing, &look);
                assert_eq!(ink == theme::hex(0xffffff), outgoing);
                assert!(theme::contrast(ink, fill) >= 4.2, "{accent:?} light={light} outgoing={outgoing}");
            }
        }
    }
    theme::set_palette(false, theme::Accent::Blue);
}

/// Layout for media: the picture stands by itself, with no bubble around it;
/// what comes with it (reply, caption) sits in rounded blocks above and below.
fn media_bubble(header: Vec<AnyElement>, media: Stateful<Div>, overlay: Option<Div>, caption: Option<Div>, outgoing: bool) -> Div {
    let has_header = !header.is_empty();
    let look = super::appearance::current();
    let (fill, ink) = bubble_colors(outgoing, &look);
    let block = || div().rounded(px(look.media_radius())).bg(fill).text_color(ink).px(px(13.));
    div()
        .flex()
        .flex_col()
        .gap(px(ALBUM_GAP))
        .when(has_header, |b| b.child(block().pt(px(8.)).pb(px(7.)).flex().flex_col().gap(px(2.)).children(header)))
        .child(media.when_some(overlay, |m, overlay| m.child(div().absolute().right(px(7.)).bottom(px(7.)).child(overlay))))
        .when_some(caption, |b, caption| b.child(block().pt(px(6.)).pb(px(7.)).max_w(px(MEDIA_MAX_W)).child(caption)))
}

fn round_corners<E: Styled>(element: E, [tl, tr, br, bl]: [gpui::Pixels; 4]) -> E {
    element.rounded_tl(tl).rounded_tr(tr).rounded_br(br).rounded_bl(bl)
}

/// The messages drawn together with `messages[ix]`: the run of photos and
/// videos around it sharing its album, or just itself.
pub(super) fn album_range(messages: &[Message], ix: usize) -> std::ops::Range<usize> {
    let Some(message) = messages.get(ix).filter(|m| m.album != 0) else { return ix..ix + 1 };
    let joins = |m: &Message| {
        m.album == message.album
            && m.chat_id == message.chat_id
            && matches!(m.content, Content::Photo { .. } | Content::Video { gif: false, .. })
    };
    if !joins(message) {
        return ix..ix + 1;
    }
    let start = messages[..ix].iter().rposition(|m| !joins(m)).map_or(0, |i| i + 1);
    let end = messages[ix..].iter().position(|m| !joins(m)).map_or(messages.len(), |i| ix + i);
    start..end
}

/// Where each item of an album goes: rows of up to three across the full
/// width, the shorter rows first (three items: one on top, two below). A
/// row is as tall as its pictures' shapes ask for, within reason, and they
/// share its width by shape. Returns `[x, y, w, h]` cells in order and the
/// size of the grid.
fn album_layout(sizes: &[(f32, f32)]) -> (Vec<[f32; 4]>, (f32, f32)) {
    let n = sizes.len();
    let rows = if n == 3 { 2 } else { n.div_ceil(3) };
    let mut cells = Vec::with_capacity(n);
    let (mut at, mut y) = (0, 0.);
    for row in 0..rows {
        let count = if n == 3 { row + 1 } else if row < rows * 3 - n { 2 } else { 3 };
        let count = count.min(n - at);
        let shapes: Vec<f32> =
            sizes[at..at + count].iter().map(|&(w, h)| if w > 0. && h > 0. { (w / h).clamp(0.6, 2.) } else { 1.5 }).collect();
        let total: f32 = shapes.iter().sum();
        let free = MEDIA_MAX_W - ALBUM_GAP * (count - 1) as f32;
        let height = (free / total).clamp(90., 200.).round();
        let mut x = 0.;
        for (i, shape) in shapes.iter().enumerate() {
            // The last one takes what is left, so every row ends flush.
            let width = if i + 1 == count { MEDIA_MAX_W - x } else { (free * shape / total).round() };
            cells.push([x, y, width, height]);
            x += width + ALBUM_GAP;
        }
        y += height + ALBUM_GAP;
        at += count;
    }
    (cells, (MEDIA_MAX_W, (y - ALBUM_GAP).max(0.)))
}

#[test]
fn album_groups_neighbouring_media_of_one_chat() {
    use serde_json::json;
    let mut store = Store::new(crate::td::Td::start_demo().0);
    let mut message = |chat: i64, album: &str, kind: &str| {
        store.parse_message(&json!({"chat_id": chat, "media_album_id": album, "content": {"@type": kind, "photo": {"sizes": []}}}))
    };
    let messages = [
        message(5, "0", "messagePhoto"),
        message(5, "7", "messagePhoto"),
        message(5, "7", "messageVideo"),
        message(5, "7", "messagePhoto"),
        message(5, "8", "messagePhoto"),
        message(6, "8", "messagePhoto"),
        message(5, "9", "messageDocument"),
        message(5, "9", "messageDocument"),
        message(5, "7", "messagePhoto"),
    ];
    // Every row of the album names the same run; the rest stand alone.
    for ix in 1..4 {
        assert_eq!(album_range(&messages, ix), 1..4);
    }
    for ix in [0, 4, 5, 6, 7, 8] {
        assert_eq!(album_range(&messages, ix), ix..ix + 1);
    }
    assert_eq!(album_range(&messages[1..4], 0), 0..3);
}

#[test]
fn album_layout_fills_rows_in_order() {
    // Three: the first across the top, two sharing the row below.
    let (cells, (w, h)) = album_layout(&[(1600., 900.), (900., 1600.), (1000., 1000.)]);
    assert_eq!((cells[0][0], cells[0][1], cells[0][2]), (0., 0., MEDIA_MAX_W));
    assert_eq!(cells[1][1], cells[0][3] + ALBUM_GAP);
    assert_eq!((cells[1][0], cells[2][1]), (0., cells[1][1]));
    assert_eq!(cells[2][0], cells[1][2] + ALBUM_GAP);
    // The wider picture gets the wider cell; the grid ends flush.
    assert!(cells[2][2] > cells[1][2]);
    assert_eq!((cells[2][0] + cells[2][2], cells[2][1] + cells[2][3]), (w, h));

    let rows = |n: usize| {
        let (cells, (w, _)) = album_layout(&vec![(0., 0.); n]);
        assert_eq!(cells.len(), n);
        let mut counts: Vec<usize> = Vec::new();
        for (i, cell) in cells.iter().enumerate() {
            if cell[0] == 0. { counts.push(0) }
            *counts.last_mut().unwrap() += 1;
            let ends_row = cells.get(i + 1).is_none_or(|next| next[0] == 0.);
            assert!(!ends_row || cell[0] + cell[2] == w);
        }
        counts
    };
    assert_eq!(rows(1), [1]);
    assert_eq!(rows(2), [2]);
    assert_eq!(rows(4), [2, 2]);
    assert_eq!(rows(5), [2, 3]);
    assert_eq!(rows(7), [2, 2, 3]);
    assert_eq!(rows(10), [2, 2, 3, 3]);
    assert!(album_layout(&[]).0.is_empty());
}

pub(super) fn menu_item(id: &'static str, glyph: &'static str, label: &'static str, danger: bool) -> Stateful<Div> {
    let color: Rgba = if danger { theme::danger() } else { theme::text() };
    div()
        .id(id)
        .map(tab_button)
        .h(px(34.))
        .px(px(10.))
        .gap(px(11.))
        .rounded(px(theme::RADIUS_MENU_ITEM))
        .flex()
        .items_center()
        .cursor_pointer()
        .text_color(color)
        .hover(|s| s.bg(theme::overlay(0.08)))
        .active(|s| s.bg(theme::overlay(0.13)))
        .child(icon(glyph, 16., if danger { theme::danger() } else { theme::text_dim() }))
        .child(label)
}
