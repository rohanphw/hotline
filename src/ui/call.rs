//! One-to-one calls: the incoming-call prompt, the in-call screen and the
//! compact bar shown while a call is minimized.

use std::time::{Duration, Instant};

use gpui::{
    AnyElement, Context, Div, FontWeight, ObjectFit, Rgba, SharedString, Stateful, SystemNotification,
    Window, deferred, div, prelude::*, px, surface,
};
use serde_json::json;

use super::{Hotline, auth::drag_strip, motion, widgets::*};
use crate::{
    calls::{self, Link},
    store::{Call, CallEnd, CallState},
    theme, util,
};

/// How long the "Call ended" screen stays up before it closes itself.
const LINGER: Duration = Duration::from_millis(1600);

const ANSWER: Rgba = theme::hex(0x30d158);

/// Longest side of the picture-in-picture view of our own camera.
const PREVIEW_MAX: f32 = 220.;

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
}

fn call_tag(call_id: i32) -> String {
    format!("call-{call_id}")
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
                "invite_link": "", "duration": duration, "is_video": video || self.call.camera,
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
        self.call.camera = !self.call.camera;
        if let Some(session) = &self.call.session {
            session.set_video(self.call.camera);
        }
        if !self.call.camera {
            self.call.local_frame = None;
        }
        cx.notify();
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
                    self.call.local_frame = if self.call.camera { session.local_frame() } else { None };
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
        self.store.call = None;
        self.call = State::default();
        cx.notify();
    }

    // -- reacting to TDLib ---------------------------------------------------

    /// The store's call changed: keep timers, notifications and the engine in step.
    pub(super) fn call_changed(&mut self, cx: &mut Context<Self>) {
        let Some(call) = self.store.call.clone() else { return };
        if self.call.call_id != Some(call.id) {
            // An incoming call, or an outgoing one whose id we just learned.
            let camera = call.outgoing && self.call.camera;
            self.call = State { camera, call_id: Some(call.id), ..State::default() };
        }

        if call.is_ringing() {
            if !self.window_active && self.call.notified != Some(call.id) {
                self.call.notified = Some(call.id);
                super::bounce_dock_icon();
                let name = self.store.users.get(&call.user_id).map(|u| u.name.clone()).unwrap_or_default();
                cx.show_system_notification(SystemNotification {
                    tag: call_tag(call.id).into(),
                    title: name,
                    body: if call.video { "Incoming video call".into() } else { "Incoming call".into() },
                    actions: Vec::new(),
                });
            }
        } else if let Some(id) = self.call.notified.take() {
            cx.dismiss_system_notification(&call_tag(id)).detach();
        }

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
        if !self.call.ticking {
            self.call.ticking = true;
            cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(500)).await;
                    let live = this.update(cx, |this, cx| {
                        let live = this.store.call.as_ref().is_some_and(|call| !call.is_over());
                        if live {
                            cx.notify();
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
        window.activate_window();
        self.call.minimized = false;
        cx.notify();
    }

    /// Escape while the call screen is up tucks it away (once answered).
    pub(super) fn minimize_call(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(call) = &self.store.call else { return false };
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
                    .text_color(if matches!(call.state, CallState::Ended(CallEnd::Failed(_))) { theme::DANGER } else { theme::TEXT_DIM })
                    .child(status.clone()),
            )
            .when(self.call.remote_muted && live, |col| {
                col.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(13.))
                        .text_color(theme::TEXT_FAINT)
                        .child(icon(ic::MIC_OFF, 14., theme::TEXT_FAINT))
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
                        .bg(theme::FIELD)
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(icon(ic::LOCK, 13., theme::TEXT_FAINT))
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
                let (muted, camera) = (self.call.muted, self.call.camera);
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
                .child(
                    call_button("call-end", ic::HANGUP, if call.state == CallState::Ready { "End" } else { "Cancel" }, Tone::Danger)
                        .on_click(cx.listener(|this, _, _, cx| this.end_call(cx))),
                )
            }
        });

        let top = drag_strip().h(px(52.)).px(px(14.)).flex().items_center().justify_end().when(!ringing && !over, |bar| {
            bar.child(
                icon_button("call-minimize", ic::CHEVRON_DOWN, 32.)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.minimize_call(cx);
                    })),
            )
        });

        // With video from the other side, the picture fills the window and
        // the name moves to a caption above the controls.
        let remote = self.call.remote_frame.clone().filter(|_| live && self.call.remote_video);
        let preview = self.call.local_frame.clone().filter(|_| !over && self.call.camera).map(|frame| {
            let (width, height) = frame_size(&frame);
            let scale = (PREVIEW_MAX / width.max(height)).min(1.);
            div()
                .absolute()
                .right(px(20.))
                .bottom(px(132.))
                .w(px(width * scale))
                .h(px(height * scale))
                .bg(theme::FIELD)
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
                        .child(div().text_color(theme::TEXT_DIM).child(status.clone()))
                        .when(self.call.remote_muted, |pill| pill.child(icon(ic::MIC_OFF, 14., theme::TEXT_DIM))),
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
                    .occlude()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(theme::BG)
                    .flex()
                    .flex_col()
                    .children(picture_layer)
                    .child(top)
                    .child(motion::appear(body.size_full(), ("call-body", call.id as u64), motion::MEDIUM, 10.))
                    .children(preview),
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
            .bg(theme::RAISED)
            .border_1()
            .border_color(theme::hexa(0x30d158, 0.45))
            .shadow_lg()
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .child(icon(ic::PHONE, 15., ANSWER))
            .child(div().max_w(px(180.)).truncate().font_weight(FontWeight::MEDIUM).text_size(px(13.)).child(name))
            .child(div().text_size(px(13.)).text_color(theme::TEXT_DIM).child(status))
            .on_click(cx.listener(|this, _, _, cx| {
                this.call.minimized = false;
                cx.notify();
            }))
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
                    .bg(theme::DANGER)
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
        Tone::Danger => (theme::DANGER, gpui::white()),
        Tone::Answer => (ANSWER, gpui::white()),
    };
    div()
        .id(id)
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
        .child(div().text_size(px(12.)).line_height(px(16.)).text_color(theme::TEXT_DIM).child(label))
}
