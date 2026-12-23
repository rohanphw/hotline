//! A small color picker for custom chat backgrounds: a palette, red, green
//! and blue steps and an exact `#RRGGBB` field over a live preview. Nothing is
//! saved until Apply. The picker closes itself when the app locks, the
//! account changes or goes to the background, or its chat is no longer open.

use gpui::{AnyElement, Context, ElementId, Entity, Focusable, FontWeight, Rgba, SharedString, Subscription, Window, div, prelude::*, relative};

use super::{Look, Wallpaper, hex_text, ink_on, parse_hex, view};
use crate::{
    input::{InputEvent, TextInput},
    store::Auth,
    theme::{self, px},
    ui::{Hotline, convo, widgets::*},
};

/// What the color is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Target {
    /// Every chat of the account without its own theme (Settings › General).
    Account,
    /// One chat, from its header menu.
    Chat(i64),
}

/// Who opened the picker: the account slot and the Telegram user signed in there.
type Owner = (u32, i64);

pub(in crate::ui) struct Picker {
    target: Target,
    owner: Owner,
    /// The last valid color, shown in the preview.
    color: u32,
    /// Whether the field holds a color. Apply waits for one.
    valid: bool,
    /// The target has a custom color already, which can be removed.
    removable: bool,
    input: Entity<TextInput>,
    _subscription: Subscription,
}

/// Muted darks, middles and pales across the hues, then neutrals.
const PALETTE: [u32; 24] = [
    0x172033, 0x13282a, 0x16251b, 0x272112, 0x2a1d16, 0x2a1821, 0x211b2e, 0x1f1f23, //
    0x3a5a80, 0x2f6b6b, 0x3f6e48, 0x7a6a35, 0x8a5636, 0x8a4058, 0x5e4a86, 0x5c5c63, //
    0xdde5f1, 0xd3e9e6, 0xdde9d8, 0xefe6cb, 0xf1e2d6, 0xf1dee5, 0xe6e0f1, 0xe6e6ea,
];

/// Swatches per palette row: three even rows.
const PALETTE_ROW: usize = 8;

/// How far one click on − or + moves a channel.
const STEP: i16 = 8;

const CHANNELS: [(&str, u32, u32); 3] = [("Red", 16, 0xe5484d), ("Green", 8, 0x30a46c), ("Blue", 0, 0x3e7bfa)];

/// Whether a picker opened by `owner` for `target` may still show and act.
fn still_valid(target: Target, owner: Owner, now: Owner, allowed: bool, open_chat: Option<i64>, settings_open: bool) -> bool {
    allowed
        && owner == now
        && now.1 != 0
        && match target {
            Target::Account => settings_open,
            Target::Chat(id) => open_chat == Some(id),
        }
}

/// Move one 8-bit channel of `rgb` (at `shift`) by `by`, within 0…255.
fn step_channel(rgb: u32, shift: u32, by: i16) -> u32 {
    let value = ((rgb >> shift) & 0xff) as i16;
    let next = (value + by).clamp(0, 255) as u32;
    (rgb & !(0xff << shift) & 0xffffff) | (next << shift)
}

fn rgb_of(color: Rgba) -> u32 {
    let channel = |v: f32| ((v.clamp(0., 1.) * 255.).round() as u32) & 0xff;
    (channel(color.r) << 16) | (channel(color.g) << 8) | channel(color.b)
}

impl Hotline {
    fn picker_owner(&self) -> Owner {
        (self.account_id, self.store.me)
    }

    fn picker_allowed(&self) -> bool {
        self.account_active && !self.app_lock.locked && self.store.auth == Auth::Ready
    }

    fn picker_target_valid(&self, target: Target, owner: Owner) -> bool {
        let open_chat = self.store.open.as_ref().map(|o| o.chat_id);
        still_valid(target, owner, self.picker_owner(), self.picker_allowed(), open_chat, self.settings.open)
    }

    pub(in crate::ui) fn colour_picker_open(&self) -> bool {
        self.colour_picker.is_some()
    }

    /// Also called when the app locks, the account goes to the background or signs out.
    pub(in crate::ui) fn close_colour_picker(&mut self) {
        self.colour_picker = None;
    }

    /// Escape: close without saving. Returns whether it handled the key.
    pub(in crate::ui) fn colour_picker_escape(&mut self, cx: &mut Context<Self>) -> bool {
        if self.colour_picker.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(in crate::ui) fn open_colour_picker(&mut self, target: Target, window: &mut Window, cx: &mut Context<Self>) {
        let owner = self.picker_owner();
        if !self.picker_target_valid(target, owner) {
            return;
        }
        let account = self.prefs.chat_style.account(owner.1);
        let (current, removable) = match target {
            Target::Account => (account.wallpaper, account.wallpaper.is_custom()),
            Target::Chat(id) => {
                let theme = self.prefs.chat_style.chat_theme(owner.1, id);
                (theme.unwrap_or(account.wallpaper), theme.is_some_and(Wallpaper::is_custom))
            }
        };
        // Start from what is on screen now.
        let color = current.colors(theme::is_light()).unwrap_or_else(|| rgb_of(theme::surface()));
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx, "#RRGGBB");
            input.set_text(hex_text(color), cx);
            input
        });
        let subscription = cx.subscribe_in(&input, window, |this, _, event, _, cx| match event {
            InputEvent::Changed => this.picker_typed(cx),
            InputEvent::Submit => this.picker_apply(cx),
            InputEvent::Escape => {
                this.colour_picker_escape(cx);
            }
            InputEvent::UpWhenEmpty => {}
        });
        self.menu = None;
        window.focus(&input.focus_handle(cx), cx);
        self.colour_picker = Some(Picker { target, owner, color, valid: true, removable, input, _subscription: subscription });
        cx.notify();
    }

    /// A palette or channel choice: the field follows.
    fn picker_set(&mut self, color: u32, cx: &mut Context<Self>) {
        let Some(picker) = self.colour_picker.as_mut() else { return };
        picker.color = color & 0xffffff;
        picker.valid = true;
        let text = hex_text(picker.color);
        picker.input.update(cx, |input, cx| input.set_text(text, cx));
        cx.notify();
    }

    fn picker_typed(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.colour_picker.as_mut() else { return };
        match parse_hex(picker.input.read(cx).text()) {
            Some(color) => {
                picker.color = color;
                picker.valid = true;
            }
            None => picker.valid = false,
        }
        cx.notify();
    }

    /// Save the color for the target, unless the moment has passed.
    fn picker_apply(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.colour_picker.as_ref() else { return };
        if !picker.valid {
            return;
        }
        let (target, owner, color) = (picker.target, picker.owner, picker.color);
        self.colour_picker = None;
        if self.picker_target_valid(target, owner) {
            self.save_background(target, Some(Wallpaper::Custom(color)), cx);
        }
        cx.notify();
    }

    /// Drop the target's custom color: the chat follows the account again,
    /// the account goes back to plain.
    fn picker_remove(&mut self, cx: &mut Context<Self>) {
        let Some(picker) = self.colour_picker.take() else { return };
        if self.picker_target_valid(picker.target, picker.owner) {
            self.save_background(picker.target, None, cx);
        }
        cx.notify();
    }

    fn save_background(&mut self, target: Target, wallpaper: Option<Wallpaper>, cx: &mut Context<Self>) {
        match target {
            Target::Account => self.edit_look(cx, |a| a.wallpaper = wallpaper.unwrap_or(Wallpaper::Plain)),
            Target::Chat(id) => self.set_chat_theme(id, wallpaper, cx),
        }
    }

    pub(in crate::ui) fn render_colour_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.colour_picker.as_ref()?;
        // Another account, a lock or another chat: never show or save it there.
        if !self.picker_target_valid(picker.target, picker.owner) {
            self.colour_picker = None;
            return None;
        }
        let (target, color, valid, removable) = (picker.target, picker.color, picker.valid, picker.removable);
        let input = picker.input.clone();
        let focused = input.read(cx).focus_handle(cx).is_focused(window);
        let account = self.prefs.chat_style.account(picker.owner.1);
        let look = Look { wallpaper: Wallpaper::Custom(color), bubble: None, shape: account.shape, text: account.text };

        let mut swatches = PALETTE.into_iter().enumerate().map(|(ix, rgb)| {
            let selected = valid && rgb == color;
            div()
                .id(("colour-swatch", ix))
                .map(tab_button)
                .size(px(30.))
                .flex_none()
                .rounded(px(8.))
                .bg(theme::hex(rgb))
                .border_1()
                .border_color(theme::edge())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .active(|s| s.opacity(0.7))
                .when(selected, |s| s.border_2().border_color(theme::accent()).child(icon(ic::CHECK, 14., theme::hex(ink_on(rgb)))))
                .on_click(cx.listener(move |this, _, _, cx| this.picker_set(rgb, cx)))
        });
        // Even rows of PALETTE_ROW, spread across the card. A very narrow
        // window wraps a row rather than clipping it.
        let palette: Vec<AnyElement> = (0..PALETTE.len().div_ceil(PALETTE_ROW))
            .map(|_| {
                let row: Vec<_> = swatches.by_ref().take(PALETTE_ROW).collect();
                div().flex().flex_wrap().justify_between().gap(px(6.)).children(row).into_any_element()
            })
            .collect();

        let channels = CHANNELS.into_iter().map(|(name, shift, tint)| {
            let value = (color >> shift) & 0xff;
            let step = |glyph: &'static str, by: i16| {
                let enabled = if by < 0 { value > 0 } else { value < 255 };
                icon_button((if by < 0 { "colour-less" } else { "colour-more" }, shift as usize), glyph, 26.)
                    .when(!enabled, |b| b.opacity(0.35))
                    .when(enabled, |b| b.on_click(cx.listener(move |this, _, _, cx| this.picker_set(step_channel(color, shift, by), cx))))
            };
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(div().w(px(44.)).flex_none().text_size(px(13.)).text_color(theme::text_dim()).child(name))
                .child(step(ic::MINUS, -STEP))
                .child(div().w(px(32.)).flex_none().text_center().text_size(px(13.)).child(SharedString::from(value.to_string())))
                .child(step(ic::PLUS, STEP))
                .child(
                    div()
                        .flex_1()
                        .h(px(6.))
                        .rounded_full()
                        .bg(theme::overlay(0.08))
                        .child(div().h_full().w(relative(value as f32 / 255.)).rounded_full().bg(theme::hex(tint))),
                )
        });

        let field = div()
            .flex_1()
            .min_w_0()
            .h(px(36.))
            .px(px(12.))
            .rounded(px(theme::RADIUS_FIELD))
            .bg(theme::overlay(0.05))
            .border_1()
            .border_color(if !valid { theme::danger() } else if focused { theme::focus_ring(0.7) } else { theme::overlay(0.05) })
            .flex()
            .items_center()
            .text_size(px(14.))
            .child(input);

        let (subtitle, remove) = match target {
            Target::Account => ("Behind every chat without its own theme.", "Use Plain"),
            Target::Chat(_) => ("Behind this chat only. Bubbles keep the app's colors.", "Same as All Chats"),
        };
        // The title and the buttons stay put; everything between scrolls when
        // a small window or a large UI zoom leaves too little room.
        let viewport = window.viewport_size();
        let card = div()
            .w(px(380.))
            .max_w(viewport.width - px(32.))
            .max_h(viewport.height - px(80.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Custom Color"))
                    .child(div().text_size(px(13.)).text_color(theme::text_dim()).child(subtitle)),
            )
            .child(
                div()
                    .id("colour-picker-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(div().flex_none().child(view::preview(look, ElementId::Name("colour-picker-preview".into()))))
                    .child(div().flex_none().flex().flex_col().gap(px(6.)).children(palette))
                    .child(div().flex_none().flex().flex_col().gap(px(4.)).children(channels))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(view::swatch(look.wallpaper, 36.))
                            .child(field),
                    )
                    .when(!valid, |body| {
                        body.child(div().flex_none().text_size(px(12.5)).text_color(theme::danger()).child("Enter six hex digits, like #3A5A80."))
                    })
                    .when(removable, |body| {
                        body.child(convo::dialog_row("colour-remove", remove, false).flex_none().on_click(cx.listener(|this, _, _, cx| this.picker_remove(cx))))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .gap(px(8.))
                    .child(convo::dialog_row("colour-cancel", "Cancel", false).flex_1().on_click(cx.listener(|this, _, _, cx| {
                        this.colour_picker_escape(cx);
                    })))
                    .child(
                        convo::dialog_row("colour-apply", "Apply", false)
                            .flex_1()
                            .text_color(theme::accent())
                            .when(!valid, |b| b.opacity(0.45))
                            .on_click(cx.listener(|this, _, _, cx| this.picker_apply(cx))),
                    ),
            );
        Some(self.dialog("colour-picker", card, |this, _, cx| {
            this.colour_picker_escape(cx);
        }, cx))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: Owner = (1, 777);

    #[test]
    fn picker_acts_only_for_its_account_and_target() {
        let chat = Target::Chat(-100);
        assert!(still_valid(chat, ME, ME, true, Some(-100), false));
        // The chat switched, or nothing is open.
        assert!(!still_valid(chat, ME, ME, true, Some(-101), false));
        assert!(!still_valid(chat, ME, ME, true, None, true));
        // Locked, backgrounded or signed out.
        assert!(!still_valid(chat, ME, ME, false, Some(-100), false));
        // Another account in the slot, or another slot.
        assert!(!still_valid(chat, ME, (1, 888), true, Some(-100), false));
        assert!(!still_valid(chat, ME, (2, 777), true, Some(-100), false));
        assert!(!still_valid(chat, (1, 0), (1, 0), true, Some(-100), false));
        // The account default needs Settings in front.
        assert!(still_valid(Target::Account, ME, ME, true, None, true));
        assert!(!still_valid(Target::Account, ME, ME, true, Some(5), false));
    }

    #[test]
    fn channel_steps_stay_in_range_and_leave_others_alone() {
        assert_eq!(step_channel(0x102030, 16, STEP), 0x182030);
        assert_eq!(step_channel(0x102030, 8, -STEP), 0x101830);
        assert_eq!(step_channel(0x102030, 0, STEP), 0x102038);
        assert_eq!(step_channel(0xfdfdfd, 16, STEP), 0xfffdfd);
        assert_eq!(step_channel(0x030303, 0, -STEP), 0x030300);
    }

    #[test]
    fn palette_is_opaque_rgb_and_round_trips_through_the_field() {
        // Three even rows, eight across.
        assert_eq!((PALETTE_ROW, PALETTE.len() % PALETTE_ROW, PALETTE.len() / PALETTE_ROW), (8, 0, 3));
        for rgb in PALETTE {
            assert!(rgb <= 0xffffff);
            assert_eq!(parse_hex(&hex_text(rgb)), Some(rgb));
        }
        assert_eq!(rgb_of(theme::hex(0x3a5a80)), 0x3a5a80);
    }
}
