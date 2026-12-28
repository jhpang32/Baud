use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use gpui_kit::SharedString;

use crate::core::config::AutoTrigger;
use crate::core::log_store::{LogStore, format_marker_line};
use crate::core::serial::{
    DisconnectKind, HexChecksum, LineEnding, ModemControlLines, ModemInputSignals, SerialConfig,
    SerialEvent, SerialFraming, SerialWorkerHandle, format_hex_bytes, parse_hex_bytes,
    port_channel_tag,
};
use crate::core::terminal::{DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS, SharedTerminal};
use crate::core::transfer::{
    TransferPhase, TransferProgress, TransferRequest, validate_transfer_request,
};
use crate::core::trigger::TriggerHitEvent;
use crate::core::zmodem::{ZMODEM_ABORT_SEQUENCE, ZmodemOffer};

/// Rolling throughput averaging window.
const THROUGHPUT_WINDOW: Duration = Duration::from_secs(1);

/// High-level connection lifecycle state for a Baud session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionStatus {
    Disconnected,
    Connected,
    Reconnecting(SharedString),
}

/// Result of queuing a HEX transmit frame, including any automatically appended checksum bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HexSendOutcome {
    pub total_bytes: usize,
    pub checksum_hex: Option<String>,
}

/// Live throughput & storage metrics exposed to the status bar.
#[derive(Debug, Clone, Default)]
pub struct SessionMetrics {
    pub lines_per_sec: f64,
    pub bytes_per_sec: f64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

#[derive(Debug, Default)]
struct ThroughputTracker {
    samples: VecDeque<(Instant, usize, u64)>,
}

impl ThroughputTracker {
    fn record(&mut self, now: Instant, delta_lines: usize, delta_bytes: u64) -> (f64, f64) {
        self.samples.push_back((now, delta_lines, delta_bytes));
        self.prune_and_compute(now)
    }

    fn prune_and_compute(&mut self, now: Instant) -> (f64, f64) {
        while let Some(&(ts, _, _)) = self.samples.front() {
            if now.saturating_duration_since(ts) > THROUGHPUT_WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }

        if self.samples.is_empty() {
            return (0.0, 0.0);
        }

        let total_lines: usize = self.samples.iter().map(|s| s.1).sum();
        let total_bytes: u64 = self.samples.iter().map(|s| s.2).sum();
        let span = self
            .samples
            .front()
            .map(|s| now.saturating_duration_since(s.0).as_secs_f64())
            .unwrap_or(0.0)
            .max(0.25);

        (total_lines as f64 / span, total_bytes as f64 / span)
    }

    fn reset(&mut self) {
        self.samples.clear();
    }
}

/// Summary returned after applying a [`SerialEvent`] to a [`Session`].
#[derive(Debug, Clone)]
pub struct SessionEventResult {
    pub status_message: Option<SharedString>,
    pub disconnect_kind: Option<DisconnectKind>,
    pub zmodem_offer: Option<ZmodemOffer>,
    pub trigger_hit: Option<TriggerHitEvent>,
    pub lines_added: bool,
    pub data_added: bool,
    pub stream_ended: bool,
}

/// Owns the active [`LogStore`], [`SharedTerminal`], background [`SerialWorkerHandle`], and session settings.
pub struct Session {
    log_store: LogStore,
    read_only_file: Option<PathBuf>,
    terminal: SharedTerminal,
    worker: Option<SerialWorkerHandle>,
    exiting_worker: Option<std::thread::JoinHandle<()>>,
    status: SessionStatus,
    framing: SerialFraming,
    modem_lines: ModemControlLines,
    modem_signals: Option<ModemInputSignals>,
    triggers: Vec<AutoTrigger>,
    auto_reconnect: bool,
    timestamp_prefix: bool,
    tx_echo: bool,
    log_dir: PathBuf,
    log_rotate_mb: u32,
    throughput: ThroughputTracker,
    metrics: SessionMetrics,
    marker_seq: usize,
    transfer: Option<TransferProgress>,
}

impl Session {
    /// Create a fresh idle serial session ready to connect to a physical port.
    pub fn new() -> Self {
        let terminal = SharedTerminal::new(DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS);
        let welcome = concat!(
            "\x1b[1;36mBaud VT100 / ANSI Interactive Terminal\x1b[0m\r\n",
            "\x1b[90mClick Connect to start interactive session (all raw bytes are captured to logs/*.log).\x1b[0m\r\n",
        );
        terminal.feed_bytes(welcome.as_bytes());

        Self {
            log_store: LogStore::empty(),
            read_only_file: None,
            terminal,
            worker: None,
            exiting_worker: None,
            status: SessionStatus::Disconnected,
            framing: SerialFraming::default(),
            modem_lines: ModemControlLines::default(),
            modem_signals: None,
            triggers: Vec::new(),
            auto_reconnect: true,
            timestamp_prefix: true,
            tx_echo: true,
            log_dir: default_log_dir(),
            log_rotate_mb: 0,
            throughput: ThroughputTracker::default(),
            metrics: SessionMetrics::default(),
            marker_seq: 0,
            transfer: None,
        }
    }

    /// Create an offline read-only log viewer session backed by an existing `.log` file on disk.
    pub fn from_readonly_log(path: PathBuf, store: LogStore) -> Self {
        let terminal = SharedTerminal::new(DEFAULT_TERM_COLS, DEFAULT_TERM_ROWS);
        let file_bytes = store.visible_bytes();
        let marker_count = store.visible_marker_count();
        Self {
            log_store: store,
            read_only_file: Some(path),
            terminal,
            worker: None,
            exiting_worker: None,
            status: SessionStatus::Disconnected,
            framing: SerialFraming::default(),
            modem_lines: ModemControlLines::default(),
            modem_signals: None,
            triggers: Vec::new(),
            auto_reconnect: false,
            timestamp_prefix: true,
            tx_echo: false,
            log_dir: default_log_dir(),
            log_rotate_mb: 0,
            throughput: ThroughputTracker::default(),
            metrics: SessionMetrics {
                rx_bytes: file_bytes,
                ..SessionMetrics::default()
            },
            marker_seq: marker_count,
            transfer: None,
        }
    }

    /// Returns `true` when this session is an offline read-only `.log` file viewer tab.
    #[inline]
    pub fn is_read_only_viewer(&self) -> bool {
        self.read_only_file.is_some() || self.log_store.is_read_only()
    }

    /// Path of the historical `.log` file opened in read-only viewer mode, if any.
    #[inline]
    pub fn read_only_file_path(&self) -> Option<&Path> {
        self.read_only_file.as_deref()
    }

    /// Replace the backing [`LogStore`] after reloading an offline read-only `.log` file.
    pub fn replace_readonly_log(&mut self, store: LogStore) {
        self.metrics.rx_bytes = store.visible_bytes();
        self.marker_seq = store.visible_marker_count();
        self.log_store = store;
    }

    #[inline]
    pub fn terminal(&self) -> &SharedTerminal {
        &self.terminal
    }

    #[inline]
    pub fn log_store(&self) -> &LogStore {
        &self.log_store
    }

    #[inline]
    pub fn log_store_mut(&mut self) -> &mut LogStore {
        &mut self.log_store
    }

    #[inline]
    pub fn status(&self) -> &SessionStatus {
        &self.status
    }

    /// Returns `true` when connected or actively trying to auto-reconnect.
    #[inline]
    pub fn is_active(&self) -> bool {
        !matches!(self.status, SessionStatus::Disconnected)
    }

    #[inline]
    pub fn framing(&self) -> SerialFraming {
        self.framing
    }

    #[inline]
    pub fn modem_lines(&self) -> ModemControlLines {
        self.modem_lines
    }

    #[inline]
    pub fn modem_signals(&self) -> Option<ModemInputSignals> {
        self.modem_signals
    }

    #[inline]
    pub fn auto_reconnect(&self) -> bool {
        self.auto_reconnect
    }

    #[inline]
    pub fn tx_echo(&self) -> bool {
        self.tx_echo
    }

    #[inline]
    pub fn metrics(&self) -> &SessionMetrics {
        &self.metrics
    }

    /// Reset cumulative session `RX` and `TX` wire byte counters to zero without clearing logs.
    pub fn reset_byte_counters(&mut self) {
        self.metrics.rx_bytes = 0;
        self.metrics.tx_bytes = 0;
    }

    /// Returns `true` if a capture `.log` exists (either actively connected/reconnecting or post-stop).
    #[inline]
    pub fn has_capture(&self) -> bool {
        self.worker.is_some() || self.log_store.file_path().is_some()
    }

    /// Sequence number (`#1`, `#2`, …) that will be assigned to the next timeline marker.
    #[inline]
    pub fn next_marker_number(&self) -> usize {
        self.marker_seq + 1
    }

    /// Insert a numbered timeline marker banner (`===== [MARK #N · HH:MM:SS.mmm] ... =====`)
    /// into the session's `.log` stream (works live via the serial worker or offline post-stop).
    pub fn insert_marker(&mut self, note: Option<&str>) -> Result<(usize, String)> {
        if self.is_read_only_viewer() {
            bail!("read-only log viewer — timeline markers cannot be appended to historical files");
        }
        if !self.has_capture() {
            bail!("no active capture — connect to a serial port first");
        }
        let seq = self.marker_seq + 1;
        let line = format_marker_line(seq, note);
        if let Some(worker) = &self.worker {
            worker.insert_marker(line.clone())?;
        } else {
            // Ensure any just-stopped worker has finished its final DiskLogWriter flush before
            // appending an offline marker directly to the `.log` file.
            if let Some(prev) = self.exiting_worker.take() {
                let _ = prev.join();
            }
            self.log_store
                .append_offline_marker(&line, self.timestamp_prefix)?;
        }
        self.marker_seq = seq;
        Ok((seq, line))
    }

    #[inline]
    pub fn log_dir(&self) -> &Path {
        &self.log_dir
    }

    /// Update the directory where newly opened serial sessions create timestamped `.log` files.
    /// Passing `None` restores the platform default (`./logs` or `~/Library/Logs/Baud` in `.app`).
    pub fn set_log_dir(&mut self, custom_dir: Option<PathBuf>) {
        self.log_dir = custom_dir
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(default_log_dir);
    }

    #[allow(dead_code)]
    #[inline]
    pub fn log_rotate_mb(&self) -> u32 {
        self.log_rotate_mb
    }

    /// Update the automatic `.log` file split threshold in MiB (`0` = Off), taking effect live
    /// on any active worker as well as subsequent connections.
    pub fn set_log_rotate_mb(&mut self, mb: u32) {
        self.log_rotate_mb = mb;
        if let Some(worker) = &self.worker {
            worker.set_log_rotate_bytes(u64::from(mb) * 1024 * 1024);
        }
    }

    #[inline]
    pub fn transfer(&self) -> Option<&TransferProgress> {
        self.transfer.as_ref()
    }

    #[inline]
    pub fn is_transferring(&self) -> bool {
        self.transfer
            .as_ref()
            .is_some_and(|t| t.phase.is_running())
    }

    pub fn dismiss_transfer(&mut self) {
        if !self.is_transferring() {
            self.transfer = None;
        }
    }

    pub fn start_transfer(&mut self, request: TransferRequest) -> Result<()> {
        if !matches!(self.status, SessionStatus::Connected) {
            bail!("not connected — connect to a serial port before starting file transfer");
        }
        if self.is_transferring() {
            bail!("a file transfer is already in progress");
        }
        validate_transfer_request(&request)?;
        let Some(worker) = &self.worker else {
            bail!("serial worker is not active");
        };
        let file_name = request
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_owned();
        let total_bytes = if request.direction == crate::core::transfer::TransferDirection::Send {
            std::fs::metadata(&request.path).ok().map(|m| m.len())
        } else {
            None
        };
        worker.start_transfer(request.clone())?;
        let initial_phase = if request.protocol.is_raw() {
            TransferPhase::Transferring
        } else {
            TransferPhase::WaitingForPeer
        };
        self.transfer = Some(TransferProgress {
            protocol: request.protocol,
            direction: request.direction,
            phase: initial_phase,
            file_name,
            saved_path: None,
            bytes_transferred: 0,
            total_bytes,
            block_number: 0,
            retries: 0,
            bytes_per_sec: 0.0,
            elapsed_ms: 0,
            message: None,
        });
        Ok(())
    }

    pub fn cancel_transfer(&self) {
        if let Some(worker) = &self.worker {
            worker.cancel_transfer();
        }
    }

    /// Send the ZMODEM cancel sequence (`8x CAN + 10x BS`) when the user dismisses an
    /// auto-triggered `rz`/`sz` file picker so the remote shell exits cleanly immediately.
    pub fn abort_zmodem_offer(&self) {
        if let Some(worker) = &self.worker {
            let _ = worker.send_bytes(ZMODEM_ABORT_SEQUENCE.to_vec(), None);
        }
    }

    pub fn set_framing(&mut self, framing: SerialFraming) {
        self.framing = framing;
    }

    pub fn set_modem_lines_initial(&mut self, lines: ModemControlLines) {
        self.modem_lines = lines;
    }

    pub fn set_dtr(&mut self, level: bool) -> Result<()> {
        self.modem_lines.dtr = level;
        if let Some(worker) = &self.worker {
            worker.set_dtr(level)?;
        }
        Ok(())
    }

    pub fn set_rts(&mut self, level: bool) -> Result<()> {
        if self.framing.flow_control == serialport::FlowControl::Hardware && self.worker.is_some() {
            bail!("RTS is managed by RTS/CTS hardware flow control");
        }
        self.modem_lines.rts = level;
        if let Some(worker) = &self.worker {
            worker.set_rts(level)?;
        }
        Ok(())
    }

    pub fn set_auto_reconnect(&mut self, enabled: bool) {
        self.auto_reconnect = enabled;
        if let Some(worker) = &self.worker {
            worker.set_auto_reconnect(enabled);
        }
    }

    pub fn set_timestamp_prefix(&mut self, enabled: bool) {
        self.timestamp_prefix = enabled;
        if let Some(worker) = &self.worker {
            worker.set_timestamp_prefix(enabled);
        }
    }

    pub fn set_triggers(&mut self, triggers: Vec<AutoTrigger>) {
        self.set_triggers_with_rearm(triggers, false, Vec::new());
    }

    pub fn set_triggers_with_rearm(
        &mut self,
        triggers: Vec<AutoTrigger>,
        rearm_all: bool,
        rearm_ids: Vec<String>,
    ) {
        self.triggers = triggers;
        if let Some(worker) = &self.worker {
            worker.update_triggers_with_rearm(self.triggers.clone(), rearm_all, rearm_ids);
        }
    }

    pub fn set_tx_echo(&mut self, enabled: bool) {
        self.tx_echo = enabled;
    }

    /// Transmit raw VT100 keyboard bytes directly to the serial port without extra echo
    /// (the remote BMC / Linux shell handles interactive echo).
    pub fn send_raw_bytes(&self, payload: Vec<u8>) -> Result<usize> {
        if self.is_transferring() {
            bail!("file transfer in progress");
        }
        let Some(worker) = &self.worker else {
            bail!("not connected — connect to a port before typing");
        };
        let len = payload.len();
        worker.send_bytes(payload, None)?;
        Ok(len)
    }

    /// Transmit FIFO-safe paced terminal paste chunks over the serial port without stalling RX.
    pub fn send_paced_paste(&self, chunks: Vec<(Vec<u8>, u64)>) -> Result<usize> {
        if self.is_transferring() {
            bail!("file transfer in progress");
        }
        let Some(worker) = &self.worker else {
            bail!("not connected — connect to a port before pasting");
        };
        if chunks.is_empty() {
            return Ok(0);
        }
        let total_len: usize = chunks.iter().map(|(b, _)| b.len()).sum();
        if chunks.len() == 1 && chunks[0].1 == 0 {
            let (only, _) = chunks.into_iter().next().unwrap();
            worker.send_bytes(only, None)?;
        } else {
            worker.send_paced_chunks(chunks)?;
        }
        Ok(total_len)
    }

    /// Transmit a single- or multi-line ASCII payload using the selected line ending (`CRLF` / `LF` / `CR` / `None`).
    pub fn send_ascii(&self, text: &str, line_ending: LineEnding) -> Result<usize> {
        if self.is_transferring() {
            bail!("file transfer in progress");
        }
        let Some(worker) = &self.worker else {
            bail!("not connected — connect to a port before sending");
        };

        let eol = line_ending.bytes();
        let normalized_lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();

        let mut payload = Vec::with_capacity(text.len() + normalized_lines.len() * eol.len());
        for (idx, line) in normalized_lines.iter().enumerate() {
            payload.extend_from_slice(line.as_bytes());
            if idx + 1 < normalized_lines.len() {
                if !eol.is_empty() {
                    payload.extend_from_slice(eol);
                } else {
                    payload.push(b'\n');
                }
            } else {
                payload.extend_from_slice(eol);
            }
        }
        let len = payload.len();

        let echo = self.tx_echo.then(|| {
            if normalized_lines.len() <= 1 {
                format!("[TX] >> {text} ({})", line_ending.label())
            } else {
                normalized_lines
                    .iter()
                    .map(|l| format!("[TX] >> {l}"))
                    .collect::<Vec<_>>()
                    .join("\r\n")
            }
        });
        worker.send_bytes(payload, echo)?;
        Ok(len)
    }

    /// Parse and transmit raw HEX bytes (e.g. `"AA 55 01 0F"` for CPLD register writes).
    pub fn send_hex(&self, input: &str) -> Result<usize> {
        Ok(self
            .send_hex_with_checksum(input, HexChecksum::None)?
            .total_bytes)
    }

    /// Parse a HEX string, optionally append a computed CRC / checksum trailer, and send over UART.
    pub fn send_hex_with_checksum(
        &self,
        input: &str,
        checksum: HexChecksum,
    ) -> Result<HexSendOutcome> {
        if self.is_transferring() {
            bail!("file transfer in progress");
        }
        let Some(worker) = &self.worker else {
            bail!("not connected — connect to a port before sending");
        };
        let mut payload = parse_hex_bytes(input)?;
        let (ck_bytes, ck_len) = checksum.compute(&payload);
        let checksum_hex = if ck_len > 0 {
            payload.extend_from_slice(&ck_bytes[..ck_len]);
            Some(format_hex_bytes(&ck_bytes[..ck_len]))
        } else {
            None
        };
        let total_bytes = payload.len();
        let echo = self.tx_echo.then(|| match &checksum_hex {
            Some(ck) => format!(
                "[TX HEX] >> {} ({}: {ck})",
                format_hex_bytes(&payload),
                checksum.short_label()
            ),
            None => format!("[TX HEX] >> {}", format_hex_bytes(&payload)),
        });
        worker.send_bytes(payload, echo)?;
        Ok(HexSendOutcome {
            total_bytes,
            checksum_hex,
        })
    }

    /// Send a hardware UART Break signal pulse on the active port.
    pub fn send_break(&self, duration_ms: u64) -> Result<()> {
        if self.is_transferring() {
            bail!("file transfer in progress");
        }
        let Some(worker) = &self.worker else {
            bail!("not connected — connect to a port before sending Break");
        };
        worker.send_break(duration_ms)
    }

    /// Connect to a physical serial port (`COMx` / `/dev/tty*`), optionally incorporating the
    /// tab's custom device note into the captured `.log` filename.
    pub fn connect(
        &mut self,
        port_name: &str,
        baud_rate: u32,
        framing: SerialFraming,
        note: Option<&str>,
    ) -> Result<(async_channel::Receiver<SerialEvent>, PathBuf)> {
        if self.is_read_only_viewer() {
            bail!("read-only log viewer tab cannot open a serial port");
        }
        self.disconnect();
        self.framing = framing;

        let log_path = LogStore::build_timestamped_log_path(&self.log_dir, port_name, note);
        let max_part_bytes = u64::from(self.log_rotate_mb) * 1024 * 1024;
        let (disk_store, writer) = LogStore::create_disk_with_rotation(
            &log_path,
            SharedString::from(port_channel_tag(port_name)),
            self.timestamp_prefix,
            max_part_bytes,
        )?;

        let config = SerialConfig {
            port_name: port_name.to_owned(),
            baud_rate,
            framing,
            modem_lines: self.modem_lines,
            triggers: self.triggers.clone(),
            auto_reconnect: self.auto_reconnect,
            timestamp_prefix: self.timestamp_prefix,
            log_rotate_bytes: max_part_bytes,
        };

        self.terminal.clear();
        let prev_worker = self.exiting_worker.take();
        let (worker, rx) =
            SerialWorkerHandle::spawn_after(config, writer, self.terminal.clone(), prev_worker)?;
        self.log_store = disk_store;
        self.worker = Some(worker);
        // Stay in Reconnecting/Opening state until the OS thread confirms `serialport::open` succeeded.
        self.status = SessionStatus::Reconnecting(SharedString::from(format!("Opening {port_name}…")));
        self.modem_signals = None;
        self.throughput.reset();
        self.metrics = SessionMetrics::default();
        self.marker_seq = 0;
        self.transfer = None;

        Ok((rx, log_path))
    }

    /// Disconnect the active serial worker thread cleanly while keeping captured `.log` browsable.
    pub fn disconnect(&mut self) {
        if let Some(mut worker) = self.worker.take()
            && let Some(handle) = worker.stop()
        {
            self.exiting_worker = Some(handle);
        }
        if let Some(transfer) = &mut self.transfer
            && transfer.phase.is_running()
        {
            transfer.phase = TransferPhase::Cancelled;
            transfer.message = Some(String::from("Disconnected"));
        }
        self.status = SessionStatus::Disconnected;
        self.modem_signals = None;
        self.throughput.reset();
        self.metrics.lines_per_sec = 0.0;
        self.metrics.bytes_per_sec = 0.0;
    }

    /// Apply a batched event from the background serial worker to session state.
    pub fn apply_event(&mut self, event: SerialEvent) -> SessionEventResult {
        match event {
            SerialEvent::Connected {
                label,
                baud_rate,
                framing,
                log_path,
            } => {
                self.status = SessionStatus::Connected;
                self.framing = framing;
                SessionEventResult {
                    status_message: Some(SharedString::from(format!(
                        "Connected to {label} @ {baud_rate} {} → {}",
                        framing.short_label(),
                        log_path.display()
                    ))),
                    disconnect_kind: None,
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: false,
                    data_added: false,
                    stream_ended: false,
                }
            }
            SerialEvent::BatchCommitted {
                delta_lines,
                delta_rx_bytes,
            } => {
                self.metrics.rx_bytes = self.metrics.rx_bytes.saturating_add(delta_rx_bytes);
                let (lps, bps) = self
                    .throughput
                    .record(Instant::now(), delta_lines, delta_rx_bytes);
                self.metrics.lines_per_sec = lps;
                self.metrics.bytes_per_sec = bps;
                SessionEventResult {
                    status_message: None,
                    disconnect_kind: None,
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: delta_lines > 0,
                    data_added: delta_lines > 0 || delta_rx_bytes > 0,
                    stream_ended: false,
                }
            }
            SerialEvent::LogRotated { path, part_number } => SessionEventResult {
                status_message: Some(SharedString::from(format!(
                    "Log rotated (part #{part_number}) → {}",
                    path.display()
                ))),
                disconnect_kind: None,
                zmodem_offer: None,
                trigger_hit: None,
                lines_added: false,
                data_added: false,
                stream_ended: false,
            },
            SerialEvent::TxCommitted { bytes_sent } => {
                self.metrics.tx_bytes = self.metrics.tx_bytes.saturating_add(bytes_sent);
                SessionEventResult {
                    status_message: None,
                    disconnect_kind: None,
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: false,
                    data_added: false,
                    stream_ended: false,
                }
            }
            SerialEvent::ModemSignals(signals) => {
                self.modem_signals = Some(signals);
                SessionEventResult {
                    status_message: None,
                    disconnect_kind: None,
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: false,
                    data_added: false,
                    stream_ended: false,
                }
            }
            SerialEvent::ControlLineFailed { line, error } => SessionEventResult {
                status_message: Some(SharedString::from(format!(
                    "Failed to set {line}: {error}"
                ))),
                disconnect_kind: None,
                zmodem_offer: None,
                trigger_hit: None,
                lines_added: false,
                data_added: false,
                stream_ended: false,
            },
            SerialEvent::TransferProgress(progress) => {
                let status_message = match progress.phase {
                    TransferPhase::Completed => Some(SharedString::from(format!(
                        "{} complete: {} ({} B)",
                        progress.protocol.short_label(),
                        progress.file_name,
                        progress.bytes_transferred
                    ))),
                    TransferPhase::Cancelled => Some(SharedString::from(format!(
                        "{} cancelled",
                        progress.protocol.short_label()
                    ))),
                    TransferPhase::Failed => Some(SharedString::from(format!(
                        "{} failed: {}",
                        progress.protocol.short_label(),
                        progress.message.as_deref().unwrap_or("error")
                    ))),
                    _ => None,
                };
                self.transfer = Some(progress);
                SessionEventResult {
                    status_message,
                    disconnect_kind: None,
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: false,
                    data_added: false,
                    stream_ended: false,
                }
            }
            SerialEvent::ZmodemOffer(offer) => SessionEventResult {
                status_message: None,
                disconnect_kind: None,
                zmodem_offer: Some(offer),
                trigger_hit: None,
                lines_added: false,
                data_added: false,
                stream_ended: false,
            },
            SerialEvent::TriggerFired(hit) => SessionEventResult {
                status_message: None,
                disconnect_kind: None,
                zmodem_offer: None,
                trigger_hit: Some(hit),
                lines_added: false,
                data_added: false,
                stream_ended: false,
            },
            SerialEvent::Reconnecting { label, reason } => {
                let msg = SharedString::from(format!("Reconnecting {label}… ({reason})"));
                self.status = SessionStatus::Reconnecting(msg.clone());
                if let Some(transfer) = &mut self.transfer
                    && transfer.phase.is_running()
                {
                    transfer.phase = TransferPhase::Failed;
                    transfer.message = Some(String::from("Disconnected"));
                }
                self.modem_signals = None;
                self.throughput.reset();
                self.metrics.lines_per_sec = 0.0;
                self.metrics.bytes_per_sec = 0.0;
                SessionEventResult {
                    status_message: Some(msg),
                    disconnect_kind: None,
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: false,
                    data_added: false,
                    stream_ended: false,
                }
            }
            SerialEvent::Disconnected { kind, reason } => {
                self.status = SessionStatus::Disconnected;
                if let Some(mut worker) = self.worker.take()
                    && let Some(handle) = worker.stop()
                {
                    self.exiting_worker = Some(handle);
                }
                if let Some(transfer) = &mut self.transfer
                    && transfer.phase.is_running()
                {
                    transfer.phase = TransferPhase::Failed;
                    transfer.message = Some(String::from("Disconnected"));
                }
                self.modem_signals = None;
                self.throughput.reset();
                self.metrics.lines_per_sec = 0.0;
                self.metrics.bytes_per_sec = 0.0;
                SessionEventResult {
                    status_message: Some(SharedString::from(reason)),
                    disconnect_kind: Some(kind),
                    zmodem_offer: None,
                    trigger_hit: None,
                    lines_added: false,
                    data_added: false,
                    stream_ended: true,
                }
            }
        }
    }
}

/// Resolve the default disk log directory.
///
/// - macOS `.app` bundle (or `/` cwd): `~/Library/Logs/Baud`
/// - Linux system-installed `/usr/bin/baud` (or `/` cwd): `$XDG_STATE_HOME/baud/logs`
///   (fallback `~/.local/share/baud/logs`)
/// - Windows installed build (Inno Setup `unins000.exe` or `Program Files` / `Local\Programs\Baud`):
///   `%LOCALAPPDATA%\Baud\logs`
/// - Interactive CLI / portable launch: local `./logs`
pub fn default_log_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        let exe = std::env::current_exe().ok();
        let cwd = std::env::current_dir().ok();
        let home = std::env::var_os("HOME").map(PathBuf::from);
        resolve_default_log_dir(exe.as_deref(), cwd.as_deref(), home.as_deref())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let exe = std::env::current_exe().ok();
        let cwd = std::env::current_dir().ok();
        let xdg_state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        resolve_linux_default_log_dir(
            exe.as_deref(),
            cwd.as_deref(),
            xdg_state.as_deref(),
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
        let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        resolve_windows_default_log_dir(exe.as_deref(), has_uninstaller, local_app_data.as_deref())
    }
    #[cfg(not(any(unix, windows)))]
    {
        PathBuf::from("logs")
    }
}

#[cfg(any(windows, test))]
pub(crate) fn is_windows_installed_exe(exe_path: &Path, has_uninstaller: bool) -> bool {
    if has_uninstaller {
        return true;
    }
    let normalized = exe_path
        .to_string_lossy()
        .replace('/', "\\")
        .to_ascii_lowercase();
    normalized.contains("\\program files\\")
        || normalized.contains("\\program files (x86)\\")
        || normalized.contains("\\appdata\\local\\programs\\baud\\")
}

#[cfg(any(windows, test))]
fn resolve_windows_default_log_dir(
    exe_path: Option<&Path>,
    has_uninstaller: bool,
    local_app_data: Option<&Path>,
) -> PathBuf {
    if exe_path.is_some_and(|p| is_windows_installed_exe(p, has_uninstaller))
        && let Some(local) = local_app_data.filter(|p| !p.as_os_str().is_empty())
    {
        return local.join("Baud").join("logs");
    }
    PathBuf::from("logs")
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn resolve_linux_default_log_dir(
    exe_path: Option<&Path>,
    cwd: Option<&Path>,
    xdg_state: Option<&Path>,
    home_dir: Option<&Path>,
) -> PathBuf {
    let installed_in_usr = exe_path.is_some_and(|p| p.starts_with("/usr/"));
    let cwd_is_root = cwd == Some(Path::new("/"));
    if installed_in_usr || cwd_is_root {
        if let Some(state) = xdg_state.filter(|p| !p.as_os_str().is_empty()) {
            return state.join("baud").join("logs");
        }
        if let Some(home) = home_dir {
            return home.join(".local").join("share").join("baud").join("logs");
        }
    }
    PathBuf::from("logs")
}

#[cfg(any(target_os = "macos", test))]
fn is_macos_app_bundle_exe(exe_path: &Path) -> bool {
    let Some(macos_dir) = exe_path.parent() else {
        return false;
    };
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    let Some(bundle_dir) = contents_dir.parent() else {
        return false;
    };
    macos_dir.file_name().and_then(|n| n.to_str()) == Some("MacOS")
        && contents_dir.file_name().and_then(|n| n.to_str()) == Some("Contents")
        && bundle_dir
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
}

#[cfg(any(target_os = "macos", test))]
fn resolve_default_log_dir(
    exe_path: Option<&Path>,
    cwd: Option<&Path>,
    home_dir: Option<&Path>,
) -> PathBuf {
    let in_app_bundle = exe_path.is_some_and(is_macos_app_bundle_exe);
    let cwd_is_root = cwd == Some(Path::new("/"));
    if (in_app_bundle || cwd_is_root)
        && let Some(home) = home_dir
    {
        return home.join("Library").join("Logs").join("Baud");
    }
    PathBuf::from("logs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_macos_app_bundle_log_dir_to_user_library_logs() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            resolve_default_log_dir(
                Some(Path::new("/Applications/Baud.app/Contents/MacOS/baud")),
                Some(Path::new("/")),
                Some(home),
            ),
            PathBuf::from("/Users/tester/Library/Logs/Baud")
        );
        assert_eq!(
            resolve_default_log_dir(
                Some(Path::new("/Users/tester/Projects/Baud/target/release/Baud.app/Contents/MacOS/baud")),
                Some(Path::new("/Users/tester/Projects/Baud")),
                Some(home),
            ),
            PathBuf::from("/Users/tester/Library/Logs/Baud")
        );
        assert_eq!(
            resolve_default_log_dir(
                Some(Path::new("/Users/tester/Projects/Baud/target/debug/baud")),
                Some(Path::new("/Users/tester/Projects/Baud")),
                Some(home),
            ),
            PathBuf::from("logs")
        );
    }

    #[test]
    fn tracks_modem_control_lines_and_clears_input_signals_on_disconnect() {
        let mut session = Session::new();
        assert_eq!(
            session.modem_lines(),
            ModemControlLines {
                dtr: true,
                rts: false
            }
        );
        assert_eq!(session.modem_signals(), None);

        // Pre-configuring DTR/RTS while disconnected updates stored lines cleanly.
        session.set_dtr(false).expect("preset dtr");
        session.set_rts(true).expect("preset rts");
        assert_eq!(
            session.modem_lines(),
            ModemControlLines {
                dtr: false,
                rts: true
            }
        );

        let signals = ModemInputSignals {
            cts: true,
            dsr: true,
            dcd: false,
            ri: true,
        };
        session.apply_event(SerialEvent::ModemSignals(signals));
        assert_eq!(session.modem_signals(), Some(signals));

        session.apply_event(SerialEvent::Disconnected {
            kind: DisconnectKind::Normal,
            reason: String::from("Closed"),
        });
        assert_eq!(session.modem_signals(), None);
    }

    #[test]
    fn tracks_pure_rx_and_tx_byte_counters_and_supports_reset() {
        let mut session = Session::new();
        assert_eq!(session.metrics().rx_bytes, 0);
        assert_eq!(session.metrics().tx_bytes, 0);

        // Newline-free binary RX batch: lines_added is false, data_added is true.
        let r1 = session.apply_event(SerialEvent::BatchCommitted {
            delta_lines: 0,
            delta_rx_bytes: 128,
        });
        assert!(!r1.lines_added);
        assert!(r1.data_added);
        assert_eq!(session.metrics().rx_bytes, 128);

        // Local annotation batch (`[TX]` echo): delta_lines > 0, delta_rx_bytes == 0.
        let r2 = session.apply_event(SerialEvent::BatchCommitted {
            delta_lines: 1,
            delta_rx_bytes: 0,
        });
        assert!(r2.lines_added);
        assert!(r2.data_added);
        assert_eq!(session.metrics().rx_bytes, 128);

        session.apply_event(SerialEvent::TxCommitted { bytes_sent: 32 });
        assert_eq!(session.metrics().tx_bytes, 32);

        session.reset_byte_counters();
        assert_eq!(session.metrics().rx_bytes, 0);
        assert_eq!(session.metrics().tx_bytes, 0);
    }

    #[test]
    fn reconnecting_and_disconnected_events_clear_running_transfer() {
        use crate::core::transfer::{TransferDirection, TransferProtocol};

        let mut session = Session::new();
        session.transfer = Some(TransferProgress {
            protocol: TransferProtocol::Ymodem,
            direction: TransferDirection::Send,
            phase: TransferPhase::WaitingForPeer,
            file_name: String::from("fw.bin"),
            saved_path: None,
            bytes_transferred: 0,
            total_bytes: Some(1024),
            block_number: 0,
            retries: 0,
            bytes_per_sec: 0.0,
            elapsed_ms: 0,
            message: None,
        });
        assert!(session.is_transferring());

        session.apply_event(SerialEvent::Reconnecting {
            label: String::from("COM3"),
            reason: String::from("unplugged"),
        });
        assert!(!session.is_transferring());
        assert_eq!(session.transfer().unwrap().phase, TransferPhase::Failed);
    }

    #[test]
    fn resolves_linux_usr_and_cli_default_log_dirs() {
        let home = Path::new("/home/pi");
        assert_eq!(
            resolve_linux_default_log_dir(
                Some(Path::new("/usr/bin/baud")),
                Some(Path::new("/home/pi")),
                Some(Path::new("/home/pi/.state")),
                Some(home),
            ),
            PathBuf::from("/home/pi/.state/baud/logs")
        );
        assert_eq!(
            resolve_linux_default_log_dir(
                Some(Path::new("/usr/bin/baud")),
                Some(Path::new("/")),
                None,
                Some(home),
            ),
            PathBuf::from("/home/pi/.local/share/baud/logs")
        );
        assert_eq!(
            resolve_linux_default_log_dir(
                Some(Path::new("/home/pi/Baud/target/debug/baud")),
                Some(Path::new("/home/pi/Baud")),
                None,
                Some(home),
            ),
            PathBuf::from("logs")
        );
    }

    #[test]
    fn resolves_windows_installed_and_portable_default_log_dirs() {
        let local = Path::new(r"C:\Users\tester\AppData\Local");
        assert_eq!(
            resolve_windows_default_log_dir(
                Some(Path::new(r"C:\Users\tester\AppData\Local\Programs\Baud\baud.exe")),
                true,
                Some(local),
            ),
            local.join("Baud").join("logs")
        );
        assert_eq!(
            resolve_windows_default_log_dir(
                Some(Path::new(r"C:\Program Files\Baud\baud.exe")),
                false,
                Some(local),
            ),
            local.join("Baud").join("logs")
        );
        assert_eq!(
            resolve_windows_default_log_dir(
                Some(Path::new(r"D:\Portable\Baud\baud.exe")),
                false,
                Some(local),
            ),
            PathBuf::from("logs")
        );
    }
}
