//! Telegram's animated stickers (TGS): gzip-compressed Lottie JSON, drawn
//! frame by frame on the CPU with tiny-skia.
//!
//! Only the part of Lottie that Telegram allows in stickers is understood:
//! shape, solid, null and precomposition layers; groups, paths, rectangles,
//! ellipses and stars; solid and gradient fills and strokes; trim paths;
//! masks and track mattes; parenting and time stretching. Anything else is
//! skipped rather than failing the whole sticker.

mod render;

use std::{collections::HashMap, io::Read};

use serde_json::Value;

pub use render::render;

/// Largest uncompressed sticker accepted; real ones are well under 1 MB.
const MAX_JSON: u64 = 8 << 20;
/// Frame rates and lengths accepted (Telegram uses 30 or 60 fps, at most a
/// few seconds).
const MIN_FPS: f32 = 1.;
const MAX_FPS: f32 = 240.;
const MAX_FRAMES: f32 = 100_000.;

/// Unpack a `.tgs` file (or accept plain Lottie JSON).
pub fn gunzip(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(bytes).take(MAX_JSON).read_to_end(&mut out).ok()?;
        Some(out)
    } else {
        Some(bytes.to_vec())
    }
}

/// Parse a `.tgs` file's bytes.
pub fn load(bytes: &[u8]) -> Option<Animation> {
    let json = gunzip(bytes)?;
    let value: Value = serde_json::from_slice(&json).ok()?;
    Animation::parse(&value)
}

// ---------------------------------------------------------------------------
// Animated values
// ---------------------------------------------------------------------------

/// Bezier easing handle: per-dimension control points, or one for all.
#[derive(Clone, Debug, Default)]
struct Ease {
    x: Vec<f32>,
    y: Vec<f32>,
}

impl Ease {
    fn parse(v: &Value) -> Ease {
        Ease { x: floats(&v["x"]), y: floats(&v["y"]) }
    }

    fn get(&self, dim: usize) -> Option<(f32, f32)> {
        let pick = |list: &[f32]| list.get(dim).or(list.first()).copied();
        Some((pick(&self.x)?, pick(&self.y)?))
    }
}

#[derive(Clone, Debug)]
struct Key {
    t: f32,
    s: Vec<f32>,
    /// End value (older files); otherwise the next key's start.
    e: Option<Vec<f32>>,
    hold: bool,
    o: Ease,
    i: Ease,
    /// Spatial tangents, for positions that move along a curve.
    to: Option<Vec<f32>>,
    ti: Option<Vec<f32>>,
}

/// A property that may change over time. Values are flat lists of numbers:
/// one for a scalar, two or three for a point, many for a path or gradient.
#[derive(Clone, Debug, Default)]
pub(crate) struct Prop {
    fixed: Vec<f32>,
    keys: Vec<Key>,
}

/// Cubic bezier easing: find the curve's y at the given x.
fn bezier_ease(x1: f32, y1: f32, x2: f32, y2: f32, x: f32) -> f32 {
    if (x1 - y1).abs() < 1e-4 && (x2 - y2).abs() < 1e-4 {
        return x;
    }
    let curve = |a: f32, b: f32, t: f32| {
        let u = 1. - t;
        3. * u * u * t * a + 3. * u * t * t * b + t * t * t
    };
    // Bisection is plenty precise for a sticker and never diverges.
    let (mut lo, mut hi) = (0f32, 1f32);
    let mut t = x;
    for _ in 0..24 {
        let value = curve(x1, x2, t);
        if (value - x).abs() < 1e-5 {
            break;
        }
        if value < x {
            lo = t;
        } else {
            hi = t;
        }
        t = (lo + hi) / 2.;
    }
    curve(y1, y2, t)
}

impl Prop {
    fn parse(v: &Value) -> Prop {
        Self::parse_with(v, &floats)
    }

    /// Shape paths come as objects; `values` turns one into numbers.
    fn parse_with(v: &Value, values: &dyn Fn(&Value) -> Vec<f32>) -> Prop {
        let k = &v["k"];
        let animated = match &v["a"] {
            Value::Number(n) => n.as_i64() == Some(1),
            Value::Bool(b) => *b,
            _ => false,
        } || k.as_array().is_some_and(|keys| keys.first().is_some_and(|first| first.get("t").is_some()));
        if !animated {
            return Prop { fixed: values(k), keys: Vec::new() };
        }
        let mut keys: Vec<Key> = Vec::new();
        for key in k.as_array().into_iter().flatten() {
            let s = &key["s"];
            let s = if s.is_null() {
                // A closing key with only a time: it ends where the last one did.
                keys.last().and_then(|last| last.e.clone()).unwrap_or_default()
            } else {
                values(s)
            };
            let spatial = |name: &str| Some(floats(&key[name])).filter(|t| t.iter().any(|x| *x != 0.));
            keys.push(Key {
                t: key["t"].as_f64().unwrap_or(0.) as f32,
                s,
                e: (!key["e"].is_null()).then(|| values(&key["e"])),
                hold: key["h"].as_i64() == Some(1) || key["h"].as_bool() == Some(true),
                o: Ease::parse(&key["o"]),
                i: Ease::parse(&key["i"]),
                to: spatial("to"),
                ti: spatial("ti"),
            });
        }
        keys.retain(|key| !key.s.is_empty());
        match keys.len() {
            0 => Prop::default(),
            1 => Prop { fixed: keys.remove(0).s, keys: Vec::new() },
            _ => Prop { fixed: Vec::new(), keys },
        }
    }

    pub(crate) fn value(&self, frame: f32) -> Vec<f32> {
        let keys = &self.keys;
        if keys.is_empty() {
            return self.fixed.clone();
        }
        if frame <= keys[0].t {
            return keys[0].s.clone();
        }
        let last = keys.len() - 1;
        if frame >= keys[last].t {
            // A final key without its own value ends on the previous key's end.
            return match &keys[last.saturating_sub(1)].e {
                Some(end) if keys[last].s.is_empty() => end.clone(),
                _ => keys[last].s.clone(),
            };
        }
        let ix = keys.iter().rposition(|key| key.t <= frame).unwrap_or(0).min(last - 1);
        let (a, b) = (&keys[ix], &keys[ix + 1]);
        if a.hold {
            return a.s.clone();
        }
        let start = &a.s;
        let end = a.e.as_ref().unwrap_or(&b.s);
        let span = (b.t - a.t).max(1e-6);
        let progress = ((frame - a.t) / span).clamp(0., 1.);
        let eased = |dim: usize| match (a.o.get(dim), a.i.get(dim)) {
            (Some((x1, y1)), Some((x2, y2))) => bezier_ease(x1, y1, x2, y2, progress),
            _ => progress,
        };

        // Along a curve: positions with tangents.
        if let (Some(to), Some(ti)) = (&a.to, &a.ti) {
            if start.len() >= 2 && end.len() >= 2 && to.len() >= 2 && ti.len() >= 2 {
                let t = eased(0);
                let u = 1. - t;
                return (0..start.len().min(end.len()))
                    .map(|d| {
                        let p0 = start[d];
                        let p3 = end[d];
                        let p1 = p0 + to.get(d).copied().unwrap_or(0.);
                        let p2 = p3 + ti.get(d).copied().unwrap_or(0.);
                        u * u * u * p0 + 3. * u * u * t * p1 + 3. * u * t * t * p2 + t * t * t * p3
                    })
                    .collect();
            }
        }
        // Easing per dimension only for short values; long ones (paths,
        // gradients) share the first dimension's curve.
        let per_dim = start.len() <= 4;
        let shared = eased(0);
        (0..start.len().min(end.len()))
            .map(|d| {
                let t = if per_dim { eased(d) } else { shared };
                start[d] + (end[d] - start[d]) * t
            })
            .collect()
    }

    pub(crate) fn scalar(&self, frame: f32) -> f32 {
        self.value(frame).first().copied().unwrap_or(0.)
    }

    fn point(&self, frame: f32) -> (f32, f32) {
        let v = self.value(frame);
        (v.first().copied().unwrap_or(0.), v.get(1).copied().unwrap_or(0.))
    }

    fn is_set(&self) -> bool {
        !self.fixed.is_empty() || !self.keys.is_empty()
    }
}

fn floats(v: &Value) -> Vec<f32> {
    match v {
        Value::Number(n) => vec![n.as_f64().unwrap_or(0.) as f32],
        Value::Array(items) => items.iter().flat_map(floats).collect(),
        _ => Vec::new(),
    }
}

/// A Lottie bezier path `{c, v, i, o}` flattened to
/// `[closed, x, y, in_x, in_y, out_x, out_y, ...]`.
fn path_values(v: &Value) -> Vec<f32> {
    // Keyframe values wrap the path in a one-element array.
    let v = match v {
        Value::Array(items) => match items.first() {
            Some(first) => first,
            None => return Vec::new(),
        },
        other => other,
    };
    let points = |name: &str| -> Vec<[f32; 2]> {
        v[name]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| {
                let p = floats(p);
                [p.first().copied().unwrap_or(0.), p.get(1).copied().unwrap_or(0.)]
            })
            .collect()
    };
    let (vertices, ins, outs) = (points("v"), points("i"), points("o"));
    let closed = v["c"].as_bool() == Some(true);
    let mut out = Vec::with_capacity(1 + vertices.len() * 6);
    out.push(if closed { 1. } else { 0. });
    for (ix, vertex) in vertices.iter().enumerate() {
        let i = ins.get(ix).copied().unwrap_or_default();
        let o = outs.get(ix).copied().unwrap_or_default();
        out.extend_from_slice(&[vertex[0], vertex[1], i[0], i[1], o[0], o[1]]);
    }
    out
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub(crate) struct TransformProps {
    anchor: Prop,
    position: Prop,
    /// Separate x and y position, when the file splits them.
    position_xy: Option<(Prop, Prop)>,
    scale: Prop,
    rotation: Prop,
    opacity: Prop,
    skew: Prop,
    skew_axis: Prop,
}

impl TransformProps {
    fn parse(v: &Value) -> TransformProps {
        let position_xy = (v["p"]["s"].as_bool() == Some(true) || v["p"]["s"].as_i64() == Some(1))
            .then(|| (Prop::parse(&v["p"]["x"]), Prop::parse(&v["p"]["y"])));
        let rotation = if v["r"].is_object() { &v["r"] } else { &v["rz"] };
        TransformProps {
            anchor: Prop::parse(&v["a"]),
            position: Prop::parse(&v["p"]),
            position_xy,
            scale: Prop::parse(&v["s"]),
            rotation: Prop::parse(rotation),
            opacity: Prop::parse(&v["o"]),
            skew: Prop::parse(&v["sk"]),
            skew_axis: Prop::parse(&v["sa"]),
        }
    }

    pub(crate) fn matrix(&self, frame: f32) -> tiny_skia::Transform {
        use tiny_skia::Transform;
        let (ax, ay) = self.anchor.point(frame);
        let (px, py) = match &self.position_xy {
            Some((x, y)) => (x.scalar(frame), y.scalar(frame)),
            None => self.position.point(frame),
        };
        let (sx, sy) = if self.scale.is_set() {
            let s = self.scale.value(frame);
            (s.first().copied().unwrap_or(100.) / 100., s.get(1).copied().unwrap_or(100.) / 100.)
        } else {
            (1., 1.)
        };
        let rotation = self.rotation.scalar(frame);
        let mut m = Transform::from_translate(px, py).pre_rotate(rotation);
        let skew = self.skew.scalar(frame);
        if skew != 0. {
            let axis = self.skew_axis.scalar(frame);
            let tan = (-skew).to_radians().tan();
            m = m.pre_rotate(axis).pre_concat(Transform::from_row(1., 0., tan, 1., 0., 0.)).pre_rotate(-axis);
        }
        m.pre_scale(sx, sy).pre_translate(-ax, -ay)
    }

    /// Opacity from 0 to 1.
    pub(crate) fn opacity(&self, frame: f32) -> f32 {
        if self.opacity.is_set() { (self.opacity.scalar(frame) / 100.).clamp(0., 1.) } else { 1. }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Gradient {
    /// 1 linear, 2 radial.
    kind: i64,
    start: Prop,
    end: Prop,
    /// Number of color stops; the rest of the values are opacity stops.
    count: usize,
    stops: Prop,
}

#[derive(Clone, Debug)]
pub(crate) struct StrokeStyle {
    width: Prop,
    cap: i64,
    join: i64,
    miter: f32,
    /// Dash pattern: ("d" dash, "g" gap, "o" offset) lengths.
    dashes: Vec<(String, Prop)>,
}

#[derive(Clone, Debug)]
pub(crate) enum Shape {
    Group(Vec<Shape>),
    Path(Prop),
    Rect { position: Prop, size: Prop, roundness: Prop },
    Ellipse { position: Prop, size: Prop },
    Star { kind: i64, position: Prop, points: Prop, rotation: Prop, inner: Prop, outer: Prop },
    Fill { color: Prop, opacity: Prop, even_odd: bool },
    Stroke { color: Prop, opacity: Prop, style: StrokeStyle },
    GradientFill { gradient: Gradient, opacity: Prop, even_odd: bool },
    GradientStroke { gradient: Gradient, opacity: Prop, style: StrokeStyle },
    Transform(TransformProps),
    Trim { start: Prop, end: Prop, offset: Prop, individually: bool },
}

fn stroke_style(v: &Value) -> StrokeStyle {
    StrokeStyle {
        width: Prop::parse(&v["w"]),
        cap: v["lc"].as_i64().unwrap_or(2),
        join: v["lj"].as_i64().unwrap_or(2),
        miter: v["ml"].as_f64().unwrap_or(4.) as f32,
        dashes: v["d"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|d| (d["n"].as_str().unwrap_or("d").to_string(), Prop::parse(&d["v"])))
            .collect(),
    }
}

fn gradient(v: &Value) -> Gradient {
    Gradient {
        kind: v["t"].as_i64().unwrap_or(1),
        start: Prop::parse(&v["s"]),
        end: Prop::parse(&v["e"]),
        count: v["g"]["p"].as_u64().unwrap_or(0) as usize,
        stops: Prop::parse(&v["g"]["k"]),
    }
}

fn parse_shapes(items: &Value) -> Vec<Shape> {
    items
        .as_array()
        .into_iter()
        .flatten()
        .filter(|item| item["hd"].as_bool() != Some(true))
        .filter_map(|item| {
            let even_odd = item["r"].as_i64() == Some(2);
            Some(match item["ty"].as_str()? {
                "gr" => Shape::Group(parse_shapes(&item["it"])),
                "sh" => Shape::Path(Prop::parse_with(&item["ks"], &path_values)),
                "rc" => Shape::Rect {
                    position: Prop::parse(&item["p"]),
                    size: Prop::parse(&item["s"]),
                    roundness: Prop::parse(&item["r"]),
                },
                "el" => Shape::Ellipse { position: Prop::parse(&item["p"]), size: Prop::parse(&item["s"]) },
                "sr" => Shape::Star {
                    kind: item["sy"].as_i64().unwrap_or(1),
                    position: Prop::parse(&item["p"]),
                    points: Prop::parse(&item["pt"]),
                    rotation: Prop::parse(&item["r"]),
                    inner: Prop::parse(&item["ir"]),
                    outer: Prop::parse(&item["or"]),
                },
                "fl" => Shape::Fill { color: Prop::parse(&item["c"]), opacity: Prop::parse(&item["o"]), even_odd },
                "st" => Shape::Stroke {
                    color: Prop::parse(&item["c"]),
                    opacity: Prop::parse(&item["o"]),
                    style: stroke_style(item),
                },
                "gf" => Shape::GradientFill { gradient: gradient(item), opacity: Prop::parse(&item["o"]), even_odd },
                "gs" => Shape::GradientStroke {
                    gradient: gradient(item),
                    opacity: Prop::parse(&item["o"]),
                    style: stroke_style(item),
                },
                "tr" => Shape::Transform(TransformProps::parse(item)),
                "tm" => Shape::Trim {
                    start: Prop::parse(&item["s"]),
                    end: Prop::parse(&item["e"]),
                    offset: Prop::parse(&item["o"]),
                    individually: item["m"].as_i64() == Some(2),
                },
                _ => return None,
            })
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) enum MaskMode {
    Add,
    Subtract,
    Intersect,
    None,
}

#[derive(Clone, Debug)]
pub(crate) struct Mask {
    mode: MaskMode,
    path: Prop,
    opacity: Prop,
    inverted: bool,
}

#[derive(Clone, Debug)]
pub(crate) enum LayerKind {
    Null,
    Shapes(Vec<Shape>),
    Solid { color: [f32; 3], width: f32, height: f32 },
    Precomp { id: String },
}

#[derive(Clone, Debug)]
pub(crate) struct Layer {
    kind: LayerKind,
    index: Option<i64>,
    parent: Option<i64>,
    in_point: f32,
    out_point: f32,
    start: f32,
    stretch: f32,
    transform: TransformProps,
    masks: Vec<Mask>,
    /// This layer is only a matte for the next one.
    is_matte: bool,
    /// How this layer uses its matte: 1 alpha, 2 inverted alpha, 3 luma, 4 inverted luma.
    matte_mode: i64,
    /// Index of the matte layer, in newer files.
    matte_parent: Option<i64>,
    time_remap: Option<Prop>,
}

fn hex_color(text: &str) -> [f32; 3] {
    let hex = text.trim_start_matches('#');
    let channel = |at: usize| u8::from_str_radix(hex.get(at..at + 2).unwrap_or("00"), 16).unwrap_or(0) as f32 / 255.;
    [channel(0), channel(2), channel(4)]
}

fn parse_layers(v: &Value) -> Vec<Layer> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter(|layer| layer["hd"].as_bool() != Some(true))
        .filter_map(|layer| {
            let number = |name: &str, default: f64| layer[name].as_f64().unwrap_or(default) as f32;
            let kind = match layer["ty"].as_i64()? {
                0 => LayerKind::Precomp { id: layer["refId"].as_str().unwrap_or("").to_string() },
                1 => LayerKind::Solid {
                    color: hex_color(layer["sc"].as_str().unwrap_or("#000000")),
                    width: number("sw", 0.),
                    height: number("sh", 0.),
                },
                3 => LayerKind::Null,
                4 => LayerKind::Shapes(parse_shapes(&layer["shapes"])),
                // Images, text, audio and the like are not used in stickers.
                _ => return None,
            };
            let masks = layer["masksProperties"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|mask| Mask {
                    mode: match mask["mode"].as_str().unwrap_or("a") {
                        "s" => MaskMode::Subtract,
                        "i" => MaskMode::Intersect,
                        "n" => MaskMode::None,
                        _ => MaskMode::Add,
                    },
                    path: Prop::parse_with(&mask["pt"], &path_values),
                    opacity: Prop::parse(&mask["o"]),
                    inverted: mask["inv"].as_bool() == Some(true),
                })
                .collect();
            let stretch = number("sr", 1.);
            Some(Layer {
                kind,
                index: layer["ind"].as_i64(),
                parent: layer["parent"].as_i64(),
                in_point: number("ip", 0.),
                out_point: number("op", f64::MAX),
                start: number("st", 0.),
                stretch: if stretch.abs() < 1e-6 { 1. } else { stretch },
                transform: TransformProps::parse(&layer["ks"]),
                masks,
                is_matte: layer["td"].as_i64().is_some_and(|td| td != 0),
                matte_mode: layer["tt"].as_i64().unwrap_or(0),
                matte_parent: layer["tp"].as_i64(),
                time_remap: layer["tm"].is_object().then(|| Prop::parse(&layer["tm"])),
            })
        })
        .collect()
}

/// Whether any asset refers back to itself through precomposition layers.
fn has_cycle(assets: &HashMap<String, Vec<Layer>>) -> bool {
    #[derive(Clone, Copy, PartialEq)]
    enum Mark {
        Visiting,
        Done,
    }
    let refs = |id: &str| -> Vec<&str> {
        assets
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|layer| match &layer.kind {
                LayerKind::Precomp { id } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    };
    let mut marks: HashMap<&str, Mark> = HashMap::new();
    for root in assets.keys() {
        if marks.contains_key(root.as_str()) {
            continue;
        }
        // Depth-first without recursion: (asset, its references, next one to follow).
        let mut stack: Vec<(&str, Vec<&str>, usize)> = vec![(root.as_str(), refs(root), 0)];
        marks.insert(root.as_str(), Mark::Visiting);
        while let Some(top) = stack.last_mut() {
            let id = top.0;
            let child = top.1.get(top.2).copied();
            top.2 += 1;
            let Some(child) = child else {
                marks.insert(id, Mark::Done);
                stack.pop();
                continue;
            };
            match marks.get(child) {
                Some(Mark::Visiting) => return true,
                Some(Mark::Done) => {}
                None if assets.contains_key(child) => {
                    marks.insert(child, Mark::Visiting);
                    stack.push((child, refs(child), 0));
                }
                None => {}
            }
        }
    }
    false
}

/// A parsed animation, ready to draw any frame of.
#[derive(Clone, Debug)]
pub struct Animation {
    pub width: f32,
    pub height: f32,
    pub in_point: f32,
    pub out_point: f32,
    pub frame_rate: f32,
    layers: Vec<Layer>,
    assets: HashMap<String, Vec<Layer>>,
}

impl Animation {
    pub fn parse(v: &Value) -> Option<Animation> {
        let width = v["w"].as_f64()? as f32;
        let height = v["h"].as_f64()? as f32;
        let frame_rate = v["fr"].as_f64().unwrap_or(30.) as f32;
        let in_point = v["ip"].as_f64().unwrap_or(0.) as f32;
        let out_point = v["op"].as_f64()? as f32;
        // Finite, sane numbers only: a frame rate of 1e-30 or a length of
        // 1e30 frames would make timing maths overflow further on.
        let sane = width.is_finite()
            && height.is_finite()
            && (MIN_FPS..=MAX_FPS).contains(&frame_rate)
            && in_point.is_finite()
            && out_point.is_finite()
            && out_point > in_point
            && out_point - in_point <= MAX_FRAMES;
        if !sane || !(width > 0. && height > 0.) || width > 4096. || height > 4096. {
            return None;
        }
        let assets: HashMap<String, Vec<Layer>> = v["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|asset| asset["layers"].is_array())
            .map(|asset| (asset["id"].as_str().unwrap_or("").to_string(), parse_layers(&asset["layers"])))
            .collect();
        // A precomposition that contains itself, directly or not, would be
        // drawn without end.
        if has_cycle(&assets) {
            return None;
        }
        Some(Animation { width, height, in_point, out_point, frame_rate, layers: parse_layers(&v["layers"]), assets })
    }

    /// Length in frames of the file's own frame rate.
    pub fn frames(&self) -> f32 {
        self.out_point - self.in_point
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn easing_is_identity_for_linear_handles_and_bends_otherwise() {
        assert!((bezier_ease(0., 0., 1., 1., 0.3) - 0.3).abs() < 1e-3);
        // Ease in: slow start.
        assert!(bezier_ease(0.42, 0., 1., 1., 0.3) < 0.3);
        assert!((bezier_ease(0.42, 0., 0.58, 1., 0.5) - 0.5).abs() < 1e-2);
    }

    #[test]
    fn keyframes_interpolate_hold_and_clamp() {
        let prop = Prop::parse(&json!({"a": 1, "k": [
            {"t": 0, "s": [0, 10], "o": {"x": 0, "y": 0}, "i": {"x": 1, "y": 1}},
            {"t": 10, "s": [100, 20], "h": 1},
            {"t": 20, "s": [50, 50]},
        ]}));
        assert_eq!(prop.value(-5.), vec![0., 10.]);
        assert_eq!(prop.value(5.), vec![50., 15.]);
        // Held between 10 and 20.
        assert_eq!(prop.value(15.), vec![100., 20.]);
        assert_eq!(prop.value(30.), vec![50., 50.]);
        assert_eq!(Prop::parse(&json!({"a": 0, "k": 42})).scalar(3.), 42.);
        // Older files: end values on the key, and a bare final key.
        let old = Prop::parse(&json!({"k": [{"t": 0, "s": [0], "e": [10]}, {"t": 10}]}));
        assert_eq!(old.scalar(5.), 5.);
        assert_eq!(old.scalar(12.), 10.);
    }

    #[test]
    fn paths_flatten_to_numbers() {
        let path = path_values(&json!({"c": true, "v": [[0, 0], [10, 0]], "i": [[0, 0], [-1, 0]], "o": [[1, 0], [0, 0]]}));
        assert_eq!(path, vec![1., 0., 0., 0., 0., 1., 0., 10., 0., -1., 0., 0., 0.]);
        assert_eq!(path_values(&json!([{"c": false, "v": [[1, 2]], "i": [[0, 0]], "o": [[0, 0]]}]))[..3], [0., 1., 2.]);
    }

    #[test]
    fn transform_applies_anchor_scale_rotation_then_position() {
        let t = TransformProps::parse(&json!({
            "a": {"k": [10, 10]}, "p": {"k": [100, 50]}, "s": {"k": [200, 200]}, "r": {"k": 90}, "o": {"k": 50},
        }));
        let m = t.matrix(0.);
        let mut point = [tiny_skia::Point::from_xy(11., 10.)];
        m.map_points(&mut point);
        // One unit right of the anchor, doubled, turned a quarter: two down.
        assert!((point[0].x - 100.).abs() < 1e-3 && (point[0].y - 52.).abs() < 1e-3, "{:?}", point[0]);
        assert_eq!(t.opacity(0.), 0.5);
    }

    #[test]
    fn rejects_files_that_are_not_animations() {
        assert!(Animation::parse(&json!({"w": 512, "h": 512})).is_none());
        assert!(Animation::parse(&json!({"w": 512, "h": 512, "ip": 0, "op": 0, "fr": 60})).is_none());
        assert!(load(b"not json").is_none());
    }
}
