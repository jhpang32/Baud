use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex};
use gpui_kit::{
    App, HighlightStyle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, Styled as _, StyledText, div, px,
};

use crate::core::log_store::{LogLevel, LogLine};
use crate::core::search::CompiledMatcher;

/// Fixed row height required by `uniform_list` to guarantee O(1) layout cost.
pub const LOG_ROW_HEIGHT: Pixels = px(20.);

/// Render a single virtualized log row with optional search highlight & active-match emphasis.
pub fn render_log_row(
    line: LogLine,
    visual_row_idx: usize,
    is_matched: bool,
    is_active_match: bool,
    matcher: Option<&CompiledMatcher>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let line_number = SharedString::from(format!("{:>7}", line.index + 1));

    let is_tx_echo = line.text.starts_with("[TX");
    let text_color = if is_tx_echo {
        theme.primary
    } else {
        match line.level {
            LogLevel::Error => theme.danger,
            LogLevel::Warn => theme.warning,
            LogLevel::Debug => theme.muted_foreground,
            LogLevel::Info => theme.foreground,
        }
    };

    let channel_color = match line.channel.as_ref() {
        "BIOS" => theme.info,
        "EC" => theme.warning,
        "BMC" => theme.success,
        _ => theme.primary,
    };

    let row_bg = if is_active_match {
        theme.primary.opacity(0.24)
    } else if is_matched {
        theme.warning.opacity(0.11)
    } else if visual_row_idx.is_multiple_of(2) {
        theme.background
    } else {
        theme.list_even
    };

    let text_el = if is_matched
        && let Some(matcher) = matcher
    {
        let ranges = matcher.find_highlight_ranges(&line.text);
        if ranges.is_empty() {
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(text_color)
                .child(line.text)
                .into_any_element()
        } else {
            let hl_style = HighlightStyle {
                background_color: Some(if is_active_match {
                    theme.warning.opacity(0.55)
                } else {
                    theme.warning.opacity(0.32)
                }),
                color: Some(theme.foreground),
                ..Default::default()
            };
            let highlights: Vec<_> = ranges.into_iter().map(|r| (r, hl_style)).collect();
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(text_color)
                .child(StyledText::new(line.text).with_highlights(highlights))
                .into_any_element()
        }
    } else {
        div()
            .flex_1()
            .overflow_hidden()
            .whitespace_nowrap()
            .text_color(text_color)
            .child(line.text)
            .into_any_element()
    };

    h_flex()
        .id(("log-row", line.index))
        .w_full()
        .h(LOG_ROW_HEIGHT)
        .px_2()
        .gap_2()
        .items_center()
        .bg(row_bg)
        .hover(|style| style.bg(theme.list_hover))
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .child(
            div()
                .w(px(62.))
                .flex_shrink_0()
                .text_color(if is_active_match {
                    theme.primary
                } else {
                    theme.muted_foreground.opacity(0.65)
                })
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
        .child(
            div()
                .w(px(46.))
                .flex_shrink_0()
                .font_semibold()
                .text_color(channel_color)
                .whitespace_nowrap()
                .child(line.channel),
        )
        .child(text_el)
}
