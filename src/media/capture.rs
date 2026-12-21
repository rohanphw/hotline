//! Recording voice and video messages.
//!
//! * A voice message is Opus in an Ogg file (mono, 48 kHz, about 32 kbit/s):
//!   the microphone's audio is handed to an encoder thread, which also
//!   gathers the loudness for the waveform.
//! * A video message is a 384x384 MP4 (H.264 with AAC sound) written by the
//!   system's encoder straight from the camera, with a JPEG thumbnail.
//!
//! Nothing here touches the interface, and nothing blocks unless it says so.

mod av;
mod frame;
mod ogg;
mod opus;
mod voice;
pub mod waveform;

use std::path::{Path, PathBuf};

pub use av::{Access, Media, VideoNote, Viewfinder, access, request_access};
pub use frame::SIDE;
pub use voice::{Meter, VoiceNote, seconds};

/// Longest video message Telegram accepts.
pub const VIDEO_LIMIT_MS: u64 = 60_000;
/// Voice messages have no practical limit; an hour is where we stop.
pub const VOICE_LIMIT_MS: u64 = 60 * 60 * 1000;

/// What to do about permission before recording can start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gate {
    /// Everything needed is allowed.
    Open,
    /// The system has to ask the user about this first.
    Ask(Media),
    /// The user said no: recording is impossible until they change it in
    /// System Settings.
    Closed(Media),
}

/// Decide from the permission state of each thing a recording needs. A
/// refusal wins over a question: there is no point prompting for the camera
/// when the microphone is already refused.
pub fn gate(needs: &[(Media, Access)]) -> Gate {
    if let Some((media, _)) = needs.iter().find(|(_, access)| *access == Access::Denied) {
        return Gate::Closed(*media);
    }
    match needs.iter().find(|(_, access)| *access == Access::Undecided) {
        Some((media, _)) => Gate::Ask(*media),
        None => Gate::Open,
    }
}

/// What a recording of this kind needs access to.
pub fn needs(video: bool) -> &'static [Media] {
    if video { &[Media::Camera, Media::Microphone] } else { &[Media::Microphone] }
}

/// What to tell the user when access was refused.
pub fn denied_text(media: Media) -> &'static str {
    match media {
        Media::Microphone => {
            "Hotline can't use the microphone. Allow it in System Settings > Privacy & Security > Microphone."
        }
        Media::Camera => "Hotline can't use the camera. Allow it in System Settings > Privacy & Security > Camera.",
    }
}

/// A voice message being recorded from the microphone.
pub struct Voice {
    // Declared first so the microphone stops before the encoder goes.
    _microphone: av::Microphone,
    recording: voice::VoiceRecording,
}

impl Voice {
    /// Open the microphone and start encoding to `path`. Blocks while the
    /// microphone starts.
    pub fn start(path: &Path) -> Result<Voice, String> {
        let (recording, sink) = voice::VoiceRecording::start(path)?;
        let microphone = av::Microphone::start(sink)?;
        Ok(Voice { _microphone: microphone, recording })
    }

    pub fn meter(&self) -> std::sync::Arc<Meter> {
        self.recording.meter()
    }

    /// Stop the microphone and complete the file. Blocks briefly.
    pub fn finish(self) -> Result<VoiceNote, String> {
        let Voice { _microphone, recording } = self;
        drop(_microphone);
        recording.finish()
    }
}

/// A video message being recorded from the camera.
pub struct Video {
    camera: av::Camera,
}

impl Video {
    /// Open the camera and microphone and start recording to `path`.
    /// Blocks while the camera starts.
    pub fn start(path: &Path) -> Result<Video, String> {
        Ok(Video { camera: av::Camera::start(path)? })
    }

    pub fn viewfinder(&self) -> std::sync::Arc<Viewfinder> {
        self.camera.viewfinder()
    }

    /// Stop the camera and complete the file. Blocks until it is saved.
    pub fn finish(self) -> Result<VideoNote, String> {
        self.camera.finish()
    }
}

/// Give up on a recording. Stopping the hardware blocks for a moment, so it
/// happens on another thread; the unfinished file is deleted there.
pub fn discard<T: Send + 'static>(recording: T) {
    std::thread::spawn(move || objc2::rc::autoreleasepool(|_| drop(recording)));
}

/// A fresh file name for a recording in `directory` (which is created).
pub fn new_path(directory: &Path, extension: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(directory).map_err(|e| format!("could not prepare the recordings folder: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    Ok(directory.join(format!("{stamp}-{}.{extension}", std::process::id())))
}

/// Delete recordings that have been lying around for more than `days`: by
/// then they were sent long ago, or never will be.
pub fn sweep(directory: &Path, days: u64) {
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    let limit = std::time::Duration::from_secs(days * 86_400);
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > limit);
        let ours = matches!(entry.path().extension().and_then(|e| e.to_str()), Some("ogg" | "mp4" | "jpg" | "webp"));
        if old && ours {
            std::fs::remove_file(entry.path()).ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_gate() {
        use Access::*;
        use Media::*;
        assert_eq!(gate(&[(Microphone, Granted)]), Gate::Open);
        assert_eq!(gate(&[(Microphone, Undecided)]), Gate::Ask(Microphone));
        assert_eq!(gate(&[(Microphone, Denied)]), Gate::Closed(Microphone));
        // Video needs both; they are asked for one at a time, camera first.
        assert_eq!(gate(&[(Camera, Undecided), (Microphone, Undecided)]), Gate::Ask(Camera));
        assert_eq!(gate(&[(Camera, Granted), (Microphone, Undecided)]), Gate::Ask(Microphone));
        assert_eq!(gate(&[(Camera, Granted), (Microphone, Granted)]), Gate::Open);
        // A refusal is reported even when something else is still undecided.
        assert_eq!(gate(&[(Camera, Undecided), (Microphone, Denied)]), Gate::Closed(Microphone));
        assert_eq!(gate(&[(Camera, Denied), (Microphone, Granted)]), Gate::Closed(Camera));
        assert_eq!(needs(false), [Microphone]);
        assert_eq!(needs(true), [Camera, Microphone]);
        // The explanation says where to fix it.
        assert!(denied_text(Microphone).contains("Privacy & Security > Microphone"));
        assert!(denied_text(Camera).contains("Privacy & Security > Camera"));
    }

    #[test]
    fn old_recordings_are_swept() {
        let dir = std::env::temp_dir().join(format!("hotline-sweep-{}", std::process::id()));
        let path = new_path(&dir, "ogg").unwrap();
        assert_eq!(path.extension().unwrap(), "ogg");
        std::fs::write(&path, b"x").unwrap();
        std::fs::write(dir.join("keep.txt"), b"x").unwrap();
        // Fresh files stay.
        sweep(&dir, 3);
        assert!(path.exists());
        // With no grace period at all the recording goes; other files stay.
        std::thread::sleep(std::time::Duration::from_millis(20));
        sweep(&dir, 0);
        assert!(!path.exists());
        assert!(dir.join("keep.txt").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
