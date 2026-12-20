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
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs { auto_update: true, banners: true, dock_badge: true, dock_bounce: true, reduce_motion: false }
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
            reduce_motion: flag("reduce_motion", defaults.reduce_motion),
        }
    }

    pub fn save(&self) {
        let value = json!({
            "auto_update": self.auto_update,
            "banners": self.banners,
            "dock_badge": self.dock_badge,
            "dock_bounce": self.dock_bounce,
            "reduce_motion": self.reduce_motion,
        });
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, value.to_string());
    }
}
