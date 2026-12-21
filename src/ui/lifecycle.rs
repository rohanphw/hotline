//! Closing the window without quitting, the way Mac apps do.
//!
//! All state lives in the root view, so the window is never destroyed: Cmd+W,
//! the Window menu and the red close button only order it off screen. TDLib
//! stays connected, notifications and the Dock badge keep working, and a call
//! carries on. Clicking the Dock icon, Cmd+0, the Window menu or a
//! notification brings the same window back exactly as it was. Off screen,
//! macOS reports the window as occluded and GPUI stops drawing it.

use std::cell::Cell;

use gpui::{Action, AnyWindowHandle, App, Window, WindowHandle, actions};

use super::accounts::Accounts;

actions!(hotline, [CloseWindow, ShowWindow]);

thread_local! {
    static CLOSED: Cell<bool> = const { Cell::new(false) };
    /// The main window, once open.
    static MAIN: Cell<Option<WindowHandle<Accounts>>> = const { Cell::new(None) };
}

/// A standalone executable (including cargo run) has no bundle icon.
pub fn set_dock_icon() {
    use objc2::{AnyThread, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSImage};
    use objc2_foundation::NSData;

    let Some(main) = MainThreadMarker::new() else { return };
    let data = NSData::with_bytes(include_bytes!("../../assets/icon.png"));
    if let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) {
        // AppKit requires a non-nil image, set on the main thread.
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&icon)) };
    }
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
pub fn install(window: WindowHandle<Accounts>, cx: &mut App) {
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
        // hide acquires the root view for App Lock. A typed window update
        // would already hold that view and panic on the second borrow.
        cx.defer(move |cx| { AnyWindowHandle::from(window).update(cx, |_, window, cx| hide(window, cx)).ok(); });
    });
    cx.on_action(move |_: &ShowWindow, cx| cx.defer(move |cx| show(window, cx)));
    cx.on_action(move |_: &super::ResetZoom, cx| {
        if CLOSED.get() {
            cx.defer(move |cx| show(window, cx));
        }
    });
    // With no key window AppKit routes menu commands to the application.
    // Dispatch directly into the restored window so activation needn't finish first.
    fn route<A: Action>(window: WindowHandle<Accounts>, cx: &mut App) {
        cx.on_action(move |action: &A, cx| {
            if cx.active_window().is_none() {
                show(window, cx);
                window.update(cx, |view, window, cx| {
                    if !view.session_locked(cx) { window.dispatch_action(action.boxed_clone(), cx); }
                }).ok();
            }
        });
    }
    route::<super::OpenSettings>(window, cx);
    route::<super::CheckForUpdates>(window, cx);
    route::<super::LogOut>(window, cx);
    route::<super::NewChat>(window, cx);
    route::<super::ChatInfo>(window, cx);
    route::<super::FocusSearch>(window, cx);
    route::<super::FocusChats>(window, cx);
    route::<super::FocusComposer>(window, cx);
    route::<super::ChatMenu>(window, cx);
    route::<super::NextChat>(window, cx);
    route::<super::PreviousChat>(window, cx);
    route::<super::NextFolder>(window, cx);
    route::<super::PreviousFolder>(window, cx);
    cx.on_action(move |_: &super::HideApp, cx| {
        cx.defer(move |cx| {
            window.update(cx, |view, _, cx| view.lock_on_hide(cx)).ok();
            cx.hide();
        });
    });
    // Quit must keep working while the window is hidden, when no window is
    // there to receive the menu command. With the window in front, the root
    // view handles it first.
    cx.on_action(move |_: &super::Quit, cx| {
        cx.quit();
    });
}

/// Bring the window back (if hidden) and to the front.
pub fn show(window: WindowHandle<Accounts>, cx: &mut App) {
    CLOSED.set(false);
    cx.activate(true);
    window.update(cx, |_, window, _| window.activate_window()).ok();
}

pub(super) fn incoming_call(cx: &mut App) {
    if CLOSED.get() {
        cx.defer(reopen);
    }
}

fn hide(window: &mut Window, cx: &mut App) {
    if let Some(Some(view)) = window.root::<Accounts>() {
        view.update(cx, |view, cx| view.lock_on_hide(cx));
    }
    CLOSED.set(true);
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
