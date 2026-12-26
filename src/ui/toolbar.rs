use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, ElementExt as _, Icon, IconName, Sizable as _,
    StyledExt as _,
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex,
    input::{Input, Textarea},
    menu::{DropdownMenu as _, PopupMenu, PopupMenuItem},
    select::Select,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Anchor, AnyElement, AnyView, App, AppContext as _, Context, Entity, Hsla,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled as _, Window,
    div, px, relative,
};

use crate::core::log_store::TimestampMode;
use crate::core::search::{HexSearchMode, SearchDirection};
use crate::core::serial::{HexChecksum, PortDescriptor, parse_hex_bytes};
use crate::core::session::SessionStatus;
use crate::core::transfer::{
    RawLineEnding, TransferDirection, TransferPhase, TransferProtocol,
};
use crate::ui::broadcast::{self, BROADCAST_ICON_SVG};
use crate::ui::i18n;
use crate::ui::session_panel::{SessionPanel, SessionViewMode, format_bytes, format_thousands};

const PORT_SELECT_MIN_WIDTH: f32 = 196.;
const PORT_SELECT_COMPACT_MIN_WIDTH: f32 = 96.;
const PORT_SELECT_ULTRA_MIN_WIDTH: f32 = 62.;
const PORT_SELECT_MAX_WIDTH: f32 = 320.;
const PORT_MENU_MAX_WIDTH: f32 = 380.;
const BAUD_SELECT_FULL_WIDTH: f32 = 96.;
const BAUD_SELECT_COMPACT_WIDTH: f32 = 78.;
const BAUD_SELECT_COMPACT_ALL_WIDTH: f32 = 72.;
const BAUD_SELECT_ULTRA_MIN_WIDTH: f32 = 68.;
const RIGHT_TOOL_COUNT: usize = 11;
const TX_STACK_THRESHOLD: f32 = 660.;
const TX_NARROW_THRESHOLD: f32 = 480.;

/// Inline Lucide `logs` icon for the Log view mode segment (distinct from file/folder icons).
const LOGS_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 5h1" /><path d="M3 12h1" /><path d="M3 19h1" /><path d="M8 5h1" /><path d="M8 12h1" /><path d="M8 19h1" /><path d="M13 5h8" /><path d="M13 12h8" /><path d="M13 19h8" /></svg>"#;

/// Inline Lucide `binary` icon for the HEX receive view mode segment.
const HEX_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="14" y="14" width="4" height="6" rx="2" /><rect x="6" y="4" width="4" height="6" rx="2" /><path d="M6 20h4" /><path d="M14 10h4" /><path d="M6 14h2v6" /><path d="M14 4h2v6" /></svg>"#;

/// Inline Lucide `send` icon for the TX panel toggle (not included in `gpui-kit-assets` default subset).
const TX_SEND_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z" /><path d="m21.854 2.147-10.94 10.939" /></svg>"#;

/// Inline Lucide `arrow-up-down` icon for serial file transfer (not included in `gpui-kit-assets` default subset).
const TRANSFER_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m21 16-4 4-4-4" /><path d="M17 20V4" /><path d="m3 8 4-4 4 4" /><path d="M7 4v16" /></svg>"#;

/// Inline Lucide `clock` icon for the Timestamp toggle when collapsed to icon-only.
const CLOCK_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10" /><path d="M12 6v6l4 2" /></svg>"#;

/// Inline Lucide `plug-zap` icon for the Auto-Reconnect toggle when collapsed to icon-only.
const RECONNECT_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M6.3 20.3a2.4 2.4 0 0 0 3.4 0L12 18l-6-6-2.3 2.3a2.4 2.4 0 0 0 0 3.4Z" /><path d="m2 22 3-3" /><path d="M7.5 13.5 10 11" /><path d="M10.5 16.5 13 14" /><path d="m18 3-4 4h6l-4 4" /></svg>"#;

/// Inline Lucide `flag` icon for the Quick Timeline Marker action and status badge.
pub(crate) const MARKER_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 15s1-1 4-1 5 2 8 2 4-1 4-1V3s-1 1-4 1-5-2-8-2-4 1-4 1z" /><line x1="4" x2="4" y1="22" y2="15" /></svg>"#;

/// Inline Lucide `funnel` icon for the Log search Include Filter toggle.
const FILTER_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 20a1 1 0 0 0 .553.895l2 1A1 1 0 0 0 14 21v-7a2 2 0 0 1 .517-1.341L21.74 4.67A1 1 0 0 0 21 3H3a1 1 0 0 0-.742 1.67l7.225 7.989A2 2 0 0 1 10 14z" /></svg>"#;

/// Inline Lucide `funnel-x` icon for the Log search Exclude / Invert Filter toggle.
const EXCLUDE_FILTER_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12.531 3H3a1 1 0 0 0-.742 1.67l7.225 7.989A2 2 0 0 1 10 14v6a1 1 0 0 0 .553.895l2 1A1 1 0 0 0 14 21v-7a2 2 0 0 1 .517-1.341l.427-.473" /><path d="m16.5 3.5 5 5" /><path d="m21.5 3.5-5 5" /></svg>"#;

/// Inline Lucide `download` icon for exporting filtered/excluded logs.
const EXPORT_ICON_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 15V3" /><path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" /><path d="m7 10 5 5 5-5" /></svg>"#;

/// Split text into plain `(false, slice)` and Markdown-style inline code `(true, slice)` segments.
///
/// Unmatched single backticks (such as `Ctrl+\``) are preserved verbatim as plain text.
pub(crate) fn parse_inline_code_segments(text: &str) -> Vec<(bool, &str)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let after_open = &rest[open + 1..];
        if let Some(close) = after_open.find('`') {
            if open > 0 {
                out.push((false, &rest[..open]));
            }
            let code = &after_open[..close];
            if !code.is_empty() {
                out.push((true, code));
            }
            rest = &after_open[close + 1..];
        } else {
            break;
        }
    }
    if !rest.is_empty() {
        out.push((false, rest));
    }
    out
}

/// Render a Markdown-style inline code / `<kbd>` keycap pill (e.g. `[` or `]`) with a distinct
/// background fill, subtle border, and monospace font so single-character shortcuts stand out.
pub(crate) fn render_kbd_chip(label: impl Into<SharedString>, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let fill = if theme.is_dark() {
        theme.foreground.opacity(0.15)
    } else {
        theme.foreground.opacity(0.09)
    };
    h_flex()
        .px(px(4.5))
        .h(px(16.))
        .items_center()
        .justify_center()
        .rounded(px(3.5))
        .bg(fill)
        .border_1()
        .border_color(theme.border)
        .font_family(theme.mono_font_family.clone())
        .font_semibold()
        .text_xs()
        .text_color(theme.foreground)
        .whitespace_nowrap()
        .child(label.into())
        .into_any_element()
}

/// Render a single-line message where Markdown backtick spans (e.g. `` `[` `` and `` `]` ``)
/// receive distinct inline code / `<kbd>` background fills.
pub(crate) fn render_inline_code_row(text: &str, text_color: Hsla, cx: &App) -> AnyElement {
    let segments = parse_inline_code_segments(text);
    if !segments.iter().any(|(is_code, _)| *is_code) {
        return div()
            .whitespace_nowrap()
            .text_color(text_color)
            .child(SharedString::from(text.to_owned()))
            .into_any_element();
    }

    let mut row = h_flex().gap(px(2.)).items_center();
    for (is_code, seg) in segments {
        if is_code {
            row = row.child(render_kbd_chip(SharedString::from(seg.to_owned()), cx));
        } else {
            row = row.child(
                div()
                    .whitespace_nowrap()
                    .text_color(text_color)
                    .child(SharedString::from(seg.to_owned())),
            );
        }
    }
    row.into_any_element()
}

struct InlineCodeTooltip {
    text: SharedString,
}

impl Render for InlineCodeTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px_2()
            .py_1()
            .bg(theme.popover)
            .text_color(theme.popover_foreground)
            .border_1()
            .border_color(theme.border)
            .rounded(theme.radius)
            .shadow_md()
            .text_xs()
            .child(render_inline_code_row(
                self.text.as_ref(),
                theme.popover_foreground,
                cx,
            ))
    }
}

/// Build a floating tooltip view supporting Markdown-style `` `key` `` keycap chips.
pub(crate) fn build_inline_code_tooltip(
    text: impl Into<SharedString>,
    _window: &mut Window,
    cx: &mut App,
) -> AnyView {
    let text = text.into();
    cx.new(|_| InlineCodeTooltip { text }).into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolbarDensity {
    /// Wide pane: icons and text labels on all toolbar controls.
    Full,
    /// Medium pane: collapse right-side tool buttons to icon-only while keeping
    /// the Log | Term mode switcher labels visible.
    CompactTools,
    /// Split pane: collapse both the mode switcher and right-side tool buttons
    /// to icon-only so every action remains accessible without clipping.
    CompactAll,
    /// Narrow split pane: also collapse framing and connect buttons to icon-only.
    UltraCompact,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ToolbarLayout {
    density: ToolbarDensity,
    port_select_width: f32,
    baud_select_width: f32,
    visible_right_tools: usize,
}

impl ToolbarLayout {
    fn show_tool_labels(self) -> bool {
        self.density == ToolbarDensity::Full
    }

    fn show_mode_labels(self) -> bool {
        matches!(
            self.density,
            ToolbarDensity::Full | ToolbarDensity::CompactTools
        )
    }

    fn show_connection_labels(self) -> bool {
        self.density != ToolbarDensity::UltraCompact
    }

    fn show_mode_divider(self) -> bool {
        self.density != ToolbarDensity::UltraCompact
    }

    fn gap_px(self) -> f32 {
        match self.density {
            ToolbarDensity::Full => 6.0,
            ToolbarDensity::CompactTools | ToolbarDensity::CompactAll => 4.0,
            ToolbarDensity::UltraCompact => 2.0,
        }
    }

    fn padding_x_px(self) -> f32 {
        if self.density == ToolbarDensity::UltraCompact {
            6.0
        } else {
            8.0
        }
    }
}

/// Choose responsive toolbar density, selector widths, and overflow cutoff so split panes never clip controls.
fn compute_toolbar_layout(
    available_width: f32,
    desired_port_width: f32,
    framing_label: &str,
    connect_label: &str,
    t: &i18n::Strings,
) -> ToolbarLayout {
    // Before the first prepaint measurement, default to Full so single-pane startup does not flash.
    if available_width <= 0.0 {
        return ToolbarLayout {
            density: ToolbarDensity::Full,
            port_select_width: desired_port_width,
            baud_select_width: BAUD_SELECT_FULL_WIDTH,
            visible_right_tools: RIGHT_TOOL_COUNT,
        };
    }

    let framing_w = 26.0 + estimate_xs_text_width(framing_label);
    let connect_w = 28.0 + estimate_xs_text_width(connect_label);
    let mode_full_w = 12.0
        + (28.0 + estimate_xs_text_width(t.mode_log_label))
        + (28.0 + estimate_xs_text_width(t.mode_term_label))
        + (28.0 + estimate_xs_text_width(t.mode_hex_label));
    let mode_compact_w = 72.0;

    // Right-side tool cluster (11 items: TX, Transfer, QC, Search, Marker, Highlight, TS, Reconn, Follow, Logs, Clear).
    let right_tools_full_w = (26.0 + estimate_xs_text_width(t.tx_label))
        + (26.0 + estimate_xs_text_width(t.xfer_label))
        + (26.0 + estimate_xs_text_width(t.qc_label))
        + (14.0 + estimate_xs_text_width(t.ts_label))
        + (14.0 + estimate_xs_text_width(t.auto_reconn_label))
        + 6.0 * 20.0; // Search, Marker, Highlight, Follow, Open Logs, Clear
    let right_tools_icon_w = (RIGHT_TOOL_COUNT as f32) * 20.0;

    // Shared non-port chrome: outer px_2 (16) + status dot (7) + refresh (20) + divider (9) + safety margin + inter-item gaps.
    let base_full = 68.0 + 16.0 * 6.0;
    let base_compact = 56.0 + 16.0 * 4.0;

    let full_non_port =
        base_full + BAUD_SELECT_FULL_WIDTH + framing_w + connect_w + mode_full_w + right_tools_full_w;
    if available_width >= full_non_port + PORT_SELECT_MIN_WIDTH {
        let port_w = (available_width - full_non_port)
            .clamp(PORT_SELECT_MIN_WIDTH, desired_port_width)
            .floor();
        return ToolbarLayout {
            density: ToolbarDensity::Full,
            port_select_width: port_w,
            baud_select_width: BAUD_SELECT_FULL_WIDTH,
            visible_right_tools: RIGHT_TOOL_COUNT,
        };
    }

    let compact_tools_non_port = base_compact
        + BAUD_SELECT_COMPACT_WIDTH
        + framing_w
        + connect_w
        + mode_full_w
        + right_tools_icon_w;
    if available_width >= compact_tools_non_port + PORT_SELECT_COMPACT_MIN_WIDTH {
        let port_w = (available_width - compact_tools_non_port)
            .clamp(PORT_SELECT_COMPACT_MIN_WIDTH, desired_port_width)
            .floor();
        return ToolbarLayout {
            density: ToolbarDensity::CompactTools,
            port_select_width: port_w,
            baud_select_width: BAUD_SELECT_COMPACT_WIDTH,
            visible_right_tools: RIGHT_TOOL_COUNT,
        };
    }

    let compact_all_non_port = base_compact
        + BAUD_SELECT_COMPACT_ALL_WIDTH
        + framing_w
        + connect_w
        + mode_compact_w
        + right_tools_icon_w;
    if available_width >= compact_all_non_port + PORT_SELECT_COMPACT_MIN_WIDTH {
        let port_w = (available_width - compact_all_non_port)
            .clamp(PORT_SELECT_COMPACT_MIN_WIDTH, desired_port_width)
            .floor();
        return ToolbarLayout {
            density: ToolbarDensity::CompactAll,
            port_select_width: port_w,
            baud_select_width: BAUD_SELECT_COMPACT_ALL_WIDTH,
            visible_right_tools: RIGHT_TOOL_COUNT,
        };
    }

    // UltraCompact: shrink COM and Baud selectors first so every icon fits as long as possible;
    // when the pane is narrower still (e.g. quarter-screen split), overflow excess right tools into `...`.
    let gap = 2.0_f32;
    let icon_slot = 20.0 + gap;
    // outer px_1p5 (12) + dot (7) + refresh (20) + framing (20) + connect (20) + mode (72)
    // + 6 gaps around left/mode/spacer + safety buffer (4).
    let ultra_fixed = 12.0 + 7.0 + 20.0 + 20.0 + 20.0 + mode_compact_w + 6.0 * gap + 4.0;

    let min_for_all_tools = ultra_fixed
        + PORT_SELECT_ULTRA_MIN_WIDTH
        + BAUD_SELECT_ULTRA_MIN_WIDTH
        + (RIGHT_TOOL_COUNT as f32) * icon_slot;
    if available_width >= min_for_all_tools {
        let extra = available_width - min_for_all_tools;
        let baud_extra = (extra * 0.25).min(BAUD_SELECT_COMPACT_ALL_WIDTH - BAUD_SELECT_ULTRA_MIN_WIDTH);
        let baud_w = (BAUD_SELECT_ULTRA_MIN_WIDTH + baud_extra).floor();
        let port_extra = (extra - (baud_w - BAUD_SELECT_ULTRA_MIN_WIDTH)).max(0.0);
        let port_w = (PORT_SELECT_ULTRA_MIN_WIDTH + port_extra)
            .clamp(PORT_SELECT_ULTRA_MIN_WIDTH, desired_port_width)
            .floor();
        return ToolbarLayout {
            density: ToolbarDensity::UltraCompact,
            port_select_width: port_w,
            baud_select_width: baud_w,
            visible_right_tools: RIGHT_TOOL_COUNT,
        };
    }

    let remaining_for_tools =
        (available_width - ultra_fixed - PORT_SELECT_ULTRA_MIN_WIDTH - BAUD_SELECT_ULTRA_MIN_WIDTH)
            .max(0.0);
    // Reserve one icon slot for the `...` overflow button whenever not all tools fit directly.
    let visible_right_tools = ((remaining_for_tools - icon_slot).max(0.0) / icon_slot)
        .floor()
        .clamp(0.0, (RIGHT_TOOL_COUNT - 1) as f32) as usize;

    ToolbarLayout {
        density: ToolbarDensity::UltraCompact,
        port_select_width: PORT_SELECT_ULTRA_MIN_WIDTH,
        baud_select_width: BAUD_SELECT_ULTRA_MIN_WIDTH,
        visible_right_tools,
    }
}

fn populate_transfer_menu(
    menu: PopupMenu,
    panel_entity: Entity<SessionPanel>,
    cx: &App,
) -> PopupMenu {
    let t = i18n::t(cx);
    let (is_connected, busy) = {
        let p = panel_entity.read(cx);
        (
            matches!(p.session.status(), SessionStatus::Connected),
            p.session.is_transferring(),
        )
    };
    let disabled = !is_connected || busy;

    let p_raw = panel_entity.clone();
    let p1 = panel_entity.clone();
    let p2 = panel_entity.clone();
    let p3 = panel_entity.clone();
    let p4 = panel_entity.clone();
    let p5 = panel_entity.clone();

    let mut menu = menu
        .item(
            PopupMenuItem::new(t.xfer_send_raw)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    p_raw.update(cx, |this, cx| {
                        this.prompt_send_raw_file(window, cx);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t.xfer_send_ymodem)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    p1.update(cx, |this, cx| {
                        this.prompt_send_file(TransferProtocol::Ymodem, window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(t.xfer_send_xmodem_1k)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    p2.update(cx, |this, cx| {
                        this.prompt_send_file(TransferProtocol::Xmodem1k, window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(t.xfer_send_xmodem)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    p3.update(cx, |this, cx| {
                        this.prompt_send_file(TransferProtocol::Xmodem, window, cx);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t.xfer_recv_ymodem)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    p4.update(cx, |this, cx| {
                        this.prompt_receive_file(TransferProtocol::Ymodem, window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(t.xfer_recv_xmodem)
                .disabled(disabled)
                .on_click(move |_, window, cx| {
                    p5.update(cx, |this, cx| {
                        this.prompt_receive_file(TransferProtocol::Xmodem, window, cx);
                    });
                }),
        );

    if busy {
        let p_cancel = panel_entity;
        menu = menu.separator().item(
            PopupMenuItem::new(t.xfer_cancel).on_click(move |_, window, cx| {
                p_cancel.update(cx, |this, cx| {
                    this.cancel_file_transfer(window, cx);
                });
            }),
        );
    }

    menu
}

fn populate_highlight_menu(
    mut menu: PopupMenu,
    panel_entity: Entity<SessionPanel>,
    cx: &App,
) -> PopupMenu {
    let t = i18n::t(cx);
    let profiles = panel_entity.read(cx).highlight_profiles.clone();
    let current_id = panel_entity.read(cx).active_highlight_id.clone();

    let mut added_ext_sep = false;
    for profile in profiles {
        if !profile.is_builtin && !added_ext_sep {
            menu = menu.separator();
            added_ext_sep = true;
        }
        let label = SessionPanel::highlight_profile_display_name(&profile, t);
        let checked = profile.id == current_id;
        let pid = profile.id.clone();
        let target = panel_entity.clone();
        menu = menu.item(PopupMenuItem::new(label).checked(checked).on_click(
            move |_, window, cx| {
                let pid = pid.clone();
                target.update(cx, |this, cx| {
                    this.select_highlight_profile(pid, window, cx);
                });
            },
        ));
    }

    let reload_target = panel_entity.clone();
    let open_target = panel_entity;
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
}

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

/// Render the per-session connection toolbar (Port, Baud, Framing, Connect, TX/Search, TS, Reconn, Follow),
/// or a clean read-only file-viewer toolbar when browsing an offline historical `.log` file.
pub fn render_session_toolbar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> AnyElement {
    if panel.is_read_only_viewer() {
        return render_readonly_log_toolbar(panel, cx);
    }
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
    let desired_port_width = compute_port_select_width(selected_port.as_ref());
    let layout = compute_toolbar_layout(
        panel.toolbar_width,
        desired_port_width,
        &framing_label,
        if is_active { t.disconnect } else { t.connect },
        t,
    );
    let port_select_width = layout.port_select_width;
    let baud_select_width = layout.baud_select_width;
    let show_conn_labels = layout.show_connection_labels();
    let show_mode_labels = layout.show_mode_labels();
    let show_tool_labels = layout.show_tool_labels();

    let port_menu_width = {
        let catalog = crate::ui::port_catalog::global(cx);
        let cat = catalog.read(cx);
        px(compute_port_menu_width(
            desired_port_width,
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
            .when(show_conn_labels, |btn| btn.child(t.disconnect))
            .when(!show_conn_labels, |btn| btn.tooltip(t.disconnect))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_connection(window, cx);
            }))
    } else if selected_port.is_none() {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .primary()
            .disabled(true)
            .icon(IconName::Play)
            .when(show_conn_labels, |btn| btn.label(t.connect))
            .tooltip(t.connect_no_port_tooltip)
    } else if port_busy_by_other {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .primary()
            .disabled(true)
            .icon(IconName::Play)
            .when(show_conn_labels, |btn| btn.label(t.connect))
            .tooltip(t.connect_port_busy_tooltip)
    } else {
        Button::new(("connect-btn", id_prefix))
            .xsmall()
            .primary()
            .icon(IconName::Play)
            .when(show_conn_labels, |btn| btn.label(t.connect))
            .when(!show_conn_labels, |btn| btn.tooltip(t.connect))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_connection(window, cx);
            }))
    };

    let framing_tooltip = if show_conn_labels {
        SharedString::new_static(if panel.serial_params_open {
            t.framing_hide_tooltip
        } else {
            t.framing_show_tooltip
        })
    } else {
        SharedString::from(format!(
            "{} — {}",
            framing_label,
            if panel.serial_params_open {
                t.framing_hide_tooltip
            } else {
                t.framing_show_tooltip
            }
        ))
    };
    let framing_btn = if panel.serial_params_open {
        Button::new(("framing-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::Settings2)
            .when(show_conn_labels, |btn| btn.label(framing_label.clone()))
            .tooltip(framing_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_serial_params_bar(window, cx);
            }))
    } else {
        Button::new(("framing-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::Settings2)
            .when(show_conn_labels, |btn| btn.label(framing_label.clone()))
            .tooltip(framing_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_serial_params_bar(window, cx);
            }))
    };

    let active_segment_variant = ButtonCustomVariant::new(cx)
        .color(theme.background)
        .foreground(theme.foreground)
        .hover(theme.background)
        .active(theme.background)
        .shadow(true);

    let inactive_segment_variant = ButtonCustomVariant::new(cx)
        .color(theme.transparent)
        .foreground(theme.muted_foreground)
        .hover(theme.secondary_hover.opacity(0.6))
        .active(theme.secondary_active.opacity(0.6))
        .shadow(false);

    let is_log_mode = panel.view_mode == SessionViewMode::Log;
    let is_term_mode = panel.view_mode == SessionViewMode::Terminal;
    let is_hex_mode = panel.view_mode == SessionViewMode::Hex;

    let log_mode_btn = {
        let btn = Button::new(("mode-log-btn", id_prefix))
            .xsmall()
            .when(show_mode_labels, |btn| btn.px_1p5().label(t.mode_log_label))
            .icon(Icon::default().data(LOGS_ICON_SVG))
            .tooltip(t.mode_log_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_view_mode(SessionViewMode::Log, window, cx);
            }));
        if is_log_mode {
            btn.custom(active_segment_variant)
        } else {
            btn.custom(inactive_segment_variant)
        }
    };

    let term_mode_btn = {
        let btn = Button::new(("mode-term-btn", id_prefix))
            .xsmall()
            .when(show_mode_labels, |btn| btn.px_1p5().label(t.mode_term_label))
            .icon(IconName::SquareTerminal)
            .tooltip(t.mode_term_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_view_mode(SessionViewMode::Terminal, window, cx);
            }));
        if is_term_mode {
            btn.info()
        } else {
            btn.custom(inactive_segment_variant)
        }
    };

    let hex_mode_btn = {
        let btn = Button::new(("mode-hex-btn", id_prefix))
            .xsmall()
            .when(show_mode_labels, |btn| btn.px_1p5().label(t.mode_hex_label))
            .icon(Icon::default().data(HEX_ICON_SVG))
            .tooltip(t.mode_hex_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_view_mode(SessionViewMode::Hex, window, cx);
            }));
        if is_hex_mode {
            btn.custom(active_segment_variant)
        } else {
            btn.custom(inactive_segment_variant)
        }
    };

    let mode_switcher = h_flex()
        .items_center()
        .p(px(2.))
        .gap(px(2.))
        .rounded(theme.radius)
        .bg(theme.tab_bar_segmented)
        .border_1()
        .border_color(theme.border)
        .child(log_mode_btn)
        .child(term_mode_btn)
        .child(hex_mode_btn);

    let tx_toggle_btn = if panel.tx_bar_open {
        Button::new(("tx-toggle-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(Icon::default().data(TX_SEND_ICON_SVG))
            .when(show_tool_labels, |btn| btn.label(t.tx_label))
            .tooltip(t.tx_hide_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_bar(window, cx);
            }))
    } else {
        Button::new(("tx-toggle-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(Icon::default().data(TX_SEND_ICON_SVG))
            .when(show_tool_labels, |btn| btn.label(t.tx_label))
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
            .when(show_tool_labels, |btn| btn.label(t.xfer_label))
            .tooltip(t.xfer_not_connected_tooltip)
            .into_any_element()
    } else {
        let btn = Button::new(("xfer-menu-btn", id_prefix))
            .xsmall()
            .icon(Icon::default().data(TRANSFER_ICON_SVG))
            .when(show_tool_labels, |btn| btn.label(t.xfer_label))
            .tooltip(t.xfer_tooltip);
        let btn = if is_transferring {
            btn.info()
        } else {
            btn.ghost()
        };
        btn.dropdown_menu(move |menu: PopupMenu, _window, cx| {
            populate_transfer_menu(menu, xfer_panel_entity.clone(), cx)
        })
        .anchor(Anchor::TopRight)
        .into_any_element()
    };

    let qc_toggle_btn = if panel.quick_commands_open {
        Button::new(("qc-toggle-btn", id_prefix))
            .xsmall()
            .secondary()
            .icon(IconName::PanelRightOpen)
            .when(show_tool_labels, |btn| btn.label(t.qc_label))
            .tooltip(t.qc_hide_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_quick_commands_drawer(window, cx);
            }))
    } else {
        Button::new(("qc-toggle-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::PanelRight)
            .when(show_tool_labels, |btn| btn.label(t.qc_label))
            .tooltip(t.qc_show_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_quick_commands_drawer(window, cx);
            }))
    };

    let ts_btn = {
        let ts_mode = panel.timestamp_mode;
        let label = match ts_mode {
            TimestampMode::Delta => t.ts_delta_label,
            TimestampMode::Absolute | TimestampMode::Off => t.ts_label,
        };
        let btn = Button::new(("ts-btn", id_prefix))
            .xsmall()
            .when(show_tool_labels, |btn| btn.label(label))
            .when(!show_tool_labels, |btn| {
                btn.icon(Icon::default().data(CLOCK_ICON_SVG))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_timestamp_prefix(window, cx);
            }));
        match ts_mode {
            TimestampMode::Absolute => btn.secondary().tooltip(t.ts_on_tooltip),
            TimestampMode::Delta => btn.info().tooltip(t.ts_delta_tooltip),
            TimestampMode::Off => btn.ghost().tooltip(t.ts_off_tooltip),
        }
    };

    let reconn_btn = {
        let btn = Button::new(("reconn-btn", id_prefix))
            .xsmall()
            .when(show_tool_labels, |btn| btn.label(t.auto_reconn_label))
            .when(!show_tool_labels, |btn| {
                btn.icon(Icon::default().data(RECONNECT_ICON_SVG))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_auto_reconnect(window, cx);
            }));
        if panel.session.auto_reconnect() {
            btn.secondary().tooltip(t.auto_reconn_on_tooltip)
        } else {
            btn.ghost().tooltip(t.auto_reconn_off_tooltip)
        }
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
        SessionViewMode::Log | SessionViewMode::Hex => (t.search_hide_tooltip, t.search_show_tooltip),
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

    let has_capture = panel.session.has_capture();
    let marker_tip = if !has_capture {
        t.marker_disabled_tooltip
    } else if is_term_mode {
        t.term_marker_tooltip
    } else {
        t.marker_tooltip
    };
    let marker_btn = {
        let inner = if panel.marker_bar_open {
            Button::new(("marker-btn", id_prefix))
                .xsmall()
                .secondary()
                .icon(Icon::default().data(MARKER_ICON_SVG))
                .disabled(!has_capture)
                .on_click(cx.listener(|this, _, window, cx| {
                    if window.modifiers().shift {
                        this.toggle_marker_bar(window, cx);
                    } else {
                        this.insert_quick_marker(None, window, cx);
                    }
                }))
        } else {
            Button::new(("marker-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(Icon::default().data(MARKER_ICON_SVG))
                .disabled(!has_capture)
                .on_click(cx.listener(|this, _, window, cx| {
                    if window.modifiers().shift {
                        this.toggle_marker_bar(window, cx);
                    } else {
                        this.insert_quick_marker(None, window, cx);
                    }
                }))
        };
        div()
            .id(("marker-btn-wrap", id_prefix))
            .tooltip(move |window, cx| build_inline_code_tooltip(marker_tip, window, cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    if this.session.has_capture() {
                        cx.stop_propagation();
                        this.toggle_marker_bar(window, cx);
                    }
                }),
            )
            .child(inner)
            .into_any_element()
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
        btn.dropdown_menu(move |menu: PopupMenu, _window, cx| {
            populate_highlight_menu(menu, highlight_panel_entity.clone(), cx)
        })
        .anchor(Anchor::TopRight)
    };

    let logs_dir_display = panel.session.log_dir().display().to_string();
    let rotate_mb = panel.log_rotate_mb;
    let open_logs_tip = match i18n::lang(cx) {
        i18n::Language::Zh => {
            let split_desc = if rotate_mb == 0 {
                String::from("关闭")
            } else {
                format!("{rotate_mb} MB")
            };
            SharedString::from(format!(
                "{}（当前: {logs_dir_display}；自动分片: {split_desc}）",
                t.open_logs_tooltip
            ))
        }
        i18n::Language::En => {
            let split_desc = if rotate_mb == 0 {
                String::from("Off")
            } else {
                format!("{rotate_mb} MB")
            };
            SharedString::from(format!(
                "{} (Current: {logs_dir_display}; Auto Split: {split_desc})",
                t.open_logs_tooltip
            ))
        }
    };
    let open_logs_btn = Button::new(("open-logs-btn", id_prefix))
        .xsmall()
        .ghost()
        .icon(IconName::FolderOpen)
        .tooltip(open_logs_tip)
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_logs_folder(window, cx);
        }))
        .into_any_element();

    let clear_btn = Button::new(("clear-btn", id_prefix))
        .xsmall()
        .ghost()
        .icon(IconName::Delete)
        .tooltip(t.clear_tooltip)
        .on_click(cx.listener(|this, _, window, cx| {
            this.clear_logs(window, cx);
        }));

    let visible_right_tools = layout.visible_right_tools;
    let right_tool_elements = [
        tx_toggle_btn.into_any_element(),
        transfer_btn,
        qc_toggle_btn.into_any_element(),
        search_toggle_btn.into_any_element(),
        marker_btn,
        highlight_btn.into_any_element(),
        ts_btn.into_any_element(),
        reconn_btn.into_any_element(),
        follow_btn.into_any_element(),
        open_logs_btn,
        clear_btn.into_any_element(),
    ];

    let overflow_btn = (visible_right_tools < RIGHT_TOOL_COUNT).then(|| {
        let overflow_entity = cx.entity().clone();
        Button::new(("toolbar-overflow-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::Ellipsis)
            .tooltip(t.toolbar_more_tooltip)
            .dropdown_menu(move |mut menu: PopupMenu, window, cx| {
                let t = i18n::t(cx);
                let (tx_open, qc_open, search_open, has_cap, ts_mode, reconn_on, follow_on) = {
                    let p = overflow_entity.read(cx);
                    (
                        p.tx_bar_open,
                        p.quick_commands_open,
                        p.search_bar_open,
                        p.session.has_capture(),
                        p.timestamp_mode,
                        p.session.auto_reconnect(),
                        p.auto_scroll,
                    )
                };

                if visible_right_tools == 0 {
                    let p = overflow_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.tx_label)
                            .checked(tx_open)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| this.toggle_tx_bar(window, cx));
                            }),
                    );
                }
                if visible_right_tools <= 1 {
                    let p = overflow_entity.clone();
                    menu = menu.submenu(t.xfer_label, window, cx, move |sub, _w, cx| {
                        populate_transfer_menu(sub, p.clone(), cx)
                    });
                }
                if visible_right_tools <= 2 {
                    let p = overflow_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.qc_label)
                            .checked(qc_open)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| {
                                    this.toggle_quick_commands_drawer(window, cx)
                                });
                            }),
                    );
                }
                if visible_right_tools <= 3 {
                    let p = overflow_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.toolbar_search_label)
                            .checked(search_open)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| this.toggle_search_bar(window, cx));
                            }),
                    );
                }
                if visible_right_tools <= 4 {
                    let p = overflow_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.toolbar_marker_label)
                            .disabled(!has_cap)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| {
                                    this.insert_quick_marker(None, window, cx);
                                });
                            }),
                    );
                }
                if visible_right_tools <= 5 {
                    let p = overflow_entity.clone();
                    menu =
                        menu.submenu(t.highlight_tooltip_prefix, window, cx, move |sub, _w, cx| {
                            populate_highlight_menu(sub, p.clone(), cx)
                        });
                }
                if visible_right_tools <= 6 {
                    let p = overflow_entity.clone();
                    let ts_item_label = match ts_mode {
                        TimestampMode::Delta => format!("{} ({})", t.ts_label, t.ts_delta_label),
                        TimestampMode::Absolute | TimestampMode::Off => t.ts_label.to_owned(),
                    };
                    menu = menu.item(
                        PopupMenuItem::new(ts_item_label)
                            .checked(ts_mode != TimestampMode::Off)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| this.toggle_timestamp_prefix(window, cx));
                            }),
                    );
                }
                if visible_right_tools <= 7 {
                    let p = overflow_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.auto_reconn_label)
                            .checked(reconn_on)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| this.toggle_auto_reconnect(window, cx));
                            }),
                    );
                }
                if visible_right_tools <= 8 {
                    let p = overflow_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t.toolbar_follow_label)
                            .checked(follow_on)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| this.toggle_auto_scroll(window, cx));
                            }),
                    );
                }
                if visible_right_tools <= 9 {
                    let p = overflow_entity.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(t.toolbar_open_logs_label)
                            .icon(IconName::FolderOpen)
                            .on_click(move |_, window, cx| {
                                p.update(cx, |this, cx| this.open_logs_folder(window, cx));
                            }),
                    );
                }
                if visible_right_tools <= 10 {
                    let p = overflow_entity.clone();
                    menu = menu.item(PopupMenuItem::new(t.toolbar_clear_label).on_click(
                        move |_, window, cx| {
                            p.update(cx, |this, cx| this.clear_logs(window, cx));
                        },
                    ));
                }

                menu
            })
            .anchor(Anchor::TopRight)
    });

    let width_panel_entity = cx.entity().clone();
    h_flex()
        .relative()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .h(px(36.))
        .px(px(layout.padding_x_px()))
        .gap(px(layout.gap_px()))
        .items_center()
        .bg(theme.title_bar)
        .border_b_1()
        .border_color(theme.border)
        .on_prepaint(move |bounds, window, cx| {
            let width = f32::from(bounds.size.width);
            if width > 0.0 && (width_panel_entity.read(cx).toolbar_width - width).abs() >= 2.0 {
                let entity = width_panel_entity.clone();
                window.on_next_frame(move |_, cx| {
                    entity.update(cx, |this, cx| {
                        if (this.toolbar_width - width).abs() >= 2.0 {
                            this.toolbar_width = width;
                            cx.notify();
                        }
                    });
                });
            }
        })
        .child(div().size(px(7.)).flex_shrink_0().rounded_full().bg(status_dot_color))
        .child(
            div().w(px(port_select_width)).flex_shrink_0().child(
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
                .w(px(baud_select_width))
                .flex_shrink_0()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.cancel_custom_baud_edit(window, cx);
                    }
                }))
                .child(Input::new(&panel.baud_input).xsmall())
                .into_any_element()
        } else {
            let mut baud_wrapper = div().w(px(baud_select_width)).flex_shrink_0();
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
        .child(mode_switcher)
        .when(layout.show_mode_divider(), |row| {
            row.child(div().w(px(1.)).h(px(14.)).mx_0p5().bg(theme.border))
        })
        .children(right_tool_elements.into_iter().take(visible_right_tools))
        .children(overflow_btn)
        .into_any_element()
}

/// Compact read-only toolbar for offline historical `.log` file viewer tabs.
fn render_readonly_log_toolbar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> AnyElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let zh = i18n::lang(cx) == i18n::Language::Zh;
    let id_prefix = panel.panel_uid;
    let show_labels = panel.toolbar_width <= 0.0 || panel.toolbar_width >= 620.0;

    let file_path = panel.session.read_only_file_path();
    let file_name: SharedString = file_path
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .map(|s| SharedString::from(s.to_owned()))
        .unwrap_or_else(|| SharedString::new_static("capture.log"));
    let full_path_tip: SharedString = file_path
        .map(|p| SharedString::from(p.display().to_string()))
        .unwrap_or_else(|| file_name.clone());

    let active_segment_variant = ButtonCustomVariant::new(cx)
        .color(theme.background)
        .foreground(theme.foreground)
        .hover(theme.background)
        .active(theme.background)
        .shadow(true);
    let inactive_segment_variant = ButtonCustomVariant::new(cx)
        .color(theme.transparent)
        .foreground(theme.muted_foreground)
        .hover(theme.secondary_hover.opacity(0.6))
        .active(theme.secondary_active.opacity(0.6))
        .shadow(false);

    let is_log_mode = panel.view_mode == SessionViewMode::Log;
    let is_hex_mode = panel.view_mode == SessionViewMode::Hex;

    let log_mode_btn = {
        let btn = Button::new(("ro-mode-log-btn", id_prefix))
            .xsmall()
            .when(show_labels, |btn| btn.px_1p5().label(t.mode_log_label))
            .icon(Icon::default().data(LOGS_ICON_SVG))
            .tooltip(t.mode_log_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_view_mode(SessionViewMode::Log, window, cx);
            }));
        if is_log_mode {
            btn.custom(active_segment_variant)
        } else {
            btn.custom(inactive_segment_variant)
        }
    };
    let hex_mode_btn = {
        let btn = Button::new(("ro-mode-hex-btn", id_prefix))
            .xsmall()
            .when(show_labels, |btn| btn.px_1p5().label(t.mode_hex_label))
            .icon(Icon::default().data(HEX_ICON_SVG))
            .tooltip(t.mode_hex_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.set_view_mode(SessionViewMode::Hex, window, cx);
            }));
        if is_hex_mode {
            btn.custom(active_segment_variant)
        } else {
            btn.custom(inactive_segment_variant)
        }
    };
    let mode_switcher = h_flex()
        .flex_shrink_0()
        .items_center()
        .p(px(2.))
        .gap(px(2.))
        .rounded(theme.radius)
        .bg(theme.tab_bar_segmented)
        .border_1()
        .border_color(theme.border)
        .child(log_mode_btn)
        .child(hex_mode_btn);

    let search_tip = if panel.search_bar_open {
        t.search_hide_tooltip
    } else {
        t.search_show_tooltip
    };
    let search_btn = {
        let btn = Button::new(("ro-search-btn", id_prefix))
            .xsmall()
            .icon(IconName::Search)
            .tooltip(search_tip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_bar(window, cx);
            }));
        if panel.search_bar_open {
            btn.secondary()
        } else {
            btn.ghost()
        }
    };

    let active_highlight = panel.active_highlight_profile();
    let hl_name = SessionPanel::highlight_profile_display_name(&active_highlight, t);
    let hl_custom = !active_highlight.is_builtin;
    let hl_entity = cx.entity().clone();
    let highlight_btn = {
        let btn = Button::new(("ro-highlight-btn", id_prefix))
            .xsmall()
            .icon(IconName::Palette)
            .tooltip(SharedString::from(format!(
                "{}: {hl_name}",
                t.highlight_tooltip_prefix
            )));
        let btn = if hl_custom { btn.secondary() } else { btn.ghost() };
        btn.dropdown_menu(move |menu: PopupMenu, _window, cx| {
            populate_highlight_menu(menu, hl_entity.clone(), cx)
        })
        .anchor(Anchor::TopRight)
    };

    let ts_btn = {
        let ts_mode = panel.timestamp_mode;
        let label = match ts_mode {
            TimestampMode::Delta => t.ts_delta_label,
            TimestampMode::Absolute | TimestampMode::Off => t.ts_label,
        };
        let btn = Button::new(("ro-ts-btn", id_prefix))
            .xsmall()
            .when(show_labels, |btn| btn.label(label))
            .when(!show_labels, |btn| {
                btn.icon(Icon::default().data(CLOCK_ICON_SVG))
            })
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_timestamp_prefix(window, cx);
            }));
        match ts_mode {
            TimestampMode::Absolute => btn.secondary().tooltip(t.ts_on_tooltip),
            TimestampMode::Delta => btn.info().tooltip(t.ts_delta_tooltip),
            TimestampMode::Off => btn.ghost().tooltip(t.ts_off_tooltip),
        }
    };

    let reveal_btn = Button::new(("ro-reveal-btn", id_prefix))
        .xsmall()
        .ghost()
        .icon(IconName::FolderOpen)
        .tooltip(if zh {
            "在文件管理器中定位该日志文件"
        } else {
            "Reveal log file in file explorer"
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.open_logs_folder(window, cx);
        }));

    let reload_btn = Button::new(("ro-reload-btn", id_prefix))
        .xsmall()
        .ghost()
        .icon(IconName::RefreshCw)
        .tooltip(if zh {
            "重新索引并加载该日志文件（文件被外部追加时可用）"
        } else {
            "Reload and re-index this log file from disk"
        })
        .on_click(cx.listener(|this, _, window, cx| {
            this.reload_readonly_log(window, cx);
        }));

    let width_panel_entity = cx.entity().clone();
    h_flex()
        .relative()
        .w_full()
        .min_w_0()
        .overflow_hidden()
        .h(px(36.))
        .px_2()
        .gap_1p5()
        .items_center()
        .bg(theme.title_bar)
        .border_b_1()
        .border_color(theme.border)
        .on_prepaint(move |bounds, window, cx| {
            let width = f32::from(bounds.size.width);
            if width > 0.0 && (width_panel_entity.read(cx).toolbar_width - width).abs() >= 2.0 {
                let entity = width_panel_entity.clone();
                window.on_next_frame(move |_, cx| {
                    entity.update(cx, |this, cx| {
                        if (this.toolbar_width - width).abs() >= 2.0 {
                            this.toolbar_width = width;
                            cx.notify();
                        }
                    });
                });
            }
        })
        .child(
            div()
                .flex_shrink_0()
                .px_1p5()
                .py(px(1.))
                .rounded(px(4.))
                .bg(theme.info.opacity(0.16))
                .border_1()
                .border_color(theme.info.opacity(0.35))
                .text_xs()
                .font_semibold()
                .text_color(theme.info)
                .child(if zh { "只读" } else { "RO" }),
        )
        .child(
            div()
                .id(("ro-file-name", id_prefix))
                .min_w_0()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .font_family(theme.mono_font_family.clone())
                .text_xs()
                .font_medium()
                .text_color(theme.foreground)
                .tooltip(move |window, cx| Tooltip::new(full_path_tip.clone()).build(window, cx))
                .child(file_name),
        )
        .child(reload_btn)
        .child(mode_switcher)
        .child(div().w(px(1.)).h(px(14.)).mx_0p5().bg(theme.border))
        .child(search_btn)
        .child(highlight_btn)
        .child(ts_btn)
        .child(reveal_btn)
        .into_any_element()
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
                let bps = xfer.bytes_transferred as f64 / secs;
                if bps >= 1024.0 {
                    format!("{:.1} KiB/s", bps / 1024.0)
                } else {
                    format!("{bps:.0} B/s")
                }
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

/// Render the inline staging bar for paced Raw File transmission (`Line` or `Chunk` + delay ms).
pub fn render_raw_send_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let Some(path) = &panel.raw_send_path else {
        return h_flex().into_any_element();
    };
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let file_chip_label = format!(
        "{file_name} ({})",
        format_bytes(panel.raw_send_file_size)
    );
    let is_chunk = panel.raw_send_chunk_mode;
    let mode_label = if is_chunk {
        t.raw_mode_chunk_label
    } else {
        t.raw_mode_line_label
    };
    let eol_label = match panel.raw_send_eol {
        RawLineEnding::AsIs => t.raw_eol_asis_label,
        other => other.label(),
    };
    let delay_unit = if is_chunk {
        t.raw_delay_chunk_unit
    } else {
        t.raw_delay_line_unit
    };
    let can_send = matches!(panel.session.status(), SessionStatus::Connected)
        && !panel.session.is_transferring();

    let mut bar = h_flex()
        .w_full()
        .h(px(34.))
        .px_2()
        .gap_1p5()
        .items_center()
        .bg(theme.info.opacity(if theme.is_dark() { 0.09 } else { 0.06 }))
        .border_b_1()
        .border_color(theme.info.opacity(0.35))
        .text_xs()
        .text_color(theme.muted_foreground)
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_raw_send_bar(window, cx);
            }
        }))
        .child(
            div()
                .px_1p5()
                .py_0p5()
                .rounded(px(4.))
                .bg(theme.info.opacity(0.18))
                .font_semibold()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.info)
                .child("RAW ↑"),
        )
        .child(
            Button::new(("raw-pick-file-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::FolderOpen)
                .label(file_chip_label)
                .tooltip(t.raw_pick_other_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.prompt_send_raw_file(window, cx);
                })),
        )
        .child(div().w(px(1.)).h(px(14.)).bg(theme.border))
        .child(
            Button::new(("raw-mode-btn", id_prefix))
                .xsmall()
                .secondary()
                .label(mode_label)
                .tooltip(t.raw_mode_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_raw_send_mode(window, cx);
                })),
        );

    if is_chunk {
        bar = bar
            .child(div().whitespace_nowrap().child(t.raw_chunk_label))
            .child(
                div()
                    .w(px(58.))
                    .child(Input::new(&panel.raw_send_chunk_input).xsmall()),
            )
            .child(
                div()
                    .font_family(theme.mono_font_family.clone())
                    .child("B"),
            );
    } else {
        bar = bar.child(
            Button::new(("raw-eol-btn", id_prefix))
                .xsmall()
                .secondary()
                .label(eol_label)
                .tooltip(t.raw_eol_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.cycle_raw_send_eol(window, cx);
                })),
        );
    }

    bar.child(div().whitespace_nowrap().child(t.raw_delay_label))
        .child(
            div()
                .w(px(58.))
                .child(Input::new(&panel.raw_send_delay_input).xsmall()),
        )
        .child(div().whitespace_nowrap().child(delay_unit))
        .child(
            Button::new(("raw-start-send-btn", id_prefix))
                .xsmall()
                .primary()
                .label(t.raw_start_send_label)
                .disabled(!can_send)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.confirm_start_raw_send(window, cx);
                })),
        )
        .child(div().flex_1())
        .child(
            div()
                .id(("raw-close-wrap", id_prefix))
                .tooltip(move |window, cx| {
                    build_inline_code_tooltip(t.raw_close_tooltip, window, cx)
                })
                .child(
                    Button::new(("raw-close-btn", id_prefix))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_raw_send_bar(window, cx);
                        })),
                ),
        )
        .into_any_element()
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

/// Render a dismissible amber alert banner when a watchdog/alert Auto-Trigger fires.
pub fn render_trigger_alert_banner(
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
        .bg(theme.warning.opacity(0.16))
        .border_b_1()
        .border_color(theme.warning.opacity(0.5))
        .text_xs()
        .text_color(theme.foreground)
        .child(
            Icon::new(IconName::TriangleAlert)
                .size(px(14.))
                .text_color(theme.warning),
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
            Button::new(("trg-alert-close-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::Close)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_trigger_alert(window, cx);
                })),
        )
}

/// Render the collapsible serial framing parameters bar (DataBits, Parity, StopBits, FlowControl,
/// plus DTR / RTS output toggles and live CTS / DSR / DCD / RI input signal indicators).
pub fn render_serial_params_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let is_active = panel.session.is_active();
    let framing = panel.selected_framing(cx);
    let hw_flow = framing.flow_control == serialport::FlowControl::Hardware;
    let modem_lines = panel.session.modem_lines();
    let modem_signals = panel.session.modem_signals();

    let dtr_dot_color = if modem_lines.dtr {
        theme.success
    } else {
        theme.muted_foreground.opacity(0.35)
    };
    let dtr_btn = {
        let btn = Button::new(("modem-dtr-btn", id_prefix))
            .xsmall()
            .tooltip(if modem_lines.dtr {
                t.dtr_on_tooltip
            } else {
                t.dtr_off_tooltip
            })
            .child(div().size(px(6.)).rounded_full().bg(dtr_dot_color))
            .child(div().font_family(theme.mono_font_family.clone()).child("DTR"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_dtr(window, cx);
            }));
        if modem_lines.dtr {
            btn.secondary()
        } else {
            btn.ghost()
        }
    };

    let rts_dot_color = if !hw_flow && modem_lines.rts {
        theme.success
    } else {
        theme.muted_foreground.opacity(0.35)
    };
    let rts_btn = {
        let btn = Button::new(("modem-rts-btn", id_prefix))
            .xsmall()
            .disabled(hw_flow)
            .tooltip(if hw_flow {
                t.rts_hw_flow_tooltip
            } else if modem_lines.rts {
                t.rts_on_tooltip
            } else {
                t.rts_off_tooltip
            })
            .child(div().size(px(6.)).rounded_full().bg(rts_dot_color))
            .child(div().font_family(theme.mono_font_family.clone()).child("RTS"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_rts(window, cx);
            }));
        if !hw_flow && modem_lines.rts {
            btn.secondary()
        } else {
            btn.ghost()
        }
    };

    let signal_badge = |label: &'static str, state: Option<bool>| {
        let (dot_color, text_color, is_high) = match state {
            Some(true) => (theme.success, theme.foreground, true),
            Some(false) => (
                theme.muted_foreground.opacity(0.32),
                theme.muted_foreground.opacity(0.72),
                false,
            ),
            None => (
                theme.muted_foreground.opacity(0.22),
                theme.muted_foreground.opacity(0.48),
                false,
            ),
        };
        let mut badge = h_flex()
            .gap_1()
            .items_center()
            .font_family(theme.mono_font_family.clone())
            .text_color(text_color)
            .child(div().size(px(6.)).rounded_full().bg(dot_color))
            .child(label);
        if is_high {
            badge = badge.font_semibold();
        }
        badge
    };

    let inputs_tooltip = t.modem_inputs_tooltip;
    let inputs_group = h_flex()
        .id(("modem-inputs-group", id_prefix))
        .px_1p5()
        .h(px(22.))
        .gap_2()
        .items_center()
        .rounded(px(4.))
        .bg(theme.background.opacity(0.65))
        .border_1()
        .border_color(theme.border)
        .tooltip(move |window, cx| Tooltip::new(inputs_tooltip).build(window, cx))
        .child(signal_badge("CTS", modem_signals.map(|s| s.cts)))
        .child(signal_badge("DSR", modem_signals.map(|s| s.dsr)))
        .child(signal_badge("DCD", modem_signals.map(|s| s.dcd)))
        .child(signal_badge("RI", modem_signals.map(|s| s.ri)));

    let framing_controls = h_flex()
        .gap_1p5()
        .items_center()
        .child(div().font_medium().child(t.data_bits))
        .child(
            div().w(px(60.)).child(
                Select::new(&panel.data_bits_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().font_medium().child(t.parity))
        .child(
            div().w(px(78.)).child(
                Select::new(&panel.parity_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().font_medium().child(t.stop_bits))
        .child(
            div().w(px(60.)).child(
                Select::new(&panel.stop_bits_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        )
        .child(div().font_medium().child(t.flow_control))
        .child(
            div().w(px(102.)).child(
                Select::new(&panel.flow_control_select)
                    .xsmall()
                    .disabled(is_active),
            ),
        );

    let modem_controls = h_flex()
        .gap_1()
        .items_center()
        .child(dtr_btn)
        .child(rts_btn)
        .child(inputs_group);

    let hint_text = if is_active {
        t.framing_locked_hint
    } else {
        t.framing_next_hint
    };

    let stack_two_rows = panel.toolbar_width > 0.0 && panel.toolbar_width < 820.0;

    if stack_two_rows {
        let mut row2 = h_flex()
            .w_full()
            .h(px(28.))
            .gap_2()
            .items_center()
            .child(modem_controls)
            .child(div().flex_1());
        if panel.toolbar_width >= 540.0 {
            row2 = row2.child(
                div()
                    .whitespace_nowrap()
                    .text_color(theme.muted_foreground.opacity(0.8))
                    .child(hint_text),
            );
        }
        v_flex()
            .w_full()
            .px_2()
            .py_1()
            .gap_1()
            .bg(theme.secondary.opacity(0.8))
            .border_b_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(h_flex().w_full().h(px(28.)).items_center().child(framing_controls))
            .child(row2)
            .into_any_element()
    } else {
        let mut row = h_flex()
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
            .child(framing_controls)
            .child(div().w(px(1.)).h(px(16.)).bg(theme.border))
            .child(modem_controls)
            .child(div().flex_1());
        if panel.toolbar_width <= 0.0 || panel.toolbar_width >= 1020.0 {
            row = row.child(
                div()
                    .whitespace_nowrap()
                    .text_color(theme.muted_foreground.opacity(0.8))
                    .child(hint_text),
            );
        }
        row.into_any_element()
    }
}

/// Render the real-time search & filter bar (Log/Terminal keyword & regex, or HEX byte/ASCII search + offset jump).
pub fn render_search_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    if panel.view_mode == SessionViewMode::Hex {
        return render_hex_search_bar(panel, cx).into_any_element();
    }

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

    let is_include_filter = search.filter_only && !search.filter_invert;
    let is_exclude_filter = search.filter_only && search.filter_invert;

    let filter_btn = if is_include_filter {
        Button::new(("search-filter-btn", id_prefix))
            .xsmall()
            .primary()
            .icon(Icon::default().data(FILTER_ICON_SVG))
            .label(t.filter_label)
            .tooltip(t.filter_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_filter(window, cx);
            }))
    } else {
        Button::new(("search-filter-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(Icon::default().data(FILTER_ICON_SVG))
            .label(t.filter_label)
            .tooltip(t.filter_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_filter(window, cx);
            }))
    };

    let exclude_btn = if is_exclude_filter {
        Button::new(("search-exclude-btn", id_prefix))
            .xsmall()
            .warning()
            .icon(Icon::default().data(EXCLUDE_FILTER_ICON_SVG))
            .label(t.filter_exclude_label)
            .tooltip(t.filter_exclude_on_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_exclude_filter(window, cx);
            }))
    } else {
        Button::new(("search-exclude-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(Icon::default().data(EXCLUDE_FILTER_ICON_SVG))
            .label(t.filter_exclude_label)
            .tooltip(t.filter_exclude_off_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_search_exclude_filter(window, cx);
            }))
    };

    let total_log_lines = panel.session.log_store().len();
    let exclude_active = is_log_mode && search.is_exclude_filter_active();
    let can_export = if exclude_active {
        search.visible_row_count(total_log_lines) > 0
    } else {
        has_matches
    };
    let can_step_matches = has_matches && !exclude_active;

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
    } else if exclude_active {
        let excluded = search.matches.partition_point(|&m| m < total_log_lines);
        let remaining = total_log_lines.saturating_sub(excluded);
        let label = match i18n::lang(cx) {
            i18n::Language::Zh => format!(
                "已排除 {} · 剩 {}",
                format_thousands(excluded),
                format_thousands(remaining),
            ),
            i18n::Language::En => format!(
                "-{} hidden · {} shown",
                format_thousands(excluded),
                format_thousands(remaining),
            ),
        };
        (
            SharedString::from(label),
            if remaining == 0 {
                theme.warning
            } else {
                theme.foreground
            },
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
                if ks.modifiers.shift {
                    this.toggle_search_exclude_filter(window, cx);
                } else {
                    this.toggle_search_filter(window, cx);
                }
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
        bar = bar.child(filter_btn).child(exclude_btn).child(
            Button::new(("search-export-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(Icon::default().data(EXPORT_ICON_SVG))
                .label(t.search_export_label)
                .tooltip(t.search_export_tooltip)
                .disabled(!can_export)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.export_filtered_matches(window, cx);
                })),
        );
    }

    bar.child(
        Button::new(("search-prev-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::ArrowUp)
            .tooltip(t.prev_match_tooltip)
            .disabled(!can_step_matches)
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
            .disabled(!can_step_matches)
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
    .into_any_element()
}

fn render_hex_search_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let hex_search = &panel.hex_search;
    let is_ascii = hex_search.query.mode == HexSearchMode::Ascii;
    let has_matches = !hex_search.matches.is_empty();
    let has_bytes = panel.session.log_store().visible_bytes() > 0;

    let mode_btn = if hex_search.query.mode == HexSearchMode::Hex {
        Button::new(("hex-search-mode-btn", id_prefix))
            .xsmall()
            .primary()
            .label(hex_search.query.mode.label())
            .tooltip(t.hex_search_mode_hex_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_hex_search_mode(window, cx);
            }))
    } else {
        Button::new(("hex-search-mode-btn", id_prefix))
            .xsmall()
            .secondary()
            .label(hex_search.query.mode.label())
            .tooltip(t.hex_search_mode_ascii_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_hex_search_mode(window, cx);
            }))
    };

    let (counter_label, counter_color) = if let Some(err) = &hex_search.error {
        (
            SharedString::from(format!("{}{err}", t.hex_search_err_prefix)),
            theme.danger,
        )
    } else if hex_search.show_scanning {
        (SharedString::new_static(t.scanning), theme.info)
    } else if hex_search.query.is_empty() {
        if let Some(jump_off) = hex_search.jump_offset {
            (
                SharedString::from(format!("@{jump_off:08X} (#{jump_off})")),
                theme.info,
            )
        } else {
            (
                SharedString::new_static(t.hex_search_hint),
                theme.muted_foreground,
            )
        }
    } else if hex_search.matches.is_empty() {
        if hex_search.searching {
            (SharedString::new_static(""), theme.muted_foreground)
        } else {
            (SharedString::new_static(t.no_matches), theme.warning)
        }
    } else {
        let cur = hex_search.active_cursor.map_or(0, |c| c + 1);
        let total_str = if hex_search.truncated {
            format!("{}+", format_thousands(hex_search.matches.len()))
        } else {
            format_thousands(hex_search.matches.len())
        };
        let off_suffix = hex_search
            .active_match_offset()
            .map(|off| format!(" · @{off:08X}"))
            .unwrap_or_default();
        (
            SharedString::from(format!("{} / {total_str}{off_suffix}", format_thousands(cur))),
            theme.foreground,
        )
    };

    let dir_symbol = hex_search.direction.symbol();
    let dir_tooltip = match hex_search.direction {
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
            }
        }))
        .child(
            Button::new(("hex-search-vim-dir-btn", id_prefix))
                .xsmall()
                .secondary()
                .label(dir_symbol)
                .tooltip(dir_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_hex_search_direction(window, cx);
                })),
        )
        .child(mode_btn)
        .child(
            div().flex_1().max_w(px(290.)).child(
                Input::new(&panel.hex_search_input)
                    .xsmall()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).size(px(13.))),
            ),
        );

    if is_ascii {
        let case_btn = if hex_search.query.case_sensitive {
            Button::new(("hex-search-case-btn", id_prefix))
                .xsmall()
                .secondary()
                .icon(IconName::CaseSensitive)
                .tooltip(t.case_on_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_hex_search_case(window, cx);
                }))
        } else {
            Button::new(("hex-search-case-btn", id_prefix))
                .xsmall()
                .ghost()
                .icon(IconName::CaseSensitive)
                .tooltip(t.case_off_tooltip)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.toggle_hex_search_case(window, cx);
                }))
        };
        bar = bar.child(case_btn);
    }

    bar.child(
        Button::new(("hex-search-prev-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::ArrowUp)
            .tooltip(t.prev_match_tooltip)
            .disabled(!has_matches)
            .on_click(cx.listener(|this, _, window, cx| {
                this.jump_prev_hex_match(window, cx);
            })),
    )
    .child(
        Button::new(("hex-search-next-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::ArrowDown)
            .tooltip(t.next_match_tooltip)
            .disabled(!has_matches)
            .on_click(cx.listener(|this, _, window, cx| {
                this.jump_next_hex_match(window, cx);
            })),
    )
    .child(
        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_xs()
            .font_medium()
            .text_color(counter_color)
            .child(counter_label),
    )
    .child(
        div()
            .w(px(1.))
            .h(px(16.))
            .flex_shrink_0()
            .bg(theme.border),
    )
    .child(
        div().w(px(164.)).flex_shrink_0().child(
            Input::new(&panel.hex_offset_input)
                .xsmall()
                .cleanable(true)
                .prefix(
                    div()
                        .text_xs()
                        .font_family(theme.mono_font_family.clone())
                        .text_color(theme.muted_foreground)
                        .child("@"),
                ),
        ),
    )
    .child(
        Button::new(("hex-offset-go-btn", id_prefix))
            .xsmall()
            .secondary()
            .label(t.hex_offset_go_label)
            .tooltip(t.hex_offset_go_tooltip)
            .disabled(!has_bytes)
            .on_click(cx.listener(|this, _, window, cx| {
                this.submit_hex_offset_jump(window, cx);
            })),
    )
}

/// Render the inline timeline marker note bar (`Ctrl+Shift+M` or Shift/Right-Click on Marker button).
pub fn render_marker_bar(
    panel: &SessionPanel,
    cx: &mut Context<SessionPanel>,
) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let next_seq = panel.session.next_marker_number();
    let marker_count = panel.session.log_store().visible_marker_count();
    let has_capture = panel.session.has_capture();

    h_flex()
        .w_full()
        .h(px(34.))
        .px_2()
        .gap_1p5()
        .items_center()
        .bg(theme.warning.opacity(if theme.is_dark() { 0.08 } else { 0.06 }))
        .border_b_1()
        .border_color(theme.warning.opacity(0.35))
        .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_marker_bar(window, cx);
            }
        }))
        .child(
            h_flex()
                .px_1p5()
                .h(px(22.))
                .gap_1()
                .items_center()
                .rounded(px(4.))
                .bg(theme.warning.opacity(0.18))
                .text_xs()
                .font_semibold()
                .font_family(theme.mono_font_family.clone())
                .text_color(theme.warning)
                .child(
                    Icon::default()
                        .data(MARKER_ICON_SVG)
                        .size(px(12.))
                        .text_color(theme.warning),
                )
                .child(format!("MARK #{next_seq}")),
        )
        .child(
            div().flex_1().max_w(px(380.)).child(
                Input::new(&panel.marker_input)
                    .xsmall()
                    .cleanable(true),
            ),
        )
        .child(
            Button::new(("marker-commit-btn", id_prefix))
                .xsmall()
                .primary()
                .label(t.marker_insert_label)
                .disabled(!has_capture)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.commit_marker_bar_input(window, cx);
                })),
        )
        .child(
            div()
                .id(("marker-prev-wrap", id_prefix))
                .tooltip(move |window, cx| {
                    build_inline_code_tooltip(t.marker_prev_tooltip, window, cx)
                })
                .child(
                    Button::new(("marker-prev-btn", id_prefix))
                        .xsmall()
                        .ghost()
                        .icon(IconName::ArrowUp)
                        .child(render_kbd_chip("[", cx))
                        .disabled(marker_count == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.jump_marker(true, window, cx);
                        })),
                ),
        )
        .child(
            div()
                .id(("marker-next-wrap", id_prefix))
                .tooltip(move |window, cx| {
                    build_inline_code_tooltip(t.marker_next_tooltip, window, cx)
                })
                .child(
                    Button::new(("marker-next-btn", id_prefix))
                        .xsmall()
                        .ghost()
                        .icon(IconName::ArrowDown)
                        .child(render_kbd_chip("]", cx))
                        .disabled(marker_count == 0)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.jump_marker(false, window, cx);
                        })),
                ),
        )
        .child(div().flex_1())
        .child(
            div()
                .id(("marker-close-wrap", id_prefix))
                .tooltip(move |window, cx| {
                    build_inline_code_tooltip(t.marker_close_tooltip, window, cx)
                })
                .child(
                    Button::new(("marker-close-btn", id_prefix))
                        .xsmall()
                        .ghost()
                        .icon(IconName::Close)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_marker_bar(window, cx);
                        })),
                ),
        )
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct TxBarLayout {
    /// Place controls on a dedicated row above the textarea so the input never gets crushed.
    stacked: bool,
    /// Move the primary Send button onto the input row so narrow control strips never clip.
    send_beside_input: bool,
    /// Use tighter spacing and icon-only Loop button in very narrow split panes.
    compact_controls: bool,
    repeat_input_width: f32,
}

fn compute_tx_bar_layout(available_width: f32, is_multiline: bool) -> TxBarLayout {
    if available_width <= 0.0 || available_width >= TX_STACK_THRESHOLD {
        return TxBarLayout {
            stacked: is_multiline,
            send_beside_input: false,
            compact_controls: false,
            repeat_input_width: 58.0,
        };
    }

    if available_width >= TX_NARROW_THRESHOLD {
        return TxBarLayout {
            stacked: true,
            send_beside_input: false,
            compact_controls: false,
            repeat_input_width: 52.0,
        };
    }

    TxBarLayout {
        stacked: true,
        send_beside_input: true,
        compact_controls: true,
        repeat_input_width: 46.0,
    }
}

/// Render the resizable bottom TX transmit panel (draggable top edge, multi-line Textarea,
/// ASCII / HEX mode, Line Ending, Echo, History, Expand/Collapse, Send & Break).
pub fn render_tx_bar(panel: &SessionPanel, cx: &mut Context<SessionPanel>) -> impl IntoElement {
    let theme = cx.theme();
    let t = i18n::t(cx);
    let id_prefix = panel.panel_uid;
    let is_connected = matches!(panel.session.status(), SessionStatus::Connected);
    let bcast_active = broadcast::is_active(cx);
    let bcast_targets = broadcast::ready_target_count_for(
        panel.panel_uid,
        is_connected,
        panel.session.is_transferring(),
        cx,
    );
    let can_tx = if bcast_active {
        bcast_targets > 0
    } else {
        is_connected
    };
    let has_history = !panel.tx_history.is_empty();
    let is_multiline = panel.is_tx_multiline();
    let is_dragging = panel.tx_resize_drag.is_some();
    let tx_layout = compute_tx_bar_layout(panel.toolbar_width, is_multiline);
    let compact_controls = tx_layout.compact_controls;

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

    let mut left_controls = h_flex()
        .when(compact_controls, |row| row.gap(px(2.)))
        .when(!compact_controls, |row| row.gap_1())
        .items_center()
        .flex_shrink_0()
        .child(mode_btn);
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
    } else {
        let crc_panel_entity = cx.entity().clone();
        let active_ck = panel.tx_hex_checksum;
        let crc_btn = Button::new(("tx-crc-btn", id_prefix))
            .xsmall()
            .label(active_ck.short_label())
            .tooltip(t.tx_crc_tooltip);
        let crc_btn = if active_ck.is_enabled() {
            crc_btn.secondary()
        } else {
            crc_btn.ghost()
        };
        let crc_menu_btn = crc_btn
            .dropdown_menu(move |mut menu: PopupMenu, _window, cx| {
                let zh = i18n::lang(cx) == i18n::Language::Zh;
                let current = crc_panel_entity.read(cx).tx_hex_checksum;
                for &ck in HexChecksum::ALL {
                    if matches!(ck, HexChecksum::Crc16Modbus | HexChecksum::Sum8 | HexChecksum::Crc32Le)
                    {
                        menu = menu.separator();
                    }
                    let target = crc_panel_entity.clone();
                    menu = menu.item(
                        PopupMenuItem::new(ck.menu_label(zh))
                            .checked(ck == current)
                            .on_click(move |_, window, cx| {
                                target.update(cx, |this, cx| {
                                    this.set_tx_hex_checksum(ck, window, cx);
                                });
                            }),
                    );
                }
                menu
            })
            .anchor(Anchor::BottomLeft);
        left_controls = left_controls.child(crc_menu_btn);

        if active_ck.is_enabled()
            && !compact_controls
            && let Ok(parsed) = parse_hex_bytes(panel.tx_input.read(cx).value().as_ref())
            && let Some(preview) = active_ck.preview_hex(&parsed)
        {
            left_controls = left_controls.child(
                div()
                    .id(("tx-crc-preview", id_prefix))
                    .px_1p5()
                    .h(px(20.))
                    .flex()
                    .items_center()
                    .rounded(px(4.))
                    .bg(theme.warning.opacity(0.14))
                    .border_1()
                    .border_color(theme.warning.opacity(0.32))
                    .font_family(theme.mono_font_family.clone())
                    .text_xs()
                    .text_color(theme.warning)
                    .whitespace_nowrap()
                    .tooltip(move |window, cx| {
                        Tooltip::new(i18n::t(cx).tx_crc_preview_tooltip).build(window, cx)
                    })
                    .child(SharedString::from(format!("+ {preview}"))),
            );
        }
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

    let send_tooltip = if !can_tx {
        if bcast_active {
            t.bcast_no_targets_tooltip
        } else {
            t.tx_send_disabled_tooltip
        }
    } else if bcast_active {
        t.bcast_btn_on_tooltip
    } else if is_multiline {
        t.tx_send_multiline_tooltip
    } else {
        t.tx_send_ready_tooltip
    };

    let bcast_btn = {
        let btn = Button::new(("tx-bcast-btn", id_prefix))
            .xsmall()
            .icon(Icon::default().data(BROADCAST_ICON_SVG))
            .when(bcast_active, |btn| btn.label(format!("×{bcast_targets}")))
            .tooltip(if bcast_active {
                t.bcast_btn_on_tooltip
            } else {
                t.bcast_btn_off_tooltip
            });
        let btn = if bcast_active {
            btn.warning()
        } else {
            btn.ghost()
        };
        btn.dropdown_menu(|menu: PopupMenu, _window, cx| {
            broadcast::populate_broadcast_menu(menu, cx)
        })
        .anchor(Anchor::BottomRight)
    };

    let repeat_btn = if panel.tx_repeat_running {
        Button::new(("tx-repeat-btn", id_prefix))
            .xsmall()
            .danger()
            .child(Icon::new(IconName::Square).size(px(10.)))
            .child(if compact_controls {
                format!("{}", panel.tx_repeat_count)
            } else {
                format!("{} ({})", t.tx_repeat_stop_label, panel.tx_repeat_count)
            })
            .tooltip(t.tx_repeat_stop_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_repeat(window, cx);
            }))
    } else {
        Button::new(("tx-repeat-btn", id_prefix))
            .xsmall()
            .ghost()
            .icon(IconName::RotateCw)
            .when(!compact_controls, |btn| btn.label(t.tx_repeat_label))
            .tooltip(if can_tx {
                t.tx_repeat_start_tooltip
            } else if bcast_active {
                t.bcast_no_targets_tooltip
            } else {
                t.tx_send_disabled_tooltip
            })
            .disabled(!can_tx)
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_tx_repeat(window, cx);
            }))
    };

    let send_btn = {
        let btn = Button::new(("tx-send-btn", id_prefix))
            .xsmall()
            .label(if bcast_active {
                t.bcast_send_label
            } else {
                t.tx_send_label
            })
            .tooltip(send_tooltip)
            .disabled(!can_tx)
            .on_click(cx.listener(|this, _, window, cx| {
                this.send_tx_input(window, cx);
            }));
        if bcast_active {
            btn.warning()
        } else {
            btn.primary()
        }
    };

    let break_btn = Button::new(("tx-break-btn", id_prefix))
        .xsmall()
        .ghost()
        .label("Break")
        .tooltip(t.tx_break_tooltip)
        .disabled(!can_tx)
        .on_click(cx.listener(|this, _, window, cx| {
            this.send_uart_break(window, cx);
        }));

    let mut right_controls = h_flex()
        .when(compact_controls, |row| row.gap(px(2.)))
        .when(!compact_controls, |row| row.gap_1())
        .items_center()
        .flex_shrink_0()
        .child(
            div().w(px(tx_layout.repeat_input_width)).child(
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
        .child(bcast_btn);

    let send_beside_btn = if tx_layout.send_beside_input {
        Some(send_btn)
    } else {
        right_controls = right_controls.child(send_btn);
        None
    };
    right_controls = right_controls.child(break_btn);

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
        .overflow_hidden()
        .bg(theme.title_bar)
        .child(resize_handle)
        .child(if tx_layout.stacked {
            v_flex()
                .w_full()
                .when(compact_controls, |col| col.px_1p5())
                .when(!compact_controls, |col| col.px_2())
                .pb_1p5()
                .gap_1()
                .child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .gap_1()
                        .items_center()
                        .child(left_controls)
                        .child(div().flex_1())
                        .child(right_controls),
                )
                .child(if let Some(send_btn) = send_beside_btn {
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .when(is_multiline, |row| row.items_end())
                        .when(!is_multiline, |row| row.items_center())
                        .child(textarea_box)
                        .child(send_btn)
                        .into_any_element()
                } else {
                    textarea_box.into_any_element()
                })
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
        PORT_MENU_MAX_WIDTH, PORT_SELECT_COMPACT_MIN_WIDTH, PORT_SELECT_MAX_WIDTH,
        PORT_SELECT_MIN_WIDTH, PORT_SELECT_ULTRA_MIN_WIDTH, ToolbarDensity,
        compute_port_menu_width, compute_port_select_width, compute_toolbar_layout,
    };
    use crate::core::serial::PortDescriptor;
    use crate::ui::i18n::{self, Language};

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

    #[test]
    fn toolbar_layout_progressively_collapses_labels_for_split_panes() {
        let zh = i18n::strings_for(Language::Zh);
        let en = i18n::strings_for(Language::En);

        // Full desktop window keeps all labels visible.
        let full_zh = compute_toolbar_layout(1440.0, 260.0, "8N1", zh.connect, zh);
        assert_eq!(full_zh.density, ToolbarDensity::Full);
        assert_eq!(full_zh.port_select_width, 260.0);
        assert_eq!(full_zh.visible_right_tools, super::RIGHT_TOOL_COUNT);

        // Wide split collapses right-side tool labels while retaining Log | Term text.
        let wide_split = compute_toolbar_layout(800.0, 220.0, "8N1", zh.connect, zh);
        assert_eq!(wide_split.density, ToolbarDensity::CompactTools);
        assert!(wide_split.show_mode_labels());
        assert!(!wide_split.show_tool_labels());
        assert!(wide_split.port_select_width >= PORT_SELECT_COMPACT_MIN_WIDTH);
        assert_eq!(wide_split.visible_right_tools, super::RIGHT_TOOL_COUNT);

        // Medium split (~680px per pane) collapses mode + tools to icons while keeping framing/connect text.
        let half_split = compute_toolbar_layout(680.0, 196.0, "8N1", zh.connect, zh);
        assert_eq!(half_split.density, ToolbarDensity::CompactAll);
        assert!(!half_split.show_mode_labels());
        assert!(!half_split.show_tool_labels());
        assert!(half_split.show_connection_labels());
        assert_eq!(half_split.visible_right_tools, super::RIGHT_TOOL_COUNT);

        // 3-way equal split (~540px) shrinks COM + Baud and fits all 10 tool icons directly.
        let three_way = compute_toolbar_layout(540.0, 196.0, "8N1", en.connect, en);
        assert_eq!(three_way.density, ToolbarDensity::UltraCompact);
        assert!(!three_way.show_connection_labels());
        assert!(three_way.port_select_width >= PORT_SELECT_ULTRA_MIN_WIDTH);
        assert!(three_way.baud_select_width <= super::BAUD_SELECT_COMPACT_ALL_WIDTH);
        assert_eq!(three_way.visible_right_tools, super::RIGHT_TOOL_COUNT);

        // Quarter-screen split (~360px) tightens COM + Baud to minimums and overflows excess tools into `...`.
        let quarter_split = compute_toolbar_layout(360.0, 196.0, "8N1", zh.connect, zh);
        assert_eq!(quarter_split.density, ToolbarDensity::UltraCompact);
        assert_eq!(quarter_split.port_select_width, PORT_SELECT_ULTRA_MIN_WIDTH);
        assert_eq!(quarter_split.baud_select_width, super::BAUD_SELECT_ULTRA_MIN_WIDTH);
        assert!(quarter_split.visible_right_tools > 0);
        assert!(quarter_split.visible_right_tools < super::RIGHT_TOOL_COUNT);
    }

    #[test]
    fn tx_bar_layout_stacks_in_narrow_split_panes_to_keep_input_usable() {
        let wide_compact = super::compute_tx_bar_layout(720.0, false);
        assert!(!wide_compact.stacked);
        assert!(!wide_compact.send_beside_input);

        let wide_multiline = super::compute_tx_bar_layout(720.0, true);
        assert!(wide_multiline.stacked);
        assert!(!wide_multiline.send_beside_input);

        let medium_split = super::compute_tx_bar_layout(540.0, false);
        assert!(medium_split.stacked);
        assert!(!medium_split.send_beside_input);

        let narrow_split = super::compute_tx_bar_layout(360.0, false);
        assert!(narrow_split.stacked);
        assert!(narrow_split.send_beside_input);
        assert!(narrow_split.compact_controls);
    }

    #[test]
    fn parses_inline_code_segments_for_keycaps_and_preserves_unmatched_backtick() {
        assert_eq!(
            super::parse_inline_code_segments("按 `[` 或 `]` 快速跳转"),
            vec![
                (false, "按 "),
                (true, "["),
                (false, " 或 "),
                (true, "]"),
                (false, " 快速跳转"),
            ]
        );
        // Single unmatched backtick (e.g. `Ctrl+\``) stays verbatim plain text.
        assert_eq!(
            super::parse_inline_code_segments("Hide TX send bar (Ctrl+`)"),
            vec![(false, "Hide TX send bar (Ctrl+`)")]
        );
    }
}
