//! Drawing one frame of a Lottie animation into a pixmap.

use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, LineCap, LineJoin, Mask as SkMask, MaskType, Paint, Path,
    PathBuilder, Pixmap, PixmapPaint, Point, RadialGradient, Shader, SpreadMode, Stroke, StrokeDash, Transform,
};

use super::{Animation, Gradient, Layer, LayerKind, Mask, MaskMode, Prop, Shape, StrokeStyle};

/// Precompositions may nest; real stickers go two or three levels deep.
const MAX_DEPTH: usize = 8;

/// Work allowed for one frame, in rough units: a layer or a fill costs
/// [`DRAW`], a shape gathered for a fill or a parent looked up costs 1, an
/// offscreen picture for a mask or matte costs [`PICTURE`]. Real stickers
/// use a few thousand; a file built to multiply its layers (precompositions
/// that each draw the next ten times, say) runs out and fails instead of
/// keeping a decoding thread busy for ever.
pub const BUDGET: u32 = 50_000;
const DRAW: u32 = 10;
const PICTURE: u32 = 100;

/// Draw `frame` (in the file's own frame numbers) at `width` x `height`
/// pixels. The animation is stretched to fill: callers pick a size with the
/// file's aspect ratio. None when the frame needs more work than [`BUDGET`].
pub fn render(animation: &Animation, frame: f32, width: u32, height: u32) -> Option<Pixmap> {
    render_with_budget(animation, frame, width, height, BUDGET).map(|(pixmap, _)| pixmap)
}

/// [`render`] with a chosen budget; also returns the work left over.
pub(crate) fn render_with_budget(animation: &Animation, frame: f32, width: u32, height: u32, budget: u32) -> Option<(Pixmap, u32)> {
    let mut pixmap = Pixmap::new(width, height)?;
    let root = Transform::from_scale(width as f32 / animation.width, height as f32 / animation.height);
    let ctx = Ctx { animation, budget: Budget::new(budget) };
    ctx.draw_layers(&animation.layers, frame, root, 1., &mut pixmap, 0);
    (!ctx.budget.exhausted()).then(|| (pixmap, ctx.budget.left()))
}

/// What is left of a frame's work budget. Once spent, every drawing call
/// returns at once.
struct Budget {
    left: std::cell::Cell<u32>,
    exhausted: std::cell::Cell<bool>,
}

impl Budget {
    fn new(units: u32) -> Budget {
        Budget { left: std::cell::Cell::new(units), exhausted: std::cell::Cell::new(false) }
    }

    /// Take `units`; false (from then on) when there aren't enough.
    fn spend(&self, units: u32) -> bool {
        if self.exhausted.get() {
            return false;
        }
        match self.left.get().checked_sub(units) {
            Some(left) => {
                self.left.set(left);
                true
            }
            None => {
                self.left.set(0);
                self.exhausted.set(true);
                false
            }
        }
    }

    fn exhausted(&self) -> bool {
        self.exhausted.get()
    }

    fn left(&self) -> u32 {
        self.left.get()
    }
}

// ---------------------------------------------------------------------------
// Geometry
// ---------------------------------------------------------------------------

/// One bezier contour: a start point then (control, control, end) triples.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Contour {
    pub(crate) points: Vec<Point>,
    pub(crate) closed: bool,
}

impl Contour {
    fn segments(&self) -> usize {
        self.points.len().saturating_sub(1) / 3
    }

    fn segment(&self, ix: usize) -> [Point; 4] {
        let at = ix * 3;
        [self.points[at], self.points[at + 1], self.points[at + 2], self.points[at + 3]]
    }

    fn transformed(mut self, m: Transform) -> Contour {
        if !m.is_identity() {
            m.map_points(&mut self.points);
        }
        self
    }
}

fn pt(x: f32, y: f32) -> Point {
    Point::from_xy(x, y)
}

/// A Lottie path (flattened by `path_values`) as a contour.
fn path_contour(values: &[f32]) -> Option<Contour> {
    let closed = values.first().copied().unwrap_or(0.) > 0.5;
    let vertices: Vec<&[f32]> = values.get(1..)?.chunks_exact(6).collect();
    let first = vertices.first()?;
    let mut points = vec![pt(first[0], first[1])];
    let count = vertices.len();
    let segments = if closed { count } else { count - 1 };
    for ix in 0..segments {
        let a = vertices[ix];
        let b = vertices[(ix + 1) % count];
        points.push(pt(a[0] + a[4], a[1] + a[5]));
        points.push(pt(b[0] + b[2], b[1] + b[3]));
        points.push(pt(b[0], b[1]));
    }
    Some(Contour { points, closed })
}

/// Handle length for a quarter circle drawn with one cubic.
const KAPPA: f32 = 0.552_284_8;

fn ellipse_contour(cx: f32, cy: f32, w: f32, h: f32) -> Contour {
    let (rx, ry) = (w / 2., h / 2.);
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    let points = vec![
        pt(cx, cy - ry),
        pt(cx + kx, cy - ry),
        pt(cx + rx, cy - ky),
        pt(cx + rx, cy),
        pt(cx + rx, cy + ky),
        pt(cx + kx, cy + ry),
        pt(cx, cy + ry),
        pt(cx - kx, cy + ry),
        pt(cx - rx, cy + ky),
        pt(cx - rx, cy),
        pt(cx - rx, cy - ky),
        pt(cx - kx, cy - ry),
        pt(cx, cy - ry),
    ];
    Contour { points, closed: true }
}

fn line(points: &mut Vec<Point>, to: Point) {
    let from = *points.last().unwrap_or(&to);
    points.push(pt(from.x + (to.x - from.x) / 3., from.y + (to.y - from.y) / 3.));
    points.push(pt(from.x + (to.x - from.x) * 2. / 3., from.y + (to.y - from.y) * 2. / 3.));
    points.push(to);
}

fn rect_contour(cx: f32, cy: f32, w: f32, h: f32, radius: f32) -> Contour {
    let (left, top, right, bottom) = (cx - w / 2., cy - h / 2., cx + w / 2., cy + h / 2.);
    let r = radius.min(w / 2.).min(h / 2.).max(0.);
    let k = r * (1. - KAPPA);
    // Clockwise from the top right, like After Effects.
    let mut points = vec![pt(right - r, top)];
    let corner = |points: &mut Vec<Point>, c1: Point, c2: Point, end: Point| {
        points.push(c1);
        points.push(c2);
        points.push(end);
    };
    if r > 0. {
        corner(&mut points, pt(right - k, top), pt(right, top + k), pt(right, top + r));
    }
    line(&mut points, pt(right, bottom - r));
    if r > 0. {
        corner(&mut points, pt(right, bottom - k), pt(right - k, bottom), pt(right - r, bottom));
    }
    line(&mut points, pt(left + r, bottom));
    if r > 0. {
        corner(&mut points, pt(left + k, bottom), pt(left, bottom - k), pt(left, bottom - r));
    }
    line(&mut points, pt(left, top + r));
    if r > 0. {
        corner(&mut points, pt(left, top + k), pt(left + k, top), pt(left + r, top));
    }
    line(&mut points, pt(right - r, top));
    Contour { points, closed: true }
}

fn star_contour(kind: i64, cx: f32, cy: f32, count: f32, rotation: f32, inner: f32, outer: f32) -> Option<Contour> {
    let count = count.round() as usize;
    if !(2..=100).contains(&count) {
        return None;
    }
    let polygon = kind == 2;
    let steps = if polygon { count } else { count * 2 };
    let angle_step = std::f32::consts::TAU / steps as f32;
    let start = (rotation - 90.).to_radians();
    let corner = |ix: usize| {
        let radius = if polygon || ix % 2 == 0 { outer } else { inner };
        let angle = start + angle_step * ix as f32;
        pt(cx + radius * angle.cos(), cy + radius * angle.sin())
    };
    let mut points = vec![corner(0)];
    for ix in 1..=steps {
        line(&mut points, corner(ix % steps));
    }
    Some(Contour { points, closed: true })
}

fn to_path(contours: &[Contour]) -> Option<Path> {
    let mut builder = PathBuilder::new();
    for contour in contours {
        let Some(start) = contour.points.first() else { continue };
        if contour.segments() == 0 {
            continue;
        }
        builder.move_to(start.x, start.y);
        for ix in 0..contour.segments() {
            let [_, c1, c2, end] = contour.segment(ix);
            builder.cubic_to(c1.x, c1.y, c2.x, c2.y, end.x, end.y);
        }
        if contour.closed {
            builder.close();
        }
    }
    builder.finish()
}

// ---------------------------------------------------------------------------
// Trim paths
// ---------------------------------------------------------------------------

fn cubic_at(p: [Point; 4], t: f32) -> Point {
    let u = 1. - t;
    let (a, b, c, d) = (u * u * u, 3. * u * u * t, 3. * u * t * t, t * t * t);
    pt(a * p[0].x + b * p[1].x + c * p[2].x + d * p[3].x, a * p[0].y + b * p[1].y + c * p[2].y + d * p[3].y)
}

/// The part of a cubic between parameters `t0` and `t1`.
fn cubic_part(p: [Point; 4], t0: f32, t1: f32) -> [Point; 4] {
    let split = |p: [Point; 4], t: f32| -> ([Point; 4], [Point; 4]) {
        let lerp = |a: Point, b: Point| pt(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
        let (ab, bc, cd) = (lerp(p[0], p[1]), lerp(p[1], p[2]), lerp(p[2], p[3]));
        let (abc, bcd) = (lerp(ab, bc), lerp(bc, cd));
        let mid = lerp(abc, bcd);
        ([p[0], ab, abc, mid], [mid, bcd, cd, p[3]])
    };
    let (_, right) = split(p, t0);
    if t0 >= 1. {
        return [p[3]; 4];
    }
    let local = ((t1 - t0) / (1. - t0)).clamp(0., 1.);
    split(right, local).0
}

/// Approximate arc length table for one cubic: lengths at evenly spaced t.
const SAMPLES: usize = 12;

fn arc_table(p: [Point; 4]) -> [f32; SAMPLES + 1] {
    let mut table = [0.; SAMPLES + 1];
    let mut previous = p[0];
    for ix in 1..=SAMPLES {
        let point = cubic_at(p, ix as f32 / SAMPLES as f32);
        table[ix] = table[ix - 1] + ((point.x - previous.x).powi(2) + (point.y - previous.y).powi(2)).sqrt();
        previous = point;
    }
    table
}

/// Parameter t at which a cubic reaches `length` along itself.
fn t_at_length(table: &[f32; SAMPLES + 1], length: f32) -> f32 {
    if length <= 0. {
        return 0.;
    }
    for ix in 1..=SAMPLES {
        if table[ix] >= length {
            let span = (table[ix] - table[ix - 1]).max(1e-6);
            let within = (length - table[ix - 1]) / span;
            return (ix as f32 - 1. + within) / SAMPLES as f32;
        }
    }
    1.
}

/// Keep the stretch of a contour between two lengths along it.
fn sub_contour(contour: &Contour, tables: &[[f32; SAMPLES + 1]], from: f32, to: f32) -> Option<Contour> {
    let mut points: Vec<Point> = Vec::new();
    let mut walked = 0.;
    for ix in 0..contour.segments() {
        let length = tables[ix][SAMPLES];
        let (start, end) = (walked, walked + length);
        walked = end;
        if end <= from || start >= to || length <= 0. {
            continue;
        }
        let t0 = t_at_length(&tables[ix], from - start);
        let t1 = if to >= end { 1. } else { t_at_length(&tables[ix], to - start) };
        let part = cubic_part(contour.segment(ix), t0, t1);
        if points.is_empty() {
            points.push(part[0]);
        }
        points.extend_from_slice(&part[1..]);
    }
    (points.len() >= 4).then_some(Contour { points, closed: false })
}

fn contour_length(contour: &Contour) -> (Vec<[f32; SAMPLES + 1]>, f32) {
    let tables: Vec<_> = (0..contour.segments()).map(|ix| arc_table(contour.segment(ix))).collect();
    let total = tables.iter().map(|t| t[SAMPLES]).sum();
    (tables, total)
}

/// Trim one contour to the fraction range (may wrap around the end).
fn trim_one(contour: &Contour, start: f32, end: f32) -> Vec<Contour> {
    let (tables, total) = contour_length(contour);
    if total <= 0. {
        return Vec::new();
    }
    let pieces: Vec<(f32, f32)> = if end - start >= 1. {
        return vec![contour.clone()];
    } else {
        let s = start.rem_euclid(1.);
        let e = s + (end - start);
        if e > 1. { vec![(s, 1.), (0., e - 1.)] } else { vec![(s, e)] }
    };
    pieces
        .into_iter()
        .filter_map(|(a, b)| sub_contour(contour, &tables, a * total, b * total))
        .collect()
}

/// Trim values evaluated at one frame: fractions start, end and offset.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Trim {
    start: f32,
    end: f32,
    individually: bool,
}

impl Trim {
    fn at(start: &Prop, end: &Prop, offset: &Prop, individually: bool, frame: f32) -> Trim {
        let shift = offset.scalar(frame) / 360.;
        let (mut s, mut e) = (start.scalar(frame) / 100., end.scalar(frame) / 100.);
        if s > e {
            std::mem::swap(&mut s, &mut e);
        }
        Trim { start: s.clamp(0., 1.) + shift, end: e.clamp(0., 1.) + shift, individually }
    }
}

pub(crate) fn apply_trim(contours: &mut Vec<Contour>, trim: Trim) {
    let span = trim.end - trim.start;
    if span >= 1. - 1e-6 {
        return;
    }
    if span <= 1e-6 {
        contours.clear();
        return;
    }
    if !trim.individually {
        *contours = contours.iter().flat_map(|c| trim_one(c, trim.start, trim.end)).collect();
        return;
    }
    // All contours as one long path.
    let lengths: Vec<f32> = contours.iter().map(|c| contour_length(c).1).collect();
    let total: f32 = lengths.iter().sum();
    if total <= 0. {
        contours.clear();
        return;
    }
    let s = trim.start.rem_euclid(1.) * total;
    let e = s + span * total;
    let ranges = if e > total { vec![(s, total), (0., e - total)] } else { vec![(s, e)] };
    let mut out = Vec::new();
    let mut offset = 0.;
    for (contour, length) in contours.iter().zip(&lengths) {
        for (a, b) in &ranges {
            let (from, to) = ((a - offset).max(0.), (b - offset).min(*length));
            if to > from && *length > 0. {
                out.extend(trim_one(contour, from / length, to / length));
            }
        }
        offset += length;
    }
    *contours = out;
}

// ---------------------------------------------------------------------------
// Painting
// ---------------------------------------------------------------------------

fn color_of(values: &[f32], alpha: f32) -> Option<Color> {
    let mut rgb = [values.first().copied()?, values.get(1).copied()?, values.get(2).copied()?];
    // Very old files use 0..255.
    if rgb.iter().any(|c| *c > 1.) {
        rgb = rgb.map(|c| c / 255.);
    }
    Color::from_rgba(rgb[0].clamp(0., 1.), rgb[1].clamp(0., 1.), rgb[2].clamp(0., 1.), alpha.clamp(0., 1.))
}

fn gradient_shader(gradient: &Gradient, frame: f32, alpha: f32) -> Option<Shader<'static>> {
    let values = gradient.stops.value(frame);
    let count = gradient.count.min(values.len() / 4);
    if count == 0 {
        return None;
    }
    let opacities: Vec<(f32, f32)> =
        values[count * 4..].chunks_exact(2).map(|pair| (pair[0], pair[1])).collect();
    let opacity_at = |x: f32| -> f32 {
        if opacities.is_empty() {
            return 1.;
        }
        match opacities.iter().position(|(at, _)| *at >= x) {
            Some(0) => opacities[0].1,
            None => opacities[opacities.len() - 1].1,
            Some(ix) => {
                let (a, b) = (opacities[ix - 1], opacities[ix]);
                let t = if b.0 > a.0 { (x - a.0) / (b.0 - a.0) } else { 0. };
                a.1 + (b.1 - a.1) * t
            }
        }
    };
    let stops: Vec<GradientStop> = values[..count * 4]
        .chunks_exact(4)
        .filter_map(|stop| Some(GradientStop::new(stop[0], color_of(&stop[1..], alpha * opacity_at(stop[0]))?)))
        .collect();
    let start = gradient.start.value(frame);
    let end = gradient.end.value(frame);
    let (sx, sy) = (start.first().copied()?, start.get(1).copied()?);
    let (ex, ey) = (end.first().copied()?, end.get(1).copied()?);
    if gradient.kind == 2 {
        let radius = ((ex - sx).powi(2) + (ey - sy).powi(2)).sqrt();
        RadialGradient::new(pt(sx, sy), 0., pt(sx, sy), radius.max(0.01), stops, SpreadMode::Pad, Transform::identity())
    } else {
        LinearGradient::new(pt(sx, sy), pt(ex, ey), stops, SpreadMode::Pad, Transform::identity())
    }
}

fn stroke_of(style: &StrokeStyle, frame: f32) -> Option<Stroke> {
    let width = style.width.scalar(frame);
    if !(width > 0. && width < FAR) {
        return None;
    }
    let mut dashes = Vec::new();
    let mut offset = 0.;
    for (kind, value) in &style.dashes {
        match kind.as_str() {
            "o" => offset = value.scalar(frame),
            _ => dashes.push(value.scalar(frame).clamp(0., FAR)),
        }
    }
    if dashes.len() % 2 == 1 {
        dashes.extend(dashes.clone());
    }
    Some(Stroke {
        width,
        miter_limit: style.miter.max(1.),
        line_cap: match style.cap {
            1 => LineCap::Butt,
            3 => LineCap::Square,
            _ => LineCap::Round,
        },
        line_join: match style.join {
            1 => LineJoin::Miter,
            3 => LineJoin::Bevel,
            _ => LineJoin::Round,
        },
        dash: if dashes.iter().sum::<f32>() > 0. && offset.is_finite() { StrokeDash::new(dashes, offset.clamp(-FAR, FAR)) } else { None },
    })
}

/// Coordinates further out than this (in pixels) are damage, not drawing:
/// tiny-skia asserts on points that overflow once transformed.
const FAR: f32 = 1e6;

/// Whether a path lands at sane coordinates under `m`.
fn in_range(path: &Path, m: Transform) -> bool {
    let b = path.bounds();
    let mut corners = [pt(b.left(), b.top()), pt(b.right(), b.top()), pt(b.left(), b.bottom()), pt(b.right(), b.bottom())];
    m.map_points(&mut corners);
    let finite = [m.sx, m.ky, m.kx, m.sy, m.tx, m.ty].iter().all(|v| v.is_finite());
    finite && corners.iter().all(|p| p.x.abs() < FAR && p.y.abs() < FAR)
}

/// Skip shapes too small to cover a pixel (tiny-skia complains about them)
/// or out of any sane range.
fn visible(path: &Path, m: Transform) -> bool {
    let b = path.bounds();
    let (sx, sy) = m.get_scale();
    (b.width() * sx > 0.01 || b.height() * sy > 0.01) && in_range(path, m)
}

struct Ctx<'a> {
    animation: &'a Animation,
    budget: Budget,
}

impl Ctx<'_> {
    fn local_frame(layer: &Layer, frame: f32) -> f32 {
        (frame - layer.start) / layer.stretch
    }

    /// A layer's transform including its parents'.
    fn layer_matrix(&self, layers: &[Layer], layer: &Layer, frame: f32, depth: usize) -> Transform {
        let own = layer.transform.matrix(Self::local_frame(layer, frame));
        let parent = layer
            .parent
            .filter(|_| depth < 32 && self.budget.spend(1))
            .and_then(|p| layers.iter().find(|l| l.index == Some(p)));
        match parent {
            Some(parent) => self.layer_matrix(layers, parent, frame, depth + 1).pre_concat(own),
            None => own,
        }
    }

    fn draw_layers(&self, layers: &[Layer], frame: f32, m: Transform, opacity: f32, target: &mut Pixmap, depth: usize) {
        if depth > MAX_DEPTH {
            return;
        }
        for ix in (0..layers.len()).rev() {
            let layer = &layers[ix];
            if !self.budget.spend(DRAW) {
                return;
            }
            if layer.is_matte || frame < layer.in_point || frame >= layer.out_point {
                continue;
            }
            let matte = (layer.matte_mode != 0)
                .then(|| match layer.matte_parent {
                    Some(index) => layers.iter().find(|l| l.index == Some(index)),
                    None => ix.checked_sub(1).map(|above| &layers[above]).filter(|l| l.is_matte),
                })
                .flatten();
            self.draw_layer(layers, layer, matte, frame, m, opacity, target, depth);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_layer(
        &self,
        layers: &[Layer],
        layer: &Layer,
        matte: Option<&Layer>,
        frame: f32,
        m: Transform,
        opacity: f32,
        target: &mut Pixmap,
        depth: usize,
    ) {
        let local = Self::local_frame(layer, frame);
        let world = m.pre_concat(self.layer_matrix(layers, layer, frame, 0));
        let alpha = opacity * layer.transform.opacity(local);
        if alpha <= 0. {
            return;
        }
        let offscreen = !layer.masks.is_empty() || matte.is_some();
        if !offscreen {
            self.content(layer, local, world, alpha, target, depth);
            return;
        }
        if !self.budget.spend(PICTURE) {
            return;
        }
        let Some(mut own) = Pixmap::new(target.width(), target.height()) else { return };
        self.content(layer, local, world, 1., &mut own, depth);
        let mask_cost = PICTURE.saturating_mul(layer.masks.len().min(u32::MAX as usize) as u32 + 1);
        if !layer.masks.is_empty() && self.budget.spend(mask_cost) {
            if let Some(mask) = masks_coverage(&layer.masks, local, world, own.width(), own.height()) {
                own.apply_mask(&mask);
            }
        }
        if let Some(matte) = matte {
            if !self.budget.spend(PICTURE) {
                return;
            }
            let Some(mut source) = Pixmap::new(target.width(), target.height()) else { return };
            self.draw_layer(layers, matte, None, frame, m, 1., &mut source, depth);
            let luma = matches!(layer.matte_mode, 3 | 4);
            let mut mask = SkMask::from_pixmap(source.as_ref(), if luma { MaskType::Luminance } else { MaskType::Alpha });
            if matches!(layer.matte_mode, 2 | 4) {
                mask.invert();
            }
            own.apply_mask(&mask);
        }
        target.draw_pixmap(
            0,
            0,
            own.as_ref(),
            &PixmapPaint { opacity: alpha.clamp(0., 1.), ..Default::default() },
            Transform::identity(),
            None,
        );
    }

    fn content(&self, layer: &Layer, local: f32, world: Transform, alpha: f32, target: &mut Pixmap, depth: usize) {
        match &layer.kind {
            LayerKind::Null => {}
            LayerKind::Solid { color, width, height } => {
                let Some(rect) = tiny_skia::Rect::from_xywh(0., 0., *width, *height) else { return };
                if !in_range(&PathBuilder::from_rect(rect), world) {
                    return;
                }
                let Some(color) = color_of(color, alpha) else { return };
                let mut paint = Paint::default();
                paint.set_color(color);
                target.fill_rect(rect, &paint, world, None);
            }
            LayerKind::Shapes(items) => self.draw_group(items, local, world, alpha, &[], target),
            LayerKind::Precomp { id } => {
                let Some(children) = self.animation.assets.get(id) else { return };
                let child_frame = match &layer.time_remap {
                    Some(remap) => remap.scalar(local) * self.animation.frame_rate,
                    None => local,
                };
                self.draw_layers(children, child_frame, world, alpha, target, depth + 1);
            }
        }
    }

    /// Draw a group's fills and strokes, bottom first. Each style paints the
    /// paths listed before it (in sub-groups too), as trimmed by any trim
    /// paths listed after those paths.
    fn draw_group(&self, items: &[Shape], frame: f32, m: Transform, alpha: f32, inherited: &[Trim], target: &mut Pixmap) {
        let (m, alpha) = match items.iter().rev().find_map(|item| match item {
            Shape::Transform(t) => Some(t),
            _ => None,
        }) {
            Some(t) => (m.pre_concat(t.matrix(frame)), alpha * t.opacity(frame)),
            None => (m, alpha),
        };
        if alpha <= 0. || !self.budget.spend(1) {
            return;
        }
        for ix in (0..items.len()).rev() {
            if self.budget.exhausted() {
                return;
            }
            match &items[ix] {
                Shape::Group(children) => {
                    // Trims later in this group reach into the sub-group.
                    let mut trims = trims_in(&items[ix + 1..], frame);
                    trims.extend_from_slice(inherited);
                    self.draw_group(children, frame, m, alpha, &trims, target);
                }
                Shape::Fill { .. } | Shape::Stroke { .. } | Shape::GradientFill { .. } | Shape::GradientStroke { .. } => {
                    if !self.budget.spend(DRAW) {
                        return;
                    }
                    let mut contours = collect(items, ix, frame, Transform::identity(), &self.budget);
                    for trim in inherited {
                        apply_trim(&mut contours, *trim);
                    }
                    if self.budget.exhausted() {
                        return;
                    }
                    if let Some(path) = to_path(&contours) {
                        paint_style(&items[ix], &path, frame, m, alpha, target);
                    }
                }
                _ => {}
            }
        }
    }
}

fn trims_in(items: &[Shape], frame: f32) -> Vec<Trim> {
    items
        .iter()
        .filter_map(|item| match item {
            Shape::Trim { start, end, offset, individually } => Some(Trim::at(start, end, offset, *individually, frame)),
            _ => None,
        })
        .collect()
}

/// Paths of the items before `upto` (and of sub-groups among them), in this
/// group's coordinates, with every trim that follows them applied.
fn collect(items: &[Shape], upto: usize, frame: f32, m: Transform, budget: &Budget) -> Vec<Contour> {
    let mut out: Vec<Contour> = Vec::new();
    for (ix, item) in items.iter().enumerate() {
        if !budget.spend(1) {
            return out;
        }
        let wanted = ix < upto;
        match item {
            Shape::Path(path) if wanted => out.extend(path_contour(&path.value(frame)).map(|c| c.transformed(m))),
            Shape::Rect { position, size, roundness } if wanted => {
                let (p, s) = (position.value(frame), size.value(frame));
                if let (Some(&[x, y]), Some(&[w, h])) = (p.get(..2), s.get(..2)) {
                    out.push(rect_contour(x, y, w, h, roundness.scalar(frame)).transformed(m));
                }
            }
            Shape::Ellipse { position, size } if wanted => {
                let (p, s) = (position.value(frame), size.value(frame));
                if let (Some(&[x, y]), Some(&[w, h])) = (p.get(..2), s.get(..2)) {
                    out.push(ellipse_contour(x, y, w, h).transformed(m));
                }
            }
            Shape::Star { kind, position, points, rotation, inner, outer } if wanted => {
                let p = position.value(frame);
                if let Some(&[x, y]) = p.get(..2) {
                    let star = star_contour(
                        *kind,
                        x,
                        y,
                        points.scalar(frame),
                        rotation.scalar(frame),
                        inner.scalar(frame),
                        outer.scalar(frame),
                    );
                    out.extend(star.map(|c| c.transformed(m)));
                }
            }
            Shape::Group(children) if wanted => {
                let own = children.iter().rev().find_map(|item| match item {
                    Shape::Transform(t) => Some(t.matrix(frame)),
                    _ => None,
                });
                let inner = m.pre_concat(own.unwrap_or_default());
                out.extend(collect(children, children.len(), frame, inner, budget));
            }
            Shape::Trim { start, end, offset, individually } => {
                apply_trim(&mut out, Trim::at(start, end, offset, *individually, frame));
            }
            _ => {}
        }
    }
    out
}

fn paint_style(style: &Shape, path: &Path, frame: f32, m: Transform, alpha: f32, target: &mut Pixmap) {
    if !visible(path, m) {
        return;
    }
    let percent = |p: &Prop| if p.is_set() { (p.scalar(frame) / 100.).clamp(0., 1.) } else { 1. };
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    match style {
        Shape::Fill { color, opacity, even_odd } => {
            let Some(color) = color_of(&color.value(frame), alpha * percent(opacity)) else { return };
            paint.set_color(color);
            target.fill_path(path, &paint, if *even_odd { FillRule::EvenOdd } else { FillRule::Winding }, m, None);
        }
        Shape::Stroke { color, opacity, style } => {
            let Some(color) = color_of(&color.value(frame), alpha * percent(opacity)) else { return };
            let Some(stroke) = stroke_of(style, frame) else { return };
            paint.set_color(color);
            target.stroke_path(path, &paint, &stroke, m, None);
        }
        Shape::GradientFill { gradient, opacity, even_odd } => {
            let Some(shader) = gradient_shader(gradient, frame, alpha * percent(opacity)) else { return };
            paint.shader = shader;
            target.fill_path(path, &paint, if *even_odd { FillRule::EvenOdd } else { FillRule::Winding }, m, None);
        }
        Shape::GradientStroke { gradient, opacity, style } => {
            let Some(shader) = gradient_shader(gradient, frame, alpha * percent(opacity)) else { return };
            let Some(stroke) = stroke_of(style, frame) else { return };
            paint.shader = shader;
            target.stroke_path(path, &paint, &stroke, m, None);
        }
        _ => {}
    }
}

/// Combined coverage of a layer's masks, in target pixels.
fn masks_coverage(masks: &[Mask], frame: f32, m: Transform, width: u32, height: u32) -> Option<SkMask> {
    let mut coverage = SkMask::new(width, height)?;
    // A first mask that subtracts or intersects starts from everything.
    if matches!(masks.first().map(|mask| &mask.mode), Some(MaskMode::Subtract | MaskMode::Intersect)) {
        coverage.data_mut().fill(255);
    }
    for mask in masks {
        if matches!(mask.mode, MaskMode::None) {
            continue;
        }
        let mut shape = SkMask::new(width, height)?;
        if let Some(path) = path_contour(&mask.path.value(frame)).and_then(|c| to_path(&[c])) {
            if in_range(&path, m) {
                shape.fill_path(&path, FillRule::Winding, true, m);
            }
        }
        if mask.inverted {
            shape.invert();
        }
        let strength = if mask.opacity.is_set() { (mask.opacity.scalar(frame) / 100.).clamp(0., 1.) } else { 1. };
        for (out, value) in coverage.data_mut().iter_mut().zip(shape.data()) {
            let (a, b) = (*out as f32 / 255., *value as f32 / 255. * strength);
            let combined = match mask.mode {
                MaskMode::Add => a + b - a * b,
                MaskMode::Subtract => a * (1. - b),
                MaskMode::Intersect => a * b,
                MaskMode::None => a,
            };
            *out = (combined * 255.).round().clamp(0., 255.) as u8;
        }
    }
    Some(coverage)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn square() -> Contour {
        rect_contour(50., 50., 100., 100., 0.)
    }

    fn length(contours: &[Contour]) -> f32 {
        contours.iter().map(|c| contour_length(c).1).sum()
    }

    #[test]
    fn trims_keep_the_requested_share_of_the_outline() {
        assert!((length(&[square()]) - 400.).abs() < 1.);
        let mut half = vec![square()];
        apply_trim(&mut half, Trim { start: 0., end: 0.5, individually: false });
        assert!((length(&half) - 200.).abs() < 2., "{}", length(&half));
        // Wrapping past the end gives two pieces of the same total.
        let mut wrapped = vec![square()];
        apply_trim(&mut wrapped, Trim { start: 0.9, end: 1.2, individually: false });
        assert_eq!(wrapped.len(), 2);
        assert!((length(&wrapped) - 120.).abs() < 2.);
        let mut none = vec![square()];
        apply_trim(&mut none, Trim { start: 0.3, end: 0.3, individually: false });
        assert!(none.is_empty());
        // As one path: the first of two squares only.
        let mut two = vec![square(), rect_contour(300., 50., 100., 100., 0.)];
        apply_trim(&mut two, Trim { start: 0., end: 0.5, individually: true });
        assert!((length(&two) - 400.).abs() < 2.);
    }

    #[test]
    fn draws_a_filled_ellipse_where_it_belongs() {
        let animation = Animation::parse(&json!({
            "w": 100, "h": 100, "ip": 0, "op": 10, "fr": 30,
            "layers": [{"ty": 4, "ip": 0, "op": 10, "st": 0, "ks": {}, "shapes": [
                {"ty": "el", "p": {"k": [30, 50]}, "s": {"k": [40, 40]}},
                {"ty": "fl", "c": {"k": [1, 0, 0, 1]}, "o": {"k": 100}},
            ]}],
        }))
        .unwrap();
        let pixmap = render(&animation, 0., 50, 50).unwrap();
        let at = |x: u32, y: u32| pixmap.pixel(x, y).unwrap();
        // Centre of the circle (30, 50) at half size.
        assert_eq!((at(15, 25).red(), at(15, 25).alpha()), (255, 255));
        assert_eq!(at(45, 25).alpha(), 0);
    }

    /// Ten precomposition layers per level, each drawing the next level.
    fn fan_out(levels: usize, self_reference: bool) -> serde_json::Value {
        let precomps = |id: String| -> Vec<serde_json::Value> {
            (0..10).map(|_| json!({"ty": 0, "refId": id, "ip": 0, "op": 10, "ks": {}})).collect()
        };
        let mut assets: Vec<serde_json::Value> = (0..levels)
            .map(|level| {
                let next = if self_reference { format!("a{level}") } else { format!("a{}", level + 1) };
                json!({"id": format!("a{level}"), "layers": precomps(next)})
            })
            .collect();
        assets.push(json!({"id": format!("a{levels}"), "layers": [
            {"ty": 1, "sc": "#ff0000", "sw": 10, "sh": 10, "ip": 0, "op": 10, "ks": {},
             "masksProperties": [{"mode": "a", "pt": {"k": {"c": true, "v": [[0,0],[5,0],[5,5]], "i": [[0,0],[0,0],[0,0]], "o": [[0,0],[0,0],[0,0]]}}}]}
        ]}));
        json!({"w": 100, "h": 100, "ip": 0, "op": 10, "fr": 30, "assets": assets, "layers": precomps("a0".into())})
    }

    #[test]
    fn precompositions_that_contain_themselves_are_refused() {
        assert!(Animation::parse(&fan_out(1, true)).is_none());
        // Through another asset.
        let mut looped = fan_out(2, false);
        looped["assets"][1]["layers"][0]["refId"] = json!("a0");
        assert!(Animation::parse(&looped).is_none());
        // A missing asset is no loop.
        assert!(Animation::parse(&json!({"w": 10, "h": 10, "ip": 0, "op": 1, "fr": 30,
            "assets": [{"id": "x", "layers": [{"ty": 0, "refId": "nowhere", "ks": {}}]}], "layers": []})).is_some());
    }

    #[test]
    fn a_file_that_multiplies_its_layers_runs_out_of_budget_quickly() {
        // 10^8 layers (and as many masked pictures) if drawn in full.
        let hostile = Animation::parse(&fan_out(8, false)).unwrap();
        let started = std::time::Instant::now();
        assert!(render(&hostile, 0., 64, 64).is_none());
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "{:?}", started.elapsed());
        // The same thing through a .tgs, as the decoder would get it.
        let tgs = crate::demo_ext::stickers::tgs(&fan_out(8, false));
        assert!(tgs.len() < 4096);
        let animation = crate::media::lottie::load(&tgs).unwrap();
        assert!(render(&animation, 3., 32, 32).is_none());
        // One level (100 masked solids) is fine.
        assert!(render(&Animation::parse(&fan_out(1, false)).unwrap(), 0., 64, 64).is_some());
    }

    #[test]
    fn real_stickers_stay_well_inside_the_budget() {
        use crate::demo_ext::stickers::{confetti_lottie, heart_lottie, sparkle_lottie, star_lottie};
        for animation in [star_lottie(), sparkle_lottie(), confetti_lottie(), heart_lottie()] {
            let animation = Animation::parse(&animation).unwrap();
            for frame in [0., 10., 30.] {
                let (_, left) = render_with_budget(&animation, frame, 128, 128, BUDGET).unwrap();
                assert!(left > BUDGET / 2, "{left}");
            }
        }
    }

    #[test]
    fn masks_cut_layers() {
        let animation = Animation::parse(&json!({
            "w": 100, "h": 100, "ip": 0, "op": 10, "fr": 30,
            "layers": [{"ty": 1, "sc": "#00ff00", "sw": 100, "sh": 100, "ip": 0, "op": 10, "ks": {},
                "masksProperties": [{"mode": "a", "o": {"k": 100}, "pt": {"k":
                    {"c": true, "v": [[0, 0], [50, 0], [50, 100], [0, 100]], "i": [[0,0],[0,0],[0,0],[0,0]], "o": [[0,0],[0,0],[0,0],[0,0]]}}}]}],
        }))
        .unwrap();
        let pixmap = render(&animation, 0., 100, 100).unwrap();
        assert_eq!(pixmap.pixel(20, 50).unwrap().alpha(), 255);
        assert_eq!(pixmap.pixel(80, 50).unwrap().alpha(), 0);
    }
}
