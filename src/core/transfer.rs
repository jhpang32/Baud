use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};

// Standard XMODEM / YMODEM ASCII control bytes.
const SOH: u8 = 0x01; // 128-byte data block
const STX: u8 = 0x02; // 1024-byte data block
const EOT: u8 = 0x04; // End of transmission
const ACK: u8 = 0x06; // Positive acknowledge
const NAK: u8 = 0x15; // Negative acknowledge / 8-bit checksum request
const CAN: u8 = 0x18; // Cancel transfer
const CRC_REQ: u8 = b'C'; // 0x43 — CRC-16/XMODEM request
const SUB: u8 = 0x1A; // CP/M EOF padding byte

const BLOCK_128: usize = 128;
const BLOCK_1024: usize = 1024;

const MAX_RETRIES: u32 = 10;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
const PACKET_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_INTERVAL: Duration = Duration::from_secs(2);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(50);

/// Standard lrzsz/YMODEM/XMODEM abort burst (8x CAN + 8x BS).
/// Sending 8x CAN satisfies both X/YMODEM's 2-CAN rule and ZMODEM's 5-CAN rule,
/// while trailing BS erases echoed `^X` if the peer has already returned to a shell.
const CANCEL_BURST: &[u8] = &[
    CAN, CAN, CAN, CAN, CAN, CAN, CAN, CAN, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
];
const CANCEL_IN_FLIGHT_WAIT: Duration = Duration::from_millis(400);
const CANCEL_PURGE_SETTLE: Duration = Duration::from_millis(45);
const CANCEL_WAVE_LISTEN: Duration = Duration::from_millis(250);
const CANCEL_RX_QUIET_GAP: Duration = Duration::from_millis(60);
const CANCEL_MAX_WAVES: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CancelTiming {
    /// Peer is idle or we are aborting due to timeout/retry exhaustion.
    Immediate,
    /// Peer may have just emitted ACK/NAK/'C' and be about to call `purgeline(0)` (`tcflush`).
    AfterPeerReply,
    /// We just transmitted a frame/EOT; wait briefly for peer's ACK/NAK and `purgeline(0)` first.
    AfterTxFrame,
    /// Cancelled mid-receive while the remote sender may still be streaming a data block.
    DuringRxFrame,
}

/// Maximum chunk size for raw file streaming (`4 KiB`) to bound RAM strictly in O(1).
pub const MAX_RAW_CHUNK_BYTES: usize = 4096;

/// Maximum configurable inter-line or inter-chunk pacing delay (`60,000 ms`).
pub const MAX_RAW_DELAY_MS: u32 = 60_000;

/// Line-ending policy for line-by-line raw script streaming (`TransferProtocol::Raw`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RawLineEnding {
    /// Preserve exact line endings from the source file (`\r\n`, `\n`, or none at EOF).
    #[default]
    AsIs,
    CrLf,
    Lf,
    Cr,
}

impl RawLineEnding {
    pub fn label(self) -> &'static str {
        match self {
            Self::AsIs => "As-Is",
            Self::CrLf => "CRLF",
            Self::Lf => "LF",
            Self::Cr => "CR",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::AsIs => Self::CrLf,
            Self::CrLf => Self::Lf,
            Self::Lf => Self::Cr,
            Self::Cr => Self::AsIs,
        }
    }

    fn eol_bytes(self, orig: &[u8]) -> &'static [u8] {
        match self {
            Self::AsIs => match orig {
                b"\r\n" => b"\r\n",
                b"\n" => b"\n",
                b"\r" => b"\r",
                _ => b"",
            },
            Self::CrLf => b"\r\n",
            Self::Lf => b"\n",
            Self::Cr => b"\r",
        }
    }
}

/// Pacing configuration for raw (protocol-less) serial file transmission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawSendMode {
    /// Stream text scripts line-by-line with optional line-ending conversion and inter-line delay.
    Line {
        line_ending: RawLineEnding,
        delay_ms: u32,
    },
    /// Stream arbitrary binary/raw files in fixed byte chunks (`1..=4096` B) with inter-chunk delay.
    Chunk {
        chunk_bytes: usize,
        delay_ms: u32,
    },
}

impl RawSendMode {
    pub fn delay_ms(self) -> u32 {
        match self {
            Self::Line { delay_ms, .. } | Self::Chunk { delay_ms, .. } => delay_ms,
        }
    }

    pub fn summary_label(self) -> String {
        match self {
            Self::Line {
                line_ending,
                delay_ms,
            } => format!("Line · {} · {}ms", line_ending.label(), delay_ms),
            Self::Chunk {
                chunk_bytes,
                delay_ms,
            } => format!("Chunk {}B · {}ms", chunk_bytes, delay_ms),
        }
    }
}

/// Supported serial file transfer protocols.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferProtocol {
    /// Standard XMODEM (128-byte blocks, auto CRC-16 with 8-bit checksum fallback).
    Xmodem,
    /// XMODEM-1K (1024-byte blocks with 128-byte short tail, auto CRC-16 / checksum fallback).
    Xmodem1k,
    /// YMODEM batch protocol (Block 0 filename + exact byte size, 1024-byte CRC-16 blocks).
    Ymodem,
    /// ZMODEM streaming protocol (CRC-32, auto-trigger on `rz`/`sz`, batch & fast streaming).
    Zmodem,
    /// Protocol-less raw file streaming with configurable line/chunk pacing delay (`no rz/rx` needed).
    Raw(RawSendMode),
}

impl TransferProtocol {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Xmodem => "XMODEM-128",
            Self::Xmodem1k => "XMODEM-1K",
            Self::Ymodem => "YMODEM",
            Self::Zmodem => "ZMODEM",
            Self::Raw(_) => "RAW",
        }
    }

    #[inline]
    pub fn is_raw(self) -> bool {
        matches!(self, Self::Raw(_))
    }
}

/// Transfer direction relative to Baud (host PC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Send,
    Receive,
}

/// Lifecycle phase of an active or recently finished file transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferPhase {
    WaitingForPeer,
    Transferring,
    Finishing,
    Completed,
    Cancelled,
    Failed,
}

impl TransferPhase {
    pub fn is_running(self) -> bool {
        matches!(
            self,
            Self::WaitingForPeer | Self::Transferring | Self::Finishing
        )
    }
}

/// Request sent from the UI to the dedicated serial OS worker thread.
#[derive(Debug, Clone)]
pub struct TransferRequest {
    pub protocol: TransferProtocol,
    pub direction: TransferDirection,
    /// Source file (for `Send`), destination file (for `Xmodem`/`Xmodem1k` `Receive`),
    /// or destination directory (for `Ymodem` `Receive`).
    pub path: PathBuf,
}

/// Progress snapshot emitted periodically from the serial OS worker thread to the UI.
#[derive(Debug, Clone)]
pub struct TransferProgress {
    pub protocol: TransferProtocol,
    pub direction: TransferDirection,
    pub phase: TransferPhase,
    pub file_name: String,
    pub saved_path: Option<PathBuf>,
    pub bytes_transferred: u64,
    pub total_bytes: Option<u64>,
    pub block_number: u32,
    pub retries: u32,
    pub bytes_per_sec: f64,
    pub elapsed_ms: u64,
    pub message: Option<String>,
}

impl TransferProgress {
    fn new(
        protocol: TransferProtocol,
        direction: TransferDirection,
        file_name: String,
        total_bytes: Option<u64>,
    ) -> Self {
        Self {
            protocol,
            direction,
            phase: TransferPhase::WaitingForPeer,
            file_name,
            saved_path: None,
            bytes_transferred: 0,
            total_bytes,
            block_number: 0,
            retries: 0,
            bytes_per_sec: 0.0,
            elapsed_ms: 0,
            message: None,
        }
    }

    pub fn fraction(&self) -> Option<f32> {
        let total = self.total_bytes?;
        if total == 0 {
            return Some(if self.phase == TransferPhase::Completed {
                1.0
            } else {
                0.0
            });
        }
        Some((self.bytes_transferred as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CheckMode {
    Checksum8,
    Crc16,
}

/// Compute CRC-16/XMODEM (CCITT, polynomial `0x1021`, init `0x0000`, unreflected).
pub fn crc16_xmodem(data: &[u8]) -> u16 {
    const TABLE: [u16; 256] = build_crc16_table();
    let mut crc: u16 = 0;
    for &byte in data {
        let idx = ((crc >> 8) as u8 ^ byte) as usize;
        crc = (crc << 8) ^ TABLE[idx];
    }
    crc
}

const fn build_crc16_table() -> [u16; 256] {
    let mut table = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut crc = (i as u16) << 8;
        let mut bit = 0;
        while bit < 8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
}

fn checksum8(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b))
}

/// Buffered reader adapter over a blocking `Read + Write` serial port with short read timeouts.
struct PortIo<'a, P: Read + Write + ?Sized> {
    port: &'a mut P,
    rx_buf: VecDeque<u8>,
    scratch: [u8; 2048],
}

enum ReadByteResult {
    Byte(u8),
    Timeout,
    Cancelled,
}

enum RawRead {
    Byte(u8),
    Timeout,
    Closed,
}

fn sleep_interruptible(duration: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(10)));
    }
    !stop.load(Ordering::Relaxed)
}

impl<'a, P: Read + Write + ?Sized> PortIo<'a, P> {
    fn new(port: &'a mut P) -> Self {
        Self {
            port,
            rx_buf: VecDeque::with_capacity(2048),
            scratch: [0u8; 2048],
        }
    }

    fn write_all_flush(&mut self, bytes: &[u8]) -> io::Result<()> {
        // Never call `port.flush()` (`FlushFileBuffers` on Windows) in the serial transfer hot
        // path — USB-UART drivers (CH34x / CP210x / usbser.sys) can deadlock under full-duplex
        // bursts. `write_all` submits directly to the OS UART TX ring buffer.
        self.port.write_all(bytes)
    }

    fn send_byte(&mut self, b: u8) -> io::Result<()> {
        self.write_all_flush(&[b])
    }

    fn read_raw_until(&mut self, deadline: Instant, stop: &AtomicBool) -> RawRead {
        if let Some(b) = self.rx_buf.pop_front() {
            return RawRead::Byte(b);
        }
        loop {
            if stop.load(Ordering::Relaxed) {
                return RawRead::Closed;
            }
            if Instant::now() >= deadline {
                return RawRead::Timeout;
            }
            match self.port.read(&mut self.scratch) {
                Ok(0) => return RawRead::Closed,
                Ok(n) => {
                    self.rx_buf.extend(&self.scratch[..n]);
                    if let Some(b) = self.rx_buf.pop_front() {
                        return RawRead::Byte(b);
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(_) => return RawRead::Closed,
            }
        }
    }

    /// Cleanly abort the remote XMODEM/YMODEM peer (`rb`/`rx`/`sb`/`sx`/U-Boot).
    ///
    /// Crucial detail for `lrzsz` (`rb` / `rx`): after receiving a block, `wcrx()` sends `ACK`
    /// and immediately calls `purgeline(0)` (`tcflush(TCIFLUSH)`) before entering `wcgetsec()`.
    /// Sending `CAN` while our previous frame is still in flight causes `purgeline(0)` to wipe
    /// the cancel bytes and leaves `rb` stuck until its ~60s timeout. We therefore synchronize
    /// with the peer's reply / `purgeline(0)` settle window and re-send if the peer re-prompts.
    fn send_cancel(&mut self, timing: CancelTiming, stop: &AtomicBool) {
        if stop.load(Ordering::Relaxed) {
            let _ = self.write_all_flush(CANCEL_BURST);
            return;
        }

        match timing {
            CancelTiming::AfterTxFrame => {
                let wait_deadline = Instant::now() + CANCEL_IN_FLIGHT_WAIT;
                loop {
                    match self.read_raw_until(wait_deadline, stop) {
                        RawRead::Byte(CAN) => return,
                        RawRead::Byte(ACK | NAK | CRC_REQ) => {
                            if !sleep_interruptible(CANCEL_PURGE_SETTLE, stop) {
                                return;
                            }
                            break;
                        }
                        RawRead::Byte(_) => continue,
                        RawRead::Closed => return,
                        RawRead::Timeout => break,
                    }
                }
            }
            CancelTiming::AfterPeerReply => {
                if !sleep_interruptible(CANCEL_PURGE_SETTLE, stop) {
                    let _ = self.write_all_flush(CANCEL_BURST);
                    return;
                }
            }
            CancelTiming::Immediate | CancelTiming::DuringRxFrame => {}
        }

        let is_rx_cancel = timing == CancelTiming::DuringRxFrame;

        for wave in 0..CANCEL_MAX_WAVES {
            if self.write_all_flush(CANCEL_BURST).is_err() {
                return;
            }
            if wave + 1 == CANCEL_MAX_WAVES || stop.load(Ordering::Relaxed) {
                return;
            }

            let wave_deadline = Instant::now() + CANCEL_WAVE_LISTEN;
            let mut saw_retry_signal = false;
            let mut saw_rx_stream = false;
            let mut rx_bytes_seen = 0usize;
            let mut last_rx_at: Option<Instant> = None;

            loop {
                let step_deadline = if saw_rx_stream {
                    let quiet_at = last_rx_at.unwrap_or_else(Instant::now) + CANCEL_RX_QUIET_GAP;
                    wave_deadline.min(quiet_at)
                } else {
                    wave_deadline
                };

                match self.read_raw_until(step_deadline, stop) {
                    RawRead::Byte(CAN) => {
                        // Peer echoed its own `canit()` sequence — remote abort confirmed.
                        return;
                    }
                    RawRead::Byte(ACK | NAK | CRC_REQ) if !is_rx_cancel => {
                        // Peer's `purgeline(0)` or retry prompt fired after our wave; settle & resend.
                        saw_retry_signal = true;
                        break;
                    }
                    RawRead::Byte(SOH | STX) => {
                        saw_rx_stream = true;
                        rx_bytes_seen += 1;
                        last_rx_at = Some(Instant::now());
                    }
                    RawRead::Byte(_) => {
                        rx_bytes_seen += 1;
                        last_rx_at = Some(Instant::now());
                        if is_rx_cancel && rx_bytes_seen >= 8 {
                            saw_rx_stream = true;
                        }
                    }
                    RawRead::Closed => return,
                    RawRead::Timeout => break,
                }
            }

            if saw_retry_signal {
                if !sleep_interruptible(CANCEL_PURGE_SETTLE, stop) {
                    return;
                }
                continue;
            }
            if saw_rx_stream {
                continue;
            }
            // Line stayed quiet after CANCEL_BURST (silent peer or no active remote transfer).
            return;
        }
    }

    fn clear_buffered_rx(&mut self) {
        self.rx_buf.clear();
        // Best-effort single non-blocking drain of stale bytes already sitting in the OS buffer.
        if let Ok(n) = self.port.read(&mut self.scratch)
            && n > 0
        {
            let _ = n;
        }
    }

    fn read_byte_until(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> io::Result<ReadByteResult> {
        if let Some(b) = self.rx_buf.pop_front() {
            return Ok(ReadByteResult::Byte(b));
        }

        loop {
            if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                return Ok(ReadByteResult::Cancelled);
            }
            if Instant::now() >= deadline {
                return Ok(ReadByteResult::Timeout);
            }

            match self.port.read(&mut self.scratch) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "serial port closed during file transfer",
                    ));
                }
                Ok(n) => {
                    self.rx_buf.extend(&self.scratch[..n]);
                    if let Some(b) = self.rx_buf.pop_front() {
                        return Ok(ReadByteResult::Byte(b));
                    }
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn read_exact_until(
        &mut self,
        out: &mut [u8],
        deadline: Instant,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> io::Result<Option<bool>> {
        // Returns Ok(Some(true)) on full read, Ok(Some(false)) on timeout, Ok(None) on cancel.
        let mut filled = 0usize;
        while filled < out.len() {
            while filled < out.len() {
                let Some(b) = self.rx_buf.pop_front() else {
                    break;
                };
                out[filled] = b;
                filled += 1;
            }
            if filled == out.len() {
                return Ok(Some(true));
            }
            if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if Instant::now() >= deadline {
                return Ok(Some(false));
            }

            match self.port.read(&mut self.scratch) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "serial port closed during file transfer",
                    ));
                }
                Ok(n) => {
                    self.rx_buf.extend(&self.scratch[..n]);
                }
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    continue;
                }
                Err(err) => return Err(err),
            }
        }
        Ok(Some(true))
    }
}

/// Execute an XMODEM / XMODEM-1K / YMODEM file transfer over an already-open serial port.
///
/// Always emits a terminal [`TransferProgress`] (`Completed`, `Cancelled`, or `Failed`) via
/// `on_progress` and returns that final snapshot.
pub fn run_transfer<P, F>(
    port: &mut P,
    request: &TransferRequest,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    mut on_progress: F,
) -> TransferProgress
where
    P: Read + Write + ?Sized,
    F: FnMut(TransferProgress),
{
    if request.protocol == TransferProtocol::Zmodem {
        return crate::core::zmodem::run_zmodem_transfer(port, request, cancel, stop, on_progress);
    }
    if request.protocol.is_raw() {
        let mut sender = match RawFileSender::open(request) {
            Ok(s) => s,
            Err(err) => {
                let mut prog = TransferProgress::new(
                    request.protocol,
                    TransferDirection::Send,
                    String::from("file"),
                    None,
                );
                prog.phase = TransferPhase::Failed;
                prog.message = Some(err.to_string());
                on_progress(prog.clone());
                return prog;
            }
        };
        on_progress(sender.initial_progress());
        return loop {
            match sender.step(port, cancel, stop) {
                RawStepOutcome::Waiting(wait) => {
                    if !sleep_interruptible(wait, stop) {
                        continue;
                    }
                }
                RawStepOutcome::Sent { progress, .. } => {
                    if let Some(p) = progress {
                        on_progress(p);
                    }
                }
                RawStepOutcome::Finished { progress: final_prog, .. } => {
                    on_progress(final_prog.clone());
                    break final_prog;
                }
            }
        };
    }
    let initial_name = request
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_owned();
    let initial_total = if request.direction == TransferDirection::Send {
        fs::metadata(&request.path).ok().map(|m| m.len())
    } else {
        None
    };

    let mut progress = TransferProgress::new(
        request.protocol,
        request.direction,
        initial_name,
        initial_total,
    );
    let started = Instant::now();
    let mut last_emit = Instant::now()
        .checked_sub(PROGRESS_EMIT_INTERVAL)
        .unwrap_or(started);

    let mut emit = |prog: &mut TransferProgress, force: bool| {
        let elapsed = started.elapsed();
        prog.elapsed_ms = elapsed.as_millis() as u64;
        let secs = elapsed.as_secs_f64();
        prog.bytes_per_sec = if secs > 0.05 {
            prog.bytes_transferred as f64 / secs
        } else {
            0.0
        };
        if force || last_emit.elapsed() >= PROGRESS_EMIT_INTERVAL {
            last_emit = Instant::now();
            on_progress(prog.clone());
        }
    };

    emit(&mut progress, true);

    let result = match request.direction {
        TransferDirection::Send => run_send(port, request, cancel, stop, &mut progress, &mut emit),
        TransferDirection::Receive => {
            run_receive(port, request, cancel, stop, &mut progress, &mut emit)
        }
    };

    match result {
        Ok(()) => {
            progress.phase = TransferPhase::Completed;
            progress.message = None;
        }
        Err(TransferOutcomeError::Cancelled(reason)) => {
            progress.phase = TransferPhase::Cancelled;
            progress.message = Some(reason);
        }
        Err(TransferOutcomeError::Failed(err)) => {
            progress.phase = TransferPhase::Failed;
            progress.message = Some(err.to_string());
        }
    }

    emit(&mut progress, true);
    progress
}

enum TransferOutcomeError {
    Cancelled(String),
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for TransferOutcomeError {
    fn from(value: anyhow::Error) -> Self {
        Self::Failed(value)
    }
}

impl From<io::Error> for TransferOutcomeError {
    fn from(value: io::Error) -> Self {
        Self::Failed(value.into())
    }
}

fn run_send<P, E>(
    port: &mut P,
    request: &TransferRequest,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> std::result::Result<(), TransferOutcomeError>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let file = File::open(&request.path)
        .with_context(|| format!("failed to open {}", request.path.display()))?;
    let total_size = file
        .metadata()
        .with_context(|| format!("failed to stat {}", request.path.display()))?
        .len();
    progress.total_bytes = Some(total_size);
    progress.file_name = request
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file.bin")
        .to_owned();
    emit(progress, true);

    let mut io = PortIo::new(port);

    // 1. Wait for receiver handshake ('C' for CRC-16, or NAK for 8-bit checksum in XMODEM).
    let check_mode = wait_sender_handshake(
        &mut io,
        request.protocol == TransferProtocol::Ymodem,
        HANDSHAKE_TIMEOUT,
        cancel,
        stop,
    )?;

    progress.phase = TransferPhase::Transferring;
    emit(progress, true);

    // 2. For YMODEM, transmit Block 0 metadata frame (<name>\0<size>\0) and wait for ACK + 'C'.
    if request.protocol == TransferProtocol::Ymodem {
        let header_payload = build_ymodem_header_block(&progress.file_name, total_size);
        let use_1k_header = header_payload.len() > BLOCK_128;
        let frame = encode_frame(0, &header_payload, use_1k_header, CheckMode::Crc16);
        send_frame_with_retries(
            &mut io,
            &frame,
            true,
            cancel,
            stop,
            progress,
            emit,
        )?;

        // Wait for receiver's 'C' inviting data blocks (some receivers send it immediately after ACK).
        let _ = wait_sender_handshake(&mut io, true, PACKET_TIMEOUT * 2, cancel, stop)?;
    }

    // 3. Stream file blocks strictly in O(1) RAM via BufReader.
    let mut reader = BufReader::with_capacity(16 * 1024, file);
    let mut block_buf = [0u8; BLOCK_1024];
    let mut seq: u8 = 1;
    let mut sent_blocks: u32 = 0;
    let mut remaining = total_size;

    // XMODEM must send at least one block even for an empty file; YMODEM skips data phase for 0-byte files.
    let must_send_empty_block = total_size == 0 && request.protocol != TransferProtocol::Ymodem;

    while remaining > 0 || must_send_empty_block {
        // 8-bit checksum receivers (e.g. BusyBox `rx`, default `lrzsz rx`) expect 128B SOH blocks.
        let want_1k = match (request.protocol, check_mode) {
            (TransferProtocol::Xmodem | TransferProtocol::Raw(_), _)
            | (_, CheckMode::Checksum8) => false,
            (
                TransferProtocol::Xmodem1k | TransferProtocol::Ymodem | TransferProtocol::Zmodem,
                CheckMode::Crc16,
            ) => remaining > BLOCK_128 as u64,
        };
        let block_len = if want_1k { BLOCK_1024 } else { BLOCK_128 };
        let to_read = (remaining as usize).min(block_len);

        let payload = &mut block_buf[..block_len];
        if to_read > 0 {
            reader.read_exact(&mut payload[..to_read])?;
        }
        payload[to_read..].fill(SUB);

        let frame = encode_frame(seq, payload, want_1k, check_mode);
        // In YMODEM, receivers re-send `'C'` if Block 1 is lost/corrupted; accept `'C'` as an
        // immediate retransmit trigger on Block 1 so we don't stall 5s waiting for PACKET_TIMEOUT.
        let allow_crc_reprobe = request.protocol == TransferProtocol::Ymodem && sent_blocks == 0;
        send_frame_with_retries(
            &mut io,
            &frame,
            allow_crc_reprobe,
            cancel,
            stop,
            progress,
            emit,
        )?;

        seq = seq.wrapping_add(1);
        sent_blocks += 1;
        remaining = remaining.saturating_sub(to_read as u64);
        progress.bytes_transferred = total_size.saturating_sub(remaining);
        progress.block_number = sent_blocks;
        emit(progress, false);

        if must_send_empty_block {
            break;
        }
    }

    // 4. EOT handshake (handles both single-EOT XMODEM and double-EOT YMODEM receivers).
    progress.phase = TransferPhase::Finishing;
    emit(progress, true);
    finish_sender_eot(&mut io, cancel, stop, progress, emit)?;

    // 5. For YMODEM, wait for final 'C' and send empty Block 0 to terminate batch session.
    if request.protocol == TransferProtocol::Ymodem {
        let _ = wait_sender_handshake(&mut io, true, PACKET_TIMEOUT, cancel, stop);
        let empty_header = [0u8; BLOCK_128];
        let end_frame = encode_frame(0, &empty_header, false, CheckMode::Crc16);
        // Best-effort final ACK (some bootloaders finish right after receiving empty Block 0).
        let _ = send_frame_with_retries(&mut io, &end_frame, false, cancel, stop, progress, emit);
    }

    Ok(())
}

fn wait_sender_handshake<P: Read + Write + ?Sized>(
    io: &mut PortIo<'_, P>,
    require_crc: bool,
    timeout: Duration,
    cancel: &AtomicBool,
    stop: &AtomicBool,
) -> std::result::Result<CheckMode, TransferOutcomeError> {
    let deadline = Instant::now() + timeout;
    let mut consecutive_can = 0u8;

    loop {
        match io.read_byte_until(deadline, cancel, stop)? {
            ReadByteResult::Cancelled => {
                io.send_cancel(CancelTiming::AfterPeerReply, stop);
                return Err(TransferOutcomeError::Cancelled(String::from(
                    "Transfer cancelled",
                )));
            }
            ReadByteResult::Timeout => {
                return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                    "Timed out waiting for receiver handshake ('C' / NAK)"
                )));
            }
            ReadByteResult::Byte(CRC_REQ) => return Ok(CheckMode::Crc16),
            ReadByteResult::Byte(NAK) if !require_crc => return Ok(CheckMode::Checksum8),
            ReadByteResult::Byte(CAN) => {
                consecutive_can += 1;
                if consecutive_can >= 2 {
                    return Err(TransferOutcomeError::Cancelled(String::from(
                        "Cancelled by remote receiver",
                    )));
                }
            }
            ReadByteResult::Byte(_) => {
                // Ignore unrelated shell banner/echo bytes (e.g. U-Boot "Ready for binary download...").
                consecutive_can = 0;
            }
        }
    }
}

fn send_frame_with_retries<P, E>(
    io: &mut PortIo<'_, P>,
    frame: &[u8],
    is_header: bool,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> std::result::Result<(), TransferOutcomeError>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    for attempt in 0..=MAX_RETRIES {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            io.send_cancel(CancelTiming::AfterPeerReply, stop);
            return Err(TransferOutcomeError::Cancelled(String::from(
                "Transfer cancelled",
            )));
        }

        io.write_all_flush(frame)?;

        let deadline = Instant::now() + PACKET_TIMEOUT;
        let mut consecutive_can = 0u8;

        loop {
            match io.read_byte_until(deadline, cancel, stop)? {
                ReadByteResult::Cancelled => {
                    io.send_cancel(CancelTiming::AfterTxFrame, stop);
                    return Err(TransferOutcomeError::Cancelled(String::from(
                        "Transfer cancelled",
                    )));
                }
                ReadByteResult::Timeout => {
                    if attempt == MAX_RETRIES {
                        io.send_cancel(CancelTiming::Immediate, stop);
                        return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                            "Receiver stopped responding after {MAX_RETRIES} retries"
                        )));
                    }
                    progress.retries += 1;
                    emit(progress, true);
                    break;
                }
                ReadByteResult::Byte(ACK) => return Ok(()),
                ReadByteResult::Byte(NAK) => {
                    if attempt == MAX_RETRIES {
                        io.send_cancel(CancelTiming::AfterPeerReply, stop);
                        return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                            "Transfer aborted: too many NAK retries ({MAX_RETRIES})"
                        )));
                    }
                    progress.retries += 1;
                    emit(progress, true);
                    break;
                }
                ReadByteResult::Byte(CRC_REQ) if is_header => {
                    // Receiver re-probed 'C' before seeing our Block 0; retry immediately.
                    if attempt == MAX_RETRIES {
                        io.send_cancel(CancelTiming::AfterPeerReply, stop);
                        return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                            "Receiver rejected YMODEM header after {MAX_RETRIES} retries"
                        )));
                    }
                    progress.retries += 1;
                    emit(progress, true);
                    break;
                }
                ReadByteResult::Byte(CAN) => {
                    consecutive_can += 1;
                    if consecutive_can >= 2 {
                        return Err(TransferOutcomeError::Cancelled(String::from(
                            "Cancelled by remote receiver",
                        )));
                    }
                }
                ReadByteResult::Byte(_) => {
                    consecutive_can = 0;
                }
            }
        }
    }

    Err(TransferOutcomeError::Failed(anyhow::anyhow!(
        "Transfer failed after maximum retries"
    )))
}

fn finish_sender_eot<P, E>(
    io: &mut PortIo<'_, P>,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> std::result::Result<(), TransferOutcomeError>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    for attempt in 0..=MAX_RETRIES {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            io.send_cancel(CancelTiming::AfterPeerReply, stop);
            return Err(TransferOutcomeError::Cancelled(String::from(
                "Transfer cancelled",
            )));
        }

        io.send_byte(EOT)?;
        let deadline = Instant::now() + PACKET_TIMEOUT;
        let mut consecutive_can = 0u8;

        loop {
            match io.read_byte_until(deadline, cancel, stop)? {
                ReadByteResult::Cancelled => {
                    io.send_cancel(CancelTiming::AfterTxFrame, stop);
                    return Err(TransferOutcomeError::Cancelled(String::from(
                        "Transfer cancelled",
                    )));
                }
                ReadByteResult::Timeout => {
                    if attempt == MAX_RETRIES {
                        return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                            "Timed out waiting for EOT acknowledgement"
                        )));
                    }
                    progress.retries += 1;
                    emit(progress, true);
                    break;
                }
                ReadByteResult::Byte(ACK) => return Ok(()),
                ReadByteResult::Byte(NAK) => {
                    // Standard YMODEM receivers NAK the first EOT and ACK the second EOT.
                    break;
                }
                ReadByteResult::Byte(CAN) => {
                    consecutive_can += 1;
                    if consecutive_can >= 2 {
                        return Err(TransferOutcomeError::Cancelled(String::from(
                            "Cancelled by remote receiver",
                        )));
                    }
                }
                ReadByteResult::Byte(_) => {
                    consecutive_can = 0;
                }
            }
        }
    }

    Err(TransferOutcomeError::Failed(anyhow::anyhow!(
        "EOT was not acknowledged after {MAX_RETRIES} attempts"
    )))
}

fn run_receive<P, E>(
    port: &mut P,
    request: &TransferRequest,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> std::result::Result<(), TransferOutcomeError>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let mut io = PortIo::new(port);
    io.clear_buffered_rx();

    let is_ymodem = request.protocol == TransferProtocol::Ymodem;
    let mut check_mode = CheckMode::Crc16;
    let mut next_ymodem_header: Option<YmodemHeader> = None;
    let mut files_received = 0u32;

    let save_dir = if request.path.is_dir() {
        request.path.clone()
    } else {
        request
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    };

    // Outer loop supports YMODEM multi-file batches (`sb file1 file2 ...`) until empty Block 0.
    loop {
        // 1. Handshake & optional YMODEM Block 0 header.
        let (target_path, expected_size, first_data_frame) = if is_ymodem {
            let header = match next_ymodem_header.take() {
                Some(h) => h,
                None => receive_ymodem_header(&mut io, cancel, stop, progress, emit)?,
            };
            let sanitized = sanitize_filename(&header.file_name);
            let full_path = save_dir.join(&sanitized);
            progress.file_name = sanitized;
            progress.total_bytes = header.file_size;
            progress.saved_path = Some(full_path.clone());
            progress.phase = TransferPhase::Transferring;
            emit(progress, true);

            // ACK Block 0, then request data blocks with 'C'.
            io.send_byte(ACK)?;
            io.send_byte(CRC_REQ)?;
            (full_path, header.file_size, None)
        } else {
            let full_path = request.path.clone();
            progress.file_name = full_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("received.bin")
                .to_owned();
            progress.saved_path = Some(full_path.clone());
            emit(progress, true);

            // Probe with 'C' (CRC-16), then fall back to NAK (8-bit checksum) after 3 probes.
            let (mode, first_frame) =
                receive_xmodem_first_frame(&mut io, cancel, stop, progress, emit)?;
            check_mode = mode;
            progress.phase = TransferPhase::Transferring;
            emit(progress, true);
            (full_path, None, Some(first_frame))
        };

        if let Some(parent) = target_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create directory {}", parent.display()))?;
        }

        let file = File::create(&target_path)
            .with_context(|| format!("failed to create {}", target_path.display()))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let mut written_bytes: u64 = 0;
        let mut expected_seq: u8 = 1;
        let mut file_blocks: u32 = 0;
        let mut recv_blocks: u32 = progress.block_number;

        // Helper to persist a validated data block while trimming trailing bytes to exact YMODEM size.
        let mut write_data_payload = |payload: &[u8],
                                      file_blocks: &mut u32,
                                      progress: &mut TransferProgress|
         -> io::Result<()> {
            let to_write = match expected_size {
                Some(total) => {
                    let rem = total.saturating_sub(written_bytes);
                    (payload.len() as u64).min(rem) as usize
                }
                None => payload.len(),
            };
            if to_write > 0 {
                writer.write_all(&payload[..to_write])?;
                written_bytes += to_write as u64;
            }
            *file_blocks += 1;
            recv_blocks += 1;
            progress.bytes_transferred = written_bytes;
            progress.block_number = recv_blocks;
            Ok(())
        };

        // Process pre-read first XMODEM frame if present.
        if let Some(frame) = first_data_frame {
            match frame {
                IncomingFrame::Data { seq, payload } => {
                    if seq == 1 {
                        write_data_payload(&payload, &mut file_blocks, progress)?;
                        expected_seq = expected_seq.wrapping_add(1);
                        io.send_byte(ACK)?;
                        emit(progress, false);
                    } else {
                        io.send_byte(NAK)?;
                    }
                }
                IncomingFrame::Eot => {
                    io.send_byte(ACK)?;
                    writer.flush()?;
                    return Ok(());
                }
            }
        }

        // 2. Receive data blocks until EOT.
        let mut consecutive_errors = 0u32;
        loop {
            match read_incoming_frame(&mut io, check_mode, PACKET_TIMEOUT, cancel, stop) {
                Ok(IncomingFrame::Eot) => {
                    progress.phase = TransferPhase::Finishing;
                    emit(progress, true);
                    io.send_byte(ACK)?;
                    break;
                }
                Ok(IncomingFrame::Data { seq, payload }) => {
                    if seq == expected_seq {
                        write_data_payload(&payload, &mut file_blocks, progress)?;
                        expected_seq = expected_seq.wrapping_add(1);
                        consecutive_errors = 0;
                        io.send_byte(ACK)?;
                        emit(progress, false);
                    } else if seq == expected_seq.wrapping_sub(1) {
                        // Duplicate of previous block (our ACK was lost); re-ACK without double-writing.
                        consecutive_errors = 0;
                        io.send_byte(ACK)?;
                    } else {
                        consecutive_errors += 1;
                        progress.retries += 1;
                        emit(progress, true);
                        if consecutive_errors > MAX_RETRIES {
                            io.send_cancel(CancelTiming::DuringRxFrame, stop);
                            return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                                "Out-of-sequence block #{seq} (expected #{expected_seq})"
                            )));
                        }
                        io.send_byte(NAK)?;
                    }
                }
                Err(
                    FrameReadError::IncompleteFrame
                    | FrameReadError::BadCheck
                    | FrameReadError::CorruptFrame
                    | FrameReadError::Timeout,
                ) => {
                    consecutive_errors += 1;
                    progress.retries += 1;
                    emit(progress, true);
                    if consecutive_errors > MAX_RETRIES {
                        io.send_cancel(CancelTiming::DuringRxFrame, stop);
                        return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                            "Transfer failed after {MAX_RETRIES} corrupt/timed-out packets"
                        )));
                    }
                    io.clear_buffered_rx();
                    // On YMODEM before block 1 arrives for this file, re-send 'C'; otherwise NAK.
                    if is_ymodem && file_blocks == 0 {
                        io.send_byte(CRC_REQ)?;
                    } else {
                        io.send_byte(NAK)?;
                    }
                }
                Err(FrameReadError::Cancelled(reason)) => {
                    return Err(TransferOutcomeError::Cancelled(reason));
                }
                Err(FrameReadError::Io(err)) => {
                    return Err(TransferOutcomeError::Failed(err.into()));
                }
            }
        }

        writer.flush()?;
        drop(writer);
        files_received += 1;

        if !is_ymodem {
            return Ok(());
        }

        // 3. For YMODEM, probe for either the terminating empty Block 0 OR the next file's Block 0.
        let mut batch_ended = false;
        for _ in 0..=3 {
            let _ = io.send_byte(CRC_REQ);
            match read_incoming_frame(&mut io, CheckMode::Crc16, PACKET_TIMEOUT, cancel, stop) {
                Ok(IncomingFrame::Data { seq: 0, payload }) => {
                    if payload.first().copied().unwrap_or(0) == 0 {
                        let _ = io.send_byte(ACK);
                        batch_ended = true;
                        break;
                    }
                    next_ymodem_header = Some(parse_ymodem_header_block(&payload));
                    break;
                }
                Ok(IncomingFrame::Eot) => {
                    // Sender sent a second EOT before Block 0; ACK it and keep waiting for Block 0.
                    let _ = io.send_byte(ACK);
                }
                Ok(IncomingFrame::Data { .. }) => {
                    let _ = io.send_byte(NAK);
                }
                Err(FrameReadError::Cancelled(reason)) => {
                    return Err(TransferOutcomeError::Cancelled(reason));
                }
                Err(FrameReadError::Io(err)) => {
                    return Err(TransferOutcomeError::Failed(err.into()));
                }
                Err(
                    FrameReadError::Timeout
                    | FrameReadError::IncompleteFrame
                    | FrameReadError::BadCheck
                    | FrameReadError::CorruptFrame,
                ) => {
                    io.clear_buffered_rx();
                }
            }
        }

        if batch_ended || next_ymodem_header.is_none() {
            let _ = files_received;
            return Ok(());
        }
    }
}

struct YmodemHeader {
    file_name: String,
    file_size: Option<u64>,
}

fn receive_ymodem_header<P, E>(
    io: &mut PortIo<'_, P>,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> std::result::Result<YmodemHeader, TransferOutcomeError>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let overall_deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut attempts = 0u32;

    while Instant::now() < overall_deadline {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            io.send_cancel(CancelTiming::Immediate, stop);
            return Err(TransferOutcomeError::Cancelled(String::from(
                "Transfer cancelled",
            )));
        }

        io.send_byte(CRC_REQ)?;
        match read_incoming_frame(io, CheckMode::Crc16, PROBE_INTERVAL, cancel, stop) {
            Ok(IncomingFrame::Data { seq: 0, payload }) => {
                if payload.first().copied().unwrap_or(0) == 0 {
                    io.send_byte(ACK)?;
                    return Err(TransferOutcomeError::Cancelled(String::from(
                        "Sender ended empty YMODEM batch",
                    )));
                }
                return Ok(parse_ymodem_header_block(&payload));
            }
            Ok(IncomingFrame::Data { .. }) => {
                io.send_byte(NAK)?;
            }
            Ok(IncomingFrame::Eot) => {
                io.send_byte(ACK)?;
            }
            Err(
                FrameReadError::IncompleteFrame
                | FrameReadError::BadCheck
                | FrameReadError::CorruptFrame,
            ) => {
                attempts += 1;
                progress.retries = attempts;
                emit(progress, true);
                io.clear_buffered_rx();
                io.send_byte(NAK)?;
            }
            Err(FrameReadError::Timeout) => {
                attempts += 1;
                if attempts > 1 {
                    progress.retries = attempts - 1;
                    emit(progress, false);
                }
            }
            Err(FrameReadError::Cancelled(reason)) => {
                return Err(TransferOutcomeError::Cancelled(reason));
            }
            Err(FrameReadError::Io(err)) => {
                return Err(TransferOutcomeError::Failed(err.into()));
            }
        }
    }

    Err(TransferOutcomeError::Failed(anyhow::anyhow!(
        "Timed out waiting for YMODEM sender (Block 0)"
    )))
}

fn receive_xmodem_first_frame<P, E>(
    io: &mut PortIo<'_, P>,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> std::result::Result<(CheckMode, IncomingFrame), TransferOutcomeError>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let overall_deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mut probe_count = 0u32;
    let mut locked_mode: Option<CheckMode> = None;
    let mut corrupt_retries = 0u32;

    while Instant::now() < overall_deadline {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            io.send_cancel(CancelTiming::Immediate, stop);
            return Err(TransferOutcomeError::Cancelled(String::from(
                "Transfer cancelled",
            )));
        }

        // First 3 probes request CRC-16 ('C'); subsequent probes fall back to 8-bit checksum (NAK).
        // Only lock `mode` after seeing a full frame with valid `seq + !seq == 0xFF` (`BadCheck`),
        // and keep sending `'C'` when retrying `Crc16` before Block 1 is accepted so we never
        // accidentally force a CRC sender into Checksum-8 mode with `NAK`.
        let (mode, prompt_byte) = if let Some(mode) = locked_mode {
            let b = match mode {
                CheckMode::Crc16 => CRC_REQ,
                CheckMode::Checksum8 => NAK,
            };
            (mode, b)
        } else {
            let mode = if probe_count < 3 {
                CheckMode::Crc16
            } else {
                CheckMode::Checksum8
            };
            let b = match mode {
                CheckMode::Crc16 => CRC_REQ,
                CheckMode::Checksum8 => NAK,
            };
            probe_count += 1;
            (mode, b)
        };
        io.send_byte(prompt_byte)?;

        match read_incoming_frame(io, mode, PROBE_INTERVAL, cancel, stop) {
            Ok(frame) => return Ok((mode, frame)),
            Err(FrameReadError::BadCheck) => {
                // Full frame with valid seq/!seq arrived in `mode`; lock mode and re-request.
                locked_mode = Some(mode);
                corrupt_retries += 1;
                progress.retries += 1;
                emit(progress, true);
                if corrupt_retries > MAX_RETRIES {
                    io.send_cancel(CancelTiming::DuringRxFrame, stop);
                    return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                        "First XMODEM block failed CRC/checksum after {MAX_RETRIES} retries"
                    )));
                }
                io.clear_buffered_rx();
            }
            Err(FrameReadError::IncompleteFrame | FrameReadError::CorruptFrame) => {
                // Stray SOH/STX noise or a 132-byte Checksum-8 frame timed out waiting for the
                // 2nd CRC byte: do NOT lock Crc16 so probes can still fall back cleanly to NAK.
                corrupt_retries += 1;
                progress.retries += 1;
                emit(progress, true);
                if corrupt_retries > MAX_RETRIES {
                    io.send_cancel(CancelTiming::DuringRxFrame, stop);
                    return Err(TransferOutcomeError::Failed(anyhow::anyhow!(
                        "First XMODEM block failed CRC/checksum after {MAX_RETRIES} retries"
                    )));
                }
                io.clear_buffered_rx();
            }
            Err(FrameReadError::Timeout) => {
                if probe_count > 1 || locked_mode.is_some() {
                    progress.retries += 1;
                    emit(progress, false);
                }
            }
            Err(FrameReadError::Cancelled(reason)) => {
                return Err(TransferOutcomeError::Cancelled(reason));
            }
            Err(FrameReadError::Io(err)) => {
                return Err(TransferOutcomeError::Failed(err.into()));
            }
        }
    }

    Err(TransferOutcomeError::Failed(anyhow::anyhow!(
        "Timed out waiting for XMODEM sender"
    )))
}

#[derive(Debug)]
enum IncomingFrame {
    Data { seq: u8, payload: Vec<u8> },
    Eot,
}

#[derive(Debug)]
enum FrameReadError {
    Timeout,
    /// Timed out mid-frame after SOH/STX (e.g., stray noise byte or 132-byte Checksum-8 frame
    /// received while expecting 133-byte CRC-16).
    IncompleteFrame,
    /// Full frame with valid `seq + !seq == 0xFF` arrived, but CRC-16 / Checksum-8 failed.
    BadCheck,
    /// Header `seq + !seq != 0xFF`.
    CorruptFrame,
    Cancelled(String),
    Io(io::Error),
}

fn read_incoming_frame<P: Read + Write + ?Sized>(
    io: &mut PortIo<'_, P>,
    check_mode: CheckMode,
    timeout: Duration,
    cancel: &AtomicBool,
    stop: &AtomicBool,
) -> std::result::Result<IncomingFrame, FrameReadError> {
    let deadline = Instant::now() + timeout;
    let mut consecutive_can = 0u8;

    let payload_len = loop {
        match io
            .read_byte_until(deadline, cancel, stop)
            .map_err(FrameReadError::Io)?
        {
            ReadByteResult::Cancelled => {
                io.send_cancel(CancelTiming::DuringRxFrame, stop);
                return Err(FrameReadError::Cancelled(String::from(
                    "Transfer cancelled",
                )));
            }
            ReadByteResult::Timeout => return Err(FrameReadError::Timeout),
            ReadByteResult::Byte(SOH) => break BLOCK_128,
            ReadByteResult::Byte(STX) => break BLOCK_1024,
            ReadByteResult::Byte(EOT) => return Ok(IncomingFrame::Eot),
            ReadByteResult::Byte(CAN) => {
                consecutive_can += 1;
                if consecutive_can >= 2 {
                    return Err(FrameReadError::Cancelled(String::from(
                        "Cancelled by remote sender",
                    )));
                }
            }
            ReadByteResult::Byte(_) => {
                // Skip stray noise / shell text before start-of-frame header.
                consecutive_can = 0;
            }
        }
    };

    let trailer_len = match check_mode {
        CheckMode::Checksum8 => 1,
        CheckMode::Crc16 => 2,
    };
    let mut rest = vec![0u8; 2 + payload_len + trailer_len];
    match io
        .read_exact_until(&mut rest, deadline, cancel, stop)
        .map_err(FrameReadError::Io)?
    {
        None => {
            io.send_cancel(CancelTiming::DuringRxFrame, stop);
            return Err(FrameReadError::Cancelled(String::from(
                "Transfer cancelled",
            )));
        }
        Some(false) => return Err(FrameReadError::IncompleteFrame),
        Some(true) => {}
    }

    let seq = rest[0];
    let seq_inv = rest[1];
    if seq.wrapping_add(seq_inv) != 0xFF {
        return Err(FrameReadError::CorruptFrame);
    }

    let payload = &rest[2..2 + payload_len];
    let trailer = &rest[2 + payload_len..];
    let valid = match check_mode {
        CheckMode::Checksum8 => checksum8(payload) == trailer[0],
        CheckMode::Crc16 => {
            let expected = u16::from_be_bytes([trailer[0], trailer[1]]);
            crc16_xmodem(payload) == expected
        }
    };

    if !valid {
        return Err(FrameReadError::BadCheck);
    }

    Ok(IncomingFrame::Data {
        seq,
        payload: payload.to_vec(),
    })
}

fn encode_frame(seq: u8, payload: &[u8], is_1k: bool, check_mode: CheckMode) -> Vec<u8> {
    let block_len = if is_1k { BLOCK_1024 } else { BLOCK_128 };
    debug_assert_eq!(payload.len(), block_len);
    let trailer_len = match check_mode {
        CheckMode::Checksum8 => 1,
        CheckMode::Crc16 => 2,
    };
    let mut frame = Vec::with_capacity(3 + block_len + trailer_len);
    frame.push(if is_1k { STX } else { SOH });
    frame.push(seq);
    frame.push(!seq);
    frame.extend_from_slice(payload);
    match check_mode {
        CheckMode::Checksum8 => frame.push(checksum8(payload)),
        CheckMode::Crc16 => {
            let crc = crc16_xmodem(payload);
            frame.extend_from_slice(&crc.to_be_bytes());
        }
    }
    frame
}

fn build_ymodem_header_block(file_name: &str, file_size: u64) -> Vec<u8> {
    let clean_name = sanitize_filename(file_name);
    let mut meta = Vec::with_capacity(clean_name.len() + 32);
    meta.extend_from_slice(clean_name.as_bytes());
    meta.push(0);
    meta.extend_from_slice(format!("{file_size} 0 0").as_bytes());
    meta.push(0);

    let block_len = if meta.len() <= BLOCK_128 {
        BLOCK_128
    } else {
        BLOCK_1024
    };
    meta.truncate(block_len);
    meta.resize(block_len, 0);
    meta
}

fn parse_ymodem_header_block(payload: &[u8]) -> YmodemHeader {
    let first_nul = payload.iter().position(|&b| b == 0).unwrap_or(payload.len());
    let raw_name = String::from_utf8_lossy(&payload[..first_nul]).into_owned();
    let file_name = sanitize_filename(&raw_name);

    let file_size = if first_nul + 1 < payload.len() {
        let rest = &payload[first_nul + 1..];
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let meta_str = std::str::from_utf8(&rest[..end]).unwrap_or("");
        meta_str
            .split_ascii_whitespace()
            .next()
            .and_then(|token| token.parse::<u64>().ok())
    } else {
        None
    };

    YmodemHeader {
        file_name,
        file_size,
    }
}

/// Strip directory components, unsafe characters, trailing dots/spaces, and Windows reserved
/// device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`) from remote filenames.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    if cleaned.is_empty() {
        return String::from("ymodem_received.bin");
    }
    let stem = cleaned.split('.').next().unwrap_or(cleaned);
    let is_win_reserved = matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_win_reserved {
        format!("_{cleaned}")
    } else {
        cleaned.to_owned()
    }
}

/// Ensure a request path is valid before launching a transfer.
pub fn validate_transfer_request(request: &TransferRequest) -> Result<()> {
    if let TransferProtocol::Raw(mode) = request.protocol {
        if request.direction != TransferDirection::Send {
            bail!("RAW file streaming only supports Send direction");
        }
        if let RawSendMode::Chunk { chunk_bytes, .. } = mode
            && !(1..=MAX_RAW_CHUNK_BYTES).contains(&chunk_bytes)
        {
            bail!("chunk size must be 1..={MAX_RAW_CHUNK_BYTES} bytes");
        }
    }

    match request.direction {
        TransferDirection::Send => {
            let meta = fs::metadata(&request.path)
                .with_context(|| format!("cannot read file {}", request.path.display()))?;
            if !meta.is_file() {
                bail!("selected path is not a regular file");
            }
        }
        TransferDirection::Receive => {
            if matches!(
                request.protocol,
                TransferProtocol::Ymodem | TransferProtocol::Zmodem
            ) && !request.path.is_dir()
            {
                bail!(
                    "{} receive requires a target directory",
                    request.protocol.short_label()
                );
            }
        }
    }
    Ok(())
}

/// Fast heuristic (`<0.1ms`, inspects extension + first 512 bytes for `0x00` NUL) to pre-select
/// `Chunk` mode for binary firmware/payloads vs `Line` mode for text scripts.
pub fn detect_likely_binary_file(path: &Path) -> bool {
    const BIN_EXTS: &[&str] = &[
        "bin", "rom", "fw", "img", "bit", "rpd", "sof", "elf", "o", "gz", "xz", "zip", "tar",
        "zst", "7z", "uf2", "dfu",
    ];
    if let Some(ext) = path.extension().and_then(|s| s.to_str())
        && BIN_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e))
    {
        return true;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut sample = [0u8; 512];
    match file.read(&mut sample) {
        Ok(n) => sample[..n].contains(&0),
        Err(_) => false,
    }
}

/// Step outcome for cooperative non-blocking [`RawFileSender`] execution on the serial worker thread.
#[derive(Debug)]
pub enum RawStepOutcome {
    /// Waiting for the inter-line or inter-chunk pacing timer (`Duration` remaining).
    Waiting(Duration),
    /// Transmitted one paced unit (or `0ms` burst) over the serial port while keeping RX live.
    Sent {
        wire_bytes_sent: u64,
        progress: Option<TransferProgress>,
    },
    /// Raw file transmission ended (`Completed`, `Cancelled`, or `Failed`), carrying any final
    /// `wire_bytes_sent` flushed during the terminating burst so TX byte counters stay exact.
    Finished {
        wire_bytes_sent: u64,
        progress: TransferProgress,
    },
}

/// Cooperative, O(1)-memory (`64 KiB` `BufReader` + `4 KiB` scratch) raw file streamer that runs
/// interleaved with `port.read()` on the serial OS thread so target RX output stays 100% live.
pub struct RawFileSender {
    reader: BufReader<File>,
    mode: RawSendMode,
    progress: TransferProgress,
    started_at: Instant,
    last_progress_emit: Instant,
    next_send_at: Instant,
    checked_bom: bool,
    pending_cr: bool,
    scratch: Vec<u8>,
}

impl RawFileSender {
    pub fn open(request: &TransferRequest) -> Result<Self> {
        let TransferProtocol::Raw(mode) = request.protocol else {
            bail!("RawFileSender requires TransferProtocol::Raw");
        };
        validate_transfer_request(request)?;
        let file = File::open(&request.path)
            .with_context(|| format!("failed to open {}", request.path.display()))?;
        let total_bytes = file.metadata().ok().map(|m| m.len());
        let file_name = request
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("file")
            .to_owned();

        let now = Instant::now();
        let mut progress = TransferProgress::new(
            request.protocol,
            TransferDirection::Send,
            file_name,
            total_bytes,
        );
        progress.phase = TransferPhase::Transferring;

        Ok(Self {
            reader: BufReader::with_capacity(64 * 1024, file),
            mode,
            progress,
            started_at: now,
            last_progress_emit: now.checked_sub(PROGRESS_EMIT_INTERVAL).unwrap_or(now),
            next_send_at: now,
            checked_bom: false,
            pending_cr: false,
            scratch: Vec::with_capacity(MAX_RAW_CHUNK_BYTES + 2),
        })
    }

    pub fn initial_progress(&self) -> TransferProgress {
        self.progress.clone()
    }

    fn update_rates(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.started_at);
        self.progress.elapsed_ms = elapsed.as_millis() as u64;
        let secs = elapsed.as_secs_f64();
        self.progress.bytes_per_sec = if secs > 0.02 {
            self.progress.bytes_transferred as f64 / secs
        } else {
            0.0
        };
    }

    /// Read the next piece in `Line` mode (bounded to `MAX_RAW_CHUNK_BYTES` per piece).
    ///
    /// Returns `Ok(Some((source_bytes_consumed, finished_line)))` with wire bytes staged in
    /// `self.scratch`, or `Ok(None)` at clean EOF.
    fn read_next_line_piece(&mut self, line_ending: RawLineEnding) -> io::Result<Option<(u64, bool)>> {
        self.scratch.clear();
        let mut bom_consumed = 0u64;
        if !self.checked_bom {
            self.checked_bom = true;
            // Windows PowerShell 5.1 (`Set-Content -Encoding UTF8`) and Notepad prepend a 3-byte
            // UTF-8 BOM (`0xEF 0xBB 0xBF`), which would otherwise corrupt command #1 on Linux/U-Boot
            // shells (`-bash: <\uFEFF>echo: command not found`). Strip it in Line script mode only.
            let initial = self.reader.fill_buf()?;
            if initial.starts_with(&[0xEF, 0xBB, 0xBF]) {
                self.reader.consume(3);
                bom_consumed = 3;
            }
        }
        loop {
            let buf = self.reader.fill_buf()?;
            if buf.is_empty() {
                if self.pending_cr {
                    self.pending_cr = false;
                    self.scratch.extend_from_slice(line_ending.eol_bytes(b"\r"));
                    return Ok(Some((bom_consumed, true)));
                }
                if bom_consumed > 0 {
                    self.progress.bytes_transferred =
                        self.progress.bytes_transferred.saturating_add(bom_consumed);
                }
                return Ok(None);
            }

            if self.pending_cr {
                self.pending_cr = false;
                if buf[0] == b'\n' {
                    self.reader.consume(1);
                    self.scratch
                        .extend_from_slice(line_ending.eol_bytes(b"\r\n"));
                    return Ok(Some((bom_consumed + 1, true)));
                } else {
                    self.scratch.extend_from_slice(line_ending.eol_bytes(b"\r"));
                    return Ok(Some((bom_consumed, true)));
                }
            }

            let window_len = buf.len().min(MAX_RAW_CHUNK_BYTES);
            let slice = &buf[..window_len];

            if let Some(eol_idx) = memchr::memchr2(b'\r', b'\n', slice) {
                if slice[eol_idx] == b'\n' {
                    self.scratch.extend_from_slice(&slice[..eol_idx]);
                    self.scratch.extend_from_slice(line_ending.eol_bytes(b"\n"));
                    let consumed = eol_idx + 1;
                    self.reader.consume(consumed);
                    return Ok(Some((bom_consumed + consumed as u64, true)));
                } else if eol_idx + 1 < slice.len() {
                    if slice[eol_idx + 1] == b'\n' {
                        self.scratch.extend_from_slice(&slice[..eol_idx]);
                        self.scratch
                            .extend_from_slice(line_ending.eol_bytes(b"\r\n"));
                        let consumed = eol_idx + 2;
                        self.reader.consume(consumed);
                        return Ok(Some((bom_consumed + consumed as u64, true)));
                    } else {
                        // Bare `\r` followed by non-`\n`.
                        self.scratch.extend_from_slice(&slice[..eol_idx]);
                        self.scratch.extend_from_slice(line_ending.eol_bytes(b"\r"));
                        let consumed = eol_idx + 1;
                        self.reader.consume(consumed);
                        return Ok(Some((bom_consumed + consumed as u64, true)));
                    }
                } else {
                    // `\r` sits right at the end of `slice` — defer EOL until we inspect the next byte.
                    self.scratch.extend_from_slice(&slice[..eol_idx]);
                    let consumed = slice.len();
                    self.pending_cr = true;
                    self.reader.consume(consumed);
                    if !self.scratch.is_empty() {
                        return Ok(Some((bom_consumed + consumed as u64, false)));
                    }
                    bom_consumed = bom_consumed.saturating_add(consumed as u64);
                    continue;
                }
            }

            // Neither `\r` nor `\n` in `slice`.
            self.scratch.extend_from_slice(slice);
            let consumed = slice.len();
            self.reader.consume(consumed);

            let at_eof = self.reader.fill_buf()?.is_empty();
            if at_eof {
                // Final line without trailing newline: append normalized EOL when user explicitly
                // selected CRLF/LF/CR so the last script command executes, while keeping As-Is verbatim.
                if line_ending != RawLineEnding::AsIs {
                    self.scratch.extend_from_slice(line_ending.eol_bytes(b""));
                }
                return Ok(Some((bom_consumed + consumed as u64, true)));
            }
            return Ok(Some((bom_consumed + consumed as u64, false)));
        }
    }

    /// Execute one non-blocking transmission step if the pacing timer has elapsed.
    pub fn step<W: Write + ?Sized>(
        &mut self,
        port: &mut W,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> RawStepOutcome {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            self.update_rates(Instant::now());
            self.progress.phase = TransferPhase::Cancelled;
            self.progress.message = Some(String::from("Cancelled"));
            return RawStepOutcome::Finished {
                wire_bytes_sent: 0,
                progress: self.progress.clone(),
            };
        }

        let now = Instant::now();
        if now < self.next_send_at {
            return RawStepOutcome::Waiting(self.next_send_at - now);
        }

        let delay_ms = self.mode.delay_ms();
        // When `delay_ms == 0`, batch up to 4 KiB per tick before yielding back to `port.read()`
        // so high-baud binary streaming achieves wire speed while keeping RX live.
        let burst_budget: usize = if delay_ms == 0 {
            MAX_RAW_CHUNK_BYTES
        } else {
            1
        };

        let mut total_wire_sent = 0u64;
        let mut units_completed = 0usize;

        while total_wire_sent < burst_budget as u64 {
            if units_completed > 0 && delay_ms > 0 {
                break;
            }
            if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                self.update_rates(Instant::now());
                self.progress.phase = TransferPhase::Cancelled;
                self.progress.message = Some(String::from("Cancelled"));
                return RawStepOutcome::Finished {
                    wire_bytes_sent: total_wire_sent,
                    progress: self.progress.clone(),
                };
            }

            match self.mode {
                RawSendMode::Line { line_ending, .. } => {
                    match self.read_next_line_piece(line_ending) {
                        Ok(Some((src_consumed, finished_line))) => {
                            if !self.scratch.is_empty()
                                && let Err(err) = port.write_all(&self.scratch)
                            {
                                self.update_rates(Instant::now());
                                self.progress.phase = TransferPhase::Failed;
                                self.progress.message = Some(err.to_string());
                                return RawStepOutcome::Finished {
                                    wire_bytes_sent: total_wire_sent,
                                    progress: self.progress.clone(),
                                };
                            }
                            total_wire_sent += self.scratch.len() as u64;
                            self.progress.bytes_transferred =
                                self.progress.bytes_transferred.saturating_add(src_consumed);
                            if finished_line {
                                self.progress.block_number =
                                    self.progress.block_number.saturating_add(1);
                                units_completed += 1;
                                if delay_ms > 0 {
                                    break;
                                }
                            }
                        }
                        Ok(None) => {
                            let fin_now = Instant::now();
                            self.update_rates(fin_now);
                            self.progress.phase = TransferPhase::Completed;
                            self.progress.message = None;
                            return RawStepOutcome::Finished {
                                wire_bytes_sent: total_wire_sent,
                                progress: self.progress.clone(),
                            };
                        }
                        Err(err) => {
                            self.update_rates(Instant::now());
                            self.progress.phase = TransferPhase::Failed;
                            self.progress.message = Some(err.to_string());
                            return RawStepOutcome::Finished {
                                wire_bytes_sent: total_wire_sent,
                                progress: self.progress.clone(),
                            };
                        }
                    }
                }
                RawSendMode::Chunk { chunk_bytes, .. } => {
                    let cap = chunk_bytes.clamp(1, MAX_RAW_CHUNK_BYTES);
                    self.scratch.resize(cap, 0);
                    match self.reader.read(&mut self.scratch[..cap]) {
                        Ok(0) => {
                            let fin_now = Instant::now();
                            self.update_rates(fin_now);
                            self.progress.phase = TransferPhase::Completed;
                            self.progress.message = None;
                            return RawStepOutcome::Finished {
                                wire_bytes_sent: total_wire_sent,
                                progress: self.progress.clone(),
                            };
                        }
                        Ok(n) => {
                            if let Err(err) = port.write_all(&self.scratch[..n]) {
                                self.update_rates(Instant::now());
                                self.progress.phase = TransferPhase::Failed;
                                self.progress.message = Some(err.to_string());
                                return RawStepOutcome::Finished {
                                    wire_bytes_sent: total_wire_sent,
                                    progress: self.progress.clone(),
                                };
                            }
                            total_wire_sent += n as u64;
                            self.progress.bytes_transferred =
                                self.progress.bytes_transferred.saturating_add(n as u64);
                            self.progress.block_number =
                                self.progress.block_number.saturating_add(1);
                            units_completed += 1;
                            if delay_ms > 0 {
                                break;
                            }
                        }
                        Err(err) => {
                            self.update_rates(Instant::now());
                            self.progress.phase = TransferPhase::Failed;
                            self.progress.message = Some(err.to_string());
                            return RawStepOutcome::Finished {
                                wire_bytes_sent: total_wire_sent,
                                progress: self.progress.clone(),
                            };
                        }
                    }
                }
            }
        }

        let after = Instant::now();
        if delay_ms > 0 && units_completed > 0 {
            self.next_send_at = after + Duration::from_millis(u64::from(delay_ms));
        } else {
            self.next_send_at = after;
        }
        self.update_rates(after);
        let progress = if after.saturating_duration_since(self.last_progress_emit)
            >= PROGRESS_EMIT_INTERVAL
        {
            self.last_progress_emit = after;
            Some(self.progress.clone())
        } else {
            None
        };

        RawStepOutcome::Sent {
            wire_bytes_sent: total_wire_sent,
            progress,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, mpsc};
    use std::thread;

    static XFER_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_xfer_dir(name: &str) -> PathBuf {
        let seq = XFER_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join("baud_xfer_tests")
            .join(format!("{name}_{}_{seq}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    /// Full-duplex in-memory byte pipe mimicking a blocking `serialport::SerialPort` with 25ms timeout.
    struct PipePort {
        tx: mpsc::Sender<u8>,
        rx: mpsc::Receiver<u8>,
        corrupt_byte_at: Option<usize>,
        tx_count: usize,
    }

    impl PipePort {
        fn pair() -> (Self, Self) {
            let (tx_a, rx_b) = mpsc::channel();
            let (tx_b, rx_a) = mpsc::channel();
            (
                Self {
                    tx: tx_a,
                    rx: rx_a,
                    corrupt_byte_at: None,
                    tx_count: 0,
                },
                Self {
                    tx: tx_b,
                    rx: rx_b,
                    corrupt_byte_at: None,
                    tx_count: 0,
                },
            )
        }
        fn drain_rx_nonblocking(&mut self) {
            while self.rx.try_recv().is_ok() {}
        }
    }

    impl Read for PipePort {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            match self.rx.recv_timeout(Duration::from_millis(25)) {
                Ok(first) => {
                    buf[0] = first;
                    let mut n = 1;
                    while n < buf.len() {
                        match self.rx.try_recv() {
                            Ok(b) => {
                                buf[n] = b;
                                n += 1;
                            }
                            Err(_) => break,
                        }
                    }
                    Ok(n)
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    Err(io::Error::new(io::ErrorKind::TimedOut, "timeout"))
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => Ok(0),
            }
        }
    }

    impl Write for PipePort {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            for &b in buf {
                let mut byte = b;
                if self.corrupt_byte_at == Some(self.tx_count) {
                    byte ^= 0xFF;
                    self.corrupt_byte_at = None;
                }
                self.tx_count += 1;
                self.tx
                    .send(byte)
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))?;
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn crc16_xmodem_matches_standard_test_vectors() {
        assert_eq!(crc16_xmodem(b""), 0x0000);
        assert_eq!(crc16_xmodem(b"123456789"), 0x31C3);
        assert_eq!(crc16_xmodem(&[0u8; 128]), 0x0000);
    }

    #[test]
    fn ymodem_header_roundtrip_and_filename_sanitization() {
        let block = build_ymodem_header_block("../../etc/firmware_v1.2.bin", 65432);
        assert_eq!(block.len(), BLOCK_128);
        let parsed = parse_ymodem_header_block(&block);
        assert_eq!(parsed.file_name, "firmware_v1.2.bin");
        assert_eq!(parsed.file_size, Some(65432));
        assert_eq!(sanitize_filename("..\\..\\evil:name?.bin"), "evilname.bin");
        assert_eq!(sanitize_filename("..."), "ymodem_received.bin");
    }

    #[test]
    fn ymodem_send_and_receive_preserves_exact_filename_and_byte_size() {
        let dir = temp_xfer_dir("ymodem_rt");
        let src_path = dir.join("bmc_patch.bin");
        let recv_dir = dir.join("out");
        fs::create_dir_all(&recv_dir).expect("mkdir out");

        // Non-multiple of 128/1024 to verify exact trailing padding trim.
        let payload: Vec<u8> = (0..3_000usize).map(|i| ((i * 31 + 7) & 0xFF) as u8).collect();
        fs::write(&src_path, &payload).expect("write src");

        let (mut tx_port, mut rx_port) = PipePort::pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let send_req = TransferRequest {
            protocol: TransferProtocol::Ymodem,
            direction: TransferDirection::Send,
            path: src_path.clone(),
        };
        let recv_req = TransferRequest {
            protocol: TransferProtocol::Ymodem,
            direction: TransferDirection::Receive,
            path: recv_dir.clone(),
        };

        let c1 = Arc::clone(&cancel);
        let s1 = Arc::clone(&stop);
        let sender = thread::spawn(move || run_transfer(&mut tx_port, &send_req, &c1, &s1, |_| {}));

        let recv_result = run_transfer(&mut rx_port, &recv_req, &cancel, &stop, |_| {});
        let send_result = sender.join().expect("sender join");

        assert_eq!(send_result.phase, TransferPhase::Completed, "{:?}", send_result.message);
        assert_eq!(recv_result.phase, TransferPhase::Completed, "{:?}", recv_result.message);
        assert_eq!(recv_result.bytes_transferred, payload.len() as u64);

        let saved = recv_dir.join("bmc_patch.bin");
        assert_eq!(fs::read(&saved).expect("read saved"), payload);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn xmodem_1k_send_and_receive_recovers_from_corrupted_packet() {
        let dir = temp_xfer_dir("xmodem1k_retry");
        let src_path = dir.join("cpld.jed");
        let dst_path = dir.join("cpld_recv.jed");

        // 2560 bytes = 2x1024 + 4x128 (actually 2x1024 + 512 => 3x1024 with SUB padding).
        let payload: Vec<u8> = (0..2_560usize).map(|i| ((i * 17 + 3) & 0xFF) as u8).collect();
        fs::write(&src_path, &payload).expect("write src");

        let (mut tx_port, mut rx_port) = PipePort::pair();
        // Inject a single corrupted byte inside packet #1 payload to force CRC-16 NAK retry.
        tx_port.corrupt_byte_at = Some(200);

        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let send_req = TransferRequest {
            protocol: TransferProtocol::Xmodem1k,
            direction: TransferDirection::Send,
            path: src_path,
        };
        let recv_req = TransferRequest {
            protocol: TransferProtocol::Xmodem1k,
            direction: TransferDirection::Receive,
            path: dst_path.clone(),
        };

        let c1 = Arc::clone(&cancel);
        let s1 = Arc::clone(&stop);
        let sender = thread::spawn(move || run_transfer(&mut tx_port, &send_req, &c1, &s1, |_| {}));

        let recv_result = run_transfer(&mut rx_port, &recv_req, &cancel, &stop, |_| {});
        let send_result = sender.join().expect("sender join");

        assert_eq!(send_result.phase, TransferPhase::Completed, "{:?}", send_result.message);
        assert_eq!(recv_result.phase, TransferPhase::Completed, "{:?}", recv_result.message);
        assert!(send_result.retries >= 1);

        let received = fs::read(&dst_path).expect("read dst");
        assert_eq!(&received[..payload.len()], payload.as_slice());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn xmodem_checksum_fallback_and_cancel_abort_work_cleanly() {
        let dir = temp_xfer_dir("xmodem_chk");
        let src_path = dir.join("small.bin");
        let payload: Vec<u8> = (0..200u8).collect();
        fs::write(&src_path, &payload).expect("write src");

        let (mut tx_port, mut rx_port) = PipePort::pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let send_req = TransferRequest {
            protocol: TransferProtocol::Xmodem,
            direction: TransferDirection::Send,
            path: src_path,
        };

        let c1 = Arc::clone(&cancel);
        let s1 = Arc::clone(&stop);
        let sender = thread::spawn(move || run_transfer(&mut tx_port, &send_req, &c1, &s1, |_| {}));

        // Simulate a minimal legacy 8-bit checksum receiver sending NAK instead of 'C'.
        let mut io = PortIo::new(&mut rx_port);
        io.send_byte(NAK).expect("send NAK");
        let mut collected = Vec::new();
        loop {
            match read_incoming_frame(&mut io, CheckMode::Checksum8, PACKET_TIMEOUT, &cancel, &stop)
            {
                Ok(IncomingFrame::Data { payload: p, .. }) => {
                    collected.extend_from_slice(&p);
                    io.send_byte(ACK).expect("ACK");
                }
                Ok(IncomingFrame::Eot) => {
                    io.send_byte(ACK).expect("EOT ACK");
                    break;
                }
                Err(_) => panic!("unexpected frame error in checksum fallback test"),
            }
        }

        let send_result = sender.join().expect("sender join");
        assert_eq!(send_result.phase, TransferPhase::Completed);
        assert_eq!(&collected[..payload.len()], payload.as_slice());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn transfer_cancel_sends_can_and_aborts_cleanly() {
        let dir = temp_xfer_dir("xfer_cancel");
        let src_path = dir.join("cancel.bin");
        fs::write(&src_path, vec![0x5Au8; 512]).expect("write src");

        let (mut tx_port, mut rx_port) = PipePort::pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let send_req = TransferRequest {
            protocol: TransferProtocol::Ymodem,
            direction: TransferDirection::Send,
            path: src_path,
        };

        let c1 = Arc::clone(&cancel);
        let s1 = Arc::clone(&stop);
        let sender = thread::spawn(move || run_transfer(&mut tx_port, &send_req, &c1, &s1, |_| {}));

        thread::sleep(Duration::from_millis(60));
        cancel.store(true, Ordering::Relaxed);

        let send_result = sender.join().expect("sender join");
        assert_eq!(send_result.phase, TransferPhase::Cancelled);

        // Verify sender emitted CAN bytes so remote receivers exit cleanly.
        let mut buf = [0u8; 32];
        let n = rx_port.read(&mut buf).expect("read cancel bytes");
        assert!(buf[..n].iter().filter(|&&b| b == CAN).count() >= 2);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ymodem_cancel_mid_transfer_survives_lrzsz_purgeline_and_aborts_receiver() {
        let dir = temp_xfer_dir("ymodem_rb_cancel");
        let src_path = dir.join("firmware.bin");
        fs::write(&src_path, vec![0xA5u8; 8192]).expect("write src");

        let (mut tx_port, mut rx_port) = PipePort::pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let send_req = TransferRequest {
            protocol: TransferProtocol::Ymodem,
            direction: TransferDirection::Send,
            path: src_path,
        };

        let c1 = Arc::clone(&cancel);
        let s1 = Arc::clone(&stop);
        let sender = thread::spawn(move || run_transfer(&mut tx_port, &send_req, &c1, &s1, |_| {}));

        // Simulate `lrzsz`'s `rb` (`wcrx` in lrz.c):
        // 1. Send 'C', receive Block 0, send ACK + 'C'.
        let mut io = PortIo::new(&mut rx_port);
        let dummy_cancel = AtomicBool::new(false);
        io.send_byte(CRC_REQ).expect("initial C");
        match read_incoming_frame(&mut io, CheckMode::Crc16, PACKET_TIMEOUT, &dummy_cancel, &stop) {
            Ok(IncomingFrame::Data { seq: 0, .. }) => {}
            _ => panic!("expected YMODEM Block 0"),
        }
        io.send_byte(ACK).expect("ACK block 0");
        io.send_byte(CRC_REQ).expect("C for data");

        // 2. Receive Block 1, then user clicks Cancel BEFORE `rb` sends ACK + calls `purgeline(0)`.
        match read_incoming_frame(&mut io, CheckMode::Crc16, PACKET_TIMEOUT, &dummy_cancel, &stop) {
            Ok(IncomingFrame::Data { seq: 1, .. }) => {}
            _ => panic!("expected data block 1"),
        }
        cancel.store(true, Ordering::Relaxed);
        // Simulate `putsec()` disk write latency before `rb` sends ACK and calls `purgeline(0)`.
        thread::sleep(Duration::from_millis(80));
        io.send_byte(ACK).expect("ACK block 1");
        // Simulate `lrzsz`'s `purgeline(0)` (`tcflush(TCIFLUSH)`): immediately discard anything
        // already queued without blocking (unlike `PipePort::read`'s 25ms timeout).
        io.rx_buf.clear();
        io.port.drain_rx_nonblocking();

        // 3. `rb` enters `wcgetsec()` and must promptly receive CAN+CAN instead of hanging!
        let cancel_result = read_incoming_frame(
            &mut io,
            CheckMode::Crc16,
            Duration::from_secs(2),
            &dummy_cancel,
            &stop,
        );
        assert!(
            matches!(cancel_result, Err(FrameReadError::Cancelled(_))),
            "expected simulated `rb` to receive CAN+CAN after purgeline(0), got {cancel_result:?}"
        );
        // Echo `canit()` back as real `lrzsz` does.
        let _ = io.write_all_flush(CANCEL_BURST);

        let send_result = sender.join().expect("sender join");
        assert_eq!(send_result.phase, TransferPhase::Cancelled);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn raw_file_sender_streams_lines_with_eol_normalization_and_delay() {
        let dir = temp_xfer_dir("raw_line_mode");
        let src_path = dir.join("uboot_init.txt");
        // Prepend a 3-byte Windows UTF-8 BOM (`EF BB BF`, as produced by PowerShell 5.1
        // `Set-Content -Encoding UTF8`) + mix of CRLF, LF, and final line without newline.
        fs::write(
            &src_path,
            b"\xEF\xBB\xBFsetenv ipaddr 192.168.1.10\r\nsetenv serverip 192.168.1.1\nsaveenv",
        )
        .unwrap();
        assert!(!detect_likely_binary_file(&src_path));

        let req = TransferRequest {
            protocol: TransferProtocol::Raw(RawSendMode::Line {
                line_ending: RawLineEnding::Lf,
                delay_ms: 5,
            }),
            direction: TransferDirection::Send,
            path: src_path.clone(),
        };

        let mut sender = RawFileSender::open(&req).unwrap();
        let cancel = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let mut wire_out: Vec<u8> = Vec::new();
        let mut final_prog = None;

        while final_prog.is_none() {
            match sender.step(&mut wire_out, &cancel, &stop) {
                RawStepOutcome::Waiting(wait) => {
                    thread::sleep(wait.min(Duration::from_millis(6)));
                }
                RawStepOutcome::Sent { .. } => {}
                RawStepOutcome::Finished { progress: prog, .. } => {
                    final_prog = Some(prog);
                }
            }
        }

        let prog = final_prog.unwrap();
        assert_eq!(prog.phase, TransferPhase::Completed);
        assert_eq!(prog.block_number, 3);
        assert_eq!(prog.bytes_transferred, fs::metadata(&src_path).unwrap().len());
        assert_eq!(
            wire_out,
            b"setenv ipaddr 192.168.1.10\nsetenv serverip 192.168.1.1\nsaveenv\n"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn raw_file_sender_streams_binary_chunks_verbatim_and_supports_clean_cancel() {
        let dir = temp_xfer_dir("raw_chunk_mode");
        let bin_path = dir.join("payload.bin");
        let payload: Vec<u8> = (0..=255u8).cycle().take(300).collect();
        fs::write(&bin_path, &payload).unwrap();
        assert!(detect_likely_binary_file(&bin_path));

        // 1) Full verbatim binary send in 64-byte chunks -> 5 chunks (64*4 + 44).
        let req = TransferRequest {
            protocol: TransferProtocol::Raw(RawSendMode::Chunk {
                chunk_bytes: 64,
                delay_ms: 1,
            }),
            direction: TransferDirection::Send,
            path: bin_path.clone(),
        };
        let mut sender = RawFileSender::open(&req).unwrap();
        let cancel = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let mut wire_out = Vec::new();
        let prog = loop {
            match sender.step(&mut wire_out, &cancel, &stop) {
                RawStepOutcome::Waiting(w) => thread::sleep(w),
                RawStepOutcome::Sent { .. } => {}
                RawStepOutcome::Finished { progress: p, .. } => break p,
            }
        };
        assert_eq!(prog.phase, TransferPhase::Completed);
        assert_eq!(prog.block_number, 5);
        assert_eq!(wire_out, payload);

        // 2) Cancel mid-stream emits zero stray CAN (0x18) bytes onto the wire!
        let mut sender2 = RawFileSender::open(&req).unwrap();
        let mut partial_wire = Vec::new();
        match sender2.step(&mut partial_wire, &cancel, &stop) {
            RawStepOutcome::Sent { wire_bytes_sent, .. } => assert_eq!(wire_bytes_sent, 64),
            other => panic!("expected first chunk sent, got {other:?}"),
        }
        cancel.store(true, Ordering::Relaxed);
        match sender2.step(&mut partial_wire, &cancel, &stop) {
            RawStepOutcome::Finished { progress: p, .. } => {
                assert_eq!(p.phase, TransferPhase::Cancelled);
            }
            other => panic!("expected cancelled finish, got {other:?}"),
        }
        // Must contain strictly the first 64 payload bytes and NO extra abort bytes!
        assert_eq!(partial_wire, &payload[..64]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_filename_blocks_windows_reserved_names_and_trailing_dots_spaces() {
        assert_eq!(sanitize_filename("CON"), "_CON");
        assert_eq!(sanitize_filename("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_filename("COM1.log"), "_COM1.log");
        assert_eq!(sanitize_filename("lpt9.bin"), "_lpt9.bin");
        assert_eq!(sanitize_filename("normal.txt. ."), "normal.txt");
        assert_eq!(sanitize_filename(".. . .."), "ymodem_received.bin");
        assert_eq!(sanitize_filename("dir/sub/firmware.bin"), "firmware.bin");
    }

    #[test]
    fn raw_file_sender_splits_bare_cr_before_lf_and_reports_zero_delay_wire_bytes() {
        let dir = temp_xfer_dir("raw_cr_zero_delay");
        let src = dir.join("cr_mix.txt");
        fs::write(&src, b"cmd1\rcmd2\ncmd3").unwrap();

        let req = TransferRequest {
            protocol: TransferProtocol::Raw(RawSendMode::Line {
                line_ending: RawLineEnding::CrLf,
                delay_ms: 0,
            }),
            direction: TransferDirection::Send,
            path: src,
        };
        let mut sender = RawFileSender::open(&req).unwrap();
        let cancel = AtomicBool::new(false);
        let stop = AtomicBool::new(false);
        let mut wire_out = Vec::new();
        let mut reported_wire = 0u64;
        let prog = loop {
            match sender.step(&mut wire_out, &cancel, &stop) {
                RawStepOutcome::Waiting(w) => thread::sleep(w),
                RawStepOutcome::Sent {
                    wire_bytes_sent, ..
                } => reported_wire += wire_bytes_sent,
                RawStepOutcome::Finished {
                    wire_bytes_sent,
                    progress,
                } => {
                    reported_wire += wire_bytes_sent;
                    break progress;
                }
            }
        };
        assert_eq!(prog.phase, TransferPhase::Completed);
        assert_eq!(prog.block_number, 3);
        assert_eq!(wire_out, b"cmd1\r\ncmd2\r\ncmd3\r\n");
        assert_eq!(reported_wire, wire_out.len() as u64);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ymodem_receive_accepts_multi_file_batch_in_single_session() {
        let dir = temp_xfer_dir("ymodem_multi_batch");
        let recv_dir = dir.join("recv");
        fs::create_dir_all(&recv_dir).unwrap();

        let (mut tx_side, mut rx_side) = PipePort::pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let cancel_rx = Arc::clone(&cancel);
        let stop_rx = Arc::clone(&stop);
        let recv_dir_clone = recv_dir.clone();

        let rx_thread = thread::spawn(move || {
            let req = TransferRequest {
                protocol: TransferProtocol::Ymodem,
                direction: TransferDirection::Receive,
                path: recv_dir_clone,
            };
            run_transfer(&mut rx_side, &req, &cancel_rx, &stop_rx, |_| {})
        });

        // Simulate `sb file1.txt file2.txt` over YMODEM-CRC16.
        let send_file = |io: &mut PipePort, name: &str, content: &[u8]| {
            // Wait for receiver 'C'
            let mut b = [0u8; 1];
            loop {
                if io.read(&mut b).unwrap_or(0) == 1 && b[0] == CRC_REQ {
                    break;
                }
            }
            let hdr = build_ymodem_header_block(name, content.len() as u64);
            io.write_all(&encode_frame(0, &hdr, hdr.len() == BLOCK_1024, CheckMode::Crc16))
                .unwrap();
            // Expect ACK then 'C'
            let mut got_ack = false;
            let mut got_c = false;
            while !(got_ack && got_c) {
                if io.read(&mut b).unwrap_or(0) == 1 {
                    if b[0] == ACK {
                        got_ack = true;
                    } else if b[0] == CRC_REQ {
                        got_c = true;
                    }
                }
            }
            // Send 1 data block (128 bytes padded with SUB)
            let mut blk = vec![SUB; BLOCK_128];
            blk[..content.len()].copy_from_slice(content);
            io.write_all(&encode_frame(1, &blk, false, CheckMode::Crc16))
                .unwrap();
            loop {
                if io.read(&mut b).unwrap_or(0) == 1 && b[0] == ACK {
                    break;
                }
            }
            // Send EOT -> NAK -> EOT -> ACK
            io.write_all(&[EOT]).unwrap();
            loop {
                if io.read(&mut b).unwrap_or(0) == 1 {
                    if b[0] == NAK {
                        io.write_all(&[EOT]).unwrap();
                    } else if b[0] == ACK {
                        break;
                    }
                }
            }
        };

        send_file(&mut tx_side, "alpha.txt", b"hello alpha");
        send_file(&mut tx_side, "beta.txt", b"hello beta!");

        // Final empty Block 0 terminates YMODEM batch.
        let mut b = [0u8; 1];
        loop {
            if tx_side.read(&mut b).unwrap_or(0) == 1 && b[0] == CRC_REQ {
                break;
            }
        }
        let end_blk = vec![0u8; BLOCK_128];
        tx_side
            .write_all(&encode_frame(0, &end_blk, false, CheckMode::Crc16))
            .unwrap();
        loop {
            if tx_side.read(&mut b).unwrap_or(0) == 1 && b[0] == ACK {
                break;
            }
        }

        let final_prog = rx_thread.join().unwrap();
        assert_eq!(final_prog.phase, TransferPhase::Completed);
        assert_eq!(fs::read(recv_dir.join("alpha.txt")).unwrap(), b"hello alpha");
        assert_eq!(fs::read(recv_dir.join("beta.txt")).unwrap(), b"hello beta!");

        let _ = fs::remove_dir_all(&dir);
    }
}
