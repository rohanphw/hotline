//! Settings for calls on this Mac: microphone, speakers, camera and noise
//! suppression. Choices apply to calls and video chats already running.

use gpui::{AnyElement, Context, SharedString, div, prelude::*};

use super::view::{row, section, switch, titled};
use crate::{
    calls::devices::{self, Device, Kind, MediaPrefs},
    theme,
    theme::px,
    ui::{Hotline, widgets::*},
};

#[derive(Default)]
pub struct State {
    /// Connected devices, by `Kind::ALL` order, once listed.
    lists: Option<[Vec<Device>; 3]>,
    /// Bumped by every listing, so only the latest answer lands.
    seq: u64,
    /// The device kind whose choices are shown.
    picking: Option<Kind>,
    /// The noise suppression knob slides after a flip.
    slide: Option<u64>,
    slide_seq: u64,
}

fn index(kind: Kind) -> usize {
    Kind::ALL.iter().position(|k| *k == kind).unwrap_or(0)
}

impl Hotline {
    /// List connected devices off the UI thread.
    pub(super) fn load_call_devices(&mut self, cx: &mut Context<Self>) {
        if !crate::calls::available() {
            return;
        }
        let state = &mut self.settings.call_devices;
        state.seq += 1;
        // Only a fresh flip animates the switch.
        state.slide = None;
        let seq = state.seq;
        cx.spawn(async move |this, cx| {
            let lists = cx.background_executor().spawn(async move { Kind::ALL.map(devices::list) }).await;
            this.update(cx, |this, cx| {
                let state = &mut this.settings.call_devices;
                if state.seq != seq {
                    return;
                }
                state.lists = Some(lists);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Escape and leaving Settings close the open list first.
    pub(super) fn close_call_device_picker(&mut self, cx: &mut Context<Self>) -> bool {
        if self.settings.call_devices.picking.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    fn toggle_call_device_picker(&mut self, kind: Kind, cx: &mut Context<Self>) {
        let state = &mut self.settings.call_devices;
        state.picking = if state.picking == Some(kind) { None } else { Some(kind) };
        if state.picking.is_some() {
            // Catch devices plugged in or out since the page opened.
            self.load_call_devices(cx);
        }
        cx.notify();
    }

    /// Keep the choices and switch running calls over in the background.
    fn set_call_media(&mut self, prefs: MediaPrefs, cx: &mut Context<Self>) {
        devices::update(prefs);
        cx.background_executor().spawn(async move { devices::apply() }).detach();
        cx.notify();
    }

    fn choose_call_device(&mut self, kind: Kind, device: Option<Device>, cx: &mut Context<Self>) {
        self.settings.call_devices.picking = None;
        let next = devices::current().with(kind, device.as_ref());
        self.set_call_media(next, cx);
    }

    fn flip_noise_suppression(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.settings.call_devices;
        state.slide_seq += 1;
        state.slide = Some(state.slide_seq);
        let current = devices::current();
        self.set_call_media(MediaPrefs { noise_suppression: !current.noise_suppression, ..current }, cx);
    }

    /// Microphone, speakers, camera and noise suppression. Nothing in builds
    /// that cannot call.
    pub(super) fn call_devices_section(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !crate::calls::available() {
            return None;
        }
        let prefs = devices::current();
        let state = &self.settings.call_devices;
        let mut rows = Vec::new();
        for kind in Kind::ALL {
            let list = state.lists.as_ref().map(|lists| lists[index(kind)].as_slice());
            let choice = prefs.choice(kind);
            let open = state.picking == Some(kind);
            let summary: SharedString = devices::summary(choice, list).into();
            rows.push(
                row()
                    .id(("call-device", index(kind)))
                    .map(tab_button)
                    .cursor_pointer()
                    .child(titled(kind.label(), Some(summary)))
                    .child(icon(if open { ic::CHEVRON_DOWN } else { ic::CHEVRON_RIGHT }, 14., theme::text_dim()))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_call_device_picker(kind, cx)))
                    .into_any_element(),
            );
            if !open {
                continue;
            }
            let Some(list) = list else {
                rows.push(row().text_size(px(13.)).text_color(theme::text_faint()).child("Loading…").into_any_element());
                continue;
            };
            let default_name = list.iter().find(|d| d.default).map(|d| d.name.clone());
            let mut options: Vec<(Option<Device>, String)> = vec![(
                None,
                default_name.map_or_else(|| "System default".to_string(), |name| format!("System default ({name})")),
            )];
            options.extend(list.iter().map(|device| (Some(device.clone()), device.name.clone())));
            if list.is_empty() {
                let none = match kind {
                    Kind::Camera => "No camera found",
                    _ => "No devices found",
                };
                rows.push(row().pl(px(28.)).text_size(px(13.)).text_color(theme::text_faint()).child(none).into_any_element());
            }
            for (ix, (device, label)) in options.into_iter().enumerate() {
                let selected = device.as_ref().map_or(choice.id.is_empty(), |d| d.id == choice.id);
                rows.push(
                    row()
                        .id(("call-device-option", index(kind) * 1000 + ix))
                        .map(tab_button)
                        .cursor_pointer()
                        .pl(px(28.))
                        .hover(|s| s.bg(theme::hover()))
                        .child(div().flex_1().min_w_0().truncate().child(label))
                        .children(selected.then(|| icon(ic::CHECK, 14., theme::accent())))
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_call_device(kind, device.clone(), cx)))
                        .into_any_element(),
                );
            }
        }
        rows.push(
            row()
                .id("noise-suppression")
                .map(tab_button)
                .cursor_pointer()
                .child(titled("Noise suppression", Some("Filter out background noise from your microphone".into())))
                .child(switch(prefs.noise_suppression, state.slide))
                .on_click(cx.listener(|this, _, _, cx| this.flip_noise_suppression(cx)))
                .into_any_element(),
        );
        Some(section(
            Some("Calls"),
            rows,
            Some(
                "Changes reach calls and video chats in progress. Unplugged devices fall back to the system default. \
                 One-to-one calls pick up noise suppression changes from the next call."
                    .into(),
            ),
        ))
    }
}
