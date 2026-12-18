use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    App, Div, FontWeight, HighlightStyle, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Point, SharedString, Stateful, Styled as _, StyledText, TextLayout, div, point, px,
};

use crate::core::log_store::{LogLevel, LogLine, find_level_highlight_spans};
use crate::core::search::CompiledMatcher;

/// Fixed row height required by `uniform_list` to guarantee O(1) layout cost.
pub const LOG_ROW_HEIGHT: Pixels = px(20.);

/// Result of hit-testing a mouse position against a rendered log row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogRowHit {
    /// Mouse is to the left of the log text (line number / timestamp gutter).
    Gutter,
    /// Mouse is inside (or past the end of) the log text at the given UTF-8 byte offset.
    Text(usize),
}

/// Output of rendering a single virtualized log row, pairing the row element with its
/// `StyledText` layout handle for pixel-accurate character hit-testing.
pub struct RenderedLogRow {
    pub element: Stateful<Div>,
    pub text_layout: TextLayout,
}

/// Per-row visual flags for rendering a virtualized log row.
#[derive(Debug, Clone, Default)]
pub struct LogRowRenderState {
    pub visual_row_idx: usize,
    pub is_matched: bool,
    pub is_active_match: bool,
    pub is_selected: bool,
    pub is_cursor: bool,
    /// Optional intra-line UTF-8 byte selection range for character-level mouse selection.
    pub text_selection: Option<Range<usize>>,
}

/// Map a window-space mouse position to either the row gutter or a UTF-8 byte offset
/// inside the row's log text using GPUI's shaped `TextLayout`.
pub fn hit_test_log_text(
    layout: &TextLayout,
    position: Point<Pixels>,
    line_len: usize,
) -> LogRowHit {
    let bounds = layout.bounds();
    if position.x < bounds.origin.x {
        return LogRowHit::Gutter;
    }
    if line_len == 0 {
        return LogRowHit::Text(0);
    }
    let rel_x = (position.x - bounds.origin.x).max(px(0.));
    let idx = if let Some(wrapped) = layout.line_layout_for_index(0) {
        wrapped.unwrapped_layout.closest_index_for_x(rel_x)
    } else {
        match layout.index_for_position(point(position.x, bounds.center().y)) {
            Ok(i) | Err(i) => i,
        }
    };
    LogRowHit::Text(idx.min(line_len))
}

/// Render a single virtualized log row with BIOS error/warning syntax highlighting,
/// line or intra-line selection emphasis, and optional search match highlighting.
pub fn render_log_row(
    line: LogLine,
    state: LogRowRenderState,
    matcher: Option<&CompiledMatcher>,
    cx: &App,
) -> RenderedLogRow {
    let theme = cx.theme();
    let line_number = SharedString::from(format!("{:>7}", line.index + 1));

    let is_tx_echo = line.text.starts_with("[TX");
    let effective_level = if is_tx_echo {
        LogLevel::Info
    } else {
        line.level
    };
    let text_color = if is_tx_echo {
        theme.primary
    } else {
        match effective_level {
            LogLevel::Error => theme.danger,
            LogLevel::Warn => theme.warning,
            LogLevel::Debug => theme.muted_foreground,
            LogLevel::Info => theme.foreground,
        }
    };

    let has_text_selection = state.text_selection.is_some();
    let row_bg = if state.is_selected && state.is_cursor {
        theme.primary.opacity(0.32)
    } else if state.is_selected {
        theme.primary.opacity(0.22)
    } else if state.is_active_match {
        theme.primary.opacity(0.24)
    } else if state.is_matched {
        theme.warning.opacity(0.11)
    } else if effective_level == LogLevel::Error {
        theme.danger.opacity(0.07)
    } else if effective_level == LogLevel::Warn {
        theme.warning.opacity(0.055)
    } else if state.is_cursor {
        theme.list_hover
    } else if state.visual_row_idx.is_multiple_of(2) {
        theme.background
    } else {
        theme.list_even
    };

    let level_accent = if state.is_selected || has_text_selection || state.is_cursor {
        theme.primary
    } else {
        match effective_level {
            LogLevel::Error => theme.danger,
            LogLevel::Warn => theme.warning,
            LogLevel::Info | LogLevel::Debug => theme.transparent,
        }
    };

    let syntax_spans = find_level_highlight_spans(&line.text, effective_level);
    let search_spans = if state.is_matched
        && let Some(matcher) = matcher
    {
        matcher.find_highlight_ranges(&line.text)
    } else {
        Vec::new()
    };

    let styled_text = if syntax_spans.is_empty() && search_spans.is_empty() && !has_text_selection {
        StyledText::new(line.text)
    } else {
        let syntax_style = match effective_level {
            LogLevel::Error => HighlightStyle {
                color: Some(theme.danger),
                background_color: Some(theme.danger.opacity(0.18)),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            LogLevel::Warn => HighlightStyle {
                color: Some(theme.warning),
                background_color: Some(theme.warning.opacity(0.18)),
                font_weight: Some(FontWeight::BOLD),
                ..Default::default()
            },
            LogLevel::Info | LogLevel::Debug => HighlightStyle::default(),
        };
        let search_style = HighlightStyle {
            background_color: Some(if state.is_active_match {
                theme.warning.opacity(0.55)
            } else {
                theme.warning.opacity(0.32)
            }),
            color: Some(theme.foreground),
            ..Default::default()
        };
        let sel_alpha = if theme.is_dark() { 0.42 } else { 0.28 };
        let selection_style = HighlightStyle {
            background_color: Some(theme.primary.opacity(sel_alpha)),
            color: Some(theme.foreground),
            ..Default::default()
        };
        let highlights = merge_log_highlights(
            &syntax_spans,
            syntax_style,
            &search_spans,
            search_style,
            state.text_selection.as_ref(),
            selection_style,
        );
        StyledText::new(line.text).with_highlights(highlights)
    };
    let text_layout = styled_text.layout().clone();

    let text_el = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .cursor_text()
        .text_color(text_color)
        .child(styled_text)
        .into_any_element();

    let element = h_flex()
        .id(("log-row", line.index))
        .w_full()
        .h(LOG_ROW_HEIGHT)
        .pl_1p5()
        .pr_2()
        .gap_2()
        .items_center()
        .bg(row_bg)
        .border_l_2()
        .border_color(level_accent)
        .hover(|style| {
            if state.is_selected {
                style.bg(theme.primary.opacity(0.30))
            } else {
                style.bg(theme.list_hover)
            }
        })
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .child(
            div()
                .w(px(62.))
                .flex_shrink_0()
                .text_color(
                    if state.is_active_match
                        || state.is_selected
                        || has_text_selection
                        || state.is_cursor
                    {
                        theme.primary
                    } else if effective_level == LogLevel::Error {
                        theme.danger.opacity(0.8)
                    } else if effective_level == LogLevel::Warn {
                        theme.warning.opacity(0.8)
                    } else {
                        theme.muted_foreground.opacity(0.65)
                    },
                )
                .whitespace_nowrap()
                .child(line_number),
        )
        .child(
            div()
                .w(px(88.))
                .flex_shrink_0()
                .text_color(theme.muted_foreground)
                .whitespace_nowrap()
                .child(line.timestamp),
        )
        .child(text_el);

    RenderedLogRow {
        element,
        text_layout,
    }
}

/// Merge sorted non-overlapping syntax, search, and character-selection highlight spans
/// (selection takes highest background priority, then search, then syntax, while preserving
/// syntax bold weight).
fn merge_log_highlights(
    syntax_ranges: &[Range<usize>],
    syntax_hl: HighlightStyle,
    search_ranges: &[Range<usize>],
    search_hl: HighlightStyle,
    selection_range: Option<&Range<usize>>,
    selection_hl: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let sel_range = selection_range.filter(|r| r.start < r.end);
    if search_ranges.is_empty() && sel_range.is_none() {
        return syntax_ranges
            .iter()
            .cloned()
            .map(|r| (r, syntax_hl))
            .collect();
    }
    if syntax_ranges.is_empty() && sel_range.is_none() {
        return search_ranges
            .iter()
            .cloned()
            .map(|r| (r, search_hl))
            .collect();
    }
    if syntax_ranges.is_empty() && search_ranges.is_empty() {
        return sel_range
            .cloned()
            .map(|r| vec![(r, selection_hl)])
            .unwrap_or_default();
    }

    let mut cuts = Vec::with_capacity((syntax_ranges.len() + search_ranges.len() + 1) * 2);
    for r in syntax_ranges {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    for r in search_ranges {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    if let Some(r) = sel_range {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut merged = Vec::with_capacity(cuts.len());
    let mut sy = 0usize;
    let mut se = 0usize;

    for pair in cuts.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        while sy < syntax_ranges.len() && syntax_ranges[sy].end <= start {
            sy += 1;
        }
        while se < search_ranges.len() && search_ranges[se].end <= start {
            se += 1;
        }

        let in_syntax = syntax_ranges
            .get(sy)
            .is_some_and(|r| r.start <= start && r.end >= end);
        let in_search = search_ranges
            .get(se)
            .is_some_and(|r| r.start <= start && r.end >= end);
        let in_sel = sel_range.is_some_and(|r| r.start <= start && r.end >= end);

        let style = match (in_syntax, in_search, in_sel) {
            (true, _, true) => {
                let mut combined = syntax_hl;
                combined.background_color = selection_hl.background_color;
                combined.color = selection_hl.color;
                Some(combined)
            }
            (false, _, true) => Some(selection_hl),
            (true, true, false) => {
                let mut combined = syntax_hl;
                combined.background_color = search_hl.background_color;
                combined.color = search_hl.color;
                Some(combined)
            }
            (true, false, false) => Some(syntax_hl),
            (false, true, false) => Some(search_hl),
            (false, false, false) => None,
        };
        if let Some(style) = style {
            merged.push((start..end, style));
        }
    }

    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::rgb;

    #[test]
    fn merges_syntax_search_and_selection_highlights_without_overlap() {
        let syntax = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            color: Some(rgb(0xFF3333).into()),
            background_color: Some(rgb(0x441111).into()),
            ..Default::default()
        };
        let search = HighlightStyle {
            color: Some(rgb(0xFFFFFF).into()),
            background_color: Some(rgb(0xFFAA00).into()),
            ..Default::default()
        };
        let selection = HighlightStyle {
            color: Some(rgb(0xEEEEEE).into()),
            background_color: Some(rgb(0x2266FF).into()),
            ..Default::default()
        };

        let sel = 6..15;
        let merged = merge_log_highlights(
            std::slice::from_ref(&(2..8)),
            syntax,
            std::slice::from_ref(&(5..12)),
            search,
            Some(&sel),
            selection,
        );
        // Expected disjoint segments:
        // 2..5 (syntax), 5..6 (syntax+search), 6..8 (syntax+selection), 8..15 (selection)
        assert_eq!(merged.len(), 5);
        assert_eq!(merged[0].0, 2..5);
        assert_eq!(merged[0].1.background_color, syntax.background_color);
        assert_eq!(merged[1].0, 5..6);
        assert_eq!(merged[1].1.font_weight, Some(FontWeight::BOLD));
        assert_eq!(merged[1].1.background_color, search.background_color);
        assert_eq!(merged[2].0, 6..8);
        assert_eq!(merged[2].1.font_weight, Some(FontWeight::BOLD));
        assert_eq!(merged[2].1.background_color, selection.background_color);
        assert_eq!(merged[3].0, 8..12);
        assert_eq!(merged[3].1.font_weight, None);
        assert_eq!(merged[3].1.background_color, selection.background_color);
        assert_eq!(merged[4].0, 12..15);
        assert_eq!(merged[4].1.background_color, selection.background_color);
    }
}
