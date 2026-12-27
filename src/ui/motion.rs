//! Animation helpers. Everything here respects the "reduce motion" preference.
//!
//! GPUI has no implicit transitions: an animation is an element wrapper keyed
//! by an id, which plays when that id first shows up in the tree and again
//! whenever it changes. Two things follow from that, and the helpers below
//! exist to deal with them:
//!
//! * Elements inside virtualized lists leave and re-enter the tree as they
//!   scroll, which would replay their animation. Anything animated in a list
//!   is therefore gated on *when* its trigger happened ([`recent`], [`fresh`]),
//!   so only a row that changed a moment ago is ever wrapped.
//! * Every animation here is one-shot and ends, except [`pulse`], [`waiting`]
//!   and [`dots`], which are only ever rendered while something is actually in
//!   progress.

use std::{
    cell::RefCell,
    collections::HashMap,
    f32::consts::TAU,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use crate::theme::px;
use gpui::{
    Animation, AnimationExt, AnyElement, Div, ElementId, IntoElement, ParentElement, Rgba, Styled, div,
    ease_out_quint,
};

pub const FAST: u64 = 140;
pub const MEDIUM: u64 = 220;

/// Repeating animations are capped: a soft pulse does not need every frame.
const PULSE_FPS: f32 = 30.;

static REDUCED: AtomicBool = AtomicBool::new(false);

pub fn set_reduced(reduced: bool) {
    REDUCED.store(reduced, Ordering::Relaxed);
}

/// Animations are driven by the display, and macOS stops driving a window
/// that isn't in front. An entrance animation started then would leave its
/// content invisible until the window is shown again, so a background window
/// renders everything in its final state instead.
static BACKGROUND: AtomicBool = AtomicBool::new(false);

pub fn set_window_active(active: bool) {
    BACKGROUND.store(!active, Ordering::Relaxed);
}

/// True when animations should be skipped: the user turned them off, or the
/// window is in the background.
pub fn reduced() -> bool {
    REDUCED.load(Ordering::Relaxed) || BACKGROUND.load(Ordering::Relaxed)
}

fn ease_out(millis: u64) -> Animation {
    // Keep one-shot elements mounted under the same GPUI id across Cmd-Tab.
    // Removing the wrapper loses its start time and replays the entrance on focus.
    Animation::new(Duration::from_millis(millis)).with_easing(|t| {
        if reduced() { 1. } else { ease_out_quint()(t) }
    })
}

/// Fade an element in while it rises `rise` pixels into place (a negative
/// `rise` drops it in from above). The animation plays when the element first
/// appears and again whenever `id` changes.
///
/// The rise is done by offsetting a relatively positioned element, so pass a
/// `rise` of zero (or use [`fade`]) for elements that are absolutely positioned.
pub fn appear<E>(element: E, id: impl Into<ElementId>, millis: u64, rise: f32) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    if rise == 0. {
        return fade(element, id, millis);
    }
    element
        .with_animation(id, ease_out(millis), move |element, t| {
            element.opacity(t.clamp(0., 1.)).relative().top(px(rise * (1. - t)))
        })
        .into_any_element()
}

/// Fade an element in without moving it. Safe for absolutely positioned elements.
pub fn fade<E>(element: E, id: impl Into<ElementId>, millis: u64) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    animate(element, id, millis, |element, t| element.opacity(t))
}

/// Fade an element out. It stays in the tree, fully transparent, once done.
pub fn fade_out<E>(element: E, id: impl Into<ElementId>, millis: u64) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    animate(element, id, millis, |element, t| element.opacity(1. - t))
}

/// Where the content of a newly opened conversation starts from.
const SETTLE_FROM: f32 = 0.75;

fn settled(t: f32) -> f32 {
    SETTLE_FROM + (1. - SETTLE_FROM) * t
}

/// Ease in the content of a conversation that was just switched to. It is
/// readable from the first frame and never moves.
pub fn settle<E>(element: E, id: impl Into<ElementId>) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    animate(element, id, FAST, |element, t| element.opacity(settled(t)))
}

/// Run a one-shot ease-out animation, handing `apply` a progress from 0 to 1.
/// With reduced motion the element is rendered once in its final state.
pub fn animate<E>(
    element: E,
    id: impl Into<ElementId>,
    millis: u64,
    apply: impl Fn(E, f32) -> E + 'static,
) -> AnyElement
where
    E: IntoElement + 'static,
{
    element.with_animation(id, ease_out(millis), move |element, t| apply(element, t.clamp(0., 1.))).into_any_element()
}

/// Breathe an element's opacity for as long as it is rendered. Only use this
/// for things that are in progress (loading, connecting): it keeps repainting.
pub fn pulse<E>(element: E, id: impl Into<ElementId>) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    if reduced() {
        return element.into_any_element();
    }
    element
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1500)).repeat().with_max_fps(PULSE_FPS),
            |element, t| element.opacity(0.45 + 0.55 * wave(t)),
        )
        .into_any_element()
}

/// How long something may take before the interface says that it is waiting.
/// Local answers arrive well within this and should not flash a label.
const PATIENCE: u64 = 180;

/// Progress of a fade that sits out the first `delay` (0 to 1) of its time.
fn after(t: f32, delay: f32) -> f32 {
    ((t - delay) / (1. - delay)).clamp(0., 1.)
}

/// A pulsing "Loading…" that stays invisible for a moment first, so a chat or
/// search answered from the local database never blinks it. Shown at once
/// with reduced motion.
pub fn waiting<E>(element: E, id: impl Into<ElementId>) -> AnyElement
where
    E: Styled + IntoElement + 'static,
{
    let total = PATIENCE + MEDIUM;
    let fade = Animation::new(Duration::from_millis(total)).with_easing(move |t| {
        if reduced() { 1. } else { after(t, PATIENCE as f32 / total as f32) }
    });
    div()
        .child(pulse(element, "pulse"))
        .with_animation(id, fade, |element, t| element.opacity(t.clamp(0., 1.)))
        .into_any_element()
}

/// Three dots rippling left to right: the "someone is typing" indicator.
/// Like [`pulse`], it animates for as long as it is rendered.
pub fn dots(id: impl Into<ElementId>, color: Rgba) -> AnyElement {
    let row = || div().flex().flex_none().items_center().gap(px(3.));
    let dot = move |opacity: f32| div().size(px(4.)).flex_none().rounded_full().bg(color).opacity(opacity);
    if reduced() {
        return row().children((0..3).map(|_| dot(0.8))).into_any_element();
    }
    row()
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1100)).repeat().with_max_fps(PULSE_FPS),
            move |row: Div, t| row.children((0..3).map(|ix| dot(0.3 + 0.7 * wave(t - 0.16 * ix as f32)))),
        )
        .into_any_element()
}

/// Smooth 0..1..0 wave with a period of 1.
fn wave(t: f32) -> f32 {
    0.5 - 0.5 * (t * TAU).cos()
}

// ---------------------------------------------------------------------------
// Triggers
// ---------------------------------------------------------------------------

struct Change {
    value: Option<u64>,
    previous: Option<u64>,
    at: Instant,
}

struct Fresh {
    id: i64,
    key: u64,
    at: Instant,
}

thread_local! {
    static CHANGES: RefCell<HashMap<&'static str, Change>> = RefCell::new(HashMap::new());
    static FRESH: RefCell<(u64, Vec<Fresh>)> = const { RefCell::new((0, Vec::new())) };
}

/// Record the current value of a named piece of view state (for example the
/// open chat). Call it on every render; [`recent`] then reports changes.
pub fn observe(slot: &'static str, value: Option<u64>) {
    CHANGES.with_borrow_mut(|changes| match changes.get_mut(slot) {
        Some(change) if change.value == value => {}
        Some(change) => {
            change.previous = change.value;
            change.value = value;
            change.at = Instant::now();
        }
        None => {
            changes.insert(slot, Change { value, previous: None, at: Instant::now() });
        }
    });
}

/// If the value of `slot` changed within the last `millis`, the value it had
/// before. Always `None` with reduced motion, so callers render the settled state.
pub fn recent(slot: &'static str, millis: u64) -> Option<Option<u64>> {
    if reduced() {
        return None;
    }
    CHANGES.with_borrow(|changes| {
        let change = changes.get(slot)?;
        (change.at.elapsed() < Duration::from_millis(millis)).then_some(change.previous)
    })
}

/// Whether the value of `slot` changed within the last `millis` while the same
/// conversation stayed on screen. A change that came with opening another one
/// doesn't count: what surrounds the messages is then simply there.
pub fn changed_in_place(slot: &'static str, millis: u64) -> bool {
    if reduced() {
        return false;
    }
    CHANGES.with_borrow(|changes| {
        let (Some(change), Some(place)) = (changes.get(slot), changes.get("conversation")) else { return false };
        change.at.elapsed() < Duration::from_millis(millis) && in_place(place.at, change.at)
    })
}

/// Compares the two moments, not the clock, so the answer never flips from no
/// to yes while the change is still recent.
fn in_place(opened: Instant, changed: Instant) -> bool {
    changed.saturating_duration_since(opened) > Duration::from_millis(MEDIUM)
}

/// Note that the item `id` appeared just now (for example a message arrived).
pub fn mark_fresh(id: i64) {
    FRESH.with_borrow_mut(|(seq, fresh)| {
        fresh.retain(|f| f.at.elapsed() < Duration::from_secs(2));
        if fresh.iter().all(|f| f.id != id) {
            *seq += 1;
            fresh.push(Fresh { id, key: *seq, at: Instant::now() });
        }
    });
}

/// The item `old` is now known as `new` (a sent message getting its final id):
/// keep its entrance animation running instead of cutting or replaying it.
pub fn carry_fresh(old: i64, new: i64) {
    FRESH.with_borrow_mut(|(_, fresh)| {
        if let Some(entry) = fresh.iter_mut().find(|f| f.id == old) {
            entry.id = new;
        }
    });
}

/// If `id` was marked fresh within the last `millis`, a key that is stable for
/// that appearance, to build the animation's element id from.
pub fn fresh(id: i64, millis: u64) -> Option<u64> {
    if reduced() {
        return None;
    }
    FRESH.with_borrow(|(_, fresh)| {
        fresh.iter().find(|f| f.id == id && f.at.elapsed() < Duration::from_millis(millis)).map(|f| f.key)
    })
}

#[test]
fn switched_content_is_readable_at_once_and_ends_opaque() {
    assert_eq!(settled(0.), SETTLE_FROM);
    assert!(SETTLE_FROM > 0.5);
    assert_eq!(settled(1.), 1.);
}

#[test]
fn changes_that_come_with_opening_a_conversation_are_not_in_place() {
    let opened = Instant::now();
    assert!(!in_place(opened, opened));
    assert!(!in_place(opened, opened + Duration::from_millis(MEDIUM)));
    assert!(in_place(opened, opened + Duration::from_millis(MEDIUM + 1)));
    // Last changed before this conversation was opened.
    assert!(!in_place(opened + Duration::from_secs(1), opened));
}

#[test]
fn a_wait_is_silent_first_and_then_fades_all_the_way_in() {
    let delay = PATIENCE as f32 / (PATIENCE + MEDIUM) as f32;
    assert_eq!(after(0., delay), 0.);
    assert_eq!(after(delay * 0.9, delay), 0.);
    assert!((0.4..0.6).contains(&after((1. + delay) / 2., delay)));
    assert_eq!(after(1., delay), 1.);
}
