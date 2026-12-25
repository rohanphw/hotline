//! Changes made to one attachment before it is sent: a picture turned,
//! cropped or drawn on, media hidden behind a spoiler, a video given a cover.
//!
//! The chosen file is never touched. An edited picture is written as a new
//! file (same name and type, in a folder of its own beside pasted images) and
//! sent in place of the original; editing again always starts from the
//! original. Decoding and encoding run off the main thread.
//!
//! Crop rectangles and strokes are kept as fractions of the turned picture
//! before cropping, so they survive further turns and line up with the
//! editor's preview whatever its size.
use super::*;
use gpui::{
    Bounds, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, Hsla, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels,
    Point, canvas, fill, point, size,
};
use image::{DynamicImage, ImageDecoder, ImageReader};
use std::path::Path;

/// A spot on the picture, as fractions of its width and height.
pub(super) type Spot = (f32, f32);

/// The same spot after the picture turns a quarter clockwise.
fn turn_spot((x, y): Spot) -> Spot {
    (1. - y, x)
}

/// Part of the picture to keep.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Crop {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Crop {
    /// Smaller than this (of either side) is taken as a slip, not a crop.
    const MIN: f32 = 0.05;

    /// The rectangle dragged out between two spots, if it is large enough.
    pub(super) fn between(a: Spot, b: Spot) -> Option<Crop> {
        let clamp = |v: f32| v.clamp(0., 1.);
        let (x0, x1) = (clamp(a.0.min(b.0)), clamp(a.0.max(b.0)));
        let (y0, y1) = (clamp(a.1.min(b.1)), clamp(a.1.max(b.1)));
        (x1 - x0 >= Self::MIN && y1 - y0 >= Self::MIN).then_some(Crop { x: x0, y: y0, w: x1 - x0, h: y1 - y0 })
    }

    fn turned(self) -> Crop {
        Crop { x: 1. - (self.y + self.h), y: self.x, w: self.h, h: self.w }
    }

    /// The rectangle in a `width` x `height` picture: whole pixels, at least
    /// one, never past the edge.
    fn pixels(self, width: u32, height: u32) -> (u32, u32, u32, u32) {
        let edge = |fraction: f32, side: u32| ((fraction * side as f32).round().max(0.) as u32).min(side.saturating_sub(1));
        let (x, y) = (edge(self.x, width), edge(self.y, height));
        let w = ((self.w * width as f32).round() as u32).clamp(1, width - x);
        let h = ((self.h * height as f32).round() as u32).clamp(1, height - y);
        (x, y, w, h)
    }
}

/// Pen colours offered for drawing.
pub(super) const COLORS: [u32; 5] = [0xff3b30, 0xffcc00, 0x34c759, 0x0a84ff, 0xffffff];
/// Pen width, as a fraction of the picture's shorter side.
const PEN: f32 = 0.012;

/// One line drawn on the picture.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stroke {
    pub points: Vec<Spot>,
    pub color: u32,
    pub width: f32,
}

/// How a picture is changed. The default leaves it as it is.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Picture {
    /// Quarter turns clockwise.
    pub turns: u8,
    pub crop: Option<Crop>,
    pub strokes: Vec<Stroke>,
}

impl Picture {
    pub(super) fn is_original(&self) -> bool {
        self.turns % 4 == 0 && self.crop.is_none() && self.strokes.is_empty()
    }

    fn turn_clockwise(&mut self) {
        self.turns = (self.turns + 1) % 4;
        self.crop = self.crop.map(Crop::turned);
        for stroke in &mut self.strokes {
            for spot in &mut stroke.points {
                *spot = turn_spot(*spot);
            }
        }
    }

    /// A quarter turn to the left, as Telegram's editor turns.
    pub(super) fn turn_left(&mut self) {
        for _ in 0..3 {
            self.turn_clockwise();
        }
    }

    /// Only the turn: what the editor shows under its crop and strokes.
    fn turned_only(&self) -> Picture {
        Picture { turns: self.turns % 4, ..Picture::default() }
    }
}

/// Options for one item that change how it is sent rather than its pixels.
/// Further per-item fields of the input content belong here and in
/// [`decorate`]. View-once is chosen for the whole selection and marked on
/// the finished requests (`view_once.rs`), after this has run.
///
/// TDLib takes neither spoilers nor covers in secret chats, and no cover on
/// self-destructing media (see [`cover_with_self_destruct`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Options {
    pub spoiler: bool,
    /// A photo shown before a video plays.
    pub cover: Option<File>,
}

/// Apply per-item options and the caption position to one input message
/// content. Fields go only where TDLib's type has them, so documents and
/// audio pass through unchanged.
pub(super) fn decorate(content: &mut Value, options: &Options, caption_above: bool) {
    if content.get("has_spoiler").is_some() {
        content["has_spoiler"] = json!(options.spoiler);
    }
    if content.get("show_caption_above_media").is_some() {
        content["show_caption_above_media"] = json!(caption_above);
    }
    if content["@type"] == "inputMessageVideo"
        && let Some(cover) = &options.cover
    {
        content["video"]["cover"] = json!({"@type": "inputFileLocal", "path": cover.path.to_string_lossy()});
    }
}

/// A request that would send a video with both a cover and a self-destruct
/// timer, which TDLib refuses.
pub(super) fn cover_with_self_destruct(request: &Value) -> bool {
    let one = std::slice::from_ref(&request["input_message_content"]);
    let contents = request["input_message_contents"].as_array().map_or(one, Vec::as_slice);
    contents
        .iter()
        .any(|content| content["video"].get("cover").is_some() && content["self_destruct_type"].is_object())
}

/// Pictures the editor can decode and write back in the same format.
pub(super) fn editable(path: &Path) -> bool {
    matches!(util::extension(&path.to_string_lossy()).as_str(), "jpg" | "jpeg" | "png" | "webp")
}

/// A picture written by [`render`].
#[derive(Debug)]
pub(super) struct Rendered {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

const UNREADABLE: &str = "This picture can't be edited. Try a JPEG, PNG or WebP image.";
const UNWRITABLE: &str = "The edited picture couldn't be saved.";

/// Write `source` changed by `picture` to a new file in a folder of its own
/// inside `directory`. With `preview`, the result is a small PNG for the
/// editor; otherwise a full-size file with the original's name and type.
/// The folder is named so `sweep_pasted` clears it out in time.
pub(super) fn render(source: &Path, picture: &Picture, directory: &Path, preview: Option<u32>) -> Result<Rendered, String> {
    if !editable(source) {
        return Err(UNREADABLE.into());
    }
    let mut decoder = ImageReader::open(source)
        .and_then(|reader| reader.with_guessed_format())
        .ok()
        .and_then(|reader| reader.into_decoder().ok())
        .ok_or(UNREADABLE)?;
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut photo = DynamicImage::from_decoder(decoder).map_err(|_| UNREADABLE)?;
    // Upright as shown, since the new file carries no orientation tag.
    photo.apply_orientation(orientation);
    if let Some(side) = preview
        && (photo.width() > side || photo.height() > side)
    {
        photo = photo.resize(side, side, image::imageops::FilterType::Triangle);
    }
    photo = match picture.turns % 4 {
        1 => photo.rotate90(),
        2 => photo.rotate180(),
        3 => photo.rotate270(),
        _ => photo,
    };
    if !picture.strokes.is_empty() {
        photo = draw(photo, &picture.strokes);
    }
    if let Some(crop) = picture.crop {
        let (x, y, w, h) = crop.pixels(photo.width(), photo.height());
        photo = photo.crop_imm(x, y, w, h);
    }
    let name = if preview.is_some() {
        std::ffi::OsString::from("preview.png")
    } else {
        source.file_name().ok_or(UNREADABLE)?.to_owned()
    };
    let folder = unique_folder(directory).map_err(|_| UNWRITABLE)?;
    let path = folder.join(name);
    if let Err(why) = write(&photo, &path) {
        std::fs::remove_file(&path).ok();
        std::fs::remove_dir(&folder).ok();
        return Err(why);
    }
    Ok(Rendered { path, width: photo.width(), height: photo.height() })
}

fn unique_folder(directory: &Path) -> std::io::Result<PathBuf> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(directory)?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let folder = directory.join(format!(
        "{PASTED_PREFIX}edit-{stamp}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir(&folder)?;
    Ok(folder)
}

/// Encode by the file's extension, keeping its type.
fn write(photo: &DynamicImage, path: &Path) -> Result<(), String> {
    use image::codecs::{jpeg::JpegEncoder, png::PngEncoder, webp::WebPEncoder};
    let file = std::fs::File::create(path).map_err(|_| UNWRITABLE)?;
    let mut out = std::io::BufWriter::new(file);
    let written = match util::extension(&path.to_string_lossy()).as_str() {
        "jpg" | "jpeg" => DynamicImage::ImageRgb8(photo.to_rgb8()).write_with_encoder(JpegEncoder::new_with_quality(&mut out, 92)),
        "webp" => DynamicImage::ImageRgba8(photo.to_rgba8()).write_with_encoder(WebPEncoder::new_lossless(&mut out)),
        "png" => photo.write_with_encoder(PngEncoder::new(&mut out)),
        _ => return Err(UNWRITABLE.into()),
    };
    written.map_err(|_| UNWRITABLE)?;
    std::io::Write::flush(&mut out).map_err(|_| UNWRITABLE.into())
}

fn draw(photo: DynamicImage, strokes: &[Stroke]) -> DynamicImage {
    let mut rgba = photo.into_rgba8();
    let (width, height) = rgba.dimensions();
    let Some(mut pixmap) = tiny_skia::Pixmap::new(width, height) else {
        return DynamicImage::ImageRgba8(rgba);
    };
    for (to, from) in pixmap.pixels_mut().iter_mut().zip(rgba.pixels()) {
        *to = tiny_skia::ColorU8::from_rgba(from[0], from[1], from[2], from[3]).premultiply();
    }
    let side = width.min(height) as f32;
    for stroke in strokes {
        let Some(&(x, y)) = stroke.points.first() else { continue };
        let mut path = tiny_skia::PathBuilder::new();
        path.move_to(x * width as f32, y * height as f32);
        if stroke.points.len() == 1 {
            // A dot: a line too short to see, with round ends.
            path.line_to(x * width as f32 + 0.01, y * height as f32);
        }
        for &(x, y) in &stroke.points[1..] {
            path.line_to(x * width as f32, y * height as f32);
        }
        let Some(path) = path.finish() else { continue };
        let mut paint = tiny_skia::Paint::default();
        let [_, r, g, b] = stroke.color.to_be_bytes();
        paint.set_color_rgba8(r, g, b, 255);
        paint.anti_alias = true;
        let pen = tiny_skia::Stroke {
            width: (stroke.width * side).max(1.),
            line_cap: tiny_skia::LineCap::Round,
            line_join: tiny_skia::LineJoin::Round,
            ..Default::default()
        };
        pixmap.stroke_path(&path, &paint, &pen, tiny_skia::Transform::identity(), None);
    }
    for (to, from) in rgba.pixels_mut().zip(pixmap.pixels()) {
        let c = from.demultiply();
        *to = image::Rgba([c.red(), c.green(), c.blue(), c.alpha()]);
    }
    DynamicImage::ImageRgba8(rgba)
}

// ---------------------------------------------------------------------------
// The editor
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Tool {
    Crop,
    Draw,
}

/// The turned picture the editor draws over.
pub(super) struct Base {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
}

/// Editing one picture of the selection. Nothing changes in the selection
/// until the edit is applied.
pub(super) struct Editor {
    /// The item being edited (keys survive reordering).
    pub key: u64,
    pub picture: Picture,
    pub tool: Tool,
    pub color: u32,
    pub base: Option<Base>,
    /// Tells the latest base render from earlier ones.
    base_token: u64,
    /// A crop being dragged out: where it started and where it is now.
    pub dragging: Option<(Spot, Spot)>,
    /// A line being drawn.
    pub drawing: Option<Stroke>,
    /// The base previews; deleted with the editor.
    temp: Temp,
}

impl Editor {
    fn new(key: u64, picture: Picture) -> Self {
        Self {
            key,
            picture,
            tool: Tool::Crop,
            color: COLORS[0],
            base: None,
            base_token: 0,
            dragging: None,
            drawing: None,
            temp: Temp::default(),
        }
    }

    pub(super) fn press(&mut self, spot: Spot) {
        match self.tool {
            Tool::Crop => self.dragging = Some((spot, spot)),
            Tool::Draw => self.drawing = Some(Stroke { points: vec![spot], color: self.color, width: PEN }),
        }
    }

    pub(super) fn drag(&mut self, spot: Spot) {
        if let Some((_, to)) = &mut self.dragging {
            *to = spot;
        }
        if let Some(stroke) = &mut self.drawing
            && stroke.points.last().is_none_or(|last| (last.0 - spot.0).abs() + (last.1 - spot.1).abs() > 0.002)
        {
            stroke.points.push(spot);
        }
    }

    pub(super) fn release(&mut self) {
        if let Some((from, to)) = self.dragging.take() {
            // A click without a drag leaves the crop as it was.
            if let Some(crop) = Crop::between(from, to) {
                self.picture.crop = Some(crop);
            }
        }
        if let Some(stroke) = self.drawing.take() {
            self.picture.strokes.push(stroke);
        }
    }

    /// The crop to show: the one being dragged, or the one set.
    fn shown_crop(&self) -> Option<Crop> {
        match self.dragging {
            Some((from, to)) => Crop::between(from, to).or(self.picture.crop),
            None => self.picture.crop,
        }
    }
}

/// Where a `width` x `height` picture sits, fitted and centred, in `bounds`.
fn fitted(bounds: Bounds<Pixels>, width: u32, height: u32) -> Bounds<Pixels> {
    let (bw, bh) = (f32::from(bounds.size.width), f32::from(bounds.size.height));
    if width == 0 || height == 0 || bw <= 0. || bh <= 0. {
        return bounds;
    }
    let scale = (bw / width as f32).min(bh / height as f32);
    let (w, h) = (width as f32 * scale, height as f32 * scale);
    Bounds {
        origin: bounds.origin + point(gpui::px((bw - w) / 2.), gpui::px((bh - h) / 2.)),
        size: size(gpui::px(w), gpui::px(h)),
    }
}

fn spot_in(image: Bounds<Pixels>, position: Point<Pixels>) -> Spot {
    let x = f32::from(position.x - image.origin.x) / f32::from(image.size.width).max(1.);
    let y = f32::from(position.y - image.origin.y) / f32::from(image.size.height).max(1.);
    (x.clamp(0., 1.), y.clamp(0., 1.))
}

fn color(rgb: u32) -> Hsla {
    theme::hex(rgb).into()
}

/// The crop frame and strokes over the base picture, taking presses and drags.
fn overlay(editor: &Editor, width: u32, height: u32, cx: &mut Context<Hotline>) -> gpui::Canvas<Hitbox> {
    let crop = editor.shown_crop();
    let strokes: Vec<Stroke> = editor.picture.strokes.iter().chain(editor.drawing.as_ref()).cloned().collect();
    let this = cx.weak_entity();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let image = fitted(bounds, width, height);
            let at = |(x, y): Spot| {
                image.origin + point(image.size.width * x, image.size.height * y)
            };
            let short = f32::from(image.size.width).min(f32::from(image.size.height));
            for stroke in &strokes {
                let mut path = PathBuilder::stroke(gpui::px((stroke.width * short).max(1.)));
                let Some(&first) = stroke.points.first() else { continue };
                path.move_to(at(first));
                if stroke.points.len() == 1 {
                    path.line_to(at(first) + point(gpui::px(0.5), gpui::px(0.)));
                }
                for &spot in &stroke.points[1..] {
                    path.line_to(at(spot));
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, color(stroke.color));
                }
            }
            if let Some(crop) = crop {
                // Dim what is cut away, frame what is kept.
                let shade: Hsla = theme::hexa(0x000000, 0.55).into();
                let kept = Bounds {
                    origin: at((crop.x, crop.y)),
                    size: size(image.size.width * crop.w, image.size.height * crop.h),
                };
                let (left, top) = (f32::from(image.origin.x), f32::from(image.origin.y));
                let (right, bottom) = (left + f32::from(image.size.width), top + f32::from(image.size.height));
                let (kl, kt) = (f32::from(kept.origin.x), f32::from(kept.origin.y));
                let (kr, kb) = (kl + f32::from(kept.size.width), kt + f32::from(kept.size.height));
                let band = |x0: f32, y0: f32, x1: f32, y1: f32| Bounds {
                    origin: point(gpui::px(x0), gpui::px(y0)),
                    size: size(gpui::px((x1 - x0).max(0.)), gpui::px((y1 - y0).max(0.))),
                };
                for rect in [band(left, top, right, kt), band(left, kb, right, bottom), band(left, kt, kl, kb), band(kr, kt, right, kb)] {
                    window.paint_quad(fill(rect, shade));
                }
                window.paint_quad(
                    fill(kept, gpui::transparent_black()).border_widths(crate::theme::px(2.)).border_color(gpui::white()),
                );
            }

            window.set_cursor_style(CursorStyle::Crosshair, &hitbox);
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble
                    && event.button == MouseButton::Left
                    && hitbox.is_hovered(window)
                    && image.contains(&event.position)
                {
                    cx.stop_propagation();
                    view.update(cx, |this, cx| this.editor_input(|e| e.press(spot_in(image, event.position)), cx)).ok();
                }
            });
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.pressed_button == Some(MouseButton::Left) {
                    view.update(cx, |this, cx| this.editor_input(|e| e.drag(spot_in(image, event.position)), cx)).ok();
                }
            });
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    view.update(cx, |this, cx| this.editor_input(Editor::release, cx)).ok();
                }
            });
        },
    )
}

/// A small text button for the editor's toolbar.
fn tool_button(id: &'static str, label: &'static str, on: bool) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .map(tab_button)
        .flex_none()
        .cursor_pointer()
        .px(px(10.))
        .py(px(5.))
        .rounded_full()
        .text_size(px(13.))
        .when(on, |b| b.bg(theme::overlay(0.1)).text_color(theme::accent()))
        .when(!on, |b| b.text_color(theme::text_dim()))
        .hover(|s| s.text_color(theme::accent()))
        .child(label)
}

impl Hotline {
    fn editor_mut(&mut self) -> Option<&mut Editor> {
        self.attachments.as_mut().and_then(|p| p.editor.as_mut())
    }

    /// Open the editor on the item `key`, starting from its current edit.
    pub(super) fn open_editor(&mut self, key: u64, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.attachments else { return };
        let Some(item) = preview.files.iter().find(|item| item.key == key) else { return };
        if preview.sending || item.pending.is_some() || !editable(&item.file.path) {
            return;
        }
        preview.editor = Some(Editor::new(key, item.picture.clone()));
        self.render_editor_base(cx);
        cx.notify();
    }

    /// Draw the turned picture for the editor to show.
    fn render_editor_base(&mut self, cx: &mut Context<Self>) {
        let directory = self.recorder.directory.join("pasted");
        let Some(preview) = &mut self.attachments else { return };
        let id = preview.id;
        let Some(editor) = &mut preview.editor else { return };
        let Some(item) = preview.files.iter().find(|item| item.key == editor.key) else { return };
        let token = next_id();
        editor.base_token = token;
        let source = item.file.path.clone();
        let picture = editor.picture.turned_only();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { render(&source, &picture, &directory, Some(1600)) })
                .await;
            this.update(cx, |this, cx| {
                let current = this
                    .attachments
                    .as_mut()
                    .filter(|p| p.id == id && p.editor.as_ref().is_some_and(|e| e.base_token == token));
                let Some(preview) = current else {
                    // Closed or turned again meanwhile.
                    if let Ok(done) = result {
                        drop(Temp(vec![done.path]));
                    }
                    return;
                };
                match result {
                    Ok(done) => {
                        if let Some(editor) = &mut preview.editor {
                            editor.temp.0.push(done.path.clone());
                            editor.base = Some(Base { path: done.path, width: done.width, height: done.height });
                        }
                    }
                    Err(why) => {
                        preview.editor = None;
                        this.show_notice(why, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn editor_input(&mut self, change: impl FnOnce(&mut Editor), cx: &mut Context<Self>) {
        if let Some(editor) = self.editor_mut()
            && editor.base.is_some()
        {
            change(editor);
            cx.notify();
        }
    }

    fn editor_turn_left(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor_mut() else { return };
        editor.dragging = None;
        editor.drawing = None;
        editor.picture.turn_left();
        editor.base = None;
        self.render_editor_base(cx);
        cx.notify();
    }

    fn editor_reset(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.editor_mut() else { return };
        let turned = editor.picture.turns % 4 != 0;
        editor.picture = Picture::default();
        editor.dragging = None;
        editor.drawing = None;
        if turned {
            editor.base = None;
            self.render_editor_base(cx);
        }
        cx.notify();
    }

    /// Leave the editor; the selection keeps its previous edit.
    pub(super) fn close_editor(&mut self, cx: &mut Context<Self>) -> bool {
        let closed = self.attachments.as_mut().and_then(|p| p.editor.take()).is_some();
        if closed {
            cx.notify();
        }
        closed
    }

    /// Keep the editor's changes and write the edited picture.
    fn apply_editor(&mut self, cx: &mut Context<Self>) {
        let Some(preview) = &mut self.attachments else { return };
        let Some(mut editor) = preview.editor.take() else { return };
        editor.release();
        let key = editor.key;
        if let Some(item) = preview.files.iter_mut().find(|item| item.key == key) {
            item.picture = editor.picture;
        }
        self.render_item(key, cx);
        cx.notify();
    }

    /// Write the item's edited picture, or go back to its original when it
    /// has no changes. Sending waits until this is done.
    pub(super) fn render_item(&mut self, key: u64, cx: &mut Context<Self>) {
        let directory = self.recorder.directory.join("pasted");
        let Some(preview) = &mut self.attachments else { return };
        let id = preview.id;
        let Some(item) = preview.files.iter_mut().find(|item| item.key == key) else { return };
        if item.picture.is_original() {
            item.edited = None;
            item.pending = None;
            return;
        }
        let token = next_id();
        item.pending = Some(token);
        let source = item.file.path.clone();
        let picture = item.picture.clone();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(async move { render(&source, &picture, &directory, None) }).await;
            this.update(cx, |this, cx| {
                let current = this.attachments.as_mut().filter(|p| p.id == id).and_then(|preview| {
                    let ix = preview.files.iter().position(|item| item.key == key && item.pending == Some(token))?;
                    Some((preview, ix))
                });
                let Some((preview, ix)) = current else {
                    // Removed, replaced, edited again or closed meanwhile.
                    if let Ok(done) = result {
                        drop(Temp(vec![done.path]));
                    }
                    return;
                };
                let written = result.and_then(|done| {
                    // Owned by the selection: gone with it unless sent.
                    preview.temp.0.push(done.path.clone());
                    File::read(done.path).ok_or_else(|| UNWRITABLE.to_owned())
                });
                let item = &mut preview.files[ix];
                item.pending = None;
                let failed = match written {
                    Ok(file) => {
                        item.edited = Some(file);
                        None
                    }
                    Err(why) => {
                        // Never send the original while showing it as edited.
                        item.picture = Picture::default();
                        item.edited = None;
                        Some(why)
                    }
                };
                if let Some(why) = failed {
                    this.show_notice(why, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn render_editor(&self, editor: &Editor, window: &Window, cx: &mut Context<Self>) -> gpui::Div {
        let height = (f32::from(window.viewport_size().height) / crate::theme::scale() - 300.).clamp(160., 420.);
        let stage = div()
            .flex_none()
            .relative()
            .w_full()
            .h(px(height))
            .rounded(px(theme::RADIUS_MEDIA))
            .bg(theme::bg())
            .overflow_hidden();
        let stage = match &editor.base {
            Some(base) => stage
                .child(img(base.path.clone()).object_fit(ObjectFit::Contain).size_full())
                .child(overlay(editor, base.width, base.height, cx).absolute().top_0().left_0().size_full()),
            None => stage
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme::text_dim())
                .child("Preparing…"),
        };
        let draw = editor.tool == Tool::Draw;
        let tools = div()
            .flex_none()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(tool_button("edit-crop", "Crop", !draw).on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editor_mut() {
                    e.tool = Tool::Crop;
                    cx.notify();
                }
            })))
            .child(tool_button("edit-draw", "Draw", draw).on_click(cx.listener(|this, _, _, cx| {
                if let Some(e) = this.editor_mut() {
                    e.tool = Tool::Draw;
                    cx.notify();
                }
            })))
            .child(tool_button("edit-rotate", "Rotate", false).on_click(cx.listener(|this, _, _, cx| this.editor_turn_left(cx))))
            .when(!draw && editor.picture.crop.is_some(), |tools| {
                tools.child(tool_button("edit-uncrop", "Clear crop", false).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(e) = this.editor_mut() {
                        e.picture.crop = None;
                        cx.notify();
                    }
                })))
            })
            .when(draw && !editor.picture.strokes.is_empty(), |tools| {
                tools.child(tool_button("edit-undo", "Undo", false).on_click(cx.listener(|this, _, _, cx| {
                    if let Some(e) = this.editor_mut() {
                        e.picture.strokes.pop();
                        cx.notify();
                    }
                })))
            })
            .when(!editor.picture.is_original(), |tools| {
                tools.child(tool_button("edit-reset", "Reset", false).on_click(cx.listener(|this, _, _, cx| this.editor_reset(cx))))
            })
            .when(draw, |tools| {
                tools.child(div().flex_1()).children(COLORS.iter().map(|&rgb| {
                    let on = editor.color == rgb;
                    div()
                        .id(("edit-color", rgb as usize))
                        .map(tab_button)
                        .flex_none()
                        .size(px(20.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(theme::hex(rgb))
                        .border_2()
                        .border_color(if on { theme::accent() } else { theme::edge() })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(e) = this.editor_mut() {
                                e.color = rgb;
                                cx.notify();
                            }
                        }))
                }))
            });
        let hint = if draw { "Drag on the picture to draw." } else { "Drag on the picture to choose what to keep." };
        div()
            .w(px(520.))
            .max_w_full()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).text_size(px(17.)).child("Edit photo"))
                    .child(
                        icon_button("close-editor", ic::CLOSE, 30.)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_editor(cx);
                            })),
                    ),
            )
            .child(tools)
            .child(stage)
            .child(div().flex_none().text_size(px(12.)).text_color(theme::text_dim()).child(hint))
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(16.))
                    .child(
                        div()
                            .id("cancel-edit")
                            .map(tab_button)
                            .cursor_pointer()
                            .px(px(8.))
                            .py(px(10.))
                            .hover(|s| s.text_color(theme::accent()))
                            .child("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_editor(cx);
                            })),
                    )
                    .child(
                        div().w(px(108.)).child(
                            primary_button("apply-edit", "Done", editor.base.is_none())
                                .on_click(cx.listener(|this, _, _, cx| this.apply_editor(cx))),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Spot, b: Spot) -> bool {
        (a.0 - b.0).abs() < 1e-5 && (a.1 - b.1).abs() < 1e-5
    }

    #[test]
    fn turning_keeps_crop_and_strokes_on_the_same_part_of_the_picture() {
        let crop = Crop { x: 0.1, y: 0.2, w: 0.3, h: 0.4 };
        let mut picture = Picture {
            turns: 0,
            crop: Some(crop),
            strokes: vec![Stroke { points: vec![(0.1, 0.2), (0.9, 0.5)], color: COLORS[0], width: PEN }],
        };
        // Clockwise: the top-left corner goes to the top-right.
        picture.turn_clockwise();
        assert_eq!(picture.turns, 1);
        let turned = picture.crop.unwrap();
        assert!(close((turned.x, turned.y), (0.4, 0.1)) && close((turned.w, turned.h), (0.4, 0.3)), "{turned:?}");
        assert!(close(picture.strokes[0].points[0], (0.8, 0.1)));
        // Telegram's rotate goes left; four turns are no turn at all.
        let mut left = Picture { crop: Some(crop), ..Picture::default() };
        left.turn_left();
        assert_eq!(left.turns, 3);
        let c = left.crop.unwrap();
        assert!(close((c.x, c.y), (0.2, 0.6)) && close((c.w, c.h), (0.4, 0.3)), "{c:?}");
        for _ in 0..3 {
            left.turn_left();
        }
        assert_eq!(left.turns, 0);
        let c = left.crop.unwrap();
        assert!(close((c.x, c.y), (crop.x, crop.y)) && close((c.w, c.h), (crop.w, crop.h)));
        // Turned all the way round with nothing else is the original.
        assert!(!left.is_original());
        left.crop = None;
        assert!(left.is_original());
    }

    #[test]
    fn crops_need_a_real_drag_and_stay_inside() {
        assert_eq!(Crop::between((0.5, 0.5), (0.52, 0.9)), None);
        let crop = Crop::between((0.9, 1.4), (-0.2, 0.25)).unwrap();
        assert!(close((crop.x, crop.y), (0., 0.25)) && close((crop.w, crop.h), (0.9, 0.75)));
        assert_eq!(crop.pixels(100, 40), (0, 10, 90, 30));
        assert_eq!(Crop { x: 0.999, y: 0.999, w: 0.5, h: 0.5 }.pixels(10, 10), (9, 9, 1, 1));
        // The editor only crops once a drag is released.
        let mut editor = Editor::new(1, Picture::default());
        editor.press((0.2, 0.2));
        editor.drag((0.8, 0.6));
        assert!(editor.picture.crop.is_none() && editor.shown_crop().is_some());
        editor.release();
        assert!(close((editor.picture.crop.unwrap().w, editor.picture.crop.unwrap().h), (0.6, 0.4)));
        editor.tool = Tool::Draw;
        editor.press((0.1, 0.1));
        editor.drag((0.1, 0.1));
        editor.drag((0.3, 0.1));
        editor.release();
        assert_eq!(editor.picture.strokes.len(), 1);
        assert_eq!(editor.picture.strokes[0].points.len(), 2);
    }

    fn two_tone(path: &Path) {
        // Left half red, right half blue.
        let picture = image::RgbImage::from_fn(40, 20, |x, _| if x < 20 { image::Rgb([255, 0, 0]) } else { image::Rgb([0, 0, 255]) });
        picture.save(path).unwrap();
    }

    #[test]
    fn edits_write_a_new_file_of_the_same_name_and_type() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("holiday.png");
        two_tone(&source);
        let before = std::fs::read(&source).unwrap();
        let out = dir.path().join("pasted");

        // A quarter turn clockwise: the red half ends up on top.
        let turned = render(&source, &Picture { turns: 1, ..Picture::default() }, &out, None).unwrap();
        assert_eq!((turned.width, turned.height), (20, 40));
        assert_eq!(turned.path.file_name().unwrap(), "holiday.png");
        assert!(turned.path.parent().unwrap().file_name().unwrap().to_string_lossy().starts_with(PASTED_PREFIX));
        let pixels = image::open(&turned.path).unwrap().to_rgb8();
        assert_eq!(pixels.get_pixel(10, 5).0, [255, 0, 0]);
        assert_eq!(pixels.get_pixel(10, 35).0, [0, 0, 255]);

        // Cropped to the right half, then drawn on in white.
        let picture = Picture {
            turns: 0,
            crop: Some(Crop { x: 0.5, y: 0., w: 0.5, h: 1. }),
            strokes: vec![Stroke { points: vec![(0.75, 0.), (0.75, 1.)], color: 0xffffff, width: 0.2 }],
        };
        let edited = render(&source, &picture, &out, None).unwrap();
        assert_eq!((edited.width, edited.height), (20, 20));
        let pixels = image::open(&edited.path).unwrap().to_rgb8();
        assert_eq!(pixels.get_pixel(1, 10).0, [0, 0, 255]);
        assert_eq!(pixels.get_pixel(10, 10).0, [255, 255, 255]);
        assert_ne!(turned.path.parent(), edited.path.parent());
        // The original is untouched.
        assert_eq!(std::fs::read(&source).unwrap(), before);

        // JPEGs stay JPEGs; previews are small PNGs.
        let photo = dir.path().join("photo.JPG");
        image::RgbImage::from_pixel(3000, 1000, image::Rgb([10, 200, 10])).save_with_format(&photo, image::ImageFormat::Jpeg).unwrap();
        let jpeg = render(&photo, &Picture { turns: 2, ..Picture::default() }, &out, None).unwrap();
        assert_eq!(jpeg.path.file_name().unwrap(), "photo.JPG");
        assert_eq!(image::ImageReader::open(&jpeg.path).unwrap().with_guessed_format().unwrap().format(), Some(image::ImageFormat::Jpeg));
        let preview = render(&photo, &Picture { turns: 1, ..Picture::default() }, &out, Some(1600)).unwrap();
        assert!(preview.height == 1600 && (533..=534).contains(&preview.width), "{preview:?}");
        assert_eq!(preview.path.extension().unwrap(), "png");

        // What can't be decoded here is refused, and nothing is left behind.
        let heic = dir.path().join("photo.heic");
        std::fs::write(&heic, b"not really").unwrap();
        assert!(!editable(&heic) && render(&heic, &picture, &out, None).is_err());
        let broken = dir.path().join("broken.png");
        std::fs::write(&broken, b"not a png").unwrap();
        let folders = std::fs::read_dir(&out).unwrap().count();
        assert!(render(&broken, &picture, &out, None).is_err());
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), folders);
    }

    #[test]
    fn options_go_only_where_tdlib_takes_them() {
        let cover_file = File { path: "cover.jpg".into(), bytes: 1, modified: None };
        let options = Options { spoiler: true, cover: Some(cover_file) };
        let caption = json!({"@type": "formattedText", "text": "hi"});
        let mut video = attachment_content(Path::new("clip.mp4"), caption.clone());
        decorate(&mut video, &options, true);
        assert_eq!(video["has_spoiler"], true);
        assert_eq!(video["show_caption_above_media"], true);
        assert_eq!(video["video"]["cover"], json!({"@type": "inputFileLocal", "path": "cover.jpg"}));
        assert_eq!(video["video"]["video"]["path"], "clip.mp4");
        let mut photo = attachment_content(Path::new("a.jpg"), caption.clone());
        decorate(&mut photo, &options, false);
        assert_eq!(photo["has_spoiler"], true);
        assert_eq!(photo["show_caption_above_media"], false);
        assert!(photo["photo"].get("cover").is_none() && photo.get("cover").is_none());
        let mut gif = attachment_content(Path::new("loop.gif"), caption.clone());
        decorate(&mut gif, &options, true);
        assert_eq!((gif["has_spoiler"].clone(), gif["show_caption_above_media"].clone()), (json!(true), json!(true)));
        for mut plain in [
            attachment_content(Path::new("song.mp3"), caption.clone()),
            document_content(Path::new("clip.mp4"), caption.clone()),
        ] {
            let before = plain.clone();
            decorate(&mut plain, &options, true);
            assert_eq!(plain, before);
        }
        // Defaults change nothing.
        let mut photo = attachment_content(Path::new("a.jpg"), caption.clone());
        let before = photo.clone();
        decorate(&mut photo, &Options::default(), false);
        assert_eq!(photo, before);
    }
}
