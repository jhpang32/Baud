use gpui_kit::{App, Global};

/// Supported UI languages (English by default, plus Simplified Chinese).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Language {
    Zh,
    #[default]
    En,
}

impl Language {
    pub fn locale_code(self) -> &'static str {
        match self {
            Self::Zh => "zh-CN",
            Self::En => "en",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Zh => Self::En,
            Self::En => Self::Zh,
        }
    }

    pub fn toggle_button_label(self) -> &'static str {
        match self {
            Self::Zh => "中 / EN",
            Self::En => "EN / 中",
        }
    }
}

struct AppLanguage(Language);

impl Global for AppLanguage {}

/// Initialize the application UI language and sync `gpui-component`.
pub fn init_with(lang: Language, cx: &mut App) {
    cx.set_global(AppLanguage(lang));
    gpui_kit::component::set_locale(lang.locale_code());
}

/// Current active UI language.
pub fn lang(cx: &App) -> Language {
    cx.try_global::<AppLanguage>()
        .map(|g| g.0)
        .unwrap_or_default()
}

/// Toggle between Chinese and English, sync `gpui-component` locale, and refresh all windows.
pub fn toggle(cx: &mut App) {
    let next = lang(cx).toggle();
    cx.set_global(AppLanguage(next));
    gpui_kit::component::set_locale(next.locale_code());
    cx.refresh_windows();
}

/// Borrow the static string table for the currently active language.
pub fn t(cx: &App) -> &'static Strings {
    match lang(cx) {
        Language::Zh => &ZH,
        Language::En => &EN,
    }
}

/// Static zero-allocation UI string table.
pub struct Strings {
    // Global workbench header & dock tabs
    pub new_tab_tooltip: &'static str,
    pub tab_edit_note: &'static str,
    pub tab_clear_note: &'static str,
    pub tab_note_placeholder: &'static str,
    pub dock_zoom_in: &'static str,
    pub dock_zoom_out: &'static str,
    pub dock_close_tab: &'static str,
    pub switch_lang_tooltip: &'static str,
    pub switch_to_light: &'static str,
    pub switch_to_dark: &'static str,

    // Session toolbar
    pub port_placeholder: &'static str,
    pub baud_placeholder: &'static str,
    pub baud_add_custom: &'static str,
    pub baud_delete_custom: &'static str,
    pub baud_delete_short: &'static str,
    pub refresh_ports_tooltip: &'static str,
    pub connect: &'static str,
    pub disconnect: &'static str,
    pub connect_no_port_tooltip: &'static str,
    pub connect_port_busy_tooltip: &'static str,
    pub port_in_use_badge: &'static str,
    pub framing_hide_tooltip: &'static str,
    pub framing_show_tooltip: &'static str,
    pub tx_label: &'static str,
    pub tx_hide_tooltip: &'static str,
    pub tx_show_tooltip: &'static str,
    pub mode_log_label: &'static str,
    pub mode_term_label: &'static str,
    pub mode_to_term_tooltip: &'static str,
    pub mode_to_log_tooltip: &'static str,
    pub term_focused_hint: &'static str,
    pub term_unfocused_hint: &'static str,
    pub term_copy_tooltip: &'static str,
    pub term_copied_status: &'static str,
    pub term_sync_size_label: &'static str,
    pub term_sync_size_tooltip: &'static str,
    pub term_sync_size_dirty_tooltip: &'static str,
    pub search_hide_tooltip: &'static str,
    pub search_show_tooltip: &'static str,
    pub term_search_hide_tooltip: &'static str,
    pub term_search_show_tooltip: &'static str,
    pub highlight_tooltip_prefix: &'static str,
    pub highlight_default_label: &'static str,
    pub highlight_off_label: &'static str,
    pub highlight_reload: &'static str,
    pub highlight_open_folder: &'static str,
    pub ts_label: &'static str,
    pub ts_on_tooltip: &'static str,
    pub ts_off_tooltip: &'static str,
    pub auto_reconn_label: &'static str,
    pub auto_reconn_on_tooltip: &'static str,
    pub auto_reconn_off_tooltip: &'static str,
    pub follow_on_tooltip: &'static str,
    pub follow_off_tooltip: &'static str,
    pub open_logs_tooltip: &'static str,
    pub clear_tooltip: &'static str,

    // Serial framing params bar
    pub data_bits: &'static str,
    pub parity: &'static str,
    pub stop_bits: &'static str,
    pub flow_control: &'static str,
    pub framing_locked_hint: &'static str,
    pub framing_next_hint: &'static str,

    // Search bar
    pub search_placeholder: &'static str,
    pub case_on_tooltip: &'static str,
    pub case_off_tooltip: &'static str,
    pub regex_on_tooltip: &'static str,
    pub regex_off_tooltip: &'static str,
    pub filter_label: &'static str,
    pub filter_on_tooltip: &'static str,
    pub filter_off_tooltip: &'static str,
    pub prev_match_tooltip: &'static str,
    pub next_match_tooltip: &'static str,
    pub regex_err_prefix: &'static str,
    pub scanning: &'static str,
    pub search_enter_hint: &'static str,
    pub term_search_enter_hint: &'static str,
    pub vim_dir_forward_tooltip: &'static str,
    pub vim_dir_backward_tooltip: &'static str,
    pub no_matches: &'static str,

    // TX bar
    pub tx_ascii_placeholder: &'static str,
    pub tx_hex_placeholder: &'static str,
    pub tx_mode_hex_tooltip: &'static str,
    pub tx_mode_ascii_tooltip: &'static str,
    pub tx_eol_tooltip: &'static str,
    pub tx_echo_label: &'static str,
    pub tx_echo_on_tooltip: &'static str,
    pub tx_echo_off_tooltip: &'static str,
    pub tx_hist_prev_tooltip: &'static str,
    pub tx_hist_next_tooltip: &'static str,
    pub tx_send_label: &'static str,
    pub tx_send_ready_tooltip: &'static str,
    pub tx_send_multiline_tooltip: &'static str,
    pub tx_send_disabled_tooltip: &'static str,
    pub tx_expand_tooltip: &'static str,
    pub tx_collapse_tooltip: &'static str,
    pub tx_break_tooltip: &'static str,

    // Log viewport & status bar
    pub empty_filtered: &'static str,
    pub empty_waiting: &'static str,
    pub badge_live: &'static str,
    pub badge_reconn: &'static str,
    pub badge_idle: &'static str,
    pub status_ready: &'static str,
    pub status_ts_enabled: &'static str,
    pub status_ts_disabled: &'static str,
    pub status_reconn_enabled: &'static str,
    pub status_reconn_disabled: &'static str,
    pub status_tx_echo_on: &'static str,
    pub status_tx_echo_off: &'static str,
    pub status_tx_mode_hex: &'static str,
    pub status_tx_mode_ascii: &'static str,
    pub status_tx_hex_empty: &'static str,
    pub status_break_sent: &'static str,
    pub status_cleared: &'static str,
    pub tx_prefix: &'static str,
    pub lines_prefix: &'static str,
    pub filtered_prefix: &'static str,

    // Log context menu & selection
    pub ctx_copy: &'static str,
    pub ctx_copy_with_ts: &'static str,
    pub ctx_select_all: &'static str,
    pub ctx_clear_selection: &'static str,

    // Terminal context menu
    pub term_ctx_copy: &'static str,
    pub term_ctx_paste: &'static str,
    pub term_ctx_sync_size: &'static str,
    pub term_ctx_copy_screen: &'static str,
    pub term_ctx_clear: &'static str,
}

const ZH: Strings = Strings {
    #[cfg(target_os = "macos")]
    new_tab_tooltip: "新建串口标签页 (⌘T，拖拽标签可左右或上下分屏)",
    #[cfg(not(target_os = "macos"))]
    new_tab_tooltip: "新建串口标签页 (Ctrl+T，拖拽标签可左右或上下分屏)",
    tab_edit_note: "编辑备注…",
    tab_clear_note: "清除备注",
    tab_note_placeholder: "输入设备备注…",
    dock_zoom_in: "放大当前窗格",
    dock_zoom_out: "还原分屏视图",
    dock_close_tab: "关闭标签页",
    switch_lang_tooltip: "切换为英文界面 (Switch to English)",
    switch_to_light: "切换浅色主题",
    switch_to_dark: "切换深色主题",

    port_placeholder: "选择串口…",
    baud_placeholder: "波特率",
    baud_add_custom: "新增…",
    baud_delete_custom: "删除波特率",
    baud_delete_short: "删除",
    refresh_ports_tooltip: "刷新串口列表",
    connect: "连接",
    disconnect: "断开",
    connect_no_port_tooltip: "未检测到可用串口，请先插入串口设备",
    connect_port_busy_tooltip: "该串口已被其他标签页占用，同一串口同时只能打开一个会话",
    port_in_use_badge: "占用",
    framing_hide_tooltip: "收起串口帧参数栏（数据位 / 校验位 / 停止位 / 流控）",
    framing_show_tooltip: "配置数据位、校验位、停止位与流控",
    tx_label: "发送",
    tx_hide_tooltip: "隐藏底部发送栏 (Ctrl+`)",
    tx_show_tooltip: "显示底部发送栏（ASCII / HEX / Break，Ctrl+`）",
    mode_log_label: "日志",
    mode_term_label: "终端",
    mode_to_term_tooltip: "当前：日志模式 — 点击切换为 VT100/ANSI 交互终端（日志同步落盘）",
    mode_to_log_tooltip: "当前：VT100 交互终端 — 点击切回日志搜索模式",
    term_focused_hint: "键盘已聚焦 — 直接输入（Tab / 方向键 / Ctrl+C / Ctrl+Shift+V 粘贴 / Ctrl+Shift+F 搜索）",
    term_unfocused_hint: "点击下方终端区域即可直接键盘输入（原始日志同步落盘，Ctrl+Shift+F 搜索）",
    term_copy_tooltip: "复制当前终端屏幕文本 (Ctrl+Shift+C)",
    term_copied_status: "已复制终端屏幕内容到剪贴板",
    term_sync_size_label: "同步尺寸",
    term_sync_size_tooltip: "点击发送 stty rows/cols 同步终端窗口尺寸到远端 Linux（串口无法自动通知缩放）",
    term_sync_size_dirty_tooltip: "窗口尺寸已变化 — 点击发送 stty rows/cols 同步到远端 Linux，避免 apt/vim 错位",
    search_hide_tooltip: "隐藏搜索栏 (Ctrl+F / Esc)",
    search_show_tooltip: "显示搜索与过滤栏 (Ctrl+F / ? 或按钮)",
    term_search_hide_tooltip: "隐藏终端搜索栏 (Ctrl+Shift+F / Esc)",
    term_search_show_tooltip: "显示终端搜索栏 (Ctrl+Shift+F)",
    highlight_tooltip_prefix: "语法高亮规则",
    highlight_default_label: "默认",
    highlight_off_label: "关闭",
    highlight_reload: "重载规则",
    highlight_open_folder: "打开规则目录…",
    ts_label: "时间戳",
    ts_on_tooltip: "行首时间戳前缀：已开启",
    ts_off_tooltip: "行首时间戳前缀：已关闭",
    auto_reconn_label: "重连",
    auto_reconn_on_tooltip: "拔线自动重连：已开启",
    auto_reconn_off_tooltip: "拔线自动重连：已关闭",
    follow_on_tooltip: "自动滚底跟随：已开启",
    follow_off_tooltip: "自动滚底跟随：已暂停",
    open_logs_tooltip: "打开日志落盘目录",
    clear_tooltip: "清空当前视口（磁盘 .log 完整保留）",

    data_bits: "数据位",
    parity: "校验位",
    stop_bits: "停止位",
    flow_control: "流控",
    framing_locked_hint: "断开连接后可修改串口参数",
    framing_next_hint: "下次连接生效",

    search_placeholder: "搜索关键词或正则表达式…",
    case_on_tooltip: "区分大小写：已开启 (SIMD memchr)",
    case_off_tooltip: "区分大小写：已关闭",
    regex_on_tooltip: "正则模式：已开启",
    regex_off_tooltip: "正则模式：已关闭",
    filter_label: "过滤",
    filter_on_tooltip: "过滤视图：仅显示命中行 (Alt+F)",
    filter_off_tooltip: "过滤视图：点击或按 Alt+F 仅显示命中行",
    prev_match_tooltip: "上一条匹配 (Shift+Enter)",
    next_match_tooltip: "下一条匹配 (Enter)",
    regex_err_prefix: "正则错误: ",
    scanning: "扫描中…",
    search_enter_hint: "/ ? 搜索 · n / N 跳转 · v 选区 · y / Ctrl+C 复制",
    term_search_enter_hint: "Enter 下一条 · Shift+Enter 上一条 · Esc 退出",
    vim_dir_forward_tooltip: "Vim 向前搜索 (/) — 回车确认后按 n 向下 / N 向上切换，点击切换方向",
    vim_dir_backward_tooltip: "Vim 向后搜索 (?) — 回车确认后按 n 向上 / N 向下切换，点击切换方向",
    no_matches: "无匹配",

    tx_ascii_placeholder: "输入 ASCII 命令（单行回车发送，多行 Ctrl+Enter 发送，可向上拖拽拉大）…",
    tx_hex_placeholder: "输入 HEX 字节，支持多行，如 AA 55 01 0F（Ctrl+Enter 发送）…",
    tx_mode_hex_tooltip: "HEX 十六进制发送模式（如 AA 55 01 0F），点击切回 ASCII",
    tx_mode_ascii_tooltip: "ASCII 文本发送模式，点击切换 HEX 用于 CPLD / 二进制协议调试",
    tx_eol_tooltip: "ASCII 发送追加行尾符（点击循环切换 CRLF / LF / CR / None）",
    tx_echo_label: "回显",
    tx_echo_on_tooltip: "将发送内容以 [TX] 记录到日志：已开启",
    tx_echo_off_tooltip: "将发送内容以 [TX] 记录到日志：已关闭",
    tx_hist_prev_tooltip: "上一条历史命令",
    tx_hist_next_tooltip: "下一条历史命令",
    tx_send_label: "发送",
    tx_send_ready_tooltip: "发送数据 (Enter / Ctrl+Enter)",
    tx_send_multiline_tooltip: "发送多行数据 (Ctrl+Enter)",
    tx_send_disabled_tooltip: "请先连接串口后再发送",
    tx_expand_tooltip: "展开多行输入框（也可拖拽顶部边框自由调高）",
    tx_collapse_tooltip: "收起为单行输入框",
    tx_break_tooltip: "发送 250ms 硬件 UART Break 信号",

    empty_filtered: "当前过滤条件下无匹配日志。",
    empty_waiting: "等待串口数据…",
    badge_live: "已连接",
    badge_reconn: "重连中",
    badge_idle: "未连接",
    status_ready: "就绪 — 选择串口后点击“连接”开始采集与发送",
    status_ts_enabled: "已开启行首时间戳前缀",
    status_ts_disabled: "已关闭行首时间戳前缀（原始串口行）",
    status_reconn_enabled: "已开启断线自动重连（每秒重试）",
    status_reconn_disabled: "已关闭断线自动重连",
    status_tx_echo_on: "已开启发送回显（日志中标记为 [TX]）",
    status_tx_echo_off: "已关闭发送回显",
    status_tx_mode_hex: "发送模式已切换为 HEX（支持空格/逗号分隔十六进制字节）",
    status_tx_mode_ascii: "发送模式已切换为 ASCII",
    status_tx_hex_empty: "请输入要发送的 HEX 字节（如 AA 55 01）",
    status_break_sent: "已发送 250ms UART Break 信号",
    status_cleared: "已清空当前视口（磁盘 .log 文件完整保留）",
    tx_prefix: "发送: ",
    lines_prefix: "行数: ",
    filtered_prefix: "过滤: ",

    ctx_copy: "复制 (Ctrl+C)",
    ctx_copy_with_ts: "复制（含时间戳）",
    ctx_select_all: "全选 (Ctrl+A)",
    ctx_clear_selection: "取消选择 (Esc)",

    term_ctx_copy: "复制选中 (Ctrl+Shift+C)",
    term_ctx_paste: "粘贴 (Ctrl+Shift+V)",
    term_ctx_sync_size: "同步终端尺寸 (stty)",
    term_ctx_copy_screen: "复制当前屏幕",
    term_ctx_clear: "清空终端",
};

const EN: Strings = Strings {
    #[cfg(target_os = "macos")]
    new_tab_tooltip: "New serial tab (⌘T, drag tabs to split or dock panes)",
    #[cfg(not(target_os = "macos"))]
    new_tab_tooltip: "New serial tab (Ctrl+T, drag tabs to split or dock panes)",
    tab_edit_note: "Edit Note…",
    tab_clear_note: "Clear Note",
    tab_note_placeholder: "Device note…",
    dock_zoom_in: "Zoom In",
    dock_zoom_out: "Zoom Out",
    dock_close_tab: "Close",
    switch_lang_tooltip: "Switch to Chinese (切换为中文界面)",
    switch_to_light: "Switch to Light Theme",
    switch_to_dark: "Switch to Dark Theme",

    port_placeholder: "Select serial port…",
    baud_placeholder: "Baud",
    baud_add_custom: "Custom…",
    baud_delete_custom: "Delete baud rate",
    baud_delete_short: "Delete",
    refresh_ports_tooltip: "Refresh serial ports",
    connect: "Connect",
    disconnect: "Stop",
    connect_no_port_tooltip: "No serial port detected — plug in a USB-UART device first",
    connect_port_busy_tooltip: "This port is already open in another tab",
    port_in_use_badge: "In Use",
    framing_hide_tooltip: "Hide serial framing settings (Data / Parity / Stop / Flow)",
    framing_show_tooltip: "Configure Data Bits, Parity, Stop Bits & Flow Control",
    tx_label: "TX",
    tx_hide_tooltip: "Hide TX send bar (Ctrl+`)",
    tx_show_tooltip: "Show TX send bar (ASCII / HEX / Break, Ctrl+`)",
    mode_log_label: "Log",
    mode_term_label: "Term",
    mode_to_term_tooltip: "Log Mode — click to switch to VT100/ANSI Interactive Terminal (raw log still persisted)",
    mode_to_log_tooltip: "VT100 Interactive Terminal — click to switch back to Log Search Mode",
    term_focused_hint: "Keyboard active — type directly (Tab / Arrows / Ctrl+C / Ctrl+Shift+V paste / Ctrl+Shift+F search)",
    term_unfocused_hint: "Click terminal area below to type directly (raw log captured to disk, Ctrl+Shift+F search)",
    term_copy_tooltip: "Copy active terminal screen text (Ctrl+Shift+C)",
    term_copied_status: "Copied terminal screen to clipboard",
    term_sync_size_label: "Sync",
    term_sync_size_tooltip: "Click to send `stty rows/cols` to sync viewport size with remote Linux shell (UART has no SIGWINCH)",
    term_sync_size_dirty_tooltip: "Viewport resized — click to send `stty rows/cols` so apt/vim/top align to the bottom",
    search_hide_tooltip: "Hide search bar (Ctrl+F / Esc)",
    search_show_tooltip: "Show search & filter bar (Ctrl+F, /, or ?)",
    term_search_hide_tooltip: "Hide terminal search bar (Ctrl+Shift+F / Esc)",
    term_search_show_tooltip: "Show terminal search bar (Ctrl+Shift+F)",
    highlight_tooltip_prefix: "Highlight Rules",
    highlight_default_label: "Default",
    highlight_off_label: "Off",
    highlight_reload: "Reload Rules",
    highlight_open_folder: "Open Rules Folder…",
    ts_label: "TS",
    ts_on_tooltip: "Timestamp prefix: ON",
    ts_off_tooltip: "Timestamp prefix: OFF",
    auto_reconn_label: "Auto",
    auto_reconn_on_tooltip: "Auto-reconnect on cable unplug: ON",
    auto_reconn_off_tooltip: "Auto-reconnect on cable unplug: OFF",
    follow_on_tooltip: "Follow tail: ON",
    follow_off_tooltip: "Follow tail: OFF",
    open_logs_tooltip: "Open logs folder",
    clear_tooltip: "Clear viewport (disk .log preserved)",

    data_bits: "Data",
    parity: "Parity",
    stop_bits: "Stop",
    flow_control: "Flow",
    framing_locked_hint: "Disconnect to edit UART framing",
    framing_next_hint: "Applies on next Connect",

    search_placeholder: "Search keyword or regex…",
    case_on_tooltip: "Case sensitive: ON (SIMD memchr)",
    case_off_tooltip: "Case sensitive: OFF",
    regex_on_tooltip: "Regex mode: ON",
    regex_off_tooltip: "Regex mode: OFF",
    filter_label: "Filter",
    filter_on_tooltip: "Filter View: showing ONLY matched lines (Alt+F)",
    filter_off_tooltip: "Filter View: show only matched lines (Alt+F)",
    prev_match_tooltip: "Previous match (Shift+Enter)",
    next_match_tooltip: "Next match (Enter)",
    regex_err_prefix: "Regex err: ",
    scanning: "Scanning…",
    search_enter_hint: "/ ? search · n / N nav · v visual · y / Ctrl+C copy",
    term_search_enter_hint: "Enter next · Shift+Enter prev · Esc close",
    vim_dir_forward_tooltip: "Vim forward search (/) — press Enter then n (next) / N (prev); click to flip",
    vim_dir_backward_tooltip: "Vim backward search (?) — press Enter then n (prev) / N (next); click to flip",
    no_matches: "0 matches",

    tx_ascii_placeholder: "Send ASCII (Enter single-line / Ctrl+Enter multi-line; drag top edge to resize)…",
    tx_hex_placeholder: "Send HEX bytes, multi-line supported e.g. AA 55 01 0F (Ctrl+Enter)…",
    tx_mode_hex_tooltip: "HEX transmit mode (e.g. AA 55 01 0F) — click to switch to ASCII",
    tx_mode_ascii_tooltip: "ASCII transmit mode — click to switch to HEX for CPLD/binary commands",
    tx_eol_tooltip: "Line ending appended to ASCII send (click to cycle CRLF / LF / CR / None)",
    tx_echo_label: "Echo",
    tx_echo_on_tooltip: "Log transmitted payloads as [TX] lines: ON",
    tx_echo_off_tooltip: "Log transmitted payloads as [TX] lines: OFF",
    tx_hist_prev_tooltip: "Previous sent command",
    tx_hist_next_tooltip: "Next sent command",
    tx_send_label: "Send",
    tx_send_ready_tooltip: "Transmit payload (Enter / Ctrl+Enter)",
    tx_send_multiline_tooltip: "Transmit multi-line payload (Ctrl+Enter)",
    tx_send_disabled_tooltip: "Connect to a port first to send",
    tx_expand_tooltip: "Expand multi-line TX box (or drag top border to resize)",
    tx_collapse_tooltip: "Collapse to compact single-line TX box",
    tx_break_tooltip: "Send 250ms hardware UART Break signal",

    empty_filtered: "No log lines match the current filter.",
    empty_waiting: "Waiting for serial data…",
    badge_live: "LIVE",
    badge_reconn: "RECONN",
    badge_idle: "IDLE",
    status_ready: "Ready — select a port and click Connect to capture & transmit",
    status_ts_enabled: "Line timestamp prefix enabled",
    status_ts_disabled: "Line timestamp prefix disabled",
    status_reconn_enabled: "Auto-reconnect enabled",
    status_reconn_disabled: "Auto-reconnect disabled",
    status_tx_echo_on: "TX echo enabled (sent commands logged as [TX])",
    status_tx_echo_off: "TX echo disabled",
    status_tx_mode_hex: "TX mode switched to HEX (space/comma separated hex bytes)",
    status_tx_mode_ascii: "TX mode switched to ASCII",
    status_tx_hex_empty: "Enter HEX bytes (e.g. AA 55 01) to send",
    status_break_sent: "Sent 250ms UART Break pulse",
    status_cleared: "Viewport cleared (disk .log file preserved)",
    tx_prefix: "TX: ",
    lines_prefix: "Lines: ",
    filtered_prefix: "Filtered: ",

    ctx_copy: "Copy (Ctrl+C)",
    ctx_copy_with_ts: "Copy with Timestamps",
    ctx_select_all: "Select All (Ctrl+A)",
    ctx_clear_selection: "Clear Selection (Esc)",

    term_ctx_copy: "Copy Selection (Ctrl+Shift+C)",
    term_ctx_paste: "Paste (Ctrl+Shift+V)",
    term_ctx_sync_size: "Sync Size (stty)",
    term_ctx_copy_screen: "Copy Screen",
    term_ctx_clear: "Clear Terminal",
};
