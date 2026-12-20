//! Left side: the folder rail, search, and the virtualized chat list.

use gpui::{
    AnyElement, Context, Div, ElementId, Focusable, FontWeight, MouseButton, MouseDownEvent, Rgba,
    SharedString, Window, div, prelude::*, px, uniform_list,
};

use super::{Hotline, Menu, MenuTarget, auth::drag_strip, widgets::*};
use crate::{
    store::{ChatKind, Connection, ListKey, Sending, Status},
    theme, util,
};

impl Hotline {
    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        div()
            .h_full()
            .flex_none()
            .flex()
            .child(self.render_rail(cx))
            .child(self.render_chat_column(window, cx))
            .into_any_element()
    }

    /// Narrow strip of folders with unread counters.
    fn render_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs: Vec<(ListKey, SharedString, &'static str)> = vec![(ListKey::Main, "All Chats".into(), ic::CHATS)];
        tabs.extend(self.store.folders.iter().map(|f| (ListKey::Folder(f.id), f.name.clone(), ic::FOLDER)));
        tabs.push((ListKey::Archive, "Archive".into(), ic::ARCHIVE));
        let active = self.list_key;
        let searching = self.results.is_some();

        div()
            .w(px(theme::RAIL_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme::SIDEBAR)
            .border_r_1()
            .border_color(theme::BORDER)
            .child(drag_strip().h(px(46.)))
            .child(
                div()
                    .id("rail")
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(7.))
                    .overflow_y_scroll()
                    .children(tabs.into_iter().enumerate().map(|(ix, (key, name, glyph))| {
                        let selected = key == active && !searching;
                        let unread = self.store.unread_by_list.get(&key).copied().unwrap_or(0);
                        let color: Rgba = if selected { theme::ACCENT } else { theme::TEXT_DIM };
                        div()
                            .id(("rail-item", ix))
                            .h(px(60.))
                            .flex_none()
                            .rounded(px(12.))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .map(|item| if selected { item.bg(theme::ACCENT_SOFT) } else { item.hover(|s| s.bg(theme::HOVER)) })
                            .child(
                                div().relative().child(icon(glyph, 24., color)).when(unread > 0 && key != ListKey::Archive, |wrap| {
                                    wrap.child(
                                        div()
                                            .absolute()
                                            .top(px(-7.))
                                            .left(px(13.))
                                            .h(px(17.))
                                            .min_w(px(17.))
                                            .px(px(5.))
                                            .rounded_full()
                                            .bg(theme::ACCENT)
                                            .border_2()
                                            .border_color(theme::SIDEBAR)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_size(px(10.))
                                            .line_height(px(13.))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(gpui::white())
                                            .child(SharedString::from(util::compact_count(unread))),
                                    )
                                }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px(px(3.))
                                    .truncate()
                                    .text_center()
                                    .text_size(px(10.5))
                                    .line_height(px(13.))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color)
                                    .child(name),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.clear_search(cx);
                                this.select_list(key, cx);
                                cx.notify();
                            }))
                    })),
            )
            .into_any_element()
    }

    fn render_chat_column(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let searching = self.results.is_some();
        let count = match &self.results {
            Some(results) => results.len(),
            None => self.store.chat_list(self.list_key).len(),
        };
        let search_focused = self.search.read(cx).focus_handle(cx).is_focused(window);
        let has_query = !self.search.read(cx).is_empty();

        let title: SharedString = match self.store.connection {
            Connection::WaitingForNetwork => "Waiting for network…".into(),
            Connection::Connecting => "Connecting…".into(),
            Connection::Updating => "Updating…".into(),
            Connection::Ready => match self.list_key {
                _ if searching => "Search".into(),
                ListKey::Main => "Chats".into(),
                ListKey::Archive => "Archive".into(),
                ListKey::Folder(id) => self
                    .store
                    .folders
                    .iter()
                    .find(|f| f.id == id)
                    .map(|f| f.name.clone())
                    .unwrap_or_else(|| "Chats".into()),
            },
        };
        let header = drag_strip().h(px(46.)).flex().items_center().justify_center().child(
            div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(title),
        );

        let search = div().px(px(12.)).pb(px(8.)).flex_none().child(
            div()
                .h(px(36.))
                .px(px(11.))
                .gap(px(8.))
                .rounded(px(11.))
                .bg(theme::FIELD)
                .border_1()
                .border_color(if search_focused { theme::ACCENT } else { theme::FIELD })
                .flex()
                .items_center()
                .child(icon(ic::SEARCH, 15., theme::TEXT_FAINT))
                .child(div().flex_1().min_w_0().child(self.search.clone()))
                .when(!has_query && !search_focused, |field| {
                    field.child(div().flex_none().text_size(px(12.)).text_color(theme::TEXT_FAINT).child("⌘K"))
                })
                .when(has_query, |field| {
                    field.child(
                        div()
                            .id("clear-search")
                            .size(px(18.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(theme::RAISED)
                            .child(icon(ic::CLOSE, 11., theme::TEXT_DIM))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_search(cx);
                                cx.notify();
                            })),
                    )
                }),
        );

        let list: AnyElement = if count == 0 {
            let message = if searching {
                "No chats found"
            } else if self.loading_lists.contains(&self.list_key) {
                "Loading chats…"
            } else {
                "No chats here yet"
            };
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .pb(px(60.))
                .text_color(theme::TEXT_FAINT)
                .child(message)
                .into_any_element()
        } else {
            uniform_list(
                "chats",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    // Page in more chats as the end of the list approaches.
                    if this.results.is_none() && range.end + 20 >= count {
                        let key = this.list_key;
                        this.load_more_chats(key, cx);
                    }
                    let ids: Vec<i64> = match &this.results {
                        Some(results) => results.get(range.clone()).map(|s| s.to_vec()).unwrap_or_default(),
                        None => {
                            let key = this.list_key;
                            this.store.chat_list(key).get(range.clone()).map(|s| s.to_vec()).unwrap_or_default()
                        }
                    };
                    ids.into_iter().map(|id| this.render_chat_row(id, cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.chats_scroll)
            .flex_1()
            .into_any_element()
        };

        div()
            .w(px(theme::SIDEBAR_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(theme::SIDEBAR)
            .border_r_1()
            .border_color(theme::BORDER)
            .child(header)
            .child(search)
            .child(list)
            .into_any_element()
    }

    fn render_chat_row(&self, chat_id: i64, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let row = div()
            .id(ElementId::NamedInteger("chat".into(), chat_id as u64))
            .h(px(theme::ROW_HEIGHT))
            .w_full()
            .px(px(8.))
            .py(px(2.));
        let Some(chat) = store.chats.get(&chat_id) else {
            return row.into_any_element();
        };

        let active = store.open.as_ref().is_some_and(|o| o.chat_id == chat_id);
        let saved = chat_id == store.me;
        let muted = store.is_muted(chat);
        let pinned = chat.is_pinned(self.list_key) && self.results.is_none();
        let title: SharedString = if saved { "Saved Messages".into() } else { chat.title.clone() };
        let dim: Rgba = theme::TEXT_DIM;
        let (premium, verified) = store.chat_badges(chat);

        let online = !saved
            && chat
                .user_id()
                .and_then(|id| store.users.get(&id))
                .is_some_and(|u| u.status == Status::Online && !u.is_bot);
        let picture = if saved { saved_avatar(54.) } else { avatar(store, chat.photo, chat.accent, &chat.title, 54.) };
        let picture = div().relative().flex_none().child(picture).when(online, |wrap| {
            wrap.child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .size(px(15.))
                    .rounded_full()
                    .bg(theme::ONLINE)
                    .border_2()
                    .border_color(if active { theme::ROW_ACTIVE } else { theme::SIDEBAR }),
            )
        });

        let kind_icon = match chat.kind {
            ChatKind::Channel { .. } => Some(ic::MEGAPHONE),
            ChatKind::Supergroup { .. } | ChatKind::BasicGroup { .. } => Some(ic::GROUP),
            ChatKind::Secret { .. } => Some(ic::LOCK),
            ChatKind::Private { user_id } if store.users.get(&user_id).is_some_and(|u| u.is_bot) => Some(ic::BOT),
            _ => None,
        };

        // Delivery state of our own last message.
        let state_icon = chat.last.as_ref().filter(|m| m.outgoing && !saved && !m.is_service()).map(|m| match m.sending {
            Sending::Pending => (ic::CLOCK, dim),
            Sending::Failed => (ic::ALERT, theme::DANGER),
            Sending::Sent if m.id <= chat.last_read_outbox => (ic::CHECKS, theme::ACCENT),
            Sending::Sent => (ic::CHECK, theme::ACCENT),
        });
        let time = chat.last.as_ref().map(|m| util::list_time(m.date)).unwrap_or_default();

        let top = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(name_badges(premium, verified, 14.))
            .when_some(kind_icon, |line, path| line.child(icon(path, 13., theme::TEXT_FAINT)))
            .when(muted, |line| line.child(icon(ic::MUTE, 13., theme::TEXT_FAINT)))
            .child(div().flex_1())
            .when_some(state_icon, |line, (path, color)| line.child(icon(path, 15., color)))
            .child(div().flex_none().text_size(px(12.)).text_color(dim).child(SharedString::from(time)));

        // Two lines of preview: sender on its own line in groups, else wrapped text.
        let line = || div().h(px(18.)).truncate();
        let preview: Div = if let Some(typing) = store.typing_text(chat_id) {
            div().child(line().text_color(theme::ACCENT).child(typing))
        } else if !chat.draft.is_empty() && !active {
            div()
                .child(line().text_color(theme::DANGER).child("Draft"))
                .child(line().text_color(dim).child(chat.draft.clone()))
        } else if chat.preview_sender.is_empty() {
            div().child(div().max_h(px(36.)).overflow_hidden().line_clamp(2).text_ellipsis().text_color(dim).child(chat.preview.clone()))
        } else {
            div()
                .child(line().child(chat.preview_sender.clone()))
                .child(line().text_color(dim).child(chat.preview.clone()))
        };

        let unread = chat.unread > 0 || chat.marked_unread;
        let markers = div()
            .flex_none()
            .h(px(36.))
            .flex()
            .items_end()
            .gap(px(5.))
            .pb(px(1.))
            .when(chat.mentions > 0, |m| {
                m.child(
                    div()
                        .size(px(20.))
                        .flex_none()
                        .rounded_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(theme::ACCENT)
                        .text_color(gpui::white())
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .child("@"),
                )
            })
            .when(unread, |m| m.child(badge(chat.unread, muted)))
            .when(pinned && !unread, |m| m.child(icon(ic::PIN, 14., theme::TEXT_FAINT)));

        let bottom = div()
            .flex()
            .gap(px(8.))
            .child(preview.flex_1().min_w_0().text_size(px(13.5)).line_height(px(18.)))
            .child(markers);

        row.child(
            div()
                .size_full()
                .px(px(9.))
                .gap(px(12.))
                .rounded(px(14.))
                .flex()
                .items_center()
                .cursor_pointer()
                .map(|inner| if active { inner.bg(theme::ROW_ACTIVE) } else { inner.hover(|s| s.bg(theme::HOVER)) })
                .child(picture)
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.)).child(top).child(bottom)),
        )
        .on_click(cx.listener(move |this, _, window, cx| this.select_chat(chat_id, window, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                this.menu = Some(Menu { position: event.position, target: MenuTarget::Chat(chat_id) });
                cx.notify();
            }),
        )
        .into_any_element()
    }
}
