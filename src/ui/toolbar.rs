use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, Textarea},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    select::Select,
    v_flex,
};
use gpui_kit::{
    Anchor, Context, InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, ParentElement as _, SharedString, Styled as _, div, px, relative,
};

use crate::core::search::SearchDirection;
use crate::core::serial::PortDescriptor;
use crate::core::session::SessionStatus;
use crate::core::transfer::{TransferDirection, TransferPhase, TransferProtocol};
use crate::ui::i18n;
use crate::ui::session_panel::{SessionPanel, SessionViewMode, format_bytes, format_thousands};

const PORT_SELECT_MIN_WIDTH: f32 = 196.;
const PORT_SELECT_MAX_WIDTH: f32 = 320.;
const PORT_MENU_MAX_WIDTH: f32 = 380.;

/// Inline Lucide `send` icon for the TX panel toggle (not included in `gpui-kit-assets` default subset).
const TX_SEND_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z" /><path d="m21.854 2.147-10.94 10.939" /></svg>"#;

/// Inline Lucide `arrow-up-down` icon for serial file transfer (not included in `gpui-kit-assets` default subset).
const TRANSFER_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m21 16-4 4-4-4" /><path d="M17 20V4" /><path d="m3 8 4-4 4 4" /><path d="M7 4v16" /></svg>"#;

/// Approximate rendered width (in logical px at `text_xs`) distinguishing uppercase,
/// lowercase/digits, punctuation, and wide CJK glyphs so UI controls fit without clipping.
fn estimate_xs_text_width(s: &str) -> f32 {
    s.chars()
        .map(|c| {
            if c.is_ascii_uppercase() || c == '—' {
                8.0
            } else if c.is_ascii_lowercase() || c.is_ascii_digit() {
                6.6
            } else if c.is_ascii() {
                4.8
            } else {
                12.0
            }
        })
        .sum()
}

/// Compute a responsive width for the port selector trigger based on the selected port label.
fn compute_port_select_width(selected: Option<&PortDescriptor>) -> f32 {
    let Some(port) = selected else {
        return PORT_SELECT_MIN_WIDTH;
    };
    let text_w = estimate_xs_text_width(&port.display_title);
    (text_w + 38.)
        .clamp(PORT_SELECT_MIN_WIDTH, PORT_SELECT_MAX_WIDTH)
        .ceil()
}

/// Estimate a compact dropdown width for the available ports so the popup fits the
/// longest `Friendly Name (COMx)` label (and any `In Use` badge) without excess blank space.
fn compute_port_menu_width<'a>(
    min_width: f32,
    ports: impl IntoIterator<Item = (&'a PortDescriptor, bool)>,
) -> f32 {
    let mut max_w = min_width;
    for (port, in_use) in ports {
        let text_w = estimate_xs_text_width(&port.display_title);
        let badge_w = if in_use { 52. } else { 0. };
        let row_w = text_w + badge_w + 48.;
        if row_w > max_w {
            max_w = row_w;
        }
    }
    max_w.clamp(min_width, PORT_MENU_MAX_WIDTH).ceil()
}

/// Render the per-session connection toolbar (Port, Baud, Framing, Connect, TX/Search, TS, Reconn, Follow).
pub fn render_session_toolbar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let is_active = panel.session.is_active();
    let id_prefix = panel.panel_uid;
    let framing_label = panel.selected_framing(cx).short_label();

    let status_dot_color = match panel.session.status() {
        SessionStatus::Connected => theme.success,
        SessionStatus::Reconnecting(_) => theme.warning,
        SessionStatus::Disconnected => theme.muted_foreground.opacity(0.45),
    };

    let selected_port = panel.selected_port_descriptor(cx);
    let port_busy_by_other = selected_port.as_ref().is_some_and(|p| {
        crate::ui::port_catalog::is_port_in_use_by_other(&p.port_name, panel.panel_uid, cx)
    });
    let port_select_width = compute_port_select_width(selected_port.as_ref());
    let port_menu_width = {
        let catalog = crate::ui::port_catalog::global(cx);
        let cat = catalog.read(cx);
        px(compute_port_menu_width(
            port_select_width,
            cat.ports()
                .iter()
                .map(|p| (p, cat.owner_of(&p.port_name).is_some())),
        ))
    };

    let connect_btn = if is_active {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .danger()
            .child(Icon::new(IconName::Square).size(px(10.)))
            .child(t.disconnect)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_connection(window, cx);
            }))
    } else if selected_port.is_none() {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .primary()
            .disabled(true)
            .icon(IconName::Play)
            .label(t.connect)
            .tooltip(t.connect_no_port_tooltip)
    } else if port_busy_by_other {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .primary()
            .disabled(true)
            .icon(IconName::Play)
            .label(t.connect)
            .tooltip(t.connect_port_busy_tooltip)
    } else {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .primary()
            .icon(IconName::Play)
            .label(t.connect)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_connection(window, cx);
            }))
    };

    let framing_btn = if panel.serial_params_open {
        Button::new(("framing-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::Settings2)
            .label(framing_label)
            .tooltip(t.framing_hide_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_serial_params_bar(window, cx);
            }))
    } else {
        Button::new(("framing-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::Settings2)
            .label(framing_label)
            .tooltip(t.framing_show_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_serial_params_bar(window, cx);
            }))
    };

    let mode_btn = match panel.view_mode {
        SessionViewMode::Log => Button::new(("mode-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::FileText)
            .label(t.mode_log_label)
            .tooltip(t.mode_to_term_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_view_mode(window, cx);
            })),
        SessionViewMode::Terminal => Button::new(("mode-btn", id_prefix))
            .xsmall()
            .info()
            .icon(IconName::SquareTerminal)
            .label(t.mode_term_label)
            .tooltip(t.mode_to_log_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_view_mode(window, cx);
            })),
    };

    let tx_toggle_btn = if panel.tx_bar_open {
        Button::new(("tx-toggle-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(Icon::default().data(TX_SEND_ICON_SVG))
            .label(t.tx_label)
            .tooltip(t.tx_hide_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_bar(window, cx);
            }))
    } else {
        Button::new(("tx-toggle-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(Icon::default().data(TX_SEND_ICON_SVG))
            .label(t.tx_label)
            .tooltip(t.tx_show_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_bar(window, cx);
            }))
    };

    let is_connected = matches!(panel.session.status(), SessionStatus::Connected);
    let is_transferring = panel.session.is_transferring();
    let xfer_panel_entity = cx.entity().clone();
    let transfer_btn = if !is_connected {
        Button::new(("xfer-menu-btn", id_prefix))
            .xsmall()
            .ghost()
            .disabled(true)
            .icon(Icon::default().data(TRANSFER_ICON_SVG))
            .label(t.xfer_label)
            .tooltip(t.xfer_not_connected_tooltip)
            .into_any_element()
    } else {
        let btn = Button::new(("xfer-menu-btn", id_prefix))
            .xsmall()
            .icon(Icon::default().data(TRANSFER_ICON_SVG))
            .label(t.xfer_label)
            .tooltip(t.xfer_tooltip);
        let btn = if is_transferring {
            btn.info()
        } else {
            btn.ghost()
        };
        btn.dropdown_menu(move |menu: PopupMenu, _window, cx| {
            let t = i18n::t(cx);
            let busy = xfer_panel_entity.read(cx).session.is_transferring();

            let p1 = xfer_panel_entity.clone();
            let p2 = xfer_panel_entity.clone();
            let p3 = xfer_panel_entity.clone();
            let p4 = xfer_panel_entity.clone();
            let p5 = xfer_panel_entity.clone();

            let mut menu = menu
                .item(
                    PopupMenuItem::new(t.xfer_send_ymodem)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            p1.update(cx, |this, cx| {
                                this.prompt_send_file(TransferProtocol::Ymodem, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t.xfer_send_xmodem_1k)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            p2.update(cx, |this, cx| {
                                this.prompt_send_file(TransferProtocol::Xmodem1k, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t.xfer_send_xmodem)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            p3.update(cx, |this, cx| {
                                this.prompt_send_file(TransferProtocol::Xmodem, window, cx);
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t.xfer_recv_ymodem)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            p4.update(cx, |this, cx| {
                                this.prompt_receive_file(TransferProtocol::Ymodem, window, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t.xfer_recv_xmodem)
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            p5.update(cx, |this, cx| {
                                this.prompt_receive_file(TransferProtocol::Xmodem, window, cx);
                            });
                        }),
                );

            if busy {
                let p_cancel = xfer_panel_entity.clone();
                menu = menu.separator().item(
                    PopupMenuItem::new(t.xfer_cancel).on_click(move |_, window, cx| {
                        p_cancel.update(cx, |this, cx| {
                            this.cancel_file_transfer(window, cx);
                        });
                    }),
                );
            }

            menu
        })
        .anchor(Anchor::TopRight)
        .into_any_element()
    };

    let qc_toggle_btn = if panel.quick_commands_open {
        Button::new(("qc-toggle-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::PanelRightOpen)
            .label(t.qc_label)
            .tooltip(t.qc_hide_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_quick_commands_drawer(window, cx);
            }))
    } else {
        Button::new(("qc-toggle-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::PanelRight)
            .label(t.qc_label)
            .tooltip(t.qc_show_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_quick_commands_drawer(window, cx);
            }))
    };

    let ts_btn = if panel.session.timestamp_prefix() {
        Button::new(("ts-btn", id_prefix))
            .xsmall()
            .secondary()
            .label(t.ts_label)
            .tooltip(t.ts_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_timestamp_prefix(window, cx);
            }))
    } else {
        Button::new(("ts-btn", id_prefix))
            .xsmall()
            .ghost()
            .label(t.ts_label)
            .tooltip(t.ts_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_timestamp_prefix(window, cx);
            }))
    };

    let reconn_btn = if panel.session.auto_reconnect() {
        Button::new(("reconn-btn", id_prefix))
            .xsmall()
            .secondary()
            .label(t.auto_reconn_label)
            .tooltip(t.auto_reconn_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_auto_reconnect(window, cx);
            }))
    } else {
        Button::new(("reconn-btn", id_prefix))
            .xsmall()
            .ghost()
            .label(t.auto_reconn_label)
            .tooltip(t.auto_reconn_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_auto_reconnect(window, cx);
            }))
    };

    let follow_btn = if panel.auto_scroll {
        Button::new(("follow-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::ArrowDown)
            .tooltip(t.follow_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_auto_scroll(window, cx);
            }))
    } else {
        Button::new(("follow-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::ArrowDown)
            .tooltip(t.follow_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_auto_scroll(window, cx);
            }))
    };

    let (search_hide_tip, search_show_tip) = match panel.view_mode {
        SessionViewMode::Log => (t.search_hide_tooltip, t.search_show_tooltip),
        SessionViewMode::Terminal => (t.term_search_hide_tooltip, t.term_search_show_tooltip),
    };
    let search_toggle_btn = if panel.search_bar_open {
        Button::new(("search-toggle-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::Search)
            .tooltip(search_hide_tip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_bar(window, cx);
            }))
    } else {
        Button::new(("search-toggle-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::Search)
            .tooltip(search_show_tip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_bar(window, cx);
            }))
    };

    let active_highlight = panel.active_highlight_profile();
    let active_highlight_name = SessionPanel::highlight_profile_display_name(&active_highlight, t);
    let highlight_tooltip = SharedString::from(format!(
        "{}: {}",
        t.highlight_tooltip_prefix, active_highlight_name
    ));
    let highlight_is_custom = !active_highlight.is_builtin;
    let highlight_panel_entity = cx.entity().clone();
    let highlight_btn = {
        let btn = Button::new(("highlight-menu-btn", id_prefix))
            .xsmall()
            .icon(IconName::Palette)
            .tooltip(highlight_tooltip);
        let btn = if highlight_is_custom {
            btn.secondary()
        } else {
            btn.ghost()
        };
        btn.dropdown_menu(move |mut menu: PopupMenu, _window, cx| {
            let t = i18n::t(cx);
            let profiles = highlight_panel_entity.read(cx).highlight_profiles.clone();
            let current_id = highlight_panel_entity.read(cx).active_highlight_id.clone();

            let mut added_ext_sep = false;
            for profile in profiles {
                if !profile.is_builtin && !added_ext_sep {
                    menu = menu.separator();
                    added_ext_sep = true;
                }
                let label = SessionPanel::highlight_profile_display_name(&profile, t);
                let checked = profile.id == current_id;
                let pid = profile.id.clone();
                let target = highlight_panel_entity.clone();
                menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
                    move |_, window, cx| {
                        let pid = pid.clone();
                        target.update(cx, |this, cx| {
                            this.select_highlight_profile(pid, window, cx);
                        });
                    },
                ));
            }

            let reload_target = highlight_panel_entity.clone();
            let open_target = highlight_panel_entity.clone();
            menu.separator()
                .item(PopupMenuItem::new(t.highlight_reload).on_click(move |_, window, cx| {
                    reload_target.update(cx, |this, cx| {
                        this.reload_highlight_profiles(window, cx);
                    });
                }))
                .item(
                    PopupMenuItem::new(t.highlight_open_folder).on_click(move |_, window, cx| {
                        open_target.update(cx, |this, cx| {
                            this.open_highlights_folder(window, cx);
                        });
                    }),
                )
        })
        .anchor(Anchor::TopRight)
    };

    h_flex()
        .w_full()
        .h(px(36.))
        .px_2()
        .gap_1p5()
        .items_center()
        .bg(theme.title_bar)
        .border_b_1()
        .border_color(theme.border)
        .child(div().size(px(7.)).rounded_full().bg(status_dot_color))
        .child(
            div().w(px(port_select_width)).child(
                Select::new(&panel.port_select)
                    .xsmall()
                    .menu_width(port_menu_width)
                    .placeholder(t.port_placeholder)
                    .disabled(is_active),
            ),
        )
        .child(
            Button::new(("refresh-ports-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::RefreshCw)
                .tooltip(t.refresh_ports_tooltip)
                .disabled(is_active)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.refresh_ports(window, cx);
                })),
        )
        .child(if panel.baud_editing && !is_active {
            div()
                .w(px(96.))
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.cancel_custom_baud_edit(window, cx);
                    }
                }))
                .child(Input::new(&panel.baud_input).xsmall())
                .into_any_element()
        } else {
            let mut baud_wrapper = div().w(px(96.));
            if !is_active && panel.is_selected_baud_custom() {
                baud_wrapper = baud_wrapper.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        let baud = this.selected_baud().clone();
                        let pos = event.position;
                        cx.defer_in(window, move |this, window, cx| {
                            this.open_baud_context_menu(baud, pos, window, cx);
                        });
                    }),
                );
            }
            baud_wrapper
                .child(
                    Select::new(&panel.baud_select)
                        .xsmall()
                        .menu_width(px(144.))
                        .menu_max_h(px(380.))
                        .placeholder(t.baud_placeholder)
                        .disabled(is_active),
                )
                .into_any_element()
        })
        .child(framing_btn)
        .child(connect_btn)
        .child(div().flex_1())
        .child(mode_btn)
        .child(tx_toggle_btn)
        .child(transfer_btn)
        .child(qc_toggle_btn)
        .child(search_toggle_btn)
        .child(highlight_btn)
        .child(ts_btn)
        .child(reconn_btn)
        .child(follow_btn)
        .child(
            Button::new(("open-logs-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::FolderOpen)
                .tooltip(t.open_logs_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_logs_folder(window, cx);
                })),
        )
        .child(
            Button::new(("clear-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Delete)
                .tooltip(t.clear_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.clear_logs(window, cx);
                })),
        )
}

/// Render the active or recently finished XMODEM/YMODEM file transfer progress strip.
pub fn render_transfer_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let Some(xfer) = panel.session.transfer() else {
        return h_flex().into_any_element();
    };

    let (accent, bg_tint, border_tint) = match xfer.phase {
        TransferPhase::Completed => (
            theme.success,
            theme.success.opacity(0.10),
            theme.success.opacity(0.35),
        ),
        TransferPhase::Failed => (
            theme.danger,
            theme.danger.opacity(0.12),
            theme.danger.opacity(0.40),
        ),
        TransferPhase::Cancelled => (
            theme.warning,
            theme.warning.opacity(0.12),
            theme.warning.opacity(0.38),
        ),
        TransferPhase::WaitingForPeer | TransferPhase::Transferring | TransferPhase::Finishing => (
            theme.info,
            theme.info.opacity(0.10),
            theme.info.opacity(0.35),
        ),
    };

    let dir_arrow = match xfer.direction {
        TransferDirection::Send => "↑",
        TransferDirection::Receive => "↓",
    };
    let badge_text = SharedString::from(format!("{} {dir_arrow}", xfer.protocol.short_label()));
    let file_name = SharedString::from(xfer.file_name.clone());
    let fraction = xfer.fraction();
    let is_running = xfer.phase.is_running();

    let detail_text: SharedString = match xfer.phase {
        TransferPhase::WaitingForPeer => SharedString::new_static(
            match (xfer.protocol, xfer.direction) {
                (TransferProtocol::Zmodem, TransferDirection::Send) => t.xfer_waiting_zmodem_send,
                (TransferProtocol::Zmodem, TransferDirection::Receive) => {
                    t.xfer_waiting_zmodem_recv
                }
                (TransferProtocol::Ymodem, TransferDirection::Send) => t.xfer_waiting_ymodem_send,
                (TransferProtocol::Ymodem, TransferDirection::Receive) => {
                    t.xfer_waiting_ymodem_recv
                }
                (_, TransferDirection::Send) => t.xfer_waiting_xmodem_send,
                (_, TransferDirection::Receive) => t.xfer_waiting_xmodem_recv,
            },
        ),
        TransferPhase::Finishing => SharedString::new_static(t.xfer_finishing),
        TransferPhase::Transferring => {
            let speed = if xfer.bytes_per_sec >= 1024.0 {
                format!("{:.1} KiB/s", xfer.bytes_per_sec / 1024.0)
            } else if xfer.bytes_per_sec > 0.0 {
                format!("{:.0} B/s", xfer.bytes_per_sec)
            } else {
                String::from("--")
            };
            let transferred = format_bytes(xfer.bytes_transferred);
            let mut s = if let Some(total) = xfer.total_bytes {
                let pct = fraction.unwrap_or(0.0) * 100.0;
                format!(
                    "{pct:4.0}% · {transferred} / {} · {speed} · #{}",
                    format_bytes(total),
                    xfer.block_number
                )
            } else {
                format!("{transferred} · {speed} · #{}", xfer.block_number)
            };
            if xfer.retries > 0 {
                s.push_str(&format!(" · {}: {}", t.xfer_retries_label, xfer.retries));
            }
            SharedString::from(s)
        }
        TransferPhase::Completed => {
            let secs = xfer.elapsed_ms as f64 / 1000.0;
            let avg = if secs > 0.05 {
                format!("{:.1} KiB/s", (xfer.bytes_transferred as f64 / secs) / 1024.0)
            } else {
                String::from("--")
            };
            SharedString::from(format!(
                "{} · {} · {secs:.1}s ({avg})",
                t.xfer_completed,
                format_bytes(xfer.bytes_transferred)
            ))
        }
        TransferPhase::Cancelled => {
            if let Some(msg) = &xfer.message {
                SharedString::from(format!("{} — {msg}", t.xfer_cancelled))
            } else {
                SharedString::new_static(t.xfer_cancelled)
            }
        }
        TransferPhase::Failed => {
            if let Some(msg) = &xfer.message {
                SharedString::from(format!("{} — {msg}", t.xfer_failed))
            } else {
                SharedString::new_static(t.xfer_failed)
            }
        }
    };

    let can_reveal = xfer.phase == TransferPhase::Completed
        && xfer.direction == TransferDirection::Receive
        && xfer.saved_path.is_some();

    let mut bar = h_flex()
        .w_full()
        .h(px(32.))
        .px_2()
        .gap_2()
        .items_center()
        .bg(bg_tint)
        .border_b_1()
        .border_color(border_tint)
        .text_xs()
        .child(
            div()
                .px_1p5()
                .py(px(1.))
                .rounded(px(4.))
                .bg(accent.opacity(0.18))
                .text_color(accent)
                .font_semibold()
                .whitespace_nowrap()
                .child(badge_text),
        )
        .child(
            div()
                .max_w(px(220.))
                .overflow_hidden()
                .whitespace_nowrap()
                .font_medium()
                .text_color(theme.foreground)
                .child(file_name),
        );

    if let Some(frac) = fraction
        && matches!(
            xfer.phase,
            TransferPhase::Transferring | TransferPhase::Finishing | TransferPhase::Completed
        )
    {
        bar = bar.child(
            div()
                .w(px(120.))
                .h(px(6.))
                .rounded_full()
                .bg(theme.border.opacity(0.7))
                .overflow_hidden()
                .child(div().h_full().w(relative(frac)).rounded_full().bg(accent)),
        );
    }

    bar = bar.child(
        div()
            .flex_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .font_family(theme.mono_font_family.clone())
            .text_color(match xfer.phase {
                TransferPhase::Failed => theme.danger,
                TransferPhase::Completed => theme.success,
                _ => theme.muted_foreground,
            })
            .child(detail_text),
    );

    if is_running {
        bar = bar.child(
            Button::new(("xfer-cancel-btn", id_prefix))
                .xsmall()
                .danger()
                .icon(IconName::Close)
                .label(t.xfer_cancel)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cancel_file_transfer(window, cx);
                })),
        );
    } else {
        if can_reveal {
            bar = bar.child(
                Button::new(("xfer-reveal-btn", id_prefix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::FolderOpen)
                    .tooltip(t.xfer_reveal_tooltip)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.reveal_received_file(window, cx);
                    })),
            );
        }
        bar = bar.child(
            Button::new(("xfer-dismiss-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Close)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_file_transfer(window, cx);
                })),
        );
    }

    bar.into_any_element()
}

/// Render a dismissible theme-aware connection error banner (e.g. COM port already in use).
pub fn render_error_banner(
    panel: &SessionPanel,
    message: SharedString,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let id_prefix = panel.panel_uid;

    h_flex()
        .w_full()
        .h(px(30.))
        .px_2()
        .gap_2()
        .items_center()
        .bg(theme.danger.opacity(0.14))
        .border_b_1()
        .border_color(theme.danger.opacity(0.45))
        .text_xs()
        .text_color(theme.danger)
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(px(14.))
                .text_color(theme.danger),
        )
        .child(
            div()
                .flex_1()
                .font_medium()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(message),
        )
        .child(
            Button::new(("conn-err-close-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Close)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_connection_error(window, cx);
                })),
        )
}

/// Render the collapsible serial framing parameters bar (DataBits, Parity, StopBits, FlowControl).
pub fn render_serial_params_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let is_active = panel.session.is_active();

    h_flex()
        .w_full()
        .h(px(34.))
        .px_2()
        .gap_2()
        .items_center()
        .bg(theme.secondary.opacity(0.8))
        .border_b_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(div().font_medium().child(t.data_bits))
        .child(
            div().w(px(62.)).child(
                Select::new(&panel.data_bits_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().font_medium().child(t.parity))
        .child(
            div().w(px(82.)).child(
                Select::new(&panel.parity_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().font_medium().child(t.stop_bits))
        .child(
            div().w(px(62.)).child(
                Select::new(&panel.stop_bits_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().font_medium().child(t.flow_control))
        .child(
            div().w(px(108.)).child(
                Select::new(&panel.flow_control_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().flex_1())
        .child(
            div()
                .text_color(theme.muted_foreground.opacity(0.8))
                .child(if is_active {
                    t.framing_locked_hint
                } else {
                    t.framing_next_hint
                }),
        )
}

/// Render the real-time search & filter bar (keyword/regex, case sensitivity, filter view, match nav).
pub fn render_search_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let search = &panel.search;
    let is_log_mode = panel.view_mode == SessionViewMode::Log;
    let has_matches = !search.matches.is_empty();

    let case_btn = if search.query.case_sensitive {
        Button::new(("search-case-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::CaseSensitive)
            .tooltip(t.case_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_case(window, cx);
            }))
    } else {
        Button::new(("search-case-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::CaseSensitive)
            .tooltip(t.case_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_case(window, cx);
            }))
    };

    let regex_btn = if search.query.use_regex {
        Button::new(("search-regex-btn", id_prefix))
            .xsmall()
            .secondary()
            .label(".*")
            .tooltip(t.regex_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_regex(window, cx);
            }))
    } else {
        Button::new(("search-regex-btn", id_prefix))
            .xsmall()
            .ghost()
            .label(".*")
            .tooltip(t.regex_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_regex(window, cx);
            }))
    };

    let filter_btn = if search.filter_only {
        Button::new(("search-filter-btn", id_prefix))
            .xsmall()
            .primary()
            .label(t.filter_label)
            .tooltip(t.filter_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_filter(window, cx);
            }))
    } else {
        Button::new(("search-filter-btn", id_prefix))
            .xsmall()
            .ghost()
            .label(t.filter_label)
            .tooltip(t.filter_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_filter(window, cx);
            }))
    };

    let (counter_label, counter_color) = if let Some(err) = &search.error {
        (
            SharedString::from(format!("{}{err}", t.regex_err_prefix)),
            theme.danger,
        )
    } else if search.show_scanning {
        (SharedString::new_static(t.scanning), theme.info)
    } else if search.query.is_empty() {
        (
            SharedString::new_static(if is_log_mode {
                t.search_enter_hint
            } else {
                t.term_search_enter_hint
            }),
            theme.muted_foreground,
        )
    } else if search.matches.is_empty() {
        if search.searching {
            (SharedString::new_static(""), theme.muted_foreground)
        } else {
            (SharedString::new_static(t.no_matches), theme.warning)
        }
    } else {
        let cur = search.active_cursor.map_or(0, |c| c + 1);
        (
            SharedString::from(format!(
                "{} / {}",
                format_thousands(cur),
                format_thousands(search.matches.len()),
            )),
            theme.foreground,
        )
    };

    let dir_symbol = search.direction.symbol();
    let dir_tooltip = match search.direction {
        SearchDirection::Forward => t.vim_dir_forward_tooltip,
        SearchDirection::Backward => t.vim_dir_backward_tooltip,
    };

    let mut bar = h_flex()
        .w_full()
        .h(px(34.))
        .px_2()
        .gap_1p5()
        .items_center()
        .bg(theme.secondary.opacity(0.65))
        .border_b_1()
        .border_color(theme.border)
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            let ks = &event.keystroke;
            if ks.key == "escape" {
                cx.stop_propagation();
                this.exit_search(window, cx);
            } else if this.view_mode == SessionViewMode::Log
                && ks.modifiers.alt
                && !ks.modifiers.control
                && !ks.modifiers.platform
                && ks.key.eq_ignore_ascii_case("f")
            {
                cx.stop_propagation();
                this.toggle_search_filter(window, cx);
            }
        }));

    if is_log_mode {
        bar = bar.child(
            Button::new(("search-vim-dir-btn", id_prefix))
                .xsmall()
                .secondary()
                .label(dir_symbol)
                .tooltip(dir_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_search_direction(window, cx);
                })),
        );
    }

    bar = bar
        .child(
            div().flex_1().max_w(px(340.)).child(
                Input::new(&panel.search_input)
                    .xsmall()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).size(px(13.))),
            ),
        )
        .child(case_btn)
        .child(regex_btn);

    if is_log_mode {
        bar = bar.child(filter_btn);
    }

    bar.child(
        Button::new(("search-prev-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::ArrowUp)
            .tooltip(t.prev_match_tooltip)
            .disabled(!has_matches)
            .on_click(cx.listener(|this, _, window, cx| {
                this.jump_prev_match(window, cx);
            })),
    )
    .child(
        Button::new(("search-next-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::ArrowDown)
            .tooltip(t.next_match_tooltip)
            .disabled(!has_matches)
            .on_click(cx.listener(|this, _, window, cx| {
                this.jump_next_match(window, cx);
            })),
    )
    .child(
        div()
            .flex_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_xs()
            .font_medium()
            .text_color(counter_color)
            .child(counter_label),
    )
}

/// Render the resizable bottom TX transmit panel (draggable top edge, multi-line Textarea,
/// ASCII / HEX mode, Line Ending, Echo, History, Expand/Collapse, Send & Break).
pub fn render_tx_bar(panel: &SessionPanel, cx: &mut Context<SessionPanel>) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let is_connected = matches!(panel.session.status(), SessionStatus::Connected);
    let has_history = !panel.tx_history.is_empty();
    let is_multiline = panel.is_tx_multiline();
    let is_dragging = panel.tx_resize_drag.is_some();

    let mode_btn = if panel.tx_hex_mode {
        Button::new(("tx-mode-btn", id_prefix))
            .xsmall()
            .warning()
            .label("HEX")
            .tooltip(t.tx_mode_hex_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_hex_mode(window, cx);
            }))
    } else {
        Button::new(("tx-mode-btn", id_prefix))
            .xsmall()
            .secondary()
            .label("ASCII")
            .tooltip(t.tx_mode_ascii_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_hex_mode(window, cx);
            }))
    };

    let echo_btn = if panel.session.tx_echo() {
        Button::new(("tx-echo-btn", id_prefix))
            .xsmall()
            .secondary()
            .label(t.tx_echo_label)
            .tooltip(t.tx_echo_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_echo(window, cx);
            }))
    } else {
        Button::new(("tx-echo-btn", id_prefix))
            .xsmall()
            .ghost()
            .label(t.tx_echo_label)
            .tooltip(t.tx_echo_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_echo(window, cx);
            }))
    };

    let expand_btn = Button::new(("tx-expand-btn", id_prefix))
        .xsmall()
        .ghost()
        .icon(if is_multiline {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        })
        .tooltip(if is_multiline {
            t.tx_collapse_tooltip
        } else {
            t.tx_expand_tooltip
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.toggle_tx_multiline_height(window, cx);
        }));

    let mut left_controls = h_flex().gap_1().items_center().child(mode_btn);
    if !panel.tx_hex_mode {
        left_controls = left_controls.child(
            Button::new(("tx-eol-btn", id_prefix))
                .xsmall()
                .ghost()
                .label(panel.tx_line_ending.label())
                .tooltip(t.tx_eol_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cycle_tx_line_ending(window, cx);
                })),
        );
    }
    left_controls = left_controls
        .child(echo_btn)
        .child(
            Button::new(("tx-hist-prev-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::ArrowUp)
                .tooltip(t.tx_hist_prev_tooltip)
                .disabled(!has_history)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.recall_tx_history_prev(window, cx);
                })),
        )
        .child(
            Button::new(("tx-hist-next-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::ArrowDown)
                .tooltip(t.tx_hist_next_tooltip)
                .disabled(!has_history)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.recall_tx_history_next(window, cx);
                })),
        )
        .child(expand_btn);

    let send_tooltip = if !is_connected {
        t.tx_send_disabled_tooltip
    } else if is_multiline {
        t.tx_send_multiline_tooltip
    } else {
        t.tx_send_ready_tooltip
    };

    let repeat_btn = if panel.tx_repeat_running {
        Button::new(("tx-repeat-btn", id_prefix))
            .xsmall()
            .danger()
            .child(Icon::new(IconName::Square).size(px(10.)))
            .child(format!(
                "{} ({})",
                t.tx_repeat_stop_label, panel.tx_repeat_count
            ))
            .tooltip(t.tx_repeat_stop_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_repeat(window, cx);
            }))
    } else {
        Button::new(("tx-repeat-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::RotateCw)
            .label(t.tx_repeat_label)
            .tooltip(if is_connected {
                t.tx_repeat_start_tooltip
            } else {
                t.tx_send_disabled_tooltip
            })
            .disabled(!is_connected)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_repeat(window, cx);
            }))
    };

    let right_controls = h_flex()
        .gap_1()
        .items_center()
        .child(
            div()
                .w(px(58.))
                .child(
                    Input::new(&panel.tx_repeat_input)
                        .xsmall()
                        .disabled(panel.tx_repeat_running),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("ms"),
        )
        .child(repeat_btn)
        .child(
            Button::new(("tx-send-btn", id_prefix))
                .xsmall()
                .primary()
                .label(t.tx_send_label)
                .tooltip(send_tooltip)
                .disabled(!is_connected)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_tx_input(window, cx);
                })),
        )
        .child(
            Button::new(("tx-break-btn", id_prefix))
                .xsmall()
                .ghost()
                .label("Break")
                .tooltip(t.tx_break_tooltip)
                .disabled(!is_connected)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.send_uart_break(window, cx);
                })),
        );

    let resize_handle = div()
        .id(("tx-resize-handle", id_prefix))
        .w_full()
        .h(px(6.))
        .cursor_ns_resize()
        .flex()
        .items_center()
        .justify_center()
        .bg(if is_dragging {
            theme.primary.opacity(0.25)
        } else {
            theme.title_bar
        })
        .border_t_1()
        .border_color(if is_dragging {
            theme.primary
        } else {
            theme.border
        })
        .hover(|s| s.bg(theme.primary.opacity(0.18)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                this.start_tx_resize(event.position.y, cx);
            }),
        )
        .child(
            div()
                .w(px(36.))
                .h(px(2.))
                .rounded_full()
                .bg(if is_dragging {
                    theme.primary
                } else {
                    theme.muted_foreground.opacity(0.45)
                }),
        );

    let textarea_box = div()
        .flex_1()
        .min_w_0()
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            this.on_tx_key_down(event, window, cx);
        }))
        .child(
            Textarea::new(&panel.tx_input)
                .xsmall()
                .h(panel.tx_height)
                .py(px(3.)),
        );

    v_flex()
        .w_full()
        .bg(theme.title_bar)
        .child(resize_handle)
        .child(if is_multiline {
            v_flex()
                .w_full()
                .px_2()
                .pb_1p5()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .gap_1p5()
                        .items_center()
                        .child(left_controls)
                        .child(div().flex_1())
                        .child(right_controls),
                )
                .child(textarea_box)
                .into_any_element()
        } else {
            h_flex()
                .w_full()
                .px_2()
                .pb_1()
                .gap_1p5()
                .items_center()
                .child(left_controls)
                .child(textarea_box)
                .child(right_controls)
                .into_any_element()
        })
}

#[cfg(test)]
mod tests {
    use super::{
        PORT_MENU_MAX_WIDTH, PORT_SELECT_MAX_WIDTH, PORT_SELECT_MIN_WIDTH,
        compute_port_menu_width, compute_port_select_width,
    };
    use crate::core::serial::PortDescriptor;

    #[test]
    fn computes_compact_port_menu_width_within_bounds() {
        let short = PortDescriptor::from_physical("COM7".into(), Some("USB Serial Port".into()));
        let ch344 = PortDescriptor::from_physical(
            "COM4".into(),
            Some("USB-Enhanced-SERIAL-A CH344".into()),
        );
        let very_long = PortDescriptor::from_physical(
            "/dev/cu.usbserial-FT12345678".into(),
            Some("Very Long Multi-Channel Industrial USB UART Bridge Controller".into()),
        );

        let short_trigger = compute_port_select_width(Some(&short));
        let ch344_trigger = compute_port_select_width(Some(&ch344));
        assert_eq!(short_trigger, PORT_SELECT_MIN_WIDTH);
        assert!((270.0..=PORT_SELECT_MAX_WIDTH).contains(&ch344_trigger));
        assert_eq!(
            compute_port_select_width(Some(&very_long)),
            PORT_SELECT_MAX_WIDTH
        );

        assert_eq!(
            compute_port_menu_width(short_trigger, [(&short, false)]),
            PORT_SELECT_MIN_WIDTH
        );

        let ch344_idle = compute_port_menu_width(ch344_trigger, [(&ch344, false)]);
        let ch344_busy = compute_port_menu_width(ch344_trigger, [(&ch344, true)]);
        assert!((ch344_trigger..=320.).contains(&ch344_idle));
        assert!(ch344_busy > ch344_idle && ch344_busy <= PORT_MENU_MAX_WIDTH);

        assert_eq!(
            compute_port_menu_width(ch344_trigger, [(&very_long, true)]),
            PORT_MENU_MAX_WIDTH
        );
    }
}
