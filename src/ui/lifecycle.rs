//! Closing the window without quitting, the way Mac apps do.
//!
//! All state lives in the root view, so the window is never destroyed: Cmd+W,
//! the Window menu and the red close button only order it off screen. TDLib
//! stays connected, notifications and the Dock badge keep working, and a call
//! carries on. Clicking the Dock icon, Cmd+0, the Window menu or a
//! notification brings the same window back exactly as it was. Off screen,
//! macOS reports the window as occluded and GPUI stops drawing it.

use std::cell::Cell;

use gpui::{App, Window, WindowHandle, actions};

use super::Hotline;

actions!(hotline, [CloseWindow, ShowWindow]);

thread_local! {
    /// The main window, once open.
    static MAIN: Cell<Option<WindowHandle<Hotline>>> = const { Cell::new(None) };
}

/// The app was opened again (Dock icon clicked) while no window was visible.
/// Registered before launch, so the window may not exist yet.
pub fn reopen(cx: &mut App) {
    if let Some(window) = MAIN.get() {
        show(window, cx);
    }
}

/// Wire the window's close button, the Dock icon and the window actions to
/// hiding and showing `window`.
pub fn install(window: WindowHandle<Hotline>, cx: &mut App) {
    MAIN.set(Some(window));
    // The red button: hide instead of close.
    window
        .update(cx, |_, window, cx| {
            window.on_window_should_close(cx, |window, cx| {
                hide(window, cx);
                false
            });
        })
        .ok();
    cx.on_action(move |_: &CloseWindow, cx| {
        window.update(cx, |_, window, cx| hide(window, cx)).ok();
    });
    cx.on_action(move |_: &ShowWindow, cx| show(window, cx));
    // Quit must keep working while the window is hidden, when no window is
    // there to receive the menu command. With the window in front, the root
    // view handles it first.
    cx.on_action(move |_: &super::Quit, cx| {
        window.update(cx, |this, _, _| this.recorder_shutdown()).ok();
        cx.quit();
    });
}

/// Bring the window back (if hidden) and to the front.
pub fn show(window: WindowHandle<Hotline>, cx: &mut App) {
    cx.activate(true);
    window.update(cx, |_, window, _| window.activate_window()).ok();
}

fn hide(window: &mut Window, cx: &mut App) {
    // A full-screen window owns its own Space; ordering it out would leave
    // that Space empty, so hide the app instead (the Dock icon brings it back).
    if window.is_fullscreen() {
        cx.hide();
        return;
    }
    order_out(window);
}

fn order_out(window: &Window) {
    use objc2::{msg_send, runtime::AnyObject};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else { return };
    unsafe {
        let view = appkit.ns_view.cast::<AnyObject>().as_ref();
        let ns_window: *mut AnyObject = msg_send![view, window];
        if let Some(ns_window) = ns_window.as_ref() {
            let _: () = msg_send![ns_window, orderOut: std::ptr::null_mut::<AnyObject>()];
        }
    }
}

