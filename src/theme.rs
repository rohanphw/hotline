//! Colors and metrics. Soft rounded panels on a canvas, neutral greys and one
//! accent, in a true-black dark palette or a light one. Colors are read on the
//! UI thread through functions so appearance and accent can change live.

use std::cell::Cell;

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

/// The original true-black palette with the blue accent. The live tokens below
/// return these by default; use them directly only where a value must be const.
#[allow(dead_code)] // Accent entries are read through the live palette.
pub mod dark {
    use super::{hex, hexa};
    use gpui::Rgba;

    pub const BG: Rgba = hex(0x000000);
    /// Fill of the floating panels (folder rail, chat list, conversation).
    pub const SURFACE: Rgba = hex(0x0c0c0e);
    pub const SIDEBAR: Rgba = SURFACE;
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
    pub const TEXT: Rgba = hex(0xf5f5f7);
    pub const TEXT_DIM: Rgba = hex(0x8f8f96);
    pub const TEXT_FAINT: Rgba = hex(0x6a6a72);
    pub const ACCENT: Rgba = hex(0x3b8bff);
    pub const ACCENT_SOFT: Rgba = hexa(0x3b8bff, 0.16);
    pub const SELECTION: Rgba = hexa(0x3b8bff, 0.4);
    pub const ONLINE: Rgba = hex(0x30d158);
    pub const DANGER: Rgba = hex(0xff5a52);
    pub const ROW_ACTIVE: Rgba = hex(0x222226);
    pub const BADGE_MUTED: Rgba = hex(0x3a3a3f);
    pub const BUBBLE_IN: Rgba = hex(0x1c1c1f);
    pub const BUBBLE_OUT: Rgba = hex(0x2475f0);
    pub const OUT_DIM: Rgba = hexa(0xffffff, 0.7);
    pub const OUT_TINT: Rgba = hexa(0xffffff, 0.15);
    pub const IN_TINT: Rgba = hexa(0xffffff, 0.07);
    pub const LINK: Rgba = hex(0x6aa8ff);
    pub const CODE_BG: Rgba = hexa(0x000000, 0.3);
    pub const PILL: Rgba = hex(0x18181b);
}

/// Window appearance chosen in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Appearance {
    /// Follow macOS, live.
    System,
    Light,
    #[default]
    Dark,
}

impl Appearance {
    pub const ALL: [Appearance; 3] = [Appearance::System, Appearance::Light, Appearance::Dark];

    pub fn key(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Appearance::System => "System",
            Appearance::Light => "Light",
            Appearance::Dark => "Dark",
        }
    }

    /// Whether this choice paints light, given whether macOS is light.
    pub fn is_light(self, system_light: bool) -> bool {
        match self {
            Appearance::System => system_light,
            Appearance::Light => true,
            Appearance::Dark => false,
        }
    }
}

/// Selectable accent colors. Each keeps white text readable on its outgoing
/// bubble and works as text on both palettes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Accent {
    #[default]
    Blue,
    Purple,
    Pink,
    Red,
    Orange,
    Green,
    Teal,
}

impl Accent {
    pub const ALL: [Accent; 7] =
        [Accent::Blue, Accent::Purple, Accent::Pink, Accent::Red, Accent::Orange, Accent::Green, Accent::Teal];

    pub fn key(self) -> &'static str {
        match self {
            Accent::Blue => "blue",
            Accent::Purple => "purple",
            Accent::Pink => "pink",
            Accent::Red => "red",
            Accent::Orange => "orange",
            Accent::Green => "green",
            Accent::Teal => "teal",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Accent::Blue => "Blue",
            Accent::Purple => "Purple",
            Accent::Pink => "Pink",
            Accent::Red => "Red",
            Accent::Orange => "Orange",
            Accent::Green => "Green",
            Accent::Teal => "Teal",
        }
    }

    /// Accent, outgoing bubble and link color on the dark palette.
    const fn colors(self) -> (u32, u32, u32) {
        match self {
            Accent::Blue => (0x3b8bff, 0x2475f0, 0x6aa8ff),
            Accent::Purple => (0x8e6cff, 0x6e4ce0, 0xae97ff),
            Accent::Pink => (0xf74d97, 0xd6336f, 0xff8fbd),
            Accent::Red => (0xf25550, 0xc93a32, 0xff8a85),
            Accent::Orange => (0xdc7418, 0xb5560a, 0xffa45c),
            Accent::Green => (0x2ba04a, 0x1f7a3a, 0x6fd38a),
            Accent::Teal => (0x1a9aaa, 0x0f7684, 0x5fcfdc),
        }
    }

    /// The swatch shown in Settings.
    pub fn swatch(self) -> Rgba {
        hex(self.colors().0)
    }
}

// The palette in use. GPUI renders on one thread; tests and other threads see
// the dark default.
thread_local! {
    static LIGHT: Cell<bool> = const { Cell::new(false) };
    static ACCENT_CHOICE: Cell<Accent> = const { Cell::new(Accent::Blue) };
}

/// Install a palette. Returns whether anything changed, so callers can repaint.
pub fn set_palette(light: bool, accent: Accent) -> bool {
    let changed = LIGHT.replace(light) != light;
    ACCENT_CHOICE.replace(accent) != accent || changed
}

/// Resolve the saved choice against the system and install it.
pub fn apply(appearance: Appearance, accent: Accent, system_light: bool) -> bool {
    set_palette(appearance.is_light(system_light), accent)
}

/// Whether the light palette is in use.
pub fn is_light() -> bool {
    LIGHT.get()
}

pub fn accent_choice() -> Accent {
    ACCENT_CHOICE.get()
}

/// Dark tokens with their light counterparts.
macro_rules! tokens {
    ($($(#[$meta:meta])* $name:ident = $dark:ident | $light:expr;)*) => {
        $($(#[$meta])* pub fn $name() -> Rgba { if is_light() { $light } else { dark::$dark } })*
    };
}

tokens! {
    bg = BG | hex(0xe9e9ee);
    surface = SURFACE | hex(0xffffff);
    sidebar = SIDEBAR | hex(0xffffff);
    #[allow(dead_code)] // Same surface under its older name.
    panel = PANEL | hex(0xffffff);
    field = FIELD | hex(0xf0f0f3);
    hover = HOVER | hex(0xf3f3f6);
    raised = RAISED | hex(0xffffff);
    border = BORDER | hex(0xdedee3);
    hairline = HAIRLINE | hexa(0x000000, 0.07);
    edge = EDGE | hexa(0x000000, 0.1);
    text = TEXT | hex(0x111114);
    text_dim = TEXT_DIM | hex(0x6c6c74);
    text_faint = TEXT_FAINT | hex(0x8a8a92);
    danger = DANGER | hex(0xe5383b);
    online = ONLINE | hex(0x24a148);
    row_active = ROW_ACTIVE | hex(0xe5e5ea);
    badge_muted = BADGE_MUTED | hex(0xaeaeb4);
    bubble_in = BUBBLE_IN | hex(0xeeeef1);
    in_tint = IN_TINT | hexa(0x000000, 0.05);
    code_bg = CODE_BG | hexa(0x000000, 0.06);
    pill = PILL | hex(0xececf0);
}

/// Media viewers stay dark in both palettes.
pub fn scrim() -> Rgba {
    dark::SCRIM
}

/// Veil over the conversation while files are dragged onto it. It carries
/// the palette's own text, so it takes the palette's own surface.
pub fn drop_veil() -> Rgba {
    Rgba { a: 0.92, ..surface() }
}

/// Outgoing bubbles are accent colored with white text in both palettes.
pub fn out_dim() -> Rgba {
    dark::OUT_DIM
}

pub fn out_tint() -> Rgba {
    dark::OUT_TINT
}

/// Accent for labels, icons and filled controls. On light panels it takes the
/// deeper bubble shade so small accent text and white labels on it stay readable.
pub fn accent() -> Rgba {
    let (accent, bubble, _) = accent_choice().colors();
    hex(if is_light() { bubble } else { accent })
}

/// The accent at an alpha, for tints, glows and focus rings.
pub fn accent_alpha(alpha: f32) -> Rgba {
    hexa(accent_choice().colors().0, alpha)
}

/// Focus ring around fields. Blue keeps its slightly lighter original ring.
pub fn focus_ring(alpha: f32) -> Rgba {
    match accent_choice() {
        Accent::Blue => hexa(0x4c8dff, alpha),
        other => hexa(other.colors().0, alpha),
    }
}

pub fn accent_soft() -> Rgba {
    accent_alpha(if is_light() { 0.12 } else { 0.16 })
}

pub fn selection() -> Rgba {
    accent_alpha(if is_light() { 0.28 } else { 0.4 })
}

pub fn bubble_out() -> Rgba {
    hex(accent_choice().colors().1)
}

/// Links in incoming bubbles and on panels: the deeper bubble shade on light.
pub fn link() -> Rgba {
    let (_, bubble, link) = accent_choice().colors();
    hex(if is_light() { bubble } else { link })
}

/// A hover or pressed wash over a panel: white on dark, black on light.
pub fn overlay(alpha: f32) -> Rgba {
    hexa(if is_light() { 0x000000 } else { 0xffffff }, alpha)
}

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
/// Deeper shades on the light palette keep names readable on pale bubbles.
pub fn name_color(accent: i32) -> Rgba {
    const NAMES: [u32; 7] = [0xff8a7a, 0xffb86b, 0xa695ff, 0x7fd98c, 0x4fd8c8, 0x6cc1ff, 0xe493f2];
    const LIGHT_NAMES: [u32; 7] = [0xc8423a, 0xb0620e, 0x6a4fd6, 0x2e8a3e, 0x13867a, 0x1f7cc4, 0xa04abb];
    hex(if is_light() { LIGHT_NAMES } else { NAMES }[accent.rem_euclid(7) as usize])
}

pub fn accent_gradient() -> Background {
    let (top, bottom) = match accent_choice() {
        Accent::Blue => (0x4a97ff, 0x1f6bea),
        other => (other.colors().0, other.colors().1),
    };
    linear_gradient(135., linear_color_stop(hex(top), 0.), linear_color_stop(hex(bottom), 1.))
}

// Interface dimensions are logical points. Native event positions and already
// measured bounds are in window pixels and must not be scaled a second time.
thread_local! {
    static UI_PERCENT: Cell<u16> = const { Cell::new(100) };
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

/// WCAG contrast ratio of two opaque colors, for regression tests.
#[cfg(test)]
pub fn contrast(a: Rgba, b: Rgba) -> f32 {
    let lum = |c: Rgba| {
        let lin = |v: f32| if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        0.2126 * lin(c.r) + 0.7152 * lin(c.g) + 0.0722 * lin(c.b)
    };
    let (x, y) = (lum(a) + 0.05, lum(b) + 0.05);
    x.max(y) / x.min(y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_original_dark_blue_palette() {
        assert!(!is_light());
        assert_eq!(accent_choice(), Accent::Blue);
        assert_eq!(Appearance::default(), Appearance::Dark);
        assert_eq!(text(), hex(0xf5f5f7));
        assert_eq!(bg(), hex(0x000000));
        assert_eq!(surface(), hex(0x0c0c0e));
        assert_eq!(accent(), hex(0x3b8bff));
        assert_eq!(accent_soft(), hexa(0x3b8bff, 0.16));
        assert_eq!(selection(), hexa(0x3b8bff, 0.4));
        assert_eq!(bubble_out(), hex(0x2475f0));
        assert_eq!(link(), hex(0x6aa8ff));
        assert_eq!(focus_ring(0.6), hexa(0x4c8dff, 0.6));
        assert_eq!(overlay(0.07), hexa(0xffffff, 0.07));
        assert_eq!(name_color(1), hex(0xffb86b));
    }

    #[test]
    fn palette_switches_live_and_reports_changes() {
        assert!(set_palette(true, Accent::Green));
        assert!(!set_palette(true, Accent::Green));
        assert!(is_light());
        assert_eq!(surface(), hex(0xffffff));
        assert_eq!(text(), hex(0x111114));
        // The deeper green bubble shade, not the bright swatch.
        assert_eq!(accent(), hex(0x1f7a3a));
        assert_eq!(accent(), bubble_out());
        assert_eq!(overlay(0.07), hexa(0x000000, 0.07));
        assert!(set_palette(true, Accent::Blue));
        assert!(set_palette(false, Accent::Blue));
        assert_eq!(text(), dark::TEXT);
    }

    #[test]
    fn drop_veil_keeps_its_labels_readable_in_both_palettes() {
        for light in [false, true] {
            set_palette(light, Accent::Blue);
            // Mixed with the opposite extreme behind it, the worst a chat can show.
            let veil = drop_veil();
            let behind = if light { 0. } else { 1. };
            let mix = |c: f32| c * veil.a + behind * (1. - veil.a);
            let shown = Rgba { r: mix(veil.r), g: mix(veil.g), b: mix(veil.b), a: 1. };
            assert!(contrast(text(), shown) >= 7., "light={light}: title");
            assert!(contrast(text_dim(), shown) >= 3.5, "light={light}: target");
        }
        set_palette(false, Accent::Blue);
    }

    #[test]
    fn system_appearance_follows_macos() {
        assert!(Appearance::System.is_light(true));
        assert!(!Appearance::System.is_light(false));
        assert!(Appearance::Light.is_light(false));
        assert!(!Appearance::Dark.is_light(true));
        assert!(apply(Appearance::System, Accent::Blue, true));
        assert!(is_light());
        assert!(apply(Appearance::System, Accent::Blue, false));
        assert!(!is_light());
    }

    #[test]
    fn keys_round_trip_and_reject_unknown_values() {
        for a in Appearance::ALL {
            assert_eq!(Appearance::from_key(a.key()), Some(a));
        }
        for a in Accent::ALL {
            assert_eq!(Accent::from_key(a.key()), Some(a));
        }
        assert_eq!(Appearance::from_key("sepia"), None);
        assert_eq!(Accent::from_key(""), None);
    }

    #[test]
    fn every_palette_keeps_text_readable() {
        let white = hex(0xffffff);
        for light in [false, true] {
            for choice in Accent::ALL {
                set_palette(light, choice);
                let name = format!("{choice:?} light={light}");
                // White message text on the outgoing bubble (the blue default measures 4.3).
                assert!(contrast(white, bubble_out()) >= 4.2, "{name}: outgoing");
                // White labels on accent buttons, and accent text on the panels.
                assert!(contrast(white, accent()) >= 3., "{name}: accent button");
                assert!(contrast(accent(), surface()) >= 3., "{name}: accent text");
                if light {
                    // Small accent labels on white panels and white labels on accent fills.
                    assert!(contrast(accent(), surface()) >= 4.2, "{name}: small accent label");
                    assert!(contrast(accent(), field()) >= 3.5, "{name}: accent on field");
                    assert!(contrast(white, accent()) >= 4.2, "{name}: label on accent");
                }
                assert!(contrast(link(), bubble_in()) >= 3.5, "{name}: link");
                assert!(contrast(text(), surface()) >= 7., "{name}: text");
                assert!(contrast(text(), bubble_in()) >= 7., "{name}: incoming text");
                assert!(contrast(text_dim(), surface()) >= 4.5, "{name}: dim text");
                assert!(contrast(text_faint(), surface()) >= 3., "{name}: faint text");
                assert!(contrast(danger(), surface()) >= 4., "{name}: danger");
                assert!(contrast(online(), surface()) >= 3., "{name}: online");
                for peer in 0..7 {
                    assert!(contrast(name_color(peer), bubble_in()) >= 3., "{name}: sender name {peer}");
                }
            }
        }
        set_palette(false, Accent::Blue);
    }
}
