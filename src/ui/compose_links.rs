//! Links in the composer: the preview a text message will carry (which
//! link, above or below the text, small or large media, or none), and the
//! editor behind ⇧⌘K that links the selected text.

use gpui::{AnyElement, Div, FontWeight, SharedString, Stateful, Subscription, div, prelude::*};
use serde_json::{Value, json};

use super::widgets::{ic, icon, icon_button, tab_button};
use super::*;
use crate::input::{LinkRequest, link_target};
use crate::theme::px;

/// How large the preview's picture is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) enum Size {
    /// Telegram decides.
    #[default]
    Auto,
    Small,
    Large,
}

/// What the sender chose for the preview. The default leaves every choice
/// to Telegram and sends no options at all.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Choice {
    /// The link to preview; None for the first in the text.
    pub url: Option<String>,
    pub disabled: bool,
    pub above: bool,
    pub size: Size,
}

impl Choice {
    /// The choice behind a message's `linkPreviewOptions` (Null for none),
    /// so an edit keeps what was sent.
    pub(super) fn from_options(options: &Value) -> Choice {
        if options["@type"] != "linkPreviewOptions" {
            return Choice::default();
        }
        let flag = |key: &str| options[key].as_bool().unwrap_or(false);
        Choice {
            url: options["url"].as_str().filter(|url| !url.is_empty()).map(str::to_string),
            disabled: flag("is_disabled"),
            above: flag("show_above_text"),
            size: if flag("force_large_media") {
                Size::Large
            } else if flag("force_small_media") {
                Size::Small
            } else {
                Size::Auto
            },
        }
    }

    /// `linkPreviewOptions` for a message whose links are `urls`, or None to
    /// leave Telegram's defaults.
    pub(super) fn options(&self, urls: &[String]) -> Option<Value> {
        if urls.is_empty() || *self == Choice::default() {
            return None;
        }
        if self.disabled {
            return Some(json!({"@type": "linkPreviewOptions", "is_disabled": true}));
        }
        // A link no longer in the text falls back to the first.
        let url = self.url.as_deref().filter(|url| urls.iter().any(|u| u == url)).unwrap_or("");
        Some(json!({
            "@type": "linkPreviewOptions", "is_disabled": false, "url": url,
            "force_small_media": self.size == Size::Small,
            "force_large_media": self.size == Size::Large,
            "show_above_text": self.above,
        }))
    }

    /// The link the preview shows.
    pub(super) fn target<'a>(&'a self, urls: &'a [String]) -> Option<&'a String> {
        self.url.as_ref().filter(|url| urls.contains(*url)).or(urls.first())
    }
}

/// Links a preview could show, in text order and once each: text links in
/// `formatted`, and the addresses TDLib finds in its text (`detected`, from
/// `getTextEntities`). Offsets are UTF-16 units.
pub(super) fn preview_urls(formatted: &Value, detected: &Value) -> Vec<String> {
    let units: Vec<u16> = formatted["text"].as_str().unwrap_or("").encode_utf16().collect();
    let mut found: Vec<(i64, String)> = Vec::new();
    for list in [&formatted["entities"], &detected["entities"]] {
        for entity in list.as_array().into_iter().flatten() {
            let offset = entity["offset"].as_i64().unwrap_or(-1);
            let length = entity["length"].as_i64().unwrap_or(0);
            let url = match entity["type"]["@type"].as_str() {
                Some("textEntityTypeTextUrl") => entity["type"]["url"].as_str().map(str::to_string),
                Some("textEntityTypeUrl") if offset >= 0 && length > 0 => {
                    units.get(offset as usize..(offset + length) as usize).map(String::from_utf16_lossy)
                }
                _ => None,
            };
            if let Some(url) = url.filter(|url| !url.is_empty()) {
                found.push((offset, url));
            }
        }
    }
    found.sort_by_key(|(offset, _)| *offset);
    let mut urls: Vec<String> = Vec::new();
    for (_, url) in found {
        if !urls.contains(&url) && urls.len() < 10 {
            urls.push(url);
        }
    }
    urls
}

/// The links in the composer's text once its markdown is parsed.
fn detect_urls(formatted: Value) -> Vec<String> {
    let text = formatted["text"].as_str().unwrap_or("");
    let linked = formatted["entities"].as_array().is_some_and(|list| list.iter().any(|e| e["type"]["@type"] == "textEntityTypeTextUrl"));
    // Every address Telegram links has a dot, and so does a markdown link's.
    if !text.contains('.') && !linked {
        return Vec::new();
    }
    let parsed = match crate::td::execute(&json!({"@type": "parseMarkdown", "text": formatted})) {
        Some(parsed) if parsed["@type"] == "formattedText" => parsed,
        _ => formatted,
    };
    let detected = crate::td::execute(&json!({"@type": "getTextEntities", "text": parsed["text"]})).unwrap_or(Value::Null);
    preview_urls(&parsed, &detected)
}

/// What the preview bar shows of a link.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Card {
    pub url: String,
    pub site: SharedString,
    pub title: SharedString,
    pub description: SharedString,
    pub large_media: bool,
}

pub(super) fn parse_card(url: &str, preview: &Value) -> Option<Card> {
    if preview["@type"] != "linkPreview" {
        return None;
    }
    let text = |v: &Value| v.as_str().unwrap_or("").trim().to_string();
    let site = [text(&preview["site_name"]), text(&preview["display_url"]), url.to_string()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap_or_default();
    Some(Card {
        url: url.to_string(),
        site: site.into(),
        title: text(&preview["title"]).into(),
        description: text(&preview["description"]["text"]).replace('\n', " ").into(),
        large_media: preview["has_large_media"].as_bool().unwrap_or(false),
    })
}

pub(super) struct LinkEditor {
    request: LinkRequest,
    field: gpui::Entity<TextInput>,
    error: Option<SharedString>,
    _subscription: Subscription,
}

#[derive(Default)]
pub(super) struct ComposeLinks {
    /// Chat, thread and edited message the state belongs to.
    key: Option<(i64, i64, i64)>,
    urls: Vec<String>,
    choice: Choice,
    /// What the edited message was sent with (default otherwise): the
    /// choice starts, and falls back, here.
    original: Choice,
    card: Option<Card>,
    /// The link last asked about, and whether its answer is still out.
    asked: Option<String>,
    loading: bool,
    /// Bumped whenever an answer in flight stops being wanted.
    seq: u64,
    editor: Option<LinkEditor>,
}

fn chip(id: &'static str, label: impl Into<SharedString>) -> Stateful<Div> {
    let label: SharedString = label.into();
    div()
        .id(id)
        .map(tab_button)
        .h(px(22.))
        .px(px(8.))
        .flex_none()
        .flex()
        .items_center()
        .rounded_full()
        .bg(theme::accent_alpha(0.1))
        .text_size(px(11.5))
        .text_color(theme::accent())
        .cursor_pointer()
        .hover(|s| s.bg(theme::accent_alpha(0.18)))
        .active(|s| s.opacity(0.75))
        .child(label)
}

impl Hotline {
    fn compose_key(&self) -> Option<(i64, i64, i64)> {
        let open = self.store.open.as_ref()?;
        Some((open.chat_id, open.thread.as_ref().map_or(0, |t| t.thread_id), self.editing.unwrap_or(0)))
    }

    /// Whether what the composer sends can carry a preview: a text message
    /// (or a text being edited) where the chat allows them.
    fn compose_previews_allowed(&self) -> bool {
        let Some(open) = &self.store.open else { return false };
        if self.editing.and_then(|id| self.store.find_message(id)).is_some_and(|m| !m.is_text()) {
            return false;
        }
        let mut probe = json!({"chat_id": open.chat_id, "input_message_content": {"@type": "inputMessageText"}});
        self.secret_decorate_send(&mut probe);
        probe["input_message_content"]["link_preview_options"].is_null()
    }

    /// Follow the composer: which links its text has, and a preview of the
    /// chosen one. Choices last until the text has no links or is sent.
    pub(super) fn compose_links_refresh(&mut self, cx: &mut Context<Self>) {
        let key = self.compose_key();
        if self.compose_links.key != key {
            let seq = self.compose_links.seq + 1;
            let edited = self.editing.and_then(|id| self.store.find_message(id));
            let original = edited.map(|m| Choice::from_options(&m.link_options)).unwrap_or_default();
            self.compose_links = ComposeLinks { key, seq, choice: original.clone(), original, ..ComposeLinks::default() };
        }
        let urls = if self.compose_previews_allowed() { detect_urls(self.composer.read(cx).formatted()) } else { Vec::new() };
        let state = &mut self.compose_links;
        if state.urls != urls {
            cx.notify();
        }
        state.urls = urls;
        if state.urls.is_empty() {
            if state.choice != state.original || state.asked.is_some() || state.card.is_some() {
                state.choice = state.original.clone();
                state.card = None;
                state.asked = None;
                state.loading = false;
                state.seq += 1;
            }
            return;
        }
        if state.choice.url.as_ref().is_some_and(|url| !state.urls.contains(url)) {
            state.choice.url = None;
        }
        if state.choice.disabled {
            return;
        }
        let Some(target) = state.choice.target(&state.urls).cloned() else { return };
        if state.asked.as_ref() != Some(&target) {
            self.fetch_link_card(target, cx);
        }
    }

    fn fetch_link_card(&mut self, url: String, cx: &mut Context<Self>) {
        // Nothing leaves for a chat that sends no previews (a secret chat
        // without the user's consent).
        if !self.compose_previews_allowed() {
            return;
        }
        let Some(open) = &self.store.open else { return };
        let (chat_id, epoch) = (open.chat_id, open.epoch);
        let state = &mut self.compose_links;
        state.seq += 1;
        state.asked = Some(url.clone());
        state.loading = true;
        let (seq, key) = (state.seq, state.key);
        let td = self.store.td.clone();
        let request = td.request(json!({
            "@type": "getLinkPreview",
            "text": {"@type": "formattedText", "text": url},
            "link_preview_options": {"@type": "linkPreviewOptions", "url": url},
        }));
        cx.spawn(async move |this, cx| {
            let result = request.await;
            this.update(cx, |this, cx| {
                let state = &this.compose_links;
                if state.seq != seq
                    || state.key != key
                    || !std::sync::Arc::ptr_eq(&td, &this.store.td)
                    || !this.store.window_is(chat_id, epoch)
                {
                    return;
                }
                let state = &mut this.compose_links;
                state.loading = false;
                state.card = result.ok().and_then(|preview| parse_card(&url, &preview));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// `linkPreviewOptions` for the text being sent from the composer.
    pub(super) fn compose_links_options(&self) -> Option<Value> {
        let state = &self.compose_links;
        if state.key.is_none() || state.key != self.compose_key() {
            return None;
        }
        state.choice.options(&state.urls)
    }

    /// Whether the edit's preview differs from what the message was sent
    /// with: an edit changing only that is still an edit.
    pub(super) fn compose_links_changed(&self) -> bool {
        let state = &self.compose_links;
        state.key.is_some() && state.key == self.compose_key() && state.choice.options(&state.urls) != state.original.options(&state.urls)
    }

    /// The composer was sent or emptied: the next message starts afresh.
    pub(super) fn compose_links_reset(&mut self) {
        let seq = self.compose_links.seq + 1;
        self.compose_links = ComposeLinks { seq, ..ComposeLinks::default() };
    }

    fn compose_links_choose(&mut self, change: impl FnOnce(&mut Choice, &[String]), cx: &mut Context<Self>) {
        let state = &mut self.compose_links;
        change(&mut state.choice, &state.urls);
        self.compose_links_refresh(cx);
        cx.notify();
    }

    // -- link editor --------------------------------------------------------

    /// ⇧⌘K in the composer: ask for the address of the selected text.
    pub(super) fn open_link_editor(&mut self, request: LinkRequest, window: &mut Window, cx: &mut Context<Self>) {
        if self.app_lock.locked || self.store.open.is_none() {
            return;
        }
        let url = request.url.clone().unwrap_or_default();
        let field = cx.new(|cx| {
            let mut input = TextInput::new(cx, "example.com");
            input.set_text(url, cx);
            input
        });
        let subscription = cx.subscribe_in(&field, window, |this, _, event, window, cx| match event {
            InputEvent::Submit => this.apply_link_editor(window, cx),
            InputEvent::Escape => this.close_link_editor(window, cx),
            InputEvent::Changed => {
                if this.compose_links.editor.as_mut().is_some_and(|editor| editor.error.take().is_some()) {
                    cx.notify();
                }
            }
            InputEvent::UpWhenEmpty => {}
        });
        window.focus(&field.focus_handle(cx), cx);
        self.compose_links.editor = Some(LinkEditor { request, field, error: None, _subscription: subscription });
        cx.notify();
    }

    fn apply_link_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.compose_links.editor else { return };
        let typed = editor.field.read(cx).text().to_string();
        match link_target(&typed) {
            Ok(url) => self.finish_link_editor(url, window, cx),
            Err(message) => {
                if let Some(editor) = self.compose_links.editor.as_mut() {
                    editor.error = Some(message.into());
                }
                cx.notify();
            }
        }
    }

    fn finish_link_editor(&mut self, url: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.compose_links.editor.take() else { return };
        let applied = self.composer.update(cx, |input, cx| input.set_link(&editor.request, url, cx));
        if !applied {
            self.show_notice("The message changed. Select the text and try again.", cx);
        }
        self.focus_composer(window, cx);
        cx.notify();
    }

    pub(super) fn close_link_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compose_links.editor.take().is_some() {
            self.focus_composer(window, cx);
            cx.notify();
        }
    }

    // -- rendering ----------------------------------------------------------

    /// The link editor, or the preview bar above the composer.
    pub(super) fn render_compose_links(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if let Some(editor) = &self.compose_links.editor {
            return Some(self.render_link_editor(editor, cx));
        }
        let state = &self.compose_links;
        if state.key.is_none() || state.key != self.compose_key() {
            return None;
        }
        let target = state.choice.target(&state.urls)?.clone();
        let row = || div().flex().items_center().gap(px(10.)).pl(px(10.)).pr(px(4.)).pb(px(8.));
        if state.choice.disabled {
            return Some(
                row()
                    .text_size(px(12.5))
                    .text_color(theme::text_dim())
                    .child(icon(ic::LINK, 16., theme::text_faint()))
                    .child(div().flex_1().min_w_0().truncate().child("Link preview off"))
                    .child(chip("link-preview-on", "Show preview").on_click(cx.listener(|this, _, _, cx| {
                        this.compose_links_choose(|choice, _| choice.disabled = false, cx);
                    })))
                    .into_any_element(),
            );
        }
        let card = state.card.as_ref().filter(|card| card.url == target);
        let title: SharedString = match card {
            Some(card) if !card.title.is_empty() => card.title.clone(),
            Some(card) => card.site.clone(),
            None => target.clone().into(),
        };
        let line: SharedString = match card {
            Some(card) if !card.description.is_empty() => card.description.clone(),
            Some(card) => card.site.clone(),
            None if state.loading => "Loading preview…".into(),
            None => "No preview for this link".into(),
        };
        let count = state.urls.len();
        let position = state.urls.iter().position(|url| *url == target).unwrap_or(0);
        let size_label = match state.choice.size {
            Size::Auto => "Media: auto",
            Size::Large => "Media: large",
            Size::Small => "Media: small",
        };
        let buttons = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .pt(px(4.))
            .when(count > 1, |buttons| {
                buttons.child(chip("link-preview-next", format!("Link {} of {count}", position + 1)).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.compose_links_choose(
                            |choice, urls| {
                                let at = choice.target(urls).and_then(|url| urls.iter().position(|u| u == url)).unwrap_or(0);
                                choice.url = urls.get((at + 1) % urls.len().max(1)).cloned();
                            },
                            cx,
                        );
                    },
                )))
            })
            .child(
                chip("link-preview-place", if state.choice.above { "Above text" } else { "Below text" })
                    .on_click(cx.listener(|this, _, _, cx| this.compose_links_choose(|choice, _| choice.above = !choice.above, cx))),
            )
            .when(card.is_none_or(|card| card.large_media), |buttons| {
                buttons.child(chip("link-preview-size", size_label).on_click(cx.listener(|this, _, _, cx| {
                    this.compose_links_choose(
                        |choice, _| {
                            choice.size = match choice.size {
                                Size::Auto => Size::Large,
                                Size::Large => Size::Small,
                                Size::Small => Size::Auto,
                            }
                        },
                        cx,
                    )
                })))
            });
        Some(
            row()
                .child(icon(ic::LINK, 18., theme::accent()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(10.))
                        .pr(px(10.))
                        .py(px(4.))
                        .rounded(px(theme::RADIUS_INSET))
                        .bg(theme::accent_alpha(0.1))
                        .child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::accent()).truncate().child(title))
                        .child(div().text_size(px(12.5)).text_color(theme::text_dim()).truncate().child(line))
                        .child(buttons),
                )
                .child(
                    icon_button("link-preview-off", ic::CLOSE, 30.)
                        .on_click(cx.listener(|this, _, _, cx| this.compose_links_choose(|choice, _| choice.disabled = true, cx))),
                )
                .into_any_element(),
        )
    }

    fn render_link_editor(&self, editor: &LinkEditor, cx: &mut Context<Self>) -> AnyElement {
        let request = &editor.request;
        let label = request.text.get(request.range.clone()).filter(|label| !label.trim().is_empty()).map(|label| {
            let short: String = label.chars().take(40).collect();
            let more = if label.chars().count() > 40 { "…" } else { "" };
            format!("Link for “{}{more}”", short.replace('\n', " "))
        });
        let title = label.unwrap_or_else(|| "Insert a link".to_string());
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .pl(px(10.))
            .pr(px(4.))
            .pb(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(ic::LINK, 18., theme::accent()))
                    .child(div().flex_1().min_w_0().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).text_color(theme::accent()).truncate().child(title)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(16.))
                            .bg(theme::field())
                            .border_1()
                            .border_color(theme::focus_ring(0.55))
                            .text_size(px(13.5))
                            .child(editor.field.clone()),
                    )
                    .when(request.url.is_some(), |row| {
                        row.child(chip("link-editor-remove", "Remove").on_click(cx.listener(|this, _, window, cx| {
                            this.finish_link_editor(None, window, cx)
                        })))
                    })
                    .child(chip("link-editor-apply", "Apply").on_click(cx.listener(|this, _, window, cx| this.apply_link_editor(window, cx))))
                    .child(icon_button("link-editor-cancel", ic::CLOSE, 30.).on_click(cx.listener(|this, _, window, cx| this.close_link_editor(window, cx)))),
            )
            .children(editor.error.clone().map(|error| div().pl(px(28.)).text_size(px(12.)).text_color(theme::hex(0xff5c5c)).child(error)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn urls(list: &[&str]) -> Vec<String> {
        list.iter().map(|url| url.to_string()).collect()
    }

    #[test]
    fn default_choices_send_no_options() {
        let links = urls(&["https://a.io", "https://b.io"]);
        assert_eq!(Choice::default().options(&links), None);
        let off = Choice { disabled: true, above: true, ..Choice::default() };
        assert_eq!(off.options(&links), Some(json!({"@type": "linkPreviewOptions", "is_disabled": true})));
        // Without links there is nothing to arrange.
        assert_eq!(off.options(&[]), None);
    }

    #[test]
    fn chosen_link_position_and_size_become_options() {
        let links = urls(&["https://a.io", "https://b.io"]);
        let choice = Choice { url: Some("https://b.io".into()), above: true, size: Size::Large, ..Choice::default() };
        assert_eq!(choice.target(&links).map(String::as_str), Some("https://b.io"));
        assert_eq!(
            choice.options(&links),
            Some(json!({
                "@type": "linkPreviewOptions", "is_disabled": false, "url": "https://b.io",
                "force_small_media": false, "force_large_media": true, "show_above_text": true,
            }))
        );
        // The chosen link was edited away: back to the first.
        let gone = urls(&["https://a.io"]);
        assert_eq!(choice.target(&gone).map(String::as_str), Some("https://a.io"));
        assert_eq!(choice.options(&gone).unwrap()["url"], "");
        let small = Choice { size: Size::Small, ..Choice::default() };
        assert_eq!(small.options(&links).unwrap()["force_small_media"], true);
    }

    #[test]
    fn an_edit_keeps_the_options_the_message_was_sent_with() {
        let links = urls(&["https://a.io", "https://b.io"]);
        // Sent without a preview: the edit still has none.
        let off = json!({"@type": "linkPreviewOptions", "is_disabled": true, "url": "", "force_small_media": false});
        let choice = Choice::from_options(&off);
        assert!(choice.disabled);
        assert_eq!(choice.options(&links), Some(json!({"@type": "linkPreviewOptions", "is_disabled": true})));
        // A chosen link, above the text and large, comes back as it was.
        let arranged = json!({
            "@type": "linkPreviewOptions", "is_disabled": false, "url": "https://b.io",
            "force_small_media": false, "force_large_media": true, "show_above_text": true,
        });
        let choice = Choice::from_options(&arranged);
        assert_eq!(choice, Choice { url: Some("https://b.io".into()), above: true, size: Size::Large, ..Choice::default() });
        assert_eq!(choice.options(&links), Some(arranged));
        // Telegram's defaults, or no options at all, send none.
        assert_eq!(Choice::from_options(&Value::Null), Choice::default());
        let defaults = json!({"@type": "linkPreviewOptions", "is_disabled": false, "url": ""});
        assert_eq!(Choice::from_options(&defaults).options(&links), None);
    }

    #[test]
    fn preview_links_follow_the_text_in_utf16() {
        // "😀" takes two UTF-16 units, so "x.io" starts at unit 3.
        let formatted = json!({"text": "😀 x.io and docs", "entities": [
            {"offset": 12, "length": 4, "type": {"@type": "textEntityTypeTextUrl", "url": "https://docs.rs"}},
            {"offset": 0, "length": 2, "type": {"@type": "textEntityTypeBold"}},
        ]});
        let detected = json!({"@type": "textEntities", "entities": [
            {"offset": 3, "length": 4, "type": {"@type": "textEntityTypeUrl"}},
            {"offset": 99, "length": 4, "type": {"@type": "textEntityTypeUrl"}},
        ]});
        assert_eq!(preview_urls(&formatted, &detected), urls(&["x.io", "https://docs.rs"]));
        assert!(preview_urls(&json!({"text": "plain"}), &Value::Null).is_empty());
    }

    #[test]
    fn cards_name_the_site_when_untitled() {
        let card = parse_card("https://x.io/a", &json!({
            "@type": "linkPreview", "url": "https://x.io/a", "display_url": "x.io/a", "site_name": "",
            "title": "", "description": {"text": "one\ntwo"}, "has_large_media": true,
        }))
        .unwrap();
        assert_eq!((card.site.as_ref(), card.description.as_ref(), card.large_media), ("x.io/a", "one two", true));
        assert_eq!(parse_card("https://x.io", &json!({"@type": "error"})), None);
    }
}
