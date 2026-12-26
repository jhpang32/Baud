//! System font discovery, Nerd Font prioritization, and live theme/terminal font management.
//!
//! Keeps startup & idle RAM flat by:
//! - Capturing platform default UI/monospace fonts once without scanning OS fonts at startup.
//! - Enumerating OS font family names lazily on first Preferences open via `TextSystem::all_font_names`.
//! - Never rendering hundreds of distinct font faces inside the dropdown list (labels stay in UI
//!   font with crisp `NF` / `Mono` badges, while only the active Terminal font renders in the preview).

use std::collections::HashSet;

use gpui_kit::component::{ActiveTheme as _, StyledExt as _, Theme, h_flex, select::SelectItem};
use gpui_kit::{
    App, Font, Global, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _, Window,
    div, px,
};

use crate::ui::config_store;
use crate::ui::i18n::{self, Language};
use crate::ui::terminal_view::mono_cell_width;

/// Which font slot a picker targets in Preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontPickerKind {
    /// Global application chrome font (`Theme::font_family`).
    GlobalUi,
    /// Global monospace font for Log, HEX, badges, and fallback Terminal (`Theme::mono_font_family`).
    GlobalMono,
    /// Dedicated VT100/ANSI Terminal font (e.g. Nerd Fonts for Oh My Zsh / Powerlevel10k).
    Terminal,
}

/// Visual badge classifying a system font inside the Preferences font selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontBadge {
    None,
    NerdFont,
    Monospace,
    Missing,
}

/// Selectable entry for a searchable GPUI `Select` font picker.
///
/// `value == None` represents "System Default" (UI / Global Mono) or "Follow Global Mono" (Terminal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSelectItem {
    pub value: Option<SharedString>,
    pub title: SharedString,
    pub badge: FontBadge,
}

impl SelectItem for FontSelectItem {
    type Value = Option<SharedString>;

    fn title(&self) -> SharedString {
        self.title.clone()
    }

    fn render(&self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let text_color = if self.badge == FontBadge::Missing {
            theme.muted_foreground
        } else {
            theme.foreground
        };

        let mut row = h_flex()
            .w_full()
            .min_w_0()
            .gap_1p5()
            .items_center()
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_xs()
                    .text_color(text_color)
                    .child(self.title.clone()),
            );

        match self.badge {
            FontBadge::NerdFont => {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(px(3.))
                        .bg(theme.primary.opacity(0.16))
                        .text_xs()
                        .font_semibold()
                        .text_color(theme.primary)
                        .child("NF"),
                );
            }
            FontBadge::Monospace => {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(px(3.))
                        .bg(theme.secondary)
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child("Mono"),
                );
            }
            FontBadge::Missing => {
                let tag = if i18n::lang(cx) == Language::Zh {
                    "未安装"
                } else {
                    "missing"
                };
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .px_1()
                        .rounded(px(3.))
                        .bg(theme.warning.opacity(0.16))
                        .text_xs()
                        .text_color(theme.warning)
                        .child(tag),
                );
            }
            FontBadge::None => {}
        }

        row
    }

    fn value(&self) -> &Self::Value {
        &self.value
    }
}

struct FontGlobals {
    default_ui_font: SharedString,
    default_mono_font: SharedString,
    terminal_font_override: Option<SharedString>,
    cached_system_fonts: Option<Vec<SharedString>>,
}

impl Global for FontGlobals {}

/// Initialize font globals right after `gpui_kit::init` & initial `Theme::change`,
/// recording the platform default fonts and applying any persisted user font overrides.
pub fn init(cx: &mut App) {
    if !cx.has_global::<FontGlobals>() {
        let theme = cx.theme();
        cx.set_global(FontGlobals {
            default_ui_font: theme.font_family.clone(),
            default_mono_font: theme.mono_font_family.clone(),
            terminal_font_override: None,
            cached_system_fonts: None,
        });
    }
    apply_from_config(cx);
}

/// Reset font globals in headless GPUI tests so each test starts from clean theme defaults.
#[cfg(test)]
pub fn init_for_test(cx: &mut App) {
    let theme = cx.theme();
    cx.set_global(FontGlobals {
        default_ui_font: theme.font_family.clone(),
        default_mono_font: theme.mono_font_family.clone(),
        terminal_font_override: None,
        cached_system_fonts: None,
    });
    apply_from_config(cx);
}

/// Read persisted font settings from `config_store` and apply them live to `Theme` and Terminal.
pub fn apply_from_config(cx: &mut App) {
    let cfg = config_store::read(cx);
    let ui_override = cfg
        .ui_font_family
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| SharedString::from(s.to_owned()));
    let mono_override = cfg
        .mono_font_family
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| SharedString::from(s.to_owned()));
    let term_override = cfg
        .terminal_font_family
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| SharedString::from(s.to_owned()));

    let (default_ui, default_mono) = if let Some(g) = cx.try_global::<FontGlobals>() {
        (g.default_ui_font.clone(), g.default_mono_font.clone())
    } else {
        let t = cx.theme();
        let ui = t.font_family.clone();
        let mono = t.mono_font_family.clone();
        cx.set_global(FontGlobals {
            default_ui_font: ui.clone(),
            default_mono_font: mono.clone(),
            terminal_font_override: None,
            cached_system_fonts: None,
        });
        (ui, mono)
    };

    if cx.has_global::<FontGlobals>() {
        cx.global_mut::<FontGlobals>().terminal_font_override = term_override;
    }

    let next_ui = ui_override.unwrap_or(default_ui);
    let next_mono = mono_override.unwrap_or(default_mono);

    let theme = Theme::global_mut(cx);
    theme.font_family = next_ui;
    theme.mono_font_family = next_mono;
}

/// Re-apply persisted font overrides immediately after `Theme::change(...)` so Dark/Light
/// theme switches never reset the user's chosen UI, monospace, or Nerd Font.
pub fn reapply_to_theme(cx: &mut App) {
    apply_from_config(cx);
}

/// Resolve the active VT100/ANSI Terminal font family (`terminal_font_family` if configured,
/// otherwise inheriting the global monospace font `Theme::mono_font_family`).
#[inline]
pub fn terminal_font_family(cx: &App) -> SharedString {
    if let Some(override_font) = cx
        .try_global::<FontGlobals>()
        .and_then(|g| g.terminal_font_override.as_ref())
    {
        return override_font.clone();
    }
    cx.theme().mono_font_family.clone()
}

/// Lazily enumerate, deduplicate, and sort all font families installed on the OS.
pub fn installed_system_fonts(cx: &mut App) -> Vec<SharedString> {
    if let Some(cached) = cx
        .try_global::<FontGlobals>()
        .and_then(|g| g.cached_system_fonts.as_ref())
    {
        return cached.clone();
    }

    let mut raw: Vec<String> = cx
        .text_system()
        .all_font_names()
        .into_iter()
        .filter(|name| {
            let trimmed = name.trim();
            // Skip macOS private hidden system fonts prefixed with `.` (e.g. `.AppleSystemUIFont`).
            !trimmed.is_empty() && !trimmed.starts_with('.')
        })
        .collect();
    raw.sort_by_key(|s| s.to_ascii_lowercase());
    raw.dedup_by(|a, b| a.eq_ignore_ascii_case(b));

    let list: Vec<SharedString> = raw.into_iter().map(SharedString::from).collect();
    if cx.has_global::<FontGlobals>() {
        cx.global_mut::<FontGlobals>().cached_system_fonts = Some(list.clone());
    }
    list
}

/// Returns `true` when `name` matches a Nerd Font or Powerline-patched terminal font family.
pub fn is_nerd_font_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("nerd")
        || lower.contains("powerline")
        || lower.contains("meslolgs")
        || lower.contains("caskaydia")
        || lower.ends_with(" nf")
        || lower.ends_with(" nfm")
        || lower.ends_with(" nfp")
        || lower.contains(" nf ")
        || lower.contains(" nfm ")
        || lower.contains(" nfp ")
}

/// Returns `true` when `name` is a well-known developer monospace font family.
pub fn is_common_mono_font_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    const MONO_HINTS: &[&str] = &[
        "mono",
        "code",
        "consolas",
        "menlo",
        "monaco",
        "courier",
        "hack",
        "iosevka",
        "inconsolata",
        "fantasque",
        "terminus",
        "fixedsys",
        "profont",
        "victor",
        "sarasa",
        "maple",
        "jetbrains",
        "cascadia",
        "meslo",
        "fira",
        "ubuntu mono",
        "dejavu sans mono",
        "liberation mono",
        "lucida console",
    ];
    MONO_HINTS.iter().any(|hint| lower.contains(hint))
}

/// Build the prioritized list of selectable items for a given [`FontPickerKind`], always placing
/// the default option at index 0 and surfacing Nerd Fonts at the top for Terminal selection.
pub fn build_font_select_items(
    system_fonts: &[SharedString],
    kind: FontPickerKind,
    current_override: Option<&str>,
    zh: bool,
) -> Vec<FontSelectItem> {
    let default_title = match (kind, zh) {
        (FontPickerKind::GlobalUi, true) => SharedString::new_static("系统默认界面字体"),
        (FontPickerKind::GlobalUi, false) => SharedString::new_static("System Default UI Font"),
        (FontPickerKind::GlobalMono, true) => SharedString::new_static("系统默认等宽字体"),
        (FontPickerKind::GlobalMono, false) => {
            SharedString::new_static("System Default Monospace")
        }
        (FontPickerKind::Terminal, true) => SharedString::new_static("跟随全局等宽字体"),
        (FontPickerKind::Terminal, false) => SharedString::new_static("Follow Global Monospace"),
    };

    let mut items = Vec::with_capacity(system_fonts.len() + 2);
    items.push(FontSelectItem {
        value: None,
        title: default_title,
        badge: FontBadge::None,
    });

    let mut seen_lower: HashSet<String> = HashSet::with_capacity(system_fonts.len() + 1);

    // If config.toml references a font not currently installed on this machine, keep it visible
    // as a selectable item so it doesn't silently vanish from the UI.
    if let Some(wanted) = current_override.map(str::trim).filter(|s| !s.is_empty())
        && !system_fonts
            .iter()
            .any(|f| f.as_ref().eq_ignore_ascii_case(wanted))
    {
        seen_lower.insert(wanted.to_ascii_lowercase());
        items.push(FontSelectItem {
            value: Some(SharedString::from(wanted.to_owned())),
            title: SharedString::from(wanted.to_owned()),
            badge: FontBadge::Missing,
        });
    }

    let mut nerd_fonts = Vec::new();
    let mut mono_fonts = Vec::new();
    let mut other_fonts = Vec::new();

    for font in system_fonts {
        let key = font.as_ref().to_ascii_lowercase();
        if !seen_lower.insert(key) {
            continue;
        }
        if is_nerd_font_name(font.as_ref()) {
            nerd_fonts.push(FontSelectItem {
                value: Some(font.clone()),
                title: font.clone(),
                badge: FontBadge::NerdFont,
            });
        } else if is_common_mono_font_name(font.as_ref()) {
            mono_fonts.push(FontSelectItem {
                value: Some(font.clone()),
                title: font.clone(),
                badge: FontBadge::Monospace,
            });
        } else {
            other_fonts.push(FontSelectItem {
                value: Some(font.clone()),
                title: font.clone(),
                badge: FontBadge::None,
            });
        }
    }

    match kind {
        FontPickerKind::Terminal => {
            items.extend(nerd_fonts);
            items.extend(mono_fonts);
            items.extend(other_fonts);
        }
        FontPickerKind::GlobalMono => {
            items.extend(mono_fonts);
            items.extend(nerd_fonts);
            items.extend(other_fonts);
        }
        FontPickerKind::GlobalUi => {
            // Keep alphabetical ordering across all system fonts for UI chrome selection,
            // preserving badges for clarity.
            let mut all = Vec::with_capacity(nerd_fonts.len() + mono_fonts.len() + other_fonts.len());
            all.extend(nerd_fonts);
            all.extend(mono_fonts);
            all.extend(other_fonts);
            all.sort_by_key(|item| item.title.as_ref().to_ascii_lowercase());
            items.extend(all);
        }
    }

    items
}

/// Measure the real single-cell advance width of `'M'` in `font_family` at `font_size` px using
/// GPUI's `TextSystem`, falling back cleanly to [`mono_cell_width`] when unavailable (e.g. headless tests).
pub fn measure_terminal_cell_width(
    font_family: &SharedString,
    font_size: u8,
    window: &Window,
) -> Pixels {
    let fallback = mono_cell_width(font_size);
    let size_px = f32::from(font_size.max(9));
    let font = Font {
        family: font_family.clone(),
        ..Font::default()
    };
    let text_system = window.text_system();
    let font_id = text_system.resolve_font(&font);
    if let Ok(adv) = text_system.advance(font_id, px(size_px), 'M') {
        let w = f32::from(adv.width);
        if w.is_finite() && w >= size_px * 0.35 && w <= size_px * 0.95 {
            return px(w);
        }
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_nerd_fonts_and_common_monospace_families() {
        assert!(is_nerd_font_name("JetBrainsMono Nerd Font"));
        assert!(is_nerd_font_name("JetBrainsMono Nerd Font Mono"));
        assert!(is_nerd_font_name("MesloLGS NF"));
        assert!(is_nerd_font_name("CascadiaMono NF"));
        assert!(is_nerd_font_name("CaskaydiaCove NFM"));
        assert!(is_nerd_font_name("FiraCode NFP"));
        assert!(is_nerd_font_name("DejaVu Sans Mono for Powerline"));
        assert!(!is_nerd_font_name("Consolas"));
        assert!(!is_nerd_font_name("Segoe UI"));

        assert!(is_common_mono_font_name("Consolas"));
        assert!(is_common_mono_font_name("JetBrains Mono"));
        assert!(is_common_mono_font_name("SF Mono"));
        assert!(is_common_mono_font_name("Menlo"));
        assert!(is_common_mono_font_name("Sarasa Mono SC"));
        assert!(!is_common_mono_font_name("Arial"));
        assert!(!is_common_mono_font_name("Microsoft YaHei"));
    }

    #[test]
    fn terminal_picker_prioritizes_nerd_fonts_and_preserves_missing_override() {
        let installed: Vec<SharedString> = [
            "Arial",
            "Consolas",
            "JetBrainsMono Nerd Font",
            "MesloLGS NF",
            "Segoe UI",
        ]
        .into_iter()
        .map(SharedString::new_static)
        .collect();

        let items = build_font_select_items(
            &installed,
            FontPickerKind::Terminal,
            Some("Missing Custom NF"),
            false,
        );

        // Index 0 = Follow Global Monospace
        assert_eq!(items[0].value, None);
        // Index 1 = Missing configured font preserved visibly
        assert_eq!(items[1].value.as_deref(), Some("Missing Custom NF"));
        assert_eq!(items[1].badge, FontBadge::Missing);
        // Next = Nerd Fonts before standard monospace & proportional fonts
        assert_eq!(items[2].value.as_deref(), Some("JetBrainsMono Nerd Font"));
        assert_eq!(items[2].badge, FontBadge::NerdFont);
        assert_eq!(items[3].value.as_deref(), Some("MesloLGS NF"));
        assert_eq!(items[3].badge, FontBadge::NerdFont);
        assert_eq!(items[4].value.as_deref(), Some("Consolas"));
        assert_eq!(items[4].badge, FontBadge::Monospace);
        assert_eq!(items[5].value.as_deref(), Some("Arial"));
        assert_eq!(items[5].badge, FontBadge::None);
    }

    #[test]
    fn global_mono_picker_prioritizes_monospace_before_proportional() {
        let installed: Vec<SharedString> = ["Arial", "Consolas", "MesloLGS NF", "Segoe UI"]
            .into_iter()
            .map(SharedString::new_static)
            .collect();

        let items = build_font_select_items(&installed, FontPickerKind::GlobalMono, None, true);
        assert_eq!(items[0].value, None);
        assert_eq!(items[1].value.as_deref(), Some("Consolas"));
        assert_eq!(items[2].value.as_deref(), Some("MesloLGS NF"));
        assert_eq!(items[3].value.as_deref(), Some("Arial"));
    }
}
