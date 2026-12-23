use std::borrow::Cow;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context as _, Result};
use chrono::Local;
use gpui_kit::SharedString;
use memmap2::Mmap;
use serde::{Deserialize, Serialize};

/// How line timestamps are displayed in the Log viewport and written during export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TimestampMode {
    /// Absolute wall-clock timestamp (`HH:MM:SS.mmm`).
    #[default]
    Absolute,
    /// Relative elapsed delta from the previous displayed line (`+12ms`, `+1.250s`).
    Delta,
    /// Hide timestamp gutter and stop writing timestamp prefixes on new lines.
    Off,
}

impl TimestampMode {
    pub fn cycle(self) -> Self {
        match self {
            Self::Absolute => Self::Delta,
            Self::Delta => Self::Off,
            Self::Off => Self::Absolute,
        }
    }

    pub fn writes_prefix(self) -> bool {
        !matches!(self, Self::Off)
    }
}

/// Parse an `HH:MM:SS.mmm` timestamp string into milliseconds since midnight (`0..86_400_000`).
pub fn parse_timestamp_ms(ts: &str) -> Option<u32> {
    let b = ts.as_bytes();
    if b.len() != 12 || b[2] != b':' || b[5] != b':' || b[8] != b'.' {
        return None;
    }
    let h: u32 = ts[0..2].parse().ok()?;
    let m: u32 = ts[3..5].parse().ok()?;
    let s: u32 = ts[6..8].parse().ok()?;
    let ms: u32 = ts[9..12].parse().ok()?;
    if h >= 24 || m >= 60 || s >= 60 || ms >= 1000 {
        return None;
    }
    Some(((h * 3600) + (m * 60) + s) * 1000 + ms)
}

/// Compute elapsed milliseconds between two `HH:MM:SS.mmm` timestamps, handling midnight rollover.
pub fn compute_delta_ms(prev_ms: Option<u32>, cur_ms: Option<u32>) -> Option<u32> {
    const DAY_MS: u32 = 86_400_000;
    const HALF_DAY_MS: u32 = 43_200_000;
    let (prev, cur) = (prev_ms?, cur_ms?);
    if cur >= prev {
        Some(cur - prev)
    } else if prev - cur > HALF_DAY_MS {
        Some(DAY_MS - prev + cur)
    } else {
        Some(0)
    }
}

/// Format a millisecond line-to-line delta compactly for the Log timestamp gutter.
pub fn format_delta_ms(delta_ms: Option<u32>) -> SharedString {
    match delta_ms {
        None => SharedString::new_static("--"),
        Some(ms) if ms < 1_000 => SharedString::from(format!("+{ms}ms")),
        Some(ms) if ms < 60_000 => SharedString::from(format!("+{:.3}s", ms as f64 / 1000.0)),
        Some(ms) => SharedString::from(format!(
            "+{}m{:04.1}s",
            ms / 60_000,
            (ms % 60_000) as f64 / 1000.0
        )),
    }
}

/// Maximum bytes decoded for a single rendered row to prevent a corrupted
/// newline-free binary stream from spiking UI memory or text layout time.
/// Full raw bytes are always preserved intact on disk.
const MAX_RENDER_LINE_BYTES: usize = 4096;

/// Minimum file growth before refreshing the read-only `Mmap` window.
/// Bytes beyond the current mapping (the hot growing tail) are served via
/// positional `seek_read` / `read_at` to avoid kernel mmap churn on every batch.
const MMAP_REMAP_THRESHOLD_BYTES: u64 = 64 * 1024;

/// A single materialized log row for rendering in the visible viewport.
///
/// Only rows within the active `uniform_list` viewport `Range<usize>` are ever
/// materialized; full logs are never stored as `Vec<String>` in RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    pub index: usize,
    pub timestamp: SharedString,
    pub channel: SharedString,
    pub text: SharedString,
}

/// Fixed number of raw bytes displayed per row in the virtualized HEX receive view.
pub const HEX_BYTES_PER_ROW: usize = 16;

/// Canonical prefix identifying user-inserted timeline marker banner rows in `.log` files.
pub const MARKER_LINE_PREFIX: &str = "===== [MARK ";

/// Returns `true` if a decoded log row is a user-inserted timeline marker banner.
#[inline]
pub fn is_marker_line(text: &str) -> bool {
    text.starts_with(MARKER_LINE_PREFIX)
}

/// Format a numbered timeline marker banner with wall-clock `HH:MM:SS.mmm` and optional user note.
pub fn format_marker_line(seq: usize, note: Option<&str>) -> String {
    let wall_ts = Local::now().format("%H:%M:%S%.3f");
    let clean_note: String = note
        .unwrap_or("")
        .chars()
        .map(|c| if matches!(c, '\r' | '\n' | '\t') { ' ' } else { c })
        .collect();
    let clean_note = clean_note.trim();
    if clean_note.is_empty() {
        format!("===== [MARK #{seq} · {wall_ts}] =====")
    } else {
        format!("===== [MARK #{seq} · {wall_ts}] {clean_note} =====")
    }
}

/// A single materialized 16-byte row for rendering in the virtualized HEX receive viewport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexRow {
    pub row_index: usize,
    /// Relative byte offset from the active view watermark (`0x00000000`, `0x00000010`, ...).
    pub offset: u64,
    /// Raw captured bytes for this row (`1..=HEX_BYTES_PER_ROW`).
    pub bytes: Vec<u8>,
}

/// Summary returned by [`DiskLogWriter::flush_and_publish`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FlushSummary {
    /// Total visible lines in the log viewport after applying the soft-clear watermark.
    pub visible_lines: usize,
    /// Total bytes flushed to the backing `.log` file on disk (including timestamps & annotations).
    pub flushed_file_bytes: u64,
    /// New lines added to the `.log` file in this flush batch.
    pub delta_lines: usize,
    /// New `.log` file bytes flushed in this batch.
    pub delta_file_bytes: u64,
    /// Pure physical UART RX wire bytes flushed in this batch (excludes timestamps & `[TX]` echoes).
    pub delta_rx_bytes: u64,
}

/// Maps a contiguous run of physical UART RX bytes to its starting offset in the `.log` file.
///
/// Adjacent RX chunks with no intervening timestamp prefix or `[TX]` annotation automatically
/// coalesce into a single [`RxSpan`], keeping memory flat while letting [`LogStore::read_hex_range`]
/// reconstruct 100% pure wire RX bytes via O(log N) `mmap` slicing with zero extra files on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RxSpan {
    /// Cumulative raw RX byte offset at the start of this contiguous disk slice.
    pub(crate) rx_offset: u64,
    /// Starting byte offset inside the `.log` file.
    pub(crate) file_offset: u64,
}

/// Shared in-memory line-offset index for a disk-backed `.log` file.
///
/// Stores strictly `Vec<u64>` byte offsets and coalesced [`RxSpan`] descriptors,
/// never full line strings or duplicate raw buffers.
#[derive(Debug, Default)]
pub(crate) struct LineIndex {
    /// `line_offsets[i]` is the starting byte offset in the `.log` file for 0-based line `i`.
    pub(crate) line_offsets: Vec<u64>,
    /// Total bytes flushed and safely readable from the `.log` file.
    pub(crate) flushed_bytes: u64,
    /// Coalesced mapping from pure wire RX byte offsets to `.log` file offsets.
    pub(crate) rx_spans: Vec<RxSpan>,
    /// Total pure physical UART RX bytes flushed and safely readable via `rx_spans`.
    pub(crate) flushed_rx_bytes: u64,
    /// Raw 0-based line indices in `line_offsets` corresponding to user-inserted timeline markers.
    pub(crate) marker_lines: Vec<usize>,
    /// Soft-clear watermark: lines before this index are hidden from the UI while kept on disk.
    pub(crate) view_start_line: usize,
    /// Soft-clear watermark in pure wire RX bytes for the HEX receive view.
    pub(crate) view_start_rx_byte: u64,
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

    /// Current number of visible pure wire RX bytes in this snapshot (after soft-clear watermark).
    pub fn visible_rx_bytes(&self) -> u64 {
        match self {
            Self::Empty => 0,
            Self::Disk { index, .. } => {
                let guard = index.read().expect("line index lock poisoned");
                guard
                    .flushed_rx_bytes
                    .saturating_sub(guard.view_start_rx_byte)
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
    written_rx_bytes: u64,
    total_lines_written: usize,
    last_rx_span_end: Option<(u64, u64)>,
    pending_offsets: Vec<u64>,
    pending_rx_spans: Vec<RxSpan>,
    pending_marker_lines: Vec<usize>,
    pending_lines_added: usize,
    pending_bytes_added: u64,
    pending_rx_bytes_added: u64,
}

impl DiskLogWriter {
    fn write_raw_file_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        self.writer.write_all(bytes)?;
        let len = bytes.len() as u64;
        self.written_bytes += len;
        self.pending_bytes_added += len;
        Ok(())
    }

    fn write_rx_segment(&mut self, segment: &[u8]) -> Result<()> {
        if segment.is_empty() {
            return Ok(());
        }
        let seg_rx_offset = self.written_rx_bytes;
        let seg_file_offset = self.written_bytes;
        self.writer.write_all(segment)?;

        let len = segment.len() as u64;
        self.written_bytes += len;
        self.pending_bytes_added += len;
        self.written_rx_bytes += len;
        self.pending_rx_bytes_added += len;

        if self.last_rx_span_end != Some((seg_rx_offset, seg_file_offset)) {
            self.pending_rx_spans.push(RxSpan {
                rx_offset: seg_rx_offset,
                file_offset: seg_file_offset,
            });
        }
        self.last_rx_span_end = Some((self.written_rx_bytes, self.written_bytes));
        Ok(())
    }

    fn start_new_log_line(&mut self) -> Result<()> {
        self.pending_offsets.push(self.written_bytes);
        self.total_lines_written += 1;
        self.pending_lines_added += 1;
        self.at_line_start = false;

        if self.timestamp_prefix {
            let prefix = format!("[{}] ", Local::now().format("%H:%M:%S%.3f"));
            self.write_raw_file_bytes(prefix.as_bytes())?;
        }
        Ok(())
    }

    /// Append raw incoming physical UART RX bytes into the buffered `.log` file, staging both
    /// line offsets (for Log view) and coalesced pure-RX byte spans (for HEX view).
    ///
    /// Call [`Self::flush_and_publish`] periodically (every 16–33ms) to make newly written data
    /// visible to the UI reader with minimal syscalls and lock acquisitions.
    pub fn append_bytes(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }

        let mut cursor = 0usize;
        while cursor < bytes.len() {
            if self.at_line_start {
                self.start_new_log_line()?;
            }

            let slice = &bytes[cursor..];
            if let Some(nl_rel) = memchr::memchr(b'\n', slice) {
                let segment = &slice[..=nl_rel];
                self.write_rx_segment(segment)?;
                cursor += nl_rel + 1;
                self.at_line_start = true;
            } else {
                self.write_rx_segment(slice)?;
                break;
            }
        }

        Ok(())
    }

    /// Append a local non-RX annotation (`[TX] >> ...`, `[TRIG] >> ...`, `[XFER] >> ...`,
    /// `<UART BREAK>`) on its own dedicated log line(s) without polluting the pure wire RX
    /// byte counter or the HEX receive view.
    pub fn append_annotation_line(&mut self, text: &str) -> Result<()> {
        let trimmed = text.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            return Ok(());
        }

        // If the previous RX line had no trailing newline yet (e.g. `login: `), close that line
        // in `.log` first so the annotation never glues onto the end of the prompt text.
        if !self.at_line_start {
            self.write_raw_file_bytes(b"\n")?;
            self.at_line_start = true;
        }

        for raw_line in trimmed.split('\n') {
            let clean_line = raw_line.trim_end_matches('\r');
            self.start_new_log_line()?;
            self.write_raw_file_bytes(clean_line.as_bytes())?;
            self.write_raw_file_bytes(b"\r\n")?;
            self.at_line_start = true;
        }

        Ok(())
    }

    /// Append a user timeline marker banner on its own dedicated log line and record its line index
    /// for instant `[` / `]` marker navigation without touching wire RX bytes or HEX view.
    pub fn append_marker_line(&mut self, marker_line: &str) -> Result<()> {
        let clean = marker_line.trim_matches(['\r', '\n']);
        if clean.is_empty() {
            return Ok(());
        }

        if !self.at_line_start {
            self.write_raw_file_bytes(b"\n")?;
            self.at_line_start = true;
        }

        let raw_line_idx = self.total_lines_written;
        self.start_new_log_line()?;
        self.pending_marker_lines.push(raw_line_idx);
        self.write_raw_file_bytes(clean.as_bytes())?;
        self.write_raw_file_bytes(b"\r\n")?;
        self.at_line_start = true;
        Ok(())
    }

    /// Toggle whether subsequent newly-started lines are prefixed with `[HH:MM:SS.mmm] `.
    pub fn set_timestamp_prefix(&mut self, enabled: bool) {
        self.timestamp_prefix = enabled;
    }

    /// Returns `true` if bytes have been staged since the last flush.
    #[inline]
    pub fn has_pending(&self) -> bool {
        self.pending_bytes_added > 0
            || self.pending_rx_bytes_added > 0
            || !self.pending_offsets.is_empty()
            || !self.pending_rx_spans.is_empty()
    }

    /// Flush buffered bytes to the OS page cache and publish new line offsets & RX spans to the reader.
    pub fn flush_and_publish(&mut self) -> Result<FlushSummary> {
        if !self.has_pending() {
            let guard = self.index.read().expect("line index lock poisoned");
            let visible_lines = guard
                .line_offsets
                .len()
                .saturating_sub(guard.view_start_line);
            return Ok(FlushSummary {
                visible_lines,
                flushed_file_bytes: guard.flushed_bytes,
                delta_lines: 0,
                delta_file_bytes: 0,
                delta_rx_bytes: 0,
            });
        }

        self.writer.flush()?;

        let delta_lines = self.pending_lines_added;
        let delta_file_bytes = self.pending_bytes_added;
        let delta_rx_bytes = self.pending_rx_bytes_added;
        self.pending_lines_added = 0;
        self.pending_bytes_added = 0;
        self.pending_rx_bytes_added = 0;

        let mut guard = self.index.write().expect("line index lock poisoned");
        guard.line_offsets.extend_from_slice(&self.pending_offsets);
        self.pending_offsets.clear();
        guard.rx_spans.extend_from_slice(&self.pending_rx_spans);
        self.pending_rx_spans.clear();
        guard
            .marker_lines
            .extend_from_slice(&self.pending_marker_lines);
        self.pending_marker_lines.clear();
        guard.flushed_bytes = self.written_bytes;
        guard.flushed_rx_bytes = self.written_rx_bytes;
        let visible_lines = guard
            .line_offsets
            .len()
            .saturating_sub(guard.view_start_line);
        let flushed_file_bytes = guard.flushed_bytes;
        Ok(FlushSummary {
            visible_lines,
            flushed_file_bytes,
            delta_lines,
            delta_file_bytes,
            delta_rx_bytes,
        })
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
        guard.view_start_rx_byte = guard.flushed_rx_bytes;
    }

    fn visible_marker_count(&self) -> usize {
        let guard = self.index.read().expect("line index lock poisoned");
        let start = guard
            .marker_lines
            .partition_point(|&raw_idx| raw_idx < guard.view_start_line);
        guard.marker_lines.len().saturating_sub(start)
    }

    fn marker_lines(&self) -> Vec<usize> {
        let guard = self.index.read().expect("line index lock poisoned");
        let start = guard
            .marker_lines
            .partition_point(|&raw_idx| raw_idx < guard.view_start_line);
        guard.marker_lines[start..]
            .iter()
            .map(|&raw_idx| raw_idx - guard.view_start_line)
            .collect()
    }

    fn append_offline_marker(&self, marker_line: &str, timestamp_prefix: bool) -> Result<usize> {
        let clean = marker_line.trim_matches(['\r', '\n']);
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .with_context(|| format!("failed to append marker to {}", self.path.display()))?;

        let mut guard = self.index.write().expect("line index lock poisoned");
        let mut offset = guard.flushed_bytes;

        // If the existing `.log` ended mid-line without `\n`, terminate that line first.
        if offset > 0 {
            let mut last_byte = [0u8; 1];
            if read_exact_at(&self.read_file, offset - 1, &mut last_byte).ok() == Some(1)
                && last_byte[0] != b'\n'
            {
                file.write_all(b"\n")?;
                offset += 1;
            }
        }

        let line_start_offset = offset;
        let mut line_buf = Vec::with_capacity(clean.len() + 20);
        if timestamp_prefix {
            let prefix = format!("[{}] ", Local::now().format("%H:%M:%S%.3f"));
            line_buf.extend_from_slice(prefix.as_bytes());
        }
        line_buf.extend_from_slice(clean.as_bytes());
        line_buf.extend_from_slice(b"\r\n");
        file.write_all(&line_buf)?;
        file.flush()?;

        let raw_idx = guard.line_offsets.len();
        guard.line_offsets.push(line_start_offset);
        guard.marker_lines.push(raw_idx);
        guard.flushed_bytes = offset + (line_buf.len() as u64);
        Ok(raw_idx.saturating_sub(guard.view_start_line))
    }

    fn visible_bytes(&self) -> u64 {
        let guard = self.index.read().expect("line index lock poisoned");
        guard
            .flushed_rx_bytes
            .saturating_sub(guard.view_start_rx_byte)
    }

    fn hex_row_count(&self) -> usize {
        self.visible_bytes()
            .div_ceil(HEX_BYTES_PER_ROW as u64) as usize
    }

    fn read_hex_range(&self, row_range: Range<usize>) -> Vec<HexRow> {
        let (flushed_file_bytes, need_len, file_slices) = {
            let guard = self.index.read().expect("line index lock poisoned");
            let vis_rx_bytes = guard
                .flushed_rx_bytes
                .saturating_sub(guard.view_start_rx_byte);
            let total_rows = vis_rx_bytes.div_ceil(HEX_BYTES_PER_ROW as u64) as usize;
            if row_range.start >= total_rows || row_range.start >= row_range.end {
                return Vec::new();
            }
            let end_row = row_range.end.min(total_rows);
            let rel_start = (row_range.start as u64) * (HEX_BYTES_PER_ROW as u64);
            let rel_end = ((end_row as u64) * (HEX_BYTES_PER_ROW as u64)).min(vis_rx_bytes);
            let abs_rx_start = guard.view_start_rx_byte.saturating_add(rel_start);
            let abs_rx_end = guard.view_start_rx_byte.saturating_add(rel_end);
            let need_len = abs_rx_end.saturating_sub(abs_rx_start) as usize;
            if need_len == 0 || guard.rx_spans.is_empty() {
                return Vec::new();
            }

            let start_span_idx = guard
                .rx_spans
                .partition_point(|s| s.rx_offset <= abs_rx_start)
                .saturating_sub(1);

            let mut slices: Vec<(u64, usize)> = Vec::new();
            let mut cur_rx = abs_rx_start;
            let mut idx = start_span_idx;
            while cur_rx < abs_rx_end && idx < guard.rx_spans.len() {
                let span = guard.rx_spans[idx];
                let span_rx_end = guard
                    .rx_spans
                    .get(idx + 1)
                    .map_or(guard.flushed_rx_bytes, |next| next.rx_offset);
                if cur_rx < span_rx_end {
                    let within_span = cur_rx - span.rx_offset;
                    let take = (span_rx_end - cur_rx).min(abs_rx_end - cur_rx) as usize;
                    slices.push((span.file_offset + within_span, take));
                    cur_rx += take as u64;
                }
                idx += 1;
            }
            (guard.flushed_bytes, need_len, slices)
        };

        if file_slices.is_empty() {
            return Vec::new();
        }

        self.ensure_mmap_fresh(flushed_file_bytes);
        let mmap_guard = self.mmap.lock().expect("mmap lock poisoned");
        let mapped_slice: Option<&[u8]> = mmap_guard.as_deref();

        let mut raw_buf = Vec::with_capacity(need_len);
        let mut tail_scratch = Vec::new();
        for (file_start, take) in file_slices {
            let file_end = file_start.saturating_add(take as u64);
            if let Some(map) = mapped_slice
                && file_end <= map.len() as u64
            {
                raw_buf.extend_from_slice(&map[file_start as usize..file_end as usize]);
            } else {
                tail_scratch.resize(take, 0);
                match read_exact_at(&self.read_file, file_start, &mut tail_scratch) {
                    Ok(n) if n > 0 => raw_buf.extend_from_slice(&tail_scratch[..n]),
                    _ => break,
                }
            }
        }

        if raw_buf.is_empty() {
            return Vec::new();
        }

        let mut out = Vec::with_capacity(raw_buf.len().div_ceil(HEX_BYTES_PER_ROW));
        for (i, chunk) in raw_buf.chunks(HEX_BYTES_PER_ROW).enumerate() {
            let row_index = row_range.start + i;
            out.push(HexRow {
                row_index,
                offset: (row_index as u64) * (HEX_BYTES_PER_ROW as u64),
                bytes: chunk.to_vec(),
            });
        }
        out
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
            written_rx_bytes: 0,
            total_lines_written: 0,
            last_rx_span_end: None,
            pending_offsets: Vec::with_capacity(256),
            pending_rx_spans: Vec::with_capacity(256),
            pending_marker_lines: Vec::new(),
            pending_lines_added: 0,
            pending_bytes_added: 0,
            pending_rx_bytes_added: 0,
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

    /// Build a sanitized timestamped `.log` file path under `log_dir`, optionally incorporating
    /// the user's custom tab note (e.g. `logs/BIOS_COM3_20261214_204500.log`).
    pub fn build_timestamped_log_path(
        log_dir: &Path,
        port_label: &str,
        note: Option<&str>,
    ) -> PathBuf {
        let short_port = port_label
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(port_label);
        let port_stem = sanitize_filename_segment(short_port, 24);
        let port_stem = if port_stem.is_empty() {
            String::from("serial")
        } else {
            port_stem
        };

        let stem = match note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| sanitize_filename_segment(s, 32))
            .filter(|s| !s.is_empty())
        {
            Some(note_stem) => {
                if note_stem
                    .to_ascii_lowercase()
                    .contains(&port_stem.to_ascii_lowercase())
                {
                    note_stem
                } else {
                    format!("{note_stem}_{port_stem}")
                }
            }
            None => port_stem,
        };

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

    /// Number of visible raw bytes since the last soft-clear watermark (for HEX receive view).
    #[inline]
    pub fn visible_bytes(&self) -> u64 {
        match &self.backend {
            LogBackend::Empty => 0,
            LogBackend::Disk(reader) => reader.visible_bytes(),
        }
    }

    /// Number of 16-byte rows available in the virtualized HEX receive view.
    #[inline]
    pub fn hex_row_count(&self) -> usize {
        match &self.backend {
            LogBackend::Empty => 0,
            LogBackend::Disk(reader) => reader.hex_row_count(),
        }
    }

    /// Materialize only the visible 16-byte HEX rows for `row_range` in O(1) via mmap/positional I/O.
    pub fn read_hex_range(&self, row_range: Range<usize>) -> Vec<HexRow> {
        match &self.backend {
            LogBackend::Empty => Vec::new(),
            LogBackend::Disk(reader) => reader.read_hex_range(row_range),
        }
    }

    /// Count of visible user-inserted timeline markers since the last soft-clear watermark.
    #[inline]
    pub fn visible_marker_count(&self) -> usize {
        match &self.backend {
            LogBackend::Empty => 0,
            LogBackend::Disk(reader) => reader.visible_marker_count(),
        }
    }

    /// Visible 0-based log line indices of all timeline markers since the last soft-clear watermark.
    pub fn marker_lines(&self) -> Vec<usize> {
        match &self.backend {
            LogBackend::Empty => Vec::new(),
            LogBackend::Disk(reader) => reader.marker_lines(),
        }
    }

    /// Append a timeline marker directly to an already-captured disk `.log` when disconnected.
    pub fn append_offline_marker(
        &self,
        marker_line: &str,
        timestamp_prefix: bool,
    ) -> Result<usize> {
        match &self.backend {
            LogBackend::Empty => anyhow::bail!("no active or captured log file"),
            LogBackend::Disk(reader) => reader.append_offline_marker(marker_line, timestamp_prefix),
        }
    }

    /// Stream matched lines from a disk log snapshot into `dest_path` off the UI thread with
    /// flat memory usage, formatting timestamps according to `ts_mode`.
    pub fn export_matched_lines(
        snapshot: &LogSearchSnapshot,
        line_indices: &[usize],
        dest_path: &Path,
        ts_mode: TimestampMode,
    ) -> Result<(usize, u64)> {
        if let Some(parent) = dest_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create export directory {}", parent.display()))?;
        }

        let out_file = File::create(dest_path)
            .with_context(|| format!("failed to create export file {}", dest_path.display()))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, out_file);
        let mut lines_written = 0usize;
        let mut bytes_written = 0u64;

        let LogSearchSnapshot::Disk { path, index } = snapshot else {
            writer.flush()?;
            return Ok((0, 0));
        };

        let (flushed_bytes, view_start, offsets) = {
            let guard = index.read().expect("line index lock poisoned");
            (
                guard.flushed_bytes,
                guard.view_start_line,
                guard.line_offsets.clone(),
            )
        };
        let visible_total = offsets.len().saturating_sub(view_start);
        if visible_total == 0 || line_indices.is_empty() {
            writer.flush()?;
            return Ok((0, 0));
        }

        let src_file = File::open(path)
            .with_context(|| format!("failed to open source log {}", path.display()))?;
        // SAFETY: Baud `.log` files are strictly append-only (never truncated while open),
        // and all slice reads are bounded by `mmap.len().min(flushed_bytes)`.
        let mmap = if flushed_bytes > 0 {
            unsafe { Mmap::map(&src_file).ok() }
        } else {
            None
        };
        let mapped_slice = mmap.as_deref();
        let mut scratch = Vec::new();
        let mut prev_ts_ms: Option<u32> = None;

        for &vis_idx in line_indices {
            if vis_idx >= visible_total {
                continue;
            }
            let raw_idx = view_start + vis_idx;
            let start_off = offsets[raw_idx];
            let end_off = offsets.get(raw_idx + 1).copied().unwrap_or(flushed_bytes);
            if end_off < start_off {
                continue;
            }
            let read_len = (end_off - start_off).min(64 * 1024) as usize;
            let slice_end = start_off.saturating_add(read_len as u64);

            let line_bytes: &[u8] = if let Some(map) = mapped_slice
                && slice_end <= map.len() as u64
            {
                &map[start_off as usize..slice_end as usize]
            } else {
                scratch.resize(read_len, 0);
                match read_exact_at(&src_file, start_off, &mut scratch) {
                    Ok(n) => &scratch[..n],
                    Err(_) => continue,
                }
            };

            let decoded = decode_disk_line(vis_idx, SharedString::new_static(""), line_bytes, false);
            let cur_ts_ms = parse_timestamp_ms(decoded.timestamp.as_ref());

            match ts_mode {
                TimestampMode::Absolute => {
                    if decoded.timestamp.as_ref() != "--:--:--.---" {
                        writer.write_all(b"[")?;
                        writer.write_all(decoded.timestamp.as_bytes())?;
                        writer.write_all(b"] ")?;
                        bytes_written += (decoded.timestamp.len() + 3) as u64;
                    }
                }
                TimestampMode::Delta => {
                    let delta_str = if lines_written == 0 {
                        if cur_ts_ms.is_some() {
                            SharedString::new_static("+0ms")
                        } else {
                            SharedString::new_static("--")
                        }
                    } else {
                        format_delta_ms(compute_delta_ms(prev_ts_ms, cur_ts_ms))
                    };
                    writer.write_all(b"[")?;
                    writer.write_all(delta_str.as_bytes())?;
                    writer.write_all(b"] ")?;
                    bytes_written += (delta_str.len() + 3) as u64;
                }
                TimestampMode::Off => {}
            }
            prev_ts_ms = cur_ts_ms;

            writer.write_all(decoded.text.as_bytes())?;
            writer.write_all(b"\n")?;
            bytes_written += (decoded.text.len() + 1) as u64;
            lines_written += 1;
        }

        writer.flush()?;
        Ok((lines_written, bytes_written))
    }
}

fn sanitize_filename_segment(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    let mut count = 0usize;
    for ch in raw.chars() {
        if count >= max_chars {
            break;
        }
        let valid = ch.is_alphanumeric() || ch == '-' || ch == '_';
        if valid {
            out.push(ch);
            prev_underscore = ch == '_';
            count += 1;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
            count += 1;
        }
    }
    out.trim_matches('_').to_owned()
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
    let clean_body = sanitize_log_display_text(body);

    let text = if truncated {
        SharedString::from(format!("{clean_body} … [line truncated]"))
    } else {
        SharedString::from(clean_body.into_owned())
    };

    LogLine {
        index,
        timestamp,
        channel,
        text,
    }
}

/// Strip ANSI / VT100 escape sequences (`CSI`, `OSC`, 2-byte `ESC`) and resolve inline carriage
/// returns (`\r`) / backspaces (`\x08`) for clean single-line Log View rendering, while keeping
/// raw serial bytes untouched on disk.
///
/// Zero-allocation fast path when a line contains no control bytes other than `\t`.
fn sanitize_log_display_text(body: &str) -> Cow<'_, str> {
    if !body
        .bytes()
        .any(|b| (b < 0x20 && b != b'\t') || b == 0x7F)
    {
        return Cow::Borrowed(body);
    }

    let bytes = body.as_bytes();
    let len = bytes.len();
    let mut chars: Vec<char> = Vec::with_capacity(body.len());
    let mut cursor = 0usize;
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == 0x1B {
            // ESC sequence
            if i + 1 >= len {
                break;
            }
            match bytes[i + 1] {
                b'[' => {
                    // CSI: ESC [ <params 0x30..=0x3F>* <interm 0x20..=0x2F>* <final 0x40..=0x7E>
                    i += 2;
                    while i < len && (0x20..=0x3F).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < len && (0x40..=0x7E).contains(&bytes[i]) {
                        i += 1;
                    }
                }
                b']' => {
                    // OSC: ESC ] ... (BEL 0x07 | ST ESC \)
                    i += 2;
                    while i < len {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1B && i + 1 < len && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'P' | b'X' | b'^' | b'_' => {
                    // DCS / SOS / PM / APC terminated by ST (ESC \)
                    i += 2;
                    while i < len {
                        if bytes[i] == 0x1B && i + 1 < len && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'(' | b')' | b'*' | b'+' => {
                    // Character set designation (3 bytes: ESC ( B)
                    i = (i + 3).min(len);
                }
                _ => {
                    // 2-byte ESC sequence (e.g. ESC 7, ESC 8, ESC c, ESC =)
                    i = (i + 2).min(len);
                }
            }
            continue;
        }

        if b == b'\r' {
            cursor = 0;
            i += 1;
            continue;
        }

        if b == 0x08 {
            cursor = cursor.saturating_sub(1);
            i += 1;
            continue;
        }

        if (b < 0x20 && b != b'\t') || b == 0x7F {
            i += 1;
            continue;
        }

        // Decode next valid UTF-8 scalar from `body[i..]`.
        let ch = body[i..].chars().next().expect("valid utf-8 boundary");
        if cursor < chars.len() {
            chars[cursor] = ch;
        } else {
            chars.push(ch);
        }
        cursor += 1;
        i += ch.len_utf8();
    }

    Cow::Owned(chars.into_iter().collect())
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
    fn sanitizes_ansi_escapes_and_inline_cr_without_modifying_plain_lines() {
        // Fast path borrows unchanged plain lines with zero allocation.
        assert!(matches!(
            sanitize_log_display_text("[DXE] Ready\tOK"),
            Cow::Borrowed("[DXE] Ready\tOK")
        ));

        // Bash readline bracketed paste (`?2004h` / `?2004l\r`) + ANSI colors + OSC title.
        assert_eq!(
            sanitize_log_display_text("\x1b[?2004hroot@rpi5:~# cat /proc/cmdline"),
            "root@rpi5:~# cat /proc/cmdline"
        );
        assert_eq!(
            sanitize_log_display_text("\x1b[?2004l\rreboot=w coherent_pool=1M"),
            "reboot=w coherent_pool=1M"
        );
        assert_eq!(
            sanitize_log_display_text("\x1b]0;root@rpi5: ~\x07\x1b[01;32mOK\x1b[0m 树莓派"),
            "OK 树莓派"
        );
        // Progress bar inline CR overwrite and backspace.
        assert_eq!(
            sanitize_log_display_text("Progress 10%\rProgress 100%"),
            "Progress 100%"
        );
        assert_eq!(sanitize_log_display_text("ab\x08c"), "ac");
    }

    #[test]
    fn builds_note_aware_log_filenames_without_duplicating_port() {
        let dir = Path::new("logs");
        let plain = LogStore::build_timestamped_log_path(dir, "COM3", None);
        let plain_name = plain.file_name().unwrap().to_str().unwrap();
        assert!(plain_name.starts_with("COM3_") && plain_name.ends_with(".log"));

        let noted = LogStore::build_timestamped_log_path(dir, "COM3", Some("BIOS Node/A"));
        let noted_name = noted.file_name().unwrap().to_str().unwrap();
        assert!(noted_name.starts_with("BIOS_Node_A_COM3_") && noted_name.ends_with(".log"));

        let zh_noted = LogStore::build_timestamped_log_path(dir, "/dev/ttyUSB0", Some("树莓派5"));
        let zh_name = zh_noted.file_name().unwrap().to_str().unwrap();
        assert!(zh_name.starts_with("树莓派5_ttyUSB0_") && zh_name.ends_with(".log"));

        let dup = LogStore::build_timestamped_log_path(dir, "COM3", Some("COM3 BIOS"));
        let dup_name = dup.file_name().unwrap().to_str().unwrap();
        assert!(dup_name.starts_with("COM3_BIOS_") && !dup_name.contains("COM3_BIOS_COM3"));
    }

    #[test]
    fn parses_timestamps_computes_deltas_and_exports_matched_lines() {
        assert_eq!(parse_timestamp_ms("00:00:01.250"), Some(1_250));
        assert_eq!(parse_timestamp_ms("23:59:59.500"), Some(86_399_500));
        assert_eq!(parse_timestamp_ms("--:--:--.---"), None);

        assert_eq!(
            compute_delta_ms(
                parse_timestamp_ms("10:00:00.100"),
                parse_timestamp_ms("10:00:01.350"),
            ),
            Some(1_250)
        );
        // Midnight rollover
        assert_eq!(
            compute_delta_ms(
                parse_timestamp_ms("23:59:59.800"),
                parse_timestamp_ms("00:00:00.300"),
            ),
            Some(500)
        );
        assert_eq!(format_delta_ms(Some(42)).as_ref(), "+42ms");
        assert_eq!(format_delta_ms(Some(1_250)).as_ref(), "+1.250s");
        assert_eq!(format_delta_ms(Some(125_300)).as_ref(), "+2m05.3s");
        assert_eq!(format_delta_ms(None).as_ref(), "--");

        let src_path = temp_log_path("export_src");
        let export_abs = temp_log_path("export_abs");
        let export_delta = temp_log_path("export_delta");
        let export_off = temp_log_path("export_off");
        let (store, mut writer) = LogStore::create_disk(&src_path, "COM3", false).unwrap();
        writer
            .append_bytes(
                b"[10:00:00.000] boot start\r\n[10:00:00.250] info ok\r\n[10:00:01.500] ERROR: fail\r\n",
            )
            .unwrap();
        writer.flush_and_publish().unwrap();

        let snap = store.search_snapshot();
        let (n_abs, _) =
            LogStore::export_matched_lines(&snap, &[0, 2], &export_abs, TimestampMode::Absolute)
                .unwrap();
        assert_eq!(n_abs, 2);
        assert_eq!(
            fs::read_to_string(&export_abs).unwrap(),
            "[10:00:00.000] boot start\n[10:00:01.500] ERROR: fail\n"
        );

        let (n_delta, _) =
            LogStore::export_matched_lines(&snap, &[0, 2], &export_delta, TimestampMode::Delta)
                .unwrap();
        assert_eq!(n_delta, 2);
        assert_eq!(
            fs::read_to_string(&export_delta).unwrap(),
            "[+0ms] boot start\n[+1.500s] ERROR: fail\n"
        );

        let (n_off, _) =
            LogStore::export_matched_lines(&snap, &[2], &export_off, TimestampMode::Off).unwrap();
        assert_eq!(n_off, 1);
        assert_eq!(fs::read_to_string(&export_off).unwrap(), "ERROR: fail\n");

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&src_path);
        let _ = fs::remove_file(&export_abs);
        let _ = fs::remove_file(&export_delta);
        let _ = fs::remove_file(&export_off);
    }

    #[test]
    fn reads_hex_rows_on_newline_free_binary_stream_and_respects_soft_clear() {
        let path = temp_log_path("hex_stream");
        let (mut store, mut writer) = LogStore::create_disk(&path, "COM4", false).unwrap();

        // 20 raw binary bytes with zero newlines -> 2 hex rows (16 + 4).
        let payload: Vec<u8> = (0u8..20).collect();
        writer.append_bytes(&payload).unwrap();
        writer.flush_and_publish().unwrap();

        assert_eq!(store.visible_bytes(), 20);
        assert_eq!(store.hex_row_count(), 2);
        let rows = store.read_hex_range(0..10);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].offset, 0);
        assert_eq!(rows[0].bytes, (0u8..16).collect::<Vec<_>>());
        assert_eq!(rows[1].offset, 16);
        assert_eq!(rows[1].bytes, vec![16, 17, 18, 19]);

        // Soft clear advances view_start_byte without truncating disk file.
        store.clear();
        assert_eq!(store.visible_bytes(), 0);
        assert_eq!(store.hex_row_count(), 0);
        assert_eq!(store.total_bytes(), 20);

        writer.append_bytes(&[0xAA, 0x55, 0xFF]).unwrap();
        writer.flush_and_publish().unwrap();
        assert_eq!(store.visible_bytes(), 3);
        assert_eq!(store.hex_row_count(), 1);
        let after = store.read_hex_range(0..5);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].offset, 0);
        assert_eq!(after[0].bytes, vec![0xAA, 0x55, 0xFF]);

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn hex_view_excludes_timestamps_and_annotations_even_when_binary_contains_lf() {
        let path = temp_log_path("hex_pure_rx");
        // Enable `[HH:MM:SS.mmm] ` timestamps on disk!
        let (mut store, mut writer) = LogStore::create_disk(&path, "COM5", true).unwrap();

        // Modbus-like binary frame containing `0x0A` (newline byte!) mid-frame + partial tail.
        let frame1: &[u8] = &[0x01, 0x03, 0x00, 0x00, 0x00, 0x0A, 0xC5, 0xCD];
        let s1 = {
            writer.append_bytes(frame1).unwrap();
            writer.flush_and_publish().unwrap()
        };
        assert_eq!(s1.delta_rx_bytes, 8);
        // Disk file has two 15-byte `[HH:MM:SS.mmm] ` prefixes (before 0x01 and after 0x0A),
        // so `flushed_file_bytes` is 8 + 30 = 38, whereas pure wire RX is strictly 8 bytes!
        assert_eq!(s1.flushed_file_bytes, 38);
        assert_eq!(store.visible_bytes(), 8);

        // Interleave a local `[TX]` echo while the previous RX stream ended without `\n`!
        writer
            .append_annotation_line("[TX HEX] >> 01 03 00 00 00 0A C5 CD")
            .unwrap();
        let s_ann = writer.flush_and_publish().unwrap();
        assert_eq!(s_ann.delta_rx_bytes, 0);
        assert!(s_ann.delta_lines >= 1);

        // Append 12 more pure RX bytes (total pure RX = 20 bytes -> 2 hex rows: 16 + 4).
        let frame2: &[u8] = &[
            0xAA, 0x55, b'O', b'K', b'\r', b'\n', 0x10, 0x20, 0x30, 0x40, 0x50, 0x60,
        ];
        let s2 = {
            writer.append_bytes(frame2).unwrap();
            writer.flush_and_publish().unwrap()
        };
        assert_eq!(s2.delta_rx_bytes, 12);
        assert_eq!(store.visible_bytes(), 20);
        assert_eq!(store.hex_row_count(), 2);

        // HEX view must reconstruct the exact 20 wire RX bytes with zero timestamp or [TX] bytes!
        let hex_rows = store.read_hex_range(0..10);
        assert_eq!(hex_rows.len(), 2);
        let mut combined = Vec::new();
        combined.extend_from_slice(&hex_rows[0].bytes);
        combined.extend_from_slice(&hex_rows[1].bytes);
        let mut expected = Vec::new();
        expected.extend_from_slice(frame1);
        expected.extend_from_slice(frame2);
        assert_eq!(combined, expected);

        // Log view still sees the dedicated `[TX HEX]` annotation on its own timestamped line!
        let log_rows = store.read_range(0..10);
        assert!(
            log_rows
                .iter()
                .any(|line| line.text.as_ref() == "[TX HEX] >> 01 03 00 00 00 0A C5 CD")
        );

        // Soft-clear hides the first 20 RX bytes in HEX view while subsequent RX starts at 0x00000000.
        store.clear();
        assert_eq!(store.visible_bytes(), 0);
        writer.append_bytes(&[0xFE, 0xED]).unwrap();
        writer.flush_and_publish().unwrap();
        let post_clear = store.read_hex_range(0..5);
        assert_eq!(post_clear.len(), 1);
        assert_eq!(post_clear[0].offset, 0);
        assert_eq!(post_clear[0].bytes, vec![0xFE, 0xED]);

        drop(writer);
        drop(store);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn records_online_and_offline_timeline_markers_without_polluting_hex_or_rx() {
        let path = temp_log_path("timeline_markers");
        let (mut store, mut writer) = LogStore::create_disk(&path, "COM6", true).unwrap();

        writer.append_bytes(b"boot line 1\r\npartial prompt: ").unwrap();
        let m1 = format_marker_line(1, Some("Power cycle #1"));
        assert!(is_marker_line(&m1));
        assert!(m1.contains("Power cycle #1"));
        writer.append_marker_line(&m1).unwrap();
        writer.append_bytes(b"boot line 2\r\n").unwrap();
        let m2 = format_marker_line(2, None);
        writer.append_marker_line(&m2).unwrap();
        writer.flush_and_publish().unwrap();

        // Lines: 0="boot line 1", 1="partial prompt: ", 2=m1, 3="boot line 2", 4=m2
        assert_eq!(store.len(), 5);
        assert_eq!(store.visible_marker_count(), 2);
        assert_eq!(store.marker_lines(), vec![2, 4]);
        assert_eq!(store.get_line(2).unwrap().text.as_ref(), m1);
        assert_eq!(store.get_line(4).unwrap().text.as_ref(), m2);

        // Pure wire RX byte count must ignore both markers!
        let expected_rx = b"boot line 1\r\npartial prompt: boot line 2\r\n".len() as u64;
        assert_eq!(store.visible_bytes(), expected_rx);

        // Soft-clear hides old markers; offline post-disconnect marker appends cleanly.
        store.clear();
        assert_eq!(store.visible_marker_count(), 0);
        assert!(store.marker_lines().is_empty());

        drop(writer);
        let m3 = format_marker_line(3, Some("Post-stop note"));
        let vis_idx = store.append_offline_marker(&m3, true).unwrap();
        assert_eq!(vis_idx, 0);
        assert_eq!(store.visible_marker_count(), 1);
        assert_eq!(store.marker_lines(), vec![0]);
        assert_eq!(store.get_line(0).unwrap().text.as_ref(), m3);

        drop(store);
        let _ = fs::remove_file(&path);
    }
}
