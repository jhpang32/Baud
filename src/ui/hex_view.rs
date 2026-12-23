use std::fmt::Write as _;
use std::ops::Range;

use gpui_kit::component::{ActiveTheme as _, h_flex};
use gpui_kit::{
    App, Div, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, ParentElement as _,
    Pixels, SharedString, Stateful, Styled as _, StyledText, div, px,
};

use crate::core::log_store::{HEX_BYTES_PER_ROW, HexRow};
use crate::core::search::HexByteHighlight;
use crate::ui::log_view::log_row_height;

/// Fixed row height for virtualized HEX dump rows, scaled cleanly with `font_size`.
pub fn hex_row_height(font_size: u8) -> Pixels {
    log_row_height(font_size)
}

/// Width of the 8-hex-digit byte-offset gutter (`00000000`) at the given font size.
pub fn hex_offset_gutter_px(font_size: u8) -> f32 {
    (f32::from(font_size) * 6.0).ceil()
}

/// Width of the 16-byte HEX column (`00 01 ... 07  08 ... 0F`, 49 monospace chars) at `font_size`.
pub fn hex_bytes_column_px(font_size: u8) -> f32 {
    (f32::from(font_size) * 31.2).ceil()
}

/// Format a 16-byte slice into classic 8+8 spaced uppercase hex (`49` ASCII chars max) plus
/// per-byte highlight spans classified by byte kind (NUL / CR-LF / control / ASCII / high binary).
pub fn format_hex_columns(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(HEX_BYTES_PER_ROW * 3 + 2);
    for (i, &b) in bytes.iter().enumerate() {
        if i == 8 {
            out.push_str("  ");
        } else if i > 0 {
            out.push(' ');
        }
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// Format raw bytes as a printable ASCII column (replacing non-printable bytes with `.`).
pub fn format_ascii_column(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if (0x20..=0x7E).contains(&b) {
            out.push(b as char);
        } else {
            out.push('.');
        }
    }
    out
}

/// Format a [`HexRow`] into a classic single-line hex dump suitable for clipboard export
/// (`00000000  AA 55 01 0F ...  |.U..|`).
pub fn format_hex_dump_line(row: &HexRow) -> String {
    let hex_part = format_hex_columns(&row.bytes);
    let ascii_part = format_ascii_column(&row.bytes);
    format!("{:08X}  {hex_part:<48}  |{ascii_part}|", row.offset)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteClass {
    Null,
    LineBreak,
    Control,
    Ascii,
    High,
}

fn classify_byte(b: u8) -> ByteClass {
    match b {
        0x00 => ByteClass::Null,
        b'\r' | b'\n' => ByteClass::LineBreak,
        0x01..=0x1F | 0x7F => ByteClass::Control,
        0x20..=0x7E => ByteClass::Ascii,
        0x80..=0xFF => ByteClass::High,
    }
}

fn byte_class_color(class: ByteClass, cx: &App) -> Hsla {
    let theme = cx.theme();
    match class {
        ByteClass::Null => theme.muted_foreground.opacity(0.45),
        ByteClass::LineBreak => theme.info,
        ByteClass::Control => theme.warning,
        ByteClass::Ascii => theme.foreground,
        ByteClass::High => theme.primary,
    }
}

fn highlight_style_for_byte(hl: HexByteHighlight, cx: &App) -> Option<HighlightStyle> {
    let theme = cx.theme();
    match hl {
        HexByteHighlight::None => None,
        HexByteHighlight::Match => Some(HighlightStyle {
            background_color: Some(theme.warning.opacity(0.32)),
            color: Some(theme.foreground),
            ..Default::default()
        }),
        HexByteHighlight::ActiveMatch => Some(HighlightStyle {
            background_color: Some(theme.warning.opacity(0.58)),
            color: Some(theme.foreground),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        }),
        HexByteHighlight::JumpTarget => Some(HighlightStyle {
            background_color: Some(theme.info.opacity(if theme.is_dark() { 0.52 } else { 0.36 })),
            color: Some(theme.foreground),
            font_weight: Some(FontWeight::SEMIBOLD),
            ..Default::default()
        }),
    }
}

/// Render a single virtualized 16-byte HEX + ASCII dump row (`uniform_list` compatible),
/// highlighting per-byte search matches (`Match` / `ActiveMatch`) and `Ctrl+G` jump targets
/// in both the HEX and ASCII columns.
pub fn render_hex_row(
    row: &HexRow,
    font_size: u8,
    is_selected: bool,
    is_cursor: bool,
    byte_highlights: &[HexByteHighlight; HEX_BYTES_PER_ROW],
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    let font_size = font_size.max(9);
    let row_h = hex_row_height(font_size);
    let offset_w = px(hex_offset_gutter_px(font_size));
    let hex_w = px(hex_bytes_column_px(font_size));

    let has_jump = byte_highlights
        .iter()
        .take(row.bytes.len())
        .any(|&h| h == HexByteHighlight::JumpTarget);
    let has_active_match = byte_highlights
        .iter()
        .take(row.bytes.len())
        .any(|&h| h == HexByteHighlight::ActiveMatch);
    let has_match = has_active_match
        || byte_highlights
            .iter()
            .take(row.bytes.len())
            .any(|&h| h == HexByteHighlight::Match);

    let row_bg = if is_selected && is_cursor {
        theme.primary.opacity(0.32)
    } else if is_selected {
        theme.primary.opacity(0.22)
    } else if has_jump {
        theme.info.opacity(0.14)
    } else if has_active_match {
        theme.warning.opacity(0.16)
    } else if has_match {
        theme.warning.opacity(0.08)
    } else if is_cursor {
        theme.list_hover
    } else if row.row_index.is_multiple_of(2) {
        theme.background
    } else {
        theme.list_even
    };

    let border_accent = if is_selected || is_cursor {
        theme.primary
    } else if has_jump {
        theme.info
    } else if has_active_match {
        theme.warning
    } else if has_match {
        theme.warning.opacity(0.55)
    } else {
        theme.transparent
    };

    let offset_label = SharedString::from(format!("{:08X}", row.offset));

    // Build color-highlighted HEX StyledText with zero-overlap per-byte spans.
    let mut hex_str = String::with_capacity(HEX_BYTES_PER_ROW * 3 + 2);
    let mut hex_highlights: Vec<(Range<usize>, HighlightStyle)> =
        Vec::with_capacity(row.bytes.len());
    for (i, &b) in row.bytes.iter().enumerate() {
        if i == 8 {
            hex_str.push_str("  ");
        } else if i > 0 {
            hex_str.push(' ');
        }
        let start = hex_str.len();
        let _ = write!(&mut hex_str, "{b:02X}");
        let end = hex_str.len();
        let hl = byte_highlights.get(i).copied().unwrap_or(HexByteHighlight::None);
        if let Some(style) = highlight_style_for_byte(hl, cx) {
            hex_highlights.push((start..end, style));
        } else {
            let class = classify_byte(b);
            if class != ByteClass::Ascii {
                hex_highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(byte_class_color(class, cx)),
                        ..Default::default()
                    },
                ));
            }
        }
    }

    // Build color-highlighted ASCII preview column (preserving search/jump highlights and dim `.`).
    let mut ascii_str = String::with_capacity(row.bytes.len());
    let mut ascii_highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let dim_dot = HighlightStyle {
        color: Some(theme.muted_foreground.opacity(0.42)),
        ..Default::default()
    };
    let mut dim_start: Option<usize> = None;
    for (i, &b) in row.bytes.iter().enumerate() {
        let pos = ascii_str.len();
        let printable = (0x20..=0x7E).contains(&b);
        ascii_str.push(if printable { b as char } else { '.' });
        let end = ascii_str.len();
        let hl = byte_highlights.get(i).copied().unwrap_or(HexByteHighlight::None);
        if let Some(style) = highlight_style_for_byte(hl, cx) {
            if let Some(s) = dim_start.take() {
                ascii_highlights.push((s..pos, dim_dot));
            }
            ascii_highlights.push((pos..end, style));
        } else if printable {
            if let Some(s) = dim_start.take() {
                ascii_highlights.push((s..pos, dim_dot));
            }
        } else if dim_start.is_none() {
            dim_start = Some(pos);
        }
    }
    if let Some(s) = dim_start {
        ascii_highlights.push((s..ascii_str.len(), dim_dot));
    }

    let hex_styled = if hex_highlights.is_empty() {
        StyledText::new(hex_str)
    } else {
        StyledText::new(hex_str).with_highlights(hex_highlights)
    };
    let ascii_styled = if ascii_highlights.is_empty() {
        StyledText::new(ascii_str)
    } else {
        StyledText::new(ascii_str).with_highlights(ascii_highlights)
    };

    h_flex()
        .id(("hex-row", row.row_index))
        .w_full()
        .h(row_h)
        .pl_1p5()
        .pr_2()
        .gap_3()
        .items_center()
        .bg(row_bg)
        .border_l_2()
        .border_color(border_accent)
        .hover(move |s| {
            if is_selected {
                s.bg(theme.primary.opacity(0.30))
            } else {
                s.bg(theme.list_hover)
            }
        })
        .font_family(theme.mono_font_family.clone())
        .text_size(px(f32::from(font_size)))
        .child(
            div()
                .w(offset_w)
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(if is_selected || is_cursor {
                    theme.primary
                } else {
                    theme.muted_foreground.opacity(0.75)
                })
                .child(offset_label),
        )
        .child(
            div()
                .w(hex_w)
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(theme.foreground)
                .child(hex_styled),
        )
        .child(
            div()
                .w(px(1.))
                .h(px(12.))
                .flex_shrink_0()
                .bg(theme.border.opacity(0.8)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(theme.foreground)
                .child(ascii_styled),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_hex_columns_ascii_and_full_dump_line() {
        let row = HexRow {
            row_index: 2,
            offset: 0x20,
            bytes: vec![
                0xAA, 0x55, 0x00, 0x1B, 0x4F, 0x4B, 0x21, 0x20, 0x0D, 0x0A, 0x7E, 0xFF,
            ],
        };
        assert_eq!(
            format_hex_columns(&row.bytes),
            "AA 55 00 1B 4F 4B 21 20  0D 0A 7E FF"
        );
        assert_eq!(format_ascii_column(&row.bytes), ".U..OK! ..~.");
        assert_eq!(
            format_hex_dump_line(&row),
            "00000020  AA 55 00 1B 4F 4B 21 20  0D 0A 7E FF              |.U..OK! ..~.|"
        );
    }
}
