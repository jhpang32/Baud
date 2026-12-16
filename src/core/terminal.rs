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
/// Hard upper bound on in-memory terminal scrollback rows (guarantees flat bounded RAM).
/// Complete unbounded history is always persisted to disk via `LogStore`.
pub const MAX_SCROLLBACK_ROWS: usize = 2_000;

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
    pub underline: bool,
    pub inverse: bool,
}

impl CellStyle {
    #[inline]
    pub fn is_plain(self) -> bool {
        self.fg == TermColor::Default
            && self.bg == TermColor::Default
            && !self.bold
            && !self.dim
            && !self.underline
            && !self.inverse
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TermCell {
    ch: char,
    style: CellStyle,
}

impl Default for TermCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            style: CellStyle::default(),
        }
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

/// Bounded VT100 / ANSI screen buffer implementing [`vte::Perform`].
pub struct TerminalScreen {
    cols: usize,
    rows: usize,
    scrollback: VecDeque<Vec<TermCell>>,
    grid: Vec<Vec<TermCell>>,
    cursor_row: usize,
    cursor_col: usize,
    pending_wrap: bool,
    saved_cursor: Option<(usize, usize)>,
    cursor_visible: bool,
    scroll_top: usize,
    scroll_bottom: usize,
    style: CellStyle,
}

impl TerminalScreen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(20);
        let rows = rows.max(4);
        let grid = (0..rows).map(|_| blank_row(cols)).collect();
        Self {
            cols,
            rows,
            scrollback: VecDeque::new(),
            grid,
            cursor_row: 0,
            cursor_col: 0,
            pending_wrap: false,
            saved_cursor: None,
            cursor_visible: true,
            scroll_top: 0,
            scroll_bottom: rows - 1,
            style: CellStyle::default(),
        }
    }

    pub fn clear_all(&mut self) {
        self.scrollback.clear();
        for row in &mut self.grid {
            row.fill(TermCell::default());
        }
        self.cursor_row = 0;
        self.cursor_col = 0;
        self.pending_wrap = false;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.style = CellStyle::default();
    }

    /// Total scrollable lines (`scrollback + active grid rows`).
    #[inline]
    pub fn total_rows(&self) -> usize {
        self.scrollback.len() + self.rows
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
            let line: String = row.iter().map(|c| c.ch).collect();
            out.push_str(line.trim_end());
        }
        out
    }

    /// Scan all terminal rows (scrollback + active grid) and return 0-based global row indices
    /// whose trimmed text matches `matcher`.
    pub fn search_matching_rows(&self, matcher: &CompiledMatcher) -> Vec<usize> {
        let total = self.total_rows();
        let sb_len = self.scrollback.len();
        let mut matches = Vec::new();
        let mut line_buf = String::with_capacity(self.cols);

        for global_idx in 0..total {
            let cells: &[TermCell] = if global_idx < sb_len {
                &self.scrollback[global_idx]
            } else {
                &self.grid[global_idx - sb_len]
            };
            line_buf.clear();
            let mut last_non_space = 0usize;
            for cell in cells {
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
        let sb_len = self.scrollback.len();
        let active_cursor_global = sb_len + self.cursor_row;

        let mut out = Vec::with_capacity(end - range.start);
        for global_idx in range.start..end {
            let cells: &[TermCell] = if global_idx < sb_len {
                &self.scrollback[global_idx]
            } else {
                &self.grid[global_idx - sb_len]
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

    fn scroll_region_up(&mut self, count: usize) {
        let top = self.scroll_top.min(self.rows - 1);
        let bottom = self.scroll_bottom.min(self.rows - 1);
        if top > bottom {
            return;
        }
        let region_len = bottom - top + 1;
        let n = count.min(region_len);

        for _ in 0..n {
            let removed = self.grid.remove(top);
            if top == 0 && bottom == self.rows - 1 {
                if self.scrollback.len() >= MAX_SCROLLBACK_ROWS {
                    self.scrollback.pop_front();
                }
                self.scrollback.push_back(removed);
            }
            self.grid.insert(bottom, blank_row(self.cols));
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
            self.grid.insert(top, blank_row(self.cols));
        }
    }

    fn line_feed(&mut self) {
        self.pending_wrap = false;
        if self.cursor_row == self.scroll_bottom {
            self.scroll_region_up(1);
        } else if self.cursor_row + 1 < self.rows {
            self.cursor_row += 1;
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
                4 => self.style.underline = true,
                7 => self.style.inverse = true,
                22 => {
                    self.style.bold = false;
                    self.style.dim = false;
                }
                24 => self.style.underline = false,
                27 => self.style.inverse = false,
                30..=37 => self.style.fg = TermColor::Indexed((code - 30) as u8),
                39 => self.style.fg = TermColor::Default,
                40..=47 => self.style.bg = TermColor::Indexed((code - 40) as u8),
                49 => self.style.bg = TermColor::Default,
                90..=97 => self.style.fg = TermColor::Indexed((code - 90 + 8) as u8),
                100..=107 => self.style.bg = TermColor::Indexed((code - 100 + 8) as u8),
                38 | 48 => {
                    let is_fg = code == 38;
                    // Support both colon-separated (38:5:196) and semicolon-separated (38;5;196).
                    let color = if sub.len() >= 3 && sub[1] == 5 {
                        Some(TermColor::Indexed(sub[2].min(255) as u8))
                    } else if sub.len() >= 5 && sub[1] == 2 {
                        Some(TermColor::Rgb(
                            sub[2].min(255) as u8,
                            sub[3].min(255) as u8,
                            sub[4].min(255) as u8,
                        ))
                    } else if let Some(mode_slice) = iter.next() {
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
        if self.pending_wrap {
            self.cursor_col = 0;
            self.line_feed();
        }
        if self.cursor_row < self.rows && self.cursor_col < self.cols {
            self.grid[self.cursor_row][self.cursor_col] = TermCell {
                ch: c,
                style: self.style,
            };
        }
        if self.cursor_col + 1 >= self.cols {
            self.pending_wrap = true;
        } else {
            self.cursor_col += 1;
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

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        match byte {
            b'7' => self.saved_cursor = Some((self.cursor_row, self.cursor_col)),
            b'8' => {
                if let Some((r, c)) = self.saved_cursor {
                    self.cursor_row = r.min(self.rows - 1);
                    self.cursor_col = c.min(self.cols - 1);
                    self.pending_wrap = false;
                }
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

        // DEC private mode sequences (CSI ? ... h / l)
        if intermediates == *b"?" {
            let mode = param_raw(0);
            if mode == 25 {
                match action {
                    'h' => self.cursor_visible = true,
                    'l' => self.cursor_visible = false,
                    _ => {}
                }
            }
            return;
        }

        match action {
            'm' => self.apply_sgr(params),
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
                let blank = TermCell {
                    ch: ' ',
                    style: CellStyle {
                        bg: self.style.bg,
                        ..Default::default()
                    },
                };
                match mode {
                    0 => {
                        for cell in &mut self.grid[self.cursor_row][self.cursor_col..] {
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
                        for cell in &mut self.grid[self.cursor_row][..end] {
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
                let blank = TermCell {
                    ch: ' ',
                    style: CellStyle {
                        bg: self.style.bg,
                        ..Default::default()
                    },
                };
                let row = &mut self.grid[self.cursor_row];
                match mode {
                    0 => {
                        for cell in &mut row[self.cursor_col..] {
                            *cell = blank;
                        }
                    }
                    1 => {
                        let end = (self.cursor_col + 1).min(self.cols);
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
                for cell in &mut self.grid[self.cursor_row][self.cursor_col..end] {
                    *cell = TermCell::default();
                }
            }
            'P' => {
                let n = param_or(0, 1).min(self.cols - self.cursor_col);
                let row = &mut self.grid[self.cursor_row];
                row.drain(self.cursor_col..self.cursor_col + n);
                row.resize(self.cols, TermCell::default());
            }
            '@' => {
                let n = param_or(0, 1).min(self.cols - self.cursor_col);
                let row = &mut self.grid[self.cursor_row];
                for _ in 0..n {
                    row.insert(self.cursor_col, TermCell::default());
                }
                row.truncate(self.cols);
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
                    self.scroll_region_up(n);
                    self.scroll_top = saved_top;
                }
            }
            'S' => self.scroll_region_up(param_or(0, 1)),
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

    /// Feed raw incoming serial bytes into the VTE state machine (runs on the background OS thread).
    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.screen, bytes);
    }

    pub fn clear(&mut self) {
        self.screen.clear_all();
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

    pub fn feed_bytes(&self, bytes: &[u8]) {
        if let Ok(mut guard) = self.0.lock() {
            guard.feed_bytes(bytes);
        }
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.0.lock() {
            guard.clear();
        }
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

fn materialize_row(
    row_index: usize,
    cells: &[TermCell],
    cursor_col: Option<usize>,
) -> RenderedTermRow {
    // Trim trailing default blank spaces, always keeping through cursor_col if present.
    let mut last_non_blank = 0usize;
    for (i, cell) in cells.iter().enumerate() {
        if cell.ch != ' ' || !cell.style.is_plain() {
            last_non_blank = i + 1;
        }
    }
    if let Some(cc) = cursor_col {
        last_non_blank = last_non_blank.max(cc + 1).min(cells.len());
    }

    let mut text = String::with_capacity(last_non_blank + 4);
    let mut runs: Vec<(Range<usize>, CellStyle)> = Vec::new();

    for (col_idx, cell) in cells[..last_non_blank].iter().enumerate() {
        let mut style = cell.style;
        if cursor_col == Some(col_idx) {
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
}
