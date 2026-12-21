//! Drawn controls shared by the music bubble, the now-playing bar and the
//! media viewer: a progress bar that can be dragged, and a few glyphs the
//! icon set doesn't have.

use crate::theme::px;
use gpui::{
    Bounds, Canvas, Context, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, Hsla, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PathBuilder, Pixels, Point, Styled, canvas, fill, point, size,
};

use super::{Hotline, Seek};
use crate::media::playback;

/// A progress bar: played part, loaded part, and (with `knob`) a handle.
/// Pressing or dragging on it reports where, as a fraction, to
/// [`Hotline::seek_start`] and friends under `target`.
pub(super) fn seek_bar(
    target: Seek,
    fraction: f32,
    loaded: Option<(f32, f32)>,
    played: Hsla,
    rest: Hsla,
    knob: bool,
    cx: &mut Context<Hotline>,
) -> Canvas<Hitbox> {
    let this = cx.weak_entity();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |bounds, hitbox, window, _| {
            let width: f32 = f32::from(bounds.size.width) / crate::theme::scale();
            let height: f32 = f32::from(bounds.size.height) / crate::theme::scale();
            const TRACK: f32 = 3.;
            let top = bounds.origin.y + px((height - TRACK) / 2.);
            let bar = |from: f32, to: f32, color: Hsla| {
                let (from, to) = (from.clamp(0., 1.), to.clamp(0., 1.));
                if to > from {
                    let origin = point(bounds.origin.x + px(from * width), top);
                    fill(Bounds { origin, size: size(px((to - from) * width), px(TRACK)) }, color).corner_radii(px(TRACK / 2.))
                } else {
                    fill(Bounds { origin: bounds.origin, size: size(px(0.), px(0.)) }, color)
                }
            };
            let fraction = fraction.clamp(0., 1.);
            window.paint_quad(bar(0., 1., rest));
            if let Some((from, to)) = loaded {
                window.paint_quad(bar(from, to, Hsla { a: (rest.a * 2.).min(1.), ..rest }));
            }
            window.paint_quad(bar(0., fraction, played));
            if knob {
                const KNOB: f32 = 11.;
                let center = point(bounds.origin.x + px(fraction * width), bounds.origin.y + px(height / 2.));
                let origin = center - point(px(KNOB / 2.), px(KNOB / 2.));
                window.paint_quad(fill(Bounds { origin, size: size(px(KNOB), px(KNOB)) }, played).corner_radii(px(KNOB / 2.)));
            }

            window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
            let at = move |position: Point<Pixels>| -> f32 {
                let (x, left): (f32, f32) = (position.x.into(), bounds.origin.x.into());
                playback::seek_target(x, left, f32::from(bounds.size.width), 1.) as f32
            };
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left && hitbox.is_hovered(window) {
                    cx.stop_propagation();
                    view.update(cx, |this, cx| this.seek_start(target, at(event.position), cx)).ok();
                }
            });
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.pressed_button == Some(MouseButton::Left) {
                    view.update(cx, |this, cx| this.seek_move(target, at(event.position), cx)).ok();
                }
            });
            let view = this.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                    view.update(cx, |this, cx| this.seek_end(target, cx)).ok();
                }
            });
        },
    )
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Glyph {
    Next,
    Previous,
    /// A speaker with sound waves.
    Volume,
    Fullscreen,
    Repeat,
}

/// A small drawn symbol, filling a square of `side` pixels.
pub(super) fn glyph(kind: Glyph, side: f32, color: impl Into<Hsla>) -> gpui::Div {
    let color: Hsla = color.into();
    let drawing = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let side: f32 = f32::from(bounds.size.width.min(bounds.size.height)) / crate::theme::scale();
            let at = |x: f32, y: f32| bounds.origin + point(px(x * side), px(y * side));
            let paint = |path: PathBuilder, window: &mut gpui::Window| {
                if let Ok(path) = path.build() {
                    window.paint_path(path, color);
                }
            };
            let line = (side / 12.).max(1.5);
            match kind {
                Glyph::Next | Glyph::Previous => {
                    let flip = |x: f32| if kind == Glyph::Next { x } else { 1. - x };
                    let mut triangle = PathBuilder::fill();
                    triangle.move_to(at(flip(0.2), 0.22));
                    triangle.line_to(at(flip(0.66), 0.5));
                    triangle.line_to(at(flip(0.2), 0.78));
                    triangle.close();
                    paint(triangle, window);
                    let x = if kind == Glyph::Next { 0.7 } else { 0.18 };
                    let origin = at(x, 0.22);
                    window.paint_quad(fill(Bounds { origin, size: size(px(0.12 * side), px(0.56 * side)) }, color).corner_radii(px(1.)));
                }
                Glyph::Volume => {
                    let mut speaker = PathBuilder::fill();
                    speaker.move_to(at(0.1, 0.38));
                    speaker.line_to(at(0.28, 0.38));
                    speaker.line_to(at(0.5, 0.18));
                    speaker.line_to(at(0.5, 0.82));
                    speaker.line_to(at(0.28, 0.62));
                    speaker.line_to(at(0.1, 0.62));
                    speaker.close();
                    paint(speaker, window);
                    // Arcs around the speaker, from 45 degrees up to 45 down.
                    for radius in [0.18f32, 0.32] {
                        let mut wave = PathBuilder::stroke(px(line));
                        let reach = radius * std::f32::consts::FRAC_1_SQRT_2;
                        wave.move_to(at(0.5 + reach, 0.5 - reach));
                        wave.arc_to(point(px(radius * side), px(radius * side)), px(0.), false, true, at(0.5 + reach, 0.5 + reach));
                        paint(wave, window);
                    }
                }
                Glyph::Fullscreen => {
                    for (x, y, sx, sy) in [(0.18, 0.18, 1., 1.), (0.82, 0.18, -1., 1.), (0.18, 0.82, 1., -1.), (0.82, 0.82, -1., -1.)] {
                        let mut corner = PathBuilder::stroke(px(line));
                        corner.move_to(at(x, y + sy * 0.22));
                        corner.line_to(at(x, y));
                        corner.line_to(at(x + sx * 0.22, y));
                        paint(corner, window);
                    }
                }
                Glyph::Repeat => {
                    let mut top = PathBuilder::stroke(px(line));
                    top.move_to(at(0.18, 0.56));
                    top.line_to(at(0.18, 0.32));
                    top.line_to(at(0.76, 0.32));
                    paint(top, window);
                    let mut bottom = PathBuilder::stroke(px(line));
                    bottom.move_to(at(0.82, 0.44));
                    bottom.line_to(at(0.82, 0.68));
                    bottom.line_to(at(0.24, 0.68));
                    paint(bottom, window);
                    for (tip, back) in [((0.84, 0.32), -1f32), ((0.16, 0.68), 1.)] {
                        let mut head = PathBuilder::fill();
                        head.move_to(at(tip.0, tip.1));
                        head.line_to(at(tip.0 + back * 0.16, tip.1 - 0.11));
                        head.line_to(at(tip.0 + back * 0.16, tip.1 + 0.11));
                        head.close();
                        paint(head, window);
                    }
                }
            }
        },
    );
    gpui::div().size(px(side)).flex_none().child(drawing.size_full())
}
