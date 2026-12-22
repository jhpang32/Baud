use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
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
}

impl TransferProtocol {
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Xmodem => "XMODEM-128",
            Self::Xmodem1k => "XMODEM-1K",
            Self::Ymodem => "YMODEM",
            Self::Zmodem => "ZMODEM",
        }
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
        self.port.write_all(bytes)?;
        self.port.flush()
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
            (TransferProtocol::Xmodem, _) | (_, CheckMode::Checksum8) => false,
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
        send_frame_with_retries(&mut io, &frame, false, cancel, stop, progress, emit)?;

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

    // 1. Handshake & optional YMODEM Block 0 header.
    let (target_path, expected_size, first_data_frame) = if is_ymodem {
        let header = receive_ymodem_header(&mut io, cancel, stop, progress, emit)?;
        let save_dir = if request.path.is_dir() {
            request.path.clone()
        } else {
            request
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from("."))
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
    let mut recv_blocks: u32 = 0;

    // Helper to persist a validated data block while trimming trailing bytes to exact YMODEM size.
    let mut write_data_payload =
        |payload: &[u8], progress: &mut TransferProgress| -> io::Result<()> {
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
                    write_data_payload(&payload, progress)?;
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
                    write_data_payload(&payload, progress)?;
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
            Err(FrameReadError::CorruptFrame | FrameReadError::Timeout) => {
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
                // On YMODEM before block 1 arrives, re-send 'C'; otherwise NAK.
                if is_ymodem && progress.block_number == 0 {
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

    // 3. For YMODEM, request and ACK the terminating empty Block 0 (best effort).
    if is_ymodem {
        let _ = io.send_byte(CRC_REQ);
        if let Ok(IncomingFrame::Data { seq: 0, payload }) =
            read_incoming_frame(&mut io, CheckMode::Crc16, PACKET_TIMEOUT, cancel, stop)
            && payload.first() == Some(&0)
        {
            let _ = io.send_byte(ACK);
        }
    }

    Ok(())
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
            Err(FrameReadError::CorruptFrame) => {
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

        // First 3 silent probes request CRC-16 ('C'); subsequent silent probes fall back to
        // 8-bit checksum (NAK). Once a real SOH/STX frame is seen, lock that mode and NAK retries.
        let (mode, prompt_byte) = if let Some(mode) = locked_mode {
            (mode, NAK)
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
            Err(FrameReadError::CorruptFrame) => {
                // Sender already responded in `mode`; lock mode and request retransmit with NAK.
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

enum IncomingFrame {
    Data { seq: u8, payload: Vec<u8> },
    Eot,
}

enum FrameReadError {
    Timeout,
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
        Some(false) => return Err(FrameReadError::CorruptFrame),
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
        return Err(FrameReadError::CorruptFrame);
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

/// Strip directory components and unsafe characters from a remote-supplied filename.
pub fn sanitize_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("").trim();
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        })
        .collect();
    let cleaned = cleaned.trim_matches('.').trim();
    if cleaned.is_empty() {
        String::from("ymodem_received.bin")
    } else {
        cleaned.to_owned()
    }
}

/// Ensure a request path is valid before launching a transfer.
pub fn validate_transfer_request(request: &TransferRequest) -> Result<()> {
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
        // Simulate `lrzsz`'s `purgeline(0)` (`tcflush(TCIFLUSH)`): discard anything already queued.
        io.clear_buffered_rx();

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
            "expected simulated `rb` to receive CAN+CAN after purgeline(0)"
        );
        // Echo `canit()` back as real `lrzsz` does.
        let _ = io.write_all_flush(CANCEL_BURST);

        let send_result = sender.join().expect("sender join");
        assert_eq!(send_result.phase, TransferPhase::Cancelled);

        let _ = fs::remove_dir_all(&dir);
    }
}
