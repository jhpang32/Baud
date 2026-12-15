#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod ui;

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::{
    App, AppContext as _, Bounds, SharedString, TaskExt as _, WindowBounds, WindowOptions, px,
    size,
};

use crate::ui::{i18n, port_catalog, workspace::BaudWorkspace};

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            i18n::init(cx);
            port_catalog::init(cx);
            Theme::change(ThemeMode::Dark, None, cx);

            // Exit the process cleanly once all application windows have closed.
            cx.on_window_closed(|cx, _window_id| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let window_bounds = WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1440.), px(860.)),
                cx,
            ));

            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some(SharedString::new_static("Baud"));

            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                titlebar: Some(titlebar),
                ..TitleBar::window_options()
            };

            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| BaudWorkspace::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}
