//! Reaction choices are scoped to one message. Never infer a reaction from
//! the glyph drawn for a custom emoji or a paid Star.
use super::*;
use crate::store::{ReactionKind as Kind, Sending};
use crate::theme::px;
use gpui::{AnyElement, Div, ObjectFit, img};
use std::sync::{Arc, LazyLock};
use widgets::{ic, icon_button, tab_button};

// Render the full-color image once. A text glyph or SVG mask can inherit the chip's count color.
fn reaction_image(text: &str) -> Option<Arc<gpui::RenderImage>> {
    static HEART: LazyLock<Arc<gpui::RenderImage>> = LazyLock::new(|| {
        gpui::SvgRenderer::new(Arc::new(()))
            .render_single_frame(include_bytes!("reaction-heart.svg"), 1.)
            .expect("valid embedded heart")
    });
    matches!(text, "❤" | "❤️").then(|| HEART.clone())
}

#[derive(Default)]
pub(super) struct Choices {
    target: Option<(i64, i64)>,
    items: Vec<Kind>,
    allow_custom: bool,
    expanded: bool,
}

impl Choices {
    fn parse(answer: &Value, premium: bool) -> Self {
        if !answer["unavailability_reason"].is_null() {
            return Self::default();
        }
        let mut seen = HashSet::new();
        let items = ["top_reactions", "recent_reactions", "popular_reactions"]
            .into_iter()
            .flat_map(|key| answer[key].as_array().into_iter().flatten())
            .filter(|r| premium || r["needs_premium"] != true)
            .filter_map(|r| Kind::parse(&r["type"]))
            .filter(|kind| *kind != Kind::Paid && seen.insert(kind.clone()))
            .collect();
        Self { items, allow_custom: premium && answer["allow_custom_emoji"] == true, ..Self::default() }
    }

    fn permits(&self, kind: &Kind) -> bool {
        self.items.contains(kind) || (self.allow_custom && matches!(kind, Kind::Custom(_)))
    }
}

fn available(chat: i64, id: i64) -> Value {
    json!({"@type":"getMessageAvailableReactions", "chat_id":chat, "message_id":id, "row_size":6})
}

fn request(chat: i64, id: i64, kind: &Kind, remove: bool) -> Option<Value> {
    let reaction = match kind {
        Kind::Emoji(text) => json!({"@type":"reactionTypeEmoji","emoji":text.as_ref()}),
        Kind::Custom(id) => json!({"@type":"reactionTypeCustomEmoji","custom_emoji_id":id.to_string()}),
        Kind::Paid => return None,
    };
    let action = if remove { "removeMessageReaction" } else { "addMessageReaction" };
    let mut req = json!({"@type":action, "chat_id":chat, "message_id":id, "reaction_type":reaction});
    if !remove {
        req["is_big"] = json!(false);
        req["update_recent_reactions"] = json!(true);
    }
    Some(req)
}

impl Hotline {
    fn reaction_menu_open(&self, chat: i64, id: i64) -> bool {
        self.menu.is_some_and(|m| m.target == MenuTarget::Message(id))
            && self.store.find_message(id).is_some_and(|m| m.chat_id == chat)
    }

    pub(super) fn quick_reactions(&self, chat: i64, id: i64) -> impl Future<Output = Option<Vec<(&'static str, SharedString)>>> + use<> {
        let allowed = self.store.find_message(id).is_some_and(|m| m.sending == Sending::Sent)
            && self.store.chats.get(&chat).is_some_and(|c| self.secret_allows(c.kind, secret::Feature::React));
        let answer = allowed.then(|| self.store.td.request(available(chat, id)));
        let premium = self.premium() || self.demo;
        async move {
            let Some(answer) = answer else { return Some(Vec::new()) };
            let choices = Choices::parse(&answer.await.ok()?, premium);
            let has_custom = choices.allow_custom || choices.items.iter().any(|k| matches!(k, Kind::Custom(_)));
            let mut emoji = choices.items.into_iter().filter_map(|kind| match kind {
                Kind::Emoji(text) => Some(text),
                _ => None,
            });
            let quick: Vec<_> = ["r0", "r1", "r2", "r3", "r4", "r5"].into_iter().zip(&mut emoji).collect();
            // A custom-only picker needs the existing animated grid.
            if quick.is_empty() && has_custom { None } else { Some(quick) }
        }
    }

    pub(super) fn load_reactions(&mut self, id: i64, expanded: bool, cx: &mut Context<Self>) {
        self.reactions = Choices::default();
        let Some(message) = self.store.find_message(id).filter(|m| m.sending == Sending::Sent) else { return };
        let chat = message.chat_id;
        if !self.store.chats.get(&chat).is_some_and(|c| self.secret_allows(c.kind, secret::Feature::React)) {
            return;
        }
        let td = self.store.td.clone();
        let answer = td.request(available(chat, id));
        cx.spawn(async move |this, cx| {
            let Ok(answer) = answer.await else { return };
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.reaction_menu_open(chat, id) {
                    return;
                }
                let mut choices = Choices::parse(&answer, this.premium() || this.demo);
                choices.target = Some((chat, id));
                choices.expanded = expanded;
                for kind in &choices.items {
                    if let Kind::Custom(id) = kind {
                        this.store.want_emoji_id(*id);
                    }
                }
                this.fetch_custom_emoji(cx);
                if choices.allow_custom {
                    this.reaction_stickers(chat, id, cx);
                }
                this.reactions = choices;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn add_reaction_stickers(&mut self, chat: i64, id: i64, ids: Vec<i64>, cx: &mut Context<Self>) {
        if !self.reaction_menu_open(chat, id) || self.reactions.target != Some((chat, id)) || !self.reactions.allow_custom {
            return;
        }
        for id in ids {
            let kind = Kind::Custom(id);
            if !self.reactions.items.contains(&kind) {
                self.reactions.items.push(kind);
            }
        }
        cx.notify();
    }

    pub(super) fn tap_reaction(&mut self, chat: i64, id: i64, kind: Kind, cx: &mut Context<Self>) {
        let Some(message) = self.store.find_message(id).filter(|m| m.chat_id == chat && m.sending == Sending::Sent) else {
            return;
        };
        let chosen = message.reactions.iter().any(|r| r.chosen && r.kind == kind);
        let Some(req) = request(chat, id, &kind, chosen) else { return };
        let from_menu = self.reaction_menu_open(chat, id) && self.reactions.target == Some((chat, id));
        self.menu = None;
        cx.notify();
        if chosen || (from_menu && self.reactions.permits(&kind)) {
            self.request_logged(req, cx);
            return;
        }
        // A visible reaction count doesn't imply that this account can add it.
        let Some(open) = &self.store.open else { return };
        let epoch = open.epoch;
        let td = self.store.td.clone();
        let answer = td.request(available(chat, id));
        cx.spawn(async move |this, cx| {
            let result = answer.await;
            this.update(cx, |this, cx| {
                if !std::sync::Arc::ptr_eq(&td, &this.store.td) || !this.store.window_is(chat, epoch) {
                    return;
                }
                let Some(current) = this.store.find_message(id) else { return };
                if current.reactions.iter().any(|r| r.chosen && r.kind == kind) {
                    return;
                }
                match result {
                    Ok(answer) if Choices::parse(&answer, this.premium() || this.demo).permits(&kind) => {
                        this.request_logged(req, cx)
                    }
                    Ok(_) => this.show_notice("You can’t add this reaction to this message.", cx),
                    Err(error) => this.show_notice(error.to_string(), cx),
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn reaction_art(&self, kind: &Kind, size: f32, hover: bool) -> AnyElement {
        match kind {
            Kind::Emoji(text) => match reaction_image(text) {
                Some(image) => img(image).size(px(size)).flex_none().into_any_element(),
                None => div().font_family("Apple Color Emoji").child(text.clone()).into_any_element(),
            },
            Kind::Paid => div().child("⭐").into_any_element(),
            Kind::Custom(id) => {
                let still = match self.store.custom_emoji_path(*id) {
                    Some(path) => {
                        img(PathBuf::from(path.as_ref())).size(px(size)).object_fit(ObjectFit::Contain).into_any_element()
                    }
                    None => div().child("✨").into_any_element(),
                };
                match self.store.custom_emoji_animated(*id) {
                    Some(anim) => stickers::sticker_icon(&self.store, anim, still, size, hover),
                    None => still,
                }
            }
        }
    }

    pub(super) fn reaction_menu(&self, chat: i64, id: i64, cx: &mut Context<Self>) -> Option<Div> {
        let choices = &self.reactions;
        if choices.target != Some((chat, id)) {
            return None;
        }
        // Never offer a row of identical stand-ins for unloaded custom emoji.
        let items: Vec<_> = choices
            .items
            .iter()
            .filter(|kind| match kind {
                Kind::Custom(id) => {
                    self.store.custom_emoji_path(*id).is_some() || self.store.custom_emoji_animated(*id).is_some()
                }
                _ => true,
            })
            .collect();
        if items.is_empty() {
            return None;
        }
        let more = items.len() > 6;
        let limit = if more && !choices.expanded { 5 } else { items.len() };
        let mut grid = div().id("reaction-options").flex().flex_wrap().w_full().max_h(px(140.)).overflow_y_scroll();
        for (ix, kind) in items.into_iter().take(limit).enumerate() {
            let art = self.reaction_art(kind, 23., true);
            let kind = kind.clone();
            grid = grid.child(
                div()
                    .id(("quick-reaction", ix))
                    .map(tab_button)
                    .size(px(35.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(19.))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme::hexa(0xffffff, 0.1)))
                    .child(art)
                    .on_click(cx.listener(move |this, _, _, cx| this.tap_reaction(chat, id, kind.clone(), cx))),
            );
        }
        if more && !choices.expanded {
            grid = grid.child(icon_button("more-reactions", ic::CHEVRON_DOWN, 35.).on_click(cx.listener(|this, _, _, cx| {
                this.reactions.expanded = true;
                cx.notify();
            })));
        }
        Some(div().pb(px(4.)).child(grid).child(div().h(px(1.)).mt(px(4.)).bg(theme::EDGE)))
    }

    /// Count, or one or two overlapping faces when `pill_reactors` accepts them.
    /// `ring` matches the chip fill so the overlap stays readable on every pill color.
    pub(super) fn reaction_pill_tail(&self, chat: &crate::store::Chat, reaction: &crate::store::Reaction, ring: gpui::Rgba) -> AnyElement {
        use crate::store::Sender;
        let known = |sender| !self.store.sender_name(sender).is_empty();
        // Only a two-person private or secret chat is unambiguous when Telegram omits recent senders.
        let me = self.store.me;
        let direct = (me > 0).then(|| chat.user_id()).flatten().filter(|peer| *peer > 0).map(|peer| (Sender::User(me), Sender::User(peer)));
        match pill_reactors(&reaction.kind, reaction.count, reaction.chosen, &reaction.recent, direct, known) {
            Some(senders) => {
                let mut row = div().flex().items_center().h(px(18.)).line_height(px(18.));
                for (ix, sender) in senders.into_iter().enumerate() {
                    let (photo, accent) = self.store.sender_photo(sender);
                    let name = self.store.sender_name(sender);
                    row = row.child(
                        super::widgets::avatar(&self.store, photo, accent, &name, 18.)
                            .when(ix > 0, |face| face.ml(px(-7.)))
                            .border_1()
                            .border_color(ring),
                    );
                }
                row.into_any_element()
            }
            None => div()
                .h(px(18.))
                .flex()
                .items_center()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_size(px(13.))
                .line_height(px(18.))
                .child(gpui::SharedString::from(crate::util::compact_count(reaction.count)))
                .into_any_element(),
        }
    }
}

/// Faces for a reaction pill. Unique real `recent` senders when they match `count`
/// and every one is `known`. When `recent` is empty, `direct` is `(self, peer)` of
/// a two-person private or secret chat: chosen self, the peer, or both — only if
/// that assignment is unambiguous. Groups, channels, paid, hidden, anonymous and
/// incomplete identities keep the count. Never fetches identities.
pub(super) fn pill_reactors(
    kind: &Kind,
    count: i32,
    chosen: bool,
    recent: &[crate::store::Sender],
    direct: Option<(crate::store::Sender, crate::store::Sender)>,
    mut known: impl FnMut(crate::store::Sender) -> bool,
) -> Option<Vec<crate::store::Sender>> {
    use crate::store::Sender;
    if matches!(kind, Kind::Paid) || !(1..=2).contains(&count) {
        return None;
    }
    let mut unique = Vec::new();
    for sender in recent {
        let real = match *sender {
            Sender::User(id) if id > 0 => true,
            Sender::Chat(id) if id != 0 => true,
            _ => false,
        };
        if real && !unique.contains(sender) {
            unique.push(*sender);
        }
    }
    if recent.is_empty() {
        let (me, peer) = direct?;
        return match count {
            1 if chosen && known(me) => Some(vec![me]),
            1 if !chosen && me != peer && known(peer) => Some(vec![peer]),
            2 if chosen && me != peer && known(me) && known(peer) => Some(vec![me, peer]),
            _ => None,
        };
    }
    (unique.len() == count as usize && unique.iter().all(|sender| known(*sender))).then_some(unique)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn emoji(s: &'static str) -> Value {
        json!({"type":{"@type":"reactionTypeEmoji","emoji":s}})
    }

    #[test]
    fn heart_presentation_keeps_telegram_identity() {
        for wire in ["❤", "❤️"] {
            let text = SharedString::from(wire);
            let image = reaction_image(&text).unwrap();
            // GPUI stores straight-alpha BGRA pixels.
            let bytes = image.as_bytes(0).unwrap();
            assert_eq!(bytes[3], 0);
            let red = bytes.chunks_exact(4).filter(|p| p[3] == 255 && p[2] > 190 && p[1] < 110 && p[0] < 110);
            assert!(red.count() > bytes.len() / 10);
            let kind = Kind::Emoji(text);
            assert_eq!(request(3, 17, &kind, false).unwrap()["reaction_type"]["emoji"], wire);
        }
        for other in ["🤍", "❤️‍🔥", "🔥"] {
            assert!(reaction_image(other).is_none());
        }
    }

    #[test]
    fn only_exact_available_emoji_are_offered_in_telegram_order() {
        let answer = json!({"top_reactions":[emoji("❤"),emoji("🔥")],
            "recent_reactions":[emoji("❤"),emoji("👏")],
            "popular_reactions":[emoji("🎉"),{"type":{"@type":"reactionTypePaid"}}]});
        let choices = Choices::parse(&answer, false);
        assert_eq!(choices.items, ["❤", "🔥", "👏", "🎉"].map(|s| Kind::Emoji(s.into())));
        assert!(!choices.permits(&Kind::Emoji("❤️".into())));
        assert_eq!(request(3, 17, &choices.items[0], false).unwrap()["reaction_type"]["emoji"], "❤");
        assert!(request(3, 17, &Kind::Paid, false).is_none());
    }

    #[test]
    fn custom_sticker_ids_survive_add_and_remove_without_using_the_display_glyph() {
        let raw = json!({"@type":"reactionTypeCustomEmoji", "custom_emoji_id":"5481812745104381123"});
        let kind = Kind::parse(&raw).unwrap();
        for remove in [true, false] {
            let req = request(-5, 41, &kind, remove).unwrap();
            assert_eq!(req["chat_id"], -5);
            assert_eq!(req["message_id"], 41);
            assert_eq!(req["reaction_type"], raw);
            assert_eq!(req["@type"], if remove { "removeMessageReaction" } else { "addMessageReaction" });
        }
        assert_ne!(kind, Kind::Custom(123));
        assert!(Kind::parse(&json!({"@type":"reactionTypeCustomEmoji"})).is_none());
    }

    #[test]
    fn premium_and_restrictions_are_per_message() {
        let mut answer = json!({"allow_custom_emoji":true, "top_reactions":[
            {"type":{"@type":"reactionTypeCustomEmoji","custom_emoji_id":"9"},"needs_premium":true},
            {"type":{"@type":"reactionTypeCustomEmoji","custom_emoji_id":"7"},"needs_premium":false}]});
        let basic = Choices::parse(&answer, false);
        assert!(basic.permits(&Kind::Custom(7)));
        assert!(!basic.permits(&Kind::Custom(9)));
        assert!(!basic.permits(&Kind::Custom(10)));
        assert!(Choices::parse(&answer, true).permits(&Kind::Custom(10)));
        answer["allow_custom_emoji"] = json!(false);
        assert!(!Choices::parse(&answer, true).permits(&Kind::Custom(10)));
        answer["unavailability_reason"] = json!({"@type":"reactionUnavailabilityReasonRestricted"});
        assert!(Choices::parse(&answer, true).items.is_empty());
        assert!(!Choices::parse(&Value::Null, true).permits(&Kind::Custom(7)));
    }

    #[test]
    fn pill_faces_follow_count_and_skip_hidden_or_duplicate_gaps() {
        use crate::store::Sender;
        let (me, ada, bo) = (Sender::User(1), Sender::User(3), Sender::User(4));
        let known = |sender: Sender| matches!(sender, Sender::User(id) if matches!(id, 1 | 3 | 4));
        let emoji = Kind::Emoji("🔥".into());
        let custom = Kind::Custom(9);

        let faces = |count, chosen, recent: &[Sender], direct| pill_reactors(&emoji, count, chosen, recent, direct, known);
        assert_eq!(faces(1, false, &[ada], None).unwrap(), vec![ada]);
        assert_eq!(pill_reactors(&custom, 2, false, &[ada, bo], None, known).unwrap(), vec![ada, bo]);
        assert_eq!(faces(2, true, &[ada, me], None).unwrap(), vec![ada, me]);

        assert!(faces(3, true, &[ada, bo, me], None).is_none());
        assert!(faces(4, false, &[ada], None).is_none());
        assert!(faces(0, true, &[], Some((me, ada))).is_none());
        assert!(pill_reactors(&Kind::Paid, 1, true, &[], Some((me, ada)), known).is_none());

        assert_eq!(faces(1, false, &[ada, ada], None).unwrap(), vec![ada]);
        assert_eq!(faces(2, false, &[ada, ada, bo, ada], None).unwrap(), vec![ada, bo]);
        assert!(faces(2, false, &[ada, ada], None).is_none());

        assert!(faces(1, true, &[Sender::User(9)], Some((me, ada))).is_none());
        assert!(faces(2, true, &[ada, Sender::User(9)], Some((me, ada))).is_none());
        assert!(faces(2, true, &[ada], Some((me, ada))).is_none());
        assert!(faces(1, true, &[Sender::User(0)], None).is_none());
        assert!(faces(1, false, &[Sender::Chat(0)], None).is_none());
        assert!(faces(1, true, &[], None).is_none());

        let direct = Some((me, ada));
        assert_eq!(faces(1, true, &[], direct).unwrap(), vec![me]);
        assert_eq!(faces(1, false, &[], direct).unwrap(), vec![ada]);
        assert_eq!(faces(2, true, &[], direct).unwrap(), vec![me, ada]);
        assert!(faces(2, false, &[], direct).is_none());
        assert!(faces(1, false, &[], Some((me, Sender::User(9)))).is_none());
        assert!(faces(1, true, &[], Some((Sender::User(9), ada))).is_none());
        assert!(faces(2, true, &[], Some((me, me))).is_none());
        assert!(faces(1, true, &[Sender::User(0)], direct).is_none());
    }
}
