use std::fs::File;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_kit::SharedString;
use memchr::memmem;
use memmap2::Mmap;
use regex::bytes::{Regex, RegexBuilder};

use crate::core::log_store::{LogSearchSnapshot, read_exact_at};
use crate::core::terminal::SharedTerminal;

/// Maximum bytes inspected per single line during search (guards against binary blobs).
const MAX_SEARCH_LINE_BYTES: usize = 16 * 1024;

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
        LogSearchSnapshot::Disk { path, index } => {
            scan_disk(path, index, start_line, &matcher, cancel)
        }
    };

    SearchScanResult {
        generation,
        incremental,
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
        matched_lines,
        scanned_up_to: total,
        elapsed_ms: started.elapsed().as_millis() as u64,
        cancelled: cancel.load(Ordering::Relaxed),
        error: None,
    }
}

fn scan_disk(
    path: &std::path::Path,
    index: &std::sync::RwLock<crate::core::log_store::LineIndex>,
    start_line: usize,
    matcher: &CompiledMatcher,
    cancel: &AtomicBool,
) -> (Vec<usize>, usize, bool) {
    // Copy only the u64 byte offsets for the range to scan so we hold the read lock briefly.
    let (flushed_bytes, offsets_slice, visible_total): (u64, Vec<u64>, usize) = {
        let guard = index.read().expect("line index lock poisoned");
        let total = guard
            .line_offsets
            .len()
            .saturating_sub(guard.view_start_line);
        if start_line >= total {
            return (Vec::new(), total, false);
        }
        let raw_start = guard.view_start_line + start_line;
        let raw_end = guard.line_offsets.len();
        (
            guard.flushed_bytes,
            guard.line_offsets[raw_start..raw_end].to_vec(),
            total,
        )
    };

    let Ok(file) = File::open(path) else {
        return (Vec::new(), visible_total, false);
    };

    // SAFETY: Baud `.log` files are strictly append-only (never truncated while open),
    // and every slice access is bounded by `mmap.len().min(flushed_bytes)`.
    let mmap = if flushed_bytes > 0 {
        unsafe { Mmap::map(&file).ok() }
    } else {
        None
    };

    let mut matches = Vec::new();
    let mut scratch = Vec::new();
    let mapped_slice = mmap.as_deref();
    let count = offsets_slice.len();

    for rel_idx in 0..count {
        if rel_idx.is_multiple_of(CANCEL_CHECK_INTERVAL) && cancel.load(Ordering::Relaxed) {
            return (matches, start_line + rel_idx, true);
        }

        let start_off = offsets_slice[rel_idx];
        let end_off = offsets_slice
            .get(rel_idx + 1)
            .copied()
            .unwrap_or(flushed_bytes);
        let raw_len = end_off.saturating_sub(start_off);
        if raw_len == 0 {
            continue;
        }
        let read_len = raw_len.min(MAX_SEARCH_LINE_BYTES as u64) as usize;
        let slice_end = start_off.saturating_add(read_len as u64);

        let line_bytes: &[u8] = if let Some(map) = mapped_slice
            && slice_end <= map.len() as u64
        {
            &map[start_off as usize..slice_end as usize]
        } else {
            scratch.resize(read_len, 0);
            match read_exact_at(&file, start_off, &mut scratch) {
                Ok(n) => &scratch[..n],
                Err(_) => continue,
            }
        };

        // Strip trailing line break and optional `[HH:MM:SS.mmm] ` prefix so users searching
        // line content don't get false positives from timestamp digits unless intended.
        let trimmed = line_bytes.strip_suffix(b"\n").unwrap_or(line_bytes);
        let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);
        let body = strip_timestamp_prefix_bytes(trimmed);

        if matcher.is_match(body) {
            matches.push(start_line + rel_idx);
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

    /// Prepare an incremental tail scan from `self.scanned_up_to` without dropping existing matches.
    pub fn begin_incremental_search(&mut self) -> Option<(u64, usize, Arc<AtomicBool>)> {
        if self.query.is_empty() || self.compiled.is_none() || self.searching {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(Arc::clone(&cancel));
        self.searching = true;
        Some((self.generation, self.scanned_up_to, cancel))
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
            self.matches.extend_from_slice(&result.matched_lines);
        } else {
            self.matches = result.matched_lines;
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

    /// Returns `true` when Filter View mode should display only `self.matches`.
    #[inline]
    pub fn is_filter_active(&self) -> bool {
        self.filter_only && !self.query.is_empty() && self.error.is_none()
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
}
