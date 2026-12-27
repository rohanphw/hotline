//! Local preferences that aren't part of the Telegram account.

use std::path::PathBuf;

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// Check for, download and install new versions automatically.
    pub auto_update: bool,
    /// Show system notification banners for new messages.
    pub banners: bool,
    /// Show the unread count on the Dock icon.
    pub dock_badge: bool,
    /// Bounce the Dock icon when a message arrives in the background.
    pub dock_bounce: bool,
    /// Turn off interface animations.
    pub reduce_motion: bool,
    pub zoom_percent: u16,
    pub twelve_hour: bool,
    /// Animated stickers loop a few times (off: they play once).
    pub loop_stickers: bool,
    /// Play the ringtone and other call sounds.
    pub call_sounds: bool,
    /// Double-clicking a message sends the quick reaction (off: it replies).
    pub double_click_reacts: bool,
    /// While Hotline is the default app for tg:// links, ask which app opens each one.
    pub ask_link_app: bool,
    /// Light, dark or follow macOS.
    pub appearance: crate::theme::Appearance,
    pub accent: crate::theme::Accent,
    /// Wallpapers, chat themes, bubble shape and text size, per account.
    pub chat_style: crate::ui::appearance::Looks,
    /// Which photos, videos and files download without being opened.
    pub auto_download: crate::store::downloads::AutoDownload,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { auto_update: true, banners: true, dock_badge: true, dock_bounce: true, reduce_motion: false, zoom_percent: 100, twelve_hour: false, call_sounds: true, loop_stickers: true, double_click_reacts: false, ask_link_app: false, appearance: Default::default(), accent: Default::default(), chat_style: Default::default(), auto_download: Default::default() }
    }
}

fn path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(crate::theme::APP_NAME).join("prefs.json")
}

impl Prefs {
    pub fn load() -> Prefs {
        std::fs::read(path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()).map_or_else(Prefs::default, |v| Prefs::parse(&v))
    }

    fn parse(value: &Value) -> Prefs {
        let defaults = Prefs::default();
        let flag = |name: &str, default: bool| value[name].as_bool().unwrap_or(default);
        Prefs {
            auto_update: flag("auto_update", defaults.auto_update),
            banners: flag("banners", defaults.banners),
            dock_badge: flag("dock_badge", defaults.dock_badge),
            dock_bounce: flag("dock_bounce", defaults.dock_bounce),
            zoom_percent: crate::theme::zoom_percent(value["zoom_percent"].as_i64().unwrap_or(100)),
            twelve_hour: flag("twelve_hour", defaults.twelve_hour),
            reduce_motion: flag("reduce_motion", defaults.reduce_motion),
            loop_stickers: flag("loop_stickers", defaults.loop_stickers),
            call_sounds: flag("call_sounds", defaults.call_sounds),
            double_click_reacts: flag("double_click_reacts", defaults.double_click_reacts),
            ask_link_app: flag("ask_link_app", defaults.ask_link_app),
            appearance: value["appearance"].as_str().and_then(crate::theme::Appearance::from_key).unwrap_or(defaults.appearance),
            accent: value["accent"].as_str().and_then(crate::theme::Accent::from_key).unwrap_or(defaults.accent),
            chat_style: crate::ui::appearance::Looks::from_json(&value["chat_style"]),
            auto_download: crate::store::downloads::AutoDownload::from_json(&value["auto_download"]),
        }
    }

    pub fn save(&self) {
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, self.to_json().to_string());
    }

    fn to_json(&self) -> Value {
        json!({
            "auto_update": self.auto_update,
            "banners": self.banners,
            "dock_badge": self.dock_badge,
            "dock_bounce": self.dock_bounce,
            "zoom_percent": self.zoom_percent,
            "twelve_hour": self.twelve_hour,
            "reduce_motion": self.reduce_motion,
            "loop_stickers": self.loop_stickers,
            "call_sounds": self.call_sounds,
            "double_click_reacts": self.double_click_reacts,
            "ask_link_app": self.ask_link_app,
            "appearance": self.appearance.key(),
            "accent": self.accent.key(),
            "chat_style": self.chat_style.to_json(),
            "auto_download": self.auto_download.to_json(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_click_replies_unless_reactions_were_chosen() {
        // Files written before the preference existed keep replying.
        let old = json!({"twelve_hour": true});
        assert!(!Prefs::parse(&old).double_click_reacts);
        assert!(Prefs::parse(&old).twelve_hour);
        assert!(!Prefs::default().double_click_reacts);
        let chosen = Prefs { double_click_reacts: true, ..Prefs::default() };
        assert_eq!(Prefs::parse(&chosen.to_json()), chosen);
    }

    #[test]
    fn links_open_without_asking_unless_that_was_chosen() {
        assert!(!Prefs::parse(&json!({"twelve_hour": true})).ask_link_app);
        assert!(!Prefs::parse(&json!({"ask_link_app": "yes"})).ask_link_app);
        let chosen = Prefs { ask_link_app: true, ..Prefs::default() };
        assert_eq!(Prefs::parse(&chosen.to_json()), chosen);
    }

    #[test]
    fn appearance_and_accent_persist_and_default_to_dark_blue() {
        use crate::theme::{Accent, Appearance};
        let old = json!({"twelve_hour": true});
        assert_eq!((Prefs::parse(&old).appearance, Prefs::parse(&old).accent), (Appearance::Dark, Accent::Blue));
        let unknown = json!({"appearance": "sepia", "accent": 3});
        assert_eq!((Prefs::parse(&unknown).appearance, Prefs::parse(&unknown).accent), (Appearance::Dark, Accent::Blue));
        let chosen = Prefs { appearance: Appearance::System, accent: Accent::Teal, ..Prefs::default() };
        assert_eq!(chosen.to_json()["appearance"], "system");
        assert_eq!(Prefs::parse(&chosen.to_json()), chosen);
    }

    #[test]
    fn auto_download_rules_persist_and_default_to_photos_only() {
        use crate::store::{Scope, downloads::{AutoDownload, Kind}};
        // Files written before the rules existed keep downloading photos only.
        let old = Prefs::parse(&json!({"twelve_hour": true}));
        assert_eq!(old.auto_download, AutoDownload::default());
        assert!(old.auto_download.allows(Kind::Photo, Scope::Group, 0));
        assert!(!old.auto_download.allows(Kind::Video, Scope::Private, 1));
        let chosen = Prefs {
            auto_download: AutoDownload::default().with_chat(Kind::Video, Scope::Private, true).with_limit(Kind::Video, 50 * 1024 * 1024),
            ..Prefs::default()
        };
        assert_eq!(Prefs::parse(&chosen.to_json()), chosen);
    }

    #[test]
    fn chat_style_persists_per_account_beside_light_and_dark() {
        use crate::ui::appearance::{Shape, Wallpaper};
        assert_eq!(Prefs::parse(&json!({"twelve_hour": true})).chat_style, Default::default());
        let mut chosen = Prefs::default();
        chosen.chat_style.edit(7, |a| {
            a.wallpaper = Wallpaper::Meadow;
            a.shape = Shape::Sharp;
            a.text = 17;
            a.chats.insert(-100, Wallpaper::Rose);
        });
        let saved = chosen.to_json();
        // Its own key: the light/dark choice keeps "appearance".
        assert!(saved["appearance"].is_string());
        let back = Prefs::parse(&saved);
        assert_eq!(back, chosen);
        assert_eq!(back.chat_style.look(7, -100).wallpaper, Wallpaper::Rose);
        assert_eq!(back.chat_style.look(8, -100).wallpaper, Wallpaper::Plain);
    }
}
