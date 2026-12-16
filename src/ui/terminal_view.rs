use std::ops::Range;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, IntoElement, KeyDownEvent,
    ParentElement as _, Pixels, Rgba, Styled as _, StyledText, UnderlineStyle, div, px, rgb,
};

use crate::core::search::CompiledMatcher;
use crate::core::terminal::{CellStyle, RenderedTermRow, TermColor};

/// Fixed row height required by `uniform_list` to guarantee O(1) layout cost.
pub const TERM_ROW_HEIGHT: Pixels = px(19.);

/// Action produced by translating a GPUI [`KeyDownEvent`] inside the interactive terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalKeyAction {
    SendBytes(Vec<u8>),
    PasteClipboard,
    CopyScreen,
    Ignore,
}

/// Convert a GPUI [`KeyDownEvent`] into standard VT100 / ANSI serial escape bytes.
pub fn encode_key_down(event: &KeyDownEvent) -> TerminalKeyAction {
    let ks = &event.keystroke;
    let key = ks.key.as_str();
    let mods = &ks.modifiers;

    // Terminal UI shortcuts (Ctrl+Shift+V paste, Ctrl+Shift+C copy, Ctrl+Shift+F search).
    if mods.control && mods.shift && !mods.alt {
        if key.eq_ignore_ascii_case("v") {
            return TerminalKeyAction::PasteClipboard;
        }
        if key.eq_ignore_ascii_case("c") {
            return TerminalKeyAction::CopyScreen;
        }
        if key.eq_ignore_ascii_case("f") {
            return TerminalKeyAction::Ignore;
        }
    }

    // Ctrl+A .. Ctrl+Z -> ASCII control codes 0x01..0x1A (Ctrl+C = 0x03, Ctrl+D = 0x04, Ctrl+L = 0x0C).
    if mods.control && !mods.alt && !mods.platform {
        if key.len() == 1 {
            let b = key.as_bytes()[0].to_ascii_lowercase();
            if b.is_ascii_lowercase() {
                return TerminalKeyAction::SendBytes(vec![b - b'a' + 1]);
            }
            match b {
                b'[' => return TerminalKeyAction::SendBytes(vec![0x1B]),
                b'\\' => return TerminalKeyAction::SendBytes(vec![0x1C]),
                b']' => return TerminalKeyAction::SendBytes(vec![0x1D]),
                b' ' => return TerminalKeyAction::SendBytes(vec![0x00]),
                _ => {}
            }
        }
        return TerminalKeyAction::Ignore;
    }

    if mods.platform {
        return TerminalKeyAction::Ignore;
    }

    match key {
        "enter" => return TerminalKeyAction::SendBytes(vec![b'\r']),
        "backspace" => return TerminalKeyAction::SendBytes(vec![0x7F]),
        "tab" => return TerminalKeyAction::SendBytes(vec![b'\t']),
        "escape" => return TerminalKeyAction::SendBytes(vec![0x1B]),
        "up" => return TerminalKeyAction::SendBytes(b"\x1b[A".to_vec()),
        "down" => return TerminalKeyAction::SendBytes(b"\x1b[B".to_vec()),
        "right" => return TerminalKeyAction::SendBytes(b"\x1b[C".to_vec()),
        "left" => return TerminalKeyAction::SendBytes(b"\x1b[D".to_vec()),
        "home" => return TerminalKeyAction::SendBytes(b"\x1b[H".to_vec()),
        "end" => return TerminalKeyAction::SendBytes(b"\x1b[F".to_vec()),
        "delete" => return TerminalKeyAction::SendBytes(b"\x1b[3~".to_vec()),
        "pageup" => return TerminalKeyAction::SendBytes(b"\x1b[5~".to_vec()),
        "pagedown" => return TerminalKeyAction::SendBytes(b"\x1b[6~".to_vec()),
        "space" => return TerminalKeyAction::SendBytes(vec![b' ']),
        _ => {}
    }

    if let Some(ch) = ks.key_char.as_deref()
        && !ch.is_empty()
    {
        let mut bytes = Vec::with_capacity(ch.len() + 1);
        if mods.alt {
            bytes.push(0x1B);
        }
        bytes.extend_from_slice(ch.as_bytes());
        return TerminalKeyAction::SendBytes(bytes);
    }

    TerminalKeyAction::Ignore
}

/// Terminal canvas background & default foreground colors matching the active application theme.
pub fn terminal_surface_colors(cx: &App) -> (Hsla, Hsla) {
    let theme = cx.theme();
    (theme.background, theme.foreground)
}

/// Render a single VT100 terminal row with ANSI SGR colors, bold/underline/inverse, cursor block,
/// and optional search match highlighting.
pub fn render_term_row(
    row: RenderedTermRow,
    _is_focused: bool,
    is_matched: bool,
    is_active_match: bool,
    matcher: Option<&CompiledMatcher>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let is_dark = theme.is_dark();
    let (default_bg, default_fg) = terminal_surface_colors(cx);

    let row_bg = if is_active_match {
        theme.primary.opacity(0.24)
    } else if is_matched {
        theme.warning.opacity(0.11)
    } else {
        default_bg
    };

    let search_ranges = if is_matched
        && let Some(matcher) = matcher
    {
        matcher.find_highlight_ranges(&row.text)
    } else {
        Vec::new()
    };

    let text_el = if row.runs.is_empty() && search_ranges.is_empty() {
        div()
            .w_full()
            .whitespace_nowrap()
            .text_color(default_fg)
            .child(row.text)
            .into_any_element()
    } else {
        let base_highlights: Vec<_> = row
            .runs
            .into_iter()
            .map(|(range, style)| {
                let hl = cell_style_to_highlight(style, default_fg, default_bg, is_dark);
                (range, hl)
            })
            .collect();

        let highlights = if search_ranges.is_empty() {
            base_highlights
        } else {
            let search_hl = HighlightStyle {
                background_color: Some(if is_active_match {
                    theme.warning.opacity(0.55)
                } else {
                    theme.warning.opacity(0.32)
                }),
                color: Some(theme.foreground),
                ..Default::default()
            };
            merge_term_highlights(base_highlights, &search_ranges, search_hl)
        };

        div()
            .w_full()
            .whitespace_nowrap()
            .text_color(default_fg)
            .child(StyledText::new(row.text).with_highlights(highlights))
            .into_any_element()
    };

    div()
        .id(("term-row", row.row_index))
        .w_full()
        .h(TERM_ROW_HEIGHT)
        .px_2()
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(row_bg)
        .font_family(theme.mono_font_family.clone())
        .text_xs()
        .child(text_el)
}

/// Overlay non-overlapping search highlight ranges onto sorted, non-overlapping ANSI style runs,
/// producing strictly sorted, non-overlapping spans suitable for GPUI `StyledText::with_highlights`.
fn merge_term_highlights(
    base: Vec<(Range<usize>, HighlightStyle)>,
    search_ranges: &[Range<usize>],
    search_hl: HighlightStyle,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if search_ranges.is_empty() {
        return base;
    }
    if base.is_empty() {
        return search_ranges
            .iter()
            .cloned()
            .map(|r| (r, search_hl))
            .collect();
    }

    let mut cuts = Vec::with_capacity((base.len() + search_ranges.len()) * 2);
    for (r, _) in &base {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    for r in search_ranges {
        cuts.push(r.start);
        cuts.push(r.end);
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut merged = Vec::with_capacity(cuts.len());
    let mut bi = 0usize;
    let mut si = 0usize;

    for pair in cuts.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        while bi < base.len() && base[bi].0.end <= start {
            bi += 1;
        }
        while si < search_ranges.len() && search_ranges[si].end <= start {
            si += 1;
        }

        let base_hl = base
            .get(bi)
            .filter(|(r, _)| r.start <= start && r.end >= end)
            .map(|(_, hl)| *hl);
        let in_search = search_ranges
            .get(si)
            .is_some_and(|r| r.start <= start && r.end >= end);

        match (base_hl, in_search) {
            (Some(mut hl), true) => {
                hl.background_color = search_hl.background_color;
                hl.color = search_hl.color;
                merged.push((start..end, hl));
            }
            (Some(hl), false) => merged.push((start..end, hl)),
            (None, true) => merged.push((start..end, search_hl)),
            (None, false) => {}
        }
    }

    merged
}

fn cell_style_to_highlight(
    style: CellStyle,
    default_fg: Hsla,
    default_bg: Hsla,
    is_dark: bool,
) -> HighlightStyle {
    let mut fg = resolve_term_color(style.fg, default_fg, is_dark);
    let mut bg = match style.bg {
        TermColor::Default => None,
        other => Some(resolve_term_color(other, default_bg, is_dark)),
    };

    if style.inverse {
        let old_fg = fg;
        fg = bg.unwrap_or(default_bg);
        bg = Some(old_fg);
    }

    if style.dim {
        fg = fg.opacity(0.62);
    }

    HighlightStyle {
        color: Some(fg),
        background_color: bg,
        font_weight: style.bold.then_some(FontWeight::BOLD),
        underline: style.underline.then(|| UnderlineStyle {
            thickness: px(1.),
            color: Some(fg),
            wavy: false,
        }),
        ..Default::default()
    }
}

fn resolve_term_color(color: TermColor, default: Hsla, is_dark: bool) -> Hsla {
    match color {
        TermColor::Default => default,
        TermColor::Rgb(r, g, b) => rgba_u8(r, g, b).into(),
        TermColor::Indexed(idx) => indexed_256_color(idx, is_dark).into(),
    }
}

fn indexed_256_color(idx: u8, is_dark: bool) -> Rgba {
    // High-contrast 16-color ANSI palettes tailored for Dark and Light themes.
    const ANSI16_DARK: [u32; 16] = [
        0x161B22, // 0 Black
        0xF85149, // 1 Red
        0x3FB950, // 2 Green
        0xD29922, // 3 Yellow
        0x58A6FF, // 4 Blue
        0xBC8CFF, // 5 Magenta
        0x39C5CF, // 6 Cyan
        0xB1BAC4, // 7 White
        0x6E7681, // 8 Bright Black
        0xFF7B72, // 9 Bright Red
        0x56D364, // 10 Bright Green
        0xE3B341, // 11 Bright Yellow
        0x79C0FF, // 12 Bright Blue
        0xD2A8FF, // 13 Bright Magenta
        0x56D4DD, // 14 Bright Cyan
        0xF0F6FC, // 15 Bright White
    ];

    const ANSI16_LIGHT: [u32; 16] = [
        0x24292F, // 0 Black
        0xCF222E, // 1 Red
        0x116329, // 2 Green
        0x9A6700, // 3 Yellow
        0x0969DA, // 4 Blue
        0x8250DF, // 5 Magenta
        0x1B7C83, // 6 Cyan
        0x57606A, // 7 White
        0x6E7781, // 8 Bright Black
        0xA40E26, // 9 Bright Red
        0x1A7F37, // 10 Bright Green
        0xB07300, // 11 Bright Yellow
        0x218BFF, // 12 Bright Blue
        0x8957E5, // 13 Bright Magenta
        0x1B7C83, // 14 Bright Cyan
        0x24292F, // 15 Bright White
    ];

    match idx {
        0..=15 => {
            let palette = if is_dark { &ANSI16_DARK } else { &ANSI16_LIGHT };
            rgb(palette[idx as usize])
        }
        16..=231 => {
            let n = idx - 16;
            let r_i = n / 36;
            let g_i = (n % 36) / 6;
            let b_i = n % 6;
            let to_level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            rgba_u8(to_level(r_i), to_level(g_i), to_level(b_i))
        }
        232..=255 => {
            let gray = 8 + (idx - 232) * 10;
            rgba_u8(gray, gray, gray)
        }
    }
}

#[inline]
fn rgba_u8(r: u8, g: u8, b: u8) -> Rgba {
    Rgba {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{Keystroke, Modifiers};

    fn make_key(key: &str, key_char: Option<&str>, ctrl: bool, shift: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    control: ctrl,
                    shift,
                    ..Default::default()
                },
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn encodes_vt100_control_and_navigation_keys() {
        assert_eq!(
            encode_key_down(&make_key("enter", None, false, false)),
            TerminalKeyAction::SendBytes(vec![b'\r'])
        );
        assert_eq!(
            encode_key_down(&make_key("backspace", None, false, false)),
            TerminalKeyAction::SendBytes(vec![0x7F])
        );
        assert_eq!(
            encode_key_down(&make_key("c", None, true, false)),
            TerminalKeyAction::SendBytes(vec![0x03])
        );
        assert_eq!(
            encode_key_down(&make_key("up", None, false, false)),
            TerminalKeyAction::SendBytes(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("v", None, true, true)),
            TerminalKeyAction::PasteClipboard
        );
        assert_eq!(
            encode_key_down(&make_key("a", Some("a"), false, false)),
            TerminalKeyAction::SendBytes(b"a".to_vec())
        );
        // Ctrl+F, /, and ? pass straight through to the terminal; Ctrl+Shift+F is reserved for search.
        assert_eq!(
            encode_key_down(&make_key("f", None, true, false)),
            TerminalKeyAction::SendBytes(vec![0x06])
        );
        assert_eq!(
            encode_key_down(&make_key("f", None, true, true)),
            TerminalKeyAction::Ignore
        );
        assert_eq!(
            encode_key_down(&make_key("/", Some("/"), false, false)),
            TerminalKeyAction::SendBytes(b"/".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("?", Some("?"), false, false)),
            TerminalKeyAction::SendBytes(b"?".to_vec())
        );
    }

    #[test]
    fn merges_ansi_and_search_highlights_without_overlap() {
        let ansi = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            color: Some(rgb(0xFF0000).into()),
            ..Default::default()
        };
        let search = HighlightStyle {
            background_color: Some(rgb(0xFFFF00).into()),
            color: Some(rgb(0x000000).into()),
            ..Default::default()
        };

        let merged = merge_term_highlights(
            vec![(0..6, ansi), (10..14, ansi)],
            std::slice::from_ref(&(4..12)),
            search,
        );
        assert_eq!(merged.len(), 5);
        assert_eq!(merged[0].0, 0..4);
        assert_eq!(merged[0].1.background_color, None);
        assert_eq!(merged[1].0, 4..6);
        assert_eq!(merged[1].1.font_weight, Some(FontWeight::BOLD));
        assert_eq!(merged[1].1.background_color, search.background_color);
        assert_eq!(merged[2].0, 6..10);
        assert_eq!(merged[2].1.font_weight, None);
        assert_eq!(merged[2].1.background_color, search.background_color);
        assert_eq!(merged[3].0, 10..12);
        assert_eq!(merged[3].1.font_weight, Some(FontWeight::BOLD));
        assert_eq!(merged[3].1.background_color, search.background_color);
        assert_eq!(merged[4].0, 12..14);
        assert_eq!(merged[4].1.background_color, None);
    }
}
