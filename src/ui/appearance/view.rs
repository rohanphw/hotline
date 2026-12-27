//! Drawing for chat appearance: the wallpaper behind a conversation and the
//! Chat Style rows in Settings › General.

use gpui::{AnyElement, Context, Div, ElementId, FontWeight, SharedString, div, prelude::*};

use super::{AccountLook, Look, SHAPES, TEXT_DEFAULT, TEXT_MAX, TEXT_MIN, WALLPAPERS, Wallpaper, picker::Target};
use crate::{
    theme::{self, px},
    ui::{Hotline, motion, widgets::*},
};

/// A wallpaper filling its parent, which must be positioned: one flat color.
/// Fades in when given an id to do it under (or not at all with reduced motion). Plain draws nothing.
pub(in crate::ui) fn backdrop(wallpaper: Wallpaper, radius: f32, fade: Option<ElementId>) -> Option<AnyElement> {
    let fill = wallpaper.colors(theme::is_light())?;
    let layer = div().absolute().top_0().left_0().size_full().rounded(px(radius)).bg(theme::hex(fill));
    Some(match fade {
        Some(id) => motion::fade(layer, id, motion::MEDIUM),
        None => layer.into_any_element(),
    })
}

/// Same metrics as a Settings row.
fn row() -> Div {
    div().w_full().min_h(px(46.)).px(px(16.)).py(px(7.)).gap(px(12.)).flex().items_center()
}

fn title(text: impl Into<SharedString>, subtitle: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(text.into()))
        .children(subtitle.map(|text| {
            div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).truncate().child(text)
        }))
}

/// A small flat tile standing for a wallpaper. The edge keeps pale fills
/// visible on the settings panel.
pub(super) fn swatch(wallpaper: Wallpaper, size: f32) -> Div {
    let tile = div().size(px(size)).flex_none().rounded(px(10.)).border_1().border_color(theme::edge());
    match wallpaper.colors(theme::is_light()) {
        Some(fill) => tile.bg(theme::hex(fill)),
        None => tile.bg(theme::surface()),
    }
}

/// Two sample messages drawn exactly as the conversation draws them.
pub(super) fn preview(look: Look, id: ElementId) -> AnyElement {
    let (big, small) = look.shape.radii();
    let bubble = |outgoing: bool, text: &'static str| {
        div()
            .max_w(px(300.))
            .px(px(13.))
            .py(px(7.))
            .rounded(px(big))
            .when(outgoing, |b| b.rounded_br(px(small)).bg(look.out()).text_color(theme::hex(0xffffff)))
            .when(!outgoing, |b| b.rounded_bl(px(small)).bg(theme::bubble_in()).text_color(theme::text()))
            .text_size(px(look.text_size()))
            .line_height(px(look.line_height()))
            .child(text)
    };
    div()
        .w_full()
        .p(px(10.))
        .child(
            div()
                .relative()
                .w_full()
                .rounded(px(10.))
                .bg(theme::surface())
                .px(px(14.))
                .py(px(16.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .children(backdrop(look.wallpaper, 10., Some(id)))
                .child(div().relative().flex().child(bubble(false, "How does this background look?")))
                .child(div().relative().flex().justify_end().child(bubble(true, "Easy on the eyes."))),
        )
        .into_any_element()
}

impl Hotline {
    /// Rows for the Chat Style section of Settings › General.
    pub(in crate::ui) fn chat_style_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let account = self.prefs.chat_style.account(self.store.me);
        let look = Look { wallpaper: account.wallpaper, bubble: None, shape: account.shape, text: account.text };
        let mut rows = vec![preview(look, ElementId::Name(look.wallpaper.key().into()))];

        // The named fills, then the custom color, which opens the picker.
        let custom = account.wallpaper.is_custom();
        let tiles = WALLPAPERS.into_iter().map(Some).chain([None]);
        let swatches = tiles.enumerate().map(|(ix, wallpaper)| {
            let selected = wallpaper.map_or(custom, |w| w == account.wallpaper);
            let tile = match wallpaper {
                Some(w) => swatch(w, 40.),
                None if custom => swatch(account.wallpaper, 40.),
                // No custom color yet: an empty tile with a plus.
                None => swatch(Wallpaper::Plain, 40.)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(ic::PLUS, 16., theme::text_dim())),
            };
            let label: SharedString = wallpaper.map_or("Custom", Wallpaper::label).into();
            div()
                .id(("chat-wallpaper", ix))
                .map(tab_button)
                .w(px(58.))
                .rounded(px(12.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .active(|s| s.opacity(0.7))
                .child(
                    div()
                        .p(px(2.))
                        .rounded(px(12.))
                        .border_2()
                        .border_color(if selected { theme::accent() } else { theme::hexa(0x000000, 0.) })
                        .child(tile),
                )
                .child(
                    div()
                        .text_size(px(11.))
                        .line_height(px(14.))
                        .text_color(if selected { theme::text() } else { theme::text_dim() })
                        .child(label),
                )
                .on_click(cx.listener(move |this, _, window, cx| match wallpaper {
                    Some(wallpaper) => this.edit_look(cx, |a| a.wallpaper = wallpaper),
                    None => this.open_colour_picker(Target::Account, window, cx),
                }))
        });
        rows.push(
            div()
                .w_full()
                .px(px(16.))
                .py(px(12.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(title("Wallpaper", Some("Behind every chat without its own theme".into())))
                .child(div().flex().flex_wrap().gap(px(6.)).children(swatches))
                .into_any_element(),
        );

        let shapes = SHAPES.into_iter().enumerate().map(|(ix, shape)| {
            let selected = shape == account.shape;
            let (big, small) = shape.radii();
            div()
                .id(("bubble-shape", ix))
                .map(tab_button)
                .h(px(28.))
                .px(px(10.))
                .gap(px(6.))
                .rounded_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if selected { theme::text() } else { theme::text_dim() })
                .when(selected, |s| s.bg(theme::badge_muted()))
                .hover(|s| s.opacity(0.85))
                // The icon is the shape itself, scaled down.
                .child(
                    div()
                        .w(px(18.))
                        .h(px(13.))
                        .rounded(px(big * 0.35))
                        .rounded_br(px(small * 0.35))
                        .bg(if selected { theme::accent() } else { theme::text_faint() }),
                )
                .child(shape.label())
                .on_click(cx.listener(move |this, _, _, cx| this.edit_look(cx, |a| a.shape = shape)))
        });
        rows.push(
            row()
                .child(title("Bubble shape", None))
                .child(div().flex_none().flex().gap(px(2.)).p(px(3.)).rounded_full().bg(theme::raised()).children(shapes))
                .into_any_element(),
        );

        let text = account.text;
        let step = |id: &'static str, glyph: &'static str, enabled: bool, by: i8| {
            icon_button(id, glyph, 30.)
                .when(!enabled, |b| b.opacity(0.35))
                .when(enabled, |b| {
                    b.on_click(cx.listener(move |this, _, _, cx| {
                        this.edit_look(cx, |a| a.text = a.text.saturating_add_signed(by))
                    }))
                })
        };
        rows.push(
            row()
                .child(title("Message text size", Some(format!("Default is {TEXT_DEFAULT} pt").into())))
                .child(step("chat-text-smaller", ic::MINUS, text > TEXT_MIN, -1))
                .child(
                    div()
                        .w(px(44.))
                        .flex_none()
                        .text_center()
                        .text_color(theme::text_dim())
                        .child(SharedString::from(format!("{text} pt"))),
                )
                .child(step("chat-text-larger", ic::PLUS, text < TEXT_MAX, 1))
                .into_any_element(),
        );

        if !account.style_is_default() {
            rows.push(action_row("chat-style-reset", "Reset Chat Style", cx.listener(|this, _, _, cx| {
                this.edit_look(cx, |a| *a = AccountLook { chats: std::mem::take(&mut a.chats), ..AccountLook::default() })
            })));
        }
        let themed = account.chats.len();
        if themed > 0 {
            let label = if themed == 1 { "Reset 1 Chat Theme".to_string() } else { format!("Reset {themed} Chat Themes") };
            rows.push(action_row("chat-themes-reset", label, cx.listener(|this, _, _, cx| this.edit_look(cx, |a| a.chats.clear()))));
        }
        rows
    }

    pub(in crate::ui) fn chat_style_note(&self) -> SharedString {
        "Only on this Mac, for this account. Give one chat its own theme from the ⋯ menu in its header.".into()
    }
}

fn action_row(
    id: &'static str,
    label: impl Into<SharedString>,
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    row()
        .id(id)
        .map(tab_button)
        .cursor_pointer()
        .hover(|s| s.bg(theme::raised()))
        .child(div().flex_1().text_color(theme::accent()).child(label.into()))
        .on_click(on_click)
        .into_any_element()
}
