//! Small shared building blocks: icons, avatars, buttons, rich text.

use std::{ops::Range, path::PathBuf};

use crate::theme::px;
use gpui::{
    AnyElement, AnyView, App, Context, Div, ElementId, FontStyle, FontWeight, HighlightStyle, Hsla,
    InteractiveText, Rgba, SharedString, Stateful, StrikethroughStyle, StyledText, Svg,
    UnderlineStyle, Window, div, img, prelude::*, svg,
};

use crate::{
    store::{Entity, RichText, Store},
    theme, util,
};

#[allow(dead_code)]
pub mod ic {
    pub const SEARCH: &str = "icons/search.svg";
    pub const SEND: &str = "icons/send.svg";
    pub const ATTACH: &str = "icons/attach.svg";
    pub const CHECK: &str = "icons/check.svg";
    pub const CHECKS: &str = "icons/checks.svg";
    pub const CLOCK: &str = "icons/clock.svg";
    pub const ALERT: &str = "icons/alert.svg";
    pub const PIN: &str = "icons/pin.svg";
    pub const PIN_LIST: &str = "icons/pin-list.svg";
    pub const MUTE: &str = "icons/mute.svg";
    pub const PLAY: &str = "icons/play.svg";
    pub const FILE: &str = "icons/file.svg";
    pub const DOWNLOAD: &str = "icons/download.svg";
    pub const QUOTE: &str = "icons/quote.svg";
    pub const REPLY: &str = "icons/reply.svg";
    pub const CLOSE: &str = "icons/close.svg";
    pub const EDIT: &str = "icons/edit.svg";
    pub const COPY: &str = "icons/copy.svg";
    pub const TRASH: &str = "icons/trash.svg";
    pub const PHONE: &str = "icons/phone.svg";
    pub const MIC: &str = "icons/mic.svg";
    pub const MUSIC: &str = "icons/music.svg";
    pub const LOCATION: &str = "icons/location.svg";
    pub const USER: &str = "icons/user.svg";
    pub const CHEVRON_DOWN: &str = "icons/chevron-down.svg";
    pub const ARCHIVE: &str = "icons/archive.svg";
    pub const EYE: &str = "icons/eye.svg";
    pub const FORWARD: &str = "icons/forward.svg";
    pub const MEGAPHONE: &str = "icons/megaphone.svg";
    pub const GROUP: &str = "icons/group.svg";
    pub const BOT: &str = "icons/bot.svg";
    pub const LOCK: &str = "icons/lock.svg";
    pub const BOLT: &str = "icons/bolt.svg";
    pub const UNREAD: &str = "icons/unread.svg";
    pub const STAR: &str = "icons/star.svg";
    pub const VERIFIED: &str = "icons/verified.svg";
    pub const VERIFIED_CHECK: &str = "icons/verified-check.svg";
    pub const TEXT: &str = "icons/text.svg";
    pub const CHATS: &str = "icons/chats.svg";
    pub const FOLDER: &str = "icons/folder.svg";
    pub const SETTINGS: &str = "icons/settings.svg";
    pub const CHEVRON_RIGHT: &str = "icons/chevron-right.svg";
    pub const BELL: &str = "icons/bell.svg";
    pub const DEVICES: &str = "icons/devices.svg";
    pub const STORAGE: &str = "icons/storage.svg";
    pub const GEAR: &str = "icons/gear.svg";
    pub const LOGOUT: &str = "icons/logout.svg";
    pub const REFRESH: &str = "icons/refresh.svg";
    pub const VIDEO: &str = "icons/video.svg";
    pub const VIDEO_OFF: &str = "icons/video-off.svg";
    pub const MIC_OFF: &str = "icons/mic-off.svg";
    pub const HANGUP: &str = "icons/hangup.svg";
    pub const CHEVRON_LEFT: &str = "icons/chevron-left.svg";
    pub const SHIELD: &str = "icons/shield.svg";
    pub const CAMERA: &str = "icons/camera.svg";
    pub const PLUS: &str = "icons/plus.svg";
    pub const MINUS: &str = "icons/minus.svg";
    pub const MORE: &str = "icons/more.svg";
    pub const LINK: &str = "icons/link.svg";
    pub const INFO: &str = "icons/info.svg";
    pub const AT: &str = "icons/at.svg";
    pub const USER_ADD: &str = "icons/user-add.svg";
    pub const USER_REMOVE: &str = "icons/user-remove.svg";
    pub const BAN: &str = "icons/ban.svg";
    pub const CROWN: &str = "icons/crown.svg";
    pub const SHARE: &str = "icons/share.svg";
    pub const GLOBE: &str = "icons/globe.svg";
    pub const TIMER: &str = "icons/timer.svg";
    pub const KEY: &str = "icons/key.svg";
    pub const IMAGE: &str = "icons/image.svg";
    pub const COMMENT: &str = "icons/comment.svg";
    pub const PAUSE: &str = "icons/pause.svg";
}

pub fn icon(path: &'static str, size: f32, color: impl Into<Hsla>) -> Svg {
    svg().path(path).size(px(size)).flex_none().text_color(color)
}

/// Round avatar: the photo if downloaded, otherwise initials on a gradient.
pub fn avatar(store: &Store, photo: Option<i32>, accent: i32, name: &str, size: f32) -> Div {
    let base = div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::avatar_gradient(accent))
        .text_color(gpui::white())
        .text_size(px((size * 0.38).round()))
        .line_height(px(size))
        .font_weight(FontWeight::SEMIBOLD);
    match photo.and_then(|id| store.file_path(id)) {
        Some(path) => base.child(
            img(PathBuf::from(path.as_ref()))
                .absolute()
                .top_0()
                .left_0()
                .size(px(size))
                .rounded_full(),
        ),
        None => base.child(SharedString::from(util::initials(name))),
    }
}

/// Avatar for "Saved Messages": a bookmark-like glyph on the accent gradient.
pub fn saved_avatar(size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::accent_gradient())
        .child(icon(ic::ARCHIVE, size * 0.46, gpui::white()))
}

/// A floating rounded panel: the building block of the app shell. Children
/// should not paint their own background into its corners.
pub fn panel() -> Div {
    div().bg(theme::surface()).rounded(px(theme::RADIUS_PANEL))
}

/// Sky-blue scalloped seal with a solid white check. Both layers share `size`.
fn verified_seal(size: f32) -> Div {
    div()
        .relative()
        .size(px(size))
        .flex_none()
        .child(div().absolute().top_0().left_0().child(icon(ic::VERIFIED, size, theme::hex(0x2aabee))))
        .child(div().absolute().top_0().left_0().child(icon(ic::VERIFIED_CHECK, size, gpui::white())))
}

/// Keep verification independent of the emoji that replaces the Premium star.
pub fn name_badges(store: &Store, badges: crate::store::NameBadges, size: f32) -> impl IntoIterator<Item = AnyElement> {
    let verified = badges.verified.then(|| verified_seal(size).into_any_element());
    let status = badges.status.active(util::now());
    let premium = (badges.premium || status.is_some()).then(|| {
        let picture = match status.and_then(|id| store.custom_emoji_path(id)) {
            Some(path) => img(PathBuf::from(path.as_ref())).size(px(size)).flex_none().into_any_element(),
            None => icon(ic::STAR, size, theme::hex(0xb07cff)).into_any_element(),
        };
        match status.and_then(|id| store.custom_emoji_animated(id)) {
            Some(animated) => super::stickers::sticker_icon(store, animated, picture, size, false),
            None => picture,
        }
    });
    verified.into_iter().chain(premium)
}

/// The app's logo on the sign-in and empty chat screens.
pub fn logo(size: f32) -> gpui::Img {
    gpui::img("images/logo.png").size(px(size)).flex_none()
}

/// GPUI turns Enter and Space into clicks on a focused button.
pub fn tab_button(button: Stateful<Div>) -> Stateful<Div> {
    button.tab_index(0).focus_visible(|s| s.border_2().border_color(theme::accent()))
}

pub fn icon_button(id: impl Into<ElementId>, path: &'static str, size: f32) -> Stateful<Div> {
    round_button(id, path, size, [theme::text_dim(), theme::text(), theme::overlay(0.07), theme::overlay(0.12)])
}

/// An [`icon_button`] on the media viewer, which is dark in both palettes.
pub fn viewer_button(id: impl Into<ElementId>, path: &'static str, size: f32) -> Stateful<Div> {
    let wash = |alpha: f32| theme::hexa(0xffffff, alpha);
    round_button(id, path, size, [theme::dark::TEXT_DIM, theme::dark::TEXT, wash(0.07), wash(0.12)])
}

/// `colors`: the glyph at rest and pointed at, the fill pointed at and pressed.
fn round_button(id: impl Into<ElementId>, path: &'static str, size: f32, colors: [Rgba; 4]) -> Stateful<Div> {
    // An icon paints in its own color and inherits none, so it follows the
    // pointer over the whole button through this group.
    const GROUP: &str = "round-button";
    let [rest, lit, hover, press] = colors;
    div()
        .id(id)
        .group(GROUP)
        .map(tab_button)
        .size(px(size))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(press).opacity(0.8))
        .child(
            svg()
                .path(path)
                .size(px((size * 0.56).round()))
                .text_color(rest)
                .group_hover(GROUP, move |s| s.text_color(lit)),
        )
}

/// The small label shown when the pointer rests on a control, with the
/// control's keyboard shortcut when it has one.
struct Tip {
    label: SharedString,
    keys: &'static str,
}

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(8.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .px(px(10.))
            .py(px(5.))
            .gap(px(8.))
            .flex()
            .items_center()
            .text_size(px(12.))
            .text_color(theme::text())
            .child(self.label.clone())
            .when(!self.keys.is_empty(), |tip| tip.child(div().flex_none().text_color(theme::text_dim()).child(self.keys)))
    }
}

/// For `.tooltip(…)`: names a control that shows only an icon.
pub fn tip(label: impl Into<SharedString> + 'static) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    keyed_tip(label.into(), "")
}

/// A [`tip`] that also shows the shortcut doing the same.
pub fn keyed_tip(label: impl Into<SharedString> + 'static, keys: &'static str) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let label = label.into();
    move |_, cx| cx.new(|_| Tip { label: label.clone(), keys }).into()
}

/// Primary call-to-action button.
pub fn primary_button(id: impl Into<ElementId>, label: impl Into<SharedString>, busy: bool) -> Stateful<Div> {
    div()
        .id(id)
        .h(px(44.))
        .w_full()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(theme::accent_gradient())
        .text_color(gpui::white())
        .font_weight(FontWeight::SEMIBOLD)
        .when(busy, |b| b.opacity(0.6))
        .when(!busy, |b| tab_button(b).cursor_pointer().hover(|s| s.opacity(0.92)).active(|s| s.opacity(0.75)))
        .child(label.into())
}

/// Unread counter pill.
pub fn badge(count: i32, muted: bool) -> Div {
    let (bg, fg): (Rgba, Rgba) = if muted {
        (theme::badge_muted(), theme::text())
    } else {
        (theme::accent(), theme::hex(0xffffff))
    };
    div()
        .h(px(20.))
        .min_w(px(20.))
        .px(px(6.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .text_size(px(12.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .when(count > 0, |b| b.child(SharedString::from(util::compact_count(count))))
}

/// Message text with formatting entities and clickable links.
pub fn rich_text(id: impl Into<ElementId>, text: &RichText, outgoing: bool) -> AnyElement {
    if text.entities.is_empty() {
        return div().child(text.text.clone()).into_any_element();
    }

    // Entities may nest or overlap; flatten into disjoint styled segments.
    let mut cuts: Vec<usize> = text.entities.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    cuts.sort_unstable();
    cuts.dedup();

    let link_color: Hsla = if outgoing { gpui::white() } else { theme::link().into() };
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut code_ranges: Vec<Range<usize>> = Vec::new();
    let mut links: Vec<(Range<usize>, SharedString)> = Vec::new();

    for pair in cuts.windows(2) {
        let segment = pair[0]..pair[1];
        let mut style = HighlightStyle::default();
        let mut styled = false;
        let mut is_code = false;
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
                    style.background_color = Some(if outgoing { theme::out_tint().into() } else { theme::raised().into() });
                    style.fade_out = Some(0.85);
                }
                Entity::Quote => style.font_style = Some(FontStyle::Italic),
                Entity::DateTime(_) | Entity::Accent => style.color = Some(link_color),
                Entity::Link(url) => {
                    style.color = Some(link_color);
                    if outgoing {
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
        if styled {
            if is_code {
                code_ranges.push(segment.clone());
            }
            highlights.push((segment, style));
        }
    }

    let mut styled = StyledText::new(text.text.clone()).with_highlights(highlights);
    if !code_ranges.is_empty() {
        let overrides: Vec<(Range<usize>, SharedString)> =
            code_ranges.into_iter().map(|range| (range, SharedString::from("Menlo"))).collect();
        styled = styled.with_font_family_overrides(overrides);
    }
    if links.is_empty() {
        return styled.into_any_element();
    }
    let (ranges, urls): (Vec<_>, Vec<_>) = links.into_iter().unzip();
    InteractiveText::new(id, styled)
        .on_click(ranges, move |ix, _window, cx: &mut App| {
            if let Some(url) = urls.get(ix) {
                cx.open_url(url);
            }
        })
        .into_any_element()
}
