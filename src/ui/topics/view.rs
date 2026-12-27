//! What the topics draw: the list of a forum's topics (in the conversation's
//! place), a topic's icon, its menu, and the New Topic and confirm dialogs.

use crate::theme::px;
use gpui::{
    AnyElement, Context, Div, ElementId, Focusable, FontWeight, MouseButton, MouseDownEvent, Rgba, SharedString, Stateful, Window, anchored,
    deferred, div, prelude::*, uniform_list,
};

use super::{Confirm, logic};
use crate::{
    store::Chat,
    theme,
    ui::{Hotline, convo, motion, widgets::*},
    util,
};

const ROW_HEIGHT: f32 = 68.;

/// A topic's icon: its colour with the first letter of its name; General
/// is a quiet "#".
pub(super) fn icon_for(topic: Option<&logic::Topic>, size: f32) -> Div {
    let (background, letter, ink): (Rgba, SharedString, Rgba) = match topic {
        Some(t) if !t.general => {
            let color = if t.color == 0 { logic::COLORS[0] } else { t.color };
            (theme::hex(color as u32), t.initial(), theme::hexa(0x000000, 0.72))
        }
        Some(_) => (theme::raised(), "#".into(), theme::text_dim()),
        None => (theme::raised(), "".into(), theme::text_dim()),
    };
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(background)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size * 0.42))
        .font_weight(FontWeight::BOLD)
        .text_color(ink)
        .child(letter)
}

fn menu_item(id: &'static str, glyph: &'static str, label: &'static str, danger: bool) -> Stateful<Div> {
    let color: Rgba = if danger { theme::danger() } else { theme::text() };
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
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

impl Hotline {
    pub(in crate::ui) fn topic_icon(&self, chat_id: i64, topic: i32, size: f32) -> Div {
        icon_for(self.topic(chat_id, topic), size)
    }

    /// The "…" in a topic's header, opening the topic's menu.
    pub(in crate::ui) fn topic_header_button(&self, chat_id: i64, topic: i32, cx: &mut Context<Self>) -> AnyElement {
        div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                icon_button("topic-more", ic::MORE, 34.)
                    .tooltip(tip("More"))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            this.topics_open_menu(chat_id, topic, event.position, cx);
                        }),
                    )
                    // Enter or Space on the focused button.
                    .on_click(cx.listener(move |this, event: &gpui::ClickEvent, _, cx| {
                        if matches!(event, gpui::ClickEvent::Keyboard(_)) {
                            this.topics_open_menu(chat_id, topic, event.position(), cx);
                        }
                    })),
            )
            .into_any_element()
    }

    /// The forum's topics, where a chat shows its messages.
    pub(in crate::ui) fn render_topic_list(&self, chat: &Chat, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let chat_id = chat.id;
        let rights = self.topic_rights(chat_id);
        let ids = self.topics_shown(chat_id);
        let forum = self.topics.forums.get(&chat_id);
        let loaded = forum.is_some_and(|f| f.loaded);
        let searching = !self.topics.search.read(cx).is_empty();
        let focused = self.topics.search.read(cx).focus_handle(cx).is_focused(window);

        let search = div()
            .flex_1()
            .min_w_0()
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
            .child(div().flex_1().min_w_0().child(self.topics.search.clone()));
        let create = rights.create.then(|| {
            div()
                .id("new-topic")
                .map(crate::ui::widgets::tab_button)
                .flex_none()
                .h(px(36.))
                .pl(px(10.))
                .pr(px(14.))
                .gap(px(6.))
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
                .child(icon(ic::PLUS, 16., theme::accent()))
                .child("New Topic")
                .on_click(cx.listener(move |this, _, window, cx| this.topics_open_editor(chat_id, None, window, cx)))
        });
        let toolbar = div().flex_none().px(px(14.)).pt(px(12.)).pb(px(8.)).flex().items_center().gap(px(8.)).child(search).children(create);

        let count = ids.len();
        let list: AnyElement = if count == 0 {
            let label = div().text_color(theme::text_faint()).child(if !loaded {
                "Loading topics…"
            } else if searching {
                "No topics found"
            } else {
                "No topics yet"
            });
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .pb(px(60.))
                .child(if loaded { label.into_any_element() } else { motion::waiting(label, "topics-loading") })
                .into_any_element()
        } else {
            uniform_list(
                "topics",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    // Page in more topics as the end of the list approaches.
                    if range.end + 10 >= count {
                        this.topics_load_more(chat_id, cx);
                    }
                    let ids = this.topics_shown(chat_id);
                    ids.get(range).map(|ids| ids.to_vec()).unwrap_or_default().into_iter().map(|id| this.render_topic_row(chat_id, id, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.topics.scroll)
            .flex_1()
            .pb(px(6.))
            .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(motion::settle(
                div().flex_1().min_h_0().w_full().flex().flex_col().child(list),
                ElementId::NamedInteger("topics-in".into(), chat_id as u64),
            ))
            .into_any_element()
    }

    fn render_topic_row(&self, chat_id: i64, id: i32, cx: &mut Context<Self>) -> AnyElement {
        let row = div().id(("topic", id as u64)).map(crate::ui::widgets::tab_button).h(px(ROW_HEIGHT)).w_full().px(px(8.)).py(px(1.));
        let (Some(chat), Some(topic)) = (self.store.chats.get(&chat_id), self.topic(chat_id, id)) else {
            return row.into_any_element();
        };
        let dim: Rgba = theme::text_dim();
        let muted = self.topic_muted(chat, topic);
        let time = topic.last.as_ref().map(|l| util::list_time(l.date)).unwrap_or_default();
        let state = topic.last.as_ref().filter(|l| l.outgoing).map(|l| {
            if l.id <= topic.last_read_outbox { (ic::CHECKS, theme::accent()) } else { (ic::CHECK, theme::accent()) }
        });

        let top = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(div().min_w_0().truncate().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(topic.name.clone()))
            .when(topic.closed, |line| line.child(icon(ic::LOCK, 13., theme::text_faint())))
            .when(muted, |line| line.child(icon(ic::MUTE, 13., theme::text_faint())))
            .when(topic.general && topic.hidden, |line| {
                line.child(div().flex_none().text_size(px(12.)).text_color(theme::text_faint()).child("hidden"))
            })
            .child(div().flex_1())
            .when_some(state, |line, (path, color)| line.child(icon(path, 15., color)))
            .child(div().flex_none().text_size(px(12.)).text_color(dim).child(SharedString::from(time)));

        // One line under the name: a draft, or who wrote what last.
        let line = || div().h(px(18.)).truncate().text_size(px(13.5)).line_height(px(18.));
        let preview: Div = if !topic.draft.is_empty() {
            line()
                .child(div().flex_none().text_color(theme::danger()).child("Draft: "))
                .child(div().text_color(dim).truncate().child(topic.draft.text.clone()))
                .flex()
        } else if let Some(last) = topic.last.as_ref() {
            let text: SharedString =
                if last.sender.is_empty() { last.preview.clone() } else { format!("{}: {}", last.sender, last.preview).into() };
            line().text_color(dim).child(text)
        } else {
            line().text_color(theme::text_faint()).child("No messages yet")
        };

        let unread = topic.unread > 0;
        let markers = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(5.))
            .when(topic.mentions > 0, |m| {
                m.child(
                    div()
                        .size(px(20.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme::accent())
                        .child(icon(ic::AT, 12., gpui::white())),
                )
            })
            .when(topic.reactions > 0, |m| {
                m.child(
                    div()
                        .size(px(20.))
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme::danger())
                        .text_color(gpui::white())
                        .text_size(px(11.))
                        .child("♥"),
                )
            })
            .when(unread, |m| m.child(badge(topic.unread, muted)))
            .when(topic.pinned && !unread, |m| m.child(icon(ic::PIN, 14., theme::text_faint())));

        let bottom = div().flex().items_center().gap(px(8.)).child(preview.flex_1().min_w_0()).child(markers);

        row.child(
            div()
                .size_full()
                .px(px(10.))
                .gap(px(12.))
                .rounded(px(theme::RADIUS_ROW))
                .flex()
                .items_center()
                .cursor_pointer()
                .id("topic-row-hover")
                .hover(|s| s.bg(theme::hover()))
                .child(icon_for(Some(topic), 44.))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(top).child(bottom)),
        )
        .on_click(cx.listener(move |this, _, window, cx| this.open_topic(chat_id, id, window, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| this.topics_open_menu(chat_id, id, event.position, cx)),
        )
        .into_any_element()
    }

    // -- over the window ----------------------------------------------------

    pub(in crate::ui) fn render_topics_overlay(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.topics.confirm.is_some() {
            Some(self.render_topic_confirm(cx))
        } else if self.topics.editor.is_some() {
            Some(self.render_topic_editor(window, cx))
        } else if self.topics.menu.is_some() {
            self.render_topic_menu(cx)
        } else {
            None
        }
    }

    fn render_topic_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.topics.menu.as_ref()?;
        let (chat_id, id, position) = (menu.chat_id, menu.topic, menu.position);
        let chat = self.store.chats.get(&chat_id)?;
        let topic = self.topic(chat_id, id)?;
        let actions = logic::actions(self.topic_rights(chat_id), topic);
        let muted = self.topic_muted(chat, topic);
        let pinned: Vec<i32> = self.topics.forums.get(&chat_id).map(|f| f.topics.iter().filter(|t| t.pinned).map(|t| t.id).collect()).unwrap_or_default();
        let pin_ix = pinned.iter().position(|p| *p == id);
        let can_up = actions.pin && pin_ix.is_some_and(|ix| ix > 0);
        let can_down = actions.pin && pin_ix.is_some_and(|ix| ix + 1 < pinned.len());
        let (closed, is_pinned, hidden) = (topic.closed, topic.pinned, topic.hidden);

        let panel = div()
            .id("topic-menu")
            .track_focus(&self.keyboard.dialog).tab_group()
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
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.topics_close_menu(cx)))
            .child(menu_item("topic-mute", ic::MUTE, if muted { "Unmute" } else { "Mute" }, false).on_click(
                cx.listener(move |this, _, _, cx| this.topics_toggle_mute(chat_id, id, cx)),
            ))
            .child(menu_item("topic-link", ic::LINK, "Copy Link", false).on_click(cx.listener(move |this, _, _, cx| this.topics_copy_link(chat_id, id, cx))))
            .when(actions.edit, |p| {
                p.child(menu_item("topic-edit", ic::EDIT, "Edit", false).on_click(
                    cx.listener(move |this, _, window, cx| this.topics_open_editor(chat_id, Some(id), window, cx)),
                ))
            })
            .when(actions.pin, |p| {
                p.child(menu_item("topic-pin", ic::PIN, if is_pinned { "Unpin" } else { "Pin" }, false).on_click(
                    cx.listener(move |this, _, _, cx| this.topics_toggle_pinned(chat_id, id, cx)),
                ))
            })
            .when(can_up, |p| {
                p.child(menu_item("topic-up", ic::CHEVRON_LEFT, "Move Up", false).on_click(
                    cx.listener(move |this, _, _, cx| this.topics_move_pinned(chat_id, id, true, cx)),
                ))
            })
            .when(can_down, |p| {
                p.child(menu_item("topic-down", ic::CHEVRON_DOWN, "Move Down", false).on_click(
                    cx.listener(move |this, _, _, cx| this.topics_move_pinned(chat_id, id, false, cx)),
                ))
            })
            .when(actions.close, |p| {
                p.child(menu_item("topic-close", ic::LOCK, if closed { "Reopen" } else { "Close" }, false).on_click(
                    cx.listener(move |this, _, _, cx| this.topics_toggle_closed(chat_id, id, cx)),
                ))
            })
            .when(actions.hide, |p| {
                p.child(menu_item("topic-hide", ic::EYE, if hidden { "Show in List" } else { "Hide from List" }, false).on_click(
                    cx.listener(move |this, _, _, cx| this.topics_toggle_general_hidden(chat_id, cx)),
                ))
            })
            .when(actions.delete, |p| {
                p.child(menu_item("topic-delete", ic::TRASH, "Delete", true).on_click(
                    cx.listener(move |this, _, _, cx| this.topics_ask_delete(chat_id, id, cx)),
                ))
            });
        let key = (f32::from(position.x) as u64) << 20 | f32::from(position.y) as u64;
        let panel = motion::appear(panel, ElementId::NamedInteger("topic-menu-in".into(), key), motion::FAST, -6.);
        Some(deferred(anchored().position(position).snap_to_window_with_margin(px(8.)).child(panel)).with_priority(1).into_any_element())
    }

    fn render_topic_editor(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(editor) = self.topics.editor.as_ref() else { return div().into_any_element() };
        let creating = editor.topic.is_none();
        let preview = logic::Topic {
            name: self.topics.name.read(cx).text().clone(),
            color: editor.color,
            general: editor.topic == Some(logic::GENERAL),
            ..logic::Topic::default()
        };
        let focused = self.topics.name.read(cx).focus_handle(cx).is_focused(window);
        let field = div()
            .flex_1()
            .min_w_0()
            .h(px(40.))
            .px(px(13.))
            .rounded(px(theme::RADIUS_FIELD))
            .bg(theme::overlay(0.05))
            .border_1()
            .border_color(if focused { theme::focus_ring(0.6) } else { theme::overlay(0.05) })
            .flex()
            .items_center()
            .child(div().flex_1().min_w_0().child(self.topics.name.clone()));
        // The six colours Telegram offers; a topic keeps its colour once made.
        let colors = creating.then(|| {
            div().flex().gap(px(10.)).children(logic::COLORS.iter().enumerate().map(|(ix, color)| {
                let color = *color;
                let chosen = color == editor.color;
                div()
                    .id(("topic-color", ix))
                    .map(crate::ui::widgets::tab_button)
                    .size(px(28.))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .border_2()
                    .border_color(if chosen { theme::text() } else { theme::overlay(0.0) })
                    .hover(|s| s.opacity(0.85))
                    .child(div().size(px(20.)).rounded_full().bg(theme::hex(color as u32)))
                    .on_click(cx.listener(move |this, _, _, cx| this.topics_pick_color(color, cx)))
            }))
        });
        let card = div()
            .w(px(380.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(if creating { "New Topic" } else { "Edit Topic" }))
            .child(div().flex().items_center().gap(px(12.)).child(icon_for(Some(&preview), 40.)).child(field))
            .children(colors)
            .children(editor.error.clone().map(|error| div().text_size(px(13.)).text_color(theme::danger()).child(error)))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(convo::dialog_row("topic-editor-cancel", "Cancel", false).flex_1().on_click(
                        cx.listener(|this, _, window, cx| this.topics_close_editor(window, cx)),
                    ))
                    .child(
                        convo::dialog_row("topic-editor-save", if editor.busy { "Saving…" } else if creating { "Create" } else { "Save" }, false)
                            .flex_1()
                            .text_color(theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.topics_save_editor(cx))),
                    ),
            );
        self.dialog("topic-editor", card, |this, window, cx| this.topics_close_editor(window, cx), cx)
    }

    fn render_topic_confirm(&self, cx: &mut Context<Self>) -> AnyElement {
        let (title, detail, action, danger): (SharedString, SharedString, &'static str, bool) = match &self.topics.confirm {
            Some(Confirm::Delete { name, .. }) => (
                format!("Delete “{name}”?").into(),
                "The topic and all of its messages will be deleted for everyone. This can't be undone.".into(),
                "Delete Topic",
                true,
            ),
            Some(Confirm::Forum { on: true, busy, .. }) => (
                "Turn on topics?".into(),
                "Messages will be organised into topics. What was written so far moves to the General topic.".into(),
                if *busy { "Turning on…" } else { "Turn On" },
                false,
            ),
            Some(Confirm::Forum { on: false, busy, .. }) => (
                "Turn off topics?".into(),
                "All topics will be shown as one conversation again.".into(),
                if *busy { "Turning off…" } else { "Turn Off" },
                true,
            ),
            None => return div().into_any_element(),
        };
        let deleting = matches!(self.topics.confirm, Some(Confirm::Delete { .. }));
        let card = div()
            .w(px(340.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().pb(px(6.)).text_size(px(13.5)).text_color(theme::text_dim()).child(detail))
            .child(convo::dialog_row("topic-confirm", action, danger).on_click(cx.listener(move |this, _, _, cx| {
                if deleting {
                    this.topics_confirm_delete(cx);
                } else {
                    this.topics_confirm_forum(cx);
                }
            })))
            .child(convo::dialog_row("topic-confirm-cancel", "Cancel", false).on_click(cx.listener(|this, _, _, cx| {
                this.topics.confirm = None;
                cx.notify();
            })));
        self.dialog(
            "topic-confirm-dialog",
            card,
            |this, _, cx| {
                this.topics.confirm = None;
                cx.notify();
            },
            cx,
        )
    }
}
