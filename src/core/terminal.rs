use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use gpui_kit::SharedString;
use vte::{Params, Parser, Perform};

use crate::core::search::CompiledMatcher;

/// Default terminal width in columns.
pub const DEFAULT_TERM_COLS: usize = 120;
/// Default active viewport height in rows.
pub const DEFAULT_TERM_ROWS: usize = 32;
/// Minimum / maximum dynamic terminal viewport columns.
pub const MIN_TERM_COLS: usize = 40;
pub const MAX_TERM_COLS: usize = 360;
/// Minimum / maximum dynamic terminal viewport rows.
pub const MIN_TERM_ROWS: usize = 6;
pub const MAX_TERM_ROWS: usize = 120;
/// Hard upper bound on in-memory terminal scrollback rows (guarantees flat bounded RAM).
/// Complete unbounded history is always persisted to disk via `LogStore`.
pub const MAX_SCROLLBACK_ROWS: usize = 2_000;
/// Cap queued terminal query replies (DSR/DA) per batch so malformed streams never grow RAM.
const MAX_PENDING_RESPONSES: usize = 8;

/// ANSI / xterm-256 / TrueColor cell color specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TermColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Visual attributes for a single terminal character cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellStyle {
    pub fg: TermColor,
    pub bg: TermColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikethrough: bool,
    pub inverse: bool,
}

impl CellStyle {
    #[inline]
    pub fn is_plain(self) -> bool {
        self.fg == TermColor::Default
            && self.bg == TermColor::Default
            && !self.bold
            && !self.dim
            && !self.italic
            && !self.underline
            && !self.strikethrough
            && !self.inverse
    }
}

/// Width role of a cell inside the fixed-column terminal grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum CellKind {
    #[default]
    Normal,
    /// Leading (left) column of a 2-column wide character (e.g. CJK ideograph / fullwidth char).
    WideLead,
    /// Trailing (right) placeholder column of a 2-column wide character; omitted when materializing text.
    WideContinuation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TermCell {
    ch: char,
    style: CellStyle,
    kind: CellKind,
}

impl Default for TermCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::default(),
            kind: CellKind::Normal,
        }
    }
}

/// Return the POSIX `wcwidth`-compatible terminal cell width (`0`, `1`, or `2`) for `c`.
///
/// Matches glibc/xterm/Alacritty conventions for CJK ideographs, Hangul, Kana, fullwidth
/// punctuation/ASCII, and common Emoji while keeping Nerd Font / Powerline PUA glyphs width 1.
#[inline]
pub(crate) fn char_display_width(c: char) -> usize {
    if c.is_ascii() {
        return if c < ' ' || c == '\x7F' { 0 } else { 1 };
    }
    let cp = c as u32;
    if (0x0080..=0x009F).contains(&cp)
        || cp == 0x00AD
        || (0x0300..=0x036F).contains(&cp)
        || (0x1AB0..=0x1AFF).contains(&cp)
        || (0x1DC0..=0x1DFF).contains(&cp)
        || (0x200B..=0x200F).contains(&cp)
        || (0x202A..=0x202E).contains(&cp)
        || (0x2060..=0x206F).contains(&cp)
        || (0x20D0..=0x20FF).contains(&cp)
        || (0xFE00..=0xFE0F).contains(&cp)
        || (0xFE20..=0xFE2F).contains(&cp)
        || cp == 0xFEFF
        || (0xE0100..=0xE01EF).contains(&cp)
    {
        return 0;
    }

    if (0x1100..=0x115F).contains(&cp)
        || (0x2329..=0x232A).contains(&cp)
        || (0x2E80..=0x303E).contains(&cp)
        || (0x3040..=0xA4CF).contains(&cp)
        || (0xA960..=0xA97C).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0xFE10..=0xFE19).contains(&cp)
        || (0xFE30..=0xFE6F).contains(&cp)
        || (0xFF00..=0xFF60).contains(&cp)
        || (0xFFE0..=0xFFE6).contains(&cp)
        || (0x1F300..=0x1F64F).contains(&cp)
        || (0x1F680..=0x1F6FF).contains(&cp)
        || (0x1F900..=0x1FAFF).contains(&cp)
        || (0x20000..=0x2FFFD).contains(&cp)
        || (0x30000..=0x3FFFD).contains(&cp)
    {
        return 2;
    }

    1
}

/// Clear the sibling half of a wide character if overwriting `col` splits a `WideLead`/`WideContinuation` pair.
#[inline]
fn repair_wide_overlap(row: &mut [TermCell], col: usize, blank: TermCell) {
    if col >= row.len() {
        return;
    }
    match row[col].kind {
        CellKind::WideLead => {
            if col + 1 < row.len() && row[col + 1].kind == CellKind::WideContinuation {
                row[col + 1] = blank;
            }
        }
        CellKind::WideContinuation => {
            if col > 0 && row[col - 1].kind == CellKind::WideLead {
                row[col - 1] = blank;
            }
        }
        CellKind::Normal => {}
    }
}

/// Repair wide characters split at either boundary of an erase/delete range `start..end`.
#[inline]
fn repair_wide_boundaries(row: &mut [TermCell], start: usize, end: usize, blank: TermCell) {
    if start >= end || start >= row.len() {
        return;
    }
    if row[start].kind == CellKind::WideContinuation
        && start > 0
        && row[start - 1].kind == CellKind::WideLead
    {
        row[start - 1] = blank;
    }
    let clamped_end = end.min(row.len());
    if clamped_end < row.len() && row[clamped_end].kind == CellKind::WideContinuation {
        row[clamped_end] = blank;
    }
}

/// Materialized viewport row ready for zero-jank GPUI `StyledText` rendering.
#[derive(Debug, Clone)]
pub struct RenderedTermRow {
    pub row_index: usize,
    pub text: SharedString,
    /// Non-overlapping UTF-8 byte ranges with non-default style attributes (or cursor highlight).
    pub runs: Vec<(Range<usize>, CellStyle)>,
}

/// Snapshot of primary screen state saved while an application uses the alternate screen buffer
/// (`CSI ? 1049 h`, e.g. `vim`, `top`, `htop`, `less`, or UEFI Setup menus).
struct SavedPrimaryScreen {
    grid: Vec<Vec<TermCell>>,
    cursor_row: usize,
    cursor_col: usize,
    cursor_visible: bool,
    pending_wrap: bool,
    saved_cursor: Option<(usize, usize)>,
    scroll_top: usize,
    scroll_bottom: usize,
    style: CellStyle,
}

/// Snapshot of live VT100 input/display modes needed by the UI key & paste handlers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TerminalModes {
    pub app_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub alt_screen: bool,
    pub cols: usize,
    pub rows: usize,
}

/// Bounded VT100 / ANSI screen buffer implementing [`vte::Perform`].
pub struct TerminalScreen {
    cols: usize,
    rows: usize,
    scrollback: VecDeque<Vec<TermCell>>,
    grid: Vec<Vec<TermCell>>,
    alt_screen: Option<SavedPrimaryScreen>,
    cursor_row: usize,
    cursor_col: usize,
    pending_wrap: bool,
    saved_cursor: Option<(usize, usize)>,
    cursor_visible: bool,
    auto_wrap: bool,
    app_cursor_keys: bool,
    bracketed_paste: bool,
    last_printed: Option<char>,
    scroll_top: usize,
    scroll_bottom: usize,
    style: CellStyle,
    pending_responses: Vec<Vec<u8>>,
}

impl TerminalScreen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.clamp(20, MAX_TERM_COLS);
        let rows = rows.clamp(4, MAX_TERM_ROWS);
        let grid = (0..rows).map(|_| blank_row(cols)).collect();
        Self {
            cols,
            rows,
            scrollback: VecDeque::new(),
            grid,
            alt_screen: None,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            saved_cursor: None,
            cursor_visible: true,
            auto_wrap: true,
            app_cursor_keys: false,
            bracketed_paste: false,
            last_printed: None,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            style: CellStyle::default(),
            pending_responses: Vec::new(),
        }
    }

    pub fn clear_all(&mut self) {
        self.scrollback.clear();
        self.alt_screen = None;
        for row in &mut self.grid {
            row.fill(TermCell::default());
        }
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.saved_cursor = None;
        self.cursor_visible = true;
        self.auto_wrap = true;
        self.app_cursor_keys = false;
        self.bracketed_paste = false;
        self.last_printed = None;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.style = CellStyle::default();
        self.pending_responses.clear();
    }

    /// VT220/xterm Soft Terminal Reset (`DECSTR`, `CSI ! p`), commonly emitted by Linux
    /// `systemd` / `agetty` on reboot and login to restore scroll margins and terminal modes
    /// without clearing existing screen contents.
    fn soft_reset(&mut self) {
        self.cursor_visible = true;
        self.auto_wrap = true;
        self.app_cursor_keys = false;
        self.pending_wrap = false;
        self.saved_cursor = None;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.style = CellStyle::default();
    }

    /// Dynamically resize the active terminal viewport while preserving existing text and cursor.
    /// Returns `true` when the dimensions actually changed.
    pub fn resize(&mut self, new_cols: usize, new_rows: usize) -> bool {
        let new_cols = new_cols.clamp(MIN_TERM_COLS, MAX_TERM_COLS);
        let new_rows = new_rows.clamp(MIN_TERM_ROWS, MAX_TERM_ROWS);
        if new_cols == self.cols && new_rows == self.rows {
            return false;
        }

        let is_alt = self.alt_screen.is_some();
        resize_grid(
            &mut self.grid,
            new_cols,
            new_rows,
            if is_alt {
                None
            } else {
                Some(&mut self.scrollback)
            },
            &mut self.cursor_row,
            &mut self.cursor_col,
        );

        if let Some(primary) = &mut self.alt_screen {
            resize_grid(
                &mut primary.grid,
                new_cols,
                new_rows,
                Some(&mut self.scrollback),
                &mut primary.cursor_row,
                &mut primary.cursor_col,
            );
            primary.scroll_top = 0;
            primary.scroll_bottom = new_rows - 1;
            primary.pending_wrap = false;
        }

        self.cols = new_cols;
        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.pending_wrap = false;
        if let Some((r, c)) = self.saved_cursor {
            self.saved_cursor = Some((r.min(new_rows - 1), c.min(new_cols - 1)));
        }
        true
    }

    pub fn modes(&self) -> TerminalModes {
        TerminalModes {
            app_cursor_keys: self.app_cursor_keys,
            bracketed_paste: self.bracketed_paste,
            alt_screen: self.alt_screen.is_some(),
            cols: self.cols,
            rows: self.rows,
        }
    }

    pub fn take_responses(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_responses)
    }

    fn push_response(&mut self, bytes: Vec<u8>) {
        if self.pending_responses.len() < MAX_PENDING_RESPONSES {
            self.pending_responses.push(bytes);
        }
    }

    fn enter_alt_screen(&mut self, clear_alt: bool) {
        if self.alt_screen.is_some() {
            return;
        }
        let saved_grid = std::mem::replace(
            &mut self.grid,
            (0..self.rows).map(|_| blank_row(self.cols)).collect(),
        );
        self.alt_screen = Some(SavedPrimaryScreen {
            grid: saved_grid,
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
            cursor_visible: self.cursor_visible,
            pending_wrap: self.pending_wrap,
            saved_cursor: self.saved_cursor,
            scroll_top: self.scroll_top,
            scroll_bottom: self.scroll_bottom,
            style: self.style,
        });
        if clear_alt {
            self.cursor_row = 0;
            self.cursor_col = 0;
            self.pending_wrap = false;
        }
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
    }

    fn leave_alt_screen(&mut self) {
        let Some(primary) = self.alt_screen.take() else {
            return;
        };
        self.grid = primary.grid;
        self.cursor_row = primary.cursor_row.min(self.rows - 1);
        self.cursor_col = primary.cursor_col.min(self.cols - 1);
        self.cursor_visible = primary.cursor_visible;
        self.pending_wrap = primary.pending_wrap;
        self.saved_cursor = primary.saved_cursor;
        self.scroll_top = primary.scroll_top.min(self.rows - 1);
        self.scroll_bottom = primary.scroll_bottom.min(self.rows - 1).max(self.scroll_top);
        self.style = primary.style;
    }

    /// Total scrollable lines (`scrollback + active grid rows`, or `rows` in alternate screen).
    #[inline]
    pub fn total_rows(&self) -> usize {
        if self.alt_screen.is_some() {
            self.rows
        } else {
            self.scrollback.len() + self.rows
        }
    }

    #[inline]
    pub fn cursor_position(&self) -> (usize, usize) {
        (self.cursor_row, self.cursor_col)
    }

    /// Extract plain text of the active screen (for copy-screen action).
    pub fn active_screen_text(&self) -> String {
        let mut out = String::new();
        for (i, row) in self.grid.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let line: String = row
                .iter()
                .filter(|c| c.kind != CellKind::WideContinuation)
                .map(|c| c.ch)
                .collect();
            out.push_str(line.trim_end());
        }
        out
    }

    fn cells_for_global_row(&self, global_idx: usize) -> Option<&[TermCell]> {
        if self.alt_screen.is_some() {
            self.grid.get(global_idx).map(Vec::as_slice)
        } else {
            let sb_len = self.scrollback.len();
            if global_idx < sb_len {
                self.scrollback.get(global_idx).map(Vec::as_slice)
            } else {
                self.grid.get(global_idx - sb_len).map(Vec::as_slice)
            }
        }
    }

    /// Return the materialized display string for `global_idx`, matching `render_range`
    /// byte offsets for accurate character-level mouse selection and copy.
    pub fn row_display_text(&self, global_idx: usize) -> Option<String> {
        let cells = self.cells_for_global_row(global_idx)?;
        let sb_len = if self.alt_screen.is_some() {
            0
        } else {
            self.scrollback.len()
        };
        let active_cursor_global = sb_len + self.cursor_row;
        let cursor_col = if self.cursor_visible && global_idx == active_cursor_global {
            Some(self.cursor_col.min(self.cols.saturating_sub(1)))
        } else {
            None
        };
        Some(materialize_row(global_idx, cells, cursor_col).text.to_string())
    }

    /// Scan all visible terminal rows (`scrollback + active grid`, or active alternate screen)
    /// and return 0-based global row indices whose trimmed text matches `matcher`.
    pub fn search_matching_rows(&self, matcher: &CompiledMatcher) -> Vec<usize> {
        let total = self.total_rows();
        let mut matches = Vec::new();
        let mut line_buf = String::with_capacity(self.cols);

        for global_idx in 0..total {
            let Some(cells) = self.cells_for_global_row(global_idx) else {
                continue;
            };
            line_buf.clear();
            let mut last_non_space = 0usize;
            for cell in cells {
                if cell.kind == CellKind::WideContinuation {
                    continue;
                }
                line_buf.push(cell.ch);
                if cell.ch != ' ' {
                    last_non_space = line_buf.len();
                }
            }
            if last_non_space > 0 && matcher.is_match(&line_buf.as_bytes()[..last_non_space]) {
                matches.push(global_idx);
            }
        }
        matches
    }

    /// Materialize only the visible row `range` for `uniform_list`.
    pub fn render_range(&self, range: Range<usize>) -> Vec<RenderedTermRow> {
        let total = self.total_rows();
        if range.start >= total || range.start >= range.end {
            return Vec::new();
        }
        let end = range.end.min(total);
        let sb_len = if self.alt_screen.is_some() {
            0
        } else {
            self.scrollback.len()
        };
        let active_cursor_global = sb_len + self.cursor_row;

        let mut out = Vec::with_capacity(end - range.start);
        for global_idx in range.start..end {
            let Some(cells) = self.cells_for_global_row(global_idx) else {
                continue;
            };
            let cursor_col = if self.cursor_visible && global_idx == active_cursor_global {
                Some(self.cursor_col.min(self.cols.saturating_sub(1)))
            } else {
                None
            };
            out.push(materialize_row(global_idx, cells, cursor_col));
        }
        out
    }

    #[inline]
    fn bce_blank(&self) -> TermCell {
        TermCell {
            ch: ' ',
            style: CellStyle {
                bg: self.style.bg,
                ..Default::default()
            },
            kind: CellKind::Normal,
        }
    }

    #[inline]
    fn bce_blank_row(&self) -> Vec<TermCell> {
        vec![self.bce_blank(); self.cols]
    }

    fn scroll_region_up(&mut self, count: usize, allow_scrollback: bool) {
        let top = self.scroll_top.min(self.rows - 1);
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);
        let save_to_scrollback =
            allow_scrollback && self.alt_screen.is_none() && top == 0 && bottom == self.rows - 1;

        for _ in 0..n {
            let removed = self.grid.remove(top);
            if save_to_scrollback {
                if self.scrollback.len() >= MAX_SCROLLBACK_ROWS {
                    self.scrollback.pop_front();
                }
                self.scrollback.push_back(removed);
            }
            let blank = self.bce_blank_row();
            self.grid.insert(bottom, blank);
        }
    }

    fn scroll_region_down(&mut self, count: usize) {
        let top = self.scroll_top.min(self.rows - 1);
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);

        for _ in 0..n {
            self.grid.remove(bottom);
            let blank = self.bce_blank_row();
            self.grid.insert(top, blank);
        }
    }

    fn line_feed(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_region_up(1, true);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
        } else if self.cursor_row > self.scroll_bottom {
            // Remote TTY's `stty rows` is smaller than our viewport (common on UART serial
            // after resizing the window without SIGWINCH): scroll the full screen rather
            // than freezing subsequent shell lines onto the bottom row.
            let (st, sb) = (self.scroll_top, self.scroll_bottom);
            self.scroll_top = 0;
            self.scroll_bottom = self.rows - 1;
            self.scroll_region_up(1, true);
            self.scroll_top = st;
            self.scroll_bottom = sb;
        }
    }

    fn reverse_index(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_top {
            self.scroll_region_down(1);
        } else if self.cursor_row > 0 {
            self.cursor_row -= 1;
        }
    }

    fn apply_sgr(&mut self, params: &Params) {
        let mut iter = params.iter();
        if params.is_empty() {
            self.style = CellStyle::default();
            return;
        }

        while let Some(sub) = iter.next() {
            let code = sub.first().copied().unwrap_or(0);
            match code {
                0 => self.style = CellStyle::default(),
                1 => self.style.bold = true,
                2 => self.style.dim = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                9 => self.style.strikethrough = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                29 => self.style.strikethrough = false,
                30..=37 => self.style.fg = TermColor::Indexed((code - 30) as u8),
                39 => self.style.fg = TermColor::Default,
                40..=47 => self.style.bg = TermColor::Indexed((code - 40) as u8),
                49 => self.style.bg = TermColor::Default,
                90..=97 => self.style.fg = TermColor::Indexed((code - 90 + 8) as u8),
                100..=107 => self.style.bg = TermColor::Indexed((code - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = code == 38;
                    // Support ITU T.416 colon-separated (`38:5:196`, `38:2::R:G:B`, `38:2:R:G:B`)
                    // as well as legacy semicolon-separated (`38;5;196`, `38;2;R;G;B`) sequences.
                    let color = if sub.len() >= 3 && sub[1] == 5 {
                        Some(TermColor::Indexed(sub[2].min(255) as u8))
                    } else if sub.len() >= 6 && sub[1] == 2 {
                        // ITU T.416: sub[2] is the optional colorspace ID (usually empty/0).
                        Some(TermColor::Rgb(
                            sub[3].min(255) as u8,
                            sub[4].min(255) as u8,
                            sub[5].min(255) as u8,
                        ))
                    } else if sub.len() == 5 && sub[1] == 2 {
                        Some(TermColor::Rgb(
                            sub[2].min(255) as u8,
                            sub[3].min(255) as u8,
                            sub[4].min(255) as u8,
                        ))
                    } else if sub.len() == 1
                        && let Some(mode_slice) = iter.next()
                    {
                        match mode_slice.first().copied().unwrap_or(0) {
                            5 => iter
                                .next()
                                .and_then(|v| v.first().copied())
                                .map(|idx| TermColor::Indexed(idx.min(255) as u8)),
                            2 => {
                                let r = iter.next().and_then(|v| v.first().copied()).unwrap_or(0);
                                let g = iter.next().and_then(|v| v.first().copied()).unwrap_or(0);
                                let b = iter.next().and_then(|v| v.first().copied()).unwrap_or(0);
                                Some(TermColor::Rgb(
                                    r.min(255) as u8,
                                    g.min(255) as u8,
                                    b.min(255) as u8,
                                ))
                            }
                            _ => None,
                        }
                    } else {
                        None
                    };

                    if let Some(c) = color {
                        if is_fg {
                            self.style.fg = c;
                        } else {
                            self.style.bg = c;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

impl Perform for TerminalScreen {
    fn print(&mut self, c: char) {
        let width = char_display_width(c);
        if width == 0 {
            return;
        }
        self.last_printed = Some(c);
        if self.pending_wrap {
            if self.auto_wrap {
                self.cursor_col = 0;
                self.line_feed();
            } else {
                self.pending_wrap = false;
            }
        }
        if self.cursor_row >= self.rows || self.cursor_col >= self.cols {
            return;
        }

        let blank = self.bce_blank();
        if width == 2 {
            if self.cols < 2 {
                return;
            }
            // If only 1 column remains on the current line, wrap to the next line before writing
            // a 2-column wide character (standard xterm/VT100 right-margin wide wrap).
            if self.cursor_col + 1 >= self.cols {
                if !self.auto_wrap {
                    return;
                }
                let last_col = self.cols - 1;
                let row = &mut self.grid[self.cursor_row];
                repair_wide_overlap(row, last_col, blank);
                row[last_col] = blank;
                self.cursor_col = 0;
                self.line_feed();
            }

            let col = self.cursor_col;
            let style = self.style;
            let row = &mut self.grid[self.cursor_row];
            repair_wide_overlap(row, col, blank);
            repair_wide_overlap(row, col + 1, blank);
            row[col] = TermCell {
                ch: c,
                style,
                kind: CellKind::WideLead,
            };
            row[col + 1] = TermCell {
                ch: ' ',
                style,
                kind: CellKind::WideContinuation,
            };

            if col + 2 >= self.cols {
                self.cursor_col = self.cols - 1;
                self.pending_wrap = self.auto_wrap;
            } else {
                self.cursor_col = col + 2;
            }
            return;
        }

        let col = self.cursor_col;
        let style = self.style;
        let row = &mut self.grid[self.cursor_row];
        repair_wide_overlap(row, col, blank);
        row[col] = TermCell {
            ch: c,
            style,
            kind: CellKind::Normal,
        };
        if col + 1 >= self.cols {
            self.pending_wrap = self.auto_wrap;
        } else {
            self.cursor_col = col + 1;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\r' => {
                self.cursor_col = 0;
                self.pending_wrap = false;
            }
            b'\n' | 0x0B | 0x0C => {
                self.line_feed();
            }
            0x08 => {
                // Backspace
                self.pending_wrap = false;
                if self.cursor_col > 0 {
                    self.cursor_col -= 1;
                }
            }
            b'\t' => {
                self.pending_wrap = false;
                let next_tab = ((self.cursor_col / 8) + 1) * 8;
                self.cursor_col = next_tab.min(self.cols - 1);
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => self.saved_cursor = Some((self.cursor_row, self.cursor_col)),
            b'8' => {
                if let Some((r, c)) = self.saved_cursor {
                    self.cursor_row = r.min(self.rows - 1);
                    self.cursor_col = c.min(self.cols - 1);
                    self.pending_wrap = false;
                }
            }
            b'D' => self.line_feed(),
            b'E' => {
                self.cursor_col = 0;
                self.line_feed();
            }
            b'M' => self.reverse_index(),
            b'c' => self.clear_all(),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        let param_or = |idx: usize, default: usize| -> usize {
            params
                .iter()
                .nth(idx)
                .and_then(|s| s.first().copied())
                .map(|v| if v == 0 { default } else { v as usize })
                .unwrap_or(default)
        };
        let param_raw = |idx: usize| -> usize {
            params
                .iter()
                .nth(idx)
                .and_then(|s| s.first().copied())
                .map(|v| v as usize)
                .unwrap_or(0)
        };

        // DECSTR Soft Terminal Reset (`CSI ! p`).
        if intermediates == *b"!" {
            if action == 'p' {
                self.soft_reset();
            }
            return;
        }

        // DEC private mode sequences (CSI ? ... h / l) — support multiple semicolon-separated modes.
        if intermediates == *b"?" {
            let enable = match action {
                'h' => true,
                'l' => false,
                _ => return,
            };
            for sub in params.iter() {
                let mode = sub.first().copied().unwrap_or(0);
                match mode {
                    1 => self.app_cursor_keys = enable,
                    7 => self.auto_wrap = enable,
                    25 => self.cursor_visible = enable,
                    47 | 1047 => {
                        if enable {
                            self.enter_alt_screen(false);
                        } else {
                            self.leave_alt_screen();
                        }
                    }
                    1049 => {
                        if enable {
                            self.enter_alt_screen(true);
                        } else {
                            self.leave_alt_screen();
                        }
                    }
                    2004 => {
                        self.bracketed_paste = enable;
                        // Interactive shells (bash/zsh/fish) enable bracketed paste on the primary
                        // screen right before drawing a prompt; recover cursor visibility if a
                        // previous TUI (e.g. Ctrl+C'd `cmatrix`) exited leaving `?25l` active.
                        if enable && self.alt_screen.is_none() {
                            self.cursor_visible = true;
                        }
                    }
                    _ => {}
                }
            }
            return;
        }

        // DA2 (`CSI > c` / `CSI > 0 c`): report xterm-compatible VT220/256-color terminal.
        if intermediates == *b">" {
            if action == 'c' && param_raw(0) == 0 {
                self.push_response(b"\x1b[>0;276;0c".to_vec());
            }
            return;
        }

        // Ignore unrecognized private/intermediate CSI sequences (such as xterm `modifyOtherKeys`
        // `CSI > 4;2 m` or Kitty keyboard protocol `CSI < u`) so they never corrupt SGR or cursor.
        if !intermediates.is_empty() {
            return;
        }

        match action {
            'm' => self.apply_sgr(params),
            'n' => match param_raw(0) {
                5 => self.push_response(b"\x1b[0n".to_vec()),
                6 => {
                    let reply = format!("\x1b[{};{}R", self.cursor_row + 1, self.cursor_col + 1);
                    self.push_response(reply.into_bytes());
                }
                _ => {}
            },
            'c' => {
                if param_raw(0) == 0 {
                    self.push_response(b"\x1b[?1;2c".to_vec());
                }
            }
            'b' => {
                if let Some(ch) = self.last_printed {
                    let count = param_or(0, 1).min(self.cols * self.rows);
                    for _ in 0..count {
                        self.print(ch);
                    }
                }
            }
            'A' => {
                self.pending_wrap = false;
                self.cursor_row = self.cursor_row.saturating_sub(param_or(0, 1));
            }
            'B' => {
                self.pending_wrap = false;
                self.cursor_row = (self.cursor_row + param_or(0, 1)).min(self.rows - 1);
            }
            'C' => {
                self.pending_wrap = false;
                self.cursor_col = (self.cursor_col + param_or(0, 1)).min(self.cols - 1);
            }
            'D' => {
                self.pending_wrap = false;
                self.cursor_col = self.cursor_col.saturating_sub(param_or(0, 1));
            }
            'E' => {
                self.pending_wrap = false;
                self.cursor_row = (self.cursor_row + param_or(0, 1)).min(self.rows - 1);
                self.cursor_col = 0;
            }
            'F' => {
                self.pending_wrap = false;
                self.cursor_row = self.cursor_row.saturating_sub(param_or(0, 1));
                self.cursor_col = 0;
            }
            'G' | '`' => {
                self.pending_wrap = false;
                self.cursor_col = param_or(0, 1).saturating_sub(1).min(self.cols - 1);
            }
            'd' => {
                self.pending_wrap = false;
                self.cursor_row = param_or(0, 1).saturating_sub(1).min(self.rows - 1);
            }
            'H' | 'f' => {
                self.pending_wrap = false;
                let r = param_or(0, 1).saturating_sub(1).min(self.rows - 1);
                let c = param_or(1, 1).saturating_sub(1).min(self.cols - 1);
                self.cursor_row = r;
                self.cursor_col = c;
            }
            'J' => {
                let mode = param_raw(0);
                let blank = self.bce_blank();
                match mode {
                    0 => {
                        let row = &mut self.grid[self.cursor_row];
                        repair_wide_boundaries(row, self.cursor_col, self.cols, blank);
                        for cell in &mut row[self.cursor_col..] {
                            *cell = blank;
                        }
                        for row in &mut self.grid[(self.cursor_row + 1)..] {
                            row.fill(blank);
                        }
                    }
                    1 => {
                        for row in &mut self.grid[..self.cursor_row] {
                            row.fill(blank);
                        }
                        let end = (self.cursor_col + 1).min(self.cols);
                        let row = &mut self.grid[self.cursor_row];
                        repair_wide_boundaries(row, 0, end, blank);
                        for cell in &mut row[..end] {
                            *cell = blank;
                        }
                    }
                    2 => {
                        for row in &mut self.grid {
                            row.fill(blank);
                        }
                    }
                    3 => {
                        self.scrollback.clear();
                        for row in &mut self.grid {
                            row.fill(blank);
                        }
                    }
                    _ => {}
                }
            }
            'K' => {
                let mode = param_raw(0);
                let blank = self.bce_blank();
                let row = &mut self.grid[self.cursor_row];
                match mode {
                    0 => {
                        repair_wide_boundaries(row, self.cursor_col, self.cols, blank);
                        for cell in &mut row[self.cursor_col..] {
                            *cell = blank;
                        }
                    }
                    1 => {
                        let end = (self.cursor_col + 1).min(self.cols);
                        repair_wide_boundaries(row, 0, end, blank);
                        for cell in &mut row[..end] {
                            *cell = blank;
                        }
                    }
                    2 => row.fill(blank),
                    _ => {}
                }
            }
            'X' => {
                let n = param_or(0, 1);
                let end = (self.cursor_col + n).min(self.cols);
                let blank = self.bce_blank();
                let row = &mut self.grid[self.cursor_row];
                repair_wide_boundaries(row, self.cursor_col, end, blank);
                for cell in &mut row[self.cursor_col..end] {
                    *cell = blank;
                }
            }
            'P' => {
                let n = param_or(0, 1).min(self.cols - self.cursor_col);
                let blank = self.bce_blank();
                let row = &mut self.grid[self.cursor_row];
                repair_wide_boundaries(row, self.cursor_col, self.cursor_col + n, blank);
                row.drain(self.cursor_col..self.cursor_col + n);
                row.resize(self.cols, blank);
            }
            '@' => {
                let n = param_or(0, 1).min(self.cols - self.cursor_col);
                let blank = self.bce_blank();
                let row = &mut self.grid[self.cursor_row];
                // Only repair if inserting right between a WideLead and its WideContinuation;
                // inserting before a WideLead shifts the whole 2-cell pair intact.
                if self.cursor_col < row.len()
                    && row[self.cursor_col].kind == CellKind::WideContinuation
                {
                    if self.cursor_col > 0 && row[self.cursor_col - 1].kind == CellKind::WideLead {
                        row[self.cursor_col - 1] = blank;
                    }
                    row[self.cursor_col] = blank;
                }
                for _ in 0..n {
                    row.insert(self.cursor_col, blank);
                }
                row.truncate(self.cols);
                if let Some(last) = row.last_mut()
                    && last.kind == CellKind::WideLead
                {
                    *last = blank;
                }
            }
            'L' => {
                let n = param_or(0, 1);
                let saved_top = self.scroll_top;
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    self.scroll_top = self.cursor_row;
                    self.scroll_region_down(n);
                    self.scroll_top = saved_top;
                }
            }
            'M' => {
                let n = param_or(0, 1);
                let saved_top = self.scroll_top;
                if self.cursor_row >= self.scroll_top && self.cursor_row <= self.scroll_bottom {
                    self.scroll_top = self.cursor_row;
                    self.scroll_region_up(n, false);
                    self.scroll_top = saved_top;
                }
            }
            'S' => self.scroll_region_up(param_or(0, 1), true),
            'T' => self.scroll_region_down(param_or(0, 1)),
            'r' => {
                let top = param_or(0, 1).saturating_sub(1).min(self.rows - 1);
                let bottom = param_or(1, self.rows).saturating_sub(1).min(self.rows - 1);
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.cursor_row = 0;
                    self.cursor_col = 0;
                    self.pending_wrap = false;
                }
            }
            's' => self.saved_cursor = Some((self.cursor_row, self.cursor_col)),
            'u' => {
                if let Some((r, c)) = self.saved_cursor {
                    self.cursor_row = r.min(self.rows - 1);
                    self.cursor_col = c.min(self.cols - 1);
                    self.pending_wrap = false;
                }
            }
            _ => {}
        }
    }
}

/// Complete VT100 emulator pairing [`vte::Parser`] with a bounded [`TerminalScreen`].
pub struct TerminalEmulator {
    parser: Parser,
    screen: TerminalScreen,
}

impl TerminalEmulator {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            parser: Parser::new(),
            screen: TerminalScreen::new(cols, rows),
        }
    }

    /// Feed raw incoming serial bytes into the VTE state machine (runs on the background OS thread)
    /// and drain any protocol replies (e.g. `CSI 6 n` cursor position report) to transmit back.
    pub fn feed_bytes(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.parser.advance(&mut self.screen, bytes);
        self.screen.take_responses()
    }

    pub fn clear(&mut self) {
        self.screen.clear_all();
    }

    pub fn resize(&mut self, cols: usize, rows: usize) -> bool {
        self.screen.resize(cols, rows)
    }

    pub fn modes(&self) -> TerminalModes {
        self.screen.modes()
    }

    pub fn total_rows(&self) -> usize {
        self.screen.total_rows()
    }

    pub fn cursor_position(&self) -> (usize, usize) {
        self.screen.cursor_position()
    }

    pub fn active_screen_text(&self) -> String {
        self.screen.active_screen_text()
    }

    pub fn row_display_text(&self, global_row: usize) -> Option<String> {
        self.screen.row_display_text(global_row)
    }

    pub fn render_range(&self, range: Range<usize>) -> Vec<RenderedTermRow> {
        self.screen.render_range(range)
    }

    pub fn search_matching_rows(&self, matcher: &CompiledMatcher) -> Vec<usize> {
        self.screen.search_matching_rows(matcher)
    }
}

/// Thread-safe handle shared between the background serial I/O thread (writer) and GPUI (reader).
#[derive(Clone)]
pub struct SharedTerminal(Arc<Mutex<TerminalEmulator>>);

impl SharedTerminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self(Arc::new(Mutex::new(TerminalEmulator::new(cols, rows))))
    }

    pub fn feed_bytes(&self, bytes: &[u8]) -> Vec<Vec<u8>> {
        if let Ok(mut guard) = self.0.lock() {
            guard.feed_bytes(bytes)
        } else {
            Vec::new()
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.0.lock() {
            guard.clear();
        }
    }

    pub fn resize(&self, cols: usize, rows: usize) -> bool {
        self.0
            .lock()
            .map(|mut g| g.resize(cols, rows))
            .unwrap_or(false)
    }

    pub fn modes(&self) -> TerminalModes {
        self.0.lock().map(|g| g.modes()).unwrap_or_default()
    }

    pub fn total_rows(&self) -> usize {
        self.0.lock().map(|g| g.total_rows()).unwrap_or(0)
    }

    pub fn cursor_position(&self) -> (usize, usize) {
        self.0
            .lock()
            .map(|g| g.cursor_position())
            .unwrap_or((0, 0))
    }

    pub fn active_screen_text(&self) -> String {
        self.0
            .lock()
            .map(|g| g.active_screen_text())
            .unwrap_or_default()
    }

    pub fn row_display_text(&self, global_row: usize) -> Option<String> {
        self.0.lock().ok()?.row_display_text(global_row)
    }

    pub fn render_range(&self, range: Range<usize>) -> Vec<RenderedTermRow> {
        self.0
            .lock()
            .map(|g| g.render_range(range))
            .unwrap_or_default()
    }

    pub fn search_matching_rows(&self, matcher: &CompiledMatcher) -> Vec<usize> {
        self.0
            .lock()
            .map(|g| g.search_matching_rows(matcher))
            .unwrap_or_default()
    }
}

fn blank_row(cols: usize) -> Vec<TermCell> {
    vec![TermCell::default(); cols]
}

fn row_is_blank(row: &[TermCell]) -> bool {
    row.iter()
        .all(|cell| cell.kind == CellKind::Normal && cell.ch == ' ' && cell.style.is_plain())
}

fn resize_grid(
    grid: &mut Vec<Vec<TermCell>>,
    new_cols: usize,
    new_rows: usize,
    mut scrollback: Option<&mut VecDeque<Vec<TermCell>>>,
    cursor_row: &mut usize,
    cursor_col: &mut usize,
) {
    for row in grid.iter_mut() {
        row.resize(new_cols, TermCell::default());
        if let Some(last) = row.last_mut()
            && last.kind == CellKind::WideLead
        {
            *last = TermCell::default();
        }
    }
    while grid.len() > new_rows {
        let last_idx = grid.len() - 1;
        if last_idx > *cursor_row && row_is_blank(&grid[last_idx]) {
            grid.pop();
        } else {
            let removed = grid.remove(0);
            if let Some(sb) = scrollback.as_deref_mut() {
                if sb.len() >= MAX_SCROLLBACK_ROWS {
                    sb.pop_front();
                }
                sb.push_back(removed);
            }
            *cursor_row = cursor_row.saturating_sub(1);
        }
    }
    while grid.len() < new_rows {
        grid.push(blank_row(new_cols));
    }
    *cursor_row = (*cursor_row).min(new_rows.saturating_sub(1));
    *cursor_col = (*cursor_col).min(new_cols.saturating_sub(1));
}

fn materialize_row(
    row_index: usize,
    cells: &[TermCell],
    cursor_col: Option<usize>,
) -> RenderedTermRow {
    // Trim trailing default blank spaces, always keeping through cursor_col if present.
    let mut last_non_blank = 0usize;
    for (i, cell) in cells.iter().enumerate() {
        if cell.kind != CellKind::Normal || cell.ch != ' ' || !cell.style.is_plain() {
            last_non_blank = i + 1;
        }
    }
    if let Some(cc) = cursor_col {
        last_non_blank = last_non_blank.max(cc + 1).min(cells.len());
    }

    let mut text = String::with_capacity(last_non_blank + 4);
    let mut runs: Vec<(Range<usize>, CellStyle)> = Vec::new();

    for (col_idx, cell) in cells[..last_non_blank].iter().enumerate() {
        if cell.kind == CellKind::WideContinuation {
            continue;
        }
        let mut style = cell.style;
        let is_cursor_cell = match cursor_col {
            Some(cc) if cc == col_idx => true,
            Some(cc)
                if cell.kind == CellKind::WideLead
                    && cc == col_idx + 1
                    && cells
                        .get(cc)
                        .is_some_and(|c| c.kind == CellKind::WideContinuation) =>
            {
                true
            }
            _ => false,
        };
        if is_cursor_cell {
            style.inverse = !style.inverse;
        }
        let start = text.len();
        text.push(cell.ch);
        let end = text.len();

        if !style.is_plain() {
            if let Some((prev_range, prev_style)) = runs.last_mut()
                && prev_range.end == start
                && *prev_style == style
            {
                prev_range.end = end;
            } else {
                runs.push((start..end, style));
            }
        }
    }

    // Ensure empty rows still shape a single space height reliably in GPUI text layout.
    if text.is_empty() {
        text.push(' ');
    }

    RenderedTermRow {
        row_index,
        text: SharedString::from(text),
        runs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sgr_colors_bold_and_reset() {
        let mut term = TerminalEmulator::new(80, 10);
        term.feed_bytes(b"\x1b[1;32mOK\x1b[0m \x1b[38;5;196mERR\x1b[38;2;10;20;30mRGB\x1b[0m");

        let rows = term.render_range(0..1);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].text.starts_with("OK ERRRGB"));
        // Verify coalesced styled runs exist with valid colors.
        assert!(rows[0].runs.iter().any(|(r, s)| {
            &rows[0].text[r.clone()] == "OK" && s.bold && s.fg == TermColor::Indexed(2)
        }));
        assert!(rows[0].runs.iter().any(|(r, s)| {
            &rows[0].text[r.clone()] == "ERR" && s.fg == TermColor::Indexed(196)
        }));
        assert!(rows[0].runs.iter().any(|(r, s)| {
            &rows[0].text[r.clone()] == "RGB" && s.fg == TermColor::Rgb(10, 20, 30)
        }));
    }

    #[test]
    fn handles_cursor_movement_backspace_and_erase() {
        let mut term = TerminalEmulator::new(40, 8);
        term.feed_bytes(b"hello world\r\x1b[6C\x1b[Kbaud");
        let rows = term.render_range(0..1);
        assert!(rows[0].text.starts_with("hello baud"));

        // Clear screen and home cursor.
        term.feed_bytes(b"\x1b[2J\x1b[Hroot@bmc:~# ");
        assert_eq!(term.cursor_position(), (0, 12));
        let rows = term.render_range(0..1);
        assert!(rows[0].text.starts_with("root@bmc:~# "));
    }

    #[test]
    fn bounds_scrollback_memory_at_max_limit() {
        let mut term = TerminalEmulator::new(80, 24);
        for i in 0..3_500usize {
            let line = format!("bmc line {i}\r\n");
            term.feed_bytes(line.as_bytes());
        }
        assert_eq!(term.total_rows(), MAX_SCROLLBACK_ROWS + 24);
    }

    #[test]
    fn coalesces_styled_runs_with_utf8_boundaries() {
        let mut term = TerminalEmulator::new(80, 8);
        term.feed_bytes("\x1b[33m中文告警\x1b[0m OK".as_bytes());
        let rows = term.render_range(0..1);
        assert!(rows[0].text.starts_with("中文告警 OK"));
        let yellow_run = rows[0]
            .runs
            .iter()
            .find(|(_, s)| s.fg == TermColor::Indexed(3))
            .expect("yellow UTF-8 run");
        assert_eq!(&rows[0].text[yellow_run.0.clone()], "中文告警");
    }

    #[test]
    fn searches_scrollback_and_active_grid_rows() {
        use crate::core::search::SearchQuery;

        let mut term = TerminalEmulator::new(80, 4);
        for i in 0..8 {
            let line = if i % 3 == 0 {
                format!("row {i} \x1b[31mERROR\x1b[0m code\r\n")
            } else {
                format!("row {i} ok\r\n")
            };
            term.feed_bytes(line.as_bytes());
        }

        let matcher = CompiledMatcher::compile(&SearchQuery {
            pattern: "error".into(),
            use_regex: false,
            case_sensitive: false,
        })
        .unwrap();
        assert_eq!(term.search_matching_rows(&matcher), vec![0, 3, 6]);
    }

    #[test]
    fn alternate_screen_preserves_primary_buffer_and_scrollback() {
        let mut term = TerminalEmulator::new(80, 6);
        term.feed_bytes(b"shell line 1\r\nshell line 2");
        assert_eq!(term.cursor_position(), (1, 12));
        assert!(!term.modes().alt_screen);

        // Enter alternate screen (vim / top / UEFI Setup).
        term.feed_bytes(b"\x1b[?1049h\x1b[HUEFI Setup Menu\r\nItem 1");
        assert!(term.modes().alt_screen);
        assert_eq!(term.total_rows(), 6);
        assert!(term.render_range(0..1)[0].text.starts_with("UEFI Setup Menu"));

        // Leave alternate screen: primary text and cursor must be restored intact.
        term.feed_bytes(b"\x1b[?1049l");
        assert!(!term.modes().alt_screen);
        assert_eq!(term.cursor_position(), (1, 12));
        assert!(term.render_range(0..1)[0].text.starts_with("shell line 1"));
        assert!(term.render_range(1..2)[0].text.starts_with("shell line 2"));
    }

    #[test]
    fn handles_decckm_bracketed_paste_dsr_and_resize() {
        let mut term = TerminalEmulator::new(80, 12);
        let replies = term.feed_bytes(b"\x1b[?1;2004h\x1b[3;5H\x1b[6n\x1b[c");
        assert!(term.modes().app_cursor_keys);
        assert!(term.modes().bracketed_paste);
        assert_eq!(replies, vec![b"\x1b[3;5R".to_vec(), b"\x1b[?1;2c".to_vec()]);

        assert!(term.resize(100, 20));
        assert_eq!(term.modes().cols, 100);
        assert_eq!(term.modes().rows, 20);
        assert!(!term.resize(100, 20));

        term.feed_bytes(b"\x1b[?1;2004l");
        assert!(!term.modes().app_cursor_keys);
        assert!(!term.modes().bracketed_paste);
    }

    #[test]
    fn decstr_soft_reset_restores_scroll_margins_before_boot_logs() {
        // Reproduce real RPi5 sequence: TUI sets `CSI 1;35 r` on a 37-row screen, then
        // systemd/agetty sends `CSI ! p` (DECSTR) + `CSI 32766;32766 H` before reboot logs.
        let mut term = TerminalEmulator::new(120, 37);
        term.feed_bytes(b"\x1b[1;35r");
        term.feed_bytes(b"\x1b[!p\x1b]104\x07\x1b[?7h\x1b[6n\x1b[32766;32766H\x1b[6n\r\n");
        term.feed_bytes(b"boot line 1\r\nboot line 2\r\nboot line 3\r\n");

        let total = term.total_rows();
        assert!(total > 37, "boot lines after DECSTR must scroll normally");
        let tail = term.render_range((total - 4)..total);
        assert!(tail[0].text.starts_with("boot line 1"));
        assert!(tail[1].text.starts_with("boot line 2"));
        assert!(tail[2].text.starts_with("boot line 3"));
    }

    #[test]
    fn line_feed_below_stale_scroll_region_scrolls_instead_of_overwriting() {
        // Remote `stty rows 37` sets `CSI 0;37 r` on a 50-row local viewport, leaving cursor
        // at row 49 (> scroll_bottom = 36). Subsequent newlines must still scroll cleanly.
        let mut term = TerminalEmulator::new(100, 50);
        term.feed_bytes(b"\x1b[0;37r\x1b[50;1Hline A\r\nline B\r\nline C\r\n");
        let total = term.total_rows();
        assert!(total > 50);
        let tail = term.render_range((total - 4)..total);
        assert!(tail[0].text.starts_with("line A"));
        assert!(tail[1].text.starts_with("line B"));
        assert!(tail[2].text.starts_with("line C"));
    }

    #[test]
    fn recovers_hidden_cursor_on_primary_prompt_and_alt_screen_exit() {
        // Case 1: TUI hides cursor on primary screen (`cmatrix` killed via Ctrl+C) without `?25h`,
        // then bash prints prompt with `?2004h`.
        let mut term = TerminalEmulator::new(80, 10);
        term.feed_bytes(b"\x1b[?25l\x1b[?2004hroot@rpi5:~# ");
        let rows = term.render_range(0..1);
        assert!(
            rows[0].runs.iter().any(|(_, style)| style.inverse),
            "cursor block should be visible again at interactive shell prompt"
        );

        // Case 2: Alt-screen app hides cursor then leaves alt screen without `?25h`.
        term.feed_bytes(b"\x1b[?1049h\x1b[?25lTUI\x1b[?1049l");
        let rows = term.render_range(0..1);
        assert!(
            rows[0].runs.iter().any(|(_, style)| style.inverse),
            "leaving alt screen must restore primary cursor visibility"
        );
    }

    #[test]
    fn parses_itu_truecolor_colon_sgr_italic_strikethrough_and_da2() {
        let mut term = TerminalEmulator::new(80, 10);
        // ITU T.416 6-part colon TrueColor (`38:2::R:G:B` / `48:2::R:G:B`), italic `3`, strikethrough `9`.
        term.feed_bytes(b"\x1b[3;9;38:2::255:128:64;48:2::10:20:30mA\x1b[23;29;38:2:1:2:3;48:5:31mB\x1b[0m");
        let rows = term.render_range(0..1);
        assert!(rows[0].text.starts_with("AB"));
        let style_a = rows[0]
            .runs
            .iter()
            .find(|(r, _)| r.contains(&0))
            .expect("style for A")
            .1;
        assert_eq!(style_a.fg, TermColor::Rgb(255, 128, 64));
        assert_eq!(style_a.bg, TermColor::Rgb(10, 20, 30));
        assert!(style_a.italic);
        assert!(style_a.strikethrough);

        let style_b = rows[0]
            .runs
            .iter()
            .find(|(r, _)| r.contains(&1))
            .expect("style for B")
            .1;
        assert_eq!(style_b.fg, TermColor::Rgb(1, 2, 3));
        assert_eq!(style_b.bg, TermColor::Indexed(31));
        assert!(!style_b.italic);
        assert!(!style_b.strikethrough);

        let replies = term.feed_bytes(b"\x1b[>c");
        assert_eq!(replies, vec![b"\x1b[>0;276;0c".to_vec()]);
    }

    #[test]
    fn survives_malformed_utf8_extreme_csi_and_binary_fuzz_without_panic() {
        let mut term = TerminalEmulator::new(80, 24);
        // Pathological escape sequences: huge coordinates, zero/inverted scroll regions,
        // truncated UTF-8, broken ITU colon SGR, rapid alt-screen flips, and OSC floods.
        let adversarial: &[&[u8]] = &[
            b"\x1b[999999;999999H\x1b[999999L\x1b[999999M\x1b[999999@\x1b[999999P\x1b[999999X",
            b"\x1b[999999;1r\x1b[0;0r\x1b[25;1r\x1b[?1049h\x1b[?1049h\x1b[?1049l\x1b[?1049l",
            b"\x1b[38:2::999:999:999;48:5:999;38:2:m\xFF\xFE\xC0\xAF\xE2\x82\x1b]0;unterminated",
            b"\x1b[3J\x1b[2J\x1b[1K\x1b[0K\x1b[2K\x1b[!p\x1b[6n\x1b[c\x1b[>c",
        ];
        for seq in adversarial {
            let _ = term.feed_bytes(seq);
            term.resize(1, 1);
            term.resize(120, 40);
        }

        // 128 KiB deterministic PRNG fuzz stream with injected ESC/CSI/UTF-8 boundaries.
        let mut rng = 0xDEAD_BEEF_CAFE_BABEu64;
        let mut fuzz = Vec::with_capacity(128 * 1024);
        for i in 0..(128 * 1024) {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            let byte = match i % 29 {
                0 => 0x1B,
                1 => b'[',
                2 => b';',
                3 => b':',
                4 => b'\n',
                _ => (rng & 0xFF) as u8,
            };
            fuzz.push(byte);
        }
        for chunk in fuzz.chunks(137) {
            let _ = term.feed_bytes(chunk);
        }

        assert!(term.total_rows() <= MAX_SCROLLBACK_ROWS + 40);
        let total = term.total_rows();
        let rows = term.render_range(total.saturating_sub(40)..total);
        for row in rows {
            for (range, _) in &row.runs {
                assert!(row.text.is_char_boundary(range.start));
                assert!(row.text.is_char_boundary(range.end));
            }
        }
    }

    #[test]
    #[ignore = "heavy throughput & bounded-scrollback stress benchmark; run with --release -- --ignored --nocapture"]
    fn stress_500k_lines_terminal_ansi_flood_bounded_scrollback() {
        use std::time::Instant;

        let mut term = TerminalEmulator::new(120, 40);
        let chunk = b"\x1b[32m[12:34:56.789]\x1b[0m \x1b[1;36mINFO\x1b[0m sensor=42.5C vbus=5.01V seq=00012345\r\n"
            .repeat(200);
        let total_lines = 500_000usize;
        let batches = total_lines / 200;
        let total_bytes = (chunk.len() * batches) as f64;

        let start = Instant::now();
        for _ in 0..batches {
            let _ = term.feed_bytes(&chunk);
        }
        let elapsed = start.elapsed();

        assert!(
            term.total_rows() <= MAX_SCROLLBACK_ROWS + 40,
            "terminal scrollback exceeded hard cap: {}",
            term.total_rows()
        );
        let total = term.total_rows();
        let tail = term.render_range(total.saturating_sub(40)..total);
        assert_eq!(tail.len(), 40);

        let mib_per_sec = (total_bytes / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
        let lines_per_sec = total_lines as f64 / elapsed.as_secs_f64();
        eprintln!(
            "[BENCH terminal] {total_lines} ANSI lines ({:.1} MiB) in {:.2}s => {:.1} MiB/s ({:.0} lines/s), retained_rows={}",
            total_bytes / (1024.0 * 1024.0),
            elapsed.as_secs_f64(),
            mib_per_sec,
            lines_per_sec,
            term.total_rows()
        );
    }

    #[test]
    fn ignores_unrecognized_esc_and_csi_intermediates() {
        let mut term = TerminalEmulator::new(40, 10);
        // Save cursor at (0, 0), move to (2, 5), print text, then send Kitty keyboard `CSI > 1 u`
        // / `CSI < u`, xterm modifyOtherKeys `CSI > 4;2 m`, and `ESC ( c` charset designator.
        term.feed_bytes(b"\x1b[s\x1b[3;6Hhello\x1b[>4;2m\x1b[>1u\x1b[<u\x1b(cX");
        assert_eq!(term.screen.cursor_row, 2, "CSI > 1 u / < u must not restore saved cursor");
        assert_eq!(term.screen.cursor_col, 11, "ESC ( c must not clear screen or reset cursor");
        let rows = term.render_range(2..3);
        assert!(
            rows[0].text.contains("helloX"),
            "screen text should stay intact, got: {:?}",
            rows[0].text
        );
        // Style on 'X' (col 10) must remain default (not underline/dim from `CSI > 4;2 m`).
        let x_cell = term.screen.grid[2][10];
        assert_eq!(x_cell.ch, 'X');
        assert!(!x_cell.style.underline && !x_cell.style.dim);
    }

    #[test]
    fn bce_on_scroll_dch_ich_and_csi_dl_no_scrollback_and_short_colon_sgr() {
        let mut term = TerminalEmulator::new(10, 4);
        // Fill 4 rows, set blue background (44), then scroll up one line via LF.
        term.feed_bytes(b"r0\r\nr1\r\nr2\r\nr3\x1b[44m\r\n");
        assert_eq!(
            term.screen.grid[3][0].style.bg,
            TermColor::Indexed(4),
            "scrolled-in blank row must inherit active background (BCE)"
        );
        let scrollback_before_dl = term.screen.scrollback.len();
        assert_eq!(scrollback_before_dl, 1);

        // Move to row 0 and run CSI M (DL): must delete row 0 without pushing into scrollback.
        term.feed_bytes(b"\x1b[1;1H\x1b[M");
        assert_eq!(
            term.screen.scrollback.len(),
            scrollback_before_dl,
            "CSI M (DL) at row 0 must not pollute scrollback"
        );
        assert_eq!(
            term.screen.grid[3][0].style.bg,
            TermColor::Indexed(4),
            "CSI M newly exposed bottom row must use BCE background"
        );

        // CSI P (DCH) and CSI @ (ICH) must fill newly created cells with BCE background.
        let last_col = term.screen.cols - 1;
        term.feed_bytes(b"\x1b[1;1Habcde\x1b[1;2H\x1b[P");
        assert_eq!(
            term.screen.grid[0][last_col].style.bg,
            TermColor::Indexed(4),
            "CSI P trailing cell must use BCE background"
        );
        term.feed_bytes(b"\x1b[1;1H\x1b[@");
        assert_eq!(
            term.screen.grid[0][0].style.bg,
            TermColor::Indexed(4),
            "CSI @ inserted blank cell must use BCE background"
        );

        // Malformed short colon SGR `38:2;1m` must not consume the trailing `;1` (bold).
        term.feed_bytes(b"\x1b[0m\x1b[38:2;1mB");
        let b_cell = term.screen.grid[0][0];
        assert_eq!(b_cell.ch, 'B');
        assert!(b_cell.style.bold, "malformed 38:2 must not swallow following ;1m bold");
    }

    fn assert_wide_grid_invariant(screen: &TerminalScreen) {
        for (r, row) in screen.grid.iter().enumerate() {
            for (c, cell) in row.iter().enumerate() {
                match cell.kind {
                    CellKind::WideLead => {
                        assert!(
                            c + 1 < row.len() && row[c + 1].kind == CellKind::WideContinuation,
                            "row {r} col {c} has unpaired WideLead {:?}",
                            cell.ch
                        );
                    }
                    CellKind::WideContinuation => {
                        assert!(
                            c > 0 && row[c - 1].kind == CellKind::WideLead,
                            "row {r} col {c} has orphaned WideContinuation"
                        );
                    }
                    CellKind::Normal => {}
                }
            }
        }
    }

    #[test]
    fn cjk_wide_chars_occupy_two_columns_and_align_cursor_cpr_copy_and_search() {
        use crate::core::search::SearchQuery;

        assert_eq!(char_display_width('A'), 1);
        assert_eq!(char_display_width('中'), 2);
        assert_eq!(char_display_width('，'), 2);
        assert_eq!(char_display_width('あ'), 2);
        assert_eq!(char_display_width('한'), 2);
        assert_eq!(char_display_width('\u{0301}'), 0);
        assert_eq!(char_display_width('\u{E0B0}'), 1);
        assert_eq!(char_display_width('❯'), 1);

        let mut term = TerminalEmulator::new(40, 8);
        let replies = term.feed_bytes("ab中文cd\x1b[6n".as_bytes());
        assert_eq!(term.cursor_position(), (0, 8));
        assert_eq!(replies, vec![b"\x1b[1;9R".to_vec()]);
        assert_eq!(term.active_screen_text().lines().next(), Some("ab中文cd"));
        assert_wide_grid_invariant(&term.screen);

        // Search must match contiguous CJK text without spurious spaces from continuation cells.
        let matcher = CompiledMatcher::compile(&SearchQuery {
            pattern: String::from("中文cd"),
            case_sensitive: false,
            use_regex: false,
        })
        .unwrap();
        assert_eq!(term.search_matching_rows(&matcher), vec![0]);

        // Table column alignment: `ABCD` (4 cols) and `中文` (4 cols) both pad 5 spaces before col 10.
        term.clear();
        term.feed_bytes("ABCD\x1b[1;10H|\r\n中文\x1b[2;10H|".as_bytes());
        let rows = term.render_range(0..2);
        assert_eq!(rows[0].text.as_ref(), "ABCD     |");
        assert!(rows[1].text.starts_with("中文     |"));

        // Interactive bash/zsh CJK Backspace (`\x08\x08\x1b[K`) erases ONLY the last wide char.
        term.clear();
        term.feed_bytes("提示: 中文\x08\x08\x1b[K".as_bytes());
        assert_eq!(term.cursor_position(), (0, 8)); // 2+2+1+1+2 = 8
        assert_eq!(term.active_screen_text().lines().next(), Some("提示: 中"));
        assert_wide_grid_invariant(&term.screen);
    }

    #[test]
    fn cjk_wide_char_wraps_at_right_margin_and_repairs_split_overwrites_edits_and_resize() {
        let mut term = TerminalEmulator::new(20, 6);
        // 19 ASCII chars fill cols 0..18, leaving only 1 column (col 19) -> '中' must wrap to row 1.
        term.feed_bytes(format!("{}中", "a".repeat(19)).as_bytes());
        assert_eq!(term.cursor_position(), (1, 2));
        assert_eq!(term.screen.grid[0][19].ch, ' ');
        assert_eq!(term.screen.grid[1][0].ch, '中');
        assert_eq!(term.screen.grid[1][0].kind, CellKind::WideLead);
        assert_eq!(term.screen.grid[1][1].kind, CellKind::WideContinuation);
        assert_wide_grid_invariant(&term.screen);

        // Overwrite right half (col 1) with 'X' -> left half (col 0) cleared to space.
        term.feed_bytes(b"\x1b[2;2HX");
        assert_eq!(term.screen.grid[1][0].ch, ' ');
        assert_eq!(term.screen.grid[1][1].ch, 'X');
        assert_wide_grid_invariant(&term.screen);

        // Overwrite left half (col 0) of '文' with 'Y' -> right half (col 1) cleared to space.
        term.feed_bytes("\x1b[3;1H文\x1b[3;1HY".as_bytes());
        assert_eq!(term.screen.grid[2][0].ch, 'Y');
        assert_eq!(term.screen.grid[2][1].ch, ' ');
        assert_wide_grid_invariant(&term.screen);

        // Cursor positioned on WideContinuation (col 1 of '汉') highlights the owning WideLead.
        term.feed_bytes("\x1b[4;1H汉\x1b[4;2H".as_bytes());
        let row3 = term.render_range(3..4).pop().unwrap();
        assert_eq!(row3.text.as_ref(), "汉");
        assert!(
            row3.runs
                .iter()
                .any(|(r, s)| &row3.text[r.clone()] == "汉" && s.inverse),
            "cursor on WideContinuation must invert owning WideLead cell"
        );

        // Split-range erase (`CSI K`), delete (`CSI P`), insert pushing off right edge (`CSI @`),
        // and narrowing resize must all preserve wide-cell pairing invariants.
        term.feed_bytes("\x1b[5;1H中文测试\x1b[5;2H\x1b[K".as_bytes());
        assert_wide_grid_invariant(&term.screen);
        term.feed_bytes("\x1b[5;1H中文测试\x1b[5;2H\x1b[1P".as_bytes());
        assert_wide_grid_invariant(&term.screen);
        // Fill row 5 with 10 wide chars (20 cols), then insert 1 space at col 0 pushing col 18/19 off.
        term.feed_bytes(format!("\x1b[6;1H{}\x1b[6;1H\x1b[@", "中".repeat(10)).as_bytes());
        assert_wide_grid_invariant(&term.screen);

        // Resize wider (45 cols), fill with wide chars, then narrow to 41 cols (odd boundary).
        term.resize(45, 6);
        term.feed_bytes(format!("\x1b[1;1H{}", "汉".repeat(22)).as_bytes());
        term.resize(41, 6);
        assert_wide_grid_invariant(&term.screen);
    }
}
