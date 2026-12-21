//! The window's three columns as cached child views.
//!
//! All state stays in [`Hotline`]; a region is only a rendering boundary. GPUI
//! re-renders a view whenever something inside it calls `notify` on it, and a
//! hover change, a running animation or a finished image load notifies the
//! view the element was rendered in. With everything drawn by the root view,
//! moving the pointer from one chat row to the next rebuilt and re-laid-out
//! the whole window: the chat list, every visible message and the side panel.
//! Rendered inside a region, such a change only redraws that column, and the
//! other columns replay last frame's output.
//!
//! Every region observes the root, so any `cx.notify()` on [`Hotline`] (a
//! TDLib update, a click, a timer) still redraws all of them, exactly as before.

use crate::theme::px;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, IntoElement, ParentElement, Render, StyleRefinement, Styled,
    Subscription, WeakEntity, Window, div,
};

use super::{Hotline, widgets};
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Folder rail and chat list (or the settings menu).
    Sidebar,
    /// The open conversation, or a settings page.
    Main,
    /// Chat info or group management.
    Side,
}

pub struct Region {
    root: WeakEntity<Hotline>,
    kind: Kind,
    _observe: Subscription,
}

impl Render for Region {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let column = div().size_full().flex();
        let Some(root) = self.root.upgrade() else { return column };
        let kind = self.kind;
        column.child(root.update(cx, |this, cx| this.render_region(kind, window, cx)))
    }
}

/// A zero-sized child of the root. Notifying this child invalidates its
/// ancestors (including all overlays drawn directly by Hotline) without
/// firing the columns' observers of Hotline.
pub(super) struct Pulse;

impl Render for Pulse {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().absolute().size_0()
    }
}

/// The region views, created the first time each is shown.
#[derive(Default)]
pub struct Regions {
    overlays: Option<Entity<Pulse>>,
    sidebar: Option<Entity<Region>>,
    main: Option<Entity<Region>>,
    side: Option<Entity<Region>>,
}

impl Regions {
    pub(super) fn overlay_pulse(&mut self, cx: &mut Context<Hotline>) -> Entity<Pulse> {
        self.overlays.get_or_insert_with(|| cx.new(|_| Pulse)).clone()
    }

    pub(super) fn notify_overlays(&self, cx: &mut App) {
        if let Some(pulse) = &self.overlays {
            cx.notify(pulse.entity_id());
        }
    }

    /// The view for `kind`, laid out at `style` and cached between frames.
    pub fn view(&mut self, kind: Kind, style: StyleRefinement, cx: &mut Context<Hotline>) -> AnyElement {
        let slot = match kind {
            Kind::Sidebar => &mut self.sidebar,
            Kind::Main => &mut self.main,
            Kind::Side => &mut self.side,
        };
        let view = slot.get_or_insert_with(|| {
            let root = cx.entity();
            cx.new(|cx: &mut Context<Region>| Region {
                root: root.downgrade(),
                kind,
                _observe: cx.observe(&root, |_, _, cx| cx.notify()),
            })
        });
        view.clone().cached(style).into_any_element()
    }

    /// Redraw only the column of `kind` (not the root, so the other columns
    /// replay their last frame). Nothing happens before it is first shown.
    pub fn notify(&self, kind: Kind, cx: &mut App) {
        let slot = match kind {
            Kind::Sidebar => &self.sidebar,
            Kind::Main => &self.main,
            Kind::Side => &self.side,
        };
        // By id: safe even while that region is the one rendering.
        if let Some(view) = slot {
            cx.notify(view.entity_id());
        }
    }
}

/// Layout of the sidebar column: the rail, a gap, and the chat list.
pub fn sidebar_style() -> StyleRefinement {
    StyleRefinement::default().w(px(theme::RAIL_WIDTH + theme::GAP + theme::SIDEBAR_WIDTH)).h_full().flex_none()
}

/// Layout of a column that takes the remaining width.
pub fn fill_style() -> StyleRefinement {
    StyleRefinement::default().flex_1().min_w_0().h_full()
}

/// Layout of the side panel as a third column.
pub fn side_style() -> StyleRefinement {
    StyleRefinement::default().w(px(theme::INFO_WIDTH)).h_full().flex_none()
}

impl Hotline {
    /// What a region draws. Runs inside the region's own render.
    fn render_region(&mut self, kind: Kind, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        match kind {
            Kind::Sidebar => self.render_sidebar(window, cx),
            Kind::Main => {
                let main = if self.settings.open {
                    self.render_settings_page(window, cx)
                } else {
                    self.render_chat(window, cx)
                };
                widgets::panel().flex_1().min_w_0().h_full().flex().overflow_hidden().child(main).into_any_element()
            }
            Kind::Side => {
                let content = if self.manage.open.is_some() {
                    self.render_manage_panel(window, cx)
                } else if self.info.open.is_some() {
                    self.render_info_panel(window, cx)
                } else {
                    div().into_any_element()
                };
                widgets::panel()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(content)
                    .into_any_element()
            }
        }
    }
}
