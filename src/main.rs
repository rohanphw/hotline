//! Hotline: a fast, native Telegram client for macOS.
//!
//! Everything runs in this one process: the UI (GPUI, GPU-rendered) and
//! Telegram's protocol library (TDLib, statically linked).

mod assets;
mod demo;
mod input;
mod store;
mod td;
mod theme;
mod ui;
mod util;

use gpui::{
    App, Bounds, Menu, MenuItem, TitlebarOptions, WindowBounds, WindowOptions, point, prelude::*,
    px, size,
};
use gpui_platform::application;

fn main() {
    let demo = std::env::args().any(|arg| arg == "--demo");

    application().with_assets(assets::Assets).run(move |cx: &mut App| {
        input::bind_keys(cx);
        ui::bind_keys(cx);
        cx.set_menus([
            Menu::new(theme::APP_NAME).items([
                MenuItem::action("Log Out", ui::LogOut),
                MenuItem::separator(),
                MenuItem::action(format!("Hide {}", theme::APP_NAME), ui::HideApp),
                MenuItem::action(format!("Quit {}", theme::APP_NAME), ui::Quit),
            ]),
            Menu::new("Edit").items([
                MenuItem::action("Cut", input::Cut),
                MenuItem::action("Copy", input::Copy),
                MenuItem::action("Paste", input::Paste),
                MenuItem::action("Select All", input::SelectAll),
            ]),
            Menu::new("Go").items([
                MenuItem::action("Search", ui::FocusSearch),
                MenuItem::action("Next Chat", ui::NextChat),
                MenuItem::action("Previous Chat", ui::PreviousChat),
            ]),
            Menu::new("Window").items([MenuItem::action("Minimize", ui::Minimize)]),
        ]);

        let bounds = Bounds::centered(None, size(px(1120.), px(760.)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.), px(480.))),
                titlebar: Some(TitlebarOptions {
                    title: Some(theme::APP_NAME.into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(13.), px(16.))),
                }),
                ..Default::default()
            },
            move |window, cx| cx.new(|cx| ui::Hotline::new(demo, window, cx)),
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
}
