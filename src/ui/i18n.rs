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

    #[cfg(test)]
    pub fn toggle(self) -> Self {
        match self {
            Self::Zh => Self::En,
            Self::En => Self::Zh,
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

/// Set an explicit UI language, sync `gpui-component` locale, and refresh all windows.
pub fn set_lang(next: Language, cx: &mut App) {
    if lang(cx) == next {
        return;
    }
    cx.set_global(AppLanguage(next));
    gpui_kit::component::set_locale(next.locale_code());
    cx.refresh_windows();
}

/// Toggle between Chinese and English, sync `gpui-component` locale, and refresh all windows.
#[cfg(test)]
pub fn toggle(cx: &mut App) {
    let next = lang(cx).toggle();
    set_lang(next, cx);
}

/// Borrow the static string table for a specific language.
pub fn strings_for(lang: Language) -> &'static Strings {
    match lang {
        Language::Zh => &ZH,
        Language::En => &EN,
    }
}

/// Borrow the static string table for the currently active language.
pub fn t(cx: &App) -> &'static Strings {
    strings_for(lang(cx))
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
    pub close_guard_tab_title: &'static str,
    pub close_guard_window_title: &'static str,
    pub close_guard_keep_label: &'static str,
    pub close_guard_confirm_tab_label: &'static str,
    pub close_guard_confirm_win_label: &'static str,
    pub switch_to_light: &'static str,
    pub switch_to_dark: &'static str,
    pub prefs_modal_tooltip: &'static str,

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
    pub mode_hex_label: &'static str,
    pub mode_log_tooltip: &'static str,
    pub mode_term_tooltip: &'static str,
    pub mode_hex_tooltip: &'static str,
    pub hex_header_offset: &'static str,
    pub hex_header_ascii: &'static str,
    pub hex_ctx_copy_hex: &'static str,
    pub hex_ctx_copy_dump: &'static str,
    pub hex_ctx_copy_ascii: &'static str,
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
    pub marker_tooltip: &'static str,
    pub term_marker_tooltip: &'static str,
    pub marker_disabled_tooltip: &'static str,
    pub marker_bar_placeholder: &'static str,
    pub marker_insert_label: &'static str,
    pub marker_prev_tooltip: &'static str,
    pub marker_next_tooltip: &'static str,
    pub marker_close_tooltip: &'static str,
    pub status_marker_tooltip: &'static str,
    pub highlight_tooltip_prefix: &'static str,
    pub highlight_default_label: &'static str,
    pub highlight_off_label: &'static str,
    pub highlight_reload: &'static str,
    pub highlight_open_folder: &'static str,
    pub ts_label: &'static str,
    pub ts_delta_label: &'static str,
    pub ts_on_tooltip: &'static str,
    pub ts_delta_tooltip: &'static str,
    pub ts_off_tooltip: &'static str,
    pub auto_reconn_label: &'static str,
    pub auto_reconn_on_tooltip: &'static str,
    pub auto_reconn_off_tooltip: &'static str,
    pub follow_on_tooltip: &'static str,
    pub follow_off_tooltip: &'static str,
    pub open_logs_tooltip: &'static str,
    pub clear_tooltip: &'static str,
    pub toolbar_more_tooltip: &'static str,
    pub toolbar_search_label: &'static str,
    pub toolbar_marker_label: &'static str,
    pub toolbar_follow_label: &'static str,
    pub toolbar_open_logs_label: &'static str,
    pub toolbar_clear_label: &'static str,

    // Serial framing params bar
    pub data_bits: &'static str,
    pub parity: &'static str,
    pub stop_bits: &'static str,
    pub flow_control: &'static str,
    pub framing_locked_hint: &'static str,
    pub framing_next_hint: &'static str,
    pub dtr_on_tooltip: &'static str,
    pub dtr_off_tooltip: &'static str,
    pub rts_on_tooltip: &'static str,
    pub rts_off_tooltip: &'static str,
    pub rts_hw_flow_tooltip: &'static str,
    pub modem_inputs_tooltip: &'static str,

    // Search bar
    pub search_placeholder: &'static str,
    pub case_on_tooltip: &'static str,
    pub case_off_tooltip: &'static str,
    pub regex_on_tooltip: &'static str,
    pub regex_off_tooltip: &'static str,
    pub filter_label: &'static str,
    pub filter_on_tooltip: &'static str,
    pub filter_off_tooltip: &'static str,
    pub filter_exclude_label: &'static str,
    pub filter_exclude_on_tooltip: &'static str,
    pub filter_exclude_off_tooltip: &'static str,
    pub search_export_label: &'static str,
    pub search_export_tooltip: &'static str,
    pub prev_match_tooltip: &'static str,
    pub next_match_tooltip: &'static str,
    pub regex_err_prefix: &'static str,
    pub scanning: &'static str,
    pub search_enter_hint: &'static str,
    pub term_search_enter_hint: &'static str,
    pub vim_dir_forward_tooltip: &'static str,
    pub vim_dir_backward_tooltip: &'static str,
    pub no_matches: &'static str,
    pub hex_search_placeholder_hex: &'static str,
    pub hex_search_placeholder_ascii: &'static str,
    pub hex_search_mode_hex_tooltip: &'static str,
    pub hex_search_mode_ascii_tooltip: &'static str,
    pub hex_search_err_prefix: &'static str,
    pub hex_search_hint: &'static str,
    pub hex_offset_placeholder: &'static str,
    pub hex_offset_go_label: &'static str,
    pub hex_offset_go_tooltip: &'static str,
    pub hex_header_offset_tooltip: &'static str,

    // TX bar
    pub tx_mode_hex_tooltip: &'static str,
    pub tx_mode_ascii_tooltip: &'static str,
    pub tx_eol_tooltip: &'static str,
    pub tx_crc_tooltip: &'static str,
    pub tx_crc_preview_tooltip: &'static str,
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
    pub tx_repeat_label: &'static str,
    pub tx_repeat_stop_label: &'static str,
    pub tx_repeat_interval_placeholder: &'static str,
    pub tx_repeat_start_tooltip: &'static str,
    pub tx_repeat_stop_tooltip: &'static str,

    // Broadcast TX
    pub bcast_short_label: &'static str,
    pub bcast_send_label: &'static str,
    pub bcast_mode_off: &'static str,
    pub bcast_mode_all_connected: &'static str,
    pub bcast_transferring_tag: &'static str,
    pub bcast_btn_off_tooltip: &'static str,
    pub bcast_btn_on_tooltip: &'static str,
    pub bcast_no_targets_tooltip: &'static str,
    pub bcast_term_banner_tooltip: &'static str,
    pub bcast_term_hint: &'static str,

    // Log viewport & status bar
    pub empty_filtered: &'static str,
    pub empty_excluded: &'static str,
    pub empty_waiting: &'static str,
    pub badge_live: &'static str,
    pub badge_reconn: &'static str,
    pub badge_idle: &'static str,
    pub status_ready: &'static str,
    pub status_ts_enabled: &'static str,
    pub status_ts_delta: &'static str,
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
    pub rx_prefix: &'static str,
    pub tx_prefix: &'static str,
    pub reset_counters_tooltip: &'static str,
    pub status_counters_reset: &'static str,
    pub lines_prefix: &'static str,
    pub filtered_prefix: &'static str,
    pub excluded_prefix: &'static str,
    pub zoom_out_tooltip: &'static str,
    pub zoom_reset_tooltip: &'static str,
    pub zoom_in_tooltip: &'static str,

    // Log context menu & selection
    pub ctx_copy: &'static str,
    pub ctx_copy_with_ts: &'static str,
    pub ctx_insert_marker: &'static str,
    pub ctx_insert_marker_note: &'static str,
    pub ctx_prev_marker: &'static str,
    pub ctx_next_marker: &'static str,
    pub ctx_select_all: &'static str,
    pub ctx_clear_selection: &'static str,

    // Terminal context menu
    pub term_ctx_copy: &'static str,
    pub term_ctx_paste: &'static str,
    pub term_ctx_sync_size: &'static str,
    pub term_ctx_copy_screen: &'static str,
    pub term_ctx_clear: &'static str,

    // Quick Commands right drawer
    pub qc_label: &'static str,
    pub qc_show_tooltip: &'static str,
    pub qc_hide_tooltip: &'static str,
    pub qc_panel_title: &'static str,
    pub qc_add_tooltip: &'static str,
    pub qc_close_tooltip: &'static str,
    pub qc_name_placeholder: &'static str,
    pub qc_payload_ascii_placeholder: &'static str,
    pub qc_payload_hex_placeholder: &'static str,
    pub qc_save_label: &'static str,
    pub qc_cancel_label: &'static str,
    pub qc_empty_title: &'static str,
    pub qc_empty_hint: &'static str,
    pub qc_send_tooltip: &'static str,
    pub qc_fill_tooltip: &'static str,
    pub qc_edit_tooltip: &'static str,
    pub qc_delete_tooltip: &'static str,
    pub qc_not_connected_hint: &'static str,
    pub qc_tab_commands: &'static str,
    pub qc_tab_sequences: &'static str,
    pub qc_tab_triggers: &'static str,
    pub seq_add_tooltip: &'static str,
    pub seq_name_placeholder: &'static str,
    pub seq_step_payload_ascii_ph: &'static str,
    pub seq_step_payload_hex_ph: &'static str,
    pub seq_step_delay_ph: &'static str,
    pub seq_add_step_tooltip: &'static str,
    pub seq_loop_label: &'static str,
    pub seq_once_label: &'static str,
    pub seq_loop_tooltip: &'static str,
    pub seq_empty_title: &'static str,
    pub seq_empty_hint: &'static str,
    pub seq_run_tooltip: &'static str,
    pub seq_stop_tooltip: &'static str,
    pub seq_edit_tooltip: &'static str,
    pub seq_delete_tooltip: &'static str,
    pub seq_steps_unit: &'static str,

    // Auto Triggers (Expect / Auto-Reply / Watchdog Alert)
    pub trg_add_tooltip: &'static str,
    pub trg_armed_label: &'static str,
    pub trg_paused_label: &'static str,
    pub trg_armed_tooltip: &'static str,
    pub trg_paused_tooltip: &'static str,
    pub trg_rearm_label: &'static str,
    pub trg_rearm_tooltip: &'static str,
    pub trg_reset_hits_tooltip: &'static str,
    pub trg_name_placeholder: &'static str,
    pub trg_pattern_placeholder: &'static str,
    pub trg_reply_ascii_ph: &'static str,
    pub trg_reply_hex_ph: &'static str,
    pub trg_delay_label: &'static str,
    pub trg_cooldown_label: &'static str,
    pub trg_oneshot_label: &'static str,
    pub trg_oneshot_tooltip: &'static str,
    pub trg_action_reply: &'static str,
    pub trg_action_alert: &'static str,
    pub trg_action_stop_alert: &'static str,
    pub trg_action_tooltip: &'static str,
    pub trg_empty_title: &'static str,
    pub trg_empty_hint: &'static str,
    pub trg_toggle_tooltip: &'static str,
    pub trg_edit_tooltip: &'static str,
    pub trg_delete_tooltip: &'static str,
    pub trg_done_badge: &'static str,

    // Serial file transfer (Raw paced / ZMODEM auto-trigger / YMODEM / XMODEM)
    pub xfer_label: &'static str,
    pub xfer_tooltip: &'static str,
    pub xfer_not_connected_tooltip: &'static str,
    pub xfer_send_raw: &'static str,
    pub xfer_send_ymodem: &'static str,
    pub xfer_send_xmodem_1k: &'static str,
    pub xfer_send_xmodem: &'static str,
    pub xfer_recv_ymodem: &'static str,
    pub xfer_recv_xmodem: &'static str,
    pub xfer_cancel: &'static str,
    pub xfer_reveal_tooltip: &'static str,
    pub xfer_pick_send_prompt: &'static str,
    pub xfer_pick_raw_prompt: &'static str,
    pub raw_mode_line_label: &'static str,
    pub raw_mode_chunk_label: &'static str,
    pub raw_mode_tooltip: &'static str,
    pub raw_eol_asis_label: &'static str,
    pub raw_eol_tooltip: &'static str,
    pub raw_delay_label: &'static str,
    pub raw_delay_line_unit: &'static str,
    pub raw_delay_chunk_unit: &'static str,
    pub raw_chunk_label: &'static str,
    pub raw_pick_other_tooltip: &'static str,
    pub raw_start_send_label: &'static str,
    pub raw_close_tooltip: &'static str,
    pub xfer_pick_recv_dir_prompt: &'static str,
    pub xfer_auto_rz_prompt: &'static str,
    pub xfer_auto_sz_prompt: &'static str,
    pub xfer_waiting_zmodem_send: &'static str,
    pub xfer_waiting_ymodem_send: &'static str,
    pub xfer_waiting_xmodem_send: &'static str,
    pub xfer_waiting_zmodem_recv: &'static str,
    pub xfer_waiting_ymodem_recv: &'static str,
    pub xfer_waiting_xmodem_recv: &'static str,
    pub xfer_finishing: &'static str,
    pub xfer_completed: &'static str,
    pub xfer_cancelled: &'static str,
    pub xfer_failed: &'static str,
    pub xfer_retries_label: &'static str,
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
    close_guard_tab_title: "断开并关闭当前标签页？",
    close_guard_window_title: "断开正在采集的串口并关闭窗口？",
    close_guard_keep_label: "继续采集",
    close_guard_confirm_tab_label: "断开并关闭标签",
    close_guard_confirm_win_label: "全部断开并退出",
    switch_to_light: "切换浅色主题",
    switch_to_dark: "切换深色主题",
    #[cfg(target_os = "macos")]
    prefs_modal_tooltip: "偏好设置与速查手册 (⌘, / F1)",
    #[cfg(not(target_os = "macos"))]
    prefs_modal_tooltip: "偏好设置与速查手册 (Ctrl+, / F1)",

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
    mode_hex_label: "HEX",
    mode_log_tooltip: "日志模式：全量磁盘落盘、语法高亮、正则搜索与过滤",
    mode_term_tooltip: "交互终端模式：VT100/ANSI 键盘透传（原始日志同步落盘）",
    mode_hex_tooltip: "HEX 接收视图：原始字节 16 进制 + ASCII 对照（O(1) 磁盘 mmap，适合二进制协议与乱码排查）",
    hex_header_offset: "偏移",
    hex_header_ascii: "ASCII",
    #[cfg(target_os = "macos")]
    hex_ctx_copy_hex: "复制 HEX 字节 (⌘C)",
    #[cfg(not(target_os = "macos"))]
    hex_ctx_copy_hex: "复制 HEX 字节 (Ctrl+C)",
    hex_ctx_copy_dump: "复制 HEX + ASCII 转储",
    hex_ctx_copy_ascii: "复制 ASCII 文本",
    #[cfg(target_os = "macos")]
    term_focused_hint: "键盘已聚焦 — 直接输入（Tab / 方向键 / Ctrl+C / ⌘V 粘贴 / ⌘F 搜索）",
    #[cfg(not(target_os = "macos"))]
    term_focused_hint: "键盘已聚焦 — 直接输入（Tab / 方向键 / Ctrl+C / Ctrl+Shift+V 粘贴 / Ctrl+Shift+F 搜索）",
    #[cfg(target_os = "macos")]
    term_unfocused_hint: "点击下方终端区域即可直接键盘输入（原始日志同步落盘，⌘F 搜索）",
    #[cfg(not(target_os = "macos"))]
    term_unfocused_hint: "点击下方终端区域即可直接键盘输入（原始日志同步落盘，Ctrl+Shift+F 搜索）",
    #[cfg(target_os = "macos")]
    term_copy_tooltip: "复制当前终端屏幕文本 (⌘C)",
    #[cfg(not(target_os = "macos"))]
    term_copy_tooltip: "复制当前终端屏幕文本 (Ctrl+Shift+C)",
    term_copied_status: "已复制终端屏幕内容到剪贴板",
    term_sync_size_label: "同步尺寸",
    term_sync_size_tooltip: "点击发送 stty rows/cols 同步终端窗口尺寸到远端 Linux（串口无法自动通知缩放）",
    term_sync_size_dirty_tooltip: "窗口尺寸已变化 — 点击发送 stty rows/cols 同步到远端 Linux，避免 apt/vim 错位",
    #[cfg(target_os = "macos")]
    search_hide_tooltip: "隐藏搜索栏 (⌘F / Esc)",
    #[cfg(not(target_os = "macos"))]
    search_hide_tooltip: "隐藏搜索栏 (Ctrl+F / Esc)",
    #[cfg(target_os = "macos")]
    search_show_tooltip: "显示搜索与过滤栏 (⌘F / ? 或按钮)",
    #[cfg(not(target_os = "macos"))]
    search_show_tooltip: "显示搜索与过滤栏 (Ctrl+F / ? 或按钮)",
    #[cfg(target_os = "macos")]
    term_search_hide_tooltip: "隐藏终端搜索栏 (⌘F / Esc)",
    #[cfg(not(target_os = "macos"))]
    term_search_hide_tooltip: "隐藏终端搜索栏 (Ctrl+Shift+F / Esc)",
    #[cfg(target_os = "macos")]
    term_search_show_tooltip: "显示终端搜索栏 (⌘F)",
    #[cfg(not(target_os = "macos"))]
    term_search_show_tooltip: "显示终端搜索栏 (Ctrl+Shift+F)",
    #[cfg(target_os = "macos")]
    marker_tooltip: "插入调试打标 (`⌘M`；`Shift+点击` 或 `右键` 输入备注；按 `[` `]` 跳转)",
    #[cfg(not(target_os = "macos"))]
    marker_tooltip: "插入调试打标 (`Ctrl+M`；`Shift+点击` 或 `右键` 输入备注；按 `[` `]` 跳转)",
    #[cfg(target_os = "macos")]
    term_marker_tooltip: "插入调试打标到日志 (`⌘⇧M`；`Shift+点击` 或 `右键` 输入备注)",
    #[cfg(not(target_os = "macos"))]
    term_marker_tooltip: "插入调试打标到日志 (`Ctrl+Shift+M`；`Shift+点击` 或 `右键` 输入备注)",
    marker_disabled_tooltip: "请先连接串口开始采集后再插入调试打标",
    marker_bar_placeholder: "输入打标备注（可选，回车立即插入标记，Esc 关闭）…",
    marker_insert_label: "打标",
    marker_prev_tooltip: "跳转到上一个标记 `[`",
    marker_next_tooltip: "跳转到下一个标记 `]`",
    marker_close_tooltip: "关闭打标栏 (`Esc`)",
    status_marker_tooltip: "点击跳到下一个标记（`Shift+点击` 上一个；日志视图按 `[` `]` 快速跳转）",
    highlight_tooltip_prefix: "语法高亮规则",
    highlight_default_label: "默认",
    highlight_off_label: "关闭",
    highlight_reload: "重载规则",
    highlight_open_folder: "打开规则目录…",
    ts_label: "时间戳",
    ts_delta_label: "Δt",
    ts_on_tooltip: "时间戳：绝对时间 (HH:MM:SS.mmm) — 点击切换为行间耗时 Δt",
    ts_delta_tooltip: "时间戳：相对上一行耗时 (Δt，≥1s 黄色 / ≥5s 红色高亮) — 点击关闭时间戳",
    ts_off_tooltip: "时间戳：已关闭（隐藏时间列）— 点击切换为绝对时间",
    auto_reconn_label: "重连",
    auto_reconn_on_tooltip: "拔线自动重连：已开启",
    auto_reconn_off_tooltip: "拔线自动重连：已关闭",
    follow_on_tooltip: "自动滚底跟随：已开启",
    follow_off_tooltip: "自动滚底跟随：已暂停",
    open_logs_tooltip: "打开日志落盘目录",
    clear_tooltip: "清空当前视口（磁盘 .log 完整保留）",
    toolbar_more_tooltip: "更多工具",
    toolbar_search_label: "搜索",
    toolbar_marker_label: "插入打标",
    toolbar_follow_label: "自动滚底",
    toolbar_open_logs_label: "打开日志目录",
    toolbar_clear_label: "清空视口",

    data_bits: "数据位",
    parity: "校验位",
    stop_bits: "停止位",
    flow_control: "流控",
    framing_locked_hint: "断开连接后可修改串口参数",
    framing_next_hint: "下次连接生效",
    dtr_on_tooltip: "DTR（数据终端就绪）：高电平 — 点击拉低（可用于 USB-CDC / 板卡复位控制）",
    dtr_off_tooltip: "DTR（数据终端就绪）：低电平 — 点击拉高（断开时预设可避免打开串口触发板卡复位）",
    rts_on_tooltip: "RTS（请求发送）：高电平 — 点击拉低（可用于复位/Boot 引脚或外设控制）",
    rts_off_tooltip: "RTS（请求发送）：低电平 — 点击拉高",
    rts_hw_flow_tooltip: "RTS 当前由 RTS/CTS 硬件流控自动托管，无法手动切换",
    modem_inputs_tooltip: "串口输入信号实时监测：CTS（允许发送）/ DSR（设备就绪）/ DCD（载波）/ RI（振铃）",

    search_placeholder: "搜索关键词或正则表达式…",
    case_on_tooltip: "区分大小写：已开启 (SIMD memchr)",
    case_off_tooltip: "区分大小写：已关闭",
    regex_on_tooltip: "正则模式：已开启",
    regex_off_tooltip: "正则模式：已关闭",
    filter_label: "过滤",
    #[cfg(target_os = "macos")]
    filter_on_tooltip: "过滤视图：仅显示命中行 (⌥F)",
    #[cfg(not(target_os = "macos"))]
    filter_on_tooltip: "过滤视图：仅显示命中行 (Alt+F)",
    #[cfg(target_os = "macos")]
    filter_off_tooltip: "过滤视图：点击或按 ⌥F 仅显示命中行",
    #[cfg(not(target_os = "macos"))]
    filter_off_tooltip: "过滤视图：点击或按 Alt+F 仅显示命中行",
    filter_exclude_label: "排除",
    #[cfg(target_os = "macos")]
    filter_exclude_on_tooltip: "反向排除：已隐藏所有命中行，再次点击恢复 (⌥⇧F)",
    #[cfg(not(target_os = "macos"))]
    filter_exclude_on_tooltip: "反向排除：已隐藏所有命中行，再次点击恢复 (Alt+Shift+F)",
    #[cfg(target_os = "macos")]
    filter_exclude_off_tooltip: "反向排除：一键隐藏心跳/噪音等命中行 (⌥⇧F)",
    #[cfg(not(target_os = "macos"))]
    filter_exclude_off_tooltip: "反向排除：一键隐藏心跳/噪音等命中行 (Alt+Shift+F)",
    search_export_label: "导出",
    search_export_tooltip: "将当前所有匹配/过滤行导出为 .log 文件",
    prev_match_tooltip: "上一条匹配 (Shift+Enter)",
    next_match_tooltip: "下一条匹配 (Enter)",
    regex_err_prefix: "正则错误: ",
    scanning: "扫描中…",
    #[cfg(target_os = "macos")]
    search_enter_hint: "/ ? 搜索 · n / N 跳转 · v 选区 · y / ⌘C 复制",
    #[cfg(not(target_os = "macos"))]
    search_enter_hint: "/ ? 搜索 · n / N 跳转 · v 选区 · y / Ctrl+C 复制",
    term_search_enter_hint: "Enter 下一条 · Shift+Enter 上一条 · Esc 退出",
    vim_dir_forward_tooltip: "Vim 向前搜索 (/) — 回车确认后按 n 向下 / N 向上切换，点击切换方向",
    vim_dir_backward_tooltip: "Vim 向后搜索 (?) — 回车确认后按 n 向上 / N 向下切换，点击切换方向",
    no_matches: "无匹配",
    hex_search_placeholder_hex: "搜索 HEX 字节（如 AA 55 / AA ?? 01）…",
    hex_search_placeholder_ascii: "搜索 ASCII 字节流…",
    hex_search_mode_hex_tooltip: "当前为 HEX 字节搜索（支持 ?? 单字节通配符），点击切换 ASCII 字节搜索",
    hex_search_mode_ascii_tooltip: "当前为 ASCII 字节流搜索，点击切换 HEX 十六进制字节搜索",
    hex_search_err_prefix: "格式错误: ",
    #[cfg(target_os = "macos")]
    hex_search_hint: "/ ? 搜索 · Enter 后 n / N 跳转 · v 选区 · y / Y 复制 · ⌘G 跳偏移",
    #[cfg(not(target_os = "macos"))]
    hex_search_hint: "/ ? 搜索 · Enter 后 n / N 跳转 · v 选区 · y / Y 复制 · Ctrl+G 跳偏移",
    hex_offset_placeholder: "偏移 0x / #十进制 / %",
    hex_offset_go_label: "跳转",
    #[cfg(target_os = "macos")]
    hex_offset_go_tooltip: "跳转到指定字节偏移 (⌘G)：默认十六进制 (1A0 / 0x1A0)，支持 #十进制、50%、+0x10 / -0x10",
    #[cfg(not(target_os = "macos"))]
    hex_offset_go_tooltip: "跳转到指定字节偏移 (Ctrl+G)：默认十六进制 (1A0 / 0x1A0)，支持 #十进制、50%、+0x10 / -0x10",
    #[cfg(target_os = "macos")]
    hex_header_offset_tooltip: "点击或按 ⌘G 跳转到指定字节偏移量",
    #[cfg(not(target_os = "macos"))]
    hex_header_offset_tooltip: "点击或按 Ctrl+G 跳转到指定字节偏移量",

    tx_mode_hex_tooltip: "HEX 十六进制发送模式（如 AA 55 01 0F），点击切回 ASCII",
    tx_mode_ascii_tooltip: "ASCII 文本发送模式，点击切换 HEX 用于 CPLD / 二进制协议调试",
    tx_eol_tooltip: "ASCII 发送追加行尾符（点击循环切换 CRLF / LF / CR / None）",
    tx_crc_tooltip: "HEX 发送自动追加 CRC / 校验和（Modbus / CCITT / Sum8 / XOR8 / CRC32）",
    tx_crc_preview_tooltip: "当前 HEX 输入发送时将自动追加的校验字节",
    tx_echo_label: "回显",
    tx_echo_on_tooltip: "将发送内容以 [TX] 记录到日志：已开启",
    tx_echo_off_tooltip: "将发送内容以 [TX] 记录到日志：已关闭",
    tx_hist_prev_tooltip: "上一条历史命令",
    tx_hist_next_tooltip: "下一条历史命令",
    tx_send_label: "发送",
    #[cfg(target_os = "macos")]
    tx_send_ready_tooltip: "发送数据 (Enter / ⌘Enter)",
    #[cfg(not(target_os = "macos"))]
    tx_send_ready_tooltip: "发送数据 (Enter / Ctrl+Enter)",
    #[cfg(target_os = "macos")]
    tx_send_multiline_tooltip: "发送多行数据 (⌘Enter)",
    #[cfg(not(target_os = "macos"))]
    tx_send_multiline_tooltip: "发送多行数据 (Ctrl+Enter)",
    tx_send_disabled_tooltip: "请先连接串口后再发送",
    tx_expand_tooltip: "展开多行输入框（也可拖拽顶部边框自由调高）",
    tx_collapse_tooltip: "收起为单行输入框",
    tx_break_tooltip: "发送 250ms 硬件 UART Break 信号",
    tx_repeat_label: "定时",
    tx_repeat_stop_label: "停止",
    tx_repeat_interval_placeholder: "ms",
    tx_repeat_start_tooltip: "按设定毫秒间隔定时循环发送当前内容（50–3600000 ms）",
    tx_repeat_stop_tooltip: "停止定时循环发送",

    bcast_short_label: "广播",
    bcast_send_label: "广播",
    bcast_mode_off: "关闭广播（仅当前标签）",
    bcast_mode_all_connected: "全部已连接串口",
    bcast_transferring_tag: "传输中·跳过",
    #[cfg(target_os = "macos")]
    bcast_btn_off_tooltip: "多标签广播发送：关闭 — 点击选择目标串口或按 ⌘⇧B 快速开关",
    #[cfg(not(target_os = "macos"))]
    bcast_btn_off_tooltip: "多标签广播发送：关闭 — 点击选择目标串口或按 Ctrl+Shift+B 快速开关",
    #[cfg(target_os = "macos")]
    bcast_btn_on_tooltip: "多标签广播已开启 — 发送栏 / 快捷命令 / Break / 终端输入将同步到目标串口（⌘⇧B 快速关闭）",
    #[cfg(not(target_os = "macos"))]
    bcast_btn_on_tooltip: "多标签广播已开启 — 发送栏 / 快捷命令 / Break / 终端输入将同步到目标串口（Ctrl+Shift+B 快速关闭）",
    bcast_no_targets_tooltip: "当前没有可用的已连接广播目标串口（传输中的串口会自动跳过）",
    bcast_term_banner_tooltip: "点击立即关闭多标签广播发送",
    bcast_term_hint: "广播模式已开启 — 键盘输入与粘贴将同步发送到所有选中的已连接串口",

    empty_filtered: "当前过滤条件下无匹配日志。",
    empty_excluded: "所有日志行均已被反向排除过滤隐藏。",
    empty_waiting: "等待串口数据…",
    badge_live: "已连接",
    badge_reconn: "重连中",
    badge_idle: "未连接",
    status_ready: "就绪 — 选择串口后点击“连接”开始采集与发送",
    status_ts_enabled: "时间戳已切换为绝对时间 (HH:MM:SS.mmm)",
    status_ts_delta: "时间戳已切换为相对行间耗时 (Δt)",
    status_ts_disabled: "已关闭时间戳（隐藏时间列，原始串口行）",
    status_reconn_enabled: "已开启断线自动重连（每秒重试）",
    status_reconn_disabled: "已关闭断线自动重连",
    status_tx_echo_on: "已开启发送回显（日志中标记为 [TX]）",
    status_tx_echo_off: "已关闭发送回显",
    status_tx_mode_hex: "发送模式已切换为 HEX（支持空格/逗号分隔十六进制字节）",
    status_tx_mode_ascii: "发送模式已切换为 ASCII",
    status_tx_hex_empty: "请输入要发送的 HEX 字节（如 AA 55 01）",
    status_break_sent: "已发送 250ms UART Break 信号",
    status_cleared: "已清空当前视口（磁盘 .log 文件完整保留）",
    rx_prefix: "接收: ",
    tx_prefix: "发送: ",
    reset_counters_tooltip: "点击清零接收 / 发送字节计数（不影响日志）",
    status_counters_reset: "已清零接收 / 发送字节计数",
    lines_prefix: "行数: ",
    filtered_prefix: "过滤: ",
    excluded_prefix: "排除后: ",
    #[cfg(target_os = "macos")]
    zoom_out_tooltip: "缩小字号 (⌘- / ⌘+滚轮)",
    #[cfg(not(target_os = "macos"))]
    zoom_out_tooltip: "缩小字号 (Ctrl+- / Ctrl+滚轮)",
    #[cfg(target_os = "macos")]
    zoom_reset_tooltip: "重置默认字号 12px (⌘0)",
    #[cfg(not(target_os = "macos"))]
    zoom_reset_tooltip: "重置默认字号 12px (Ctrl+0)",
    #[cfg(target_os = "macos")]
    zoom_in_tooltip: "放大字号 (⌘+ / ⌘+滚轮)",
    #[cfg(not(target_os = "macos"))]
    zoom_in_tooltip: "放大字号 (Ctrl++ / Ctrl+滚轮)",

    #[cfg(target_os = "macos")]
    ctx_copy: "复制 (⌘C)",
    #[cfg(not(target_os = "macos"))]
    ctx_copy: "复制 (Ctrl+C)",
    ctx_copy_with_ts: "复制（含时间戳）",
    #[cfg(target_os = "macos")]
    ctx_insert_marker: "插入调试打标 (⌘M)",
    #[cfg(not(target_os = "macos"))]
    ctx_insert_marker: "插入调试打标 (Ctrl+M)",
    #[cfg(target_os = "macos")]
    ctx_insert_marker_note: "插入带备注打标… (⌘⇧M)",
    #[cfg(not(target_os = "macos"))]
    ctx_insert_marker_note: "插入带备注打标… (Ctrl+Shift+M)",
    ctx_prev_marker: "上一个标记 ([)",
    ctx_next_marker: "下一个标记 (])",
    #[cfg(target_os = "macos")]
    ctx_select_all: "全选 (⌘A)",
    #[cfg(not(target_os = "macos"))]
    ctx_select_all: "全选 (Ctrl+A)",
    ctx_clear_selection: "取消选择 (Esc)",

    #[cfg(target_os = "macos")]
    term_ctx_copy: "复制选中 (⌘C)",
    #[cfg(not(target_os = "macos"))]
    term_ctx_copy: "复制选中 (Ctrl+Shift+C)",
    #[cfg(target_os = "macos")]
    term_ctx_paste: "粘贴 (⌘V)",
    #[cfg(not(target_os = "macos"))]
    term_ctx_paste: "粘贴 (Ctrl+Shift+V)",
    term_ctx_sync_size: "同步终端尺寸 (stty)",
    term_ctx_copy_screen: "复制当前屏幕",
    term_ctx_clear: "清空终端",

    qc_label: "快捷",
    #[cfg(target_os = "macos")]
    qc_show_tooltip: "显示右侧快捷命令面板 (⌘⇧K)",
    #[cfg(not(target_os = "macos"))]
    qc_show_tooltip: "显示右侧快捷命令面板 (Ctrl+Shift+K)",
    #[cfg(target_os = "macos")]
    qc_hide_tooltip: "隐藏右侧快捷命令面板 (⌘⇧K)",
    #[cfg(not(target_os = "macos"))]
    qc_hide_tooltip: "隐藏右侧快捷命令面板 (Ctrl+Shift+K)",
    qc_panel_title: "快捷命令",
    qc_add_tooltip: "新增快捷命令",
    #[cfg(target_os = "macos")]
    qc_close_tooltip: "收起快捷命令面板 (⌘⇧K)",
    #[cfg(not(target_os = "macos"))]
    qc_close_tooltip: "收起快捷命令面板 (Ctrl+Shift+K)",
    qc_name_placeholder: "名称（可选，如 重启 / 查看温度）",
    qc_payload_ascii_placeholder: "命令内容（ASCII）…",
    qc_payload_hex_placeholder: "HEX 字节，如 AA 55 01 0F…",
    qc_save_label: "保存",
    qc_cancel_label: "取消",
    qc_empty_title: "暂无快捷命令",
    qc_empty_hint: "点击右上角 + 添加常用 ASCII / HEX 指令，一键发送或填入发送框",
    qc_send_tooltip: "点击立即发送（未连接时自动填入发送框）",
    qc_fill_tooltip: "填入底部发送框",
    qc_edit_tooltip: "编辑命令",
    qc_delete_tooltip: "删除命令",
    qc_not_connected_hint: "未连接串口 — 已将命令填入底部发送框",
    qc_tab_commands: "单条",
    qc_tab_sequences: "序列",
    qc_tab_triggers: "触发",
    seq_add_tooltip: "新建命令序列",
    seq_name_placeholder: "序列名称（如 登录查温 / 压测流程）",
    seq_step_payload_ascii_ph: "步骤命令 (ASCII)…",
    seq_step_payload_hex_ph: "步骤 HEX，如 AA 55 01…",
    seq_step_delay_ph: "ms",
    seq_add_step_tooltip: "添加到步骤列表 (Enter)",
    seq_loop_label: "循环 ∞",
    seq_once_label: "单次 1×",
    seq_loop_tooltip: "切换执行方式：单次执行 (1×) 或无限循环 (∞)",
    seq_empty_title: "暂无命令序列",
    seq_empty_hint: "点击右上角 + 编排多步骤定时命令序列，支持单次或循环执行",
    seq_run_tooltip: "开始执行命令序列",
    seq_stop_tooltip: "停止正在执行的序列",
    seq_edit_tooltip: "编辑序列",
    seq_delete_tooltip: "删除序列",
    seq_steps_unit: "步",

    trg_add_tooltip: "新建自动触发规则",
    trg_armed_label: "触发就绪",
    trg_paused_label: "触发已暂停",
    trg_armed_tooltip: "自动触发器正在监听串口输出 — 点击临时暂停全部规则",
    trg_paused_tooltip: "自动触发器已暂停 — 点击恢复监听",
    trg_rearm_label: "重置单次",
    trg_rearm_tooltip: "重新武装所有已触发的单次 (1×) 规则",
    trg_reset_hits_tooltip: "清零本次会话触发计数",
    trg_name_placeholder: "规则名称（如 自动登录 / 进 U-Boot / Panic 告警）",
    trg_pattern_placeholder: "匹配关键词或正则（如 login: / Hit any key / Kernel panic）",
    trg_reply_ascii_ph: "自动回复内容 (ASCII，留空+CRLF 可发回车)…",
    trg_reply_hex_ph: "自动回复 HEX 字节，如 AA 55 01…",
    trg_delay_label: "延时",
    trg_cooldown_label: "冷却",
    trg_oneshot_label: "单次 1×",
    trg_oneshot_tooltip: "单次触发：本次连接命中一次后自动停用，下次重连自动恢复",
    trg_action_reply: "自动回复",
    trg_action_alert: "仅告警",
    trg_action_stop_alert: "告警并停发",
    trg_action_tooltip: "点击切换命中动作：自动回复 / 仅告警提醒 / 告警并停止定时发送与序列",
    trg_empty_title: "暂无自动触发规则",
    trg_empty_hint: "点击右上角 + 创建自动应答（如 login: → root）或异常告警（如 Kernel panic）",
    trg_toggle_tooltip: "点击启用/停用此规则",
    trg_edit_tooltip: "编辑触发规则",
    trg_delete_tooltip: "删除触发规则",
    trg_done_badge: "已触发",

    xfer_label: "传文件",
    xfer_tooltip: "串口文件传输（发送原始文件带延时 / YMODEM / XMODEM / 终端 rz·sz 自动 ZMODEM）",
    xfer_not_connected_tooltip: "请先连接串口后再传输文件",
    xfer_send_raw: "发送原始文件（带延时）…",
    xfer_send_ymodem: "发送文件 (YMODEM)",
    xfer_send_xmodem_1k: "发送文件 (XMODEM-1K)",
    xfer_send_xmodem: "发送文件 (XMODEM-128)",
    xfer_recv_ymodem: "接收文件 (YMODEM)",
    xfer_recv_xmodem: "接收文件 (XMODEM)",
    xfer_cancel: "取消传输",
    xfer_reveal_tooltip: "在文件管理器中定位已接收的文件",
    xfer_pick_send_prompt: "选择要通过串口发送的文件",
    xfer_pick_raw_prompt: "选择要直接灌入串口的脚本或原始二进制文件",
    raw_mode_line_label: "逐行脚本",
    raw_mode_chunk_label: "定长分块",
    raw_mode_tooltip: "点击切换：逐行文本模式（适合 U-Boot / CLI / AT 脚本）或定长字节分块（适合 .bin 二进制帧）",
    raw_eol_asis_label: "原样",
    raw_eol_tooltip: "点击切换逐行发送行尾符：保持文件原样 / CRLF / LF / CR",
    raw_delay_label: "延时",
    raw_delay_line_unit: "ms/行",
    raw_delay_chunk_unit: "ms/包",
    raw_chunk_label: "包长",
    raw_pick_other_tooltip: "点击重新选择要发送的文件",
    raw_start_send_label: "开始发送",
    raw_close_tooltip: "取消并关闭原始文件发送栏 (`Esc`)",
    xfer_pick_recv_dir_prompt: "选择接收文件的保存目录",
    xfer_auto_rz_prompt: "检测到远端 ZMODEM (rz) — 选择要发送的文件",
    xfer_auto_sz_prompt: "检测到远端 ZMODEM (sz) — 选择保存目录",
    xfer_waiting_zmodem_send: "等待远端 ZMODEM 接收就绪（请在远端运行 rz）…",
    xfer_waiting_ymodem_send: "等待远端就绪（请在远端运行 rb 或 loady）…",
    xfer_waiting_xmodem_send: "等待远端就绪（请在远端运行 rx <文件名> 或 loadx）…",
    xfer_waiting_zmodem_recv: "等待远端 ZMODEM 发送（请在远端运行 sz <文件名>）…",
    xfer_waiting_ymodem_recv: "等待远端发送（请在远端运行 sb <文件名>）…",
    xfer_waiting_xmodem_recv: "等待远端发送（请在远端运行 sx <文件名>）…",
    xfer_finishing: "正在收尾校验…",
    xfer_completed: "传输完成",
    xfer_cancelled: "已取消",
    xfer_failed: "传输失败",
    xfer_retries_label: "重试",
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
    close_guard_tab_title: "Disconnect and close this tab?",
    close_guard_window_title: "Disconnect active sessions and close?",
    close_guard_keep_label: "Keep Capturing",
    close_guard_confirm_tab_label: "Disconnect & Close Tab",
    close_guard_confirm_win_label: "Disconnect All & Exit",
    switch_to_light: "Switch to Light Theme",
    switch_to_dark: "Switch to Dark Theme",
    #[cfg(target_os = "macos")]
    prefs_modal_tooltip: "Preferences & Shortcuts (⌘, / F1)",
    #[cfg(not(target_os = "macos"))]
    prefs_modal_tooltip: "Preferences & Shortcuts (Ctrl+, / F1)",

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
    mode_hex_label: "HEX",
    mode_log_tooltip: "Log Mode: disk-backed capture, highlighting, regex search & filter",
    mode_term_tooltip: "Terminal Mode: interactive VT100/ANSI console (raw log still persisted)",
    mode_hex_tooltip: "HEX Receive View: raw byte hex + ASCII dump (O(1) disk mmap for binary protocols)",
    hex_header_offset: "Offset",
    hex_header_ascii: "ASCII",
    #[cfg(target_os = "macos")]
    hex_ctx_copy_hex: "Copy HEX Bytes (⌘C)",
    #[cfg(not(target_os = "macos"))]
    hex_ctx_copy_hex: "Copy HEX Bytes (Ctrl+C)",
    hex_ctx_copy_dump: "Copy Hex + ASCII Dump",
    hex_ctx_copy_ascii: "Copy ASCII Text",
    #[cfg(target_os = "macos")]
    term_focused_hint: "Keyboard active — type directly (Tab / Arrows / Ctrl+C / ⌘V paste / ⌘F search)",
    #[cfg(not(target_os = "macos"))]
    term_focused_hint: "Keyboard active — type directly (Tab / Arrows / Ctrl+C / Ctrl+Shift+V paste / Ctrl+Shift+F search)",
    #[cfg(target_os = "macos")]
    term_unfocused_hint: "Click terminal area below to type directly (raw log captured to disk, ⌘F search)",
    #[cfg(not(target_os = "macos"))]
    term_unfocused_hint: "Click terminal area below to type directly (raw log captured to disk, Ctrl+Shift+F search)",
    #[cfg(target_os = "macos")]
    term_copy_tooltip: "Copy active terminal screen text (⌘C)",
    #[cfg(not(target_os = "macos"))]
    term_copy_tooltip: "Copy active terminal screen text (Ctrl+Shift+C)",
    term_copied_status: "Copied terminal screen to clipboard",
    term_sync_size_label: "Sync",
    term_sync_size_tooltip: "Click to send `stty rows/cols` to sync viewport size with remote Linux shell (UART has no SIGWINCH)",
    term_sync_size_dirty_tooltip: "Viewport resized — click to send `stty rows/cols` so apt/vim/top align to the bottom",
    #[cfg(target_os = "macos")]
    search_hide_tooltip: "Hide search bar (⌘F / Esc)",
    #[cfg(not(target_os = "macos"))]
    search_hide_tooltip: "Hide search bar (Ctrl+F / Esc)",
    #[cfg(target_os = "macos")]
    search_show_tooltip: "Show search & filter bar (⌘F, /, or ?)",
    #[cfg(not(target_os = "macos"))]
    search_show_tooltip: "Show search & filter bar (Ctrl+F, /, or ?)",
    #[cfg(target_os = "macos")]
    term_search_hide_tooltip: "Hide terminal search bar (⌘F / Esc)",
    #[cfg(not(target_os = "macos"))]
    term_search_hide_tooltip: "Hide terminal search bar (Ctrl+Shift+F / Esc)",
    #[cfg(target_os = "macos")]
    term_search_show_tooltip: "Show terminal search bar (⌘F)",
    #[cfg(not(target_os = "macos"))]
    term_search_show_tooltip: "Show terminal search bar (Ctrl+Shift+F)",
    #[cfg(target_os = "macos")]
    marker_tooltip: "Insert timeline marker (`⌘M`; `Shift+Click` or `Right-Click` for note; press `[` `]` to jump)",
    #[cfg(not(target_os = "macos"))]
    marker_tooltip: "Insert timeline marker (`Ctrl+M`; `Shift+Click` or `Right-Click` for note; press `[` `]` to jump)",
    #[cfg(target_os = "macos")]
    term_marker_tooltip: "Insert timeline marker into log (`⌘⇧M`; `Shift+Click` or `Right-Click` for note)",
    #[cfg(not(target_os = "macos"))]
    term_marker_tooltip: "Insert timeline marker into log (`Ctrl+Shift+M`; `Shift+Click` or `Right-Click` for note)",
    marker_disabled_tooltip: "Connect to a serial port first before inserting markers",
    marker_bar_placeholder: "Marker note (optional — Enter to insert, Esc to close)…",
    marker_insert_label: "Mark",
    marker_prev_tooltip: "Jump to previous marker `[`",
    marker_next_tooltip: "Jump to next marker `]`",
    marker_close_tooltip: "Close marker bar (`Esc`)",
    status_marker_tooltip: "Click for next marker (`Shift+Click` previous; press `[` `]` in Log view)",
    highlight_tooltip_prefix: "Highlight Rules",
    highlight_default_label: "Default",
    highlight_off_label: "Off",
    highlight_reload: "Reload Rules",
    highlight_open_folder: "Open Rules Folder…",
    ts_label: "TS",
    ts_delta_label: "Δt",
    ts_on_tooltip: "Timestamps: Absolute (HH:MM:SS.mmm) — click to switch to line-to-line Δt",
    ts_delta_tooltip: "Timestamps: Relative Δt between lines (≥1s warn / ≥5s danger) — click to turn OFF",
    ts_off_tooltip: "Timestamps: OFF (gutter hidden) — click to switch to Absolute",
    auto_reconn_label: "Auto",
    auto_reconn_on_tooltip: "Auto-reconnect on cable unplug: ON",
    auto_reconn_off_tooltip: "Auto-reconnect on cable unplug: OFF",
    follow_on_tooltip: "Follow tail: ON",
    follow_off_tooltip: "Follow tail: OFF",
    open_logs_tooltip: "Open logs folder",
    clear_tooltip: "Clear viewport (disk .log preserved)",
    toolbar_more_tooltip: "More tools",
    toolbar_search_label: "Search",
    toolbar_marker_label: "Insert Marker",
    toolbar_follow_label: "Follow Tail",
    toolbar_open_logs_label: "Open Logs Folder",
    toolbar_clear_label: "Clear Viewport",

    data_bits: "Data",
    parity: "Parity",
    stop_bits: "Stop",
    flow_control: "Flow",
    framing_locked_hint: "Disconnect to edit UART framing",
    framing_next_hint: "Applies on next Connect",
    dtr_on_tooltip: "DTR (Data Terminal Ready): HIGH — click to deassert (useful for USB-CDC / board reset)",
    dtr_off_tooltip: "DTR (Data Terminal Ready): LOW — click to assert (preset before Connect to avoid auto-reset)",
    rts_on_tooltip: "RTS (Request To Send): HIGH — click to deassert (useful for reset/boot or fixture control)",
    rts_off_tooltip: "RTS (Request To Send): LOW — click to assert",
    rts_hw_flow_tooltip: "RTS is automatically managed by RTS/CTS hardware flow control",
    modem_inputs_tooltip: "Live modem input lines: CTS (Clear To Send) / DSR (Data Set Ready) / DCD (Carrier) / RI (Ring)",

    search_placeholder: "Search keyword or regex…",
    case_on_tooltip: "Case sensitive: ON (SIMD memchr)",
    case_off_tooltip: "Case sensitive: OFF",
    regex_on_tooltip: "Regex mode: ON",
    regex_off_tooltip: "Regex mode: OFF",
    filter_label: "Filter",
    #[cfg(target_os = "macos")]
    filter_on_tooltip: "Filter View: showing ONLY matched lines (⌥F)",
    #[cfg(not(target_os = "macos"))]
    filter_on_tooltip: "Filter View: showing ONLY matched lines (Alt+F)",
    #[cfg(target_os = "macos")]
    filter_off_tooltip: "Filter View: show only matched lines (⌥F)",
    #[cfg(not(target_os = "macos"))]
    filter_off_tooltip: "Filter View: show only matched lines (Alt+F)",
    filter_exclude_label: "Exclude",
    #[cfg(target_os = "macos")]
    filter_exclude_on_tooltip: "Exclude Filter: hiding matched lines — click again to show all (⌥⇧F)",
    #[cfg(not(target_os = "macos"))]
    filter_exclude_on_tooltip: "Exclude Filter: hiding matched lines — click again to show all (Alt+Shift+F)",
    #[cfg(target_os = "macos")]
    filter_exclude_off_tooltip: "Exclude Filter: hide noisy/heartbeat matching lines (⌥⇧F)",
    #[cfg(not(target_os = "macos"))]
    filter_exclude_off_tooltip: "Exclude Filter: hide noisy/heartbeat matching lines (Alt+Shift+F)",
    search_export_label: "Export",
    search_export_tooltip: "Export all matched / filtered lines to a .log file",
    prev_match_tooltip: "Previous match (Shift+Enter)",
    next_match_tooltip: "Next match (Enter)",
    regex_err_prefix: "Regex err: ",
    scanning: "Scanning…",
    #[cfg(target_os = "macos")]
    search_enter_hint: "/ ? search · n / N nav · v visual · y / ⌘C copy",
    #[cfg(not(target_os = "macos"))]
    search_enter_hint: "/ ? search · n / N nav · v visual · y / Ctrl+C copy",
    term_search_enter_hint: "Enter next · Shift+Enter prev · Esc close",
    vim_dir_forward_tooltip: "Vim forward search (/) — press Enter then n (next) / N (prev); click to flip",
    vim_dir_backward_tooltip: "Vim backward search (?) — press Enter then n (prev) / N (next); click to flip",
    no_matches: "0 matches",
    hex_search_placeholder_hex: "Search HEX bytes (e.g. AA 55 / AA ?? 01)…",
    hex_search_placeholder_ascii: "Search ASCII bytes…",
    hex_search_mode_hex_tooltip: "HEX byte search (supports ?? single-byte wildcards) — click to switch to ASCII",
    hex_search_mode_ascii_tooltip: "ASCII byte search — click to switch to HEX byte pattern",
    hex_search_err_prefix: "Pattern err: ",
    #[cfg(target_os = "macos")]
    hex_search_hint: "/ ? search · Enter then n / N · v visual · y / Y yank · ⌘G offset",
    #[cfg(not(target_os = "macos"))]
    hex_search_hint: "/ ? search · Enter then n / N · v visual · y / Y yank · Ctrl+G offset",
    hex_offset_placeholder: "Offset 0x / #dec / %",
    hex_offset_go_label: "Go",
    #[cfg(target_os = "macos")]
    hex_offset_go_tooltip: "Jump to byte offset (⌘G): hex by default (1A0 / 0x1A0), or #dec, 50%, +0x10 / -0x10",
    #[cfg(not(target_os = "macos"))]
    hex_offset_go_tooltip: "Jump to byte offset (Ctrl+G): hex by default (1A0 / 0x1A0), or #dec, 50%, +0x10 / -0x10",
    #[cfg(target_os = "macos")]
    hex_header_offset_tooltip: "Click or press ⌘G to jump to a byte offset",
    #[cfg(not(target_os = "macos"))]
    hex_header_offset_tooltip: "Click or press Ctrl+G to jump to a byte offset",

    tx_mode_hex_tooltip: "HEX transmit mode (e.g. AA 55 01 0F) — click to switch to ASCII",
    tx_mode_ascii_tooltip: "ASCII transmit mode — click to switch to HEX for CPLD/binary commands",
    tx_eol_tooltip: "Line ending appended to ASCII send (click to cycle CRLF / LF / CR / None)",
    tx_crc_tooltip: "Auto-append CRC / checksum bytes when sending HEX (Modbus / CCITT / Sum8 / XOR8 / CRC32)",
    tx_crc_preview_tooltip: "Checksum bytes automatically appended when transmitting the current HEX payload",
    tx_echo_label: "Echo",
    tx_echo_on_tooltip: "Log transmitted payloads as [TX] lines: ON",
    tx_echo_off_tooltip: "Log transmitted payloads as [TX] lines: OFF",
    tx_hist_prev_tooltip: "Previous sent command",
    tx_hist_next_tooltip: "Next sent command",
    tx_send_label: "Send",
    #[cfg(target_os = "macos")]
    tx_send_ready_tooltip: "Transmit payload (Enter / ⌘Enter)",
    #[cfg(not(target_os = "macos"))]
    tx_send_ready_tooltip: "Transmit payload (Enter / Ctrl+Enter)",
    #[cfg(target_os = "macos")]
    tx_send_multiline_tooltip: "Transmit multi-line payload (⌘Enter)",
    #[cfg(not(target_os = "macos"))]
    tx_send_multiline_tooltip: "Transmit multi-line payload (Ctrl+Enter)",
    tx_send_disabled_tooltip: "Connect to a port first to send",
    tx_expand_tooltip: "Expand multi-line TX box (or drag top border to resize)",
    tx_collapse_tooltip: "Collapse to compact single-line TX box",
    tx_break_tooltip: "Send 250ms hardware UART Break signal",
    tx_repeat_label: "Loop",
    tx_repeat_stop_label: "Stop",
    tx_repeat_interval_placeholder: "ms",
    tx_repeat_start_tooltip: "Send payload repeatedly at the configured millisecond interval (50–3600000 ms)",
    tx_repeat_stop_tooltip: "Stop periodic cyclic send",

    bcast_short_label: "Bcast",
    bcast_send_label: "Broadcast",
    bcast_mode_off: "Off (Active Tab Only)",
    bcast_mode_all_connected: "All Connected Tabs",
    bcast_transferring_tag: "transferring · skipped",
    #[cfg(target_os = "macos")]
    bcast_btn_off_tooltip: "Broadcast TX: OFF — click to pick target tabs or press ⌘⇧B to toggle",
    #[cfg(not(target_os = "macos"))]
    bcast_btn_off_tooltip: "Broadcast TX: OFF — click to pick target tabs or press Ctrl+Shift+B to toggle",
    #[cfg(target_os = "macos")]
    bcast_btn_on_tooltip: "Broadcast TX ACTIVE — TX bar, Quick Cmds, Break & Terminal input go to all selected targets (⌘⇧B to stop)",
    #[cfg(not(target_os = "macos"))]
    bcast_btn_on_tooltip: "Broadcast TX ACTIVE — TX bar, Quick Cmds, Break & Terminal input go to all selected targets (Ctrl+Shift+B to stop)",
    bcast_no_targets_tooltip: "No connected broadcast target tabs available (tabs running file transfers are skipped)",
    bcast_term_banner_tooltip: "Click to turn OFF Broadcast TX immediately",
    bcast_term_hint: "BROADCAST ACTIVE — keystrokes & pastes are sent to all selected connected tabs",

    empty_filtered: "No log lines match the current filter.",
    empty_excluded: "All log lines are hidden by the exclude filter.",
    empty_waiting: "Waiting for serial data…",
    badge_live: "LIVE",
    badge_reconn: "RECONN",
    badge_idle: "IDLE",
    status_ready: "Ready — select a port and click Connect to capture & transmit",
    status_ts_enabled: "Timestamps set to Absolute (HH:MM:SS.mmm)",
    status_ts_delta: "Timestamps set to Relative Δt (elapsed between lines)",
    status_ts_disabled: "Timestamps disabled (gutter hidden)",
    status_reconn_enabled: "Auto-reconnect enabled",
    status_reconn_disabled: "Auto-reconnect disabled",
    status_tx_echo_on: "TX echo enabled (sent commands logged as [TX])",
    status_tx_echo_off: "TX echo disabled",
    status_tx_mode_hex: "TX mode switched to HEX (space/comma separated hex bytes)",
    status_tx_mode_ascii: "TX mode switched to ASCII",
    status_tx_hex_empty: "Enter HEX bytes (e.g. AA 55 01) to send",
    status_break_sent: "Sent 250ms UART Break pulse",
    status_cleared: "Viewport cleared (disk .log file preserved)",
    rx_prefix: "RX: ",
    tx_prefix: "TX: ",
    reset_counters_tooltip: "Click to reset RX / TX wire byte counters (logs preserved)",
    status_counters_reset: "Reset RX / TX byte counters",
    lines_prefix: "Lines: ",
    filtered_prefix: "Filtered: ",
    excluded_prefix: "Shown: ",
    #[cfg(target_os = "macos")]
    zoom_out_tooltip: "Decrease font size (⌘- / ⌘+Scroll)",
    #[cfg(not(target_os = "macos"))]
    zoom_out_tooltip: "Decrease font size (Ctrl+- / Ctrl+Scroll)",
    #[cfg(target_os = "macos")]
    zoom_reset_tooltip: "Reset font size to 12px (⌘0)",
    #[cfg(not(target_os = "macos"))]
    zoom_reset_tooltip: "Reset font size to 12px (Ctrl+0)",
    #[cfg(target_os = "macos")]
    zoom_in_tooltip: "Increase font size (⌘+ / ⌘+Scroll)",
    #[cfg(not(target_os = "macos"))]
    zoom_in_tooltip: "Increase font size (Ctrl++ / Ctrl+Scroll)",

    #[cfg(target_os = "macos")]
    ctx_copy: "Copy (⌘C)",
    #[cfg(not(target_os = "macos"))]
    ctx_copy: "Copy (Ctrl+C)",
    ctx_copy_with_ts: "Copy with Timestamps",
    #[cfg(target_os = "macos")]
    ctx_insert_marker: "Insert Marker (⌘M)",
    #[cfg(not(target_os = "macos"))]
    ctx_insert_marker: "Insert Marker (Ctrl+M)",
    #[cfg(target_os = "macos")]
    ctx_insert_marker_note: "Insert Marker with Note… (⌘⇧M)",
    #[cfg(not(target_os = "macos"))]
    ctx_insert_marker_note: "Insert Marker with Note… (Ctrl+Shift+M)",
    ctx_prev_marker: "Previous Marker ([)",
    ctx_next_marker: "Next Marker (])",
    #[cfg(target_os = "macos")]
    ctx_select_all: "Select All (⌘A)",
    #[cfg(not(target_os = "macos"))]
    ctx_select_all: "Select All (Ctrl+A)",
    ctx_clear_selection: "Clear Selection (Esc)",

    #[cfg(target_os = "macos")]
    term_ctx_copy: "Copy Selection (⌘C)",
    #[cfg(not(target_os = "macos"))]
    term_ctx_copy: "Copy Selection (Ctrl+Shift+C)",
    #[cfg(target_os = "macos")]
    term_ctx_paste: "Paste (⌘V)",
    #[cfg(not(target_os = "macos"))]
    term_ctx_paste: "Paste (Ctrl+Shift+V)",
    term_ctx_sync_size: "Sync Size (stty)",
    term_ctx_copy_screen: "Copy Screen",
    term_ctx_clear: "Clear Terminal",

    qc_label: "Cmds",
    #[cfg(target_os = "macos")]
    qc_show_tooltip: "Show Quick Commands drawer (⌘⇧K)",
    #[cfg(not(target_os = "macos"))]
    qc_show_tooltip: "Show Quick Commands drawer (Ctrl+Shift+K)",
    #[cfg(target_os = "macos")]
    qc_hide_tooltip: "Hide Quick Commands drawer (⌘⇧K)",
    #[cfg(not(target_os = "macos"))]
    qc_hide_tooltip: "Hide Quick Commands drawer (Ctrl+Shift+K)",
    qc_panel_title: "Quick Commands",
    qc_add_tooltip: "Add quick command",
    #[cfg(target_os = "macos")]
    qc_close_tooltip: "Hide Quick Commands drawer (⌘⇧K)",
    #[cfg(not(target_os = "macos"))]
    qc_close_tooltip: "Hide Quick Commands drawer (Ctrl+Shift+K)",
    qc_name_placeholder: "Name (optional, e.g. Reboot / Sensors)",
    qc_payload_ascii_placeholder: "Command payload (ASCII)…",
    qc_payload_hex_placeholder: "HEX bytes, e.g. AA 55 01 0F…",
    qc_save_label: "Save",
    qc_cancel_label: "Cancel",
    qc_empty_title: "No quick commands yet",
    qc_empty_hint: "Click + above to save reusable ASCII / HEX commands for 1-click send",
    qc_send_tooltip: "Click to send immediately (fills TX bar when disconnected)",
    qc_fill_tooltip: "Fill into TX bar",
    qc_edit_tooltip: "Edit command",
    qc_delete_tooltip: "Delete command",
    qc_not_connected_hint: "Not connected — filled command into TX bar",
    qc_tab_commands: "Cmds",
    qc_tab_sequences: "Seqs",
    qc_tab_triggers: "Trig",
    seq_add_tooltip: "Add command sequence",
    seq_name_placeholder: "Sequence name (e.g. Login & Sensors)",
    seq_step_payload_ascii_ph: "Step command (ASCII)…",
    seq_step_payload_hex_ph: "Step HEX, e.g. AA 55 01…",
    seq_step_delay_ph: "ms",
    seq_add_step_tooltip: "Add step to sequence (Enter)",
    seq_loop_label: "Loop ∞",
    seq_once_label: "Once 1×",
    seq_loop_tooltip: "Toggle execution mode: Once (1×) or infinite Loop (∞)",
    seq_empty_title: "No command sequences yet",
    seq_empty_hint: "Click + above to build multi-step timed sequences (once or looped)",
    seq_run_tooltip: "Run command sequence",
    seq_stop_tooltip: "Stop running sequence",
    seq_edit_tooltip: "Edit sequence",
    seq_delete_tooltip: "Delete sequence",
    seq_steps_unit: "steps",

    trg_add_tooltip: "Add auto-trigger rule",
    trg_armed_label: "Armed",
    trg_paused_label: "Paused",
    trg_armed_tooltip: "Auto-triggers are actively watching serial output — click to pause all",
    trg_paused_tooltip: "Auto-triggers are paused — click to resume watching",
    trg_rearm_label: "Re-arm 1×",
    trg_rearm_tooltip: "Re-arm all fired one-shot (1×) triggers",
    trg_reset_hits_tooltip: "Reset session hit counters",
    trg_name_placeholder: "Rule name (e.g. Auto Login / Stop U-Boot / Panic Alert)",
    trg_pattern_placeholder: "Match pattern (e.g. login: / Hit any key / Kernel panic)",
    trg_reply_ascii_ph: "Auto-reply (ASCII; empty + CRLF sends Enter)…",
    trg_reply_hex_ph: "Auto-reply HEX bytes, e.g. AA 55 01…",
    trg_delay_label: "Delay",
    trg_cooldown_label: "Cooldown",
    trg_oneshot_label: "Once 1×",
    trg_oneshot_tooltip: "One-shot: disarm after firing once this session (auto re-arms on reconnect)",
    trg_action_reply: "Reply",
    trg_action_alert: "Alert",
    trg_action_stop_alert: "Alert+Stop",
    trg_action_tooltip: "Click to cycle action: Auto-Reply / Alert Only / Alert & Stop Cyclic TX & Sequences",
    trg_empty_title: "No auto-trigger rules yet",
    trg_empty_hint: "Click + above to create expect/auto-reply (e.g. login: → root) or watchdog alerts",
    trg_toggle_tooltip: "Click to enable or disable this rule",
    trg_edit_tooltip: "Edit trigger rule",
    trg_delete_tooltip: "Delete trigger rule",
    trg_done_badge: "fired",

    xfer_label: "Transfer",
    xfer_tooltip: "Serial file transfer (Send Raw File with delay / YMODEM / XMODEM / auto ZMODEM)",
    xfer_not_connected_tooltip: "Connect to a serial port first to transfer files",
    xfer_send_raw: "Send Raw File (Paced)…",
    xfer_send_ymodem: "Send File (YMODEM)",
    xfer_send_xmodem_1k: "Send File (XMODEM-1K)",
    xfer_send_xmodem: "Send File (XMODEM-128)",
    xfer_recv_ymodem: "Receive File (YMODEM)",
    xfer_recv_xmodem: "Receive File (XMODEM)",
    xfer_cancel: "Cancel Transfer",
    xfer_reveal_tooltip: "Reveal received file in file manager",
    xfer_pick_send_prompt: "Select file to send over serial",
    xfer_pick_raw_prompt: "Select script or raw binary file to stream over serial",
    raw_mode_line_label: "Line",
    raw_mode_chunk_label: "Chunk",
    raw_mode_tooltip: "Click to switch between Line-by-Line script streaming and Fixed-Byte Chunk binary streaming",
    raw_eol_asis_label: "As-Is",
    raw_eol_tooltip: "Click to cycle line ending: As-Is (verbatim file EOLs) / CRLF / LF / CR",
    raw_delay_label: "Delay",
    raw_delay_line_unit: "ms/line",
    raw_delay_chunk_unit: "ms/chunk",
    raw_chunk_label: "Chunk",
    raw_pick_other_tooltip: "Click to choose a different file",
    raw_start_send_label: "Send",
    raw_close_tooltip: "Close raw file staging bar (`Esc`)",
    xfer_pick_recv_dir_prompt: "Select destination folder for received files",
    xfer_auto_rz_prompt: "ZMODEM (rz) detected — select file to send",
    xfer_auto_sz_prompt: "ZMODEM (sz) detected — select folder to save files",
    xfer_waiting_zmodem_send: "Waiting for ZMODEM receiver (run `rz` on target)…",
    xfer_waiting_ymodem_send: "Waiting for peer ('C' — run `rb` or `loady` on target)…",
    xfer_waiting_xmodem_send: "Waiting for peer ('C'/NAK — run `rx <file>` or `loadx` on target)…",
    xfer_waiting_zmodem_recv: "Waiting for ZMODEM sender (run `sz <file>` on target)…",
    xfer_waiting_ymodem_recv: "Waiting for sender (run `sb <file>` on target)…",
    xfer_waiting_xmodem_recv: "Waiting for sender (run `sx <file>` on target)…",
    xfer_finishing: "Finalizing…",
    xfer_completed: "Completed",
    xfer_cancelled: "Cancelled",
    xfer_failed: "Failed",
    xfer_retries_label: "retries",
};
