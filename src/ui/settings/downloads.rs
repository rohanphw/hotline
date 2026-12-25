//! Data and Storage: the automatic download rules and this session's
//! downloads, with progress, cancel, retry and Show in Finder.
//!
//! The list only names documents; photos, videos and sensitive media show a
//! generic label. Media that can't be saved (protected or secret chats,
//! self-destructing media) is never listed or revealed.

use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*, relative};

use super::view::{Pill, pill, row, section, switch, titled};
use crate::{
    store::downloads::{self, AutoDownload, Entry, Kind, Origin, State as Progress},
    theme,
    theme::px,
    ui::{Hotline, widgets::*},
    util,
};

/// Rows listed at most; the rest wait until finished ones are cleared.
const SHOWN: usize = 50;

#[derive(Default)]
pub struct State {
    /// The switch flipped last (kind, chat kind) and its animation id.
    slide: Option<((Kind, usize), u64)>,
    slide_seq: u64,
}

fn status(entry: &Entry) -> String {
    match entry.state {
        Progress::Active if entry.size > 0 => {
            format!("{} of {}", util::file_size(entry.downloaded), util::file_size(entry.size))
        }
        Progress::Active => "Downloading…".into(),
        Progress::Done => util::file_size(entry.size),
        Progress::Failed => "Failed".into(),
        Progress::Canceled => "Canceled".into(),
    }
}

fn rules_label(kind: Kind) -> &'static str {
    match kind {
        Kind::Photo => "Download photos automatically",
        Kind::Video => "Download videos automatically",
        Kind::File => "Download files automatically",
    }
}

fn kind_icon(kind: Kind) -> &'static str {
    match kind {
        Kind::Photo => ic::IMAGE,
        Kind::Video => ic::VIDEO,
        Kind::File => ic::FILE,
    }
}

impl Hotline {
    fn set_auto_download(&mut self, rules: AutoDownload, cx: &mut Context<Self>) {
        if self.prefs.auto_download == rules {
            return;
        }
        self.prefs.auto_download = rules;
        self.store.auto_download = rules;
        self.prefs.save();
        self.share_prefs(cx);
        cx.notify();
    }

    fn flip_auto_download(&mut self, kind: Kind, scope: usize, cx: &mut Context<Self>) {
        let (which, _) = downloads::SCOPES[scope];
        let on = self.prefs.auto_download.rule(kind).chats[scope];
        let rules = self.prefs.auto_download.with_chat(kind, which, !on);
        let state = &mut self.settings.downloads;
        state.slide_seq += 1;
        state.slide = Some(((kind, scope), state.slide_seq));
        self.set_auto_download(rules, cx);
    }

    fn cancel_listed(&mut self, file: i32, cx: &mut Context<Self>) {
        self.store.cancel_listed_download(file);
        // Nothing should open by itself once canceled.
        self.open_when_ready.remove(&file);
        cx.notify();
    }

    fn retry_listed(&mut self, file: i32, cx: &mut Context<Self>) {
        self.store.retry_listed_download(file);
        cx.notify();
    }

    fn reveal_listed(&mut self, file: i32, cx: &mut Context<Self>) {
        // Checked again here: the chat may have started protecting its content.
        if let Some(path) = self.store.listed_download_path(file) {
            cx.reveal_path(std::path::Path::new(path.as_ref()));
        }
    }

    fn clear_finished_downloads(&mut self, cx: &mut Context<Self>) {
        self.store.downloads.clear_finished();
        cx.notify();
    }

    /// Segmented size limit for videos or files.
    fn limit_row(&self, kind: Kind, cx: &mut Context<Self>) -> AnyElement {
        let current = self.prefs.auto_download.rule(kind).limit;
        let segments: Vec<_> = downloads::LIMITS
            .into_iter()
            .enumerate()
            .map(|(ix, limit)| {
                let segment = div()
                    .id(("download-limit", kind as usize * 10 + ix))
                    .h(px(26.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .text_size(px(12.))
                    .whitespace_nowrap()
                    .child(downloads::limit_label(limit));
                if limit == current {
                    segment.bg(theme::accent()).text_color(gpui::white()).font_weight(FontWeight::MEDIUM)
                } else {
                    segment.text_color(theme::text_dim()).cursor_pointer().hover(|s| s.text_color(theme::text())).on_click(
                        cx.listener(move |this, _, _, cx| {
                            let rules = this.prefs.auto_download.with_limit(kind, limit);
                            this.set_auto_download(rules, cx);
                        }),
                    )
                }
            })
            .collect();
        row()
            .child(titled("Up to", None))
            .child(div().flex_none().flex().gap(px(2.)).p(px(2.)).rounded(px(9.)).bg(theme::raised()).children(segments))
            .into_any_element()
    }

    fn auto_download_section(&self, kind: Kind, cx: &mut Context<Self>) -> AnyElement {
        let rule = self.prefs.auto_download.rule(kind);
        let slide = self.settings.downloads.slide;
        let mut rows: Vec<AnyElement> = downloads::SCOPES
            .iter()
            .enumerate()
            .map(|(ix, (_, label))| {
                let slide = slide.filter(|(which, _)| *which == (kind, ix)).map(|(_, seq)| seq);
                row()
                    .id(("auto-download", kind as usize * 10 + ix))
                    .map(tab_button)
                    .cursor_pointer()
                    .child(titled(*label, None))
                    .child(switch(rule.chats[ix], slide))
                    .on_click(cx.listener(move |this, _, _, cx| this.flip_auto_download(kind, ix, cx)))
                    .into_any_element()
            })
            .collect();
        if kind.has_limit() {
            rows.push(self.limit_row(kind, cx));
        }
        section(Some(rules_label(kind)), rows, None)
    }

    fn download_row(&self, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let file = entry.file;
        let chat: Option<SharedString> = self.store.chats.get(&entry.chat_id).map(|c| c.title.clone());
        let mut detail = Vec::new();
        if entry.origin == Origin::Auto {
            detail.push("Automatic".to_string());
        }
        detail.extend(chat.filter(|t| !t.is_empty()).map(|t| t.to_string()));
        detail.push(status(entry));
        let subtitle: SharedString = detail.join(" · ").into();
        let failed = entry.state == Progress::Failed;

        let action = match entry.state {
            Progress::Active => {
                pill(("download-cancel", file as u64), "Cancel", Pill::Neutral, true, cx.listener(move |this, _, _, cx| {
                    this.cancel_listed(file, cx)
                }))
            }
            Progress::Failed | Progress::Canceled => {
                pill(("download-retry", file as u64), "Retry", Pill::Neutral, true, cx.listener(move |this, _, _, cx| {
                    this.retry_listed(file, cx)
                }))
            }
            Progress::Done => pill(
                ("download-reveal", file as u64),
                "Show in Finder",
                Pill::Neutral,
                self.store.listed_download_path(file).is_some(),
                cx.listener(move |this, _, _, cx| this.reveal_listed(file, cx)),
            ),
        };

        let progress = (entry.state == Progress::Active).then(|| {
            div()
                .w_full()
                .h(px(3.))
                .mt(px(4.))
                .rounded_full()
                .bg(theme::raised())
                .child(div().h_full().w(relative(entry.progress())).rounded_full().bg(theme::accent()))
        });

        row()
            .child(icon(kind_icon(entry.kind), 18., theme::text_dim()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().child(entry.name.clone()))
                    .child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(16.))
                            .text_color(if failed { theme::danger() } else { theme::text_dim() })
                            .truncate()
                            .child(subtitle),
                    )
                    .children(progress),
            )
            .child(action)
            .into_any_element()
    }

    fn downloads_list_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = &self.store.downloads;
        let mut rows: Vec<AnyElement> = Vec::new();
        if list.has_finished() {
            let active = list.active_count();
            let summary = match active {
                0 => "Nothing downloading".to_string(),
                1 => "1 downloading".to_string(),
                n => format!("{n} downloading"),
            };
            rows.push(
                row()
                    .child(titled(summary, None).text_color(theme::text_dim()))
                    .child(pill(
                        "downloads-clear",
                        "Clear finished",
                        Pill::Neutral,
                        true,
                        cx.listener(|this, _, _, cx| this.clear_finished_downloads(cx)),
                    ))
                    .into_any_element(),
            );
        }
        let entries = list.entries();
        rows.extend(entries.iter().take(SHOWN).map(|entry| self.download_row(entry, cx)));
        if entries.is_empty() {
            rows.push(
                row()
                    .text_size(px(13.))
                    .text_color(theme::text_faint())
                    .child("Files you open, and media downloaded automatically, appear here.")
                    .into_any_element(),
            );
        } else if entries.len() > SHOWN {
            rows.push(
                row()
                    .text_size(px(13.))
                    .text_color(theme::text_faint())
                    .child(format!("{} more", entries.len() - SHOWN))
                    .into_any_element(),
            );
        }
        section(
            Some("Downloads"),
            rows,
            Some("This list lasts until Hotline quits. Downloads marked Automatic were started by the rules above; the rest you opened yourself.".into()),
        )
    }

    /// Everything this module adds to Data and Storage.
    pub(super) fn download_sections(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out: Vec<AnyElement> = Kind::ALL.into_iter().map(|kind| self.auto_download_section(kind, cx)).collect();
        if let Some(last) = out.pop() {
            // The explanation goes under the last rule card.
            out.push(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .child(last)
                    .child(super::view::footnote(
                        "Videos and files download by themselves only while their chat is open. Spoilers, \
                         self-destructing and sensitive media never download until you open them. Media \
                         that can't be saved, such as from secret chats, is never listed here, and its \
                         videos and files download only when you open them.",
                    ))
                    .into_any_element(),
            );
        }
        out.push(self.downloads_list_section(cx));
        out
    }
}
