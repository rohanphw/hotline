//! Local chat appearance: wallpapers, per-chat themes, bubble shape and
//! message text size. Kept in prefs per Telegram account and, for themes,
//! per chat. Nothing here is sent to Telegram.

mod picker;
mod view;

use std::{cell::Cell, collections::HashMap};

use gpui::{Context, ListState, MouseDownEvent, Rgba, Window};
use serde_json::{Map, Value, json};

use super::{Hotline, Menu, MenuTarget, native_menu};
use crate::{store::ChatKind, theme};

pub(super) use picker::Picker;
pub(super) use view::backdrop;

/// A flat chat background. The named ones have a light and a dark shade;
/// `Custom` is one opaque `0xRRGGBB` the user picked, the same in both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Wallpaper {
    #[default]
    Plain,
    Midnight,
    Meadow,
    Sunset,
    Lavender,
    Rose,
    Amber,
    Graphite,
    Custom(u32),
}

/// The named choices, in the order Settings and the chat menu list them.
pub const WALLPAPERS: [Wallpaper; 8] = [
    Wallpaper::Plain,
    Wallpaper::Midnight,
    Wallpaper::Meadow,
    Wallpaper::Sunset,
    Wallpaper::Lavender,
    Wallpaper::Rose,
    Wallpaper::Amber,
    Wallpaper::Graphite,
];

impl Wallpaper {
    /// The saved form: the name for a named background (unchanged from
    /// earlier versions), `#rrggbb` for a custom one.
    pub fn key(self) -> String {
        match self {
            Wallpaper::Custom(rgb) => hex_text(rgb).to_ascii_lowercase(),
            named => named.name().to_string(),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Wallpaper::Plain => "plain",
            Wallpaper::Midnight => "midnight",
            Wallpaper::Meadow => "meadow",
            Wallpaper::Sunset => "sunset",
            Wallpaper::Lavender => "lavender",
            Wallpaper::Rose => "rose",
            Wallpaper::Amber => "amber",
            Wallpaper::Graphite => "graphite",
            Wallpaper::Custom(_) => "custom",
        }
    }

    pub fn from_key(key: &str) -> Option<Wallpaper> {
        if key.starts_with('#') {
            return parse_hex(key).map(Wallpaper::Custom);
        }
        WALLPAPERS.into_iter().find(|w| w.name() == key)
    }

    pub fn is_custom(self) -> bool {
        matches!(self, Wallpaper::Custom(_))
    }

    pub fn label(self) -> &'static str {
        match self {
            Wallpaper::Plain => "Plain",
            Wallpaper::Midnight => "Midnight",
            Wallpaper::Meadow => "Meadow",
            Wallpaper::Sunset => "Sunset",
            Wallpaper::Lavender => "Lavender",
            Wallpaper::Rose => "Rose",
            Wallpaper::Amber => "Amber",
            Wallpaper::Graphite => "Graphite",
            Wallpaper::Custom(_) => "Custom",
        }
    }

    /// The flat fill, `0xRRGGBB`. `None` leaves the plain panel. Named
    /// backgrounds are muted shades that keep bubbles and text readable.
    pub fn colors(self, light: bool) -> Option<u32> {
        let (dark, bright) = match self {
            Wallpaper::Plain => return None,
            Wallpaper::Custom(rgb) => return Some(rgb & 0xffffff),
            Wallpaper::Midnight => (0x172033, 0xdde5f1),
            Wallpaper::Meadow => (0x16251b, 0xdde9d8),
            Wallpaper::Sunset => (0x2a1d16, 0xf1e2d6),
            Wallpaper::Lavender => (0x211b2e, 0xe6e0f1),
            Wallpaper::Rose => (0x2a1821, 0xf1dee5),
            Wallpaper::Amber => (0x272112, 0xefe6cb),
            Wallpaper::Graphite => (0x2a2a2e, 0xd9d9de),
        };
        Some(if light { bright } else { dark })
    }

    /// The outgoing bubble that goes with this wallpaper as a chat theme.
    /// `None` keeps the app's own bubble color, as a custom color does.
    pub fn bubble(self) -> Option<u32> {
        match self {
            Wallpaper::Plain | Wallpaper::Custom(_) => None,
            Wallpaper::Midnight => Some(0x2f6fe4),
            Wallpaper::Meadow => Some(0x2f9e57),
            Wallpaper::Sunset => Some(0xdc6328),
            Wallpaper::Lavender => Some(0x7b5cf0),
            Wallpaper::Rose => Some(0xd6457f),
            Wallpaper::Amber => Some(0xb7791f),
            Wallpaper::Graphite => Some(0x55555e),
        }
    }

    /// Color hint shown beside the theme in the native menu.
    fn emoji(self) -> &'static str {
        match self {
            Wallpaper::Plain => "⚪",
            Wallpaper::Midnight => "🔵",
            Wallpaper::Meadow => "🟢",
            Wallpaper::Sunset => "🟠",
            Wallpaper::Lavender => "🟣",
            Wallpaper::Rose => "🔴",
            Wallpaper::Amber => "🟡",
            Wallpaper::Graphite => "⚫",
            Wallpaper::Custom(_) => "🎨",
        }
    }

    fn menu_id(self) -> &'static str {
        match self {
            Wallpaper::Plain => "theme:plain",
            Wallpaper::Midnight => "theme:midnight",
            Wallpaper::Meadow => "theme:meadow",
            Wallpaper::Sunset => "theme:sunset",
            Wallpaper::Lavender => "theme:lavender",
            Wallpaper::Rose => "theme:rose",
            Wallpaper::Amber => "theme:amber",
            Wallpaper::Graphite => "theme:graphite",
            Wallpaper::Custom(_) => THEME_CUSTOM,
        }
    }
}

/// `#RRGGBB`, as the picker shows it.
pub fn hex_text(rgb: u32) -> String {
    format!("#{:06X}", rgb & 0xffffff)
}

/// Exactly six hex digits, with or without a leading `#`; spaces around
/// are ignored. Anything else is not a color.
pub fn parse_hex(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    u32::from_str_radix(digits, 16).ok()
}

/// Relative luminance (WCAG) of an opaque `0xRRGGBB`.
fn luminance(rgb: u32) -> f32 {
    let channel = |shift: u32| {
        let c = ((rgb >> shift) & 0xff) as f32 / 255.;
        if c <= 0.03928 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

/// WCAG contrast ratio between two opaque colors.
fn contrast(a: u32, b: u32) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Dim text drawn straight onto a background of `rgb`: dark on light fills,
/// light on dark ones, whichever reads better.
pub fn ink_on(rgb: u32) -> u32 {
    const DARK: u32 = 0x1c1c20;
    const LIGHT: u32 = 0xf0f0f4;
    if contrast(rgb, DARK) >= contrast(rgb, LIGHT) { DARK } else { LIGHT }
}

const THEME_DEFAULT: &str = "theme:default";
const THEME_CUSTOM: &str = "theme:custom";

/// A chat-menu id naming a theme: `Some(None)` returns the chat to the
/// account's style, `Some(Some(w))` gives it its own.
fn theme_choice(key: &str) -> Option<Option<Wallpaper>> {
    if key == THEME_DEFAULT {
        return Some(None);
    }
    WALLPAPERS.into_iter().find(|w| w.menu_id() == key).map(Some)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Shape {
    /// Rounded, with a tighter corner pointing at the sender.
    #[default]
    Classic,
    /// Evenly rounded on every corner.
    Round,
    /// Nearly square.
    Sharp,
}

pub const SHAPES: [Shape; 3] = [Shape::Classic, Shape::Round, Shape::Sharp];

impl Shape {
    fn key(self) -> &'static str {
        match self {
            Shape::Classic => "classic",
            Shape::Round => "round",
            Shape::Sharp => "sharp",
        }
    }

    fn from_key(key: &str) -> Option<Shape> {
        SHAPES.into_iter().find(|s| s.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            Shape::Classic => "Classic",
            Shape::Round => "Round",
            Shape::Sharp => "Sharp",
        }
    }

    /// Corner radius of the bubble, and of its corner at the sender.
    pub fn radii(self) -> (f32, f32) {
        match self {
            Shape::Classic => (theme::RADIUS_BUBBLE, theme::RADIUS_BUBBLE_TAIL),
            Shape::Round => (theme::RADIUS_BUBBLE, theme::RADIUS_BUBBLE),
            Shape::Sharp => (8., 3.),
        }
    }
}

pub const TEXT_MIN: u8 = 12;
pub const TEXT_MAX: u8 = 20;
pub const TEXT_DEFAULT: u8 = 14;

/// One account's choices.
#[derive(Clone, Debug, PartialEq)]
pub struct AccountLook {
    pub wallpaper: Wallpaper,
    pub shape: Shape,
    /// Message text size in points.
    pub text: u8,
    /// Chats with their own theme.
    pub chats: HashMap<i64, Wallpaper>,
}

impl Default for AccountLook {
    fn default() -> Self {
        AccountLook { wallpaper: Wallpaper::Plain, shape: Shape::Classic, text: TEXT_DEFAULT, chats: HashMap::new() }
    }
}

impl AccountLook {
    /// Everything but the chat themes is back to the default.
    pub fn style_is_default(&self) -> bool {
        let base = AccountLook::default();
        self.wallpaper == base.wallpaper && self.shape == base.shape && self.text == base.text
    }

    fn from_json(value: &Value) -> AccountLook {
        let base = AccountLook::default();
        let chats: HashMap<i64, Wallpaper> = value["chats"]
            .as_object()
            .map(|chats| {
                chats
                    .iter()
                    .filter_map(|(id, key)| Some((id.parse().ok()?, Wallpaper::from_key(key.as_str()?)?)))
                    .collect()
            })
            .unwrap_or_default();
        AccountLook {
            wallpaper: value["wallpaper"].as_str().and_then(Wallpaper::from_key).unwrap_or(base.wallpaper),
            shape: value["shape"].as_str().and_then(Shape::from_key).unwrap_or(base.shape),
            text: value["text"].as_u64().map(|n| n.clamp(TEXT_MIN.into(), TEXT_MAX.into()) as u8).unwrap_or(base.text),
            chats,
        }
    }

    fn to_json(&self) -> Value {
        let chats: Map<String, Value> = self.chats.iter().map(|(id, w)| (id.to_string(), json!(w.key()))).collect();
        json!({"wallpaper": self.wallpaper.key(), "shape": self.shape.key(), "text": self.text, "chats": chats})
    }
}

/// Every account's choices, keyed by the account's Telegram user id.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Looks(HashMap<i64, AccountLook>);

impl Looks {
    pub fn account(&self, me: i64) -> AccountLook {
        self.0.get(&me).cloned().unwrap_or_default()
    }

    pub fn chat_theme(&self, me: i64, chat_id: i64) -> Option<Wallpaper> {
        self.0.get(&me)?.chats.get(&chat_id).copied()
    }

    /// What a chat looks like: its own theme over the account's style.
    pub fn look(&self, me: i64, chat_id: i64) -> Look {
        let Some(account) = self.0.get(&me) else { return Look::default() };
        let theme = account.chats.get(&chat_id).copied();
        Look {
            wallpaper: theme.unwrap_or(account.wallpaper),
            bubble: theme.and_then(Wallpaper::bubble),
            shape: account.shape,
            text: account.text,
        }
    }

    /// Change one account's choices. True when anything changed. An account
    /// back at the defaults is dropped so prefs stay small.
    pub fn edit(&mut self, me: i64, change: impl FnOnce(&mut AccountLook)) -> bool {
        let before = self.account(me);
        let mut after = before.clone();
        change(&mut after);
        after.text = after.text.clamp(TEXT_MIN, TEXT_MAX);
        if after == before {
            return false;
        }
        if after == AccountLook::default() {
            self.0.remove(&me);
        } else {
            self.0.insert(me, after);
        }
        true
    }

    pub fn from_json(value: &Value) -> Looks {
        let Some(accounts) = value.as_object() else { return Looks::default() };
        Looks(
            accounts
                .iter()
                .filter_map(|(id, value)| Some((id.parse().ok()?, AccountLook::from_json(value))))
                .filter(|(_, look)| *look != AccountLook::default())
                .collect(),
        )
    }

    pub fn to_json(&self) -> Value {
        Value::Object(self.0.iter().map(|(id, look)| (id.to_string(), look.to_json())).collect())
    }
}

/// How one chat is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    pub wallpaper: Wallpaper,
    /// Outgoing bubble from the chat's theme.
    pub bubble: Option<u32>,
    pub shape: Shape,
    pub text: u8,
}

impl Default for Look {
    fn default() -> Self {
        Look { wallpaper: Wallpaper::Plain, bubble: None, shape: Shape::Classic, text: TEXT_DEFAULT }
    }
}

impl Look {
    pub fn out(&self) -> Rgba {
        self.bubble.map(theme::hex).unwrap_or(theme::bubble_out())
    }

    /// Color for dim text drawn straight onto this chat's background, such
    /// as "Loading…". `None` on the plain panel: use the usual token.
    pub fn ink(&self) -> Option<Rgba> {
        self.wallpaper.colors(theme::is_light()).map(|rgb| theme::hex(ink_on(rgb)))
    }

    /// Photos inside a bubble sit 4 points in from its corner.
    pub fn media_radius(&self) -> f32 {
        (self.shape.radii().0 - 4.).max(4.)
    }

    pub fn text_size(&self) -> f32 {
        f32::from(self.text)
    }

    /// 20 points for the default 14, in proportion otherwise.
    pub fn line_height(&self) -> f32 {
        (f32::from(self.text) * 10. / 7.).round()
    }
}

thread_local! {
    /// The open chat and its look as of the last render.
    static SHOWN: Cell<Option<(i64, Look)>> = const { Cell::new(None) };
}

/// Text size changes row heights, which the list has cached. Another chat
/// starts with a fresh list, so only a change in the same chat counts.
fn needs_remeasure(previous: Option<(i64, Look)>, chat_id: i64, look: Look) -> bool {
    previous.is_some_and(|(chat, before)| chat == chat_id && before.text != look.text)
}

/// Note the look of the conversation being drawn. Called once per render.
pub(super) fn track(chat_id: i64, look: Look, list: &ListState) {
    if needs_remeasure(SHOWN.replace(Some((chat_id, look))), chat_id, look) {
        list.remeasure();
    }
}

/// The look of the conversation on screen, for helpers drawing inside it.
pub(super) fn current() -> Look {
    SHOWN.get().map(|(_, look)| look).unwrap_or_default()
}

impl Hotline {
    pub(super) fn chat_look(&self, chat_id: i64) -> Look {
        self.prefs.chat_style.look(self.store.me, chat_id)
    }

    /// Change this account's choices; saves and tells the other slots.
    fn edit_look(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut AccountLook)) {
        let me = self.store.me;
        if me == 0 || !self.prefs.chat_style.edit(me, change) {
            return;
        }
        self.prefs.save();
        self.share_prefs(cx);
        cx.notify();
    }

    fn set_chat_theme(&mut self, chat_id: i64, theme: Option<Wallpaper>, cx: &mut Context<Self>) {
        self.edit_look(cx, |account| match theme {
            Some(wallpaper) => {
                account.chats.insert(chat_id, wallpaper);
            }
            None => {
                account.chats.remove(&chat_id);
            }
        });
    }

    /// The chat header's menu: the chat's actions plus its theme. In a narrow
    /// conversation it starts with the buttons the header had no room for.
    pub(super) fn open_chat_header_menu(
        &mut self,
        id: i64,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(actions) = self.chat_menu_items(id) else { return };
        let mut folded = Vec::new();
        let mut callee = None;
        if self.compact(window) {
            if self.pins_here() {
                folded.push(native_menu::Item::new("find", "Search", "magnifyingglass"));
            }
            callee = match self.store.chats.get(&id).map(|chat| chat.kind) {
                Some(ChatKind::Private { user_id }) if self.can_call(user_id) => Some(user_id),
                _ => None,
            };
            if callee.is_some() {
                folded.push(native_menu::Item::new("call", "Call", "phone"));
                folded.push(native_menu::Item::new("video-call", "Video Call", "video"));
            }
            if !folded.is_empty() {
                folded.push(native_menu::Item::separator());
            }
        }
        let chosen = self.prefs.chat_style.chat_theme(self.store.me, id);
        let at = actions.iter().position(|(key, ..)| *key == "clear-history").unwrap_or(actions.len());
        let mut items: Vec<native_menu::Item> = actions
            .into_iter()
            .map(|(key, title, symbol, _)| {
                let item = native_menu::Item::new(key, title, symbol);
                if super::sidebar::destructive(key) { item.destructive() } else { item }
            })
            .collect();
        let check = |on: bool| if on { "checkmark" } else { "" };
        let mut themes = vec![
            native_menu::Item::new(THEME_DEFAULT, "Same as All Chats", check(chosen.is_none())),
            native_menu::Item::separator(),
        ];
        themes.extend(WALLPAPERS.into_iter().map(|w| {
            let item = native_menu::Item::new(w.menu_id(), w.label(), check(chosen == Some(w)));
            if chosen == Some(w) { item } else { item.emoji(w.emoji()) }
        }));
        let custom = chosen.is_some_and(Wallpaper::is_custom);
        themes.push(native_menu::Item::separator());
        let custom_item = native_menu::Item::new(THEME_CUSTOM, "Custom Color…", check(custom));
        themes.push(if custom { custom_item } else { custom_item.emoji(Wallpaper::Custom(0).emoji()) });
        let title = match chosen {
            Some(Wallpaper::Custom(rgb)) => format!("Chat Theme: {}", hex_text(rgb)),
            Some(w) => format!("Chat Theme: {}", w.label()),
            None => "Chat Theme".to_string(),
        };
        items.insert(at, native_menu::Item::new("theme", title, "paintpalette").submenu(themes));
        folded.append(&mut items);
        if !native_menu::popup(window, cx, folded, move |this, key, window, cx| {
            // Tracking the menu takes a while: act only on the chat it was for.
            let still_open = this.store.open.as_ref().is_some_and(|open| open.chat_id == id);
            match (key, callee) {
                (THEME_CUSTOM, _) => return this.open_colour_picker(picker::Target::Chat(id), window, cx),
                ("find", _) if still_open => return this.open_find(window, cx),
                ("call", Some(user_id)) if still_open => return this.start_call(user_id, false, cx),
                ("video-call", Some(user_id)) if still_open => return this.start_call(user_id, true, cx),
                _ => {}
            }
            match theme_choice(key) {
                Some(theme) => this.set_chat_theme(id, theme, cx),
                None => this.chat_menu_action(id, key, window, cx),
            }
        }) {
            self.menu = Some(Menu { position: event.position, target: MenuTarget::Chat(id) });
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: i64 = 777;
    const OTHER: i64 = 888;

    #[test]
    fn defaults_draw_the_plain_classic_chat() {
        let looks = Looks::default();
        let look = looks.look(ME, 1);
        assert_eq!(look, Look::default());
        assert_eq!(look.shape.radii(), (theme::RADIUS_BUBBLE, theme::RADIUS_BUBBLE_TAIL));
        assert_eq!(look.media_radius(), theme::RADIUS_MEDIA);
        assert_eq!(look.line_height(), 20.);
        assert_eq!(look.out(), theme::bubble_out());
    }

    #[test]
    fn chat_theme_overrides_wallpaper_and_bubble_then_resets_to_global() {
        let mut looks = Looks::default();
        assert!(looks.edit(ME, |a| {
            a.wallpaper = Wallpaper::Midnight;
            a.shape = Shape::Round;
            a.text = 17;
        }));
        assert!(looks.edit(ME, |a| {
            a.chats.insert(5, Wallpaper::Sunset);
        }));
        let themed = looks.look(ME, 5);
        assert_eq!(themed.wallpaper, Wallpaper::Sunset);
        assert_eq!(themed.out(), theme::hex(0xdc6328));
        // Shape and size stay the account's.
        assert_eq!((themed.shape, themed.text), (Shape::Round, 17));
        let other = looks.look(ME, 6);
        assert_eq!((other.wallpaper, other.bubble), (Wallpaper::Midnight, None));

        assert!(looks.edit(ME, |a| {
            a.chats.remove(&5);
        }));
        assert_eq!(looks.look(ME, 5), other);
    }

    #[test]
    fn plain_chat_theme_clears_a_global_wallpaper_for_that_chat() {
        let mut looks = Looks::default();
        looks.edit(ME, |a| {
            a.wallpaper = Wallpaper::Rose;
            a.chats.insert(9, Wallpaper::Plain);
        });
        assert_eq!(looks.look(ME, 9).wallpaper, Wallpaper::Plain);
        assert_eq!(looks.look(ME, 9).out(), theme::bubble_out());
        assert_eq!(looks.look(ME, 10).wallpaper, Wallpaper::Rose);
    }

    #[test]
    fn accounts_and_chats_are_scoped_apart() {
        let mut looks = Looks::default();
        looks.edit(ME, |a| {
            a.text = 18;
            a.chats.insert(42, Wallpaper::Meadow);
        });
        assert_eq!(looks.look(OTHER, 42), Look::default());
        assert_eq!(looks.chat_theme(OTHER, 42), None);
        assert_eq!(looks.chat_theme(ME, 42), Some(Wallpaper::Meadow));
        assert_eq!(looks.chat_theme(ME, 43), None);
    }

    #[test]
    fn edits_clamp_text_and_report_no_op_changes() {
        let mut looks = Looks::default();
        assert!(!looks.edit(ME, |a| a.text = TEXT_DEFAULT));
        assert!(looks.edit(ME, |a| a.text = 99));
        assert_eq!(looks.account(ME).text, TEXT_MAX);
        assert!(looks.edit(ME, |a| a.text = 1));
        assert_eq!(looks.account(ME).text, TEXT_MIN);
        // Back to defaults: the account entry goes away.
        assert!(looks.edit(ME, |a| a.text = TEXT_DEFAULT));
        assert_eq!(looks, Looks::default());
    }

    #[test]
    fn json_round_trips_and_ignores_damage() {
        let mut looks = Looks::default();
        looks.edit(ME, |a| {
            a.wallpaper = Wallpaper::Lavender;
            a.shape = Shape::Sharp;
            a.text = 16;
            a.chats.insert(-1001234567890, Wallpaper::Amber);
        });
        looks.edit(OTHER, |a| a.shape = Shape::Round);
        let text = looks.to_json().to_string();
        let back = Looks::from_json(&serde_json::from_str(&text).unwrap());
        assert_eq!(back, looks);

        let damaged = json!({
            "777": {"wallpaper": "nope", "shape": 3, "text": 400, "chats": {"x": "rose", "5": "bogus", "6": "rose"}},
            "abc": {"text": 15},
            "888": {},
        });
        let back = Looks::from_json(&damaged);
        let account = back.account(ME);
        assert_eq!((account.wallpaper, account.shape, account.text), (Wallpaper::Plain, Shape::Classic, TEXT_MAX));
        assert_eq!(account.chats, HashMap::from([(6, Wallpaper::Rose)]));
        assert_eq!(back.account(OTHER), AccountLook::default());
        assert_eq!(Looks::from_json(&Value::Null), Looks::default());
    }

    #[test]
    fn shapes_and_sizes_change_real_metrics() {
        let sharp = Look { shape: Shape::Sharp, ..Look::default() };
        assert_eq!(sharp.shape.radii(), (8., 3.));
        assert_eq!(sharp.media_radius(), 4.);
        let round = Look { shape: Shape::Round, ..Look::default() };
        assert_eq!(round.shape.radii().0, round.shape.radii().1);
        let big = Look { text: 20, ..Look::default() };
        assert_eq!((big.text_size(), big.line_height()), (20., 29.));
        let small = Look { text: 12, ..Look::default() };
        assert_eq!(small.line_height(), 17.);
        // Every size leaves room between lines.
        for text in TEXT_MIN..=TEXT_MAX {
            let look = Look { text, ..Look::default() };
            assert!(look.line_height() > look.text_size());
        }
    }

    #[test]
    fn only_a_text_change_in_the_same_chat_remeasures() {
        let base = Look::default();
        let bigger = Look { text: 16, ..base };
        let tinted = Look { wallpaper: Wallpaper::Rose, bubble: Some(0xd6457f), shape: Shape::Sharp, ..base };
        assert!(!needs_remeasure(None, 1, base));
        assert!(!needs_remeasure(Some((1, base)), 1, base));
        assert!(needs_remeasure(Some((1, base)), 1, bigger));
        assert!(!needs_remeasure(Some((2, base)), 1, bigger));
        assert!(!needs_remeasure(Some((1, base)), 1, tinted));
    }

    #[test]
    fn menu_ids_map_back_to_themes() {
        assert_eq!(theme_choice(THEME_DEFAULT), Some(None));
        for w in WALLPAPERS {
            assert_eq!(theme_choice(w.menu_id()), Some(Some(w)));
            assert_eq!(Wallpaper::from_key(&w.key()), Some(w));
        }
        assert_eq!(theme_choice("mute"), None);
        assert_eq!(theme_choice("theme"), None);
        // The custom item opens the picker; it never sets a theme by itself.
        assert_eq!(theme_choice(THEME_CUSTOM), None);
    }

    #[test]
    fn every_wallpaper_but_plain_has_both_modes_and_a_bubble() {
        for w in WALLPAPERS {
            let plain = w == Wallpaper::Plain;
            assert_eq!(w.colors(false).is_none(), plain);
            assert_eq!(w.colors(true).is_none(), plain);
            assert_eq!(w.bubble().is_none(), plain);
            assert!(plain || w.colors(false) != w.colors(true));
        }
    }

    #[test]
    fn saved_named_keys_still_load_as_before() {
        let keys = ["plain", "midnight", "meadow", "sunset", "lavender", "rose", "amber", "graphite"];
        for (key, w) in keys.into_iter().zip(WALLPAPERS) {
            assert_eq!(Wallpaper::from_key(key), Some(w));
            assert_eq!(w.key(), key);
        }
        // Prior named per-chat themes keep their outgoing bubbles.
        let bubbles = [None, Some(0x2f6fe4), Some(0x2f9e57), Some(0xdc6328), Some(0x7b5cf0), Some(0xd6457f), Some(0xb7791f), Some(0x55555e)];
        for (w, bubble) in WALLPAPERS.into_iter().zip(bubbles) {
            assert_eq!(w.bubble(), bubble);
        }
        let old = json!({"777": {"wallpaper": "sunset", "shape": "round", "text": 15, "chats": {"5": "meadow"}}});
        let looks = Looks::from_json(&old);
        assert_eq!(looks.look(ME, 1).wallpaper, Wallpaper::Sunset);
        assert_eq!(looks.look(ME, 5).out(), theme::hex(0x2f9e57));
        assert_eq!(looks.to_json(), old);
    }

    #[test]
    fn named_backgrounds_are_flat_muted_and_distinct_from_bubbles() {
        for w in WALLPAPERS.into_iter().filter(|w| *w != Wallpaper::Plain) {
            let (dark, light) = (w.colors(false).unwrap(), w.colors(true).unwrap());
            assert!(luminance(dark) < 0.05, "{w:?} dark shade too bright");
            assert!(luminance(light) > 0.6, "{w:?} light shade too dim");
            // Incoming bubbles stay visible on the background.
            assert_ne!(dark, 0x1c1c1f);
            assert_ne!(light, 0xeeeef1);
        }
    }

    #[test]
    fn custom_colors_parse_strictly_and_round_trip() {
        assert_eq!(parse_hex("#3A5A80"), Some(0x3a5a80));
        assert_eq!(parse_hex("3a5a80"), Some(0x3a5a80));
        assert_eq!(parse_hex("  #ffffff "), Some(0xffffff));
        for bad in ["", "#", "#fff", "#12345", "#1234567", "#12345g", "##123456", "#12 456", "0x123456", "#ＡＢＣＤＥＦ", "+12345"] {
            assert_eq!(parse_hex(bad), None, "{bad:?}");
        }
        assert_eq!(hex_text(0x0a0b0c), "#0A0B0C");
        assert_eq!(hex_text(0xff_123456), "#123456");

        let custom = Wallpaper::Custom(0x3a5a80);
        assert_eq!(custom.key(), "#3a5a80");
        assert_eq!(Wallpaper::from_key("#3a5a80"), Some(custom));
        assert_eq!(Wallpaper::from_key("#3A5A80"), Some(custom));
        assert_eq!(Wallpaper::from_key("#nothex"), None);
        assert_eq!(Wallpaper::from_key("custom"), None);
        // One opaque color in both modes, and the bubble stays the app's.
        assert_eq!((custom.colors(true), custom.colors(false)), (Some(0x3a5a80), Some(0x3a5a80)));
        assert_eq!(custom.bubble(), None);
    }

    #[test]
    fn custom_backgrounds_persist_per_account_and_chat() {
        let mut looks = Looks::default();
        looks.edit(ME, |a| {
            a.wallpaper = Wallpaper::Custom(0x101820);
            a.chats.insert(-1001, Wallpaper::Custom(0xf0e0d0));
            a.chats.insert(7, Wallpaper::Rose);
        });
        looks.edit(OTHER, |a| a.wallpaper = Wallpaper::Custom(0xabcdef));
        let back = Looks::from_json(&serde_json::from_str(&looks.to_json().to_string()).unwrap());
        assert_eq!(back, looks);
        assert_eq!(back.look(ME, 1).wallpaper, Wallpaper::Custom(0x101820));
        assert_eq!(back.look(ME, -1001).wallpaper, Wallpaper::Custom(0xf0e0d0));
        assert_eq!(back.look(OTHER, -1001).wallpaper, Wallpaper::Custom(0xabcdef));
        assert_eq!(back.chat_theme(OTHER, -1001), None);

        // A custom background alone leaves the bubble on the app accent,
        // a named chat theme still brings its own.
        assert_eq!(back.look(ME, 1).out(), theme::bubble_out());
        assert_eq!(back.look(ME, -1001).bubble, None);
        assert_eq!(back.look(ME, 7).bubble, Some(0xd6457f));

        let damaged = json!({"777": {"wallpaper": "#12345", "chats": {"1": "#zzzzzz", "2": "#00ff00"}}});
        let account = Looks::from_json(&damaged).account(ME);
        assert_eq!(account.wallpaper, Wallpaper::Plain);
        assert_eq!(account.chats, HashMap::from([(2, Wallpaper::Custom(0x00ff00))]));
    }

    #[test]
    fn resetting_custom_backgrounds_falls_back() {
        let mut looks = Looks::default();
        looks.edit(ME, |a| {
            a.wallpaper = Wallpaper::Custom(0x223344);
            a.chats.insert(3, Wallpaper::Custom(0x556677));
        });
        // The chat goes back to the account's background.
        assert!(looks.edit(ME, |a| {
            a.chats.remove(&3);
        }));
        assert_eq!(looks.look(ME, 3).wallpaper, Wallpaper::Custom(0x223344));
        // The account goes back to plain, and the entry is dropped.
        assert!(looks.edit(ME, |a| a.wallpaper = Wallpaper::Plain));
        assert_eq!(looks, Looks::default());
    }

    #[test]
    fn ink_stays_readable_on_any_background() {
        for rgb in [0x000000, 0xffffff, 0x808080, 0x777777, 0xff0000, 0x00ff00, 0x0000ff, 0xffff00, 0x3a5a80, 0xefe6cb] {
            assert!(contrast(rgb, ink_on(rgb)) >= 3., "{rgb:06x}");
        }
        for grey in 0..=255u32 {
            let rgb = grey * 0x010101;
            assert!(contrast(rgb, ink_on(rgb)) >= 3.5, "{rgb:06x}");
        }
        assert_eq!(ink_on(0xffffff), 0x1c1c20);
        assert_eq!(ink_on(0x000000), 0xf0f0f4);
        assert_eq!(Look::default().ink(), None);
    }
}
