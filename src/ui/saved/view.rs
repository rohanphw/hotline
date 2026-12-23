//! Saved Messages browser panel.

use std::path::PathBuf;

use gpui::{AnyElement, FontWeight, MouseButton, ObjectFit, Window, div, img, prelude::*};

use super::logic::{Media, Source};
use crate::ui::Hotline;
use crate::theme::{self, px};
use crate::ui::widgets::{self, ic, icon};

impl Hotline {
    pub(in crate::ui) fn render_saved(&mut self, window: &mut Window, cx: &mut gpui::Context<Self>) -> Option<AnyElement> {
        if !self.saved.open {
            return None;
        }
        let in_topic = self.saved.topic.is_some();
        let title = if let Some(id) = self.saved.topic {
            self.saved.topics.iter().find(|t| t.id == id).map(|t| self.saved_source_title(t.source)).unwrap_or_else(|| "Saved".into())
        } else {
            "Saved Messages".into()
        };
        let premium = self.store.users.get(&self.store.me).is_some_and(|user| user.premium);
        let body = if in_topic { self.saved_messages(cx) } else { self.saved_topics(cx) };
        let panel = div()
            .id("saved-browser")
            .track_focus(&self.keyboard.dialog)
            .tab_group()
            .occlude()
            .w(px(440.))
            .max_h(px(640.))
            .p(px(12.))
            .rounded(px(theme::RADIUS_MENU))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .flex()
            .flex_col()
            .gap(px(8.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .when(in_topic, |row| {
                                row.child(
                                    div()
                                        .id("saved-back")
                                        .map(widgets::tab_button)
                                        .cursor_pointer()
                                        .text_color(theme::accent())
                                        .child(icon(ic::CHEVRON_LEFT, 16., theme::accent()))
                                        .on_click(cx.listener(|this, _, _, cx| this.saved_back_to_topics(cx))),
                                )
                            })
                            .flex()
                            .min_w_0()
                            .items_center()
                            .gap(px(4.))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(title)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("saved-close")
                            .map(widgets::tab_button)
                            .cursor_pointer()
                            .child(icon(ic::CLOSE, 16., theme::text_dim()))
                            .on_click(cx.listener(|this, _, window, cx| this.close_saved(window, cx))),
                    ),
            )
            .when(in_topic, |panel| {
                panel.child(div().child(self.saved.search.clone())).children(self.saved_source_row(cx)).child(self.saved_filters(cx))
                    .when(premium, |panel| panel.child(self.saved_tags(window, cx)))
            })
            .child(body);
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme::hexa(0x000000, 0.35))
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.close_saved(window, cx)))
                .child(panel)
                .into_any_element(),
        )
    }

    fn saved_source_row(&self, cx: &mut gpui::Context<Self>) -> Option<AnyElement> {
        let id = self.saved.topic?;
        let topic = self.saved.topics.iter().find(|t| t.id == id)?;
        let chat = topic.source.open_chat()?;
        let name = self.saved_source_title(Source::Chat(chat));
        Some(
            div()
                .id("saved-open-source")
                .map(widgets::tab_button)
                .cursor_pointer()
                .text_size(px(13.))
                .text_color(theme::accent())
                .child(format!("Open {name}"))
                .on_click(cx.listener(|this, _, window, cx| this.saved_open_source(window, cx)))
                .into_any_element(),
        )
    }

    fn saved_filters(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let current = self.saved.media;
        let chips = Media::ALL.into_iter().map(|media| {
            let on = media == current;
            div()
                .id(gpui::SharedString::from(format!("saved-filter-{}", media.label())))
                .map(widgets::tab_button)
                .px(px(8.))
                .py(px(3.))
                .rounded_full()
                .text_size(px(12.))
                .cursor_pointer()
                .when(on, |c| c.bg(theme::accent()).text_color(gpui::white()))
                .when(!on, |c| c.bg(theme::field()).text_color(theme::text_dim()))
                .child(media.label())
                .on_click(cx.listener(move |this, _, _, cx| this.saved_set_media(media, cx)))
                .into_any_element()
        });
        div().flex().flex_wrap().gap(px(6.)).children(chips).into_any_element()
    }

    fn saved_tags(&mut self, _window: &mut Window, cx: &mut gpui::Context<Self>) -> AnyElement {
        let editing = self.saved.label_for.clone();
        let active = self.saved.active_tag.clone();
        let tags = if self.saved.tags_for == self.saved.topic { self.saved.tags.clone() } else { Vec::new() };
        let mut row = div().id("saved-tags").flex().flex_col().gap(px(6.));
        if tags.is_empty() {
            row = row.child(div().text_size(px(12.)).text_color(theme::text_faint()).child("No reaction tags"));
        }
        let chips = tags.into_iter().enumerate().map(|(ix, tag)| {
            let on = active.as_ref() == Some(&tag.tag);
            let shown = if tag.label.is_empty() { tag.tag.label_text("Custom").to_string() } else { tag.label.clone() };
            let pick = tag.tag.clone();
            let edit = tag.tag.clone();
            let clear = tag.tag.clone();
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .id(gpui::ElementId::NamedInteger("saved-tag".into(), ix as u64))
                        .map(widgets::tab_button)
                        .px(px(8.))
                        .py(px(3.))
                        .rounded_full()
                        .text_size(px(12.))
                        .cursor_pointer()
                        .when(on, |c| c.bg(theme::accent()).text_color(gpui::white()))
                        .when(!on, |c| c.bg(theme::field()).text_color(theme::text()))
                        .child(format!("{shown} {}", tag.count))
                        .on_click(cx.listener(move |this, _, _, cx| this.saved_toggle_tag(pick.clone(), cx))),
                )
                .child(
                    div()
                        .id(gpui::ElementId::NamedInteger("saved-tag-edit".into(), ix as u64))
                        .map(widgets::tab_button)
                        .cursor_pointer()
                        .text_size(px(12.))
                        .text_color(theme::text_dim())
                        .child("Edit")
                        .on_click(cx.listener(move |this, _, window, cx| this.saved_begin_label(edit.clone(), window, cx))),
                )
                .when(!tag.label.is_empty(), |row| {
                    row.child(
                        div()
                            .id(gpui::ElementId::NamedInteger("saved-tag-clear".into(), ix as u64))
                            .map(widgets::tab_button)
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(theme::text_dim())
                            .child("Clear")
                            .on_click(cx.listener(move |this, _, _, cx| this.saved_clear_label(clear.clone(), cx))),
                    )
                })
                .into_any_element()
        });
        row = row.child(div().flex().flex_wrap().gap(px(6.)).children(chips));
        if editing.is_some() {
            row = row.child(div().child(self.saved.label.clone()));
        }
        row.into_any_element()
    }

    fn saved_topics(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let topics = self.saved.topics.clone();
        let mut list = div().id("saved-topics").flex().flex_col().gap(px(4.)).overflow_y_scroll().max_h(px(480.));
        if topics.is_empty() && !self.saved.topics_loading {
            list = list.child(div().text_color(theme::text_dim()).text_size(px(13.)).child(if self.saved.topics_done {
                "Nothing saved in another chat yet"
            } else {
                "Loading saved chats"
            }));
        }
        for topic in topics {
            let id = topic.id;
            let title = self.saved_source_title(topic.source);
            let subtitle = if topic.source == Source::Hidden {
                "Author hidden".to_string()
            } else {
                topic.preview.clone()
            };
            list = list.child(
                div()
                    .id(gpui::ElementId::NamedInteger("saved-topic".into(), id as u64))
                    .map(widgets::tab_button)
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::overlay(0.06)))
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(title))
                            .when(topic.pinned, |row| row.child(icon(ic::PIN, 12., theme::text_faint()))),
                    )
                    .when(!subtitle.is_empty(), |col| col.child(div().min_w_0().truncate().text_size(px(12.)).text_color(theme::text_dim()).child(subtitle)))
                    .on_click(cx.listener(move |this, _, _, cx| this.saved_pick_topic(id, cx))),
            );
        }
        if !self.saved.topics_done {
            list = list.child(self.saved_more_row("saved-more-topics", "More chats", cx));
        }
        list.into_any_element()
    }

    fn saved_messages(&self, cx: &mut gpui::Context<Self>) -> AnyElement {
        let hits = self.saved.hits.clone();
        let mut list = div().id("saved-hits").flex().flex_col().gap(px(4.)).overflow_y_scroll().max_h(px(420.));
        if hits.is_empty() && !self.saved.hits_loading {
            list = list.child(div().text_color(theme::text_dim()).text_size(px(13.)).child("No messages"));
        }
        for hit in hits {
            let id = hit.id;
            let when = crate::util::full_timestamp(hit.date);
            let preview = if hit.preview.is_empty() { "Message".to_string() } else { hit.preview.clone() };
            let jump = hit.jump;
            let thumb = self.saved_thumb(id, hit.thumb_file);
            list = list.child(
                div()
                    .id(gpui::ElementId::NamedInteger("saved-hit".into(), id as u64))
                    .w_full()
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .hover(|s| s.bg(theme::overlay(0.06)))
                    .children(thumb)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().min_w_0().truncate().child(preview))
                            .child(div().text_size(px(12.)).text_color(theme::text_faint()).child(when))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .id(gpui::ElementId::NamedInteger("saved-jump".into(), id as u64))
                                            .map(widgets::tab_button)
                                            .cursor_pointer()
                                            .text_size(px(12.))
                                            .text_color(theme::accent())
                                            .child("Show")
                                            .on_click(cx.listener(move |this, _, window, cx| this.saved_jump(id, window, cx))),
                                    )
                                    .when_some(jump, |row, jump| {
                                        row.child(
                                            div()
                                                .id(gpui::ElementId::NamedInteger("saved-origin".into(), id as u64))
                                                .map(widgets::tab_button)
                                                .cursor_pointer()
                                                .text_size(px(12.))
                                                .text_color(theme::accent())
                                                .child(jump.label())
                                                .on_click(cx.listener(move |this, _, window, cx| this.saved_jump_origin(id, window, cx))),
                                        )
                                    }),
                            ),
                    ),
            );
        }
        if !self.saved.hits_done && self.saved.next_from != 0 {
            list = list.child(self.saved_more_row("saved-more-hits", "More messages", cx));
        }
        list.into_any_element()
    }

    fn saved_thumb(&self, id: i64, file: i32) -> Option<AnyElement> {
        if file == 0 && !self.saved.thumbs.contains_key(&id) {
            return None;
        }
        let known = self.saved.thumbs.get(&id);
        let path = known
            .and_then(|media| self.store.file_path_if_ready(media.thumbnail))
            .or_else(|| self.store.file_path_if_ready(file));
        let image = path
            .map(|path| img(PathBuf::from(path.as_ref())).size_full().object_fit(ObjectFit::Cover).into_any_element())
            .or_else(|| known.and_then(|media| media.mini.clone()).map(|mini| img(mini).size_full().object_fit(ObjectFit::Cover).into_any_element()));
        let square = div().flex_none().size(px(36.)).rounded(px(6.)).overflow_hidden().bg(theme::field());
        let square = if let Some(image) = image { square.child(image) } else { square.flex().items_center().justify_center().child(icon(ic::IMAGE, 16., theme::text_faint())) };
        Some(square.into_any_element())
    }

    fn saved_more_row(&self, id: &'static str, label: &'static str, cx: &mut gpui::Context<Self>) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .map(widgets::tab_button)
            .cursor_pointer()
            .text_size(px(13.))
            .text_color(theme::accent())
            .py(px(6.))
            .child(label)
            .on_click(cx.listener(|this, _, _, cx| this.saved_more(cx)))
    }
}
