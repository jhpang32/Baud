#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod core;
mod ui;

use gpui_kit::component::{Theme, ThemeMode, TitleBar};
use gpui_kit::{
    App, AppContext as _, Bounds, Global, KeyBinding, SharedString, WeakEntity, WindowBounds,
    WindowOptions, px, size,
};
#[cfg(target_os = "macos")]
use gpui_kit::{Menu, MenuItem, SystemMenuType};

use crate::core::config::{SavedLanguage, SavedTheme};
use crate::ui::{config_store, i18n, port_catalog, workspace::BaudWorkspace};

gpui_kit::actions!(baud, [NewTab, CloseTab]);

#[cfg(target_os = "macos")]
gpui_kit::actions!(baud, [Quit, CloseWindow, Hide, Minimize]);

struct MainWorkspace(WeakEntity<BaudWorkspace>);

impl Global for MainWorkspace {}

#[cfg(target_os = "macos")]
const MACOS_APP_ICON_PNG: &[u8] = include_bytes!("../assets/baud.png");

#[cfg(target_os = "macos")]
fn set_macos_app_icon() {
    use block2::RcBlock;
    use objc2::{AnyThread as _, MainThreadMarker, runtime::Bool};
    use objc2_app_kit::{NSApplication, NSCompositingOperation, NSImage};
    use objc2_foundation::{NSData, NSPoint, NSRect, NSSize};

    // Apple macOS HIG specifies the squircle occupies ~80.5% (824/1024) of the icon canvas.
    // `assets/baud.png` is full-bleed (496/512 ~= 96.9% opaque), so scale it inside a
    // transparent canvas to match native Dock icon sizing.
    const CANVAS_SIZE: f64 = 512.0;
    const HIG_SCALE: f64 = 0.825;

    if let Some(mtm) = MainThreadMarker::new() {
        let data = NSData::with_bytes(MACOS_APP_ICON_PNG);
        if let Some(source) = NSImage::initWithData(NSImage::alloc(), &data) {
            let canvas = NSSize::new(CANVAS_SIZE, CANVAS_SIZE);
            let handler = RcBlock::new(move |rect: NSRect| -> Bool {
                let draw_w = rect.size.width * HIG_SCALE;
                let draw_h = rect.size.height * HIG_SCALE;
                let dst_rect = NSRect::new(
                    NSPoint::new(
                        rect.origin.x + (rect.size.width - draw_w) * 0.5,
                        rect.origin.y + (rect.size.height - draw_h) * 0.5,
                    ),
                    NSSize::new(draw_w, draw_h),
                );
                let src_rect = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
                source.drawInRect_fromRect_operation_fraction(
                    dst_rect,
                    src_rect,
                    NSCompositingOperation::SourceOver,
                    1.0,
                );
                Bool::YES
            });

            let padded = NSImage::imageWithSize_flipped_drawingHandler(canvas, false, &handler);
            let app = NSApplication::sharedApplication(mtm);
            // SAFETY: `padded` is a valid `NSImage` and we are on the AppKit main thread.
            unsafe {
                app.setApplicationIconImage(Some(&padded));
            }
        }
    }
}

fn init_app_shortcuts(cx: &mut App) {
    cx.on_action(|_: &NewTab, cx| {
        let target = cx.active_window().or_else(|| cx.windows().first().copied());
        if let Some(window) = target {
            cx.defer(move |cx| {
                let workspace = cx
                    .try_global::<MainWorkspace>()
                    .and_then(|g| g.0.upgrade());
                if let Some(workspace) = workspace {
                    let _ = window.update(cx, |_, window, cx| {
                        workspace.update(cx, |ws, cx| {
                            ws.add_session_tab_in_active_pane(window, cx);
                        });
                    });
                }
            });
        }
    });

    cx.on_action(|_: &CloseTab, cx| {
        let target = cx.active_window().or_else(|| cx.windows().first().copied());
        if let Some(window) = target {
            cx.defer(move |cx| {
                let workspace = cx
                    .try_global::<MainWorkspace>()
                    .and_then(|g| g.0.upgrade());
                let _ = window.update(cx, |_, window, cx| {
                    if let Some(workspace) = workspace {
                        workspace.update(cx, |ws, cx| {
                            ws.close_active_tab_or_window(window, cx);
                        });
                    } else {
                        window.remove_window();
                    }
                });
            });
        }
    });

    crate::ui::terminal_view::init_keybindings(cx);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-t", NewTab, Some("!BaudTerminal")),
        KeyBinding::new("ctrl-w", CloseTab, Some("!BaudTerminal")),
    ]);
}

#[cfg(target_os = "macos")]
fn init_macos_app(cx: &mut App) {
    set_macos_app_icon();

    cx.on_action(|_: &Quit, cx| {
        cx.quit();
    });
    cx.on_action(|_: &Hide, cx| {
        cx.hide();
    });
    cx.on_action(|_: &CloseWindow, cx| {
        let target = cx.active_window().or_else(|| cx.windows().first().copied());
        if let Some(window) = target {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| {
                    window.remove_window();
                });
            });
        }
    });
    cx.on_action(|_: &Minimize, cx| {
        if let Some(window) = cx.active_window() {
            cx.defer(move |cx| {
                let _ = window.update(cx, |_, window, _| {
                    window.minimize_window();
                });
            });
        }
    });

    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-t", NewTab, None),
        KeyBinding::new("cmd-w", CloseTab, None),
        KeyBinding::new("cmd-shift-w", CloseWindow, None),
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);

    cx.set_menus(vec![
        Menu::new("Baud").items(vec![
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Hide Baud", Hide),
            MenuItem::separator(),
            MenuItem::action("Quit Baud", Quit),
        ]),
        Menu::new("Window").items(vec![
            MenuItem::action("New Tab", NewTab),
            MenuItem::separator(),
            MenuItem::action("Minimize", Minimize),
            MenuItem::action("Close Tab", CloseTab),
            MenuItem::action("Close Window", CloseWindow),
        ]),
    ]);
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            let saved_cfg = config_store::init(cx);
            let initial_lang = match saved_cfg.language {
                SavedLanguage::En => i18n::Language::En,
                SavedLanguage::Zh => i18n::Language::Zh,
            };
            let initial_theme = match saved_cfg.theme {
                SavedTheme::Dark => ThemeMode::Dark,
                SavedTheme::Light => ThemeMode::Light,
            };
            i18n::init_with(initial_lang, cx);
            port_catalog::init(cx);
            Theme::change(initial_theme, None, cx);

            init_app_shortcuts(cx);
            #[cfg(target_os = "macos")]
            init_macos_app(cx);

            // Exit the process cleanly once all application windows have closed.
            cx.on_window_closed(|cx, _window_id| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            #[cfg(target_os = "macos")]
            let (display_id, window_bounds) = if let Some(display) = cx.primary_display() {
                (
                    Some(display.id()),
                    WindowBounds::Windowed(display.visible_bounds()),
                )
            } else {
                (
                    None,
                    WindowBounds::Windowed(Bounds::centered(
                        None,
                        size(px(1440.), px(860.)),
                        cx,
                    )),
                )
            };
            #[cfg(not(target_os = "macos"))]
            let (display_id, window_bounds) = (
                None,
                WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1440.), px(860.)),
                    cx,
                )),
            );

            let mut titlebar = TitleBar::title_bar_options();
            titlebar.title = Some(SharedString::new_static("Baud"));

            let options = WindowOptions {
                display_id,
                window_bounds: Some(window_bounds),
                titlebar: Some(titlebar),
                ..TitleBar::window_options()
            };

            let open_task = gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| BaudWorkspace::new(window, cx))
            });

            cx.spawn(async move |cx| match open_task.await {
                Ok((window, workspace)) => {
                    cx.update(|cx| {
                        cx.set_global(MainWorkspace(workspace.downgrade()));

                        cx.activate(true);
                        let _ = window.update(cx, |_, window, _| {
                            window.activate_window();
                        });
                    });
                }
                Err(err) => {
                    eprintln!("Failed to open Baud window: {err:#}");
                }
            })
            .detach();
        });
}
