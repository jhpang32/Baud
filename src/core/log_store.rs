use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context as _, Result};
use chrono::Local;
use gpui_kit::SharedString;
use memmap2::Mmap;

/// Maximum bytes decoded for a single rendered row to prevent a corrupted
/// newline-free binary stream from spiking UI memory or text layout time.
/// Full raw bytes are always preserved intact on disk.
const MAX_RENDER_LINE_BYTES: usize = 4096;

/// Minimum file growth before refreshing the read-only `Mmap` window.
/// Bytes beyond the current mapping (the hot growing tail) are served via
/// positional `seek_read` / `read_at` to avoid kernel mmap churn on every batch.
const MMAP_REMAP_THRESHOLD_BYTES: u64 = 64 * 1024;

/// Log severity level derived on demand when reading a visible viewport line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Info,
    Warn,
    Error,
    Debug,
}

/// A single materialized log row for rendering in the visible viewport.
///
/// Only rows within the active `uniform_list` viewport `Range<usize>` are ever
/// materialized; full logs are never stored as `Vec<String>` in RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub index: usize,
    pub timestamp: SharedString,
    pub channel: SharedString,
    pub level: LogLevel,
    pub text: SharedString,
}

/// Shared in-memory line-offset index for a disk-backed `.log` file.
///
/// Stores strictly `Vec<u64>` byte offsets (8 bytes per line -> ~8 MB per 1M lines)
/// and the committed file byte length, never full line strings.
#[derive(Debug, Default)]
pub(crate) struct LineIndex {
    /// `line_offsets[i]` is the starting byte offset in the `.log` file for 0-based line `i`.
    pub(crate) line_offsets: Vec<u64>,
    /// Total bytes flushed and safely readable from the `.log` file.
    pub(crate) flushed_bytes: u64,
    /// Soft-clear watermark: lines before this index are hidden from the UI while kept on disk.
    pub(crate) view_start_line: usize,
}

/// Lightweight, `Send + 'static` handle passed to the background search thread
/// so regex/keyword scans never run on the GPUI UI thread and never copy full logs.
#[derive(Debug, Clone)]
pub enum LogSearchSnapshot {
    Empty,
    Disk {
        path: PathBuf,
        index: Arc<RwLock<LineIndex>>,
    },
}

impl LogSearchSnapshot {
    /// Current number of visible lines in this snapshot.
    pub fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Disk { index, .. } => {
                let guard = index.read().expect("line index lock poisoned");
                guard
                    .line_offsets
                    .len()
                    .saturating_sub(guard.view_start_line)
            }
        }
    }
}

/// Background-thread append-only writer for a timestamped `.log` file.
///
/// Owned exclusively by the serial OS worker thread so disk I/O
/// never contends with or blocks the GPUI main thread.
pub struct DiskLogWriter {
    writer: BufWriter<File>,
    index: Arc<RwLock<LineIndex>>,
    path: PathBuf,
    timestamp_prefix: bool,
    at_line_start: bool,
    written_bytes: u64,
    pending_offsets: Vec<u64>,
    pending_lines_added: usize,
    pending_bytes_added: u64,
}

impl DiskLogWriter {
    /// Append raw incoming serial bytes into the buffered `.log` file and stage new line offsets.
    ///
    /// Call [`Self::flush_and_publish`] periodically (every 16–33ms) to make newly written lines
    /// visible to the UI reader with minimal syscalls and lock acquisitions.
    pub fn append_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }

        let mut cursor = 0usize;
        while cursor < bytes.len() {
            if self.at_line_start {
                self.pending_offsets.push(self.written_bytes);
                self.pending_lines_added += 1;
                self.at_line_start = false;

                if self.timestamp_prefix {
                    let prefix = format!("[{}] ", Local::now().format("%H:%M:%S%.3f"));
                    let prefix_bytes = prefix.as_bytes();
                    self.writer.write_all(prefix_bytes)?;
                    let len = prefix_bytes.len() as u64;
                    self.written_bytes += len;
                    self.pending_bytes_added += len;
                }
            }

            let slice = &bytes[cursor..];
            if let Some(nl_rel) = memchr::memchr(b'\n', slice) {
                let segment = &slice[..=nl_rel];
                self.writer.write_all(segment)?;
                let len = segment.len() as u64;
                self.written_bytes += len;
                self.pending_bytes_added += len;
                cursor += nl_rel + 1;
                self.at_line_start = true;
            } else {
                self.writer.write_all(slice)?;
                let len = slice.len() as u64;
                self.written_bytes += len;
                self.pending_bytes_added += len;
                break;
            }
        }

        Ok(())
    }

    /// Toggle whether subsequent newly-started lines are prefixed with `[HH:MM:SS.mmm] `.
    pub fn set_timestamp_prefix(&mut self, enabled: bool) {
        self.timestamp_prefix = enabled;
    }

    /// Returns `true` if bytes have been staged since the last flush.
    #[inline]
    pub fn has_pending(&self) -> bool {
        self.pending_bytes_added > 0 || !self.pending_offsets.is_empty()
    }

    /// Flush buffered bytes to the OS page cache and publish new line offsets to the reader.
    ///
    /// Returns `(total_visible_lines, total_flushed_bytes, delta_lines, delta_bytes)`.
    pub fn flush_and_publish(&mut self) -> Result<(usize, u64, usize, u64)> {
        if !self.has_pending() {
            let guard = self.index.read().expect("line index lock poisoned");
            let visible = guard
                .line_offsets
                .len()
                .saturating_sub(guard.view_start_line);
            return Ok((visible, guard.flushed_bytes, 0, 0));
        }

        self.writer.flush()?;

        let delta_lines = self.pending_lines_added;
        let delta_bytes = self.pending_bytes_added;
        self.pending_lines_added = 0;
        self.pending_bytes_added = 0;

        let mut guard = self.index.write().expect("line index lock poisoned");
        guard.line_offsets.extend_from_slice(&self.pending_offsets);
        self.pending_offsets.clear();
        guard.flushed_bytes = self.written_bytes;
        let visible = guard
            .line_offsets
            .len()
            .saturating_sub(guard.view_start_line);
        let flushed = guard.flushed_bytes;
        Ok((visible, flushed, delta_lines, delta_bytes))
    }

    /// Path to the backing `.log` file on disk.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Read-only mmap + positional tail reader for a disk-backed `.log` file.
#[derive(Debug)]
struct DiskLogReader {
    path: PathBuf,
    channel: SharedString,
    read_file: File,
    index: Arc<RwLock<LineIndex>>,
    mmap: Mutex<Option<Mmap>>,
}

impl DiskLogReader {
    fn len(&self) -> usize {
        let guard = self.index.read().expect("line index lock poisoned");
        guard
            .line_offsets
            .len()
            .saturating_sub(guard.view_start_line)
    }

    fn total_bytes(&self) -> u64 {
        self.index
            .read()
            .expect("line index lock poisoned")
            .flushed_bytes
    }

    fn clear_view(&self) {
        let mut guard = self.index.write().expect("line index lock poisoned");
        guard.view_start_line = guard.line_offsets.len();
    }

    fn ensure_mmap_fresh(&self, flushed_bytes: u64) {
        if flushed_bytes == 0 {
            return;
        }
        let mut mmap_guard = self.mmap.lock().expect("mmap lock poisoned");
        let mapped_len = mmap_guard.as_ref().map_or(0u64, |m| m.len() as u64);
        if flushed_bytes >= mapped_len.saturating_add(MMAP_REMAP_THRESHOLD_BYTES)
            || (mapped_len == 0 && flushed_bytes > 0)
        {
            // SAFETY: Baud log files are strictly append-only (never truncated while mapped),
            // and all reads slice strictly within `0..mmap.len().min(flushed_bytes)`.
            if let Ok(new_map) = unsafe { Mmap::map(&self.read_file) } {
                *mmap_guard = Some(new_map);
            }
        }
    }

    fn read_range(&self, range: Range<usize>) -> Vec<LogLine> {
        let (flushed_bytes, spans): (u64, Vec<(usize, u64, u64)>) = {
            let guard = self.index.read().expect("line index lock poisoned");
            let visible_total = guard
                .line_offsets
                .len()
                .saturating_sub(guard.view_start_line);
            if range.start >= visible_total || range.start >= range.end {
                return Vec::new();
            }
            let end = range.end.min(visible_total);
            let mut spans = Vec::with_capacity(end - range.start);
            for vis_idx in range.start..end {
                let raw_idx = guard.view_start_line + vis_idx;
                let start_off = guard.line_offsets[raw_idx];
                let end_off = guard
                    .line_offsets
                    .get(raw_idx + 1)
                    .copied()
                    .unwrap_or(guard.flushed_bytes);
                spans.push((vis_idx, start_off, end_off));
            }
            (guard.flushed_bytes, spans)
        };

        if spans.is_empty() {
            return Vec::new();
        }

        self.ensure_mmap_fresh(flushed_bytes);
        let mmap_guard = self.mmap.lock().expect("mmap lock poisoned");
        let mapped_slice: Option<&[u8]> = mmap_guard.as_deref();

        let mut rows = Vec::with_capacity(spans.len());
        let mut scratch = Vec::new();

        for (vis_idx, start_off, end_off) in spans {
            let raw_len = end_off.saturating_sub(start_off);
            let truncated = raw_len > MAX_RENDER_LINE_BYTES as u64;
            let read_len = raw_len.min(MAX_RENDER_LINE_BYTES as u64) as usize;
            let slice_end = start_off.saturating_add(read_len as u64);

            let line_bytes: &[u8] = if let Some(map) = mapped_slice
                && slice_end <= map.len() as u64
            {
                &map[start_off as usize..slice_end as usize]
            } else {
                scratch.resize(read_len, 0);
                match read_exact_at(&self.read_file, start_off, &mut scratch) {
                    Ok(n) => &scratch[..n],
                    Err(_) => &[],
                }
            };

            rows.push(decode_disk_line(
                vis_idx,
                self.channel.clone(),
                line_bytes,
                truncated,
            ));
        }

        rows
    }
}

/// Storage backend for [`LogStore`].
#[derive(Debug)]
enum LogBackend {
    /// Unconnected idle session with zero allocated log storage.
    Empty,
    /// Append-only disk `.log` file backed by `Vec<u64>` offsets + `memmap2`.
    Disk(DiskLogReader),
}

/// Append-only log store designed for O(1) viewport reads and flat RAM usage.
#[derive(Debug)]
pub struct LogStore {
    backend: LogBackend,
}

impl LogStore {
    /// Create an empty idle log store before connecting to a serial port.
    pub fn empty() -> Self {
        Self {
            backend: LogBackend::Empty,
        }
    }

    /// Create a disk-backed log store and its companion background [`DiskLogWriter`].
    ///
    /// Creates parent directories automatically and opens separate writer/reader handles so
    /// the OS serial thread can flush via `BufWriter` while the UI reads via `memmap2`.
    pub fn create_disk(
        path: impl Into<PathBuf>,
        channel: impl Into<SharedString>,
        timestamp_prefix: bool,
    ) -> Result<(Self, DiskLogWriter)> {
        let path = path.into();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create log directory {}", parent.display()))?;
        }

        let write_file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .with_context(|| format!("failed to create log file {}", path.display()))?;

        let read_file = File::open(&path)
            .with_context(|| format!("failed to open log file for reading {}", path.display()))?;

        let index = Arc::new(RwLock::new(LineIndex::default()));

        let writer = DiskLogWriter {
            writer: BufWriter::with_capacity(64 * 1024, write_file),
            index: Arc::clone(&index),
            path: path.clone(),
            timestamp_prefix,
            at_line_start: true,
            written_bytes: 0,
            pending_offsets: Vec::with_capacity(256),
            pending_lines_added: 0,
            pending_bytes_added: 0,
        };

        let reader = DiskLogReader {
            path,
            channel: channel.into(),
            read_file,
            index,
            mmap: Mutex::new(None),
        };

        Ok((
            Self {
                backend: LogBackend::Disk(reader),
            },
            writer,
        ))
    }

    /// Build a sanitized timestamped `.log` file path under `log_dir` (e.g. `logs/COM3_20261214_204500.log`).
    pub fn build_timestamped_log_path(log_dir: &Path, port_label: &str) -> PathBuf {
        let sanitized: String = port_label
            .chars()
            .take(24)
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let stem = sanitized.trim_matches('_');
        let stem = if stem.is_empty() { "serial" } else { stem };
        let ts = Local::now().format("%Y%m%d_%H%M%S");
        log_dir.join(format!("{stem}_{ts}.log"))
    }

    /// Total number of visible indexed log lines available.
    #[inline]
    pub fn len(&self) -> usize {
        match &self.backend {
            LogBackend::Empty => 0,
            LogBackend::Disk(reader) => reader.len(),
        }
    }

    /// Returns `true` if no log lines are currently visible.
    #[allow(dead_code)]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Exact flushed byte size on disk.
    #[inline]
    pub fn total_bytes(&self) -> u64 {
        match &self.backend {
            LogBackend::Empty => 0,
            LogBackend::Disk(reader) => reader.total_bytes(),
        }
    }

    /// Path of the backing `.log` file if connected / previously captured.
    pub fn file_path(&self) -> Option<&Path> {
        match &self.backend {
            LogBackend::Empty => None,
            LogBackend::Disk(reader) => Some(&reader.path),
        }
    }

    /// Human-readable description of the active backend source.
    pub fn source_label(&self) -> SharedString {
        match &self.backend {
            LogBackend::Empty => SharedString::new_static("Idle"),
            LogBackend::Disk(reader) => {
                let name = reader
                    .path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("capture.log");
                SharedString::from(format!("Disk mmap · {name}"))
            }
        }
    }

    /// Clear visible lines in the UI.
    ///
    /// For disk-backed logs, this advances the view watermark in O(1) without truncating
    /// or losing any captured bytes on disk.
    pub fn clear(&mut self) {
        if let LogBackend::Disk(reader) = &mut self.backend {
            reader.clear_view();
        }
    }

    /// Materialize a single log line by 0-based visible index, or `None` if out of bounds.
    pub fn get_line(&self, index: usize) -> Option<LogLine> {
        match &self.backend {
            LogBackend::Empty => None,
            LogBackend::Disk(reader) => reader.read_range(index..index.saturating_add(1)).pop(),
        }
    }

    /// Produce a lightweight, thread-safe snapshot handle for background searching.
    pub fn search_snapshot(&self) -> LogSearchSnapshot {
        match &self.backend {
            LogBackend::Empty => LogSearchSnapshot::Empty,
            LogBackend::Disk(reader) => LogSearchSnapshot::Disk {
                path: reader.path.clone(),
                index: Arc::clone(&reader.index),
            },
        }
    }

    /// Read only the requested viewport `range` on demand (clamped safely to `0..self.len()`).
    pub fn read_range(&self, range: Range<usize>) -> Vec<LogLine> {
        match &self.backend {
            LogBackend::Empty => Vec::new(),
            LogBackend::Disk(reader) => reader.read_range(range),
        }
    }
}

pub(crate) fn read_exact_at(file: &File, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut total = 0;
        while total < buf.len() {
            let n = file.seek_read(&mut buf[total..], offset + total as u64)?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        let mut total = 0;
        while total < buf.len() {
            let n = file.read_at(&mut buf[total..], offset + total as u64)?;
            if n == 0 {
                break;
            }
            total += n;
        }
        Ok(total)
    }
}

fn decode_disk_line(
    index: usize,
    channel: SharedString,
    raw: &[u8],
    truncated: bool,
) -> LogLine {
    // Strip trailing `\r\n` or `\n` cleanly before decoding.
    let trimmed = raw.strip_suffix(b"\n").unwrap_or(raw);
    let trimmed = trimmed.strip_suffix(b"\r").unwrap_or(trimmed);

    let decoded = String::from_utf8_lossy(trimmed);
    let (timestamp, body) = split_leading_timestamp(&decoded);
    let level = infer_log_level(body);

    let text = if truncated {
        SharedString::from(format!("{body} … [line truncated]"))
    } else {
        SharedString::from(body.to_owned())
    };

    LogLine {
        index,
        timestamp,
        channel,
        level,
        text,
    }
}

/// Parse an optional leading `[HH:MM:SS.mmm] ` prefix produced by [`DiskLogWriter`].
fn split_leading_timestamp(line: &str) -> (SharedString, &str) {
    let bytes = line.as_bytes();
    // Exact format: `[HH:MM:SS.mmm] ` -> 15 bytes.
    if bytes.len() >= 15
        && bytes[0] == b'['
        && bytes[3] == b':'
        && bytes[6] == b':'
        && bytes[9] == b'.'
        && bytes[13] == b']'
        && bytes[14] == b' '
    {
        let ts = &line[1..13];
        let body = &line[15..];
        return (SharedString::from(ts.to_owned()), body);
    }

    (SharedString::new_static("--:--:--.---"), line)
}

/// Longest-first BIOS / UEFI / EDK2 / MRC / FSP error tokens & phrases (ASCII case-insensitive).
const BIOS_ERROR_PATTERNS: &[&str] = &[
    "signature verification failed",
    "all methods failed",
    "incompatible version",
    "general protection",
    "security violation",
    "assert_efi_error",
    "compromised data",
    "volume corrupted",
    "out of resources",
    "invalid parameter",
    "checksum mismatch",
    "invalid language",
    "bad buffer size",
    "write protected",
    "checksum error",
    "protocol error",
    "machine check",
    "cpu exception",
    "violates spec",
    "access denied",
    "device error",
    "crc mismatch",
    "bad checksum",
    "out of range",
    "null pointer",
    "volume full",
    "cpudeadloop",
    "page fault",
    "load error",
    "icmp error",
    "tftp error",
    "http error",
    "underflow",
    "corrupted",
    "exception",
    "crc error",
    "timed out",
    "unable to",
    "critical",
    "deadloop",
    "overflow",
    "time out",
    "timeout",
    "aborted",
    "corrupt",
    "failure",
    "invalid",
    "bad crc",
    "is null",
    "assert",
    "failed",
    "errors",
    "halted",
    "fatal",
    "panic",
    "abort",
    "error",
    "crash",
    "stuck",
    "crit",
    "fail",
    "hang",
    "err",
];

/// Longest-first BIOS / UEFI / EDK2 / MRC / HECI warning tokens & phrases (ASCII case-insensitive).
const BIOS_WARN_PATTERNS: &[&str] = &[
    "warning buffer too small",
    "warning reset required",
    "warning delete failure",
    "warning write failure",
    "warning unknown glyph",
    "warning file system",
    "warning stale data",
    "lockui has changed",
    "unexpected status",
    "buffer too small",
    "already started",
    "not within spec",
    "reset required",
    "uninitialized",
    "not supported",
    "end of media",
    "falling back",
    "not started",
    "no response",
    "approaching",
    "unsupported",
    "deprecated",
    "stale data",
    "unexpected",
    "saturated",
    "truncated",
    "too small",
    "not found",
    "not ready",
    "not clean",
    "warnings",
    "advisory",
    "conflict",
    "dropping",
    "exceeded",
    "fallback",
    "mismatch",
    "retrying",
    "no match",
    "no media",
    "caution",
    "missing",
    "trimmed",
    "warning",
    "cannot",
    "exceed",
    "can't",
    "retry",
    "warn",
    "wrn",
];

fn infer_log_level(text: &str) -> LogLevel {
    if !find_pattern_spans(text, BIOS_ERROR_PATTERNS, true).is_empty() {
        LogLevel::Error
    } else if !find_pattern_spans(text, BIOS_WARN_PATTERNS, false).is_empty() {
        LogLevel::Warn
    } else if contains_word_ignore_case(text, "debug")
        || contains_ascii_ignore_case(text, "[POST]")
        || contains_ascii_ignore_case(text, "dbus-sensors")
        || contains_ascii_ignore_case(text, "systemd-journald")
    {
        LogLevel::Debug
    } else {
        LogLevel::Info
    }
}

/// Find sorted, non-overlapping UTF-8 byte ranges of BIOS error/warning keywords in a visible
/// log row for inline syntax highlighting.
pub fn find_level_highlight_spans(text: &str, level: LogLevel) -> Vec<Range<usize>> {
    match level {
        LogLevel::Error => find_pattern_spans(text, BIOS_ERROR_PATTERNS, true),
        LogLevel::Warn => find_pattern_spans(text, BIOS_WARN_PATTERNS, false),
        LogLevel::Info | LogLevel::Debug => Vec::new(),
    }
}

fn find_pattern_spans(
    text: &str,
    patterns: &[&str],
    suppress_benign_error: bool,
) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut spans: Vec<Range<usize>> = Vec::new();
    let mut pos = 0usize;

    while pos < len {
        // Only start a match at a word boundary (or start of string).
        if pos > 0 && is_word_byte(bytes[pos - 1]) {
            pos += 1;
            continue;
        }

        let mut matched: Option<(&str, usize)> = None;
        for &pat in patterns {
            let plen = pat.len();
            if pos + plen > len {
                continue;
            }
            let end = pos + plen;
            if end < len && is_word_byte(bytes[end]) {
                continue;
            }
            if bytes[pos..end].eq_ignore_ascii_case(pat.as_bytes()) {
                matched = Some((pat, end));
                break;
            }
        }

        if let Some((pat, end)) = matched {
            let suppressed = suppress_benign_error
                && is_suppressible_error_token(pat)
                && is_benign_error_occurrence(text, pos, end);
            if !suppressed && text.is_char_boundary(pos) && text.is_char_boundary(end) {
                spans.push(pos..end);
                if spans.len() >= 24 {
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
    matches!(pat, "error" | "errors" | "err" | "fail" | "failed")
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

    let mut rest = text[end..].trim_start_matches([' ', '\t']);
    // Allow one optional qualifier word like `Count`, `Cnt`, `Status`, `Code`, `Flag`, `Mask`.
    if let Some((word, after_word)) = leading_word(rest)
        && (word.eq_ignore_ascii_case("count")
            || word.eq_ignore_ascii_case("cnt")
            || word.eq_ignore_ascii_case("status")
            || word.eq_ignore_ascii_case("code")
            || word.eq_ignore_ascii_case("flag")
            || word.eq_ignore_ascii_case("mask"))
    {
        rest = after_word.trim_start_matches([' ', '\t']);
    }

    let Some(after_sep) = rest.strip_prefix('=').or_else(|| rest.strip_prefix(':')) else {
        return false;
    };
    let val_str = after_sep.trim_start_matches([' ', '\t']);
    if let Some((val, _)) = leading_word(val_str) {
        if val.eq_ignore_ascii_case("success")
            || val.eq_ignore_ascii_case("none")
            || val.eq_ignore_ascii_case("ok")
        {
            return true;
        }
        let hex_or_dec = val
            .strip_prefix("0x")
            .or_else(|| val.strip_prefix("0X"))
            .unwrap_or(val);
        if !hex_or_dec.is_empty() && hex_or_dec.bytes().all(|b| b == b'0') {
            return true;
        }
    }
    false
}

fn trailing_word(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    let end = bytes.len();
    if end == 0 || !is_word_byte(bytes[end - 1]) {
        return None;
    }
    let mut start = end;
    while start > 0 && is_word_byte(bytes[start - 1]) {
        start -= 1;
    }
    Some(&s[start..end])
}

fn leading_word(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    if bytes.is_empty() || !is_word_byte(bytes[0]) {
        return None;
    }
    let mut end = 0;
    while end < bytes.len() && is_word_byte(bytes[end]) {
        end += 1;
    }
    Some((&s[..end], &s[end..]))
}

fn contains_word_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    for pos in 0..=(h.len() - n.len()) {
        if pos > 0 && is_word_byte(h[pos - 1]) {
            continue;
        }
        let end = pos + n.len();
        if end < h.len() && is_word_byte(h[end]) {
            continue;
        }
        if h[pos..end].eq_ignore_ascii_case(n) {
            return true;
        }
    }
    false
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || h.len() < n.len() {
        return false;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_log_path(name: &str) -> PathBuf {
        let seq = TEST_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join("baud_unit_tests")
            .join(format!("{name}_{}_{seq}.log", std::process::id()))
    }

    #[test]
    fn empty_store_has_zero_len_and_safe_reads() {
        let mut store = LogStore::empty();
        assert_eq!(store.len(), 0);
        assert!(store.is_empty());
        assert_eq!(store.total_bytes(), 0);
        assert!(store.file_path().is_none());
        assert!(store.get_line(0).is_none());
        assert!(store.read_range(0..50).is_empty());
        store.clear();
        assert_eq!(store.search_snapshot().len(), 0);
    }

    #[test]
    fn disk_store_indexes_partial_lines_and_crlf() {
        let path = temp_log_path("partial_crlf");
        let (store, mut writer) = LogStore::create_disk(&path, "COM3", true).expect("create disk");

        // Send a partial line without newline first.
        writer.append_bytes(b"[PEI] Booting ").expect("append part 1");
        writer.flush_and_publish().expect("flush 1");
        assert_eq!(store.len(), 1);
        assert_eq!(
            store.get_line(0).expect("line 0").text.as_ref(),
            "[PEI] Booting "
        );

        // Complete the first line and start a second line with CRLF + third line.
        writer
            .append_bytes(b"stage 1\r\n[MRC] ERROR: ECC fail\r\n[DXE] Ready\n")
            .expect("append part 2");
        writer.flush_and_publish().expect("flush 2");

        assert_eq!(store.len(), 3);
        let rows = store.read_range(0..10);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].text.as_ref(), "[PEI] Booting stage 1");
        assert_ne!(rows[0].timestamp.as_ref(), "--:--:--.---");
        assert_eq!(rows[1].text.as_ref(), "[MRC] ERROR: ECC fail");
        assert_eq!(rows[1].level, LogLevel::Error);
        assert_eq!(rows[2].text.as_ref(), "[DXE] Ready");
        assert_eq!(rows[2].channel.as_ref(), "COM3");
        assert!(store.read_range(10..20).is_empty());

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn disk_store_handles_split_and_invalid_utf8_safely() {
        let path = temp_log_path("utf8_split");
        let (store, mut writer) = LogStore::create_disk(&path, "BIOS", false).expect("create disk");

        // Split a 3-byte UTF-8 Chinese character ("测" = [0xE6, 0xB5, 0x8B]) across two appends.
        writer.append_bytes(&[b'A', 0xE6, 0xB5]).expect("append split 1");
        writer.flush_and_publish().expect("flush split 1");
        // Must decode cleanly with replacement char while incomplete (never panic).
        let incomplete = store.get_line(0).expect("incomplete utf8 line");
        assert!(incomplete.text.starts_with('A'));

        // Finish the UTF-8 sequence and append a line containing invalid raw bytes.
        writer
            .append_bytes(&[0x8B, b'\n', b'B', 0xFF, 0xFE, b'C', b'\n'])
            .expect("append split 2");
        writer.flush_and_publish().expect("flush split 2");

        let rows = store.read_range(0..2);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text.as_ref(), "A测");
        assert_eq!(rows[0].timestamp.as_ref(), "--:--:--.---");
        assert!(rows[1].text.starts_with('B'));
        assert!(rows[1].text.ends_with('C'));
        assert!(rows[1].text.contains('\u{FFFD}'));

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn disk_store_mmap_remap_and_tail_reads_beyond_threshold() {
        let path = temp_log_path("mmap_large");
        let (mut store, mut writer) =
            LogStore::create_disk(&path, "EC", true).expect("create disk");

        // Write > 100 KiB (well past MMAP_REMAP_THRESHOLD_BYTES = 64 KiB).
        for i in 0..2_000usize {
            let line = format!("[THERM] sample={i:05} CPU=55.0C VRM=48.0C FAN=4200RPM\r\n");
            writer.append_bytes(line.as_bytes()).expect("append");
        }
        writer.flush_and_publish().expect("flush bulk");
        assert_eq!(store.len(), 2_000);
        assert!(store.total_bytes() > MMAP_REMAP_THRESHOLD_BYTES);

        // Read historical range (triggers mmap) and append a small hot tail beyond mmap_len.
        let early = store.read_range(10..15);
        assert_eq!(early.len(), 5);
        assert!(early[0].text.contains("sample=00010"));

        writer
            .append_bytes(b"[THERM] tail_after_mmap_marker\n")
            .expect("append tail");
        writer.flush_and_publish().expect("flush tail");
        assert_eq!(store.len(), 2_001);

        let tail = store.get_line(2_000).expect("tail line");
        assert_eq!(tail.text.as_ref(), "[THERM] tail_after_mmap_marker");

        // Soft clear hides old rows without truncating file on disk.
        let bytes_before_clear = store.total_bytes();
        store.clear();
        assert_eq!(store.len(), 0);
        assert_eq!(store.total_bytes(), bytes_before_clear);

        writer
            .append_bytes(b"[THERM] after_clear_line\n")
            .expect("append post-clear");
        writer.flush_and_publish().expect("flush post-clear");
        assert_eq!(store.len(), 1);
        assert_eq!(
            store.get_line(0).expect("post-clear line").text.as_ref(),
            "[THERM] after_clear_line"
        );

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn classifies_bios_errors_warnings_and_avoids_false_positives() {
        // Real BIOS / EDK2 / MRC error lines
        for line in [
            "FlashDeviceSmm: Static table Init failed (Not Found)",
            "SFDP: Invalid parameter - SpiProtocol=0",
            "Fvb: FV header @ 0xffe00000 invalid",
            "BDAT Schema HOB Pointer is NULL!",
            "ERROR: SaGvRegSave overflow!",
            "COMP DCC Timeout!",
            "SetupEntry: Failed to install protocols - Out of Resources",
            "Status = Time out",
            "ASSERT_EFI_ERROR (Status = Device Error)",
            "EhciSmiCallback: host system error occurred",
            "Error Count  : 3",
        ] {
            assert_eq!(
                infer_log_level(line),
                LogLevel::Error,
                "expected Error for: {line}"
            );
            assert!(
                !find_level_highlight_spans(line, LogLevel::Error).is_empty(),
                "expected error highlight spans for: {line}"
            );
        }

        // Real BIOS / HECI / MRC warning lines
        for line in [
            "[HECI2] Function is disabled, cannot save BAR addresses",
            "[HECI2] Function is disabled, can't set D0I3 bit!",
            "BIOS verify: mismatch at 0x00100000, retrying program once",
            "MemoryDebugLog: Buffer full, dropping log (size=128)",
            "Driver image is not found",
            "XhcInitializeEndpointContext: Unsupported ISO EP found",
            "WARNING: Unknown CPU stepping, using MRC for last known step",
            "Unexpected Status: SPI controller configuration Registers Unlocked",
            "DXE buffer too small for PEI log",
        ] {
            assert_eq!(
                infer_log_level(line),
                LogLevel::Warn,
                "expected Warn for: {line}"
            );
            assert!(
                !find_level_highlight_spans(line, LogLevel::Warn).is_empty(),
                "expected warn highlight spans for: {line}"
            );
        }

        // Healthy BIOS lines that must NOT be misclassified as Error/Warn
        for line in [
            "[HECI1] Setting D0I3 bit",
            "[HECI1] D0I3C register = 00000015",
            "MeDeviceInit [HECI2] H: 00000000, L: FE600000",
            "Error Count  : 0",
            "Error = 0x0000",
            "Error Status = Success",
            "No errors detected",
            "0 failed tests",
            "ClearErrorStatus complete",
            "Invalidate cache done",
            "HyperThreading: Disabled",
        ] {
            assert_eq!(
                infer_log_level(line),
                LogLevel::Info,
                "expected Info for healthy line: {line}"
            );
        }
    }
}
