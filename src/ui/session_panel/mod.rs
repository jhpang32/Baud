mod automation;
mod helpers;
mod search_markers;
mod selection;
mod selectors;
mod tx_transfer;
mod viewports;

pub(crate) use automation::{ActiveSequenceRun, QuickCommandsTab};
pub(crate) use helpers::{
    format_bytes, format_thousands, launch_file_explorer, resolve_clean_abs_path,
    reveal_in_file_explorer,
};
pub use selectors::{BaudSelectItem, BaudSelectValue, PortSelectItem};

use helpers::{
    build_baud_select_items, format_tab_label_with_note, is_annotated_marker_shortcut,
    is_builtin_baud_rate, is_copy_shortcut, is_exclude_filter_shortcut, is_filter_shortcut,
    is_hex_offset_jump_shortcut,
    is_log_force_copy_shortcut, is_log_search_shortcut, is_quick_marker_shortcut,
    is_select_all_shortcut, is_terminal_marker_shortcut, is_terminal_search_shortcut,
    is_toggle_quick_commands_shortcut, is_toggle_tx_shortcut, is_vim_search_shortcut,
    is_zoom_in_shortcut, is_zoom_out_shortcut, is_zoom_reset_shortcut, option_row,
    parse_custom_baud_rate, static_options,
};
use selection::{HexCopyMode, LogSelection};
use selectors::BaudDeleteMenu;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, IndexPath, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    dock::{BasePanel, Panel, PanelEvent, TabGroup},
    h_flex,
    input::{InputEvent, InputState, TextareaState},
    select::{SelectEvent, SelectState},
    v_flex,
};
use gpui_kit::{
    Anchor, App, AppContext as _, Bounds, Context, DismissEvent, Entity, EventEmitter,
    FocusHandle, Focusable, Global, InteractiveElement as _, IntoElement, KeyDownEvent,
    MouseButton, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    ScrollStrategy,
    SharedString, StatefulInteractiveElement as _, Styled as _, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, anchored, deferred, div, px,
};

use crate::core::config::{
    AppConfig, AutoTrigger, CommandSequence, MAX_FONT_SIZE, MAX_LOG_ROTATE_MB,
    MAX_PERSISTED_TX_HISTORY, MIN_FONT_SIZE, PortProfile, QuickCommand, SavedLineEnding,
    SavedTabState, SavedViewMode, SequenceStep, TriggerAction,
};
use crate::core::highlight::{
    HighlightProfile, ensure_highlights_dir_with_example, load_highlight_profiles,
};
use crate::core::log_store::TimestampMode;
use crate::core::search::{HexSearchMode, HexSearchState, SearchState};
use crate::core::serial::{
    DisconnectKind, HexChecksum, LineEnding, ModemControlLines, PortDescriptor, SerialFraming,
};
use crate::core::session::{Session, SessionStatus, default_log_dir};
use crate::core::transfer::RawLineEnding;
use crate::ui::broadcast;
use crate::ui::config_store;
use crate::ui::fonts;
use crate::ui::i18n::{self, Language};
use crate::ui::port_catalog::{self, PortCatalog, PortLease};
use crate::ui::quick_commands::render_quick_commands_drawer;
use crate::ui::terminal_view::{compute_terminal_grid_size, term_row_height};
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

/// Shared cached highlight profiles loaded off the UI thread so opening new tabs or splits
/// never repeats synchronous TOML directory scans on the GPUI main thread.
struct GlobalHighlightCatalog {
    profiles: Vec<Arc<HighlightProfile>>,
}

impl Global for GlobalHighlightCatalog {}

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

static NEXT_PANEL_UID: AtomicUsize = AtomicUsize::new(1);

/// Active display mode for a session panel (Log, Interactive VT100 Terminal, or HEX Receive).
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
    term_ime_marked_text: String,
    term_ime_selected_range: Option<std::ops::Range<usize>>,
    term_ime_last_cursor_bounds: Option<Bounds<Pixels>>,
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
    pub(crate) qc_editor_checksum: HexChecksum,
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
    pub(crate) tx_hex_checksum: HexChecksum,
    pub(crate) tx_line_ending: LineEnding,
    pub(crate) tx_repeat_input: Entity<InputState>,
    pub(crate) tx_repeat_running: bool,
    pub(crate) tx_repeat_count: u64,
    pub(crate) tx_history: Vec<String>,
    tx_history_cursor: Option<usize>,
    pub(crate) auto_scroll: bool,
    pub(crate) toolbar_width: f32,
    pub(crate) font_size: u8,
    pub(crate) log_rotate_mb: u32,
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
        Self::new_inner(preset, None, None, has_split_panes, window, cx)
    }

    pub fn new_with_state(
        preset: SessionPreset,
        restored: Option<&SavedTabState>,
        has_split_panes: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(preset, restored, None, has_split_panes, window, cx)
    }

    /// Create an offline read-only log viewer tab backed by an already-indexed [`LogStore`].
    pub fn new_readonly_log(
        path: std::path::PathBuf,
        store: crate::core::log_store::LogStore,
        has_split_panes: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(
            SessionPreset::DEFAULT,
            None,
            Some((path, store)),
            has_split_panes,
            window,
            cx,
        )
    }

    fn new_inner(
        preset: SessionPreset,
        restored: Option<&SavedTabState>,
        readonly_log: Option<(std::path::PathBuf, crate::core::log_store::LogStore)>,
        has_split_panes: Arc<AtomicBool>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_readonly_viewer = readonly_log.is_some();
        let panel_uid = NEXT_PANEL_UID.fetch_add(1, Ordering::Relaxed);
        let focus_handle = cx.focus_handle();
        let term_focus_handle = cx.focus_handle();

        let preferred_port = if is_readonly_viewer {
            None
        } else {
            restored.and_then(|s| s.port_name.as_deref())
        };
        let catalog = port_catalog::global(cx);
        let (initial_rev, ports, initial_row) = {
            let cat = catalog.read(cx);
            if is_readonly_viewer {
                (cat.revision(), Vec::new(), None)
            } else {
                let ports: Vec<PortSelectItem> =
                    cat.ports().iter().cloned().map(PortSelectItem).collect();
                let preferred_row = preferred_port.and_then(|wanted| {
                    let wanted_key = AppConfig::normalize_port_key(wanted);
                    ports
                        .iter()
                        .position(|p| AppConfig::normalize_port_key(&p.0.port_name) == wanted_key)
                });
                // Auto-select the saved port if still connected, otherwise the first unoccupied port.
                let initial_row = preferred_row
                    .or_else(|| {
                        ports
                            .iter()
                            .position(|p| cat.owner_of(&p.0.port_name).is_none())
                    })
                    .or_else(|| (!ports.is_empty()).then_some(0));
                (cat.revision(), ports, initial_row)
            }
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
        let initial_tx_hex_checksum = initial_profile
            .as_ref()
            .map(|p| p.tx_hex_checksum)
            .unwrap_or(HexChecksum::None);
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

        if !is_readonly_viewer {
            broadcast::register_panel(panel_uid, cx.weak_entity(), cx);
        }

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.on_release(|this: &mut SessionPanel, cx| {
            broadcast::unregister_panel(this.panel_uid, cx);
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
        if !is_readonly_viewer {
            subscriptions.push(cx.observe_in(
                &catalog,
                window,
                |this, catalog, window, cx| {
                    this.on_port_catalog_updated(catalog, window, cx);
                },
            ));
        }
        if let Some(config_signal) = config_store::signal(cx) {
            subscriptions.push(cx.observe(&config_signal, |this, _, cx| {
                this.on_config_store_changed(cx);
            }));
        }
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
                if matches!(event, InputEvent::Change) {
                    let mut should_notify = false;
                    if !this.is_tx_multiline() && state.read(cx).value().contains('\n') {
                        // Auto-expand when user pastes or enters multi-line content in compact mode.
                        this.tx_height = TX_EXPANDED_HEIGHT;
                        should_notify = true;
                    }
                    if this.tx_hex_mode && this.tx_hex_checksum.is_enabled() {
                        // Refresh live HEX checksum preview badge on every keystroke.
                        should_notify = true;
                    }
                    if should_notify {
                        cx.notify();
                    }
                }
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &tx_repeat_input,
            window,
            |this, _state, event: &InputEvent, window, cx| {
                let local_connected = matches!(this.session.status(), SessionStatus::Connected);
                let local_transferring = this.session.is_transferring();
                let can_tx = (local_connected && !local_transferring)
                    || (broadcast::is_active(cx)
                        && broadcast::ready_target_count_for(
                            this.panel_uid,
                            local_connected,
                            local_transferring,
                            cx,
                        ) > 0);
                if matches!(event, InputEvent::PressEnter { .. })
                    && can_tx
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

        let (mut session, initial_status_msg) = if let Some((path, store)) = readonly_log {
            let lines = store.len();
            let bytes = store.total_bytes();
            let msg = match current_lang {
                Language::Zh => SharedString::from(format!(
                    "只读日志 · {} · {} 行 · {}",
                    path.display(),
                    format_thousands(lines),
                    format_bytes(bytes)
                )),
                Language::En => SharedString::from(format!(
                    "Read-only log · {} · {} lines · {}",
                    path.display(),
                    format_thousands(lines),
                    format_bytes(bytes)
                )),
            };
            (Session::from_readonly_log(path, store), msg)
        } else {
            (Session::new(), SharedString::new_static(t.status_ready))
        };
        let initial_custom_log_dir = saved_cfg
            .log_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from);
        session.set_log_dir(initial_custom_log_dir);
        let initial_log_rotate_mb = saved_cfg.log_rotate_mb.min(MAX_LOG_ROTATE_MB);
        session.set_log_rotate_mb(initial_log_rotate_mb);
        let initial_timestamp_mode = initial_profile
            .as_ref()
            .map(PortProfile::effective_timestamp_mode)
            .unwrap_or(TimestampMode::Absolute);
        if !is_readonly_viewer && let Some(profile) = &initial_profile {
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
        if !is_readonly_viewer {
            session.set_triggers(saved_cfg.auto_triggers.clone());
        }
        let (initial_highlights, needs_bg_highlight_load) =
            if let Some(global) = cx.try_global::<GlobalHighlightCatalog>() {
                (global.profiles.clone(), false)
            } else {
                let defaults = vec![
                    Arc::new(HighlightProfile::builtin_default()),
                    Arc::new(HighlightProfile::off()),
                ];
                cx.set_global(GlobalHighlightCatalog {
                    profiles: defaults.clone(),
                });
                (defaults, true)
            };
        let preferred_highlight = initial_profile
            .as_ref()
            .and_then(|p| p.highlight_profile.as_deref())
            .unwrap_or(saved_cfg.default_highlight.as_str())
            .to_owned();
        let active_highlight_id = initial_highlights
            .iter()
            .find(|p| p.id.as_ref() == preferred_highlight.as_str())
            .map(|p| p.id.clone())
            .unwrap_or_else(|| SharedString::new_static(HighlightProfile::DEFAULT_ID));
        if needs_bg_highlight_load {
            let preferred_for_bg = preferred_highlight.clone();
            cx.spawn(async move |this, cx| {
                let loaded = cx
                    .background_executor()
                    .spawn(async move { load_highlight_profiles() })
                    .await;
                let _ = this.update(cx, |panel, cx| {
                    cx.set_global(GlobalHighlightCatalog {
                        profiles: loaded.profiles.clone(),
                    });
                    panel.highlight_profiles = loaded.profiles;
                    if let Some(matched) = panel
                        .highlight_profiles
                        .iter()
                        .find(|p| p.id.as_ref() == preferred_for_bg.as_str())
                    {
                        panel.active_highlight_id = matched.id.clone();
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        let scroll_handle = UniformListScrollHandle::new();
        let term_scroll_handle = UniformListScrollHandle::new();
        let hex_scroll_handle = UniformListScrollHandle::new();

        // Focus this panel's active viewport on creation so `/`, `?`, PgUp/PgDn work immediately.
        cx.defer_in(window, |this, window, cx| {
            this.focus_active_viewport(window, cx);
        });

        let initial_view_mode = if is_readonly_viewer {
            SessionViewMode::Log
        } else {
            restored
                .map(|s| match s.view_mode {
                    SavedViewMode::Log => SessionViewMode::Log,
                    SavedViewMode::Terminal => SessionViewMode::Terminal,
                    SavedViewMode::Hex => SessionViewMode::Hex,
                })
                .unwrap_or(preset.default_mode)
        };
        let initial_tx_bar_open = !is_readonly_viewer && restored.is_some_and(|s| s.tx_bar_open);
        let initial_qc_open = !is_readonly_viewer && restored.is_some_and(|s| s.quick_commands_open);
        let initial_auto_scroll = !is_readonly_viewer;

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
            view_mode: initial_view_mode,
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
            highlight_profiles: initial_highlights,
            active_highlight_id,
            search: SearchState::default(),
            hex_search: HexSearchState::default(),
            log_selection: LogSelection::default(),
            term_selection: LogSelection::default(),
            hex_selection: LogSelection::default(),
            term_size_dirty: false,
            term_ime_marked_text: String::new(),
            term_ime_selected_range: None,
            term_ime_last_cursor_bounds: None,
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
            tx_bar_open: initial_tx_bar_open,
            quick_commands_open: initial_qc_open,
            qc_active_tab: QuickCommandsTab::Commands,
            quick_commands: saved_cfg.quick_commands,
            qc_editor_open: false,
            qc_editing_id: None,
            qc_name_input,
            qc_payload_input,
            qc_editor_hex: false,
            qc_editor_checksum: HexChecksum::None,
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
            tx_hex_checksum: initial_tx_hex_checksum,
            tx_line_ending: initial_tx_line_ending,
            tx_repeat_input,
            tx_repeat_running: false,
            tx_repeat_count: 0,
            tx_history: saved_cfg.tx_history,
            tx_history_cursor: None,
            auto_scroll: initial_auto_scroll,
            toolbar_width: 0.0,
            font_size: saved_cfg.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE),
            log_rotate_mb: initial_log_rotate_mb,
            timestamp_mode: initial_timestamp_mode,
            log_h_scroll_px: 0.0,
            log_max_line_chars: 0,
            log_h_drag: None,
            last_auto_scroll_top: px(0.),
            synced_port_rev: initial_rev,
            synced_config_rev: initial_config_rev,
            synced_lang: current_lang,
            status_message: initial_status_msg,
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

    /// Snapshot this tab's restorable UI state (selected port, view mode, drawer flags) for
    /// workspace layout persistence. Sessions never auto-reconnect on restore.
    pub fn export_tab_state(&self, cx: &App) -> SavedTabState {
        let view_mode = match self.view_mode {
            SessionViewMode::Log => SavedViewMode::Log,
            SessionViewMode::Terminal => SavedViewMode::Terminal,
            SessionViewMode::Hex => SavedViewMode::Hex,
        };
        SavedTabState {
            port_name: self
                .selected_port_descriptor(cx)
                .map(|p| p.port_name.to_string()),
            view_mode,
            tx_bar_open: self.tx_bar_open,
            quick_commands_open: self.quick_commands_open,
        }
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

    pub(crate) fn sync_log_settings_from_store(&mut self, cx: &mut Context<Self>) {
        let saved_cfg = config_store::read(cx);
        self.apply_log_settings_from_config(&saved_cfg);
    }

    fn apply_log_settings_from_config(&mut self, saved_cfg: &crate::core::config::AppConfig) {
        let desired_custom_dir = saved_cfg
            .log_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(std::path::PathBuf::from);
        let effective_target = desired_custom_dir
            .clone()
            .unwrap_or_else(default_log_dir);
        if self.session.log_dir() != effective_target.as_path() {
            self.session.set_log_dir(desired_custom_dir);
        }
        let synced_rotate_mb = saved_cfg.log_rotate_mb.min(MAX_LOG_ROTATE_MB);
        if self.log_rotate_mb != synced_rotate_mb {
            self.log_rotate_mb = synced_rotate_mb;
            self.session.set_log_rotate_mb(synced_rotate_mb);
        }
    }

    fn on_config_store_changed(&mut self, cx: &mut Context<Self>) {
        if config_store::revision(cx) == self.synced_config_rev {
            return;
        }
        let saved_cfg = config_store::read(cx);
        self.apply_non_window_shared_config(&saved_cfg, cx);
        cx.notify();
    }

    fn apply_non_window_shared_config(
        &mut self,
        saved_cfg: &AppConfig,
        cx: &mut Context<Self>,
    ) {
        let synced_font = saved_cfg.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if self.font_size != synced_font {
            self.font_size = synced_font;
            self.clamp_log_h_scroll();
        }
        self.apply_log_settings_from_config(saved_cfg);
        if self.tx_history != saved_cfg.tx_history {
            self.tx_history = saved_cfg.tx_history.clone();
            self.tx_history_cursor = None;
        }
        if self.quick_commands != saved_cfg.quick_commands {
            self.quick_commands = saved_cfg.quick_commands.clone();
            if let Some(edit_id) = &self.qc_editing_id
                && !self.quick_commands.iter().any(|c| &c.id == edit_id)
            {
                self.qc_editor_open = false;
                self.qc_editing_id = None;
                self.qc_editor_error = None;
            }
        }
        if self.command_sequences != saved_cfg.command_sequences {
            let prev_running_seq = self.active_sequence.as_ref().and_then(|run| {
                self.command_sequences
                    .iter()
                    .find(|s| s.id == run.sequence_id)
                    .cloned()
            });
            self.command_sequences = saved_cfg.command_sequences.clone();
            if let Some(edit_id) = &self.seq_editing_id
                && !self.command_sequences.iter().any(|s| &s.id == edit_id)
            {
                self.seq_editor_open = false;
                self.seq_editing_id = None;
                self.seq_editor_error = None;
            }
            if let Some(run) = &self.active_sequence {
                let updated_seq = self
                    .command_sequences
                    .iter()
                    .find(|s| s.id == run.sequence_id);
                let deleted_or_modified = match (prev_running_seq.as_ref(), updated_seq) {
                    (_, None) => true,
                    (Some(prev), Some(next)) => prev != next,
                    (None, Some(_)) => false,
                };
                if deleted_or_modified {
                    self.stop_command_sequence(false, cx);
                }
            }
        }
        if self.auto_triggers != saved_cfg.auto_triggers {
            let mut rearm_ids: Vec<String> = Vec::new();
            for next in &saved_cfg.auto_triggers {
                let prev = self.auto_triggers.iter().find(|p| p.id == next.id);
                let reenabled = next.enabled && prev.is_some_and(|p| !p.enabled);
                let turned_non_oneshot = !next.one_shot && prev.is_some_and(|p| p.one_shot);
                if reenabled || turned_non_oneshot {
                    self.trigger_disarmed_oneshots.remove(&next.id);
                    rearm_ids.push(next.id.clone());
                }
            }
            self.auto_triggers = saved_cfg.auto_triggers.clone();
            if let Some(edit_id) = &self.trg_editing_id
                && !self.auto_triggers.iter().any(|t| &t.id == edit_id)
            {
                self.trg_editor_open = false;
                self.trg_editing_id = None;
                self.trg_editor_error = None;
            }
            self.trigger_disarmed_oneshots
                .retain(|id| self.auto_triggers.iter().any(|t| &t.id == id && t.one_shot));
            self.trigger_hit_counts
                .retain(|id, _| self.auto_triggers.iter().any(|t| &t.id == id));
            if !self.is_read_only_viewer() {
                self.sync_triggers_to_session_rearm(false, rearm_ids);
            }
        }
    }

    fn sync_shared_config_from_store(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved_cfg = config_store::read(cx);
        self.apply_non_window_shared_config(&saved_cfg, cx);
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

    pub(crate) fn is_read_only_viewer(&self) -> bool {
        self.session.is_read_only_viewer()
    }

    pub(crate) fn read_only_file_path(&self) -> Option<&Path> {
        self.session.read_only_file_path()
    }

    /// Re-index an offline read-only `.log` file off the UI thread (e.g. if appended externally).
    pub(crate) fn reload_readonly_log(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.session.read_only_file_path().map(Path::to_path_buf) else {
            return;
        };
        let lang = i18n::lang(cx);
        self.status_message = match lang {
            Language::Zh => SharedString::new_static("正在重新索引日志文件…"),
            Language::En => SharedString::new_static("Reloading log file…"),
        };
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        let path_bg = path.clone();
        std::thread::Builder::new()
            .name("baud-log-reload".to_owned())
            .spawn(move || {
                let _ = tx.send_blocking(crate::core::log_store::LogStore::open_readonly(&path_bg));
            })
            .ok();

        cx.spawn_in(window, async move |this, cx| {
            let Ok(result) = rx.recv().await else {
                return;
            };
            let _ = this.update_in(cx, |panel, window, cx| {
                match result {
                    Ok(store) => {
                        let lines = store.len();
                        let bytes = store.total_bytes();
                        panel.session.replace_readonly_log(store);
                        panel.log_selection.clear();
                        panel.hex_selection.clear();
                        panel.connection_error = None;
                        panel.status_message = match i18n::lang(cx) {
                            Language::Zh => SharedString::from(format!(
                                "已重新加载 · {} 行 · {}",
                                format_thousands(lines),
                                format_bytes(bytes)
                            )),
                            Language::En => SharedString::from(format!(
                                "Reloaded · {} lines · {}",
                                format_thousands(lines),
                                format_bytes(bytes)
                            )),
                        };
                        if panel.view_mode == SessionViewMode::Hex {
                            if !panel.hex_search.query.is_empty() {
                                panel.schedule_full_hex_search(false, cx);
                            }
                        } else if !panel.search.query.is_empty() {
                            panel.schedule_full_search(false, cx);
                        }
                        panel.focus_active_viewport(window, cx);
                    }
                    Err(err) => {
                        panel.connection_error = Some(SharedString::from(format!(
                            "Reload failed ({}): {err:#}",
                            path.display()
                        )));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn short_tab_label(&self, cx: &App) -> SharedString {
        if let Some(path) = self.session.read_only_file_path() {
            if let Some(note) = self.tab_note.as_deref()
                && !note.trim().is_empty()
            {
                return SharedString::from(note.trim().to_owned());
            }
            let file_name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("capture.log");
            return SharedString::from(file_name.to_owned());
        }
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
        if self.is_read_only_viewer() {
            return;
        }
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
        let tx_hex_checksum = self.tx_hex_checksum;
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
                p.tx_hex_checksum = tx_hex_checksum;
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
        self.tx_hex_checksum = profile.tx_hex_checksum;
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
        if self.is_read_only_viewer() {
            return;
        }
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
        if self.is_read_only_viewer() && mode == SessionViewMode::Terminal {
            return;
        }
        if self.view_mode == mode {
            self.focus_active_viewport(window, cx);
            return;
        }
        self.view_mode = mode;
        if mode != SessionViewMode::Terminal {
            self.term_ime_marked_text.clear();
            self.term_ime_selected_range = None;
            self.term_ime_last_cursor_bounds = None;
        }
        self.last_auto_scroll_top = px(0.);
        match self.view_mode {
            SessionViewMode::Terminal => {
                self.search.filter_only = false;
                self.search.filter_invert = false;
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
                self.search.filter_invert = false;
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
                self.notify_tab_group(cx);
                if broadcast::is_active(cx) {
                    cx.refresh_windows();
                }
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!(
                        "正在打开 {display_label} @ {baud} {} → {}",
                        framing.short_label(),
                        log_path.display()
                    )),
                    Language::En => SharedString::from(format!(
                        "Opening {display_label} @ {baud} {} → {}",
                        framing.short_label(),
                        log_path.display()
                    )),
                };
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

                            let prev_status = panel.session.status().clone();
                            let prev_transferring = panel.session.is_transferring();
                            let localized_event_msg = match &event {
                                crate::core::serial::SerialEvent::Connected {
                                    label,
                                    baud_rate,
                                    framing,
                                    log_path,
                                } if i18n::lang(cx) == Language::Zh => Some(SharedString::from(
                                    format!(
                                        "已连接 {label} @ {baud_rate} {} → {}",
                                        framing.short_label(),
                                        log_path.display()
                                    ),
                                )),
                                crate::core::serial::SerialEvent::Reconnecting { label, reason }
                                    if i18n::lang(cx) == Language::Zh =>
                                {
                                    Some(SharedString::from(format!(
                                        "正在重连 {label}…（{reason}）"
                                    )))
                                }
                                crate::core::serial::SerialEvent::LogRotated {
                                    path,
                                    part_number,
                                } if i18n::lang(cx) == Language::Zh => Some(SharedString::from(
                                    format!(
                                        "日志已自动分卷（第 {part_number} 卷）→ {}",
                                        path.display()
                                    ),
                                )),
                                _ => None,
                            };
                            let outcome = panel.session.apply_event(event);
                            if matches!(panel.session.status(), SessionStatus::Connected) {
                                panel.connection_error = None;
                            }
                            if let Some(msg) = localized_event_msg.or(outcome.status_message) {
                                panel.status_message = msg;
                            }
                            if panel.session.status() != &prev_status
                                || panel.session.is_transferring() != prev_transferring
                            {
                                panel.notify_tab_group(cx);
                                if broadcast::is_active(cx) {
                                    cx.refresh_windows();
                                }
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

                            if (outcome.lines_added || outcome.data_added)
                                && !panel.search.query.is_empty()
                            {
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
                let msg = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("连接 {port_name} 失败: {err}")),
                    Language::En => SharedString::from(format!("Failed to connect {port_name}: {err}")),
                };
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
        self.term_ime_marked_text.clear();
        self.term_ime_selected_range = None;
        self.term_ime_last_cursor_bounds = None;
        self.session.disconnect();
        if self.port_lease.take().is_some() {
            port_catalog::notify_leases_changed(cx);
        }
        self.notify_tab_group(cx);
        if broadcast::is_active(cx) {
            cx.refresh_windows();
        }
        let port = self.selected_port_name(cx);
        self.status_message = match i18n::lang(cx) {
            Language::Zh => SharedString::from(format!("已断开 {port}")),
            Language::En => SharedString::from(format!("Disconnected from {port}")),
        };
        cx.notify();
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
        self.focus_active_viewport(window, cx);
        cx.spawn(async move |this, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { load_highlight_profiles() })
                .await;
            let _ = this.update(cx, |panel, cx| {
                let custom_count = loaded.profiles.iter().filter(|p| !p.is_builtin).count();
                cx.set_global(GlobalHighlightCatalog {
                    profiles: loaded.profiles.clone(),
                });
                panel.highlight_profiles = loaded.profiles;
                if !panel
                    .highlight_profiles
                    .iter()
                    .any(|p| p.id == panel.active_highlight_id)
                {
                    panel.active_highlight_id =
                        SharedString::new_static(HighlightProfile::DEFAULT_ID);
                }
                panel.status_message = if let Some(first_warn) = loaded.warnings.first() {
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("规则加载警告: {first_warn}")),
                        Language::En => SharedString::from(format!("Rule warning: {first_warn}")),
                    }
                } else {
                    match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!(
                            "已重载语法高亮规则（发现 {custom_count} 个扩展规则）"
                        )),
                        Language::En => SharedString::from(format!(
                            "Reloaded highlight rules ({custom_count} custom)"
                        )),
                    }
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn open_highlights_folder(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        match ensure_highlights_dir_with_example() {
            Ok(dir) => {
                let abs = resolve_clean_abs_path(&dir);
                if let Err(err) = launch_file_explorer(&abs) {
                    self.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("打开目录失败: {err}")),
                        Language::En => SharedString::from(format!("Open folder failed: {err}")),
                    };
                    cx.notify();
                }
            }
            Err(err) => {
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("规则目录异常: {err}")),
                    Language::En => SharedString::from(format!("Rules dir error: {err}")),
                };
                cx.notify();
            }
        }
    }

    pub(crate) fn open_logs_folder(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(file_path) = self.session.log_store().file_path() {
            let abs_path = resolve_clean_abs_path(&file_path);
            if abs_path.exists() {
                if let Err(err) = reveal_in_file_explorer(&abs_path) {
                    self.status_message = match i18n::lang(cx) {
                        Language::Zh => SharedString::from(format!("打开目录失败: {err}")),
                        Language::En => SharedString::from(format!("Open folder failed: {err}")),
                    };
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

    pub(crate) fn clear_logs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_read_only_viewer() {
            return;
        }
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
        self.term_ime_marked_text.clear();
        self.term_ime_selected_range = None;
        self.pending_vim_key = None;
        self.search_task = None;
        self.hex_search_task = None;
        self.status_message = SharedString::new_static(i18n::t(cx).status_cleared);
        self.focus_active_viewport(window, cx);
        cx.notify();
    }


    fn render_status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = i18n::t(cx);
        let store = self.session.log_store();
        let total_lines = store.len();
        let total_bytes = store.total_bytes();
        let metrics = self.session.metrics();
        let framing = self.session.framing().short_label();

        let (state_badge, state_color) = if self.is_read_only_viewer() {
            (
                SharedString::new_static(match i18n::lang(cx) {
                    Language::Zh => "只读",
                    Language::En => "READ-ONLY",
                }),
                theme.info,
            )
        } else {
            match self.session.status() {
                SessionStatus::Connected => (SharedString::new_static(t.badge_live), theme.success),
                SessionStatus::Reconnecting(_) => {
                    (SharedString::new_static(t.badge_reconn), theme.warning)
                }
                SessionStatus::Disconnected => {
                    (SharedString::new_static(t.badge_idle), theme.muted_foreground)
                }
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
            let shown = self.search.visible_row_count(total_lines);
            let prefix = if self.search.filter_invert {
                t.excluded_prefix
            } else {
                t.filtered_prefix
            };
            format!(
                "{}{} / {}",
                prefix,
                format_thousands(shown),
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
            );
        if !self.is_read_only_viewer() {
            bar = bar.child(div().child(framing));
        }
        bar = bar.child(div().opacity(0.4).child("|"));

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
        let mut bar = bar.child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(render_inline_code_row(
                    self.status_message.as_ref(),
                    msg_color,
                    cx,
                )),
        );
        if !self.is_read_only_viewer() {
            bar = bar
                .child(counters_btn)
                .child(div().opacity(0.4).child("|"))
                .child(div().child(rate_label))
                .child(div().opacity(0.4).child("|"));
        }
        bar.child(div().child(lines_label))
            .child(div().opacity(0.4).child("|"))
            .child(div().child(format_bytes(total_bytes)))
            .child(div().opacity(0.4).child("|"))
            .child(zoom_controls)
            .child(div().opacity(0.4).child("|"))
            .child(div().child(store.source_label_localized(i18n::lang(cx) == Language::Zh)))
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
        broadcast::unregister_panel(self.panel_uid, cx);
        self.search.cancel_in_flight();
        self.search_task = None;
        self.hex_search.cancel_in_flight();
        self.hex_search_task = None;
        self.disconnect(cx);
    }
}

impl Panel for SessionPanel {
    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.short_tab_label(cx))
    }

    fn title(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let label = self.short_tab_label(cx);
        if self.is_read_only_viewer() {
            return h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    Icon::new(IconName::File)
                        .size(px(11.))
                        .text_color(theme.muted_foreground),
                )
                .child(label);
        }
        let dot_color = match self.session.status() {
            SessionStatus::Connected => theme.success,
            SessionStatus::Reconnecting(_) => theme.warning,
            SessionStatus::Disconnected => theme.muted_foreground.opacity(0.45),
        };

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
            if self.is_read_only_viewer() {
                if let Some(path) = self.session.read_only_file_path() {
                    let lines = self.session.log_store().len();
                    let bytes = self.session.log_store().visible_bytes();
                    self.status_message = match current_lang {
                        Language::Zh => SharedString::from(format!(
                            "只读查看 {}（{} 行 · {}）",
                            path.display(),
                            format_thousands(lines),
                            format_bytes(bytes),
                        )),
                        Language::En => SharedString::from(format!(
                            "Read-only {} ({} lines · {})",
                            path.display(),
                            format_thousands(lines),
                            format_bytes(bytes),
                        )),
                    };
                }
            } else if !self.session.is_active() {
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
                    let term_font = fonts::terminal_font_family(cx);
                    let cell_w = fonts::measure_terminal_cell_width(&term_font, self.font_size, window);
                    let (cols, rows) = compute_terminal_grid_size(
                        term_bounds.size.width,
                        term_bounds.size.height,
                        cell_w,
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
                                if !this.search_bar_open && this.search.query.is_empty() {
                                    this.open_and_focus_search(window, cx);
                                } else {
                                    this.toggle_search_filter(window, cx);
                                }
                            }
                        } else if is_exclude_filter_shortcut(event) {
                            cx.stop_propagation();
                            if !event.is_held {
                                if !this.search_bar_open && this.search.query.is_empty() {
                                    this.open_and_focus_search(window, cx);
                                } else {
                                    this.toggle_search_exclude_filter(window, cx);
                                }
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
                if event.pressed_button != Some(MouseButton::Left) {
                    this.end_tx_resize(cx);
                    this.end_log_h_drag(cx);
                    this.end_log_mouse_selection();
                    return;
                }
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
