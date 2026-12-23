//! One-to-one calls: the incoming-call prompt, the in-call screen and the
//! compact bar shown while a call is minimized.

use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crate::theme::px;
use gpui::{
    AnyElement, Context, Div, FontWeight, ObjectFit, Rgba, SharedString, Stateful, SystemNotification,
    Window, deferred, div, prelude::*, surface,
};
use serde_json::json;

use super::{Hotline, auth::drag_strip, motion, widgets::*};
use crate::{
    calls::{self, CaptureSource, Link},
    media::tones::{self, Tone as Sound},
    store::{Call, CallEnd, CallState},
    theme, util,
};

/// How long the "Call ended" screen stays up before it closes itself.
const LINGER: Duration = Duration::from_millis(1600);

const ANSWER: Rgba = theme::hex(0x30d158);

/// Longest side of the picture-in-picture view of our own camera.
const PREVIEW_MAX: f32 = 220.;

/// The icon for screen sharing.
pub(super) const SCREEN_ICON: &str = "icons/screen-share.svg";

/// Where macOS keeps the Screen Recording permission.
const SCREEN_SETTINGS: &str = "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// macOS asked about screen recording once this session; later attempts go
/// straight to System Settings.
static SCREEN_ASKED: AtomicBool = AtomicBool::new(false);

/// The ring that fits a call's state, if any: the ringtone while an incoming
/// call waits for us, the ringback while the other side's device rings.
pub(super) fn ringing_tone(state: &CallState, outgoing: bool) -> Option<Sound> {
    match state {
        CallState::Pending { .. } if !outgoing => Some(Sound::Ringtone),
        CallState::Pending { received: true } => Some(Sound::Ringback),
        _ => None,
    }
}

fn frame_size(frame: &calls::Frame) -> (f32, f32) {
    use objc2_core_video::{CVPixelBufferGetHeight, CVPixelBufferGetWidth};
    (CVPixelBufferGetWidth(&frame.0) as f32, CVPixelBufferGetHeight(&frame.0) as f32)
}

#[derive(Default)]
pub struct State {
    /// Our microphone is muted.
    pub muted: bool,
    /// Our camera is on.
    pub camera: bool,
    /// The call screen is collapsed to a bar so the chats stay usable.
    pub minimized: bool,
    /// When audio started flowing; the duration counts from here.
    pub connected_at: Option<Instant>,
    /// The call the fields above belong to.
    call_id: Option<i32>,
    ticking: bool,
    /// A system notification for this incoming call is on screen.
    notified: Option<i32>,
    /// The media engine's side of the call, once keys are exchanged.
    session: Option<calls::Session>,
    /// Signalling that arrived before the engine was started.
    early_signaling: Vec<Vec<u8>>,
    link: Option<Link>,
    /// The other side is sending video.
    remote_video: bool,
    /// The other side muted their microphone.
    remote_muted: bool,
    remote_frame: Option<calls::Frame>,
    local_frame: Option<calls::Frame>,
    /// We are sending a screen or window instead of the camera.
    pub sharing: bool,
    /// Screens and windows offered for sharing, while the picker is open.
    picker: Option<Vec<CaptureSource>>,
    /// The hang-up chime has played for this call.
    end_sound: bool,
}

impl Hotline {
    // -- actions -------------------------------------------------------------

    pub(super) fn can_call(&self, user_id: i64) -> bool {
        (self.demo || calls::available())
            && user_id != self.store.me
            && self.store.users.get(&user_id).is_some_and(|user| !user.is_bot && !user.is_deleted)
    }

    pub(super) fn start_call(&mut self, user_id: i64, video: bool, cx: &mut Context<Self>) {
        if self.store.call.as_ref().is_some_and(|call| !call.is_over()) {
            self.call.minimized = false;
            cx.notify();
            return;
        }
        if self.group_call_active() {
            self.show_notice("Leave the video chat first.", cx);
            return;
        }
        // Forget a call that has ended but is still on screen.
        self.store.call = None;
        self.call = State { camera: video, ..State::default() };
        self.request_logged(
            json!({"@type": "createCall", "user_id": user_id, "protocol": calls::protocol(), "is_video": video}),
            cx,
        );
    }

    fn accept_call(&mut self, video: bool, cx: &mut Context<Self>) {
        let Some(call) = self.store.call.as_ref().filter(|call| call.is_ringing()) else { return };
        self.call.camera = video;
        self.request_logged(json!({"@type": "acceptCall", "call_id": call.id, "protocol": calls::protocol()}), cx);
    }

    /// Decline, cancel or hang up, whichever applies.
    pub(super) fn end_call(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.store.call.as_ref() else { return };
        if call.is_over() {
            self.clear_call(cx);
            return;
        }
        self.discard_call(call.id, call.video, false, cx);
    }

    fn discard_call(&mut self, call_id: i32, video: bool, disconnected: bool, cx: &mut Context<Self>) {
        let duration = self.call.connected_at.map_or(0, |at| at.elapsed().as_secs());
        // Stop media first; Telegram wants to know which relay carried the call.
        let relay = self.call.session.take().map_or(0, |session| session.relay_id());
        self.call.remote_frame = None;
        self.call.local_frame = None;
        self.request_logged(
            json!({
                "@type": "discardCall", "call_id": call_id, "is_disconnected": disconnected,
                "invite_link": "", "duration": duration, "is_video": video || self.call.camera || self.call.sharing,
                "connection_id": relay.to_string(),
            }),
            cx,
        );
    }

    fn toggle_call_mute(&mut self, cx: &mut Context<Self>) {
        self.call.muted = !self.call.muted;
        if let Some(session) = &self.call.session {
            session.set_muted(self.call.muted);
        }
        cx.notify();
    }

    fn toggle_call_camera(&mut self, cx: &mut Context<Self>) {
        let was_sharing = self.call.sharing;
        (self.call.camera, self.call.sharing) = camera_pressed(self.call.camera, self.call.sharing);
        if was_sharing {
            // The camera takes the place of the shared screen.
            if let Some(session) = &self.call.session {
                session.set_screen(None, self.call.camera);
            }
        } else if let Some(session) = &self.call.session {
            session.set_video(self.call.camera);
        }
        if !self.call.camera {
            self.call.local_frame = None;
        }
        cx.notify();
    }

    // -- screen sharing ------------------------------------------------------

    /// What can be shared, once macOS allows screen recording. Without that
    /// permission this explains where to give it and returns `None`.
    pub(super) fn screen_sources(&mut self, cx: &mut Context<Self>) -> Option<Vec<CaptureSource>> {
        if self.demo {
            // Nothing is captured in demo mode; sharing is only shown.
            return Some(vec![CaptureSource { key: "demo".into(), title: String::new(), window: false }]);
        }
        if !calls::screen_access(false) {
            if SCREEN_ASKED.swap(true, Ordering::Relaxed) {
                cx.open_url(SCREEN_SETTINGS);
            } else {
                // Shows macOS's own prompt the first time.
                calls::screen_access(true);
            }
            self.show_notice(
                "To share your screen, allow Hotline under System Settings › Privacy & Security › Screen & System Audio Recording, then reopen Hotline.",
                cx,
            );
            return None;
        }
        let sources = calls::capture_sources();
        if sources.is_empty() {
            self.show_notice("There's no screen to share.", cx);
            return None;
        }
        Some(sources)
    }

    fn toggle_call_screen(&mut self, cx: &mut Context<Self>) {
        if self.call.sharing {
            self.stop_call_screen(cx);
            return;
        }
        if self.call.picker.take().is_some() {
            cx.notify();
            return;
        }
        let Some(sources) = self.screen_sources(cx) else { return };
        match sources.as_slice() {
            [only] => self.share_call_screen(only.key.clone(), cx),
            _ => {
                self.call.picker = Some(sources);
                cx.notify();
            }
        }
    }

    fn share_call_screen(&mut self, key: String, cx: &mut Context<Self>) {
        self.call.picker = None;
        if self.store.call.as_ref().is_none_or(|call| call.is_over()) {
            return;
        }
        if let Some(session) = &self.call.session {
            session.set_screen(Some(&key), self.call.camera);
        }
        self.call.sharing = true;
        cx.notify();
    }

    fn stop_call_screen(&mut self, cx: &mut Context<Self>) {
        if !self.call.sharing {
            return;
        }
        self.call.sharing = false;
        if let Some(session) = &self.call.session {
            session.set_screen(None, self.call.camera);
        }
        if !self.call.camera {
            self.call.local_frame = None;
        }
        cx.notify();
    }

    /// A source was picked in the screen picker of either kind of call.
    fn pick_screen(&mut self, group: bool, key: String, cx: &mut Context<Self>) {
        if group {
            self.share_group_screen(key, cx);
        } else {
            self.share_call_screen(key, cx);
        }
    }

    // -- sounds ----------------------------------------------------------------

    /// Ring, or stop ringing, as the call's state asks.
    fn sync_call_tone(&mut self, call: &Call) {
        match ringing_tone(&call.state, call.outgoing).filter(|_| self.prefs.call_sounds) {
            Some(tone) => tones::play(tone),
            None => tones::stop_ringing(),
        }
    }

    pub(super) fn call_sound(&self, tone: Sound) {
        if self.prefs.call_sounds {
            tones::play(tone);
        }
    }

    // -- media engine --------------------------------------------------------

    /// Keys are exchanged: start audio (and video) for the call.
    fn start_media(&mut self, call: &Call, cx: &mut Context<Self>) {
        let Some(ready) = &call.ready else { return };
        let Some((session, events)) = calls::Session::start(ready, call.outgoing, self.call.camera) else {
            self.show_notice("Couldn't start audio for this call.", cx);
            self.discard_call(call.id, call.video, true, cx);
            return;
        };
        session.set_muted(self.call.muted);
        for data in self.call.early_signaling.drain(..) {
            session.receive_signaling(&data);
        }
        self.call.session = Some(session);
        self.call.link = Some(Link::Connecting);
        let call_id = call.id;
        cx.spawn(async move |this, cx| {
            while let Ok(event) = events.recv().await {
                if this.update(cx, |this, cx| this.call_event(call_id, event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn call_event(&mut self, call_id: i32, event: calls::Event, cx: &mut Context<Self>) {
        if self.call.call_id != Some(call_id) || self.call.session.is_none() {
            return;
        }
        match event {
            calls::Event::Link(link) => {
                self.call.link = Some(link);
                match link {
                    Link::Established => self.call_connected(cx),
                    Link::Failed => {
                        let video = self.store.call.as_ref().is_some_and(|call| call.video);
                        self.discard_call(call_id, video, true, cx);
                    }
                    _ => {}
                }
            }
            calls::Event::Signaling(data) => {
                use base64::Engine as _;
                let data = base64::engine::general_purpose::STANDARD.encode(data);
                self.store.td.send(json!({"@type": "sendCallSignalingData", "call_id": call_id, "data": data}));
            }
            calls::Event::RemoteMedia { audio, video } => {
                self.call.remote_muted = !audio;
                self.call.remote_video = video;
                if !video {
                    self.call.remote_frame = None;
                    if let Some(session) = &self.call.session {
                        session.clear_remote_frame();
                    }
                }
            }
            calls::Event::Frame => {
                if let Some(session) = &self.call.session {
                    self.call.remote_frame = session.remote_frame();
                    let local = self.call.camera || self.call.sharing;
                    self.call.local_frame = if local { session.local_frame() } else { None };
                }
                self.regions.notify_overlays(cx);
                return;
            }
            calls::Event::ScreenEnded => {
                if self.call.sharing {
                    self.stop_call_screen(cx);
                    self.show_notice("Screen sharing stopped.", cx);
                }
            }
        }
        cx.notify();
    }

    /// Signalling data from the other side, relayed by Telegram.
    pub(super) fn call_signaling(&mut self, call_id: i32, data: Vec<u8>) {
        if self.store.call.as_ref().is_none_or(|call| call.id != call_id) {
            return;
        }
        match &self.call.session {
            Some(session) => session.receive_signaling(&data),
            None => self.call.early_signaling.push(data),
        }
    }

    fn clear_call(&mut self, cx: &mut Context<Self>) {
        tones::stop_ringing();
        self.store.call = None;
        self.call = State::default();
        cx.notify();
    }

    pub(super) fn clear_call_notification(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.call.notified.take() {
            cx.dismiss_system_notification(&super::account_notifications::call_tag(self.account_id, id)).detach();
        }
    }

    // -- reacting to TDLib ---------------------------------------------------

    /// The store's call changed: keep timers, notifications and the engine in step.
    pub(super) fn call_changed(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.store.call.clone() else { return };
        if self.call.call_id != Some(call.id) {
            // An incoming call, or an outgoing one whose id we just learned.
            if call.is_ringing() && super::account_notifications::call_may_take_focus(self.account_active, self.app_lock.locked) {
                super::lifecycle::incoming_call(cx);
            }
            let camera = call.outgoing && self.call.camera;
            self.call = State { camera, call_id: Some(call.id), ..State::default() };
        }

        if call.is_ringing() {
            // An inactive account is not the window the user is looking at.
            if (!self.account_active || !self.window_active) && self.call.notified != Some(call.id) {
                self.call.notified = Some(call.id);
                super::bounce_dock_icon();
                let name = self.store.users.get(&call.user_id).map(|u| u.name.clone()).unwrap_or_default();
                let redact = super::account_notifications::call_identity_hidden(
                    self.account_active,
                    self.app_lock.locked,
                    self.app_lock.enabled,
                    super::app_lock::notifications_redacted(),
                );
                cx.show_system_notification(SystemNotification {
                    tag: super::account_notifications::call_tag(self.account_id, call.id).into(),
                    title: super::account_notifications::call_title(redact, name).into(),
                    body: if call.video { "Incoming video call".into() } else { "Incoming call".into() },
                    actions: Vec::new(),
                });
            }
        } else if let Some(id) = self.call.notified.take() {
            cx.dismiss_system_notification(&super::account_notifications::call_tag(self.account_id, id)).detach();
        }

        self.sync_call_tone(&call);
        match call.state {
            CallState::Ready if self.call.session.is_none() && self.call.connected_at.is_none() => {
                if calls::available() && !self.demo {
                    self.start_media(&call, cx);
                } else {
                    // Demo mode has no media: the call counts as connected at once.
                    self.call_connected(cx);
                }
            }
            CallState::HangingUp => {
                self.call.session = None;
            }
            CallState::Ended(_) => {
                self.call.session = None;
                self.call.remote_frame = None;
                self.call.local_frame = None;
                self.call.sharing = false;
                self.call.picker = None;
                // A missed or declined incoming call just stops ringing.
                if !self.call.end_sound && (self.call.connected_at.is_some() || call.outgoing) {
                    self.call.end_sound = true;
                    self.call_sound(Sound::Ended);
                }
                let id = call.id;
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LINGER).await;
                    this.update(cx, |this, cx| {
                        if this.store.call.as_ref().is_some_and(|call| call.id == id) {
                            this.clear_call(cx);
                        }
                    })
                    .ok();
                })
                .detach();
            }
            _ => {}
        }
        cx.notify();
    }

    /// Audio is flowing: start counting the duration.
    pub(super) fn call_connected(&mut self, cx: &mut Context<Self>) {
        if self.call.connected_at.is_some() {
            return;
        }
        self.call.connected_at = Some(Instant::now());
        self.call_sound(Sound::Connected);
        if !self.call.ticking {
            self.call.ticking = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    let live = this.update(cx, |this, cx| {
                        let live = this.store.call.as_ref().is_some_and(|call| !call.is_over());
                        if live {
                            this.regions.notify_overlays(cx);
                        } else {
                            this.call.ticking = false;
                        }
                        live
                    });
                    if !matches!(live, Ok(true)) {
                        return;
                    }
                }
            })
            .detach();
        }
        cx.notify();
    }

    /// A call notification was clicked: bring the call screen back.
    pub(super) fn open_call_from_notification(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !super::account_notifications::call_may_take_focus(self.account_active, self.app_lock.locked) {
            return;
        }
        window.activate_window();
        self.call.minimized = false;
        cx.notify();
    }

    /// Escape while the call screen is up tucks it away (once answered).
    pub(super) fn minimize_call(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(call) = &self.store.call else { return false };
        if self.call.picker.take().is_some() {
            cx.notify();
            return true;
        }
        if self.call.minimized || call.is_ringing() || call.is_over() {
            return false;
        }
        self.call.minimized = true;
        cx.notify();
        true
    }

    // -- rendering -----------------------------------------------------------

    fn call_status(&self, call: &Call) -> SharedString {
        match &call.state {
            CallState::Pending { .. } if !call.outgoing => {
                if call.video { "Incoming video call".into() } else { "Incoming call".into() }
            }
            CallState::Pending { received: true } => "Ringing…".into(),
            CallState::Pending { received: false } => "Calling…".into(),
            CallState::ExchangingKeys => "Connecting…".into(),
            CallState::Ready if self.call.link == Some(Link::Reconnecting) && self.call.connected_at.is_some() => {
                "Reconnecting…".into()
            }
            CallState::Ready => match self.call.connected_at {
                Some(at) => util::duration(at.elapsed().as_secs() as i32).into(),
                None => "Connecting…".into(),
            },
            CallState::HangingUp => "Ending…".into(),
            CallState::Ended(end) => match end {
                CallEnd::Declined if call.outgoing => "Declined".into(),
                CallEnd::Missed if call.outgoing => "No answer".into(),
                CallEnd::Missed => "Missed call".into(),
                CallEnd::Disconnected => "Connection lost".into(),
                CallEnd::Failed(message) => message.clone(),
                _ => "Call ended".into(),
            },
        }
    }

    pub(super) fn render_call(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let call = self.store.call.clone()?;
        if self.call.minimized {
            return Some(self.render_call_bar(&call, cx));
        }
        let user = self.store.users.get(&call.user_id);
        let name: SharedString = user.map(|u| u.name.clone()).unwrap_or_else(|| "Unknown".into());
        let picture = avatar(&self.store, user.and_then(|u| u.photo), user.map_or(0, |u| u.accent), &name, 132.);
        let status = self.call_status(&call);
        let ringing = call.is_ringing();
        let over = call.is_over();
        let live = call.state == CallState::Ready && self.call.connected_at.is_some();

        let identity = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .p(px(6.))
                    .rounded_full()
                    .border_2()
                    .border_color(if live { theme::hexa(0x30d158, 0.55) } else { theme::hexa(0xffffff, 0.08) })
                    .child(picture),
            )
            .child(div().mt(px(14.)).text_size(px(26.)).line_height(px(32.)).font_weight(FontWeight::SEMIBOLD).child(name.clone()))
            .child(
                div()
                    .text_size(px(15.))
                    .text_color(if matches!(call.state, CallState::Ended(CallEnd::Failed(_))) { theme::danger() } else { theme::text_dim() })
                    .child(status.clone()),
            )
            .when(self.call.remote_muted && live, |col| {
                col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(13.))
                        .text_color(theme::text_faint())
                        .child(icon(ic::MIC_OFF, 14., theme::text_faint()))
                        .child("Muted"),
                )
            })
            .when(!call.emojis.is_empty() && !over, |col| {
                col.child(
                    div()
                        .mt(px(12.))
                        .px(px(12.))
                        .py(px(6.))
                        .rounded_full()
                        .bg(theme::field())
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(ic::LOCK, 13., theme::text_faint()))
                        .child(div().text_size(px(15.)).child(SharedString::from(call.emojis.join(" ")))),
                )
            });

        let controls = div().flex().items_start().justify_center().gap(px(26.)).map(|row| {
            if over {
                row.h(px(84.))
            } else if ringing {
                row.child(
                    call_button("call-decline", ic::HANGUP, "Decline", Tone::Danger)
                        .on_click(cx.listener(|this, _, _, cx| this.end_call(cx))),
                )
                .child(
                    call_button("call-accept", ic::PHONE, "Accept", Tone::Answer)
                        .on_click(cx.listener(|this, _, _, cx| this.accept_call(false, cx))),
                )
                .child(
                    call_button("call-accept-video", ic::VIDEO, "Video", Tone::Answer)
                        .on_click(cx.listener(|this, _, _, cx| this.accept_call(true, cx))),
                )
            } else {
                let (muted, sharing) = (self.call.muted, self.call.sharing);
                // While a screen is shared the camera is not sent: the
                // button offers to switch to it.
                let camera = self.call.camera && !sharing;
                let can_share = live && (calls::available() || self.demo);
                row.child(
                    call_button(
                        "call-mute",
                        if muted { ic::MIC_OFF } else { ic::MIC },
                        if muted { "Unmute" } else { "Mute" },
                        if muted { Tone::On } else { Tone::Neutral },
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_call_mute(cx))),
                )
                .child(
                    call_button(
                        "call-camera",
                        if camera { ic::VIDEO } else { ic::VIDEO_OFF },
                        if camera { "Stop video" } else { "Start video" },
                        if camera { Tone::On } else { Tone::Neutral },
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_call_camera(cx))),
                )
                .when(can_share, |row| {
                    row.child(
                        call_button(
                            "call-screen",
                            SCREEN_ICON,
                            if sharing { "Stop sharing" } else { "Share screen" },
                            if sharing { Tone::On } else { Tone::Neutral },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_call_screen(cx))),
                    )
                })
                .child(
                    call_button("call-end", ic::HANGUP, if call.state == CallState::Ready { "End" } else { "Cancel" }, Tone::Danger)
                        .on_click(cx.listener(|this, _, _, cx| this.end_call(cx))),
                )
            }
        });

        let top = drag_strip().h(px(52.)).px(px(14.)).flex().items_center().justify_end().when(!ringing && !over, |bar| {
            bar.when(self.call.sharing, |bar| {
                bar.child(div().flex_1().flex().justify_center().pl(px(46.)).child(sharing_pill("call-sharing-stop", cx.listener(
                    |this, _, _, cx| this.stop_call_screen(cx),
                ))))
            })
            .child(
                icon_button("call-minimize", ic::CHEVRON_DOWN, 32.)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.minimize_call(cx);
                    })),
            )
        });

        // With video from the other side, the picture fills the window and
        // the name moves to a caption above the controls.
        let remote = self.call.remote_frame.clone().filter(|_| live && self.call.remote_video);
        let preview = self.call.local_frame.clone().filter(|_| !over && (self.call.camera || self.call.sharing)).map(|frame| {
            let (width, height) = frame_size(&frame);
            let scale = (PREVIEW_MAX / width.max(height)).min(1.);
            div()
                .absolute()
                .right(px(20.))
                .bottom(px(132.))
                .w(px(width * scale))
                .h(px(height * scale))
                .bg(theme::field())
                .border_1()
                .border_color(theme::hexa(0xffffff, 0.14))
                .shadow_lg()
                .child(surface(frame.0).size_full().object_fit(ObjectFit::Cover))
        });
        let body = div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .child(div().flex_1())
            .map(|col| match &remote {
                Some(_) => col.child(
                    div()
                        .mb(px(18.))
                        .px(px(14.))
                        .py(px(6.))
                        .rounded_full()
                        .bg(theme::hexa(0x000000, 0.55))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .child(div().font_weight(FontWeight::MEDIUM).child(name.clone()))
                        .child(div().text_color(theme::text_dim()).child(status.clone()))
                        .when(self.call.remote_muted, |pill| pill.child(icon(ic::MIC_OFF, 14., theme::text_dim()))),
                ),
                None => col.child(identity).child(div().flex_1()),
            })
            .child(controls)
            .child(div().h(px(48.)));
        let picture_layer = remote.map(|frame| {
            div().absolute().top_0().left_0().size_full().child(surface(frame.0).size_full().object_fit(ObjectFit::Contain))
        });

        Some(
            deferred(
                div()
                    .id("call")
                    .track_focus(&self.keyboard.call).tab_group()
                    .occlude()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(theme::bg())
                    .flex()
                    .flex_col()
                    .children(picture_layer)
                    .child(top)
                    .child(motion::appear(body.size_full(), ("call-body", call.id as u64), motion::MEDIUM, 10.))
                    .children(preview)
                    .children(self.call.picker.as_deref().filter(|_| live).map(|sources| screen_picker(sources, false, cx))),
            )
            .with_priority(3)
            .into_any_element(),
        )
    }

    /// The slim bar floating over the chat while the call is minimized.
    fn render_call_bar(&self, call: &Call, cx: &mut Context<Self>) -> AnyElement {
        let name: SharedString = self.store.users.get(&call.user_id).map(|u| u.name.clone()).unwrap_or_default();
        let status = self.call_status(call);
        let muted = self.call.muted;
        let bar = div()
            .id("call-bar")
            .occlude()
            .h(px(40.))
            .pl(px(14.))
            .pr(px(5.))
            .rounded_full()
            .bg(theme::raised())
            .border_1()
            .border_color(theme::hexa(0x30d158, 0.45))
            .shadow_lg()
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(icon(ic::PHONE, 15., ANSWER))
            .child(div().max_w(px(180.)).truncate().font_weight(FontWeight::MEDIUM).text_size(px(13.)).child(name))
            .child(div().text_size(px(13.)).text_color(theme::text_dim()).child(status))
            .on_click(cx.listener(|this, _, _, cx| {
                this.call.minimized = false;
                cx.notify();
            }))
            .when(self.call.sharing, |bar| {
                bar.child(
                    icon_button("call-bar-screen", SCREEN_ICON, 30.)
                        .bg(theme::hexa(0x30d158, 0.2))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.stop_call_screen(cx);
                        })),
                )
            })
            .child(
                icon_button("call-bar-mute", if muted { ic::MIC_OFF } else { ic::MIC }, 30.)
                    .when(muted, |b| b.bg(theme::hexa(0xffffff, 0.14)))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_call_mute(cx);
                    })),
            )
            .child(
                div()
                    .id("call-bar-end")
                    .size(px(30.))
                    .rounded_full()
                    .bg(theme::danger())
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|s| s.opacity(0.88))
                    .child(icon(ic::HANGUP, 16., gpui::white()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.end_call(cx);
                    })),
            );
        deferred(
            div()
                .absolute()
                .top(px(66.))
                .left(px(theme::RAIL_WIDTH + theme::SIDEBAR_WIDTH))
                .right_0()
                .flex()
                .justify_center()
                .child(motion::appear(bar, "call-bar-in", motion::FAST, -6.)),
        )
        .with_priority(3)
        .into_any_element()
    }
}

/// "You're sharing your screen", with a button to stop.
pub(super) fn sharing_pill(
    id: &'static str,
    stop: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        // Keep clicks from starting a window drag.
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .h(px(32.))
        .pl(px(12.))
        .pr(px(4.))
        .rounded_full()
        .bg(theme::hexa(0x30d158, 0.16))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.))
        .child(div().size(px(8.)).rounded_full().bg(ANSWER))
        .child(div().text_color(ANSWER).font_weight(FontWeight::MEDIUM).child("You're sharing your screen"))
        .child(
            div()
                .id(id)
                .map(crate::ui::widgets::tab_button)
                .h(px(24.))
                .px(px(10.))
                .rounded_full()
                .flex()
                .items_center()
                .bg(theme::hexa(0xffffff, 0.12))
                .cursor_pointer()
                .hover(|s| s.bg(theme::hexa(0xffffff, 0.2)))
                .active(|s| s.opacity(0.75))
                .child("Stop")
                .on_click(stop),
        )
        .into_any_element()
}

/// The list of screens and windows to share, floating above the controls.
pub(super) fn screen_picker(sources: &[CaptureSource], group: bool, cx: &mut Context<Hotline>) -> AnyElement {
    let screens = sources.iter().filter(|source| !source.window).count();
    let mut screen_index = 0;
    let rows = sources.iter().enumerate().map(|(ix, source)| {
        let label = source.label(screen_index, screens);
        if !source.window {
            screen_index += 1;
        }
        let key = source.key.clone();
        div()
            .id(("screen-source", ix))
            .flex_none()
            .map(crate::ui::widgets::tab_button)
            .h(px(38.))
            .px(px(12.))
            .rounded(px(10.))
            .flex()
            .items_center()
            .gap(px(10.))
            .cursor_pointer()
            .hover(|s| s.bg(theme::hexa(0xffffff, 0.08)))
            .active(|s| s.bg(theme::hexa(0xffffff, 0.12)))
            .child(icon(if source.window { ic::FILE } else { SCREEN_ICON }, 16., theme::text_dim()))
            .child(div().min_w_0().truncate().text_size(px(13.5)).child(label))
            .on_click(cx.listener(move |this, _, _, cx| this.pick_screen(group, key.clone(), cx)))
    });
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(52.))
        .bottom(px(150.))
        .flex()
        .items_end()
        .justify_center()
        .child(motion::appear(
            div()
                .id("screen-picker")
                .max_h_full()
                .occlude()
                .w(px(320.))
                .p(px(8.))
                .rounded(px(16.))
                .bg(theme::raised())
                .border_1()
                .border_color(theme::hexa(0xffffff, 0.08))
                .shadow_lg()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .px(px(12.))
                        .flex_none()
                        .pt(px(6.))
                        .pb(px(8.))
                        .flex()
                        .items_center()
                        .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_size(px(14.)).child("Share your screen"))
                        .child(icon_button("screen-picker-close", ic::CLOSE, 26.).on_click(cx.listener(move |this, _, _, cx| {
                            this.close_screen_picker(group, cx);
                        }))),
                )
                .child(div().id("screen-sources").min_h_0().max_h(px(300.)).overflow_y_scroll().flex().flex_col().gap(px(2.)).children(rows)),
            "screen-picker-in",
            motion::FAST,
            6.,
        ))
        .into_any_element()
}

impl Hotline {
    fn close_screen_picker(&mut self, group: bool, cx: &mut Context<Self>) {
        if group {
            self.close_group_screen_picker(cx);
        } else {
            self.call.picker = None;
            cx.notify();
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tone {
    /// A control that is off: translucent on black.
    Neutral,
    /// A control that is switched on: white.
    On,
    Danger,
    Answer,
}

/// Large round call control with a caption underneath.
pub(super) fn call_button(id: &'static str, glyph: &'static str, label: &'static str, tone: Tone) -> Stateful<Div> {
    let (bg, fg) = match tone {
        Tone::Neutral => (theme::hexa(0xffffff, 0.1), gpui::white()),
        Tone::On => (theme::hex(0xffffff), gpui::black()),
        Tone::Danger => (theme::danger(), gpui::white()),
        Tone::Answer => (ANSWER, gpui::white()),
    };
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .w(px(76.))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(8.))
        .cursor_pointer()
        .child(
            div()
                .size(px(60.))
                .rounded_full()
                .bg(bg)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(glyph, 26., fg)),
        )
        .hover(|s| s.opacity(0.88))
        .child(div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).child(label))
}

/// The camera button, from (camera, sharing) to (camera, sharing). A call
/// sends one picture: while a screen is shared the button switches to the
/// camera, rather than turning off both.
fn camera_pressed(camera: bool, sharing: bool) -> (bool, bool) {
    if sharing { (true, false) } else { (!camera, false) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_camera_button_switches_from_a_shared_screen_to_the_camera() {
        assert_eq!(camera_pressed(false, false), (true, false));
        assert_eq!(camera_pressed(true, false), (false, false));
        // Sharing, with or without the camera on before: the camera comes on.
        assert_eq!(camera_pressed(true, true), (true, false));
        assert_eq!(camera_pressed(false, true), (true, false));
    }

    #[test]
    fn calls_ring_only_while_waiting_for_an_answer() {
        let pending = |received| CallState::Pending { received };
        assert_eq!(ringing_tone(&pending(true), false), Some(Sound::Ringtone));
        assert_eq!(ringing_tone(&pending(false), false), Some(Sound::Ringtone));
        // Our own call rings back only once the other device is ringing.
        assert_eq!(ringing_tone(&pending(false), true), None);
        assert_eq!(ringing_tone(&pending(true), true), Some(Sound::Ringback));
        for state in [CallState::ExchangingKeys, CallState::Ready, CallState::HangingUp, CallState::Ended(CallEnd::Missed)] {
            assert_eq!(ringing_tone(&state, false), None);
            assert_eq!(ringing_tone(&state, true), None);
        }
    }
}
