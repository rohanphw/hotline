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
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { auto_update: true, banners: true, dock_badge: true, dock_bounce: true, reduce_motion: false, zoom_percent: 100, twelve_hour: false, call_sounds: true, loop_stickers: true }
    }
}

fn path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(crate::theme::APP_NAME).join("prefs.json")
}

impl Prefs {
    pub fn load() -> Prefs {
        let defaults = Prefs::default();
        let Some(value) = std::fs::read(path()).ok().and_then(|b| serde_json::from_slice::<Value>(&b).ok()) else {
            return defaults;
        };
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
        }
    }

    pub fn save(&self) {
        let value = json!({
            "auto_update": self.auto_update,
            "banners": self.banners,
            "dock_badge": self.dock_badge,
            "dock_bounce": self.dock_bounce,
            "zoom_percent": self.zoom_percent,
            "twelve_hour": self.twelve_hour,
            "reduce_motion": self.reduce_motion,
            "loop_stickers": self.loop_stickers,
            "call_sounds": self.call_sounds,
        });
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, value.to_string());
    }
}
