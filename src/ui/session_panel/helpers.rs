use gpui_kit::{KeyDownEvent, SharedString, WeakEntity};

use crate::core::config::MAX_STEP_DELAY_MS;
use crate::core::search::SearchDirection;
use crate::core::serial::PortDescriptor;

use super::selectors::BaudSelectItem;
use super::{
    BAUD_RATES, MAX_CUSTOM_BAUD, MAX_TX_REPEAT_MS, MIN_CUSTOM_BAUD, MIN_TX_REPEAT_MS,
    SessionPanel,
};
pub(super) fn is_toggle_tx_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.control
        && !mods.alt
        && !mods.shift
        && !mods.platform
        && (ks.key == "`" || ks.key_char.as_deref() == Some("`"))
}

pub(super) fn is_toggle_quick_commands_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && mods.shift
        && !mods.alt
        && ks.key.eq_ignore_ascii_case("k")
}

pub(super) fn is_zoom_in_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && (matches!(ks.key.as_str(), "=" | "+")
            || matches!(ks.key_char.as_deref(), Some("=" | "+")))
}

pub(super) fn is_zoom_out_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && (matches!(ks.key.as_str(), "-" | "_")
            || matches!(ks.key_char.as_deref(), Some("-" | "_")))
}

pub(super) fn is_zoom_reset_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && (ks.key == "0" || ks.key_char.as_deref() == Some("0"))
}

/// Approximate monospace display column count (counting wide/non-ASCII chars as 2 columns).
pub(super) fn estimate_display_columns(text: &str) -> usize {
    text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum()
}

pub(super) fn is_log_search_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("f")
}

pub(super) fn is_hex_offset_jump_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("g")
}

pub(super) fn is_terminal_search_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    let is_f = ks.key.eq_ignore_ascii_case("f");
    let ctrl_shift = mods.control && mods.shift && !mods.alt && !mods.platform;
    let cmd_f = mods.platform && !mods.control && !mods.alt;
    is_f && (ctrl_shift || cmd_f)
}

pub(super) fn is_quick_marker_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    // Keep `Cmd+M` reserved for macOS standard window Minimize (`src/main.rs`).
    mods.control
        && !mods.platform
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("m")
}

pub(super) fn is_annotated_marker_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && mods.shift
        && ks.key.eq_ignore_ascii_case("m")
}

pub(super) fn is_terminal_marker_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && mods.shift
        && !mods.alt
        && ks.key.eq_ignore_ascii_case("m")
}

pub(super) fn is_filter_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.alt && !mods.control && !mods.platform && !mods.shift && ks.key.eq_ignore_ascii_case("f")
}

pub(super) fn is_exclude_filter_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    mods.alt && !mods.control && !mods.platform && mods.shift && ks.key.eq_ignore_ascii_case("f")
}

pub(super) fn is_copy_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && (ks.key.eq_ignore_ascii_case("c") || ks.key == "insert")
}

pub(super) fn is_log_force_copy_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && mods.shift
        && !mods.alt
        && ks.key.eq_ignore_ascii_case("c")
}

pub(super) fn is_select_all_shortcut(event: &KeyDownEvent) -> bool {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    (mods.control || mods.platform)
        && !mods.alt
        && !mods.shift
        && ks.key.eq_ignore_ascii_case("a")
}

pub(super) fn is_vim_search_shortcut(event: &KeyDownEvent) -> Option<SearchDirection> {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;
    if mods.control || mods.alt || mods.platform {
        return None;
    }
    let key = ks.key.as_str();
    let ch = ks.key_char.as_deref();
    if ch == Some("/") || (key == "/" && !mods.shift) {
        Some(SearchDirection::Forward)
    } else if ch == Some("?") || ch == Some("？") || key == "?" || (key == "/" && mods.shift) {
        Some(SearchDirection::Backward)
    } else {
        None
    }
}

pub(super) fn floor_utf8_boundary(s: &str, byte_idx: usize) -> usize {
    let mut idx = byte_idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

pub(super) fn slice_log_text(s: &str, start: usize, end: usize) -> &str {
    let s_idx = floor_utf8_boundary(s, start);
    let e_idx = floor_utf8_boundary(s, end);
    if s_idx <= e_idx {
        &s[s_idx..e_idx]
    } else {
        ""
    }
}

/// Select the word / hex token / whitespace run surrounding `byte_idx` on double-click.
pub(super) fn word_range_at(text: &str, byte_idx: usize) -> std::ops::Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CharClass {
        Word,
        Space,
        Punct,
    }
    let classify = |c: char| {
        if c.is_alphanumeric() || c == '_' {
            CharClass::Word
        } else if c.is_whitespace() {
            CharClass::Space
        } else {
            CharClass::Punct
        }
    };

    let mut idx = floor_utf8_boundary(text, byte_idx);
    if idx == text.len() {
        idx = text
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i);
    }
    let target_char = text[idx..].chars().next().unwrap_or(' ');
    let target_class = classify(target_char);

    let mut start = idx;
    for (i, c) in text[..idx].char_indices().rev() {
        if classify(c) == target_class {
            start = i;
        } else {
            break;
        }
    }
    let mut end = idx + target_char.len_utf8();
    for (rel, c) in text[end..].char_indices() {
        if classify(c) == target_class {
            end = idx + target_char.len_utf8() + rel + c.len_utf8();
        } else {
            break;
        }
    }
    start..end
}

pub(super) fn format_tab_label_with_note(
    note: Option<&str>,
    port: Option<&PortDescriptor>,
    fallback: &SharedString,
) -> SharedString {
    if let Some(note) = note.map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(port) = port {
            let short_port = port
                .port_name
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(port.port_name.as_ref());
            if note
                .to_ascii_lowercase()
                .contains(&short_port.to_ascii_lowercase())
            {
                return SharedString::from(note.to_owned());
            }
            return SharedString::from(format!("{note} ({short_port})"));
        }
        return SharedString::from(note.to_owned());
    }

    port.map(|p| p.tab_label.clone())
        .unwrap_or_else(|| fallback.clone())
}

pub(super) fn is_builtin_baud_rate(rate: &str) -> bool {
    BAUD_RATES.contains(&rate)
}

pub(super) fn build_baud_select_items(
    rates: &[SharedString],
    pending_delete: Option<&str>,
    panel: Option<WeakEntity<SessionPanel>>,
) -> Vec<BaudSelectItem> {
    let mut items: Vec<BaudSelectItem> = rates
        .iter()
        .cloned()
        .map(|rate| {
            let is_custom = !is_builtin_baud_rate(rate.as_ref());
            let is_pending = is_custom && pending_delete == Some(rate.as_ref());
            BaudSelectItem::rate(rate, is_custom, is_pending, panel.clone())
        })
        .collect();
    items.push(BaudSelectItem::add_custom());
    items
}

pub(super) fn parse_custom_baud_rate(input: &str) -> Option<u32> {
    let cleaned = input.trim().replace(['_', ','], "");
    let baud = cleaned.parse::<u32>().ok()?;
    (MIN_CUSTOM_BAUD..=MAX_CUSTOM_BAUD).contains(&baud).then_some(baud)
}

pub(super) fn parse_repeat_interval_ms(input: &str) -> Option<u64> {
    let cleaned = input.trim().replace(['_', ','], "");
    let ms = cleaned.parse::<u64>().ok()?;
    (MIN_TX_REPEAT_MS..=MAX_TX_REPEAT_MS)
        .contains(&ms)
        .then_some(ms)
}

pub(super) fn parse_step_delay_ms(input: &str) -> Option<u32> {
    parse_bounded_ms(input, MAX_STEP_DELAY_MS)
}

pub(super) fn parse_bounded_ms(input: &str, max_ms: u32) -> Option<u32> {
    let cleaned = input.trim().replace(['_', ','], "");
    if cleaned.is_empty() {
        return Some(0);
    }
    let ms = cleaned.parse::<u32>().ok()?;
    (ms <= max_ms).then_some(ms)
}

pub(super) fn option_row(options: &[&str], target: &str) -> Option<usize> {
    options
        .iter()
        .position(|opt| opt.eq_ignore_ascii_case(target))
}

pub(super) fn static_options(values: &[&'static str]) -> Vec<SharedString> {
    values.iter().copied().map(SharedString::new_static).collect()
}

/// Resolve a relative path to a clean absolute path without Windows `\\?\` verbatim prefixes
/// (which `explorer.exe /select,` does not accept).
pub(crate) fn resolve_clean_abs_path(path: &std::path::Path) -> std::path::PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    }
}

pub(crate) fn reveal_in_file_explorer(file: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg("/select,")
            .arg(file)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg("-R")
            .arg(file)
            .spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = file.parent().unwrap_or(file);
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

pub(crate) fn launch_file_explorer(dir: &std::path::Path) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(dir).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}

pub(crate) fn format_thousands(value: usize) -> String {
    let digits = value.to_string();
    let mut result = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            result.push(',');
        }
        result.push(ch);
    }
    result.chars().rev().collect()
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GIB {
        format!("{:.2} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.1} MiB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::super::selection::LogSelection;
    use super::super::selectors::BaudSelectValue;
    use super::*;
    use gpui_kit::component::select::SelectItem as _;
    use gpui_kit::{Keystroke, Modifiers};

    fn key_event(
        key: &str,
        key_char: Option<&str>,
        modifiers: Modifiers,
        is_held: bool,
    ) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers,
                key: key.to_string(),
                key_char: key_char.map(str::to_string),
            },
            is_held,
            prefer_character_input: false,
        }
    }

    #[test]
    fn matches_ctrl_backtick_toggle_tx_shortcut() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        assert!(is_toggle_tx_shortcut(&key_event("`", None, ctrl, false)));
        assert!(is_toggle_tx_shortcut(&key_event(
            "`",
            Some("`"),
            ctrl,
            false
        )));
        assert!(is_toggle_tx_shortcut(&key_event(
            "grave",
            Some("`"),
            ctrl,
            false
        )));

        // Plain backtick or extra modifiers must not trigger the shortcut.
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            Some("`"),
            Modifiers::default(),
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            None,
            Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            None,
            Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event(
            "`",
            None,
            Modifiers {
                platform: true,
                ..Default::default()
            },
            false
        )));
        assert!(!is_toggle_tx_shortcut(&key_event("f", None, ctrl, false)));
    }

    #[test]
    fn distinguishes_log_and_terminal_search_shortcuts() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };

        // Log mode: Ctrl+F, /, ? trigger search; Ctrl+Shift+F is for Terminal mode.
        assert!(is_log_search_shortcut(&key_event("f", None, ctrl, false)));
        assert!(!is_log_search_shortcut(&key_event(
            "f", None, ctrl_shift, false
        )));
        assert_eq!(
            is_vim_search_shortcut(&key_event("/", Some("/"), Modifiers::default(), false)),
            Some(SearchDirection::Forward)
        );
        assert_eq!(
            is_vim_search_shortcut(&key_event("?", Some("?"), Modifiers::default(), false)),
            Some(SearchDirection::Backward)
        );
        assert_eq!(
            is_vim_search_shortcut(&key_event("/", None, shift, false)),
            Some(SearchDirection::Backward)
        );
        assert_eq!(is_vim_search_shortcut(&key_event("/", None, ctrl, false)), None);

        // Terminal mode: Ctrl+Shift+F and Cmd+F trigger search; Ctrl+F, /, ?, Alt+F must NOT.
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let cmd_shift = Modifiers {
            platform: true,
            shift: true,
            ..Default::default()
        };
        assert!(is_terminal_search_shortcut(&key_event(
            "f", None, ctrl_shift, false
        )));
        assert!(is_terminal_search_shortcut(&key_event(
            "f", None, cmd, false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "f", None, ctrl, false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "f", None, alt, false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "/",
            Some("/"),
            Modifiers::default(),
            false
        )));
        assert!(!is_terminal_search_shortcut(&key_event(
            "?",
            Some("?"),
            Modifiers::default(),
            false
        )));

        // Ctrl+M inserts a quick marker in Log/Hex modes, NEVER in Terminal mode (where Ctrl+M is CR).
        // Cmd+M stays reserved for macOS standard window Minimize.
        assert!(is_quick_marker_shortcut(&key_event("m", None, ctrl, false)));
        assert!(!is_quick_marker_shortcut(&key_event("m", None, cmd, false)));
        assert!(!is_terminal_marker_shortcut(&key_event(
            "m", None, ctrl, false
        )));
        assert!(is_annotated_marker_shortcut(&key_event(
            "m", None, ctrl_shift, false
        )));
        assert!(is_terminal_marker_shortcut(&key_event(
            "m", None, ctrl_shift, false
        )));
        assert!(is_terminal_marker_shortcut(&key_event(
            "m", None, cmd_shift, false
        )));
    }

    #[test]
    fn log_selection_supports_mouse_right_click_and_vim_visual_search() {
        let mut sel = LogSelection::default();

        // Mouse gutter line drag down and back up.
        sel.start_mouse_line(10, false);
        assert_eq!(sel.range(), Some(10..=10));
        assert!(sel.extend_mouse_line(15));
        assert_eq!(sel.range(), Some(10..=15));
        assert_eq!(sel.selected_count(), 6);
        assert!(sel.contains(12));

        // Right-clicking inside existing selection preserves multi-line selection.
        sel.select_for_right_click(12);
        assert_eq!(sel.range(), Some(10..=15));

        // Right-clicking outside replaces selection with clicked row.
        sel.select_for_right_click(20);
        assert_eq!(sel.range(), Some(20..=20));

        // Shift+Click extends from existing anchor.
        sel.start_mouse_line(17, true);
        assert_eq!(sel.range(), Some(17..=20));

        // Intra-line character selection & right-click preservation.
        sel.start_mouse_char(8, 12, false);
        assert_eq!(sel.char_span(), None); // single click without drag is cursor only
        assert!(sel.extend_mouse_char(8, 20));
        assert_eq!(
            sel.row_text_selection(8, "MeDeviceInit [HECI2] H: 00000000"),
            Some(12..20)
        );
        sel.select_for_right_click(8);
        assert_eq!(
            sel.row_text_selection(8, "MeDeviceInit [HECI2] H: 00000000"),
            Some(12..20)
        );

        // Multi-line character selection (drag backwards from row 9 col 4 to row 7 col 6).
        sel.start_mouse_char(9, 4, false);
        assert!(sel.extend_mouse_char(7, 6));
        assert_eq!(sel.row_text_selection(7, "0123456789"), Some(6..10));
        assert_eq!(sel.row_text_selection(8, "middle line"), Some(0..11));
        assert_eq!(sel.row_text_selection(9, "0123456789"), Some(0..4));

        // Double-click word selection.
        let sample = "MeDeviceInit [HECI2] L: 0xFE600000";
        let w = word_range_at(sample, 27);
        assert_eq!(&sample[w.clone()], "0xFE600000");
        sel.select_char_range(3, w);
        assert_eq!(sel.row_text_selection(3, sample), Some(24..34));

        // Vim Visual mode (`v`) + Vim search jump (`/` -> match at 42) extends selection.
        sel.exit_visual();
        sel.move_cursor(25);
        assert_eq!(sel.range(), None);
        assert_eq!(sel.copy_range(), Some(25..=25));

        sel.toggle_visual(0);
        assert!(sel.visual_mode);
        assert_eq!(sel.range(), Some(25..=25));

        sel.move_cursor(42);
        assert_eq!(sel.range(), Some(25..=42));
        assert_eq!(sel.selected_count(), 18);

        // `o` swaps anchor and cursor in Visual mode.
        sel.swap_visual_ends();
        assert_eq!(sel.anchor, Some(42));
        assert_eq!(sel.cursor, Some(25));
        assert_eq!(sel.range(), Some(25..=42));

        // Exiting Visual mode keeps cursor at 25 and clears range selection.
        sel.exit_visual();
        assert!(!sel.visual_mode);
        assert_eq!(sel.range(), None);
        assert_eq!(sel.copy_range(), Some(25..=25));

        // Select All covers 0..=99.
        sel.select_all(100);
        assert_eq!(sel.range(), Some(0..=99));
        assert_eq!(sel.selected_count(), 100);
    }

    #[test]
    fn matches_copy_and_select_all_shortcuts() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert!(is_copy_shortcut(&key_event("c", None, ctrl, false)));
        assert!(is_copy_shortcut(&key_event("insert", None, ctrl, false)));
        assert!(!is_copy_shortcut(&key_event("c", None, ctrl_shift, false)));
        assert!(is_log_force_copy_shortcut(&key_event(
            "c", None, ctrl_shift, false
        )));
        assert!(is_select_all_shortcut(&key_event("a", None, ctrl, false)));
        assert!(!is_select_all_shortcut(&key_event(
            "a", None, ctrl_shift, false
        )));
    }

    #[test]
    fn parses_valid_and_rejects_invalid_custom_baud_rates() {
        assert_eq!(parse_custom_baud_rate("74880"), Some(74_880));
        assert_eq!(parse_custom_baud_rate(" 3,000,000 "), Some(3_000_000));
        assert_eq!(parse_custom_baud_rate("1_500_000"), Some(1_500_000));
        assert_eq!(parse_custom_baud_rate("110"), Some(110));
        assert_eq!(parse_custom_baud_rate("20000000"), Some(20_000_000));

        assert_eq!(parse_custom_baud_rate(""), None);
        assert_eq!(parse_custom_baud_rate("0"), None);
        assert_eq!(parse_custom_baud_rate("50"), None);
        assert_eq!(parse_custom_baud_rate("25000000"), None);
        assert_eq!(parse_custom_baud_rate("abc"), None);
        assert_eq!(parse_custom_baud_rate("-115200"), None);
    }

    #[test]
    fn builds_baud_select_items_with_add_custom_at_bottom() {
        let mut rates = static_options(BAUD_RATES);
        rates.push(SharedString::new_static("74880"));
        let items = build_baud_select_items(&rates, Some("74880"), None);
        assert_eq!(items.len(), BAUD_RATES.len() + 2);
        assert_eq!(
            items.first().map(|item| item.value()),
            Some(&BaudSelectValue::Rate(SharedString::new_static("115200")))
        );
        assert!(matches!(
            items.first(),
            Some(BaudSelectItem::Rate {
                is_custom: false,
                pending_delete: false,
                ..
            })
        ));
        assert_eq!(
            items.get(BAUD_RATES.len()).map(|item| item.value()),
            Some(&BaudSelectValue::Rate(SharedString::new_static("74880")))
        );
        assert!(matches!(
            items.get(BAUD_RATES.len()),
            Some(BaudSelectItem::Rate {
                is_custom: true,
                pending_delete: true,
                ..
            })
        ));
        assert_eq!(
            items.last().map(|item| item.value()),
            Some(&BaudSelectValue::AddCustom)
        );
    }

    #[test]
    fn formats_tab_label_with_and_without_note() {
        let fallback = SharedString::new_static("Serial");
        let port = PortDescriptor::from_physical(
            "COM3".into(),
            Some("USB-Enhanced-SERIAL-C CH344 (COM3)".into()),
        );

        assert_eq!(
            format_tab_label_with_note(None, Some(&port), &fallback).as_ref(),
            "SERIAL-C CH344 (COM3)"
        );
        assert_eq!(
            format_tab_label_with_note(Some("BIOS"), Some(&port), &fallback).as_ref(),
            "BIOS (COM3)"
        );
        // Avoid duplicating `(COM3)` if the user's note already includes the port name.
        assert_eq!(
            format_tab_label_with_note(Some("COM3 BIOS"), Some(&port), &fallback).as_ref(),
            "COM3 BIOS"
        );
        assert_eq!(
            format_tab_label_with_note(Some("BMC"), None, &fallback).as_ref(),
            "BMC"
        );
        assert_eq!(
            format_tab_label_with_note(Some("   "), Some(&port), &fallback).as_ref(),
            "SERIAL-C CH344 (COM3)"
        );
    }

    #[test]
    fn parses_tx_repeat_intervals_and_sequence_step_delays() {
        assert_eq!(parse_repeat_interval_ms("50"), Some(50));
        assert_eq!(parse_repeat_interval_ms(" 1,000 "), Some(1_000));
        assert_eq!(parse_repeat_interval_ms("3_600_000"), Some(3_600_000));
        assert_eq!(parse_repeat_interval_ms("49"), None);
        assert_eq!(parse_repeat_interval_ms("0"), None);
        assert_eq!(parse_repeat_interval_ms("3600001"), None);
        assert_eq!(parse_repeat_interval_ms(""), None);
        assert_eq!(parse_repeat_interval_ms("abc"), None);

        assert_eq!(parse_step_delay_ms(""), Some(0));
        assert_eq!(parse_step_delay_ms("0"), Some(0));
        assert_eq!(parse_step_delay_ms(" 500 "), Some(500));
        assert_eq!(parse_step_delay_ms("60,000"), Some(60_000));
        assert_eq!(parse_step_delay_ms("60001"), None);
        assert_eq!(parse_step_delay_ms("-10"), None);
        assert_eq!(parse_step_delay_ms("fast"), None);
    }

    #[test]
    fn matches_zoom_shortcuts_and_estimates_display_columns() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        let alt_ctrl = Modifiers {
            control: true,
            alt: true,
            ..Default::default()
        };

        assert!(is_zoom_in_shortcut(&key_event("=", Some("="), ctrl, false)));
        assert!(is_zoom_in_shortcut(&key_event("+", Some("+"), ctrl_shift, false)));
        assert!(!is_zoom_in_shortcut(&key_event("=", Some("="), alt_ctrl, false)));

        assert!(is_zoom_out_shortcut(&key_event("-", Some("-"), ctrl, false)));
        assert!(is_zoom_reset_shortcut(&key_event("0", Some("0"), ctrl, false)));
        assert!(!is_zoom_reset_shortcut(&key_event("0", Some("0"), ctrl_shift, false)));

        assert_eq!(estimate_display_columns("hello"), 5);
        assert_eq!(estimate_display_columns("串口log"), 7);
    }

    #[test]
    fn matches_hex_offset_jump_shortcut() {
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        let cmd = Modifiers {
            platform: true,
            ..Default::default()
        };
        let ctrl_shift = Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        };
        assert!(is_hex_offset_jump_shortcut(&key_event("g", Some("g"), ctrl, false)));
        assert!(is_hex_offset_jump_shortcut(&key_event("G", Some("G"), cmd, false)));
        assert!(!is_hex_offset_jump_shortcut(&key_event("g", Some("g"), ctrl_shift, false)));
    }
}
