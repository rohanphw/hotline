//! Read receipts and reactions in the message info dialog.

use super::{
    Hotline,
    convo::dialog_row,
    receipts::{Read, Status},
    widgets::{avatar, ic, icon},
};
use crate::{
    store::{ReactionKind, Sender},
    theme, util,
};
use crate::theme::px;
use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*};

fn timestamp(date: i64) -> String {
    if date <= 0 {
        return "Time unavailable".into();
    }
    format!("{} at {}", util::day_label(date), util::clock(date))
}

fn note(text: &'static str) -> Div {
    div().flex_none().text_size(px(13.)).text_color(theme::TEXT_DIM).child(text)
}

fn section(title: &'static str) -> Div {
    div().flex_none().mt(px(6.)).pt(px(12.)).border_t_1().border_color(theme::EDGE).font_weight(FontWeight::SEMIBOLD).child(title)
}

fn status(path: &'static str, label: &'static str, detail: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(icon(path, 17., theme::LINK))
        .child(div().flex_1().font_weight(FontWeight::MEDIUM).child(label))
        .child(div().text_size(px(13.)).text_color(theme::TEXT_DIM).child(detail.into()))
}

impl Hotline {
    fn receipt_person(&self, sender: Sender, detail: String) -> Div {
        let mut name = self.store.sender_name(sender);
        if sender == Sender::User(self.store.me) {
            name = "You".into();
        } else if name.is_empty() {
            name = "Name unavailable".into();
        }
        let (photo, accent) = self.store.sender_photo(sender);
        div().flex_none().flex().items_center().gap(px(10.)).py(px(2.)).child(avatar(&self.store, photo, accent, &name, 34.)).child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(div().truncate().font_weight(FontWeight::MEDIUM).child(name))
                .when(!detail.is_empty(), |row| row.child(div().text_size(px(12.)).text_color(theme::TEXT_DIM).child(detail))),
        )
    }

    pub(super) fn render_receipts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.receipts_open() {
            return None;
        }
        let info = &self.receipts;
        let message = self.store.find_message(info.id)?;
        let chat = self.store.chats.get(&message.chat_id)?;
        let mut body = div().id("receipt-list").max_h(px(280.)).overflow_y_scroll().flex().flex_col().gap(px(9.)).child(status(
            if message.outgoing { ic::CHECK } else { ic::CLOCK },
            if message.outgoing { "Sent" } else { "Date" },
            timestamp(message.date),
        ));

        if chat.is_channel() || message.channel_post {
            body = body
                .when(message.views > 0, |body| body.child(status(ic::EYE, "Views", message.views.to_string())))
                .child(note("Telegram doesn’t show who viewed a channel post."));
        } else if message.outgoing && chat.is_group() {
            let read = self.outbox_read(chat, message);
            body = body.child(section(if !info.viewers.is_empty() {
                "Read by"
            } else if read {
                "Read by at least one member"
            } else {
                "Read receipts"
            }));
            body = match info.viewer_status {
                Status::Loading => body.child(note("Loading readers…")),
                Status::Failed => body.child(note("Couldn’t load readers.")),
                Status::Unavailable => body.child(note("Telegram doesn’t show readers for this message.")),
                Status::Ready if info.viewers.is_empty() => {
                    body.child(note(if read { "Names unavailable." } else { "No readers reported yet." }))
                }
                Status::Ready => {
                    body.children(info.viewers.iter().map(|&(id, date)| self.receipt_person(Sender::User(id), timestamp(date))))
                }
            };
        } else if let Some(user) = chat.user_id().filter(|&id| message.outgoing && id != self.store.me) {
            let read = self.outbox_read(chat, message) || matches!(info.read, Read::At(_));
            if read {
                let detail = match info.read {
                    Read::At(date) => timestamp(date),
                    Read::Loading => "Loading time…".into(),
                    Read::Hidden => "Time hidden".into(),
                    Read::Failed => "Couldn’t load time".into(),
                    Read::Unavailable | Read::Unread => "Time unavailable".into(),
                };
                body = body.child(section("Read by")).child(self.receipt_person(Sender::User(user), detail).child(icon(
                    ic::CHECKS,
                    18.,
                    theme::LINK,
                )));
            } else {
                body = body.child(note(match info.read {
                    Read::Loading => "Checking read status…",
                    Read::Failed => "Couldn’t load read status.",
                    Read::Hidden => "Read time hidden.",
                    _ => "No read receipt yet.",
                }));
            }
        }

        body = body.child(section("Reactions"));
        if !message.reactions.is_empty() {
            body = body.child(div().flex_none().flex().flex_wrap().gap(px(6.)).children(message.reactions.iter().map(|r| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded_full()
                    .bg(theme::IN_TINT)
                    .px(px(9.))
                    .py(px(3.))
                    .child(self.reaction_art(&r.kind, 16., false))
                    .child(r.count.to_string())
            })));
        }
        let can_list = message.can_get_added_reactions;
        if can_list {
            body = body.children(info.reactions.iter().map(|(sender, kind, date)| {
                self.receipt_person(*sender, timestamp(*date)).child(div().text_size(px(19.)).child(self.reaction_art(kind, 20., false)))
            }));
        }
        let state = if can_list { info.reaction_status } else { Status::Unavailable };
        match state {
            Status::Loading => body = body.child(note("Loading reactions…")),
            Status::Failed => body = body.child(note("Couldn’t load reactions.")),
            _ => {}
        }
        if state != Status::Loading && (!can_list || info.reactions.is_empty()) {
            let mut recent = message
                .reactions
                .iter()
                .filter(|r| r.kind != ReactionKind::Paid)
                .flat_map(|r| r.recent.iter().map(move |&sender| (sender, &r.kind)))
                .peekable();
            if recent.peek().is_some() {
                body = body.child(note("Recent reactions")).children(recent.map(|(sender, kind)| {
                    self.receipt_person(sender, String::new()).child(div().text_size(px(19.)).child(self.reaction_art(kind, 20., false)))
                }));
            } else if state != Status::Failed {
                body = body.child(note(if message.reactions.is_empty() && (!can_list || info.reaction_total == 0) {
                    "No reactions yet."
                } else {
                    "Telegram doesn’t show who reacted."
                }));
            }
        }
        if can_list && info.has_more && state != Status::Loading {
            let label = if state == Status::Failed { "Try again" } else { "Show more reactions" };
            body = body.child(
                dialog_row("receipt-more", label, false).flex_none().on_click(cx.listener(|this, _, _, cx| this.load_more_receipts(cx))),
            );
        }

        let card = div()
            .w(px(388.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child("Message Info"))
                    .child(div().truncate().text_size(px(13.)).text_color(theme::TEXT_DIM).child(chat.title.clone())),
            )
            .child(body)
            .when(message.outgoing && chat.user_id() != Some(self.store.me), |card| {
                card.child(note("Telegram doesn’t report delivery to each device."))
            })
            .child(dialog_row("receipt-done", "Done", false).on_click(cx.listener(|this, _, _, cx| this.close_receipts(cx))));
        Some(self.dialog("message-details", card, |this, _, cx| this.close_receipts(cx), cx))
    }
}
