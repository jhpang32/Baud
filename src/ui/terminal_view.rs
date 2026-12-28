use std::ops::Range;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, Div, FontStyle, FontWeight, HighlightStyle, Hsla, InteractiveElement as _, KeyBinding,
    KeyDownEvent, ParentElement as _, Pixels, Point, Rgba, Stateful, StrikethroughStyle,
    Styled as _, StyledText, TextLayout, UnderlineStyle, div, point, px, rgb,
};

gpui_kit::actions!(baud_terminal, [TermTab, TermBackTab, TermCtrlC]);

/// Register terminal-scoped keybindings so `Tab`, `Shift+Tab`, and `Ctrl+C` are captured
/// by the interactive serial terminal instead of `gpui_base::Root`'s focus traversal or copy.
pub fn init_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", TermTab, Some("BaudTerminal")),
        KeyBinding::new("shift-tab", TermBackTab, Some("BaudTerminal")),
        KeyBinding::new("ctrl-c", TermCtrlC, Some("BaudTerminal")),
    ]);
}

use crate::core::search::CompiledMatcher;
use crate::core::terminal::{
    CellStyle, MAX_TERM_COLS, MAX_TERM_ROWS, MIN_TERM_COLS, MIN_TERM_ROWS, RenderedTermRow,
    TermColor,
};

/// Compute fixed terminal row height for `uniform_list` at the given monospace font size
/// (`19px` at default `12px` font size).
pub fn term_row_height(font_size: u8) -> Pixels {
    px((f32::from(font_size) * 1.58).round().max(f32::from(font_size) + 5.0))
}

/// Monospace character advance width scaled proportionally to `font_size` (`7.25px` at `12px`).
pub fn mono_cell_width(font_size: u8) -> Pixels {
    px(f32::from(font_size) * (7.25 / 12.0))
}

/// Horizontal padding (`px_2()` = 8px on each side) + vertical scrollbar reservation.
const TERM_HORIZONTAL_CHROME_PX: f32 = 28.0;

/// Compute `(cols, rows)` for the interactive terminal grid from measured viewport pixel bounds
/// and current font metrics.
pub fn compute_terminal_grid_size(
    viewport_width: Pixels,
    viewport_height: Pixels,
    cell_width: Pixels,
    row_height: Pixels,
) -> (usize, usize) {
    let cw = f32::from(cell_width).max(4.0);
    let rh = f32::from(row_height).max(10.0);
    let usable_w = (f32::from(viewport_width) - TERM_HORIZONTAL_CHROME_PX).max(cw * 20.0);
    let cols = (usable_w / cw).floor() as usize;
    let rows = (f32::from(viewport_height) / rh).floor() as usize;
    (
        cols.clamp(MIN_TERM_COLS, MAX_TERM_COLS),
        rows.clamp(MIN_TERM_ROWS, MAX_TERM_ROWS),
    )
}

/// Action produced by translating a GPUI [`KeyDownEvent`] inside the interactive terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalKeyAction {
    SendBytes(Vec<u8>),
    /// Printable character input that should flow through the OS text/IME input handler
    /// (`EntityInputHandler::replace_text_in_range`) rather than stopping keydown propagation.
    TextInput(String),
    PasteClipboard,
    CopySelectionOrScreen,
    Ignore,
}

/// Threshold (bytes) below which single-line clipboard pastes transmit in one immediate burst.
const FAST_PASTE_MAX_BYTES: usize = 48;

/// Maximum UTF-8 slice size per paced paste write (fits safely inside 32/64-byte hardware UART FIFOs).
const PASTE_CHUNK_BYTES: usize = 32;

/// Inter-chunk pacing delay (`ms`) within a long line (`32 B` takes ~2.8 ms on wire at 115200 8N1).
const PASTE_INTRA_LINE_DELAY_MS: u64 = 4;

/// Line-break pacing delay (`ms`) when remote shell supports `?2004h` bracketed paste.
const PASTE_BRACKETED_EOL_DELAY_MS: u64 = 6;

/// Line-break pacing delay (`ms`) for raw UART shells without `?2004h` (U-Boot, UEFI, BusyBox),
/// where each `\r` executes a command immediately without hardware RTS/CTS flow control.
const PASTE_RAW_EOL_DELAY_MS: u64 = 18;

/// Prepare clipboard text for serial terminal paste: normalize newlines to CR (`\r`) and,
/// when the remote shell enabled DEC private mode `?2004h`, wrap with bracketed paste markers.
pub fn encode_paste_bytes(text: &str, bracketed_paste: bool) -> Vec<u8> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if !bracketed_paste {
        return normalized.into_bytes();
    }
    let mut out = Vec::with_capacity(normalized.len() + 12);
    out.extend_from_slice(b"\x1b[200~");
    out.extend_from_slice(normalized.as_bytes());
    out.extend_from_slice(b"\x1b[201~");
    out
}

/// Split clipboard text into hardware-FIFO-safe `(wire_bytes, delay_after_ms)` chunks so pasting
/// large or multi-line snippets over 3-wire (`TX/RX/GND`, no RTS/CTS) UARTs never drops bytes.
///
/// Short single-line pastes (`<= 48 B`) take a zero-delay fast path; longer or multi-line pastes
/// split on `\r` line boundaries and `<= 32 B` UTF-8 character boundaries without ever splitting
/// `\x1b[200~` / `\x1b[201~` bracketed-paste markers.
pub fn build_paced_paste_chunks(text: &str, bracketed_paste: bool) -> Vec<(Vec<u8>, u64)> {
    let normalized = text.replace("\r\n", "\r").replace('\n', "\r");
    if normalized.is_empty() {
        return Vec::new();
    }

    let has_internal_cr = normalized.trim_end_matches('\r').contains('\r');
    if !has_internal_cr && normalized.len() <= FAST_PASTE_MAX_BYTES {
        return vec![(encode_paste_bytes(text, bracketed_paste), 0)];
    }

    let eol_delay = if bracketed_paste {
        PASTE_BRACKETED_EOL_DELAY_MS
    } else {
        PASTE_RAW_EOL_DELAY_MS
    };

    let bytes = normalized.as_bytes();
    let mut raw_slices: Vec<(&[u8], bool)> = Vec::new();
    let mut pos = 0usize;
    while pos < bytes.len() {
        let max_end = (pos + PASTE_CHUNK_BYTES).min(bytes.len());
        let window = &bytes[pos..max_end];
        if let Some(cr_rel) = memchr::memchr(b'\r', window) {
            let end = pos + cr_rel + 1;
            raw_slices.push((&bytes[pos..end], true));
            pos = end;
        } else {
            let mut end = max_end;
            while end > pos + 1 && !normalized.is_char_boundary(end) {
                end -= 1;
            }
            raw_slices.push((&bytes[pos..end], false));
            pos = end;
        }
    }

    let total = raw_slices.len();
    let mut chunks = Vec::with_capacity(total);
    for (idx, (slice, ended_with_cr)) in raw_slices.into_iter().enumerate() {
        let is_first = idx == 0;
        let is_last = idx + 1 == total;
        let mut buf = Vec::with_capacity(slice.len() + 12);
        if bracketed_paste && is_first {
            buf.extend_from_slice(b"\x1b[200~");
        }
        buf.extend_from_slice(slice);
        if bracketed_paste && is_last {
            buf.extend_from_slice(b"\x1b[201~");
        }
        let delay_ms = if is_last {
            0
        } else if ended_with_cr {
            eol_delay
        } else {
            PASTE_INTRA_LINE_DELAY_MS
        };
        chunks.push((buf, delay_ms));
    }
    chunks
}

/// Convert a GPUI [`KeyDownEvent`] into standard VT100 / ANSI / xterm serial escape bytes,
/// honoring DECCKM application cursor keys (`CSI ? 1 h`), F1–F12, Insert, Shift+Tab,
/// and Ctrl/Alt-modified arrow keys.
pub fn encode_key_down(event: &KeyDownEvent, app_cursor_keys: bool) -> TerminalKeyAction {
    let ks = &event.keystroke;
    let key = ks.key.as_str();
    let mods = &ks.modifiers;

    // Terminal UI shortcuts:
    // - Copy: Ctrl+Shift+C, Ctrl+Insert, or Cmd+C (macOS)
    // - Paste: Ctrl+Shift+V, Shift+Insert, or Cmd+V (macOS)
    // - Search / Quick Commands / Marker / Broadcast: Ctrl+Shift+F/K/M/B (or Cmd+F/Cmd+Shift+...)
    if mods.control && mods.shift && !mods.alt {
        if key.eq_ignore_ascii_case("v") {
            return TerminalKeyAction::PasteClipboard;
        }
        if key.eq_ignore_ascii_case("c") {
            return TerminalKeyAction::CopySelectionOrScreen;
        }
        if key.eq_ignore_ascii_case("b")
            || key.eq_ignore_ascii_case("f")
            || key.eq_ignore_ascii_case("k")
            || key.eq_ignore_ascii_case("m")
        {
            return TerminalKeyAction::Ignore;
        }
    }
    if mods.platform && !mods.control && !mods.alt && !mods.shift {
        if key.eq_ignore_ascii_case("v") {
            return TerminalKeyAction::PasteClipboard;
        }
        if key.eq_ignore_ascii_case("c") {
            return TerminalKeyAction::CopySelectionOrScreen;
        }
    }
    if key == "insert" && !mods.alt && !mods.platform {
        if mods.control && !mods.shift {
            return TerminalKeyAction::CopySelectionOrScreen;
        }
        if mods.shift && !mods.control {
            return TerminalKeyAction::PasteClipboard;
        }
    }

    if mods.platform {
        return TerminalKeyAction::Ignore;
    }

    // Ctrl+Arrow / Alt+Arrow xterm modifier sequences (`\x1b[1;5A` / `\x1b[1;3A`).
    if (mods.control || mods.alt) && !mods.shift {
        let mod_code = match (mods.control, mods.alt) {
            (true, false) => Some('5'),
            (false, true) => Some('3'),
            (true, true) => Some('7'),
            _ => None,
        };
        if let Some(code) = mod_code {
            let dir = match key {
                "up" => Some('A'),
                "down" => Some('B'),
                "right" => Some('C'),
                "left" => Some('D'),
                "home" => Some('H'),
                "end" => Some('F'),
                _ => None,
            };
            if let Some(d) = dir {
                return TerminalKeyAction::SendBytes(format!("\x1b[1;{code}{d}").into_bytes());
            }
        }
    }

    // Ctrl+A .. Ctrl+Z -> ASCII control codes 0x01..0x1A (Ctrl+C = 0x03, Ctrl+D = 0x04, Ctrl+L = 0x0C).
    if mods.control && !mods.alt {
        if key == "space" || key == " " {
            return TerminalKeyAction::SendBytes(vec![0x00]);
        }
        if key.len() == 1 {
            let b = key.as_bytes()[0].to_ascii_lowercase();
            if b.is_ascii_lowercase() {
                return TerminalKeyAction::SendBytes(vec![b - b'a' + 1]);
            }
            match b {
                b'[' => return TerminalKeyAction::SendBytes(vec![0x1B]),
                b'\\' => return TerminalKeyAction::SendBytes(vec![0x1C]),
                b']' => return TerminalKeyAction::SendBytes(vec![0x1D]),
                _ => {}
            }
        }
        return TerminalKeyAction::Ignore;
    }

    // AltGr on European layouts (Ctrl+Alt): let OS text input / WM_CHAR deliver the character.
    if mods.control && mods.alt {
        return TerminalKeyAction::Ignore;
    }

    // Function keys F1..F12 (critical for UEFI/BIOS Setup, BMC, htop, grub, mc).
    if let Some(seq) = encode_function_key(key) {
        return TerminalKeyAction::SendBytes(seq.to_vec());
    }

    match key {
        "enter" => return TerminalKeyAction::SendBytes(vec![b'\r']),
        "backspace" => return TerminalKeyAction::SendBytes(vec![0x7F]),
        "tab" => {
            return if mods.shift {
                TerminalKeyAction::SendBytes(b"\x1b[Z".to_vec())
            } else {
                TerminalKeyAction::SendBytes(vec![b'\t'])
            };
        }
        "escape" => return TerminalKeyAction::SendBytes(vec![0x1B]),
        "up" => {
            let seq: &[u8] = if app_cursor_keys { b"\x1bOA" } else { b"\x1b[A" };
            return TerminalKeyAction::SendBytes(seq.to_vec());
        }
        "down" => {
            let seq: &[u8] = if app_cursor_keys { b"\x1bOB" } else { b"\x1b[B" };
            return TerminalKeyAction::SendBytes(seq.to_vec());
        }
        "right" => {
            let seq: &[u8] = if app_cursor_keys { b"\x1bOC" } else { b"\x1b[C" };
            return TerminalKeyAction::SendBytes(seq.to_vec());
        }
        "left" => {
            let seq: &[u8] = if app_cursor_keys { b"\x1bOD" } else { b"\x1b[D" };
            return TerminalKeyAction::SendBytes(seq.to_vec());
        }
        "home" => {
            let seq: &[u8] = if app_cursor_keys { b"\x1bOH" } else { b"\x1b[H" };
            return TerminalKeyAction::SendBytes(seq.to_vec());
        }
        "end" => {
            let seq: &[u8] = if app_cursor_keys { b"\x1bOF" } else { b"\x1b[F" };
            return TerminalKeyAction::SendBytes(seq.to_vec());
        }
        "insert" => return TerminalKeyAction::SendBytes(b"\x1b[2~".to_vec()),
        "delete" => return TerminalKeyAction::SendBytes(b"\x1b[3~".to_vec()),
        "pageup" => return TerminalKeyAction::SendBytes(b"\x1b[5~".to_vec()),
        "pagedown" => return TerminalKeyAction::SendBytes(b"\x1b[6~".to_vec()),
        "space" => {
            return if mods.alt {
                TerminalKeyAction::SendBytes(b"\x1b ".to_vec())
            } else {
                TerminalKeyAction::TextInput(String::from(" "))
            };
        }
        _ => {}
    }

    if let Some(ch) = ks.key_char.as_deref()
        && !ch.is_empty()
    {
        if mods.alt {
            let mut bytes = Vec::with_capacity(ch.len() + 1);
            bytes.push(0x1B);
            bytes.extend_from_slice(ch.as_bytes());
            return TerminalKeyAction::SendBytes(bytes);
        }
        return TerminalKeyAction::TextInput(ch.to_owned());
    }

    TerminalKeyAction::Ignore
}

fn encode_function_key(key: &str) -> Option<&'static [u8]> {
    if !key.starts_with(['f', 'F']) {
        return None;
    }
    match &key[1..] {
        "1" => Some(b"\x1bOP"),
        "2" => Some(b"\x1bOQ"),
        "3" => Some(b"\x1bOR"),
        "4" => Some(b"\x1bOS"),
        "5" => Some(b"\x1b[15~"),
        "6" => Some(b"\x1b[17~"),
        "7" => Some(b"\x1b[18~"),
        "8" => Some(b"\x1b[19~"),
        "9" => Some(b"\x1b[20~"),
        "10" => Some(b"\x1b[21~"),
        "11" => Some(b"\x1b[23~"),
        "12" => Some(b"\x1b[24~"),
        _ => None,
    }
}

/// Terminal canvas background & default foreground colors matching the active application theme.
pub fn terminal_surface_colors(cx: &App) -> (Hsla, Hsla) {
    let theme = cx.theme();
    (theme.background, theme.foreground)
}

/// Output of rendering a single virtualized terminal row, pairing the row element with its
/// `StyledText` layout handle for pixel-accurate mouse character hit-testing.
pub struct RenderedTermRowView {
    pub element: Stateful<Div>,
    pub text_layout: TextLayout,
}

/// Map a window-space mouse position to a UTF-8 byte offset inside a rendered terminal row.
pub fn hit_test_term_text(layout: &TextLayout, position: Point<Pixels>, line_len: usize) -> usize {
    if line_len == 0 {
        return 0;
    }
    let bounds = layout.bounds();
    if position.x <= bounds.origin.x {
        return 0;
    }
    let rel_x = (position.x - bounds.origin.x).max(px(0.));
    let idx = if let Some(wrapped) = layout.line_layout_for_index(0) {
        wrapped.unwrapped_layout.closest_index_for_x(rel_x)
    } else {
        match layout.index_for_position(point(position.x, bounds.center().y)) {
            Ok(i) | Err(i) => i,
        }
    };
    idx.min(line_len)
}

/// Render a single VT100 terminal row with ANSI SGR colors, bold/underline/inverse, cursor block,
/// optional search match highlighting, and optional character-level mouse selection highlighting.
#[allow(clippy::too_many_arguments)]
pub fn render_term_row(
    row: RenderedTermRow,
    font_size: u8,
    _is_focused: bool,
    is_matched: bool,
    is_active_match: bool,
    text_selection: Option<Range<usize>>,
    matcher: Option<&CompiledMatcher>,
    cx: &App,
) -> RenderedTermRowView {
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

    let mut highlights: Vec<_> = row
        .runs
        .into_iter()
        .map(|(range, style)| {
            let hl = cell_style_to_highlight(style, default_fg, default_bg, is_dark);
            (range, hl)
        })
        .collect();

    if !search_ranges.is_empty() {
        let search_hl = HighlightStyle {
            background_color: Some(if is_active_match {
                theme.warning.opacity(0.55)
            } else {
                theme.warning.opacity(0.32)
            }),
            color: Some(theme.foreground),
            ..Default::default()
        };
        highlights = merge_term_highlights(highlights, &search_ranges, search_hl);
    }

    if let Some(sel_range) = text_selection
        && sel_range.start < sel_range.end
    {
        let sel_hl = HighlightStyle {
            background_color: Some(theme.primary.opacity(0.42)),
            color: Some(theme.foreground),
            ..Default::default()
        };
        highlights = merge_term_highlights(highlights, std::slice::from_ref(&sel_range), sel_hl);
    }

    let styled_text = if highlights.is_empty() {
        StyledText::new(row.text)
    } else {
        StyledText::new(row.text).with_highlights(highlights)
    };
    let text_layout = styled_text.layout().clone();

    let font_size = font_size.max(9);
    let term_font = crate::ui::fonts::terminal_font_family(cx);
    let element = div()
        .id(("term-row", row.row_index))
        .w_full()
        .h(term_row_height(font_size))
        .px_2()
        .flex()
        .items_center()
        .overflow_hidden()
        .bg(row_bg)
        .font_family(term_font)
        .text_size(px(f32::from(font_size)))
        .cursor_text()
        .child(
            div()
                .w_full()
                .whitespace_nowrap()
                .text_color(default_fg)
                .child(styled_text),
        );

    RenderedTermRowView {
        element,
        text_layout,
    }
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
        font_style: style.italic.then_some(FontStyle::Italic),
        underline: style.underline.then(|| UnderlineStyle {
            thickness: px(1.),
            color: Some(fg),
            wavy: false,
        }),
        strikethrough: style.strikethrough.then(|| StrikethroughStyle {
            thickness: px(1.),
            color: Some(fg),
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

    fn make_key_mod(
        key: &str,
        key_char: Option<&str>,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    control: ctrl,
                    shift,
                    alt,
                    ..Default::default()
                },
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn make_key(key: &str, key_char: Option<&str>, ctrl: bool, shift: bool) -> KeyDownEvent {
        make_key_mod(key, key_char, ctrl, shift, false)
    }

    #[test]
    fn encodes_vt100_control_and_navigation_keys() {
        assert_eq!(
            encode_key_down(&make_key("enter", None, false, false), false),
            TerminalKeyAction::SendBytes(vec![b'\r'])
        );
        assert_eq!(
            encode_key_down(&make_key("backspace", None, false, false), false),
            TerminalKeyAction::SendBytes(vec![0x7F])
        );
        assert_eq!(
            encode_key_down(&make_key("c", None, true, false), false),
            TerminalKeyAction::SendBytes(vec![0x03])
        );
        assert_eq!(
            encode_key_down(&make_key("up", None, false, false), false),
            TerminalKeyAction::SendBytes(b"\x1b[A".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("up", None, false, false), true),
            TerminalKeyAction::SendBytes(b"\x1bOA".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("f1", None, false, false), false),
            TerminalKeyAction::SendBytes(b"\x1bOP".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("f12", None, false, false), false),
            TerminalKeyAction::SendBytes(b"\x1b[24~".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("insert", None, false, false), false),
            TerminalKeyAction::SendBytes(b"\x1b[2~".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("insert", None, true, false), false),
            TerminalKeyAction::CopySelectionOrScreen
        );
        assert_eq!(
            encode_key_down(&make_key("insert", None, false, true), false),
            TerminalKeyAction::PasteClipboard
        );
        assert_eq!(
            encode_key_down(&make_key("tab", None, false, true), false),
            TerminalKeyAction::SendBytes(b"\x1b[Z".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key_mod("left", None, true, false, false), false),
            TerminalKeyAction::SendBytes(b"\x1b[1;5D".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key_mod("right", None, false, false, true), false),
            TerminalKeyAction::SendBytes(b"\x1b[1;3C".to_vec())
        );
        assert_eq!(
            encode_key_down(&make_key("v", None, true, true), false),
            TerminalKeyAction::PasteClipboard
        );
        assert_eq!(
            encode_key_down(&make_key("c", None, true, true), false),
            TerminalKeyAction::CopySelectionOrScreen
        );
        // macOS Command+C / Command+V copy & paste without colliding with Ctrl+C (SIGINT).
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        assert_eq!(
            encode_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke {
                        key: "c".to_owned(),
                        key_char: None,
                        modifiers: cmd,
                    },
                    is_held: false,
                    prefer_character_input: false,
                },
                false,
            ),
            TerminalKeyAction::CopySelectionOrScreen
        );
        assert_eq!(
            encode_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke {
                        key: "v".to_owned(),
                        key_char: None,
                        modifiers: cmd,
                    },
                    is_held: false,
                    prefer_character_input: false,
                },
                false,
            ),
            TerminalKeyAction::PasteClipboard
        );
        assert_eq!(
            encode_key_down(&make_key("a", Some("a"), false, false), false),
            TerminalKeyAction::TextInput(String::from("a"))
        );
        assert_eq!(
            encode_key_down(&make_key("space", Some(" "), false, false), false),
            TerminalKeyAction::TextInput(String::from(" "))
        );
        assert_eq!(
            encode_key_down(&make_key("space", None, true, false), false),
            TerminalKeyAction::SendBytes(vec![0x00])
        );
        assert_eq!(
            encode_key_down(
                &KeyDownEvent {
                    keystroke: Keystroke {
                        key: "b".to_owned(),
                        key_char: Some("b".to_owned()),
                        modifiers: Modifiers {
                            alt: true,
                            ..Default::default()
                        },
                    },
                    is_held: false,
                    prefer_character_input: false,
                },
                false,
            ),
            TerminalKeyAction::SendBytes(b"\x1bb".to_vec())
        );
        // Ctrl+F, /, and ? pass straight through to the terminal; Ctrl+Shift+F/K are UI shortcuts.
        assert_eq!(
            encode_key_down(&make_key("f", None, true, false), false),
            TerminalKeyAction::SendBytes(vec![0x06])
        );
        assert_eq!(
            encode_key_down(&make_key("f", None, true, true), false),
            TerminalKeyAction::Ignore
        );
        assert_eq!(
            encode_key_down(&make_key("k", None, true, true), false),
            TerminalKeyAction::Ignore
        );
        assert_eq!(
            encode_key_down(&make_key("/", Some("/"), false, false), false),
            TerminalKeyAction::TextInput(String::from("/"))
        );
        assert_eq!(
            encode_key_down(&make_key("?", Some("?"), false, false), false),
            TerminalKeyAction::TextInput(String::from("?"))
        );
    }

    #[test]
    fn encodes_paste_and_computes_dynamic_grid_size() {
        assert_eq!(encode_paste_bytes("ls\r\npwd\n", false), b"ls\rpwd\r");
        assert_eq!(
            encode_paste_bytes("echo hi\n", true),
            b"\x1b[200~echo hi\r\x1b[201~"
        );

        let (cols, rows) = compute_terminal_grid_size(
            px(900.),
            px(600.),
            mono_cell_width(12),
            term_row_height(12),
        );
        assert!((110..=130).contains(&cols));
        assert_eq!(rows, 31);

        let (cols_lg, rows_lg) = compute_terminal_grid_size(
            px(900.),
            px(600.),
            mono_cell_width(18),
            term_row_height(18),
        );
        assert!(cols_lg < cols && rows_lg < rows);

        // Short single-line paste uses zero-delay fast path.
        let fast = build_paced_paste_chunks("echo hello\n", true);
        assert_eq!(fast.len(), 1);
        assert_eq!(fast[0].0, b"\x1b[200~echo hello\r\x1b[201~");
        assert_eq!(fast[0].1, 0);

        // Multi-line + long UTF-8 paste splits on CR and <=32B UTF-8 boundaries with pacing delays.
        let multi = "uname -a\ncat /proc/cmdline && echo 树莓派串口粘贴防丢字测试长行验证1234567890\nuptime\n";
        let paced = build_paced_paste_chunks(multi, false);
        assert!(paced.len() >= 4);
        assert_eq!(paced[0].0, b"uname -a\r");
        assert_eq!(paced[0].1, PASTE_RAW_EOL_DELAY_MS);
        assert_eq!(paced.last().unwrap().1, 0);
        for (chunk, _) in &paced {
            assert!(chunk.len() <= PASTE_CHUNK_BYTES);
            assert!(std::str::from_utf8(chunk).is_ok());
        }
        let reassembled: Vec<u8> = paced.into_iter().flat_map(|(b, _)| b).collect();
        assert_eq!(reassembled, encode_paste_bytes(multi, false));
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
