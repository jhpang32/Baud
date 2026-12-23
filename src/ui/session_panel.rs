use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    dock::{BasePanel, Panel, PanelEvent, TabGroup},
    h_flex,
    input::{InputEvent, InputState, TextareaState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    select::{SelectEvent, SelectItem, SelectState},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Anchor, AnyElement, App, AppContext as _, ClipboardItem, Context, DismissEvent, Entity,
    EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _,
    PathPromptOptions, Pixels, Point, Render, ScrollEvent, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, Subscription, Task, TextLayout,
    UniformListScrollHandle, WeakEntity, Window, anchored, deferred, div, point, px, uniform_list,
};

use crate::core::config::{
    AutoTrigger, CommandSequence, DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MAX_PERSISTED_TX_HISTORY,
    MAX_SEQUENCE_STEPS, MAX_STEP_DELAY_MS, MAX_TRIGGER_COOLDOWN_MS, MAX_TRIGGER_DELAY_MS,
    MIN_FONT_SIZE, PortProfile, QuickCommand, SavedLineEnding, SequenceStep, TriggerAction,
};
use crate::core::highlight::{
    HighlightProfile, ensure_highlights_dir_with_example, load_highlight_profiles,
};
use crate::core::log_store::{
    HEX_BYTES_PER_ROW, LogLine, LogStore, TimestampMode, compute_delta_ms, parse_timestamp_ms,
};
use crate::core::search::{
    HexSearchMode, HexSearchState, SearchDirection, SearchState, execute_hex_search_scan,
    execute_search_scan, execute_terminal_search_scan, parse_hex_offset_jump,
};
use crate::core::serial::{
    DisconnectKind, LineEnding, ModemControlLines, PortDescriptor, SerialFraming, parse_hex_bytes,
};
use crate::core::session::{Session, SessionStatus, default_log_dir};
use crate::core::transfer::{
    MAX_RAW_CHUNK_BYTES, MAX_RAW_DELAY_MS, RawLineEnding, RawSendMode, TransferDirection,
    TransferProtocol, TransferRequest, detect_likely_binary_file,
};
use crate::core::trigger::TriggerHitEvent;
use crate::core::zmodem::ZmodemOffer;
use crate::ui::config_store;
use crate::ui::hex_view::{
    format_ascii_column, format_hex_dump_line, hex_bytes_column_px, hex_offset_gutter_px,
    hex_row_height, render_hex_row,
};
use crate::ui::i18n::{self, Language};
use crate::ui::log_view::{
    LogRowHit, LogRowRenderState, hit_test_log_text, log_row_height, log_text_chrome_width,
    render_log_row,
};
use crate::ui::port_catalog::{self, PortCatalog, PortLease};
use crate::ui::quick_commands::render_quick_commands_drawer;
use crate::ui::terminal_view::{
    TermBackTab, TermCtrlC, TermTab, TerminalKeyAction, build_paced_paste_chunks,
    compute_terminal_grid_size, encode_key_down, hit_test_term_text, mono_cell_width,
    render_term_row, term_row_height, terminal_surface_colors,
};
use crate::ui::toolbar::{
    MARKER_ICON_SVG, build_inline_code_tooltip, render_error_banner, render_inline_code_row,
    render_marker_bar, render_raw_send_bar, render_search_bar, render_serial_params_bar,
    render_session_toolbar, render_transfer_bar, render_trigger_alert_banner, render_tx_bar,
};

const BAUD_RATES: &[&str] = &[
    "115200", "230400", "460800", "921600", "1500000", "2000000", "57600", "38400", "19200",
    "9600",
];
const MIN_CUSTOM_BAUD: u32 = 110;
const MAX_CUSTOM_BAUD: u32 = 20_000_000;

const DATA_BITS_OPTIONS: &[&str] = &["8", "7", "6", "5"];
const PARITY_OPTIONS: &[&str] = &["None", "Even", "Odd"];
const STOP_BITS_OPTIONS: &[&str] = &["1", "2"];
const FLOW_CONTROL_OPTIONS: &[&str] = &["None", "RTS/CTS", "XON/XOFF"];

const SEARCH_DEBOUNCE: Duration = Duration::from_millis(80);
const SCANNING_INDICATOR_DELAY: Duration = Duration::from_millis(150);
const MAX_TX_HISTORY: usize = MAX_PERSISTED_TX_HISTORY;
const MAX_COPY_LINES: usize = 50_000;
const MAX_COPY_BYTES: usize = 16 * 1024 * 1024;
const TX_COMPACT_HEIGHT: Pixels = px(28.);
const TX_EXPANDED_HEIGHT: Pixels = px(112.);
const TX_MIN_HEIGHT: Pixels = px(28.);
const TX_MAX_HEIGHT: Pixels = px(280.);
const TX_MULTILINE_THRESHOLD: Pixels = px(44.);
const MIN_TX_REPEAT_MS: u64 = 50;
const MAX_TX_REPEAT_MS: u64 = 3_600_000;
const DEFAULT_TX_REPEAT_MS: &str = "1000";
const DEFAULT_SEQ_STEP_DELAY_MS: &str = "500";
const DEFAULT_TRG_DELAY_MS: &str = "0";
const DEFAULT_TRG_COOLDOWN_MS: &str = "1000";
const MIN_INFINITE_SEQ_CYCLE_MS: u64 = 50;

/// Selectable dropdown item rendering both the OS port name (`COM4`) and its friendly
/// hardware description (`USB-Enhanced-SERIAL-A CH344`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortSelectItem(pub PortDescriptor);

impl SelectItem for PortSelectItem {
    type Value = PortDescriptor;

    fn title(&self) -> SharedString {
        self.0.display_title.clone()
    }

    fn display_title(&self) -> Option<AnyElement> {
        if self.0.friendly_name.is_empty() {
            return None;
        }
        Some(
            h_flex()
                .w_full()
                .min_w_0()
                .items_center()
                .gap_1()
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(self.0.friendly_name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(format!("({})", self.0.port_name)),
                )
                .into_any_element(),
        )
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let in_use = port_catalog::is_port_in_use(&self.0.port_name, cx);
        let t = i18n::t(cx);
        let text_color = if in_use {
            theme.muted_foreground
        } else {
            theme.foreground
        };

        let label = if self.0.friendly_name.is_empty() {
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .text_xs()
                .text_color(text_color)
                .child(self.0.port_name.clone())
                .into_any_element()
        } else {
            h_flex()
                .flex_1()
                .min_w_0()
                .items_center()
                .gap_1()
                .text_xs()
                .text_color(text_color)
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(self.0.friendly_name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .child(format!("({})", self.0.port_name)),
                )
                .into_any_element()
        };

        let mut row = h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .overflow_hidden()
            .child(label);

        if in_use {
            row = row.child(
                div()
                    .flex_shrink_0()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.warning.opacity(0.18))
                    .text_xs()
                    .text_color(theme.warning)
                    .child(t.port_in_use_badge),
            );
        }

        row.into_any_element()
    }

    fn value(&self) -> &Self::Value {
        &self.0
    }
}

/// Value emitted when confirming an item in the baud rate selector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaudSelectValue {
    Rate(SharedString),
    AddCustom,
}

/// Selectable dropdown item for the baud rate selector: either a numeric baud rate
/// (with in-place right-click deletion for user-added custom rates so the dropdown stays
/// open cleanly) or the bottom action item to add a custom baud rate.
#[derive(Clone)]
pub enum BaudSelectItem {
    Rate {
        value: BaudSelectValue,
        is_custom: bool,
        pending_delete: bool,
        panel: Option<WeakEntity<SessionPanel>>,
    },
    AddCustom(BaudSelectValue),
}

impl BaudSelectItem {
    fn rate(
        label: SharedString,
        is_custom: bool,
        pending_delete: bool,
        panel: Option<WeakEntity<SessionPanel>>,
    ) -> Self {
        Self::Rate {
            value: BaudSelectValue::Rate(label),
            is_custom,
            pending_delete,
            panel,
        }
    }

    fn add_custom() -> Self {
        Self::AddCustom(BaudSelectValue::AddCustom)
    }
}

impl SelectItem for BaudSelectItem {
    type Value = BaudSelectValue;

    fn title(&self) -> SharedString {
        match self {
            Self::Rate {
                value: BaudSelectValue::Rate(baud),
                ..
            } => baud.clone(),
            Self::Rate { .. } | Self::AddCustom(_) => SharedString::new_static("Custom…"),
        }
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        match self {
            Self::Rate {
                value: BaudSelectValue::Rate(baud),
                is_custom,
                pending_delete,
                panel,
            } => {
                if *is_custom && *pending_delete {
                    let theme = cx.theme();
                    let t = i18n::t(cx);
                    let danger = theme.danger;
                    let mut row = h_flex()
                        .w_full()
                        .min_w(px(100.))
                        .gap_1()
                        .items_center()
                        .text_xs()
                        .text_color(danger)
                        .whitespace_nowrap()
                        .cursor_pointer()
                        .child(Icon::new(IconName::CircleX).xsmall().text_color(danger))
                        .child(format!("{} {}", t.baud_delete_short, baud));
                    if let Some(weak) = panel.clone() {
                        let rate_del = baud.clone();
                        let weak_del = weak.clone();
                        let rate_cancel = baud.clone();
                        row = row
                            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                                cx.stop_propagation();
                                let rate = rate_del.clone();
                                let weak = weak_del.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.delete_custom_baud_rate(
                                            rate.as_ref(),
                                            true,
                                            window,
                                            cx,
                                        );
                                    });
                                });
                            })
                            .on_mouse_up(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_mouse_down(MouseButton::Right, move |_, window, cx| {
                                cx.stop_propagation();
                                let rate = rate_cancel.clone();
                                let weak = weak.clone();
                                window.defer(cx, move |window, cx| {
                                    let _ = weak.update(cx, |this, cx| {
                                        this.toggle_pending_baud_delete(rate, window, cx);
                                    });
                                });
                            });
                    }
                    return row.into_any_element();
                }

                let mut row = div()
                    .w_full()
                    .min_w(px(100.))
                    .text_xs()
                    .whitespace_nowrap()
                    .child(baud.clone());
                if *is_custom
                    && let Some(weak) = panel.clone()
                {
                    let rate = baud.clone();
                    row = row.on_mouse_down(MouseButton::Right, move |_, window, cx| {
                        cx.stop_propagation();
                        let rate = rate.clone();
                        let weak = weak.clone();
                        window.defer(cx, move |window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.toggle_pending_baud_delete(rate, window, cx);
                            });
                        });
                    });
                }
                row.into_any_element()
            }
            Self::Rate { .. } | Self::AddCustom(_) => {
                let theme = cx.theme();
                let t = i18n::t(cx);
                h_flex()
                    .w_full()
                    .gap_1()
                    .items_center()
                    .text_xs()
                    .text_color(theme.primary)
                    .whitespace_nowrap()
                    .child(Icon::new(IconName::Plus).xsmall())
                    .child(t.baud_add_custom)
                    .into_any_element()
            }
        }
    }

    fn value(&self) -> &Self::Value {
        match self {
            Self::Rate { value, .. } | Self::AddCustom(value) => value,
        }
    }
}

static NEXT_PANEL_UID: AtomicUsize = AtomicUsize::new(1);

/// Active display mode for a session panel (Log Mode vs Interactive VT100 Terminal Mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionViewMode {
    Log,
    Terminal,
    Hex,
}

/// Preset used when creating a new dockable serial debugging session panel.
#[derive(Debug, Clone, Copy)]
pub struct SessionPreset {
    pub title: &'static str,
    pub default_mode: SessionViewMode,
}

impl SessionPreset {
    pub const DEFAULT: Self = Self {
        title: "Serial",
        default_mode: SessionViewMode::Log,
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SelectionKind {
    /// Whole-line selection (gutter click, triple-click, Vim Visual `v`/`V`, Ctrl+A).
    #[default]
    Line,
    /// Character-range selection within one line or across multiple lines.
    Char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TextPoint {
    row: usize,
    /// UTF-8 byte offset into `LogLine::text`.
    col: usize,
}

/// O(1)-RAM line & character-range selection state for the virtualized log viewport.
///
/// Stores only 0-based displayed row indices and UTF-8 byte offsets, never log text,
/// so selecting across 1M+ disk-backed lines has zero memory overhead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct LogSelection {
    cursor: Option<usize>,
    anchor: Option<usize>,
    char_anchor: Option<TextPoint>,
    char_cursor: Option<TextPoint>,
    kind: SelectionKind,
    visual_mode: bool,
    dragging: bool,
}

impl LogSelection {
    fn clear(&mut self) {
        self.cursor = None;
        self.anchor = None;
        self.char_anchor = None;
        self.char_cursor = None;
        self.kind = SelectionKind::Line;
        self.visual_mode = false;
        self.dragging = false;
    }

    fn has_selection(&self) -> bool {
        self.range().is_some()
    }

    /// Ordered `(start, end)` character span when an active non-empty character selection exists.
    fn char_span(&self) -> Option<(TextPoint, TextPoint)> {
        if self.kind != SelectionKind::Char {
            return None;
        }
        let (a, c) = (self.char_anchor?, self.char_cursor?);
        if a == c {
            return None;
        }
        if (a.row, a.col) <= (c.row, c.col) {
            Some((a, c))
        } else {
            Some((c, a))
        }
    }

    /// Inclusive displayed-row range for whole-line selections only.
    fn line_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        if self.kind != SelectionKind::Line {
            return None;
        }
        let (a, c) = (self.anchor?, self.cursor?);
        Some(a.min(c)..=a.max(c))
    }

    /// Inclusive displayed-row range for any active selection (line or character span).
    fn range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        if let Some((start, end)) = self.char_span() {
            Some(start.row..=end.row)
        } else {
            self.line_range()
        }
    }

    /// Inclusive displayed-row range to copy: active selection range, or the single cursor row.
    fn copy_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        self.range()
            .or_else(|| self.cursor.map(|c| c..=c))
    }

    /// Byte range within `line_text` highlighted for character-level selection on `row`.
    fn row_text_selection(&self, row: usize, line_text: &str) -> Option<std::ops::Range<usize>> {
        let (start, end) = self.char_span()?;
        if row < start.row || row > end.row {
            return None;
        }
        let len = line_text.len();
        if start.row == end.row {
            let s = floor_utf8_boundary(line_text, start.col);
            let e = floor_utf8_boundary(line_text, end.col);
            (s < e).then_some(s..e)
        } else if row == start.row {
            let s = floor_utf8_boundary(line_text, start.col);
            (s < len).then_some(s..len)
        } else if row == end.row {
            let e = floor_utf8_boundary(line_text, end.col);
            (e > 0).then_some(0..e)
        } else {
            (len > 0).then_some(0..len)
        }
    }

    fn contains(&self, row: usize) -> bool {
        self.range().is_some_and(|r| r.contains(&row))
    }

    fn selected_count(&self) -> usize {
        self.range().map_or(0, |r| r.end() - r.start() + 1)
    }

    fn start_mouse_line(&mut self, row: usize, extend: bool) {
        self.visual_mode = false;
        self.dragging = true;
        self.kind = SelectionKind::Line;
        self.char_anchor = None;
        self.char_cursor = None;
        if extend {
            let anchor = self.anchor.or(self.cursor).unwrap_or(row);
            self.anchor = Some(anchor);
            self.cursor = Some(row);
        } else {
            self.anchor = Some(row);
            self.cursor = Some(row);
        }
    }

    fn start_mouse_char(&mut self, row: usize, col: usize, extend: bool) {
        self.visual_mode = false;
        self.dragging = true;
        self.kind = SelectionKind::Char;
        let pt = TextPoint { row, col };
        if extend {
            let anchor = self
                .char_anchor
                .or_else(|| self.cursor.map(|r| TextPoint { row: r, col: 0 }))
                .unwrap_or(pt);
            self.char_anchor = Some(anchor);
            self.char_cursor = Some(pt);
            self.anchor = Some(anchor.row);
            self.cursor = Some(row);
        } else {
            self.char_anchor = Some(pt);
            self.char_cursor = Some(pt);
            self.anchor = None;
            self.cursor = Some(row);
        }
    }

    fn select_char_range(&mut self, row: usize, range: std::ops::Range<usize>) {
        self.visual_mode = false;
        self.dragging = false;
        self.kind = SelectionKind::Char;
        self.char_anchor = Some(TextPoint {
            row,
            col: range.start,
        });
        self.char_cursor = Some(TextPoint {
            row,
            col: range.end,
        });
        self.anchor = Some(row);
        self.cursor = Some(row);
    }

    fn extend_mouse_line(&mut self, row: usize) -> bool {
        if !self.dragging || self.kind != SelectionKind::Line || self.cursor == Some(row) {
            return false;
        }
        if self.anchor.is_none() {
            self.anchor = Some(row);
        }
        self.cursor = Some(row);
        true
    }

    fn extend_mouse_char(&mut self, row: usize, col: usize) -> bool {
        if !self.dragging || self.kind != SelectionKind::Char {
            return false;
        }
        let next = TextPoint { row, col };
        if self.char_cursor == Some(next) {
            return false;
        }
        if self.char_anchor.is_none() {
            self.char_anchor = Some(next);
        }
        self.char_cursor = Some(next);
        self.cursor = Some(row);
        true
    }

    fn select_for_right_click(&mut self, row: usize) {
        self.dragging = false;
        if !self.contains(row) {
            self.visual_mode = false;
            self.kind = SelectionKind::Line;
            self.char_anchor = None;
            self.char_cursor = None;
            self.anchor = Some(row);
            self.cursor = Some(row);
        }
    }

    fn toggle_visual(&mut self, fallback_row: usize) {
        if self.visual_mode {
            self.exit_visual();
        } else {
            let row = self.cursor.unwrap_or(fallback_row);
            self.kind = SelectionKind::Line;
            self.char_anchor = None;
            self.char_cursor = None;
            self.cursor = Some(row);
            self.anchor = Some(row);
            self.visual_mode = true;
            self.dragging = false;
        }
    }

    fn exit_visual(&mut self) {
        self.visual_mode = false;
        self.kind = SelectionKind::Line;
        self.anchor = None;
        self.char_anchor = None;
        self.char_cursor = None;
        self.dragging = false;
    }

    fn move_cursor(&mut self, row: usize) {
        self.cursor = Some(row);
        if !self.visual_mode {
            self.kind = SelectionKind::Line;
            self.anchor = None;
            self.char_anchor = None;
            self.char_cursor = None;
        }
    }

    fn swap_visual_ends(&mut self) {
        if self.visual_mode
            && let (Some(a), Some(c)) = (self.anchor, self.cursor)
        {
            self.anchor = Some(c);
            self.cursor = Some(a);
        }
    }

    fn select_all(&mut self, row_count: usize) {
        if row_count == 0 {
            self.clear();
        } else {
            self.kind = SelectionKind::Line;
            self.char_anchor = None;
            self.char_cursor = None;
            self.anchor = Some(0);
            self.cursor = Some(row_count - 1);
            self.visual_mode = false;
            self.dragging = false;
        }
    }
}

#[derive(Debug, Clone)]
struct BaudDeleteMenu {
    baud: SharedString,
    position: Point<Pixels>,
}

/// Active tab inside the right-side Quick Commands drawer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum QuickCommandsTab {
    #[default]
    Commands,
    Sequences,
    Triggers,
}

/// Live execution progress for a running [`CommandSequence`].
#[derive(Debug, Clone)]
pub(crate) struct ActiveSequenceRun {
    pub(crate) sequence_id: String,
    pub(crate) step_index: usize,
    pub(crate) total_steps: usize,
    pub(crate) iteration: u64,
}

/// Dockable multi-session serial panel owning its own port controls, UART framing settings,
/// TX transmit bar, search engine, background serial worker, and virtualized log viewport.
pub struct SessionPanel {
    pub(crate) panel_uid: usize,
    has_split_panes: Arc<AtomicBool>,
    tab_group: Option<WeakEntity<TabGroup>>,
    tab_note: Option<SharedString>,
    tab_note_editing: bool,
    tab_note_input: Entity<InputState>,
    focus_handle: FocusHandle,
    term_focus_handle: FocusHandle,
    preset_title: SharedString,
    pub(crate) view_mode: SessionViewMode,
    pub(crate) port_select: Entity<SelectState<Vec<PortSelectItem>>>,
    pub(crate) baud_select: Entity<SelectState<Vec<BaudSelectItem>>>,
    selected_baud: SharedString,
    baud_options: Vec<SharedString>,
    pub(crate) baud_input: Entity<InputState>,
    pub(crate) baud_editing: bool,
    baud_pending_delete: Option<SharedString>,
    baud_delete_menu: Option<BaudDeleteMenu>,
    pub(crate) data_bits_select: Entity<SelectState<Vec<SharedString>>>,
    pub(crate) parity_select: Entity<SelectState<Vec<SharedString>>>,
    pub(crate) stop_bits_select: Entity<SelectState<Vec<SharedString>>>,
    pub(crate) flow_control_select: Entity<SelectState<Vec<SharedString>>>,
    pub(crate) search_input: Entity<InputState>,
    pub(crate) hex_search_input: Entity<InputState>,
    pub(crate) hex_offset_input: Entity<InputState>,
    pub(crate) marker_input: Entity<InputState>,
    pub(crate) tx_input: Entity<TextareaState>,
    scroll_handle: UniformListScrollHandle,
    term_scroll_handle: UniformListScrollHandle,
    hex_scroll_handle: UniformListScrollHandle,
    pub(crate) session: Session,
    port_lease: Option<PortLease>,
    pub(crate) highlight_profiles: Vec<Arc<HighlightProfile>>,
    pub(crate) active_highlight_id: SharedString,
    pub(crate) search: SearchState,
    pub(crate) hex_search: HexSearchState,
    log_selection: LogSelection,
    term_selection: LogSelection,
    hex_selection: LogSelection,
    term_size_dirty: bool,
    pending_vim_key: Option<char>,
    pending_vim_jump: bool,
    search_confirmed_once: bool,
    hex_pending_jump: bool,
    hex_search_confirmed_once: bool,
    pub(crate) serial_params_open: bool,
    pub(crate) search_bar_open: bool,
    pub(crate) marker_bar_open: bool,
    pub(crate) raw_send_path: Option<std::path::PathBuf>,
    pub(crate) raw_send_file_size: u64,
    pub(crate) raw_send_chunk_mode: bool,
    pub(crate) raw_send_eol: RawLineEnding,
    pub(crate) raw_send_delay_input: Entity<InputState>,
    pub(crate) raw_send_chunk_input: Entity<InputState>,
    pub(crate) tx_bar_open: bool,
    pub(crate) quick_commands_open: bool,
    pub(crate) qc_active_tab: QuickCommandsTab,
    pub(crate) quick_commands: Vec<QuickCommand>,
    pub(crate) qc_editor_open: bool,
    pub(crate) qc_editing_id: Option<String>,
    pub(crate) qc_name_input: Entity<InputState>,
    pub(crate) qc_payload_input: Entity<TextareaState>,
    pub(crate) qc_editor_hex: bool,
    pub(crate) qc_editor_eol: LineEnding,
    pub(crate) qc_editor_error: Option<SharedString>,
    pub(crate) command_sequences: Vec<CommandSequence>,
    pub(crate) seq_editor_open: bool,
    pub(crate) seq_editing_id: Option<String>,
    pub(crate) seq_name_input: Entity<InputState>,
    pub(crate) seq_step_payload_input: Entity<InputState>,
    pub(crate) seq_step_delay_input: Entity<InputState>,
    pub(crate) seq_step_hex: bool,
    pub(crate) seq_step_eol: LineEnding,
    pub(crate) seq_draft_steps: Vec<SequenceStep>,
    pub(crate) seq_draft_loop: bool,
    pub(crate) seq_editor_error: Option<SharedString>,
    pub(crate) active_sequence: Option<ActiveSequenceRun>,
    pub(crate) auto_triggers: Vec<AutoTrigger>,
    pub(crate) triggers_armed: bool,
    pub(crate) trigger_hit_counts: HashMap<String, u64>,
    pub(crate) trigger_disarmed_oneshots: HashSet<String>,
    trigger_alert_banner: Option<SharedString>,
    pub(crate) trg_editor_open: bool,
    pub(crate) trg_editing_id: Option<String>,
    pub(crate) trg_name_input: Entity<InputState>,
    pub(crate) trg_pattern_input: Entity<InputState>,
    pub(crate) trg_reply_input: Entity<InputState>,
    pub(crate) trg_delay_input: Entity<InputState>,
    pub(crate) trg_cooldown_input: Entity<InputState>,
    pub(crate) trg_editor_regex: bool,
    pub(crate) trg_editor_case: bool,
    pub(crate) trg_editor_one_shot: bool,
    pub(crate) trg_editor_action: TriggerAction,
    pub(crate) trg_editor_hex: bool,
    pub(crate) trg_editor_eol: LineEnding,
    pub(crate) trg_editor_error: Option<SharedString>,
    pub(crate) tx_height: Pixels,
    pub(crate) tx_resize_drag: Option<(Pixels, Pixels)>,
    pub(crate) tx_hex_mode: bool,
    pub(crate) tx_line_ending: LineEnding,
    pub(crate) tx_repeat_input: Entity<InputState>,
    pub(crate) tx_repeat_running: bool,
    pub(crate) tx_repeat_count: u64,
    pub(crate) tx_history: Vec<String>,
    tx_history_cursor: Option<usize>,
    pub(crate) auto_scroll: bool,
    pub(crate) toolbar_width: f32,
    pub(crate) font_size: u8,
    pub(crate) has_custom_log_dir: bool,
    pub(crate) timestamp_mode: TimestampMode,
    log_h_scroll_px: f32,
    log_max_line_chars: usize,
    log_h_drag: Option<(Pixels, f32)>,
    last_auto_scroll_top: Pixels,
    synced_port_rev: u64,
    synced_config_rev: u64,
    synced_lang: Language,
    status_message: SharedString,
    connection_error: Option<SharedString>,
    zmodem_prompt_open: bool,
    event_task: Option<Task<()>>,
    search_task: Option<Task<()>>,
    hex_search_task: Option<Task<()>>,
    tx_repeat_task: Option<Task<()>>,
    seq_run_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl SessionPanel {
    pub fn new(
        preset: SessionPreset,
        has_split_panes: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let panel_uid = NEXT_PANEL_UID.fetch_add(1, Ordering::Relaxed);
        let focus_handle = cx.focus_handle();
        let term_focus_handle = cx.focus_handle();

        let catalog = port_catalog::global(cx);
        let (initial_rev, ports, initial_row) = {
            let cat = catalog.read(cx);
            let ports: Vec<PortSelectItem> =
                cat.ports().iter().cloned().map(PortSelectItem).collect();
            // Auto-select the first unoccupied physical port when opening a new tab.
            let initial_row = ports
                .iter()
                .position(|p| cat.owner_of(&p.0.port_name).is_none())
                .or_else(|| (!ports.is_empty()).then_some(0));
            (cat.revision(), ports, initial_row)
        };
        let initial_selection = initial_row.map(|row| IndexPath::default().row(row));

        let saved_cfg = config_store::read(cx);
        let initial_config_rev = config_store::revision(cx);
        let initial_port_name = initial_row.and_then(|row| ports.get(row).map(|p| p.0.port_name.clone()));
        let initial_profile: Option<PortProfile> = initial_port_name
            .as_deref()
            .and_then(|name| saved_cfg.port_profile(name).cloned());

        let port_select = cx.new(|cx| SelectState::new(ports, initial_selection, window, cx));
        let mut baud_options = static_options(BAUD_RATES);
        for &custom_baud in &saved_cfg.custom_baud_rates {
            let label = SharedString::from(custom_baud.to_string());
            if !baud_options.iter().any(|b| b == &label) {
                baud_options.push(label);
            }
        }
        let initial_baud_label = initial_profile
            .as_ref()
            .map(|p| SharedString::from(p.baud_rate.to_string()))
            .unwrap_or_else(|| SharedString::new_static("115200"));
        let initial_baud_row = if let Some(idx) = baud_options.iter().position(|b| b == &initial_baud_label) {
            idx
        } else {
            baud_options.push(initial_baud_label.clone());
            baud_options.len() - 1
        };
        let selected_baud = initial_baud_label;
        let baud_items = build_baud_select_items(&baud_options, None, Some(cx.weak_entity()));
        let baud_select = cx.new(|cx| {
            SelectState::new(
                baud_items,
                Some(IndexPath::default().row(initial_baud_row)),
                window,
                cx,
            )
        });

        let data_bits_row = initial_profile
            .as_ref()
            .and_then(|p| option_row(DATA_BITS_OPTIONS, p.data_bits_label()))
            .unwrap_or(0);
        let parity_row = initial_profile
            .as_ref()
            .and_then(|p| option_row(PARITY_OPTIONS, p.parity_label()))
            .unwrap_or(0);
        let stop_bits_row = initial_profile
            .as_ref()
            .and_then(|p| option_row(STOP_BITS_OPTIONS, p.stop_bits_label()))
            .unwrap_or(0);
        let flow_control_row = initial_profile
            .as_ref()
            .and_then(|p| option_row(FLOW_CONTROL_OPTIONS, p.flow_control_label()))
            .unwrap_or(0);

        let data_bits_select = cx.new(|cx| {
            SelectState::new(
                static_options(DATA_BITS_OPTIONS),
                Some(IndexPath::default().row(data_bits_row)),
                window,
                cx,
            )
        });
        let parity_select = cx.new(|cx| {
            SelectState::new(
                static_options(PARITY_OPTIONS),
                Some(IndexPath::default().row(parity_row)),
                window,
                cx,
            )
        });
        let stop_bits_select = cx.new(|cx| {
            SelectState::new(
                static_options(STOP_BITS_OPTIONS),
                Some(IndexPath::default().row(stop_bits_row)),
                window,
                cx,
            )
        });
        let flow_control_select = cx.new(|cx| {
            SelectState::new(
                static_options(FLOW_CONTROL_OPTIONS),
                Some(IndexPath::default().row(flow_control_row)),
                window,
                cx,
            )
        });
        let initial_tx_hex_mode = initial_profile.as_ref().is_some_and(|p| p.tx_hex_mode);
        let initial_tx_line_ending: LineEnding = initial_profile
            .as_ref()
            .map(|p| p.tx_line_ending.into())
            .unwrap_or(LineEnding::CrLf);
        let initial_tab_note = initial_profile
            .as_ref()
            .and_then(|p| p.note.clone())
            .map(SharedString::from);

        let t = i18n::t(cx);
        let current_lang = i18n::lang(cx);
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.search_placeholder)
        });
        let hex_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.hex_search_placeholder_hex)
        });
        let hex_offset_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.hex_offset_placeholder)
        });
        let marker_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.marker_bar_placeholder)
        });
        let raw_send_delay_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("20");
            input.set_value("20", window, cx);
            input
        });
        let raw_send_chunk_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("64");
            input.set_value("64", window, cx);
            input
        });
        let baud_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.baud_placeholder)
        });
        let tab_note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.tab_note_placeholder)
        });
        let tx_input = cx.new(|cx| TextareaState::new(window, cx));
        let qc_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.qc_name_placeholder)
        });
        let qc_payload_input = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t.qc_payload_ascii_placeholder)
        });
        let tx_repeat_input = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder(t.tx_repeat_interval_placeholder);
            input.set_value(DEFAULT_TX_REPEAT_MS, window, cx);
            input
        });
        let seq_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.seq_name_placeholder)
        });
        let seq_step_payload_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.seq_step_payload_ascii_ph)
        });
        let seq_step_delay_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(t.seq_step_delay_ph);
            input.set_value(DEFAULT_SEQ_STEP_DELAY_MS, window, cx);
            input
        });
        let trg_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.trg_name_placeholder)
        });
        let trg_pattern_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.trg_pattern_placeholder)
        });
        let trg_reply_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t.trg_reply_ascii_ph)
        });
        let trg_delay_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("0");
            input.set_value(DEFAULT_TRG_DELAY_MS, window, cx);
            input
        });
        let trg_cooldown_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder("1000");
            input.set_value(DEFAULT_TRG_COOLDOWN_MS, window, cx);
            input
        });

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.on_release(|this: &mut SessionPanel, cx| {
            this.tx_repeat_task = None;
            this.tx_repeat_running = false;
            this.seq_run_task = None;
            this.active_sequence = None;
            this.search.cancel_in_flight();
            this.search_task = None;
            this.hex_search.cancel_in_flight();
            this.hex_search_task = None;
            this.session.disconnect();
            if this.port_lease.take().is_some() {
                port_catalog::notify_leases_changed(cx);
            }
        }));
        subscriptions.push(cx.observe_in(
            &catalog,
            window,
            |this, catalog, window, cx| {
                this.on_port_catalog_updated(catalog, window, cx);
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &port_select,
            window,
            |this, _state, event: &SelectEvent<Vec<PortSelectItem>>, window, cx| {
                if let SelectEvent::Confirm(Some(port)) = event {
                    this.on_port_selected(port.clone(), window, cx);
                    this.focus_active_viewport(window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &baud_select,
            window,
            |this, _state, _: &DismissEvent, window, cx| {
                let mut changed = false;
                if this.baud_delete_menu.take().is_some() {
                    changed = true;
                }
                if this.baud_pending_delete.take().is_some() {
                    this.refresh_baud_select_items(window, cx);
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &baud_select,
            window,
            |this, _state, event: &SelectEvent<Vec<BaudSelectItem>>, window, cx| match event {
                SelectEvent::Confirm(Some(BaudSelectValue::Rate(baud))) => {
                    this.selected_baud = baud.clone();
                    this.persist_current_port_profile(cx);
                    this.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("波特率已设置为 {baud} bps")),
                        Language::En => SharedString::from(format!("Baud rate set to {baud} bps")),
                    };
                    this.focus_active_viewport(window, cx);
                    cx.notify();
                }
                SelectEvent::Confirm(Some(BaudSelectValue::AddCustom)) => {
                    this.restore_baud_select_index(window, cx);
                    this.begin_custom_baud_edit(window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &baud_input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.commit_custom_baud_edit(false, window, cx);
                }
                InputEvent::Blur if this.baud_editing => {
                    this.commit_custom_baud_edit(true, window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &tab_note_input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.commit_tab_note_edit(false, window, cx);
                }
                InputEvent::Blur if this.tab_note_editing => {
                    this.commit_tab_note_edit(true, window, cx);
                }
                _ => {}
            },
        ));
        for framing_select in [
            &data_bits_select,
            &parity_select,
            &stop_bits_select,
            &flow_control_select,
        ] {
            subscriptions.push(cx.subscribe_in(
                framing_select,
                window,
                |this, _state, event: &SelectEvent<Vec<SharedString>>, window, cx| {
                    if matches!(event, SelectEvent::Confirm(Some(_))) {
                        let framing = this.selected_framing(cx);
                        this.session.set_framing(framing);
                        this.persist_current_port_profile(cx);
                        this.status_message = match i18n::lang(cx) {
                            Language::Zh => SharedString::from(format!(
                                "串口帧格式已设置为 {}",
                                framing.short_label()
                            )),
                            Language::En => SharedString::from(format!(
                                "UART framing set to {}",
                                framing.short_label()
                            )),
                        };
                        this.focus_active_viewport(window, cx);
                        cx.notify();
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => {
                    if this.auto_scroll {
                        this.auto_scroll = false;
                        cx.notify();
                    }
                }
                InputEvent::Change => {
                    let pattern = state.read(cx).value().to_string();
                    this.on_search_pattern_changed(pattern, cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.confirm_search_enter(*shift, window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &hex_search_input,
            window,
            |this, state, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => {
                    if this.auto_scroll {
                        this.auto_scroll = false;
                        cx.notify();
                    }
                }
                InputEvent::Change => {
                    let pattern = state.read(cx).value().to_string();
                    this.on_hex_search_pattern_changed(pattern, cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    this.confirm_hex_search_enter(*shift, window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &hex_offset_input,
            window,
            |this, _state, event: &InputEvent, window, cx| match event {
                InputEvent::Focus => {
                    if this.auto_scroll {
                        this.auto_scroll = false;
                        cx.notify();
                    }
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_hex_offset_jump(window, cx);
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &marker_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && this.marker_bar_open {
                    this.commit_marker_bar_input(window, cx);
                }
            },
        ));
        for raw_input in [&raw_send_delay_input, &raw_send_chunk_input] {
            subscriptions.push(cx.subscribe_in(
                raw_input,
                window,
                |this, _state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { .. })
                        && this.raw_send_path.is_some()
                    {
                        this.confirm_start_raw_send(window, cx);
                    }
                },
            ));
        }
        subscriptions.push(cx.subscribe_in(
            &tx_input,
            window,
            |this, state, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Change)
                    && !this.is_tx_multiline()
                    && state.read(cx).value().contains('\n')
                {
                    // Auto-expand when user pastes or enters multi-line content in compact mode.
                    this.tx_height = TX_EXPANDED_HEIGHT;
                    cx.notify();
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &tx_repeat_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. })
                    && matches!(this.session.status(), SessionStatus::Connected)
                    && !this.tx_repeat_running
                {
                    this.toggle_tx_repeat(window, cx);
                }
            },
        ));
        for seq_input in [&seq_step_payload_input, &seq_step_delay_input] {
            subscriptions.push(cx.subscribe_in(
                seq_input,
                window,
                |this, _state, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::PressEnter { shift: false, .. })
                        && this.seq_editor_open
                    {
                        this.add_sequence_draft_step(window, cx);
                    }
                },
            ));
        }

        let mut session = Session::new();
        let initial_custom_log_dir = saved_cfg
            .log_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from);
        let has_custom_log_dir = initial_custom_log_dir.is_some();
        session.set_log_dir(initial_custom_log_dir);
        let initial_timestamp_mode = initial_profile
            .as_ref()
            .map(PortProfile::effective_timestamp_mode)
            .unwrap_or(TimestampMode::Absolute);
        if let Some(profile) = &initial_profile {
            session.set_framing(SerialFraming {
                data_bits: SerialFraming::parse_data_bits(profile.data_bits_label()),
                parity: SerialFraming::parse_parity(profile.parity_label()),
                stop_bits: SerialFraming::parse_stop_bits(profile.stop_bits_label()),
                flow_control: SerialFraming::parse_flow_control(profile.flow_control_label()),
            });
            session.set_modem_lines_initial(ModemControlLines {
                dtr: profile.dtr,
                rts: profile.rts,
            });
            session.set_timestamp_prefix(initial_timestamp_mode.writes_prefix());
            session.set_auto_reconnect(profile.auto_reconnect);
        }
        session.set_triggers(saved_cfg.auto_triggers.clone());
        let loaded_highlights = load_highlight_profiles();
        let preferred_highlight = initial_profile
            .as_ref()
            .and_then(|p| p.highlight_profile.as_deref())
            .unwrap_or(saved_cfg.default_highlight.as_str());
        let active_highlight_id = loaded_highlights
            .profiles
            .iter()
            .find(|p| p.id.as_ref() == preferred_highlight)
            .map(|p| p.id.clone())
            .unwrap_or_else(|| SharedString::new_static(HighlightProfile::DEFAULT_ID));
        let scroll_handle = UniformListScrollHandle::new();
        let term_scroll_handle = UniformListScrollHandle::new();
        let hex_scroll_handle = UniformListScrollHandle::new();

        // Focus this panel's active viewport on creation so `/`, `?`, PgUp/PgDn work immediately.
        cx.defer_in(window, |this, window, cx| {
            this.focus_active_viewport(window, cx);
        });

        Self {
            panel_uid,
            has_split_panes,
            tab_group: None,
            tab_note: initial_tab_note,
            tab_note_editing: false,
            tab_note_input,
            focus_handle,
            term_focus_handle,
            preset_title: SharedString::new_static(preset.title),
            view_mode: preset.default_mode,
            port_select,
            baud_select,
            selected_baud,
            baud_options,
            baud_input,
            baud_editing: false,
            baud_pending_delete: None,
            baud_delete_menu: None,
            data_bits_select,
            parity_select,
            stop_bits_select,
            flow_control_select,
            search_input,
            hex_search_input,
            hex_offset_input,
            marker_input,
            tx_input,
            scroll_handle,
            term_scroll_handle,
            hex_scroll_handle,
            session,
            port_lease: None,
            highlight_profiles: loaded_highlights.profiles,
            active_highlight_id,
            search: SearchState::default(),
            hex_search: HexSearchState::default(),
            log_selection: LogSelection::default(),
            term_selection: LogSelection::default(),
            hex_selection: LogSelection::default(),
            term_size_dirty: false,
            pending_vim_key: None,
            pending_vim_jump: false,
            search_confirmed_once: false,
            hex_pending_jump: false,
            hex_search_confirmed_once: false,
            serial_params_open: false,
            search_bar_open: false,
            marker_bar_open: false,
            raw_send_path: None,
            raw_send_file_size: 0,
            raw_send_chunk_mode: false,
            raw_send_eol: RawLineEnding::AsIs,
            raw_send_delay_input,
            raw_send_chunk_input,
            tx_bar_open: false,
            quick_commands_open: false,
            qc_active_tab: QuickCommandsTab::Commands,
            quick_commands: saved_cfg.quick_commands,
            qc_editor_open: false,
            qc_editing_id: None,
            qc_name_input,
            qc_payload_input,
            qc_editor_hex: false,
            qc_editor_eol: LineEnding::CrLf,
            qc_editor_error: None,
            command_sequences: saved_cfg.command_sequences,
            seq_editor_open: false,
            seq_editing_id: None,
            seq_name_input,
            seq_step_payload_input,
            seq_step_delay_input,
            seq_step_hex: false,
            seq_step_eol: LineEnding::CrLf,
            seq_draft_steps: Vec::new(),
            seq_draft_loop: false,
            seq_editor_error: None,
            active_sequence: None,
            auto_triggers: saved_cfg.auto_triggers,
            triggers_armed: true,
            trigger_hit_counts: HashMap::new(),
            trigger_disarmed_oneshots: HashSet::new(),
            trigger_alert_banner: None,
            trg_editor_open: false,
            trg_editing_id: None,
            trg_name_input,
            trg_pattern_input,
            trg_reply_input,
            trg_delay_input,
            trg_cooldown_input,
            trg_editor_regex: false,
            trg_editor_case: false,
            trg_editor_one_shot: false,
            trg_editor_action: TriggerAction::Reply,
            trg_editor_hex: false,
            trg_editor_eol: LineEnding::CrLf,
            trg_editor_error: None,
            tx_height: TX_COMPACT_HEIGHT,
            tx_resize_drag: None,
            tx_hex_mode: initial_tx_hex_mode,
            tx_line_ending: initial_tx_line_ending,
            tx_repeat_input,
            tx_repeat_running: false,
            tx_repeat_count: 0,
            tx_history: saved_cfg.tx_history,
            tx_history_cursor: None,
            auto_scroll: true,
            toolbar_width: 0.0,
            font_size: saved_cfg.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE),
            has_custom_log_dir,
            timestamp_mode: initial_timestamp_mode,
            log_h_scroll_px: 0.0,
            log_max_line_chars: 0,
            log_h_drag: None,
            last_auto_scroll_top: px(0.),
            synced_port_rev: initial_rev,
            synced_config_rev: initial_config_rev,
            synced_lang: current_lang,
            status_message: SharedString::new_static(t.status_ready),
            connection_error: None,
            zmodem_prompt_open: false,
            event_task: None,
            search_task: None,
            hex_search_task: None,
            tx_repeat_task: None,
            seq_run_task: None,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn selected_port_descriptor(&self, cx: &App) -> Option<PortDescriptor> {
        self.port_select.read(cx).selected_value().cloned()
    }

    fn selected_port_name(&self, cx: &App) -> SharedString {
        self.selected_port_descriptor(cx)
            .map(|p| p.port_name)
            .unwrap_or_else(|| SharedString::new_static("No Port"))
    }

    fn selected_baud_u32(&self) -> u32 {
        self.selected_baud.parse::<u32>().unwrap_or(115_200)
    }

    pub(crate) fn selected_baud(&self) -> &SharedString {
        &self.selected_baud
    }

    pub(crate) fn is_selected_baud_custom(&self) -> bool {
        !is_builtin_baud_rate(self.selected_baud.as_ref())
    }

    pub(crate) fn open_baud_context_menu(
        &mut self,
        baud: SharedString,
        position: Point<Pixels>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_active() || is_builtin_baud_rate(baud.as_ref()) {
            return;
        }
        self.baud_delete_menu = Some(BaudDeleteMenu { baud, position });
        cx.notify();
    }

    fn toggle_pending_baud_delete(
        &mut self,
        baud: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.is_active() || is_builtin_baud_rate(baud.as_ref()) {
            return;
        }
        if self.baud_pending_delete.as_ref() == Some(&baud) {
            self.baud_pending_delete = None;
        } else {
            self.baud_pending_delete = Some(baud);
        }
        self.refresh_baud_select_items(window, cx);
        cx.notify();
    }

    fn refresh_baud_select_items(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = build_baud_select_items(
            &self.baud_options,
            self.baud_pending_delete.as_deref(),
            Some(cx.weak_entity()),
        );
        self.baud_select.update(cx, |state, cx| {
            state.set_items(items, window, cx);
        });
    }

    fn delete_custom_baud_rate(
        &mut self,
        baud_label: &str,
        keep_dropdown_open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.baud_delete_menu = None;
        self.baud_pending_delete = None;
        if self.session.is_active() || is_builtin_baud_rate(baud_label) {
            return;
        }

        if let Ok(baud_num) = baud_label.parse::<u32>() {
            config_store::update(cx, |cfg| {
                cfg.remove_custom_baud(baud_num);
            });
        }

        self.baud_options.retain(|b| b.as_ref() != baud_label);
        let was_selected = self.selected_baud.as_ref() == baud_label;
        if was_selected {
            self.selected_baud = SharedString::new_static(BAUD_RATES[0]);
        }

        let row = self
            .baud_options
            .iter()
            .position(|b| b == &self.selected_baud)
            .unwrap_or(0);
        let items = build_baud_select_items(&self.baud_options, None, Some(cx.weak_entity()));
        self.baud_select.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_index(Some(IndexPath::default().row(row)), window, cx);
        });

        if was_selected {
            self.persist_current_port_profile(cx);
        }
        self.synced_config_rev = config_store::revision(cx);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已删除自定义波特率 {baud_label} bps")),
            Language::En => SharedString::from(format!("Deleted custom baud rate {baud_label} bps")),
        };
        if !keep_dropdown_open {
            self.focus_active_viewport(window, cx);
        }
        cx.notify();
    }

    fn sync_shared_config_from_store(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved_cfg = config_store::read(cx);
        let synced_font = saved_cfg.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if self.font_size != synced_font {
            self.font_size = synced_font;
            self.clamp_log_h_scroll();
        }
        let desired_custom_dir = saved_cfg
            .log_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from);
        let desired_has_custom = desired_custom_dir.is_some();
        let effective_target = desired_custom_dir
            .clone()
            .unwrap_or_else(default_log_dir);
        if self.has_custom_log_dir != desired_has_custom
            || self.session.log_dir() != effective_target.as_path()
        {
            self.has_custom_log_dir = desired_has_custom;
            self.session.set_log_dir(desired_custom_dir);
        }
        if self.quick_commands != saved_cfg.quick_commands {
            self.quick_commands = saved_cfg.quick_commands;
            if let Some(edit_id) = &self.qc_editing_id
                && !self.quick_commands.iter().any(|c| &c.id == edit_id)
            {
                self.qc_editor_open = false;
                self.qc_editing_id = None;
                self.qc_editor_error = None;
            }
        }
        if self.command_sequences != saved_cfg.command_sequences {
            self.command_sequences = saved_cfg.command_sequences;
            if let Some(edit_id) = &self.seq_editing_id
                && !self.command_sequences.iter().any(|s| &s.id == edit_id)
            {
                self.seq_editor_open = false;
                self.seq_editing_id = None;
                self.seq_editor_error = None;
            }
            if let Some(run) = &self.active_sequence
                && !self
                    .command_sequences
                    .iter()
                    .any(|s| s.id == run.sequence_id)
            {
                self.stop_command_sequence(false, cx);
            }
        }
        if self.auto_triggers != saved_cfg.auto_triggers {
            self.auto_triggers = saved_cfg.auto_triggers;
            if let Some(edit_id) = &self.trg_editing_id
                && !self.auto_triggers.iter().any(|t| &t.id == edit_id)
            {
                self.trg_editor_open = false;
                self.trg_editing_id = None;
                self.trg_editor_error = None;
            }
            self.trigger_disarmed_oneshots
                .retain(|id| self.auto_triggers.iter().any(|t| &t.id == id));
            self.sync_triggers_to_session();
        }
        let mut desired = static_options(BAUD_RATES);
        for &custom_baud in &saved_cfg.custom_baud_rates {
            let label = SharedString::from(custom_baud.to_string());
            if !desired.iter().any(|b| b == &label) {
                desired.push(label);
            }
        }
        // Keep an active session's running baud rate visible even if deleted from another tab.
        if self.session.is_active() && !desired.iter().any(|b| b == &self.selected_baud) {
            desired.push(self.selected_baud.clone());
        }
        if desired == self.baud_options {
            return;
        }
        self.baud_options = desired;
        if let Some(pending) = &self.baud_pending_delete
            && !self.baud_options.iter().any(|b| b == pending)
        {
            self.baud_pending_delete = None;
        }
        if !self.baud_options.iter().any(|b| b == &self.selected_baud) {
            self.selected_baud = SharedString::new_static(BAUD_RATES[0]);
        }
        let row = self
            .baud_options
            .iter()
            .position(|b| b == &self.selected_baud)
            .unwrap_or(0);
        let items = build_baud_select_items(
            &self.baud_options,
            self.baud_pending_delete.as_deref(),
            Some(cx.weak_entity()),
        );
        self.baud_select.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_index(Some(IndexPath::default().row(row)), window, cx);
        });
    }

    fn restore_baud_select_index(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let row = self
            .baud_options
            .iter()
            .position(|b| b == &self.selected_baud)
            .unwrap_or(0);
        self.baud_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(row)), window, cx);
        });
    }

    pub(crate) fn begin_custom_baud_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.is_active() {
            return;
        }
        self.baud_editing = true;
        self.baud_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.baud_editing {
                this.baud_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_custom_baud_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.baud_editing {
            return;
        }
        self.baud_editing = false;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    fn commit_custom_baud_edit(
        &mut self,
        from_blur: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.baud_editing {
            return;
        }
        let raw = self.baud_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            self.baud_editing = false;
            if !from_blur {
                self.focus_active_viewport(window, cx);
            }
            cx.notify();
            return;
        }

        let Some(baud) = parse_custom_baud_rate(trimmed) else {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "无效波特率“{trimmed}”（请输入 {MIN_CUSTOM_BAUD}–{MAX_CUSTOM_BAUD} 之间的整数）"
                )),
                Language::En => SharedString::from(format!(
                    "Invalid baud rate \"{trimmed}\" (enter {MIN_CUSTOM_BAUD}–{MAX_CUSTOM_BAUD})"
                )),
            };
            if from_blur {
                self.baud_editing = false;
            }
            cx.notify();
            return;
        };

        let label = SharedString::from(baud.to_string());
        let row = if let Some(idx) = self.baud_options.iter().position(|b| b == &label) {
            idx
        } else {
            self.baud_options.push(label.clone());
            self.baud_options.len() - 1
        };
        self.baud_pending_delete = None;
        let items = build_baud_select_items(&self.baud_options, None, Some(cx.weak_entity()));
        self.baud_select.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            state.set_selected_index(Some(IndexPath::default().row(row)), window, cx);
        });
        self.selected_baud = label;
        self.baud_editing = false;
        if !is_builtin_baud_rate(self.selected_baud.as_ref()) {
            config_store::update(cx, |cfg| {
                cfg.record_custom_baud(baud);
            });
        }
        self.persist_current_port_profile(cx);
        self.synced_config_rev = config_store::revision(cx);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("波特率已设置为 {baud} bps")),
            Language::En => SharedString::from(format!("Baud rate set to {baud} bps")),
        };
        if !from_blur {
            self.focus_active_viewport(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn selected_framing(&self, cx: &App) -> SerialFraming {
        let data = self
            .data_bits_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_ref())
            .unwrap_or("8");
        let parity = self
            .parity_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_ref())
            .unwrap_or("None");
        let stop = self
            .stop_bits_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_ref())
            .unwrap_or("1");
        let flow = self
            .flow_control_select
            .read(cx)
            .selected_value()
            .map(|s| s.as_ref())
            .unwrap_or("None");

        SerialFraming {
            data_bits: SerialFraming::parse_data_bits(data),
            parity: SerialFraming::parse_parity(parity),
            stop_bits: SerialFraming::parse_stop_bits(stop),
            flow_control: SerialFraming::parse_flow_control(flow),
        }
    }

    fn short_tab_label(&self, cx: &App) -> SharedString {
        let port = self.selected_port_descriptor(cx);
        format_tab_label_with_note(
            self.tab_note.as_deref(),
            port.as_ref(),
            &self.preset_title,
        )
    }

    fn notify_tab_group(&self, cx: &mut App) {
        if let Some(group) = &self.tab_group {
            _ = group.update(cx, |_, cx| cx.notify());
        }
    }

    pub(crate) fn has_tab_note(&self) -> bool {
        self.tab_note.is_some()
    }

    pub(crate) fn is_capture_active(&self) -> bool {
        self.session.is_active()
    }

    pub(crate) fn is_transfer_active(&self) -> bool {
        self.session.is_transferring()
    }

    pub(crate) fn display_tab_label(&self, cx: &App) -> SharedString {
        self.short_tab_label(cx)
    }

    pub(crate) fn force_disconnect(&mut self, cx: &mut Context<Self>) {
        self.disconnect(cx);
    }

    pub(crate) fn restore_viewport_focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn is_editing_tab_note(&self) -> bool {
        self.tab_note_editing
    }

    pub(crate) fn tab_note_input(&self) -> Entity<InputState> {
        self.tab_note_input.clone()
    }

    pub(crate) fn begin_tab_note_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = self.tab_note.clone().unwrap_or_default();
        self.tab_note_editing = true;
        self.tab_note_input.update(cx, |input, cx| {
            input.set_value(current, window, cx);
        });
        self.notify_tab_group(cx);
        cx.defer_in(window, |this, window, cx| {
            if this.tab_note_editing {
                this.tab_note_input.focus_handle(cx).focus(window, cx);
                this.tab_note_input.update(cx, |input, cx| {
                    input.select_all(window, cx);
                });
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_tab_note_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.tab_note_editing {
            return;
        }
        self.tab_note_editing = false;
        self.notify_tab_group(cx);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn commit_tab_note_edit(
        &mut self,
        from_blur: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.tab_note_editing {
            return;
        }
        let raw = self.tab_note_input.read(cx).value().to_string();
        let trimmed = raw.trim();
        self.tab_note = (!trimmed.is_empty()).then(|| SharedString::from(trimmed.to_owned()));
        self.tab_note_editing = false;
        self.persist_current_port_profile(cx);
        self.notify_tab_group(cx);
        if !from_blur {
            self.focus_active_viewport(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn clear_tab_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tab_note = None;
        self.tab_note_editing = false;
        self.persist_current_port_profile(cx);
        self.notify_tab_group(cx);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    fn persist_current_port_profile(&self, cx: &mut Context<Self>) {
        let Some(port) = self.selected_port_descriptor(cx) else {
            return;
        };
        let note = self.tab_note.as_ref().map(|s| s.to_string());
        let baud_rate = self.selected_baud_u32();
        let framing = self.selected_framing(cx);
        let modem_lines = self.session.modem_lines();
        let timestamp_mode = self.timestamp_mode;
        let timestamp_prefix = timestamp_mode.writes_prefix();
        let auto_reconnect = self.session.auto_reconnect();
        let highlight_profile = Some(self.active_highlight_id.to_string());
        let tx_hex_mode = self.tx_hex_mode;
        let tx_line_ending = SavedLineEnding::from(self.tx_line_ending);

        config_store::update(cx, |cfg| {
            cfg.upsert_port_profile(&port.port_name, |p| {
                p.note = note;
                p.baud_rate = baud_rate;
                p.apply_framing(framing);
                p.dtr = modem_lines.dtr;
                p.rts = modem_lines.rts;
                p.timestamp_prefix = timestamp_prefix;
                p.timestamp_mode = Some(timestamp_mode);
                p.auto_reconnect = auto_reconnect;
                p.highlight_profile = highlight_profile;
                p.tx_hex_mode = tx_hex_mode;
                p.tx_line_ending = tx_line_ending;
            });
        });
    }

    fn apply_saved_port_profile(
        &mut self,
        port_name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved_cfg = config_store::read(cx);
        let Some(profile) = saved_cfg.port_profile(port_name).cloned() else {
            // Avoid leaking the previous port's custom device note onto an unrelated port.
            self.tab_note = None;
            return;
        };

        self.tab_note = profile.note.clone().map(SharedString::from);

        let baud_label = SharedString::from(profile.baud_rate.to_string());
        let baud_row = if let Some(idx) = self.baud_options.iter().position(|b| b == &baud_label) {
            idx
        } else {
            self.baud_options.push(baud_label.clone());
            let items = build_baud_select_items(&self.baud_options, None, Some(cx.weak_entity()));
            self.baud_select.update(cx, |state, cx| {
                state.set_items(items, window, cx);
            });
            self.baud_options.len() - 1
        };
        self.selected_baud = baud_label;
        self.baud_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(baud_row)), window, cx);
        });

        let data_row = option_row(DATA_BITS_OPTIONS, profile.data_bits_label()).unwrap_or(0);
        let parity_row = option_row(PARITY_OPTIONS, profile.parity_label()).unwrap_or(0);
        let stop_row = option_row(STOP_BITS_OPTIONS, profile.stop_bits_label()).unwrap_or(0);
        let flow_row = option_row(FLOW_CONTROL_OPTIONS, profile.flow_control_label()).unwrap_or(0);
        self.data_bits_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(data_row)), window, cx);
        });
        self.parity_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(parity_row)), window, cx);
        });
        self.stop_bits_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(stop_row)), window, cx);
        });
        self.flow_control_select.update(cx, |state, cx| {
            state.set_selected_index(Some(IndexPath::default().row(flow_row)), window, cx);
        });
        let framing = self.selected_framing(cx);
        self.session.set_framing(framing);
        self.session.set_modem_lines_initial(ModemControlLines {
            dtr: profile.dtr,
            rts: profile.rts,
        });

        self.timestamp_mode = profile.effective_timestamp_mode();
        self.session
            .set_timestamp_prefix(self.timestamp_mode.writes_prefix());
        self.session.set_auto_reconnect(profile.auto_reconnect);

        if let Some(hl_id) = profile.highlight_profile.as_deref()
            && let Some(found) = self
                .highlight_profiles
                .iter()
                .find(|p| p.id.as_ref() == hl_id)
                .map(|p| p.id.clone())
        {
            self.active_highlight_id = found;
        }

        self.tx_hex_mode = profile.tx_hex_mode;
        self.tx_line_ending = profile.tx_line_ending.into();
    }

    fn on_port_selected(&mut self, port: PortDescriptor, window: &mut Window, cx: &mut Context<Self>) {
        self.connection_error = None;
        self.apply_saved_port_profile(&port.port_name, window, cx);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!(
                "已选择 {} — 点击“连接”开始采集",
                port.display_title
            )),
            Language::En => SharedString::from(format!(
                "Selected {} — click Connect to start capture",
                port.display_title
            )),
        };
        self.notify_tab_group(cx);
        cx.notify();
    }

    pub(crate) fn dismiss_connection_error(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connection_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    fn sync_ports_from_catalog(
        &mut self,
        catalog: &Entity<PortCatalog>,
        announce_diff: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (rev, items, diff) = {
            let cat = catalog.read(cx);
            let items: Vec<PortSelectItem> =
                cat.ports().iter().cloned().map(PortSelectItem).collect();
            (cat.revision(), items, cat.last_diff().clone())
        };
        self.synced_port_rev = rev;

        let is_empty = items.is_empty();
        let prev_port = self.selected_port_descriptor(cx).map(|p| p.port_name);

        self.port_select.update(cx, |state, cx| {
            state.set_items(items, window, cx);
            if is_empty {
                state.set_selected_index(None, window, cx);
            } else if state.selected_value().is_none() {
                state.set_selected_index(Some(IndexPath::default()), window, cx);
            }
        });

        let next_port = self.selected_port_descriptor(cx).map(|p| p.port_name);
        if next_port != prev_port
            && let Some(port_name) = next_port
        {
            self.apply_saved_port_profile(&port_name, window, cx);
        }

        if announce_diff {
            if !diff.added.is_empty() {
                let joined = diff
                    .added
                    .iter()
                    .map(|s| s.as_ref())
                    .collect::<Vec<_>>()
                    .join(", ");
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("检测到新串口: {joined}")),
                    Language::En => SharedString::from(format!("Detected new port(s): {joined}")),
                };
            } else if !diff.removed.is_empty() {
                let joined = diff
                    .removed
                    .iter()
                    .map(|s| s.as_ref())
                    .collect::<Vec<_>>()
                    .join(", ");
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("串口已移除: {joined}")),
                    Language::En => SharedString::from(format!("Port(s) removed: {joined}")),
                };
            }
        }
        self.notify_tab_group(cx);
        cx.notify();
    }

    fn on_port_catalog_updated(
        &mut self,
        catalog: Entity<PortCatalog>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let rev = catalog.read(cx).revision();
        if rev == self.synced_port_rev {
            // Only active-port ownership leases changed; repaint Connect button & dropdown badges.
            cx.notify();
            return;
        }
        // Never disturb the displayed port of an actively connected session;
        // it will sync cleanly once disconnected.
        if self.session.is_active() {
            return;
        }
        self.sync_ports_from_catalog(&catalog, true, window, cx);
    }

    pub(crate) fn refresh_ports(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        port_catalog::refresh_now(cx);
        let catalog = port_catalog::global(cx);
        let count = catalog.read(cx).ports().len();
        self.sync_ports_from_catalog(&catalog, false, window, cx);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已刷新串口列表（发现 {count} 个串口）")),
            Language::En => SharedString::from(format!("Refreshed serial ports ({count} found)")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn set_view_mode(
        &mut self,
        mode: SessionViewMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode == mode {
            self.focus_active_viewport(window, cx);
            return;
        }
        self.view_mode = mode;
        self.last_auto_scroll_top = px(0.);
        match self.view_mode {
            SessionViewMode::Terminal => {
                self.search.filter_only = false;
                self.term_focus_handle.focus(window, cx);
                cx.defer_in(window, |this, window, cx| {
                    if this.view_mode == SessionViewMode::Terminal {
                        this.term_focus_handle.focus(window, cx);
                    }
                });
                let total = self.session.terminal().total_rows();
                if total > 0 {
                    self.term_scroll_handle
                        .scroll_to_item_strict(total - 1, ScrollStrategy::Bottom);
                }
            }
            SessionViewMode::Log => {
                if self.auto_scroll {
                    self.scroll_to_view_bottom();
                }
                self.focus_handle.focus(window, cx);
                cx.defer_in(window, |this, window, cx| {
                    if this.view_mode == SessionViewMode::Log {
                        this.focus_handle.focus(window, cx);
                    }
                });
            }
            SessionViewMode::Hex => {
                self.search.filter_only = false;
                if self.auto_scroll {
                    self.scroll_to_view_bottom();
                }
                self.focus_handle.focus(window, cx);
                cx.defer_in(window, |this, window, cx| {
                    if this.view_mode == SessionViewMode::Hex {
                        this.focus_handle.focus(window, cx);
                    }
                });
            }
        }
        if self.view_mode == SessionViewMode::Hex {
            if !self.hex_search.query.is_empty() {
                self.schedule_full_hex_search(false, cx);
            }
        } else if !self.search.query.is_empty() {
            self.schedule_full_search(false, cx);
        }
        cx.notify();
    }

    fn send_terminal_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.term_selection.clear();
        if let Err(err) = self.session.send_raw_bytes(bytes) {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("终端输入失败: {err}")),
                Language::En => SharedString::from(format!("Terminal TX failed: {err}")),
            };
        } else {
            self.auto_scroll = true;
            let total = self.session.terminal().total_rows();
            if total > 0 {
                self.term_scroll_handle
                    .scroll_to_item_strict(total - 1, ScrollStrategy::Bottom);
            }
        }
        cx.notify();
    }

    fn on_terminal_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modes = self.session.terminal().modes();
        match encode_key_down(event, modes.app_cursor_keys) {
            TerminalKeyAction::SendBytes(bytes) => {
                cx.stop_propagation();
                self.send_terminal_bytes(bytes, cx);
            }
            TerminalKeyAction::PasteClipboard => {
                cx.stop_propagation();
                self.paste_to_terminal(cx);
            }
            TerminalKeyAction::CopySelectionOrScreen => {
                cx.stop_propagation();
                self.copy_terminal_selection_or_screen(cx);
            }
            TerminalKeyAction::Ignore => {}
        }
    }

    fn paste_to_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            && !text.is_empty()
        {
            let modes = self.session.terminal().modes();
            let chunks = build_paced_paste_chunks(&text, modes.bracketed_paste);
            let is_paced = chunks.len() > 1;
            let chunk_count = chunks.len();
            match self.session.send_paced_paste(chunks) {
                Ok(total_bytes) => {
                    self.term_selection.clear();
                    self.auto_scroll = true;
                    let total = self.session.terminal().total_rows();
                    if total > 0 {
                        self.term_scroll_handle
                            .scroll_to_item_strict(total - 1, ScrollStrategy::Bottom);
                    }
                    if is_paced {
                        self.status_message = match i18n::lang(cx) {
                            Language::Zh => SharedString::from(format!(
                                "终端流控粘贴中（{total_bytes} 字节 / 分 {chunk_count} 段防丢字，按 `Ctrl+C` 可中断）"
                            )),
                            Language::En => SharedString::from(format!(
                                "Paced paste ({total_bytes} B in {chunk_count} FIFO-safe chunks; `Ctrl+C` aborts)"
                            )),
                        };
                    }
                }
                Err(err) => {
                    self.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("粘贴发送失败: {err}")),
                        Language::En => SharedString::from(format!("Paste TX failed: {err}")),
                    };
                }
            }
            cx.notify();
        }
    }

    fn copy_terminal_selection(&mut self, cx: &mut Context<Self>) -> bool {
        let total = self.session.terminal().total_rows();
        if total == 0 {
            return false;
        }
        if let Some((start, end)) = self.term_selection.char_span() {
            let start_row = start.row.min(total - 1);
            let end_row = end.row.min(total - 1);
            let mut out = String::new();
            for row in start_row..=end_row {
                if row > start_row {
                    out.push('\n');
                }
                let text = self
                    .session
                    .terminal()
                    .row_display_text(row)
                    .unwrap_or_default();
                let piece = if start_row == end_row {
                    slice_log_text(&text, start.col, end.col)
                } else if row == start_row {
                    slice_log_text(&text, start.col, text.len()).trim_end()
                } else if row == end_row {
                    slice_log_text(&text, 0, end.col)
                } else {
                    text.trim_end()
                };
                out.push_str(piece);
            }
            if out.is_empty() {
                return false;
            }
            let char_count = out.chars().count();
            cx.write_to_clipboard(ClipboardItem::new_string(out));
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已复制 {char_count} 个终端字符到剪贴板")),
                Language::En => SharedString::from(format!("Copied {char_count} terminal chars to clipboard")),
            };
            cx.notify();
            return true;
        }
        if let Some(range) = self.term_selection.line_range() {
            let start_row = (*range.start()).min(total - 1);
            let end_row = (*range.end()).min(total - 1);
            let mut out = String::new();
            for row in start_row..=end_row {
                if row > start_row {
                    out.push('\n');
                }
                if let Some(text) = self.session.terminal().row_display_text(row) {
                    out.push_str(text.trim_end());
                }
            }
            let line_count = end_row - start_row + 1;
            cx.write_to_clipboard(ClipboardItem::new_string(out));
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已复制 {line_count} 行终端文本到剪贴板")),
                Language::En => SharedString::from(format!("Copied {line_count} terminal line(s) to clipboard")),
            };
            cx.notify();
            return true;
        }
        false
    }

    fn copy_terminal_selection_or_screen(&mut self, cx: &mut Context<Self>) {
        if !self.copy_terminal_selection(cx) {
            self.copy_terminal_screen(cx);
        }
    }

    fn copy_terminal_screen(&mut self, cx: &mut Context<Self>) {
        let text = self.session.terminal().active_screen_text();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_message = SharedString::new_static(i18n::t(cx).term_copied_status);
        cx.notify();
    }

    fn sync_terminal_size_to_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let modes = self.session.terminal().modes();
        let cmd = format!("stty rows {} cols {}\r", modes.rows, modes.cols);
        match self.session.send_raw_bytes(cmd.into_bytes()) {
            Ok(_) => {
                self.term_size_dirty = false;
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!(
                        "已同步远端终端尺寸: {}×{} (stty)",
                        modes.cols, modes.rows
                    )),
                    Language::En => SharedString::from(format!(
                        "Synced remote TTY size: {}×{} (stty)",
                        modes.cols, modes.rows
                    )),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("同步终端尺寸失败: {err}")),
                    Language::En => SharedString::from(format!("Sync TTY size failed: {err}")),
                };
            }
        }
        self.term_focus_handle.focus(window, cx);
        cx.notify();
    }

    fn on_term_row_mouse_down(
        &mut self,
        row_idx: usize,
        event: &MouseDownEvent,
        text_layout: &TextLayout,
        line_len: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.term_focus_handle.focus(window, cx);
        if event.click_count >= 3 {
            self.auto_scroll = false;
            self.term_selection.start_mouse_line(row_idx, false);
            cx.notify();
            return;
        }
        let col = hit_test_term_text(text_layout, event.position, line_len);
        if event.click_count == 2 && !event.modifiers.shift {
            self.auto_scroll = false;
            if let Some(text) = self.session.terminal().row_display_text(row_idx) {
                let range = word_range_at(&text, col);
                if range.start < range.end {
                    self.term_selection.select_char_range(row_idx, range);
                } else {
                    self.term_selection.start_mouse_char(row_idx, col, false);
                }
            } else {
                self.term_selection.start_mouse_char(row_idx, col, false);
            }
        } else {
            self.term_selection
                .start_mouse_char(row_idx, col, event.modifiers.shift);
        }
        cx.notify();
    }

    fn extend_term_mouse_selection(
        &mut self,
        row_idx: usize,
        event: &MouseMoveEvent,
        text_layout: &TextLayout,
        line_len: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.term_selection.dragging {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            self.term_selection.dragging = false;
            return;
        }
        let changed = match self.term_selection.kind {
            SelectionKind::Line => self.term_selection.extend_mouse_line(row_idx),
            SelectionKind::Char => {
                let col = hit_test_term_text(text_layout, event.position, line_len);
                self.term_selection.extend_mouse_char(row_idx, col)
            }
        };
        if changed {
            self.auto_scroll = false;
            cx.notify();
        }
    }

    pub(crate) fn toggle_quick_commands_drawer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_commands_open = !self.quick_commands_open;
        if !self.quick_commands_open {
            self.qc_editor_open = false;
            self.qc_editing_id = None;
            self.qc_editor_error = None;
            self.seq_editor_open = false;
            self.seq_editing_id = None;
            self.seq_editor_error = None;
            self.trg_editor_open = false;
            self.trg_editing_id = None;
            self.trg_editor_error = None;
            self.focus_active_viewport(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn set_qc_active_tab(
        &mut self,
        tab: QuickCommandsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.qc_active_tab == tab {
            return;
        }
        self.qc_active_tab = tab;
        if tab != QuickCommandsTab::Commands {
            self.qc_editor_open = false;
            self.qc_editing_id = None;
            self.qc_editor_error = None;
        }
        if tab != QuickCommandsTab::Sequences {
            self.seq_editor_open = false;
            self.seq_editing_id = None;
            self.seq_editor_error = None;
        }
        if tab != QuickCommandsTab::Triggers {
            self.trg_editor_open = false;
            self.trg_editing_id = None;
            self.trg_editor_error = None;
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn begin_add_quick_command(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_commands_open = true;
        self.qc_editor_open = true;
        self.qc_editing_id = None;
        self.qc_editor_hex = self.tx_hex_mode;
        self.qc_editor_eol = self.tx_line_ending;
        self.qc_editor_error = None;
        let t = i18n::t(cx);
        let payload_ph = if self.qc_editor_hex {
            t.qc_payload_hex_placeholder
        } else {
            t.qc_payload_ascii_placeholder
        };
        self.qc_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.qc_payload_input.update(cx, |input, cx| {
            input.set_placeholder(payload_ph, window, cx);
            input.set_value("", window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.qc_editor_open {
                this.qc_name_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_edit_quick_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.quick_commands.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.quick_commands_open = true;
        self.qc_editor_open = true;
        self.qc_editing_id = Some(cmd.id);
        self.qc_editor_hex = cmd.hex_mode;
        self.qc_editor_eol = cmd.line_ending.into();
        self.qc_editor_error = None;
        let t = i18n::t(cx);
        let payload_ph = if self.qc_editor_hex {
            t.qc_payload_hex_placeholder
        } else {
            t.qc_payload_ascii_placeholder
        };
        self.qc_name_input.update(cx, |input, cx| {
            input.set_value(cmd.name, window, cx);
        });
        self.qc_payload_input.update(cx, |input, cx| {
            input.set_placeholder(payload_ph, window, cx);
            input.set_value(cmd.payload, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.qc_editor_open {
                this.qc_payload_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_quick_command_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.qc_editor_open = false;
        self.qc_editing_id = None;
        self.qc_editor_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_qc_editor_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.qc_editor_hex = !self.qc_editor_hex;
        self.qc_editor_error = None;
        let t = i18n::t(cx);
        let ph = if self.qc_editor_hex {
            t.qc_payload_hex_placeholder
        } else {
            t.qc_payload_ascii_placeholder
        };
        self.qc_payload_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cycle_qc_editor_eol(&mut self, cx: &mut Context<Self>) {
        self.qc_editor_eol = self.qc_editor_eol.cycle();
        cx.notify();
    }

    pub(crate) fn commit_quick_command_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = self.qc_name_input.read(cx).value().trim().to_owned();
        let payload = self.qc_payload_input.read(cx).value().to_string();
        if payload.trim().is_empty() {
            self.qc_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("命令内容不能为空"),
                Language::En => SharedString::new_static("Command payload cannot be empty"),
            });
            cx.notify();
            return;
        }
        if self.qc_editor_hex
            && let Err(err) = parse_hex_bytes(&payload)
        {
            self.qc_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("HEX 格式错误: {err}")),
                Language::En => SharedString::from(format!("Invalid HEX: {err}")),
            });
            cx.notify();
            return;
        }

        let cmd = QuickCommand {
            id: self.qc_editing_id.clone().unwrap_or_default(),
            name,
            payload,
            hex_mode: self.qc_editor_hex,
            line_ending: SavedLineEnding::from(self.qc_editor_eol),
        };
        let label = cmd.display_name().to_owned();
        config_store::update(cx, |cfg| {
            cfg.upsert_quick_command(cmd);
        });
        self.quick_commands = config_store::read(cx).quick_commands;
        self.synced_config_rev = config_store::revision(cx);
        self.qc_editor_open = false;
        self.qc_editing_id = None;
        self.qc_editor_error = None;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已保存快捷命令“{label}”")),
            Language::En => SharedString::from(format!("Saved quick command \"{label}\"")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_quick_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_name = self
            .quick_commands
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.display_name().to_owned());
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.remove_quick_command(&id_owned);
        });
        self.quick_commands = config_store::read(cx).quick_commands;
        self.synced_config_rev = config_store::revision(cx);
        if self.qc_editing_id.as_deref() == Some(id) {
            self.qc_editor_open = false;
            self.qc_editing_id = None;
            self.qc_editor_error = None;
        }
        if let Some(name) = removed_name {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已删除快捷命令“{name}”")),
                Language::En => SharedString::from(format!("Deleted quick command \"{name}\"")),
            };
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn trigger_quick_command(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.quick_commands.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.fill_quick_command_to_tx(id, window, cx);
            self.status_message = SharedString::new_static(i18n::t(cx).qc_not_connected_hint);
            cx.notify();
            return;
        }

        let eol: LineEnding = cmd.line_ending.into();
        let send_res = if cmd.hex_mode {
            self.session.send_hex(&cmd.payload)
        } else {
            self.session.send_ascii(&cmd.payload, eol)
        };
        match send_res {
            Ok(bytes_sent) => {
                if !cmd.payload.is_empty()
                    && self.tx_history.last().map(String::as_str) != Some(cmd.payload.as_str())
                {
                    self.tx_history.push(cmd.payload.clone());
                    if self.tx_history.len() > MAX_TX_HISTORY {
                        self.tx_history.remove(0);
                    }
                    let hist_cmd = cmd.payload.clone();
                    config_store::update(cx, |cfg| {
                        cfg.push_tx_history(hist_cmd);
                    });
                    self.synced_config_rev = config_store::revision(cx);
                }
                let title = cmd.display_name();
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => {
                        SharedString::from(format!("已发送快捷命令“{title}”（{bytes_sent} 字节）"))
                    }
                    Language::En => {
                        SharedString::from(format!("Sent \"{title}\" ({bytes_sent} bytes)"))
                    }
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("快捷命令发送失败: {err}")),
                    Language::En => SharedString::from(format!("Quick command TX failed: {err}")),
                };
            }
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn fill_quick_command_to_tx(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(cmd) = self.quick_commands.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        self.tx_bar_open = true;
        self.tx_hex_mode = cmd.hex_mode;
        self.tx_line_ending = cmd.line_ending.into();
        if cmd.payload.contains('\n') && !self.is_tx_multiline() {
            self.tx_height = TX_EXPANDED_HEIGHT;
        }
        self.tx_input.update(cx, |input, cx| {
            input.set_value(cmd.payload, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.tx_bar_open {
                this.tx_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_add_sequence(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Sequences;
        self.qc_editor_open = false;
        self.seq_editor_open = true;
        self.seq_editing_id = None;
        self.seq_draft_steps.clear();
        self.seq_draft_loop = false;
        self.seq_step_hex = self.tx_hex_mode;
        self.seq_step_eol = self.tx_line_ending;
        self.seq_editor_error = None;
        let t = i18n::t(cx);
        let step_ph = if self.seq_step_hex {
            t.seq_step_payload_hex_ph
        } else {
            t.seq_step_payload_ascii_ph
        };
        self.seq_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.seq_step_payload_input.update(cx, |input, cx| {
            input.set_placeholder(step_ph, window, cx);
            input.set_value("", window, cx);
        });
        self.seq_step_delay_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_SEQ_STEP_DELAY_MS, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.seq_editor_open {
                this.seq_name_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_edit_sequence(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(seq) = self.command_sequences.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Sequences;
        self.qc_editor_open = false;
        self.seq_editor_open = true;
        self.seq_draft_loop = seq.is_infinite();
        self.seq_editing_id = Some(seq.id);
        self.seq_draft_steps = seq.steps;
        self.seq_step_hex = false;
        self.seq_step_eol = LineEnding::CrLf;
        self.seq_editor_error = None;
        let t = i18n::t(cx);
        self.seq_name_input.update(cx, |input, cx| {
            input.set_value(seq.name, window, cx);
        });
        self.seq_step_payload_input.update(cx, |input, cx| {
            input.set_placeholder(t.seq_step_payload_ascii_ph, window, cx);
            input.set_value("", window, cx);
        });
        self.seq_step_delay_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_SEQ_STEP_DELAY_MS, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.seq_editor_open {
                this.seq_step_payload_input
                    .focus_handle(cx)
                    .focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_sequence_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seq_editor_open = false;
        self.seq_editing_id = None;
        self.seq_draft_steps.clear();
        self.seq_editor_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_seq_step_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.seq_step_hex = !self.seq_step_hex;
        self.seq_editor_error = None;
        let t = i18n::t(cx);
        let ph = if self.seq_step_hex {
            t.seq_step_payload_hex_ph
        } else {
            t.seq_step_payload_ascii_ph
        };
        self.seq_step_payload_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cycle_seq_step_eol(&mut self, cx: &mut Context<Self>) {
        self.seq_step_eol = self.seq_step_eol.cycle();
        cx.notify();
    }

    pub(crate) fn toggle_seq_draft_loop(&mut self, cx: &mut Context<Self>) {
        self.seq_draft_loop = !self.seq_draft_loop;
        cx.notify();
    }

    fn build_pending_draft_step(&self, cx: &App) -> Result<Option<SequenceStep>, SharedString> {
        let payload = self.seq_step_payload_input.read(cx).value().to_string();
        if payload.trim().is_empty() {
            return Ok(None);
        }
        if self.seq_step_hex
            && let Err(err) = parse_hex_bytes(&payload)
        {
            return Err(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("步骤 HEX 格式错误: {err}")),
                Language::En => SharedString::from(format!("Invalid step HEX: {err}")),
            });
        }
        let delay_raw = self.seq_step_delay_input.read(cx).value().to_string();
        let Some(delay_ms) = parse_step_delay_ms(&delay_raw) else {
            return Err(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "延时必须为 0–{MAX_STEP_DELAY_MS} ms 整数"
                )),
                Language::En => SharedString::from(format!(
                    "Delay must be 0–{MAX_STEP_DELAY_MS} ms"
                )),
            });
        };
        Ok(Some(SequenceStep {
            payload,
            hex_mode: self.seq_step_hex,
            line_ending: SavedLineEnding::from(self.seq_step_eol),
            delay_ms,
        }))
    }

    pub(crate) fn add_sequence_draft_step(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.seq_draft_steps.len() >= MAX_SEQUENCE_STEPS {
            self.seq_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("单个序列最多支持 {MAX_SEQUENCE_STEPS} 个步骤"))
                }
                Language::En => {
                    SharedString::from(format!("Maximum {MAX_SEQUENCE_STEPS} steps per sequence"))
                }
            });
            cx.notify();
            return;
        }
        match self.build_pending_draft_step(cx) {
            Ok(Some(step)) => {
                self.seq_draft_steps.push(step);
                self.seq_editor_error = None;
                self.seq_step_payload_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                self.seq_step_payload_input
                    .focus_handle(cx)
                    .focus(window, cx);
            }
            Ok(None) => {
                self.seq_editor_error = Some(match i18n::lang(cx) {
                    Language::Zh => SharedString::new_static("请输入步骤命令内容"),
                    Language::En => SharedString::new_static("Enter a step command payload"),
                });
            }
            Err(err) => {
                self.seq_editor_error = Some(err);
            }
        }
        cx.notify();
    }

    pub(crate) fn move_sequence_draft_step(
        &mut self,
        index: usize,
        delta: isize,
        cx: &mut Context<Self>,
    ) {
        let len = self.seq_draft_steps.len();
        if index >= len {
            return;
        }
        let target = index as isize + delta;
        if target < 0 || target >= len as isize {
            return;
        }
        self.seq_draft_steps.swap(index, target as usize);
        cx.notify();
    }

    pub(crate) fn remove_sequence_draft_step(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.seq_draft_steps.len() {
            self.seq_draft_steps.remove(index);
            self.seq_editor_error = None;
            cx.notify();
        }
    }

    pub(crate) fn commit_sequence_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Convenience: if the user typed a step and pressed Save directly without clicking +,
        // validate and include that pending step automatically.
        match self.build_pending_draft_step(cx) {
            Ok(Some(step)) => {
                if self.seq_draft_steps.len() < MAX_SEQUENCE_STEPS {
                    self.seq_draft_steps.push(step);
                }
            }
            Ok(None) => {}
            Err(err) => {
                self.seq_editor_error = Some(err);
                cx.notify();
                return;
            }
        }

        if self.seq_draft_steps.is_empty() {
            self.seq_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("请至少添加一个命令步骤"),
                Language::En => SharedString::new_static("Add at least one step to the sequence"),
            });
            cx.notify();
            return;
        }

        let name = self.seq_name_input.read(cx).value().trim().to_owned();
        let seq = CommandSequence {
            id: self.seq_editing_id.clone().unwrap_or_default(),
            name,
            steps: std::mem::take(&mut self.seq_draft_steps),
            repeat_count: if self.seq_draft_loop { 0 } else { 1 },
        };
        let label = seq.display_name().to_owned();
        let edited_id = seq.id.clone();

        if self
            .active_sequence
            .as_ref()
            .is_some_and(|run| !edited_id.is_empty() && run.sequence_id == edited_id)
        {
            self.stop_command_sequence(false, cx);
        }

        config_store::update(cx, |cfg| {
            cfg.upsert_command_sequence(seq);
        });
        self.command_sequences = config_store::read(cx).command_sequences;
        self.synced_config_rev = config_store::revision(cx);
        self.seq_editor_open = false;
        self.seq_editing_id = None;
        self.seq_editor_error = None;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已保存命令序列“{label}”")),
            Language::En => SharedString::from(format!("Saved command sequence \"{label}\"")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_command_sequence(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_sequence
            .as_ref()
            .is_some_and(|run| run.sequence_id == id)
        {
            self.stop_command_sequence(false, cx);
        }
        let removed_name = self
            .command_sequences
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.display_name().to_owned());
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.remove_command_sequence(&id_owned);
        });
        self.command_sequences = config_store::read(cx).command_sequences;
        self.synced_config_rev = config_store::revision(cx);
        if self.seq_editing_id.as_deref() == Some(id) {
            self.seq_editor_open = false;
            self.seq_editing_id = None;
            self.seq_draft_steps.clear();
            self.seq_editor_error = None;
        }
        if let Some(name) = removed_name {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已删除命令序列“{name}”")),
                Language::En => SharedString::from(format!("Deleted command sequence \"{name}\"")),
            };
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_run_command_sequence(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_sequence
            .as_ref()
            .is_some_and(|run| run.sequence_id == id)
        {
            self.stop_command_sequence(true, cx);
            self.focus_active_viewport(window, cx);
            return;
        }

        self.stop_command_sequence(false, cx);

        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(i18n::t(cx).tx_send_disabled_tooltip);
            cx.notify();
            return;
        }

        let Some(seq) = self.command_sequences.iter().find(|s| s.id == id).cloned() else {
            return;
        };
        if seq.steps.is_empty() {
            return;
        }

        let total_steps = seq.steps.len();
        let seq_id = seq.id.clone();
        let seq_name = seq.display_name().to_owned();
        self.active_sequence = Some(ActiveSequenceRun {
            sequence_id: seq_id.clone(),
            step_index: 0,
            total_steps,
            iteration: 1,
        });
        cx.notify();

        self.seq_run_task = Some(cx.spawn(async move |this, cx| {
            let max_iters = if seq.is_infinite() {
                None
            } else {
                Some(u64::from(seq.repeat_count.max(1)))
            };
            let zero_delay_infinite = seq.is_infinite() && seq.total_delay_ms() == 0;
            let mut iteration = 1u64;

            loop {
                if let Some(limit) = max_iters
                    && iteration > limit
                {
                    break;
                }

                for (step_idx, step) in seq.steps.iter().enumerate() {
                    let step_ok = this.update(cx, |panel, cx| {
                        let still_this = panel
                            .active_sequence
                            .as_ref()
                            .is_some_and(|run| run.sequence_id == seq_id);
                        if !still_this
                            || !matches!(panel.session.status(), SessionStatus::Connected)
                        {
                            panel.active_sequence = None;
                            panel.seq_run_task = None;
                            cx.notify();
                            return false;
                        }

                        panel.active_sequence = Some(ActiveSequenceRun {
                            sequence_id: seq_id.clone(),
                            step_index: step_idx,
                            total_steps,
                            iteration,
                        });

                        let eol: LineEnding = step.line_ending.into();
                        let res = if step.hex_mode {
                            panel.session.send_hex(&step.payload)
                        } else {
                            panel.session.send_ascii(&step.payload, eol)
                        };

                        match res {
                            Ok(bytes) => {
                                panel.status_message = match i18n::lang(cx) {
                                    Language::Zh => SharedString::from(format!(
                                        "执行序列“{seq_name}” 第 {}/{total_steps} 步（{bytes} 字节）",
                                        step_idx + 1
                                    )),
                                    Language::En => SharedString::from(format!(
                                        "Sequence \"{seq_name}\" step {}/{total_steps} ({bytes} B)",
                                        step_idx + 1
                                    )),
                                };
                                cx.notify();
                                true
                            }
                            Err(err) => {
                                panel.active_sequence = None;
                                panel.seq_run_task = None;
                                panel.status_message = match i18n::lang(cx) {
                                    Language::Zh => SharedString::from(format!(
                                        "序列“{seq_name}”第 {} 步发送失败: {err}",
                                        step_idx + 1
                                    )),
                                    Language::En => SharedString::from(format!(
                                        "Sequence \"{seq_name}\" failed at step {}: {err}",
                                        step_idx + 1
                                    )),
                                };
                                cx.notify();
                                false
                            }
                        }
                    });

                    match step_ok {
                        Ok(true) => {}
                        _ => return,
                    }

                    let is_final_step_overall = max_iters.is_some_and(|limit| {
                        iteration == limit && step_idx + 1 == total_steps
                    });
                    let wait_ms = if is_final_step_overall {
                        0
                    } else if zero_delay_infinite && step_idx + 1 == total_steps {
                        MIN_INFINITE_SEQ_CYCLE_MS
                    } else {
                        u64::from(step.delay_ms)
                    };
                    if wait_ms > 0 {
                        cx.background_executor()
                            .timer(Duration::from_millis(wait_ms))
                            .await;
                    }
                }

                iteration = iteration.saturating_add(1);
            }

            let _ = this.update(cx, |panel, cx| {
                if panel
                    .active_sequence
                    .as_ref()
                    .is_some_and(|run| run.sequence_id == seq_id)
                {
                    panel.active_sequence = None;
                    panel.seq_run_task = None;
                    panel.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "命令序列“{seq_name}”执行完成（共 {total_steps} 步）"
                        )),
                        Language::En => SharedString::from(format!(
                            "Sequence \"{seq_name}\" completed ({total_steps} steps)"
                        )),
                    };
                    cx.notify();
                }
            });
        }));
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn stop_command_sequence(&mut self, announce: bool, cx: &mut Context<Self>) {
        self.seq_run_task = None;
        let stopped = self.active_sequence.take();
        if announce && stopped.is_some() {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("已停止命令序列执行"),
                Language::En => SharedString::new_static("Stopped command sequence"),
            };
        }
        if stopped.is_some() {
            cx.notify();
        }
    }

    fn armed_trigger_count(&self) -> usize {
        if !self.triggers_armed {
            return 0;
        }
        self.auto_triggers
            .iter()
            .filter(|t| t.enabled && !self.trigger_disarmed_oneshots.contains(&t.id))
            .count()
    }

    fn sync_triggers_to_session(&mut self) {
        if self.triggers_armed {
            self.session.set_triggers(self.auto_triggers.clone());
        } else {
            self.session.set_triggers(Vec::new());
        }
    }

    fn on_trigger_fired(&mut self, hit: TriggerHitEvent, cx: &mut Context<Self>) {
        *self
            .trigger_hit_counts
            .entry(hit.trigger_id.clone())
            .or_insert(0) += 1;
        if hit.disarmed_one_shot {
            self.trigger_disarmed_oneshots.insert(hit.trigger_id);
        }

        let name = hit.trigger_name;
        let matched = hit.matched_line;
        match hit.action {
            TriggerAction::Reply => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("自动触发“{name}”已回复")),
                    Language::En => SharedString::from(format!("Trigger \"{name}\" auto-replied")),
                };
            }
            TriggerAction::Alert => {
                let msg = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("触发告警 [{name}]: {matched}")),
                    Language::En => SharedString::from(format!("Trigger Alert [{name}]: {matched}")),
                };
                self.status_message = msg.clone();
                self.trigger_alert_banner = Some(msg);
            }
            TriggerAction::StopAndAlert => {
                self.stop_tx_repeat(false, cx);
                self.stop_command_sequence(false, cx);
                if self
                    .session
                    .transfer()
                    .is_some_and(|t| t.protocol.is_raw() && t.phase.is_running())
                {
                    self.session.cancel_transfer();
                }
                let msg = match i18n::lang(cx) {
                    Language::Zh => {
                        SharedString::from(format!("触发告警并停止发送 [{name}]: {matched}"))
                    }
                    Language::En => {
                        SharedString::from(format!("Trigger Alert (TX stopped) [{name}]: {matched}"))
                    }
                };
                self.status_message = msg.clone();
                self.trigger_alert_banner = Some(msg);
            }
        }
    }

    pub(crate) fn dismiss_trigger_alert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_alert_banner = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn open_triggers_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_commands_open = true;
        self.set_qc_active_tab(QuickCommandsTab::Triggers, window, cx);
    }

    pub(crate) fn toggle_triggers_armed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.triggers_armed = !self.triggers_armed;
        self.sync_triggers_to_session();
        self.status_message = match (i18n::lang(cx), self.triggers_armed) {
            (Language::Zh, true) => SharedString::new_static("自动触发器已启用"),
            (Language::Zh, false) => SharedString::new_static("自动触发器已暂停"),
            (Language::En, true) => SharedString::new_static("Auto-triggers armed"),
            (Language::En, false) => SharedString::new_static("Auto-triggers paused"),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn rearm_oneshot_triggers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_disarmed_oneshots.clear();
        // Send an empty list first so the worker clears its disarmed one-shot set, then re-send rules.
        self.session.set_triggers(Vec::new());
        self.sync_triggers_to_session();
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::new_static("已重置所有单次 (1×) 触发规则"),
            Language::En => SharedString::new_static("Re-armed all one-shot (1×) triggers"),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn reset_trigger_hit_counts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trigger_hit_counts.clear();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn begin_add_trigger(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Triggers;
        self.qc_editor_open = false;
        self.seq_editor_open = false;
        self.trg_editor_open = true;
        self.trg_editing_id = None;
        self.trg_editor_regex = false;
        self.trg_editor_case = false;
        self.trg_editor_one_shot = false;
        self.trg_editor_action = TriggerAction::Reply;
        self.trg_editor_hex = false;
        self.trg_editor_eol = LineEnding::CrLf;
        self.trg_editor_error = None;
        let t = i18n::t(cx);
        self.trg_name_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.trg_pattern_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.trg_reply_input.update(cx, |input, cx| {
            input.set_placeholder(t.trg_reply_ascii_ph, window, cx);
            input.set_value("", window, cx);
        });
        self.trg_delay_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_TRG_DELAY_MS, window, cx);
        });
        self.trg_cooldown_input.update(cx, |input, cx| {
            input.set_value(DEFAULT_TRG_COOLDOWN_MS, window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.trg_editor_open {
                this.trg_pattern_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn begin_edit_trigger(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(trig) = self.auto_triggers.iter().find(|t| t.id == id).cloned() else {
            return;
        };
        self.quick_commands_open = true;
        self.qc_active_tab = QuickCommandsTab::Triggers;
        self.qc_editor_open = false;
        self.seq_editor_open = false;
        self.trg_editor_open = true;
        self.trg_editing_id = Some(trig.id);
        self.trg_editor_regex = trig.use_regex;
        self.trg_editor_case = trig.case_sensitive;
        self.trg_editor_one_shot = trig.one_shot;
        self.trg_editor_action = trig.action;
        self.trg_editor_hex = trig.reply_hex;
        self.trg_editor_eol = trig.reply_line_ending.into();
        self.trg_editor_error = None;
        let t = i18n::t(cx);
        let reply_ph = if self.trg_editor_hex {
            t.trg_reply_hex_ph
        } else {
            t.trg_reply_ascii_ph
        };
        self.trg_name_input.update(cx, |input, cx| {
            input.set_value(trig.name, window, cx);
        });
        self.trg_pattern_input.update(cx, |input, cx| {
            input.set_value(trig.pattern, window, cx);
        });
        self.trg_reply_input.update(cx, |input, cx| {
            input.set_placeholder(reply_ph, window, cx);
            input.set_value(trig.reply_payload, window, cx);
        });
        self.trg_delay_input.update(cx, |input, cx| {
            input.set_value(trig.delay_ms.to_string(), window, cx);
        });
        self.trg_cooldown_input.update(cx, |input, cx| {
            input.set_value(trig.cooldown_ms.to_string(), window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.trg_editor_open {
                this.trg_pattern_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn cancel_trigger_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trg_editor_open = false;
        self.trg_editing_id = None;
        self.trg_editor_error = None;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_case(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_case = !self.trg_editor_case;
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_regex(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_regex = !self.trg_editor_regex;
        self.trg_editor_error = None;
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_one_shot(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_one_shot = !self.trg_editor_one_shot;
        cx.notify();
    }

    pub(crate) fn cycle_trg_editor_action(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_action = self.trg_editor_action.cycle();
        self.trg_editor_error = None;
        cx.notify();
    }

    pub(crate) fn toggle_trg_editor_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.trg_editor_hex = !self.trg_editor_hex;
        self.trg_editor_error = None;
        let t = i18n::t(cx);
        let ph = if self.trg_editor_hex {
            t.trg_reply_hex_ph
        } else {
            t.trg_reply_ascii_ph
        };
        self.trg_reply_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cycle_trg_editor_eol(&mut self, cx: &mut Context<Self>) {
        self.trg_editor_eol = self.trg_editor_eol.cycle();
        cx.notify();
    }

    pub(crate) fn commit_trigger_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.trg_name_input.read(cx).value().trim().to_owned();
        let pattern = self.trg_pattern_input.read(cx).value().to_string();
        if pattern.trim().is_empty() {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("匹配关键词 / 正则不能为空"),
                Language::En => SharedString::new_static("Match pattern cannot be empty"),
            });
            cx.notify();
            return;
        }
        if self.trg_editor_regex
            && let Err(err) = regex::Regex::new(&pattern)
        {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("正则表达式无效: {err}")),
                Language::En => SharedString::from(format!("Invalid regex: {err}")),
            });
            cx.notify();
            return;
        }

        let reply_payload = self.trg_reply_input.read(cx).value().to_string();
        if self.trg_editor_action == TriggerAction::Reply {
            if self.trg_editor_hex {
                if let Err(err) = parse_hex_bytes(&reply_payload) {
                    self.trg_editor_error = Some(match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("回复 HEX 格式错误: {err}")),
                        Language::En => SharedString::from(format!("Invalid reply HEX: {err}")),
                    });
                    cx.notify();
                    return;
                }
            } else if reply_payload.is_empty() && self.trg_editor_eol == LineEnding::None {
                self.trg_editor_error = Some(match i18n::lang(cx) {
                    Language::Zh => SharedString::new_static("自动回复内容不能为空（行尾符为 None）"),
                    Language::En => {
                        SharedString::new_static("Reply cannot be empty when line ending is None")
                    }
                });
                cx.notify();
                return;
            }
        }

        let delay_raw = self.trg_delay_input.read(cx).value().to_string();
        let Some(delay_ms) = parse_bounded_ms(&delay_raw, MAX_TRIGGER_DELAY_MS) else {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("延时需为 0–{MAX_TRIGGER_DELAY_MS} ms 整数"))
                }
                Language::En => {
                    SharedString::from(format!("Delay must be 0–{MAX_TRIGGER_DELAY_MS} ms"))
                }
            });
            cx.notify();
            return;
        };

        let cooldown_raw = self.trg_cooldown_input.read(cx).value().to_string();
        let Some(cooldown_ms) = parse_bounded_ms(&cooldown_raw, MAX_TRIGGER_COOLDOWN_MS) else {
            self.trg_editor_error = Some(match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("冷却时间需为 0–{MAX_TRIGGER_COOLDOWN_MS} ms 整数"))
                }
                Language::En => {
                    SharedString::from(format!("Cooldown must be 0–{MAX_TRIGGER_COOLDOWN_MS} ms"))
                }
            });
            cx.notify();
            return;
        };

        let existing_enabled = self
            .trg_editing_id
            .as_deref()
            .and_then(|id| self.auto_triggers.iter().find(|t| t.id == id))
            .is_none_or(|t| t.enabled);

        let trig = AutoTrigger {
            id: self.trg_editing_id.clone().unwrap_or_default(),
            name,
            enabled: existing_enabled,
            pattern,
            use_regex: self.trg_editor_regex,
            case_sensitive: self.trg_editor_case,
            action: self.trg_editor_action,
            reply_payload,
            reply_hex: self.trg_editor_hex,
            reply_line_ending: SavedLineEnding::from(self.trg_editor_eol),
            delay_ms,
            cooldown_ms,
            one_shot: self.trg_editor_one_shot,
        };
        let label = trig.display_name().to_owned();

        config_store::update(cx, |cfg| {
            cfg.upsert_auto_trigger(trig);
        });
        self.auto_triggers = config_store::read(cx).auto_triggers;
        self.synced_config_rev = config_store::revision(cx);
        self.sync_triggers_to_session();
        self.trg_editor_open = false;
        self.trg_editing_id = None;
        self.trg_editor_error = None;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已保存触发规则“{label}”")),
            Language::En => SharedString::from(format!("Saved trigger rule \"{label}\"")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_auto_trigger_enabled(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(next_enabled) = self
            .auto_triggers
            .iter()
            .find(|t| t.id == id)
            .map(|t| !t.enabled)
        else {
            return;
        };
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.set_auto_trigger_enabled(&id_owned, next_enabled);
        });
        self.auto_triggers = config_store::read(cx).auto_triggers;
        self.synced_config_rev = config_store::revision(cx);
        if next_enabled {
            self.trigger_disarmed_oneshots.remove(id);
            self.session.set_triggers(Vec::new());
        }
        self.sync_triggers_to_session();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn delete_auto_trigger(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let removed_name = self
            .auto_triggers
            .iter()
            .find(|t| t.id == id)
            .map(|t| t.display_name().to_owned());
        let id_owned = id.to_owned();
        config_store::update(cx, |cfg| {
            cfg.remove_auto_trigger(&id_owned);
        });
        self.auto_triggers = config_store::read(cx).auto_triggers;
        self.synced_config_rev = config_store::revision(cx);
        self.trigger_hit_counts.remove(id);
        self.trigger_disarmed_oneshots.remove(id);
        if self.trg_editing_id.as_deref() == Some(id) {
            self.trg_editor_open = false;
            self.trg_editing_id = None;
            self.trg_editor_error = None;
        }
        self.sync_triggers_to_session();
        if let Some(name) = removed_name {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已删除触发规则“{name}”")),
                Language::En => SharedString::from(format!("Deleted trigger rule \"{name}\"")),
            };
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_serial_params_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.serial_params_open = !self.serial_params_open;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_dtr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.session.modem_lines().dtr;
        match self.session.set_dtr(next) {
            Ok(()) => {
                self.persist_current_port_profile(cx);
                let state_zh = if next { "高 (ON)" } else { "低 (OFF)" };
                let state_en = if next { "HIGH (ON)" } else { "LOW (OFF)" };
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("DTR 信号已设为{state_zh}")),
                    Language::En => SharedString::from(format!("DTR set to {state_en}")),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("设置 DTR 失败: {err}")),
                    Language::En => SharedString::from(format!("Failed to set DTR: {err}")),
                };
            }
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_rts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let framing = self.selected_framing(cx);
        if framing.flow_control == serialport::FlowControl::Hardware {
            self.status_message = SharedString::new_static(i18n::t(cx).rts_hw_flow_tooltip);
            cx.notify();
            return;
        }
        let next = !self.session.modem_lines().rts;
        match self.session.set_rts(next) {
            Ok(()) => {
                self.persist_current_port_profile(cx);
                let state_zh = if next { "高 (ON)" } else { "低 (OFF)" };
                let state_en = if next { "HIGH (ON)" } else { "LOW (OFF)" };
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("RTS 信号已设为{state_zh}")),
                    Language::En => SharedString::from(format!("RTS set to {state_en}")),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("设置 RTS 失败: {err}")),
                    Language::En => SharedString::from(format!("Failed to set RTS: {err}")),
                };
            }
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn is_tx_multiline(&self) -> bool {
        self.tx_height > TX_MULTILINE_THRESHOLD
    }

    pub(crate) fn start_tx_resize(&mut self, mouse_y: Pixels, cx: &mut Context<Self>) {
        self.tx_resize_drag = Some((mouse_y, self.tx_height));
        cx.notify();
    }

    fn update_tx_resize(&mut self, mouse_y: Pixels, cx: &mut Context<Self>) {
        if let Some((start_y, start_h)) = self.tx_resize_drag {
            let delta = start_y - mouse_y;
            let next_h = (start_h + delta).clamp(TX_MIN_HEIGHT, TX_MAX_HEIGHT);
            if next_h != self.tx_height {
                self.tx_height = next_h;
                cx.notify();
            }
        }
    }

    fn end_tx_resize(&mut self, cx: &mut Context<Self>) {
        if self.tx_resize_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn toggle_tx_multiline_height(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_tx_multiline() {
            self.tx_height = TX_COMPACT_HEIGHT;
        } else {
            self.tx_height = TX_EXPANDED_HEIGHT;
        }
        self.tx_input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn on_tx_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        if ks.key != "enter" {
            return;
        }
        let mods = &ks.modifiers;

        // Ctrl+Enter always sends immediately (in both single-line and multi-line modes).
        if mods.control && !mods.alt {
            cx.stop_propagation();
            self.send_tx_input(window, cx);
            return;
        }

        // Shift+Enter in compact mode expands the box and lets Textarea insert the newline.
        if mods.shift && !self.is_tx_multiline() {
            self.tx_height = TX_EXPANDED_HEIGHT;
            cx.notify();
            return;
        }

        // Plain Enter in compact 1-line mode (with no existing newlines) sends immediately;
        // in expanded multi-line mode, plain Enter inserts a newline naturally.
        if !mods.shift && !mods.alt && !mods.platform && !self.is_tx_multiline() {
            let has_newline = self.tx_input.read(cx).value().contains('\n');
            if !has_newline {
                cx.stop_propagation();
                self.send_tx_input(window, cx);
            }
        }
    }

    pub(crate) fn toggle_tx_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tx_bar_open = !self.tx_bar_open;
        if self.tx_bar_open {
            // Defer focus until after the current keystroke's WM_CHAR finishes on Windows
            // so stray characters never leak into the TX input when opened via Ctrl+`.
            cx.defer_in(window, |this, window, cx| {
                if this.tx_bar_open {
                    this.tx_input.focus_handle(cx).focus(window, cx);
                }
            });
        } else {
            self.tx_resize_drag = None;
            // Return focus to the active viewport so keyboard shortcuts (including Ctrl+`)
            // continue working immediately after the TX bar unmounts.
            self.focus_active_viewport(window, cx);
            cx.defer_in(window, |this, window, cx| {
                if !this.tx_bar_open {
                    this.focus_active_viewport(window, cx);
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn toggle_tx_hex_mode(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.tx_hex_mode = !self.tx_hex_mode;
        let t = i18n::t(cx);
        self.status_message = SharedString::new_static(if self.tx_hex_mode {
            t.status_tx_mode_hex
        } else {
            t.status_tx_mode_ascii
        });
        self.persist_current_port_profile(cx);
        cx.notify();
    }

    pub(crate) fn cycle_tx_line_ending(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.tx_line_ending = self.tx_line_ending.cycle();
        let eol = self.tx_line_ending.label();
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("ASCII 发送行尾符已切换为 {eol}")),
            Language::En => SharedString::from(format!("ASCII TX line ending set to {eol}")),
        };
        self.persist_current_port_profile(cx);
        cx.notify();
    }

    pub(crate) fn toggle_tx_echo(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.session.tx_echo();
        self.session.set_tx_echo(next);
        let t = i18n::t(cx);
        self.status_message = SharedString::new_static(if next {
            t.status_tx_echo_on
        } else {
            t.status_tx_echo_off
        });
        cx.notify();
    }

    pub(crate) fn send_tx_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let t = i18n::t(cx);
        let raw = self.tx_input.read(cx).value().to_string();
        if raw.is_empty() && self.tx_hex_mode {
            self.status_message = SharedString::new_static(t.status_tx_hex_empty);
            cx.notify();
            return;
        }

        let send_res = if self.tx_hex_mode {
            self.session.send_hex(&raw)
        } else {
            self.session.send_ascii(&raw, self.tx_line_ending)
        };

        match send_res {
            Ok(bytes_sent) => {
                if !raw.is_empty() && self.tx_history.last().map(String::as_str) != Some(raw.as_str())
                {
                    self.tx_history.push(raw.clone());
                    if self.tx_history.len() > MAX_TX_HISTORY {
                        self.tx_history.remove(0);
                    }
                    let cmd = raw.clone();
                    config_store::update(cx, |cfg| {
                        cfg.push_tx_history(cmd);
                    });
                }
                self.tx_history_cursor = None;
                self.tx_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                let mode = if self.tx_hex_mode {
                    "HEX"
                } else {
                    self.tx_line_ending.label()
                };
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("已发送 {bytes_sent} 字节 ({mode})")),
                    Language::En => SharedString::from(format!("TX queued {bytes_sent} bytes ({mode})")),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("发送失败: {err}")),
                    Language::En => SharedString::from(format!("TX failed: {err}")),
                };
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_tx_repeat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tx_repeat_running {
            self.stop_tx_repeat(true, cx);
            self.focus_active_viewport(window, cx);
            return;
        }

        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.tx_send_disabled_tooltip);
            cx.notify();
            return;
        }

        let interval_raw = self.tx_repeat_input.read(cx).value().to_string();
        let Some(interval_ms) = parse_repeat_interval_ms(&interval_raw) else {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "定时间隔无效，请输入 {MIN_TX_REPEAT_MS}–{MAX_TX_REPEAT_MS} ms 之间的整数"
                )),
                Language::En => SharedString::from(format!(
                    "Invalid interval — enter {MIN_TX_REPEAT_MS}–{MAX_TX_REPEAT_MS} ms"
                )),
            };
            cx.notify();
            return;
        };

        let payload = self.tx_input.read(cx).value().to_string();
        let hex_mode = self.tx_hex_mode;
        let line_ending = self.tx_line_ending;

        if hex_mode {
            if payload.trim().is_empty() {
                self.status_message = SharedString::new_static(t.status_tx_hex_empty);
                cx.notify();
                return;
            }
            if let Err(err) = parse_hex_bytes(&payload) {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("HEX 格式错误: {err}")),
                    Language::En => SharedString::from(format!("Invalid HEX: {err}")),
                };
                cx.notify();
                return;
            }
        } else if payload.is_empty() && line_ending == LineEnding::None {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("定时发送内容不能为空（行尾符为 None）"),
                Language::En => {
                    SharedString::new_static("Cannot loop empty payload when line ending is None")
                }
            };
            cx.notify();
            return;
        }

        // Send frame #1 immediately so the user sees instant feedback, keeping `tx_input` intact.
        let first_res = if hex_mode {
            self.session.send_hex(&payload)
        } else {
            self.session.send_ascii(&payload, line_ending)
        };
        let first_bytes = match first_res {
            Ok(bytes) => bytes,
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("定时发送失败: {err}")),
                    Language::En => SharedString::from(format!("Cyclic TX failed: {err}")),
                };
                cx.notify();
                return;
            }
        };

        if !payload.is_empty()
            && self.tx_history.last().map(String::as_str) != Some(payload.as_str())
        {
            self.tx_history.push(payload.clone());
            if self.tx_history.len() > MAX_TX_HISTORY {
                self.tx_history.remove(0);
            }
            let hist_cmd = payload.clone();
            config_store::update(cx, |cfg| {
                cfg.push_tx_history(hist_cmd);
            });
            self.synced_config_rev = config_store::revision(cx);
        }

        self.tx_repeat_running = true;
        self.tx_repeat_count = 1;
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!(
                "定时循环发送中 #1（{first_bytes} 字节 / 每 {interval_ms} ms）"
            )),
            Language::En => SharedString::from(format!(
                "Cyclic TX #1 ({first_bytes} B every {interval_ms} ms)"
            )),
        };

        let interval = Duration::from_millis(interval_ms);
        self.tx_repeat_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(interval).await;
                let keep_going = this.update(cx, |panel, cx| {
                    if !panel.tx_repeat_running
                        || !matches!(panel.session.status(), SessionStatus::Connected)
                    {
                        panel.tx_repeat_running = false;
                        panel.tx_repeat_task = None;
                        cx.notify();
                        return false;
                    }
                    let res = if hex_mode {
                        panel.session.send_hex(&payload)
                    } else {
                        panel.session.send_ascii(&payload, line_ending)
                    };
                    match res {
                        Ok(bytes) => {
                            panel.tx_repeat_count = panel.tx_repeat_count.saturating_add(1);
                            let count = panel.tx_repeat_count;
                            panel.status_message = match i18n::lang(cx) {
                                Language::Zh => SharedString::from(format!(
                                    "定时循环发送中 #{count}（{bytes} 字节 / 每 {interval_ms} ms）"
                                )),
                                Language::En => SharedString::from(format!(
                                    "Cyclic TX #{count} ({bytes} B every {interval_ms} ms)"
                                )),
                            };
                            cx.notify();
                            true
                        }
                        Err(err) => {
                            panel.tx_repeat_running = false;
                            panel.tx_repeat_task = None;
                            panel.status_message = match i18n::lang(cx) {
                                Language::Zh => {
                                    SharedString::from(format!("定时发送已停止: {err}"))
                                }
                                Language::En => {
                                    SharedString::from(format!("Cyclic TX stopped: {err}"))
                                }
                            };
                            cx.notify();
                            false
                        }
                    }
                });
                match keep_going {
                    Ok(true) => {}
                    _ => break,
                }
            }
        }));
        cx.notify();
    }

    pub(crate) fn stop_tx_repeat(&mut self, announce: bool, cx: &mut Context<Self>) {
        let was_running = self.tx_repeat_running;
        let sent_count = self.tx_repeat_count;
        self.tx_repeat_running = false;
        self.tx_repeat_task = None;
        if announce && was_running {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("已停止定时发送（累计 {sent_count} 次）")),
                Language::En => SharedString::from(format!("Stopped cyclic TX ({sent_count} sent)")),
            };
        }
        if was_running {
            cx.notify();
        }
    }

    pub(crate) fn send_uart_break(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let t = i18n::t(cx);
        match self.session.send_break(250) {
            Ok(()) => {
                self.status_message = SharedString::new_static(t.status_break_sent);
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("Break 发送失败: {err}")),
                    Language::En => SharedString::from(format!("Break failed: {err}")),
                };
            }
        }
        cx.notify();
    }

    pub(crate) fn recall_tx_history_prev(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tx_history.is_empty() {
            return;
        }
        let next_idx = match self.tx_history_cursor {
            None => self.tx_history.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.tx_history_cursor = Some(next_idx);
        let value = self.tx_history[next_idx].clone();
        self.tx_input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn recall_tx_history_next(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tx_history.is_empty() {
            return;
        }
        match self.tx_history_cursor {
            None => {}
            Some(i) if i + 1 >= self.tx_history.len() => {
                self.tx_history_cursor = None;
                self.tx_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
            }
            Some(i) => {
                let next_idx = i + 1;
                self.tx_history_cursor = Some(next_idx);
                let value = self.tx_history[next_idx].clone();
                self.tx_input.update(cx, |input, cx| {
                    input.set_value(value, window, cx);
                });
            }
        }
        cx.notify();
    }

    fn focus_active_viewport(&self, window: &mut Window, cx: &mut App) {
        match self.view_mode {
            SessionViewMode::Log | SessionViewMode::Hex => self.focus_handle.focus(window, cx),
            SessionViewMode::Terminal => self.term_focus_handle.focus(window, cx),
        }
    }

    fn is_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input.focus_handle(cx).is_focused(window)
            || (self.search_bar_open
                && (self.hex_search_input.focus_handle(cx).is_focused(window)
                    || self.hex_offset_input.focus_handle(cx).is_focused(window)))
            || (self.marker_bar_open && self.marker_input.focus_handle(cx).is_focused(window))
            || (self.raw_send_path.is_some()
                && (self.raw_send_delay_input.focus_handle(cx).is_focused(window)
                    || self.raw_send_chunk_input.focus_handle(cx).is_focused(window)))
            || self.tx_input.focus_handle(cx).is_focused(window)
            || (self.tx_bar_open && self.tx_repeat_input.focus_handle(cx).is_focused(window))
            || (self.baud_editing && self.baud_input.focus_handle(cx).is_focused(window))
            || (self.tab_note_editing && self.tab_note_input.focus_handle(cx).is_focused(window))
            || (self.quick_commands_open
                && self.qc_editor_open
                && (self.qc_name_input.focus_handle(cx).is_focused(window)
                    || self.qc_payload_input.focus_handle(cx).is_focused(window)))
            || (self.quick_commands_open
                && self.seq_editor_open
                && (self.seq_name_input.focus_handle(cx).is_focused(window)
                    || self.seq_step_payload_input.focus_handle(cx).is_focused(window)
                    || self.seq_step_delay_input.focus_handle(cx).is_focused(window)))
            || (self.quick_commands_open
                && self.trg_editor_open
                && (self.trg_name_input.focus_handle(cx).is_focused(window)
                    || self.trg_pattern_input.focus_handle(cx).is_focused(window)
                    || self.trg_reply_input.focus_handle(cx).is_focused(window)
                    || self.trg_delay_input.focus_handle(cx).is_focused(window)
                    || self.trg_cooldown_input.focus_handle(cx).is_focused(window)))
    }

    pub(crate) fn prompt_send_raw_file(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.xfer_not_connected_tooltip);
            cx.notify();
            return;
        }
        if self.session.is_transferring() {
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::new_static(t.xfer_pick_raw_prompt)),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let size = std::fs::metadata(&path).map_or(0, |m| m.len());
            let is_binary = detect_likely_binary_file(&path);
            let _ = this.update(cx, |panel, cx| {
                panel.raw_send_path = Some(path);
                panel.raw_send_file_size = size;
                panel.raw_send_chunk_mode = is_binary;
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn toggle_raw_send_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.raw_send_chunk_mode = !self.raw_send_chunk_mode;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn cycle_raw_send_eol(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.raw_send_eol = self.raw_send_eol.cycle();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn close_raw_send_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.raw_send_path = None;
        self.raw_send_file_size = 0;
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn confirm_start_raw_send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.raw_send_path.clone() else {
            return;
        };
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(i18n::t(cx).xfer_not_connected_tooltip);
            cx.notify();
            return;
        }

        let delay_raw = self.raw_send_delay_input.read(cx).value().to_string();
        let Some(delay_ms) = parse_bounded_ms(&delay_raw, MAX_RAW_DELAY_MS) else {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!(
                    "延时无效，请输入 0–{MAX_RAW_DELAY_MS} ms 之间的整数"
                )),
                Language::En => SharedString::from(format!(
                    "Invalid delay — enter 0–{MAX_RAW_DELAY_MS} ms"
                )),
            };
            cx.notify();
            return;
        };

        let mode = if self.raw_send_chunk_mode {
            let chunk_raw = self.raw_send_chunk_input.read(cx).value().to_string();
            let cleaned: String = chunk_raw
                .trim()
                .chars()
                .filter(|&c| c != ',' && c != '_')
                .collect();
            let Some(chunk_bytes) = cleaned
                .parse::<usize>()
                .ok()
                .filter(|&n| (1..=MAX_RAW_CHUNK_BYTES).contains(&n))
            else {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!(
                        "包长无效，请输入 1–{MAX_RAW_CHUNK_BYTES} B 之间的整数"
                    )),
                    Language::En => SharedString::from(format!(
                        "Invalid chunk size — enter 1–{MAX_RAW_CHUNK_BYTES} B"
                    )),
                };
                cx.notify();
                return;
            };
            RawSendMode::Chunk {
                chunk_bytes,
                delay_ms,
            }
        } else {
            RawSendMode::Line {
                line_ending: self.raw_send_eol,
                delay_ms,
            }
        };

        self.raw_send_path = None;
        self.raw_send_file_size = 0;
        self.start_file_transfer(
            TransferRequest {
                protocol: TransferProtocol::Raw(mode),
                direction: TransferDirection::Send,
                path,
            },
            cx,
        );
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn prompt_send_file(
        &mut self,
        protocol: TransferProtocol,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.xfer_not_connected_tooltip);
            cx.notify();
            return;
        }
        if self.session.is_transferring() {
            return;
        }

        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(SharedString::new_static(t.xfer_pick_send_prompt)),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |panel, cx| {
                panel.start_file_transfer(
                    TransferRequest {
                        protocol,
                        direction: TransferDirection::Send,
                        path,
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(crate) fn prompt_receive_file(
        &mut self,
        protocol: TransferProtocol,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        if !matches!(self.session.status(), SessionStatus::Connected) {
            self.status_message = SharedString::new_static(t.xfer_not_connected_tooltip);
            cx.notify();
            return;
        }
        if self.session.is_transferring() {
            return;
        }

        if matches!(
            protocol,
            TransferProtocol::Ymodem | TransferProtocol::Zmodem
        ) {
            let rx = cx.prompt_for_paths(PathPromptOptions {
                files: false,
                directories: true,
                multiple: false,
                prompt: Some(SharedString::new_static(t.xfer_pick_recv_dir_prompt)),
            });
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(paths))) = rx.await else {
                    return;
                };
                let Some(dir) = paths.into_iter().next() else {
                    return;
                };
                let _ = this.update(cx, |panel, cx| {
                    panel.start_file_transfer(
                        TransferRequest {
                            protocol,
                            direction: TransferDirection::Receive,
                            path: dir,
                        },
                        cx,
                    );
                });
            })
            .detach();
        } else {
            let initial_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
            let rx = cx.prompt_for_new_path(&initial_dir, Some("received.bin"));
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(path))) = rx.await else {
                    return;
                };
                let _ = this.update(cx, |panel, cx| {
                    panel.start_file_transfer(
                        TransferRequest {
                            protocol,
                            direction: TransferDirection::Receive,
                            path,
                        },
                        cx,
                    );
                });
            })
            .detach();
        }
    }

    fn start_file_transfer(&mut self, request: TransferRequest, cx: &mut Context<Self>) {
        self.stop_tx_repeat(false, cx);
        self.stop_command_sequence(false, cx);
        let protocol = request.protocol;
        let proto = protocol.short_label();
        let dir_is_send = request.direction == TransferDirection::Send;
        match self.session.start_transfer(request) {
            Ok(()) => {
                self.status_message = match (i18n::lang(cx), protocol) {
                    (Language::Zh, TransferProtocol::Raw(mode)) => {
                        SharedString::from(format!("正在灌入原始文件（{}）…", mode.summary_label()))
                    }
                    (Language::En, TransferProtocol::Raw(mode)) => {
                        SharedString::from(format!("Streaming raw file ({})…", mode.summary_label()))
                    }
                    (Language::Zh, _) => SharedString::from(if dir_is_send {
                        format!("{proto} 发送已启动，等待远端响应…")
                    } else {
                        format!("{proto} 接收已启动，等待远端发送…")
                    }),
                    (Language::En, _) => SharedString::from(if dir_is_send {
                        format!("{proto} send started, waiting for peer…")
                    } else {
                        format!("{proto} receive started, waiting for sender…")
                    }),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("无法启动文件传输: {err}")),
                    Language::En => SharedString::from(format!("Failed to start transfer: {err}")),
                };
            }
        }
        cx.notify();
    }

    pub(crate) fn cancel_file_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.cancel_transfer();
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::new_static("正在取消文件传输…"),
            Language::En => SharedString::new_static("Cancelling file transfer…"),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_file_transfer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.dismiss_transfer();
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn reveal_received_file(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = self
            .session
            .transfer()
            .and_then(|t| t.saved_path.as_deref())
        {
            let abs = resolve_clean_abs_path(path);
            if abs.exists()
                && let Err(err) = reveal_in_file_explorer(&abs)
            {
                self.status_message = SharedString::from(format!("Open folder failed: {err}"));
                cx.notify();
            }
        }
    }

    fn handle_zmodem_offer(&mut self, offer: ZmodemOffer, cx: &mut Context<Self>) {
        if self.session.is_transferring()
            || self.zmodem_prompt_open
            || !matches!(self.session.status(), SessionStatus::Connected)
        {
            return;
        }
        self.zmodem_prompt_open = true;
        let t = i18n::t(cx);

        match offer {
            ZmodemOffer::Send => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: true,
                    directories: false,
                    multiple: false,
                    prompt: Some(SharedString::new_static(t.xfer_auto_rz_prompt)),
                });
                cx.spawn(async move |this, cx| {
                    let chosen = match rx.await {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        _ => None,
                    };
                    let _ = this.update(cx, |panel, cx| {
                        panel.zmodem_prompt_open = false;
                        if let Some(path) = chosen {
                            panel.start_file_transfer(
                                TransferRequest {
                                    protocol: TransferProtocol::Zmodem,
                                    direction: TransferDirection::Send,
                                    path,
                                },
                                cx,
                            );
                        } else {
                            // User cancelled file dialog — send ZMODEM cancel so remote `rz` exits cleanly.
                            panel.session.abort_zmodem_offer();
                        }
                    });
                })
                .detach();
            }
            ZmodemOffer::Receive => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some(SharedString::new_static(t.xfer_auto_sz_prompt)),
                });
                cx.spawn(async move |this, cx| {
                    let chosen = match rx.await {
                        Ok(Ok(Some(paths))) => paths.into_iter().next(),
                        _ => None,
                    };
                    let _ = this.update(cx, |panel, cx| {
                        panel.zmodem_prompt_open = false;
                        if let Some(dir) = chosen {
                            panel.start_file_transfer(
                                TransferRequest {
                                    protocol: TransferProtocol::Zmodem,
                                    direction: TransferDirection::Receive,
                                    path: dir,
                                },
                                cx,
                            );
                        } else {
                            // User cancelled folder dialog — send ZMODEM cancel so remote `sz` exits cleanly.
                            panel.session.abort_zmodem_offer();
                        }
                    });
                })
                .detach();
            }
        }
    }

    pub(crate) fn toggle_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.baud_editing {
            self.commit_custom_baud_edit(true, window, cx);
        }
        if self.session.is_active() {
            self.disconnect(cx);
            let catalog = port_catalog::global(cx);
            if catalog.read(cx).revision() != self.synced_port_rev {
                self.sync_ports_from_catalog(&catalog, false, window, cx);
            }
        } else {
            self.connect(cx);
        }
        // Immediately focus this panel's log/terminal viewport so `/`, `?`, PgUp/PgDn,
        // or terminal typing work right after clicking Connect without an extra click.
        self.focus_active_viewport(window, cx);
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.connection_error = None;
        let Some(port) = self.selected_port_descriptor(cx) else {
            self.status_message = SharedString::new_static(i18n::t(cx).connect_no_port_tooltip);
            cx.notify();
            return;
        };
        let port_name = port.port_name;
        let display_label = port.display_title;
        let baud = self.selected_baud_u32();
        let framing = self.selected_framing(cx);

        // Enforce exclusive in-app serial port ownership before spawning an OS worker thread.
        let catalog = port_catalog::global(cx);
        let lease = match catalog.read(cx).try_claim(&port_name, self.panel_uid) {
            Ok(lease) => lease,
            Err(_) => {
                let msg = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!(
                        "串口 {port_name} 已被其他标签页占用，同一串口同时只能打开一个会话"
                    )),
                    Language::En => SharedString::from(format!(
                        "{port_name} is already open in another tab — only one session can hold a port"
                    )),
                };
                self.status_message = msg.clone();
                self.connection_error = Some(msg);
                cx.notify();
                return;
            }
        };

        self.trigger_hit_counts.clear();
        self.trigger_disarmed_oneshots.clear();
        self.trigger_alert_banner = None;
        self.sync_triggers_to_session();

        match self
            .session
            .connect(&port_name, baud, framing, self.tab_note.as_deref())
        {
            Ok((rx, log_path)) => {
                self.port_lease = Some(lease);
                port_catalog::notify_leases_changed(cx);
                self.status_message = SharedString::from(format!(
                    "Opening {display_label} @ {baud} {} → {}",
                    framing.short_label(),
                    log_path.display()
                ));
                self.auto_scroll = true;
                self.last_auto_scroll_top = px(0.);
                self.log_max_line_chars = 0;
                self.log_h_scroll_px = 0.0;
                self.log_h_drag = None;
                self.search.reset_results();
                self.hex_search.reset_results();
                self.log_selection.clear();
                self.hex_selection.clear();
                self.pending_vim_key = None;
                self.search_task = None;
                self.hex_search_task = None;

                self.event_task = Some(cx.spawn(async move |this, cx| {
                    while let Ok(event) = rx.recv().await {
                        let keep_going = this.update(cx, |panel, cx| {
                            if panel.auto_scroll && panel.detect_scrollbar_drag_up() {
                                panel.auto_scroll = false;
                            }

                            let outcome = panel.session.apply_event(event);
                            if matches!(panel.session.status(), SessionStatus::Connected) {
                                panel.connection_error = None;
                            }
                            if let Some(msg) = outcome.status_message {
                                panel.status_message = msg;
                            }

                            if let Some(offer) = outcome.zmodem_offer {
                                panel.handle_zmodem_offer(offer, cx);
                            }

                            if let Some(hit) = outcome.trigger_hit {
                                panel.on_trigger_fired(hit, cx);
                            }

                            if let Some(kind) = outcome.disconnect_kind {
                                match kind {
                                    DisconnectKind::PortBusy(busy_port) => {
                                        let msg = match i18n::lang(cx) {
                                            Language::Zh => SharedString::from(format!(
                                                "串口 {busy_port} 已被其他程序占用，请关闭占用该串口的应用后重试"
                                            )),
                                            Language::En => SharedString::from(format!(
                                                "{busy_port} is already in use by another application — close it and try again"
                                            )),
                                        };
                                        panel.status_message = msg.clone();
                                        panel.connection_error = Some(msg);
                                    }
                                    DisconnectKind::Error => {
                                        panel.connection_error =
                                            Some(panel.status_message.clone());
                                    }
                                    DisconnectKind::Normal => {
                                        panel.connection_error = None;
                                    }
                                }
                            }

                            if outcome.stream_ended {
                                panel.stop_tx_repeat(false, cx);
                                panel.stop_command_sequence(false, cx);
                                panel.port_lease = None;
                                port_catalog::notify_leases_changed(cx);
                            }

                            if outcome.lines_added && !panel.search.query.is_empty() {
                                match panel.view_mode {
                                    SessionViewMode::Log => {
                                        panel.schedule_incremental_search(cx);
                                    }
                                    SessionViewMode::Terminal => {
                                        if panel.search_bar_open {
                                            panel.schedule_full_search(true, cx);
                                        }
                                    }
                                    SessionViewMode::Hex => {}
                                }
                            }
                            if outcome.data_added
                                && panel.view_mode == SessionViewMode::Hex
                                && !panel.hex_search.query.is_empty()
                            {
                                panel.schedule_incremental_hex_search(cx);
                            }
                            if outcome.data_added && panel.auto_scroll {
                                panel.scroll_to_view_bottom();
                            }
                            cx.notify();
                            !outcome.stream_ended
                        });

                        match keep_going {
                            Ok(true) => {}
                            _ => break,
                        }
                    }
                }));
            }
            Err(err) => {
                drop(lease);
                port_catalog::notify_leases_changed(cx);
                let msg = SharedString::from(format!("Failed to connect {port_name}: {err}"));
                self.status_message = msg.clone();
                self.connection_error = Some(msg);
            }
        }

        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        self.stop_tx_repeat(false, cx);
        self.stop_command_sequence(false, cx);
        self.event_task = None;
        self.connection_error = None;
        self.term_size_dirty = false;
        self.session.disconnect();
        if self.port_lease.take().is_some() {
            port_catalog::notify_leases_changed(cx);
        }
        let port = self.selected_port_name(cx);
        self.status_message = SharedString::from(format!("Disconnected from {port}"));
        cx.notify();
    }

    fn on_search_pattern_changed(&mut self, pattern: String, cx: &mut Context<Self>) {
        if self.search.query.pattern == pattern {
            return;
        }
        if !pattern.is_empty() {
            self.auto_scroll = false;
        }
        self.search.query.pattern = pattern;
        self.search_confirmed_once = false;
        self.pending_vim_jump = false;
        self.schedule_full_search(true, cx);
    }

    /// Enter Vim-style search mode (`/` forward or `?` backward), pausing auto-scroll,
    /// enabling regex by default, and focusing the search input cleanly.
    fn enter_vim_search(
        &mut self,
        direction: SearchDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auto_scroll = false;
        self.pending_vim_key = None;
        self.search_bar_open = true;
        self.search.direction = direction;
        self.search.query.use_regex = true;
        self.search.query.pattern.clear();
        self.search.reset_results();
        self.search.error = None;
        self.search_task = None;
        self.search_confirmed_once = false;
        self.pending_vim_jump = false;

        self.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        // Defer focus until after the current keystroke's WM_CHAR finishes on Windows
        // so `/` or `?` is never typed as a stray character inside the search box.
        cx.defer_in(window, |this, window, cx| {
            this.search_input.focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn toggle_search_direction(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.search.direction = match self.search.direction {
            SearchDirection::Forward => SearchDirection::Backward,
            SearchDirection::Backward => SearchDirection::Forward,
        };
        cx.notify();
    }

    /// Exit search mode completely (Esc): clear query, highlights, and filter, close search bar,
    /// and return keyboard focus to the log viewport.
    pub(crate) fn exit_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view_mode == SessionViewMode::Hex {
            self.hex_search.query.pattern.clear();
            self.hex_search.error = None;
            self.hex_search.reset_results();
            self.hex_search_task = None;
            self.hex_pending_jump = false;
            self.hex_search_confirmed_once = false;
            self.search_bar_open = false;

            self.hex_search_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            self.hex_offset_input.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
            self.focus_active_viewport(window, cx);
            cx.defer_in(window, |this, window, cx| {
                if !this.search_bar_open {
                    this.focus_active_viewport(window, cx);
                }
            });
            if self.auto_scroll {
                self.scroll_to_view_bottom();
            }
            cx.notify();
            return;
        }

        self.search.query.pattern.clear();
        self.search.filter_only = false;
        self.search.error = None;
        self.search.reset_results();
        self.search_task = None;
        self.pending_vim_jump = false;
        self.search_confirmed_once = false;
        self.search_bar_open = false;
        self.last_auto_scroll_top = px(0.);

        self.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.focus_active_viewport(window, cx);
        cx.defer_in(window, |this, window, cx| {
            if !this.search_bar_open {
                this.focus_active_viewport(window, cx);
            }
        });
        if self.auto_scroll {
            self.scroll_to_view_bottom();
        }
        cx.notify();
    }

    /// Confirm search on Enter:
    /// - Log mode: flush pending scan if needed, jump to match, and return focus to Log viewport
    ///   so the user can navigate with Vim `n` / `N`.
    /// - Terminal mode: flush pending scan if needed and step through matches (`Enter` / `Shift+Enter`)
    ///   while keeping focus in the search box (`Esc` returns focus to the terminal).
    fn confirm_search_enter(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
        let is_log = self.view_mode == SessionViewMode::Log;
        if self.search.query.is_empty() {
            if is_log {
                self.focus_handle.focus(window, cx);
                cx.notify();
            }
            return;
        }

        if self.search.searching {
            // Flush immediately without waiting for the 80ms typing debounce.
            self.pending_vim_jump = true;
            self.schedule_full_search(false, cx);
            if is_log {
                self.focus_handle.focus(window, cx);
            }
            return;
        }

        if !self.search_confirmed_once {
            self.search_confirmed_once = true;
            if let Some(line_idx) = self.search.active_match_line() {
                self.auto_scroll = false;
                self.focus_search_match_line(line_idx);
            }
        } else {
            let next_line = if is_log {
                self.search.step_vim(reverse)
            } else if reverse {
                self.search.prev_match()
            } else {
                self.search.next_match()
            };
            if let Some(line_idx) = next_line {
                self.auto_scroll = false;
                self.focus_search_match_line(line_idx);
            }
        }

        if is_log {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    fn jump_vim_match(&mut self, reverse: bool, cx: &mut Context<Self>) {
        if let Some(line_idx) = self.search.step_vim(reverse) {
            self.auto_scroll = false;
            self.search_confirmed_once = true;
            self.focus_search_match_line(line_idx);
            cx.notify();
        }
    }

    fn displayed_row_for_log_line(&self, line_index: usize) -> Option<usize> {
        if self.search.is_filter_active() {
            self.search.matches.binary_search(&line_index).ok()
        } else if line_index < self.session.log_store().len() {
            Some(line_index)
        } else {
            None
        }
    }

    fn log_row_height(&self) -> Pixels {
        log_row_height(self.font_size)
    }

    fn term_row_height(&self) -> Pixels {
        term_row_height(self.font_size)
    }

    fn adjust_font_size(&mut self, delta: i8, cx: &mut Context<Self>) {
        let next = (i16::from(self.font_size) + i16::from(delta))
            .clamp(i16::from(MIN_FONT_SIZE), i16::from(MAX_FONT_SIZE)) as u8;
        self.set_font_size(next, cx);
    }

    fn reset_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_font_size(DEFAULT_FONT_SIZE, cx);
    }

    fn set_font_size(&mut self, next: u8, cx: &mut Context<Self>) {
        let clamped = next.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if clamped == self.font_size {
            return;
        }
        self.font_size = clamped;
        self.clamp_log_h_scroll();
        config_store::update(cx, |cfg| {
            cfg.font_size = clamped;
        });
        self.synced_config_rev = config_store::revision(cx);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("字号已设为 {clamped}px")),
            Language::En => SharedString::from(format!("Font size set to {clamped}px")),
        };
        cx.notify();
    }

    fn log_viewport_width(&self) -> f32 {
        let measured = f32::from(self.scroll_handle.0.borrow().base_handle.bounds().size.width);
        if measured > 40.0 {
            measured
        } else if self.toolbar_width > 40.0 {
            self.toolbar_width
        } else {
            800.0
        }
    }

    /// Return `(viewport_text_width, content_width, max_h_scroll_px)` for the Log viewport.
    fn log_h_scroll_metrics(&self) -> (f32, f32, f32) {
        let viewport_w = self.log_viewport_width();
        let show_ts = self.timestamp_mode != TimestampMode::Off;
        let text_viewport_w =
            (viewport_w - log_text_chrome_width(self.font_size, show_ts)).max(120.0);
        let cell_w = f32::from(mono_cell_width(self.font_size));
        let content_w = (self.log_max_line_chars as f32) * cell_w + 32.0;
        let max_h = (content_w - text_viewport_w).max(0.0);
        (text_viewport_w, content_w, max_h)
    }

    fn clamp_log_h_scroll(&mut self) {
        let (_, _, max_h) = self.log_h_scroll_metrics();
        self.log_h_scroll_px = self.log_h_scroll_px.clamp(0.0, max_h);
    }

    fn scroll_log_horizontally(&mut self, delta_px: f32, cx: &mut Context<Self>) {
        let (_, _, max_h) = self.log_h_scroll_metrics();
        let next = (self.log_h_scroll_px + delta_px).clamp(0.0, max_h);
        if (next - self.log_h_scroll_px).abs() >= 0.5 {
            self.log_h_scroll_px = next;
            cx.notify();
        }
    }

    fn set_log_h_scroll(&mut self, offset_px: f32, cx: &mut Context<Self>) {
        let (_, _, max_h) = self.log_h_scroll_metrics();
        let next = offset_px.clamp(0.0, max_h);
        if (next - self.log_h_scroll_px).abs() >= 0.5 {
            self.log_h_scroll_px = next;
            cx.notify();
        }
    }

    fn start_log_h_drag(&mut self, mouse_x: Pixels, cx: &mut Context<Self>) {
        self.log_h_drag = Some((mouse_x, self.log_h_scroll_px));
        cx.notify();
    }

    fn update_log_h_drag(&mut self, mouse_x: Pixels, cx: &mut Context<Self>) {
        let Some((start_x, start_scroll)) = self.log_h_drag else {
            return;
        };
        let track_w = self.log_viewport_width().max(120.0);
        let (text_viewport_w, content_w, max_h) = self.log_h_scroll_metrics();
        if max_h <= 0.0 {
            return;
        }
        let thumb_w = ((text_viewport_w / content_w.max(text_viewport_w)) * track_w)
            .clamp(32.0, track_w);
        let scrollable_track = (track_w - thumb_w).max(1.0);
        let dx = f32::from(mouse_x - start_x);
        let next = (start_scroll + (dx / scrollable_track) * max_h).clamp(0.0, max_h);
        if (next - self.log_h_scroll_px).abs() >= 0.5 {
            self.log_h_scroll_px = next;
            cx.notify();
        }
    }

    fn end_log_h_drag(&mut self, cx: &mut Context<Self>) {
        if self.log_h_drag.take().is_some() {
            cx.notify();
        }
    }

    fn visible_top_row(&self) -> usize {
        let count = self.displayed_row_count();
        if count == 0 {
            return 0;
        }
        let state = self.scroll_handle.0.borrow();
        let top_px = (-state.base_handle.offset().y).max(px(0.));
        let row = (top_px / self.log_row_height()).floor().max(0.0) as usize;
        row.min(count - 1)
    }

    fn visible_page_rows(&self) -> usize {
        let step_px = self.log_page_step();
        ((step_px / self.log_row_height()).floor().max(1.0)) as usize
    }

    fn default_vim_cursor_row(&self) -> usize {
        let count = self.displayed_row_count();
        if count == 0 {
            return 0;
        }
        if let Some(active_line) = self.search.active_match_line()
            && let Some(vis_row) = self.displayed_row_for_log_line(active_line)
        {
            return vis_row;
        }
        self.visible_top_row()
    }

    fn move_log_cursor_to(&mut self, target_row: usize, strategy: ScrollStrategy) {
        let count = self.displayed_row_count();
        if count == 0 {
            return;
        }
        let clamped = target_row.min(count - 1);
        self.auto_scroll = false;
        self.log_selection.move_cursor(clamped);
        self.scroll_handle.scroll_to_item(clamped, strategy);
    }

    fn focus_search_match_line(&mut self, line_index: usize) {
        if self.view_mode == SessionViewMode::Log
            && let Some(vis_row) = self.displayed_row_for_log_line(line_index)
        {
            // In Vim Visual mode, `/` / `?` / `n` / `N` extend the selection from anchor to the match.
            // Outside Visual mode, keep cursor synced to the match so Ctrl+C / yy / v work immediately.
            self.log_selection.move_cursor(vis_row);
        }
        self.scroll_to_search_match(line_index);
    }

    fn copyable_selection_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        let count = self.displayed_row_count();
        if count == 0 {
            return None;
        }
        let range = self.log_selection.copy_range().or_else(|| {
            self.search
                .active_match_line()
                .and_then(|line_idx| self.displayed_row_for_log_line(line_idx))
                .map(|row| row..=row)
        })?;
        let start = (*range.start()).min(count - 1);
        let end = (*range.end()).min(count - 1);
        Some(start..=end)
    }

    fn read_displayed_range(&self, start: usize, end_exclusive: usize) -> Vec<LogLine> {
        if start >= end_exclusive {
            return Vec::new();
        }
        if self.search.is_filter_active() {
            let end = end_exclusive.min(self.search.matches.len());
            let mut lines = Vec::with_capacity(end.saturating_sub(start));
            for vis_idx in start..end {
                let line_idx = self.search.matches[vis_idx];
                if let Some(line) = self.session.log_store().get_line(line_idx) {
                    lines.push(line);
                }
            }
            lines
        } else {
            self.session.log_store().read_range(start..end_exclusive)
        }
    }

    fn copy_log_selection(&mut self, include_timestamp: bool, cx: &mut Context<Self>) -> bool {
        let count = self.displayed_row_count();
        if count == 0 {
            return false;
        }

        // Handle character-level intra-line or multi-line span selection first.
        if let Some((start, end)) = self.log_selection.char_span() {
            let start_row = start.row.min(count - 1);
            let end_row = end.row.min(count - 1);

            if start_row == end_row {
                let lines = self.read_displayed_range(start_row, start_row + 1);
                let Some(line) = lines.into_iter().next() else {
                    return false;
                };
                let slice = slice_log_text(line.text.as_ref(), start.col, end.col);
                if slice.is_empty() {
                    return false;
                }
                let mut out = String::new();
                if include_timestamp {
                    out.push('[');
                    out.push_str(line.timestamp.as_ref());
                    out.push_str("] ");
                }
                out.push_str(slice);
                let char_count = slice.chars().count();
                cx.write_to_clipboard(ClipboardItem::new_string(out));
                self.pending_vim_key = None;
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("已复制 {char_count} 个字符到剪贴板")),
                    Language::En if char_count == 1 => {
                        SharedString::new_static("Copied 1 char to clipboard")
                    }
                    Language::En => {
                        SharedString::from(format!("Copied {char_count} chars to clipboard"))
                    }
                };
                cx.notify();
                return true;
            }

            let total_selected = end_row - start_row + 1;
            let capped_end = (start_row + MAX_COPY_LINES - 1).min(end_row);
            let mut truncated = capped_end < end_row;
            let mut out = String::new();
            let mut copied_lines = 0usize;
            let mut chunk_start = start_row;

            while chunk_start <= capped_end {
                let chunk_end = (chunk_start + 1024).min(capped_end + 1);
                let lines = self.read_displayed_range(chunk_start, chunk_end);
                if lines.is_empty() {
                    break;
                }
                for (offset, line) in lines.into_iter().enumerate() {
                    let vis_row = chunk_start + offset;
                    if copied_lines > 0 {
                        out.push('\n');
                    }
                    if include_timestamp {
                        out.push('[');
                        out.push_str(line.timestamp.as_ref());
                        out.push_str("] ");
                    }
                    let slice = if vis_row == start_row {
                        slice_log_text(line.text.as_ref(), start.col, line.text.len())
                    } else if vis_row == end_row {
                        slice_log_text(line.text.as_ref(), 0, end.col)
                    } else {
                        line.text.as_ref()
                    };
                    out.push_str(slice);
                    copied_lines += 1;
                    if out.len() >= MAX_COPY_BYTES {
                        truncated = true;
                        break;
                    }
                }
                if out.len() >= MAX_COPY_BYTES {
                    break;
                }
                chunk_start = chunk_end;
            }

            if copied_lines == 0 {
                return false;
            }

            cx.write_to_clipboard(ClipboardItem::new_string(out));
            self.pending_vim_key = None;
            self.status_message = match (i18n::lang(cx), truncated) {
                (Language::Zh, false) => {
                    SharedString::from(format!("已复制 {copied_lines} 行选中内容到剪贴板"))
                }
                (Language::Zh, true) => SharedString::from(format!(
                    "已复制前 {copied_lines} 行（共选中 {total_selected} 行，已按上限截断）"
                )),
                (Language::En, false) => SharedString::from(format!(
                    "Copied {copied_lines} selected lines to clipboard"
                )),
                (Language::En, true) => SharedString::from(format!(
                    "Copied first {copied_lines} of {total_selected} selected lines (capped)"
                )),
            };
            cx.notify();
            return true;
        }

        let Some(range) = self.copyable_selection_range() else {
            return false;
        };
        let total_selected = range.end() - range.start() + 1;
        let capped_end = (*range.start() + MAX_COPY_LINES - 1).min(*range.end());
        let mut truncated = capped_end < *range.end();

        let mut out = String::new();
        let mut copied_lines = 0usize;
        let mut chunk_start = *range.start();
        while chunk_start <= capped_end {
            let chunk_end = (chunk_start + 1024).min(capped_end + 1);
            let lines = self.read_displayed_range(chunk_start, chunk_end);
            if lines.is_empty() {
                break;
            }
            for line in lines {
                if copied_lines > 0 {
                    out.push('\n');
                }
                if include_timestamp {
                    out.push('[');
                    out.push_str(line.timestamp.as_ref());
                    out.push_str("] ");
                }
                out.push_str(line.text.as_ref());
                copied_lines += 1;
                if out.len() >= MAX_COPY_BYTES {
                    truncated = true;
                    break;
                }
            }
            if out.len() >= MAX_COPY_BYTES {
                break;
            }
            chunk_start = chunk_end;
        }

        if copied_lines == 0 {
            return false;
        }

        cx.write_to_clipboard(ClipboardItem::new_string(out));
        if self.log_selection.visual_mode {
            self.log_selection.exit_visual();
        }
        self.pending_vim_key = None;

        self.status_message = match (i18n::lang(cx), truncated) {
            (Language::Zh, false) => SharedString::from(format!("已复制 {copied_lines} 行日志到剪贴板")),
            (Language::Zh, true) => SharedString::from(format!(
                "已复制前 {copied_lines} 行（共选中 {total_selected} 行，已按上限截断）"
            )),
            (Language::En, false) if copied_lines == 1 => {
                SharedString::new_static("Copied 1 log line to clipboard")
            }
            (Language::En, false) => {
                SharedString::from(format!("Copied {copied_lines} log lines to clipboard"))
            }
            (Language::En, true) => SharedString::from(format!(
                "Copied first {copied_lines} of {total_selected} selected lines (capped)"
            )),
        };
        cx.notify();
        true
    }

    fn select_all_logs(&mut self, cx: &mut Context<Self>) {
        let count = self.displayed_row_count();
        if count == 0 {
            return;
        }
        self.auto_scroll = false;
        self.pending_vim_key = None;
        self.log_selection.select_all(count);
        cx.notify();
    }

    fn clear_log_selection(&mut self, cx: &mut Context<Self>) {
        if self.log_selection.has_selection() || self.log_selection.visual_mode {
            self.log_selection.exit_visual();
            self.pending_vim_key = None;
            cx.notify();
        }
    }

    fn on_log_row_mouse_down(
        &mut self,
        vis_idx: usize,
        event: &MouseDownEvent,
        text_layout: &TextLayout,
        line_len: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.auto_scroll = false;
        self.pending_vim_key = None;

        if event.click_count >= 3 {
            self.log_selection.start_mouse_line(vis_idx, false);
            cx.notify();
            return;
        }

        match hit_test_log_text(text_layout, event.position, line_len, self.log_h_scroll_px) {
            LogRowHit::Gutter => {
                self.log_selection
                    .start_mouse_line(vis_idx, event.modifiers.shift);
            }
            LogRowHit::Text(col) => {
                if event.click_count == 2 && !event.modifiers.shift {
                    let lines = self.read_displayed_range(vis_idx, vis_idx + 1);
                    if let Some(line) = lines.into_iter().next() {
                        let range = word_range_at(line.text.as_ref(), col);
                        if range.start < range.end {
                            self.log_selection.select_char_range(vis_idx, range);
                        } else {
                            self.log_selection.start_mouse_char(vis_idx, col, false);
                        }
                    } else {
                        self.log_selection.start_mouse_char(vis_idx, col, false);
                    }
                } else {
                    self.log_selection
                        .start_mouse_char(vis_idx, col, event.modifiers.shift);
                }
            }
        }
        cx.notify();
    }

    fn on_log_row_right_click(&mut self, vis_idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.auto_scroll = false;
        self.pending_vim_key = None;
        self.log_selection.select_for_right_click(vis_idx);
        cx.notify();
    }

    fn extend_log_mouse_selection(
        &mut self,
        vis_idx: usize,
        event: &MouseMoveEvent,
        text_layout: &TextLayout,
        line_len: usize,
        cx: &mut Context<Self>,
    ) {
        if !self.log_selection.dragging {
            return;
        }
        let changed = match self.log_selection.kind {
            SelectionKind::Line => self.log_selection.extend_mouse_line(vis_idx),
            SelectionKind::Char => {
                let col = match hit_test_log_text(
                    text_layout,
                    event.position,
                    line_len,
                    self.log_h_scroll_px,
                ) {
                    LogRowHit::Gutter => 0,
                    LogRowHit::Text(c) => c,
                };
                self.log_selection.extend_mouse_char(vis_idx, col)
            }
        };
        if changed {
            cx.notify();
        }
    }

    fn update_log_drag_autoscroll(&mut self, mouse_y: Pixels, cx: &mut Context<Self>) {
        if !self.log_selection.dragging || self.view_mode != SessionViewMode::Log {
            return;
        }
        let count = self.displayed_row_count();
        if count == 0 {
            return;
        }
        let bounds = self.scroll_handle.0.borrow().base_handle.bounds();
        if bounds.size.height <= px(0.) {
            return;
        }
        if mouse_y < bounds.origin.y {
            let cur = self.log_selection.cursor.unwrap_or(0);
            let next = cur.saturating_sub(1);
            let changed = match self.log_selection.kind {
                SelectionKind::Line => self.log_selection.extend_mouse_line(next),
                SelectionKind::Char => self.log_selection.extend_mouse_char(next, 0),
            };
            if changed {
                self.scroll_handle.scroll_to_item(next, ScrollStrategy::Top);
                cx.notify();
            }
        } else if mouse_y > bounds.bottom() {
            let cur = self.log_selection.cursor.unwrap_or(0);
            let next = (cur + 1).min(count - 1);
            let changed = match self.log_selection.kind {
                SelectionKind::Line => self.log_selection.extend_mouse_line(next),
                SelectionKind::Char => self.log_selection.extend_mouse_char(next, usize::MAX),
            };
            if changed {
                self.scroll_handle
                    .scroll_to_item(next, ScrollStrategy::Bottom);
                cx.notify();
            }
        }
    }

    fn end_log_mouse_selection(&mut self) {
        self.log_selection.dragging = false;
        self.term_selection.dragging = false;
        self.hex_selection.dragging = false;
    }

    fn scroll_log_by_pixels(&mut self, delta_y: Pixels, cx: &mut Context<Self>) {
        let mut state = self.scroll_handle.0.borrow_mut();
        let max_offset = state.base_handle.max_offset();
        if max_offset.y <= px(0.) {
            return;
        }
        state.deferred_scroll_to_item = None;
        let current = state.base_handle.offset();
        let new_y = (current.y + delta_y).clamp(-max_offset.y, px(0.));
        state.base_handle.set_offset(point(current.x, new_y));
        drop(state);

        if delta_y > px(0.) {
            self.auto_scroll = false;
        } else if new_y <= -max_offset.y + px(1.) {
            self.auto_scroll = true;
            self.last_auto_scroll_top = px(0.);
        }
        cx.notify();
    }

    fn log_page_step(&self) -> Pixels {
        let row_h = self.log_row_height();
        let state = self.scroll_handle.0.borrow();
        let viewport_h = state.base_handle.bounds().size.height;
        if viewport_h > row_h * 3. {
            viewport_h - row_h * 2.
        } else {
            row_h * 15.
        }
    }

    fn on_log_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        let key = ks.key.as_str();
        let ch = ks.key_char.as_deref();

        if mods.alt && !mods.control && !mods.platform && key.eq_ignore_ascii_case("f") {
            cx.stop_propagation();
            self.pending_vim_key = None;
            self.toggle_search_filter(window, cx);
            return;
        }

        // Vim half-page scroll (`Ctrl+D` / `Ctrl+U`) inside Log viewport.
        if mods.control && !mods.alt && !mods.shift && !mods.platform {
            if key.eq_ignore_ascii_case("d") {
                cx.stop_propagation();
                self.pending_vim_key = None;
                let count = self.displayed_row_count();
                if count > 0 {
                    let half = (self.visible_page_rows() / 2).max(1);
                    let cur = self
                        .log_selection
                        .cursor
                        .unwrap_or_else(|| self.default_vim_cursor_row());
                    self.move_log_cursor_to(
                        cur.saturating_add(half).min(count - 1),
                        ScrollStrategy::Nearest,
                    );
                    cx.notify();
                }
                return;
            }
            if key.eq_ignore_ascii_case("u") {
                cx.stop_propagation();
                self.pending_vim_key = None;
                if self.displayed_row_count() > 0 {
                    let half = (self.visible_page_rows() / 2).max(1);
                    let cur = self
                        .log_selection
                        .cursor
                        .unwrap_or_else(|| self.default_vim_cursor_row());
                    self.move_log_cursor_to(cur.saturating_sub(half), ScrollStrategy::Nearest);
                    cx.notify();
                }
                return;
            }
        }

        if mods.control || mods.alt || mods.platform {
            return;
        }

        let prev_pending = self.pending_vim_key.take();

        if key == "escape" {
            if self.log_selection.visual_mode || self.log_selection.has_selection() {
                cx.stop_propagation();
                self.log_selection.exit_visual();
                cx.notify();
            } else if self.search_bar_open || !self.search.query.is_empty() || self.search.filter_only
            {
                cx.stop_propagation();
                self.exit_search(window, cx);
            }
            return;
        }

        let row_count = self.displayed_row_count();

        // Vim Visual mode toggle (`v` or `V`).
        if ch == Some("v") || ch == Some("V") || key.eq_ignore_ascii_case("v") {
            if row_count > 0 {
                cx.stop_propagation();
                self.auto_scroll = false;
                let fallback = self.default_vim_cursor_row();
                self.log_selection.toggle_visual(fallback);
                if let Some(cur) = self.log_selection.cursor {
                    self.scroll_handle
                        .scroll_to_item(cur, ScrollStrategy::Nearest);
                }
                cx.notify();
            }
            return;
        }

        // Vim yank (`y` in Visual/selected mode, or `yy` in Normal mode).
        if ch == Some("y") || (key.eq_ignore_ascii_case("y") && !mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                if self.log_selection.visual_mode
                    || self.log_selection.has_selection()
                    || prev_pending == Some('y')
                {
                    self.copy_log_selection(false, cx);
                } else {
                    self.pending_vim_key = Some('y');
                }
            }
            return;
        }

        // Vim `o` swaps anchor and cursor in Visual mode.
        if self.log_selection.visual_mode && (ch == Some("o") || (key == "o" && !mods.shift)) {
            cx.stop_propagation();
            self.log_selection.swap_visual_ends();
            if let Some(cur) = self.log_selection.cursor {
                self.scroll_handle
                    .scroll_to_item(cur, ScrollStrategy::Nearest);
            }
            cx.notify();
            return;
        }

        // Vim `gg` (top) and `G` (bottom).
        if ch == Some("g") || (key == "g" && !mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                if prev_pending == Some('g') {
                    self.move_log_cursor_to(0, ScrollStrategy::Top);
                    cx.notify();
                } else {
                    self.pending_vim_key = Some('g');
                }
            }
            return;
        }
        if ch == Some("G") || (key.eq_ignore_ascii_case("g") && mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                self.move_log_cursor_to(row_count - 1, ScrollStrategy::Bottom);
                cx.notify();
            }
            return;
        }

        // Vim `j` / `k` single-line cursor motion.
        if ch == Some("j") || (key == "j" && !mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                let next = match self.log_selection.cursor {
                    Some(cur) => (cur + 1).min(row_count - 1),
                    None => self.default_vim_cursor_row(),
                };
                self.move_log_cursor_to(next, ScrollStrategy::Nearest);
                cx.notify();
            }
            return;
        }
        if ch == Some("k") || (key == "k" && !mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                let next = match self.log_selection.cursor {
                    Some(cur) => cur.saturating_sub(1),
                    None => self.default_vim_cursor_row(),
                };
                self.move_log_cursor_to(next, ScrollStrategy::Nearest);
                cx.notify();
            }
            return;
        }

        if key == "home" {
            cx.stop_propagation();
            self.auto_scroll = false;
            if row_count > 0 {
                if self.log_selection.visual_mode || self.log_selection.cursor.is_some() {
                    self.move_log_cursor_to(0, ScrollStrategy::Top);
                } else {
                    self.scroll_handle
                        .scroll_to_item_strict(0, ScrollStrategy::Top);
                }
            }
            cx.notify();
        } else if key == "end" {
            cx.stop_propagation();
            if row_count > 0 && self.log_selection.visual_mode {
                self.move_log_cursor_to(row_count - 1, ScrollStrategy::Bottom);
            } else {
                self.auto_scroll = true;
                self.last_auto_scroll_top = px(0.);
                self.scroll_to_view_bottom();
            }
            cx.notify();
        } else if key == "pageup" {
            cx.stop_propagation();
            if row_count > 0 && self.log_selection.visual_mode {
                let page = self.visible_page_rows();
                let cur = self
                    .log_selection
                    .cursor
                    .unwrap_or_else(|| self.default_vim_cursor_row());
                self.move_log_cursor_to(cur.saturating_sub(page), ScrollStrategy::Nearest);
                cx.notify();
            } else {
                let step = self.log_page_step();
                self.scroll_log_by_pixels(step, cx);
            }
        } else if key == "pagedown" {
            cx.stop_propagation();
            if row_count > 0 && self.log_selection.visual_mode {
                let page = self.visible_page_rows();
                let cur = self
                    .log_selection
                    .cursor
                    .unwrap_or_else(|| self.default_vim_cursor_row());
                self.move_log_cursor_to(
                    cur.saturating_add(page).min(row_count - 1),
                    ScrollStrategy::Nearest,
                );
                cx.notify();
            } else {
                let step = self.log_page_step();
                self.scroll_log_by_pixels(-step, cx);
            }
        } else if key == "up" {
            cx.stop_propagation();
            if row_count > 0 && self.log_selection.visual_mode {
                let cur = self
                    .log_selection
                    .cursor
                    .unwrap_or_else(|| self.default_vim_cursor_row());
                self.move_log_cursor_to(cur.saturating_sub(1), ScrollStrategy::Nearest);
                cx.notify();
            } else {
                let step = self.log_row_height() * 3.;
                self.scroll_log_by_pixels(step, cx);
            }
        } else if key == "down" {
            cx.stop_propagation();
            if row_count > 0 && self.log_selection.visual_mode {
                let cur = self
                    .log_selection
                    .cursor
                    .unwrap_or_else(|| self.default_vim_cursor_row());
                self.move_log_cursor_to((cur + 1).min(row_count - 1), ScrollStrategy::Nearest);
                cx.notify();
            } else {
                let step = -(self.log_row_height() * 3.);
                self.scroll_log_by_pixels(step, cx);
            }
        } else if key == "left" || ch == Some("h") || (key == "h" && !mods.shift) {
            cx.stop_propagation();
            let step = f32::from(mono_cell_width(self.font_size)) * 6.0;
            self.scroll_log_horizontally(-step, cx);
        } else if key == "right" || ch == Some("l") || (key == "l" && !mods.shift) {
            cx.stop_propagation();
            let step = f32::from(mono_cell_width(self.font_size)) * 6.0;
            self.scroll_log_horizontally(step, cx);
        } else if ch == Some("0") || ch == Some("^") {
            cx.stop_propagation();
            self.set_log_h_scroll(0.0, cx);
        } else if ch == Some("$") {
            cx.stop_propagation();
            let (_, _, max_h) = self.log_h_scroll_metrics();
            self.set_log_h_scroll(max_h, cx);
        } else if ch == Some("n") || (key == "n" && !mods.shift) {
            if !self.search.matches.is_empty() {
                cx.stop_propagation();
                self.jump_vim_match(false, cx);
            }
        } else if (ch == Some("N") || (key.eq_ignore_ascii_case("n") && mods.shift))
            && !self.search.matches.is_empty()
        {
            cx.stop_propagation();
            self.jump_vim_match(true, cx);
        } else if (ch == Some("[") || (key == "[" && !mods.shift))
            && self.session.log_store().visible_marker_count() > 0
        {
            cx.stop_propagation();
            self.jump_marker(true, window, cx);
        } else if (ch == Some("]") || (key == "]" && !mods.shift))
            && self.session.log_store().visible_marker_count() > 0
        {
            cx.stop_propagation();
            self.jump_marker(false, window, cx);
        }
    }

    fn hex_visible_page_rows(&self) -> usize {
        let h = f32::from(self.hex_scroll_handle.0.borrow().base_handle.bounds().size.height);
        let row_h = f32::from(hex_row_height(self.font_size)).max(1.0);
        if h > row_h {
            (h / row_h).floor().max(1.0) as usize
        } else {
            20
        }
    }

    fn hex_default_vim_cursor_row(&self) -> usize {
        let count = self.session.log_store().hex_row_count();
        if count == 0 {
            return 0;
        }
        let top_px = -f32::from(self.hex_scroll_handle.0.borrow().base_handle.offset().y);
        let row_h = f32::from(hex_row_height(self.font_size)).max(1.0);
        ((top_px.max(0.0) / row_h).floor() as usize).min(count - 1)
    }

    fn move_hex_cursor_to(&mut self, target_row: usize, strategy: ScrollStrategy) {
        let count = self.session.log_store().hex_row_count();
        if count == 0 {
            return;
        }
        let clamped = target_row.min(count - 1);
        self.auto_scroll = false;
        self.hex_selection.move_cursor(clamped);
        self.hex_scroll_handle.scroll_to_item(clamped, strategy);
    }

    fn on_hex_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        let key = ks.key.as_str();
        let ch = ks.key_char.as_deref();
        let row_count = self.session.log_store().hex_row_count();

        // Vim half-page scroll (`Ctrl+D` / `Ctrl+U`) inside HEX viewport.
        if mods.control && !mods.alt && !mods.shift && !mods.platform {
            if key.eq_ignore_ascii_case("d") {
                cx.stop_propagation();
                self.pending_vim_key = None;
                if row_count > 0 {
                    let half = (self.hex_visible_page_rows() / 2).max(1);
                    let cur = self
                        .hex_selection
                        .cursor
                        .unwrap_or_else(|| self.hex_default_vim_cursor_row());
                    self.move_hex_cursor_to(
                        cur.saturating_add(half).min(row_count - 1),
                        ScrollStrategy::Nearest,
                    );
                    cx.notify();
                }
                return;
            }
            if key.eq_ignore_ascii_case("u") {
                cx.stop_propagation();
                self.pending_vim_key = None;
                if row_count > 0 {
                    let half = (self.hex_visible_page_rows() / 2).max(1);
                    let cur = self
                        .hex_selection
                        .cursor
                        .unwrap_or_else(|| self.hex_default_vim_cursor_row());
                    self.move_hex_cursor_to(cur.saturating_sub(half), ScrollStrategy::Nearest);
                    cx.notify();
                }
                return;
            }
        }

        if mods.control || mods.alt || mods.platform {
            return;
        }

        let prev_pending = self.pending_vim_key.take();

        if key == "escape" {
            if self.hex_selection.visual_mode || self.hex_selection.has_selection() {
                cx.stop_propagation();
                self.hex_selection.exit_visual();
                cx.notify();
            } else if self.search_bar_open || !self.hex_search.query.is_empty() {
                cx.stop_propagation();
                self.exit_search(window, cx);
            } else if self.hex_search.jump_offset.is_some() {
                cx.stop_propagation();
                self.hex_search.jump_offset = None;
                cx.notify();
            }
            return;
        }

        // Vim Visual mode toggle (`v` or `V`).
        if ch == Some("v") || ch == Some("V") || key.eq_ignore_ascii_case("v") {
            if row_count > 0 {
                cx.stop_propagation();
                self.auto_scroll = false;
                let fallback = self.hex_default_vim_cursor_row();
                self.hex_selection.toggle_visual(fallback);
                if let Some(cur) = self.hex_selection.cursor {
                    self.hex_scroll_handle
                        .scroll_to_item(cur, ScrollStrategy::Nearest);
                }
                cx.notify();
            }
            return;
        }

        // Vim yank: `y` / `yy` copies raw HEX bytes, `Y` (Shift+Y) copies full formatted HEX dump.
        if ch == Some("Y") || (key.eq_ignore_ascii_case("y") && mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                if self.hex_selection.cursor.is_none() {
                    let fallback = self.hex_default_vim_cursor_row();
                    self.hex_selection.move_cursor(fallback);
                }
                self.copy_hex_selection(HexCopyMode::HexDump, cx);
            }
            return;
        }
        if ch == Some("y") || (key.eq_ignore_ascii_case("y") && !mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                if self.hex_selection.visual_mode
                    || self.hex_selection.has_selection()
                    || prev_pending == Some('y')
                {
                    if self.hex_selection.cursor.is_none() {
                        let fallback = self.hex_default_vim_cursor_row();
                        self.hex_selection.move_cursor(fallback);
                    }
                    self.copy_hex_selection(HexCopyMode::HexBytes, cx);
                } else {
                    self.pending_vim_key = Some('y');
                }
            }
            return;
        }

        // Vim `o` swaps anchor and cursor in Visual mode.
        if self.hex_selection.visual_mode && (ch == Some("o") || (key == "o" && !mods.shift)) {
            cx.stop_propagation();
            self.hex_selection.swap_visual_ends();
            if let Some(cur) = self.hex_selection.cursor {
                self.hex_scroll_handle
                    .scroll_to_item(cur, ScrollStrategy::Nearest);
            }
            cx.notify();
            return;
        }

        // Vim `gg` (top) and `G` (bottom).
        if ch == Some("g") || (key == "g" && !mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                if prev_pending == Some('g') {
                    self.move_hex_cursor_to(0, ScrollStrategy::Top);
                    cx.notify();
                } else {
                    self.pending_vim_key = Some('g');
                }
            }
            return;
        }
        if ch == Some("G") || (key.eq_ignore_ascii_case("g") && mods.shift) {
            if row_count > 0 {
                cx.stop_propagation();
                self.move_hex_cursor_to(row_count - 1, ScrollStrategy::Bottom);
                cx.notify();
            }
            return;
        }

        // Vim `j` / `k` and arrow keys single-row cursor motion.
        if ch == Some("j") || (key == "j" && !mods.shift) || key == "down" {
            if row_count > 0 {
                cx.stop_propagation();
                let next = match self.hex_selection.cursor {
                    Some(cur) => (cur + 1).min(row_count - 1),
                    None => self.hex_default_vim_cursor_row(),
                };
                self.move_hex_cursor_to(next, ScrollStrategy::Nearest);
                cx.notify();
            }
            return;
        }
        if ch == Some("k") || (key == "k" && !mods.shift) || key == "up" {
            if row_count > 0 {
                cx.stop_propagation();
                let next = match self.hex_selection.cursor {
                    Some(cur) => cur.saturating_sub(1),
                    None => self.hex_default_vim_cursor_row(),
                };
                self.move_hex_cursor_to(next, ScrollStrategy::Nearest);
                cx.notify();
            }
            return;
        }

        if key == "home" {
            cx.stop_propagation();
            if row_count > 0 {
                self.move_hex_cursor_to(0, ScrollStrategy::Top);
                cx.notify();
            }
        } else if key == "end" {
            cx.stop_propagation();
            if row_count > 0 && self.hex_selection.visual_mode {
                self.move_hex_cursor_to(row_count - 1, ScrollStrategy::Bottom);
            } else {
                self.auto_scroll = true;
                self.scroll_to_view_bottom();
            }
            cx.notify();
        } else if key == "pageup" {
            if row_count > 0 {
                cx.stop_propagation();
                let page = self.hex_visible_page_rows();
                let cur = self
                    .hex_selection
                    .cursor
                    .unwrap_or_else(|| self.hex_default_vim_cursor_row());
                self.move_hex_cursor_to(cur.saturating_sub(page), ScrollStrategy::Nearest);
                cx.notify();
            }
        } else if key == "pagedown" {
            if row_count > 0 {
                cx.stop_propagation();
                let page = self.hex_visible_page_rows();
                let cur = self
                    .hex_selection
                    .cursor
                    .unwrap_or_else(|| self.hex_default_vim_cursor_row());
                self.move_hex_cursor_to(
                    cur.saturating_add(page).min(row_count - 1),
                    ScrollStrategy::Nearest,
                );
                cx.notify();
            }
        } else if ch == Some("n") || (key == "n" && !mods.shift) {
            if !self.hex_search.matches.is_empty() {
                cx.stop_propagation();
                self.jump_vim_hex_match(false, cx);
            }
        } else if (ch == Some("N") || (key.eq_ignore_ascii_case("n") && mods.shift))
            && !self.hex_search.matches.is_empty()
        {
            cx.stop_propagation();
            self.jump_vim_hex_match(true, cx);
        }
    }

    pub(crate) fn toggle_marker_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.marker_bar_open {
            self.close_marker_bar(window, cx);
        } else {
            self.open_marker_bar(window, cx);
        }
    }

    pub(crate) fn open_marker_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.session.has_capture() {
            self.status_message = SharedString::new_static(i18n::t(cx).marker_disabled_tooltip);
            cx.notify();
            return;
        }
        self.marker_bar_open = true;
        cx.defer_in(window, |this, window, cx| {
            if this.marker_bar_open {
                this.marker_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn close_marker_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marker_bar_open = false;
        self.focus_active_viewport(window, cx);
        cx.defer_in(window, |this, window, cx| {
            if !this.marker_bar_open {
                this.focus_active_viewport(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn commit_marker_bar_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_note = self.marker_input.read(cx).value().to_string();
        let trimmed = raw_note.trim();
        let note_opt = (!trimmed.is_empty()).then_some(trimmed);
        self.insert_quick_marker(note_opt, window, cx);
        self.marker_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        self.close_marker_bar(window, cx);
    }

    pub(crate) fn insert_quick_marker(
        &mut self,
        note: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.session.has_capture() {
            self.status_message = SharedString::new_static(i18n::t(cx).marker_disabled_tooltip);
            cx.notify();
            return;
        }
        let was_offline = !self.session.is_active();
        match self.session.insert_marker(note) {
            Ok((seq, _line)) => {
                if was_offline {
                    if !self.search.query.is_empty() && self.view_mode == SessionViewMode::Log {
                        self.schedule_incremental_search(cx);
                    }
                    if self.auto_scroll {
                        self.scroll_to_view_bottom();
                    }
                }
                self.status_message = match (i18n::lang(cx), note.filter(|s| !s.trim().is_empty()))
                {
                    (Language::Zh, Some(n)) => {
                        SharedString::from(format!("已插入调试标记 #{seq}：{n}"))
                    }
                    (Language::Zh, None) => {
                        SharedString::from(format!("已插入调试标记 #{seq}（按 `[` 或 `]` 快速跳转）"))
                    }
                    (Language::En, Some(n)) => {
                        SharedString::from(format!("Inserted marker #{seq}: {n}"))
                    }
                    (Language::En, None) => SharedString::from(format!(
                        "Inserted marker #{seq} (press `[` or `]` in Log view to jump)"
                    )),
                };
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("插入打标失败: {err}")),
                    Language::En => SharedString::from(format!("Failed to insert marker: {err}")),
                };
            }
        }
        if !self.marker_bar_open {
            self.focus_active_viewport(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn jump_marker(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let markers = self.session.log_store().marker_lines();
        if markers.is_empty() {
            return;
        }

        if self.view_mode != SessionViewMode::Log {
            self.view_mode = SessionViewMode::Log;
        }

        let current_log_line = self
            .log_selection
            .cursor
            .and_then(|vis_row| {
                if self.search.is_filter_active() {
                    self.search.matches.get(vis_row).copied()
                } else {
                    Some(vis_row)
                }
            })
            .unwrap_or_else(|| {
                let vis_top = self.visible_top_row();
                if self.search.is_filter_active() {
                    self.search.matches.get(vis_top).copied().unwrap_or(0)
                } else {
                    vis_top
                }
            });

        let has_cursor = self.log_selection.cursor.is_some();
        let target_pos = if reverse {
            markers
                .iter()
                .rposition(|&m| m < current_log_line)
                .unwrap_or(markers.len() - 1)
        } else {
            markers
                .iter()
                .position(|&m| {
                    if has_cursor {
                        m > current_log_line
                    } else {
                        m >= current_log_line
                    }
                })
                .unwrap_or(0)
        };

        let target_line = markers[target_pos];
        if self.search.is_filter_active() && self.displayed_row_for_log_line(target_line).is_none()
        {
            self.search.filter_only = false;
        }

        let vis_row = self
            .displayed_row_for_log_line(target_line)
            .unwrap_or(target_line);
        self.move_log_cursor_to(vis_row, ScrollStrategy::Center);

        let total_markers = markers.len();
        let ord = target_pos + 1;
        let human_line = format_thousands(target_line + 1);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!(
                "已跳转到标记 {ord} / {total_markers}（第 {human_line} 行）"
            )),
            Language::En => SharedString::from(format!(
                "Marker {ord} / {total_markers} (line {human_line})"
            )),
        };

        if !self.marker_bar_open {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    /// Open (if hidden) and focus the search bar (`Ctrl+F` in Log/Hex mode, `Ctrl+Shift+F` in Terminal mode),
    /// pausing auto-scroll while keeping any existing query.
    fn open_and_focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_scroll = false;
        self.search_bar_open = true;
        cx.defer_in(window, |this, window, cx| {
            if this.search_bar_open {
                if this.view_mode == SessionViewMode::Hex {
                    this.hex_search_input.focus_handle(cx).focus(window, cx);
                } else {
                    this.search_input.focus_handle(cx).focus(window, cx);
                }
            }
        });
        cx.notify();
    }

    pub(crate) fn open_and_focus_hex_offset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view_mode != SessionViewMode::Hex {
            return;
        }
        self.auto_scroll = false;
        self.search_bar_open = true;
        cx.defer_in(window, |this, window, cx| {
            if this.search_bar_open && this.view_mode == SessionViewMode::Hex {
                this.hex_offset_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    fn enter_vim_hex_search(
        &mut self,
        direction: SearchDirection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.auto_scroll = false;
        self.pending_vim_key = None;
        self.search_bar_open = true;
        self.hex_search.direction = direction;
        self.hex_search.query.pattern.clear();
        self.hex_search.reset_results();
        self.hex_search.error = None;
        self.hex_search_task = None;
        self.hex_search_confirmed_once = false;
        self.hex_pending_jump = false;

        self.hex_search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        cx.defer_in(window, |this, window, cx| {
            if this.search_bar_open && this.view_mode == SessionViewMode::Hex {
                this.hex_search_input.focus_handle(cx).focus(window, cx);
            }
        });
        cx.notify();
    }

    pub(crate) fn toggle_hex_search_direction(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.hex_search.direction = match self.hex_search.direction {
            SearchDirection::Forward => SearchDirection::Backward,
            SearchDirection::Backward => SearchDirection::Forward,
        };
        cx.notify();
    }

    pub(crate) fn toggle_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_bar_open = !self.search_bar_open;
        if self.search_bar_open {
            self.auto_scroll = false;
            cx.defer_in(window, |this, window, cx| {
                if this.search_bar_open {
                    if this.view_mode == SessionViewMode::Hex {
                        this.hex_search_input.focus_handle(cx).focus(window, cx);
                    } else {
                        this.search_input.focus_handle(cx).focus(window, cx);
                    }
                }
            });
        } else {
            self.focus_active_viewport(window, cx);
            cx.defer_in(window, |this, window, cx| {
                if !this.search_bar_open {
                    this.focus_active_viewport(window, cx);
                }
            });
        }
        cx.notify();
    }

    pub(crate) fn toggle_search_case(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.search.query.case_sensitive = !self.search.query.case_sensitive;
        self.schedule_full_search(false, cx);
    }

    pub(crate) fn toggle_search_regex(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.search.query.use_regex = !self.search.query.use_regex;
        self.schedule_full_search(false, cx);
    }

    pub(crate) fn toggle_search_filter(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.view_mode != SessionViewMode::Log {
            return;
        }
        self.search.filter_only = !self.search.filter_only;
        self.log_selection.clear();
        self.pending_vim_key = None;
        self.last_auto_scroll_top = px(0.);
        self.log_max_line_chars = 0;
        self.log_h_scroll_px = 0.0;
        self.log_h_drag = None;
        if self.auto_scroll {
            self.scroll_to_view_bottom();
        } else if let Some(target) = self.search.active_match_line() {
            self.focus_search_match_line(target);
        }
        cx.notify();
    }

    pub(crate) fn export_filtered_matches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode != SessionViewMode::Log || self.search.matches.is_empty() {
            return;
        }

        let initial_dir = self
            .session
            .log_store()
            .file_path()
            .and_then(|p| p.parent())
            .filter(|p| !p.as_os_str().is_empty())
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| self.session.log_dir().to_path_buf());
        let _ = std::fs::create_dir_all(&initial_dir);

        let suggested_name = self
            .session
            .log_store()
            .file_path()
            .and_then(|p| p.file_stem())
            .and_then(|s| s.to_str())
            .map(|stem| format!("{stem}_filtered.log"))
            .unwrap_or_else(|| {
                let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                format!("filtered_{ts}.log")
            });

        let snapshot = self.session.log_store().search_snapshot();
        let matches = self.search.matches.clone();
        let ts_mode = self.timestamp_mode;
        let rx = cx.prompt_for_new_path(&initial_dir, Some(&suggested_name));

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(dest_path))) = rx.await else {
                return;
            };
            let export_path = dest_path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    LogStore::export_matched_lines(&snapshot, &matches, &export_path, ts_mode)
                })
                .await;

            let _ = this.update(cx, |panel, cx| {
                let file_name = dest_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("filtered.log");
                match result {
                    Ok((lines, bytes)) => {
                        let size_str = format_bytes(bytes);
                        panel.status_message = match i18n::lang(cx) {
                            Language::Zh => SharedString::from(format!(
                                "已导出 {lines} 行匹配日志（{size_str}）→ {file_name}"
                            )),
                            Language::En => SharedString::from(format!(
                                "Exported {lines} matched lines ({size_str}) → {file_name}"
                            )),
                        };
                    }
                    Err(err) => {
                        panel.status_message = match i18n::lang(cx) {
                            Language::Zh => SharedString::from(format!("导出过滤日志失败: {err}")),
                            Language::En => SharedString::from(format!("Failed to export filtered log: {err}")),
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn jump_next_match(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(line_idx) = self.search.next_match() {
            self.auto_scroll = false;
            self.focus_search_match_line(line_idx);
            cx.notify();
        }
    }

    pub(crate) fn jump_prev_match(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(line_idx) = self.search.prev_match() {
            self.auto_scroll = false;
            self.focus_search_match_line(line_idx);
            cx.notify();
        }
    }

    fn on_hex_search_pattern_changed(&mut self, pattern: String, cx: &mut Context<Self>) {
        if self.hex_search.query.pattern == pattern {
            return;
        }
        if !pattern.is_empty() {
            self.auto_scroll = false;
        }
        self.hex_search.query.pattern = pattern;
        self.hex_search_confirmed_once = false;
        self.hex_pending_jump = false;
        self.schedule_full_hex_search(true, cx);
    }

    pub(crate) fn toggle_hex_search_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.hex_search.query.mode = self.hex_search.query.mode.toggle();
        let t = i18n::t(cx);
        let ph = match self.hex_search.query.mode {
            HexSearchMode::Hex => t.hex_search_placeholder_hex,
            HexSearchMode::Ascii => t.hex_search_placeholder_ascii,
        };
        self.hex_search_input.update(cx, |input, cx| {
            input.set_placeholder(ph, window, cx);
        });
        self.hex_search_confirmed_once = false;
        self.schedule_full_hex_search(false, cx);
    }

    pub(crate) fn toggle_hex_search_case(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.hex_search.query.case_sensitive = !self.hex_search.query.case_sensitive;
        self.hex_search_confirmed_once = false;
        self.schedule_full_hex_search(false, cx);
    }

    fn confirm_hex_search_enter(
        &mut self,
        reverse: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.hex_search.query.is_empty() {
            self.focus_handle.focus(window, cx);
            cx.notify();
            return;
        }
        if self.hex_search.searching {
            self.hex_pending_jump = true;
            self.schedule_full_hex_search(false, cx);
            self.focus_handle.focus(window, cx);
            return;
        }
        if !self.hex_search_confirmed_once {
            self.hex_search_confirmed_once = true;
            if let Some(off) = self.hex_search.active_match_offset() {
                self.auto_scroll = false;
                self.focus_hex_byte_offset(off);
            }
        } else if let Some(off) = self.hex_search.step_vim(reverse) {
            self.auto_scroll = false;
            self.focus_hex_byte_offset(off);
        }
        // Return focus to the HEX viewport immediately after Enter (matching Log Vim search)
        // so `n` / `N` / `j` / `k` / `v` / `y` work right away without an extra click.
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn jump_next_hex_match(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(off) = self.hex_search.next_match() {
            self.auto_scroll = false;
            self.hex_search_confirmed_once = true;
            self.focus_hex_byte_offset(off);
            cx.notify();
        }
    }

    pub(crate) fn jump_prev_hex_match(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(off) = self.hex_search.prev_match() {
            self.auto_scroll = false;
            self.hex_search_confirmed_once = true;
            self.focus_hex_byte_offset(off);
            cx.notify();
        }
    }

    fn jump_vim_hex_match(&mut self, reverse: bool, cx: &mut Context<Self>) {
        if let Some(off) = self.hex_search.step_vim(reverse) {
            self.auto_scroll = false;
            self.hex_search_confirmed_once = true;
            self.focus_hex_byte_offset(off);
            cx.notify();
        }
    }

    pub(crate) fn submit_hex_offset_jump(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let total_bytes = self.session.log_store().visible_bytes();
        if total_bytes == 0 {
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::new_static("当前 HEX 视口暂无可跳转的数据"),
                Language::En => SharedString::new_static("No captured RX bytes to jump to"),
            };
            cx.notify();
            return;
        }

        let raw = self.hex_offset_input.read(cx).value().to_string();
        let current_ref = self
            .hex_search
            .jump_offset
            .or_else(|| self.hex_search.active_match_offset())
            .or_else(|| {
                self.hex_selection
                    .cursor
                    .map(|r| (r as u64) * (HEX_BYTES_PER_ROW as u64))
            });

        match parse_hex_offset_jump(&raw, current_ref, total_bytes) {
            Ok(requested) => {
                let clamped = requested.min(total_bytes - 1);
                let col = (clamped % HEX_BYTES_PER_ROW as u64) as usize;
                let row_num = (clamped / HEX_BYTES_PER_ROW as u64) + 1;
                self.auto_scroll = false;
                self.hex_search.jump_offset = Some(clamped);
                self.focus_hex_byte_offset(clamped);
                self.status_message = if requested >= total_bytes {
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "偏移 0x{requested:X} 超出当前总字节 0x{total_bytes:X}，已跳转至末尾 @0x{clamped:08X}（第 {row_num} 行，+{col:02X}）"
                        )),
                        Language::En => SharedString::from(format!(
                            "Offset 0x{requested:X} exceeds 0x{total_bytes:X}; clamped to end @0x{clamped:08X} (row {row_num}, +{col:02X})"
                        )),
                    }
                } else {
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "已跳转到偏移 @0x{clamped:08X}（#{clamped}，第 {row_num} 行，+{col:02X}）"
                        )),
                        Language::En => SharedString::from(format!(
                            "Jumped to offset @0x{clamped:08X} (#{clamped}, row {row_num}, +{col:02X})"
                        )),
                    }
                };
                self.focus_handle.focus(window, cx);
                cx.notify();
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("无效偏移量: {err}")),
                    Language::En => SharedString::from(format!("Invalid offset: {err}")),
                };
                cx.notify();
            }
        }
    }

    fn focus_hex_byte_offset(&mut self, byte_offset: u64) {
        let total_rows = self.session.log_store().hex_row_count();
        if total_rows == 0 {
            return;
        }
        let target_row = ((byte_offset / HEX_BYTES_PER_ROW as u64) as usize).min(total_rows - 1);
        self.hex_selection.move_cursor(target_row);
        self.hex_scroll_handle
            .scroll_to_item_strict(target_row, ScrollStrategy::Center);
    }

    fn schedule_full_hex_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let (generation, cancel) = self.hex_search.begin_full_search();
        self.hex_search_task = None;

        if !self.hex_search.searching {
            cx.notify();
            return;
        }

        let snapshot = self.session.log_store().search_snapshot();
        let query = self.hex_search.query.clone();

        self.hex_search_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
            }

            let indicator_cancel = std::sync::Arc::clone(&cancel);
            let indicator_this = this.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(SCANNING_INDICATOR_DELAY).await;
                if !indicator_cancel.load(Ordering::Relaxed) {
                    let _ = indicator_this.update(cx, |panel, cx| {
                        if panel.hex_search.mark_slow_scan_visible(generation) {
                            cx.notify();
                        }
                    });
                }
            })
            .detach();

            let result = cx
                .background_executor()
                .spawn(async move {
                    execute_hex_search_scan(&snapshot, &query, generation, 0, 0, 0, &cancel)
                })
                .await;

            let _ = this.update(cx, |panel, cx| {
                if panel.hex_search.apply_result(result) {
                    if panel.hex_pending_jump {
                        panel.hex_pending_jump = false;
                        panel.hex_search_confirmed_once = true;
                        if let Some(off) = panel.hex_search.active_match_offset() {
                            panel.auto_scroll = false;
                            panel.focus_hex_byte_offset(off);
                        }
                    } else if let Some(off) = panel.hex_search.active_match_offset()
                        && !panel.auto_scroll
                    {
                        panel.focus_hex_byte_offset(off);
                    }
                    cx.notify();
                }
            });
        }));

        cx.notify();
    }

    fn schedule_incremental_hex_search(&mut self, cx: &mut Context<Self>) {
        let Some((generation, start_off, min_off, existing_count, cancel)) =
            self.hex_search.begin_incremental_search()
        else {
            return;
        };

        let snapshot = self.session.log_store().search_snapshot();
        if start_off >= snapshot.visible_rx_bytes() {
            self.hex_search.searching = false;
            return;
        }
        let query = self.hex_search.query.clone();

        self.hex_search_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    execute_hex_search_scan(
                        &snapshot,
                        &query,
                        generation,
                        start_off,
                        min_off,
                        existing_count,
                        &cancel,
                    )
                })
                .await;

            let _ = this.update(cx, |panel, cx| {
                if panel.hex_search.apply_result(result) {
                    cx.notify();
                }
            });
        }));
    }

    fn schedule_full_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
        let (generation, cancel) = self.search.begin_full_search();
        self.search_task = None;

        if !self.search.searching {
            cx.notify();
            return;
        }

        let view_mode = self.view_mode;
        if view_mode == SessionViewMode::Hex {
            self.search.searching = false;
            cx.notify();
            return;
        }
        let log_snapshot = (view_mode == SessionViewMode::Log)
            .then(|| self.session.log_store().search_snapshot());
        let terminal = (view_mode == SessionViewMode::Terminal)
            .then(|| self.session.terminal().clone());
        let query = self.search.query.clone();

        self.search_task = Some(cx.spawn(async move |this, cx| {
            if debounce {
                cx.background_executor().timer(SEARCH_DEBOUNCE).await;
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
            }

            let indicator_cancel = std::sync::Arc::clone(&cancel);
            let indicator_this = this.clone();
            cx.spawn(async move |cx| {
                cx.background_executor().timer(SCANNING_INDICATOR_DELAY).await;
                if !indicator_cancel.load(Ordering::Relaxed) {
                    let _ = indicator_this.update(cx, |panel, cx| {
                        if panel.search.mark_slow_scan_visible(generation) {
                            cx.notify();
                        }
                    });
                }
            })
            .detach();

            let result = cx
                .background_executor()
                .spawn(async move {
                    match view_mode {
                        SessionViewMode::Log => execute_search_scan(
                            log_snapshot.as_ref().expect("log snapshot present"),
                            &query,
                            generation,
                            0,
                            &cancel,
                        ),
                        SessionViewMode::Terminal => execute_terminal_search_scan(
                            terminal.as_ref().expect("terminal handle present"),
                            &query,
                            generation,
                            &cancel,
                        ),
                        SessionViewMode::Hex => unreachable!("hex view exits before spawn"),
                    }
                })
                .await;

            let _ = this.update(cx, |panel, cx| {
                if panel.search.apply_result(result) {
                    if panel.pending_vim_jump {
                        panel.pending_vim_jump = false;
                        panel.search_confirmed_once = true;
                        if let Some(active_line) = panel.search.active_match_line() {
                            panel.auto_scroll = false;
                            panel.focus_search_match_line(active_line);
                        }
                    } else if let Some(active_line) = panel.search.active_match_line()
                        && !panel.auto_scroll
                    {
                        panel.focus_search_match_line(active_line);
                    } else if panel.auto_scroll && panel.search.is_filter_active() {
                        panel.scroll_to_view_bottom();
                    }
                    cx.notify();
                }
            });
        }));

        cx.notify();
    }

    fn schedule_incremental_search(&mut self, cx: &mut Context<Self>) {
        let Some((generation, start_line, cancel)) = self.search.begin_incremental_search() else {
            return;
        };

        let snapshot = self.session.log_store().search_snapshot();
        if start_line >= snapshot.len() {
            self.search.searching = false;
            return;
        }
        let query = self.search.query.clone();

        self.search_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    execute_search_scan(&snapshot, &query, generation, start_line, &cancel)
                })
                .await;

            let _ = this.update(cx, |panel, cx| {
                if panel.search.apply_result(result) {
                    if panel.auto_scroll && panel.search.is_filter_active() {
                        panel.scroll_to_view_bottom();
                    }
                    cx.notify();
                }
            });
        }));
    }

    fn displayed_row_count(&self) -> usize {
        if self.search.is_filter_active() {
            self.search.matches.len()
        } else {
            self.session.log_store().len()
        }
    }

    fn scroll_to_view_bottom(&self) {
        match self.view_mode {
            SessionViewMode::Log => {
                let count = self.displayed_row_count();
                if count > 0 {
                    self.scroll_handle
                        .scroll_to_item_strict(count - 1, ScrollStrategy::Bottom);
                }
            }
            SessionViewMode::Terminal => {
                let count = self.session.terminal().total_rows();
                if count > 0 {
                    self.term_scroll_handle
                        .scroll_to_item_strict(count - 1, ScrollStrategy::Bottom);
                }
            }
            SessionViewMode::Hex => {
                let count = self.session.log_store().hex_row_count();
                if count > 0 {
                    self.hex_scroll_handle
                        .scroll_to_item_strict(count - 1, ScrollStrategy::Bottom);
                }
            }
        }
    }

    fn scroll_to_search_match(&self, line_index: usize) {
        match self.view_mode {
            SessionViewMode::Log => {
                if self.search.is_filter_active() {
                    if let Ok(filtered_pos) = self.search.matches.binary_search(&line_index) {
                        self.scroll_handle
                            .scroll_to_item_strict(filtered_pos, ScrollStrategy::Center);
                    }
                } else {
                    self.scroll_handle
                        .scroll_to_item_strict(line_index, ScrollStrategy::Center);
                }
            }
            SessionViewMode::Terminal => {
                let total = self.session.terminal().total_rows();
                if line_index < total {
                    self.term_scroll_handle
                        .scroll_to_item_strict(line_index, ScrollStrategy::Center);
                }
            }
            SessionViewMode::Hex => {}
        }
    }

    /// Detects a genuine upward scrollbar thumb drag without false positives from
    /// asynchronous line growth (hover redraws) or pane resizing.
    fn detect_scrollbar_drag_up(&mut self) -> bool {
        let row_h = self.log_row_height();
        let state = self.scroll_handle.0.borrow();
        if state.deferred_scroll_to_item.is_some() {
            return false;
        }
        let max_offset = state.base_handle.max_offset();
        if max_offset.y <= px(0.) {
            self.last_auto_scroll_top = px(0.);
            return false;
        }
        let current_top = -state.base_handle.offset().y;

        if current_top + row_h < self.last_auto_scroll_top
            && (max_offset.y - current_top) > row_h
        {
            return true;
        }

        self.last_auto_scroll_top = current_top;
        false
    }

    fn on_viewport_scroll(
        &mut self,
        event: &ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let row_h = self.log_row_height();
        let delta = event.delta.pixel_delta(row_h);

        // Ctrl+Wheel (Windows/Linux) or Cmd+Wheel (macOS) zooms the font size.
        if (event.modifiers.control || event.modifiers.platform) && !event.modifiers.alt {
            cx.stop_propagation();
            if delta.y > px(0.) {
                self.adjust_font_size(1, cx);
            } else if delta.y < px(0.) {
                self.adjust_font_size(-1, cx);
            }
            return;
        }

        // Trackpad horizontal swipe or Shift+Wheel scrolls long lines horizontally.
        let dx = f32::from(delta.x);
        if dx.abs() >= 0.5 {
            self.scroll_log_horizontally(-dx, cx);
        } else if event.modifiers.shift && delta.y != px(0.) {
            cx.stop_propagation();
            self.scroll_log_horizontally(-f32::from(delta.y) * 1.5, cx);
            return;
        }

        let dy = delta.y;
        if dy > px(0.) {
            if self.auto_scroll {
                self.auto_scroll = false;
                cx.notify();
            }
        } else if dy < px(0.)
            && !self.auto_scroll
            && self.scroll_handle.is_scrolled_to_end() == Some(true)
        {
            self.auto_scroll = true;
            cx.notify();
        }
    }

    pub(crate) fn toggle_auto_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.auto_scroll = !self.auto_scroll;
        if self.auto_scroll {
            self.last_auto_scroll_top = px(0.);
            self.scroll_to_view_bottom();
        }
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_timestamp_prefix(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.timestamp_mode = self.timestamp_mode.cycle();
        self.session
            .set_timestamp_prefix(self.timestamp_mode.writes_prefix());
        self.clamp_log_h_scroll();
        let t = i18n::t(cx);
        self.status_message = SharedString::new_static(match self.timestamp_mode {
            TimestampMode::Absolute => t.status_ts_enabled,
            TimestampMode::Delta => t.status_ts_delta,
            TimestampMode::Off => t.status_ts_disabled,
        });
        self.persist_current_port_profile(cx);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_auto_reconnect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next = !self.session.auto_reconnect();
        self.session.set_auto_reconnect(next);
        let t = i18n::t(cx);
        self.status_message = SharedString::new_static(if next {
            t.status_reconn_enabled
        } else {
            t.status_reconn_disabled
        });
        self.persist_current_port_profile(cx);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn active_highlight_profile(&self) -> Arc<HighlightProfile> {
        self.highlight_profiles
            .iter()
            .find(|p| p.id == self.active_highlight_id)
            .or_else(|| self.highlight_profiles.first())
            .cloned()
            .unwrap_or_else(|| Arc::new(HighlightProfile::builtin_default()))
    }

    pub(crate) fn highlight_profile_display_name(
        profile: &HighlightProfile,
        t: &'static i18n::Strings,
    ) -> SharedString {
        if profile.is_builtin && profile.id == HighlightProfile::DEFAULT_ID {
            SharedString::new_static(t.highlight_default_label)
        } else if profile.is_builtin && profile.id == HighlightProfile::OFF_ID {
            SharedString::new_static(t.highlight_off_label)
        } else {
            profile.name.clone()
        }
    }

    pub(crate) fn select_highlight_profile(
        &mut self,
        id: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_highlight_id = id.clone();
        config_store::update(cx, |cfg| {
            cfg.default_highlight = id.to_string();
        });
        self.persist_current_port_profile(cx);
        let active = self.active_highlight_profile();
        let display = Self::highlight_profile_display_name(&active, i18n::t(cx));
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("语法高亮规则已切换为：{display}")),
            Language::En => SharedString::from(format!("Highlight profile: {display}")),
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn reload_highlight_profiles(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let loaded = load_highlight_profiles();
        let custom_count = loaded.profiles.iter().filter(|p| !p.is_builtin).count();
        self.highlight_profiles = loaded.profiles;
        if !self
            .highlight_profiles
            .iter()
            .any(|p| p.id == self.active_highlight_id)
        {
            self.active_highlight_id = SharedString::new_static(HighlightProfile::DEFAULT_ID);
        }
        self.status_message = if let Some(first_warn) = loaded.warnings.first() {
            match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("规则加载警告: {first_warn}")),
                Language::En => SharedString::from(format!("Rule warning: {first_warn}")),
            }
        } else {
            match i18n::lang(cx) {
                Language::Zh => {
                    SharedString::from(format!("已重载语法高亮规则（发现 {custom_count} 个扩展规则）"))
                }
                Language::En => {
                    SharedString::from(format!("Reloaded highlight rules ({custom_count} custom)"))
                }
            }
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn open_highlights_folder(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        match ensure_highlights_dir_with_example() {
            Ok(dir) => {
                let abs = resolve_clean_abs_path(&dir);
                if let Err(err) = launch_file_explorer(&abs) {
                    self.status_message = SharedString::from(format!("Open folder failed: {err}"));
                    cx.notify();
                }
            }
            Err(err) => {
                self.status_message = SharedString::from(format!("Rules dir error: {err}"));
                cx.notify();
            }
        }
    }

    pub(crate) fn open_logs_folder(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file_path) = self.session.log_store().file_path() {
            let abs_path = resolve_clean_abs_path(file_path);
            if abs_path.exists() {
                if let Err(err) = reveal_in_file_explorer(&abs_path) {
                    self.status_message =
                        SharedString::from(format!("Open folder failed: {err}"));
                    cx.notify();
                }
                return;
            }
        }

        let dir = resolve_clean_abs_path(self.session.log_dir());
        if let Err(err) = std::fs::create_dir_all(&dir) {
            self.status_message = SharedString::from(format!("Log dir error: {err}"));
            cx.notify();
            return;
        }
        if let Err(err) = launch_file_explorer(&dir) {
            self.status_message = SharedString::from(format!("Open folder failed: {err}"));
            cx.notify();
        }
    }

    pub(crate) fn prompt_change_log_dir(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let t = i18n::t(cx);
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(SharedString::new_static(t.logs_pick_dir_prompt)),
        });

        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen_dir) = paths.into_iter().next() else {
                return;
            };
            let dir_str = chosen_dir.to_string_lossy().trim().to_owned();
            if dir_str.is_empty() {
                return;
            }
            let _ = this.update(cx, |panel, cx| {
                let saved_str = dir_str.clone();
                config_store::update(cx, |cfg| {
                    cfg.log_dir = Some(saved_str);
                });
                panel.synced_config_rev = config_store::revision(cx);
                panel.has_custom_log_dir = true;
                panel.session.set_log_dir(Some(chosen_dir));
                let active = panel.session.is_active();
                panel.status_message = match (i18n::lang(cx), active) {
                    (Language::Zh, false) => {
                        SharedString::from(format!("日志保存目录已设置为：{dir_str}"))
                    }
                    (Language::Zh, true) => SharedString::from(format!(
                        "日志保存目录已设置为：{dir_str}（下次新连接生效）"
                    )),
                    (Language::En, false) => {
                        SharedString::from(format!("Log directory set to: {dir_str}"))
                    }
                    (Language::En, true) => SharedString::from(format!(
                        "Log directory set to: {dir_str} (applies on next Connect)"
                    )),
                };
                cx.notify();
            });
        })
        .detach();
        self.focus_active_viewport(window, cx);
    }

    pub(crate) fn reset_log_dir_to_default(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        config_store::update(cx, |cfg| {
            cfg.log_dir = None;
        });
        self.synced_config_rev = config_store::revision(cx);
        self.has_custom_log_dir = false;
        self.session.set_log_dir(None);
        let default_display = self.session.log_dir().display().to_string();
        self.status_message = match i18n::lang(cx) {
            Language::Zh => {
                SharedString::from(format!("已恢复默认日志保存目录（{default_display}）"))
            }
            Language::En => {
                SharedString::from(format!("Reset log directory to default ({default_display})"))
            }
        };
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    pub(crate) fn clear_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.session.log_store_mut().clear();
        self.session.terminal().clear();
        self.last_auto_scroll_top = px(0.);
        self.log_max_line_chars = 0;
        self.log_h_scroll_px = 0.0;
        self.log_h_drag = None;
        self.search.reset_results();
        self.hex_search.reset_results();
        self.log_selection.clear();
        self.term_selection.clear();
        self.hex_selection.clear();
        self.pending_vim_key = None;
        self.search_task = None;
        self.hex_search_task = None;
        self.status_message = SharedString::new_static(i18n::t(cx).status_cleared);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }

    fn render_terminal_viewport(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = i18n::t(cx);
        let is_focused = self.term_focus_handle.is_focused(window);
        let (term_bg, _) = terminal_surface_colors(cx);
        let total_rows = self.session.terminal().total_rows();
        let (cur_row, cur_col) = self.session.terminal().cursor_position();
        let modes = self.session.terminal().modes();
        let list_id = ("baud-term-list", self.panel_uid);
        let id_prefix = self.panel_uid;
        let panel_entity = cx.entity().clone();

        let focus_dot_color = if is_focused {
            theme.success
        } else {
            theme.muted_foreground.opacity(0.5)
        };

        let mut header_bar = h_flex()
            .w_full()
            .h(px(24.))
            .px_2()
            .gap_2()
            .items_center()
            .bg(theme.secondary.opacity(0.45))
            .border_b_1()
            .border_color(theme.border.opacity(0.5))
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().size(px(6.)).rounded_full().bg(focus_dot_color))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(if is_focused {
                        t.term_focused_hint
                    } else {
                        t.term_unfocused_hint
                    }),
            );

        if modes.alt_screen {
            header_bar = header_bar.child(
                div()
                    .px_1()
                    .rounded(px(3.))
                    .bg(theme.primary.opacity(0.18))
                    .text_color(theme.primary)
                    .child("ALT"),
            );
        }

        let is_connected = matches!(self.session.status(), SessionStatus::Connected);
        let size_label = if self.term_size_dirty && is_connected {
            format!("{}×{} {}", modes.cols, modes.rows, t.term_sync_size_label)
        } else {
            format!("{}×{}", modes.cols, modes.rows)
        };
        let size_btn = {
            let btn = Button::new(("term-sync-size-btn", id_prefix))
                .xsmall()
                .icon(IconName::RefreshCw)
                .label(size_label)
                .disabled(!is_connected)
                .tooltip(if self.term_size_dirty {
                    t.term_sync_size_dirty_tooltip
                } else {
                    t.term_sync_size_tooltip
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.sync_terminal_size_to_remote(window, cx);
                }));
            if self.term_size_dirty && is_connected {
                btn.primary()
            } else {
                btn.ghost()
            }
        };

        header_bar = header_bar
            .child(size_btn)
            .child(div().opacity(0.4).child("|"))
            .child(div().child(format!("Ln {}, Col {}", cur_row + 1, cur_col + 1)))
            .child(
                Button::new(("term-copy-btn", id_prefix))
                    .xsmall()
                    .ghost()
                    .icon(IconName::Copy)
                    .tooltip(t.term_copy_tooltip)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.copy_terminal_selection_or_screen(cx);
                        this.term_focus_handle.focus(window, cx);
                    })),
            );

        v_flex()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .bg(term_bg)
            .border_1()
            .border_color(if is_focused {
                theme.primary.opacity(0.6)
            } else {
                theme.transparent
            })
            .key_context("BaudTerminal")
            .track_focus(&self.term_focus_handle)
            .on_action(cx.listener(|this, _: &TermTab, window, cx| {
                if !this.term_focus_handle.is_focused(window) {
                    cx.propagate();
                    return;
                }
                this.send_terminal_bytes(vec![b'\t'], cx);
            }))
            .on_action(cx.listener(|this, _: &TermBackTab, window, cx| {
                if !this.term_focus_handle.is_focused(window) {
                    cx.propagate();
                    return;
                }
                this.send_terminal_bytes(b"\x1b[Z".to_vec(), cx);
            }))
            .on_action(cx.listener(|this, _: &TermCtrlC, window, cx| {
                if !this.term_focus_handle.is_focused(window) {
                    cx.propagate();
                    return;
                }
                this.send_terminal_bytes(vec![0x03], cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.term_focus_handle.focus(window, cx);
                    cx.notify();
                }),
            )
            .capture_key_down(cx.listener(|this, event, window, cx| {
                // Intercept in capture phase before `gpui_base::Root`'s `Tab` / `Shift+Tab` /
                // `Ctrl+C` keybindings can hijack terminal input for focus traversal or copy.
                if this.term_focus_handle.is_focused(window) {
                    this.on_terminal_key_down(event, window, cx);
                }
            }))
            .child(header_bar)
            .child(
                div()
                    .id(("baud-term-canvas", id_prefix))
                    .relative()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .bg(term_bg)
                    .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                        let dy = event.delta.pixel_delta(this.term_row_height()).y;
                        if (event.modifiers.control || event.modifiers.platform)
                            && !event.modifiers.alt
                        {
                            cx.stop_propagation();
                            if dy > px(0.) {
                                this.adjust_font_size(1, cx);
                            } else if dy < px(0.) {
                                this.adjust_font_size(-1, cx);
                            }
                            return;
                        }
                        if dy > px(0.) {
                            if this.auto_scroll {
                                this.auto_scroll = false;
                                cx.notify();
                            }
                        } else if dy < px(0.)
                            && !this.auto_scroll
                            && this.term_scroll_handle.is_scrolled_to_end() == Some(true)
                        {
                            this.auto_scroll = true;
                            cx.notify();
                        }
                    }))
                    .child(
                        uniform_list(
                            list_id,
                            total_rows,
                            cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                                let matcher = this.search.compiled.as_ref();
                                let has_query = !this.search.query.is_empty();
                                let active_match_row = this.search.active_match_line();
                                let line_sel_range = this.term_selection.line_range();
                                let font_size = this.font_size;

                                this.session
                                    .terminal()
                                    .render_range(range)
                                    .into_iter()
                                    .map(|row| {
                                        let row_idx = row.row_index;
                                        let line_len = row.text.len();
                                        let is_matched =
                                            has_query && this.search.is_line_matched(row_idx);
                                        let is_active = active_match_row == Some(row_idx);
                                        let text_selection = if line_sel_range
                                            .as_ref()
                                            .is_some_and(|r| r.contains(&row_idx))
                                        {
                                            (line_len > 0).then_some(0..line_len)
                                        } else {
                                            this.term_selection
                                                .row_text_selection(row_idx, row.text.as_ref())
                                        };
                                        let rendered = render_term_row(
                                            row,
                                            font_size,
                                            is_focused,
                                            is_matched,
                                            is_active,
                                            text_selection,
                                            matcher,
                                            cx,
                                        );
                                        let down_layout = rendered.text_layout.clone();
                                        let move_layout = rendered.text_layout;
                                        rendered
                                            .element
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this,
                                                          event: &MouseDownEvent,
                                                          window,
                                                          cx| {
                                                        this.on_term_row_mouse_down(
                                                            row_idx,
                                                            event,
                                                            &down_layout,
                                                            line_len,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            )
                                            .on_mouse_move(cx.listener(
                                                move |this, event: &MouseMoveEvent, _, cx| {
                                                    this.extend_term_mouse_selection(
                                                        row_idx,
                                                        event,
                                                        &move_layout,
                                                        line_len,
                                                        cx,
                                                    );
                                                },
                                            ))
                                    })
                                    .collect::<Vec<_>>()
                            }),
                        )
                        .track_scroll(&self.term_scroll_handle)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.term_scroll_handle)
                    .context_menu(move |menu, _window, cx| {
                        let t = i18n::t(cx);
                        let (has_sel, is_connected) = {
                            let panel = panel_entity.read(cx);
                            (
                                panel.term_selection.has_selection(),
                                matches!(panel.session.status(), SessionStatus::Connected),
                            )
                        };
                        let copy_target = panel_entity.clone();
                        let paste_target = panel_entity.clone();
                        let sync_target = panel_entity.clone();
                        let screen_target = panel_entity.clone();
                        let clear_target = panel_entity.clone();
                        menu.item(
                            PopupMenuItem::new(t.term_ctx_copy)
                                .icon(IconName::Copy)
                                .disabled(!has_sel)
                                .on_click(move |_, _, cx| {
                                    copy_target.update(cx, |this, cx| {
                                        this.copy_terminal_selection(cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t.term_ctx_paste)
                                .disabled(!is_connected)
                                .on_click(move |_, _, cx| {
                                    paste_target.update(cx, |this, cx| {
                                        this.paste_to_terminal(cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t.term_ctx_sync_size)
                                .disabled(!is_connected)
                                .on_click(move |_, window, cx| {
                                    sync_target.update(cx, |this, cx| {
                                        this.sync_terminal_size_to_remote(window, cx);
                                    });
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(t.term_ctx_copy_screen).on_click(
                                move |_, _, cx| {
                                    screen_target.update(cx, |this, cx| {
                                        this.copy_terminal_screen(cx);
                                    });
                                },
                            ),
                        )
                        .item(
                            PopupMenuItem::new(t.term_ctx_clear).on_click(
                                move |_, window, cx| {
                                    clear_target.update(cx, |this, cx| {
                                        this.clear_logs(window, cx);
                                    });
                                },
                            ),
                        )
                    }),
            )
    }

    fn render_log_viewport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = i18n::t(cx);
        let filter_active = self.search.is_filter_active();
        let row_count = self.displayed_row_count();

        if row_count == 0 {
            let empty_title = if filter_active {
                t.empty_filtered
            } else {
                t.empty_waiting
            };
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .bg(theme.background)
                .text_color(theme.muted_foreground)
                .track_focus(&self.focus_handle)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.focus_handle.focus(window, cx);
                    }),
                )
                .on_key_down(cx.listener(|this, event, window, cx| {
                    this.on_log_key_down(event, window, cx);
                }))
                .child(Icon::new(IconName::SquareTerminal).size(px(24.)))
                .child(div().text_sm().child(empty_title))
                .into_any_element();
        }

        let list_id = ("baud-log-list", self.panel_uid);
        let panel_entity = cx.entity().clone();
        let (text_viewport_w, content_w, max_h_scroll) = self.log_h_scroll_metrics();
        let show_h_scrollbar = max_h_scroll > 1.0 || self.log_h_scroll_px > 0.0;
        let h_scrollbar = if show_h_scrollbar {
            let track_w = self.log_viewport_width().max(120.0);
            let thumb_w = ((text_viewport_w / content_w.max(text_viewport_w)) * track_w)
                .clamp(32.0, track_w);
            let scrollable_track = (track_w - thumb_w).max(0.0);
            let ratio = if max_h_scroll > 0.0 {
                (self.log_h_scroll_px / max_h_scroll).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let thumb_x = ratio * scrollable_track;
            let is_h_dragging = self.log_h_drag.is_some();
            let thumb_bg = if is_h_dragging {
                theme.primary.opacity(0.75)
            } else {
                theme.muted_foreground.opacity(0.42)
            };
            let thumb_hover_bg = theme.muted_foreground.opacity(0.68);
            let id_prefix = self.panel_uid;

            Some(
                div()
                    .id(("baud-log-hscroll-track", id_prefix))
                    .relative()
                    .w_full()
                    .h(px(10.))
                    .flex_shrink_0()
                    .bg(theme.secondary.opacity(0.5))
                    .border_t_1()
                    .border_color(theme.border)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            cx.stop_propagation();
                            let bounds = this.scroll_handle.0.borrow().base_handle.bounds();
                            let origin_x = f32::from(bounds.origin.x);
                            let track_w = this.log_viewport_width().max(120.0);
                            let (tv_w, c_w, max_h) = this.log_h_scroll_metrics();
                            if max_h <= 0.0 {
                                return;
                            }
                            let tw = ((tv_w / c_w.max(tv_w)) * track_w).clamp(32.0, track_w);
                            let st = (track_w - tw).max(1.0);
                            let click_x = (f32::from(event.position.x) - origin_x - tw * 0.5)
                                .clamp(0.0, st);
                            let target = (click_x / st) * max_h;
                            this.set_log_h_scroll(target, cx);
                            this.start_log_h_drag(event.position.x, cx);
                        }),
                    )
                    .child(
                        div()
                            .id(("baud-log-hscroll-thumb", id_prefix))
                            .absolute()
                            .top(px(1.))
                            .left(px(thumb_x))
                            .w(px(thumb_w))
                            .h(px(7.))
                            .rounded_full()
                            .bg(thumb_bg)
                            .hover(move |s| s.bg(thumb_hover_bg))
                            .cursor_pointer()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, event: &MouseDownEvent, _window, cx| {
                                    cx.stop_propagation();
                                    this.start_log_h_drag(event.position.x, cx);
                                }),
                            ),
                    ),
            )
        } else {
            None
        };

        let list_container = div()
            .id(("baud-log-viewport", self.panel_uid))
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus_handle.focus(window, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event, window, cx| {
                this.on_log_key_down(event, window, cx);
            }))
            .on_scroll(cx.listener(|this, event, window, cx| {
                this.on_viewport_scroll(event, window, cx);
            }))
            .child(
                uniform_list(
                    list_id,
                    row_count,
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        let matcher = this.search.compiled.as_ref();
                        let highlight = this.active_highlight_profile();
                        let active_match_line = this.search.active_match_line();
                        let line_sel_range = this.log_selection.line_range();
                        let cursor_row = this.log_selection.cursor;
                        let font_size = this.font_size;
                        let h_scroll_px = this.log_h_scroll_px;
                        let ts_mode = this.timestamp_mode;
                        let mut batch_max_cols = this.log_max_line_chars;

                        let rows = if this.search.is_filter_active() {
                            let end = range.end.min(this.search.matches.len());
                            let mut prev_ts_ms = if ts_mode == TimestampMode::Delta
                                && range.start > 0
                                && let Some(&prev_idx) = this.search.matches.get(range.start - 1)
                            {
                                this.session
                                    .log_store()
                                    .get_line(prev_idx)
                                    .and_then(|l| parse_timestamp_ms(l.timestamp.as_ref()))
                            } else {
                                None
                            };
                            let mut elems = Vec::with_capacity(end.saturating_sub(range.start));
                            for vis_idx in range.start..end {
                                let line_idx = this.search.matches[vis_idx];
                                if let Some(line) = this.session.log_store().get_line(line_idx) {
                                    let line_len = line.text.len();
                                    let delta_ms = if ts_mode == TimestampMode::Delta {
                                        let cur_ts = parse_timestamp_ms(line.timestamp.as_ref());
                                        let d = if vis_idx == 0 {
                                            cur_ts.map(|_| 0)
                                        } else {
                                            compute_delta_ms(prev_ts_ms, cur_ts)
                                        };
                                        prev_ts_ms = cur_ts;
                                        d
                                    } else {
                                        None
                                    };
                                    batch_max_cols =
                                        batch_max_cols.max(estimate_display_columns(&line.text));
                                    let text_selection = this
                                        .log_selection
                                        .row_text_selection(vis_idx, line.text.as_ref());
                                    let row_state = LogRowRenderState {
                                        visual_row_idx: vis_idx,
                                        font_size,
                                        h_scroll_px,
                                        timestamp_mode: ts_mode,
                                        delta_ms,
                                        is_matched: true,
                                        is_active_match: active_match_line == Some(line_idx),
                                        is_selected: line_sel_range
                                            .as_ref()
                                            .is_some_and(|r| r.contains(&vis_idx)),
                                        is_cursor: cursor_row == Some(vis_idx),
                                        text_selection,
                                    };
                                    let rendered =
                                        render_log_row(line, row_state, &highlight, matcher, cx);
                                    let down_layout = rendered.text_layout.clone();
                                    let move_layout = rendered.text_layout;
                                    elems.push(
                                        rendered
                                            .element
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |this,
                                                          event: &MouseDownEvent,
                                                          window,
                                                          cx| {
                                                        this.on_log_row_mouse_down(
                                                            vis_idx,
                                                            event,
                                                            &down_layout,
                                                            line_len,
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ),
                                            )
                                            .on_mouse_down(
                                                MouseButton::Right,
                                                cx.listener(move |this, _, window, cx| {
                                                    this.on_log_row_right_click(
                                                        vis_idx, window, cx,
                                                    );
                                                }),
                                            )
                                            .on_mouse_move(cx.listener(
                                                move |this, event: &MouseMoveEvent, _, cx| {
                                                    this.extend_log_mouse_selection(
                                                        vis_idx,
                                                        event,
                                                        &move_layout,
                                                        line_len,
                                                        cx,
                                                    );
                                                },
                                            )),
                                    );
                                }
                            }
                            elems
                        } else {
                            let has_query = !this.search.query.is_empty();
                            let mut prev_ts_ms = if ts_mode == TimestampMode::Delta
                                && range.start > 0
                            {
                                this.session
                                    .log_store()
                                    .get_line(range.start - 1)
                                    .and_then(|l| parse_timestamp_ms(l.timestamp.as_ref()))
                            } else {
                                None
                            };
                            let visible_lines = this.session.log_store().read_range(range);
                            visible_lines
                                .into_iter()
                                .map(|line| {
                                    let line_idx = line.index;
                                    let line_len = line.text.len();
                                    let delta_ms = if ts_mode == TimestampMode::Delta {
                                        let cur_ts = parse_timestamp_ms(line.timestamp.as_ref());
                                        let d = if line_idx == 0 {
                                            cur_ts.map(|_| 0)
                                        } else {
                                            compute_delta_ms(prev_ts_ms, cur_ts)
                                        };
                                        prev_ts_ms = cur_ts;
                                        d
                                    } else {
                                        None
                                    };
                                    batch_max_cols =
                                        batch_max_cols.max(estimate_display_columns(&line.text));
                                    let text_selection = this
                                        .log_selection
                                        .row_text_selection(line_idx, line.text.as_ref());
                                    let row_state = LogRowRenderState {
                                        visual_row_idx: line_idx,
                                        font_size,
                                        h_scroll_px,
                                        timestamp_mode: ts_mode,
                                        delta_ms,
                                        is_matched: has_query
                                            && this.search.is_line_matched(line_idx),
                                        is_active_match: active_match_line == Some(line_idx),
                                        is_selected: line_sel_range
                                            .as_ref()
                                            .is_some_and(|r| r.contains(&line_idx)),
                                        is_cursor: cursor_row == Some(line_idx),
                                        text_selection,
                                    };
                                    let rendered =
                                        render_log_row(line, row_state, &highlight, matcher, cx);
                                    let down_layout = rendered.text_layout.clone();
                                    let move_layout = rendered.text_layout;
                                    rendered
                                        .element
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(
                                                move |this, event: &MouseDownEvent, window, cx| {
                                                    this.on_log_row_mouse_down(
                                                        line_idx,
                                                        event,
                                                        &down_layout,
                                                        line_len,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(move |this, _, window, cx| {
                                                this.on_log_row_right_click(line_idx, window, cx);
                                            }),
                                        )
                                        .on_mouse_move(cx.listener(
                                            move |this, event: &MouseMoveEvent, _, cx| {
                                                this.extend_log_mouse_selection(
                                                    line_idx,
                                                    event,
                                                    &move_layout,
                                                    line_len,
                                                    cx,
                                                );
                                            },
                                        ))
                                })
                                .collect::<Vec<_>>()
                        };

                        if batch_max_cols > this.log_max_line_chars {
                            this.log_max_line_chars = batch_max_cols;
                            cx.notify();
                        }

                        rows
                    }),
                )
                .track_scroll(&self.scroll_handle)
                .size_full(),
            )
            .vertical_scrollbar(&self.scroll_handle)
            .context_menu(move |menu, _window, cx| {
                let t = i18n::t(cx);
                let (selected_count, has_rows, has_explicit_selection, has_capture, marker_count) =
                    {
                        let panel = panel_entity.read(cx);
                        let sel_count = panel
                            .copyable_selection_range()
                            .map_or(0, |r| r.end() - r.start() + 1);
                        (
                            sel_count,
                            panel.displayed_row_count() > 0,
                            panel.log_selection.has_selection() || panel.log_selection.visual_mode,
                            panel.session.has_capture(),
                            panel.session.log_store().visible_marker_count(),
                        )
                    };

                let copy_label: SharedString = if selected_count > 1 {
                    SharedString::from(format!("{} [{}]", t.ctx_copy, selected_count))
                } else {
                    SharedString::new_static(t.ctx_copy)
                };

                let copy_panel = panel_entity.clone();
                let copy_ts_panel = panel_entity.clone();
                let mark_panel = panel_entity.clone();
                let mark_note_panel = panel_entity.clone();
                let prev_mark_panel = panel_entity.clone();
                let next_mark_panel = panel_entity.clone();
                let select_all_panel = panel_entity.clone();
                let clear_panel = panel_entity.clone();

                let mut menu = menu
                    .item(
                        PopupMenuItem::new(copy_label)
                            .icon(IconName::Copy)
                            .disabled(selected_count == 0)
                            .on_click(move |_, _, cx| {
                                copy_panel.update(cx, |this, cx| {
                                    this.copy_log_selection(false, cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t.ctx_copy_with_ts)
                            .icon(IconName::Copy)
                            .disabled(selected_count == 0)
                            .on_click(move |_, _, cx| {
                                copy_ts_panel.update(cx, |this, cx| {
                                    this.copy_log_selection(true, cx);
                                });
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t.ctx_insert_marker)
                            .icon(Icon::default().data(MARKER_ICON_SVG))
                            .disabled(!has_capture)
                            .on_click(move |_, window, cx| {
                                mark_panel.update(cx, |this, cx| {
                                    this.insert_quick_marker(None, window, cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t.ctx_insert_marker_note)
                            .disabled(!has_capture)
                            .on_click(move |_, window, cx| {
                                mark_note_panel.update(cx, |this, cx| {
                                    this.open_marker_bar(window, cx);
                                });
                            }),
                    );

                if marker_count > 0 {
                    menu = menu
                        .item(PopupMenuItem::new(t.ctx_prev_marker).on_click(
                            move |_, window, cx| {
                                prev_mark_panel.update(cx, |this, cx| {
                                    this.jump_marker(true, window, cx);
                                });
                            },
                        ))
                        .item(PopupMenuItem::new(t.ctx_next_marker).on_click(
                            move |_, window, cx| {
                                next_mark_panel.update(cx, |this, cx| {
                                    this.jump_marker(false, window, cx);
                                });
                            },
                        ));
                }

                menu.separator()
                    .item(
                        PopupMenuItem::new(t.ctx_select_all)
                            .disabled(!has_rows)
                            .on_click(move |_, _, cx| {
                                select_all_panel.update(cx, |this, cx| {
                                    this.select_all_logs(cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t.ctx_clear_selection)
                            .disabled(!has_explicit_selection)
                            .on_click(move |_, _, cx| {
                                clear_panel.update(cx, |this, cx| {
                                    this.clear_log_selection(cx);
                                });
                            }),
                    )
            });

        let mut wrapper = v_flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .child(list_container);
        if let Some(bar) = h_scrollbar {
            wrapper = wrapper.child(bar);
        }
        wrapper.into_any_element()
    }

    fn copy_hex_selection(&mut self, mode: HexCopyMode, cx: &mut Context<Self>) -> bool {
        let total_rows = self.session.log_store().hex_row_count();
        if total_rows == 0 {
            return false;
        }
        let Some(range) = self.hex_selection.copy_range() else {
            return false;
        };
        let start = (*range.start()).min(total_rows - 1);
        let end = (*range.end()).min(total_rows - 1);
        let capped_end = (start + MAX_COPY_LINES - 1).min(end);
        let rows = self
            .session
            .log_store()
            .read_hex_range(start..capped_end + 1);
        if rows.is_empty() {
            return false;
        }

        let mut out = String::new();
        let mut total_bytes = 0usize;
        for (i, row) in rows.iter().enumerate() {
            total_bytes += row.bytes.len();
            match mode {
                HexCopyMode::HexBytes => {
                    if i > 0 {
                        out.push(' ');
                    }
                    out.push_str(&crate::core::serial::format_hex_bytes(&row.bytes));
                }
                HexCopyMode::HexDump => {
                    if i > 0 {
                        out.push('\n');
                    }
                    out.push_str(&format_hex_dump_line(row));
                }
                HexCopyMode::Ascii => {
                    out.push_str(&format_ascii_column(&row.bytes));
                }
            }
            if out.len() >= MAX_COPY_BYTES {
                break;
            }
        }
        if out.is_empty() {
            return false;
        }

        cx.write_to_clipboard(ClipboardItem::new_string(out));
        if self.hex_selection.visual_mode {
            self.hex_selection.exit_visual();
        }
        let copied_rows = rows.len();
        self.status_message = match (i18n::lang(cx), mode) {
            (Language::Zh, HexCopyMode::HexBytes) => {
                SharedString::from(format!("已复制 {total_bytes} 字节 HEX（{copied_rows} 行）"))
            }
            (Language::Zh, HexCopyMode::HexDump) => {
                SharedString::from(format!("已复制 {copied_rows} 行 HEX + ASCII 转储"))
            }
            (Language::Zh, HexCopyMode::Ascii) => {
                SharedString::from(format!("已复制 {total_bytes} 字节 ASCII 文本"))
            }
            (Language::En, HexCopyMode::HexBytes) => {
                SharedString::from(format!("Copied {total_bytes} B HEX ({copied_rows} rows)"))
            }
            (Language::En, HexCopyMode::HexDump) => {
                SharedString::from(format!("Copied {copied_rows} hex dump rows"))
            }
            (Language::En, HexCopyMode::Ascii) => {
                SharedString::from(format!("Copied {total_bytes} B ASCII text"))
            }
        };
        cx.notify();
        true
    }

    fn render_hex_viewport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = i18n::t(cx);
        let id_prefix = self.panel_uid;
        let row_count = self.session.log_store().hex_row_count();
        let visible_bytes = self.session.log_store().visible_bytes();
        let font_size = self.font_size;
        let offset_w = px(hex_offset_gutter_px(font_size));
        let hex_w = px(hex_bytes_column_px(font_size));

        let header = h_flex()
            .w_full()
            .h(px(24.))
            .pl_1p5()
            .pr_2()
            .gap_3()
            .items_center()
            .bg(theme.secondary.opacity(0.6))
            .border_b_1()
            .border_color(theme.border)
            .font_family(theme.mono_font_family.clone())
            .text_size(px(f32::from(font_size)))
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .id(("hex-header-offset", id_prefix))
                    .w(offset_w)
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .font_semibold()
                    .cursor_pointer()
                    .hover(|s| s.text_color(theme.foreground))
                    .tooltip(move |window, cx| {
                        Tooltip::new(i18n::t(cx).hex_header_offset_tooltip).build(window, cx)
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_and_focus_hex_offset(window, cx);
                        }),
                    )
                    .child(t.hex_header_offset),
            )
            .child(
                div()
                    .w(hex_w)
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .child("00 01 02 03 04 05 06 07  08 09 0A 0B 0C 0D 0E 0F"),
            )
            .child(div().w(px(1.)).h(px(12.)).flex_shrink_0().bg(theme.border))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .whitespace_nowrap()
                    .font_semibold()
                    .child(t.hex_header_ascii),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format_bytes(visible_bytes)),
            );

        if row_count == 0 {
            return v_flex()
                .flex_1()
                .w_full()
                .min_h_0()
                .bg(theme.background)
                .track_focus(&self.focus_handle)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.focus_handle.focus(window, cx);
                    }),
                )
                .on_key_down(cx.listener(|this, event, window, cx| {
                    this.on_hex_key_down(event, window, cx);
                }))
                .child(header)
                .child(
                    v_flex()
                        .flex_1()
                        .w_full()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(IconName::SquareTerminal).size(px(24.)))
                        .child(div().text_sm().child(t.empty_waiting)),
                )
                .into_any_element();
        }

        let panel_entity = cx.entity().clone();
        let list_container = div()
            .id(("baud-hex-viewport", id_prefix))
            .relative()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .bg(theme.background)
            .track_focus(&self.focus_handle)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.focus_handle.focus(window, cx);
                }),
            )
            .on_key_down(cx.listener(|this, event, window, cx| {
                this.on_hex_key_down(event, window, cx);
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _window, cx| {
                let row_h = hex_row_height(this.font_size);
                let dy = event.delta.pixel_delta(row_h).y;
                if (event.modifiers.control || event.modifiers.platform) && !event.modifiers.alt {
                    cx.stop_propagation();
                    if dy > px(0.) {
                        this.adjust_font_size(1, cx);
                    } else if dy < px(0.) {
                        this.adjust_font_size(-1, cx);
                    }
                    return;
                }
                if dy > px(0.) {
                    if this.auto_scroll {
                        this.auto_scroll = false;
                        cx.notify();
                    }
                } else if dy < px(0.)
                    && !this.auto_scroll
                    && this.hex_scroll_handle.is_scrolled_to_end() == Some(true)
                {
                    this.auto_scroll = true;
                    cx.notify();
                }
            }))
            .child(
                uniform_list(
                    ("baud-hex-list", id_prefix),
                    row_count,
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        let font_size = this.font_size;
                        let sel_range = this.hex_selection.line_range();
                        let cursor_row = this.hex_selection.cursor;
                        this.session
                            .log_store()
                            .read_hex_range(range)
                            .into_iter()
                            .map(|row| {
                                let row_idx = row.row_index;
                                let is_selected = sel_range
                                    .as_ref()
                                    .is_some_and(|r| r.contains(&row_idx));
                                let is_cursor = cursor_row == Some(row_idx);
                                let byte_hl =
                                    this.hex_search.row_highlights(row.offset, row.bytes.len());
                                render_hex_row(&row, font_size, is_selected, is_cursor, &byte_hl, cx)
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(
                                            move |this, event: &MouseDownEvent, window, cx| {
                                                this.focus_handle.focus(window, cx);
                                                this.auto_scroll = false;
                                                this.hex_selection
                                                    .start_mouse_line(row_idx, event.modifiers.shift);
                                                cx.notify();
                                            },
                                        ),
                                    )
                                    .on_mouse_down(
                                        MouseButton::Right,
                                        cx.listener(move |this, _, window, cx| {
                                            this.focus_handle.focus(window, cx);
                                            this.auto_scroll = false;
                                            this.hex_selection.select_for_right_click(row_idx);
                                            cx.notify();
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                        if this.hex_selection.extend_mouse_line(row_idx) {
                                            cx.notify();
                                        }
                                    }))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .track_scroll(&self.hex_scroll_handle)
                .size_full(),
            )
            .vertical_scrollbar(&self.hex_scroll_handle)
            .context_menu(move |menu, _window, cx| {
                let t = i18n::t(cx);
                let (has_copyable, has_rows, has_sel) = {
                    let panel = panel_entity.read(cx);
                    (
                        panel.hex_selection.copy_range().is_some(),
                        panel.session.log_store().hex_row_count() > 0,
                        panel.hex_selection.has_selection(),
                    )
                };
                let copy_hex = panel_entity.clone();
                let copy_dump = panel_entity.clone();
                let copy_ascii = panel_entity.clone();
                let sel_all = panel_entity.clone();
                let clear_sel = panel_entity.clone();

                menu.item(
                    PopupMenuItem::new(t.hex_ctx_copy_hex)
                        .icon(IconName::Copy)
                        .disabled(!has_copyable)
                        .on_click(move |_, _, cx| {
                            copy_hex.update(cx, |this, cx| {
                                this.copy_hex_selection(HexCopyMode::HexBytes, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t.hex_ctx_copy_dump)
                        .icon(IconName::Copy)
                        .disabled(!has_copyable)
                        .on_click(move |_, _, cx| {
                            copy_dump.update(cx, |this, cx| {
                                this.copy_hex_selection(HexCopyMode::HexDump, cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t.hex_ctx_copy_ascii)
                        .disabled(!has_copyable)
                        .on_click(move |_, _, cx| {
                            copy_ascii.update(cx, |this, cx| {
                                this.copy_hex_selection(HexCopyMode::Ascii, cx);
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t.ctx_select_all)
                        .disabled(!has_rows)
                        .on_click(move |_, _, cx| {
                            sel_all.update(cx, |this, cx| {
                                let count = this.session.log_store().hex_row_count();
                                this.auto_scroll = false;
                                this.hex_selection.select_all(count);
                                cx.notify();
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t.ctx_clear_selection)
                        .disabled(!has_sel)
                        .on_click(move |_, _, cx| {
                            clear_sel.update(cx, |this, cx| {
                                this.hex_selection.clear();
                                cx.notify();
                            });
                        }),
                )
            });

        v_flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .child(header)
            .child(list_container)
            .into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = i18n::t(cx);
        let store = self.session.log_store();
        let total_lines = store.len();
        let total_bytes = store.total_bytes();
        let metrics = self.session.metrics();
        let framing = self.session.framing().short_label();

        let (state_badge, state_color) = match self.session.status() {
            SessionStatus::Connected => (SharedString::new_static(t.badge_live), theme.success),
            SessionStatus::Reconnecting(_) => {
                (SharedString::new_static(t.badge_reconn), theme.warning)
            }
            SessionStatus::Disconnected => {
                (SharedString::new_static(t.badge_idle), theme.muted_foreground)
            }
        };

        let rate_label = if matches!(self.session.status(), SessionStatus::Connected) {
            format!(
                "{:.0} L/s · {}/s",
                metrics.lines_per_sec,
                format_bytes(metrics.bytes_per_sec as u64)
            )
        } else {
            String::from("0 L/s")
        };

        let lines_label = if self.search.is_filter_active() {
            format!(
                "{}{} / {}",
                t.filtered_prefix,
                format_thousands(self.search.matches.len()),
                format_thousands(total_lines)
            )
        } else {
            format!("{}{}", t.lines_prefix, format_thousands(total_lines))
        };

        let selection_badge = if self.view_mode == SessionViewMode::Log {
            let count = self.log_selection.selected_count();
            if self.log_selection.visual_mode {
                Some((
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("-- VISUAL -- ({count} 行)")),
                        Language::En => SharedString::from(format!("-- VISUAL -- ({count})")),
                    },
                    theme.primary,
                ))
            } else if let Some((s, e)) = self.log_selection.char_span()
                && s.row == e.row
            {
                let bytes = e.col.saturating_sub(s.col);
                Some((
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("已选: {bytes} B")),
                        Language::En => SharedString::from(format!("Sel: {bytes}B")),
                    },
                    theme.info,
                ))
            } else if count > 1 {
                Some((
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("已选: {count} 行")),
                        Language::En => SharedString::from(format!("Sel: {count}")),
                    },
                    theme.info,
                ))
            } else {
                None
            }
        } else if self.view_mode == SessionViewMode::Hex {
            let count = self.hex_selection.selected_count();
            if self.hex_selection.visual_mode {
                Some((
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("-- VISUAL -- ({count} 行)")),
                        Language::En => SharedString::from(format!("-- VISUAL -- ({count})")),
                    },
                    theme.primary,
                ))
            } else if count > 0 {
                Some((
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("已选: {count} 行 HEX")),
                        Language::En => SharedString::from(format!("Sel: {count} hex")),
                    },
                    theme.info,
                ))
            } else {
                None
            }
        } else {
            None
        };

        let mut bar = h_flex()
            .w_full()
            .h(px(24.))
            .px_2()
            .gap_2()
            .items_center()
            .bg(theme.secondary)
            .border_t_1()
            .border_color(theme.border)
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .font_semibold()
                    .text_color(state_color)
                    .child(state_badge),
            )
            .child(div().child(framing))
            .child(div().opacity(0.4).child("|"));

        let armed_triggers = self.armed_trigger_count();
        if armed_triggers > 0 {
            let trig_badge = match i18n::lang(cx) {
                Language::Zh => format!("⚡ 触发: {armed_triggers}"),
                Language::En => format!("⚡ Trig: {armed_triggers}"),
            };
            bar = bar
                .child(
                    Button::new(("status-armed-triggers", self.panel_uid))
                        .xsmall()
                        .ghost()
                        .h(px(18.))
                        .px_1()
                        .label(trig_badge)
                        .tooltip(t.trg_armed_tooltip)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_triggers_tab(window, cx);
                        })),
                )
                .child(div().opacity(0.4).child("|"));
        }

        let marker_count = store.visible_marker_count();
        if marker_count > 0 {
            let mark_badge = match i18n::lang(cx) {
                Language::Zh => format!("标记: {marker_count}"),
                Language::En => format!("Mark: {marker_count}"),
            };
            let status_mark_tip = t.status_marker_tooltip;
            bar = bar
                .child(
                    div()
                        .id(("status-markers-wrap", self.panel_uid))
                        .tooltip(move |window, cx| {
                            build_inline_code_tooltip(status_mark_tip, window, cx)
                        })
                        .child(
                            Button::new(("status-markers-jump", self.panel_uid))
                                .xsmall()
                                .ghost()
                                .h(px(18.))
                                .px_1()
                                .icon(Icon::default().data(MARKER_ICON_SVG))
                                .label(mark_badge)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.jump_marker(window.modifiers().shift, window, cx);
                                })),
                        ),
                )
                .child(div().opacity(0.4).child("|"));
        }

        if let Some((badge, color)) = selection_badge {
            bar = bar
                .child(div().font_semibold().text_color(color).child(badge))
                .child(div().opacity(0.4).child("|"));
        }

        let id_prefix = self.panel_uid;
        let font_size = self.font_size;
        let zoom_controls = h_flex()
            .gap_0p5()
            .items_center()
            .child(
                Button::new(("status-zoom-out", id_prefix))
                    .xsmall()
                    .ghost()
                    .h(px(18.))
                    .px_1()
                    .label("−")
                    .tooltip(t.zoom_out_tooltip)
                    .disabled(font_size <= MIN_FONT_SIZE)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.adjust_font_size(-1, cx);
                        this.focus_active_viewport(window, cx);
                    })),
            )
            .child(
                Button::new(("status-zoom-reset", id_prefix))
                    .xsmall()
                    .ghost()
                    .h(px(18.))
                    .px_1()
                    .label(format!("{font_size}px"))
                    .tooltip(t.zoom_reset_tooltip)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.reset_font_size(cx);
                        this.focus_active_viewport(window, cx);
                    })),
            )
            .child(
                Button::new(("status-zoom-in", id_prefix))
                    .xsmall()
                    .ghost()
                    .h(px(18.))
                    .px_1()
                    .label("+")
                    .tooltip(t.zoom_in_tooltip)
                    .disabled(font_size >= MAX_FONT_SIZE)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.adjust_font_size(1, cx);
                        this.focus_active_viewport(window, cx);
                    })),
            );

        let rx_tx_label = format!(
            "{}{} · {}{}",
            t.rx_prefix,
            format_bytes(metrics.rx_bytes),
            t.tx_prefix,
            format_bytes(metrics.tx_bytes)
        );
        let counters_btn = Button::new(("status-reset-counters", id_prefix))
            .xsmall()
            .ghost()
            .h(px(18.))
            .px_1()
            .label(rx_tx_label)
            .tooltip(t.reset_counters_tooltip)
            .on_click(cx.listener(|this, _, window, cx| {
                this.session.reset_byte_counters();
                this.status_message = SharedString::new_static(i18n::t(cx).status_counters_reset);
                this.focus_active_viewport(window, cx);
                cx.notify();
            }));

        let msg_color = if self.connection_error.is_some() {
            theme.danger
        } else {
            theme.muted_foreground
        };
        bar.child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(render_inline_code_row(
                    self.status_message.as_ref(),
                    msg_color,
                    cx,
                )),
        )
        .child(counters_btn)
        .child(div().opacity(0.4).child("|"))
        .child(div().child(rate_label))
        .child(div().opacity(0.4).child("|"))
        .child(div().child(lines_label))
        .child(div().opacity(0.4).child("|"))
        .child(div().child(format_bytes(total_bytes)))
        .child(div().opacity(0.4).child("|"))
        .child(zoom_controls)
        .child(div().opacity(0.4).child("|"))
        .child(div().child(store.source_label()))
    }
}

impl EventEmitter<PanelEvent> for SessionPanel {}

impl Focusable for SessionPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        match self.view_mode {
            SessionViewMode::Log | SessionViewMode::Hex => self.focus_handle.clone(),
            SessionViewMode::Terminal => self.term_focus_handle.clone(),
        }
    }
}

impl BasePanel for SessionPanel {
    fn panel_name(&self) -> &'static str {
        "BaudSessionPanel"
    }

    fn zoomable(&self, _cx: &App) -> bool {
        self.has_split_panes.load(Ordering::Relaxed)
    }

    fn set_active(&mut self, active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if active {
            cx.defer_in(window, |this, window, cx| {
                if !this.tab_note_editing {
                    this.focus_active_viewport(window, cx);
                }
            });
        }
    }

    fn on_added_to(
        &mut self,
        group: WeakEntity<TabGroup>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) {
        self.tab_group = Some(group);
    }

    fn on_removed(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.search.cancel_in_flight();
        self.search_task = None;
        self.disconnect(cx);
    }
}

impl Panel for SessionPanel {
    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.short_tab_label(cx))
    }

    fn title(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let dot_color = match self.session.status() {
            SessionStatus::Connected => theme.success,
            SessionStatus::Reconnecting(_) => theme.warning,
            SessionStatus::Disconnected => theme.muted_foreground.opacity(0.45),
        };
        let label = self.short_tab_label(cx);

        h_flex()
            .gap_1p5()
            .items_center()
            .child(div().size(px(6.)).rounded_full().bg(dot_color))
            .child(label)
    }

    fn inner_padding(&self, _cx: &App) -> bool {
        false
    }
}

impl Render for SessionPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let current_cfg_rev = config_store::revision(cx);
        if self.synced_config_rev != current_cfg_rev {
            self.synced_config_rev = current_cfg_rev;
            self.sync_shared_config_from_store(window, cx);
        }

        let current_lang = i18n::lang(cx);
        if self.synced_lang != current_lang {
            self.synced_lang = current_lang;
            let t = i18n::t(cx);
            let search_ph = t.search_placeholder;
            let qc_payload_ph = if self.qc_editor_hex {
                t.qc_payload_hex_placeholder
            } else {
                t.qc_payload_ascii_placeholder
            };
            let seq_step_ph = if self.seq_step_hex {
                t.seq_step_payload_hex_ph
            } else {
                t.seq_step_payload_ascii_ph
            };
            let trg_reply_ph = if self.trg_editor_hex {
                t.trg_reply_hex_ph
            } else {
                t.trg_reply_ascii_ph
            };
            let hex_search_ph = match self.hex_search.query.mode {
                HexSearchMode::Hex => t.hex_search_placeholder_hex,
                HexSearchMode::Ascii => t.hex_search_placeholder_ascii,
            };
            self.search_input.update(cx, |input, cx| {
                input.set_placeholder(search_ph, window, cx);
            });
            self.hex_search_input.update(cx, |input, cx| {
                input.set_placeholder(hex_search_ph, window, cx);
            });
            self.hex_offset_input.update(cx, |input, cx| {
                input.set_placeholder(t.hex_offset_placeholder, window, cx);
            });
            self.marker_input.update(cx, |input, cx| {
                input.set_placeholder(t.marker_bar_placeholder, window, cx);
            });
            self.baud_input.update(cx, |input, cx| {
                input.set_placeholder(t.baud_placeholder, window, cx);
            });
            self.tab_note_input.update(cx, |input, cx| {
                input.set_placeholder(t.tab_note_placeholder, window, cx);
            });
            self.tx_repeat_input.update(cx, |input, cx| {
                input.set_placeholder(t.tx_repeat_interval_placeholder, window, cx);
            });
            self.qc_name_input.update(cx, |input, cx| {
                input.set_placeholder(t.qc_name_placeholder, window, cx);
            });
            self.qc_payload_input.update(cx, |input, cx| {
                input.set_placeholder(qc_payload_ph, window, cx);
            });
            self.seq_name_input.update(cx, |input, cx| {
                input.set_placeholder(t.seq_name_placeholder, window, cx);
            });
            self.seq_step_payload_input.update(cx, |input, cx| {
                input.set_placeholder(seq_step_ph, window, cx);
            });
            self.seq_step_delay_input.update(cx, |input, cx| {
                input.set_placeholder(t.seq_step_delay_ph, window, cx);
            });
            self.trg_name_input.update(cx, |input, cx| {
                input.set_placeholder(t.trg_name_placeholder, window, cx);
            });
            self.trg_pattern_input.update(cx, |input, cx| {
                input.set_placeholder(t.trg_pattern_placeholder, window, cx);
            });
            self.trg_reply_input.update(cx, |input, cx| {
                input.set_placeholder(trg_reply_ph, window, cx);
            });
            if !self.session.is_active() {
                self.status_message = SharedString::new_static(t.status_ready);
            }
        }

        match self.view_mode {
            SessionViewMode::Log => {
                let row_count = self.displayed_row_count();
                if self.auto_scroll && row_count > 0 {
                    if self.detect_scrollbar_drag_up() {
                        self.auto_scroll = false;
                    } else {
                        self.scroll_handle
                            .scroll_to_item_strict(row_count - 1, ScrollStrategy::Bottom);
                    }
                }
            }
            SessionViewMode::Terminal => {
                let term_bounds = self.term_scroll_handle.0.borrow().base_handle.bounds();
                if term_bounds.size.width > px(80.) && term_bounds.size.height > px(40.) {
                    let (cols, rows) = compute_terminal_grid_size(
                        term_bounds.size.width,
                        term_bounds.size.height,
                        mono_cell_width(self.font_size),
                        term_row_height(self.font_size),
                    );
                    if self.session.terminal().resize(cols, rows)
                        && matches!(self.session.status(), SessionStatus::Connected)
                    {
                        self.term_size_dirty = true;
                    }
                }
                let term_rows = self.session.terminal().total_rows();
                if self.auto_scroll && term_rows > 0 {
                    self.term_scroll_handle
                        .scroll_to_item_strict(term_rows - 1, ScrollStrategy::Bottom);
                }
            }
            SessionViewMode::Hex => {
                let hex_rows = self.session.log_store().hex_row_count();
                if self.auto_scroll && hex_rows > 0 {
                    self.hex_scroll_handle
                        .scroll_to_item_strict(hex_rows - 1, ScrollStrategy::Bottom);
                }
            }
        }

        let theme = cx.theme();

        let mut root = v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.baud_delete_menu.take().is_some() {
                        cx.stop_propagation();
                        cx.notify();
                        return;
                    }
                    if this.baud_pending_delete.take().is_some() {
                        cx.stop_propagation();
                        this.refresh_baud_select_items(window, cx);
                        cx.notify();
                        return;
                    }
                }
                if is_toggle_tx_shortcut(event) {
                    cx.stop_propagation();
                    if !event.is_held {
                        this.toggle_tx_bar(window, cx);
                    }
                    return;
                }
                if is_toggle_quick_commands_shortcut(event) {
                    cx.stop_propagation();
                    if !event.is_held {
                        this.toggle_quick_commands_drawer(window, cx);
                    }
                    return;
                }
                if is_zoom_in_shortcut(event) {
                    cx.stop_propagation();
                    this.adjust_font_size(1, cx);
                    return;
                }
                if is_zoom_out_shortcut(event) {
                    cx.stop_propagation();
                    this.adjust_font_size(-1, cx);
                    return;
                }
                if is_zoom_reset_shortcut(event) {
                    cx.stop_propagation();
                    if !event.is_held {
                        this.reset_font_size(cx);
                    }
                    return;
                }

                match this.view_mode {
                    SessionViewMode::Log => {
                        if is_quick_marker_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.insert_quick_marker(None, window, cx);
                            }
                        } else if is_annotated_marker_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.toggle_marker_bar(window, cx);
                            }
                        } else if is_log_search_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.open_and_focus_search(window, cx);
                            }
                        } else if is_filter_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.toggle_search_filter(window, cx);
                            }
                        } else if is_log_force_copy_shortcut(event) {
                            // Ctrl+Shift+C copies the active search match or log selection even
                            // while focus is still inside the search input box.
                            if this.copyable_selection_range().is_some() {
                                cx.stop_propagation();
                                if !event.is_held {
                                    this.copy_log_selection(false, cx);
                                }
                            }
                        } else if !this.is_text_input_focused(window, cx)
                            && is_copy_shortcut(event)
                        {
                            if this.copyable_selection_range().is_some() {
                                cx.stop_propagation();
                                if !event.is_held {
                                    this.copy_log_selection(false, cx);
                                }
                            }
                        } else if !this.is_text_input_focused(window, cx)
                            && is_select_all_shortcut(event)
                        {
                            if this.displayed_row_count() > 0 {
                                cx.stop_propagation();
                                if !event.is_held {
                                    this.select_all_logs(cx);
                                }
                            }
                        } else if !this.is_text_input_focused(window, cx)
                            && let Some(dir) = is_vim_search_shortcut(event)
                        {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.enter_vim_search(dir, window, cx);
                            }
                        }
                    }
                    SessionViewMode::Terminal => {
                        if is_terminal_search_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.open_and_focus_search(window, cx);
                            }
                        } else if is_terminal_marker_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.insert_quick_marker(None, window, cx);
                            }
                        }
                    }
                    SessionViewMode::Hex => {
                        if is_quick_marker_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.insert_quick_marker(None, window, cx);
                            }
                        } else if is_annotated_marker_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.toggle_marker_bar(window, cx);
                            }
                        } else if is_log_search_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.open_and_focus_search(window, cx);
                            }
                        } else if is_hex_offset_jump_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                this.open_and_focus_hex_offset(window, cx);
                            }
                        } else if !this.is_text_input_focused(window, cx) {
                            if is_copy_shortcut(event) && this.hex_selection.copy_range().is_some() {
                                cx.stop_propagation();
                                if !event.is_held {
                                    this.copy_hex_selection(HexCopyMode::HexBytes, cx);
                                }
                            } else if is_select_all_shortcut(event) {
                                let count = this.session.log_store().hex_row_count();
                                if count > 0 {
                                    cx.stop_propagation();
                                    if !event.is_held {
                                        this.auto_scroll = false;
                                        this.hex_selection.select_all(count);
                                        cx.notify();
                                    }
                                }
                            } else if let Some(dir) = is_vim_search_shortcut(event) {
                                cx.stop_propagation();
                                if !event.is_held {
                                    this.enter_vim_hex_search(dir, window, cx);
                                }
                            }
                        }
                    }
                }
            }))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _window, cx| {
                this.update_tx_resize(event.position.y, cx);
                this.update_log_h_drag(event.position.x, cx);
                this.update_log_drag_autoscroll(event.position.y, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                    this.end_tx_resize(cx);
                    this.end_log_h_drag(cx);
                    this.end_log_mouse_selection();
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _window, cx| {
                    this.end_tx_resize(cx);
                    this.end_log_h_drag(cx);
                    this.end_log_mouse_selection();
                }),
            )
            .child(render_session_toolbar(self, cx));

        if let Some(err_msg) = self.connection_error.clone() {
            root = root.child(render_error_banner(self, err_msg, cx));
        }

        if let Some(alert_msg) = self.trigger_alert_banner.clone() {
            root = root.child(render_trigger_alert_banner(self, alert_msg, cx));
        }

        if self.session.transfer().is_some() {
            root = root.child(render_transfer_bar(self, cx));
        }

        if self.raw_send_path.is_some() {
            root = root.child(render_raw_send_bar(self, cx));
        }

        if self.serial_params_open {
            root = root.child(render_serial_params_bar(self, cx));
        }

        if self.search_bar_open {
            root = root.child(render_search_bar(self, cx));
        }

        if self.marker_bar_open {
            root = root.child(render_marker_bar(self, cx));
        }

        let mut main_col = v_flex().flex_1().min_w_0().h_full().min_h_0();
        main_col = match self.view_mode {
            SessionViewMode::Log => main_col.child(self.render_log_viewport(cx)),
            SessionViewMode::Terminal => main_col.child(self.render_terminal_viewport(window, cx)),
            SessionViewMode::Hex => main_col.child(self.render_hex_viewport(cx)),
        };

        if self.tx_bar_open {
            main_col = main_col.child(render_tx_bar(self, cx));
        }

        let mut body_row = h_flex()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .child(main_col);
        if self.quick_commands_open {
            body_row = body_row.child(render_quick_commands_drawer(self, cx));
        }

        root = root.child(body_row).child(self.render_status_bar(cx));

        if let Some(menu) = self.baud_delete_menu.clone() {
            let t = i18n::t(cx);
            let rate = menu.baud.clone();
            let label = format!("{} {}", t.baud_delete_custom, menu.baud);
            let theme = cx.theme();
            let popover_bg = theme.popover;
            let popover_fg = theme.popover_foreground;
            let border_color = theme.border;
            let radius = theme.radius;
            let danger_color = theme.danger;
            let danger_hover_bg = theme.danger.opacity(0.12);
            root = root.child(
                deferred(
                    anchored()
                        .position(menu.position)
                        .snap_to_window_with_margin(px(8.))
                        .anchor(Anchor::TopLeft)
                        .child(
                            div()
                                .occlude()
                                .min_w(px(136.))
                                .p_1()
                                .bg(popover_bg)
                                .text_color(popover_fg)
                                .border_1()
                                .border_color(border_color)
                                .rounded(radius)
                                .shadow_md()
                                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                    if this.baud_delete_menu.take().is_some() {
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    h_flex()
                                        .w_full()
                                        .px_2()
                                        .py_1()
                                        .gap_1p5()
                                        .items_center()
                                        .rounded(px(4.))
                                        .cursor_pointer()
                                        .text_xs()
                                        .text_color(danger_color)
                                        .hover(move |s| s.bg(danger_hover_bg))
                                        .child(
                                            Icon::new(IconName::CircleX)
                                                .xsmall()
                                                .text_color(danger_color),
                                        )
                                        .child(label)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.delete_custom_baud_rate(
                                                    rate.as_ref(),
                                                    false,
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                ),
                        ),
                )
                .with_priority(100),
            );
        }

        root
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HexCopyMode {
    HexBytes,
    HexDump,
    Ascii,
}

fn is_toggle_tx_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.control
        && !mods.alt
        && !mods.shift
        && !mods.platform
        && (ks.key == "`" || ks.key_char.as_deref() == Some("`"))
}

fn is_toggle_quick_commands_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && mods.shift
        && !mods.alt
        && ks.key.eq_ignore_ascii_case("k")
}

fn is_zoom_in_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && (matches!(ks.key.as_str(), "=" | "+")
            || matches!(ks.key_char.as_deref(), Some("=" | "+")))
}

fn is_zoom_out_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && (matches!(ks.key.as_str(), "-" | "_")
            || matches!(ks.key_char.as_deref(), Some("-" | "_")))
}

fn is_zoom_reset_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && (ks.key == "0" || ks.key_char.as_deref() == Some("0"))
}

/// Approximate monospace display column count (counting wide/non-ASCII chars as 2 columns).
fn estimate_display_columns(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

fn is_log_search_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("f")
}

fn is_hex_offset_jump_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("g")
}

fn is_terminal_search_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.control && mods.shift && !mods.alt && !mods.platform && ks.key.eq_ignore_ascii_case("f")
}

fn is_quick_marker_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("m")
}

fn is_annotated_marker_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && mods.shift
        && ks.key.eq_ignore_ascii_case("m")
}

fn is_terminal_marker_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.control && mods.shift && !mods.alt && !mods.platform && ks.key.eq_ignore_ascii_case("m")
}

fn is_filter_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.alt && !mods.control && !mods.platform && !mods.shift && ks.key.eq_ignore_ascii_case("f")
}

fn is_copy_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && (ks.key.eq_ignore_ascii_case("c") || ks.key == "insert")
}

fn is_log_force_copy_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && mods.shift
        && !mods.alt
        && ks.key.eq_ignore_ascii_case("c")
}

fn is_select_all_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("a")
}

fn is_vim_search_shortcut(event: &KeyDownEvent) -> Option<SearchDirection> {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    if mods.control || mods.alt || mods.platform {
        return None;
    }
    let key = ks.key.as_str();
    let ch = ks.key_char.as_deref();
    if ch == Some("/") || (key == "/" && !mods.shift) {
        Some(SearchDirection::Forward)
    } else if ch == Some("?") || ch == Some("？") || key == "?" || (key == "/" && mods.shift) {
        Some(SearchDirection::Backward)
    } else {
        None
    }
}

fn floor_utf8_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn slice_log_text(s: &str, start: usize, end: usize) -> &str {
    let s_idx = floor_utf8_boundary(s, start);
    let e_idx = floor_utf8_boundary(s, end);
    if s_idx <= e_idx {
        &s[s_idx..e_idx]
    } else {
        ""
    }
}

/// Select the word / hex token / whitespace run surrounding `byte_idx` on double-click.
fn word_range_at(text: &str, byte_idx: usize) -> std::ops::Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CharClass {
        Word,
        Space,
        Punct,
    }
    let classify = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            CharClass::Word
        } else if c.is_whitespace() {
            CharClass::Space
        } else {
            CharClass::Punct
        }
    };

    let mut idx = floor_utf8_boundary(text, byte_idx);
    if idx == text.len() {
        idx = text
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
    }
    let target_char = text[idx..].chars().next().unwrap_or(' ');
    let target_class = classify(target_char);

    let mut start = idx;
    for (i, c) in text[..idx].char_indices().rev() {
        if classify(c) == target_class {
            start = i;
        } else {
            break;
        }
    }
    let mut end = idx + target_char.len_utf8();
    for (rel, c) in text[end..].char_indices() {
        if classify(c) == target_class {
            end = idx + target_char.len_utf8() + rel + c.len_utf8();
        } else {
            break;
        }
    }
    start..end
}

fn format_tab_label_with_note(
    note: Option<&str>,
    port: Option<&PortDescriptor>,
    fallback: &SharedString,
) -> SharedString {
    if let Some(note) = note.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(port) = port {
            let short_port = port
                .port_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(port.port_name.as_ref());
            if note
                .to_ascii_lowercase()
                .contains(&short_port.to_ascii_lowercase())
            {
                return SharedString::from(note.to_owned());
            }
            return SharedString::from(format!("{note} ({short_port})"));
        }
        return SharedString::from(note.to_owned());
    }

    port.map(|p| p.tab_label.clone())
        .unwrap_or_else(|| fallback.clone())
}

fn is_builtin_baud_rate(rate: &str) -> bool {
    BAUD_RATES.contains(&rate)
}

fn build_baud_select_items(
    rates: &[SharedString],
    pending_delete: Option<&str>,
    panel: Option<WeakEntity<SessionPanel>>,
) -> Vec<BaudSelectItem> {
    let mut items: Vec<BaudSelectItem> = rates
        .iter()
        .cloned()
        .map(|rate| {
            let is_custom = !is_builtin_baud_rate(rate.as_ref());
            let is_pending = is_custom && pending_delete == Some(rate.as_ref());
            BaudSelectItem::rate(rate, is_custom, is_pending, panel.clone())
        })
        .collect();
    items.push(BaudSelectItem::add_custom());
    items
}

fn parse_custom_baud_rate(input: &str) -> Option<u32> {
    let cleaned = input.trim().replace(['_', ','], "");
    let baud = cleaned.parse::<u32>().ok()?;
    (MIN_CUSTOM_BAUD..=MAX_CUSTOM_BAUD).contains(&baud).then_some(baud)
}

fn parse_repeat_interval_ms(input: &str) -> Option<u64> {
    let cleaned = input.trim().replace(['_', ','], "");
    let ms = cleaned.parse::<u64>().ok()?;
    (MIN_TX_REPEAT_MS..=MAX_TX_REPEAT_MS)
        .contains(&ms)
        .then_some(ms)
}

fn parse_step_delay_ms(input: &str) -> Option<u32> {
    parse_bounded_ms(input, MAX_STEP_DELAY_MS)
}

fn parse_bounded_ms(input: &str, max_ms: u32) -> Option<u32> {
    let cleaned = input.trim().replace(['_', ','], "");
    if cleaned.is_empty() {
        return Some(0);
    }
    let ms = cleaned.parse::<u32>().ok()?;
    (ms <= max_ms).then_some(ms)
}

fn option_row(options: &[&str], target: &str) -> Option<usize> {
    options
        .iter()
        .position(|opt| opt.eq_ignore_ascii_case(target))
}

fn static_options(values: &[&'static str]) -> Vec<SharedString> {
    values.iter().copied().map(SharedString::new_static).collect()
}

/// Resolve a relative path to a clean absolute path without Windows `\\?\` verbatim prefixes
/// (which `explorer.exe /select,` does not accept).
fn resolve_clean_abs_path(path: &std::path::Path) -> std::path::PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    }
}

fn reveal_in_file_explorer(file: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg("/select,")
            .arg(file)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(file)
            .spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = file.parent().unwrap_or(file);
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

fn launch_file_explorer(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

pub(crate) fn format_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            result.push(',');
        }
        result.push(ch);
    }
    result.chars().rev().collect()
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Keystroke, Modifiers};

    fn key_event(
        key: &str,
        key_char: Option<&str>,
        modifiers: Modifiers,
        is_held: bool,
    ) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held,
            prefer_character_input: false,
        }
    }

    #[test]
    fn matches_ctrl_backtick_toggle_tx_shortcut() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert!(is_toggle_tx_shortcut(&key_event("`", None, ctrl, false)));
        assert!(is_toggle_tx_shortcut(&key_event(
            "`",
            Some("`"),
            ctrl,
            false
        )));
        assert!(is_toggle_tx_shortcut(&key_event(
            "grave",
            Some("`"),
            ctrl,
            false
        )));

        // Plain backtick or extra modifiers must not trigger the shortcut.
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            Some("`"),
            Modifiers::default(),
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            None,
            Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            None,
            Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            None,
            Modifiers {
                platform: true,
                ..Default::default()
            },
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event("f", None, ctrl, false)));
    }

    #[test]
    fn distinguishes_log_and_terminal_search_shortcuts() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        // Log mode: Ctrl+F, /, ? trigger search; Ctrl+Shift+F is for Terminal mode.
        assert!(is_log_search_shortcut(&key_event("f", None, ctrl, false)));
        assert!(!is_log_search_shortcut(&key_event(
            "f", None, ctrl_shift, false
        )));
        assert_eq!(
            is_vim_search_shortcut(&key_event("/", Some("/"), Modifiers::default(), false)),
            Some(SearchDirection::Forward)
        );
        assert_eq!(
            is_vim_search_shortcut(&key_event("?", Some("?"), Modifiers::default(), false)),
            Some(SearchDirection::Backward)
        );
        assert_eq!(
            is_vim_search_shortcut(&key_event("/", None, shift, false)),
            Some(SearchDirection::Backward)
        );
        assert_eq!(is_vim_search_shortcut(&key_event("/", None, ctrl, false)), None);

        // Terminal mode: ONLY Ctrl+Shift+F triggers search; Ctrl+F, /, ?, Alt+F must NOT.
        assert!(is_terminal_search_shortcut(&key_event(
            "f", None, ctrl_shift, false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "f", None, ctrl, false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "f", None, alt, false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "/",
            Some("/"),
            Modifiers::default(),
            false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "?",
            Some("?"),
            Modifiers::default(),
            false
        )));

        // Ctrl+M inserts a quick marker in Log/Hex modes, NEVER in Terminal mode (where Ctrl+M is CR).
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert!(is_quick_marker_shortcut(&key_event("m", None, ctrl, false)));
        assert!(!is_terminal_marker_shortcut(&key_event(
            "m", None, ctrl, false
        )));
        assert!(is_annotated_marker_shortcut(&key_event(
            "m", None, ctrl_shift, false
        )));
        assert!(is_terminal_marker_shortcut(&key_event(
            "m", None, ctrl_shift, false
        )));
    }

    #[test]
    fn log_selection_supports_mouse_right_click_and_vim_visual_search() {
        let mut sel = LogSelection::default();

        // Mouse gutter line drag down and back up.
        sel.start_mouse_line(10, false);
        assert_eq!(sel.range(), Some(10..=10));
        assert!(sel.extend_mouse_line(15));
        assert_eq!(sel.range(), Some(10..=15));
        assert_eq!(sel.selected_count(), 6);
        assert!(sel.contains(12));

        // Right-clicking inside existing selection preserves multi-line selection.
        sel.select_for_right_click(12);
        assert_eq!(sel.range(), Some(10..=15));

        // Right-clicking outside replaces selection with clicked row.
        sel.select_for_right_click(20);
        assert_eq!(sel.range(), Some(20..=20));

        // Shift+Click extends from existing anchor.
        sel.start_mouse_line(17, true);
        assert_eq!(sel.range(), Some(17..=20));

        // Intra-line character selection & right-click preservation.
        sel.start_mouse_char(8, 12, false);
        assert_eq!(sel.char_span(), None); // single click without drag is cursor only
        assert!(sel.extend_mouse_char(8, 20));
        assert_eq!(
            sel.row_text_selection(8, "MeDeviceInit [HECI2] H: 00000000"),
            Some(12..20)
        );
        sel.select_for_right_click(8);
        assert_eq!(
            sel.row_text_selection(8, "MeDeviceInit [HECI2] H: 00000000"),
            Some(12..20)
        );

        // Multi-line character selection (drag backwards from row 9 col 4 to row 7 col 6).
        sel.start_mouse_char(9, 4, false);
        assert!(sel.extend_mouse_char(7, 6));
        assert_eq!(sel.row_text_selection(7, "0123456789"), Some(6..10));
        assert_eq!(sel.row_text_selection(8, "middle line"), Some(0..11));
        assert_eq!(sel.row_text_selection(9, "0123456789"), Some(0..4));

        // Double-click word selection.
        let sample = "MeDeviceInit [HECI2] L: 0xFE600000";
        let w = word_range_at(sample, 27);
        assert_eq!(&sample[w.clone()], "0xFE600000");
        sel.select_char_range(3, w);
        assert_eq!(sel.row_text_selection(3, sample), Some(24..34));

        // Vim Visual mode (`v`) + Vim search jump (`/` -> match at 42) extends selection.
        sel.exit_visual();
        sel.move_cursor(25);
        assert_eq!(sel.range(), None);
        assert_eq!(sel.copy_range(), Some(25..=25));

        sel.toggle_visual(0);
        assert!(sel.visual_mode);
        assert_eq!(sel.range(), Some(25..=25));

        sel.move_cursor(42);
        assert_eq!(sel.range(), Some(25..=42));
        assert_eq!(sel.selected_count(), 18);

        // `o` swaps anchor and cursor in Visual mode.
        sel.swap_visual_ends();
        assert_eq!(sel.anchor, Some(42));
        assert_eq!(sel.cursor, Some(25));
        assert_eq!(sel.range(), Some(25..=42));

        // Exiting Visual mode keeps cursor at 25 and clears range selection.
        sel.exit_visual();
        assert!(!sel.visual_mode);
        assert_eq!(sel.range(), None);
        assert_eq!(sel.copy_range(), Some(25..=25));

        // Select All covers 0..=99.
        sel.select_all(100);
        assert_eq!(sel.range(), Some(0..=99));
        assert_eq!(sel.selected_count(), 100);
    }

    #[test]
    fn matches_copy_and_select_all_shortcuts() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert!(is_copy_shortcut(&key_event("c", None, ctrl, false)));
        assert!(is_copy_shortcut(&key_event("insert", None, ctrl, false)));
        assert!(!is_copy_shortcut(&key_event("c", None, ctrl_shift, false)));
        assert!(is_log_force_copy_shortcut(&key_event(
            "c", None, ctrl_shift, false
        )));
        assert!(is_select_all_shortcut(&key_event("a", None, ctrl, false)));
        assert!(!is_select_all_shortcut(&key_event(
            "a", None, ctrl_shift, false
        )));
    }

    #[test]
    fn parses_valid_and_rejects_invalid_custom_baud_rates() {
        assert_eq!(parse_custom_baud_rate("74880"), Some(74_880));
        assert_eq!(parse_custom_baud_rate(" 3,000,000 "), Some(3_000_000));
        assert_eq!(parse_custom_baud_rate("1_500_000"), Some(1_500_000));
        assert_eq!(parse_custom_baud_rate("110"), Some(110));
        assert_eq!(parse_custom_baud_rate("20000000"), Some(20_000_000));

        assert_eq!(parse_custom_baud_rate(""), None);
        assert_eq!(parse_custom_baud_rate("0"), None);
        assert_eq!(parse_custom_baud_rate("50"), None);
        assert_eq!(parse_custom_baud_rate("25000000"), None);
        assert_eq!(parse_custom_baud_rate("abc"), None);
        assert_eq!(parse_custom_baud_rate("-115200"), None);
    }

    #[test]
    fn builds_baud_select_items_with_add_custom_at_bottom() {
        let mut rates = static_options(BAUD_RATES);
        rates.push(SharedString::new_static("74880"));
        let items = build_baud_select_items(&rates, Some("74880"), None);
        assert_eq!(items.len(), BAUD_RATES.len() + 2);
        assert_eq!(
            items.first().map(|item| item.value()),
            Some(&BaudSelectValue::Rate(SharedString::new_static("115200")))
        );
        assert!(matches!(
            items.first(),
            Some(BaudSelectItem::Rate {
                is_custom: false,
                pending_delete: false,
                ..
            })
        ));
        assert_eq!(
            items.get(BAUD_RATES.len()).map(|item| item.value()),
            Some(&BaudSelectValue::Rate(SharedString::new_static("74880")))
        );
        assert!(matches!(
            items.get(BAUD_RATES.len()),
            Some(BaudSelectItem::Rate {
                is_custom: true,
                pending_delete: true,
                ..
            })
        ));
        assert_eq!(
            items.last().map(|item| item.value()),
            Some(&BaudSelectValue::AddCustom)
        );
    }

    #[test]
    fn formats_tab_label_with_and_without_note() {
        let fallback = SharedString::new_static("Serial");
        let port = PortDescriptor::from_physical(
            "COM3".into(),
            Some("USB-Enhanced-SERIAL-C CH344 (COM3)".into()),
        );

        assert_eq!(
            format_tab_label_with_note(None, Some(&port), &fallback).as_ref(),
            "SERIAL-C CH344 (COM3)"
        );
        assert_eq!(
            format_tab_label_with_note(Some("BIOS"), Some(&port), &fallback).as_ref(),
            "BIOS (COM3)"
        );
        // Avoid duplicating `(COM3)` if the user's note already includes the port name.
        assert_eq!(
            format_tab_label_with_note(Some("COM3 BIOS"), Some(&port), &fallback).as_ref(),
            "COM3 BIOS"
        );
        assert_eq!(
            format_tab_label_with_note(Some("BMC"), None, &fallback).as_ref(),
            "BMC"
        );
        assert_eq!(
            format_tab_label_with_note(Some("   "), Some(&port), &fallback).as_ref(),
            "SERIAL-C CH344 (COM3)"
        );
    }

    #[test]
    fn parses_tx_repeat_intervals_and_sequence_step_delays() {
        assert_eq!(parse_repeat_interval_ms("50"), Some(50));
        assert_eq!(parse_repeat_interval_ms(" 1,000 "), Some(1_000));
        assert_eq!(parse_repeat_interval_ms("3_600_000"), Some(3_600_000));
        assert_eq!(parse_repeat_interval_ms("49"), None);
        assert_eq!(parse_repeat_interval_ms("0"), None);
        assert_eq!(parse_repeat_interval_ms("3600001"), None);
        assert_eq!(parse_repeat_interval_ms(""), None);
        assert_eq!(parse_repeat_interval_ms("abc"), None);

        assert_eq!(parse_step_delay_ms(""), Some(0));
        assert_eq!(parse_step_delay_ms("0"), Some(0));
        assert_eq!(parse_step_delay_ms(" 500 "), Some(500));
        assert_eq!(parse_step_delay_ms("60,000"), Some(60_000));
        assert_eq!(parse_step_delay_ms("60001"), None);
        assert_eq!(parse_step_delay_ms("-10"), None);
        assert_eq!(parse_step_delay_ms("fast"), None);
    }

    #[test]
    fn matches_zoom_shortcuts_and_estimates_display_columns() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let alt_ctrl = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };

        assert!(is_zoom_in_shortcut(&key_event("=", Some("="), ctrl, false)));
        assert!(is_zoom_in_shortcut(&key_event("+", Some("+"), ctrl_shift, false)));
        assert!(!is_zoom_in_shortcut(&key_event("=", Some("="), alt_ctrl, false)));

        assert!(is_zoom_out_shortcut(&key_event("-", Some("-"), ctrl, false)));
        assert!(is_zoom_reset_shortcut(&key_event("0", Some("0"), ctrl, false)));
        assert!(!is_zoom_reset_shortcut(&key_event("0", Some("0"), ctrl_shift, false)));

        assert_eq!(estimate_display_columns("hello"), 5);
        assert_eq!(estimate_display_columns("串口log"), 7);
    }

    #[test]
    fn matches_hex_offset_jump_shortcut() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert!(is_hex_offset_jump_shortcut(&key_event("g", Some("g"), ctrl, false)));
        assert!(is_hex_offset_jump_shortcut(&key_event("G", Some("G"), cmd, false)));
        assert!(!is_hex_offset_jump_shortcut(&key_event("g", Some("g"), ctrl_shift, false)));
    }
}
