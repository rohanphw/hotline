//! Text input: single-line (search, login) or wrapping multi-line (composer),
//! with IME support, selection, word/line navigation and clipboard.

use std::{collections::VecDeque, ops::Range};

use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, ContentMask, Context, CursorStyle, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, Focusable, GlobalElementId, Hsla,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point,
    SharedString, Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
    actions, div, fill, point, prelude::*, px, relative, size,
};
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

use crate::store::{Entity as Format, RichText};
use crate::theme;

actions!(
    text_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        WordLeft,
        WordRight,
        SelectWordLeft,
        SelectWordRight,
        SelectAll,
        Home,
        End,
        SelectHome,
        SelectEnd,
        DeleteWordLeft,
        DeleteToStart,
        ShowCharacterPalette,
        Paste,
        Cut,
        Copy,
        Submit,
        Newline,
        Escape,
        FormatBold,
        FormatItalic,
        FormatStrike,
        FormatCode,
        FormatSpoiler,
        FormatUnderline,
        FormatQuote,
        FormatLink,
        ClearFormatting,
        Undo,
        Redo,
    ]
);

pub fn bind_keys(cx: &mut App) {
    let c = Some("TextInput");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, c),
        KeyBinding::new("delete", Delete, c),
        KeyBinding::new("left", Left, c),
        KeyBinding::new("right", Right, c),
        KeyBinding::new("up", Up, c),
        KeyBinding::new("down", Down, c),
        KeyBinding::new("shift-left", SelectLeft, c),
        KeyBinding::new("shift-right", SelectRight, c),
        KeyBinding::new("shift-up", SelectUp, c),
        KeyBinding::new("shift-down", SelectDown, c),
        KeyBinding::new("alt-left", WordLeft, c),
        KeyBinding::new("alt-right", WordRight, c),
        KeyBinding::new("alt-shift-left", SelectWordLeft, c),
        KeyBinding::new("alt-shift-right", SelectWordRight, c),
        KeyBinding::new("cmd-a", SelectAll, c),
        KeyBinding::new("cmd-v", Paste, c),
        KeyBinding::new("cmd-c", Copy, c),
        KeyBinding::new("cmd-x", Cut, c),
        KeyBinding::new("home", Home, c),
        KeyBinding::new("end", End, c),
        KeyBinding::new("cmd-left", Home, c),
        KeyBinding::new("cmd-right", End, c),
        KeyBinding::new("ctrl-a", Home, c),
        KeyBinding::new("ctrl-e", End, c),
        KeyBinding::new("cmd-shift-left", SelectHome, c),
        KeyBinding::new("cmd-shift-right", SelectEnd, c),
        KeyBinding::new("alt-backspace", DeleteWordLeft, c),
        KeyBinding::new("cmd-backspace", DeleteToStart, c),
        KeyBinding::new("ctrl-cmd-space", ShowCharacterPalette, c),
        KeyBinding::new("enter", Submit, c),
        KeyBinding::new("shift-enter", Newline, c),
        KeyBinding::new("alt-enter", Newline, c),
        KeyBinding::new("escape", Escape, c),
        KeyBinding::new("cmd-b", FormatBold, c),
        KeyBinding::new("cmd-i", FormatItalic, c),
        KeyBinding::new("cmd-shift-x", FormatStrike, c),
        KeyBinding::new("cmd-shift-m", FormatCode, c),
        KeyBinding::new("cmd-shift-p", FormatSpoiler, c),
        KeyBinding::new("cmd-u", FormatUnderline, c),
        KeyBinding::new("cmd-shift-.", FormatQuote, c),
        KeyBinding::new("cmd->", FormatQuote, c),
        // ⌘K stays global search; links take ⇧⌘K.
        KeyBinding::new("cmd-shift-k", FormatLink, c),
        KeyBinding::new("cmd-shift-n", ClearFormatting, c),
        KeyBinding::new("cmd-z", Undo, c),
        KeyBinding::new("cmd-shift-z", Redo, c),
    ]);
}

/// Whether a paste carries files (copied in Finder) or a bare image (a
/// screenshot) rather than text. Text wins over an image that comes with it.
pub fn has_files(item: &ClipboardItem) -> bool {
    let entries = item.entries();
    let paths = entries.iter().any(|e| matches!(e, ClipboardEntry::ExternalPaths(p) if !p.paths().is_empty()));
    let image = entries.iter().any(|e| matches!(e, ClipboardEntry::Image(_)));
    paths || (image && item.text().is_none_or(|text| text.is_empty()))
}

/// Clipboard metadata key for Telegram entities of copied text, with UTF-16
/// offsets relative to that text. Plain text goes along for other apps.
const CLIPBOARD_ENTITIES: &str = "hotline_entities";

/// Copied text with its formatting and custom emoji, for pasting back into
/// a composer; anywhere else it is plain text.
pub fn clipboard_item(rich: &RichText) -> ClipboardItem {
    let text = rich.text.to_string();
    let formatted = formatted_text(&text, &rich.custom_emoji, &rich.entities, false);
    match formatted["entities"].as_array().filter(|list| !list.is_empty()) {
        Some(list) => {
            let mut metadata = serde_json::Map::new();
            metadata.insert(CLIPBOARD_ENTITIES.to_string(), Value::Array(list.clone()));
            ClipboardItem::new_string_with_json_metadata(text, Value::Object(metadata))
        }
        None => ClipboardItem::new_string(text),
    }
}

/// The formatting copied with the clipboard's text, if any.
pub fn clipboard_rich(item: &ClipboardItem) -> Option<RichText> {
    let text = item.text()?;
    let metadata = item.entries().iter().find_map(|entry| match entry {
        ClipboardEntry::String(string) => string.metadata_json::<Value>(),
        _ => None,
    })?;
    let entities = metadata.get(CLIPBOARD_ENTITIES)?.as_array()?.clone();
    let rich = RichText::parse(&json!({"text": text, "entities": entities}));
    Some(RichText { entities: composable(&rich.text, rich.entities), ..rich })
}

/// Part of a text with the styles cut to it and the custom emoji wholly in it.
pub fn slice_rich(rich: &RichText, range: Range<usize>) -> Option<RichText> {
    let text = rich.text.get(range.clone())?.to_string();
    let entities = rich
        .entities
        .iter()
        .filter_map(|(span, entity)| {
            let start = span.start.max(range.start);
            let end = span.end.min(range.end);
            (start < end).then(|| (start - range.start..end - range.start, entity.clone()))
        })
        .collect();
    let custom_emoji = rich
        .custom_emoji
        .iter()
        .filter(|(span, _)| span.start >= range.start && span.end <= range.end)
        .map(|(span, id)| (span.start - range.start..span.end - range.start, *id))
        .collect();
    Some(RichText { text: text.into(), entities, custom_emoji })
}

/// Whether two texts read the same in a composer: same characters, custom
/// emoji and kept styles. Links Telegram detects by itself don't count.
pub fn same_styles(a: &RichText, b: &RichText) -> bool {
    a.text == b.text
        && a.custom_emoji == b.custom_emoji
        && composable(&a.text, a.entities.clone()) == composable(&b.text, b.entities.clone())
}

/// The styles a composer keeps as entities. Links, mentions, e-mails and
/// phone numbers Telegram finds by itself are left to it, as are hashtags
/// and dates, which TDLib's markdown parser would refuse alongside.
fn composable_entity(text: &str, range: &Range<usize>, entity: &Format) -> bool {
    let Some(slice) = text.get(range.clone()).filter(|slice| !slice.is_empty()) else { return false };
    match entity {
        Format::Accent | Format::DateTime(_) => false,
        Format::Link(url) => {
            let url = url.as_ref();
            !(url == slice
                || url.strip_prefix("https://") == Some(slice)
                || url.strip_prefix("http://") == Some(slice)
                || url.starts_with("mailto:")
                || url.starts_with("tel:")
                || (slice.starts_with('@') && url.starts_with("https://t.me/")))
        }
        _ => true,
    }
}

fn composable(text: &str, entities: Vec<(Range<usize>, Format)>) -> Vec<(Range<usize>, Format)> {
    let mut kept: Vec<_> = entities.into_iter().filter(|(range, entity)| composable_entity(text, range, entity)).collect();
    // A full order, so the same styles always compare equal.
    kept.sort_by(|(a, x), (b, y)| {
        (a.start, a.end).cmp(&(b.start, b.end)).then_with(|| format!("{x:?}").cmp(&format!("{y:?}")))
    });
    kept
}

/// TDLib's type for a composer style.
fn entity_type(entity: &Format) -> Option<Value> {
    Some(match entity {
        Format::Bold => json!({"@type": "textEntityTypeBold"}),
        Format::Italic => json!({"@type": "textEntityTypeItalic"}),
        Format::Underline => json!({"@type": "textEntityTypeUnderline"}),
        Format::Strike => json!({"@type": "textEntityTypeStrikethrough"}),
        Format::Code => json!({"@type": "textEntityTypeCode"}),
        Format::Pre => json!({"@type": "textEntityTypePre"}),
        Format::Spoiler => json!({"@type": "textEntityTypeSpoiler"}),
        Format::Quote => json!({"@type": "textEntityTypeBlockQuote"}),
        Format::Link(url) => match url.strip_prefix("tg://user?id=").and_then(|id| id.parse::<i64>().ok()) {
            Some(user_id) => json!({"@type": "textEntityTypeMentionName", "user_id": user_id}),
            None => json!({"@type": "textEntityTypeTextUrl", "url": url.as_ref()}),
        },
        Format::DateTime(_) | Format::Accent => return None,
    })
}

/// `raw` as a `formattedText`, trimmed when `trim` is set. TDLib counts
/// UTF-16 units in the text it gets: styles are cut to what survives
/// trimming, and custom emoji that don't survive whole are dropped.
pub fn formatted_text(
    raw: &str,
    emoji: &[(Range<usize>, i64)],
    entities: &[(Range<usize>, Format)],
    trim: bool,
) -> Value {
    let text = if trim { raw.trim() } else { raw };
    let start = if trim { raw.len() - raw.trim_start().len() } else { 0 };
    let end = start + text.len();
    let mut formatted = json!({"@type": "formattedText", "text": text});
    if emoji.is_empty() && entities.is_empty() {
        return formatted;
    }
    let units = |range: Range<usize>| raw.get(range).map(|s| s.encode_utf16().count());
    let mut list = Vec::new();
    for (span, id) in emoji {
        if span.is_empty() || span.end > end {
            continue;
        }
        let (Some(offset), Some(length)) = (units(start..span.start), units(span.clone())) else { continue };
        list.push(json!({"@type": "textEntity", "offset": offset, "length": length,
            "type": {"@type": "textEntityTypeCustomEmoji", "custom_emoji_id": id.to_string()}}));
    }
    for (span, entity) in entities {
        let clipped = span.start.max(start)..span.end.min(end);
        if clipped.start >= clipped.end {
            continue;
        }
        let Some(kind) = entity_type(entity) else { continue };
        let (Some(offset), Some(length)) = (units(start..clipped.start), units(clipped)) else { continue };
        list.push(json!({"@type": "textEntity", "offset": offset, "length": length, "type": kind}));
    }
    formatted["entities"] = json!(list);
    formatted
}

/// Follow an edit with the styles around it: text typed inside a style
/// takes it, text typed at either edge does not.
fn edit_entities(entities: &mut Vec<(Range<usize>, Format)>, edit: Range<usize>, inserted: usize) {
    let moved = |at: usize| at - edit.len() + inserted;
    entities.retain_mut(|(span, _)| {
        let start = if span.start < edit.start {
            span.start
        } else if span.start >= edit.end {
            moved(span.start)
        } else {
            edit.start + inserted
        };
        let end = if span.end <= edit.start {
            span.end
        } else if span.end >= edit.end {
            moved(span.end)
        } else {
            edit.start
        };
        *span = start..end;
        start < end
    });
}

/// Take the styles matching `which` off `range`, keeping what lies outside.
fn clip_entities(entities: &mut Vec<(Range<usize>, Format)>, range: &Range<usize>, which: impl Fn(&Format) -> bool) {
    let mut kept = Vec::with_capacity(entities.len());
    for (span, entity) in entities.drain(..) {
        if !which(&entity) || span.end <= range.start || span.start >= range.end {
            kept.push((span, entity));
            continue;
        }
        if span.start < range.start {
            kept.push((span.start..range.start, entity.clone()));
        }
        if span.end > range.end {
            kept.push((range.end..span.end, entity));
        }
    }
    kept.sort_by_key(|(span, _)| span.start);
    *entities = kept;
}

/// Whether `range` is styled with `format` throughout.
fn covered(entities: &[(Range<usize>, Format)], range: &Range<usize>, format: &Format) -> bool {
    let mut spans: Vec<_> = entities.iter().filter(|(_, e)| e == format).map(|(span, _)| span.clone()).collect();
    spans.sort_by_key(|span| span.start);
    let mut reached = range.start;
    for span in spans {
        if span.start > reached {
            break;
        }
        reached = reached.max(span.end);
    }
    reached >= range.end
}

/// Style `range`, joining any same style it overlaps or touches.
fn add_entity(entities: &mut Vec<(Range<usize>, Format)>, range: Range<usize>, format: Format) {
    let mut joined = range;
    // A join can reach styles that only touch the widened range.
    let mut again = true;
    while again {
        again = false;
        entities.retain(|(span, entity)| {
            let touches = *entity == format && span.start <= joined.end && joined.start <= span.end;
            if touches {
                joined = joined.start.min(span.start)..joined.end.max(span.end);
                again = true;
            }
            !touches
        });
    }
    entities.push((joined, format));
    entities.sort_by_key(|(span, _)| span.start);
}

/// Turn a style on over `range`, or off where it already covers all of it.
fn toggle_entity(entities: &mut Vec<(Range<usize>, Format)>, range: Range<usize>, format: Format) {
    if covered(entities, &range, &format) {
        clip_entities(entities, &range, |entity| *entity == format);
    } else {
        add_entity(entities, range, format);
    }
}

/// What the link editor makes of a typed address: None removes the link.
pub fn link_target(typed: &str) -> Result<Option<String>, &'static str> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Ok(None);
    }
    if typed.chars().any(char::is_whitespace) {
        return Err("A link can't contain spaces.");
    }
    if typed.contains("://") || ["tg:", "mailto:", "tel:"].iter().any(|scheme| typed.starts_with(scheme)) {
        return Ok(Some(typed.to_string()));
    }
    if let Some(name) = typed.strip_prefix('@').filter(|name| !name.is_empty()) {
        return Ok(Some(format!("https://t.me/{name}")));
    }
    if !typed.contains('.') {
        return Err("Enter a web address, such as example.com.");
    }
    Ok(Some(format!("https://{typed}")))
}

/// Asked of the parent view: edit the link over `range` of `text`.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkRequest {
    pub range: Range<usize>,
    pub url: Option<SharedString>,
    /// The text the range belongs to; a changed text voids the request.
    pub text: SharedString,
}

/// Everything an edit can change, as it was at one moment.
#[derive(Clone, Debug, PartialEq)]
struct Snapshot {
    content: SharedString,
    custom_emoji: Vec<(Range<usize>, i64)>,
    entities: Vec<(Range<usize>, Format)>,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

/// Move an offset over the removal of `cut`.
fn past_cut(at: usize, cut: &Range<usize>) -> usize {
    if at <= cut.start {
        at
    } else if at >= cut.end {
        at - cut.len()
    } else {
        cut.start
    }
}

/// Clear formatting over `range` (the whole text when empty): styles and,
/// with markdown on, the markers of any markdown it touches. False when
/// there was nothing to clear.
fn clear_styles(state: &mut Snapshot, range: Range<usize>, markdown: bool) -> bool {
    let range = if range.is_empty() { 0..state.content.len() } else { range };
    let mut cuts: Vec<Range<usize>> = Vec::new();
    if markdown {
        for triple in markdown_spans(&state.content).chunks(3) {
            if let [(open, _), (body, _), (close, _)] = triple
                && body.start < range.end
                && range.start < body.end
            {
                cuts.push(open.clone());
                cuts.push(close.clone());
            }
        }
    }
    let styled = state.entities.iter().any(|(span, _)| span.start < range.end && range.start < span.end);
    if cuts.is_empty() && !styled {
        return false;
    }
    clip_entities(&mut state.entities, &range, |_| true);
    cuts.sort_by_key(|cut| std::cmp::Reverse(cut.start));
    let mut text = state.content.to_string();
    let mut selected = state.selected_range.clone();
    for cut in cuts {
        text.replace_range(cut.clone(), "");
        edit_emoji(&mut state.custom_emoji, cut.clone(), 0);
        edit_entities(&mut state.entities, cut.clone(), 0);
        selected = past_cut(selected.start, &cut)..past_cut(selected.end, &cut);
    }
    state.content = text.into();
    state.selected_range = selected;
    true
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum EditKind {
    Type,
    Delete,
}

/// Undo and redo steps of one input. Both are bounded, by count and by the
/// text they hold; the oldest undo steps are dropped first.
#[derive(Default)]
struct History {
    undo: VecDeque<Snapshot>,
    redo: Vec<Snapshot>,
    /// The last edit and where it left the caret: a run of typing (or of
    /// deleting) that carries on from there is one step.
    last: Option<(EditKind, usize)>,
}

impl History {
    const MAX_STEPS: usize = 200;
    const MAX_BYTES: usize = 4 << 20;

    fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
        self.last = None;
    }

    /// Remember the state an edit is about to replace.
    fn push(&mut self, before: Snapshot) {
        self.redo.clear();
        self.undo.push_back(before);
        self.trim();
    }

    fn undo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let previous = self.undo.pop_back()?;
        self.redo.push(current);
        self.last = None;
        Some(previous)
    }

    fn redo(&mut self, current: Snapshot) -> Option<Snapshot> {
        let next = self.redo.pop()?;
        self.undo.push_back(current);
        self.last = None;
        self.trim();
        Some(next)
    }

    fn bytes(&self) -> usize {
        self.undo.iter().chain(&self.redo).map(|s| s.content.len()).sum()
    }

    fn trim(&mut self) {
        while self.undo.len() > Self::MAX_STEPS || self.bytes() > Self::MAX_BYTES {
            if self.undo.pop_front().is_none() {
                self.redo.clear();
                break;
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    Changed,
    Submit,
    Escape,
    /// Up arrow pressed in an empty multi-line input (edit last message).
    UpWhenEmpty,
}

pub struct TextInput {
    focus_handle: FocusHandle,
    content: SharedString,
    custom_emoji: Vec<(Range<usize>, i64)>,
    /// Styles held as Telegram entities rather than markdown: pasted,
    /// applied with a shortcut, or kept from an edited message.
    entities: Vec<(Range<usize>, Format)>,
    /// Keeps entities at all; other inputs stay plain.
    rich: bool,
    /// Where ⇧⌘K goes: the parent's link editor, run after this input's update.
    on_link: Option<std::rc::Rc<dyn Fn(LinkRequest, &mut Window, &mut App)>>,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    multiline: bool,
    masked: bool,
    /// Style Telegram markdown (**bold**, __italic__, `code`…) as you type.
    markdown: bool,
    max_lines: usize,
    is_selecting: bool,
    scroll_y: Pixels,
    layout: Option<Laid>,
    /// Never filled for masked inputs; emptied whenever the text is set from
    /// outside (another chat's draft, a sent message).
    history: History,
    /// Pasted files and images are left to the parent view (see `has_files`).
    files: bool,
}

/// Result of the last paint, used for hit-testing and vertical movement.
struct Laid {
    /// One per `\n`-separated paragraph of the *display* text.
    lines: Vec<WrappedLine>,
    /// Display byte offset at which each paragraph starts.
    starts: Vec<usize>,
    /// Top of each paragraph relative to the content origin.
    tops: Vec<Pixels>,
    line_height: Pixels,
    bounds: Bounds<Pixels>,
    scroll_y: Pixels,
    display: SharedString,
}

impl Laid {
    fn paragraph_for(&self, display_offset: usize) -> usize {
        match self.starts.binary_search(&display_offset) {
            Ok(ix) => ix,
            Err(ix) => ix.saturating_sub(1),
        }
    }

    /// Position of a display offset relative to the content origin.
    fn position(&self, display_offset: usize) -> Point<Pixels> {
        if self.lines.is_empty() {
            return point(px(0.), px(0.));
        }
        let ix = self.paragraph_for(display_offset);
        let local = (display_offset - self.starts[ix]).min(self.lines[ix].len());
        let p = self.lines[ix]
            .position_for_index(local, self.line_height)
            .unwrap_or(point(px(0.), px(0.)));
        point(p.x, p.y + self.tops[ix])
    }

    /// Closest display offset to a point relative to the content origin.
    fn index_at(&self, position: Point<Pixels>) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        if position.y < px(0.) {
            return 0;
        }
        let mut ix = self.lines.len() - 1;
        for (i, top) in self.tops.iter().enumerate() {
            let height = self.lines[i].size(self.line_height).height;
            if position.y < *top + height {
                ix = i;
                break;
            }
        }
        let local = point(position.x.max(px(0.)), position.y - self.tops[ix]);
        let height = self.lines[ix].size(self.line_height).height;
        if local.y >= height {
            return self.starts[ix] + self.lines[ix].len();
        }
        let index = match self.lines[ix].closest_index_for_position(local, self.line_height) {
            Ok(index) | Err(index) => index,
        };
        self.starts[ix] + index.min(self.lines[ix].len())
    }

    fn content_height(&self) -> Pixels {
        match (self.tops.last(), self.lines.last()) {
            (Some(top), Some(line)) => *top + line.size(self.line_height).height,
            _ => self.line_height,
        }
    }
}

const MASK: &str = "•";

/// Keep the identity of each picked emoji through edits, even beside an
/// identical, manually typed fallback. Editing the emoji removes its entity.
fn edit_emoji(emoji: &mut Vec<(Range<usize>, i64)>, edit: Range<usize>, inserted: usize) {
    emoji.retain_mut(|(span, _)| {
        if span.start >= edit.end {
            span.start = span.start - edit.len() + inserted;
            span.end = span.end - edit.len() + inserted;
            true
        } else {
            span.end <= edit.start
        }
    });
}

impl TextInput {
    pub fn insert_custom_emoji(&mut self, emoji: &str, id: i64, cx: &mut Context<Self>) {
        let at = self.selected_range.start;
        self.replace_range(self.selected_range.clone(), emoji, cx);
        self.custom_emoji.push((at..at + emoji.len(), id));
        self.custom_emoji.sort_by_key(|(range, _)| range.start);
    }

    pub fn set_draft(&mut self, draft: crate::store::RichText, cx: &mut Context<Self>) {
        let entities = if self.rich { composable(&draft.text, draft.entities) } else { Vec::new() };
        self.set_text(draft.text, cx);
        self.custom_emoji = draft.custom_emoji;
        self.entities = entities;
    }

    /// The text, custom emoji and styles, as one value to keep or compare.
    pub fn rich_text(&self) -> RichText {
        RichText { text: self.content.clone(), entities: self.entities.clone(), custom_emoji: self.custom_emoji.clone() }
    }

    /// The trimmed text with its custom emoji and styles, for TDLib. Markdown
    /// is still to be parsed.
    pub fn formatted(&self) -> Value {
        formatted_text(&self.content, &self.custom_emoji, &self.entities, true)
    }

    pub fn new(cx: &mut Context<Self>, placeholder: impl Into<SharedString>) -> Self {
        TextInput {
            focus_handle: cx.focus_handle().tab_stop(true),
            content: SharedString::default(),
            custom_emoji: Vec::new(),
            entities: Vec::new(),
            rich: false,
            on_link: None,
            placeholder: placeholder.into(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            multiline: false,
            masked: false,
            markdown: false,
            max_lines: 1,
            is_selecting: false,
            scroll_y: px(0.),
            layout: None,
            history: History::default(),
            files: false,
        }
    }

    /// Leave pasted files and images to a `Paste` handler further up.
    pub fn files(mut self) -> Self {
        self.files = true;
        self
    }

    /// Keep formatting as entities: pasted styles, underline, quotes, links.
    pub fn rich(mut self) -> Self {
        self.rich = true;
        self
    }

    /// Let ⇧⌘K open a link editor; without one links can only be pasted.
    pub fn on_link_request(&mut self, handler: impl Fn(LinkRequest, &mut Window, &mut App) + 'static) {
        self.on_link = Some(std::rc::Rc::new(handler));
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            content: self.content.clone(),
            custom_emoji: self.custom_emoji.clone(),
            entities: self.entities.clone(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    /// Call before replacing `range` with `inserted`: saves an undo step,
    /// unless this edit carries on the run of typing or deleting before it.
    fn record(&mut self, range: &Range<usize>, inserted: &str) {
        if self.masked || (range.is_empty() && inserted.is_empty()) {
            return;
        }
        let kind = if inserted.is_empty() {
            Some(EditKind::Delete)
        } else if range.is_empty() && inserted != "\n" && inserted.graphemes(true).count() == 1 {
            Some(EditKind::Type)
        } else {
            None
        };
        let continues = match (kind, self.history.last) {
            // A new word starts a new step.
            (Some(EditKind::Type), Some((EditKind::Type, caret))) => {
                range.start == caret && !inserted.chars().all(char::is_whitespace)
            }
            (Some(EditKind::Delete), Some((EditKind::Delete, caret))) => range.end == caret || range.start == caret,
            _ => false,
        };
        if !continues {
            let before = self.snapshot();
            self.history.push(before);
        }
        self.history.last = kind.map(|kind| (kind, range.start + inserted.len()));
    }

    fn restore(&mut self, snapshot: Snapshot, window: &mut Window, cx: &mut Context<Self>) {
        self.content = snapshot.content;
        self.custom_emoji = snapshot.custom_emoji;
        self.entities = snapshot.entities;
        self.selected_range = snapshot.selected_range;
        self.selection_reversed = snapshot.selection_reversed;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        // Not while the input method is composing: its text is not a step.
        if self.marked_range.is_some() {
            return;
        }
        let current = self.snapshot();
        if let Some(previous) = self.history.undo(current) {
            self.restore(previous, window, cx);
        }
    }

    fn redo(&mut self, _: &Redo, window: &mut Window, cx: &mut Context<Self>) {
        if self.marked_range.is_some() {
            return;
        }
        let current = self.snapshot();
        if let Some(next) = self.history.redo(current) {
            self.restore(next, window, cx);
        }
    }

    /// Replace `range` (or the marked text an input method is composing).
    fn edit(&mut self, range: Range<usize>, new_text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let new_text = self.sanitize(new_text);
        if self.marked_range.is_some() {
            // The end of a composition, whose start was already recorded.
            self.history.last = None;
        } else {
            self.record(&range, &new_text);
        }
        edit_emoji(&mut self.custom_emoji, range.clone(), new_text.len());
        edit_entities(&mut self.entities, range.clone(), new_text.len());

        self.content =
            (self.content[0..range.start].to_owned() + &new_text + &self.content[range.end..]).into();
        self.selected_range = range.start + new_text.len()..range.start + new_text.len();
        self.selection_reversed = false;
        self.marked_range.take();
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    /// The range a deleting key removes: the selection, or from the caret to
    /// `to` when nothing is selected.
    fn delete_to(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.marked_range.is_none() && self.selected_range.is_empty() {
            let caret = self.cursor_offset();
            to.min(caret)..to.max(caret)
        } else {
            self.marked_range.clone().unwrap_or(self.selected_range.clone())
        };
        self.edit(range, "", window, cx)
    }

    /// Insert pasted text over the selection.
    pub fn paste_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = if self.multiline { text.replace("\r\n", "\n") } else { text.replace(['\n', '\r'], " ") };
        self.replace_text_in_range(None, &text, window, cx);
    }

    /// Paste the clipboard's text, with the formatting and custom emoji
    /// copied along with it when this input keeps them.
    pub fn paste_item(&mut self, item: &ClipboardItem, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = item.text() else { return };
        let rich = if self.rich && self.multiline && !self.masked { clipboard_rich(item) } else { None };
        // Offsets hold only for the text exactly as copied.
        let Some(rich) = rich.filter(|rich| &*rich.text == text.as_str() && !text.contains('\r')) else {
            self.paste_text(&text, window, cx);
            return;
        };
        let at = self.marked_range.clone().unwrap_or(self.selected_range.clone()).start;
        self.replace_text_in_range(None, &text, window, cx);
        if self.content.get(at..at + text.len()) != Some(text.as_str()) {
            return;
        }
        let shift = |span: &Range<usize>| span.start + at..span.end + at;
        for (span, entity) in rich.entities {
            add_entity(&mut self.entities, shift(&span), entity);
        }
        self.custom_emoji.extend(rich.custom_emoji.iter().map(|(span, id)| (shift(span), *id)));
        self.custom_emoji.sort_by_key(|(span, _)| span.start);
        cx.notify();
    }

    /// The selected text with the styles and custom emoji inside it.
    fn selected_rich(&self) -> RichText {
        slice_rich(&self.rich_text(), self.selected_range.clone()).unwrap_or_default()
    }

    fn style_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    /// Save an undo step for a change that is not typing.
    fn push_step(&mut self) {
        let before = self.snapshot();
        self.history.push(before);
        self.history.last = None;
    }

    /// Toggle a style held as an entity. Quotes take whole lines.
    fn toggle_style(&mut self, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rich || self.masked || self.marked_range.is_some() {
            return;
        }
        let mut range = self.selected_range.clone();
        if format == Format::Quote {
            range = self.line_start(range.start)..self.line_end(range.end);
        }
        if range.is_empty() {
            return;
        }
        self.push_step();
        toggle_entity(&mut self.entities, range, format);
        self.style_changed(window, cx);
    }

    /// Link the text in a request from `FormatLink`, or unlink it when `url`
    /// is None. With nothing selected the address itself is inserted. False
    /// when the text has changed since.
    pub fn set_link(&mut self, request: &LinkRequest, url: Option<String>, cx: &mut Context<Self>) -> bool {
        let len = self.content.len();
        if self.content != request.text
            || request.range.end > len
            || !self.content.is_char_boundary(request.range.start)
            || !self.content.is_char_boundary(request.range.end)
        {
            return false;
        }
        let mut range = request.range.clone();
        if range.is_empty() && url.is_none() {
            return true;
        }
        self.push_step();
        if range.is_empty()
            && let Some(url) = &url
        {
            let at = range.start;
            edit_emoji(&mut self.custom_emoji, at..at, url.len());
            edit_entities(&mut self.entities, at..at, url.len());
            self.content = format!("{}{}{}", &self.content[..at], url, &self.content[at..]).into();
            range = at..at + url.len();
        }
        clip_entities(&mut self.entities, &range, |entity| matches!(entity, Format::Link(_)));
        if let Some(url) = url {
            add_entity(&mut self.entities, range.clone(), Format::Link(url.into()));
        }
        self.selected_range = range.end..range.end;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.emit(InputEvent::Changed);
        cx.notify();
        true
    }

    pub fn multiline(mut self, max_lines: usize) -> Self {
        self.multiline = true;
        self.max_lines = max_lines.max(1);
        self
    }

    pub fn masked(mut self) -> Self {
        self.masked = true;
        self
    }

    pub fn markdown(mut self) -> Self {
        self.markdown = true;
        self
    }

    /// Wrap the selection in a markdown marker, or unwrap it if already wrapped.
    /// With nothing selected, insert an empty pair and put the cursor inside.
    fn toggle_wrap(&mut self, marker: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.markdown {
            return;
        }
        let range = self.selected_range.clone();
        let n = marker.len();
        let before = self.snapshot();
        self.history.push(before);
        self.history.last = None;
        let text = self.content.to_string();
        let wrapped_outside = range.start >= n
            && text[..range.start].ends_with(marker)
            && text[range.end..].starts_with(marker);
        let selected = &text[range.clone()];
        let wrapped_inside = selected.len() >= 2 * n && selected.starts_with(marker) && selected.ends_with(marker);

        let (new_text, new_range) = if wrapped_outside {
            (
                format!("{}{}{}", &text[..range.start - n], selected, &text[range.end + n..]),
                range.start - n..range.end - n,
            )
        } else if wrapped_inside {
            let inner = &selected[n..selected.len() - n];
            (
                format!("{}{}{}", &text[..range.start], inner, &text[range.end..]),
                range.start..range.start + inner.len(),
            )
        } else {
            (
                format!("{}{marker}{}{marker}{}", &text[..range.start], selected, &text[range.end..]),
                range.start + n..range.end + n,
            )
        };
        if wrapped_outside {
            for cut in [range.end..range.end + n, range.start - n..range.start] {
                edit_emoji(&mut self.custom_emoji, cut.clone(), 0);
                edit_entities(&mut self.entities, cut, 0);
            }
        } else if wrapped_inside {
            for cut in [range.end - n..range.end, range.start..range.start + n] {
                edit_emoji(&mut self.custom_emoji, cut.clone(), 0);
                edit_entities(&mut self.entities, cut, 0);
            }
        } else {
            for at in [range.end, range.start] {
                edit_emoji(&mut self.custom_emoji, at..at, n);
                edit_entities(&mut self.entities, at..at, n);
            }
        }
        self.content = new_text.into();
        self.selected_range = new_range;
        self.selection_reversed = false;
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    pub fn text(&self) -> &SharedString {
        &self.content
    }

    pub fn is_empty(&self) -> bool {
        self.content.is_empty()
    }

    pub fn set_text(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        // Whatever was typed before belongs to another draft.
        self.history.clear();
        self.custom_emoji.clear();
        self.entities.clear();
        self.content = text.into();
        let end = self.content.len();
        self.selected_range = end..end;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_y = px(0.);
        cx.notify();
    }

    pub fn set_placeholder(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.placeholder = text.into();
        cx.notify();
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.set_text("", cx);
    }

    /// Byte offset of the caret (the moving end of the selection).
    pub fn caret(&self) -> usize {
        self.cursor_offset()
    }

    /// Replace a byte range of the text and leave the caret after the
    /// insertion (for completions such as @mentions).
    pub fn replace_range(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        let len = self.content.len();
        let (start, end) = (range.start.min(len), range.end.min(len));
        if start > end || !self.content.is_char_boundary(start) || !self.content.is_char_boundary(end) {
            return;
        }
        self.record(&(start..end), text);
        self.history.last = None;
        edit_emoji(&mut self.custom_emoji, start..end, text.len());
        edit_entities(&mut self.entities, start..end, text.len());
        self.content = format!("{}{}{}", &self.content[..start], text, &self.content[end..]).into();
        let caret = start + text.len();
        self.selected_range = caret..caret;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    // -- display mapping (masked inputs show bullets) -----------------------

    fn display_text(&self) -> SharedString {
        if self.masked {
            MASK.repeat(self.content.chars().count()).into()
        } else {
            self.content.clone()
        }
    }

    fn to_display(&self, offset: usize) -> usize {
        if self.masked {
            self.content[..offset].chars().count() * MASK.len()
        } else {
            offset
        }
    }

    fn from_display(&self, display_offset: usize) -> usize {
        if self.masked {
            let chars = display_offset / MASK.len();
            self.content.char_indices().nth(chars).map(|(ix, _)| ix).unwrap_or(self.content.len())
        } else {
            display_offset.min(self.content.len())
        }
    }

    // -- movement -----------------------------------------------------------

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed { self.selected_range.start } else { self.selected_range.end }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        self.selected_range = offset..offset;
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        if self.selection_reversed {
            self.selected_range.start = offset
        } else {
            self.selected_range.end = offset
        };
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify()
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn previous_word(&self, offset: usize) -> usize {
        self.content[..offset]
            .unicode_word_indices()
            .next_back()
            .map(|(ix, _)| ix)
            .unwrap_or(0)
    }

    fn next_word(&self, offset: usize) -> usize {
        self.content[offset..]
            .unicode_word_indices()
            .next()
            .map(|(ix, word)| offset + ix + word.len())
            .unwrap_or(self.content.len())
    }

    fn line_start(&self, offset: usize) -> usize {
        self.content[..offset].rfind('\n').map(|ix| ix + 1).unwrap_or(0)
    }

    fn line_end(&self, offset: usize) -> usize {
        self.content[offset..].find('\n').map(|ix| offset + ix).unwrap_or(self.content.len())
    }

    /// Offset one visual row above/below the cursor, or None at the edge.
    fn vertical_target(&self, direction: f32) -> Option<usize> {
        let laid = self.layout.as_ref()?;
        if laid.display != self.display_text() {
            return None;
        }
        let position = laid.position(self.to_display(self.cursor_offset()));
        let y = position.y + laid.line_height * (0.5 + direction);
        if y < px(0.) || y >= laid.content_height() {
            return None;
        }
        Some(self.from_display(laid.index_at(point(position.x, y))))
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        let Some(laid) = self.layout.as_ref() else { return 0 };
        if self.content.is_empty() {
            return 0;
        }
        let local = point(
            position.x - laid.bounds.left(),
            position.y - laid.bounds.top() + laid.scroll_y,
        );
        self.from_display(laid.index_at(local))
    }

    // -- actions ------------------------------------------------------------

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx)
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.selected_range.end), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx)
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        if self.content.is_empty() {
            cx.emit(InputEvent::UpWhenEmpty);
            return;
        }
        let target = self.vertical_target(-1.).unwrap_or(0);
        self.move_to(target, window, cx);
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(1.).unwrap_or(self.content.len());
        self.move_to(target, window, cx);
    }

    fn select_up(&mut self, _: &SelectUp, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(-1.).unwrap_or(0);
        self.select_to(target, window, cx);
    }

    fn select_down(&mut self, _: &SelectDown, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.vertical_target(1.).unwrap_or(self.content.len());
        self.select_to(target, window, cx);
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn word_left(&mut self, _: &WordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.previous_word(self.cursor_offset()), window, cx);
    }

    fn word_right(&mut self, _: &WordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.next_word(self.cursor_offset()), window, cx);
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_word(self.cursor_offset()), window, cx);
    }

    fn select_word_right(&mut self, _: &SelectWordRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_word(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, window, cx);
        self.select_to(self.content.len(), window, cx)
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_start(self.cursor_offset()), window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.line_end(self.cursor_offset()), window, cx);
    }

    fn select_home(&mut self, _: &SelectHome, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_start(self.cursor_offset()), window, cx);
    }

    fn select_end(&mut self, _: &SelectEnd, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.line_end(self.cursor_offset()), window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.previous_boundary(self.cursor_offset());
        if self.selected_range.is_empty() && self.cursor_offset() == prev {
            return;
        }
        self.delete_to(prev, window, cx)
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_boundary(self.cursor_offset());
        if self.selected_range.is_empty() && self.cursor_offset() == next {
            return;
        }
        self.delete_to(next, window, cx)
    }

    fn delete_word_left(&mut self, _: &DeleteWordLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_to(self.previous_word(self.cursor_offset()), window, cx)
    }

    fn delete_to_start(&mut self, _: &DeleteToStart, window: &mut Window, cx: &mut Context<Self>) {
        self.delete_to(self.line_start(self.cursor_offset()), window, cx)
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Submit);
    }

    fn newline(&mut self, _: &Newline, window: &mut Window, cx: &mut Context<Self>) {
        if self.multiline {
            self.replace_text_in_range(None, "\n", window, cx);
        } else {
            cx.emit(InputEvent::Submit);
        }
    }

    /// A style markdown can spell: removed if the selection already has it
    /// as an entity (pasted, say), otherwise wrapped in markers. Inputs
    /// without markdown keep it as an entity.
    fn format(&mut self, marker: &str, format: Format, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.selected_range.clone();
        let as_entity = self.rich
            && !range.is_empty()
            && (!self.markdown || covered(&self.entities, &range, &format));
        if as_entity {
            self.toggle_style(format, window, cx);
        } else {
            self.toggle_wrap(marker, window, cx);
        }
    }

    fn format_bold(&mut self, _: &FormatBold, window: &mut Window, cx: &mut Context<Self>) {
        self.format("**", Format::Bold, window, cx);
    }

    fn format_italic(&mut self, _: &FormatItalic, window: &mut Window, cx: &mut Context<Self>) {
        self.format("__", Format::Italic, window, cx);
    }

    fn format_strike(&mut self, _: &FormatStrike, window: &mut Window, cx: &mut Context<Self>) {
        self.format("~~", Format::Strike, window, cx);
    }

    fn format_code(&mut self, _: &FormatCode, window: &mut Window, cx: &mut Context<Self>) {
        self.format("`", Format::Code, window, cx);
    }

    fn format_spoiler(&mut self, _: &FormatSpoiler, window: &mut Window, cx: &mut Context<Self>) {
        self.format("||", Format::Spoiler, window, cx);
    }

    fn format_underline(&mut self, _: &FormatUnderline, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_style(Format::Underline, window, cx);
    }

    fn format_quote(&mut self, _: &FormatQuote, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_style(Format::Quote, window, cx);
    }

    /// Ask the parent for an address: the selection's, or the link at the caret.
    fn format_link(&mut self, _: &FormatLink, window: &mut Window, cx: &mut Context<Self>) {
        let Some(handler) = self.on_link.clone() else { return };
        if !self.rich || self.masked || self.marked_range.is_some() {
            return;
        }
        let caret = self.cursor_offset();
        let at_caret = |span: &Range<usize>| span.start <= caret && caret <= span.end;
        let range = if self.selected_range.is_empty() {
            self.entities
                .iter()
                .find(|(span, entity)| matches!(entity, Format::Link(_)) && at_caret(span))
                .map(|(span, _)| span.clone())
                .unwrap_or(caret..caret)
        } else {
            self.selected_range.clone()
        };
        let url = self.entities.iter().find_map(|(span, entity)| match entity {
            Format::Link(url) if (span.start < range.end && range.start < span.end) || (range.is_empty() && at_caret(span)) => {
                Some(url.clone())
            }
            _ => None,
        });
        let request = LinkRequest { range, url, text: self.content.clone() };
        // Not now: the editor reads this input, which is busy until we return.
        window.defer(cx, move |window, cx| handler(request, window, cx));
    }

    fn clear_formatting(&mut self, _: &ClearFormatting, window: &mut Window, cx: &mut Context<Self>) {
        if !self.rich || self.masked || self.marked_range.is_some() {
            return;
        }
        let mut state = self.snapshot();
        if !clear_styles(&mut state, self.selected_range.clone(), self.markdown) {
            return;
        }
        self.push_step();
        self.content = state.content;
        self.custom_emoji = state.custom_emoji;
        self.entities = state.entities;
        self.selected_range = state.selected_range;
        self.style_changed(window, cx);
    }

    fn escape(&mut self, _: &Escape, _: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::Escape);
    }

    fn show_character_palette(&mut self, _: &ShowCharacterPalette, window: &mut Window, _: &mut Context<Self>) {
        window.show_character_palette();
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else { return };
        if self.files && has_files(&item) {
            // Attachments are the parent's business; it falls back to
            // `paste_text` when it cannot take them.
            cx.propagate();
            return;
        }
        self.paste_item(&item, window, cx);
    }

    /// The selection for the clipboard, with its styles when this input keeps them.
    fn selection_item(&self) -> ClipboardItem {
        if self.rich {
            clipboard_item(&self.selected_rich())
        } else {
            ClipboardItem::new_string(self.content[self.selected_range.clone()].to_string())
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(self.selection_item());
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() && !self.masked {
            cx.write_to_clipboard(self.selection_item());
            self.replace_text_in_range(None, "", window, cx)
        }
    }

    fn on_mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.is_selecting = true;
        let index = self.index_for_mouse_position(event.position);
        if event.click_count == 2 {
            let start = self.previous_word(self.next_boundary(index).min(self.content.len()));
            let end = self.next_word(start);
            self.move_to(start, window, cx);
            self.select_to(end, window, cx);
        } else if event.click_count >= 3 {
            self.move_to(self.line_start(index), window, cx);
            self.select_to(self.line_end(index), window, cx);
        } else if event.modifiers.shift {
            self.select_to(index, window, cx);
        } else {
            self.move_to(index, window, cx)
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    // -- utf16 --------------------------------------------------------------

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn sanitize<'a>(&self, text: &'a str) -> std::borrow::Cow<'a, str> {
        if !self.multiline && text.contains(['\n', '\r']) {
            text.replace(['\n', '\r'], " ").into()
        } else {
            text.into()
        }
    }
}

impl EventEmitter<InputEvent> for TextInput {}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(&self, _window: &mut Window, _cx: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        self.edit(range, new_text, window, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|range_utf16| self.range_from_utf16(range_utf16))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let new_text = self.sanitize(new_text);
        // A whole composition is one step, saved as it starts.
        if self.marked_range.is_none() {
            self.record(&range, &new_text);
        }
        self.history.last = None;
        edit_emoji(&mut self.custom_emoji, range.clone(), new_text.len());
        edit_entities(&mut self.entities, range.clone(), new_text.len());

        self.content =
            (self.content[0..range.start].to_owned() + &new_text + &self.content[range.end..]).into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_length_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|selected| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + selected.start.min(inserted_length_utf16)
                        ..insertion_start_utf16 + selected.end.min(inserted_length_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;

        window.notify_text_input_changed(&self.focus_handle);
        cx.emit(InputEvent::Changed);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        _bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let laid = self.layout.as_ref()?;
        if laid.display != self.display_text() {
            return None;
        }
        let start = laid.position(self.to_display(range.start));
        let end = laid.position(self.to_display(range.end));
        let origin = point(laid.bounds.left(), laid.bounds.top() - laid.scroll_y);
        Some(Bounds::from_corners(
            point(origin.x + start.x, origin.y + start.y),
            point(origin.x + end.x.max(start.x), origin.y + end.y + laid.line_height),
        ))
    }

    fn selection_bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Bounds<Pixels>> {
        self.bounds_for_range(range_utf16, bounds, window, cx).into_iter().collect()
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        self.layout.as_ref()?;
        Some(self.offset_to_utf16(self.index_for_mouse_position(point)))
    }
}

// ---------------------------------------------------------------------------
// Element
// ---------------------------------------------------------------------------

struct TextElement {
    input: Entity<TextInput>,
}

struct PrepaintState {
    laid: Laid,
    selection: Vec<Bounds<Pixels>>,
    cursor: Option<Bounds<Pixels>>,
    is_placeholder: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Span {
    /// The syntax characters themselves (`**`, backticks…), drawn faint.
    Marker,
    Bold,
    Italic,
    Strike,
    Code,
    Spoiler,
    Link,
}

/// Find Telegram-markdown spans in `text`. Mirrors what TDLib's `parseMarkdown`
/// accepts: **bold**, __italic__, ~~strike~~, ||spoiler||, `code`, ```pre```
/// and [label](url). Spans never overlap; code wins over everything inside it.
pub(crate) fn markdown_spans(text: &str) -> Vec<(Range<usize>, Span)> {
    const PAIRS: [(&str, Span); 6] = [
        ("```", Span::Code),
        ("`", Span::Code),
        ("**", Span::Bold),
        ("__", Span::Italic),
        ("~~", Span::Strike),
        ("||", Span::Spoiler),
    ];
    let mut spans = Vec::new();
    let mut ix = 0;
    'scan: while ix < text.len() {
        let rest = &text[ix..];
        for (marker, kind) in PAIRS {
            if !rest.starts_with(marker) {
                continue;
            }
            let n = marker.len();
            let body = &rest[n..];
            // Inline styles stay on one line; only fenced code may span lines.
            let limit = if marker == "```" { body.len() } else { body.find('\n').unwrap_or(body.len()) };
            if let Some(close) = body[..limit].find(marker).filter(|close| *close > 0) {
                spans.push((ix..ix + n, Span::Marker));
                spans.push((ix + n..ix + n + close, kind));
                spans.push((ix + n + close..ix + 2 * n + close, Span::Marker));
                ix += 2 * n + close;
                continue 'scan;
            }
        }
        if rest.starts_with('[') {
            let line = &rest[..rest.find('\n').unwrap_or(rest.len())];
            if let Some(mid) = line.find("](").filter(|mid| *mid > 1) {
                if let Some(close) = line[mid + 2..].find(')').filter(|close| *close > 0) {
                    let end = mid + 2 + close;
                    spans.push((ix..ix + 1, Span::Marker));
                    spans.push((ix + 1..ix + mid, Span::Link));
                    spans.push((ix + mid..ix + end + 1, Span::Marker));
                    ix += end + 1;
                    continue 'scan;
                }
            }
        }
        ix += rest.chars().next().map_or(1, char::len_utf8);
    }
    spans
}

fn shape(
    display: &SharedString,
    color: Hsla,
    marked: Option<Range<usize>>,
    markdown: bool,
    entities: &[(Range<usize>, Format)],
    wrap_width: Option<Pixels>,
    window: &mut Window,
) -> Vec<WrappedLine> {
    let style = window.text_style();
    let font_size = style.font_size.to_pixels(window.rem_size());
    let base = TextRun {
        len: 0,
        font: style.font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    let spans = if markdown { markdown_spans(display) } else { Vec::new() };
    let marked = marked.filter(|m| m.end <= display.len() && m.start < m.end);
    let entities: Vec<_> = entities
        .iter()
        .filter(|(range, _)| {
            range.start < range.end
                && range.end <= display.len()
                && display.is_char_boundary(range.start)
                && display.is_char_boundary(range.end)
        })
        .collect();

    // Cut the text wherever a style starts or stops, then style each piece.
    let mut cuts: Vec<usize> = vec![0, display.len()];
    cuts.extend(spans.iter().flat_map(|(range, _)| [range.start, range.end]));
    cuts.extend(entities.iter().flat_map(|(range, _)| [range.start, range.end]));
    cuts.extend(marked.iter().flat_map(|range| [range.start, range.end]));
    cuts.sort_unstable();
    cuts.dedup();

    let mut runs: Vec<TextRun> = Vec::with_capacity(cuts.len());
    for pair in cuts.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        let mut run = TextRun { len: end - start, ..base.clone() };
        if let Some((_, span)) = spans.iter().find(|(range, _)| range.start <= start && end <= range.end) {
            match span {
                Span::Marker => run.color = theme::text_faint().into(),
                Span::Bold => run.font.weight = gpui::FontWeight::BOLD,
                Span::Italic => run.font.style = gpui::FontStyle::Italic,
                Span::Strike => {
                    run.strikethrough = Some(gpui::StrikethroughStyle { thickness: px(1.), color: None })
                }
                Span::Code => {
                    run.font.family = "Menlo".into();
                    run.background_color = Some(theme::raised().into());
                }
                Span::Spoiler => run.background_color = Some(theme::raised().into()),
                Span::Link => run.color = theme::link().into(),
            }
        }
        for (_, format) in entities.iter().filter(|(range, _)| range.start <= start && end <= range.end) {
            match format {
                Format::Bold => run.font.weight = gpui::FontWeight::BOLD,
                Format::Italic => run.font.style = gpui::FontStyle::Italic,
                Format::Underline | Format::Link(_) => {
                    run.underline = Some(UnderlineStyle { color: None, thickness: px(1.), wavy: false });
                    if matches!(format, Format::Link(_)) {
                        run.color = theme::link().into();
                    }
                }
                Format::Strike => {
                    run.strikethrough = Some(gpui::StrikethroughStyle { thickness: px(1.), color: None })
                }
                Format::Code | Format::Pre => {
                    run.font.family = "Menlo".into();
                    run.background_color = Some(theme::raised().into());
                }
                Format::Spoiler => run.background_color = Some(theme::raised().into()),
                Format::Quote => run.background_color = Some(theme::accent_alpha(0.12).into()),
                Format::DateTime(_) | Format::Accent => {}
            }
        }
        if marked.as_ref().is_some_and(|m| m.start <= start && end <= m.end) {
            run.underline = Some(UnderlineStyle { color: Some(color), thickness: px(1.), wavy: false });
        }
        runs.push(run);
    }
    if runs.is_empty() {
        runs.push(base);
    }

    window
        .text_system()
        .shape_text(display.clone(), font_size, &runs, wrap_width, None)
        .map(|lines| lines.into_vec())
        .unwrap_or_default()
}

impl Element for TextElement {
    type RequestLayoutState = ();
    type PrepaintState = PrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let input = self.input.read(cx);
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        let line_height = window.line_height();

        if !input.multiline {
            style.size.height = line_height.into();
            return (window.request_layout(style, [], cx), ());
        }

        // Height depends on wrapping, which depends on the width we're given.
        let display = if input.content.is_empty() { input.placeholder.clone() } else { input.display_text() };
        let max_lines = input.max_lines;
        let markdown = input.markdown && !input.content.is_empty();
        let entities = if input.masked || input.content.is_empty() { Vec::new() } else { input.entities.clone() };
        let id = window.request_measured_layout(style, move |known, available, window, _cx| {
            let width = known.width.or(match available.width {
                gpui::AvailableSpace::Definite(width) => Some(width),
                _ => None,
            });
            let lines = shape(&display, Hsla::default(), None, markdown, &entities, width, window);
            let height: Pixels = lines
                .iter()
                .map(|line| line.size(line_height).height)
                .fold(px(0.), |a, b| a + b)
                .max(line_height)
                .min(line_height * max_lines as f32);
            size(width.unwrap_or(px(0.)), height)
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let input = self.input.read(cx);
        let line_height = window.line_height();
        let is_placeholder = input.content.is_empty();
        let display = if is_placeholder { input.placeholder.clone() } else { input.display_text() };
        let color = if is_placeholder { theme::text_faint().into() } else { window.text_style().color };
        let marked = input
            .marked_range
            .as_ref()
            .filter(|_| !is_placeholder)
            .map(|range| input.to_display(range.start)..input.to_display(range.end));
        let wrap_width = input.multiline.then_some(bounds.size.width);

        let markdown = input.markdown && !is_placeholder;
        let entities: &[(Range<usize>, Format)] = if input.masked || is_placeholder { &[] } else { &input.entities };
        let lines = shape(&display, color, marked, markdown, entities, wrap_width, window);
        let mut starts = Vec::with_capacity(lines.len());
        let mut tops = Vec::with_capacity(lines.len());
        let (mut offset, mut top) = (0, px(0.));
        for line in &lines {
            starts.push(offset);
            tops.push(top);
            offset += line.len() + 1;
            top += line.size(line_height).height;
        }

        let mut laid = Laid {
            lines,
            starts,
            tops,
            line_height,
            bounds,
            scroll_y: input.scroll_y,
            display: if is_placeholder { SharedString::default() } else { display },
        };

        let (cursor_display, selection_display) = if is_placeholder {
            (0, 0..0)
        } else {
            (
                input.to_display(input.cursor_offset()),
                input.to_display(input.selected_range.start)..input.to_display(input.selected_range.end),
            )
        };
        let cursor_position = if is_placeholder { point(px(0.), px(0.)) } else { laid.position(cursor_display) };

        // Keep the cursor in view when content is taller than the box.
        let max_scroll = (laid.content_height() - bounds.size.height).max(px(0.));
        let mut scroll_y = laid.scroll_y.min(max_scroll).max(px(0.));
        if cursor_position.y < scroll_y {
            scroll_y = cursor_position.y;
        } else if cursor_position.y + line_height > scroll_y + bounds.size.height {
            scroll_y = cursor_position.y + line_height - bounds.size.height;
        }
        laid.scroll_y = scroll_y;
        let origin = point(bounds.left(), bounds.top() - scroll_y);

        let mut selection = Vec::new();
        let mut cursor = None;
        if selection_display.is_empty() {
            cursor = Some(Bounds::new(
                point(origin.x + cursor_position.x, origin.y + cursor_position.y + px(1.)),
                size(px(1.5), line_height - px(2.)),
            ));
        } else {
            let start = laid.position(selection_display.start);
            let end = laid.position(selection_display.end);
            if start.y == end.y {
                selection.push(Bounds::from_corners(
                    point(origin.x + start.x, origin.y + start.y),
                    point(origin.x + end.x, origin.y + start.y + line_height),
                ));
            } else {
                selection.push(Bounds::from_corners(
                    point(origin.x + start.x, origin.y + start.y),
                    point(bounds.right(), origin.y + start.y + line_height),
                ));
                if end.y > start.y + line_height {
                    selection.push(Bounds::from_corners(
                        point(origin.x, origin.y + start.y + line_height),
                        point(bounds.right(), origin.y + end.y),
                    ));
                }
                selection.push(Bounds::from_corners(
                    point(origin.x, origin.y + end.y),
                    point(origin.x + end.x, origin.y + end.y + line_height),
                ));
            }
        }

        PrepaintState { laid, selection, cursor, is_placeholder }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(&focus_handle, ElementInputHandler::new(bounds, self.input.clone()), cx);

        let laid = &prepaint.laid;
        let origin = point(bounds.left(), bounds.top() - laid.scroll_y);
        let focused = focus_handle.is_focused(window);

        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if focused {
                for rect in prepaint.selection.drain(..) {
                    window.paint_quad(fill(rect, theme::selection()));
                }
            }
            for (line, top) in laid.lines.iter().zip(&laid.tops) {
                let line_origin = point(origin.x, origin.y + *top);
                // Skip paragraphs scrolled out of view.
                let height = line.size(laid.line_height).height;
                if line_origin.y + height < bounds.top() || line_origin.y > bounds.bottom() {
                    continue;
                }
                let _ = line.paint(line_origin, laid.line_height, TextAlign::Left, None, window, cx);
            }
            if focused && let Some(cursor) = prepaint.cursor.take() {
                window.paint_quad(fill(cursor, theme::accent()));
            }
        });

        let is_placeholder = prepaint.is_placeholder;
        let laid = std::mem::replace(
            &mut prepaint.laid,
            Laid {
                lines: Vec::new(),
                starts: Vec::new(),
                tops: Vec::new(),
                line_height: px(0.),
                bounds,
                scroll_y: px(0.),
                display: SharedString::default(),
            },
        );
        self.input.update(cx, |input, _cx| {
            input.scroll_y = laid.scroll_y;
            input.layout = (!is_placeholder).then_some(laid);
        });
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .w_full()
            .key_context("TextInput")
            .track_focus(&self.focus_handle(cx))
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_up))
            .on_action(cx.listener(Self::select_down))
            .on_action(cx.listener(Self::word_left))
            .on_action(cx.listener(Self::word_right))
            .on_action(cx.listener(Self::select_word_left))
            .on_action(cx.listener(Self::select_word_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::select_home))
            .on_action(cx.listener(Self::select_end))
            .on_action(cx.listener(Self::delete_word_left))
            .on_action(cx.listener(Self::delete_to_start))
            .on_action(cx.listener(Self::show_character_palette))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::newline))
            .on_action(cx.listener(Self::escape))
            .on_action(cx.listener(Self::format_bold))
            .on_action(cx.listener(Self::format_italic))
            .on_action(cx.listener(Self::format_strike))
            .on_action(cx.listener(Self::format_code))
            .on_action(cx.listener(Self::format_spoiler))
            .on_action(cx.listener(Self::format_underline))
            .on_action(cx.listener(Self::format_quote))
            .on_action(cx.listener(Self::format_link))
            .on_action(cx.listener(Self::clear_formatting))
            .on_action(cx.listener(Self::undo))
            .on_action(cx.listener(Self::redo))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .child(TextElement { input: cx.entity() })
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(text: &str) -> Vec<(&str, Span)> {
        markdown_spans(text)
            .into_iter()
            .filter(|(_, span)| *span != Span::Marker)
            .map(|(range, span)| (&text[range], span))
            .collect()
    }

    #[test]
    fn finds_inline_styles() {
        assert_eq!(kinds("a **b** c"), vec![("b", Span::Bold)]);
        assert_eq!(kinds("__it__ and ~~no~~"), vec![("it", Span::Italic), ("no", Span::Strike)]);
        assert_eq!(kinds("run `cargo test` now"), vec![("cargo test", Span::Code)]);
        assert_eq!(kinds("||secret||"), vec![("secret", Span::Spoiler)]);
        assert_eq!(kinds("see [docs](https://example.com)!"), vec![("docs", Span::Link)]);
    }

    #[test]
    fn code_wins_and_unclosed_is_plain() {
        assert_eq!(kinds("`a **b** c`"), vec![("a **b** c", Span::Code)]);
        assert_eq!(kinds("**open"), vec![]);
        assert_eq!(kinds("**a\nb**"), vec![]);
        assert_eq!(kinds("```\nfn x() {}\n```"), vec![("\nfn x() {}\n", Span::Code)]);
        assert_eq!(kinds("héllo **wörld** ✓"), vec![("wörld", Span::Bold)]);
    }

    fn state(text: &str, emoji: &[(Range<usize>, i64)], selected: Range<usize>) -> Snapshot {
        Snapshot {
            content: text.to_owned().into(),
            custom_emoji: emoji.to_vec(),
            entities: Vec::new(),
            selected_range: selected,
            selection_reversed: false,
        }
    }

    fn link(url: &str) -> Format {
        Format::Link(url.to_string().into())
    }

    #[test]
    fn styles_follow_typing_inside_but_not_at_their_edges() {
        let mut entities = vec![(2..6, Format::Bold)];
        edit_entities(&mut entities, 4..4, 3);
        assert_eq!(entities, vec![(2..9, Format::Bold)]);
        edit_entities(&mut entities, 9..9, 1);
        edit_entities(&mut entities, 2..2, 1);
        assert_eq!(entities, vec![(3..10, Format::Bold)]);
        // Replacing the head keeps the rest; replacing all of it drops it.
        edit_entities(&mut entities, 1..5, 1);
        assert_eq!(entities, vec![(2..7, Format::Bold)]);
        edit_entities(&mut entities, 0..8, 2);
        assert!(entities.is_empty());
    }

    #[test]
    fn toggling_a_style_adds_joins_and_removes_it() {
        let mut entities = Vec::new();
        toggle_entity(&mut entities, 0..4, Format::Underline);
        toggle_entity(&mut entities, 4..8, Format::Underline);
        assert_eq!(entities, vec![(0..8, Format::Underline)]);
        toggle_entity(&mut entities, 2..4, Format::Underline);
        assert_eq!(entities, vec![(0..2, Format::Underline), (4..8, Format::Underline)]);
        // Partly styled: the whole range takes it.
        toggle_entity(&mut entities, 1..6, Format::Underline);
        assert_eq!(entities, vec![(0..8, Format::Underline)]);
        clip_entities(&mut entities, &(0..8), |e| matches!(e, Format::Underline));
        assert!(entities.is_empty());
    }

    #[test]
    fn formatted_text_counts_utf16_after_trimming() {
        // "😀" is two UTF-16 units and four bytes.
        let raw = "  😀 bold\n> quote ";
        let bold = raw.find("bold").unwrap();
        let quote = raw.find("> quote").unwrap();
        let entities = vec![
            (bold..bold + 4, Format::Bold),
            (quote..raw.len(), Format::Quote),
            (0..2, Format::Italic),
            (bold..bold + 4, link("tg://user?id=12")),
            (bold..bold + 4, Format::Accent),
        ];
        let text = formatted_text(raw, &[(2..6, 9)], &entities, true);
        assert_eq!(text["text"], "😀 bold\n> quote");
        let list = text["entities"].as_array().unwrap();
        assert_eq!(list.len(), 4, "whitespace-only italics and hashtags are dropped");
        assert_eq!((&list[0]["offset"], &list[0]["length"]), (&json!(0), &json!(2)));
        assert_eq!(list[0]["type"]["custom_emoji_id"], "9");
        assert_eq!((&list[1]["offset"], &list[1]["length"]), (&json!(3), &json!(4)));
        assert_eq!(list[1]["type"]["@type"], "textEntityTypeBold");
        assert_eq!((&list[2]["offset"], &list[2]["length"]), (&json!(8), &json!(7)), "trailing space cut off");
        assert_eq!(list[2]["type"]["@type"], "textEntityTypeBlockQuote");
        assert_eq!(list[3]["type"], json!({"@type": "textEntityTypeMentionName", "user_id": 12}));
        // Nothing to add: plain text, as before.
        assert!(formatted_text(" hi ", &[], &[], true).get("entities").is_none());
    }

    #[test]
    fn rich_copies_keep_styles_emoji_and_text_links() {
        let rich = RichText {
            text: "😀 see docs".into(),
            entities: vec![(5..8, Format::Underline), (9..13, link("https://example.com/docs"))],
            custom_emoji: vec![(0..4, 7)],
        };
        let item = clipboard_item(&rich);
        assert_eq!(item.text().as_deref(), Some("😀 see docs"));
        assert_eq!(clipboard_rich(&item), Some(rich));
        // Plain text needs no metadata, and other apps' text has none.
        assert_eq!(clipboard_rich(&clipboard_item(&RichText::plain("hi"))), None);
        assert_eq!(clipboard_rich(&ClipboardItem::new_string("hi".into())), None);
    }

    #[test]
    fn detected_links_are_left_to_telegram() {
        let text = "example.com @sam https://x.io label";
        let entities = vec![
            (0..11, link("https://example.com")),
            (12..16, link("https://t.me/sam")),
            (17..29, link("https://x.io")),
            (30..35, link("https://x.io/label")),
            (30..35, Format::DateTime(json!({"@type": "textEntityTypeDateTime"}))),
        ];
        assert_eq!(&text[30..35], "label");
        assert_eq!(composable(text, entities), vec![(30..35, link("https://x.io/label"))]);
    }

    #[test]
    fn clearing_removes_styles_and_markdown_markers_in_range() {
        let text = "a **bold** [docs](https://x.io) ~~s~~";
        let mut s = state_with(text, 0..0, vec![(0..1, Format::Underline), (32..37, Format::Underline)]);
        assert!(clear_styles(&mut s, 0..text.len(), true));
        assert_eq!(s.content.as_ref(), "a bold docs s");
        assert!(s.entities.is_empty());
        assert!(!clear_styles(&mut s, 0..0, true), "nothing left to clear");

        // Only what the selection touches.
        let mut s = state_with("**a** **b**", 8..9, vec![(0..2, Format::Quote)]);
        assert!(clear_styles(&mut s, 8..9, true));
        assert_eq!(s.content.as_ref(), "**a** b");
        assert_eq!(s.entities, vec![(0..2, Format::Quote)]);
        assert_eq!(s.selected_range, 6..7);
    }

    fn state_with(text: &str, selected: Range<usize>, entities: Vec<(Range<usize>, Format)>) -> Snapshot {
        Snapshot { entities, ..state(text, &[], selected) }
    }

    #[test]
    fn typed_link_addresses() {
        assert_eq!(link_target(" example.com/a "), Ok(Some("https://example.com/a".into())));
        assert_eq!(link_target("http://x.io"), Ok(Some("http://x.io".into())));
        assert_eq!(link_target("@hotline"), Ok(Some("https://t.me/hotline".into())));
        assert_eq!(link_target("tg://user?id=5"), Ok(Some("tg://user?id=5".into())));
        assert_eq!(link_target("  "), Ok(None));
        assert!(link_target("two words.com").is_err());
        assert!(link_target("nodot").is_err());
    }

    #[test]
    fn undo_and_redo_restore_text_emoji_and_selection() {
        let mut history = History::default();
        let typed = state("hi 😀", &[], 0..2);
        let picked = state("hi 😀😀", &[(7..11, 42)], 11..11);
        let replaced = state("x", &[], 1..1);
        history.push(typed.clone());
        history.push(picked.clone());

        assert_eq!(history.undo(replaced.clone()), Some(picked.clone()));
        assert_eq!(history.undo(picked.clone()), Some(typed.clone()));
        assert_eq!(history.undo(typed.clone()), None);
        assert_eq!(history.redo(typed.clone()), Some(picked.clone()));
        assert_eq!(history.redo(picked.clone()), Some(replaced.clone()));
        assert_eq!(history.redo(replaced.clone()), None);

        // A new edit after undoing drops what could have been redone.
        assert_eq!(history.undo(replaced), Some(picked.clone()));
        history.push(picked);
        assert!(history.redo.is_empty());
    }

    #[test]
    fn history_is_bounded_and_cleared() {
        let mut history = History::default();
        for ix in 0..History::MAX_STEPS + 50 {
            history.push(state(&ix.to_string(), &[], 0..0));
        }
        assert_eq!(history.undo.len(), History::MAX_STEPS);
        assert_eq!(history.undo.front().unwrap().content.as_ref(), "50");

        // Large texts are dropped oldest first, down to nothing if need be.
        let large = "x".repeat(History::MAX_BYTES / 2 + 1);
        history.push(state(&large, &[], 0..0));
        assert!(history.bytes() <= History::MAX_BYTES);
        assert_eq!(history.undo.back().unwrap().content.len(), large.len());
        history.push(state(&large, &[], 0..0));
        assert_eq!(history.undo.len(), 1);
        history.push(state(&"x".repeat(History::MAX_BYTES + 1), &[], 0..0));
        assert!(history.undo.is_empty() && history.redo.is_empty());

        history.push(state("a", &[], 0..0));
        history.undo(state("b", &[], 0..0));
        history.last = Some((EditKind::Type, 1));
        history.clear();
        assert!(history.undo.is_empty() && history.redo.is_empty() && history.last.is_none());
    }

    #[test]
    fn finder_files_take_priority_over_their_text_paths() {
        let mut item = ClipboardItem::new_string("/tmp/example.pdf".into());
        let paths = gpui::ExternalPaths(vec![std::path::PathBuf::from("/tmp/example.pdf")].into());
        item.entries.insert(0, ClipboardEntry::ExternalPaths(paths));
        assert!(has_files(&item));
    }

    #[test]
    fn pasted_text_stays_text_and_bare_images_are_files() {
        assert!(!has_files(&ClipboardItem::new_string("hello".into())));
        let image = gpui::Image::from_bytes(gpui::ImageFormat::Png, vec![1, 2, 3]);
        assert!(has_files(&ClipboardItem::new_image(&image)));
    }

    #[test]
    fn spans_cover_disjoint_ranges() {
        let text = "**a** __b__ `c` [d](e) ~~f~~ ||g||";
        let spans = markdown_spans(text);
        for pair in spans.windows(2) {
            assert!(pair[0].0.end <= pair[1].0.start);
        }
    }
}

#[test]
fn custom_emoji_follow_edits_and_drop_on_replacement() {
    let mut emoji = vec![(4..8, 7), (8..12, 9)];
    edit_emoji(&mut emoji, 4..4, 4);
    assert_eq!(emoji, vec![(8..12, 7), (12..16, 9)]);
    edit_emoji(&mut emoji, 8..12, 1);
    assert_eq!(emoji, vec![(9..13, 9)]);
    edit_emoji(&mut emoji, 10..10, 1);
    assert!(emoji.is_empty());
}
