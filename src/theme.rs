//! Colors and metrics. A true-black theme: black canvas, soft rounded panels,
//! neutral greys, one accent.

use gpui::{Background, Rgba, linear_color_stop, linear_gradient};

pub const APP_NAME: &str = "Hotline";

pub const fn hex(value: u32) -> Rgba {
    Rgba {
        r: ((value >> 16) & 0xff) as f32 / 255.,
        g: ((value >> 8) & 0xff) as f32 / 255.,
        b: (value & 0xff) as f32 / 255.,
        a: 1.,
    }
}

pub const fn hexa(value: u32, alpha: f32) -> Rgba {
    let mut color = hex(value);
    color.a = alpha;
    color
}

// Surfaces: a true black canvas with softly lifted, rounded panels floating
// on it, and slightly lighter layers inside the panels for depth.
pub const BG: Rgba = hex(0x000000);
/// Fill of the floating panels (folder rail, chat list, conversation).
pub const SURFACE: Rgba = hex(0x0c0c0e);
pub const SIDEBAR: Rgba = SURFACE;
#[allow(dead_code)] // Same surface under its older name.
pub const PANEL: Rgba = SURFACE;
pub const FIELD: Rgba = hex(0x18181b);
pub const HOVER: Rgba = hex(0x151518);
pub const RAISED: Rgba = hex(0x202023);
pub const BORDER: Rgba = hex(0x1e1e21);
/// Barely-there separator for use inside panels.
pub const HAIRLINE: Rgba = hexa(0xffffff, 0.05);
/// Soft edge for floating things (menus, toasts) so they lift off the panel.
pub const EDGE: Rgba = hexa(0xffffff, 0.08);
pub const SCRIM: Rgba = hexa(0x000000, 0.9);

// Text
pub const TEXT: Rgba = hex(0xf5f5f7);
pub const TEXT_DIM: Rgba = hex(0x8f8f96);
pub const TEXT_FAINT: Rgba = hex(0x6a6a72);

// Brand
pub const ACCENT: Rgba = hex(0x3b8bff);
pub const ACCENT_SOFT: Rgba = hexa(0x3b8bff, 0.16);
pub const SELECTION: Rgba = hexa(0x3b8bff, 0.4);
pub const ONLINE: Rgba = hex(0x30d158);
pub const DANGER: Rgba = hex(0xff5a52);

// Chat list
pub const ROW_ACTIVE: Rgba = hex(0x222226);
pub const BADGE_MUTED: Rgba = hex(0x3a3a3f);

// Bubbles
pub const BUBBLE_IN: Rgba = hex(0x1c1c1f);
pub const BUBBLE_OUT: Rgba = hex(0x2475f0);
pub const OUT_DIM: Rgba = hexa(0xffffff, 0.7);
pub const OUT_TINT: Rgba = hexa(0xffffff, 0.15);
pub const IN_TINT: Rgba = hexa(0xffffff, 0.07);
pub const LINK: Rgba = hex(0x6aa8ff);
pub const CODE_BG: Rgba = hexa(0x000000, 0.3);
pub const PILL: Rgba = hex(0x18181b);

// Layout
pub const RAIL_WIDTH: f32 = 72.;
pub const SIDEBAR_WIDTH: f32 = 336.;
pub const ROW_HEIGHT: f32 = 78.;
/// Width of the chat info / management panel when it is a third column.
pub const INFO_WIDTH: f32 = 360.;
/// Below this window width the info panel replaces the conversation
/// instead of sitting beside it.
pub const THREE_COLUMN_MIN: f32 = 1240.;
/// Space between the floating panels, and between them and the window edge.
pub const GAP: f32 = 8.;

// Corner radii. Everything is rounded; nested shapes use a radius smaller
// than their container by the padding between them, so curves stay concentric.
pub const RADIUS_PANEL: f32 = 18.;
pub const RADIUS_ROW: f32 = 14.;
pub const RADIUS_BUBBLE: f32 = 19.;
/// The corner of a bubble that points at its sender.
pub const RADIUS_BUBBLE_TAIL: f32 = 7.;
/// Photos and videos inside a bubble (bubble radius minus the 4px inset).
pub const RADIUS_MEDIA: f32 = 15.;
pub const RADIUS_MENU: f32 = 14.;
pub const RADIUS_MENU_ITEM: f32 = 9.;
pub const RADIUS_FIELD: f32 = 14.;
/// Small blocks inside bubbles: quotes, tiles, chips.
pub const RADIUS_INSET: f32 = 10.;
pub const RADIUS_TOAST: f32 = 16.;

/// Telegram's seven peer colors, as top/bottom gradient pairs.
const AVATAR_COLORS: [(u32, u32); 7] = [
    (0xff885e, 0xff516a),
    (0xffcd6a, 0xffa85c),
    (0x82b1ff, 0x665fff),
    (0xa0de7e, 0x54cb68),
    (0x53edd6, 0x28c9b7),
    (0x72d5fd, 0x2a9ef1),
    (0xe0a2f3, 0xd669ed),
];

pub fn avatar_gradient(accent: i32) -> Background {
    let (top, bottom) = AVATAR_COLORS[accent.rem_euclid(7) as usize];
    linear_gradient(180., linear_color_stop(hex(top), 0.), linear_color_stop(hex(bottom), 1.))
}

/// Solid name color matching the avatar, used for sender names in groups.
pub fn name_color(accent: i32) -> Rgba {
    const NAMES: [u32; 7] = [0xff8a7a, 0xffb86b, 0xa695ff, 0x7fd98c, 0x4fd8c8, 0x6cc1ff, 0xe493f2];
    hex(NAMES[accent.rem_euclid(7) as usize])
}

pub fn accent_gradient() -> Background {
    linear_gradient(
        135.,
        linear_color_stop(hex(0x4a97ff), 0.),
        linear_color_stop(hex(0x1f6bea), 1.),
    )
}

// Interface dimensions are logical points. Native event positions and already
// measured bounds are in window pixels and must not be scaled a second time.
thread_local! {
    static UI_PERCENT: std::cell::Cell<u16> = const { std::cell::Cell::new(100) };
}

pub fn zoom_percent(value: i64) -> u16 {
    value.clamp(80, 150) as u16
}

pub fn set_zoom(percent: u16) {
    UI_PERCENT.set(zoom_percent(percent.into()));
}

pub fn scale() -> f32 {
    f32::from(UI_PERCENT.get()) / 100.
}

pub fn px(points: f32) -> gpui::Pixels {
    gpui::px(points * scale())
}

#[test]
fn zoom_scales_interface_points_within_limits() {
    set_zoom(10);
    assert_eq!(px(20.), gpui::px(16.));
    set_zoom(200);
    assert_eq!(px(20.), gpui::px(30.));
    set_zoom(100);
    assert_eq!(px(20.), gpui::px(20.));
}
