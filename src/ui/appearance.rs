//! Local chat appearance: wallpapers, per-chat themes, bubble shape and
//! message text size. Kept in prefs per Telegram account and, for themes,
//! per chat. Nothing here is sent to Telegram.

mod view;

use std::{cell::Cell, collections::HashMap};

use gpui::{Context, ListState, MouseDownEvent, Rgba, Window};
use serde_json::{Map, Value, json};

use super::{Hotline, Menu, MenuTarget, native_menu};
use crate::theme;

pub(super) use view::backdrop;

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
}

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
    pub fn key(self) -> &'static str {
        match self {
            Wallpaper::Plain => "plain",
            Wallpaper::Midnight => "midnight",
            Wallpaper::Meadow => "meadow",
            Wallpaper::Sunset => "sunset",
            Wallpaper::Lavender => "lavender",
            Wallpaper::Rose => "rose",
            Wallpaper::Amber => "amber",
            Wallpaper::Graphite => "graphite",
        }
    }

    pub fn from_key(key: &str) -> Option<Wallpaper> {
        WALLPAPERS.into_iter().find(|w| w.key() == key)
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
        }
    }

    /// Top and bottom of the gradient. `None` leaves the plain panel.
    pub fn colors(self, light: bool) -> Option<(u32, u32)> {
        let (dark, bright) = match self {
            Wallpaper::Plain => return None,
            Wallpaper::Midnight => ((0x10203f, 0x050810), (0xd9e5ff, 0xf4f7ff)),
            Wallpaper::Meadow => ((0x12301c, 0x050c07), (0xd7efd2, 0xf3faf0)),
            Wallpaper::Sunset => ((0x3d1d10, 0x110805), (0xffe0cc, 0xfff5ee)),
            Wallpaper::Lavender => ((0x271a40, 0x0a0713), (0xe6dcfb, 0xf8f4ff)),
            Wallpaper::Rose => ((0x3a1426, 0x10060b), (0xfcd8e6, 0xfff2f7)),
            Wallpaper::Amber => ((0x3a2e0c, 0x100c04), (0xfdf0c4, 0xfffbea)),
            Wallpaper::Graphite => ((0x26262a, 0x09090a), (0xe2e2e6, 0xf6f6f8)),
        };
        Some(if light { bright } else { dark })
    }

    /// The outgoing bubble that goes with this wallpaper as a chat theme.
    /// `None` keeps the app's own bubble color.
    pub fn bubble(self) -> Option<u32> {
        match self {
            Wallpaper::Plain => None,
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
        }
    }
}

const THEME_DEFAULT: &str = "theme:default";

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

    /// The chat header's menu: the chat's actions plus its theme.
    pub(super) fn open_chat_header_menu(
        &mut self,
        id: i64,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(actions) = self.chat_menu_items(id) else { return };
        let chosen = self.prefs.chat_style.chat_theme(self.store.me, id);
        let at = actions.iter().position(|(key, ..)| *key == "clear-history").unwrap_or(actions.len());
        let mut items: Vec<native_menu::Item> = actions
            .into_iter()
            .map(|(key, title, symbol, _)| {
                let item = native_menu::Item::new(key, title, symbol);
                if matches!(key, "clear-history" | "delete-chat") { item.destructive() } else { item }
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
        let title = match chosen {
            Some(w) => format!("Chat Theme: {}", w.label()),
            None => "Chat Theme".to_string(),
        };
        items.insert(at, native_menu::Item::new("theme", title, "paintpalette").submenu(themes));
        if !native_menu::popup(window, cx, items, move |this, key, window, cx| match theme_choice(key) {
            Some(theme) => this.set_chat_theme(id, theme, cx),
            None => this.chat_menu_action(id, key, window, cx),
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
            assert_eq!(Wallpaper::from_key(w.key()), Some(w));
        }
        assert_eq!(theme_choice("mute"), None);
        assert_eq!(theme_choice("theme"), None);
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
}
