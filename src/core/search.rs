use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::SharedString;
use memchr::{memchr, memchr2, memmem};
use regex::bytes::{Regex, RegexBuilder};

use crate::core::log_store::{
    HEX_BYTES_PER_ROW, LogSearchSnapshot, LogSegment, RxSpan, SegmentFileCache,
    sanitize_log_display_text,
};
use crate::core::terminal::SharedTerminal;

/// Maximum bytes inspected per single line during search (guards against binary blobs).
const MAX_SEARCH_LINE_BYTES: usize = 16 * 1024;

/// Streaming chunk size for off-thread HEX byte search across coalesced `RxSpan`s.
const HEX_SCAN_CHUNK_BYTES: usize = 256 * 1024;

/// Hard upper bound on stored HEX match byte offsets (`200_000 * 8B ≈ 1.6 MiB` worst case)
/// so searching `00` in a 100 MB+ zero-filled binary dump keeps RAM strictly flat.
pub const MAX_HEX_MATCHES: usize = 200_000;

/// Check cancellation flag every N lines so typing fast cancels stale scans immediately.
const CANCEL_CHECK_INTERVAL: usize = 2_048;

/// User search configuration for a session.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SearchQuery {
    pub pattern: String,
    pub use_regex: bool,
    pub case_sensitive: bool,
}

impl SearchQuery {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pattern.is_empty()
    }
}

/// Compiled SIMD/DFA matcher reusable across background scans and visible-row highlighting.
#[derive(Clone)]
pub enum CompiledMatcher {
    LiteralSensitive(Box<memmem::Finder<'static>>),
    Regex(Regex),
}

impl CompiledMatcher {
    /// Compile a [`SearchQuery`] into either a `memchr::memmem::Finder` (case-sensitive literal)
    /// or a SIMD-accelerated `regex::bytes::Regex` (regex mode or case-insensitive literal).
    pub fn compile(query: &SearchQuery) -> Result<Self, String> {
        if query.pattern.is_empty() {
            return Err(String::from("empty query"));
        }

        if !query.use_regex && query.case_sensitive {
            let finder = memmem::Finder::new(query.pattern.as_bytes()).into_owned();
            return Ok(Self::LiteralSensitive(Box::new(finder)));
        }

        let pattern = if query.use_regex {
            query.pattern.clone()
        } else {
            regex::escape(&query.pattern)
        };

        RegexBuilder::new(&pattern)
            .case_insensitive(!query.case_sensitive)
            .unicode(false)
            .build()
            .map(Self::Regex)
            .map_err(|err| err.to_string())
    }

    /// Fast boolean match check against raw line bytes.
    #[inline]
    pub fn is_match(&self, haystack: &[u8]) -> bool {
        match self {
            Self::LiteralSensitive(finder) => finder.find(haystack).is_some(),
            Self::Regex(re) => re.is_match(haystack),
        }
    }

    /// Return non-overlapping valid UTF-8 byte ranges for inline highlighting of a visible row.
    ///
    /// Called strictly for the ~35 visible viewport rows — never across full logs.
    pub fn find_highlight_ranges(&self, text: &str) -> Vec<Range<usize>> {
        let bytes = text.as_bytes();
        let mut ranges = Vec::new();

        match self {
            Self::LiteralSensitive(finder) => {
                let needle_len = finder.needle().len();
                if needle_len == 0 {
                    return ranges;
                }
                let mut pos = 0;
                while pos < bytes.len() {
                    let Some(rel) = finder.find(&bytes[pos..]) else {
                        break;
                    };
                    let start = pos + rel;
                    let end = start + needle_len;
                    if text.is_char_boundary(start) && text.is_char_boundary(end) {
                        ranges.push(start..end);
                    }
                    pos = end;
                    if ranges.len() >= 32 {
                        break;
                    }
                }
            }
            Self::Regex(re) => {
                for m in re.find_iter(bytes) {
                    let start = m.start();
                    let end = m.end();
                    if start < end && text.is_char_boundary(start) && text.is_char_boundary(end) {
                        ranges.push(start..end);
                        if ranges.len() >= 32 {
                            break;
                        }
                    }
                }
            }
        }

        ranges
    }
}

/// Result produced by a background search scan.
#[derive(Debug, Clone)]
pub struct SearchScanResult {
    pub generation: u64,
    pub incremental: bool,
    /// First visible line index covered by this scan (`0` for full scans; `scanned_up_to - 1` for
    /// incremental tail scans so partial lines flushed across 25ms batches are re-evaluated).
    pub start_line: usize,
    pub matched_lines: Vec<usize>,
    pub scanned_up_to: usize,
    pub elapsed_ms: u64,
    pub cancelled: bool,
    pub error: Option<String>,
}

/// Run a keyword or regex search completely off the GPUI UI thread, returning ONLY matched
/// 0-based visible line indices (`Vec<usize>`).
///
/// When `start_line > 0`, performs an incremental tail scan over `start_line..snapshot.len()`.
pub fn execute_search_scan(
    snapshot: &LogSearchSnapshot,
    query: &SearchQuery,
    generation: u64,
    start_line: usize,
    cancel: &AtomicBool,
) -> SearchScanResult {
    let started = Instant::now();
    let incremental = start_line > 0;

    if query.is_empty() {
        return SearchScanResult {
            generation,
            incremental,
            start_line,
            matched_lines: Vec::new(),
            scanned_up_to: snapshot.len(),
            elapsed_ms: 0,
            cancelled: false,
            error: None,
        };
    }

    let matcher = match CompiledMatcher::compile(query) {
        Ok(m) => m,
        Err(err) => {
            return SearchScanResult {
                generation,
                incremental,
                start_line,
                matched_lines: Vec::new(),
                scanned_up_to: start_line,
                elapsed_ms: started.elapsed().as_millis() as u64,
                cancelled: false,
                error: Some(err),
            };
        }
    };

    let (matched_lines, scanned_up_to, cancelled) = match snapshot {
        LogSearchSnapshot::Empty => (Vec::new(), 0, false),
        LogSearchSnapshot::Disk { index } => scan_disk(index, start_line, &matcher, cancel),
    };

    SearchScanResult {
        generation,
        incremental,
        start_line,
        matched_lines,
        scanned_up_to,
        elapsed_ms: started.elapsed().as_millis() as u64,
        cancelled,
        error: None,
    }
}

/// Run a keyword or regex search over a [`SharedTerminal`] off the GPUI UI thread,
/// returning ONLY matched 0-based global terminal row indices (`Vec<usize>`).
pub fn execute_terminal_search_scan(
    terminal: &SharedTerminal,
    query: &SearchQuery,
    generation: u64,
    cancel: &AtomicBool,
) -> SearchScanResult {
    let started = Instant::now();

    if query.is_empty() {
        return SearchScanResult {
            generation,
            incremental: false,
            start_line: 0,
            matched_lines: Vec::new(),
            scanned_up_to: terminal.total_rows(),
            elapsed_ms: 0,
            cancelled: false,
            error: None,
        };
    }

    if cancel.load(Ordering::Relaxed) {
        return SearchScanResult {
            generation,
            incremental: false,
            start_line: 0,
            matched_lines: Vec::new(),
            scanned_up_to: 0,
            elapsed_ms: 0,
            cancelled: true,
            error: None,
        };
    }

    let matcher = match CompiledMatcher::compile(query) {
        Ok(m) => m,
        Err(err) => {
            return SearchScanResult {
                generation,
                incremental: false,
                start_line: 0,
                matched_lines: Vec::new(),
                scanned_up_to: 0,
                elapsed_ms: started.elapsed().as_millis() as u64,
                cancelled: false,
                error: Some(err),
            };
        }
    };

    let matched_lines = terminal.search_matching_rows(&matcher);
    let total = terminal.total_rows();

    SearchScanResult {
        generation,
        incremental: false,
        start_line: 0,
        matched_lines,
        scanned_up_to: total,
        elapsed_ms: started.elapsed().as_millis() as u64,
        cancelled: cancel.load(Ordering::Relaxed),
        error: None,
    }
}

fn scan_disk(
    index: &std::sync::RwLock<crate::core::log_store::LineIndex>,
    start_line: usize,
    matcher: &CompiledMatcher,
    cancel: &AtomicBool,
) -> (Vec<usize>, usize, bool) {
    const OFFSET_CHUNK_SIZE: usize = 4096;

    // Snapshot horizon metadata once; then copy line offsets in bounded 4,096-entry (32 KiB)
    // chunks so searching a 1M+ line capture never spikes RAM with a full `line_offsets.to_vec()`.
    let (flushed_bytes, view_start, raw_end, visible_total, segments): (
        u64,
        usize,
        usize,
        usize,
        Vec<LogSegment>,
    ) = {
        let guard = index.read().expect("line index lock poisoned");
        let total = guard
            .line_offsets
            .len()
            .saturating_sub(guard.view_start_line);
        if start_line >= total {
            return (Vec::new(), total, false);
        }
        (
            guard.flushed_bytes,
            guard.view_start_line,
            guard.line_offsets.len(),
            total,
            guard.segments.clone(),
        )
    };

    if segments.is_empty() {
        return (Vec::new(), visible_total, false);
    }

    let mut cache = SegmentFileCache::from_segments(&segments);
    let mut matches = Vec::new();
    let mut scratch = Vec::new();
    let mut offset_chunk: Vec<u64> = Vec::with_capacity(OFFSET_CHUNK_SIZE + 1);

    let mut cur_vis = start_line;
    while cur_vis < visible_total {
        if cancel.load(Ordering::Relaxed) {
            return (matches, cur_vis, true);
        }

        let chunk_raw_start = view_start + cur_vis;
        let chunk_count = (visible_total - cur_vis).min(OFFSET_CHUNK_SIZE);
        let chunk_raw_end = (chunk_raw_start + chunk_count).min(raw_end);
        let copy_end = (chunk_raw_end + 1).min(raw_end);

        offset_chunk.clear();
        {
            let guard = index.read().expect("line index lock poisoned");
            if guard.view_start_line != view_start {
                return (matches, cur_vis, true);
            }
            if chunk_raw_start >= guard.line_offsets.len() {
                break;
            }
            let safe_copy_end = copy_end.min(guard.line_offsets.len());
            offset_chunk.extend_from_slice(&guard.line_offsets[chunk_raw_start..safe_copy_end]);
        }

        let chunk_lines = chunk_raw_end.saturating_sub(chunk_raw_start).min(offset_chunk.len());
        for rel in 0..chunk_lines {
            if rel.is_multiple_of(CANCEL_CHECK_INTERVAL) && cancel.load(Ordering::Relaxed) {
                return (matches, cur_vis + rel, true);
            }

            let start_off = offset_chunk[rel];
            let end_off = if rel + 1 < offset_chunk.len() {
                offset_chunk[rel + 1]
            } else {
                flushed_bytes
            };
            let raw_len = end_off.saturating_sub(start_off);
            if raw_len == 0 {
                continue;
            }
            let read_len = raw_len.min(MAX_SEARCH_LINE_BYTES as u64) as usize;
            let line_bytes =
                cache.read_virtual_slice(start_off, read_len, flushed_bytes, &mut scratch);

            // Strip trailing line break and optional `[HH:MM:SS.mmm] ` prefix so users searching
            // line content don't get false positives from timestamp digits unless intended.
            let trimmed = line_bytes.strip_suffix(b"\n").unwrap_or(line_bytes);
            let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
            let body = strip_timestamp_prefix_bytes(trimmed);

            // Zero-allocation fast path for plain log lines; when ANSI escapes, backspace (`\x08`),
            // or inline `\r` overwrites are present, sanitize with the exact same display logic used
            // by Log View so search / filter / exclude always match what is rendered on screen.
            let matched = if body.iter().any(|&b| (b < 0x20 && b != b'\t') || b == 0x7F) {
                let decoded = String::from_utf8_lossy(body);
                let clean = sanitize_log_display_text(&decoded);
                matcher.is_match(clean.as_bytes())
            } else {
                matcher.is_match(body)
            };

            if matched {
                matches.push(cur_vis + rel);
            }
        }

        cur_vis += chunk_lines;
        if chunk_lines == 0 {
            break;
        }
    }

    (matches, visible_total, false)
}

#[inline]
fn strip_timestamp_prefix_bytes(line: &[u8]) -> &[u8] {
    if line.len() >= 15
        && line[0] == b'['
        && line[3] == b':'
        && line[6] == b':'
        && line[9] == b'.'
        && line[13] == b']'
        && line[14] == b' '
    {
        &line[15..]
    } else {
        line
    }
}

/// Vim-style search direction (`/` = Forward, `?` = Backward).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchDirection {
    #[default]
    Forward,
    Backward,
}

impl SearchDirection {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Forward => "/",
            Self::Backward => "?",
        }
    }
}

/// Per-session UI search state: stores only matched line indices (`Vec<usize>`), never log strings.
#[derive(Default)]
pub struct SearchState {
    pub query: SearchQuery,
    pub direction: SearchDirection,
    pub compiled: Option<CompiledMatcher>,
    pub filter_only: bool,
    /// When `filter_only` is true, invert the filter to *exclude* (hide) all matched lines.
    pub filter_invert: bool,
    pub matches: Vec<usize>,
    pub active_cursor: Option<usize>,
    pub scanned_up_to: usize,
    pub searching: bool,
    /// Only enabled when a *full* search exceeds the UI flicker-suppression delay (~150ms).
    /// Incremental live-stream tail scans never toggle this flag.
    pub show_scanning: bool,
    pub error: Option<SharedString>,
    pub last_elapsed_ms: u64,
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl SearchState {
    /// Cancel any in-flight search, bump generation, and prepare for a fresh full scan.
    pub fn begin_full_search(&mut self) -> (u64, Arc<AtomicBool>) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.matches.clear();
        self.active_cursor = None;
        self.scanned_up_to = 0;
        self.show_scanning = false;
        self.error = None;

        if self.query.is_empty() {
            self.compiled = None;
            self.searching = false;
        } else {
            match CompiledMatcher::compile(&self.query) {
                Ok(m) => {
                    self.compiled = Some(m);
                    self.searching = true;
                }
                Err(err) => {
                    self.compiled = None;
                    self.searching = false;
                    self.error = Some(SharedString::from(err));
                }
            }
        }

        (self.generation, cancel)
    }

    /// Prepare an incremental tail scan starting 1 line before `self.scanned_up_to` so any
    /// partial tail line flushed mid-line across a 25ms UART batch is re-evaluated cleanly.
    pub fn begin_incremental_search(&mut self) -> Option<(u64, usize, Arc<AtomicBool>)> {
        if self.query.is_empty() || self.compiled.is_none() || self.searching {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.searching = true;
        let start_line = self.scanned_up_to.saturating_sub(1);
        Some((self.generation, start_line, cancel))
    }

    pub fn cancel_in_flight(&mut self) {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Reset matches and scanned offset when switching or clearing the backing `LogStore`.
    pub fn reset_results(&mut self) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        self.matches.clear();
        self.active_cursor = None;
        self.scanned_up_to = 0;
        self.searching = false;
        self.show_scanning = false;
    }

    /// Mark the scanning indicator visible if this generation is still actively running.
    pub fn mark_slow_scan_visible(&mut self, generation: u64) -> bool {
        if self.generation == generation && self.searching && !self.show_scanning {
            self.show_scanning = true;
            true
        } else {
            false
        }
    }

    /// Apply a completed background scan result if it matches the latest generation.
    pub fn apply_result(&mut self, result: SearchScanResult) -> bool {
        if result.generation != self.generation || result.cancelled {
            return false;
        }
        self.searching = false;
        self.show_scanning = false;
        self.last_elapsed_ms = result.elapsed_ms;

        if let Some(err) = result.error {
            self.error = Some(SharedString::from(err));
            self.matches.clear();
            self.active_cursor = None;
            return true;
        }

        self.error = None;
        if result.incremental {
            // Reconcile the re-evaluated boundary line (`result.start_line`) so we never duplicate
            // an already-matched tail line or leave stale matches if backspace altered it.
            while self
                .matches
                .last()
                .is_some_and(|&line| line >= result.start_line)
            {
                self.matches.pop();
            }
            self.matches.extend_from_slice(&result.matched_lines);
        } else {
            self.matches = result.matched_lines;
        }
        self.scanned_up_to = result.scanned_up_to;

        if self.matches.is_empty() {
            self.active_cursor = None;
        } else if let Some(cur) = self.active_cursor {
            if cur >= self.matches.len() {
                self.active_cursor = Some(self.matches.len() - 1);
            }
        } else {
            self.active_cursor = Some(match self.direction {
                SearchDirection::Forward => 0,
                SearchDirection::Backward => self.matches.len() - 1,
            });
        }
        true
    }

    /// Vim `n` (same direction as `/` or `?`) or `N` (reverse direction).
    pub fn step_vim(&mut self, reverse: bool) -> Option<usize> {
        let go_forward = match self.direction {
            SearchDirection::Forward => !reverse,
            SearchDirection::Backward => reverse,
        };
        if go_forward {
            self.next_match()
        } else {
            self.prev_match()
        }
    }

    /// Currently focused matched line index in the underlying `LogStore`.
    #[inline]
    pub fn active_match_line(&self) -> Option<usize> {
        self.active_cursor
            .and_then(|cursor| self.matches.get(cursor).copied())
    }

    /// Fast O(log N) membership test used to style matched rows in full-log mode.
    #[inline]
    pub fn is_line_matched(&self, line_index: usize) -> bool {
        self.matches.binary_search(&line_index).is_ok()
    }

    /// Move to the next match (wrapping around) and return its 0-based `LogStore` line index.
    pub fn next_match(&mut self) -> Option<usize> {
        if self.matches.is_empty() {
            return None;
        }
        let next = match self.active_cursor {
            Some(c) => (c + 1) % self.matches.len(),
            None => 0,
        };
        self.active_cursor = Some(next);
        self.matches.get(next).copied()
    }

    /// Move to the previous match (wrapping around) and return its 0-based `LogStore` line index.
    pub fn prev_match(&mut self) -> Option<usize> {
        if self.matches.is_empty() {
            return None;
        }
        let prev = match self.active_cursor {
            Some(0) | None => self.matches.len() - 1,
            Some(c) => c - 1,
        };
        self.active_cursor = Some(prev);
        self.matches.get(prev).copied()
    }

    /// Returns `true` when Filter View mode should restrict the visible rows using `self.matches`.
    #[inline]
    pub fn is_filter_active(&self) -> bool {
        self.filter_only && !self.query.is_empty() && self.error.is_none()
    }

    /// Returns `true` when Exclude / Invert Filter (`!`) mode is actively hiding matched lines.
    #[inline]
    pub fn is_exclude_filter_active(&self) -> bool {
        self.is_filter_active() && self.filter_invert
    }

    /// Number of visible rows in the Log viewport (`O(log K)` with zero extra RAM even in Exclude mode).
    pub fn visible_row_count(&self, total_lines: usize) -> usize {
        if !self.is_filter_active() {
            return total_lines;
        }
        let matched_in_bounds = self.matches.partition_point(|&m| m < total_lines);
        if self.filter_invert {
            total_lines.saturating_sub(matched_in_bounds)
        } else {
            matched_in_bounds
        }
    }

    /// Map a 0-based visible viewport row index back to its 0-based `LogStore` line index in `O(log K)`.
    pub fn log_line_for_display_row(
        &self,
        display_row: usize,
        total_lines: usize,
    ) -> Option<usize> {
        if !self.is_filter_active() {
            return (display_row < total_lines).then_some(display_row);
        }
        if !self.filter_invert {
            return self
                .matches
                .get(display_row)
                .copied()
                .filter(|&line| line < total_lines);
        }

        let excluded = self.matches.partition_point(|&m| m < total_lines);
        let visible = total_lines.saturating_sub(excluded);
        if display_row >= visible {
            return None;
        }
        // `self.matches` is strictly ascending, so `matches[i] - i` (the count of non-excluded
        // lines strictly before `matches[i]`) is monotonically non-decreasing. Binary search the
        // smallest `lo` where `matches[lo] - lo > display_row`; `lo` excluded lines precede it.
        let mut lo = 0usize;
        let mut hi = excluded;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.matches[mid].saturating_sub(mid) <= display_row {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let line_idx = display_row + lo;
        (line_idx < total_lines).then_some(line_idx)
    }

    /// Map a 0-based `LogStore` line index to its visible viewport row index in `O(log K)`,
    /// returning `None` if hidden by the active Include or Exclude filter.
    pub fn display_row_for_log_line(
        &self,
        line_index: usize,
        total_lines: usize,
    ) -> Option<usize> {
        if line_index >= total_lines {
            return None;
        }
        if !self.is_filter_active() {
            return Some(line_index);
        }
        if !self.filter_invert {
            self.matches.binary_search(&line_index).ok()
        } else {
            match self.matches.binary_search(&line_index) {
                Ok(_) => None,
                Err(excluded_before) => Some(line_index - excluded_before),
            }
        }
    }
}

/// Search mode in the virtualized HEX receive view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HexSearchMode {
    /// Hex byte sequence with optional `??` single-byte wildcards (e.g. `"AA 55"`, `"AA ?? 01"`).
    #[default]
    Hex,
    /// Raw ASCII/UTF-8 byte sequence (with optional case sensitivity).
    Ascii,
}

impl HexSearchMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Hex => Self::Ascii,
            Self::Ascii => Self::Hex,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Ascii => "ASCII",
        }
    }
}

/// User search configuration for the HEX receive view.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HexSearchQuery {
    pub pattern: String,
    pub mode: HexSearchMode,
    pub case_sensitive: bool,
}

impl HexSearchQuery {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.pattern.trim().is_empty() && matches!(self.mode, HexSearchMode::Hex)
            || self.pattern.is_empty()
    }
}

/// Visual highlight priority for an individual byte cell inside a visible [`HexRow`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HexByteHighlight {
    #[default]
    None,
    Match,
    ActiveMatch,
    JumpTarget,
}

/// Parse a user-entered HEX search pattern supporting space/comma/semicolon/dash separators,
/// `0x` prefixes, compact even-length hex runs (`AA5501`), and `??` / `?` wildcard bytes.
pub fn parse_hex_search_pattern(input: &str) -> Result<Vec<Option<u8>>, String> {
    let mut out: Vec<Option<u8>> = Vec::new();
    for raw_token in input.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';' || c == '-')
    {
        if raw_token.is_empty() {
            continue;
        }
        let token = raw_token
            .strip_prefix("0x")
            .or_else(|| raw_token.strip_prefix("0X"))
            .unwrap_or(raw_token);
        if token.is_empty() {
            return Err(String::from("empty hex token"));
        }
        if token == "?" || token == "??" {
            out.push(None);
            continue;
        }
        if token.len() == 1 {
            let b = u8::from_str_radix(token, 16)
                .map_err(|_| format!("invalid hex byte '{raw_token}'"))?;
            out.push(Some(b));
            continue;
        }
        if !token.len().is_multiple_of(2) {
            return Err(format!("odd hex digits '{raw_token}'"));
        }
        let bytes = token.as_bytes();
        for pair in bytes.as_chunks::<2>().0 {
            if pair == b"??" {
                out.push(None);
            } else if pair.iter().all(|b| b.is_ascii_hexdigit()) {
                let s = std::str::from_utf8(pair).expect("ascii hex");
                let b = u8::from_str_radix(s, 16)
                    .map_err(|_| format!("invalid hex byte '{raw_token}'"))?;
                out.push(Some(b));
            } else {
                return Err(format!("invalid hex byte '{raw_token}'"));
            }
        }
    }

    if out.is_empty() {
        return Err(String::from("empty query"));
    }
    if out.iter().all(Option::is_none) {
        return Err(String::from("need at least one fixed byte"));
    }
    Ok(out)
}

/// Maximum byte length allowed for a single HEX/ASCII search pattern (bounds chunk/overlap RAM).
pub const MAX_HEX_PATTERN_BYTES: usize = 4096;

/// Compiled byte matcher for off-thread HEX/ASCII stream scans.
#[derive(Clone)]
pub enum CompiledHexPattern {
    Exact(Box<memmem::Finder<'static>>),
    AsciiCaseInsensitive {
        lower: Vec<u8>,
        upper: Vec<u8>,
    },
    Wildcard {
        bytes: Vec<Option<u8>>,
        anchor_idx: usize,
        anchor_byte: u8,
    },
}

impl CompiledHexPattern {
    pub fn compile(query: &HexSearchQuery) -> Result<Self, String> {
        match query.mode {
            HexSearchMode::Hex => {
                let parsed = parse_hex_search_pattern(&query.pattern)?;
                if parsed.len() > MAX_HEX_PATTERN_BYTES {
                    return Err(format!(
                        "pattern too long ({} bytes; max {MAX_HEX_PATTERN_BYTES})",
                        parsed.len()
                    ));
                }
                if parsed.iter().all(Option::is_some) {
                    let exact: Vec<u8> = parsed.into_iter().flatten().collect();
                    let finder = memmem::Finder::new(&exact).into_owned();
                    Ok(Self::Exact(Box::new(finder)))
                } else {
                    let (anchor_idx, anchor_byte) = parsed
                        .iter()
                        .enumerate()
                        .find_map(|(i, b)| b.map(|v| (i, v)))
                        .ok_or_else(|| String::from("need at least one fixed byte"))?;
                    Ok(Self::Wildcard {
                        bytes: parsed,
                        anchor_idx,
                        anchor_byte,
                    })
                }
            }
            HexSearchMode::Ascii => {
                if query.pattern.is_empty() {
                    return Err(String::from("empty query"));
                }
                let raw = query.pattern.as_bytes();
                if raw.len() > MAX_HEX_PATTERN_BYTES {
                    return Err(format!(
                        "pattern too long ({} bytes; max {MAX_HEX_PATTERN_BYTES})",
                        raw.len()
                    ));
                }
                if query.case_sensitive || !raw.iter().any(u8::is_ascii_alphabetic) {
                    let finder = memmem::Finder::new(raw).into_owned();
                    Ok(Self::Exact(Box::new(finder)))
                } else {
                    let lower: Vec<u8> = raw.iter().map(u8::to_ascii_lowercase).collect();
                    let upper: Vec<u8> = raw.iter().map(u8::to_ascii_uppercase).collect();
                    Ok(Self::AsciiCaseInsensitive { lower, upper })
                }
            }
        }
    }

    #[inline]
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Exact(finder) => finder.needle().len(),
            Self::AsciiCaseInsensitive { lower, .. } => lower.len(),
            Self::Wildcard { bytes, .. } => bytes.len(),
        }
    }

    /// Find non-overlapping matches in `buf` whose global stream offset is `>= *next_allowed_offset`.
    /// Appends relative RX byte offsets to `out` and returns `true` if `max_matches` was reached.
    fn find_all_in_buffer(
        &self,
        buf: &[u8],
        buf_base_offset: u64,
        next_allowed_offset: &mut u64,
        out: &mut Vec<u64>,
        max_matches: usize,
    ) -> bool {
        let pat_len = self.byte_len();
        if pat_len == 0 || buf.len() < pat_len {
            return false;
        }
        let mut local_pos = next_allowed_offset.saturating_sub(buf_base_offset) as usize;
        if local_pos + pat_len > buf.len() {
            return false;
        }

        match self {
            Self::Exact(finder) => {
                while local_pos + pat_len <= buf.len() {
                    let Some(rel) = finder.find(&buf[local_pos..]) else {
                        break;
                    };
                    if out.len() >= max_matches {
                        return true;
                    }
                    let start = local_pos + rel;
                    let global_off = buf_base_offset + start as u64;
                    out.push(global_off);
                    local_pos = start + pat_len;
                    *next_allowed_offset = global_off + pat_len as u64;
                }
            }
            Self::AsciiCaseInsensitive { lower, upper } => {
                let first_lo = lower[0];
                let first_hi = upper[0];
                while local_pos + pat_len <= buf.len() {
                    let search_end = buf.len() - pat_len + 1;
                    let Some(rel) = memchr2(first_lo, first_hi, &buf[local_pos..search_end]) else {
                        break;
                    };
                    let start = local_pos + rel;
                    if buf[start..start + pat_len].eq_ignore_ascii_case(lower) {
                        if out.len() >= max_matches {
                            return true;
                        }
                        let global_off = buf_base_offset + start as u64;
                        out.push(global_off);
                        local_pos = start + pat_len;
                        *next_allowed_offset = global_off + pat_len as u64;
                    } else {
                        local_pos = start + 1;
                    }
                }
            }
            Self::Wildcard {
                bytes,
                anchor_idx,
                anchor_byte,
            } => {
                while local_pos + pat_len <= buf.len() {
                    let anchor_start = local_pos + *anchor_idx;
                    let anchor_end = buf.len() - (pat_len - *anchor_idx) + 1;
                    let Some(rel) = memchr(*anchor_byte, &buf[anchor_start..anchor_end]) else {
                        break;
                    };
                    let start = local_pos + rel;
                    let matched = bytes
                        .iter()
                        .enumerate()
                        .all(|(i, expected)| expected.is_none_or(|b| buf[start + i] == b));
                    if matched {
                        if out.len() >= max_matches {
                            return true;
                        }
                        let global_off = buf_base_offset + start as u64;
                        out.push(global_off);
                        local_pos = start + pat_len;
                        *next_allowed_offset = global_off + pat_len as u64;
                    } else {
                        local_pos = start + 1;
                    }
                }
            }
        }

        false
    }
}

/// Result produced by an off-thread HEX byte/ASCII search scan.
#[derive(Debug, Clone)]
pub struct HexSearchScanResult {
    pub generation: u64,
    pub incremental: bool,
    pub match_len: usize,
    pub matched_offsets: Vec<u64>,
    pub truncated: bool,
    pub scanned_up_to: u64,
    pub elapsed_ms: u64,
    pub cancelled: bool,
    pub error: Option<String>,
}

/// Run a streaming HEX/ASCII byte search over pure wire RX bytes completely off the GPUI UI thread,
/// returning ONLY matched relative byte offsets (`Vec<u64>`).
///
/// Matches seamlessly across `RxSpan` boundaries (e.g. intervening `[HH:MM:SS.mmm] ` prefixes)
/// and across 16-byte HEX row boundaries, with flat O(1) scan buffer RAM (`256 KiB`).
pub fn execute_hex_search_scan(
    snapshot: &LogSearchSnapshot,
    query: &HexSearchQuery,
    generation: u64,
    start_rx_offset: u64,
    min_match_offset: u64,
    existing_match_count: usize,
    cancel: &AtomicBool,
) -> HexSearchScanResult {
    let started = Instant::now();
    let incremental = start_rx_offset > 0;

    if query.is_empty() {
        return HexSearchScanResult {
            generation,
            incremental,
            match_len: 0,
            matched_offsets: Vec::new(),
            truncated: false,
            scanned_up_to: snapshot.visible_rx_bytes(),
            elapsed_ms: 0,
            cancelled: false,
            error: None,
        };
    }

    let compiled = match CompiledHexPattern::compile(query) {
        Ok(c) => c,
        Err(err) => {
            return HexSearchScanResult {
                generation,
                incremental,
                match_len: 0,
                matched_offsets: Vec::new(),
                truncated: false,
                scanned_up_to: start_rx_offset,
                elapsed_ms: started.elapsed().as_millis() as u64,
                cancelled: false,
                error: Some(err),
            };
        }
    };

    let pat_len = compiled.byte_len();
    let remaining_cap = MAX_HEX_MATCHES.saturating_sub(existing_match_count);
    if remaining_cap == 0 {
        return HexSearchScanResult {
            generation,
            incremental,
            match_len: pat_len,
            matched_offsets: Vec::new(),
            truncated: true,
            scanned_up_to: snapshot.visible_rx_bytes(),
            elapsed_ms: 0,
            cancelled: false,
            error: None,
        };
    }

    let (matched_offsets, scanned_up_to, truncated, cancelled) = match snapshot {
        LogSearchSnapshot::Empty => (Vec::new(), 0, false, false),
        LogSearchSnapshot::Disk { index } => scan_disk_hex(
            index,
            start_rx_offset,
            min_match_offset,
            &compiled,
            remaining_cap,
            cancel,
        ),
    };

    HexSearchScanResult {
        generation,
        incremental,
        match_len: pat_len,
        matched_offsets,
        truncated,
        scanned_up_to,
        elapsed_ms: started.elapsed().as_millis() as u64,
        cancelled,
        error: None,
    }
}

fn scan_disk_hex(
    index: &std::sync::RwLock<crate::core::log_store::LineIndex>,
    start_rx_offset: u64,
    min_match_offset: u64,
    pattern: &CompiledHexPattern,
    max_matches: usize,
    cancel: &AtomicBool,
) -> (Vec<u64>, u64, bool, bool) {
    const SPAN_CHUNK_SIZE: usize = 4096;

    let pat_len = pattern.byte_len();
    let overlap = pat_len.saturating_sub(1) as u64;

    // Snapshot horizon metadata once, then stream `RxSpan` entries in bounded 4,096-entry
    // chunks so searching timestamped 1M+ line captures never clones the full `rx_spans` vec.
    let (flushed_file_bytes, view_start_rx, visible_total_rx, segments, first_span, total_spans, abs_rx_end): (
        u64,
        u64,
        u64,
        Vec<LogSegment>,
        usize,
        usize,
        u64,
    ) = {
        let guard = index.read().expect("line index lock poisoned");
        let vis_rx = guard
            .flushed_rx_bytes
            .saturating_sub(guard.view_start_rx_byte);
        if start_rx_offset >= vis_rx || guard.rx_spans.is_empty() {
            return (Vec::new(), vis_rx, false, false);
        }
        let read_from_rel = start_rx_offset.saturating_sub(overlap);
        let abs_start = guard.view_start_rx_byte.saturating_add(read_from_rel);
        let first_span = guard
            .rx_spans
            .partition_point(|s| s.rx_offset <= abs_start)
            .saturating_sub(1);
        (
            guard.flushed_bytes,
            guard.view_start_rx_byte,
            vis_rx,
            guard.segments.clone(),
            first_span,
            guard.rx_spans.len(),
            guard.flushed_rx_bytes,
        )
    };

    if segments.is_empty() {
        return (Vec::new(), visible_total_rx, false, false);
    }

    let mut cache = SegmentFileCache::from_segments(&segments);
    let read_from_rel = start_rx_offset.saturating_sub(overlap);
    let mut cur_abs_rx = view_start_rx.saturating_add(read_from_rel);
    let mut next_allowed_offset = min_match_offset.max(read_from_rel);
    let mut matches = Vec::new();
    let mut truncated = false;

    let chunk_target = HEX_SCAN_CHUNK_BYTES.max(pat_len.saturating_mul(2));
    let mut chunk_buf: Vec<u8> = Vec::with_capacity(chunk_target + pat_len);
    let mut buf_base_rel = read_from_rel;

    let mut global_span_idx = first_span;
    let mut span_window_start = usize::MAX;
    let mut span_window: Vec<RxSpan> = Vec::with_capacity(SPAN_CHUNK_SIZE + 1);

    while cur_abs_rx < abs_rx_end && global_span_idx < total_spans {
        if cancel.load(Ordering::Relaxed) {
            let progress = cur_abs_rx.saturating_sub(view_start_rx);
            return (matches, progress, truncated, true);
        }

        // Fill `chunk_buf` up to `chunk_target` from consecutive coalesced `RxSpan`s.
        let prev_buf_len = chunk_buf.len();
        while cur_abs_rx < abs_rx_end
            && global_span_idx < total_spans
            && chunk_buf.len() < chunk_target
        {
            if span_window_start == usize::MAX
                || global_span_idx < span_window_start
                || global_span_idx >= span_window_start + SPAN_CHUNK_SIZE
            {
                let copy_end = (global_span_idx + SPAN_CHUNK_SIZE + 1).min(total_spans);
                span_window.clear();
                {
                    let guard = index.read().expect("line index lock poisoned");
                    if guard.view_start_rx_byte != view_start_rx {
                        let progress = cur_abs_rx.saturating_sub(view_start_rx);
                        return (matches, progress, truncated, true);
                    }
                    if global_span_idx >= guard.rx_spans.len() {
                        break;
                    }
                    let safe_end = copy_end.min(guard.rx_spans.len());
                    span_window.extend_from_slice(&guard.rx_spans[global_span_idx..safe_end]);
                }
                span_window_start = global_span_idx;
            }

            let local_idx = global_span_idx - span_window_start;
            let Some(&span) = span_window.get(local_idx) else {
                break;
            };
            let span_end_abs = span_window
                .get(local_idx + 1)
                .map_or(abs_rx_end, |next| next.rx_offset)
                .min(abs_rx_end);
            if cur_abs_rx >= span_end_abs {
                global_span_idx += 1;
                continue;
            }
            let within_span = cur_abs_rx - span.rx_offset;
            let remaining_in_span = (span_end_abs - cur_abs_rx) as usize;
            let room = chunk_target.saturating_sub(chunk_buf.len());
            let take = remaining_in_span.min(room);
            let file_start = span.file_offset + within_span;

            let n = cache.read_virtual_into(file_start, take, flushed_file_bytes, &mut chunk_buf);
            if n == 0 {
                break;
            }
            cur_abs_rx += n as u64;
            if cur_abs_rx >= span_end_abs {
                global_span_idx += 1;
            }
        }

        if chunk_buf.len() == prev_buf_len {
            // No new bytes could be read (e.g., rotated segment file removed/unreadable):
            // exit cleanly rather than spinning forever on retained overlap bytes.
            break;
        }

        if pattern.find_all_in_buffer(
            &chunk_buf,
            buf_base_rel,
            &mut next_allowed_offset,
            &mut matches,
            max_matches,
        ) {
            truncated = true;
            break;
        }

        // Retain the trailing `(pat_len - 1)` bytes to match across chunk boundaries.
        let keep = chunk_buf.len().min(overlap as usize);
        let stream_end_rel = buf_base_rel + chunk_buf.len() as u64;
        if keep > 0 {
            let drop_prefix = chunk_buf.len() - keep;
            chunk_buf.copy_within(drop_prefix.., 0);
            chunk_buf.truncate(keep);
        } else {
            chunk_buf.clear();
        }
        buf_base_rel = stream_end_rel - keep as u64;
    }

    (matches, visible_total_rx, truncated, false)
}

/// Parse a user-entered HEX offset jump target.
///
/// Supported syntax:
/// - Hexadecimal (default, matching the `00000000` gutter): `1A0`, `0x1A0`, `00000100`, `1A0h`
/// - Explicit decimal: `#1024`, `dec:416`, `d:416`
/// - Percentage of capture size: `50%`, `100%`, `33.5%`
/// - Relative delta from `current_offset`: `+0x20`, `-10`, `+#64`
pub fn parse_hex_offset_jump(
    input: &str,
    current_offset: Option<u64>,
    total_bytes: u64,
) -> Result<u64, String> {
    let raw = input.trim().trim_start_matches('@').trim();
    if raw.is_empty() {
        return Err(String::from("empty offset"));
    }

    // Percentage jump (`0%..=100%`)
    if let Some(pct_str) = raw.strip_suffix('%') {
        let pct: f64 = pct_str
            .trim()
            .parse()
            .map_err(|_| format!("invalid percentage '{raw}'"))?;
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err(format!("percentage must be 0..100% ('{raw}')"));
        }
        if total_bytes == 0 {
            return Ok(0);
        }
        let target = ((pct / 100.0) * (total_bytes.saturating_sub(1) as f64)).round() as u64;
        return Ok(target.min(total_bytes - 1));
    }

    // Relative jump (`+...` / `-...`)
    if let Some(rest) = raw.strip_prefix('+') {
        let delta = parse_unsigned_offset_token(rest)?;
        return Ok(current_offset.unwrap_or(0).saturating_add(delta));
    }
    if let Some(rest) = raw.strip_prefix('-') {
        let delta = parse_unsigned_offset_token(rest)?;
        return Ok(current_offset.unwrap_or(0).saturating_sub(delta));
    }

    parse_unsigned_offset_token(raw)
}

fn parse_unsigned_offset_token(raw: &str) -> Result<u64, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(String::from("empty offset"));
    }

    // Explicit decimal: `#1024`, `dec:1024`, `d:1024`
    let dec_part = trimmed
        .strip_prefix('#')
        .or_else(|| trimmed.strip_prefix("dec:"))
        .or_else(|| trimmed.strip_prefix("DEC:"))
        .or_else(|| trimmed.strip_prefix("d:"))
        .or_else(|| trimmed.strip_prefix("D:"));
    if let Some(dec) = dec_part {
        let cleaned: String = dec.trim().chars().filter(|&c| c != '_').collect();
        if cleaned.is_empty() {
            return Err(format!("invalid decimal offset '{trimmed}'"));
        }
        return cleaned
            .parse::<u64>()
            .map_err(|_| format!("invalid decimal offset '{trimmed}'"));
    }

    // Hexadecimal default (`0x1A0`, `1A0h`, `1A0`, `00000100`)
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    let hex = hex
        .strip_suffix('h')
        .or_else(|| hex.strip_suffix('H'))
        .unwrap_or(hex);
    let cleaned: String = hex.trim().chars().filter(|&c| c != '_').collect();
    if cleaned.is_empty() {
        return Err(format!("invalid hex offset '{trimmed}'"));
    }
    u64::from_str_radix(&cleaned, 16).map_err(|_| format!("invalid hex offset '{trimmed}'"))
}

/// Per-session HEX receive view search & offset-jump state.
/// Stores strictly matched relative byte offsets (`Vec<u64>`), never captured bytes.
#[derive(Default)]
pub struct HexSearchState {
    pub query: HexSearchQuery,
    pub direction: SearchDirection,
    pub match_len: usize,
    pub matches: Vec<u64>,
    pub truncated: bool,
    pub active_cursor: Option<usize>,
    pub scanned_up_to: u64,
    pub searching: bool,
    pub show_scanning: bool,
    pub error: Option<SharedString>,
    pub last_elapsed_ms: u64,
    /// Highlighted single-byte offset from the most recent `Ctrl+G` / Go offset jump.
    pub jump_offset: Option<u64>,
    generation: u64,
    cancel_flag: Option<Arc<AtomicBool>>,
}

impl HexSearchState {
    /// Cancel any in-flight HEX search, bump generation, and prepare for a fresh full scan.
    pub fn begin_full_search(&mut self) -> (u64, Arc<AtomicBool>) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.matches.clear();
        self.truncated = false;
        self.active_cursor = None;
        self.scanned_up_to = 0;
        self.show_scanning = false;
        self.error = None;

        if self.query.is_empty() {
            self.match_len = 0;
            self.searching = false;
        } else {
            match CompiledHexPattern::compile(&self.query) {
                Ok(c) => {
                    self.match_len = c.byte_len();
                    self.searching = true;
                }
                Err(err) => {
                    self.match_len = 0;
                    self.searching = false;
                    self.error = Some(SharedString::from(err));
                }
            }
        }

        (self.generation, cancel)
    }

    /// Prepare an incremental tail scan from `self.scanned_up_to` without dropping existing matches.
    pub fn begin_incremental_search(&mut self) -> Option<(u64, u64, u64, usize, Arc<AtomicBool>)> {
        if self.query.is_empty() || self.match_len == 0 || self.searching || self.truncated {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.searching = true;
        let min_match_offset = self
            .matches
            .last()
            .map_or(0, |&last| last.saturating_add(self.match_len as u64));
        Some((
            self.generation,
            self.scanned_up_to,
            min_match_offset,
            self.matches.len(),
            cancel,
        ))
    }

    pub fn cancel_in_flight(&mut self) {
        if let Some(flag) = self.cancel_flag.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn reset_results(&mut self) {
        self.cancel_in_flight();
        self.generation = self.generation.wrapping_add(1);
        self.matches.clear();
        self.truncated = false;
        self.active_cursor = None;
        self.scanned_up_to = 0;
        self.searching = false;
        self.show_scanning = false;
        self.jump_offset = None;
    }

    pub fn mark_slow_scan_visible(&mut self, generation: u64) -> bool {
        if self.generation == generation && self.searching && !self.show_scanning {
            self.show_scanning = true;
            true
        } else {
            false
        }
    }

    pub fn apply_result(&mut self, result: HexSearchScanResult) -> bool {
        if result.generation != self.generation || result.cancelled {
            return false;
        }
        self.searching = false;
        self.show_scanning = false;
        self.last_elapsed_ms = result.elapsed_ms;

        if let Some(err) = result.error {
            self.error = Some(SharedString::from(err));
            self.matches.clear();
            self.truncated = false;
            self.active_cursor = None;
            return true;
        }

        self.error = None;
        self.match_len = result.match_len;
        if result.incremental {
            self.matches.extend_from_slice(&result.matched_offsets);
            self.truncated |= result.truncated;
        } else {
            self.matches = result.matched_offsets;
            self.truncated = result.truncated;
        }
        self.scanned_up_to = result.scanned_up_to;

        if self.matches.is_empty() {
            self.active_cursor = None;
        } else if self.active_cursor.is_none() {
            self.active_cursor = Some(match self.direction {
                SearchDirection::Forward => 0,
                SearchDirection::Backward => self.matches.len() - 1,
            });
        }
        true
    }

    #[inline]
    pub fn active_match_offset(&self) -> Option<u64> {
        self.active_cursor
            .and_then(|cursor| self.matches.get(cursor).copied())
    }

    pub fn next_match(&mut self) -> Option<u64> {
        if self.matches.is_empty() {
            return None;
        }
        let next = match self.active_cursor {
            Some(c) => (c + 1) % self.matches.len(),
            None => 0,
        };
        self.active_cursor = Some(next);
        self.jump_offset = None;
        self.matches.get(next).copied()
    }

    pub fn prev_match(&mut self) -> Option<u64> {
        if self.matches.is_empty() {
            return None;
        }
        let prev = match self.active_cursor {
            Some(0) | None => self.matches.len() - 1,
            Some(c) => c - 1,
        };
        self.active_cursor = Some(prev);
        self.jump_offset = None;
        self.matches.get(prev).copied()
    }

    pub fn step_vim(&mut self, reverse: bool) -> Option<u64> {
        let go_forward = match self.direction {
            SearchDirection::Forward => !reverse,
            SearchDirection::Backward => reverse,
        };
        if go_forward {
            self.next_match()
        } else {
            self.prev_match()
        }
    }

    /// Compute O(log N) per-byte highlight classes for a single visible 16-byte [`HexRow`],
    /// supporting multi-byte matches that straddle row boundaries and `Ctrl+G` jump targets.
    pub fn row_highlights(&self, row_offset: u64, row_len: usize) -> [HexByteHighlight; HEX_BYTES_PER_ROW] {
        let mut mask = [HexByteHighlight::None; HEX_BYTES_PER_ROW];
        let clamped_len = row_len.min(HEX_BYTES_PER_ROW);
        if clamped_len == 0 {
            return mask;
        }
        let row_end = row_offset.saturating_add(clamped_len as u64);

        if self.match_len > 0 && !self.matches.is_empty() {
            let pat_len = self.match_len as u64;
            let active_off = self.active_match_offset();
            let first = self
                .matches
                .partition_point(|&m| m.saturating_add(pat_len) <= row_offset);

            for &m_start in &self.matches[first..] {
                if m_start >= row_end {
                    break;
                }
                let m_end = m_start.saturating_add(pat_len);
                let ov_start = m_start.max(row_offset);
                let ov_end = m_end.min(row_end);
                let kind = if active_off == Some(m_start) {
                    HexByteHighlight::ActiveMatch
                } else {
                    HexByteHighlight::Match
                };
                for off in ov_start..ov_end {
                    let col = (off - row_offset) as usize;
                    if mask[col] != HexByteHighlight::ActiveMatch {
                        mask[col] = kind;
                    }
                }
            }
        }

        if let Some(jump_off) = self.jump_offset
            && jump_off >= row_offset
            && jump_off < row_end
        {
            mask[(jump_off - row_offset) as usize] = HexByteHighlight::JumpTarget;
        }

        mask
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::log_store::LogStore;
    use std::fs;
    use std::sync::atomic::AtomicU64;

    static SEARCH_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_search_log(name: &str) -> std::path::PathBuf {
        let seq = SEARCH_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join("baud_search_tests")
            .join(format!("{name}_{}_{seq}.log", std::process::id()))
    }

    #[test]
    fn keyword_search_case_insensitive_and_sensitive() {
        let path = temp_search_log("kw_case");
        let (store, mut writer) =
            LogStore::create_disk(&path, "COM4", true).expect("create disk store");
        writer
            .append_bytes(
                b"[PEI] Init ok\r\n[MRC] DIMM_A0 training pass\r\n[DXE] Ready\r\n[MRC] DIMM_A1 ecc ok\r\n",
            )
            .expect("append");
        writer.flush_and_publish().expect("flush");

        let snapshot = store.search_snapshot();
        let cancel = AtomicBool::new(false);

        let ci = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("dimm_a"),
                use_regex: false,
                case_sensitive: false,
            },
            1,
            0,
            &cancel,
        );
        assert!(ci.error.is_none());
        assert_eq!(ci.matched_lines, vec![1, 3]);

        let cs_miss = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("dimm_a"),
                use_regex: false,
                case_sensitive: true,
            },
            2,
            0,
            &cancel,
        );
        assert!(cs_miss.matched_lines.is_empty());

        let cs_hit = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("DIMM_A"),
                use_regex: false,
                case_sensitive: true,
            },
            3,
            0,
            &cancel,
        );
        assert_eq!(cs_hit.matched_lines, ci.matched_lines);

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn regex_search_and_invalid_regex_error() {
        let path = temp_search_log("regex_case");
        let (store, mut writer) =
            LogStore::create_disk(&path, "COM5", true).expect("create disk store");
        writer
            .append_bytes(
                b"[THERM] CPU0=52.0C FAN0=4200RPM\r\n[PWR] S0_PG=1\r\n[THERM] CPU0=56.0C FAN0=4800RPM\r\n",
            )
            .expect("append");
        writer.flush_and_publish().expect("flush");

        let snapshot = store.search_snapshot();
        let cancel = AtomicBool::new(false);

        let ok = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from(r"FAN0=\d+RPM"),
                use_regex: true,
                case_sensitive: false,
            },
            1,
            0,
            &cancel,
        );
        assert!(ok.error.is_none());
        assert_eq!(ok.matched_lines, vec![0, 2]);

        let bad = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("[unclosed("),
                use_regex: true,
                case_sensitive: false,
            },
            2,
            0,
            &cancel,
        );
        assert!(bad.error.is_some());
        assert!(bad.matched_lines.is_empty());

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn disk_mmap_search_and_incremental_tail_scan() {
        let path = temp_search_log("disk_inc");
        let (store, mut writer) =
            LogStore::create_disk(&path, "BIOS", true).expect("create disk store");

        writer
            .append_bytes(b"[PEI] Init ok\r\n[MRC] ERROR: DIMM0 fail\r\n[DXE] Ready\r\n")
            .expect("append 1");
        writer.flush_and_publish().expect("flush 1");

        let query = SearchQuery {
            pattern: String::from("ERROR"),
            use_regex: false,
            case_sensitive: true,
        };
        let cancel = AtomicBool::new(false);

        let first = execute_search_scan(&store.search_snapshot(), &query, 1, 0, &cancel);
        assert_eq!(first.matched_lines, vec![1]);
        assert_eq!(first.scanned_up_to, 3);

        // Append more lines and run an incremental scan starting at line 3.
        writer
            .append_bytes(b"[ACPI] Normal\r\n[PCIE] ERROR: Link down\r\n")
            .expect("append 2");
        writer.flush_and_publish().expect("flush 2");

        let delta = execute_search_scan(
            &store.search_snapshot(),
            &query,
            1,
            first.scanned_up_to,
            &cancel,
        );
        assert!(delta.incremental);
        assert_eq!(delta.matched_lines, vec![4]);
        assert_eq!(delta.scanned_up_to, 5);

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn highlight_ranges_returns_valid_utf8_boundaries() {
        let matcher = CompiledMatcher::compile(&SearchQuery {
            pattern: String::from("err"),
            use_regex: false,
            case_sensitive: false,
        })
        .expect("compile matcher");

        let text = "中文 ERROR 信息 err_code";
        let ranges = matcher.find_highlight_ranges(text);
        assert_eq!(ranges.len(), 2);
        assert_eq!(&text[ranges[0].clone()], "ERR");
        assert_eq!(&text[ranges[1].clone()], "err");
    }

    #[test]
    fn vim_search_direction_controls_n_and_shift_n_navigation() {
        let mut state = SearchState {
            direction: SearchDirection::Forward,
            matches: vec![10, 20, 30],
            active_cursor: Some(0),
            ..Default::default()
        };
        // Forward (`/`): `n` moves forward (10 -> 20 -> 30 -> 10), `N` moves backward.
        assert_eq!(state.step_vim(false), Some(20));
        assert_eq!(state.step_vim(false), Some(30));
        assert_eq!(state.step_vim(false), Some(10));
        assert_eq!(state.step_vim(true), Some(30));

        // Backward (`?`): `n` moves backward (30 -> 20 -> 10 -> 30), `N` moves forward.
        state.direction = SearchDirection::Backward;
        assert_eq!(state.step_vim(false), Some(20));
        assert_eq!(state.step_vim(false), Some(10));
        assert_eq!(state.step_vim(false), Some(30));
        assert_eq!(state.step_vim(true), Some(10));
    }

    #[test]
    fn hex_search_scans_across_rx_spans_wildcards_ascii_and_incremental_boundaries() {
        let path = temp_search_log("hex_spans");
        let (store, mut writer) =
            LogStore::create_disk(&path, "COM7", true).expect("create disk store");

        // Chunk 1 contains a newline (`0x0A`) in the middle of a binary frame `AA 55 0A 0D 01`
        // so `LogStore` splits it across two `RxSpan`s separated by `[HH:MM:SS.mmm] ` on disk,
        // plus an `[TX]` annotation line that must be invisible to pure wire RX search.
        writer
            .append_bytes(b"\x00\x11\xAA\x55\x0A\x0D\x01Hello_ERR_World\xAA\x99\x55\xAA")
            .expect("append 1");
        writer
            .append_annotation_line("[TX] >> AA 55 0A 0D 01 Hello_ERR")
            .expect("annotation");
        writer.flush_and_publish().expect("flush 1");

        let cancel = AtomicBool::new(false);
        let snap = store.search_snapshot();

        // 1. Exact HEX pattern spanning across `\n` / timestamp RxSpan boundary.
        let exact = execute_hex_search_scan(
            &snap,
            &HexSearchQuery {
                pattern: String::from("AA 55 0A 0D 01"),
                mode: HexSearchMode::Hex,
                case_sensitive: false,
            },
            1,
            0,
            0,
            0,
            &cancel,
        );
        assert!(exact.error.is_none());
        assert_eq!(exact.matched_offsets, vec![2]);
        assert_eq!(exact.match_len, 5);

        // 2. Wildcard HEX pattern (`AA ?? 55`) matches both `AA 55`? No, 3 bytes -> `AA 99 55` at offset 22.
        let wildcard = execute_hex_search_scan(
            &snap,
            &HexSearchQuery {
                pattern: String::from("AA ?? 55"),
                mode: HexSearchMode::Hex,
                case_sensitive: false,
            },
            2,
            0,
            0,
            0,
            &cancel,
        );
        assert!(wildcard.error.is_none());
        assert_eq!(wildcard.matched_offsets, vec![22]);

        // 3. Case-insensitive ASCII search matches `Hello_ERR` in pure RX and ignores `[TX]` annotation.
        let ascii_ci = execute_hex_search_scan(
            &snap,
            &HexSearchQuery {
                pattern: String::from("hello_err"),
                mode: HexSearchMode::Ascii,
                case_sensitive: false,
            },
            3,
            0,
            0,
            0,
            &cancel,
        );
        assert!(ascii_ci.error.is_none());
        assert_eq!(ascii_ci.matched_offsets, vec![7]);

        // 4. Incremental scan matches `AA 55` straddling the old tail (`0xAA` at offset 25) + newly appended `0x55`.
        let mut state = HexSearchState {
            query: HexSearchQuery {
                pattern: String::from("AA 55"),
                mode: HexSearchMode::Hex,
                case_sensitive: false,
            },
            ..Default::default()
        };
        let (gen1, c1) = state.begin_full_search();
        let r1 = execute_hex_search_scan(&snap, &state.query, gen1, 0, 0, 0, &c1);
        assert!(state.apply_result(r1));
        assert_eq!(state.matches, vec![2]);
        assert_eq!(state.scanned_up_to, 26);

        writer.append_bytes(b"\x55\x00\xAA\x55").expect("append 2");
        writer.flush_and_publish().expect("flush 2");

        let (gen2, start_off, min_off, existing, c2) = state
            .begin_incremental_search()
            .expect("incremental scan ready");
        let r2 = execute_hex_search_scan(
            &store.search_snapshot(),
            &state.query,
            gen2,
            start_off,
            min_off,
            existing,
            &c2,
        );
        assert!(state.apply_result(r2));
        // Offset 25 (`AA` from batch 1 + `55` from batch 2) and offset 28 (`AA 55` in batch 2).
        assert_eq!(state.matches, vec![2, 25, 28]);

        // 5. Cross-row highlight mask check (match at offset 14..18 straddles row 0 and row 1).
        state.matches = vec![14];
        state.match_len = 4;
        state.active_cursor = Some(0);
        state.jump_offset = Some(16);
        let row0 = state.row_highlights(0, 16);
        assert_eq!(row0[13], HexByteHighlight::None);
        assert_eq!(row0[14], HexByteHighlight::ActiveMatch);
        assert_eq!(row0[15], HexByteHighlight::ActiveMatch);
        let row1 = state.row_highlights(16, 16);
        assert_eq!(row1[0], HexByteHighlight::JumpTarget);
        assert_eq!(row1[1], HexByteHighlight::ActiveMatch);
        assert_eq!(row1[2], HexByteHighlight::None);

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn parses_hex_offset_jump_variants_and_rejects_invalid() {
        assert_eq!(parse_hex_offset_jump("1A0", None, 4096), Ok(0x1A0));
        assert_eq!(parse_hex_offset_jump("0x0000_0200", None, 4096), Ok(0x200));
        assert_eq!(parse_hex_offset_jump("@10h", None, 4096), Ok(0x10));
        assert_eq!(parse_hex_offset_jump("#1024", None, 4096), Ok(1024));
        assert_eq!(parse_hex_offset_jump("dec:416", None, 4096), Ok(416));
        assert_eq!(parse_hex_offset_jump("50%", None, 101), Ok(50));
        assert_eq!(parse_hex_offset_jump("100%", None, 101), Ok(100));
        assert_eq!(parse_hex_offset_jump("+0x20", Some(0x100), 4096), Ok(0x120));
        assert_eq!(parse_hex_offset_jump("-#16", Some(0x100), 4096), Ok(0xF0));
        assert!(parse_hex_offset_jump("150%", None, 100).is_err());
        assert!(parse_hex_offset_jump("xyz", None, 100).is_err());
        assert!(parse_hex_search_pattern("?? ??").is_err());
        assert!(parse_hex_search_pattern("AAA").is_err());
    }

    #[test]
    fn searches_log_and_hex_patterns_across_rotated_parts() {
        use crate::core::log_store::build_rotated_part_path;

        let path = std::env::temp_dir().join(format!(
            "baud_search_rotate_{}.log",
            std::process::id()
        ));
        let (store, mut writer) =
            LogStore::create_disk_with_rotation(&path, "COM9", true, 90).expect("create rotated");

        writer
            .append_bytes(b"PART1_ERROR: sensor_a=01 \xDE\xAD\xBE\xEF\r\n")
            .unwrap();
        writer
            .append_bytes(b"filler line padding 012345678901234567890123456789\r\n")
            .unwrap();
        writer
            .append_bytes(b"PART2_ERROR: sensor_b=02 \xDE\x42\xBE\xEF\r\n")
            .unwrap();
        writer
            .append_bytes(b"filler line padding 012345678901234567890123456789\r\n")
            .unwrap();
        writer
            .append_bytes(b"PART3_ERROR: sensor_c=03 \xDE\x99\xBE\xEF\r\n")
            .unwrap();
        writer.flush_and_publish().unwrap();

        let parts = store.part_count();
        assert!(parts >= 3, "expected >= 3 rotated parts, got {parts}");

        let snapshot = store.search_snapshot();
        let cancel = AtomicBool::new(false);

        // Log text search across all rotated parts.
        let log_res = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("_ERROR:"),
                use_regex: false,
                case_sensitive: true,
            },
            1,
            0,
            &cancel,
        );
        assert_eq!(log_res.matched_lines, vec![0, 2, 4]);

        // HEX wildcard search (`DE ?? BE EF`) across all rotated parts.
        let hex_res = execute_hex_search_scan(
            &snapshot,
            &HexSearchQuery {
                pattern: String::from("DE ?? BE EF"),
                mode: HexSearchMode::Hex,
                case_sensitive: false,
            },
            1,
            0,
            0,
            0,
            &cancel,
        );
        assert_eq!(
            hex_res.matched_offsets.len(),
            3,
            "HEX wildcard search must match across all rotated parts"
        );

        drop(writer);
        drop(store);
        for p in 1..=parts {
            let _ = std::fs::remove_file(build_rotated_part_path(&path, p));
        }
    }

    #[test]
    fn exclude_filter_projects_visible_rows_and_inverse_indices_in_log_time() {
        let mut state = SearchState::default();
        state.query.pattern = String::from("HEARTBEAT");
        state.filter_only = true;
        state.filter_invert = true;
        // Excluded (noisy) lines out of 10 total lines (0..10):
        // Remaining visible lines should be: [0, 3, 4, 6, 9].
        state.matches = vec![1, 2, 5, 7, 8];

        assert!(state.is_filter_active());
        assert!(state.is_exclude_filter_active());
        assert_eq!(state.visible_row_count(10), 5);

        let expected_visible = [0usize, 3, 4, 6, 9];
        for (vis_row, &expected_line) in expected_visible.iter().enumerate() {
            assert_eq!(
                state.log_line_for_display_row(vis_row, 10),
                Some(expected_line)
            );
            assert_eq!(
                state.display_row_for_log_line(expected_line, 10),
                Some(vis_row)
            );
        }
        assert_eq!(state.log_line_for_display_row(5, 10), None);
        for &hidden in &[1usize, 2, 5, 7, 8] {
            assert_eq!(state.display_row_for_log_line(hidden, 10), None);
        }

        // Edge case: all lines excluded -> 0 visible rows.
        state.matches = vec![0, 1, 2, 3];
        assert_eq!(state.visible_row_count(4), 0);
        assert_eq!(state.log_line_for_display_row(0, 4), None);

        // Edge case: 0 matches -> all lines remain visible 1:1.
        state.matches.clear();
        assert_eq!(state.visible_row_count(4), 4);
        assert_eq!(state.log_line_for_display_row(2, 4), Some(2));
        assert_eq!(state.display_row_for_log_line(2, 4), Some(2));

        // Edge case: include mode (`filter_invert = false`) maps directly through `matches`.
        state.filter_invert = false;
        state.matches = vec![1, 4, 8];
        assert!(!state.is_exclude_filter_active());
        assert_eq!(state.visible_row_count(10), 3);
        assert_eq!(state.log_line_for_display_row(1, 10), Some(4));
        assert_eq!(state.display_row_for_log_line(4, 10), Some(1));
        assert_eq!(state.display_row_for_log_line(3, 10), None);
    }

    #[test]
    fn disk_search_matches_sanitized_ansi_and_readline_backspace_lines() {
        let path = temp_search_log("ansi_backspace_search");
        let (store, mut writer) = LogStore::create_disk(&path, "COM10", false).unwrap();

        writer
            .append_bytes(
                b"[22:21:09.572] \x1b[?2004hroot@pi5:~# echo hello\r\n\
                  [22:21:14.286] \x1b[?2004hroot@pi5:~# eh\x08\x1b[Kcho jh\r\n\
                  [22:21:15.000] \x1b[32mec\x1b[0mho colored\r\n",
            )
            .unwrap();
        writer.flush_and_publish().unwrap();

        let snapshot = store.search_snapshot();
        let cancel = AtomicBool::new(false);

        let echo_res = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("echo"),
                use_regex: false,
                case_sensitive: false,
            },
            1,
            0,
            &cancel,
        );
        assert_eq!(
            echo_res.matched_lines,
            vec![0, 1, 2],
            "search must match both plain, backspaced (`eh\\x08\\x1b[Kcho`), and ANSI-colored lines"
        );

        // Invisible CSI escape parameters (`2004h`) must not produce false positives.
        let csi_res = execute_search_scan(
            &snapshot,
            &SearchQuery {
                pattern: String::from("2004h"),
                use_regex: false,
                case_sensitive: false,
            },
            2,
            0,
            &cancel,
        );
        assert!(csi_res.matched_lines.is_empty());

        drop(writer);
        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn hex_search_terminates_on_unreadable_rotated_part_and_rejects_oversized_pattern() {
        let oversized = "AA ".repeat(MAX_HEX_PATTERN_BYTES + 1);
        let err = CompiledHexPattern::compile(&HexSearchQuery {
            pattern: oversized,
            mode: HexSearchMode::Hex,
            case_sensitive: false,
        })
        .err()
        .expect("oversized HEX pattern must be rejected");
        assert!(err.contains("pattern too long"), "unexpected err: {err}");

        // Create a 2-part rotated disk log (> 256 KiB total so chunk overlap is retained),
        // then remove the second part file so `read_virtual_into` returns 0 mid-scan.
        let path = temp_search_log("hex_missing_part");
        let (store, mut writer) =
            LogStore::create_disk_with_rotation(&path, "COM11", false, 300 * 1024).unwrap();

        let mut part1_data = vec![0x11u8; 299 * 1024];
        part1_data[100..104].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        writer.append_bytes(&part1_data).unwrap();
        writer.flush_and_publish().unwrap();

        // Trigger rotation into `_part002.log`.
        writer.append_bytes(&vec![0x22u8; 32 * 1024]).unwrap();
        writer.flush_and_publish().unwrap();

        let part2_path = crate::core::log_store::build_rotated_part_path(&path, 2);
        assert!(part2_path.is_file(), "part 2 should exist after rotation");
        // Drop writer so Windows releases the file handle on `_part002.log` before deletion.
        drop(writer);
        std::fs::remove_file(&part2_path).expect("remove rotated part 2");

        let snapshot = store.search_snapshot();
        let cancel = AtomicBool::new(false);
        let res = execute_hex_search_scan(
            &snapshot,
            &HexSearchQuery {
                pattern: String::from("DE AD BE EF"),
                mode: HexSearchMode::Hex,
                case_sensitive: false,
            },
            1,
            0,
            0,
            0,
            &cancel,
        );
        assert!(res.error.is_none());
        assert_eq!(res.matched_offsets, vec![100]);

        drop(store);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn incremental_search_matches_keyword_split_across_flush_boundary() {
        let path = temp_search_log("incremental_split_boundary");
        let (store, mut writer) = LogStore::create_disk(&path, "COM12", false).unwrap();

        // Batch 1: complete line 0 + incomplete tail line 1 ("kernel pa").
        writer.append_bytes(b"boot ok\r\nkernel pa").unwrap();
        writer.flush_and_publish().unwrap();

        let mut state = SearchState::default();
        state.query.pattern = String::from("kernel panic");
        let (gen1, cancel) = state.begin_full_search();
        let first = execute_search_scan(&store.search_snapshot(), &state.query, gen1, 0, &cancel);
        assert!(state.apply_result(first));
        assert!(state.matches.is_empty());
        assert_eq!(state.scanned_up_to, 2);

        // Batch 2: completes line 1 without adding a new line index yet ("nic: fatal\r\n").
        writer.append_bytes(b"nic: fatal\r\n").unwrap();
        writer.flush_and_publish().unwrap();

        let (gen2, start_line, cancel2) = state
            .begin_incremental_search()
            .expect("incremental search should start");
        assert_eq!(start_line, 1, "must re-evaluate boundary line 1");
        let delta = execute_search_scan(
            &store.search_snapshot(),
            &state.query,
            gen2,
            start_line,
            &cancel2,
        );
        assert!(state.apply_result(delta));
        assert_eq!(state.matches, vec![1]);

        // Batch 3: adding line 2 must not duplicate line 1 in matches.
        writer.append_bytes(b"another kernel panic\r\n").unwrap();
        writer.flush_and_publish().unwrap();
        let (gen3, start3, cancel3) = state.begin_incremental_search().unwrap();
        let delta3 = execute_search_scan(
            &store.search_snapshot(),
            &state.query,
            gen3,
            start3,
            &cancel3,
        );
        assert!(state.apply_result(delta3));
        assert_eq!(state.matches, vec![1, 2]);

        drop(writer);
        drop(store);
        let _ = std::fs::remove_file(&path);
    }
}
