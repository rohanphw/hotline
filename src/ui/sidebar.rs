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
use unicode_segmentation::UnicodeSegmentation;

impl Hotline {
    pub(super) fn chat_menu_items(&mut self, id: i64) -> Option<Vec<(&'static str, &'static str, &'static str, &'static str)>> {
        let chat = self.store.chats.get(&id)?;
        let pinned = chat.is_pinned(self.list_key);
        let muted = self.store.is_muted(chat);
        let unread = chat.unread > 0 || chat.marked_unread;
        let archived = self.list_key == ListKey::Archive;
        let (up, down) = self.pinned_moves(id);
        let selecting = self.chat_selection.active;
        let mut items = vec![
            ("info", "View Info", "info.circle", ic::INFO),
            ("pin", if pinned { "Unpin" } else { "Pin" }, if pinned { "pin.slash" } else { "pin" }, ic::PIN),
            ("alerts", "Notifications", "bell.badge", ic::BELL),
            ("mute", if muted { "Unmute" } else { "Mute" }, if muted { "bell" } else { "bell.slash" }, ic::MUTE),
            ("folders", "Add to Folder", "folder", ic::FOLDER),
            ("read", if unread { "Mark as Read" } else { "Mark as Unread" }, if unread { "envelope.open" } else { "envelope" }, ic::UNREAD),
            ("archive", if archived { "Unarchive" } else { "Archive" }, if archived { "tray.and.arrow.up" } else { "archivebox" }, ic::ARCHIVE),
            ("select", if selecting { "Done Selecting" } else { "Select Chats" }, "checkmark.circle", ic::CHECK),
            ("clear-history", "Clear History", "clock", ic::CLOCK),
            ("delete-chat", "Delete Chat", "trash", ic::TRASH),
        ];
        if up {
            items.insert(2, ("pin-up", "Move Pin Up", "chevron.up", "icons/chevron-up.svg"));
        }
        if down {
            let at = if up { 3 } else { 2 };
            items.insert(at, ("pin-down", "Move Pin Down", "chevron.down", ic::CHEVRON_DOWN));
        }
        Some(items)
    }

    pub(super) fn open_chat_menu(&mut self, id: i64, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(items) = self.chat_menu_items(id) else { return };
        let items = items
            .into_iter()
            .map(|(key, title, symbol, _)| {
                let item = native_menu::Item::new(key, title, symbol);
                if destructive(key) { item.destructive() } else { item }
            })
            .collect();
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
            "pin-up" => self.move_pin(id, true, cx),
            "pin-down" => self.move_pin(id, false, cx),
            "alerts" => self.open_chat_alerts(vec![id], cx),
            "mute" => self.toggle_mute(id, cx),
            "folders" => self.open_folders(id, cx),
            "read" => self.toggle_read(id, cx),
            "archive" => self.toggle_archive(id, cx),
            "select" => {
                if self.chat_selection.active { self.drop_chat_selection(); cx.notify(); }
                else { self.begin_selection(id, cx); }
            }
            "clear-history" => {
                self.begin_selection(id, cx);
                self.selection_prepare(super::chat_selection::Plane::Clear, cx);
            }
            "delete-chat" => {
                self.begin_selection(id, cx);
                self.selection_prepare(super::chat_selection::Plane::Delete, cx);
            }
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
                        // Settings take the list's place, so no folder is on show then.
                        let selected = key == active && !searching && !self.settings.open;
                        let unread = self.store.unread_by_list.get(&key).copied().unwrap_or(0);
                        let color: Rgba = if selected { theme::accent() } else { theme::text_dim() };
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
                                item.hover(|s| s.bg(theme::overlay(0.05))).active(|s| s.bg(theme::overlay(0.09)))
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
                                        .bg(theme::accent_soft()),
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
                                            .bg(theme::accent())
                                            .border_2()
                                            .border_color(theme::sidebar())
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
                div().flex_none().pt(px(6.)).pb(px(12.)).flex().flex_col().items_center().gap(px(4.)).child(
                    icon_button("open-recent-calls", ic::PHONE, 40.)
                        .tooltip(tip("Recent Calls"))
                        .on_click(cx.listener(|this, _, _, cx| this.open_call_history(cx))),
                ).child(
                    icon_button("open-settings", ic::SETTINGS, 40.)
                        .tooltip(keyed_tip("Settings", "⌘,"))
                        .when(self.settings.open, |b| b.bg(theme::accent_soft()))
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
        let chat_count = match &self.results {
            Some(results) => self.held.shown(results).len(),
            None => self.store.chat_list(self.list_key).len(),
        };
        let message_count = if searching { self.global.hits.len() } else { 0 };
        let count = chat_count + message_count;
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
            icon_button("new-chat", ic::EDIT, 32.).occlude().tooltip(keyed_tip("New Chat", "⌘N")).on_click(cx.listener(|this, _, window, cx| this.open_create(window, cx))),
        );
        let header = drag_strip().h(px(48.)).relative().flex().items_center().justify_center().child(compose)
            .when(self.app_lock.enabled, |header| header.child(
                div().absolute().left(px(10.)).top(px(8.)).child(
                    icon_button("lock-hotline", ic::LOCK, 32.).occlude().tooltip(keyed_tip("Lock Hotline", "⇧⌘L"))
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
                this.global.cursor = None;
                this.focus_chats(window, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &crate::input::Up, window, cx| {
                this.global.cursor = None;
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
                .bg(theme::field())
                .border_1()
                .border_color(if search_focused { theme::focus_ring(0.6) } else { theme::field() })
                .flex()
                .items_center()
                .child(icon(ic::SEARCH, 15., theme::text_faint()))
                .child(div().flex_1().min_w_0().child(self.search.clone()))
                .when(!has_query && !search_focused, |field| {
                    field.child(div().flex_none().text_size(px(12.)).text_color(theme::text_faint()).child("⌘K"))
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
                            .bg(theme::raised())
                            .hover(|s| s.bg(theme::badge_muted()))
                            .active(|s| s.opacity(0.7))
                            .child(icon(ic::CLOSE, 11., theme::text_dim()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_search(cx);
                                cx.notify();
                            })),
                    )
                }),
        );

        let list_focused = self.keyboard.list.is_focused(window);
        let message_ix = if searching && list_focused { self.global.cursor } else { None };
        let selected = if list_focused && message_ix.is_none() { self.selected_row() } else { None };
        let search_failed = searching && self.global.failed;
        let list: AnyElement = if count == 0 {
            let loading = !searching && self.loading_lists.contains(&self.list_key);
            let message = if searching {
                if self.global.failed {
                    "Couldn't search messages"
                } else if self.global.loading {
                    "Searching…"
                } else {
                    "No chats found"
                }
            } else if loading {
                "Loading chats…"
            } else {
                "No chats here yet"
            };
            let label = div().text_color(theme::text_faint()).child(message);
            let pulsing = loading || (searching && self.global.loading);
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .pb(px(60.))
                .child(if pulsing { motion::waiting(label, "chats-loading") } else { label.into_any_element() })
                .when(search_failed, |view| {
                    view.child(
                        super::convo::overlay::bar_button("global-search-retry", "Try Again", theme::accent())
                            .on_click(cx.listener(|this, _, _, cx| this.global_retry(cx))),
                    )
                })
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
                    // The next message page only when the tail is actually on screen.
                    if this.results.is_some() && message_count > 0 && range.end + 2 >= count {
                        this.global_load(cx);
                    }
                    range
                        .map(|i| {
                            if i < chat_count {
                                let id = if this.results.is_some() {
                                    this.results.as_ref().and_then(|ids| this.held.shown(ids).get(i)).copied()
                                } else {
                                    let key = this.list_key;
                                    this.store.chat_list(key).get(i).copied()
                                };
                                match id {
                                    Some(id) => this.render_chat_row(id, selected == Some(id), this.chat_picked(id), cx),
                                    None => div().id(("chat-missing", i)).h(px(theme::ROW_HEIGHT)).into_any_element(),
                                }
                            } else {
                                let ix = i - chat_count;
                                match this.global.hits.get(ix).cloned() {
                                    Some(hit) => this.render_global_hit(&hit, ix, message_ix == Some(ix), cx),
                                    None => div().id(("global-missing", i)).h(px(theme::ROW_HEIGHT)).into_any_element(),
                                }
                            }
                        })
                        .collect()
                }),
            )
            .track_scroll(&self.chats_scroll)
            .flex_1()
            .into_any_element()
        };
        let note = self.global.status().filter(|_| count > 0);
        let retry = self.global.failed && note.is_some();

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
                .when(count == 0, |list| list.focus_visible(|s| s.border_1().border_color(theme::accent())))
                .child(list))
            .children(self.render_selection_bar(cx))
            .when_some(note, |column, note| {
                column.child(
                    div()
                        .id("global-search-note")
                        .px(px(18.))
                        .pb(px(8.))
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .text_color(theme::text_faint())
                        .when(retry, |line| {
                            line.cursor_pointer()
                                .hover(|style| style.text_color(theme::text()))
                                .on_click(cx.listener(|this, _, _, cx| this.global_retry(cx)))
                        })
                        .child(note),
                )
            })
            .into_any_element()
    }

    fn render_chat_row(&self, chat_id: i64, selected: bool, picked: bool, cx: &mut Context<Self>) -> AnyElement {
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
        let dim: Rgba = theme::text_dim();

        let online = chat.user_id().is_some_and(|id| {
            store.users.get(&id).is_some_and(|u| shows_online_pip(saved, id, u.status == Status::Online, u.is_bot))
        });
        let picture = if saved { saved_avatar(54.) } else { avatar(store, chat.photo, chat.accent, &chat.title, 54.) };
        let picture = div().relative().flex_none().child(picture).when(online, |wrap| {
            wrap.child(
                div()
                    .absolute()
                    .right(px(0.))
                    .bottom(px(0.))
                    .size(px(15.))
                    .rounded_full()
                    .bg(theme::online())
                    .border_2()
                    .border_color(if active { theme::row_active() } else { theme::sidebar() }),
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
            Sending::Failed => (ic::ALERT, theme::danger()),
            Sending::Sent if m.id <= chat.last_read_outbox => (ic::CHECKS, theme::accent()),
            Sending::Sent => (ic::CHECK, theme::accent()),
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
            .when_some(kind_icon, |line, path| line.child(icon(path, 13., theme::text_faint())))
            .when(muted, |line| line.child(icon(ic::MUTE, 13., theme::text_faint())))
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
            }.text_color(dim).child(preview_label(text));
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
            // Dots replace the literal ellipsis and stay visible when the name truncates.
            let label: SharedString = typing.trim_end_matches(['…', '.']).trim_end().into();
            div()
                .h(px(18.))
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(3.))
                .text_color(theme::accent())
                .child(div().min_w_0().truncate().child(label))
                .child(motion::dots(ElementId::NamedInteger("list-typing".into(), chat_id as u64), theme::accent()))
        } else if !chat.draft.is_empty() && !active {
            div()
                .child(line().text_color(theme::danger()).child("Draft"))
                .child(line().text_color(dim).child(preview_label(crate::store::safe_preview(&chat.draft, chat_id == crate::store::TELEGRAM_SERVICE))))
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
            // Groups and supergroups: a 16px face, then the same sender name.
            // Private "You" lines, channels, topics, drafts and typing stay put.
            let sender_line = match group_preview_face(store, chat) {
                Some((photo, accent, name)) => line()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(avatar(store, photo, accent, &name, 16.))
                    .child(div().min_w_0().truncate().child(chat.preview_sender.clone())),
                None => line().child(chat.preview_sender.clone()),
            };
            div().child(sender_line).child(media_line(chat.preview.clone(), false))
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
                        .bg(theme::accent())
                        .text_color(gpui::white())
                        .text_size(px(12.))
                        .font_weight(FontWeight::BOLD)
                        .child("@"),
                )
            })
            .when(unread, |m| m.child(badge(chat.unread, muted)))
            .when(pinned && !unread, |m| m.child(icon(ic::PIN, 14., theme::text_faint())));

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
                .bg(theme::row_active())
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
                // A press answers at once, before the conversation has been
                // built. A row picked for a bulk action keeps its tint.
                .when(!active && !picked, |inner| {
                    inner.hover(|s| s.bg(theme::hover())).active(|s| s.bg(theme::row_active()))
                })
                .when(picked, |inner| {
                    inner.hover(|s| s.bg(theme::accent_alpha(0.22))).active(|s| s.bg(theme::accent_alpha(0.28)))
                })
                .children(highlight)
                .when(selected, |inner| inner.child(div().absolute().inset_0().rounded(px(theme::RADIUS_ROW)).border_2().border_color(theme::accent())))
                .when(picked, |inner| inner.bg(theme::accent_soft()).child(
                    div().absolute().top(px(8.)).left(px(8.)).size(px(18.)).rounded_full().bg(theme::accent())
                        .flex().items_center().justify_center().child(icon(ic::CHECK, 11., gpui::white())),
                ))
                .child(picture)
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(1.)).child(top).child(bottom)),
        )
        .on_click(cx.listener(move |this, event: &gpui::ClickEvent, window, cx| {
            let mods = event.modifiers();
            if this.chat_row_click(chat_id, mods.platform, mods.shift, window, cx) {
                return;
            }
            this.global.cursor = None;
            this.select_chat(chat_id, window, cx);
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                this.open_chat_menu(chat_id, event, window, cx);
            }),
        )
        .into_any_element()
    }

    fn global_sender(&self, hit: &super::global_search::Hit) -> SharedString {
        if hit.sender_user != 0 {
            if hit.sender_user == self.store.me {
                return "You".into();
            }
            return self.store.users.get(&hit.sender_user).map(|user| user.name.clone()).unwrap_or_default();
        }
        if hit.sender_chat != 0 && hit.sender_chat != hit.chat_id {
            return self.store.chats.get(&hit.sender_chat).map(|chat| chat.title.clone()).unwrap_or_default();
        }
        SharedString::default()
    }

    /// One message from global search, the same height as a chat row so the
    /// virtual list can keep both in one scroll.
    fn render_global_hit(&self, hit: &super::global_search::Hit, index: usize, selected: bool, cx: &mut Context<Self>) -> AnyElement {
        let saved = hit.chat_id == self.store.me;
        let (photo, accent, chat_title, private) = match self.store.chats.get(&hit.chat_id) {
            Some(chat) => (chat.photo, chat.accent, chat.title.clone(), chat.user_id().is_some()),
            None => (None, 0, SharedString::from("Chat"), false),
        };
        let title: SharedString = if saved { "Saved Messages".into() } else { chat_title };
        let place: SharedString = if hit.topic != 0 {
            format!("{title} · {}", self.topic_name(hit.chat_id, hit.topic)).into()
        } else {
            title.clone()
        };
        let sender = self.global_sender(hit);
        let body: SharedString = if hit.text.is_empty() {
            if !sender.is_empty() { sender } else { "Message".into() }
        } else if !private && !sender.is_empty() {
            format!("{sender}: {}", hit.text).into()
        } else {
            hit.text.clone().into()
        };
        let picture = if saved {
            saved_avatar(54.)
        } else {
            avatar(&self.store, photo, accent, &title, 54.)
        };
        let time = SharedString::from(util::list_time(hit.date));
        div()
            .id(("global-hit", index))
            .h(px(theme::ROW_HEIGHT))
            .w_full()
            .px(px(8.))
            .py(px(1.))
            .child(
                div()
                    .size_full()
                    .relative()
                    .px(px(9.))
                    .gap(px(12.))
                    .rounded(px(theme::RADIUS_ROW))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .id("global-hit-hover")
                    .hover(|style| style.bg(theme::hover()))
                    .active(|style| style.bg(theme::row_active()))
                    .when(selected, |inner| {
                        inner.child(div().absolute().inset_0().rounded(px(theme::RADIUS_ROW)).border_2().border_color(theme::accent()))
                    })
                    .child(picture)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(15.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(place),
                                    )
                                    .child(div().flex_1())
                                    .child(div().flex_none().text_size(px(12.)).text_color(theme::text_dim()).child(time)),
                            )
                            .child(
                                div()
                                    .h(px(18.))
                                    .truncate()
                                    .text_size(px(13.5))
                                    .line_height(px(18.))
                                    .text_color(theme::text())
                                    .child(body),
                            ),
                    ),
            )
            .on_click(cx.listener(move |this, _, window, cx| this.open_global_hit(index, window, cx)))
            .into_any_element()
    }
}

/// Chat menu actions that can't be undone, drawn in red in the native menu
/// and in the in-app one opened from the keyboard.
pub(super) fn destructive(key: &str) -> bool {
    matches!(key, "clear-history" | "delete-chat")
}

/// Telegram service notifications stay without the online pip.
fn shows_online_pip(saved: bool, user_id: i64, online: bool, is_bot: bool) -> bool {
    !saved && user_id != crate::store::TELEGRAM_SERVICE && online && !is_bot
}

/// Color-emoji presentation for standalone ❗❓❕❔ in chat-list previews.
/// Grapheme clusters keep selectors, modifiers, and sequences unchanged.
fn preview_label(text: SharedString) -> SharedString {
    if !text.graphemes(true).any(standalone_emoji_punctuation) {
        return text;
    }
    let mut out = String::with_capacity(text.len() + 8);
    for grapheme in text.graphemes(true) {
        out.push_str(grapheme);
        if standalone_emoji_punctuation(grapheme) {
            out.push('\u{FE0F}');
        }
    }
    out.into()
}

fn standalone_emoji_punctuation(grapheme: &str) -> bool {
    matches!(grapheme, "\u{2757}" | "\u{2753}" | "\u{2755}" | "\u{2754}")
}

/// Face shown immediately before the last sender name on a group or
/// supergroup row. `photo` is the small `profilePhoto` / `chatPhotoInfo` file
/// already stored for that sender; `avatar` asks for it through `file_path`.
fn group_preview_face(
    store: &crate::store::Store,
    chat: &crate::store::Chat,
) -> Option<(Option<i32>, i32, SharedString)> {
    if !chat.is_group() || chat.preview_sender.is_empty() {
        return None;
    }
    let sender = chat.last.as_ref()?.sender;
    let (photo, accent) = store.sender_photo(sender);
    Some((photo, accent, store.sender_name(sender)))
}

#[cfg(test)]
mod tests {
    use super::{destructive, group_preview_face, preview_label, shows_online_pip};
    use crate::store::{Changes, Store};
    use serde_json::json;

    #[test]
    fn only_irreversible_chat_actions_are_red() {
        assert!(destructive("delete-chat") && destructive("clear-history"));
        for key in ["info", "pin", "mute", "read", "archive", "select"] {
            assert!(!destructive(key), "{key}");
        }
    }

    #[test]
    fn service_notifications_hide_the_online_pip() {
        assert!(shows_online_pip(false, 7, true, false));
        assert!(!shows_online_pip(false, 777_000, true, false));
        assert!(!shows_online_pip(true, 1, true, false));
        assert!(!shows_online_pip(false, 7, true, true));
        assert!(!shows_online_pip(false, 7, false, false));
    }

    fn apply(store: &mut Store, update: serde_json::Value) {
        store.apply(&update, &mut Changes::default());
    }

    fn user(id: i64, photo: i32, done: bool) -> serde_json::Value {
        json!({"@type": "updateUser", "user": {
            "id": id, "first_name": "Ada", "last_name": "Ng", "accent_color_id": 3,
            "type": {"@type": "userTypeRegular"},
            "profile_photo": {"@type": "profilePhoto", "small": {"@type": "file", "id": photo, "local": {
                "path": if done { format!("/tmp/{photo}.jpg") } else { String::new() },
                "is_downloading_completed": done,
            }}},
        }})
    }

    fn room(id: i64, kind: serde_json::Value, sender: serde_json::Value, outgoing: bool, text: &str) -> serde_json::Value {
        json!({"@type": "updateNewChat", "chat": {
            "id": id, "title": "Room", "accent_color_id": 1,
            "type": kind,
            "photo": {"@type": "chatPhotoInfo", "small": {"@type": "file", "id": 99, "local": {
                "path": "", "is_downloading_completed": false,
            }}},
            "last_message": {
                "id": 10, "chat_id": id, "is_outgoing": outgoing, "sender_id": sender,
                "content": {"@type": "messageText", "text": {"text": text}},
            },
        }})
    }

    #[test]
    fn group_preview_uses_the_sender_small_photo_once() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        apply(&mut store, user(7, 42, false));
        apply(&mut store, json!({"@type": "updateOption", "name": "my_id", "value": {"@type": "optionValueInteger", "value": 1}}));
        apply(&mut store, user(1, 43, true));
        let basic = json!({"@type": "chatTypeBasicGroup", "basic_group_id": 2});
        let super_ = json!({"@type": "chatTypeSupergroup", "supergroup_id": 3, "is_channel": false});
        apply(&mut store, room(2, basic, json!({"@type": "messageSenderUser", "user_id": 7}), false, "hello"));
        apply(&mut store, room(3, super_, json!({"@type": "messageSenderUser", "user_id": 1}), true, "mine"));

        let group = &store.chats[&2];
        assert_eq!(group.preview_sender.as_ref(), "Ada");
        assert_eq!(group.preview.as_ref(), "hello");
        let (photo, accent, name) = group_preview_face(&store, group).unwrap();
        assert_eq!((photo, accent, name.as_ref()), (Some(42), 3, "Ada Ng"));
        assert_ne!(photo, group.photo);
        // Visible row: the normal download, and a repaint does not ask again.
        assert!(store.file_path(photo.unwrap()).is_none());
        assert!(!store.download(photo.unwrap(), 8));
        assert!(store.is_downloading(42));

        let forum = &store.chats[&3];
        assert_eq!(forum.preview_sender.as_ref(), "You");
        let (photo, _, name) = group_preview_face(&store, forum).unwrap();
        assert_eq!((photo, name.as_ref()), (Some(43), "Ada Ng"));
        assert_eq!(store.file_path(43).as_deref(), Some("/tmp/43.jpg"));
        assert!(!store.is_downloading(43));

        apply(&mut store, room(4, json!({"@type": "chatTypePrivate", "user_id": 7}), json!({"@type": "messageSenderUser", "user_id": 1}), true, "dm"));
        apply(&mut store, room(5, json!({"@type": "chatTypeSupergroup", "supergroup_id": 5, "is_channel": true}), json!({"@type": "messageSenderUser", "user_id": 7}), false, "post"));
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": 6, "title": "Room", "type": {"@type": "chatTypeBasicGroup", "basic_group_id": 6},
            "last_message": {"id": 11, "chat_id": 6, "sender_id": {"@type": "messageSenderUser", "user_id": 7},
                "content": {"@type": "messageChatJoinByLink"}},
        }}));
        assert!(group_preview_face(&store, &store.chats[&4]).is_none());
        assert!(store.chats[&4].preview_sender.as_ref() == "You");
        assert!(group_preview_face(&store, &store.chats[&5]).is_none());
        assert!(store.chats[&5].preview_sender.is_empty());
        assert!(group_preview_face(&store, &store.chats[&6]).is_none());
        // The group picture itself was not pulled in while resolving the sender.
        assert!(!store.is_downloading(99));
    }

    #[test]
    fn group_preview_uses_a_sender_chat_small_photo() {
        let mut store = Store::new(crate::td::Td::start_demo().0);
        apply(&mut store, json!({"@type": "updateNewChat", "chat": {
            "id": -8, "title": "Desk", "accent_color_id": 4,
            "type": {"@type": "chatTypeSupergroup", "supergroup_id": 8, "is_channel": true},
            "photo": {"@type": "chatPhotoInfo", "small": {"@type": "file", "id": 55, "local": {
                "path": "", "is_downloading_completed": false,
            }}},
        }}));
        apply(&mut store, room(-2, json!({"@type": "chatTypeSupergroup", "supergroup_id": 9, "is_channel": false}),
            json!({"@type": "messageSenderChat", "chat_id": -8}), false, "from the desk"));
        let chat = &store.chats[&-2];
        assert_eq!(chat.preview_sender.as_ref(), "Desk");
        let (photo, accent, name) = group_preview_face(&store, chat).unwrap();
        assert_eq!((photo, accent, name.as_ref()), (Some(55), 4, "Desk"));
        assert!(store.file_path(55).is_none() && store.is_downloading(55));
        assert!(!store.download(55, 8));
    }

    #[test]
    fn preview_promotes_standalone_emoji_punctuation() {
        assert_eq!(preview_label("\u{2757}".into()).as_ref(), "\u{2757}\u{FE0F}");
        assert_eq!(preview_label("\u{2753}\u{2755}\u{2754}".into()).as_ref(), "\u{2753}\u{FE0F}\u{2755}\u{FE0F}\u{2754}\u{FE0F}");
        assert_eq!(preview_label("Wait \u{2757} now".into()).as_ref(), "Wait \u{2757}\u{FE0F} now");
        assert_eq!(preview_label("hello! ©™ →".into()).as_ref(), "hello! ©™ →");
        assert_eq!(preview_label("\u{2757}\u{FE0E}".into()).as_ref(), "\u{2757}\u{FE0E}");
        assert_eq!(preview_label("\u{2753}\u{FE0F}".into()).as_ref(), "\u{2753}\u{FE0F}");
        assert_eq!(preview_label("\u{1F468}\u{200D}\u{1F4BB} \u{1F1FA}\u{1F1F8} \u{1F44D}\u{1F3FD}".into()).as_ref(), "\u{1F468}\u{200D}\u{1F4BB} \u{1F1FA}\u{1F1F8} \u{1F44D}\u{1F3FD}");
    }
}
