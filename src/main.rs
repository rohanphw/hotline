//! Hotline: a fast, native Telegram client for macOS.
//!
//! Everything runs in this one process: the UI (GPUI, GPU-rendered) and
//! Telegram's protocol library (TDLib, statically linked).

mod assets;
mod calls;
mod demo;
mod demo_ext;
mod input;
mod launch_services;
mod local_auth;
mod location;
mod media;
mod prefs;
mod store;
mod td;
mod theme;
mod ui;
mod update;
mod util;

use gpui::{
    App, Bounds, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;

/// Prints warnings and errors from the UI framework to stderr, so problems
/// such as denied notification permission are visible in Console.
struct StderrLogger;

impl log::Log for StderrLogger {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record) {
        let interesting = record.level() <= log::Level::Warn || record.target().contains("notification");
        if self.enabled(record.metadata()) && interesting {
            eprintln!("[{}] {}: {}", record.level(), record.target(), record.args());
        }
    }

    fn flush(&self) {}
}

fn main() {
    let demo = std::env::args().any(|arg| arg == "--demo");
    if log::set_logger(&StderrLogger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    // Before Cocoa starts, so Launch Services has this bundle's current icon
    // record before any notification is posted.
    launch_services::register_running_app();

    let app = application().with_assets(assets::Assets);
    // Clicking the Dock icon while the window is closed brings it back.
    app.on_reopen(ui::lifecycle::reopen);
    // tg:// and t.me links from macOS wait here until the window exists.
    app.on_open_urls(ui::links::receive);
    app.run(move |cx: &mut App| {
        if !cx.app_path().is_ok_and(|path| path.extension().is_some_and(|ext| ext == "app")) {
            ui::lifecycle::set_dock_icon();
        }
        input::bind_keys(cx);
        ui::bind_keys(cx);
        // Every way of quitting (menu, Dock, logout, update) ends here.
        cx.on_app_quit(|_| async { td::shutdown() }).detach();
        cx.set_menus([
            Menu::new(theme::APP_NAME).items([
                MenuItem::action("Settings…", ui::OpenSettings),
                MenuItem::action("Check for Updates…", ui::CheckForUpdates),
                MenuItem::separator(),
                MenuItem::action("Lock Hotline", ui::LockApp),
                MenuItem::action("Log Out", ui::LogOut),
                MenuItem::separator(),
                MenuItem::action(format!("Hide {}", theme::APP_NAME), ui::HideApp),
                MenuItem::action(format!("Quit {}", theme::APP_NAME), ui::Quit),
            ]),
            Menu::new("Edit").items([
                MenuItem::action("Undo", input::Undo),
                MenuItem::action("Redo", input::Redo),
                MenuItem::separator(),
                MenuItem::action("Cut", input::Cut),
                MenuItem::action("Copy", input::Copy),
                MenuItem::action("Paste", input::Paste),
                MenuItem::action("Select All", input::SelectAll),
            ]),
            Menu::new("View").items([
                MenuItem::action("Zoom In", ui::ZoomIn),
                MenuItem::action("Zoom Out", ui::ZoomOut),
                MenuItem::action("Actual Size", ui::ResetZoom),
            ]),
            Menu::new("Go").items([
                MenuItem::action("New Chat…", ui::NewChat),
                MenuItem::action("Chat Info", ui::ChatInfo),
                MenuItem::separator(),
                MenuItem::action("Search", ui::FocusSearch),
                MenuItem::action("Find Messages", ui::FindMessages),
                MenuItem::action("Focus Chat List", ui::FocusChats),
                MenuItem::action("Focus Composer", ui::FocusComposer),
                MenuItem::action("Chat Menu", ui::ChatMenu),
                MenuItem::action("Next Folder", ui::NextFolder),
                MenuItem::action("Previous Folder", ui::PreviousFolder),
                MenuItem::action("Next Chat", ui::NextChat),
                MenuItem::action("Previous Chat", ui::PreviousChat),
            ]),
            Menu::new("Window").items([
                MenuItem::action("Minimize", ui::Minimize),
                MenuItem::action("Close Window", ui::lifecycle::CloseWindow),
                MenuItem::separator(),
                MenuItem::action(theme::APP_NAME, ui::lifecycle::ShowWindow),
            ]),
        ]);

        let bounds = Bounds::centered(None, size(px(1120.), px(760.)), cx);
        let window = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(theme::APP_NAME.into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(13.), px(16.))),
                }),
                // The window is moved by its own drag strips. Owning the
                // titlebar stops AppKit from holding back every click near the
                // top edge while it waits to see if it becomes a double-click.
                app_owns_titlebar_drag: true,
                // Hovering the window while another app is in front still
                // redraws at the display's rate rather than 30 frames a second.
                // Frames are only drawn when something changes, and animations
                // are already off in the background (see `motion`).
                inactive_frame_interval: None,
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| ui::accounts::Accounts::open(demo, window, cx)),
        );
        cx.spawn(async move |cx| {
            let window = window.await?;
            cx.update(|cx| {
                // Closing the window only hides it; the Dock icon brings it back.
                ui::lifecycle::install(window, cx);
                // Clicking a notification opens that chat.
                cx.on_system_notification_response(move |response, cx| {
                    // A typed reply only lands here if it beat quick reply's
                    // install at launch; it is reported, and the chat opens.
                    ui::quick_reply::missed(&response.tag, response.action_id.as_deref());
                    ui::lifecycle::show(window, cx);
                    window
                        .update(cx, |view, window, cx| view.open_notification(&response.tag, window, cx))
                        .ok();
                });
                // Replies typed into banners. Must follow the line above, which
                // installs GPUI's delegate that quick reply forwards to.
                ui::quick_reply::install(cx, move |reply, cx| {
                    if window.update(cx, |view, _, cx| view.quick_reply(reply.clone(), cx)).is_err() {
                        ui::quick_reply::refuse(&reply);
                    }
                });
                ui::links::deliver_to(window, cx);
                anyhow::Ok(())
            })
        })
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
