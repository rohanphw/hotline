//! Extra video chat controls: raising a hand when an admin has muted us,
//! recording (admins), and choosing what to receive from a broadcast.

use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, div, prelude::*};
use serde_json::{Value, json};

use super::{Hotline, sender_json};
use crate::{
    store::{Participant, Sender},
    theme::{self, px},
    ui::widgets::tab_button,
};

pub(super) const RECORDING: gpui::Rgba = theme::hex(0xff453a);

/// A popover open over the video chat screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Menu {
    Record,
    Stream,
}

/// How a broadcast's video is fetched.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Quality {
    #[default]
    Full,
    Medium,
    Low,
    /// No video segments at all.
    AudioOnly,
}

impl Quality {
    fn json(self) -> Value {
        let kind = match self {
            Quality::Full | Quality::AudioOnly => "groupCallVideoQualityFull",
            Quality::Medium => "groupCallVideoQualityMedium",
            Quality::Low => "groupCallVideoQualityThumbnail",
        };
        json!({"@type": kind})
    }

    fn label(self) -> &'static str {
        match self {
            Quality::Full => "Best quality",
            Quality::Medium => "Medium quality",
            Quality::Low => "Low quality",
            Quality::AudioOnly => "Audio only",
        }
    }
}

/// What to receive from a broadcast: a video channel (when it has several)
/// and a quality.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct StreamChoice {
    pub quality: Quality,
    /// A video channel picked by the user; `None` follows the first one.
    pub channel: Option<i64>,
}

impl StreamChoice {
    pub(super) fn quality_json(self) -> Value {
        self.quality.json()
    }
}

/// The separate video channels a broadcast currently offers, in order.
pub(super) fn video_channels(streams: &Value) -> Vec<i64> {
    let mut ids: Vec<i64> = streams["streams"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["channel_id"].as_i64())
        .filter(|id| *id > 0)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// Fetch one complete segment behind the live edge, from the chosen video
/// channel when it is still offered. RTMP may put both tracks in channel
/// zero; listener audio can have a separate video channel. Audio only drops
/// a separate video channel (a combined one can't be split).
pub(super) fn stream_window(streams: &Value, choice: StreamChoice) -> Option<(i64, i64, Option<i64>, Option<i64>)> {
    let list = streams["streams"].as_array()?;
    let audio = list.iter().find(|s| s["channel_id"] == 0);
    let is_video = |s: &&Value| s["channel_id"].as_i64().is_some_and(|id| id > 0);
    let video = choice
        .channel
        .and_then(|wanted| list.iter().filter(is_video).find(|s| s["channel_id"] == wanted))
        .or_else(|| list.iter().find(is_video));
    let first = audio.or(video)?;
    let scale = first["scale"].as_i64().filter(|s| matches!(s, 0 | 1))?;
    let duration = 1000 >> scale;
    let end = first["time_offset"].as_i64()?.min(video.and_then(|s| s["time_offset"].as_i64()).unwrap_or(i64::MAX));
    let video_id = video.and_then(|s| s["channel_id"].as_i64()).filter(|_| choice.quality != Quality::AudioOnly || audio.is_none());
    (end >= duration).then(|| (end / duration * duration - duration, scale, audio.map(|_| 0), video_id))
}

/// What the microphone button does for us right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MicAction {
    Toggle,
    RaiseHand,
    LowerHand,
}

/// An admin muted us: we can only ask to speak, or take the request back.
pub(super) fn mic_action(locally_muted: bool, me: Option<&Participant>) -> MicAction {
    match me {
        Some(me) if locally_muted && me.muted && !me.can_unmute_self => {
            if me.hand_raised { MicAction::LowerHand } else { MicAction::RaiseHand }
        }
        _ => MicAction::Toggle,
    }
}

pub(super) fn hand_request(call_id: i32, participant: Sender, raised: bool) -> Value {
    json!({
        "@type": "toggleGroupCallParticipantIsHandRaised", "group_call_id": call_id,
        "participant_id": sender_json(participant), "is_hand_raised": raised,
    })
}

pub(super) fn allow_to_speak_request(call_id: i32, participant: Sender) -> Value {
    json!({
        "@type": "toggleGroupCallParticipantIsMuted", "group_call_id": call_id,
        "participant_id": sender_json(participant), "is_muted": false,
    })
}

/// Recording kinds offered to admins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RecordKind {
    Audio,
    Landscape,
    Portrait,
}

pub(super) fn start_recording_request(call_id: i32, title: &str, kind: RecordKind) -> Value {
    json!({
        "@type": "startGroupCallRecording", "group_call_id": call_id,
        "title": crate::calls::requests::clean_title(title),
        "record_video": kind != RecordKind::Audio,
        "use_portrait_orientation": kind == RecordKind::Portrait,
    })
}

pub(super) fn end_recording_request(call_id: i32) -> Value {
    json!({"@type": "endGroupCallRecording", "group_call_id": call_id})
}

/// The top bar's label while TDLib reports a recording.
pub(super) fn recording_label(record_duration: i32, video: bool) -> Option<SharedString> {
    (record_duration > 0).then(|| if video { "Recording video".into() } else { "Recording".into() })
}

impl Hotline {
    /// Raise or lower our hand; only meaningful while an admin has muted us.
    pub(super) fn toggle_group_hand(&mut self, raise: bool, cx: &mut Context<Self>) {
        let Some(active) = self.group_call.active.as_ref().filter(|active| active.joined) else { return };
        let call_id = active.call_id;
        let me = self
            .store
            .group_participants
            .get(&call_id)
            .and_then(|list| list.iter().find(|p| p.is_me))
            .map_or(Sender::User(self.store.me), |me| me.id);
        let request = self.store.td.request(hand_request(call_id, me, raise));
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                // Only for the same call on the same account.
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.in_group_call(call_id) {
                    return;
                }
                match result {
                    Ok(_) if raise => this.show_notice("Hand raised. Admins can let you speak.", cx),
                    Ok(_) => {}
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Admins: let a participant with a raised hand speak.
    pub(super) fn allow_group_speaker(&mut self, participant: Sender, cx: &mut Context<Self>) {
        let Some(active) = self.group_call.active.as_ref() else { return };
        self.request_logged(allow_to_speak_request(active.call_id, participant), cx);
    }

    pub(super) fn toggle_group_menu(&mut self, menu: Menu, cx: &mut Context<Self>) {
        let Some(active) = self.group_call.active.as_mut() else { return };
        active.menu = if active.menu == Some(menu) { None } else { Some(menu) };
        active.picker = None;
        cx.notify();
    }

    pub(super) fn close_group_menu(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.group_call.active.as_mut().and_then(|active| active.menu.take()).is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    fn start_group_recording(&mut self, kind: RecordKind, cx: &mut Context<Self>) {
        let Some(active) = self.group_call.active.as_mut() else { return };
        active.menu = None;
        if active.record_busy {
            return;
        }
        let call_id = active.call_id;
        let Some(call) = self.store.group_calls.get(&call_id).filter(|call| call.can_be_managed) else { return };
        if call.record_duration > 0 {
            return;
        }
        active.record_busy = true;
        let request = self.store.td.request(start_recording_request(call_id, &call.title, kind));
        self.finish_record_request(call_id, request, cx);
    }

    /// The first press arms the button; a second within a few seconds stops.
    fn stop_group_recording(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.group_call.active.as_mut() else { return };
        if active.record_busy {
            return;
        }
        let call_id = active.call_id;
        if !active.stop_record_armed {
            active.stop_record_armed = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(std::time::Duration::from_secs(4)).await;
                this.update(cx, |this, cx| {
                    if let Some(active) = this.group_call.active.as_mut().filter(|active| active.call_id == call_id) {
                        active.stop_record_armed = false;
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
            cx.notify();
            return;
        }
        active.stop_record_armed = false;
        active.record_busy = true;
        let request = self.store.td.request(end_recording_request(call_id));
        self.finish_record_request(call_id, request, cx);
    }

    fn finish_record_request(
        &mut self,
        call_id: i32,
        request: impl std::future::Future<Output = Result<Value, crate::td::TdError>> + 'static,
        cx: &mut Context<Self>,
    ) {
        let td = self.store.td.clone();
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) {
                    return;
                }
                let Some(active) = this.group_call.active.as_mut().filter(|active| active.call_id == call_id) else {
                    return;
                };
                active.record_busy = false;
                match result {
                    // TDLib follows with updateGroupCall; ask in case it is late.
                    Ok(_) => this.store.td.send(json!({"@type": "getGroupCall", "group_call_id": call_id})),
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn pick_stream(&mut self, choice: StreamChoice, cx: &mut Context<Self>) {
        let Some(active) = self.group_call.active.as_mut() else { return };
        active.stream_choice = choice;
        active.menu = None;
        cx.notify();
    }

    /// The recording indicator or button in the top bar, if any.
    pub(super) fn render_record_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.group_call.active.as_ref()?;
        let call = self.store.group_calls.get(&active.call_id)?;
        let recording = recording_label(call.record_duration, call.video_recorded);
        let manage = call.can_be_managed && active.joined;
        if recording.is_none() && !manage {
            return None;
        }
        let armed = active.stop_record_armed;
        let busy = active.record_busy;
        let label: SharedString = match &recording {
            Some(_) if armed => "Click again to stop".into(),
            Some(label) => label.clone(),
            None => "Record".into(),
        };
        let pill = div()
            .id("group-record")
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .h(px(30.))
            .px(px(12.))
            .mr(px(6.))
            .rounded_full()
            .flex()
            .items_center()
            .gap(px(6.))
            .text_size(px(13.))
            .font_weight(FontWeight::MEDIUM)
            .map(|pill| match (&recording, armed) {
                (Some(_), true) => pill.bg(RECORDING).text_color(gpui::white()),
                (Some(_), false) => pill.bg(theme::hexa(0xff453a, 0.16)).text_color(RECORDING),
                (None, _) => pill.bg(theme::overlay(0.08)).text_color(theme::text()),
            })
            .when(busy, |pill| pill.opacity(0.6))
            .child(div().size(px(8.)).rounded_full().bg(if armed { gpui::white() } else { gpui::Hsla::from(RECORDING) }))
            .child(label);
        if !manage {
            return Some(pill.into_any_element());
        }
        let stop = recording.is_some();
        Some(
            pill.map(tab_button)
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .active(|s| s.opacity(0.7))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if stop {
                        this.stop_group_recording(cx);
                    } else {
                        this.toggle_group_menu(Menu::Record, cx);
                    }
                }))
                .into_any_element(),
        )
    }

    /// The broadcast quality button in the top bar, while watching one.
    pub(super) fn render_stream_pill(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.group_call.active.as_ref().filter(|active| active.stream.is_some())?;
        let label = active.stream_choice.quality.label();
        Some(
            div()
                .id("group-stream-quality")
                .map(tab_button)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .h(px(30.))
                .px(px(12.))
                .mr(px(6.))
                .rounded_full()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .bg(theme::overlay(0.08))
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .child(label)
                .child(crate::ui::widgets::icon(crate::ui::widgets::ic::CHEVRON_DOWN, 13., theme::text_dim()))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_group_menu(Menu::Stream, cx)))
                .into_any_element(),
        )
    }

    /// The open popover with a click-away backdrop.
    pub(super) fn render_group_menu(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active = self.group_call.active.as_ref().filter(|active| !active.minimized)?;
        let menu = active.menu?;
        let mut rows: Vec<AnyElement> = Vec::new();
        let row = |id: SharedString, label: SharedString, on: bool| {
            div()
                .id(id)
                .map(tab_button)
                .h(px(34.))
                .px(px(12.))
                .rounded(px(8.))
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .text_size(px(13.5))
                .hover(|s| s.bg(theme::overlay(0.07)))
                .when(on, |row| row.bg(theme::accent_soft()))
                .child(div().flex_1().child(label))
        };
        let heading = |text: &'static str| {
            div()
                .px(px(12.))
                .pt(px(6.))
                .pb(px(4.))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_faint())
                .child(text)
                .into_any_element()
        };
        match menu {
            Menu::Record => {
                rows.push(heading("START RECORDING"));
                for (key, label, kind) in [
                    ("record-audio", "Audio only", RecordKind::Audio),
                    ("record-landscape", "Video, landscape", RecordKind::Landscape),
                    ("record-portrait", "Video, portrait", RecordKind::Portrait),
                ] {
                    rows.push(
                        row(key.into(), label.into(), false)
                            .on_click(cx.listener(move |this, _, _, cx| this.start_group_recording(kind, cx)))
                            .into_any_element(),
                    );
                }
                rows.push(
                    div()
                        .px(px(12.))
                        .pt(px(4.))
                        .pb(px(6.))
                        .max_w(px(230.))
                        .text_size(px(11.5))
                        .text_color(theme::text_faint())
                        .child("Telegram saves the recording to your Saved Messages.")
                        .into_any_element(),
                );
            }
            Menu::Stream => {
                let choice = active.stream_choice;
                let channels = active.stream_channels.clone();
                rows.push(heading("QUALITY"));
                let mut qualities = vec![Quality::Full, Quality::Medium, Quality::Low];
                // Audio can only be kept on its own when video has its own channel.
                if !channels.is_empty() {
                    qualities.push(Quality::AudioOnly);
                }
                for quality in qualities {
                    let next = StreamChoice { quality, ..choice };
                    rows.push(
                        row(format!("stream-q-{quality:?}").into(), quality.label().into(), choice.quality == quality)
                            .on_click(cx.listener(move |this, _, _, cx| this.pick_stream(next, cx)))
                            .into_any_element(),
                    );
                }
                if channels.len() > 1 && choice.quality != Quality::AudioOnly {
                    rows.push(heading("VIDEO"));
                    let current = choice.channel.filter(|id| channels.contains(id)).or(channels.first().copied());
                    for (ix, id) in channels.iter().copied().enumerate() {
                        let next = StreamChoice { channel: Some(id), ..choice };
                        rows.push(
                            row(format!("stream-c-{id}").into(), format!("Stream {}", ix + 1).into(), current == Some(id))
                                .on_click(cx.listener(move |this, _, _, cx| this.pick_stream(next, cx)))
                                .into_any_element(),
                        );
                    }
                }
            }
        }
        let card = div()
            .id("group-call-menu")
            .occlude()
            .absolute()
            .top(px(48.))
            .right(px(52.))
            .min_w(px(210.))
            .p(px(6.))
            .rounded(px(12.))
            .bg(theme::raised())
            .border_1()
            .border_color(theme::edge())
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(1.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(rows);
        Some(
            div()
                .id("group-call-menu-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.close_group_menu(cx);
                }))
                .child(card)
                .into_any_element(),
        )
    }

    /// The raised-hand badge on a participant's tile; admins can click it to
    /// let them speak.
    pub(super) fn hand_badge(&self, participant: &Participant, manage: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !participant.hand_raised {
            return None;
        }
        let allow = manage && !participant.is_me && participant.can_be_unmuted_for_all;
        let id = participant.id;
        let key = match id {
            Sender::User(id) | Sender::Chat(id) => id,
        };
        let badge = div()
            .id(("group-hand", key as u64))
            .absolute()
            .top(px(10.))
            .right(px(10.))
            .h(px(26.))
            .px(px(9.))
            .rounded_full()
            .bg(theme::hexa(0x000000, 0.6))
            .flex()
            .items_center()
            .gap(px(5.))
            .text_size(px(12.5))
            .child("✋")
            .when(allow, |badge| badge.child("Allow to speak"));
        Some(if allow {
            badge
                .map(tab_button)
                .cursor_pointer()
                .hover(|s| s.bg(theme::hexa(0x000000, 0.75)))
                .on_click(cx.listener(move |this, _, _, cx| this.allow_group_speaker(id, cx)))
                .into_any_element()
        } else {
            badge.into_any_element()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn me(muted: bool, can_unmute: bool, hand: bool) -> Participant {
        let mut store = crate::store::Store::new(crate::td::Td::start_demo().0);
        let update = json!({"@type": "updateGroupCallParticipant", "group_call_id": 4, "participant": {
            "participant_id": {"@type": "messageSenderUser", "user_id": 1}, "order": "1", "is_current_user": true,
            "is_muted_for_all_users": muted, "can_unmute_self": can_unmute, "is_hand_raised": hand,
            "can_be_unmuted_for_all_users": true,
        }});
        store.apply(&update, &mut crate::store::Changes::default());
        store.group_participants.remove(&4).unwrap().remove(0)
    }

    #[test]
    fn the_mic_button_asks_to_speak_only_when_an_admin_muted_us() {
        let parsed = me(true, false, true);
        assert!(parsed.hand_raised && parsed.can_be_unmuted_for_all);
        assert_eq!(mic_action(true, Some(&me(true, false, false))), MicAction::RaiseHand);
        assert_eq!(mic_action(true, Some(&me(true, false, true))), MicAction::LowerHand);
        // Muted by ourselves: a plain toggle.
        assert_eq!(mic_action(true, Some(&me(true, true, false))), MicAction::Toggle);
        // Speaking already, or not yet listed.
        assert_eq!(mic_action(false, Some(&me(true, false, false))), MicAction::Toggle);
        assert_eq!(mic_action(true, None), MicAction::Toggle);

        let raise = hand_request(9, Sender::User(1), true);
        assert_eq!(raise["@type"], "toggleGroupCallParticipantIsHandRaised");
        assert_eq!(raise["participant_id"]["user_id"], 1);
        assert_eq!(raise["is_hand_raised"], true);
        let allow = allow_to_speak_request(9, Sender::Chat(-5));
        assert_eq!((allow["participant_id"]["chat_id"].as_i64(), allow["is_muted"].as_bool()), (Some(-5), Some(false)));
    }

    #[test]
    fn recording_requests_and_state() {
        let audio = start_recording_request(3, "  Standup  ", RecordKind::Audio);
        assert_eq!(audio["@type"], "startGroupCallRecording");
        assert_eq!((audio["record_video"].as_bool(), audio["use_portrait_orientation"].as_bool()), (Some(false), Some(false)));
        assert_eq!(audio["title"], "Standup");
        let portrait = start_recording_request(3, "", RecordKind::Portrait);
        assert_eq!((portrait["record_video"].as_bool(), portrait["use_portrait_orientation"].as_bool()), (Some(true), Some(true)));
        assert_eq!(end_recording_request(3)["@type"], "endGroupCallRecording");

        assert_eq!(recording_label(0, false), None);
        assert_eq!(recording_label(5, false).as_deref(), Some("Recording"));
        assert_eq!(recording_label(5, true).as_deref(), Some("Recording video"));

        let mut store = crate::store::Store::new(crate::td::Td::start_demo().0);
        let id = store.apply_group_call(&json!({"id": 8, "is_active": true, "record_duration": 12, "is_video_recorded": true}));
        assert_eq!((store.group_calls[&id].record_duration, store.group_calls[&id].video_recorded), (12, true));
        let id = store.apply_group_call(&json!({"id": 8, "is_active": true}));
        assert_eq!(store.group_calls[&id].record_duration, 0);
    }

    #[test]
    fn a_chosen_broadcast_channel_and_quality_are_followed() {
        let streams = json!({"streams": [
            {"channel_id": 0, "scale": 0, "time_offset": 8000},
            {"channel_id": 4, "scale": 0, "time_offset": 7900},
            {"channel_id": 2, "scale": 0, "time_offset": 9000},
        ]});
        assert_eq!(video_channels(&streams), [2, 4]);
        // By default the first listed video channel.
        assert_eq!(stream_window(&streams, StreamChoice::default()), Some((6000, 0, Some(0), Some(4))));
        let pick = StreamChoice { channel: Some(2), ..StreamChoice::default() };
        assert_eq!(stream_window(&streams, pick), Some((7000, 0, Some(0), Some(2))));
        // A channel that went away falls back to what is there.
        let gone = StreamChoice { channel: Some(9), ..StreamChoice::default() };
        assert_eq!(stream_window(&streams, gone), Some((6000, 0, Some(0), Some(4))));
        // Audio only skips a separate video channel...
        let audio = StreamChoice { quality: Quality::AudioOnly, channel: None };
        assert_eq!(stream_window(&streams, audio), Some((6000, 0, Some(0), None)));
        // ...but a broadcast with only video channels keeps playing.
        let video_only = json!({"streams": [{"channel_id": 3, "scale": 1, "time_offset": 2600}]});
        assert_eq!(stream_window(&video_only, audio), Some((2000, 1, None, Some(3))));

        assert_eq!(StreamChoice { quality: Quality::Low, channel: None }.quality_json()["@type"], "groupCallVideoQualityThumbnail");
        assert_eq!(StreamChoice { quality: Quality::Medium, channel: None }.quality_json()["@type"], "groupCallVideoQualityMedium");
        assert_eq!(StreamChoice::default().quality_json()["@type"], "groupCallVideoQualityFull");
        assert!(video_channels(&json!({"streams": [{"channel_id": 0}]})).is_empty());
    }
}
