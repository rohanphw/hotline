//! Opt-in frame timing. Set `HOTLINE_FRAME_LOG=1` (or a threshold in
//! milliseconds, e.g. `HOTLINE_FRAME_LOG=4`) to print every frame of the main
//! window that takes longer than that to build, lay out and paint, split by
//! phase. Unset, it costs one cached check per frame.

use std::{
    sync::OnceLock,
    time::{Duration, Instant},
};

use gpui::{
    AnyElement, App, Bounds, Element, ElementId, GlobalElementId, InspectorElementId, IntoElement, LayoutId,
    Pixels, Window,
};

/// The slow-frame threshold, if logging is on.
fn threshold() -> Option<Duration> {
    static THRESHOLD: OnceLock<Option<Duration>> = OnceLock::new();
    *THRESHOLD.get_or_init(|| {
        let value = std::env::var("HOTLINE_FRAME_LOG").ok()?;
        let millis = match value.trim() {
            "" | "0" | "false" | "off" => return None,
            "1" | "true" | "on" => 8.,
            other => other.parse::<f64>().ok().filter(|m| *m > 0.)?,
        };
        Some(Duration::from_secs_f64(millis / 1000.))
    })
}

/// Call first thing in the root view's `render`.
pub fn begin() -> Option<Instant> {
    threshold().map(|_| Instant::now())
}

/// Wrap the root element so the rest of the frame is timed too.
pub fn wrap(element: impl IntoElement, started: Option<Instant>) -> AnyElement {
    match started {
        Some(started) => Probe {
            child: Some(element.into_any_element()),
            render: started.elapsed(),
            layout: Duration::ZERO,
            prepaint: Duration::ZERO,
            laid_out: None,
        }
        .into_any_element(),
        None => element.into_any_element(),
    }
}

struct Probe {
    child: Option<AnyElement>,
    render: Duration,
    layout: Duration,
    prepaint: Duration,
    laid_out: Option<Instant>,
}

impl Element for Probe {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let started = Instant::now();
        let layout_id = self.child.as_mut().unwrap().request_layout(window, cx);
        self.layout = started.elapsed();
        self.laid_out = Some(Instant::now());
        (layout_id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        // The window computes the layout between the two phases: count it as layout.
        let started = Instant::now();
        if let Some(laid_out) = self.laid_out {
            self.layout += started - laid_out;
        }
        self.child.as_mut().unwrap().prepaint(window, cx);
        self.prepaint = started.elapsed();
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        let started = Instant::now();
        self.child.as_mut().unwrap().paint(window, cx);
        let paint = started.elapsed();
        let total = self.render + self.layout + self.prepaint + paint;
        if threshold().is_some_and(|limit| total >= limit) {
            eprintln!(
                "[frame] {:.2} ms (render {:.2}, layout {:.2}, prepaint {:.2}, paint {:.2})",
                ms(total),
                ms(self.render),
                ms(self.layout),
                ms(self.prepaint),
                ms(paint)
            );
        }
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

