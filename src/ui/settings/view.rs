//! Drawing for the settings column and pages.

use std::time::Duration;

use crate::theme::px;
use gpui::{
    Animation, AnimationExt, AnyElement, App, ClickEvent, Context, Div, ElementId, FontWeight, Rgba, SharedString,
    Stateful, Window, div, ease_out_quint, prelude::*,
};

use super::{
    Confirm, Fetch, Page, Toggle,
    model::{self, Base},
};
use crate::{
    theme,
    ui::{Hotline, auth::drag_strip, motion, widgets::*},
    util,
};

const CONTENT_WIDTH: f32 = 620.;
const BIO_LIMIT: usize = 70;
const BIO_LIMIT_PREMIUM: usize = 140;

/// Sections listed in the column: page, label, icon and the icon tile's color.
const MENU: [(Page, &str, &str, u32); 7] = [
    (Page::General, "General", ic::GEAR, 0x8e8e93),
    (Page::Notifications, "Notifications", ic::BELL, 0xff453a),
    (Page::Privacy, "Privacy and Security", ic::LOCK, 0x30b0c7),
    (Page::Folders, "Chat Folders", ic::FOLDER, 0x0a84ff),
    (Page::Devices, "Devices", ic::DEVICES, 0xff9f0a),
    (Page::Storage, "Data and Storage", ic::STORAGE, 0x34c759),
    (Page::Account, "Account", ic::USER, 0x5e5ce6),
];

// ---------------------------------------------------------------------------
// Building blocks
// ---------------------------------------------------------------------------

/// Rounded group of rows, separated by hairlines inset from the left.
pub(super) fn card(rows: Vec<AnyElement>) -> Div {
    let mut card = div().w_full().rounded(px(14.)).bg(theme::field()).flex().flex_col().overflow_hidden();
    for (ix, row) in rows.into_iter().enumerate() {
        if ix > 0 {
            card = card.child(div().h(px(1.)).flex_none().ml(px(16.)).bg(theme::border()));
        }
        card = card.child(row);
    }
    card
}

pub(super) fn row() -> Div {
    div().w_full().min_h(px(46.)).px(px(16.)).py(px(7.)).gap(px(12.)).flex().items_center()
}

fn section_label(text: &'static str) -> Div {
    div()
        .px(px(16.))
        .pb(px(7.))
        .text_size(px(11.5))
        .line_height(px(15.))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_faint())
        .child(text.to_uppercase())
}

pub(super) fn footnote(text: impl Into<SharedString>) -> Div {
    div().px(px(16.)).pt(px(8.)).text_size(px(12.)).line_height(px(17.)).text_color(theme::text_faint()).child(text.into())
}

/// A labelled card, optionally with an explanation underneath.
pub(super) fn section(label: Option<&'static str>, rows: Vec<AnyElement>, note: Option<SharedString>) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .children(label.map(section_label))
        .child(card(rows))
        .children(note.map(footnote))
        .into_any_element()
}

/// Title with an optional second line; takes the free width and truncates.
pub(super) fn titled(title: impl Into<SharedString>, subtitle: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(title.into()))
        .children(subtitle.map(|text| {
            div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).truncate().child(text)
        }))
}

pub(super) fn value_text(text: impl Into<SharedString>) -> Div {
    div().flex_none().text_color(theme::text_dim()).child(text.into())
}

/// Small rounded-square icon on a solid color.
pub(super) fn icon_tile(glyph: &'static str, color: Rgba, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px((size * 0.3).round()))
        .bg(color)
        .flex()
        .items_center()
        .justify_center()
        .child(icon(glyph, (size * 0.58).round(), gpui::white()))
}

/// Pill switch. `slide` carries a fresh id when the knob should animate into place.
pub(super) fn switch(on: bool, slide: Option<u64>) -> Div {
    const OFF: f32 = 2.;
    const ON: f32 = 18.;
    let (from, to) = if on { (OFF, ON) } else { (ON, OFF) };
    let knob = div().absolute().top(px(2.)).left(px(to)).size(px(20.)).rounded_full().bg(gpui::white());
    let knob = match slide.filter(|_| !motion::reduced()) {
        Some(seq) => knob
            .with_animation(
                ("switch-knob", seq),
                Animation::new(Duration::from_millis(motion::FAST)).with_easing(ease_out_quint()),
                move |knob, t| knob.left(px(from + (to - from) * t)),
            )
            .into_any_element(),
        None => knob.into_any_element(),
    };
    div()
        .w(px(40.))
        .h(px(24.))
        .flex_none()
        .relative()
        .rounded_full()
        .bg(if on { theme::accent() } else { theme::badge_muted() })
        .child(knob)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Pill {
    Accent,
    Neutral,
    Danger,
    DangerSolid,
}

/// Pill-shaped button. A disabled one is dimmed and ignores clicks.
pub(super) fn pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    kind: Pill,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let (bg, fg): (Rgba, Rgba) = match kind {
        Pill::Accent => (theme::accent(), theme::hex(0xffffff)),
        Pill::Neutral => (theme::raised(), theme::text()),
        Pill::Danger => (theme::hexa(0xff5a52, 0.14), theme::danger()),
        Pill::DangerSolid => (theme::danger(), theme::hex(0xffffff)),
    };
    div()
        .id(id)
        .h(px(30.))
        .px(px(14.))
        .flex_none()
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(bg)
        .text_color(fg)
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|b| {
            if enabled {
                crate::ui::widgets::tab_button(b).cursor_pointer().hover(|s| s.opacity(0.85)).on_click(on_click)
            } else {
                b.opacity(0.45)
            }
        })
        .child(label.into())
}

/// Quiet line for "Loading…" and failures, with a retry for the latter.
pub(super) fn status_row(
    id: impl Into<ElementId>,
    loading: bool,
    error: Option<SharedString>,
    retry: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Option<AnyElement> {
    if let Some(error) = error {
        return Some(
            row()
                .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(theme::danger()).child(error))
                .child(pill(id, "Try again", Pill::Neutral, !loading, retry))
                .into_any_element(),
        );
    }
    loading.then(|| row().text_size(px(13.)).text_color(theme::text_faint()).child("Loading…").into_any_element())
}

fn toggle_key(toggle: Toggle) -> usize {
    match toggle {
        Toggle::AutoUpdate => 0,
        Toggle::ReduceMotion => 1,
        Toggle::TwelveHour => 7,
        Toggle::Banners => 2,
        Toggle::DockBadge => 3,
        Toggle::DockBounce => 4,
        Toggle::LoopStickers => 6,
        Toggle::CallSounds => 5,
        Toggle::DoubleClickReacts => 8,
        Toggle::ScopeEnabled(ix) => 10 + ix * 2,
        Toggle::ScopePreview(ix) => 11 + ix * 2,
    }
}

fn phone_label(phone: &str) -> String {
    crate::td::format_phone(phone)
}

// ---------------------------------------------------------------------------
// Column
// ---------------------------------------------------------------------------

impl Hotline {
    /// The menu of settings sections; takes the place of the chat list.
    pub(in crate::ui) fn render_settings_column(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = self.settings.page;
        let header = drag_strip().h(px(46.)).flex().items_center().justify_center().child(
            div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child("Settings"),
        );

        let me = self.store.users.get(&self.store.me);
        let name: SharedString = me.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "You".into());
        let phone = me.map(|u| phone_label(&u.phone)).unwrap_or_default();
        let username = me.map(|u| u.username.clone()).filter(|u| !u.is_empty()).map(|u| format!("@{u}"));
        let selected = page == Page::Profile;
        let dim: Rgba = if selected { theme::out_dim() } else { theme::text_dim() };

        let profile = div()
            .id("settings-profile")
            .map(crate::ui::widgets::tab_button)
            .mx(px(12.))
            .p(px(14.))
            .gap(px(12.))
            .flex_none()
            .rounded(px(14.))
            .flex()
            .items_center()
            .cursor_pointer()
            .map(|card| if selected { card.bg(theme::accent()).text_color(gpui::white()) } else { card.bg(theme::field()).hover(|s| s.bg(theme::raised())) })
            .child(avatar(
                &self.store,
                me.and_then(|u| u.photo),
                me.map(|u| u.accent).unwrap_or(5),
                &name,
                56.,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(16.))
                                    .line_height(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(name.clone()),
                            )
                            .children(name_badges(&self.store, me.map(|user| user.badges()).unwrap_or_default(), 14.)),
                    )
                    .when(!phone.is_empty(), |col| {
                        col.child(div().truncate().text_size(px(13.)).line_height(px(17.)).text_color(dim).child(phone))
                    })
                    .children(username.map(|username| {
                        div().truncate().text_size(px(13.)).line_height(px(17.)).text_color(dim).child(username)
                    })),
            )
            .child(icon(ic::EDIT, 16., dim))
            .on_click(cx.listener(|this, _, _, cx| this.select_settings_page(Page::Profile, cx)));

        let devices = self.settings.sessions.data.as_ref().map(|sessions| sessions.len().to_string());
        let rows = MENU.iter().enumerate().map(|(ix, &(target, label, glyph, color))| {
            let selected = target == page || Some(target) == page.parent();
            let value: Option<SharedString> = match target {
                Page::General => Some(env!("CARGO_PKG_VERSION").into()),
                Page::Devices => devices.clone().map(Into::into),
                _ => None,
            };
            let dim: Rgba = if selected { theme::out_dim() } else { theme::text_faint() };
            div()
                .id(("settings-menu", ix))
                .map(crate::ui::widgets::tab_button)
                .h(px(44.))
                .px(px(10.))
                .gap(px(11.))
                .flex_none()
                .rounded(px(12.))
                .flex()
                .items_center()
                .cursor_pointer()
                .map(|item| if selected { item.bg(theme::accent()).text_color(gpui::white()) } else { item.hover(|s| s.bg(theme::hover())) })
                .child(icon_tile(glyph, theme::hex(color), 28.))
                .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(label))
                .children(value.map(|value| div().flex_none().text_size(px(13.)).text_color(dim).child(value)))
                .child(icon(ic::CHEVRON_RIGHT, 14., dim))
                .on_click(cx.listener(move |this, _, _, cx| this.select_settings_page(target, cx)))
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .id("settings-column")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .pt(px(2.))
                    .pb(px(16.))
                    .child(profile)
                    .child(div().flex_none().flex().flex_col().gap(px(2.)).px(px(12.)).children(rows)),
            )
            .into_any_element()
    }

    /// The selected settings section; takes the place of the conversation.
    pub(in crate::ui) fn render_settings_page(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page = self.settings.page;
        let sections = match page {
            Page::Profile => self.profile_page(cx),
            Page::General => self.general_page(cx),
            Page::Notifications => self.notifications_page(cx),
            Page::Privacy => self.privacy_page(cx),
            Page::Devices => self.devices_page(cx),
            Page::Storage => {
                let mut sections = self.storage_page(cx);
                sections.extend(self.download_sections(cx));
                sections
            }
            Page::Account => self.account_page(cx),
            Page::Blocked => self.blocked_page(cx),
            Page::Password => self.password_page(cx),
            Page::PrivacyRule => self.privacy_rule_page(cx),
            Page::Folders => self.folders_page(cx),
            Page::FolderEdit => self.folder_edit_page(cx),
        };
        let content = div()
            .w_full()
            .max_w(px(CONTENT_WIDTH))
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(24.))
            .px(px(24.))
            .pt(px(10.))
            .pb(px(48.))
            .children(sections);

        let notice = self.notice.clone().map(|text| {
            div().absolute().top(px(52.)).left_0().w_full().flex().justify_center().child(
                div()
                    .max_w(px(460.))
                    .px(px(16.))
                    .py(px(8.))
                    .rounded_full()
                    .bg(theme::raised())
                    .shadow_lg()
                    .text_size(px(13.))
                    .child(text),
            )
        });

        div()
            .flex_1()
            .h_full()
            .min_w_0()
            .flex()
            .flex_col()
            .relative()
            .child(drag_strip().h(px(46.)).relative().flex().items_center().justify_center().child(
                div().font_weight(FontWeight::SEMIBOLD).text_size(px(15.)).child(match page {
                    Page::PrivacyRule => self.privacy_rule_title(),
                    _ => page.title(),
                }),
            ))
            // Sub-pages get a way back to the page they came from.
            .children(page.parent().map(|parent| {
                div().absolute().top(px(5.)).left(px(10.)).child(
                    icon_button("settings-back", "icons/chevron-left.svg", 36.)
                        .on_click(cx.listener(move |this, _, _, cx| this.select_settings_page(parent, cx))),
                )
            }))
            .child(
                div()
                    .id(("settings-scroll", page as usize))
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(motion::appear(content, ("settings-page", page as usize), motion::MEDIUM, 8.)),
            )
            .children(notice)
            .into_any_element()
    }

    /// A row with a switch on the right. Dimmed and inert while its value is unknown.
    fn toggle_row(
        &self,
        title: &'static str,
        subtitle: Option<&'static str>,
        toggle: Toggle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = self.toggle_value(toggle);
        let slide = self.settings.toggled.filter(|(which, _)| *which == toggle).map(|(_, seq)| seq);
        row()
            .id(("settings-toggle", toggle_key(toggle)))
            .child(titled(title, subtitle.map(Into::into)))
            .child(switch(value.unwrap_or(false), slide))
            .map(|row| match value {
                Some(_) => crate::ui::widgets::tab_button(row).cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.flip(toggle, cx))),
                None => row.opacity(0.5),
            })
            .into_any_element()
    }

    // -- profile --------------------------------------------------------------

    fn profile_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let me = self.store.users.get(&self.store.me);
        let name: SharedString = me.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "You".into());
        let phone = me.map(|u| phone_label(&u.phone)).unwrap_or_default();
        let premium = me.is_some_and(|u| u.premium);
        let busy = settings.profile_busy;
        let dirty = self.profile_dirty(cx);

        let head = div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(12.))
            .pt(px(6.))
            .child(avatar(&self.store, me.and_then(|u| u.photo), me.map(|u| u.accent).unwrap_or(5), &name, 96.))
            .child(
                div()
                    .max_w_full()
                    .truncate()
                    .text_size(px(20.))
                    .line_height(px(26.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(name.clone()),
            )
            .child(pill(
                "profile-photo",
                if settings.photo_busy { "Uploading…" } else { "Change photo" },
                Pill::Neutral,
                !settings.photo_busy,
                cx.listener(|this, _, _, cx| this.pick_profile_photo(cx)),
            ))
            .into_any_element();

        let field = |label: &'static str, input: AnyElement| {
            row()
                .child(div().w(px(96.)).flex_none().text_color(theme::text_dim()).child(label))
                .child(div().flex_1().min_w_0().child(input))
                .into_any_element()
        };
        let names = section(
            Some("Name"),
            vec![
                field("First name", settings.first_name.clone().into_any_element()),
                field("Last name", settings.last_name.clone().into_any_element()),
            ],
            None,
        );

        let limit = if premium { BIO_LIMIT_PREMIUM } else { BIO_LIMIT };
        let left = limit as i64 - settings.bio.read(cx).text().trim().chars().count() as i64;
        let bio_row = if settings.profile_base.is_some() {
            div()
                .w_full()
                .px(px(16.))
                .py(px(12.))
                .gap(px(12.))
                .flex()
                .items_start()
                .child(div().flex_1().min_w_0().child(settings.bio.clone()))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .text_color(if left < 0 { theme::danger() } else { theme::text_faint() })
                        .child(left.to_string()),
                )
                .into_any_element()
        } else {
            status_row(
                "profile-retry",
                settings.profile_loading,
                settings.profile_load_error.clone(),
                cx.listener(|this, _, _, cx| this.load_profile(cx)),
            )
            .unwrap_or_else(|| row().into_any_element())
        };
        let bio = section(
            Some("Bio"),
            vec![bio_row],
            Some("Anyone who opens your profile can see this, unless you limit it under Privacy and Security.".into()),
        );

        let username = section(
            Some("Username"),
            vec![
                row()
                    .gap(px(1.))
                    .child(div().flex_none().text_color(theme::text_dim()).child("@"))
                    .child(div().flex_1().min_w_0().child(settings.username.clone()))
                    .into_any_element(),
            ],
            Some("People can find and message you by this name without knowing your number. Use at least 5 letters, digits or underscores; leave it empty to have none.".into()),
        );

        let phone = section(
            Some("Phone"),
            vec![
                row()
                    .child(titled("Phone number", None))
                    .child(value_text(if phone.is_empty() { "Unknown".to_string() } else { phone }))
                    .into_any_element(),
            ],
            None,
        );

        let label = if busy {
            "Saving…"
        } else if settings.profile_loading {
            "Loading…"
        } else {
            "Save"
        };
        let save = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(14.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pl(px(16.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme::danger())
                    .children(settings.profile_error.clone()),
            )
            .child(
                pill("profile-save", label, Pill::Accent, dirty && !busy, cx.listener(|this, _, _, cx| this.save_profile(cx)))
                    .h(px(34.))
                    .px(px(22.)),
            )
            .into_any_element();

        vec![head, names, bio, username, phone, save]
    }

    // -- general --------------------------------------------------------------

    /// Light, dark or follow macOS, as a segmented control.
    fn appearance_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.prefs.appearance;
        let segments: Vec<_> = theme::Appearance::ALL
            .into_iter()
            .map(|choice| {
                let segment = div()
                    .id(("appearance", choice as usize))
                    .h(px(26.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .text_size(px(13.))
                    .child(choice.label());
                if choice == current {
                    segment.bg(theme::accent()).text_color(gpui::white()).font_weight(FontWeight::MEDIUM)
                } else {
                    segment
                        .text_color(theme::text_dim())
                        .cursor_pointer()
                        .hover(|s| s.text_color(theme::text()))
                        .on_click(cx.listener(move |this, _, window, cx| this.set_palette_prefs(Some(choice), None, window, cx)))
                }
            })
            .collect();
        row()
            .child(titled("Appearance", Some("System follows macOS light and dark mode".into())))
            .child(div().flex_none().flex().gap(px(2.)).p(px(2.)).rounded(px(9.)).bg(theme::raised()).children(segments))
            .into_any_element()
    }

    /// Accent swatches; the chosen one is ringed in its own color.
    fn accent_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.prefs.accent;
        let swatches: Vec<_> = theme::Accent::ALL
            .into_iter()
            .map(|choice| {
                div()
                    .id(("accent-color", choice as usize))
                    .size(px(24.))
                    .flex_none()
                    .p(px(2.))
                    .rounded_full()
                    .border_2()
                    .border_color(if choice == current { choice.swatch() } else { theme::hexa(0x000000, 0.) })
                    .cursor_pointer()
                    .child(div().size_full().rounded_full().bg(choice.swatch()))
                    .on_click(cx.listener(move |this, _, window, cx| this.set_palette_prefs(None, Some(choice), window, cx)))
            })
            .collect();
        row()
            .child(titled("Accent color", Some(current.label().into())))
            .child(div().flex_none().flex().gap(px(6.)).children(swatches))
            .into_any_element()
    }

    fn general_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let status = self.update_status();
        let version = row()
            .child(titled(
                theme::APP_NAME,
                Some(if status.is_empty() { "Updates are checked in the background".into() } else { status }),
            ))
            .child(value_text(concat!("Version ", env!("CARGO_PKG_VERSION"))))
            .into_any_element();
        let offered = self.offered_update().map(str::to_owned);
        let check = row()
            .child(titled("Software update", None))
            .child(pill(
                "check-updates",
                if offered.is_some() { "Update" } else { "Check for updates" },
                if offered.is_some() { Pill::Accent } else { Pill::Neutral },
                true,
                cx.listener(move |this, _, _, cx| match &offered {
                    Some(version) => this.install_update(version, cx),
                    None => this.check_for_updates(true, cx),
                }),
            ))
            .into_any_element();

        vec![
            section(
                Some("Updates"),
                vec![
                    version,
                    check,
                    self.toggle_row(
                        "Check for updates automatically",
                        Some("Show a notification when a new version is available"),
                        Toggle::AutoUpdate,
                        cx,
                    ),
                ],
                None,
            ),
            section(Some("Chat Style"), self.chat_style_rows(cx), Some(self.chat_style_note())),
            section(
                Some("Appearance"),
                vec![
                    self.appearance_row(cx),
                    self.accent_row(cx),
                    self.toggle_row(
                        "Use 12-hour time",
                        Some("Show 6:15 PM instead of 18:15"),
                        Toggle::TwelveHour,
                        cx,
                    ),
                    self.toggle_row(
                        "Reduce motion",
                        Some("Turn off interface animations"),
                        Toggle::ReduceMotion,
                        cx,
                    ),
                    self.toggle_row(
                        "Loop animated stickers",
                        Some("Play stickers a few times instead of once"),
                        Toggle::LoopStickers,
                        cx,
                    ),
                ],
                None,
            ),
            self.reactions_section(cx),
            self.link_apps_section(cx),
        ]
        .into_iter()
        .chain(self.call_devices_section(cx))
        .collect()
    }

    /// The account's quick reaction (kept by Telegram) and what double-click does here.
    fn reactions_section(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let picking = self.quick_reaction_picking();
        let quick = row()
            .id("quick-reaction")
            .map(crate::ui::widgets::tab_button)
            .cursor_pointer()
            .child(titled("Quick reaction", Some("Your default reaction on all your devices".into())))
            .children(self.quick_reaction_art().map(|art| div().flex_none().text_size(px(20.)).child(art)))
            .child(icon(if picking { ic::CHEVRON_DOWN } else { ic::CHEVRON_RIGHT }, 14., theme::text_dim()))
            .on_click(cx.listener(|this, _, _, cx| this.toggle_quick_reaction_picker(cx)))
            .into_any_element();
        let mut rows = vec![quick];
        rows.extend(self.quick_reaction_grid(cx));
        rows.push(self.toggle_row(
            "Double-click to react",
            Some("Send your quick reaction instead of replying"),
            Toggle::DoubleClickReacts,
            cx,
        ));
        section(Some("Reactions"), rows, None)
    }

    // -- notifications ----------------------------------------------------------

    fn notifications_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut out = vec![section(
            Some("On this Mac"),
            vec![
                self.toggle_row("Notification banners", Some("Show a banner when a message arrives"), Toggle::Banners, cx),
                self.toggle_row("Dock badge", Some("Show the unread count on the Dock icon"), Toggle::DockBadge, cx),
                self.toggle_row(
                    "Bounce Dock icon",
                    Some("When a message arrives while the app is in the background"),
                    Toggle::DockBounce,
                    cx,
                ),
                self.toggle_row("Call sounds", Some("Ringtone and tones for calls and video chats"), Toggle::CallSounds, cx),
            ],
            None,
        )];

        for (ix, (_, label)) in model::SCOPES.iter().enumerate() {
            let scope: &Fetch<_> = &self.settings.scopes[ix];
            let failed = scope.error.is_some();
            let pending = scope.data.is_none();
            let mut rows = vec![
                self.toggle_row("Notifications", None, Toggle::ScopeEnabled(ix), cx),
                self.toggle_row("Show message preview", None, Toggle::ScopePreview(ix), cx),
            ];
            if failed || pending {
                let scope = &self.settings.scopes[ix];
                rows.extend(status_row(
                    ("scope-retry", ix),
                    scope.loading,
                    scope.error.clone(),
                    cx.listener(move |this, _, _, cx| this.load_scope(ix, cx)),
                ));
            }
            let note = (ix == model::SCOPES.len() - 1)
                .then(|| "These apply to your whole Telegram account. Chats you muted individually stay muted.".into());
            out.push(section(Some(label), rows, note));
        }
        out.push(self.alert_exceptions_section(cx));
        out
    }

    // -- privacy ----------------------------------------------------------------

    fn app_lock_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let lock = &self.app_lock;
        let toggle = row()
            .id("touch-id")
            .child(titled("Unlock with Touch ID", lock.busy.then(|| "Authenticating…".into())))
            .child(switch(lock.enabled, None))
            .map(|row| if !lock.busy && (lock.enabled || lock.available) {
                tab_button(row).cursor_pointer().on_click(cx.listener(|this, _, window, cx| this.authenticate_lock(window, cx)))
            } else { row.opacity(0.55) });
        let mut rows = vec![toggle.into_any_element()];
        if lock.enabled {
            let delays = crate::ui::app_lock::DELAYS;
            let label = delays.iter().find(|(m, _)| *m == lock.minutes).unwrap().1;
            rows.push(row().id("auto-lock").map(tab_button).cursor_pointer()
                .child(titled("Auto-Lock", None))
                .child(value_text(label))
                .child(icon(if lock.choosing { ic::CHEVRON_DOWN } else { ic::CHEVRON_RIGHT }, 15., theme::text_dim()))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.app_lock.choosing = !this.app_lock.choosing;
                    cx.notify();
                })).into_any_element());
            if lock.choosing {
                for (ix, &(minutes, title)) in delays.iter().enumerate() {
                    rows.push(row().id(("lock-delay", ix)).map(tab_button).cursor_pointer().pl(px(32.))
                        .hover(|s| s.bg(theme::raised()))
                        .child(titled(title, None))
                        .when(minutes == lock.minutes, |r| r.child(icon(ic::CHECK, 18., theme::accent())))
                        .on_click(cx.listener(move |this, _, _, cx| this.change_auto_lock(minutes, cx))).into_any_element());
                }
            }
            rows.push(row().id("lock-now").map(tab_button).cursor_pointer()
                .child(div().flex_1().text_color(theme::accent()).child("Lock Now"))
                .child(value_text("⇧⌘L"))
                .on_click(cx.listener(|this, _, _, cx| this.lock_now(cx))).into_any_element());
        }
        let note = lock.error.unwrap_or(if self.demo {
            "App lock is unavailable in demo mode."
        } else if !lock.available && !lock.enabled {
            "Set up Touch ID on a supported Mac in System Settings to use app lock."
        } else if lock.enabled && lock.minutes == 0 {
            "Hotline locks only on launch or when you lock it manually. Notification previews stay hidden."
        } else {
            "Lock on launch, when you close the window or after inactivity. Notification previews stay hidden. Your Mac password also works for unlocking."
        });
        section(Some("App lock on this Mac"), rows, Some(note.into()))
    }

    fn privacy_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let rows = model::PRIVACY
            .iter()
            .enumerate()
            .map(|(ix, (_, label))| {
                let state = &self.settings.privacy[ix];
                let rules = state.rules.data.as_deref();
                let exceptions = rules.map(model::exception_count).unwrap_or(0);
                let subtitle: Option<SharedString> = if let Some(error) = &state.rules.error {
                    Some(error.clone())
                } else if rules.is_none() {
                    Some("Loading…".into())
                } else if state.saving {
                    Some("Saving…".into())
                } else if exceptions > 0 {
                    Some(format!("+{exceptions} {}", if exceptions == 1 { "exception" } else { "exceptions" }).into())
                } else {
                    None
                };

                // Until the rules arrive a failed row offers a retry instead of opening.
                if rules.is_none() && state.rules.error.is_some() {
                    return row()
                        .child(titled(*label, subtitle))
                        .child(pill(
                            ("privacy-retry", ix),
                            "Try again",
                            Pill::Neutral,
                            !state.rules.loading,
                            cx.listener(move |this, _, _, cx| this.load_privacy(ix, cx)),
                        ))
                        .into_any_element();
                }
                row()
                    .id(("privacy-row", ix))
                    .map(tab_button)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::overlay(0.03)))
                    .child(titled(*label, subtitle))
                    .children(rules.map(model::base_of).map(Base::label).map(value_text))
                    .child(icon(ic::CHEVRON_RIGHT, 14., theme::text_faint()))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_privacy_rule(ix, cx)))
                    .into_any_element()
            })
            .collect();

        vec![
            self.app_lock_section(cx),
            section(
                Some("Who can see or reach you"),
                rows,
                Some("Open a setting to always or never allow particular people and groups. Rules set in other Telegram apps are kept when you change a setting here.".into()),
            ),
            self.security_links(cx),
        ]
    }

    // -- devices ----------------------------------------------------------------

    fn devices_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let retry = cx.listener(|this, _, _, cx| this.load_sessions(cx));
        let Some(sessions) = settings.sessions.data.as_ref() else {
            let status = status_row("sessions-retry", true, settings.sessions.error.clone(), retry)
                .unwrap_or_else(|| row().into_any_element());
            return vec![section(Some("This device"), vec![status], None)];
        };

        let session_row = |ix: usize, session: &model::Session, cx: &mut Context<Self>| {
            let mut details = Vec::new();
            if !session.device.is_empty() {
                details.push(session.device.clone());
            }
            let activity = if session.current {
                "Online".to_string()
            } else if session.last_active > 0 {
                format!("Active {}", util::list_time(session.last_active))
            } else {
                String::new()
            };
            let place = [session.place.clone(), activity].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>();
            if !place.is_empty() {
                details.push(place.join(" · "));
            }

            let id = session.id.clone();
            let armed = settings.confirm == Some(Confirm::Session(id.clone()));
            let ending = settings.terminating.contains(&id) || (settings.terminating_all && !session.current);
            row()
                .py(px(10.))
                .child(icon_tile(ic::DEVICES, if session.current { theme::accent() } else { theme::badge_muted() }, 34.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(div().truncate().font_weight(FontWeight::MEDIUM).child(session.app.clone()))
                        .children(details.into_iter().map(|line| {
                            div().truncate().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).child(line)
                        })),
                )
                .when(!session.current, |row| {
                    row.child(pill(
                        ("terminate", ix),
                        if ending {
                            "Ending…"
                        } else if armed {
                            "Confirm"
                        } else {
                            "Terminate"
                        },
                        if armed { Pill::DangerSolid } else { Pill::Danger },
                        !ending,
                        cx.listener(move |this, _, _, cx| this.terminate_session(id.clone(), cx)),
                    ))
                })
                .into_any_element()
        };

        let mut out = Vec::new();
        let current: Vec<AnyElement> =
            sessions.iter().enumerate().filter(|(_, s)| s.current).map(|(ix, s)| session_row(ix, s, cx)).collect();
        if !current.is_empty() {
            out.push(section(Some("This device"), current, None));
        }

        let others: Vec<AnyElement> =
            sessions.iter().enumerate().filter(|(_, s)| !s.current).map(|(ix, s)| session_row(ix, s, cx)).collect();
        if others.is_empty() {
            out.push(section(
                Some("Other devices"),
                vec![row().text_color(theme::text_dim()).child("No other devices are logged in.").into_any_element()],
                None,
            ));
        } else {
            let armed = settings.confirm == Some(Confirm::AllSessions);
            let ending = settings.terminating_all;
            out.push(section(
                Some("Other devices"),
                others,
                Some("Terminating a session logs that device out of your account.".into()),
            ));
            out.push(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(
                        pill(
                            "terminate-all",
                            if ending {
                                "Ending sessions…"
                            } else if armed {
                                "Confirm: log out every other device"
                            } else {
                                "Terminate all other sessions"
                            },
                            if armed { Pill::DangerSolid } else { Pill::Danger },
                            !ending,
                            cx.listener(|this, _, _, cx| this.terminate_other_sessions(cx)),
                        )
                        .h(px(34.))
                        .px(px(18.)),
                    )
                    .into_any_element(),
            );
        }
        if let Some(status) = status_row("sessions-retry", false, settings.sessions.error.clone(), retry) {
            out.push(section(None, vec![status], None));
        }
        out
    }

    // -- storage ----------------------------------------------------------------

    fn storage_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let settings = &self.settings;
        let retry = cx.listener(|this, _, _, cx| this.load_storage(cx));
        let Some(storage) = settings.storage.data else {
            let status = status_row("storage-retry", true, settings.storage.error.clone(), retry)
                .unwrap_or_else(|| row().into_any_element());
            return vec![section(Some("On this Mac"), vec![status], None)];
        };

        let line = |title: &'static str, subtitle: Option<SharedString>, bytes: i64| {
            row().child(titled(title, subtitle)).child(value_text(util::file_size(bytes))).into_any_element()
        };
        let files = match storage.file_count {
            1 => "1 file".to_string(),
            count => format!("{count} files"),
        };
        let mut rows = vec![
            line("Photos, videos and files", Some(files.into()), storage.files_size),
            line("Messages database", Some("Chats and messages kept for fast, offline access".into()), storage.database_size),
        ];
        if storage.other_size > 0 {
            rows.push(line("Other", None, storage.other_size));
        }
        rows.push(
            row()
                .child(titled("Total", None).font_weight(FontWeight::MEDIUM))
                .child(
                    value_text(util::file_size(storage.files_size + storage.database_size + storage.other_size))
                        .text_color(theme::text()),
                )
                .into_any_element(),
        );
        rows.extend(status_row("storage-retry", false, settings.storage.error.clone(), retry));

        let armed = settings.confirm == Some(Confirm::ClearCache);
        let clearing = settings.clearing;
        let clear = row()
            .child(titled(
                "Clear cache",
                Some(if settings.storage.loading { "Measuring…".into() } else { util::file_size(storage.files_size).into() }),
            ))
            .child(pill(
                "clear-cache",
                if clearing {
                    "Clearing…"
                } else if armed {
                    "Confirm"
                } else {
                    "Clear cache"
                },
                if armed { Pill::DangerSolid } else { Pill::Neutral },
                !clearing && (armed || storage.files_size > 0),
                cx.listener(|this, _, _, cx| this.clear_cache(cx)),
            ))
            .into_any_element();

        vec![
            section(Some("On this Mac"), rows, None),
            section(
                Some("Cache"),
                vec![clear],
                Some("Removes downloaded photos, videos and files from this Mac. They stay in your Telegram cloud and download again when you open them. Your messages and your login are not affected.".into()),
            ),
        ]
    }

    // -- account ----------------------------------------------------------------

    fn account_page(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let me = self.store.users.get(&self.store.me);
        let name: SharedString = me.map(|u| u.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| "You".into());
        let phone = me.map(|u| phone_label(&u.phone)).filter(|p| !p.is_empty());
        let armed = self.settings.confirm == Some(Confirm::LogOut);
        let blocked = self.switch_blocked();
        let can_switch = crate::ui::auth::account_switch_enabled(blocked);

        let who = row()
            .id("active-account")
            .py(px(10.))
            .child(avatar(&self.store, me.and_then(|u| u.photo), me.map(|u| u.accent).unwrap_or(5), &name, 36.))
            .child(titled(name.clone(), phone.map(Into::into).or_else(|| Some("Active".into()))))
            .child(icon(ic::CHECK, 16., theme::accent()))
            .child(pill(
                "account-edit",
                "Edit",
                Pill::Neutral,
                true,
                cx.listener(|this, _, _, cx| this.select_settings_page(Page::Profile, cx)),
            ))
            .into_any_element();

        let mut accounts = Vec::new();
        for account in self.other_accounts(cx) {
            let id = account.id;
            let subtitle: SharedString = if account.ready { "Signed in".into() } else { "Finish signing in".into() };
            let mut line = row()
                .id(("switch-account", id))
                .map(crate::ui::widgets::tab_button)
                .child(icon(ic::USER, 18., theme::text_dim()))
                .child(titled(account.name, Some(subtitle)));
            if can_switch {
                line = line.cursor_pointer().on_click(cx.listener(move |this, _, _, cx| this.request_switch(id, cx)));
            } else {
                line = line.opacity(0.45);
            }
            accounts.push(line.into_any_element());
        }
        let mut add = row()
            .id("add-account")
            .map(crate::ui::widgets::tab_button)
            .child(icon(ic::USER_ADD, 18., theme::accent()))
            .child(titled("Add account", Some("Sign in to another Telegram account".into())).text_color(theme::accent()));
        if can_switch {
            add = add.cursor_pointer().on_click(cx.listener(|this, _, window, cx| this.request_add(window, cx)));
        } else {
            add = add.opacity(0.45);
        }
        accounts.push(add.into_any_element());
        let accounts_note = if blocked {
            Some("Finish the recording or call before switching or adding an account.".into())
        } else {
            None
        };

        let log_out = row()
            .child(icon(ic::LOGOUT, 18., theme::danger()))
            .child(titled("Log out", Some("Sign out of Telegram on this Mac".into())).text_color(theme::danger()))
            .child(pill(
                "log-out",
                if armed { "Confirm log out" } else { "Log out" },
                if armed { Pill::DangerSolid } else { Pill::Danger },
                true,
                cx.listener(|this, _, _, cx| this.log_out_from_settings(cx)),
            ))
            .into_any_element();

        let emoji_status = section(Some("Emoji status"), self.emoji_status_rows(cx), self.emoji_status_note());

        vec![
            section(Some("Signed in as"), vec![who], None),
            emoji_status,
            section(Some("Accounts"), accounts, accounts_note),
            section(
                None,
                vec![log_out],
                Some("Your chats stay in your Telegram account and on your other devices. You will need your phone number to log in here again.".into()),
            ),
        ]
    }
}
