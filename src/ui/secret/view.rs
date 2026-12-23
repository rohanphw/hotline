//! Drawing for secret chats: the bars that replace the composer, the timer in
//! the header, the rows of the info panel, and the key and timer sheets.

use crate::theme::px;
use gpui::{
    AnyElement, Context, Div, ElementId, FontWeight, MouseButton, MouseDownEvent, Rgba, SharedString, Stateful, div,
    prelude::*,
};

use super::{
    Sheet,
    logic::{self, Bar, Phase},
};
use crate::{
    store::Chat,
    theme,
    ui::{Hotline, motion, widgets::*},
};

/// Secret chats are told apart by green titles and a lock, as in the
/// official apps; this green is soft enough for the black theme.
pub const GREEN: Rgba = theme::hex(0x45d483);

/// Soft pill for the single action of a bar.
fn bar_button(id: &'static str, label: impl Into<SharedString>, color: Rgba) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .px(px(18.))
        .h(px(36.))
        .rounded_full()
        .flex()
        .items_center()
        .text_color(color)
        .font_weight(FontWeight::MEDIUM)
        .cursor_pointer()
        .bg(Rgba { a: 0.1, ..color })
        .hover(move |s| s.bg(Rgba { a: 0.16, ..color }))
        .active(|s| s.opacity(0.75))
        .child(label.into())
}

fn quiet(glyph: &'static str, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(13.5))
        .text_color(theme::text_dim())
        .child(icon(glyph, 15., GREEN))
        .child(text.into())
}

/// A row of the info panel, shaped like the panel's own.
fn row() -> Div {
    div().w_full().min_h(px(46.)).px(px(16.)).py(px(7.)).gap(px(12.)).flex().items_center()
}

fn titled(title: impl Into<SharedString>, subtitle: Option<SharedString>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .child(div().truncate().child(title.into()))
        .children(subtitle.map(|text| div().text_size(px(12.)).line_height(px(16.)).text_color(theme::text_dim()).truncate().child(text)))
}

fn switch(on: bool) -> Div {
    div()
        .w(px(40.))
        .h(px(24.))
        .flex_none()
        .relative()
        .rounded_full()
        .bg(if on { theme::accent() } else { theme::badge_muted() })
        .child(div().absolute().top(px(2.)).left(px(if on { 18. } else { 2. })).size(px(20.)).rounded_full().bg(gpui::white()))
}

/// A line of a sheet that acts when clicked.
fn sheet_row(id: impl Into<ElementId>, label: impl Into<SharedString>, chosen: bool) -> Stateful<Div> {
    div()
        .id(id)
        .map(crate::ui::widgets::tab_button)
        .h(px(40.))
        .px(px(14.))
        .rounded(px(theme::RADIUS_INSET))
        .flex()
        .items_center()
        .gap(px(10.))
        .cursor_pointer()
        .hover(|s| s.bg(theme::overlay(0.06)))
        .active(|s| s.bg(theme::overlay(0.1)))
        .child(div().flex_1().child(label.into()))
        .when(chosen, |row| row.child(icon(ic::CHECK, 16., theme::accent())))
}

impl Hotline {
    /// What replaces the composer in a secret chat that can't be written to.
    pub(in crate::ui) fn render_secret_bar(&self, chat: &Chat, cx: &mut Context<Self>) -> AnyElement {
        let chat_id = chat.id;
        match self.secret_bar(chat) {
            Bar::Composer => div().into_any_element(),
            Bar::Waiting(text) => motion::pulse(quiet(ic::CLOCK, text), ElementId::NamedInteger("secret-waiting".into(), chat_id as u64)),
            Bar::Ended => {
                let armed = self.secret.delete_armed == Some(chat_id);
                let label = if self.secret.deleting == Some(chat_id) {
                    "Deleting…"
                } else if armed {
                    "Delete for good?"
                } else {
                    "Delete chat"
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(quiet(ic::LOCK, "Secret chat ended"))
                    .child(bar_button("secret-delete", label, theme::danger()).on_click(cx.listener(move |this, _, _, cx| this.secret_delete_clicked(chat_id, cx))))
                    .into_any_element()
            }
        }
    }

    /// The self-destruct timer in the header of a secret chat that is ready.
    pub(in crate::ui) fn secret_header_timer(&self, chat: &Chat, cx: &mut Context<Self>) -> Option<AnyElement> {
        let chat_id = chat.id;
        self.secret.of(chat_id).filter(|c| c.phase == Phase::Ready)?;
        let timer = self.secret.timer(chat_id);
        let open = cx.listener(move |this, _, _, cx| this.open_secret_sheet(Sheet::Timer(chat_id), cx));
        let control = if timer > 0 {
            div()
                .id("secret-timer")
                .map(crate::ui::widgets::tab_button)
                .h(px(28.))
                .px(px(10.))
                .gap(px(5.))
                .rounded_full()
                .flex()
                .items_center()
                .cursor_pointer()
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(GREEN)
                .bg(Rgba { a: 0.12, ..GREEN })
                .hover(|s| s.bg(Rgba { a: 0.18, ..GREEN }))
                .active(|s| s.opacity(0.75))
                .child(icon(ic::TIMER, 14., GREEN))
                .child(SharedString::from(logic::timer_short(timer)))
                .on_click(open)
        } else {
            icon_button("secret-timer", ic::TIMER, 34.).on_click(open)
        };
        // Keep clicks on it from starting a window drag.
        Some(div().on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(control).into_any_element())
    }

    /// Rows about a secret chat for the person's info panel.
    pub(in crate::ui) fn secret_info_rows(&self, chat_id: i64, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let Some(chat) = self.store.chats.get(&chat_id) else { return Vec::new() };
        let secret = self.secret.of(chat_id);
        let status: SharedString = match self.secret_bar(chat) {
            Bar::Composer => "End-to-end encrypted, on this device only".into(),
            Bar::Waiting(text) => text.into(),
            Bar::Ended => "This secret chat has ended".into(),
        };
        let mut rows = vec![
            row().child(icon(ic::LOCK, 17., GREEN)).child(titled("Secret chat", Some(status))).into_any_element(),
        ];
        let nav = |id: &'static str, glyph: &'static str, title: &'static str, value: Option<SharedString>| {
            row()
                .id(id)
                .map(crate::ui::widgets::tab_button)
                .cursor_pointer()
                .hover(|s| s.bg(theme::raised()))
                .active(|s| s.bg(theme::row_active()))
                .child(icon(glyph, 18., theme::text_dim()))
                .child(titled(title, None))
                .children(value.map(|value| div().flex_none().text_size(px(13.)).text_color(theme::text_dim()).child(value)))
                .child(icon(ic::CHEVRON_RIGHT, 14., theme::text_faint()))
        };
        if secret.is_some_and(|c| c.phase != Phase::Closed && logic::identicon(&c.key_hash).0 > 0) {
            rows.push(
                nav("secret-key", ic::KEY, "Encryption Key", None)
                    .on_click(cx.listener(move |this, _, _, cx| this.open_secret_sheet(Sheet::Key(chat_id), cx)))
                    .into_any_element(),
            );
        }
        if secret.is_some_and(|c| c.phase == Phase::Ready) {
            rows.push(
                nav("secret-timer-row", ic::TIMER, "Self-Destruct Timer", Some(logic::timer_label(self.secret.timer(chat_id)).into()))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_secret_sheet(Sheet::Timer(chat_id), cx)))
                    .into_any_element(),
            );
        }
        rows.push(
            row()
                .id("secret-previews")
                .map(crate::ui::widgets::tab_button)
                .cursor_pointer()
                .child(icon(ic::LINK, 18., theme::text_dim()))
                .child(titled(
                    "Link Previews",
                    Some("In all secret chats. Previews are made by Telegram's servers.".into()),
                ))
                .child(switch(self.secret.link_previews))
                .on_click(cx.listener(|this, _, _, cx| this.toggle_secret_link_previews(cx)))
                .into_any_element(),
        );
        rows
    }

    /// The encryption key or self-destruct timer sheet, when one is up.
    pub(in crate::ui) fn render_secret_sheet(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.secret.sheet?;
        let card = match sheet {
            Sheet::Key(chat_id) => self.key_card(chat_id)?,
            Sheet::Timer(chat_id) => self.timer_card(chat_id, cx),
        };
        let card = card
            .id("secret-sheet")
            .track_focus(&self.keyboard.dialog).tab_group()
            .w(px(340.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(px(theme::RADIUS_PANEL))
            .bg(theme::field())
            .border_1()
            .border_color(theme::edge())
            .shadow_xl()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
        let seq = self.secret.sheet_seq;
        let backdrop = div()
            .id("secret-backdrop")
            .occlude()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::hexa(0x000000, 0.55))
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _: &MouseDownEvent, _, cx| this.close_secret_sheet(cx)))
            .child(motion::appear(card, ("secret-sheet-in", seq), motion::MEDIUM, 10.));
        Some(motion::fade(backdrop, ("secret-sheet-backdrop", seq), motion::FAST))
    }

    fn key_card(&self, chat_id: i64) -> Option<Div> {
        let secret = self.secret.of(chat_id)?;
        let (side, cells) = logic::identicon(&secret.key_hash);
        if side == 0 {
            return None;
        }
        let whose = match self.store.users.get(&secret.user_id).map(|u| u.first_name.to_string()).filter(|n| !n.is_empty()) {
            Some(name) => format!("{name}'s"),
            None => "the other person's".to_string(),
        };
        let cell = (192. / side as f32).floor();
        let grid = div()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .overflow_hidden()
            .children(cells.chunks(side).map(|line| {
                div().flex().children(line.iter().map(|ix| div().size(px(cell)).bg(theme::hex(logic::KEY_COLORS[*ix as usize]))))
            }));
        let hex = div()
            .pt(px(6.))
            .flex()
            .flex_col()
            .items_center()
            .font_family("Menlo")
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(theme::text_dim())
            .children(logic::fingerprint(&secret.key_hash).into_iter().map(|line| div().child(line)));
        let explanation =
            format!("If this image and these characters look the same on {whose} device, your chat is end-to-end encrypted.");
        Some(
            div()
                .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Encryption Key"))
                .child(div().py(px(8.)).flex().justify_center().child(grid))
                .child(hex)
                .child(div().pt(px(8.)).text_size(px(13.)).line_height(px(18.)).text_color(theme::text_dim()).child(explanation)),
        )
    }

    fn timer_card(&self, chat_id: i64, cx: &mut Context<Self>) -> Div {
        let current = self.secret.timer(chat_id);
        div()
            .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Self-Destruct Timer"))
            .child(
                div()
                    .pb(px(4.))
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .text_color(theme::text_dim())
                    .child("Messages sent in this chat disappear on both devices this long after they have been read."),
            )
            .child(div().flex().flex_col().children(logic::TIMER_CHOICES.iter().enumerate().map(|(ix, seconds)| {
                let seconds = *seconds;
                sheet_row(("secret-timer-choice", ix), logic::timer_label(seconds), seconds == current)
                    .on_click(cx.listener(move |this, _, _, cx| this.set_secret_timer(chat_id, seconds, cx)))
            })))
    }
}
