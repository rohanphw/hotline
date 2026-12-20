//! Colors and metrics. A true-black theme: black canvas, neutral greys, one accent.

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

// Surfaces: true black canvas, with near-black layers for depth.
pub const BG: Rgba = hex(0x000000);
pub const SIDEBAR: Rgba = hex(0x000000);
pub const PANEL: Rgba = hex(0x000000);
pub const FIELD: Rgba = hex(0x131314);
pub const HOVER: Rgba = hex(0x111112);
pub const RAISED: Rgba = hex(0x1a1a1c);
pub const BORDER: Rgba = hex(0x1c1c1e);
pub const SCRIM: Rgba = hexa(0x000000, 0.9);

// Text
pub const TEXT: Rgba = hex(0xf5f5f7);
pub const TEXT_DIM: Rgba = hex(0x8d8d93);
pub const TEXT_FAINT: Rgba = hex(0x58585e);

// Brand
pub const ACCENT: Rgba = hex(0x3b8bff);
pub const ACCENT_SOFT: Rgba = hexa(0x3b8bff, 0.16);
pub const SELECTION: Rgba = hexa(0x3b8bff, 0.4);
pub const ONLINE: Rgba = hex(0x30d158);
pub const DANGER: Rgba = hex(0xff5a52);

// Chat list
pub const ROW_ACTIVE: Rgba = hex(0x1d1d20);
pub const BADGE_MUTED: Rgba = hex(0x3a3a3f);

// Bubbles
pub const BUBBLE_IN: Rgba = hex(0x18181a);
pub const BUBBLE_OUT: Rgba = hex(0x2475f0);
pub const OUT_DIM: Rgba = hexa(0xffffff, 0.7);
pub const OUT_TINT: Rgba = hexa(0xffffff, 0.15);
pub const IN_TINT: Rgba = hexa(0xffffff, 0.07);
pub const LINK: Rgba = hex(0x6aa8ff);
pub const CODE_BG: Rgba = hexa(0x000000, 0.3);
pub const PILL: Rgba = hex(0x131314);

pub const RAIL_WIDTH: f32 = 78.;
pub const SIDEBAR_WIDTH: f32 = 336.;
pub const ROW_HEIGHT: f32 = 78.;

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
