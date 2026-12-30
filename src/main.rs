//! Strata: see what fills the disk, clear what comes back by itself, and watch the machine.

// No console window beside the app.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod desktop;
mod format;
mod palette;
mod scene;
mod start;
mod widgets;

use std::borrow::Cow;

use gpui::{
    AppContext as _, Bounds, TitlebarOptions, WindowBackgroundAppearance, WindowBounds,
    WindowDecorations, WindowOptions, px, size,
};
use start::trace;

#[cfg(target_os = "macos")]
gpui::actions!(strata, [Quit]);

fn main() {
    match std::env::args().nth(1).as_deref() {
        // The system's scheduler and login start these two. Neither opens a window.
        Some("--tidy") => {
            strata_core::autopilot::tidy();
            return;
        }
        Some("--tray") => {
            if let Err(error) = strata_core::tray::run() {
                start::report(&format!("strata: no tray icon: {error}"));
                std::process::exit(1);
            }
            return;
        }
        // The Windows installer removes only background registrations owned
        // by this executable. It deliberately preserves user preferences/history.
        #[cfg(windows)]
        Some("--prepare-uninstall") => {
            if let Err(error)=strata_core::state::prepare_windows_uninstall(){
                start::report(&format!("strata: {error}"));
                std::process::exit(1);
            }
            return;
        }
        // Before uninstalling: takes the schedule, the icon and the settings away.
        Some("--forget") => {
            for error in strata_core::state::forget() {
                start::report(&format!("strata: {error}"));
            }
            return;
        }
        Some("--version") => {
            start::report(concat!("Strata ", env!("CARGO_PKG_VERSION")));
            return;
        }
        _ => {}
    }
    start::prepare();
    start::trace_warnings();
    trace("main");

    gpui_platform::application().run(|cx| {
        trace("connected to the display");
        let fonts: [&'static [u8]; 3] = [
            include_bytes!("../assets/fonts/Anybody.ttf"),
            include_bytes!("../assets/fonts/Geologica-Regular.ttf"),
            include_bytes!("../assets/fonts/Geologica-SemiBold.ttf"),
        ];
        if let Err(error) = cx
            .text_system()
            .add_fonts(fonts.into_iter().map(Cow::Borrowed).collect())
        {
            log::warn!("The app's own fonts didn't load: {error:#}");
        }

        #[cfg(target_os = "macos")]
        {
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.set_menus([gpui::Menu::new("Strata").items([gpui::MenuItem::action("Quit Strata", Quit)])]);
        }

        let bounds = Bounds::centered(None, size(px(1180.0), px(760.0)), cx);
        let opened = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                // Windows gives a window without a title bar no snapping and no shadow, and macOS no
                // buttons, so ask for one and draw over it.
                titlebar: cfg!(not(target_os = "linux")).then(|| TitlebarOptions {
                    title: Some("Strata".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                app_id: Some("strata".into()),
                window_min_size: Some(size(px(940.0), px(640.0))),
                window_background: WindowBackgroundAppearance::Opaque,
                window_decorations: Some(WindowDecorations::Client),
                ..Default::default()
            },
            |window, cx| {
                trace("window created");
                cx.new(|cx| app::Strata::new(window, cx))
            },
        );
        cx.spawn(async move |cx| {
            if let Err(error) = opened.await {
                start::could_not_open(&format!("{error:#}"));
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
    });
}
