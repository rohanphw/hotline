//! The microphone, speakers and camera calls use, and noise suppression.
//!
//! These belong to this Mac rather than to a Telegram account, so they are
//! kept in their own file beside the app's preferences and shared by every
//! account. The media engine holds a copy: choices made while a call or video
//! chat runs switch its devices at once.

use std::{path::PathBuf, sync::Mutex};

use serde_json::{Value, json};

/// A kind of device a call uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Microphone,
    Speakers,
    Camera,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::Microphone, Kind::Speakers, Kind::Camera];

    pub fn label(self) -> &'static str {
        match self {
            Kind::Microphone => "Microphone",
            Kind::Speakers => "Speakers",
            Kind::Camera => "Camera",
        }
    }

    /// The engine's number for this kind (`HC_DEVICE_*`).
    #[cfg_attr(not(calls_engine), allow(dead_code))]
    pub(super) fn code(self) -> i32 {
        match self {
            Kind::Microphone => 0,
            Kind::Speakers => 1,
            Kind::Camera => 2,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Kind::Microphone => "microphone",
            Kind::Speakers => "speakers",
            Kind::Camera => "camera",
        }
    }
}

/// A device connected to this Mac.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// CoreAudio's device UID, or the camera's unique id.
    pub id: String,
    pub name: String,
    /// The system's current default of its kind.
    pub default: bool,
}

/// A chosen device. An empty id follows the system default.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    pub id: String,
    /// The name it had when chosen, shown while it is not connected.
    pub name: String,
}

impl Choice {
    pub fn of(device: Option<&Device>) -> Choice {
        device.map(|d| Choice { id: d.id.clone(), name: d.name.clone() }).unwrap_or_default()
    }

    fn parse(value: &Value) -> Choice {
        let text = |key: &str| value[key].as_str().unwrap_or("").to_string();
        let id = text("id");
        // A name without an id means nothing; keep the default clean.
        if id.is_empty() { Choice::default() } else { Choice { id, name: text("name") } }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaPrefs {
    pub microphone: Choice,
    pub speakers: Choice,
    pub camera: Choice,
    /// Filter background noise out of the microphone.
    pub noise_suppression: bool,
}

impl Default for MediaPrefs {
    fn default() -> Self {
        MediaPrefs {
            microphone: Choice::default(),
            speakers: Choice::default(),
            camera: Choice::default(),
            noise_suppression: true,
        }
    }
}

impl MediaPrefs {
    pub fn choice(&self, kind: Kind) -> &Choice {
        match kind {
            Kind::Microphone => &self.microphone,
            Kind::Speakers => &self.speakers,
            Kind::Camera => &self.camera,
        }
    }

    /// Choose `device` for `kind`; `None` follows the system default.
    pub fn with(&self, kind: Kind, device: Option<&Device>) -> MediaPrefs {
        let mut next = self.clone();
        let slot = match kind {
            Kind::Microphone => &mut next.microphone,
            Kind::Speakers => &mut next.speakers,
            Kind::Camera => &mut next.camera,
        };
        *slot = Choice::of(device);
        next
    }

    fn parse(value: &Value) -> MediaPrefs {
        MediaPrefs {
            microphone: Choice::parse(&value[Kind::Microphone.key()]),
            speakers: Choice::parse(&value[Kind::Speakers.key()]),
            camera: Choice::parse(&value[Kind::Camera.key()]),
            noise_suppression: value["noise_suppression"].as_bool().unwrap_or(true),
        }
    }

    fn to_json(&self) -> Value {
        let mut out = json!({"noise_suppression": self.noise_suppression});
        for kind in Kind::ALL {
            let choice = self.choice(kind);
            if !choice.id.is_empty() {
                out[kind.key()] = json!({"id": choice.id, "name": choice.name});
            }
        }
        out
    }
}

/// How the current choice reads in Settings. `devices` is `None` until the
/// list of connected devices has arrived.
pub fn summary(choice: &Choice, devices: Option<&[Device]>) -> String {
    if choice.id.is_empty() {
        return match devices.and_then(|list| list.iter().find(|d| d.default)) {
            Some(device) => format!("System default ({})", device.name),
            None => "System default".into(),
        };
    }
    let name = if choice.name.is_empty() { "Unknown device" } else { choice.name.as_str() };
    match devices {
        Some(list) => match list.iter().find(|d| d.id == choice.id) {
            Some(device) => device.name.clone(),
            None => format!("{name} (not connected)"),
        },
        None => name.to_string(),
    }
}

fn path() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join(crate::theme::APP_NAME).join("call_devices.json")
}

/// The choices in effect, read from disk the first time.
static CURRENT: Mutex<Option<MediaPrefs>> = Mutex::new(None);

fn load() -> MediaPrefs {
    // Tests never read the person's real settings.
    if cfg!(test) {
        return MediaPrefs::default();
    }
    std::fs::read(path())
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .map_or_else(MediaPrefs::default, |value| MediaPrefs::parse(&value))
}

pub fn current() -> MediaPrefs {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(load).clone()
}

/// Keep new choices. Follow with `apply` to reach calls in progress.
pub fn update(prefs: MediaPrefs) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = Some(prefs.clone());
    if !cfg!(test) {
        let path = path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, prefs.to_json().to_string());
    }
}

/// Hand the engine the current choices; running calls switch devices at once.
/// Looks devices up, so run it off the UI thread. Always passes the newest
/// choices, so of several racing calls the last one leaves them in place.
pub fn apply() {
    super::engine::set_media(&current());
}

/// Connected devices of one kind. Asks CoreAudio or AVFoundation, so run it
/// off the UI thread. Empty in builds without the media engine.
pub fn list(kind: Kind) -> Vec<Device> {
    super::engine::media_devices(kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(id: &str, name: &str, default: bool) -> Device {
        Device { id: id.into(), name: name.into(), default }
    }

    #[test]
    fn choices_persist_and_default_to_the_system_with_noise_suppression() {
        assert_eq!(MediaPrefs::parse(&json!({})), MediaPrefs::default());
        assert!(MediaPrefs::default().noise_suppression);
        // Defaults are not written out, so they keep following macOS.
        assert_eq!(MediaPrefs::default().to_json(), json!({"noise_suppression": true}));

        let usb = device("AppleUSBAudioEngine:1", "USB Mic", false);
        let chosen = MediaPrefs::default()
            .with(Kind::Microphone, Some(&usb))
            .with(Kind::Camera, Some(&device("0x1420000005ac8600", "FaceTime HD Camera", true)));
        let chosen = MediaPrefs { noise_suppression: false, ..chosen };
        let saved = chosen.to_json();
        assert_eq!(saved["microphone"], json!({"id": "AppleUSBAudioEngine:1", "name": "USB Mic"}));
        assert!(saved["speakers"].is_null());
        assert_eq!(MediaPrefs::parse(&saved), chosen);

        // Back to the default forgets the device.
        let reset = chosen.with(Kind::Microphone, None);
        assert_eq!(reset.microphone, Choice::default());
        assert_eq!(reset.camera, chosen.camera);

        // Damaged entries fall back rather than naming a device that cannot be found.
        let damaged = json!({"microphone": {"name": "Ghost"}, "speakers": "x", "noise_suppression": "no"});
        assert_eq!(MediaPrefs::parse(&damaged), MediaPrefs::default());
    }

    #[test]
    fn summaries_name_the_default_and_missing_devices() {
        let list = [device("built-in", "MacBook Pro Microphone", true), device("usb", "USB Mic", false)];
        assert_eq!(summary(&Choice::default(), None), "System default");
        assert_eq!(summary(&Choice::default(), Some(&list)), "System default (MacBook Pro Microphone)");
        assert_eq!(summary(&Choice::default(), Some(&[])), "System default");

        let usb = Choice::of(Some(&list[1]));
        assert_eq!(summary(&usb, Some(&list)), "USB Mic");
        // Before the list arrives the remembered name stands in.
        assert_eq!(summary(&usb, None), "USB Mic");
        assert_eq!(summary(&usb, Some(&list[..1])), "USB Mic (not connected)");
        let nameless = Choice { id: "gone".into(), name: String::new() };
        assert_eq!(summary(&nameless, Some(&list)), "Unknown device (not connected)");
    }

    #[test]
    fn kinds_match_the_engine() {
        assert_eq!(Kind::ALL.map(Kind::code), [0, 1, 2]);
        assert_eq!(Kind::ALL.map(Kind::label), ["Microphone", "Speakers", "Camera"]);
    }

    /// Without the engine there is nothing to list, and choosing still works.
    #[cfg(not(calls_engine))]
    #[test]
    fn builds_without_the_engine_list_nothing() {
        assert!(Kind::ALL.iter().all(|kind| list(*kind).is_empty()));
        update(MediaPrefs { noise_suppression: false, ..MediaPrefs::default() });
        apply();
        assert!(!current().noise_suppression);
        update(MediaPrefs::default());
    }
}
