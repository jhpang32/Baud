use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    App, Div, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, Point, SharedString, Stateful, Styled as _, StyledText, TextLayout,
    div, point, px, rgb,
};

use crate::core::highlight::{HighlightProfile, HighlightSpan, HighlightTone};
use crate::core::log_store::{LogLine, TimestampMode, format_delta_ms, is_marker_line};
use crate::core::search::CompiledMatcher;

/// Compute fixed row height for `uniform_list` at the given monospace font size (`9..=24` px),
/// preserving O(1) layout cost (`20px` at default `12px` font size).
pub fn log_row_height(font_size: u8) -> Pixels {
    px((f32::from(font_size) * 1.65).round().max(f32::from(font_size) + 6.0))
}

/// Width of the pinned line-number gutter at the given font size.
#[inline]
fn line_number_gutter_px(font_size: u8) -> f32 {
    (f32::from(font_size) * 5.2).ceil()
}

/// Width of the pinned timestamp gutter (`HH:MM:SS.mmm`) at the given font size.
#[inline]
fn timestamp_gutter_px(font_size: u8) -> f32 {
    (f32::from(font_size) * 7.4).ceil()
}

/// Approximate horizontal pixels occupied by non-text row chrome (left border/padding,
/// pinned line-number + optional timestamp gutters, gaps, right padding, and vertical scrollbar).
pub fn log_text_chrome_width(font_size: u8, show_timestamp: bool) -> f32 {
    if show_timestamp {
        44.0 + line_number_gutter_px(font_size) + timestamp_gutter_px(font_size)
    } else {
        36.0 + line_number_gutter_px(font_size)
    }
}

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
    pub font_size: u8,
    pub h_scroll_px: f32,
    pub timestamp_mode: TimestampMode,
    /// Elapsed milliseconds since previous displayed row (populated when `timestamp_mode == Delta`).
    pub delta_ms: Option<u32>,
    pub is_matched: bool,
    pub is_active_match: bool,
    pub is_selected: bool,
    pub is_cursor: bool,
    /// Optional intra-line UTF-8 byte selection range for character-level mouse selection.
    pub text_selection: Option<Range<usize>>,
}

/// Map a window-space mouse position to either the row gutter or a UTF-8 byte offset
/// inside the row's log text using GPUI's shaped `TextLayout` (accounting for horizontal scroll).
pub fn hit_test_log_text(
    layout: &TextLayout,
    position: Point<Pixels>,
    line_len: usize,
    h_scroll_px: f32,
) -> LogRowHit {
    let bounds = layout.bounds();
    let text_clip_left = bounds.origin.x + px(h_scroll_px.max(0.0));
    if position.x < text_clip_left {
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

fn tone_color(tone: HighlightTone, cx: &App) -> Hsla {
    let theme = cx.theme();
    match tone {
        HighlightTone::Error => theme.danger,
        HighlightTone::Warn => theme.warning,
        HighlightTone::Info => theme.info,
        HighlightTone::Debug => theme.muted_foreground,
        HighlightTone::Success => theme.success,
        HighlightTone::Accent => theme.primary,
        HighlightTone::Custom(hex) => rgb(hex).into(),
    }
}

/// Render a single virtualized log row with pluggable syntax highlighting (`HighlightProfile`),
/// line or intra-line selection emphasis, and optional search match highlighting.
pub fn render_log_row(
    line: LogLine,
    state: LogRowRenderState,
    highlight: &HighlightProfile,
    matcher: Option<&CompiledMatcher>,
    cx: &App,
) -> RenderedLogRow {
    let theme = cx.theme();
    let line_number = SharedString::from(format!("{:>7}", line.index + 1));

    let is_marker = is_marker_line(line.text.as_ref());
    let is_tx_echo = !is_marker && line.text.starts_with("[TX");
    let line_hl = if is_marker || is_tx_echo {
        Default::default()
    } else {
        highlight.evaluate(line.text.as_ref())
    };

    let text_color = if is_marker {
        theme.warning
    } else if is_tx_echo {
        theme.primary
    } else {
        match line_hl.row_text {
            Some(tone) => tone_color(tone, cx),
            None => theme.foreground,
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
    } else if is_marker {
        theme.warning.opacity(if theme.is_dark() { 0.14 } else { 0.11 })
    } else if let Some(tint_tone) = line_hl.row_tint {
        let alpha = match tint_tone {
            HighlightTone::Error => 0.07,
            HighlightTone::Warn => 0.055,
            _ => 0.06,
        };
        tone_color(tint_tone, cx).opacity(alpha)
    } else if state.is_cursor {
        theme.list_hover
    } else if state.visual_row_idx.is_multiple_of(2) {
        theme.background
    } else {
        theme.list_even
    };

    let level_accent = if state.is_selected || has_text_selection || state.is_cursor {
        theme.primary
    } else if is_marker {
        theme.warning
    } else if let Some(tint_tone) = line_hl.row_tint {
        tone_color(tint_tone, cx)
    } else {
        theme.transparent
    };

    let search_spans = if state.is_matched
        && let Some(matcher) = matcher
    {
        matcher.find_highlight_ranges(&line.text)
    } else {
        Vec::new()
    };

    let styled_text = if !is_marker
        && line_hl.spans.is_empty()
        && search_spans.is_empty()
        && !has_text_selection
    {
        StyledText::new(line.text)
    } else {
        let mut syntax_styles: Vec<(Range<usize>, HighlightStyle)> = if is_marker
            && !line.text.is_empty()
        {
            vec![(
                0..line.text.len(),
                HighlightStyle {
                    color: Some(theme.warning),
                    font_weight: Some(FontWeight::SEMIBOLD),
                    ..Default::default()
                },
            )]
        } else {
            line_hl
                .spans
                .iter()
                .map(|span| (span.range.clone(), syntax_span_style(span, cx)))
                .collect()
        };
        if syntax_styles.is_empty() && search_spans.is_empty() && !has_text_selection {
            StyledText::new(line.text)
        } else {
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
                &syntax_styles,
                &search_spans,
                search_style,
                state.text_selection.as_ref(),
                selection_style,
            );
            syntax_styles.clear();
            StyledText::new(line.text).with_highlights(highlights)
        }
    };
    let text_layout = styled_text.layout().clone();

    let font_size = state.font_size.max(9);
    let row_height = log_row_height(font_size);
    let line_num_w = px(line_number_gutter_px(font_size));
    let ts_w = px(timestamp_gutter_px(font_size));
    let h_scroll_px = state.h_scroll_px.max(0.0);

    let text_inner = if h_scroll_px > 0.0 {
        div()
            .ml(px(-h_scroll_px))
            .whitespace_nowrap()
            .child(styled_text)
    } else {
        div().whitespace_nowrap().child(styled_text)
    };

    let text_el = div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .cursor_text()
        .text_color(text_color)
        .child(text_inner)
        .into_any_element();

    let mut element = h_flex()
        .id(("log-row", line.index))
        .w_full()
        .h(row_height)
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
        .text_size(px(f32::from(font_size)))
        .child(
            div()
                .w(line_num_w)
                .flex_shrink_0()
                .text_color(
                    if state.is_active_match
                        || state.is_selected
                        || has_text_selection
                        || state.is_cursor
                    {
                        theme.primary
                    } else if is_marker {
                        theme.warning.opacity(0.9)
                    } else if let Some(tint_tone) = line_hl.row_tint {
                        tone_color(tint_tone, cx).opacity(0.8)
                    } else {
                        theme.muted_foreground.opacity(0.65)
                    },
                )
                .whitespace_nowrap()
                .child(line_number),
        );

    match state.timestamp_mode {
        TimestampMode::Absolute => {
            element = element.child(
                div()
                    .w(ts_w)
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground)
                    .whitespace_nowrap()
                    .child(line.timestamp),
            );
        }
        TimestampMode::Delta => {
            let delta_label = format_delta_ms(state.delta_ms);
            let delta_color = match state.delta_ms {
                Some(ms) if ms >= 5_000 => theme.danger,
                Some(ms) if ms >= 1_000 => theme.warning,
                _ => theme.muted_foreground,
            };
            element = element.child(
                div()
                    .w(ts_w)
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .text_color(delta_color)
                    .whitespace_nowrap()
                    .child(delta_label),
            );
        }
        TimestampMode::Off => {}
    }

    let element = element.child(text_el);

    RenderedLogRow {
        element,
        text_layout,
    }
}

fn syntax_span_style(span: &HighlightSpan, cx: &App) -> HighlightStyle {
    let color = tone_color(span.tone, cx);
    let bg_alpha = match span.tone {
        HighlightTone::Error | HighlightTone::Warn => 0.18,
        HighlightTone::Debug => 0.0,
        _ => 0.14,
    };
    HighlightStyle {
        color: Some(color),
        background_color: (bg_alpha > 0.0).then(|| color.opacity(bg_alpha)),
        font_weight: span.bold.then_some(FontWeight::BOLD),
        ..Default::default()
    }
}

/// Merge sorted non-overlapping syntax, search, and character-selection highlight spans
/// (selection takes highest background priority, then search, then syntax, while preserving
/// syntax bold weight).
fn merge_log_highlights(
    syntax_spans: &[(Range<usize>, HighlightStyle)],
    search_ranges: &[Range<usize>],
    search_hl: HighlightStyle,
    selection_range: Option<&Range<usize>>,
    selection_hl: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let sel_range = selection_range.filter(|r| r.start < r.end);
    if search_ranges.is_empty() && sel_range.is_none() {
        return syntax_spans.to_vec();
    }
    if syntax_spans.is_empty() && sel_range.is_none() {
        return search_ranges
            .iter()
            .cloned()
            .map(|r| (r, search_hl))
            .collect();
    }
    if syntax_spans.is_empty() && search_ranges.is_empty() {
        return sel_range
            .cloned()
            .map(|r| vec![(r, selection_hl)])
            .unwrap_or_default();
    }

    let mut cuts = Vec::with_capacity((syntax_spans.len() + search_ranges.len() + 1) * 2);
    for (r, _) in syntax_spans {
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
        while sy < syntax_spans.len() && syntax_spans[sy].0.end <= start {
            sy += 1;
        }
        while se < search_ranges.len() && search_ranges[se].end <= start {
            se += 1;
        }

        let syntax_hl = syntax_spans
            .get(sy)
            .filter(|(r, _)| r.start <= start && r.end >= end)
            .map(|(_, hl)| *hl);
        let in_search = search_ranges
            .get(se)
            .is_some_and(|r| r.start <= start && r.end >= end);
        let in_sel = sel_range.is_some_and(|r| r.start <= start && r.end >= end);

        let style = match (syntax_hl, in_search, in_sel) {
            (Some(mut combined), _, true) => {
                combined.background_color = selection_hl.background_color;
                combined.color = selection_hl.color;
                Some(combined)
            }
            (None, _, true) => Some(selection_hl),
            (Some(mut combined), true, false) => {
                combined.background_color = search_hl.background_color;
                combined.color = search_hl.color;
                Some(combined)
            }
            (Some(hl), false, false) => Some(hl),
            (None, true, false) => Some(search_hl),
            (None, false, false) => None,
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
        let syntax_spans = [(2..8, syntax)];
        let merged = merge_log_highlights(
            &syntax_spans,
            std::slice::from_ref(&(5..12)),
            search,
            Some(&sel),
            selection,
        );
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

    #[test]
    fn scales_log_row_height_and_chrome_proportionally() {
        assert_eq!(log_row_height(12), px(20.));
        assert!(log_row_height(18) > log_row_height(12));
        assert!(log_row_height(9) < log_row_height(12));
        assert!(log_text_chrome_width(18, true) > log_text_chrome_width(12, true));
        assert!(log_text_chrome_width(12, false) < log_text_chrome_width(12, true));
    }
}
