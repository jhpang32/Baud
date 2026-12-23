use super::helpers::floor_utf8_boundary;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum SelectionKind {
    /// Whole-line selection (gutter click, triple-click, Vim Visual `v`/`V`, Ctrl+A).
    #[default]
    Line,
    /// Character-range selection within one line or across multiple lines.
    Char,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct TextPoint {
    pub(super) row: usize,
    /// UTF-8 byte offset into `LogLine::text`.
    pub(super) col: usize,
}

/// O(1)-RAM line & character-range selection state for the virtualized log viewport.
///
/// Stores only 0-based displayed row indices and UTF-8 byte offsets, never log text,
/// so selecting across 1M+ disk-backed lines has zero memory overhead.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct LogSelection {
    pub(super) cursor: Option<usize>,
    pub(super) anchor: Option<usize>,
    pub(super) char_anchor: Option<TextPoint>,
    pub(super) char_cursor: Option<TextPoint>,
    pub(super) kind: SelectionKind,
    pub(super) visual_mode: bool,
    pub(super) dragging: bool,
}

impl LogSelection {
    pub(super) fn clear(&mut self) {
        self.cursor = None;
        self.anchor = None;
        self.char_anchor = None;
        self.char_cursor = None;
        self.kind = SelectionKind::Line;
        self.visual_mode = false;
        self.dragging = false;
    }

    pub(super) fn has_selection(&self) -> bool {
        self.range().is_some()
    }

    /// Ordered `(start, end)` character span when an active non-empty character selection exists.
    pub(super) fn char_span(&self) -> Option<(TextPoint, TextPoint)> {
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
    pub(super) fn line_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        if self.kind != SelectionKind::Line {
            return None;
        }
        let (a, c) = (self.anchor?, self.cursor?);
        Some(a.min(c)..=a.max(c))
    }

    /// Inclusive displayed-row range for any active selection (line or character span).
    pub(super) fn range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        if let Some((start, end)) = self.char_span() {
            Some(start.row..=end.row)
        } else {
            self.line_range()
        }
    }

    /// Inclusive displayed-row range to copy: active selection range, or the single cursor row.
    pub(super) fn copy_range(&self) -> Option<std::ops::RangeInclusive<usize>> {
        self.range()
            .or_else(|| self.cursor.map(|c| c..=c))
    }

    /// Byte range within `line_text` highlighted for character-level selection on `row`.
    pub(super) fn row_text_selection(&self, row: usize, line_text: &str) -> Option<std::ops::Range<usize>> {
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

    pub(super) fn contains(&self, row: usize) -> bool {
        self.range().is_some_and(|r| r.contains(&row))
    }

    pub(super) fn selected_count(&self) -> usize {
        self.range().map_or(0, |r| r.end() - r.start() + 1)
    }

    pub(super) fn start_mouse_line(&mut self, row: usize, extend: bool) {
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

    pub(super) fn start_mouse_char(&mut self, row: usize, col: usize, extend: bool) {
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

    pub(super) fn select_char_range(&mut self, row: usize, range: std::ops::Range<usize>) {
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

    pub(super) fn extend_mouse_line(&mut self, row: usize) -> bool {
        if !self.dragging || self.kind != SelectionKind::Line || self.cursor == Some(row) {
            return false;
        }
        if self.anchor.is_none() {
            self.anchor = Some(row);
        }
        self.cursor = Some(row);
        true
    }

    pub(super) fn extend_mouse_char(&mut self, row: usize, col: usize) -> bool {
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

    pub(super) fn select_for_right_click(&mut self, row: usize) {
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

    pub(super) fn toggle_visual(&mut self, fallback_row: usize) {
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

    pub(super) fn exit_visual(&mut self) {
        self.visual_mode = false;
        self.kind = SelectionKind::Line;
        self.anchor = None;
        self.char_anchor = None;
        self.char_cursor = None;
        self.dragging = false;
    }

    pub(super) fn move_cursor(&mut self, row: usize) {
        self.cursor = Some(row);
        if !self.visual_mode {
            self.kind = SelectionKind::Line;
            self.anchor = None;
            self.char_anchor = None;
            self.char_cursor = None;
        }
    }

    pub(super) fn swap_visual_ends(&mut self) {
        if self.visual_mode
            && let (Some(a), Some(c)) = (self.anchor, self.cursor)
        {
            self.anchor = Some(c);
            self.cursor = Some(a);
        }
    }

    pub(super) fn select_all(&mut self, row_count: usize) {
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


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HexCopyMode {
    HexBytes,
    HexDump,
    Ascii,
}
