use std::collections::HashSet;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, bail};
use gpui_kit::SharedString;
use regex::{Regex, RegexBuilder};

const MAX_SPANS_PER_LINE: usize = 32;

/// Semantic or custom hex color tone for a syntax highlight rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HighlightTone {
    Error,
    Warn,
    Info,
    Debug,
    Success,
    Accent,
    Custom(u32),
}

impl HighlightTone {
    /// Priority used when multiple `row_tint` rules match the same line (higher wins).
    fn row_priority(self) -> u8 {
        match self {
            Self::Error => 60,
            Self::Warn => 50,
            Self::Custom(_) => 40,
            Self::Accent => 35,
            Self::Success => 30,
            Self::Info => 20,
            Self::Debug => 10,
        }
    }
}

/// A single highlighted byte span produced by evaluating a [`HighlightProfile`] on a log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HighlightSpan {
    pub range: Range<usize>,
    pub tone: HighlightTone,
    pub bold: bool,
}

/// Result of evaluating a [`HighlightProfile`] against a single visible log row.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LineHighlight {
    /// Optional subtle background tint & left accent bar tone (set by rules with `row_tint = true`).
    pub row_tint: Option<HighlightTone>,
    /// Optional row-wide base text color tone (for `Error` / `Warn` / `Debug` lines).
    pub row_text: Option<HighlightTone>,
    /// Sorted, non-overlapping inline highlight spans within the line text.
    pub spans: Vec<HighlightSpan>,
}

/// A single compiled highlight rule inside a [`HighlightProfile`].
#[derive(Debug, Clone)]
pub struct HighlightRule {
    pub tone: HighlightTone,
    pub bold: bool,
    pub row_tint: bool,
    pub case_sensitive: bool,
    pub suppress_benign: bool,
    /// Word-boundary keyword/phrase patterns sorted longest-first.
    pub keywords: Vec<String>,
    /// Optional pre-compiled regular expression pattern.
    pub regex: Option<Regex>,
}

impl HighlightRule {
    fn from_keywords(
        tone: HighlightTone,
        bold: bool,
        row_tint: bool,
        suppress_benign: bool,
        keywords: &[&str],
    ) -> Self {
        let mut owned: Vec<String> = keywords
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        owned.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        owned.dedup();
        Self {
            tone,
            bold,
            row_tint,
            case_sensitive: false,
            suppress_benign,
            keywords: owned,
            regex: None,
        }
    }

    fn find_spans(&self, text: &str) -> Vec<Range<usize>> {
        let mut spans = Vec::new();
        if !self.keywords.is_empty() {
            spans.extend(find_keyword_spans(
                text,
                &self.keywords,
                self.case_sensitive,
                self.suppress_benign,
            ));
        }
        if let Some(re) = &self.regex {
            for m in re.find_iter(text) {
                if m.start() < m.end()
                    && text.is_char_boundary(m.start())
                    && text.is_char_boundary(m.end())
                {
                    spans.push(m.start()..m.end());
                    if spans.len() >= MAX_SPANS_PER_LINE {
                        break;
                    }
                }
            }
        }
        spans
    }
}

/// A named collection of syntax highlight rules (either built-in or loaded from a `.toml` file).
#[derive(Debug, Clone)]
pub struct HighlightProfile {
    pub id: SharedString,
    pub name: SharedString,
    pub is_builtin: bool,
    pub rules: Vec<HighlightRule>,
}

impl HighlightProfile {
    pub const DEFAULT_ID: &'static str = "default";
    pub const OFF_ID: &'static str = "off";

    /// General-purpose built-in highlight profile suitable for common serial consoles
    /// (embedded MCUs, Linux consoles, RTOS, network gear, AT modems, etc.).
    pub fn builtin_default() -> Self {
        Self {
            id: SharedString::new_static(Self::DEFAULT_ID),
            name: SharedString::new_static("Default"),
            is_builtin: true,
            rules: vec![
                HighlightRule::from_keywords(
                    HighlightTone::Error,
                    true,
                    true,
                    true,
                    &[
                        "out of memory",
                        "access denied",
                        "timed out",
                        "time out",
                        "segfault",
                        "exception",
                        "corrupted",
                        "overflow",
                        "underflow",
                        "critical",
                        "timeout",
                        "aborted",
                        "corrupt",
                        "failure",
                        "invalid",
                        "assert",
                        "failed",
                        "errors",
                        "fatal",
                        "panic",
                        "abort",
                        "error",
                        "crash",
                        "crit",
                        "fail",
                        "err",
                    ],
                ),
                HighlightRule::from_keywords(
                    HighlightTone::Warn,
                    true,
                    true,
                    false,
                    &[
                        "not supported",
                        "not found",
                        "not ready",
                        "unsupported",
                        "deprecated",
                        "warnings",
                        "mismatch",
                        "retrying",
                        "fallback",
                        "dropping",
                        "exceeded",
                        "dropped",
                        "warning",
                        "cannot",
                        "can't",
                        "retry",
                        "warn",
                        "wrn",
                    ],
                ),
                HighlightRule::from_keywords(
                    HighlightTone::Debug,
                    false,
                    false,
                    false,
                    &["debug", "dbg", "trace"],
                ),
            ],
        }
    }

    /// Empty profile that disables all syntax highlighting.
    pub fn off() -> Self {
        Self {
            id: SharedString::new_static(Self::OFF_ID),
            name: SharedString::new_static("Off"),
            is_builtin: true,
            rules: Vec::new(),
        }
    }

    /// Evaluate all rules in this profile against a single visible log line.
    ///
    /// Rules earlier in `self.rules` take precedence when spans overlap.
    pub fn evaluate(&self, text: &str) -> LineHighlight {
        if self.rules.is_empty() || text.is_empty() {
            return LineHighlight::default();
        }

        let mut row_tint: Option<HighlightTone> = None;
        let mut row_text: Option<HighlightTone> = None;
        let mut spans: Vec<HighlightSpan> = Vec::new();

        for rule in &self.rules {
            let matches = rule.find_spans(text);
            if matches.is_empty() {
                continue;
            }

            if rule.row_tint
                && row_tint.is_none_or(|cur| rule.tone.row_priority() > cur.row_priority())
            {
                row_tint = Some(rule.tone);
            }
            if matches!(
                rule.tone,
                HighlightTone::Error | HighlightTone::Warn | HighlightTone::Debug
            ) && row_text.is_none_or(|cur| rule.tone.row_priority() > cur.row_priority())
            {
                row_text = Some(rule.tone);
            }

            // Debug-only row dim without inline badge boxes keeps logs calm unless bold is set.
            let emit_inline = rule.bold || !matches!(rule.tone, HighlightTone::Debug);
            if emit_inline {
                for range in matches {
                    if spans.len() >= MAX_SPANS_PER_LINE {
                        break;
                    }
                    if !spans
                        .iter()
                        .any(|existing| ranges_overlap(&existing.range, &range))
                    {
                        spans.push(HighlightSpan {
                            range,
                            tone: rule.tone,
                            bold: rule.bold,
                        });
                    }
                }
            }
        }

        spans.sort_by_key(|s| s.range.start);
        LineHighlight {
            row_tint,
            row_text,
            spans,
        }
    }
}

#[inline]
fn ranges_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

/// Resolve the primary directory where user highlight `.toml` profiles live.
pub fn primary_highlights_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok();
        let cwd = std::env::current_dir().ok();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        resolve_primary_highlights_dir(exe.as_deref(), cwd.as_deref(), home.as_deref())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let exe = std::env::current_exe().ok();
        let cwd = std::env::current_dir().ok();
        let xdg_config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        resolve_linux_primary_highlights_dir(
            exe.as_deref(),
            cwd.as_deref(),
            xdg_config.as_deref(),
            home.as_deref(),
        )
    }
    #[cfg(windows)]
    {
        let exe = std::env::current_exe().ok();
        let has_uninstaller = exe
            .as_deref()
            .and_then(Path::parent)
            .is_some_and(|dir| dir.join("unins000.exe").is_file());
        let app_data = std::env::var_os("APPDATA").map(PathBuf::from);
        resolve_windows_primary_highlights_dir(exe.as_deref(), has_uninstaller, app_data.as_deref())
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from("highlights")
    }
}

#[cfg(any(windows, test))]
fn resolve_windows_primary_highlights_dir(
    exe: Option<&Path>,
    has_uninstaller: bool,
    app_data: Option<&Path>,
) -> PathBuf {
    if exe.is_some_and(|p| crate::core::session::is_windows_installed_exe(p, has_uninstaller))
        && let Some(roaming) = app_data.filter(|p| !p.as_os_str().is_empty())
    {
        return roaming.join("Baud").join("highlights");
    }
    PathBuf::from("highlights")
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn resolve_linux_primary_highlights_dir(
    exe: Option<&Path>,
    cwd: Option<&Path>,
    xdg_config: Option<&Path>,
    home: Option<&Path>,
) -> PathBuf {
    let installed_in_usr = exe.is_some_and(|p| p.starts_with("/usr/"));
    let cwd_is_root = cwd.is_some_and(|p| p == Path::new("/"));
    if installed_in_usr || cwd_is_root {
        if let Some(cfg) = xdg_config.filter(|p| !p.as_os_str().is_empty()) {
            return cfg.join("baud").join("highlights");
        }
        if let Some(home) = home {
            return home.join(".config").join("baud").join("highlights");
        }
    }
    PathBuf::from("highlights")
}

#[cfg(any(target_os = "macos", test))]
fn resolve_primary_highlights_dir(
    exe: Option<&Path>,
    cwd: Option<&Path>,
    home: Option<&Path>,
) -> PathBuf {
    let launched_from_bundle = exe.is_some_and(|p| {
        p.components()
            .any(|c| c.as_os_str().to_string_lossy().ends_with(".app"))
    });
    let cwd_is_root = cwd.is_some_and(|p| p == Path::new("/"));
    if (launched_from_bundle || cwd_is_root)
        && let Some(home) = home
    {
        return home
            .join("Library")
            .join("Application Support")
            .join("Baud")
            .join("highlights");
    }
    PathBuf::from("highlights")
}

/// Optional OS-standard per-user config directory for highlight rules (scanned in addition to
/// the local `./highlights` directory so installed binaries also discover user profiles).
fn secondary_user_highlights_dir() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Baud").join("highlights"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join("Library")
                .join("Application Support")
                .join("Baud")
                .join("highlights")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
            && !xdg.is_empty()
        {
            return Some(PathBuf::from(xdg).join("baud").join("highlights"));
        }
        std::env::var_os("HOME").map(|h| {
            PathBuf::from(h)
                .join(".config")
                .join("baud")
                .join("highlights")
        })
    }
}

/// Directories searched for external `*.toml` highlight profiles (in priority order).
pub fn highlight_search_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![primary_highlights_dir()];
    if let Some(secondary) = secondary_user_highlights_dir()
        && !dirs.iter().any(|d| same_path_loosely(d, &secondary))
    {
        dirs.push(secondary);
    }
    dirs
}

fn same_path_loosely(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(ca), Ok(cb)) => ca == cb,
        _ => false,
    }
}

/// Result of loading built-in and external highlight profiles.
pub struct LoadedHighlightProfiles {
    pub profiles: Vec<Arc<HighlightProfile>>,
    pub warnings: Vec<String>,
}

/// Load built-in `Default` and `Off` profiles plus all valid `*.toml` files from the
/// highlight directories. A user `default.toml` overrides the built-in `Default` profile.
pub fn load_highlight_profiles() -> LoadedHighlightProfiles {
    load_highlight_profiles_from_dirs(&highlight_search_dirs())
}

fn load_highlight_profiles_from_dirs(dirs: &[PathBuf]) -> LoadedHighlightProfiles {
    let mut default_profile = HighlightProfile::builtin_default();
    let mut external: Vec<HighlightProfile> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut warnings: Vec<String> = Vec::new();

    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut toml_files: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|ext| ext.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
            })
            .collect();
        toml_files.sort();

        for path in toml_files {
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("custom")
                .to_ascii_lowercase();
            if stem == HighlightProfile::OFF_ID {
                continue;
            }
            if !seen_ids.insert(stem.clone()) {
                continue;
            }
            match fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()))
                .and_then(|src| parse_highlight_toml(&stem, &src))
            {
                Ok(profile) => {
                    if stem == HighlightProfile::DEFAULT_ID {
                        default_profile = profile;
                    } else {
                        external.push(profile);
                    }
                }
                Err(err) => {
                    warnings.push(format!(
                        "{}: {err}",
                        path.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("rule.toml")
                    ));
                }
            }
        }
    }

    external.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });

    let mut profiles = Vec::with_capacity(external.len() + 2);
    profiles.push(Arc::new(default_profile));
    profiles.push(Arc::new(HighlightProfile::off()));
    for p in external {
        profiles.push(Arc::new(p));
    }

    LoadedHighlightProfiles { profiles, warnings }
}

/// Ensure the primary highlights folder exists and drop a documented example template if empty.
pub fn ensure_highlights_dir_with_example() -> Result<PathBuf> {
    let dir = primary_highlights_dir();
    fs::create_dir_all(&dir)?;

    let has_any_file = fs::read_dir(&dir)
        .map(|mut it| it.next().is_some())
        .unwrap_or(false);
    if !has_any_file {
        let example_path = dir.join("custom.toml.example");
        fs::write(&example_path, CUSTOM_RULE_TEMPLATE)?;
    }
    Ok(dir)
}

const CUSTOM_RULE_TEMPLATE: &str = r##"# Baud Custom Syntax Highlight Profile Example
# Rename this file to `<name>.toml` (e.g. `my_device.toml`) and click "Reload Rules" in Baud.
#
# Supported `level` values (automatically adapt to Dark & Light themes):
#   error | warn | info | debug | success | accent
# Or specify a custom hex color with `color = "#38BDF8"`.

name = "Custom Example"

[[rule]]
level = "error"
bold = true
row_tint = true
suppress_benign = true
keywords = [
    "fatal",
    "panic",
    "error",
    "failed",
    "timeout",
]

[[rule]]
level = "warn"
bold = true
row_tint = true
keywords = [
    "warning",
    "warn",
    "retry",
    "mismatch",
]

[[rule]]
level = "success"
bold = true
keywords = [
    "pass",
    "passed",
    "ready",
    "boot complete",
]

# Optional regex rule with custom hex color (e.g. highlight 32-bit hex addresses):
# [[rule]]
# color = "#38BDF8"
# bold = false
# regex = '\b0x[0-9A-Fa-f]{8}\b'
"##;

#[derive(Default)]
struct PendingRule {
    level: Option<String>,
    color: Option<String>,
    bold: bool,
    row_tint: bool,
    case_sensitive: bool,
    suppress_benign: bool,
    keywords: Vec<String>,
    regex: Option<String>,
}

impl PendingRule {
    fn build(self) -> Result<HighlightRule> {
        let tone = if let Some(hex) = self.color.as_deref() {
            HighlightTone::Custom(parse_hex_color(hex)?)
        } else {
            match self
                .level
                .as_deref()
                .unwrap_or("accent")
                .to_ascii_lowercase()
                .as_str()
            {
                "error" | "err" | "danger" => HighlightTone::Error,
                "warn" | "warning" => HighlightTone::Warn,
                "info" => HighlightTone::Info,
                "debug" | "dbg" => HighlightTone::Debug,
                "success" | "ok" => HighlightTone::Success,
                "accent" | "primary" => HighlightTone::Accent,
                other => bail!("unknown highlight level `{other}`"),
            }
        };

        let mut keywords: Vec<String> = self
            .keywords
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        keywords.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        keywords.dedup();

        let regex = match self.regex {
            Some(pat) if !pat.is_empty() => Some(
                RegexBuilder::new(&pat)
                    .case_insensitive(!self.case_sensitive)
                    .build()
                    .with_context(|| format!("invalid regex `{pat}`"))?,
            ),
            _ => None,
        };

        Ok(HighlightRule {
            tone,
            bold: self.bold,
            row_tint: self.row_tint,
            case_sensitive: self.case_sensitive,
            suppress_benign: self.suppress_benign,
            keywords,
            regex,
        })
    }
}

/// Parse a lightweight TOML highlight rule profile (`name = ...` + `[[rule]]` tables).
pub fn parse_highlight_toml(id: &str, source: &str) -> Result<HighlightProfile> {
    let mut name: Option<String> = None;
    let mut rules: Vec<HighlightRule> = Vec::new();
    let mut current: Option<PendingRule> = None;

    // Strip leading UTF-8 BOM (written by Windows Notepad / PowerShell 5.1) so line 1 keys parse cleanly.
    let source = source.strip_prefix('\u{FEFF}').unwrap_or(source);
    let lines: Vec<&str> = source.lines().collect();
    let mut line_idx = 0usize;

    while line_idx < lines.len() {
        let stripped = strip_toml_comment(lines[line_idx]).trim();
        line_idx += 1;
        if stripped.is_empty() {
            continue;
        }

        if stripped == "[[rule]]" || stripped == "[[rules]]" {
            if let Some(prev) = current.take() {
                rules.push(prev.build()?);
            }
            current = Some(PendingRule::default());
            continue;
        }

        if stripped.starts_with('[') && stripped.ends_with(']') {
            // Ignore unknown table headers after closing any pending rule.
            if let Some(prev) = current.take() {
                rules.push(prev.build()?);
            }
            continue;
        }

        let Some((raw_key, raw_val)) = stripped.split_once('=') else {
            bail!("line {line_idx}: expected `key = value`");
        };
        let key = raw_key.trim();
        let mut val = raw_val.trim().to_owned();

        // Support multi-line arrays (`keywords = [\n ...\n]`).
        if val.starts_with('[') && !array_is_closed(&val) {
            while line_idx < lines.len() {
                let next = strip_toml_comment(lines[line_idx]).trim();
                line_idx += 1;
                if !next.is_empty() {
                    val.push(' ');
                    val.push_str(next);
                }
                if array_is_closed(&val) {
                    break;
                }
            }
            if !array_is_closed(&val) {
                bail!("unterminated array for key `{key}`");
            }
        }

        match current.as_mut() {
            None => match key {
                "name" => name = Some(parse_toml_string(&val)?),
                "description" => {}
                _ => {}
            },
            Some(rule) => match key {
                "level" => rule.level = Some(parse_toml_string(&val)?),
                "color" => rule.color = Some(parse_toml_string(&val)?),
                "bold" => rule.bold = parse_toml_bool(&val)?,
                "row_tint" => rule.row_tint = parse_toml_bool(&val)?,
                "case_sensitive" => rule.case_sensitive = parse_toml_bool(&val)?,
                "suppress_benign" => rule.suppress_benign = parse_toml_bool(&val)?,
                "keywords" => rule.keywords = parse_toml_string_array(&val)?,
                "regex" => rule.regex = Some(parse_toml_string(&val)?),
                _ => {}
            },
        }
    }

    if let Some(last) = current.take() {
        rules.push(last.build()?);
    }

    let display_name = name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| id.to_owned());

    Ok(HighlightProfile {
        id: SharedString::from(id.to_owned()),
        name: SharedString::from(display_name),
        is_builtin: false,
        rules,
    })
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn array_is_closed(s: &str) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut depth = 0i32;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            match ch {
                '\\' => escaped = true,
                '"' => in_double = false,
                _ => {}
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' => depth += 1,
                ']' => depth -= 1,
                _ => {}
            }
        }
    }
    depth <= 0 && !in_double && !in_single
}

fn parse_toml_bool(val: &str) -> Result<bool> {
    match val.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => bail!("invalid boolean `{other}`"),
    }
}

fn parse_toml_string(val: &str) -> Result<String> {
    let s = val.trim();
    if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        return Ok(s[1..s.len() - 1].to_owned());
    }
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        let mut out = String::with_capacity(s.len() - 2);
        let mut chars = s[1..s.len() - 1].chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => bail!("trailing backslash in string"),
                }
            } else {
                out.push(c);
            }
        }
        return Ok(out);
    }
    bail!("expected quoted string, got `{s}`")
}

fn parse_toml_string_array(val: &str) -> Result<Vec<String>> {
    let s = val.trim();
    if !(s.starts_with('[') && s.ends_with(']')) {
        bail!("expected array `[...]`, got `{s}`");
    }
    let inner = &s[1..s.len() - 1];
    let mut items = Vec::new();
    let mut start = None;
    let mut quote_char = '\0';
    let mut escaped = false;

    for (idx, ch) in inner.char_indices() {
        if let Some(s_idx) = start {
            if escaped {
                escaped = false;
                continue;
            }
            if quote_char == '"' && ch == '\\' {
                escaped = true;
                continue;
            }
            if ch == quote_char {
                let raw = &inner[s_idx..=idx];
                items.push(parse_toml_string(raw)?);
                start = None;
            }
        } else if ch == '"' || ch == '\'' {
            start = Some(idx);
            quote_char = ch;
        }
    }
    if start.is_some() {
        bail!("unterminated string inside array");
    }
    Ok(items)
}

fn parse_hex_color(s: &str) -> Result<u32> {
    let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
    if hex.len() != 6 {
        bail!("color must be 6-digit hex like `#FF5555`, got `{s}`");
    }
    u32::from_str_radix(hex, 16).with_context(|| format!("invalid hex color `{s}`"))
}

fn find_keyword_spans(
    text: &str,
    patterns: &[String],
    case_sensitive: bool,
    suppress_benign: bool,
) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut pos = 0usize;

    while pos < len {
        if pos > 0 && is_word_byte(bytes[pos - 1]) {
            pos += 1;
            continue;
        }

        let mut matched: Option<(&str, usize)> = None;
        for pat in patterns {
            let pbytes = pat.as_bytes();
            let plen = pbytes.len();
            if plen == 0 || pos + plen > len {
                continue;
            }
            let end = pos + plen;
            if end < len && is_word_byte(bytes[end]) {
                continue;
            }
            let eq = if case_sensitive {
                &bytes[pos..end] == pbytes
            } else {
                bytes[pos..end].eq_ignore_ascii_case(pbytes)
            };
            if eq {
                matched = Some((pat.as_str(), end));
                break;
            }
        }

        if let Some((pat, end)) = matched {
            let suppressed = suppress_benign
                && is_suppressible_error_token(pat)
                && is_benign_error_occurrence(text, pos, end);
            if !suppressed && text.is_char_boundary(pos) && text.is_char_boundary(end) {
                spans.push(pos..end);
                if spans.len() >= MAX_SPANS_PER_LINE {
                    break;
                }
            }
            pos = end;
        } else {
            pos += 1;
        }
    }

    spans
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn is_suppressible_error_token(pat: &str) -> bool {
    matches!(
        pat.to_ascii_lowercase().as_str(),
        "error" | "errors" | "err" | "fail" | "failed"
    )
}

/// Filter out healthy zero-count / success-status occurrences such as:
/// `"No errors"`, `"0 errors"`, `"0 failed"`, `"Error Count : 0"`, `"Error = 0x0"`,
/// or `"Error Status = Success"`.
fn is_benign_error_occurrence(text: &str, start: usize, end: usize) -> bool {
    let before = text[..start].trim_end_matches([' ', '\t']);
    if let Some(prev_word) = trailing_word(before)
        && (prev_word.eq_ignore_ascii_case("no")
            || prev_word.eq_ignore_ascii_case("without")
            || prev_word == "0")
    {
        return true;
    }

    let after = text[end..].trim_start_matches([' ', '\t']);
    if let Some(rhs) = strip_leading_kv_value(after)
        && is_zero_or_ok_value(rhs)
    {
        return true;
    }

    if let Some((word, rest)) = split_leading_word(after)
        && (word.eq_ignore_ascii_case("count")
            || word.eq_ignore_ascii_case("cnt")
            || word.eq_ignore_ascii_case("status")
            || word.eq_ignore_ascii_case("code")
            || word.eq_ignore_ascii_case("flag")
            || word.eq_ignore_ascii_case("flags")
            || word.eq_ignore_ascii_case("mask"))
        && let Some(rhs) = strip_leading_kv_value(rest.trim_start_matches([' ', '\t']))
        && is_zero_or_ok_value(rhs)
    {
        return true;
    }

    false
}

fn trailing_word(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let mut start = bytes.len();
    while start > 0 && is_word_byte(bytes[start - 1]) {
        start -= 1;
    }
    (start < bytes.len()).then_some(&s[start..])
}

fn split_leading_word(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut end = 0usize;
    while end < bytes.len() && is_word_byte(bytes[end]) {
        end += 1;
    }
    (end > 0).then_some((&s[..end], &s[end..]))
}

fn strip_leading_kv_value(s: &str) -> Option<&str> {
    let rest = s.strip_prefix(':').or_else(|| s.strip_prefix('='))?;
    Some(rest.trim_start_matches([' ', '\t']))
}

fn is_zero_or_ok_value(s: &str) -> bool {
    let Some((token, _)) = split_leading_word(s) else {
        return false;
    };
    if token.eq_ignore_ascii_case("none")
        || token.eq_ignore_ascii_case("ok")
        || token.eq_ignore_ascii_case("pass")
        || token.eq_ignore_ascii_case("success")
        || token.eq_ignore_ascii_case("efi_success")
        || token.eq_ignore_ascii_case("false")
    {
        return true;
    }
    if let Some(hex) = token
        .strip_prefix("0x")
        .or_else(|| token.strip_prefix("0X"))
    {
        return !hex.is_empty() && hex.bytes().all(|b| b == b'0');
    }
    !token.is_empty() && token.bytes().all(|b| b == b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_default_highlights_general_errors_warnings_and_suppresses_benign() {
        let profile = HighlightProfile::builtin_default();

        let err = profile.evaluate("kernel panic: fatal error during init");
        assert_eq!(err.row_tint, Some(HighlightTone::Error));
        assert_eq!(err.row_text, Some(HighlightTone::Error));
        assert!(err.spans.len() >= 3);

        let warn = profile.evaluate("WARN: sensor unsupported, retrying...");
        assert_eq!(warn.row_tint, Some(HighlightTone::Warn));
        assert!(!warn.spans.is_empty());

        let dbg = profile.evaluate("[DEBUG] polling bus 0");
        assert_eq!(dbg.row_tint, None);
        assert_eq!(dbg.row_text, Some(HighlightTone::Debug));
        assert!(dbg.spans.is_empty());

        for healthy in [
            "Self test finished: 0 errors, 0 failed",
            "No error reported",
            "Error Count : 0",
            "Error Status = Success",
            "Error = 0x00000000",
        ] {
            let hl = profile.evaluate(healthy);
            assert_eq!(hl.row_tint, None, "must ignore benign line: {healthy}");
            assert!(hl.spans.is_empty(), "must not span benign line: {healthy}");
        }
    }

    #[test]
    fn parses_custom_toml_with_keywords_regex_and_hex_color() {
        let src = r##"
            # Custom protocol highlight rules
            name = "My MCU"

            [[rule]]
            level = "error"
            bold = true
            row_tint = true
            suppress_benign = true
            keywords = [
                "hardfault", # inline comment
                "crc error",
            ]

            [[rule]]
            color = "#38BDF8"
            bold = false
            regex = '\b0x[0-9A-Fa-f]{8}\b'
        "##;

        let profile = parse_highlight_toml("my_mcu", src).expect("parse custom toml");
        assert_eq!(profile.name.as_ref(), "My MCU");
        assert_eq!(profile.rules.len(), 2);

        let hl = profile.evaluate("HardFault @ 0xDEADBEEF (CRC Error)");
        assert_eq!(hl.row_tint, Some(HighlightTone::Error));
        assert_eq!(hl.spans.len(), 3);
        assert_eq!(hl.spans[0].tone, HighlightTone::Error);
        assert_eq!(hl.spans[1].tone, HighlightTone::Custom(0x38BDF8));
        assert_eq!(hl.spans[2].tone, HighlightTone::Error);
    }

    #[test]
    fn custom_toml_multi_rule_profile_classifies_errors_warnings_and_regex() {
        let toml_src = r##"
            name = "Firmware Example"

            [[rule]]
            level = "error"
            bold = true
            row_tint = true
            suppress_benign = true
            keywords = [
                "out of resources",
                "general protection",
                "assert_efi_error",
                "invalid parameter",
                "cpudeadloop",
                "failed",
            ]

            [[rule]]
            level = "warn"
            bold = true
            row_tint = true
            keywords = [
                "unsupported",
                "mismatch",
                "retrying",
                "cannot",
            ]

            [[rule]]
            level = "debug"
            regex = '\[POST\]'
        "##;
        let profile = parse_highlight_toml("firmware", toml_src).expect("parse custom profile");
        assert_eq!(profile.name.as_ref(), "Firmware Example");

        for line in [
            "FlashDeviceSmm: Static table Init failed (Not Found)",
            "SFDP: Invalid parameter - SpiProtocol=0",
            "ASSERT_EFI_ERROR (Status = Out of Resources)",
            "General Protection Exception",
            "CpuDeadLoop() reached",
        ] {
            let hl = profile.evaluate(line);
            assert_eq!(
                hl.row_tint,
                Some(HighlightTone::Error),
                "expected Error for: {line}"
            );
            assert!(!hl.spans.is_empty());
        }

        for line in [
            "[HECI2] Function is disabled, cannot save BAR addresses",
            "BIOS verify: mismatch at 0x00100000, retrying program once",
            "XhcInitializeEndpointContext: Unsupported ISO EP found",
        ] {
            let hl = profile.evaluate(line);
            assert_eq!(
                hl.row_tint,
                Some(HighlightTone::Warn),
                "expected Warn for: {line}"
            );
            assert!(!hl.spans.is_empty());
        }

        let post_line = profile.evaluate("[POST] stage 0x42");
        assert_eq!(post_line.row_text, Some(HighlightTone::Debug));
        assert_eq!(post_line.row_tint, None);

        let healthy = profile.evaluate("MeDeviceInit [HECI2] H: 00000000, L: FE600000");
        assert_eq!(healthy.row_tint, None);
    }

    #[test]
    fn loads_external_profiles_and_allows_overriding_default() {
        let tmp = std::env::temp_dir().join(format!(
            "baud_hl_test_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("modem.toml"),
            "name = \"AT Modem\"\n[[rule]]\nlevel = \"success\"\nkeywords = [\"OK\"]\n",
        )
        .unwrap();
        fs::write(tmp.join("broken.toml"), "[[rule]]\nregex = \"[unclosed\"\n").unwrap();

        let loaded = load_highlight_profiles_from_dirs(std::slice::from_ref(&tmp));
        assert_eq!(loaded.warnings.len(), 1);
        let ids: Vec<&str> = loaded.profiles.iter().map(|p| p.id.as_ref()).collect();
        assert_eq!(ids, vec!["default", "off", "modem"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resolves_macos_bundle_and_cli_highlights_dirs() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            resolve_primary_highlights_dir(
                Some(Path::new("/Applications/Baud.app/Contents/MacOS/baud")),
                Some(Path::new("/")),
                Some(home),
            ),
            PathBuf::from("/Users/tester/Library/Application Support/Baud/highlights")
        );
        assert_eq!(
            resolve_primary_highlights_dir(
                Some(Path::new("/Users/tester/Baud/target/debug/baud")),
                Some(Path::new("/Users/tester/Baud")),
                Some(home),
            ),
            PathBuf::from("highlights")
        );

        let linux_home = Path::new("/home/pi");
        assert_eq!(
            resolve_linux_primary_highlights_dir(
                Some(Path::new("/usr/bin/baud")),
                Some(Path::new("/home/pi")),
                Some(Path::new("/home/pi/.xdg-cfg")),
                Some(linux_home),
            ),
            PathBuf::from("/home/pi/.xdg-cfg/baud/highlights")
        );
        assert_eq!(
            resolve_linux_primary_highlights_dir(
                Some(Path::new("/usr/bin/baud")),
                Some(Path::new("/")),
                None,
                Some(linux_home),
            ),
            PathBuf::from("/home/pi/.config/baud/highlights")
        );
        assert_eq!(
            resolve_linux_primary_highlights_dir(
                Some(Path::new("/home/pi/Baud/target/release/baud")),
                Some(Path::new("/home/pi/Baud")),
                None,
                Some(linux_home),
            ),
            PathBuf::from("highlights")
        );

        let app_data = Path::new(r"C:\Users\tester\AppData\Roaming");
        assert_eq!(
            resolve_windows_primary_highlights_dir(
                Some(Path::new(r"C:\Users\tester\AppData\Local\Programs\Baud\baud.exe")),
                true,
                Some(app_data),
            ),
            app_data.join("Baud").join("highlights")
        );
        assert_eq!(
            resolve_windows_primary_highlights_dir(
                Some(Path::new(r"D:\Portable\Baud\baud.exe")),
                false,
                Some(app_data),
            ),
            PathBuf::from("highlights")
        );
    }

    #[test]
    fn parses_highlight_toml_with_leading_utf8_bom() {
        let bom_toml = "\u{FEFF}name = \"Windows BOM Profile\"\n[[rule]]\nlevel = \"error\"\nkeywords = [\"FATAL\"]\n";
        let profile = parse_highlight_toml("bom_test", bom_toml).expect("BOM TOML must parse");
        assert_eq!(profile.name.as_ref(), "Windows BOM Profile");
        assert_eq!(profile.evaluate("FATAL fault").row_text, Some(HighlightTone::Error));
    }
}
