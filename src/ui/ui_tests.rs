//! Headless GPUI UI integration tests exercising real `BaudWorkspace` and `SessionPanel`
//! windows, mock serial loopback I/O, search/offset-jump flows, close-guard modals,
//! quick commands/triggers, and split-pane layout persistence — runnable locally and in CI
//! with zero physical UART hardware or display server.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use gpui_kit::base::Root;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, Focusable as _, KeyDownEvent, Keystroke, Pixels,
    PlatformInput, Render, Size, TestAppContext, Window, WindowHandle, px, size,
};

use crate::core::config::{
    AppConfig, SavedSplitAxis, SavedTabState, SavedViewMode, SavedWorkspaceNode,
};
use crate::core::serial::PortDescriptor;
use crate::core::serial::mock_serial::MockSerialHandle;
use crate::core::session::SessionStatus;
use crate::ui::broadcast::{self, BroadcastMode};
use crate::ui::fonts;
use crate::ui::help_prefs_modal::HelpPrefsTab;
use crate::ui::i18n::{self, Language};
use crate::ui::session_panel::{SessionPanel, SessionPreset, SessionViewMode};
use crate::ui::workspace::BaudWorkspace;
use crate::ui::{config_store, port_catalog};

static UI_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

fn temp_test_dir(tag: &str) -> PathBuf {
    let seq = UI_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir()
        .join("baud_ui_tests")
        .join(format!("{tag}_{}_{seq}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn init_headless_env(
    cx: &mut TestAppContext,
    test_dir: &std::path::Path,
    mut cfg: AppConfig,
    ports: Vec<PortDescriptor>,
) {
    let log_dir = test_dir.join("logs");
    let _ = std::fs::create_dir_all(&log_dir);
    cfg.log_dir = Some(log_dir.to_string_lossy().into_owned());
    let cfg_path = test_dir.join("config.toml");

    cx.executor().allow_parking();
    cx.update(|cx| {
        gpui_kit::init(cx);
        crate::ui::terminal_view::init_keybindings(cx);
        crate::ui::help_prefs_modal::init_keybindings(cx);
        broadcast::reset_for_test(cx);
        config_store::init_for_test(cfg_path, cfg, cx);
        i18n::init_with(Language::En, cx);
        port_catalog::init_for_test(ports, cx);
        Theme::change(ThemeMode::Dark, None, cx);
        fonts::reset_for_test(cx);
    });
}

fn open_test_window<V: Render>(
    cx: &mut TestAppContext,
    bounds: Size<Pixels>,
    build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
) -> (WindowHandle<Root>, Entity<V>) {
    let mut content = None;
    let window = cx.open_window(bounds, |window, cx: &mut Context<Root>| {
        let view = build(window, cx);
        content = Some(view.clone());
        Root::new(view, window, cx)
    });
    (window, content.expect("window builder produced view"))
}

fn poll_until(
    cx: &mut TestAppContext,
    window: WindowHandle<Root>,
    timeout: Duration,
    mut condition: impl FnMut(&mut Window, &mut App) -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        cx.executor().advance_clock(Duration::from_millis(25));
        cx.run_until_parked();
        let ok = cx
            .update_window(window.into(), |_, window, cx| {
                window.render_frame(cx);
                condition(window, cx)
            })
            .expect("test window remained open");
        if ok {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[gpui_kit::test]
fn ui_workspace_multi_tab_exclusive_ports_and_split_layout_restore(cx: &mut TestAppContext) {
    let dir = temp_test_dir("multi_tab");
    let p1 = format!("MOCK_UI_TAB1_{}", std::process::id());
    let p2 = format!("MOCK_UI_TAB2_{}", std::process::id());
    let _mock1 = MockSerialHandle::register(&p1);
    let _mock2 = MockSerialHandle::register(&p2);

    let ports = vec![
        PortDescriptor::from_physical(p1.clone(), Some(String::from("USB-Enhanced-SERIAL-A"))),
        PortDescriptor::from_physical(p2.clone(), Some(String::from("USB-Enhanced-SERIAL-B"))),
    ];
    init_headless_env(cx, &dir, AppConfig::default(), ports.clone());

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });

    cx.run_until_parked();

    // Connect Tab 1 on MOCK_UI_TAB1, then add Tab 2 and verify it auto-picks the free port MOCK_UI_TAB2.
    let (tab1, tab2) = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let panels = workspace.read(cx).session_panels(cx);
            assert_eq!(panels.len(), 1);
            let t1 = panels[0].clone();
            t1.update(cx, |panel, cx| panel.toggle_connection(window, cx));
            workspace.update(cx, |ws, cx| {
                ws.add_session_tab_in_active_pane(window, cx);
            });
            window.render_frame(cx);
            let panels = workspace.read(cx).session_panels(cx);
            assert_eq!(panels.len(), 2);
            (t1, panels[1].clone())
        })
        .expect("workspace update");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            matches!(tab1.read(cx).session.status(), SessionStatus::Connected)
        }),
        "Tab 1 should reach Connected via mock serial port"
    );

    cx.update_window(window.into(), |_, window, cx| {
        let port2 = tab2
            .read(cx)
            .selected_port_descriptor(cx)
            .map(|d| d.port_name.to_string());
        assert_eq!(
            port2.as_deref(),
            Some(p2.as_str()),
            "New tab must skip leased port 1 and pick free port 2"
        );

        // Set a custom tab note on Tab 1 and verify formatted display label.
        tab1.update(cx, |panel, cx| {
            panel.begin_tab_note_edit(window, cx);
            panel.tab_note_input().update(cx, |input, cx| {
                input.set_value("BIOS", window, cx);
            });
            panel.commit_tab_note_edit(false, window, cx);
        });
        assert!(tab1.read(cx).display_tab_label(cx).contains("BIOS"));

        // Verify log auto-split defaults to Off (0), persists to config_store, and live-syncs to all tabs.
        assert_eq!(tab1.read(cx).log_rotate_mb, 0);
        assert_eq!(tab2.read(cx).log_rotate_mb, 0);
        workspace.update(cx, |ws, cx| {
            ws.set_global_log_rotate_mb(50, cx);
        });
        assert_eq!(config_store::read(cx).log_rotate_mb, 50);
        window.render_frame(cx);
        assert_eq!(tab1.read(cx).log_rotate_mb, 50);
        assert_eq!(tab1.read(cx).session.log_rotate_mb(), 50);
        assert_eq!(tab2.read(cx).log_rotate_mb, 50);
        assert_eq!(tab2.read(cx).session.log_rotate_mb(), 50);

        // Disconnect Tab 1 cleanly before testing layout restore.
        tab1.update(cx, |panel, cx| panel.force_disconnect(cx));
    })
    .expect("tab note and disconnect");

    // Persist a 2-pane horizontal split layout and verify a fresh BaudWorkspace restores it faithfully.
    let saved_layout = SavedWorkspaceNode::Split {
        axis: SavedSplitAxis::Horizontal,
        sizes: vec![640, 640],
        children: vec![
            SavedWorkspaceNode::Tabs {
                active_ix: 0,
                tabs: vec![SavedTabState {
                    port_name: Some(p1.clone()),
                    view_mode: SavedViewMode::Log,
                    tx_bar_open: true,
                    quick_commands_open: false,
                }],
            },
            SavedWorkspaceNode::Tabs {
                active_ix: 0,
                tabs: vec![SavedTabState {
                    port_name: Some(p2.clone()),
                    view_mode: SavedViewMode::Hex,
                    tx_bar_open: false,
                    quick_commands_open: false,
                }],
            },
        ],
    };
    let cfg2 = AppConfig {
        workspace: Some(saved_layout),
        ..Default::default()
    };
    init_headless_env(cx, &dir, cfg2, ports);

    let (window2, workspace2) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });

    cx.run_until_parked();
    cx.update_window(window2.into(), |_, window, cx| {
        window.render_frame(cx);
        let ws = workspace2.read(cx);
        assert!(ws.has_split_panes(), "restored workspace must be split");
        let restored = ws.session_panels(cx);
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0].read(cx).view_mode, SessionViewMode::Log);
        assert!(restored[0].read(cx).tx_bar_open);
        assert_eq!(restored[1].read(cx).view_mode, SessionViewMode::Hex);
        assert!(!restored[1].read(cx).tx_bar_open);
    })
    .expect("verify restored split layout");

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_active_capture_close_guard_cancel_and_confirm(cx: &mut TestAppContext) {
    let dir = temp_test_dir("close_guard");
    let p1 = format!("MOCK_UI_GUARD1_{}", std::process::id());
    let p2 = format!("MOCK_UI_GUARD2_{}", std::process::id());
    let _mock1 = MockSerialHandle::register(&p1);
    let _mock2 = MockSerialHandle::register(&p2);

    let ports = vec![
        PortDescriptor::from_physical(p1.clone(), None),
        PortDescriptor::from_physical(p2.clone(), None),
    ];
    init_headless_env(cx, &dir, AppConfig::default(), ports);

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });

    // Open a 2nd tab, connect Tab 1, and wait until Tab 1 is LIVE.
    let tab1 = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            workspace.update(cx, |ws, cx| {
                ws.add_session_tab_in_active_pane(window, cx);
            });
            let t1 = workspace.read(cx).session_panels(cx)[0].clone();
            t1.update(cx, |panel, cx| panel.toggle_connection(window, cx));
            t1
        })
        .expect("setup tabs");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            matches!(tab1.read(cx).session.status(), SessionStatus::Connected)
        }),
        "Tab 1 should be connected before testing close guard"
    );

    // 1. Trigger closing active connected Tab 1 -> confirmation modal must appear; tab stays open.
    cx.update_window(window.into(), |_, window, cx| {
        let panel_id = {
            let panels = workspace.read(cx).session_panels(cx);
            assert_eq!(panels.len(), 2);
            panels[0].entity_id()
        };
        // Request closing Tab 1 directly through the same workspace close guard path as tab X / Ctrl+W.
        workspace.update(cx, |ws, cx| {
            let pid = ws
                .session_panels(cx)
                .into_iter()
                .find(|p| p.entity_id() == panel_id)
                .expect("tab1 present");
            assert!(pid.read(cx).is_capture_active());
            ws.request_close_window(false, window, cx);
        });
        window.render_frame(cx);
        assert!(
            workspace.read(cx).has_pending_close(),
            "Closing with active capture must open close-guard modal"
        );

        // 2. Click the real "Keep Open" button -> modal closes and Tab 1 remains connected!
        window.click("close-guard-keep-btn", cx);
        window.render_frame(cx);
        assert!(
            !workspace.read(cx).has_pending_close(),
            "Clicking Keep Open must dismiss modal"
        );
        assert!(
            tab1.read(cx).is_capture_active(),
            "Cancelled close must keep serial capture active"
        );
    })
    .expect("close guard cancel");

    // 3. Re-trigger close guard and click "Disconnect & Close" -> disconnects cleanly and releases port lease!
    cx.update_window(window.into(), |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.request_close_window(false, window, cx);
        });
        window.render_frame(cx);
        assert!(workspace.read(cx).has_pending_close());
        window.click("close-guard-confirm-btn", cx);
        window.render_frame(cx);
        assert!(
            !tab1.read(cx).is_capture_active(),
            "Confirming close guard must disconnect active capture"
        );
        assert!(
            !port_catalog::is_port_in_use(&p1, cx),
            "Disconnecting via close guard must release PortLease"
        );
    })
    .expect("close guard confirm");

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_live_mock_serial_log_search_markers_tx_and_hex_offset_jump(cx: &mut TestAppContext) {
    let dir = temp_test_dir("live_session");
    let port_name = format!("MOCK_UI_LIVE_{}", std::process::id());
    let peer = MockSerialHandle::register(&port_name);

    let ports = vec![PortDescriptor::from_physical(port_name.clone(), None)];
    init_headless_env(cx, &dir, AppConfig::default(), ports);

    let (window, panel) =
        open_test_window(cx, size(px(1200.), px(760.)), |window, cx| {
            let split_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            cx.new(|cx| SessionPanel::new(SessionPreset::DEFAULT, split_flag, window, cx))
        });

    // Connect to the mock port.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        panel.update(cx, |p, cx| p.toggle_connection(window, cx));
    })
    .expect("connect panel");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            matches!(panel.read(cx).session.status(), SessionStatus::Connected)
        }),
        "SessionPanel should connect to mock port"
    );

    // Push mixed ASCII + binary data from the virtual serial peer.
    peer.push_rx(b"[BOOT] Init ok\r\n[ERR] Sensor fail\r\n\xAA\x55\x01\x02\xAA\x99\x55\r\n");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            panel.read(cx).session.log_store().len() >= 3
        }),
        "SessionPanel should ingest all 3 lines into LogStore"
    );

    // 1. Log View: open search bar (verifying deferred focus), type "Sensor" via real keyboard input,
    //    and insert a timeline marker.
    cx.update_window(window.into(), |_, window, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_search_bar(window, cx);
            p.insert_quick_marker(Some("fault_point"), window, cx);
        });
        window.render_frame(cx);
    })
    .expect("open log search and insert marker");
    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        panel
            .read(cx)
            .search_input
            .focus_handle(cx)
            .focus(window, cx);
        window.input("Sensor", cx);
    })
    .expect("type log search query");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            let p = panel.read(cx);
            !p.search.searching
                && p.search.matches == vec![1]
                && p.session.log_store().visible_marker_count() == 1
        }),
        "Off-thread Log search should match line 1 and marker count should be 1"
    );

    // 2. TX Bar: send ASCII payload then HEX payload, verifying exact wire bytes on the mock peer.
    cx.update_window(window.into(), |_, window, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_tx_bar(window, cx);
            p.tx_input.update(cx, |input, cx| {
                input.set_value("status", window, cx);
            });
            p.send_tx_input(window, cx);
        });
    })
    .expect("send ASCII tx");

    let ascii_tx = peer.wait_for_tx_contains(b"status\r\n", Duration::from_secs(2));
    assert!(
        memchr::memmem::find(&ascii_tx, b"status\r\n").is_some(),
        "ASCII TX must reach mock wire with CRLF"
    );

    let _ = peer.take_tx();
    cx.update_window(window.into(), |_, window, cx| {
        panel.update(cx, |p, cx| {
            p.toggle_tx_hex_mode(window, cx);
            p.tx_input.update(cx, |input, cx| {
                input.set_value("DE AD BE EF", window, cx);
            });
            p.send_tx_input(window, cx);
        });
    })
    .expect("send HEX tx");

    let hex_tx = peer.wait_for_tx_contains(&[0xDE, 0xAD, 0xBE, 0xEF], Duration::from_secs(2));
    assert_eq!(hex_tx, vec![0xDE, 0xAD, 0xBE, 0xEF]);

    // 3. HEX View: type wildcard byte pattern `AA ?? 55` via real keyboard input + offset jump `0x10`.
    cx.update_window(window.into(), |_, window, cx| {
        panel.update(cx, |p, cx| {
            p.set_view_mode(SessionViewMode::Hex, window, cx);
        });
        window.render_frame(cx);
        panel
            .read(cx)
            .hex_search_input
            .focus_handle(cx)
            .focus(window, cx);
        window.input("AA ?? 55", cx);
        panel.update(cx, |p, cx| {
            p.hex_offset_input.update(cx, |input, cx| {
                input.set_value("0x10", window, cx);
            });
            p.submit_hex_offset_jump(window, cx);
        });
        window.render_frame(cx);
    })
    .expect("hex search and offset jump");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            let p = panel.read(cx);
            !p.hex_search.searching && p.hex_search.matches.len() == 1
        }),
        "HEX wildcard search 'AA ?? 55' should find the 1 matching sequence in pure wire RX"
    );

    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(panel.read(cx).hex_search.jump_offset, Some(0x10));

        // 4. Terminal View: verify live terminal buffer rendered RX output cleanly and switch themes/languages.
        panel.update(cx, |p, cx| {
            p.set_view_mode(SessionViewMode::Terminal, window, cx);
        });
        let row0 = panel
            .read(cx)
            .session
            .terminal()
            .row_display_text(0)
            .unwrap_or_default();
        assert!(row0.contains("[BOOT] Init ok"));

        // Verify Quick Commands drawer inherits HEX validation, rejects non-HEX in HEX mode,
        // then saves cleanly after toggling to ASCII, plus Zh/Light rendering passes cleanly.
        panel.update(cx, |p, cx| {
            p.toggle_quick_commands_drawer(window, cx);
            p.begin_add_quick_command(window, cx);
            p.qc_name_input.update(cx, |i, cx| i.set_value("Ver", window, cx));
            p.qc_payload_input
                .update(cx, |i, cx| i.set_value("uname -a", window, cx));
            // Inherited tx_hex_mode == true -> rejects non-HEX payload cleanly.
            p.commit_quick_command_edit(window, cx);
            assert!(p.qc_editor_error.is_some());
            // Toggle editor to ASCII -> saves cleanly to config_store.
            p.toggle_qc_editor_hex(window, cx);
            p.commit_quick_command_edit(window, cx);
        });
        assert_eq!(panel.read(cx).quick_commands.len(), 1);
        assert_eq!(config_store::read(cx).quick_commands.len(), 1);

        i18n::toggle(cx);
        Theme::change(ThemeMode::Light, Some(window), cx);
        window.render_frame(cx);

        panel.update(cx, |p, cx| p.force_disconnect(cx));
    })
    .expect("terminal, quick commands, and theme/i18n render");
    cx.run_until_parked();

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_help_prefs_modal_tab_and_escape_shortcuts(cx: &mut TestAppContext) {
    let dir = temp_test_dir("help_prefs_modal");
    init_headless_env(cx, &dir, AppConfig::default(), Vec::new());

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });

    cx.run_until_parked();

    // Open Preferences tab and render frame so focus + capture_key_down listeners mount.
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        workspace.update(cx, |ws, cx| {
            ws.toggle_help_prefs_modal(HelpPrefsTab::Preferences, window, cx);
        });
    })
    .expect("open help prefs modal");
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            workspace.read(cx).help_prefs_tab(),
            Some(HelpPrefsTab::Preferences)
        );

        // Press Tab -> switches to Cheatsheet tab despite global gpui_component Tab keybinding.
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("tab").expect("parse tab"),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            workspace.read(cx).help_prefs_tab(),
            Some(HelpPrefsTab::Cheatsheet)
        );

        // Press Tab again -> switches back to Preferences tab.
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("tab").expect("parse tab"),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            workspace.read(cx).help_prefs_tab(),
            Some(HelpPrefsTab::Preferences)
        );

        // Press Escape -> closes the modal despite global gpui_component Escape keybinding.
        window.dispatch_event(
            PlatformInput::KeyDown(KeyDownEvent {
                keystroke: Keystroke::parse("escape").expect("parse escape"),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(workspace.read(cx).help_prefs_tab(), None);
    })
    .expect("verify Tab and Escape inside help/prefs modal");

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_broadcast_tx_all_selected_terminal_and_quick_cmd(cx: &mut TestAppContext) {
    use crate::core::config::{QuickCommand, SavedLineEnding};
    use crate::core::serial::HexChecksum;

    let dir = temp_test_dir("broadcast_tx");
    let pid = std::process::id();
    let p1 = format!("MOCK_BCAST_1_{pid}");
    let p2 = format!("MOCK_BCAST_2_{pid}");
    let p3 = format!("MOCK_BCAST_3_{pid}");
    let mock1 = MockSerialHandle::register(&p1);
    let mock2 = MockSerialHandle::register(&p2);
    let mock3 = MockSerialHandle::register(&p3);

    let ports = vec![
        PortDescriptor::from_physical(p1.clone(), Some(String::from("Board-A"))),
        PortDescriptor::from_physical(p2.clone(), Some(String::from("Board-B"))),
        PortDescriptor::from_physical(p3.clone(), Some(String::from("Board-C"))),
    ];
    let mut cfg = AppConfig::default();
    cfg.upsert_quick_command(QuickCommand {
        id: String::from("qc_reboot"),
        name: String::from("Reboot"),
        payload: String::from("reboot"),
        hex_mode: false,
        hex_checksum: HexChecksum::None,
        line_ending: SavedLineEnding::Lf,
    });
    init_headless_env(cx, &dir, cfg, ports);

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    // Create 3 tabs and connect each to its own mock serial port.
    let (tab1, tab2, tab3) = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let t1 = workspace.read(cx).session_panels(cx)[0].clone();
            t1.update(cx, |p, cx| p.toggle_connection(window, cx));

            workspace.update(cx, |ws, cx| ws.add_session_tab_in_active_pane(window, cx));
            let t2 = workspace.read(cx).session_panels(cx)[1].clone();
            t2.update(cx, |p, cx| p.toggle_connection(window, cx));

            workspace.update(cx, |ws, cx| ws.add_session_tab_in_active_pane(window, cx));
            let t3 = workspace.read(cx).session_panels(cx)[2].clone();
            t3.update(cx, |p, cx| p.toggle_connection(window, cx));
            (t1, t2, t3)
        })
        .expect("spawn and connect 3 tabs");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            matches!(tab1.read(cx).session.status(), SessionStatus::Connected)
                && matches!(tab2.read(cx).session.status(), SessionStatus::Connected)
                && matches!(tab3.read(cx).session.status(), SessionStatus::Connected)
        }),
        "all 3 tabs must reach Connected"
    );

    // 1. Default Broadcast mode is Off -> TX goes strictly to Tab 1.
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(broadcast::mode(cx), BroadcastMode::Off);
        tab1.update(cx, |p, cx| {
            p.toggle_tx_bar(window, cx);
            p.tx_input
                .update(cx, |inp, cx| inp.set_value("solo", window, cx));
            p.send_tx_input(window, cx);
        });
    })
    .expect("solo tx");

    let rx1 = mock1.wait_for_tx_contains(b"solo\r\n", Duration::from_secs(2));
    assert!(rx1.ends_with(b"solo\r\n"));
    std::thread::sleep(Duration::from_millis(60));
    assert!(
        mock2.take_tx().is_empty(),
        "Off mode must not broadcast to tab 2"
    );
    assert!(
        mock3.take_tx().is_empty(),
        "Off mode must not broadcast to tab 3"
    );

    // 2. Toggle Broadcast ON -> AllConnected (3 targets), send ASCII & HEX+CRC16 Modbus to all 3!
    let tab2_uid = cx
        .update_window(window.into(), |_, window, cx| {
            workspace.update(cx, |ws, cx| ws.toggle_broadcast(cx));
            assert_eq!(broadcast::mode(cx), BroadcastMode::AllConnected);
            assert_eq!(broadcast::ready_target_count(cx), 3);
            window.render_frame(cx);

            tab1.update(cx, |p, cx| {
                p.tx_input
                    .update(cx, |inp, cx| inp.set_value("uname -a", window, cx));
                p.send_tx_input(window, cx);
            });
            tab2.read(cx).panel_uid
        })
        .expect("broadcast ascii");

    assert!(!mock1.wait_for_tx_contains(b"uname -a\r\n", Duration::from_secs(2)).is_empty());
    assert!(!mock2.wait_for_tx_contains(b"uname -a\r\n", Duration::from_secs(2)).is_empty());
    assert!(!mock3.wait_for_tx_contains(b"uname -a\r\n", Duration::from_secs(2)).is_empty());
    let _ = mock1.take_tx();
    let _ = mock2.take_tx();
    let _ = mock3.take_tx();

    // HEX + CRC-16 Modbus (`01 03 00 00 00 02` -> appends `C4 0B`).
    cx.update_window(window.into(), |_, window, cx| {
        tab1.update(cx, |p, cx| {
            p.toggle_tx_hex_mode(window, cx);
            p.set_tx_hex_checksum(HexChecksum::Crc16Modbus, window, cx);
            p.tx_input
                .update(cx, |inp, cx| inp.set_value("01 03 00 00 00 02", window, cx));
            p.send_tx_input(window, cx);
        });
    })
    .expect("broadcast hex crc16");

    let expected_modbus = [0x01u8, 0x03, 0x00, 0x00, 0x00, 0x02, 0xC4, 0x0B];
    assert!(
        !mock1
            .wait_for_tx_contains(&expected_modbus, Duration::from_secs(2))
            .is_empty()
    );
    assert!(
        !mock2
            .wait_for_tx_contains(&expected_modbus, Duration::from_secs(2))
            .is_empty()
    );
    assert!(
        !mock3
            .wait_for_tx_contains(&expected_modbus, Duration::from_secs(2))
            .is_empty()
    );
    let _ = mock1.take_tx();
    let _ = mock2.take_tx();
    let _ = mock3.take_tx();

    // 3. Uncheck Tab 2 -> switches cleanly to Selected {tab1, tab3}, test Quick Command & Terminal!
    cx.update_window(window.into(), |_, window, cx| {
        broadcast::toggle_panel_selected(tab2_uid, cx);
        assert_eq!(broadcast::mode(cx), BroadcastMode::Selected);
        assert_eq!(broadcast::ready_target_count(cx), 2);

        tab1.update(cx, |p, cx| {
            p.trigger_quick_command("qc_reboot", window, cx);
        });
    })
    .expect("selected quick cmd broadcast");

    assert!(!mock1.wait_for_tx_contains(b"reboot\n", Duration::from_secs(2)).is_empty());
    assert!(!mock3.wait_for_tx_contains(b"reboot\n", Duration::from_secs(2)).is_empty());
    std::thread::sleep(Duration::from_millis(60));
    assert!(
        mock2.take_tx().is_empty(),
        "Excluded Tab 2 must not receive Quick Command"
    );
    let _ = mock1.take_tx();
    let _ = mock3.take_tx();

    // Switch Tab 1 to Terminal mode, render broadcast banner, and type `'Z'` via IME/text input -> reaches Tab 1 & Tab 3 only!
    cx.update_window(window.into(), |_, window, cx| {
        use gpui_kit::EntityInputHandler as _;

        tab1.update(cx, |p, cx| {
            p.set_view_mode(SessionViewMode::Terminal, window, cx);
        });
        window.render_frame(cx);
        tab1.update(cx, |p, cx| {
            p.replace_text_in_range(None, "Z", window, cx);
            p.on_terminal_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke {
                        key: String::from("enter"),
                        key_char: None,
                        ..Default::default()
                    },
                    is_held: false,
                    prefer_character_input: false,
                },
                window,
                cx,
            );
        });
    })
    .expect("terminal broadcast keystroke");

    assert!(!mock1.wait_for_tx_contains(b"Z\r", Duration::from_secs(2)).is_empty());
    assert!(!mock3.wait_for_tx_contains(b"Z\r", Duration::from_secs(2)).is_empty());
    std::thread::sleep(Duration::from_millis(60));
    assert!(
        mock2.take_tx().is_empty(),
        "Excluded Tab 2 must not receive Terminal keystroke"
    );

    // 4. Clean disconnect & toggle Broadcast OFF.
    cx.update_window(window.into(), |_, _, cx| {
        workspace.update(cx, |ws, cx| ws.toggle_broadcast(cx));
        assert_eq!(broadcast::mode(cx), BroadcastMode::Off);
        tab1.update(cx, |p, cx| p.force_disconnect(cx));
        tab2.update(cx, |p, cx| p.force_disconnect(cx));
        tab3.update(cx, |p, cx| p.force_disconnect(cx));
    })
    .expect("cleanup broadcast test");

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_preferences_font_overrides_persist_and_survive_theme_switch(cx: &mut TestAppContext) {
    use gpui_kit::component::ActiveTheme as _;

    let dir = temp_test_dir("prefs_fonts");
    init_headless_env(cx, &dir, AppConfig::default(), Vec::new());

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        let default_ui = cx.theme().font_family.clone();
        let default_mono = cx.theme().mono_font_family.clone();
        assert_eq!(fonts::terminal_font_family(cx), default_mono);

        // Open Preferences modal -> font selectors initialize lazily and render cleanly.
        workspace.update(cx, |ws, cx| {
            ws.toggle_help_prefs_modal(HelpPrefsTab::Preferences, window, cx);
        });
        window.render_frame(cx);
        assert!(workspace.read(cx).font_selectors().is_some());

        // Override Global UI, Global Mono, and dedicated Terminal Nerd Font independently.
        workspace.update(cx, |ws, cx| {
            ws.set_ui_font_family(Some(String::from("Segoe UI")), window, cx);
            ws.set_mono_font_family(Some(String::from("Consolas")), window, cx);
            ws.set_terminal_font_family(
                Some(String::from("JetBrainsMono Nerd Font")),
                window,
                cx,
            );
        });
        window.render_frame(cx);

        assert_eq!(cx.theme().font_family.as_ref(), "Segoe UI");
        assert_eq!(cx.theme().mono_font_family.as_ref(), "Consolas");
        assert_eq!(
            fonts::terminal_font_family(cx).as_ref(),
            "JetBrainsMono Nerd Font"
        );
        let cfg = config_store::read(cx);
        assert_eq!(cfg.ui_font_family.as_deref(), Some("Segoe UI"));
        assert_eq!(cfg.mono_font_family.as_deref(), Some("Consolas"));
        assert_eq!(
            cfg.terminal_font_family.as_deref(),
            Some("JetBrainsMono Nerd Font")
        );

        // Switching Light / Dark theme must preserve all 3 custom fonts!
        workspace.update(cx, |ws, cx| ws.set_theme_dark(false, window, cx));
        assert_eq!(cx.theme().font_family.as_ref(), "Segoe UI");
        assert_eq!(cx.theme().mono_font_family.as_ref(), "Consolas");
        assert_eq!(
            fonts::terminal_font_family(cx).as_ref(),
            "JetBrainsMono Nerd Font"
        );

        // Clearing Terminal font inherits Global Monospace (`Consolas`).
        workspace.update(cx, |ws, cx| ws.set_terminal_font_family(None, window, cx));
        assert_eq!(fonts::terminal_font_family(cx).as_ref(), "Consolas");

        // Clearing Global UI & Mono restores original platform defaults.
        workspace.update(cx, |ws, cx| {
            ws.set_ui_font_family(None, window, cx);
            ws.set_mono_font_family(None, window, cx);
        });
        assert_eq!(cx.theme().font_family, default_ui);
        assert_eq!(cx.theme().mono_font_family, default_mono);
        assert_eq!(fonts::terminal_font_family(cx), default_mono);
    })
    .expect("verify preferences font overrides");

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_updater_preferences_states_and_active_capture_restart_guard(cx: &mut TestAppContext) {
    use crate::core::updater::{InstallTarget, InstalledUpdate, ReleaseInfo};
    use crate::ui::workspace::UpdateUiState;

    let dir = temp_test_dir("updater_ui");
    let port_name = format!("MOCK_UI_UPDATER_{}", std::process::id());
    let mock = MockSerialHandle::register(&port_name);
    let ports = vec![PortDescriptor::from_physical(port_name.clone(), None)];
    init_headless_env(cx, &dir, AppConfig::default(), ports);

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    let panel = cx
        .update_window(window.into(), |_, window, cx| {
            let p = workspace.read(cx).session_panels(cx)[0].clone();
            p.update(cx, |p, cx| p.toggle_connection(window, cx));
            p
        })
        .expect("connect mock port");

    assert!(
        poll_until(cx, window, Duration::from_secs(2), |_, cx| {
            matches!(panel.read(cx).session.status(), SessionStatus::Connected)
        }),
        "mock session should connect"
    );
    mock.push_rx(b"live capture active\r\n");

    let sample_release = ReleaseInfo {
        version: String::from("0.2.0"),
        tag_name: String::from("v0.2.0"),
        html_url: String::from("https://github.com/jhpang32/Baud/releases/tag/v0.2.0"),
        body: String::from("- Added offline log viewer\n- Improved throughput"),
        asset_name: String::from("Baud-0.2.0-macos-arm64.dmg"),
        asset_url: String::from("https://example.invalid/Baud-0.2.0-macos-arm64.dmg"),
        asset_size: 9_600_000,
        checksums_url: Some(String::from("https://example.invalid/SHA256SUMS.txt")),
    };
    let installed = InstalledUpdate {
        version: String::from("0.2.0"),
        target: InstallTarget::SingleBinary(dir.join("baud")),
    };

    cx.update_window(window.into(), |_, window, cx| {
        // Toggle auto-check preference and verify persistence.
        assert!(config_store::read(cx).auto_check_updates);
        workspace.update(cx, |ws, cx| ws.set_auto_check_updates(false, cx));
        assert!(!config_store::read(cx).auto_check_updates);
        workspace.update(cx, |ws, cx| ws.set_auto_check_updates(true, cx));
        assert!(config_store::read(cx).auto_check_updates);

        // Open Preferences and render every updater state across EN/ZH without panic.
        workspace.update(cx, |ws, cx| {
            ws.toggle_help_prefs_modal(HelpPrefsTab::Preferences, window, cx);
        });
        let states = vec![
            UpdateUiState::Idle,
            UpdateUiState::Checking,
            UpdateUiState::UpToDate {
                checked_version: String::from("0.1.0"),
            },
            UpdateUiState::Available(sample_release.clone()),
            UpdateUiState::Downloading {
                release: sample_release.clone(),
                downloaded: 4_800_000,
                total: Some(9_600_000),
            },
            UpdateUiState::Verifying {
                release: sample_release.clone(),
            },
            UpdateUiState::Installing {
                release: sample_release.clone(),
            },
            UpdateUiState::Error {
                message: String::from("network timeout"),
                release: Some(sample_release.clone()),
                installed: None,
            },
            UpdateUiState::Error {
                message: String::from("relaunch failed"),
                release: None,
                installed: Some(installed.clone()),
            },
            UpdateUiState::ReadyToRestart(installed),
        ];
        for state in states {
            workspace.update(cx, |ws, cx| ws.set_update_state_for_test(state, cx));
            window.render_frame(cx);
        }

        // Switch to Chinese and render ReadyToRestart in titlebar + Preferences.
        workspace.update(cx, |ws, cx| ws.set_language(Language::Zh, window, cx));
        window.render_frame(cx);

        // Clicking Restart while a port is actively capturing MUST trigger the close/restart guard!
        workspace.update(cx, |ws, cx| ws.restart_for_update(window, cx));
        assert!(workspace.read(cx).help_prefs_tab().is_none());
        assert!(workspace.read(cx).has_pending_update_restart());
        window.render_frame(cx);

        // Cancel guard -> session stays connected safely.
        workspace.update(cx, |ws, cx| ws.cancel_pending_close_for_test(window, cx));
        assert!(!workspace.read(cx).has_pending_close());
        assert!(matches!(
            panel.read(cx).session.status(),
            SessionStatus::Connected
        ));

        panel.update(cx, |p, cx| p.force_disconnect(cx));
    })
    .expect("verify updater UI states and active capture restart guard");

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_offline_readonly_log_viewer_search_hex_reload_and_write_guards(cx: &mut TestAppContext) {
    use crate::core::config::SavedWorkspaceNode;

    let dir = temp_test_dir("offline_log_viewer");
    let log_path = dir.join("boot_capture.log");
    let initial_content = concat!(
        "[09:15:00.000] Bootloader v2.1 ready\r\n",
        "[09:15:00.250] [ERR] flash crc mismatch at 0x0040\r\n",
        "===== [MARK #1 @ 09:15:01.000] retry boot =====\r\n",
        "[09:15:01.500] Kernel started OK\r\n",
    );
    std::fs::write(&log_path, initial_content.as_bytes()).expect("write fixture log");

    init_headless_env(cx, &dir, AppConfig::default(), Vec::new());

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    // 1. Open the historical .log file asynchronously (same path used by Cmd/Ctrl+O, drag-drop & CLI).
    let log_path_open = log_path.clone();
    cx.update_window(window.into(), |_, window, cx| {
        assert_eq!(workspace.read(cx).session_panels(cx).len(), 1);
        workspace.update(cx, |ws, cx| {
            ws.open_readonly_log_files(vec![log_path_open], window, cx);
        });
    })
    .expect("open readonly log");

    assert!(
        poll_until(cx, window, Duration::from_secs(2), |_, cx| {
            workspace.read(cx).session_panels(cx).len() == 2
        }),
        "read-only log viewer tab should open after off-thread indexing"
    );

    let ro_panel = cx
        .update_window(window.into(), |_, window, cx| {
            let panels = workspace.read(cx).session_panels(cx);
            let ro = panels
                .iter()
                .find(|p| p.read(cx).is_read_only_viewer())
                .cloned()
                .expect("read-only viewer panel should exist");

            // Check tab metadata, lines, markers, and default auto_scroll = false.
            assert_eq!(ro.read(cx).display_tab_label(cx).as_ref(), "boot_capture.log");
            assert_eq!(ro.read(cx).session.log_store().len(), 4);
            assert_eq!(ro.read(cx).session.log_store().visible_marker_count(), 1);
            assert!(!ro.read(cx).auto_scroll);
            assert_eq!(ro.read(cx).view_mode, SessionViewMode::Log);

            // Render in EN & ZH and across Log / HEX modes without panic.
            window.render_frame(cx);
            workspace.update(cx, |ws, cx| ws.set_language(Language::Zh, window, cx));
            window.render_frame(cx);
            ro.update(cx, |p, cx| p.set_view_mode(SessionViewMode::Hex, window, cx));
            assert_eq!(ro.read(cx).view_mode, SessionViewMode::Hex);
            window.render_frame(cx);

            // Terminal mode, TX bar, Quick Commands, marker insertion, and clear must be blocked.
            ro.update(cx, |p, cx| {
                p.set_view_mode(SessionViewMode::Log, window, cx);
                p.set_view_mode(SessionViewMode::Terminal, window, cx);
                p.toggle_tx_bar(window, cx);
                p.toggle_quick_commands_drawer(window, cx);
                p.insert_quick_marker(Some("should not write"), window, cx);
                p.clear_logs(window, cx);
            });
            assert_eq!(ro.read(cx).view_mode, SessionViewMode::Log);
            assert!(!ro.read(cx).tx_bar_open);
            assert!(!ro.read(cx).quick_commands_open);
            assert_eq!(ro.read(cx).session.log_store().len(), 4);
            assert_eq!(
                std::fs::read(&log_path).unwrap(),
                initial_content.as_bytes(),
                "read-only viewer must never mutate the opened file on disk"
            );

            // Layout persistence snapshot must omit temporary read-only viewer tabs.
            let snapshot = workspace
                .read(cx)
                .snapshot_layout_for_test(cx)
                .expect("normal serial tab should remain in persisted layout");
            match snapshot {
                SavedWorkspaceNode::Tabs { tabs, .. } => assert_eq!(tabs.len(), 1),
                other => panic!("expected single Tabs node with 1 serial tab, got {other:?}"),
            }

            // Open search bar so the input mounts in the next rendered frame.
            ro.update(cx, |p, cx| {
                p.toggle_search_bar(window, cx);
            });
            window.render_frame(cx);
            ro
        })
        .expect("verify read-only viewer behavior");

    cx.run_until_parked();
    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        ro_panel
            .read(cx)
            .search_input
            .focus_handle(cx)
            .focus(window, cx);
        window.input("flash crc", cx);
    })
    .expect("type offline log search query");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            let p = ro_panel.read(cx);
            !p.search.searching && p.search.matches == vec![1]
        }),
        "offline read-only log search should find matching line 1"
    );

    // 2. Append a new line externally on disk and re-open the same file path ->
    // must reuse the existing tab (no duplicate!) and reload to 5 lines.
    use std::io::Write as _;
    {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&log_path)
            .expect("open log for append");
        f.write_all(b"[09:15:02.000] [ERR] flash crc retry ok\r\n")
            .expect("append line");
    }

    let log_path_reopen = log_path.clone();
    cx.update_window(window.into(), |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.open_readonly_log_files(vec![log_path_reopen], window, cx);
        });
        assert_eq!(
            workspace.read(cx).session_panels(cx).len(),
            2,
            "re-opening the same log file should focus & reload existing tab instead of duplicating"
        );
    })
    .expect("reopen to reload");

    assert!(
        poll_until(cx, window, Duration::from_secs(2), |_, cx| {
            ro_panel.read(cx).session.log_store().len() == 5
                && ro_panel.read(cx).search.matches == vec![1, 4]
        }),
        "reloading externally appended file should update line count and refresh active search matches"
    );

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_readonly_viewer_does_not_bind_physical_port_or_overwrite_port_profile(
    cx: &mut TestAppContext,
) {
    use crate::core::log_store::TimestampMode;
    use gpui_kit::SharedString;

    let dir = temp_test_dir("readonly_no_profile_clobber");
    let port_name = format!("MOCK_UI_RO_PROFILE_{}", std::process::id());
    let log_path = dir.join("offline_profile_guard.log");
    std::fs::write(&log_path, b"[09:00:00.000] boot ok\r\n").expect("write offline log");

    let mut cfg = AppConfig::default();
    cfg.upsert_port_profile(&port_name, |p| {
        p.baud_rate = 921_600;
        p.note = Some(String::from("MCU-A"));
        p.timestamp_prefix = true;
        p.timestamp_mode = Some(TimestampMode::Absolute);
        p.highlight_profile = Some(String::from("builtin:default"));
    });

    let ports = vec![PortDescriptor::from_physical(
        port_name.clone(),
        Some(String::from("USB-UART-A")),
    )];
    init_headless_env(cx, &dir, cfg, ports);

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        workspace.update(cx, |ws, cx| {
            ws.open_readonly_log_files(vec![log_path.clone()], window, cx);
        });
    })
    .expect("open readonly log");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            workspace.read(cx).session_panels(cx).len() == 2
        }),
        "read-only viewer tab should open"
    );

    cx.update_window(window.into(), |_, window, cx| {
        let ro = workspace
            .read(cx)
            .session_panels(cx)
            .into_iter()
            .find(|p| p.read(cx).is_read_only_viewer())
            .expect("read-only viewer tab");

        assert!(
            ro.read(cx).selected_port_descriptor(cx).is_none(),
            "read-only log tab must never bind a physical serial port"
        );

        // Toggle timestamp mode, highlight profile, and tab note on the read-only viewer.
        ro.update(cx, |p, cx| {
            p.toggle_timestamp_prefix(window, cx);
            p.select_highlight_profile(SharedString::new_static("none"), window, cx);
            p.clear_tab_note(window, cx);
        });

        let saved_cfg = config_store::read(cx);
        let profile = saved_cfg
            .port_profile(&port_name)
            .expect("physical port profile must remain intact");
        assert_eq!(profile.baud_rate, 921_600);
        assert_eq!(profile.note.as_deref(), Some("MCU-A"));
        assert_eq!(profile.timestamp_mode, Some(TimestampMode::Absolute));
        assert_eq!(profile.highlight_profile.as_deref(), Some("builtin:default"));
    })
    .expect("verify port profile untouched");

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_disabled_auto_trigger_stops_firing_immediately_on_inactive_background_tab(
    cx: &mut TestAppContext,
) {
    use crate::core::config::{AutoTrigger, SavedLineEnding, TriggerAction};

    let dir = temp_test_dir("bg_trigger_sync");
    let p1 = format!("MOCK_UI_BG_TRG1_{}", std::process::id());
    let p2 = format!("MOCK_UI_BG_TRG2_{}", std::process::id());
    let mock1 = MockSerialHandle::register(&p1);
    let _mock2 = MockSerialHandle::register(&p2);

    let mut cfg = AppConfig::default();
    cfg.upsert_auto_trigger(AutoTrigger {
        id: String::from("trg-bg-test"),
        name: String::from("PingPong"),
        enabled: true,
        pattern: String::from("PING_BG"),
        use_regex: false,
        case_sensitive: true,
        action: TriggerAction::Reply,
        reply_payload: String::from("PONG_BG"),
        reply_hex: false,
        reply_line_ending: SavedLineEnding::CrLf,
        delay_ms: 0,
        cooldown_ms: 0,
        one_shot: false,
    });

    let ports = vec![
        PortDescriptor::from_physical(p1.clone(), Some(String::from("UART-1"))),
        PortDescriptor::from_physical(p2.clone(), Some(String::from("UART-2"))),
    ];
    init_headless_env(cx, &dir, cfg, ports);

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    // Connect Tab 1, then open Tab 2 so Tab 1 becomes an inactive background tab.
    let (tab1, tab2) = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let t1 = workspace.read(cx).session_panels(cx)[0].clone();
            t1.update(cx, |panel, cx| panel.toggle_connection(window, cx));
            workspace.update(cx, |ws, cx| ws.add_session_tab_in_active_pane(window, cx));
            window.render_frame(cx);
            let panels = workspace.read(cx).session_panels(cx);
            assert_eq!(panels.len(), 2);
            (t1, panels[1].clone())
        })
        .expect("connect tab 1 and switch to tab 2");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            matches!(tab1.read(cx).session.status(), SessionStatus::Connected)
        }),
        "Tab 1 must connect while in the background"
    );

    // 1. Trigger is enabled -> feeding PING_BG into background Tab 1 produces PONG_BG on wire.
    mock1.push_rx(b"PING_BG\r\n");
    let tx_before = mock1.wait_for_tx_contains(b"PONG_BG", Duration::from_secs(2));
    assert!(
        tx_before
            .windows(b"PONG_BG".len())
            .any(|w| w == b"PONG_BG"),
        "enabled trigger should fire on background Tab 1, got: {tx_before:?}"
    );

    // 2. Disable the trigger from foreground Tab 2 WITHOUT ever switching back to or rendering Tab 1.
    cx.update_window(window.into(), |_, window, cx| {
        tab2.update(cx, |panel, cx| {
            panel.toggle_auto_trigger_enabled("trg-bg-test", window, cx);
        });
    })
    .expect("disable trigger from foreground tab 2");
    cx.run_until_parked();

    // Give the background serial worker loop a brief tick to dequeue UpdateTriggers, then drain TX.
    std::thread::sleep(Duration::from_millis(50));
    let _ = mock1.take_tx();

    // 3. Feed PING_BG again -> disabled trigger must NOT transmit PONG_BG on background Tab 1.
    mock1.push_rx(b"PING_BG\r\n");
    std::thread::sleep(Duration::from_millis(120));
    let tx_after_disable = mock1.take_tx();
    assert!(
        !tx_after_disable
            .windows(b"PONG_BG".len())
            .any(|w| w == b"PONG_BG"),
        "disabled trigger must stop firing on inactive background Tab 1, got tx: {tx_after_disable:?}"
    );

    cx.update_window(window.into(), |_, _, cx| {
        tab1.update(cx, |panel, cx| panel.force_disconnect(cx));
    })
    .expect("disconnect tab 1");
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_global_shortcuts_respect_open_help_prefs_modal(cx: &mut TestAppContext) {
    use crate::ui::help_prefs_modal::HelpPrefsTab;

    let dir = temp_test_dir("modal_shortcut_guards");
    init_headless_env(cx, &dir, AppConfig::default(), Vec::new());

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    cx.update_window(window.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(workspace.read(cx).session_panels(cx).len(), 1);

        // Open Preferences modal -> NewTab and ToggleBroadcast must be ignored while modal is open.
        workspace.update(cx, |ws, cx| {
            ws.toggle_help_prefs_modal(HelpPrefsTab::Preferences, window, cx);
            ws.add_session_tab_in_active_pane(window, cx);
            ws.toggle_broadcast(cx);
        });
        assert_eq!(workspace.read(cx).help_prefs_tab(), Some(HelpPrefsTab::Preferences));
        assert_eq!(
            workspace.read(cx).session_panels(cx).len(),
            1,
            "Ctrl/Cmd+T must not open tabs behind Preferences modal"
        );
        assert!(!crate::ui::broadcast::is_active(cx));

        // CloseTab (`Ctrl/Cmd+W`) while modal is open closes the modal instead of the underlying tab.
        workspace.update(cx, |ws, cx| {
            ws.close_active_tab_or_window(window, cx);
        });
        assert_eq!(workspace.read(cx).help_prefs_tab(), None);
        assert_eq!(workspace.read(cx).session_panels(cx).len(), 1);
    })
    .expect("verify modal shortcut guards");

    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_config_flush_now_persists_immediately_for_update_restart(cx: &mut TestAppContext) {
    let dir = temp_test_dir("flush_now");
    let cfg_path = dir.join("config.toml");
    init_headless_env(cx, &dir, AppConfig::default(), Vec::new());

    cx.update(|cx| {
        config_store::update(cx, |cfg| {
            cfg.font_size = 19;
            cfg.log_rotate_mb = 50;
        });
        config_store::flush_now(cx);
    });

    let reloaded = crate::core::config::load_config(&cfg_path);
    assert_eq!(reloaded.font_size, 19);
    assert_eq!(reloaded.log_rotate_mb, 50);

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui_kit::test]
fn ui_terminal_ime_composition_and_cjk_commit_sends_utf8_and_renders_wide(
    cx: &mut TestAppContext,
) {
    use gpui_kit::EntityInputHandler as _;

    let dir = temp_test_dir("term_ime_cjk");
    let port_name = format!("MOCK_UI_IME_{}", std::process::id());
    let mock = MockSerialHandle::register(&port_name);
    let ports = vec![PortDescriptor::from_physical(
        port_name.clone(),
        Some(String::from("UART-IME")),
    )];
    init_headless_env(cx, &dir, AppConfig::default(), ports);

    let (window, workspace) =
        open_test_window(cx, size(px(1280.), px(800.)), |window, cx| {
            cx.new(|cx| BaudWorkspace::new(window, cx))
        });
    cx.run_until_parked();

    let panel = cx
        .update_window(window.into(), |_, window, cx| {
            window.render_frame(cx);
            let p = workspace.read(cx).session_panels(cx)[0].clone();
            p.update(cx, |p, cx| {
                p.toggle_connection(window, cx);
                p.set_view_mode(SessionViewMode::Terminal, window, cx);
            });
            window.render_frame(cx);
            p
        })
        .expect("connect and switch to terminal mode");

    assert!(
        poll_until(cx, window, Duration::from_secs(3), |_, cx| {
            matches!(panel.read(cx).session.status(), SessionStatus::Connected)
        }),
        "mock serial should connect"
    );

    // 1. Focus terminal, verify IME accepts_text_input, compose preedit, and commit CJK text.
    cx.update_window(window.into(), |_, window, cx| {
        panel.update(cx, |p, cx| {
            p.restore_viewport_focus(window, cx);
            assert!(
                p.accepts_text_input(window, cx),
                "focused Terminal viewport must accept IME text input"
            );
            p.replace_and_mark_text_in_range(None, "zhongwen", Some(8..8), window, cx);
            assert_eq!(p.marked_text_range(window, cx), Some(0..8));
        });
        // Render frame while preedit overlay is active.
        window.render_frame(cx);

        panel.update(cx, |p, cx| {
            p.replace_text_in_range(None, "中文测试", window, cx);
            assert_eq!(p.marked_text_range(window, cx), None);
        });
    })
    .expect("drive IME composition and commit");

    let wire = mock.wait_for_tx_contains("中文测试".as_bytes(), Duration::from_secs(2));
    assert!(
        wire.windows("中文测试".len())
            .any(|w| w == "中文测试".as_bytes()),
        "IME committed CJK UTF-8 bytes must be sent over serial, got: {wire:?}"
    );

    // 2. Echo back from remote shell -> terminal places 4 wide chars occupying 8 columns.
    mock.push_rx("中文测试".as_bytes());
    assert!(
        poll_until(cx, window, Duration::from_secs(2), |_, cx| {
            panel.read(cx).session.terminal().cursor_position().1 == 8
        }),
        "4 echoed CJK chars must advance terminal cursor by 8 columns"
    );

    cx.update_window(window.into(), |_, _, cx| {
        panel.update(cx, |p, cx| p.force_disconnect(cx));
    })
    .expect("disconnect");
    cx.run_until_parked();
    let _ = std::fs::remove_dir_all(&dir);
}
