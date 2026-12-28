use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{ContextMenuExt as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    App, Bounds, ClipboardItem, Context, ElementInputHandler, EntityInputHandler,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ParentElement as _, Pixels, Point, ScrollEvent, ScrollStrategy, SharedString,
    StatefulInteractiveElement as _, Styled as _, TextLayout, UTF16Selection, Window, canvas, div,
    point, px, size, uniform_list,
};

use crate::core::config::{DEFAULT_FONT_SIZE, MAX_FONT_SIZE, MIN_FONT_SIZE};
use crate::core::log_store::{
    LogLine, TimestampMode, compute_delta_ms, parse_timestamp_ms,
};
use crate::core::session::SessionStatus;
use crate::ui::broadcast::{self, BROADCAST_ICON_SVG};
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
use crate::ui::terminal_view::{
    TermBackTab, TermCtrlC, TermTab, TerminalKeyAction, build_paced_paste_chunks, encode_key_down,
    hit_test_term_text, mono_cell_width, render_term_row, term_row_height,
    terminal_surface_colors,
};
use crate::ui::toolbar::MARKER_ICON_SVG;

use super::helpers::{
    estimate_display_columns, format_bytes, slice_log_text, word_range_at,
};
use super::selection::{HexCopyMode, SelectionKind};
use super::{MAX_COPY_BYTES, MAX_COPY_LINES, SessionPanel, SessionViewMode};

impl SessionPanel {
    fn receive_broadcast_terminal_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) -> bool {
        if self.session.send_raw_bytes(bytes).is_ok() {
            self.term_selection.clear();
            if self.view_mode == SessionViewMode::Terminal {
                self.auto_scroll = true;
                let total = self.session.terminal().total_rows();
                if total > 0 {
                    self.term_scroll_handle
                        .scroll_to_item_strict(total - 1, ScrollStrategy::Bottom);
                }
            }
            cx.notify();
            true
        } else {
            false
        }
    }

    fn receive_broadcast_terminal_paste(&mut self, text: &str, cx: &mut Context<Self>) -> bool {
        let modes = self.session.terminal().modes();
        let chunks = build_paced_paste_chunks(text, modes.bracketed_paste);
        if self.session.send_paced_paste(chunks).is_ok() {
            self.term_selection.clear();
            if self.view_mode == SessionViewMode::Terminal {
                self.auto_scroll = true;
                let total = self.session.terminal().total_rows();
                if total > 0 {
                    self.term_scroll_handle
                        .scroll_to_item_strict(total - 1, ScrollStrategy::Bottom);
                }
            }
            cx.notify();
            true
        } else {
            false
        }
    }

    fn send_terminal_bytes(&mut self, bytes: Vec<u8>, cx: &mut Context<Self>) {
        self.term_selection.clear();
        if !broadcast::is_active(cx) {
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
            return;
        }

        let plan = broadcast::resolve_targets(self.panel_uid, cx);
        let mut sent = 0usize;
        if plan.origin_selected
            && matches!(self.session.status(), SessionStatus::Connected)
            && !self.session.is_transferring()
            && self.session.send_raw_bytes(bytes.clone()).is_ok()
        {
            sent += 1;
            self.auto_scroll = true;
            let total = self.session.terminal().total_rows();
            if total > 0 {
                self.term_scroll_handle
                    .scroll_to_item_strict(total - 1, ScrollStrategy::Bottom);
            }
        }
        for peer in plan.ready_peers {
            let payload = bytes.clone();
            if peer.update(cx, |panel, cx| panel.receive_broadcast_terminal_bytes(payload, cx)) {
                sent += 1;
            }
        }
        if sent == 0 {
            self.status_message = SharedString::new_static(i18n::t(cx).bcast_no_targets_tooltip);
        }
        cx.notify();
    }

    pub(crate) fn on_terminal_key_down(
        &mut self,
        event: &KeyDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modes = self.session.terminal().modes();
        let action = encode_key_down(event, modes.app_cursor_keys);
        // While an OS IME composition (e.g. Chinese Pinyin) is active, let navigation, Backspace,
        // Enter, Esc, Space, and digit keys flow to the OS IME instead of being swallowed as raw VT100.
        if !self.term_ime_marked_text.is_empty()
            && !matches!(
                action,
                TerminalKeyAction::PasteClipboard | TerminalKeyAction::CopySelectionOrScreen
            )
        {
            return;
        }
        match action {
            TerminalKeyAction::SendBytes(bytes) => {
                cx.stop_propagation();
                self.send_terminal_bytes(bytes, cx);
            }
            TerminalKeyAction::TextInput(_) => {
                // Leave propagation open so Windows `TranslateMessage` / macOS `interpretKeyEvents`
                // / Linux IM routes printable ASCII and IME-composed CJK text cleanly into
                // `EntityInputHandler::replace_text_in_range`.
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

    pub(super) fn compute_term_cursor_local_pos(
        &self,
        viewport_height: Pixels,
        viewport_width: Pixels,
        window: &Window,
        cx: &App,
    ) -> (Pixels, Pixels, Pixels, Pixels) {
        let (cur_row, cur_col) = self.session.terminal().cursor_position();
        let modes = self.session.terminal().modes();
        let total_rows = self.session.terminal().total_rows();
        let sb_len = if modes.alt_screen {
            0
        } else {
            total_rows.saturating_sub(modes.rows)
        };
        let global_row = sb_len + cur_row;
        let row_h = self.term_row_height();
        let scroll_y = self.term_scroll_handle.0.borrow().base_handle.offset().y;
        let raw_y = row_h * (global_row as f32) + scroll_y;
        let max_y = (viewport_height - row_h).max(px(0.));
        let local_y = raw_y.clamp(px(0.), max_y);

        let term_font = crate::ui::fonts::terminal_font_family(cx);
        let cell_w = crate::ui::fonts::measure_terminal_cell_width(&term_font, self.font_size, window);
        let pad_x = px(8.);
        let max_x = (viewport_width - cell_w).max(pad_x);
        let local_x = (pad_x + cell_w * (cur_col as f32)).clamp(pad_x, max_x);
        (local_x, local_y, cell_w, row_h)
    }

    pub(super) fn compute_term_cursor_bounds(
        &self,
        element_bounds: Bounds<Pixels>,
        window: &Window,
        cx: &App,
    ) -> Bounds<Pixels> {
        let (local_x, local_y, cell_w, row_h) = self.compute_term_cursor_local_pos(
            element_bounds.size.height,
            element_bounds.size.width,
            window,
            cx,
        );
        Bounds::new(
            point(
                element_bounds.origin.x + local_x,
                element_bounds.origin.y + local_y,
            ),
            size(cell_w, row_h),
        )
    }

    pub(super) fn paste_to_terminal(&mut self, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text())
            && !text.is_empty()
        {
            if !broadcast::is_active(cx) {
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
                return;
            }

            let plan = broadcast::resolve_targets(self.panel_uid, cx);
            let mut sent = 0usize;
            let raw_bytes = text.len();
            if plan.origin_selected
                && matches!(self.session.status(), SessionStatus::Connected)
                && !self.session.is_transferring()
                && self.receive_broadcast_terminal_paste(&text, cx)
            {
                sent += 1;
            }
            for peer in plan.ready_peers {
                if peer.update(cx, |panel, cx| panel.receive_broadcast_terminal_paste(&text, cx)) {
                    sent += 1;
                }
            }
            self.status_message = if sent > 0 {
                match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!(
                        "已广播粘贴 {raw_bytes} 字节 → {sent} 个串口终端"
                    )),
                    Language::En => SharedString::from(format!(
                        "Broadcast paste ({raw_bytes} B) → {sent} terminal(s)"
                    )),
                }
            } else {
                SharedString::new_static(i18n::t(cx).bcast_no_targets_tooltip)
            };
            cx.notify();
        }
    }

    pub(super) fn copy_terminal_selection(&mut self, cx: &mut Context<Self>) -> bool {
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

    pub(super) fn copy_terminal_selection_or_screen(&mut self, cx: &mut Context<Self>) {
        if !self.copy_terminal_selection(cx) {
            self.copy_terminal_screen(cx);
        }
    }

    pub(super) fn copy_terminal_screen(&mut self, cx: &mut Context<Self>) {
        let text = self.session.terminal().active_screen_text();
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.status_message = SharedString::new_static(i18n::t(cx).term_copied_status);
        cx.notify();
    }

    pub(super) fn sync_terminal_size_to_remote(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn on_term_row_mouse_down(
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

    pub(super) fn extend_term_mouse_selection(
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


    pub(super) fn displayed_row_for_log_line(&self, line_index: usize) -> Option<usize> {
        self.search
            .display_row_for_log_line(line_index, self.session.log_store().len())
    }

    pub(super) fn log_row_height(&self) -> Pixels {
        log_row_height(self.font_size)
    }

    pub(super) fn term_row_height(&self) -> Pixels {
        term_row_height(self.font_size)
    }

    pub(super) fn adjust_font_size(&mut self, delta: i8, cx: &mut Context<Self>) {
        let next = (i16::from(self.font_size) + i16::from(delta))
            .clamp(i16::from(MIN_FONT_SIZE), i16::from(MAX_FONT_SIZE)) as u8;
        self.set_font_size(next, cx);
    }

    pub(super) fn reset_font_size(&mut self, cx: &mut Context<Self>) {
        self.set_font_size(DEFAULT_FONT_SIZE, cx);
    }

    pub(super) fn set_font_size(&mut self, next: u8, cx: &mut Context<Self>) {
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

    pub(super) fn log_viewport_width(&self) -> f32 {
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
    pub(super) fn log_h_scroll_metrics(&self) -> (f32, f32, f32) {
        let viewport_w = self.log_viewport_width();
        let show_ts = self.timestamp_mode != TimestampMode::Off;
        let text_viewport_w =
            (viewport_w - log_text_chrome_width(self.font_size, show_ts)).max(120.0);
        let cell_w = f32::from(mono_cell_width(self.font_size));
        let content_w = (self.log_max_line_chars as f32) * cell_w + 32.0;
        let max_h = (content_w - text_viewport_w).max(0.0);
        (text_viewport_w, content_w, max_h)
    }

    pub(super) fn clamp_log_h_scroll(&mut self) {
        let (_, _, max_h) = self.log_h_scroll_metrics();
        self.log_h_scroll_px = self.log_h_scroll_px.clamp(0.0, max_h);
    }

    pub(super) fn scroll_log_horizontally(&mut self, delta_px: f32, cx: &mut Context<Self>) {
        let (_, _, max_h) = self.log_h_scroll_metrics();
        let next = (self.log_h_scroll_px + delta_px).clamp(0.0, max_h);
        if (next - self.log_h_scroll_px).abs() >= 0.5 {
            self.log_h_scroll_px = next;
            cx.notify();
        }
    }

    pub(super) fn set_log_h_scroll(&mut self, offset_px: f32, cx: &mut Context<Self>) {
        let (_, _, max_h) = self.log_h_scroll_metrics();
        let next = offset_px.clamp(0.0, max_h);
        if (next - self.log_h_scroll_px).abs() >= 0.5 {
            self.log_h_scroll_px = next;
            cx.notify();
        }
    }

    pub(super) fn start_log_h_drag(&mut self, mouse_x: Pixels, cx: &mut Context<Self>) {
        self.log_h_drag = Some((mouse_x, self.log_h_scroll_px));
        cx.notify();
    }

    pub(super) fn update_log_h_drag(&mut self, mouse_x: Pixels, cx: &mut Context<Self>) {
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

    pub(super) fn end_log_h_drag(&mut self, cx: &mut Context<Self>) {
        if self.log_h_drag.take().is_some() {
            cx.notify();
        }
    }

    pub(super) fn visible_top_row(&self) -> usize {
        let count = self.displayed_row_count();
        if count == 0 {
            return 0;
        }
        let state = self.scroll_handle.0.borrow();
        let top_px = (-state.base_handle.offset().y).max(px(0.));
        let row = (top_px / self.log_row_height()).floor().max(0.0) as usize;
        row.min(count - 1)
    }

    pub(super) fn visible_page_rows(&self) -> usize {
        let step_px = self.log_page_step();
        ((step_px / self.log_row_height()).floor().max(1.0)) as usize
    }

    pub(super) fn default_vim_cursor_row(&self) -> usize {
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

    pub(super) fn move_log_cursor_to(&mut self, target_row: usize, strategy: ScrollStrategy) {
        let count = self.displayed_row_count();
        if count == 0 {
            return;
        }
        let clamped = target_row.min(count - 1);
        self.auto_scroll = false;
        self.log_selection.move_cursor(clamped);
        self.scroll_handle.scroll_to_item(clamped, strategy);
    }

    pub(super) fn focus_search_match_line(&mut self, line_index: usize) {
        if self.view_mode == SessionViewMode::Log
            && let Some(vis_row) = self.displayed_row_for_log_line(line_index)
        {
            // In Vim Visual mode, `/` / `?` / `n` / `N` extend the selection from anchor to the match.
            // Outside Visual mode, keep cursor synced to the match so Ctrl+C / yy / v work immediately.
            self.log_selection.move_cursor(vis_row);
        }
        self.scroll_to_search_match(line_index);
    }

    pub(super) fn copyable_selection_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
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

    pub(super) fn read_displayed_range(&self, start: usize, end_exclusive: usize) -> Vec<LogLine> {
        if start >= end_exclusive {
            return Vec::new();
        }
        if self.search.is_filter_active() {
            let total_lines = self.session.log_store().len();
            let end = end_exclusive.min(self.search.visible_row_count(total_lines));
            let mut indices = Vec::with_capacity(end.saturating_sub(start));
            for vis_idx in start..end {
                if let Some(line_idx) = self.search.log_line_for_display_row(vis_idx, total_lines) {
                    indices.push(line_idx);
                }
            }
            self.session.log_store().read_indices(&indices)
        } else {
            self.session.log_store().read_range(start..end_exclusive)
        }
    }

    pub(super) fn copy_log_selection(&mut self, include_timestamp: bool, cx: &mut Context<Self>) -> bool {
        const ASYNC_COPY_ROW_THRESHOLD: usize = 512;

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
            let initial_truncated = capped_end < end_row;
            let span_rows = capped_end - start_row + 1;

            if span_rows > ASYNC_COPY_ROW_THRESHOLD {
                let total_lines = self.session.log_store().len();
                let filter_active = self.search.is_filter_active();
                let mut indices = Vec::with_capacity(span_rows);
                for vis_row in start_row..=capped_end {
                    let line_idx = if filter_active {
                        self.search.log_line_for_display_row(vis_row, total_lines)
                    } else {
                        Some(vis_row)
                    };
                    if let Some(idx) = line_idx {
                        indices.push((vis_row, idx));
                    }
                }
                let snapshot = self.session.log_store().search_snapshot();
                self.pending_vim_key = None;
                self.status_message = match i18n::lang(cx) {
                    Language::Zh => SharedString::from(format!("正在复制 {span_rows} 行日志…")),
                    Language::En => SharedString::from(format!("Copying {span_rows} log lines…")),
                };
                cx.notify();

                cx.spawn(async move |this, cx| {
                    let (out, copied_lines, truncated) = cx
                        .background_executor()
                        .spawn(async move {
                            let raw_indices: Vec<usize> =
                                indices.iter().map(|&(_, idx)| idx).collect();
                            let lines = snapshot.read_lines_by_indices(&raw_indices);
                            let mut out = String::new();
                            let mut copied = 0usize;
                            let mut trunc = initial_truncated;
                            for (i, line) in lines.into_iter().enumerate() {
                                let vis_row = indices[i].0;
                                if copied > 0 {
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
                                copied += 1;
                                if out.len() >= MAX_COPY_BYTES {
                                    trunc = true;
                                    break;
                                }
                            }
                            (out, copied, trunc)
                        })
                        .await;
                    let _ = this.update(cx, |this, cx| {
                        if copied_lines == 0 {
                            return;
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(out));
                        this.status_message = match (i18n::lang(cx), truncated) {
                            (Language::Zh, false) => SharedString::from(format!(
                                "已复制 {copied_lines} 行选中内容到剪贴板"
                            )),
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
                    });
                })
                .detach();
                return true;
            }

            let mut truncated = initial_truncated;
            let mut out = String::new();
            let mut copied_lines = 0usize;
            let lines = self.read_displayed_range(start_row, capped_end + 1);
            for (offset, line) in lines.into_iter().enumerate() {
                let vis_row = start_row + offset;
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
        let start_row = *range.start();
        let end_row = *range.end();
        let total_selected = end_row - start_row + 1;
        let capped_end = (start_row + MAX_COPY_LINES - 1).min(end_row);
        let initial_truncated = capped_end < end_row;
        let span_rows = capped_end - start_row + 1;

        if span_rows > ASYNC_COPY_ROW_THRESHOLD {
            let total_lines = self.session.log_store().len();
            let filter_active = self.search.is_filter_active();
            let mut indices = Vec::with_capacity(span_rows);
            for vis_row in start_row..=capped_end {
                let line_idx = if filter_active {
                    self.search.log_line_for_display_row(vis_row, total_lines)
                } else {
                    Some(vis_row)
                };
                if let Some(idx) = line_idx {
                    indices.push(idx);
                }
            }
            let snapshot = self.session.log_store().search_snapshot();
            if self.log_selection.visual_mode {
                self.log_selection.exit_visual();
            }
            self.pending_vim_key = None;
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("正在复制 {span_rows} 行日志…")),
                Language::En => SharedString::from(format!("Copying {span_rows} log lines…")),
            };
            cx.notify();

            cx.spawn(async move |this, cx| {
                let (out, copied_lines, truncated) = cx
                    .background_executor()
                    .spawn(async move {
                        let lines = snapshot.read_lines_by_indices(&indices);
                        let mut out = String::new();
                        let mut copied = 0usize;
                        let mut trunc = initial_truncated;
                        for line in lines {
                            if copied > 0 {
                                out.push('\n');
                            }
                            if include_timestamp {
                                out.push('[');
                                out.push_str(line.timestamp.as_ref());
                                out.push_str("] ");
                            }
                            out.push_str(line.text.as_ref());
                            copied += 1;
                            if out.len() >= MAX_COPY_BYTES {
                                trunc = true;
                                break;
                            }
                        }
                        (out, copied, trunc)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if copied_lines == 0 {
                        return;
                    }
                    cx.write_to_clipboard(ClipboardItem::new_string(out));
                    this.status_message = match (i18n::lang(cx), truncated) {
                        (Language::Zh, false) => {
                            SharedString::from(format!("已复制 {copied_lines} 行日志到剪贴板"))
                        }
                        (Language::Zh, true) => SharedString::from(format!(
                            "已复制前 {copied_lines} 行（共选中 {total_selected} 行，已按上限截断）"
                        )),
                        (Language::En, false) if copied_lines == 1 => {
                            SharedString::new_static("Copied 1 log line to clipboard")
                        }
                        (Language::En, false) => SharedString::from(format!(
                            "Copied {copied_lines} log lines to clipboard"
                        )),
                        (Language::En, true) => SharedString::from(format!(
                            "Copied first {copied_lines} of {total_selected} selected lines (capped)"
                        )),
                    };
                    cx.notify();
                });
            })
            .detach();
            return true;
        }

        let mut truncated = initial_truncated;
        let mut out = String::new();
        let mut copied_lines = 0usize;
        let lines = self.read_displayed_range(start_row, capped_end + 1);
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

    pub(super) fn select_all_logs(&mut self, cx: &mut Context<Self>) {
        let count = self.displayed_row_count();
        if count == 0 {
            return;
        }
        self.auto_scroll = false;
        self.pending_vim_key = None;
        self.log_selection.select_all(count);
        cx.notify();
    }

    pub(super) fn clear_log_selection(&mut self, cx: &mut Context<Self>) {
        if self.log_selection.has_selection() || self.log_selection.visual_mode {
            self.log_selection.exit_visual();
            self.pending_vim_key = None;
            cx.notify();
        }
    }

    pub(super) fn on_log_row_mouse_down(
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

    pub(super) fn on_log_row_right_click(&mut self, vis_idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.auto_scroll = false;
        self.pending_vim_key = None;
        self.log_selection.select_for_right_click(vis_idx);
        cx.notify();
    }

    pub(super) fn extend_log_mouse_selection(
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
        if event.pressed_button != Some(MouseButton::Left) {
            self.log_selection.dragging = false;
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

    pub(super) fn update_log_drag_autoscroll(&mut self, mouse_y: Pixels, cx: &mut Context<Self>) {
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
                SelectionKind::Char => {
                    let next_len = self
                        .read_displayed_range(next, next + 1)
                        .first()
                        .map_or(0, |line| line.text.len());
                    self.log_selection.extend_mouse_char(next, next_len)
                }
            };
            if changed {
                self.scroll_handle
                    .scroll_to_item(next, ScrollStrategy::Bottom);
                cx.notify();
            }
        }
    }

    pub(super) fn end_log_mouse_selection(&mut self) {
        self.log_selection.dragging = false;
        self.term_selection.dragging = false;
        self.hex_selection.dragging = false;
    }

    pub(super) fn scroll_log_by_pixels(&mut self, delta_y: Pixels, cx: &mut Context<Self>) {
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

    pub(super) fn log_page_step(&self) -> Pixels {
        let row_h = self.log_row_height();
        let state = self.scroll_handle.0.borrow();
        let viewport_h = state.base_handle.bounds().size.height;
        if viewport_h > row_h * 3. {
            viewport_h - row_h * 2.
        } else {
            row_h * 15.
        }
    }

    pub(super) fn on_log_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;
        let key = ks.key.as_str();
        let ch = ks.key_char.as_deref();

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
                    if self.log_selection.cursor.is_none() && !self.log_selection.has_selection() {
                        let fallback = self.default_vim_cursor_row();
                        self.log_selection.move_cursor(fallback);
                    }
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

    pub(super) fn hex_visible_page_rows(&self) -> usize {
        let h = f32::from(self.hex_scroll_handle.0.borrow().base_handle.bounds().size.height);
        let row_h = f32::from(hex_row_height(self.font_size)).max(1.0);
        if h > row_h {
            (h / row_h).floor().max(1.0) as usize
        } else {
            20
        }
    }

    pub(super) fn hex_default_vim_cursor_row(&self) -> usize {
        let count = self.session.log_store().hex_row_count();
        if count == 0 {
            return 0;
        }
        let top_px = -f32::from(self.hex_scroll_handle.0.borrow().base_handle.offset().y);
        let row_h = f32::from(hex_row_height(self.font_size)).max(1.0);
        ((top_px.max(0.0) / row_h).floor() as usize).min(count - 1)
    }

    pub(super) fn move_hex_cursor_to(&mut self, target_row: usize, strategy: ScrollStrategy) {
        let count = self.session.log_store().hex_row_count();
        if count == 0 {
            return;
        }
        let clamped = target_row.min(count - 1);
        self.auto_scroll = false;
        self.hex_selection.move_cursor(clamped);
        self.hex_scroll_handle.scroll_to_item(clamped, strategy);
    }

    pub(super) fn on_hex_key_down(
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


    pub(super) fn displayed_row_count(&self) -> usize {
        self.search
            .visible_row_count(self.session.log_store().len())
    }

    pub(super) fn scroll_to_view_bottom(&self) {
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

    pub(super) fn scroll_to_search_match(&self, line_index: usize) {
        match self.view_mode {
            SessionViewMode::Log => {
                if let Some(vis_row) = self.displayed_row_for_log_line(line_index) {
                    self.scroll_handle
                        .scroll_to_item_strict(vis_row, ScrollStrategy::Center);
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
    pub(super) fn detect_scrollbar_drag_up(&mut self) -> bool {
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

    pub(super) fn on_viewport_scroll(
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


    pub(super) fn render_terminal_viewport(&self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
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

        let is_connected = matches!(self.session.status(), SessionStatus::Connected);
        let bcast_active = broadcast::is_active(cx);
        let bcast_targets = broadcast::ready_target_count_for(
            self.panel_uid,
            is_connected,
            self.session.is_transferring(),
            cx,
        );

        let mut header_bar = h_flex()
            .w_full()
            .h(px(24.))
            .px_2()
            .gap_2()
            .items_center()
            .bg(if bcast_active {
                theme.warning.opacity(if theme.is_dark() { 0.14 } else { 0.12 })
            } else {
                theme.secondary.opacity(0.45)
            })
            .border_b_1()
            .border_color(if bcast_active {
                theme.warning.opacity(0.42)
            } else {
                theme.border.opacity(0.5)
            })
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(div().size(px(6.)).rounded_full().bg(if bcast_active {
                theme.warning
            } else {
                focus_dot_color
            }));

        if bcast_active {
            header_bar = header_bar.child(
                Button::new(("term-bcast-badge", id_prefix))
                    .xsmall()
                    .warning()
                    .icon(Icon::default().data(BROADCAST_ICON_SVG))
                    .label(format!("{} ×{bcast_targets}", t.bcast_short_label))
                    .tooltip(t.bcast_term_banner_tooltip)
                    .on_click(|_, _, cx| {
                        broadcast::set_mode(broadcast::BroadcastMode::Off, cx);
                    }),
            );
        }

        header_bar = header_bar.child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(if bcast_active {
                    t.bcast_term_hint
                } else if is_focused {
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
            .border_color(if bcast_active && is_focused {
                theme.warning.opacity(0.85)
            } else if bcast_active {
                theme.warning.opacity(0.4)
            } else if is_focused {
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
                    .child({
                        let focus_handle = self.term_focus_handle.clone();
                        let ime_panel = panel_entity.clone();
                        canvas(
                            move |bounds, _window, _cx| bounds,
                            move |bounds, _, window, cx| {
                                window.handle_input(
                                    &focus_handle,
                                    ElementInputHandler::new(bounds, ime_panel.clone()),
                                    cx,
                                );
                                if focus_handle.is_focused(window) {
                                    let cur_bounds = ime_panel.read(cx).compute_term_cursor_bounds(
                                        bounds, window, cx,
                                    );
                                    let moved = ime_panel.update(cx, |panel, _| {
                                        panel.term_ime_last_cursor_bounds.replace(cur_bounds)
                                            != Some(cur_bounds)
                                    });
                                    if moved {
                                        window.invalidate_character_coordinates();
                                    }
                                }
                            },
                        )
                        .absolute()
                        .inset_0()
                    })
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
                    .children((!self.term_ime_marked_text.is_empty()).then(|| {
                        let canvas_bounds =
                            self.term_scroll_handle.0.borrow().base_handle.bounds();
                        let (local_x, local_y, _, row_h) = self.compute_term_cursor_local_pos(
                            canvas_bounds.size.height.max(self.term_row_height()),
                            canvas_bounds.size.width.max(px(200.)),
                            window,
                            cx,
                        );
                        let term_font = crate::ui::fonts::terminal_font_family(cx);
                        let preedit = SharedString::from(self.term_ime_marked_text.clone());
                        div()
                            .absolute()
                            .left(local_x)
                            .top(local_y)
                            .h(row_h)
                            .px_1()
                            .flex()
                            .items_center()
                            .bg(theme.secondary)
                            .border_b_2()
                            .border_color(theme.primary)
                            .font_family(term_font)
                            .text_size(px(f32::from(self.font_size.max(9))))
                            .text_color(theme.foreground)
                            .whitespace_nowrap()
                            .child(preedit)
                    }))
                    .vertical_scrollbar(&self.term_scroll_handle)
                    .context_menu(move |menu, _window, cx| {
                        let t = i18n::t(cx);
                        let (has_sel, is_connected, can_paste) = {
                            let panel = panel_entity.read(cx);
                            let connected =
                                matches!(panel.session.status(), SessionStatus::Connected);
                            let transferring = panel.session.is_transferring();
                            let can_bcast_tx = broadcast::is_active(cx)
                                && broadcast::ready_target_count_for(
                                    panel.panel_uid,
                                    connected,
                                    transferring,
                                    cx,
                                ) > 0;
                            (
                                panel.term_selection.has_selection(),
                                connected,
                                (connected && !transferring) || can_bcast_tx,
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
                                .disabled(!can_paste)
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

    pub(super) fn render_log_viewport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = i18n::t(cx);
        let filter_active = self.search.is_filter_active();
        let row_count = self.displayed_row_count();

        if row_count == 0 {
            let empty_title = if self.search.is_exclude_filter_active() {
                t.empty_excluded
            } else if filter_active {
                t.empty_filtered
            } else if self.is_read_only_viewer() {
                match i18n::lang(cx) {
                    Language::Zh => "该日志文件为空",
                    Language::En => "Log file is empty",
                }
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
                            let total_lines = this.session.log_store().len();
                            let visible_total = this.search.visible_row_count(total_lines);
                            let end = range.end.min(visible_total);
                            let is_excluded_mode = this.search.filter_invert;
                            let row_matcher = (!is_excluded_mode).then_some(matcher).flatten();
                            let mut prev_ts_ms = if ts_mode == TimestampMode::Delta
                                && range.start > 0
                                && let Some(prev_idx) = this
                                    .search
                                    .log_line_for_display_row(range.start - 1, total_lines)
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
                                let Some(line_idx) =
                                    this.search.log_line_for_display_row(vis_idx, total_lines)
                                else {
                                    continue;
                                };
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
                                        is_matched: !is_excluded_mode,
                                        is_active_match: !is_excluded_mode
                                            && active_match_line == Some(line_idx),
                                        is_selected: line_sel_range
                                            .as_ref()
                                            .is_some_and(|r| r.contains(&vis_idx)),
                                        is_cursor: cursor_row == Some(vis_idx),
                                        text_selection,
                                    };
                                    let rendered =
                                        render_log_row(line, row_state, &highlight, row_matcher, cx);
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
                let (selected_count, has_rows, has_explicit_selection, can_insert_marker, marker_count) =
                    {
                        let panel = panel_entity.read(cx);
                        let sel_count = panel
                            .copyable_selection_range()
                            .map_or(0, |r| r.end() - r.start() + 1);
                        (
                            sel_count,
                            panel.displayed_row_count() > 0,
                            panel.log_selection.has_selection() || panel.log_selection.visual_mode,
                            panel.session.has_capture() && !panel.is_read_only_viewer(),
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
                            .disabled(!can_insert_marker)
                            .on_click(move |_, window, cx| {
                                mark_panel.update(cx, |this, cx| {
                                    this.insert_quick_marker(None, window, cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t.ctx_insert_marker_note)
                            .disabled(!can_insert_marker)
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

    pub(super) fn copy_hex_selection(&mut self, mode: HexCopyMode, cx: &mut Context<Self>) -> bool {
        const ASYNC_COPY_ROW_THRESHOLD: usize = 512;

        let total_rows = self.session.log_store().hex_row_count();
        if total_rows == 0 {
            return false;
        }
        let Some(range) = self.hex_selection.copy_range() else {
            return false;
        };
        let start = (*range.start()).min(total_rows - 1);
        let end = (*range.end()).min(total_rows - 1);
        let total_selected_rows = end - start + 1;
        let capped_end = (start + MAX_COPY_LINES - 1).min(end);
        let initial_truncated = capped_end < end;
        let span_rows = capped_end - start + 1;

        let format_hex_status =
            move |lang: Language,
                  mode: HexCopyMode,
                  total_bytes: usize,
                  copied_rows: usize,
                  truncated: bool| {
                match (lang, mode, truncated) {
                    (Language::Zh, HexCopyMode::HexBytes, false) => SharedString::from(format!(
                        "已复制 {total_bytes} 字节 HEX（{copied_rows} 行）"
                    )),
                    (Language::Zh, HexCopyMode::HexBytes, true) => SharedString::from(format!(
                        "已复制前 {total_bytes} 字节 HEX（{copied_rows}/{total_selected_rows} 行，已按上限截断）"
                    )),
                    (Language::Zh, HexCopyMode::HexDump, false) => SharedString::from(format!(
                        "已复制 {copied_rows} 行 HEX + ASCII 转储"
                    )),
                    (Language::Zh, HexCopyMode::HexDump, true) => SharedString::from(format!(
                        "已复制前 {copied_rows}/{total_selected_rows} 行 HEX + ASCII 转储（已按上限截断）"
                    )),
                    (Language::Zh, HexCopyMode::Ascii, false) => {
                        SharedString::from(format!("已复制 {total_bytes} 字节 ASCII 文本"))
                    }
                    (Language::Zh, HexCopyMode::Ascii, true) => SharedString::from(format!(
                        "已复制前 {total_bytes} 字节 ASCII（{copied_rows}/{total_selected_rows} 行，已按上限截断）"
                    )),
                    (Language::En, HexCopyMode::HexBytes, false) => SharedString::from(format!(
                        "Copied {total_bytes} B HEX ({copied_rows} rows)"
                    )),
                    (Language::En, HexCopyMode::HexBytes, true) => SharedString::from(format!(
                        "Copied first {total_bytes} B HEX ({copied_rows}/{total_selected_rows} rows, capped)"
                    )),
                    (Language::En, HexCopyMode::HexDump, false) => {
                        SharedString::from(format!("Copied {copied_rows} hex dump rows"))
                    }
                    (Language::En, HexCopyMode::HexDump, true) => SharedString::from(format!(
                        "Copied first {copied_rows}/{total_selected_rows} hex dump rows (capped)"
                    )),
                    (Language::En, HexCopyMode::Ascii, false) => {
                        SharedString::from(format!("Copied {total_bytes} B ASCII text"))
                    }
                    (Language::En, HexCopyMode::Ascii, true) => SharedString::from(format!(
                        "Copied first {total_bytes} B ASCII ({copied_rows}/{total_selected_rows} rows, capped)"
                    )),
                }
            };

        if span_rows > ASYNC_COPY_ROW_THRESHOLD {
            let snapshot = self.session.log_store().search_snapshot();
            if self.hex_selection.visual_mode {
                self.hex_selection.exit_visual();
            }
            self.status_message = match i18n::lang(cx) {
                Language::Zh => SharedString::from(format!("正在复制 {span_rows} 行 HEX…")),
                Language::En => SharedString::from(format!("Copying {span_rows} HEX rows…")),
            };
            cx.notify();

            cx.spawn(async move |this, cx| {
                let (out, total_bytes, copied_rows, truncated) = cx
                    .background_executor()
                    .spawn(async move {
                        let rows = snapshot.read_hex_range(start..capped_end + 1);
                        let mut out = String::new();
                        let mut total_bytes = 0usize;
                        let mut copied_rows = 0usize;
                        let mut truncated = initial_truncated;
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
                            copied_rows += 1;
                            if out.len() >= MAX_COPY_BYTES {
                                if i + 1 < rows.len() {
                                    truncated = true;
                                }
                                break;
                            }
                        }
                        (out, total_bytes, copied_rows, truncated)
                    })
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if out.is_empty() || copied_rows == 0 {
                        return;
                    }
                    cx.write_to_clipboard(ClipboardItem::new_string(out));
                    this.status_message = format_hex_status(
                        i18n::lang(cx),
                        mode,
                        total_bytes,
                        copied_rows,
                        truncated,
                    );
                    cx.notify();
                });
            })
            .detach();
            return true;
        }

        let rows = self
            .session
            .log_store()
            .read_hex_range(start..capped_end + 1);
        if rows.is_empty() {
            return false;
        }

        let mut out = String::new();
        let mut total_bytes = 0usize;
        let mut copied_rows = 0usize;
        let mut truncated = initial_truncated;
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
            copied_rows += 1;
            if out.len() >= MAX_COPY_BYTES {
                if i + 1 < rows.len() {
                    truncated = true;
                }
                break;
            }
        }
        if out.is_empty() || copied_rows == 0 {
            return false;
        }

        cx.write_to_clipboard(ClipboardItem::new_string(out));
        if self.hex_selection.visual_mode {
            self.hex_selection.exit_visual();
        }
        self.status_message =
            format_hex_status(i18n::lang(cx), mode, total_bytes, copied_rows, truncated);
        cx.notify();
        true
    }

    pub(super) fn render_hex_viewport(&self, cx: &mut Context<Self>) -> impl IntoElement {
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
                        .child(div().text_sm().child(if self.is_read_only_viewer() {
                            match i18n::lang(cx) {
                                Language::Zh => "该日志文件为空",
                                Language::En => "Log file is empty",
                            }
                        } else {
                            t.empty_waiting
                        })),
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
                                    .on_mouse_move(cx.listener(
                                        move |this, event: &MouseMoveEvent, _, cx| {
                                            if !this.hex_selection.dragging {
                                                return;
                                            }
                                            if event.pressed_button != Some(MouseButton::Left) {
                                                this.hex_selection.dragging = false;
                                                return;
                                            }
                                            if this.hex_selection.extend_mouse_line(row_idx) {
                                                cx.notify();
                                            }
                                        },
                                    ))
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
}

/// Convert a UTF-16 code unit offset into a valid UTF-8 byte offset within `s`.
fn utf16_offset_to_utf8(s: &str, utf16_offset: usize) -> usize {
    let mut u16_count = 0usize;
    for (byte_idx, ch) in s.char_indices() {
        if u16_count >= utf16_offset {
            return byte_idx;
        }
        u16_count += ch.len_utf16();
    }
    s.len()
}

impl EntityInputHandler for SessionPanel {
    fn accepts_text_input(&self, window: &mut Window, _cx: &mut Context<Self>) -> bool {
        self.view_mode == SessionViewMode::Terminal && self.term_focus_handle.is_focused(window)
    }

    fn text_for_range(
        &mut self,
        range_utf16: std::ops::Range<usize>,
        adjusted_range: &mut Option<std::ops::Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let total_u16 = self.term_ime_marked_text.encode_utf16().count();
        let start_u16 = range_utf16.start.min(total_u16);
        let end_u16 = range_utf16.end.clamp(start_u16, total_u16);
        *adjusted_range = Some(start_u16..end_u16);
        let start_b = utf16_offset_to_utf8(&self.term_ime_marked_text, start_u16);
        let end_b = utf16_offset_to_utf8(&self.term_ime_marked_text, end_u16);
        Some(self.term_ime_marked_text[start_b..end_b].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let total_u16 = self.term_ime_marked_text.encode_utf16().count();
        let range = self
            .term_ime_selected_range
            .clone()
            .map(|r| r.start.min(total_u16)..r.end.min(total_u16))
            .unwrap_or(total_u16..total_u16);
        Some(UTF16Selection {
            range,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<std::ops::Range<usize>> {
        let total_u16 = self.term_ime_marked_text.encode_utf16().count();
        (total_u16 > 0).then_some(0..total_u16)
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.term_ime_marked_text.is_empty() || self.term_ime_selected_range.is_some() {
            self.term_ime_marked_text.clear();
            self.term_ime_selected_range = None;
            window.invalidate_character_coordinates();
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        _range_utf16: Option<std::ops::Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.term_ime_marked_text.clear();
        self.term_ime_selected_range = None;
        if text.is_empty() {
            window.invalidate_character_coordinates();
            cx.notify();
            return;
        }
        if self.view_mode != SessionViewMode::Terminal {
            return;
        }
        let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
        if !normalized.is_empty() {
            self.send_terminal_bytes(normalized.into_bytes(), cx);
        }
        window.invalidate_character_coordinates();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range_utf16: Option<std::ops::Range<usize>>,
        new_text: &str,
        new_selected_range: Option<std::ops::Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.term_ime_marked_text = new_text.to_owned();
        self.term_ime_selected_range = new_selected_range;
        window.invalidate_character_coordinates();
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: std::ops::Range<usize>,
        element_bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(self.compute_term_cursor_bounds(element_bounds, window, cx))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }

    fn paste(&mut self, item: ClipboardItem, _window: &mut Window, cx: &mut Context<Self>) {
        if self.view_mode == SessionViewMode::Terminal
            && let Some(text) = item.text()
            && !text.is_empty()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.paste_to_terminal(cx);
        }
    }
}
