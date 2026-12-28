use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::core::log_store::TimestampMode;
use crate::core::serial::{HexChecksum, LineEnding, SerialFraming};

pub const CONFIG_VERSION: u32 = 1;
pub const MAX_PERSISTED_TX_HISTORY: usize = 50;
pub const MAX_PERSISTED_PORTS: usize = 64;
pub const MAX_CUSTOM_BAUD_RATES: usize = 32;
pub const MAX_QUICK_COMMANDS: usize = 128;
pub const MAX_COMMAND_SEQUENCES: usize = 64;
pub const MAX_SEQUENCE_STEPS: usize = 64;
pub const MAX_STEP_DELAY_MS: u32 = 60_000;
pub const MAX_AUTO_TRIGGERS: usize = 64;
pub const MAX_TRIGGER_DELAY_MS: u32 = 30_000;
pub const MAX_TRIGGER_COOLDOWN_MS: u32 = 60_000;
pub const MIN_VALID_BAUD: u32 = 110;
pub const MAX_VALID_BAUD: u32 = 20_000_000;
pub const DEFAULT_FONT_SIZE: u8 = 12;
pub const MIN_FONT_SIZE: u8 = 9;
pub const MAX_FONT_SIZE: u8 = 24;
pub const MAX_FONT_FAMILY_CHARS: usize = 128;
/// Built-in size presets (in MiB) offered in the Logs menu for automatic log splitting (`0` = Off).
pub const LOG_ROTATE_PRESETS_MB: &[u32] = &[0, 20, 50, 100, 500];
pub const MAX_LOG_ROTATE_MB: u32 = 4096;
pub const DEFAULT_WINDOW_WIDTH: u32 = 1440;
pub const DEFAULT_WINDOW_HEIGHT: u32 = 860;
pub const MIN_WINDOW_WIDTH: u32 = 480;
pub const MIN_WINDOW_HEIGHT: u32 = 320;
pub const MAX_WINDOW_DIM: u32 = 16_384;
pub const MAX_WORKSPACE_LAYOUT_DEPTH: usize = 6;
pub const MAX_WORKSPACE_TABS: usize = 32;
pub const MIN_SPLIT_PANE_SIZE_PX: u32 = 120;
pub const MAX_SPLIT_PANE_SIZE_PX: u32 = 16_384;
const BOGUS_MINIMIZED_COORD: i32 = -16_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedWindowMode {
    #[default]
    Windowed,
    Maximized,
    Fullscreen,
}

/// Persisted main window geometry (logical pixels) and maximize/fullscreen state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedWindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub mode: SavedWindowMode,
}

impl Default for SavedWindowBounds {
    fn default() -> Self {
        Self {
            x: 100,
            y: 80,
            width: DEFAULT_WINDOW_WIDTH,
            height: DEFAULT_WINDOW_HEIGHT,
            mode: SavedWindowMode::Windowed,
        }
    }
}

impl SavedWindowBounds {
    pub fn is_geometry_plausible(x: i32, y: i32, width: i32, height: i32) -> bool {
        x > BOGUS_MINIMIZED_COORD
            && y > BOGUS_MINIMIZED_COORD
            && width >= MIN_WINDOW_WIDTH as i32
            && height >= MIN_WINDOW_HEIGHT as i32
            && width <= MAX_WINDOW_DIM as i32
            && height <= MAX_WINDOW_DIM as i32
    }

    /// Construct a validated [`SavedWindowBounds`] from live OS window coordinates, ignoring
    /// Win32 minimized taskbar coordinates (`-32000, -32000`) and tiny collapsed rects.
    pub fn from_raw(
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        mode: SavedWindowMode,
        prev: Option<SavedWindowBounds>,
    ) -> Option<Self> {
        if Self::is_geometry_plausible(x, y, width, height) {
            Some(Self {
                x,
                y,
                width: width as u32,
                height: height as u32,
                mode,
            })
        } else if mode != SavedWindowMode::Windowed {
            // Preserve previous normal restored rect when transitioning to Maximized/Fullscreen
            // on platforms that report empty restored bounds.
            let base = prev.unwrap_or_default();
            Some(Self { mode, ..base })
        } else {
            None
        }
    }

    /// Returns `true` when this saved window rectangle remains visibly reachable (`>= 100×80` px
    /// overlap and grabbable top titlebar edge) on a connected display rectangle.
    pub fn overlaps_display_rect(
        &self,
        disp_x: i32,
        disp_y: i32,
        disp_w: u32,
        disp_h: u32,
    ) -> bool {
        if disp_w == 0 || disp_h == 0 {
            return false;
        }
        let win_right = i64::from(self.x) + i64::from(self.width);
        let win_bottom = i64::from(self.y) + i64::from(self.height);
        let disp_right = i64::from(disp_x) + i64::from(disp_w);
        let disp_bottom = i64::from(disp_y) + i64::from(disp_h);

        let inter_left = i64::from(self.x).max(i64::from(disp_x));
        let inter_top = i64::from(self.y).max(i64::from(disp_y));
        let inter_right = win_right.min(disp_right);
        let inter_bottom = win_bottom.min(disp_bottom);

        let inter_w = inter_right - inter_left;
        let inter_h = inter_bottom - inter_top;
        let titlebar_grabbable = i64::from(self.y) >= i64::from(disp_y) - 16
            && i64::from(self.y) <= disp_bottom - 48;

        inter_w >= 100 && inter_h >= 80 && titlebar_grabbable
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedLanguage {
    #[default]
    En,
    Zh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedTheme {
    #[default]
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedLineEnding {
    #[default]
    CrLf,
    Lf,
    Cr,
    None,
}

impl From<LineEnding> for SavedLineEnding {
    fn from(value: LineEnding) -> Self {
        match value {
            LineEnding::CrLf => Self::CrLf,
            LineEnding::Lf => Self::Lf,
            LineEnding::Cr => Self::Cr,
            LineEnding::None => Self::None,
        }
    }
}

impl From<SavedLineEnding> for LineEnding {
    fn from(value: SavedLineEnding) -> Self {
        match value {
            SavedLineEnding::CrLf => Self::CrLf,
            SavedLineEnding::Lf => Self::Lf,
            SavedLineEnding::Cr => Self::Cr,
            SavedLineEnding::None => Self::None,
        }
    }
}

/// Persisted per-serial-port settings automatically restored when selecting that port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PortProfile {
    pub note: Option<String>,
    pub baud_rate: u32,
    pub data_bits: u8,
    pub parity: String,
    pub stop_bits: u8,
    pub flow_control: String,
    pub dtr: bool,
    pub rts: bool,
    pub timestamp_prefix: bool,
    pub timestamp_mode: Option<TimestampMode>,
    pub auto_reconnect: bool,
    pub highlight_profile: Option<String>,
    pub tx_hex_mode: bool,
    pub tx_hex_checksum: HexChecksum,
    pub tx_line_ending: SavedLineEnding,
    pub last_used_epoch_secs: u64,
}

impl Default for PortProfile {
    fn default() -> Self {
        Self {
            note: None,
            baud_rate: 115_200,
            data_bits: 8,
            parity: String::from("None"),
            stop_bits: 1,
            flow_control: String::from("None"),
            dtr: true,
            rts: false,
            timestamp_prefix: true,
            timestamp_mode: None,
            auto_reconnect: true,
            highlight_profile: None,
            tx_hex_mode: false,
            tx_hex_checksum: HexChecksum::None,
            tx_line_ending: SavedLineEnding::CrLf,
            last_used_epoch_secs: 0,
        }
    }
}

impl PortProfile {
    pub fn apply_framing(&mut self, framing: SerialFraming) {
        self.data_bits = match framing.data_bits {
            serialport::DataBits::Five => 5,
            serialport::DataBits::Six => 6,
            serialport::DataBits::Seven => 7,
            serialport::DataBits::Eight => 8,
        };
        self.parity = match framing.parity {
            serialport::Parity::None => String::from("None"),
            serialport::Parity::Even => String::from("Even"),
            serialport::Parity::Odd => String::from("Odd"),
        };
        self.stop_bits = match framing.stop_bits {
            serialport::StopBits::One => 1,
            serialport::StopBits::Two => 2,
        };
        self.flow_control = match framing.flow_control {
            serialport::FlowControl::None => String::from("None"),
            serialport::FlowControl::Hardware => String::from("RTS/CTS"),
            serialport::FlowControl::Software => String::from("XON/XOFF"),
        };
    }

    pub fn data_bits_label(&self) -> &'static str {
        match self.data_bits {
            5 => "5",
            6 => "6",
            7 => "7",
            _ => "8",
        }
    }

    pub fn parity_label(&self) -> &'static str {
        match self.parity.to_ascii_lowercase().as_str() {
            "even" => "Even",
            "odd" => "Odd",
            _ => "None",
        }
    }

    pub fn stop_bits_label(&self) -> &'static str {
        match self.stop_bits {
            2 => "2",
            _ => "1",
        }
    }

    pub fn flow_control_label(&self) -> &'static str {
        match self.flow_control.to_ascii_lowercase().as_str() {
            "rts/cts" | "hardware" => "RTS/CTS",
            "xon/xoff" | "software" => "XON/XOFF",
            _ => "None",
        }
    }

    /// Resolve effective timestamp display mode with backward compatibility for legacy
    /// configs that only persisted `timestamp_prefix: bool`.
    pub fn effective_timestamp_mode(&self) -> TimestampMode {
        self.timestamp_mode.unwrap_or(if self.timestamp_prefix {
            TimestampMode::Absolute
        } else {
            TimestampMode::Off
        })
    }
}

/// A user-defined reusable serial command persisted in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuickCommand {
    pub id: String,
    pub name: String,
    pub payload: String,
    pub hex_mode: bool,
    pub hex_checksum: HexChecksum,
    pub line_ending: SavedLineEnding,
}

impl Default for QuickCommand {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            payload: String::new(),
            hex_mode: false,
            hex_checksum: HexChecksum::None,
            line_ending: SavedLineEnding::CrLf,
        }
    }
}

impl QuickCommand {
    /// Human-friendly display title: custom name if provided, otherwise the first line of payload.
    pub fn display_name(&self) -> &str {
        let trimmed = self.name.trim();
        if !trimmed.is_empty() {
            trimmed
        } else {
            self.payload
                .lines()
                .find(|l| !l.trim().is_empty())
                .map(str::trim)
                .unwrap_or("Command")
        }
    }
}

/// A single step inside a [`CommandSequence`], transmitting a payload and then waiting `delay_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SequenceStep {
    pub payload: String,
    pub hex_mode: bool,
    pub line_ending: SavedLineEnding,
    pub delay_ms: u32,
}

impl Default for SequenceStep {
    fn default() -> Self {
        Self {
            payload: String::new(),
            hex_mode: false,
            line_ending: SavedLineEnding::CrLf,
            delay_ms: 500,
        }
    }
}

/// An ordered list of timed serial commands persisted in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CommandSequence {
    pub id: String,
    pub name: String,
    pub steps: Vec<SequenceStep>,
    /// Number of iterations to run (`1` = once, `0` = infinite loop).
    pub repeat_count: u32,
}

impl Default for CommandSequence {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            steps: Vec::new(),
            repeat_count: 1,
        }
    }
}

impl CommandSequence {
    /// Human-friendly display title: custom name if provided, otherwise the first step's payload.
    pub fn display_name(&self) -> &str {
        let trimmed = self.name.trim();
        if !trimmed.is_empty() {
            trimmed
        } else {
            self.steps
                .first()
                .and_then(|s| s.payload.lines().find(|l| !l.trim().is_empty()))
                .map(str::trim)
                .unwrap_or("Sequence")
        }
    }

    pub fn total_delay_ms(&self) -> u64 {
        self.steps.iter().map(|s| u64::from(s.delay_ms)).sum()
    }

    pub fn is_infinite(&self) -> bool {
        self.repeat_count == 0
    }
}

/// Action executed when an [`AutoTrigger`] rule matches incoming serial output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TriggerAction {
    /// Automatically transmit `reply_payload` (ASCII or HEX) after optional `delay_ms`.
    #[default]
    Reply,
    /// Show an alert banner and increment hit counter without transmitting bytes.
    Alert,
    /// Show an alert banner AND stop any active cyclic TX / command sequence.
    StopAndAlert,
}

impl TriggerAction {
    pub fn cycle(self) -> Self {
        match self {
            Self::Reply => Self::Alert,
            Self::Alert => Self::StopAndAlert,
            Self::StopAndAlert => Self::Reply,
        }
    }
}

/// A user-defined expect / auto-reply / alert trigger persisted in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AutoTrigger {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub pattern: String,
    pub use_regex: bool,
    pub case_sensitive: bool,
    pub action: TriggerAction,
    pub reply_payload: String,
    pub reply_hex: bool,
    pub reply_line_ending: SavedLineEnding,
    pub delay_ms: u32,
    pub cooldown_ms: u32,
    pub one_shot: bool,
}

impl Default for AutoTrigger {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            enabled: true,
            pattern: String::new(),
            use_regex: false,
            case_sensitive: false,
            action: TriggerAction::Reply,
            reply_payload: String::new(),
            reply_hex: false,
            reply_line_ending: SavedLineEnding::CrLf,
            delay_ms: 0,
            cooldown_ms: 1_000,
            one_shot: false,
        }
    }
}

impl AutoTrigger {
    /// Human-friendly title: custom name if provided, otherwise the match pattern.
    pub fn display_name(&self) -> &str {
        let trimmed = self.name.trim();
        if !trimmed.is_empty() {
            trimmed
        } else {
            let pat = self.pattern.trim();
            if !pat.is_empty() {
                pat
            } else {
                "Trigger"
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedViewMode {
    #[default]
    Log,
    Terminal,
    Hex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SavedSplitAxis {
    Horizontal,
    Vertical,
}

/// Persisted UI state for a single session tab inside the dock workspace.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTabState {
    pub port_name: Option<String>,
    pub view_mode: SavedViewMode,
    pub tx_bar_open: bool,
    pub quick_commands_open: bool,
}

/// Recursive center-dock layout tree (splits + tab groups) persisted in `config.toml`.
///
/// Split `sizes` store logical pixels per child along the split axis (`0` = unconstrained) so the
/// TOML representation stays clean without `null` entries inside arrays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SavedWorkspaceNode {
    Tabs {
        #[serde(default)]
        tabs: Vec<SavedTabState>,
        #[serde(default)]
        active_ix: usize,
    },
    Split {
        axis: SavedSplitAxis,
        children: Vec<SavedWorkspaceNode>,
        #[serde(default)]
        sizes: Vec<u32>,
    },
}

impl SavedWorkspaceNode {
    /// Sanitize a loaded workspace layout tree against depth, tab-count, and split-size limits,
    /// collapsing single-child splits and pruning empty groups. Returns `None` if no tabs remain.
    pub fn sanitize(self) -> Option<Self> {
        let mut remaining_tabs = MAX_WORKSPACE_TABS;
        self.sanitize_inner(0, &mut remaining_tabs)
    }

    fn sanitize_inner(self, depth: usize, remaining_tabs: &mut usize) -> Option<Self> {
        if *remaining_tabs == 0 {
            return None;
        }
        match self {
            Self::Tabs { tabs, active_ix } => {
                let mut clean_tabs = Vec::with_capacity(tabs.len().min(*remaining_tabs));
                for mut tab in tabs {
                    if *remaining_tabs == 0 {
                        break;
                    }
                    if let Some(port) = &mut tab.port_name {
                        let trimmed = port.trim().to_owned();
                        if trimmed.is_empty() {
                            tab.port_name = None;
                        } else {
                            *port = trimmed;
                        }
                    }
                    clean_tabs.push(tab);
                    *remaining_tabs -= 1;
                }
                if clean_tabs.is_empty() {
                    return None;
                }
                let active_ix = active_ix.min(clean_tabs.len() - 1);
                Some(Self::Tabs {
                    tabs: clean_tabs,
                    active_ix,
                })
            }
            Self::Split {
                axis,
                children,
                sizes,
            } => {
                if depth >= MAX_WORKSPACE_LAYOUT_DEPTH {
                    // Flatten overly deep hand-edited splits into a single tab group up to cap.
                    let mut collected = Vec::new();
                    for child in children {
                        child.collect_tabs_flat(&mut collected, remaining_tabs);
                    }
                    if collected.is_empty() {
                        return None;
                    }
                    return Some(Self::Tabs {
                        tabs: collected,
                        active_ix: 0,
                    });
                }

                let mut clean_children = Vec::with_capacity(children.len());
                let mut clean_sizes = Vec::with_capacity(children.len());
                for (ix, child) in children.into_iter().enumerate() {
                    if let Some(valid_child) = child.sanitize_inner(depth + 1, remaining_tabs) {
                        clean_children.push(valid_child);
                        let raw_size = sizes.get(ix).copied().unwrap_or(0);
                        let clamped = if raw_size == 0 {
                            0
                        } else {
                            raw_size.clamp(MIN_SPLIT_PANE_SIZE_PX, MAX_SPLIT_PANE_SIZE_PX)
                        };
                        clean_sizes.push(clamped);
                    }
                }

                match clean_children.len() {
                    0 => None,
                    1 => clean_children.pop(),
                    _ => {
                        if clean_sizes.contains(&0) {
                            clean_sizes.clear();
                        }
                        Some(Self::Split {
                            axis,
                            children: clean_children,
                            sizes: clean_sizes,
                        })
                    }
                }
            }
        }
    }

    fn collect_tabs_flat(self, out: &mut Vec<SavedTabState>, remaining_tabs: &mut usize) {
        if *remaining_tabs == 0 {
            return;
        }
        match self {
            Self::Tabs { tabs, .. } => {
                for mut tab in tabs {
                    if *remaining_tabs == 0 {
                        break;
                    }
                    if let Some(port) = &mut tab.port_name {
                        let trimmed = port.trim().to_owned();
                        if trimmed.is_empty() {
                            tab.port_name = None;
                        } else {
                            *port = trimmed;
                        }
                    }
                    out.push(tab);
                    *remaining_tabs -= 1;
                }
            }
            Self::Split { children, .. } => {
                for child in children {
                    child.collect_tabs_flat(out, remaining_tabs);
                }
            }
        }
    }
}

/// Top-level persisted user configuration stored in `config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub version: u32,
    pub language: SavedLanguage,
    pub theme: SavedTheme,
    pub font_size: u8,
    /// Optional global UI font family override (`None` = platform default).
    pub ui_font_family: Option<String>,
    /// Optional global monospace font family override for Log / HEX / default Terminal (`None` = platform default).
    pub mono_font_family: Option<String>,
    /// Optional dedicated VT100/ANSI Terminal font family (e.g. Nerd Fonts for Oh My Zsh; `None` = follow global mono).
    pub terminal_font_family: Option<String>,
    pub log_dir: Option<String>,
    /// Automatic `.log` file split threshold in MiB (`0` = disabled by default).
    pub log_rotate_mb: u32,
    /// Silently check GitHub Releases for newer Baud versions on startup.
    pub auto_check_updates: bool,
    pub window: Option<SavedWindowBounds>,
    pub workspace: Option<SavedWorkspaceNode>,
    pub default_highlight: String,
    pub custom_baud_rates: Vec<u32>,
    pub tx_history: Vec<String>,
    pub quick_commands: Vec<QuickCommand>,
    pub command_sequences: Vec<CommandSequence>,
    pub auto_triggers: Vec<AutoTrigger>,
    pub ports: BTreeMap<String, PortProfile>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            language: SavedLanguage::default(),
            theme: SavedTheme::default(),
            font_size: DEFAULT_FONT_SIZE,
            ui_font_family: None,
            mono_font_family: None,
            terminal_font_family: None,
            log_dir: None,
            log_rotate_mb: 0,
            auto_check_updates: true,
            window: None,
            workspace: None,
            default_highlight: String::from("default"),
            custom_baud_rates: Vec::new(),
            tx_history: Vec::new(),
            quick_commands: Vec::new(),
            command_sequences: Vec::new(),
            auto_triggers: Vec::new(),
            ports: BTreeMap::new(),
        }
    }
}

impl AppConfig {
    /// Normalize a port identifier for stable map lookup (`COM*` uppercase, Unix paths exact).
    pub fn normalize_port_key(port_name: &str) -> String {
        let trimmed = port_name.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("COM") {
            upper
        } else {
            trimmed.to_owned()
        }
    }

    pub fn port_profile(&self, port_name: &str) -> Option<&PortProfile> {
        let key = Self::normalize_port_key(port_name);
        self.ports.get(&key)
    }

    /// Create or update the profile for `port_name`, refreshing its LRU timestamp and enforcing
    /// [`MAX_PERSISTED_PORTS`].
    pub fn upsert_port_profile(&mut self, port_name: &str, f: impl FnOnce(&mut PortProfile)) {
        let key = Self::normalize_port_key(port_name);
        if key.is_empty() {
            return;
        }
        let now = now_epoch_secs();
        let entry = self.ports.entry(key).or_default();
        f(entry);
        entry.last_used_epoch_secs = now;
        self.prune_excess_ports();
    }

    pub fn record_custom_baud(&mut self, baud: u32) {
        if !(MIN_VALID_BAUD..=MAX_VALID_BAUD).contains(&baud) {
            return;
        }
        if !self.custom_baud_rates.contains(&baud) {
            self.custom_baud_rates.push(baud);
            if self.custom_baud_rates.len() > MAX_CUSTOM_BAUD_RATES {
                let overflow = self.custom_baud_rates.len() - MAX_CUSTOM_BAUD_RATES;
                self.custom_baud_rates.drain(..overflow);
            }
        }
    }

    /// Remove a custom baud rate from persisted options and reset any saved port profiles
    /// that referenced it back to the default `115200` baud rate.
    pub fn remove_custom_baud(&mut self, baud: u32) -> bool {
        let before = self.custom_baud_rates.len();
        self.custom_baud_rates.retain(|&b| b != baud);
        let mut removed = self.custom_baud_rates.len() != before;
        let fallback_baud = PortProfile::default().baud_rate;
        for profile in self.ports.values_mut() {
            if profile.baud_rate == baud {
                profile.baud_rate = fallback_baud;
                removed = true;
            }
        }
        removed
    }

    pub fn push_tx_history(&mut self, cmd: String) {
        if cmd.trim().is_empty() {
            return;
        }
        if self.tx_history.last().is_some_and(|last| last == &cmd) {
            return;
        }
        self.tx_history.push(cmd);
        if self.tx_history.len() > MAX_PERSISTED_TX_HISTORY {
            let overflow = self.tx_history.len() - MAX_PERSISTED_TX_HISTORY;
            self.tx_history.drain(..overflow);
        }
    }

    /// Insert a new quick command or update an existing one matched by `id`.
    pub fn upsert_quick_command(&mut self, mut cmd: QuickCommand) {
        cmd.name = cmd.name.trim().to_owned();
        if cmd.payload.trim().is_empty() {
            return;
        }
        if cmd.id.trim().is_empty() {
            cmd.id = generate_quick_command_id(&self.quick_commands);
        }
        if let Some(existing) = self.quick_commands.iter_mut().find(|c| c.id == cmd.id) {
            *existing = cmd;
        } else if self.quick_commands.len() < MAX_QUICK_COMMANDS {
            self.quick_commands.push(cmd);
        }
    }

    pub fn remove_quick_command(&mut self, id: &str) -> bool {
        let before = self.quick_commands.len();
        self.quick_commands.retain(|c| c.id != id);
        self.quick_commands.len() != before
    }

    /// Insert a new command sequence or update an existing one matched by `id`.
    pub fn upsert_command_sequence(&mut self, mut seq: CommandSequence) {
        seq.name = seq.name.trim().to_owned();
        seq.steps.retain(|s| !s.payload.trim().is_empty());
        for step in &mut seq.steps {
            step.delay_ms = step.delay_ms.min(MAX_STEP_DELAY_MS);
        }
        seq.steps.truncate(MAX_SEQUENCE_STEPS);
        if seq.steps.is_empty() {
            return;
        }
        seq.id = seq.id.trim().to_owned();
        if seq.id.is_empty() {
            seq.id = generate_sequence_id(&self.command_sequences);
        }
        if let Some(existing) = self.command_sequences.iter_mut().find(|s| s.id == seq.id) {
            *existing = seq;
        } else if self.command_sequences.len() < MAX_COMMAND_SEQUENCES {
            self.command_sequences.push(seq);
        }
    }

    pub fn remove_command_sequence(&mut self, id: &str) -> bool {
        let before = self.command_sequences.len();
        self.command_sequences.retain(|s| s.id != id);
        self.command_sequences.len() != before
    }

    /// Insert a new auto-trigger rule or update an existing one matched by `id`.
    pub fn upsert_auto_trigger(&mut self, mut trig: AutoTrigger) {
        trig.name = trig.name.trim().to_owned();
        if trig.pattern.trim().is_empty() {
            return;
        }
        trig.delay_ms = trig.delay_ms.min(MAX_TRIGGER_DELAY_MS);
        trig.cooldown_ms = trig.cooldown_ms.min(MAX_TRIGGER_COOLDOWN_MS);
        trig.id = trig.id.trim().to_owned();
        if trig.id.is_empty() {
            trig.id = generate_trigger_id(&self.auto_triggers);
        }
        if let Some(existing) = self.auto_triggers.iter_mut().find(|t| t.id == trig.id) {
            *existing = trig;
        } else if self.auto_triggers.len() < MAX_AUTO_TRIGGERS {
            self.auto_triggers.push(trig);
        }
    }

    pub fn remove_auto_trigger(&mut self, id: &str) -> bool {
        let before = self.auto_triggers.len();
        self.auto_triggers.retain(|t| t.id != id);
        self.auto_triggers.len() != before
    }

    pub fn set_auto_trigger_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(trig) = self.auto_triggers.iter_mut().find(|t| t.id == id) {
            trig.enabled = enabled;
            true
        } else {
            false
        }
    }

    /// Clean loaded values against bounds so hand-edited configs never violate invariants.
    pub fn sanitize(&mut self) {
        if self.version == 0 {
            self.version = CONFIG_VERSION;
        }
        self.font_size = self.font_size.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        for slot in [
            &mut self.ui_font_family,
            &mut self.mono_font_family,
            &mut self.terminal_font_family,
        ] {
            if let Some(name) = slot {
                let cleaned: String = name.trim().chars().take(MAX_FONT_FAMILY_CHARS).collect();
                if cleaned.is_empty() {
                    *slot = None;
                } else {
                    *name = cleaned;
                }
            }
        }
        if let Some(dir) = &mut self.log_dir {
            let trimmed = dir.trim().to_owned();
            if trimmed.is_empty() {
                self.log_dir = None;
            } else {
                *dir = trimmed;
            }
        }
        self.log_rotate_mb = self.log_rotate_mb.min(MAX_LOG_ROTATE_MB);
        if let Some(win) = self.window
            && !SavedWindowBounds::is_geometry_plausible(
                win.x,
                win.y,
                win.width as i32,
                win.height as i32,
            )
        {
            self.window = None;
        }
        self.workspace = self.workspace.take().and_then(SavedWorkspaceNode::sanitize);
        if self.default_highlight.trim().is_empty() {
            self.default_highlight = String::from("default");
        }
        self.custom_baud_rates
            .retain(|b| (MIN_VALID_BAUD..=MAX_VALID_BAUD).contains(b));
        let mut dedup_bauds = Vec::with_capacity(self.custom_baud_rates.len());
        for &b in &self.custom_baud_rates {
            if !dedup_bauds.contains(&b) {
                dedup_bauds.push(b);
            }
        }
        if dedup_bauds.len() > MAX_CUSTOM_BAUD_RATES {
            let overflow = dedup_bauds.len() - MAX_CUSTOM_BAUD_RATES;
            dedup_bauds.drain(..overflow);
        }
        self.custom_baud_rates = dedup_bauds;

        self.tx_history.retain(|s| !s.trim().is_empty());
        if self.tx_history.len() > MAX_PERSISTED_TX_HISTORY {
            let overflow = self.tx_history.len() - MAX_PERSISTED_TX_HISTORY;
            self.tx_history.drain(..overflow);
        }

        let mut clean_qcs: Vec<QuickCommand> = Vec::with_capacity(self.quick_commands.len());
        for mut qc in std::mem::take(&mut self.quick_commands) {
            if qc.payload.trim().is_empty() {
                continue;
            }
            qc.name = qc.name.trim().to_owned();
            qc.id = qc.id.trim().to_owned();
            if qc.id.is_empty() || clean_qcs.iter().any(|existing| existing.id == qc.id) {
                qc.id = generate_quick_command_id(&clean_qcs);
            }
            clean_qcs.push(qc);
            if clean_qcs.len() >= MAX_QUICK_COMMANDS {
                break;
            }
        }
        self.quick_commands = clean_qcs;

        let mut clean_seqs: Vec<CommandSequence> = Vec::with_capacity(self.command_sequences.len());
        for mut seq in std::mem::take(&mut self.command_sequences) {
            seq.steps.retain(|s| !s.payload.trim().is_empty());
            for step in &mut seq.steps {
                step.delay_ms = step.delay_ms.min(MAX_STEP_DELAY_MS);
            }
            seq.steps.truncate(MAX_SEQUENCE_STEPS);
            if seq.steps.is_empty() {
                continue;
            }
            seq.name = seq.name.trim().to_owned();
            seq.id = seq.id.trim().to_owned();
            if seq.id.is_empty() || clean_seqs.iter().any(|existing| existing.id == seq.id) {
                seq.id = generate_sequence_id(&clean_seqs);
            }
            clean_seqs.push(seq);
            if clean_seqs.len() >= MAX_COMMAND_SEQUENCES {
                break;
            }
        }
        self.command_sequences = clean_seqs;

        let mut clean_triggers: Vec<AutoTrigger> = Vec::with_capacity(self.auto_triggers.len());
        for mut trig in std::mem::take(&mut self.auto_triggers) {
            if trig.pattern.trim().is_empty() {
                continue;
            }
            trig.name = trig.name.trim().to_owned();
            trig.delay_ms = trig.delay_ms.min(MAX_TRIGGER_DELAY_MS);
            trig.cooldown_ms = trig.cooldown_ms.min(MAX_TRIGGER_COOLDOWN_MS);
            trig.id = trig.id.trim().to_owned();
            if trig.id.is_empty() || clean_triggers.iter().any(|existing| existing.id == trig.id) {
                trig.id = generate_trigger_id(&clean_triggers);
            }
            clean_triggers.push(trig);
            if clean_triggers.len() >= MAX_AUTO_TRIGGERS {
                break;
            }
        }
        self.auto_triggers = clean_triggers;

        for profile in self.ports.values_mut() {
            if !(MIN_VALID_BAUD..=MAX_VALID_BAUD).contains(&profile.baud_rate) {
                profile.baud_rate = 115_200;
            }
            if let Some(note) = &mut profile.note {
                let trimmed = note.trim().to_owned();
                if trimmed.is_empty() {
                    profile.note = None;
                } else {
                    *note = trimmed;
                }
            }
        }
        self.prune_excess_ports();
    }

    fn prune_excess_ports(&mut self) {
        while self.ports.len() > MAX_PERSISTED_PORTS {
            let Some(oldest_key) = self
                .ports
                .iter()
                .min_by_key(|(k, v)| (v.last_used_epoch_secs, k.as_str()))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.ports.remove(&oldest_key);
        }
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn generate_quick_command_id(existing: &[QuickCommand]) -> String {
    let base = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut seq = 0u32;
    loop {
        let candidate = if seq == 0 {
            format!("qc-{base}")
        } else {
            format!("qc-{base}-{seq}")
        };
        if !existing.iter().any(|c| c.id == candidate) {
            return candidate;
        }
        seq = seq.saturating_add(1);
    }
}

fn generate_sequence_id(existing: &[CommandSequence]) -> String {
    let base = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut seq = 0u32;
    loop {
        let candidate = if seq == 0 {
            format!("seq-{base}")
        } else {
            format!("seq-{base}-{seq}")
        };
        if !existing.iter().any(|s| s.id == candidate) {
            return candidate;
        }
        seq = seq.saturating_add(1);
    }
}

fn generate_trigger_id(existing: &[AutoTrigger]) -> String {
    let base = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
    let mut seq = 0u32;
    loop {
        let candidate = if seq == 0 {
            format!("trg-{base}")
        } else {
            format!("trg-{base}-{seq}")
        };
        if !existing.iter().any(|t| t.id == candidate) {
            return candidate;
        }
        seq = seq.saturating_add(1);
    }
}

/// Resolve the active `config.toml` path (portable file beside the executable if present,
/// otherwise the OS-standard per-user config directory).
pub fn default_config_path() -> PathBuf {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    resolve_config_path(exe_dir.as_deref(), os_user_config_dir().as_deref())
}

fn resolve_config_path(exe_dir: Option<&Path>, user_config_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = exe_dir {
        let portable = dir.join("config.toml");
        if portable.is_file() {
            return portable;
        }
    }
    if let Some(user_dir) = user_config_dir {
        return user_dir.join("config.toml");
    }
    PathBuf::from("config.toml")
}

fn os_user_config_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Baud"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("Baud")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("baud"));
        }
        std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("baud"))
    }
}

/// Load `AppConfig` from `path` with full fault tolerance.
///
/// Missing files return defaults silently; corrupt files are backed up once to `config.toml.bak`
/// before falling back to defaults so hand-edited user settings are never silently destroyed.
pub fn load_config(path: &Path) -> AppConfig {
    let Ok(raw) = fs::read_to_string(path) else {
        return AppConfig::default();
    };
    match toml::from_str::<AppConfig>(&raw) {
        Ok(mut cfg) => {
            cfg.sanitize();
            cfg
        }
        Err(err) => {
            eprintln!("Baud config parse error ({}): {err}", path.display());
            let backup = path.with_extension("toml.bak");
            if !backup.exists() {
                let _ = fs::copy(path, backup);
            }
            AppConfig::default()
        }
    }
}

/// Atomically serialize and persist `config` to `path` (`write .tmp` -> `sync_all` -> `rename`).
pub fn save_config_atomic(path: &Path, config: &AppConfig) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config dir {}", parent.display()))?;
    }

    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let serialized = toml::to_string_pretty(config).context("failed to serialize config.toml")?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config.toml");
    let tmp_path = path.with_file_name(format!("{file_name}.{}.{seq}.tmp", std::process::id()));

    {
        let write_res = File::create(&tmp_path)
            .with_context(|| format!("failed to create temp config {}", tmp_path.display()))
            .and_then(|mut file| {
                file.write_all(serialized.as_bytes())?;
                file.sync_all()?;
                Ok(())
            });
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }
    }

    let mut last_rename_err = None;
    for attempt in 0..3 {
        match fs::rename(&tmp_path, path) {
            Ok(()) => {
                last_rename_err = None;
                break;
            }
            Err(err) => {
                last_rename_err = Some(err);
                if attempt < 2 {
                    std::thread::sleep(std::time::Duration::from_millis(15));
                }
            }
        }
    }

    if let Some(rename_err) = last_rename_err {
        // Fallback for persistent Windows rename contention (e.g. AV scanner holding target).
        let write_res = fs::write(path, serialized.as_bytes()).with_context(|| {
            format!(
                "failed to replace config {} (rename err: {rename_err})",
                path.display()
            )
        });
        let _ = fs::remove_file(&tmp_path);
        write_res?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_config_toml_atomically_and_sanitizes() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = tmp.join("config.toml");

        let mut cfg = AppConfig {
            language: SavedLanguage::Zh,
            theme: SavedTheme::Light,
            font_size: 15,
            default_highlight: String::from("bios"),
            ..Default::default()
        };
        cfg.record_custom_baud(74_880);
        cfg.record_custom_baud(3_000_000);
        cfg.record_custom_baud(74_880); // duplicate ignored
        cfg.push_tx_history(String::from("help"));
        cfg.push_tx_history(String::from("help")); // consecutive duplicate ignored
        cfg.push_tx_history(String::from("reset"));
        cfg.upsert_port_profile("com3", |p| {
            p.note = Some(String::from("BIOS"));
            p.baud_rate = 921_600;
            p.dtr = false;
            p.rts = true;
            p.timestamp_mode = Some(TimestampMode::Delta);
            p.highlight_profile = Some(String::from("bios"));
            p.tx_hex_mode = true;
            p.tx_line_ending = SavedLineEnding::Lf;
        });

        save_config_atomic(&path, &cfg).expect("atomic save");
        let loaded = load_config(&path);

        assert_eq!(loaded.language, SavedLanguage::Zh);
        assert_eq!(loaded.theme, SavedTheme::Light);
        assert_eq!(loaded.font_size, 15);
        assert_eq!(loaded.default_highlight, "bios");
        assert_eq!(loaded.custom_baud_rates, vec![74_880, 3_000_000]);
        assert_eq!(loaded.tx_history, vec!["help", "reset"]);

        let com3 = loaded.port_profile("COM3").expect("COM3 profile");
        assert_eq!(com3.note.as_deref(), Some("BIOS"));
        assert_eq!(com3.baud_rate, 921_600);
        assert!(!com3.dtr);
        assert!(com3.rts);
        assert_eq!(com3.effective_timestamp_mode(), TimestampMode::Delta);
        assert_eq!(com3.highlight_profile.as_deref(), Some("bios"));
        assert!(com3.tx_hex_mode);
        assert_eq!(com3.tx_line_ending, SavedLineEnding::Lf);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn corrupt_config_backs_up_and_falls_back_to_default() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_corrupt_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("config.toml");
        fs::write(&path, "not valid = [toml").unwrap();

        let loaded = load_config(&path);
        assert_eq!(loaded, AppConfig::default());
        assert!(path.with_extension("toml.bak").exists());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn caps_tx_history_and_prunes_oldest_ports() {
        let mut cfg = AppConfig::default();
        for i in 0..(MAX_PERSISTED_TX_HISTORY + 15) {
            cfg.push_tx_history(format!("cmd-{i}"));
        }
        assert_eq!(cfg.tx_history.len(), MAX_PERSISTED_TX_HISTORY);
        assert_eq!(cfg.tx_history.first().map(String::as_str), Some("cmd-15"));

        for i in 0..(MAX_PERSISTED_PORTS + 5) {
            let key = format!("COM{}", i + 1);
            cfg.ports.insert(
                key,
                PortProfile {
                    last_used_epoch_secs: (i + 1) as u64,
                    ..Default::default()
                },
            );
        }
        cfg.sanitize();
        assert_eq!(cfg.ports.len(), MAX_PERSISTED_PORTS);
        assert!(!cfg.ports.contains_key("COM1"));
        assert!(cfg.ports.contains_key(&format!("COM{}", MAX_PERSISTED_PORTS + 5)));
    }

    #[test]
    fn resolves_portable_config_when_present_beside_exe() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_portable_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let exe_dir = tmp.join("bin");
        let user_dir = tmp.join("appdata");
        fs::create_dir_all(&exe_dir).unwrap();

        // Without portable file, uses user config dir.
        assert_eq!(
            resolve_config_path(Some(&exe_dir), Some(&user_dir)),
            user_dir.join("config.toml")
        );

        // With portable config.toml beside exe, prefers portable file.
        let portable = exe_dir.join("config.toml");
        fs::write(&portable, "version = 1\n").unwrap();
        assert_eq!(
            resolve_config_path(Some(&exe_dir), Some(&user_dir)),
            portable
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn remove_custom_baud_clears_list_and_resets_matching_port_profiles() {
        let mut cfg = AppConfig::default();
        cfg.record_custom_baud(74_880);
        cfg.record_custom_baud(3_000_000);
        cfg.upsert_port_profile("COM3", |p| p.baud_rate = 74_880);
        cfg.upsert_port_profile("COM4", |p| p.baud_rate = 921_600);

        assert!(cfg.remove_custom_baud(74_880));
        assert_eq!(cfg.custom_baud_rates, vec![3_000_000]);
        assert_eq!(cfg.port_profile("COM3").unwrap().baud_rate, 115_200);
        assert_eq!(cfg.port_profile("COM4").unwrap().baud_rate, 921_600);
        assert!(!cfg.remove_custom_baud(74_880));
    }

    #[test]
    fn quick_commands_upsert_remove_and_sanitize() {
        let mut cfg = AppConfig::default();
        cfg.upsert_quick_command(QuickCommand {
            id: String::new(),
            name: "  Reboot  ".into(),
            payload: "reboot".into(),
            hex_mode: false,
            hex_checksum: HexChecksum::None,
            line_ending: SavedLineEnding::CrLf,
        });
        cfg.upsert_quick_command(QuickCommand {
            id: "hex-ping".into(),
            name: "Ping Frame".into(),
            payload: "AA 55 01 0F".into(),
            hex_mode: true,
            hex_checksum: HexChecksum::Crc16Modbus,
            line_ending: SavedLineEnding::None,
        });
        assert_eq!(cfg.quick_commands.len(), 2);
        assert_eq!(cfg.quick_commands[0].name, "Reboot");
        assert!(!cfg.quick_commands[0].id.is_empty());
        assert_eq!(cfg.quick_commands[1].hex_checksum, HexChecksum::Crc16Modbus);

        // Update existing command in-place by id.
        cfg.upsert_quick_command(QuickCommand {
            id: "hex-ping".into(),
            name: "Ping V2".into(),
            payload: "AA 55 02 0F".into(),
            hex_mode: true,
            hex_checksum: HexChecksum::Sum8,
            line_ending: SavedLineEnding::None,
        });
        assert_eq!(cfg.quick_commands.len(), 2);
        assert_eq!(cfg.quick_commands[1].name, "Ping V2");
        assert_eq!(cfg.quick_commands[1].hex_checksum, HexChecksum::Sum8);

        // Remove by id.
        assert!(cfg.remove_quick_command("hex-ping"));
        assert_eq!(cfg.quick_commands.len(), 1);
        assert!(!cfg.remove_quick_command("hex-ping"));
    }

    #[test]
    fn command_sequences_upsert_sanitize_and_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_seq_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("config.toml");

        let mut cfg = AppConfig::default();
        cfg.upsert_command_sequence(CommandSequence {
            id: String::new(),
            name: "  Login & Check  ".into(),
            steps: vec![
                SequenceStep {
                    payload: "root".into(),
                    hex_mode: false,
                    line_ending: SavedLineEnding::CrLf,
                    delay_ms: 800,
                },
                SequenceStep {
                    payload: "   ".into(), // empty step stripped
                    hex_mode: false,
                    line_ending: SavedLineEnding::CrLf,
                    delay_ms: 100,
                },
                SequenceStep {
                    payload: "AA 55 01".into(),
                    hex_mode: true,
                    line_ending: SavedLineEnding::None,
                    delay_ms: MAX_STEP_DELAY_MS + 5_000, // clamped
                },
            ],
            repeat_count: 0,
        });
        assert_eq!(cfg.command_sequences.len(), 1);
        let seq = &cfg.command_sequences[0];
        assert_eq!(seq.name, "Login & Check");
        assert!(seq.is_infinite());
        assert_eq!(seq.steps.len(), 2);
        assert_eq!(seq.steps[1].delay_ms, MAX_STEP_DELAY_MS);
        assert_eq!(seq.total_delay_ms(), 800 + u64::from(MAX_STEP_DELAY_MS));

        save_config_atomic(&path, &cfg).expect("save sequence config");
        let mut loaded = load_config(&path);
        assert_eq!(loaded.command_sequences, cfg.command_sequences);

        let seq_id = loaded.command_sequences[0].id.clone();
        // Empty-step sequence is ignored on upsert and dropped on sanitize.
        loaded.command_sequences.push(CommandSequence {
            id: seq_id.clone(), // duplicate id + empty steps
            name: "Bad".into(),
            steps: vec![SequenceStep {
                payload: "  ".into(),
                ..Default::default()
            }],
            repeat_count: 1,
        });
        loaded.sanitize();
        assert_eq!(loaded.command_sequences.len(), 1);

        assert!(loaded.remove_command_sequence(&seq_id));
        assert!(loaded.command_sequences.is_empty());
        assert!(!loaded.remove_command_sequence(&seq_id));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn auto_triggers_upsert_toggle_sanitize_and_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_trg_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("config.toml");

        let mut cfg = AppConfig::default();
        cfg.upsert_auto_trigger(AutoTrigger {
            id: String::new(),
            name: "  Auto Login  ".into(),
            enabled: true,
            pattern: "login:".into(),
            use_regex: false,
            case_sensitive: false,
            action: TriggerAction::Reply,
            reply_payload: "root".into(),
            reply_hex: false,
            reply_line_ending: SavedLineEnding::Cr,
            delay_ms: MAX_TRIGGER_DELAY_MS + 999,
            cooldown_ms: MAX_TRIGGER_COOLDOWN_MS + 999,
            one_shot: true,
        });
        assert_eq!(cfg.auto_triggers.len(), 1);
        assert_eq!(cfg.auto_triggers[0].name, "Auto Login");
        assert_eq!(cfg.auto_triggers[0].delay_ms, MAX_TRIGGER_DELAY_MS);
        assert_eq!(cfg.auto_triggers[0].cooldown_ms, MAX_TRIGGER_COOLDOWN_MS);

        let id = cfg.auto_triggers[0].id.clone();
        assert!(cfg.set_auto_trigger_enabled(&id, false));
        assert!(!cfg.auto_triggers[0].enabled);

        save_config_atomic(&path, &cfg).expect("save trigger config");
        let mut loaded = load_config(&path);
        assert_eq!(loaded.auto_triggers, cfg.auto_triggers);

        loaded.auto_triggers.push(AutoTrigger {
            id: id.clone(),
            pattern: "   ".into(), // empty pattern stripped
            ..Default::default()
        });
        loaded.sanitize();
        assert_eq!(loaded.auto_triggers.len(), 1);

        assert!(loaded.remove_auto_trigger(&id));
        assert!(loaded.auto_triggers.is_empty());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn persists_window_bounds_and_log_dir_while_rejecting_minimized_or_offscreen_rects() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_win_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("config.toml");

        // Win32 minimized taskbar close reports (-32000, -32000) -> must be ignored!
        assert_eq!(
            SavedWindowBounds::from_raw(
                -32_000,
                -32_000,
                160,
                28,
                SavedWindowMode::Windowed,
                None
            ),
            None
        );

        let valid = SavedWindowBounds::from_raw(
            180,
            96,
            1520,
            920,
            SavedWindowMode::Maximized,
            None,
        )
        .expect("valid window bounds");
        assert!(valid.overlaps_display_rect(0, 0, 1920, 1080));
        // Unplugged secondary monitor at x=2560 no longer overlaps single 1920x1080 laptop screen.
        let secondary = SavedWindowBounds {
            x: 2620,
            y: 120,
            width: 1440,
            height: 860,
            mode: SavedWindowMode::Windowed,
        };
        assert!(!secondary.overlaps_display_rect(0, 0, 1920, 1080));
        assert!(secondary.overlaps_display_rect(1920, 0, 2560, 1440));

        let mut cfg = AppConfig {
            log_dir: Some(String::from("  D:\\SerialLogs\\BMC  ")),
            window: Some(valid),
            ..Default::default()
        };
        save_config_atomic(&path, &cfg).expect("save window & log_dir");
        let loaded = load_config(&path);
        assert_eq!(loaded.log_dir.as_deref(), Some("D:\\SerialLogs\\BMC"));
        assert_eq!(loaded.window, Some(valid));

        cfg.log_dir = Some(String::from("   "));
        cfg.window = Some(SavedWindowBounds {
            x: -32_000,
            y: -32_000,
            width: 100,
            height: 50,
            mode: SavedWindowMode::Windowed,
        });
        cfg.sanitize();
        assert_eq!(cfg.log_dir, None);
        assert_eq!(cfg.window, None);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn workspace_layout_roundtrips_nested_splits_and_sanitizes_invalid_trees() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_workspace_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        let path = tmp.join("config.toml");

        let layout = SavedWorkspaceNode::Split {
            axis: SavedSplitAxis::Horizontal,
            sizes: vec![640, 800],
            children: vec![
                SavedWorkspaceNode::Tabs {
                    active_ix: 1,
                    tabs: vec![
                        SavedTabState {
                            port_name: Some(String::from("COM4")),
                            view_mode: SavedViewMode::Log,
                            tx_bar_open: false,
                            quick_commands_open: false,
                        },
                        SavedTabState {
                            port_name: Some(String::from("COM5")),
                            view_mode: SavedViewMode::Terminal,
                            tx_bar_open: true,
                            quick_commands_open: false,
                        },
                    ],
                },
                SavedWorkspaceNode::Split {
                    axis: SavedSplitAxis::Vertical,
                    sizes: vec![420, 420],
                    children: vec![
                        SavedWorkspaceNode::Tabs {
                            active_ix: 0,
                            tabs: vec![SavedTabState {
                                port_name: Some(String::from("COM6")),
                                view_mode: SavedViewMode::Hex,
                                tx_bar_open: false,
                                quick_commands_open: true,
                            }],
                        },
                        SavedWorkspaceNode::Tabs {
                            active_ix: 0,
                            tabs: vec![SavedTabState {
                                port_name: None,
                                view_mode: SavedViewMode::Log,
                                tx_bar_open: false,
                                quick_commands_open: false,
                            }],
                        },
                    ],
                },
            ],
        };

        let cfg = AppConfig {
            workspace: Some(layout.clone()),
            ..Default::default()
        };
        save_config_atomic(&path, &cfg).expect("save nested workspace layout");
        let loaded = load_config(&path);
        assert_eq!(loaded.workspace, Some(layout));

        // Sanitization: collapses single-child splits, prunes empty groups, clamps active_ix & sizes.
        let messy = SavedWorkspaceNode::Split {
            axis: SavedSplitAxis::Horizontal,
            sizes: vec![10, 999_999],
            children: vec![
                SavedWorkspaceNode::Tabs {
                    active_ix: 99,
                    tabs: vec![SavedTabState {
                        port_name: Some(String::from("   ")),
                        view_mode: SavedViewMode::Terminal,
                        tx_bar_open: true,
                        quick_commands_open: false,
                    }],
                },
                SavedWorkspaceNode::Tabs {
                    active_ix: 0,
                    tabs: Vec::new(),
                },
            ],
        };
        assert_eq!(
            messy.sanitize(),
            Some(SavedWorkspaceNode::Tabs {
                active_ix: 0,
                tabs: vec![SavedTabState {
                    port_name: None,
                    view_mode: SavedViewMode::Terminal,
                    tx_bar_open: true,
                    quick_commands_open: false,
                }],
            })
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn persists_and_clamps_log_rotate_mb_default_off() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_rotate_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp);
        let path = tmp.join("config.toml");

        // Fresh default is disabled (0).
        let default_cfg = AppConfig::default();
        assert_eq!(default_cfg.log_rotate_mb, 0);

        // Legacy config without `log_rotate_mb` loads as 0 (Off).
        fs::write(&path, "version = 1\nfont_size = 13\n").expect("write legacy");
        let legacy = load_config(&path);
        assert_eq!(legacy.log_rotate_mb, 0);

        // Persist valid threshold and reload.
        let cfg = AppConfig {
            log_rotate_mb: 50,
            ..Default::default()
        };
        save_config_atomic(&path, &cfg).expect("save rotate mb");
        let loaded = load_config(&path);
        assert_eq!(loaded.log_rotate_mb, 50);

        // Hand-edited oversized threshold clamps cleanly.
        let mut oversized = AppConfig {
            log_rotate_mb: 999_999,
            ..Default::default()
        };
        oversized.sanitize();
        assert_eq!(oversized.log_rotate_mb, MAX_LOG_ROTATE_MB);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn persists_and_sanitizes_ui_mono_and_terminal_fonts() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_cfg_fonts_test_{}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&tmp);
        let path = tmp.join("config.toml");

        let default_cfg = AppConfig::default();
        assert_eq!(default_cfg.ui_font_family, None);
        assert_eq!(default_cfg.mono_font_family, None);
        assert_eq!(default_cfg.terminal_font_family, None);

        let mut cfg = AppConfig {
            ui_font_family: Some(String::from("  Segoe UI  ")),
            mono_font_family: Some(String::from("   ")),
            terminal_font_family: Some(String::from("JetBrainsMono Nerd Font")),
            ..Default::default()
        };
        cfg.sanitize();
        assert_eq!(cfg.ui_font_family.as_deref(), Some("Segoe UI"));
        assert_eq!(cfg.mono_font_family, None);
        assert_eq!(
            cfg.terminal_font_family.as_deref(),
            Some("JetBrainsMono Nerd Font")
        );

        save_config_atomic(&path, &cfg).expect("save font config");
        let loaded = load_config(&path);
        assert_eq!(loaded.ui_font_family.as_deref(), Some("Segoe UI"));
        assert_eq!(loaded.mono_font_family, None);
        assert_eq!(
            loaded.terminal_font_family.as_deref(),
            Some("JetBrainsMono Nerd Font")
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
