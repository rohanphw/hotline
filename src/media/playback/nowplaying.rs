//! Music in the system's Now Playing (Control Center, the menu bar) and the
//! keyboard's media keys.
//!
//! While a track is loaded the app takes the remote commands (play, pause,
//! next, previous, scrubbing) and passes them on through a channel; when the
//! music stops it lets them go, so the keys go back to whatever else plays.
//!
//! Main thread only.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::{class, msg_send, rc::Retained, runtime::AnyObject};
use objc2_foundation::NSString;

#[link(name = "MediaPlayer", kind = "framework")]
unsafe extern "C" {
    static MPMediaItemPropertyTitle: &'static NSString;
    static MPMediaItemPropertyArtist: &'static NSString;
    static MPMediaItemPropertyPlaybackDuration: &'static NSString;
    static MPNowPlayingInfoPropertyElapsedPlaybackTime: &'static NSString;
    static MPNowPlayingInfoPropertyPlaybackRate: &'static NSString;
}

/// A command from the system.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Remote {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    /// Jump to this many seconds in.
    Seek(f64),
}

/// What the system shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub title: String,
    pub artist: String,
    pub duration: f64,
    pub position: f64,
    pub playing: bool,
}

/// MPNowPlayingPlaybackState
const PLAYING: usize = 1;
const PAUSED: usize = 2;
const STOPPED: usize = 3;

/// Holds the remote commands while alive.
pub struct NowPlaying {
    targets: Vec<(Retained<AnyObject>, Retained<AnyObject>)>,
    shown: Option<Info>,
}

fn object(string: &NSString) -> &AnyObject {
    string.as_ref()
}

impl NowPlaying {
    /// Take the media keys; commands arrive on `commands`.
    pub fn start(commands: async_channel::Sender<Remote>) -> NowPlaying {
        let mut targets = Vec::new();
        unsafe {
            let center: Retained<AnyObject> = msg_send![class!(MPRemoteCommandCenter), sharedCommandCenter];
            let mut add = |command: Retained<AnyObject>, what: fn(&AnyObject) -> Remote| {
                let commands = commands.clone();
                let block = RcBlock::new(move |event: NonNull<AnyObject>| -> isize {
                    commands.try_send(what(event.as_ref())).ok();
                    // MPRemoteCommandHandlerStatusSuccess
                    0
                });
                let _: () = msg_send![&*command, setEnabled: true];
                let target: Option<Retained<AnyObject>> = msg_send![&*command, addTargetWithHandler: &*block];
                if let Some(target) = target {
                    targets.push((command, target));
                }
            };
            add(msg_send![&*center, playCommand], |_| Remote::Play);
            add(msg_send![&*center, pauseCommand], |_| Remote::Pause);
            add(msg_send![&*center, togglePlayPauseCommand], |_| Remote::Toggle);
            add(msg_send![&*center, nextTrackCommand], |_| Remote::Next);
            add(msg_send![&*center, previousTrackCommand], |_| Remote::Previous);
            add(msg_send![&*center, changePlaybackPositionCommand], |event| {
                let seconds: f64 = msg_send![event, positionTime];
                Remote::Seek(seconds)
            });
        }
        NowPlaying { targets, shown: None }
    }

    /// Show `info`. Cheap when nothing changed that the system can't work
    /// out for itself (it advances the time on its own while playing).
    pub fn show(&mut self, info: Info) {
        if self.shown.as_ref().is_some_and(|shown| !needs_update(shown, &info)) {
            return;
        }
        unsafe {
            let dictionary: Retained<AnyObject> = msg_send![class!(NSMutableDictionary), dictionary];
            let set = |key: &NSString, value: &AnyObject| {
                let _: () = msg_send![&*dictionary, setObject: value, forKey: object(key)];
            };
            let title = NSString::from_str(&info.title);
            let artist = NSString::from_str(&info.artist);
            let number = |value: f64| -> Retained<AnyObject> { msg_send![class!(NSNumber), numberWithDouble: value] };
            set(MPMediaItemPropertyTitle, object(&title));
            if !info.artist.is_empty() {
                set(MPMediaItemPropertyArtist, object(&artist));
            }
            set(MPMediaItemPropertyPlaybackDuration, &number(info.duration));
            set(MPNowPlayingInfoPropertyElapsedPlaybackTime, &number(info.position));
            set(MPNowPlayingInfoPropertyPlaybackRate, &number(if info.playing { 1. } else { 0. }));
            let center: Retained<AnyObject> = msg_send![class!(MPNowPlayingInfoCenter), defaultCenter];
            let _: () = msg_send![&*center, setNowPlayingInfo: &*dictionary];
            let _: () = msg_send![&*center, setPlaybackState: if info.playing { PLAYING } else { PAUSED }];
        }
        self.shown = Some(info);
    }

    /// The next [`show`](Self::show) goes through whatever it holds (after
    /// a jump while playing).
    pub fn forget(&mut self) {
        self.shown = None;
    }
}

/// Whether the system's picture of the track is out of date: a different
/// track, play/pause, or a jump (the clock running on by itself is fine).
pub fn needs_update(shown: &Info, now: &Info) -> bool {
    shown.title != now.title
        || shown.artist != now.artist
        || shown.playing != now.playing
        || (shown.duration - now.duration).abs() > 0.5
        || (!now.playing && (shown.position - now.position).abs() > 0.5)
}

impl Drop for NowPlaying {
    fn drop(&mut self) {
        unsafe {
            for (command, target) in self.targets.drain(..) {
                let _: () = msg_send![&*command, removeTarget: &*target];
                let _: () = msg_send![&*command, setEnabled: false];
            }
            let center: Retained<AnyObject> = msg_send![class!(MPNowPlayingInfoCenter), defaultCenter];
            let _: () = msg_send![&*center, setNowPlayingInfo: std::ptr::null::<AnyObject>()];
            let _: () = msg_send![&*center, setPlaybackState: STOPPED];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(position: f64, playing: bool) -> Info {
        Info { title: "Tone".into(), artist: "Demo".into(), duration: 60., position, playing }
    }

    #[test]
    fn the_system_is_told_only_what_it_cannot_work_out() {
        // Time passing while playing: the system's clock keeps up.
        assert!(!needs_update(&info(1., true), &info(9., true)));
        // Pausing, a new track, a jump while paused: tell it.
        assert!(needs_update(&info(1., true), &info(1., false)));
        assert!(needs_update(&info(1., false), &info(20., false)));
        assert!(needs_update(&info(1., true), &Info { title: "Other".into(), ..info(1., true) }));
        assert!(!needs_update(&info(1., false), &info(1.2, false)));
    }
}
