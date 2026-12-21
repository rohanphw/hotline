//! Left side: the folder rail, search, and the virtualized chat list.

use crate::theme::px;
use gpui::{
    AnyElement, Context, Div, ElementId, Focusable, FontWeight, MouseButton, MouseDownEvent, Rgba,
    ObjectFit, SharedString, Window, div, img, prelude::*, uniform_list,
};

use super::{Hotline, Menu, MenuTarget, auth::drag_strip, motion, native_menu, widgets::*};
use crate::{
    store::{ChatKind, Connection, Content, ListKey, Sending, Status},
    theme, util,
};

impl Hotline {
    pub(super) fn chat_menu_items(&self, id: i64) -> Option<impl Iterator<Item = (&'static str, &'static str, &'static str, &'static str)>> {
        let chat = self.store.chats.get(&id)?;
        let pinned = chat.is_pinned(self.list_key);
        let muted = self.store.is_muted(chat);
        let unread = chat.unread > 0 || chat.marked_unread;
        let archived = self.list_key == ListKey::Archive;
        Some([
            ("info", "View Info", "info.circle", ic::INFO),
            ("pin", if pinned { "Unpin" } else { "Pin" }, if pinned { "pin.slash" } else { "pin" }, ic::PIN),
            ("mute", if muted { "Unmute" } else { "Mute" }, if muted { "bell" } else { "bell.slash" }, ic::MUTE),
            ("read", if unread { "Mark as Read" } else { "Mark as Unread" }, if unread { "envelope.open" } else { "envelope" }, ic::UNREAD),
            ("archive", if archived { "Unarchive" } else { "Archive" }, if archived { "tray.and.arrow.up" } else { "archivebox" }, ic::ARCHIVE),
        ].into_iter())
    }

    pub(super) fn open_chat_menu(&mut self, id: i64, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(items) = self.chat_menu_items(id) else { return };
        let items = items.map(|(key, title, symbol, _)| native_menu::Item::new(key, title, symbol)).collect();
        if !native_menu::popup(window, cx, items, move |this, key, window, cx| {
            this.chat_menu_action(id, key, window, cx);
        }) {
            self.menu = Some(Menu { position: event.position, target: MenuTarget::Chat(id) });
            cx.notify();
        }
    }

    pub(super) fn chat_menu_action(&mut self, id: i64, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        match key {
            "info" => self.open_info(id, window, cx),
            "pin" => self.toggle_pin(id, cx),
            "mute" => self.toggle_mute(id, cx),
            "read" => self.toggle_read(id, cx),
            "archive" => self.toggle_archive(id, cx),
            _ => {}
        }
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The shell owns the panel look: whatever fills the list slot (chats or
        // the settings menu) is drawn on the same floating card.
        div()
            .h_full()
            .flex_none()
            .flex()
            .gap(px(theme::GAP))
            .child(self.render_rail(cx))
            .child(
                panel()
                    .w(px(theme::SIDEBAR_WIDTH))
                    .h_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(div().flex_1().min_h_0().flex().flex_col().child(if self.settings.open {
                        self.render_settings_column(window, cx)
                    } else {
                        self.render_chat_column(window, cx)
                    }))
                    .children(self.render_update_banner(cx)),
            )
            .into_any_element()
    }

    /// Narrow strip of folders with unread counters.
    fn render_rail(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let mut tabs: Vec<(ListKey, SharedString, &'static str)> = vec![(ListKey::Main, "All Chats".into(), ic::CHATS)];
        tabs.extend(self.store.folders.iter().map(|f| (ListKey::Folder(f.id), f.name.clone(), ic::FOLDER)));
        tabs.push((ListKey::Archive, "Archive".into(), ic::ARCHIVE));
        let active = self.list_key;
        let searching = self.results.is_some();

        // The traffic lights float over the top of this panel; the drag strip
        // keeps that area clear and lets the window be moved from it.
        panel()
            .w(px(theme::RAIL_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(drag_strip().h(px(38.)))
            .child(
                div()
                    .id("rail")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .px(px(6.))
                    .pt(px(2.))
                    .overflow_y_scroll()
                    .children(tabs.into_iter().enumerate().map(|(ix, (key, name, glyph))| {
                        let selected = key == active && !searching;
                        let unread = self.store.unread_by_list.get(&key).copied().unwrap_or(0);
                        let color: Rgba = if selected { theme::ACCENT } else { theme::TEXT_DIM };
                        div()
                            .id(("rail-item", ix))
                            .map(crate::ui::widgets::tab_button)
                            .h(px(58.))
                            .flex_none()
                            .relative()
                            .rounded(px(theme::RADIUS_ROW))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(5.))
                            .cursor_pointer()
                            .when(!selected, |item| {
                                item.hover(|s| s.bg(theme::hexa(0xffffff, 0.05))).active(|s| s.bg(theme::hexa(0xffffff, 0.09)))
                            })
                            // The selected tint fades in when the folder changes:
                            // this layer only exists while the tab is selected.
                            .when(selected, |item| {
                                item.child(motion::fade(
                                    div()
                                        .absolute()
                                        .top_0()
                                        .left_0()
                                        .size_full()
                                        .rounded(px(theme::RADIUS_ROW))
                                        .bg(theme::ACCENT_SOFT),
                                    ("rail-selected", ix),
                                    motion::FAST,
                                ))
                            })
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
                                this.close_settings(cx);
                                this.clear_search(cx);
                                this.select_list(key, cx);
                                cx.notify();
                            }))
                            // Right-click a folder to edit it.
                            .when_some(match key { ListKey::Folder(id) => Some(id), _ => None }, |item, id| {
                                item.on_mouse_down(
                                    MouseButton::Right,
                                    cx.listener(move |this, _: &MouseDownEvent, window, cx| this.edit_folder(Some(id), window, cx)),
                                )
                            })
                    })),
            )
            .child(
                div().flex_none().pt(px(6.)).pb(px(12.)).flex().justify_center().child(
                    icon_button("open-settings", ic::SETTINGS, 40.)
                        .when(self.settings.open, |b| b.bg(theme::ACCENT_SOFT))
                        .on_click(cx.listener(|this, _, window, cx| {
                            if this.settings.open {
                                this.close_settings(cx);
                            } else {
                                this.open_settings(window, cx);
                            }
                        })),
                ),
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
        let title = div().max_w(px(246.)).truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(title);
        // "New chat" sits at the right edge of the header.
        let compose = div().absolute().right(px(10.)).top(px(8.)).child(
            // Occluded, so pressing it doesn't start dragging the window.
            icon_button("new-chat", ic::EDIT, 32.).occlude().on_click(cx.listener(|this, _, window, cx| this.open_create(window, cx))),
        );
        let header = drag_strip().h(px(48.)).relative().flex().items_center().justify_center().child(compose)
            .when(self.app_lock.enabled, |header| header.child(
                div().absolute().left(px(10.)).top(px(8.)).child(
                    icon_button("lock-hotline", ic::LOCK, 32.).occlude()
                        .on_click(cx.listener(|this, _, _, cx| this.lock_now(cx))),
                ),
            )).child(
            // While the connection is being established the title breathes.
            // Not while simply offline: that can last for hours, and a
            // repeating animation repaints the whole time.
            if matches!(self.store.connection, Connection::Ready | Connection::WaitingForNetwork) {
                title.into_any_element()
            } else {
                motion::pulse(title, "connection-title")
            },
        );

        let search = div().px(px(12.)).pb(px(10.)).flex_none()
            .capture_action(cx.listener(|this, _: &crate::input::Down, window, cx| {
                this.focus_chats(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &crate::input::Up, window, cx| {
                this.focus_chats(window, cx);
                cx.stop_propagation();
            }))
            .child(
            div()
                .h(px(36.))
                .pl(px(13.))
                .pr(px(9.))
                .gap(px(8.))
                .rounded_full()
                .bg(theme::FIELD)
                .border_1()
                .border_color(if search_focused { theme::hexa(0x4c8dff, 0.6) } else { theme::FIELD })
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
                            .map(crate::ui::widgets::tab_button)
                            .size(px(18.))
                            .flex_none()
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(theme::RAISED)
                            .hover(|s| s.bg(theme::BADGE_MUTED))
                            .active(|s| s.opacity(0.7))
                            .child(icon(ic::CLOSE, 11., theme::TEXT_DIM))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_search(cx);
                                cx.notify();
                            })),
                    )
                }),
        );

        let selected = if self.keyboard.list.is_focused(window) { self.selected_row() } else { None };
        let list: AnyElement = if count == 0 {
            let loading = !searching && self.loading_lists.contains(&self.list_key);
            let message = if searching {
                "No chats found"
            } else if loading {
                "Loading chats…"
            } else {
                "No chats here yet"
            };
            let label = div().text_color(theme::TEXT_FAINT).child(message);
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .pb(px(60.))
                .child(if loading { motion::pulse(label, "chats-loading") } else { label.into_any_element() })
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
                    ids.into_iter().map(|id| this.render_chat_row(id, selected == Some(id), cx)).collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.chats_scroll)
            .flex_1()
            .into_any_element()
        };

        // Transparent: the shell draws the panel. The bottom padding keeps the
        // list's square clip clear of the panel's rounded corners.
        div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .pb(px(6.))
            .child(header)
            .child(search)
            .children(self.render_story_strip(cx))
            .child(div().id("chat-list").flex().flex_1().min_h_0().flex_col()
                .track_focus(&self.keyboard.list)
                .when(count == 0, |list| list.focus_visible(|s| s.border_1().border_color(theme::ACCENT)))
                .child(list))
            .into_any_element()
    }

    fn render_chat_row(&self, chat_id: i64, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let row = div()
            .id(ElementId::NamedInteger("chat".into(), chat_id as u64))
            .h(px(theme::ROW_HEIGHT))
            .w_full()
            .px(px(8.))
            .py(px(1.));
        let Some(chat) = store.chats.get(&chat_id) else {
            return row.into_any_element();
        };

        let active = store.open.as_ref().is_some_and(|o| o.chat_id == chat_id);
        let saved = chat_id == store.me;
        let muted = store.is_muted(chat);
        let pinned = chat.is_pinned(self.list_key) && self.results.is_none();
        let title: SharedString = if saved { "Saved Messages".into() } else { chat.title.clone() };
        let dim: Rgba = theme::TEXT_DIM;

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

        // Secret chats: a green lock and title, as in the official apps.
        let secret = matches!(chat.kind, ChatKind::Secret { .. });
        let top = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .when(secret, |line| line.child(icon(ic::LOCK, 13., super::secret::GREEN)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(px(15.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .when(secret, |title| title.text_color(super::secret::GREEN))
                    .child(title),
            )
            .children(name_badges(store, store.chat_badges(chat), 14.))
            .when_some(kind_icon, |line, path| line.child(icon(path, 13., theme::TEXT_FAINT)))
            .when(muted, |line| line.child(icon(ic::MUTE, 13., theme::TEXT_FAINT)))
            .child(div().flex_1())
            .when_some(state_icon, |line, (path, color)| line.child(icon(path, 15., color)))
            .child(div().flex_none().text_size(px(12.)).text_color(dim).child(SharedString::from(time)));

        // Two lines of preview: sender on its own line in groups, else wrapped text.
        let line = || div().h(px(18.)).truncate();
        let media_line = |text: SharedString, wrap: bool| {
            let label = if wrap {
                div().max_h(px(36.)).overflow_hidden().line_clamp(2).text_ellipsis()
            } else {
                line()
            }.text_color(dim).child(text);
            let Some(media) = &chat.preview_media else { return label };
            let path = store.file_path_if_ready(media.thumbnail)
                .or_else(|| store.file_path_if_ready(media.local_only))
                .or_else(|| if media.mini.is_none() { store.file_path(media.thumbnail) } else { None });
            let image = path.map(|path| img(std::path::PathBuf::from(path.as_ref())))
                .or_else(|| media.mini.clone().map(img));
            let square = div().flex_none().mt(px(1.)).size(px(16.)).rounded(px(3.)).overflow_hidden();
            let square = if let Some(image) = image {
                square.child(image.size_full().object_fit(ObjectFit::Cover))
            } else {
                let glyph = match chat.last.as_ref().map(|m| &m.content) {
                    Some(Content::Video { .. } | Content::VideoNote { .. }) => ic::VIDEO,
                    Some(Content::Document { .. }) => ic::FILE,
                    _ => ic::IMAGE,
                };
                square.child(icon(glyph, 16., dim))
            };
            div().flex().items_start().gap(px(4.)).child(square).child(label.flex_1().min_w_0())
        };
        let preview: Div = if let Some(typing) = store.typing_text(chat_id) {
            div().child(line().text_color(theme::ACCENT).child(typing))
        } else if !chat.draft.is_empty() && !active {
            div()
                .child(line().text_color(theme::DANGER).child("Draft"))
                .child(line().text_color(dim).child(chat.draft.text.clone()))
        } else if let Some(topic) = self.topic_of_last_message(chat) {
            // In a forum: the topic, then who wrote what in it.
            let text: SharedString = if chat.preview_sender.is_empty() {
                chat.preview.clone()
            } else {
                format!("{}: {}", chat.preview_sender, chat.preview).into()
            };
            div().child(line().child(topic)).child(media_line(text, false))
        } else if chat.preview_sender.is_empty() {
            div().child(media_line(chat.preview.clone(), true))
        } else {
            div()
                .child(line().child(chat.preview_sender.clone()))
                .child(media_line(chat.preview.clone(), false))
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

        // Selection highlight, as a layer under the row's content so it can
        // fade in on the newly opened chat and out on the previous one. Only
        // rows whose state changed a moment ago are animated, so rows scrolling
        // into view never replay it and the list stays as cheap as before.
        let layer = || {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .rounded(px(theme::RADIUS_ROW))
                .bg(theme::ROW_ACTIVE)
        };
        let switched = motion::recent("open-chat", motion::FAST);
        let highlight: Option<AnyElement> = if active {
            Some(match switched {
                Some(_) => motion::fade(layer(), ElementId::NamedInteger("row-on".into(), chat_id as u64), motion::FAST),
                None => layer().into_any_element(),
            })
        } else if switched == Some(Some(chat_id as u64)) {
            Some(motion::fade_out(layer(), ElementId::NamedInteger("row-off".into(), chat_id as u64), motion::FAST))
        } else {
            None
        };

        row.child(
            div()
                .size_full()
                .relative()
                .px(px(9.))
                .gap(px(12.))
                .rounded(px(theme::RADIUS_ROW))
                .flex()
                .items_center()
                .cursor_pointer()
                .id("chat-row-hover")
                .when(!active, |inner| inner.hover(|s| s.bg(theme::HOVER)))
                .children(highlight)
                .when(selected, |inner| inner.child(div().absolute().inset_0().rounded(px(theme::RADIUS_ROW)).border_2().border_color(theme::ACCENT)))
                .child(picture)
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.)).child(top).child(bottom)),
        )
        .on_click(cx.listener(move |this, _, window, cx| this.select_chat(chat_id, window, cx)))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.open_chat_menu(chat_id, event, window, cx);
            }),
        )
        .into_any_element()
    }
}
