//! Drawing stories: the strip, the rings around pictures, the viewer, the
//! new-story dialog and the stories row of a profile.

use std::{path::PathBuf, time::Instant};

use crate::theme::px;
use gpui::{
    AnyElement, Background, Context, Div, ElementId, Focusable, FontWeight, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseUpEvent, ObjectFit, SharedString, Stateful, Window, deferred, div, img, linear_color_stop, linear_gradient,
    prelude::*, relative,
};

use super::{Check, Hotline, Media, Posting, Sheet, model, model::StoryList};
use crate::{
    store::ListKey,
    theme, util,
    ui::{motion, widgets::*},
};

/// Size of a picture in the strip.
const STRIP_AVATAR: f32 = 54.;
/// Tallest the story card gets.
const CARD_MAX_H: f32 = 860.;

fn story_gradient() -> Background {
    linear_gradient(45., linear_color_stop(theme::hex(0x2fd0ff), 0.), linear_color_stop(theme::hex(0x3b6bff), 1.))
}

/// A picture with the story ring around it: bright for unseen stories, dim
/// once all are seen. The ring is drawn outside the picture's box, so the
/// layout around it doesn't move.
fn ringed(picture: Div, size: f32, unread: Option<bool>) -> Div {
    let width = (size * 0.045).clamp(2., 3.);
    let gap = (size * 0.045).clamp(2., 3.5);
    let wrap = div().relative().flex_none().size(px(size));
    let Some(unread) = unread else { return wrap.child(picture) };
    let outer = gap + width;
    wrap.child(
        div()
            .absolute()
            .top(px(-outer))
            .left(px(-outer))
            .size(px(size + 2. * outer))
            .rounded_full()
            .map(|ring| if unread { ring.bg(story_gradient()) } else { ring.bg(theme::hexa(0xffffff, 0.24)) }),
    )
    .child(div().absolute().top(px(-gap)).left(px(-gap)).size(px(size + 2. * gap)).rounded_full().bg(theme::surface()))
    .child(picture)
}

/// A round control drawn over a story.
fn glass_button(id: impl Into<ElementId>, size: f32) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .occlude()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(theme::hexa(0x000000, 0.28))
        .hover(|s| s.bg(theme::hexa(0xffffff, 0.16)))
        .active(|s| s.bg(theme::hexa(0xffffff, 0.24)).opacity(0.85))
}

fn sheet_row(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .w_full()
        .min_h(px(44.))
        .px(px(14.))
        .py(px(6.))
        .gap(px(12.))
        .flex()
        .items_center()
        .rounded(px(theme::RADIUS_MENU_ITEM))
        .cursor_pointer()
        .hover(|s| s.bg(theme::hexa(0xffffff, 0.06)))
        .active(|s| s.bg(theme::hexa(0xffffff, 0.1)))
}

fn choice(id: impl Into<ElementId>, label: impl Into<SharedString>, on: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .h(px(32.))
        .px(px(13.))
        .flex()
        .items_center()
        .rounded_full()
        .text_size(px(13.))
        .cursor_pointer()
        .map(|c| {
            if on {
                c.bg(theme::accent()).text_color(gpui::white()).font_weight(FontWeight::SEMIBOLD)
            } else {
                c.bg(theme::field()).text_color(theme::text_dim()).hover(|s| s.bg(theme::raised()).text_color(theme::text()))
            }
        })
        .active(|s| s.opacity(0.8))
        .child(label.into())
}

impl Hotline {
    // -- strip ----------------------------------------------------------------

    /// The row of stories above the chat list (All Chats and Archive).
    pub(in crate::ui) fn render_story_strip(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.results.is_some() {
            return None;
        }
        let list = match self.list_key {
            ListKey::Main => StoryList::Main,
            ListKey::Archive => StoryList::Archive,
            ListKey::Folder(_) => return None,
        };
        if list == StoryList::Archive {
            self.load_active_stories(list, cx);
        }
        let me = self.store.me;
        let posters: Vec<i64> = self.stories.strip(list, me).iter().copied().take(60).collect();
        let mine = list == StoryList::Main;
        if posters.is_empty() && !mine {
            return None;
        }

        let mut items: Vec<AnyElement> = Vec::new();
        if mine {
            let user = self.store.users.get(&me);
            let picture = avatar(&self.store, user.and_then(|u| u.photo), user.map(|u| u.accent).unwrap_or(0), user.map(|u| u.name.as_ref()).unwrap_or(""), STRIP_AVATAR);
            let has = self.stories.ring(me).is_some();
            let posting = self.stories.posting.as_ref();
            let label: SharedString = match posting {
                Some(Posting::Uploading { progress, .. }) => format!("Posting {}%", (progress * 100.).round() as i32).into(),
                Some(Posting::Failed(_)) => "Not posted".into(),
                None => "My Story".into(),
            };
            let failed = matches!(posting, Some(Posting::Failed(_)));
            let uploading = matches!(posting, Some(Posting::Uploading { .. }));
            // A small "+" posts another story; the picture opens the ones up.
            let plus = div()
                .id("story-add")
                .map(crate::ui::widgets::tab_button)
                .absolute()
                .right(px(-3.))
                .bottom(px(-3.))
                .size(px(22.))
                .rounded_full()
                .bg(if failed { theme::danger() } else { theme::accent() })
                .border_2()
                .border_color(theme::surface())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .child(icon(if failed { ic::ALERT } else { ic::PLUS }, 12., gpui::white()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(Posting::Failed(why)) = this.stories.posting.take() {
                        this.show_notice(why, cx);
                    }
                    this.pick_story_file(cx);
                }));
            let picture = ringed(picture, STRIP_AVATAR, has.then_some(false)).child(plus);
            let picture = if uploading { motion::pulse(picture, "story-posting") } else { picture.into_any_element() };
            items.push(
                strip_item("story-mine", picture, label, true)
                    .on_click(cx.listener(move |this, _, window, cx| this.open_my_story(list, window, cx)))
                    .into_any_element(),
            );
        }
        for (ix, chat_id) in posters.into_iter().enumerate() {
            let Some(chat) = self.store.chats.get(&chat_id) else { continue };
            let unread = self.stories.ring(chat_id);
            let picture = avatar(&self.store, chat.photo, chat.accent, &chat.title, STRIP_AVATAR);
            let name: SharedString = chat
                .user_id()
                .and_then(|id| self.store.users.get(&id))
                .map(|u| u.first_name.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| chat.title.clone());
            items.push(
                strip_item(("story-poster", ix), ringed(picture, STRIP_AVATAR, unread).into_any_element(), name, unread == Some(true))
                    .on_click(cx.listener(move |this, _, window, cx| this.open_strip_stories(list, chat_id, window, cx)))
                    .into_any_element(),
            );
        }

        Some(
            div()
                .id("story-strip")
                .flex_none()
                .w_full()
                .h(px(96.))
                .px(px(10.))
                .pt(px(2.))
                .flex()
                .gap(px(2.))
                .overflow_x_scroll()
                .children(items)
                .into_any_element(),
        )
    }

    /// The story ring around a chat's picture (header, profile); clicking the
    /// picture then plays the stories.
    pub(in crate::ui) fn story_ring(&self, chat_id: i64, picture: Div, size: f32, cx: &mut Context<Self>) -> Div {
        let Some(unread) = self.stories.ring(chat_id).filter(|_| chat_id != self.store.me) else { return picture };
        ringed(picture, size, Some(unread)).cursor_pointer().on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                cx.stop_propagation();
                this.open_chat_stories(chat_id, window, cx);
            }),
        )
    }

    // -- viewer and dialog ------------------------------------------------------

    pub(in crate::ui) fn render_stories(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.stories.composer.is_some() {
            return self.render_story_composer(window, cx);
        }
        self.stories.viewer.as_ref()?;
        let typing = self.stories.reply.focus_handle(cx).is_focused(window);
        if let Some(viewer) = self.stories.viewer.as_mut() {
            viewer.typing = typing;
        }
        let viewport = window.viewport_size();
        let (vw, vh) = (f32::from(viewport.width) / crate::theme::scale(), f32::from(viewport.height) / crate::theme::scale());
        let card_h = (vh - 48.).clamp(320., CARD_MAX_H);
        let card_w = (card_h * 9. / 16.).min(vw - 140.).max(220.);
        let card_left = (vw - card_w) / 2.;

        let viewer = self.stories.viewer.as_ref()?;
        let lengths = viewer.lengths();
        let has_previous = model::previous(&lengths, &viewer.starts, viewer.at).is_some();
        let has_next = model::next(&lengths, &viewer.starts, viewer.at).is_some();
        let card = self.render_story_card(card_w, card_h, card_left, cx);

        let side = |id: &'static str, glyph: &'static str, enabled: bool| {
            glass_button(id, 44.)
                .bg(theme::hexa(0xffffff, 0.08))
                .when(!enabled, |b| b.opacity(0.3))
                .child(icon(glyph, 22., gpui::white()))
        };
        let row = div()
            .flex()
            .items_center()
            .gap(px(22.))
            .child(side("story-prev", ic::CHEVRON_LEFT, has_previous).on_click(cx.listener(|this, _, _, cx| {
                this.step_story(false, cx);
            })))
            .child(card)
            .child(side("story-next", ic::CHEVRON_RIGHT, has_next).on_click(cx.listener(|this, _, _, cx| {
                this.step_story(true, cx);
            })));

        let root = div()
            .id("story-viewer")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::hexa(0x000000, 0.94))
            .flex()
            .items_center()
            .justify_center()
            .track_focus(&self.stories.focus)
            .tab_group()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if !this.stories.focus.is_focused(window) { return; }
                let Some(viewer) = this.stories.viewer.as_mut() else { return };
                if viewer.typing || matches!(viewer.sheet, Some(Sheet::Share { .. })) || event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "left" => this.step_story(false, cx),
                    "right" => this.step_story(true, cx),
                    "space" => {
                        viewer.paused = !viewer.paused;
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_click(cx.listener(|this, _, _, cx| this.close_viewer(cx)))
            .child(row)
            .child(
                glass_button("story-close", 40.)
                    .absolute()
                    .top(px(18.))
                    .right(px(18.))
                    .bg(theme::hexa(0xffffff, 0.08))
                    .child(icon(ic::CLOSE, 20., gpui::white()))
                    .on_click(cx.listener(|this, _, _, cx| this.close_viewer(cx))),
            );
        let root = motion::fade(root, ("story-viewer-in", self.stories.open_seq), motion::MEDIUM);
        Some(deferred(root).with_priority(2).into_any_element())
    }

    fn render_story_card(&self, card_w: f32, card_h: f32, card_left: f32, cx: &mut Context<Self>) -> AnyElement {
        let Some(viewer) = self.stories.viewer.as_ref() else { return div().into_any_element() };
        let Some(key) = viewer.key() else { return div().into_any_element() };
        let story = self.stories.stories.get(&key);
        let store = &self.store;
        let own = key.0 == store.me;
        let chat = store.chats.get(&key.0);

        // The picture: the video's frame, else the photo, else a blurred stand-in.
        let cover = |image: gpui::Img| image.absolute().top_0().left_0().size_full().object_fit(ObjectFit::Cover);
        let playing = viewer.playing.as_ref().filter(|p| p.key == key).and_then(|p| p.image.clone());
        let picture: Option<AnyElement> = match (playing, story.map(|s| &s.media)) {
            (Some(frame), _) => Some(cover(img(frame)).into_any_element()),
            (None, Some(Media::Photo(Some(photo)))) => match store.file_path(photo.file) {
                Some(path) => Some(cover(img(PathBuf::from(path.as_ref()))).into_any_element()),
                None => photo.mini.clone().map(|mini| cover(img(mini)).into_any_element()),
            },
            (None, Some(Media::Video { thumb: Some(thumb), .. })) => match store.file_path(thumb.file) {
                Some(path) => Some(cover(img(PathBuf::from(path.as_ref()))).into_any_element()),
                None => thumb.mini.clone().map(|mini| cover(img(mini)).into_any_element()),
            },
            _ => None,
        };
        let loading = match story {
            None => !self.stories.failed.contains(&key),
            Some(story) => match &story.media {
                Media::Photo(Some(photo)) => store.file_path_if_ready(photo.file).is_none(),
                Media::Video { .. } => viewer.playing.as_ref().is_none_or(|p| p.key != key || p.image.is_none()),
                _ => false,
            },
        };
        let unsupported = story.is_some_and(|s| matches!(s.media, Media::Unsupported));

        // Press and hold pauses; a quick tap moves left or right.
        let media = div()
            .id("story-media")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::hex(0x111113))
            .children(picture)
            .when(loading, |m| {
                m.child(
                    div().absolute().top_0().left_0().size_full().flex().items_center().justify_center().child(motion::pulse(
                        div().size(px(44.)).rounded_full().border_2().border_color(theme::hexa(0xffffff, 0.6)),
                        "story-loading",
                    )),
                )
            })
            .when(unsupported, |m| {
                m.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .px(px(32.))
                        .text_center()
                        .text_color(theme::text_dim())
                        .child("This story can't be shown here yet. Open it on your phone."),
                )
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    if let Some(viewer) = this.stories.viewer.as_mut() {
                        viewer.held = true;
                        viewer.pressed = Some(Instant::now());
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                    let Some(viewer) = this.stories.viewer.as_mut() else { return };
                    viewer.held = false;
                    let tap = viewer.pressed.take().is_some_and(|at| at.elapsed() < model::TAP);
                    if viewer.sheet.take().is_some() || viewer.caption_open {
                        viewer.caption_open = false;
                        window.focus(&this.stories.focus, cx);
                    } else if viewer.typing {
                        window.focus(&this.stories.focus, cx);
                    } else if tap {
                        let x = f32::from(event.position.x) / crate::theme::scale() - card_left;
                        this.step_story(x > card_w / 3., cx);
                    }
                    cx.notify();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if let Some(viewer) = this.stories.viewer.as_mut() {
                        viewer.held = false;
                        viewer.pressed = None;
                        cx.notify();
                    }
                }),
            );

        // Progress bars, one per story of this poster.
        let count = viewer.queue.get(viewer.at.poster).map(|p| p.ids.len()).unwrap_or(0);
        let bars = div().w_full().flex().gap(px(3.)).children((0..count).map(|ix| {
            let fill = model::segment_fill(ix, viewer.at.story, viewer.progress);
            div()
                .flex_1()
                .h(px(2.5))
                .rounded_full()
                .bg(theme::hexa(0xffffff, 0.3))
                .overflow_hidden()
                .child(div().h_full().w(relative(fill)).rounded_full().bg(gpui::white()))
        }));

        let name: SharedString = if own {
            "My Story".into()
        } else {
            chat.map(|c| c.title.clone()).unwrap_or_default()
        };
        let when: SharedString = match story {
            Some(s) if s.facts.being_posted => "posting…".into(),
            Some(s) => model::ago(s.facts.date, util::now()).into(),
            None => "".into(),
        };
        let picture = match chat {
            Some(chat) => avatar(store, chat.photo, chat.accent, &chat.title, 34.),
            None => div().size(px(34.)),
        };
        let privacy = story.filter(|_| own).map(|s| s.facts.privacy).filter(|p| *p != model::Privacy::Everyone);
        let paused = viewer.paused || viewer.held;
        let header = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).text_size(px(14.)).line_height(px(18.)).child(name))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(theme::hexa(0xffffff, 0.7))
                            .child(when)
                            .children(privacy.map(|p| SharedString::from(format!("· {}", p.label())))),
                    ),
            )
            .when(paused, |h| h.child(icon(ic::PAUSE, 16., theme::hexa(0xffffff, 0.85))))
            .child(glass_button("story-more", 32.).child(icon(ic::MORE, 18., gpui::white())).on_click(cx.listener(
                |this, _, window, cx| {
                    let open = this.stories.viewer.as_ref().is_some_and(|v| matches!(v.sheet, Some(Sheet::More)));
                    if open {
                        this.close_story_sheet(window, cx);
                    } else {
                        this.open_story_sheet(Sheet::More, window, cx);
                    }
                },
            )));

        let top = div()
            .absolute()
            .top_0()
            .left_0()
            .w_full()
            .pt(px(10.))
            .pb(px(40.))
            .px(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(linear_gradient(180., linear_color_stop(theme::hexa(0x000000, 0.55), 0.), linear_color_stop(theme::hexa(0x000000, 0.), 1.)))
            .child(bars)
            .child(header);

        let bottom = story.map(|story| self.render_story_bottom(story, own, cx));
        let sheet = viewer.sheet.as_ref().map(|sheet| self.render_story_sheet(sheet, key, own, cx));
        let toast = viewer.toast.as_ref().map(|(text, _)| {
            div().absolute().top(px(84.)).left_0().w_full().flex().justify_center().child(
                div()
                    .max_w(px(card_w - 40.))
                    .px(px(14.))
                    .py(px(7.))
                    .rounded(px(theme::RADIUS_TOAST))
                    .bg(theme::hexa(0x000000, 0.7))
                    .text_size(px(13.))
                    .text_center()
                    .child(text.clone()),
            )
        });

        let card = div()
            .id("story-card")
            .w(px(card_w))
            .h(px(card_h))
            .flex_none()
            .relative()
            .rounded(px(theme::RADIUS_PANEL))
            .overflow_hidden()
            .bg(theme::hex(0x111113))
            .text_color(gpui::white())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(media)
            .child(top)
            .children(bottom)
            .children(sheet)
            .children(toast);
        motion::appear(card, ElementId::NamedInteger("story-card-in".into(), viewer.seq), motion::FAST, 0.)
    }

    /// Caption and the actions under a story.
    fn render_story_bottom(&self, story: &super::Story, own: bool, cx: &mut Context<Self>) -> AnyElement {
        let facts = &story.facts;
        let caption_open = self.stories.viewer.as_ref().is_some_and(|v| v.caption_open);
        let caption = (!story.caption.text.is_empty()).then(|| {
            let text = rich_text(ElementId::NamedInteger("story-caption".into(), facts.id as u64), &story.caption, true);
            div()
                .id("story-caption-box")
                .occlude()
                .w_full()
                .text_size(px(14.))
                .line_height(px(19.))
                .cursor_pointer()
                .map(|c| if caption_open { c.max_h(px(320.)).overflow_y_scroll() } else { c.max_h(px(38.)).overflow_hidden() })
                .child(text)
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(viewer) = this.stories.viewer.as_mut() {
                        viewer.caption_open = !viewer.caption_open;
                        cx.notify();
                    }
                }))
        });

        let mut actions = div().w_full().flex().items_center().gap(px(8.));
        if own {
            if facts.can_see_viewers || facts.views > 0 {
                let views = facts.views;
                // Once the viewer list has expired only the count is left.
                let clickable = facts.can_see_viewers;
                actions = actions.child(
                    div()
                        .id("story-views")
                        .occlude()
                        .h(px(36.))
                        .px(px(12.))
                        .gap(px(6.))
                        .flex()
                        .items_center()
                        .rounded_full()
                        .bg(theme::hexa(0x000000, 0.35))
                        .when(clickable, |b| b.cursor_pointer().hover(|s| s.bg(theme::hexa(0xffffff, 0.14))))
                        .child(icon(ic::EYE, 16., gpui::white()))
                        .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(SharedString::from(match views {
                            1 => "1 view".to_string(),
                            n => format!("{} views", util::compact_count(n)),
                        })))
                        .when(facts.reactions > 0, |b| {
                            b.child(div().text_size(px(13.)).child(SharedString::from(format!("· ❤️ {}", util::compact_count(facts.reactions)))))
                        })
                        .when(clickable, |b| {
                            b.on_click(cx.listener(|this, _, window, cx| {
                                this.open_story_sheet(Sheet::Viewers { loading: true, total: 0, list: Vec::new(), error: None }, window, cx)
                            }))
                        }),
                );
            }
            actions = actions.child(div().flex_1());
            if facts.can_delete {
                actions = actions.child(glass_button("story-delete", 36.).child(icon(ic::TRASH, 17., gpui::white())).on_click(cx.listener(
                    |this, _, window, cx| this.open_story_sheet(Sheet::ConfirmDelete, window, cx),
                )));
            }
        } else if facts.can_reply {
            actions = actions.child(
                div()
                    .id("story-reply")
                    .occlude()
                    .flex_1()
                    .min_w_0()
                    .h(px(38.))
                    .px(px(14.))
                    .flex()
                    .items_center()
                    .rounded_full()
                    .border_1()
                    .border_color(theme::hexa(0xffffff, 0.3))
                    .bg(theme::hexa(0x000000, 0.3))
                    .text_size(px(13.5))
                    .child(div().flex_1().min_w_0().child(self.stories.reply.clone())),
            );
        } else {
            actions = actions.child(div().flex_1());
        }
        if facts.can_forward {
            actions = actions.child(glass_button("story-share", 36.).child(icon(ic::FORWARD, 17., gpui::white())).on_click(cx.listener(
                |this, _, window, cx| this.open_story_sheet(Sheet::Share { query: String::new(), forum: None }, window, cx),
            )));
        }
        if !own {
            let chosen = facts.chosen.clone();
            let heart: SharedString = chosen.clone().unwrap_or_else(|| "🤍".into()).into();
            actions = actions
                .child(
                    glass_button("story-like", 36.)
                        .text_size(px(17.))
                        .child(heart)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let emoji = chosen.clone().unwrap_or_else(|| model::HEART.to_string());
                            this.react_to_story(&emoji, cx);
                        })),
                )
                .child(glass_button("story-react", 36.).child(icon(ic::PLUS, 17., gpui::white())).on_click(cx.listener(
                    |this, _, window, cx| this.open_story_sheet(Sheet::Reactions, window, cx),
                )));
        }

        div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .px(px(12.))
            .pt(px(48.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .bg(linear_gradient(
                0.,
                linear_color_stop(theme::hexa(0x000000, if caption_open { 0.85 } else { 0.6 }), 0.),
                linear_color_stop(theme::hexa(0x000000, 0.), 1.),
            ))
            .children(caption)
            .child(actions)
            .into_any_element()
    }

    fn render_story_sheet(&self, sheet: &Sheet, key: (i64, i32), own: bool, cx: &mut Context<Self>) -> AnyElement {
        let store = &self.store;
        let story = self.stories.stories.get(&key);
        let title = |text: &'static str| {
            div().px(px(14.)).pb(px(6.)).text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(theme::text_faint()).child(text)
        };
        let body: AnyElement = match sheet {
            Sheet::Reactions => {
                let reactions: Vec<String> = if self.stories.reactions.is_empty() {
                    model::FALLBACK_REACTIONS.iter().map(|s| s.to_string()).collect()
                } else {
                    self.stories.reactions.iter().take(32).cloned().collect()
                };
                let chosen = story.and_then(|s| s.facts.chosen.clone());
                div()
                    .flex()
                    .flex_col()
                    .child(title("REACT"))
                    .child(div().px(px(8.)).flex().flex_wrap().gap(px(4.)).children(reactions.into_iter().enumerate().map(|(ix, emoji)| {
                        let on = chosen.as_deref() == Some(emoji.as_str());
                        div()
                            .id(("story-reaction", ix))
                            .map(crate::ui::widgets::tab_button)
                            .size(px(42.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(12.))
                            .text_size(px(24.))
                            .cursor_pointer()
                            .when(on, |b| b.bg(theme::accent_soft()))
                            .hover(|s| s.bg(theme::hexa(0xffffff, 0.08)))
                            .active(|s| s.opacity(0.7))
                            .child(SharedString::from(emoji.clone()))
                            .on_click(cx.listener(move |this, _, _, cx| this.react_to_story(&emoji, cx)))
                    })))
                    .into_any_element()
            }
            Sheet::Share { query, forum } => {
                let me = store.me;
                let rows: Vec<AnyElement> = match *forum {
                    // A forum was picked: which topic, General first.
                    Some(forum) => {
                        let back = sheet_row("story-share-back")
                            .text_color(theme::text_dim())
                            .child(icon(ic::CHEVRON_LEFT, 16., theme::text_dim()))
                            .child(div().flex_1().min_w_0().truncate().child(
                                store.chats.get(&forum).map(|c| c.title.clone()).unwrap_or_default(),
                            ))
                            .on_click(cx.listener(|this, _, _, cx| this.share_story_back(cx)))
                            .into_any_element();
                        let topics = self.topics_pick_view(forum, query);
                        let loading = topics.len() <= 1 && self.topics_pick_loading(forum);
                        std::iter::once(back)
                            .chain(topics.into_iter().enumerate().map(|(ix, topic)| {
                                sheet_row(("story-share-topic", ix))
                                    .child(div().text_color(theme::text_faint()).child("#"))
                                    .child(div().flex_1().min_w_0().truncate().child(self.topic_name(forum, topic)))
                                    .on_click(cx.listener(move |this, _, _, cx| this.share_story_send(forum, Some(topic), cx)))
                                    .into_any_element()
                            }))
                            .chain(self.topics_pick_more(forum).then(|| {
                                sheet_row("story-share-more-topics")
                                    .child("Load more topics")
                                    .on_click(cx.listener(move |this, _, _, cx| this.topics_load_more(forum, cx)))
                                    .into_any_element()
                            }))
                            .chain(loading.then(|| {
                                div().px(px(14.)).py(px(6.)).text_size(px(13.)).text_color(theme::text_faint()).child("Loading topics…").into_any_element()
                            }))
                            .collect()
                    }
                    None => self
                        .share_targets_view(query)
                        .into_iter()
                        .enumerate()
                        .filter_map(|(ix, chat_id)| {
                            let chat = store.chats.get(&chat_id)?;
                            let saved = chat_id == me;
                            let picture = if saved { saved_avatar(32.) } else { avatar(store, chat.photo, chat.accent, &chat.title, 32.) };
                            let name: SharedString = if saved { "Saved Messages".into() } else { chat.title.clone() };
                            Some(
                                sheet_row(("story-share-to", ix))
                                    .child(picture)
                                    .child(div().flex_1().min_w_0().truncate().child(name))
                                    .on_click(cx.listener(move |this, _, _, cx| this.share_story_to(chat_id, cx)))
                                    .into_any_element(),
                            )
                        })
                        .collect(),
                };
                div()
                    .flex()
                    .flex_col()
                    .child(title(if forum.is_some() { "SEND TO TOPIC" } else { "SEND TO" }))
                    .child(
                        div()
                            .mx(px(10.))
                            .mb(px(6.))
                            .h(px(34.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded_full()
                            .bg(theme::field())
                            .child(icon(ic::SEARCH, 14., theme::text_faint()))
                            .child(div().flex_1().min_w_0().child(self.stories.share_search.clone())),
                    )
                    .child(div().id("story-share-list").max_h(px(260.)).overflow_y_scroll().px(px(4.)).children(rows))
                    .into_any_element()
            }
            Sheet::Viewers { loading, total, list, error } => {
                let heading: SharedString = match total {
                    0 if *loading => "Loading viewers…".into(),
                    0 => "No views yet".into(),
                    1 => "1 view".into(),
                    n => format!("{} views", util::compact_count(*n)).into(),
                };
                let rows = list.iter().enumerate().filter_map(|(ix, viewer)| {
                    let user = store.users.get(&viewer.user_id)?;
                    Some(
                        sheet_row(("story-viewer-row", ix))
                            .cursor_default()
                            .child(avatar(store, user.photo, user.accent, &user.name, 32.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().truncate().child(user.name.clone()))
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme::text_dim())
                                            .child(SharedString::from(model::ago(viewer.date, util::now()))),
                                    ),
                            )
                            .children(viewer.reaction.clone().map(|r| div().text_size(px(18.)).child(SharedString::from(r)))),
                    )
                });
                div()
                    .flex()
                    .flex_col()
                    .child(div().px(px(14.)).pb(px(6.)).font_weight(FontWeight::SEMIBOLD).child(heading))
                    .children(error.clone().map(|e| div().px(px(14.)).pb(px(6.)).text_size(px(13.)).text_color(theme::danger()).child(e)))
                    .child(div().id("story-viewers-list").max_h(px(300.)).overflow_y_scroll().px(px(4.)).children(rows))
                    .into_any_element()
            }
            Sheet::More => {
                let mut rows: Vec<AnyElement> = Vec::new();
                let item = |id: &'static str, glyph: &'static str, label: SharedString, danger: bool| {
                    let color = if danger { theme::danger() } else { theme::text() };
                    sheet_row(id).text_color(color).child(icon(glyph, 17., color)).child(div().flex_1().child(label))
                };
                if own {
                    if story.is_some_and(|s| s.facts.can_pin) {
                        let pinned = story.is_some_and(|s| s.facts.pinned);
                        let label = if pinned { "Remove from profile" } else { "Keep on profile" };
                        rows.push(
                            item("story-pin", ic::PIN, label.into(), false)
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_story_pinned(cx)))
                                .into_any_element(),
                        );
                    }
                    rows.push(
                        item("story-new", ic::PLUS, "Add a story".into(), false)
                            .on_click(cx.listener(|this, _, _, cx| this.pick_story_file(cx)))
                            .into_any_element(),
                    );
                } else if self.stories.actives.get(&key.0).is_some_and(model::Active::can_toggle_hidden) {
                    let hidden = self.stories.actives.get(&key.0).is_some_and(|a| a.list == Some(StoryList::Archive));
                    let first = store.chats.get(&key.0).map(|c| c.title.to_string()).unwrap_or_default();
                    let label = if hidden { format!("Show stories from {first}") } else { format!("Hide stories from {first}") };
                    let chat_id = key.0;
                    rows.push(
                        item("story-hide", ic::ARCHIVE, label.into(), false)
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_stories_hidden(chat_id, cx)))
                            .into_any_element(),
                    );
                }
                if self.poster_username(key.0).is_some() {
                    rows.push(
                        item("story-link", ic::LINK, "Copy link".into(), false)
                            .on_click(cx.listener(|this, _, _, cx| this.copy_story_link(cx)))
                            .into_any_element(),
                    );
                }
                if own && story.is_some_and(|s| s.facts.can_delete) {
                    rows.push(
                        item("story-delete-row", ic::TRASH, "Delete story".into(), true)
                            .on_click(cx.listener(|this, _, window, cx| this.open_story_sheet(Sheet::ConfirmDelete, window, cx)))
                            .into_any_element(),
                    );
                }
                div().flex().flex_col().px(px(4.)).children(rows).into_any_element()
            }
            Sheet::ConfirmDelete => div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .px(px(14.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Delete this story?"))
                .child(div().text_size(px(13.)).text_color(theme::text_dim()).child("It is removed for everyone. This can't be undone."))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .id("story-delete-cancel")
                                .map(crate::ui::widgets::tab_button)
                                .flex_1()
                                .h(px(38.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(theme::field())
                                .cursor_pointer()
                                .hover(|s| s.bg(theme::raised()))
                                .child("Cancel")
                                .on_click(cx.listener(|this, _, window, cx| this.close_story_sheet(window, cx))),
                        )
                        .child(
                            div()
                                .id("story-delete-confirm")
                                .map(crate::ui::widgets::tab_button)
                                .flex_1()
                                .h(px(38.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(theme::danger())
                                .text_color(gpui::white())
                                .font_weight(FontWeight::SEMIBOLD)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .active(|s| s.opacity(0.75))
                                .child("Delete")
                                .on_click(cx.listener(|this, _, _, cx| this.delete_story(cx))),
                        ),
                )
                .into_any_element(),
        };
        let panel = div()
            .id("story-sheet")
            .occlude()
            .w_full()
            .pt(px(14.))
            .pb(px(12.))
            .rounded_t(px(theme::RADIUS_PANEL))
            .bg(theme::hexa(0x16161a, 0.97))
            .border_t_1()
            .border_color(theme::edge())
            .text_color(theme::text())
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(body);
        // Positioned by a wrapper: the rise moves the panel itself.
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .w_full()
            .child(motion::appear(panel, "story-sheet-in", motion::FAST, 16.))
            .into_any_element()
    }

    /// Chats offered in the share sheet for a search.
    pub(super) fn share_targets_view(&self, query: &str) -> Vec<i64> {
        let store = &self.store;
        let me = store.me;
        let mut ids: Vec<(i64, i64)> = store
            .chats
            .values()
            .filter(|c| c.id != me)
            .map(|c| (c.last.as_ref().map(|m| m.date).unwrap_or(0), c.id))
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        std::iter::once(me)
            .chain(ids.into_iter().map(|(_, id)| id))
            .filter(|id| {
                let Some(chat) = store.chats.get(id) else { return false };
                let title = if *id == me { "saved messages".to_string() } else { chat.title.to_lowercase() };
                let writable = match chat.kind {
                    // A story can't be sent into a secret chat.
                    crate::store::ChatKind::Secret { .. } => false,
                    crate::store::ChatKind::Private { .. } => true,
                    crate::store::ChatKind::Channel { id } => store.can_post.get(&id).copied().unwrap_or(false),
                    _ => chat.permissions.send,
                };
                writable && (query.is_empty() || title.contains(query))
            })
            .take(40)
            .collect()
    }

    fn render_story_composer(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let composer = self.stories.composer.as_ref()?;
        let name: SharedString = composer.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default().into();
        let preview = div().w_full().h(px(240.)).flex_none().relative().rounded(px(14.)).overflow_hidden().bg(theme::field()).map(|p| {
            if composer.video {
                let length = composer.probe.as_ref().and_then(|v| v.duration()).map(|d| util::duration(d.round() as i32));
                p.flex().flex_col().items_center().justify_center().gap(px(8.)).child(icon(ic::VIDEO, 34., theme::text_dim())).child(
                    div()
                        .max_w_full()
                        .px(px(16.))
                        .truncate()
                        .text_size(px(13.))
                        .text_color(theme::text_dim())
                        .child(match length {
                            Some(length) => SharedString::from(format!("{name} · {length}")),
                            None => name.clone(),
                        }),
                )
            } else {
                p.child(img(composer.path.clone()).size_full().object_fit(ObjectFit::Cover))
            }
        });

        let label = |text: &'static str| div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).text_color(theme::text_faint()).child(text);
        let privacy = div().flex().flex_wrap().gap(px(6.)).children(model::Privacy::OFFERED.into_iter().enumerate().map(|(ix, option)| {
            choice(("story-privacy", ix), option.label(), composer.privacy == option).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(composer) = this.stories.composer.as_mut() {
                    composer.privacy = option;
                    cx.notify();
                }
            }))
        }));
        let periods = div().flex().gap(px(6.)).children(model::PERIODS.into_iter().map(|hours| {
            choice(("story-period", hours as usize), format!("{hours}h"), composer.hours == hours).on_click(cx.listener(move |this, _, _, cx| {
                if let Some(composer) = this.stories.composer.as_mut() {
                    composer.hours = hours;
                    cx.notify();
                }
            }))
        }));
        let on_profile = composer.on_profile;
        let profile_toggle = div()
            .id("story-on-profile")
            .map(crate::ui::widgets::tab_button)
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .child(
                div()
                    .size(px(20.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|b| if on_profile { b.bg(theme::accent()) } else { b.border_1().border_color(theme::text_faint()) })
                    .when(on_profile, |b| b.child(icon(ic::CHECK, 14., gpui::white()))),
            )
            .child(div().text_size(px(13.5)).child("Keep on my profile after it expires"))
            .on_click(cx.listener(|this, _, _, cx| {
                if let Some(composer) = this.stories.composer.as_mut() {
                    composer.on_profile = !composer.on_profile;
                    cx.notify();
                }
            }));

        let status: Option<(SharedString, bool)> = match &composer.check {
            Check::Checking => Some(("Checking whether you can post…".into(), false)),
            Check::Allowed(left) if *left > 0 && *left < 5 => Some((format!("You can post {left} more today.").into(), false)),
            Check::Allowed(_) => None,
            Check::Refused(why) => Some((why.clone().into(), true)),
        };
        let note = (composer.hours != model::DEFAULT_HOURS).then(|| SharedString::from("Durations other than 24 hours need Telegram Premium."));
        let refused = matches!(composer.check, Check::Refused(_));
        let busy = composer.posting;
        let post_label = if composer.preparing {
            "Preparing…"
        } else if busy {
            "Posting…"
        } else {
            "Post Story"
        };
        let post = primary_button("story-post", post_label, busy || refused)
            .when(refused, |b| b.cursor_default())
            .on_click(cx.listener(|this, _, _, cx| this.post_story(cx)));

        let fields = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(preview)
            .child(
                div()
                    .px(px(12.))
                    .py(px(9.))
                    .rounded(px(theme::RADIUS_FIELD))
                    .bg(theme::field())
                    .child(self.stories.caption.clone()),
            )
            .child(div().flex().flex_col().gap(px(7.)).child(label("WHO CAN SEE IT")).child(privacy))
            .child(div().flex().flex_col().gap(px(7.)).child(label("KEEP IT UP FOR")).child(periods).children(
                note.map(|n| div().text_size(px(12.)).text_color(theme::text_faint()).child(n)),
            ))
            .child(profile_toggle)
            .children(status.map(|(text, bad)| {
                div().text_size(px(12.5)).line_height(px(17.)).text_color(if bad { theme::danger() } else { theme::text_dim() }).child(text)
            }))
            .children(composer.error.clone().map(|e| div().text_size(px(12.5)).line_height(px(17.)).text_color(theme::danger()).child(e)));

        let dialog = div()
            .id("story-composer")
            .track_focus(&self.stories.focus).tab_group()
            .occlude()
            .w(px(420.))
            .max_w_full()
            .max_h_full()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::surface())
            .border_1()
            .border_color(theme::edge())
            .shadow_2xl()
            .overflow_hidden()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_size(px(16.)).child("New Story"))
                    .child(icon_button("story-composer-close", ic::CLOSE, 30.).on_click(cx.listener(|this, _, _, cx| this.close_composer(cx)))),
            )
            .child(div().id("story-fields").min_h_0().overflow_y_scroll().flex().flex_col().child(fields))
            .child(post.flex_none());

        let scrim = div()
            .id("story-composer-scrim")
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
            .on_click(cx.listener(|this, _, _, cx| {
                if !this.stories.composer.as_ref().is_some_and(|c| c.posting) {
                    this.close_composer(cx);
                }
            }))
            .child(motion::appear(dialog, ("story-composer-in", composer.seq), motion::MEDIUM, 12.));
        let scrim = motion::fade(scrim, ("story-composer-scrim", composer.seq), motion::MEDIUM);
        Some(deferred(scrim).with_priority(2).into_any_element())
    }

    // -- profiles ---------------------------------------------------------------

    /// The stories a person or channel keeps on their profile, as a row of
    /// covers; none shown while there are none.
    pub(in crate::ui) fn render_profile_stories(&mut self, chat_id: i64, cx: &mut Context<Self>) -> Option<AnyElement> {
        if chat_id == 0 {
            return None;
        }
        self.want_profile_stories(chat_id, cx);
        let ids = self.stories.profiles.get(&chat_id).map(|p| p.ids.clone()).filter(|ids| !ids.is_empty())?;
        let store = &self.store;
        let covers = ids.iter().enumerate().filter_map(|(ix, id)| {
            let story = self.stories.stories.get(&(chat_id, *id))?;
            let picture = match &story.media {
                Media::Photo(Some(p)) => Some(p),
                Media::Video { thumb: Some(t), .. } => Some(t),
                _ => None,
            };
            let image: Option<AnyElement> = picture.and_then(|p| match store.file_path(p.file) {
                Some(path) => Some(img(PathBuf::from(path.as_ref())).size_full().object_fit(ObjectFit::Cover).into_any_element()),
                None => p.mini.clone().map(|mini| img(mini).size_full().object_fit(ObjectFit::Cover).into_any_element()),
            });
            let video = matches!(story.media, Media::Video { .. });
            Some(
                div()
                    .id(("profile-story", ix))
                    .w(px(78.))
                    .h(px(138.))
                    .flex_none()
                    .relative()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .bg(theme::raised())
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .active(|s| s.opacity(0.7))
                    .children(image)
                    .when(video, |c| {
                        c.child(div().absolute().top(px(6.)).right(px(6.)).child(icon(ic::PLAY, 14., gpui::white())))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.open_profile_story(chat_id, ix, window, cx))),
            )
        });
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px(px(16.))
                        .pb(px(7.))
                        .text_size(px(11.5))
                        .line_height(px(15.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_faint())
                        .child("STORIES"),
                )
                .child(
                    div()
                        .id(("profile-stories", chat_id as u64))
                        .w_full()
                        .flex()
                        .gap(px(6.))
                        .overflow_x_scroll()
                        .children(covers),
                )
                .into_any_element(),
        )
    }
}

/// One entry of the strip: the picture on top, the name below.
fn strip_item(id: impl Into<ElementId>, picture: AnyElement, label: SharedString, bright: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .w(px(70.))
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(7.))
        .pt(px(4.))
        .rounded(px(theme::RADIUS_ROW))
        .cursor_pointer()
        .hover(|s| s.bg(theme::hover()))
        .active(|s| s.bg(theme::row_active()))
        // The name goes under the picture, so it is added after it.
        .child(div().pt(px(4.)).child(picture))
        .child(
            div()
                .w_full()
                .px(px(3.))
                .truncate()
                .text_center()
                .text_size(px(11.5))
                .line_height(px(14.))
                .text_color(if bright { theme::text() } else { theme::text_dim() })
                .child(label),
        )
}
