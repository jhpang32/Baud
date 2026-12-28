use std::sync::atomic::Ordering;

use gpui_kit::{Context, Focusable as _, ScrollStrategy, SharedString, Window, px};

use crate::core::log_store::{HEX_BYTES_PER_ROW, LogStore};
use crate::core::search::{
    HexSearchMode, SearchDirection, execute_hex_search_scan, execute_search_scan,
    execute_terminal_search_scan, parse_hex_offset_jump,
};
use crate::ui::i18n::{self, Language};

use super::helpers::{format_bytes, format_thousands};
use super::{SCANNING_INDICATOR_DELAY, SEARCH_DEBOUNCE, SessionPanel, SessionViewMode};

impl SessionPanel {
    pub(super) fn on_search_pattern_changed(&mut self, pattern: String, cx: &mut Context<Self>) {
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
    pub(super) fn enter_vim_search(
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
        self.search.filter_invert = false;
        self.search.error = None;
        self.search.reset_results();
        self.search_task = None;
        self.pending_vim_jump = false;
        self.search_confirmed_once = false;
        self.search_bar_open = false;
        self.log_selection.clear();
        self.pending_vim_key = None;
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
    pub(super) fn confirm_search_enter(&mut self, reverse: bool, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn jump_vim_match(&mut self, reverse: bool, cx: &mut Context<Self>) {
        if let Some(line_idx) = self.search.step_vim(reverse) {
            self.auto_scroll = false;
            self.search_confirmed_once = true;
            self.focus_search_match_line(line_idx);
            cx.notify();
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
        if self.is_read_only_viewer() {
            return;
        }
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
        if self.is_read_only_viewer() {
            return;
        }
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

        let total_lines = self.session.log_store().len();
        let current_log_line = self
            .log_selection
            .cursor
            .and_then(|vis_row| self.search.log_line_for_display_row(vis_row, total_lines))
            .unwrap_or_else(|| {
                let vis_top = self.visible_top_row();
                self.search
                    .log_line_for_display_row(vis_top, total_lines)
                    .unwrap_or(0)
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
            self.search.filter_invert = false;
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
    pub(super) fn open_and_focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn enter_vim_hex_search(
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
        if self.search.filter_only && !self.search.filter_invert {
            self.search.filter_only = false;
        } else {
            self.search.filter_only = true;
            self.search.filter_invert = false;
        }
        self.reset_log_view_after_filter_toggle();
        cx.notify();
    }

    pub(crate) fn toggle_search_exclude_filter(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.view_mode != SessionViewMode::Log {
            return;
        }
        if self.search.filter_only && self.search.filter_invert {
            self.search.filter_only = false;
            self.search.filter_invert = false;
        } else {
            self.search.filter_only = true;
            self.search.filter_invert = true;
        }
        self.reset_log_view_after_filter_toggle();
        cx.notify();
    }

    fn reset_log_view_after_filter_toggle(&mut self) {
        self.log_selection.clear();
        self.pending_vim_key = None;
        self.last_auto_scroll_top = px(0.);
        self.log_max_line_chars = 0;
        self.log_h_scroll_px = 0.0;
        self.log_h_drag = None;
        if self.auto_scroll {
            self.scroll_to_view_bottom();
        } else if !self.search.is_exclude_filter_active()
            && let Some(target) = self.search.active_match_line()
        {
            self.focus_search_match_line(target);
        }
    }

    pub(crate) fn export_filtered_matches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let invert = self.search.is_exclude_filter_active();
        let total_lines = self.session.log_store().len();
        let exportable_count = if invert {
            self.search.visible_row_count(total_lines)
        } else {
            self.search.matches.len()
        };
        if self.view_mode != SessionViewMode::Log || exportable_count == 0 {
            return;
        }

        let initial_dir = self
            .session
            .log_store()
            .file_path()
            .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| self.session.log_dir().to_path_buf());
        let _ = std::fs::create_dir_all(&initial_dir);

        let suffix = if invert { "excluded" } else { "filtered" };
        let suggested_name = self
            .session
            .log_store()
            .file_path()
            .and_then(|p| {
                p.file_stem()
                    .and_then(|s| s.to_str())
                    .map(|stem| format!("{stem}_{suffix}.log"))
            })
            .unwrap_or_else(|| {
                let ts = chrono::Local::now().format("%Y%m%d_%H%M%S");
                format!("{suffix}_{ts}.log")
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
                    LogStore::export_filtered_lines(
                        &snapshot,
                        &matches,
                        invert,
                        &export_path,
                        ts_mode,
                    )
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
                        panel.status_message = match (i18n::lang(cx), invert) {
                            (Language::Zh, true) => SharedString::from(format!(
                                "已导出 {lines} 行排除过滤后的日志（{size_str}）→ {file_name}"
                            )),
                            (Language::Zh, false) => SharedString::from(format!(
                                "已导出 {lines} 行匹配日志（{size_str}）→ {file_name}"
                            )),
                            (Language::En, true) => SharedString::from(format!(
                                "Exported {lines} remaining lines ({size_str}) → {file_name}"
                            )),
                            (Language::En, false) => SharedString::from(format!(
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

    pub(super) fn on_hex_search_pattern_changed(&mut self, pattern: String, cx: &mut Context<Self>) {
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

    pub(super) fn confirm_hex_search_enter(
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

    pub(super) fn jump_vim_hex_match(&mut self, reverse: bool, cx: &mut Context<Self>) {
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

    pub(super) fn focus_hex_byte_offset(&mut self, byte_offset: u64) {
        let total_rows = self.session.log_store().hex_row_count();
        if total_rows == 0 {
            return;
        }
        let target_row = ((byte_offset / HEX_BYTES_PER_ROW as u64) as usize).min(total_rows - 1);
        self.hex_selection.move_cursor(target_row);
        self.hex_scroll_handle
            .scroll_to_item_strict(target_row, ScrollStrategy::Center);
    }

    pub(super) fn schedule_full_hex_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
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

    pub(super) fn schedule_incremental_hex_search(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn schedule_full_search(&mut self, debounce: bool, cx: &mut Context<Self>) {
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

    pub(super) fn schedule_incremental_search(&mut self, cx: &mut Context<Self>) {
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

}
