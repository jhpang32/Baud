use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context as _, anyhow};

use crate::core::transfer::{
    TransferDirection, TransferPhase, TransferProgress, TransferProtocol, TransferRequest,
    crc16_xmodem, sanitize_filename,
};

// ZMODEM wire framing constants.
const ZPAD: u8 = b'*'; // 0x2A
const ZDLE: u8 = 0x18; // CAN / ZMODEM Data Link Escape
const ZBIN: u8 = b'A'; // 0x41 — Binary header, 16-bit CRC
const ZHEX: u8 = b'B'; // 0x42 — Hex header, 16-bit CRC
const ZBIN32: u8 = b'C'; // 0x43 — Binary header, 32-bit CRC

const XON: u8 = 0x11;
const XOFF: u8 = 0x13;
const DLE: u8 = 0x10;
const CR: u8 = 0x0D;
const LF: u8 = 0x0A;

// ZMODEM frame types.
const ZRQINIT: u8 = 0;
const ZRINIT: u8 = 1;
const ZSINIT: u8 = 2;
const ZACK: u8 = 3;
const ZFILE: u8 = 4;
const ZSKIP: u8 = 5;
const ZNAK: u8 = 6;
const ZABORT: u8 = 7;
const ZFIN: u8 = 8;
const ZRPOS: u8 = 9;
const ZDATA: u8 = 10;
const ZEOF: u8 = 11;
const ZFERR: u8 = 12;
const ZCAN: u8 = 16;

// ZMODEM data subpacket terminators (preceded by ZDLE).
const ZCRCE: u8 = b'h'; // CRC next, frame ends, header follows
const ZCRCG: u8 = b'i'; // CRC next, frame continues nonstop
const ZCRCQ: u8 = b'j'; // CRC next, frame continues, ZACK expected
const ZCRCW: u8 = b'k'; // CRC next, ZACK expected, end of frame
const ZRUB0: u8 = b'l'; // Translates to 0x7F
const ZRUB1: u8 = b'm'; // Translates to 0xFF

// ZRINIT receiver capability bits (ZF0 = flags[3]).
const CANFDX: u8 = 0x01;
const CANOVIO: u8 = 0x02;
const CANFC32: u8 = 0x20;

const SUBPACKET_SIZE: usize = 1024;
const MAX_RETRIES: u32 = 10;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(60);
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_INTERVAL: Duration = Duration::from_secs(2);
const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(50);

/// Standard ZMODEM cancel sequence (8×CAN + 10×BS) that cleanly aborts `rz` / `sz`
/// and restores the remote shell prompt without hanging.
pub const ZMODEM_ABORT_SEQUENCE: &[u8] = &[
    ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, ZDLE, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
    0x08, 0x08,
];

/// Auto-detected ZMODEM handshake offer from the remote serial peer (`rz` or `sz`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZmodemOffer {
    /// Remote sent `ZRINIT` (`**\x18B01`, i.e. `rz` waiting to receive) → Baud should Send a file.
    Send,
    /// Remote sent `ZRQINIT` (`**\x18B00`, i.e. `sz` ready to send) → Baud should Receive file(s).
    Receive,
}

/// Lightweight, zero-allocation sliding detector scanning incoming serial RX chunks for
/// standard ZMODEM HEX init headers (`**\x18B00` for `sz`, `**\x18B01` for `rz`).
#[derive(Debug, Default)]
pub struct ZmodemDetector {
    tail: [u8; 6],
    len: usize,
}

impl ZmodemDetector {
    pub fn reset(&mut self) {
        self.len = 0;
    }

    /// Feed raw RX bytes and return the first detected [`ZmodemOffer`], if any.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<ZmodemOffer> {
        const SZ_SIG: [u8; 6] = [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'0'];
        const RZ_SIG: [u8; 6] = [ZPAD, ZPAD, ZDLE, ZHEX, b'0', b'1'];

        for &b in bytes {
            if self.len < 6 {
                self.tail[self.len] = b;
                self.len += 1;
            } else {
                self.tail.copy_within(1..6, 0);
                self.tail[5] = b;
            }
            if self.len == 6 {
                if self.tail == SZ_SIG {
                    self.len = 0;
                    return Some(ZmodemOffer::Receive);
                }
                if self.tail == RZ_SIG {
                    self.len = 0;
                    return Some(ZmodemOffer::Send);
                }
            }
        }
        None
    }
}

/// Compute IEEE 802.3 CRC-32 (reflected polynomial `0xEDB88320`, init & final XOR `0xFFFF_FFFF`).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    crc32_finalize(crc32_update(0xFFFF_FFFF, data))
}

#[inline]
fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    const TABLE: [u32; 256] = build_crc32_table();
    for &b in data {
        let idx = ((crc ^ (b as u32)) & 0xFF) as usize;
        crc = (crc >> 8) ^ TABLE[idx];
    }
    crc
}

#[inline]
fn crc32_finalize(crc: u32) -> u32 {
    !crc
}

const fn build_crc32_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            if (c & 1) != 0 {
                c = (c >> 1) ^ 0xEDB8_8320;
            } else {
                c >>= 1;
            }
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
}

#[inline]
fn crc16_update(mut crc: u16, data: &[u8]) -> u16 {
    const TABLE: [u16; 256] = build_crc16_table();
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZHeader {
    frame_type: u8,
    flags: [u8; 4],
    is_crc32: bool,
}

impl ZHeader {
    fn new(frame_type: u8, flags: [u8; 4]) -> Self {
        Self {
            frame_type,
            flags,
            is_crc32: false,
        }
    }

    fn with_pos(frame_type: u8, pos: u32) -> Self {
        Self::new(frame_type, pos.to_le_bytes())
    }

    fn position(&self) -> u32 {
        u32::from_le_bytes(self.flags)
    }

    fn encode_hex(&self) -> Vec<u8> {
        let raw = [
            self.frame_type,
            self.flags[0],
            self.flags[1],
            self.flags[2],
            self.flags[3],
        ];
        let crc = crc16_xmodem(&raw);
        let mut out = Vec::with_capacity(22);
        out.extend_from_slice(&[ZPAD, ZPAD, ZDLE, ZHEX]);
        for b in raw {
            push_hex_lower(&mut out, b);
        }
        for b in crc.to_be_bytes() {
            push_hex_lower(&mut out, b);
        }
        out.extend_from_slice(&[CR, LF]);
        if self.frame_type != ZFIN && self.frame_type != ZACK {
            out.push(XON);
        }
        out
    }

    fn encode_bin(&self, use_crc32: bool) -> Vec<u8> {
        let raw = [
            self.frame_type,
            self.flags[0],
            self.flags[1],
            self.flags[2],
            self.flags[3],
        ];
        let mut out = Vec::with_capacity(24);
        out.extend_from_slice(&[ZPAD, ZDLE, if use_crc32 { ZBIN32 } else { ZBIN }]);
        let mut prev = 0u8;
        for b in raw {
            push_zdle_escaped(&mut out, b, &mut prev);
        }
        if use_crc32 {
            let crc = crc32_ieee(&raw);
            for b in crc.to_le_bytes() {
                push_zdle_escaped(&mut out, b, &mut prev);
            }
        } else {
            let crc = crc16_xmodem(&raw);
            for b in crc.to_be_bytes() {
                push_zdle_escaped(&mut out, b, &mut prev);
            }
        }
        out
    }
}

fn push_hex_lower(out: &mut Vec<u8>, b: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    out.push(HEX[(b >> 4) as usize]);
    out.push(HEX[(b & 0x0F) as usize]);
}

fn parse_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn push_zdle_escaped(out: &mut Vec<u8>, b: u8, prev: &mut u8) {
    let needs_escape = match b {
        ZDLE | DLE | 0x90 | XON | 0x91 | XOFF | 0x93 => true,
        CR | 0x8D if (*prev & 0x7F) == b'@' => true,
        _ => false,
    };
    if needs_escape {
        out.push(ZDLE);
        out.push(b ^ 0x40);
        *prev = b ^ 0x40;
    } else {
        out.push(b);
        *prev = b;
    }
}

fn encode_subpacket(payload: &[u8], frame_end: u8, use_crc32: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 32);
    let mut prev = 0u8;
    for &b in payload {
        push_zdle_escaped(&mut out, b, &mut prev);
    }
    out.push(ZDLE);
    out.push(frame_end);
    prev = frame_end;

    if use_crc32 {
        let mut crc = crc32_update(0xFFFF_FFFF, payload);
        crc = crc32_update(crc, &[frame_end]);
        let final_crc = crc32_finalize(crc);
        for b in final_crc.to_le_bytes() {
            push_zdle_escaped(&mut out, b, &mut prev);
        }
    } else {
        let mut crc = crc16_update(0, payload);
        crc = crc16_update(crc, &[frame_end]);
        for b in crc.to_be_bytes() {
            push_zdle_escaped(&mut out, b, &mut prev);
        }
    }
    out
}

/// Buffered reader/writer over a blocking `Read + Write` serial port with short timeouts.
struct ZPortIo<'a, P: Read + Write + ?Sized> {
    port: &'a mut P,
    rx_buf: VecDeque<u8>,
    scratch: [u8; 4096],
}

enum ZReadByte {
    Byte(u8),
    Timeout,
    Cancelled,
}

enum ZHeaderError {
    Timeout,
    Corrupt,
    Cancelled(String),
    Io(io::Error),
}

enum ZSubpacketError {
    Timeout,
    Corrupt,
    Cancelled(String),
    Io(io::Error),
}

struct ZSubpacket {
    data: Vec<u8>,
    frame_end: u8,
}

impl<'a, P: Read + Write + ?Sized> ZPortIo<'a, P> {
    fn new(port: &'a mut P) -> Self {
        Self {
            port,
            rx_buf: VecDeque::with_capacity(4096),
            scratch: [0u8; 4096],
        }
    }

    fn write_all_flush(&mut self, bytes: &[u8]) -> io::Result<()> {
        // Never call `port.flush()` (`FlushFileBuffers` on Windows) in the ZMODEM streaming hot
        // path — USB-UART drivers (CH34x / CP210x / usbser.sys) can deadlock on rapid ZCRCG
        // subpackets or CAN abort bursts. `write_all` submits directly to the OS UART TX buffer.
        self.port.write_all(bytes)
    }

    fn send_cancel(&mut self, stop: &AtomicBool) {
        let _ = self.write_all_flush(ZMODEM_ABORT_SEQUENCE);
        if stop.load(Ordering::Relaxed) {
            return;
        }
        // Briefly verify the remote peer stopped sending headers/data; if `lrzsz` purged our
        // first abort burst between states or `sz` was mid-subpacket, follow up with a second burst.
        let deadline = Instant::now() + Duration::from_millis(200);
        let mut saw_active_peer = false;
        while !stop.load(Ordering::Relaxed) && Instant::now() < deadline {
            match self.port.read(&mut self.scratch) {
                Ok(0) => return,
                Ok(n) => {
                    let chunk = &self.scratch[..n];
                    if chunk.contains(&ZDLE) {
                        return;
                    }
                    if chunk.contains(&ZPAD) || n >= 16 {
                        saw_active_peer = true;
                        break;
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
                Err(_) => return,
            }
        }
        if saw_active_peer && !stop.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(45));
            let _ = self.write_all_flush(ZMODEM_ABORT_SEQUENCE);
        }
    }

    fn send_hex_header(&mut self, hdr: &ZHeader) -> io::Result<()> {
        self.write_all_flush(&hdr.encode_hex())
    }

    fn send_bin_header(&mut self, hdr: &ZHeader, use_crc32: bool) -> io::Result<()> {
        self.write_all_flush(&hdr.encode_bin(use_crc32))
    }

    fn try_poll_rx(&mut self) -> io::Result<bool> {
        if !self.rx_buf.is_empty() {
            return Ok(true);
        }
        match self.port.read(&mut self.scratch) {
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "serial port closed during ZMODEM transfer",
            )),
            Ok(n) => {
                self.rx_buf.extend(&self.scratch[..n]);
                Ok(true)
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) =>
            {
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    fn read_byte_until(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> io::Result<ZReadByte> {
        if let Some(b) = self.rx_buf.pop_front() {
            return Ok(ZReadByte::Byte(b));
        }

        loop {
            if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                return Ok(ZReadByte::Cancelled);
            }
            if Instant::now() >= deadline {
                return Ok(ZReadByte::Timeout);
            }

            match self.port.read(&mut self.scratch) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "serial port closed during ZMODEM transfer",
                    ));
                }
                Ok(n) => {
                    self.rx_buf.extend(&self.scratch[..n]);
                    if let Some(b) = self.rx_buf.pop_front() {
                        return Ok(ZReadByte::Byte(b));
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

    /// Read a single ZDLE-decoded byte (for binary headers and CRC trailers).
    fn read_zdl_byte(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> Result<ZdlDecoded, ZSubpacketError> {
        loop {
            match self
                .read_byte_until(deadline, cancel, stop)
                .map_err(ZSubpacketError::Io)?
            {
                ZReadByte::Cancelled => {
                    self.send_cancel(stop);
                    return Err(ZSubpacketError::Cancelled(String::from(
                        "Transfer cancelled",
                    )));
                }
                ZReadByte::Timeout => return Err(ZSubpacketError::Timeout),
                ZReadByte::Byte(XON | 0x91 | XOFF | 0x93) => continue,
                ZReadByte::Byte(ZDLE) => {
                    let mut can_count = 1u8;
                    loop {
                        match self
                            .read_byte_until(deadline, cancel, stop)
                            .map_err(ZSubpacketError::Io)?
                        {
                            ZReadByte::Cancelled => {
                                self.send_cancel(stop);
                                return Err(ZSubpacketError::Cancelled(String::from(
                                    "Transfer cancelled",
                                )));
                            }
                            ZReadByte::Timeout => return Err(ZSubpacketError::Timeout),
                            ZReadByte::Byte(XON | 0x91 | XOFF | 0x93) => {
                                continue;
                            }
                            ZReadByte::Byte(ZDLE) => {
                                can_count += 1;
                                if can_count >= 5 {
                                    return Err(ZSubpacketError::Cancelled(String::from(
                                        "Cancelled by remote peer",
                                    )));
                                }
                            }
                            ZReadByte::Byte(next @ (ZCRCE | ZCRCG | ZCRCQ | ZCRCW)) => {
                                return Ok(ZdlDecoded::FrameEnd(next));
                            }
                            ZReadByte::Byte(ZRUB0) => return Ok(ZdlDecoded::Data(0x7F)),
                            ZReadByte::Byte(ZRUB1) => return Ok(ZdlDecoded::Data(0xFF)),
                            ZReadByte::Byte(next) => {
                                if (next & 0x60) == 0x40 {
                                    return Ok(ZdlDecoded::Data(next ^ 0x40));
                                }
                                return Err(ZSubpacketError::Corrupt);
                            }
                        }
                    }
                }
                ZReadByte::Byte(b) => return Ok(ZdlDecoded::Data(b)),
            }
        }
    }

    fn read_header(
        &mut self,
        timeout: Duration,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> Result<ZHeader, ZHeaderError> {
        let deadline = Instant::now() + timeout;
        let mut can_count = 0u8;

        // Scan until ZPAD ... ZDLE <ZHEX|ZBIN|ZBIN32>.
        let encoding = loop {
            match self
                .read_byte_until(deadline, cancel, stop)
                .map_err(ZHeaderError::Io)?
            {
                ZReadByte::Cancelled => {
                    self.send_cancel(stop);
                    return Err(ZHeaderError::Cancelled(String::from("Transfer cancelled")));
                }
                ZReadByte::Timeout => return Err(ZHeaderError::Timeout),
                ZReadByte::Byte(ZPAD) => {
                    can_count = 0;
                    // Consume any additional ZPADs until ZDLE.
                    let enc = loop {
                        match self
                            .read_byte_until(deadline, cancel, stop)
                            .map_err(ZHeaderError::Io)?
                        {
                            ZReadByte::Cancelled => {
                                self.send_cancel(stop);
                                return Err(ZHeaderError::Cancelled(String::from(
                                    "Transfer cancelled",
                                )));
                            }
                            ZReadByte::Timeout => return Err(ZHeaderError::Timeout),
                            ZReadByte::Byte(ZPAD) => continue,
                            ZReadByte::Byte(ZDLE) => {
                                match self
                                    .read_byte_until(deadline, cancel, stop)
                                    .map_err(ZHeaderError::Io)?
                                {
                                    ZReadByte::Cancelled => {
                                        self.send_cancel(stop);
                                        return Err(ZHeaderError::Cancelled(String::from(
                                            "Transfer cancelled",
                                        )));
                                    }
                                    ZReadByte::Timeout => return Err(ZHeaderError::Timeout),
                                    ZReadByte::Byte(e @ (ZHEX | ZBIN | ZBIN32)) => break Some(e),
                                    ZReadByte::Byte(ZPAD) => {
                                        // Stray `*\x18` immediately preceding a real `**\x18...`
                                        // header: push ZPAD back so the outer loop sees it cleanly.
                                        self.rx_buf.push_front(ZPAD);
                                        break None;
                                    }
                                    ZReadByte::Byte(ZDLE) => {
                                        can_count = 2;
                                        break None;
                                    }
                                    ZReadByte::Byte(_) => break None,
                                }
                            }
                            ZReadByte::Byte(_) => break None,
                        }
                    };
                    if let Some(e) = enc {
                        break e;
                    }
                }
                ZReadByte::Byte(ZDLE) => {
                    can_count += 1;
                    if can_count >= 5 {
                        return Err(ZHeaderError::Cancelled(String::from(
                            "Cancelled by remote peer",
                        )));
                    }
                }
                ZReadByte::Byte(_) => {
                    can_count = 0;
                }
            }
        };

        match encoding {
            ZHEX => self.read_hex_header_body(deadline, cancel, stop),
            ZBIN => self.read_bin_header_body(false, deadline, cancel, stop),
            ZBIN32 => self.read_bin_header_body(true, deadline, cancel, stop),
            _ => Err(ZHeaderError::Corrupt),
        }
    }

    fn read_hex_header_body(
        &mut self,
        deadline: Instant,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> Result<ZHeader, ZHeaderError> {
        let mut decoded = [0u8; 7];
        for slot in &mut decoded {
            let hi = match self
                .read_byte_until(deadline, cancel, stop)
                .map_err(ZHeaderError::Io)?
            {
                ZReadByte::Cancelled => {
                    self.send_cancel(stop);
                    return Err(ZHeaderError::Cancelled(String::from("Transfer cancelled")));
                }
                ZReadByte::Timeout => return Err(ZHeaderError::Timeout),
                ZReadByte::Byte(b) => parse_hex_nibble(b).ok_or(ZHeaderError::Corrupt)?,
            };
            let lo = match self
                .read_byte_until(deadline, cancel, stop)
                .map_err(ZHeaderError::Io)?
            {
                ZReadByte::Cancelled => {
                    self.send_cancel(stop);
                    return Err(ZHeaderError::Cancelled(String::from("Transfer cancelled")));
                }
                ZReadByte::Timeout => return Err(ZHeaderError::Timeout),
                ZReadByte::Byte(b) => parse_hex_nibble(b).ok_or(ZHeaderError::Corrupt)?,
            };
            *slot = (hi << 4) | lo;
        }

        // Consume optional trailing CR / LF / XON quickly if already buffered.
        for _ in 0..3 {
            if let Some(&b) = self.rx_buf.front()
                && matches!(b, CR | LF | 0x8A | XON)
            {
                self.rx_buf.pop_front();
            } else {
                break;
            }
        }

        let expected_crc = u16::from_be_bytes([decoded[5], decoded[6]]);
        if crc16_xmodem(&decoded[..5]) != expected_crc {
            return Err(ZHeaderError::Corrupt);
        }

        Ok(ZHeader {
            frame_type: decoded[0],
            flags: [decoded[1], decoded[2], decoded[3], decoded[4]],
            is_crc32: false,
        })
    }

    fn read_bin_header_body(
        &mut self,
        is_crc32: bool,
        deadline: Instant,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> Result<ZHeader, ZHeaderError> {
        let map_err = |err: ZSubpacketError| match err {
            ZSubpacketError::Timeout => ZHeaderError::Timeout,
            ZSubpacketError::Corrupt => ZHeaderError::Corrupt,
            ZSubpacketError::Cancelled(r) => ZHeaderError::Cancelled(r),
            ZSubpacketError::Io(e) => ZHeaderError::Io(e),
        };

        let mut raw = [0u8; 5];
        for slot in &mut raw {
            match self.read_zdl_byte(deadline, cancel, stop).map_err(map_err)? {
                ZdlDecoded::Data(b) => *slot = b,
                ZdlDecoded::FrameEnd(_) => return Err(ZHeaderError::Corrupt),
            }
        }

        if is_crc32 {
            let mut crc_bytes = [0u8; 4];
            for slot in &mut crc_bytes {
                match self.read_zdl_byte(deadline, cancel, stop).map_err(map_err)? {
                    ZdlDecoded::Data(b) => *slot = b,
                    ZdlDecoded::FrameEnd(_) => return Err(ZHeaderError::Corrupt),
                }
            }
            let expected = u32::from_le_bytes(crc_bytes);
            if crc32_ieee(&raw) != expected {
                return Err(ZHeaderError::Corrupt);
            }
        } else {
            let mut crc_bytes = [0u8; 2];
            for slot in &mut crc_bytes {
                match self.read_zdl_byte(deadline, cancel, stop).map_err(map_err)? {
                    ZdlDecoded::Data(b) => *slot = b,
                    ZdlDecoded::FrameEnd(_) => return Err(ZHeaderError::Corrupt),
                }
            }
            let expected = u16::from_be_bytes(crc_bytes);
            if crc16_xmodem(&raw) != expected {
                return Err(ZHeaderError::Corrupt);
            }
        }

        Ok(ZHeader {
            frame_type: raw[0],
            flags: [raw[1], raw[2], raw[3], raw[4]],
            is_crc32,
        })
    }

    fn read_subpacket(
        &mut self,
        is_crc32: bool,
        timeout: Duration,
        cancel: &AtomicBool,
        stop: &AtomicBool,
    ) -> Result<ZSubpacket, ZSubpacketError> {
        let deadline = Instant::now() + timeout;
        let mut data = Vec::with_capacity(SUBPACKET_SIZE + 16);

        let frame_end = loop {
            match self.read_zdl_byte(deadline, cancel, stop)? {
                ZdlDecoded::Data(b) => {
                    if data.len() > 8192 {
                        return Err(ZSubpacketError::Corrupt);
                    }
                    data.push(b);
                }
                ZdlDecoded::FrameEnd(end) => break end,
            }
        };

        if is_crc32 {
            let mut crc_bytes = [0u8; 4];
            for slot in &mut crc_bytes {
                match self.read_zdl_byte(deadline, cancel, stop)? {
                    ZdlDecoded::Data(b) => *slot = b,
                    ZdlDecoded::FrameEnd(_) => return Err(ZSubpacketError::Corrupt),
                }
            }
            let mut crc = crc32_update(0xFFFF_FFFF, &data);
            crc = crc32_update(crc, &[frame_end]);
            if crc32_finalize(crc) != u32::from_le_bytes(crc_bytes) {
                return Err(ZSubpacketError::Corrupt);
            }
        } else {
            let mut crc_bytes = [0u8; 2];
            for slot in &mut crc_bytes {
                match self.read_zdl_byte(deadline, cancel, stop)? {
                    ZdlDecoded::Data(b) => *slot = b,
                    ZdlDecoded::FrameEnd(_) => return Err(ZSubpacketError::Corrupt),
                }
            }
            let mut crc = crc16_update(0, &data);
            crc = crc16_update(crc, &[frame_end]);
            if crc != u16::from_be_bytes(crc_bytes) {
                return Err(ZSubpacketError::Corrupt);
            }
        }

        Ok(ZSubpacket { data, frame_end })
    }
}

enum ZdlDecoded {
    Data(u8),
    FrameEnd(u8),
}

enum ZOutcomeErr {
    Cancelled(String),
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for ZOutcomeErr {
    fn from(value: anyhow::Error) -> Self {
        Self::Failed(value)
    }
}

impl From<io::Error> for ZOutcomeErr {
    fn from(value: io::Error) -> Self {
        Self::Failed(value.into())
    }
}

/// Execute a ZMODEM Send or Receive session over an already-open serial port.
pub fn run_zmodem_transfer<P, F>(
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

    let mut progress = TransferProgress {
        protocol: TransferProtocol::Zmodem,
        direction: request.direction,
        phase: TransferPhase::WaitingForPeer,
        file_name: initial_name,
        saved_path: None,
        bytes_transferred: 0,
        total_bytes: initial_total,
        block_number: 0,
        retries: 0,
        bytes_per_sec: 0.0,
        elapsed_ms: 0,
        message: None,
    };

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
        TransferDirection::Send => {
            run_zmodem_send(port, request, cancel, stop, &mut progress, &mut emit)
        }
        TransferDirection::Receive => {
            run_zmodem_receive(port, request, cancel, stop, &mut progress, &mut emit)
        }
    };

    match result {
        Ok(()) => {
            progress.phase = TransferPhase::Completed;
            progress.message = None;
        }
        Err(ZOutcomeErr::Cancelled(reason)) => {
            progress.phase = TransferPhase::Cancelled;
            progress.message = Some(reason);
        }
        Err(ZOutcomeErr::Failed(err)) => {
            progress.phase = TransferPhase::Failed;
            progress.message = Some(err.to_string());
        }
    }

    emit(&mut progress, true);
    progress
}

fn run_zmodem_send<P, E>(
    port: &mut P,
    request: &TransferRequest,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> Result<(), ZOutcomeErr>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let mut file = File::open(&request.path)
        .with_context(|| format!("failed to open {}", request.path.display()))?;
    let total_size = file
        .metadata()
        .with_context(|| format!("failed to stat {}", request.path.display()))?
        .len();
    progress.file_name = request
        .path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file.bin")
        .to_owned();
    progress.total_bytes = Some(total_size);
    emit(progress, true);

    let mut io = ZPortIo::new(port);

    // 1. Send ZRQINIT and wait for receiver's ZRINIT (contains CRC-32 & buffer size capabilities).
    let zrinit = wait_for_zrinit(&mut io, HANDSHAKE_TIMEOUT, cancel, stop, progress, emit)?;
    let use_crc32 = (zrinit.flags[3] & CANFC32) != 0;
    let rx_buf_len = u16::from_le_bytes([zrinit.flags[0], zrinit.flags[1]]) as usize;

    progress.phase = TransferPhase::Transferring;
    emit(progress, true);

    // 2. Send ZFILE header + metadata subpacket and wait for ZRPOS (or ZSKIP).
    let clean_name = sanitize_filename(&progress.file_name);
    let mut meta = Vec::with_capacity(clean_name.len() + 48);
    meta.extend_from_slice(clean_name.as_bytes());
    meta.push(0);
    meta.extend_from_slice(format!("{total_size} 0 100644 0 1 {total_size}").as_bytes());
    meta.push(0);

    let mut start_offset: Option<u64> = None;
    let mut skipped = false;
    for attempt in 0..=MAX_RETRIES {
        let zfile = ZHeader::new(ZFILE, [0, 0, 0, 0]);
        io.send_bin_header(&zfile, use_crc32)?;
        io.write_all_flush(&encode_subpacket(&meta, ZCRCW, use_crc32))?;

        match io.read_header(HEADER_TIMEOUT, cancel, stop) {
            Ok(hdr) => match hdr.frame_type {
                ZRPOS => {
                    start_offset = Some(hdr.position() as u64);
                    break;
                }
                ZSKIP => {
                    progress.bytes_transferred = total_size;
                    start_offset = Some(total_size);
                    skipped = true;
                    break;
                }
                ZRINIT => {
                    // Receiver re-sent ZRINIT before processing ZFILE; retry.
                    if attempt == MAX_RETRIES {
                        io.send_cancel(stop);
                        return Err(ZOutcomeErr::Failed(anyhow!(
                            "Receiver never acknowledged ZFILE with ZRPOS after {MAX_RETRIES} retries"
                        )));
                    }
                    progress.retries += 1;
                    emit(progress, true);
                }
                ZCAN | ZABORT | ZFERR => {
                    return Err(ZOutcomeErr::Cancelled(String::from(
                        "Cancelled by remote receiver",
                    )));
                }
                _ => {
                    if attempt == MAX_RETRIES {
                        return Err(ZOutcomeErr::Failed(anyhow!(
                            "Unexpected ZMODEM response to ZFILE (type {})",
                            hdr.frame_type
                        )));
                    }
                    progress.retries += 1;
                    emit(progress, true);
                }
            },
            Err(ZHeaderError::Timeout | ZHeaderError::Corrupt) => {
                if attempt == MAX_RETRIES {
                    io.send_cancel(stop);
                    return Err(ZOutcomeErr::Failed(anyhow!(
                        "Timed out waiting for ZRPOS after ZFILE"
                    )));
                }
                progress.retries += 1;
                emit(progress, true);
            }
            Err(ZHeaderError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
            Err(ZHeaderError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
        }
    }

    let Some(initial_offset) = start_offset else {
        io.send_cancel(stop);
        return Err(ZOutcomeErr::Failed(anyhow!(
            "Receiver never acknowledged ZFILE with ZRPOS"
        )));
    };

    if !skipped {
        let mut pos = initial_offset.min(total_size);
        file.seek(SeekFrom::Start(pos))?;
        let mut reader = BufReader::with_capacity(16 * 1024, file);
        let mut chunk = [0u8; SUBPACKET_SIZE];
        let mut blocks: u32 = 0;

        // 3. Stream ZDATA subpackets with full ZRPOS rewind recovery, then confirm ZEOF.
        let mut data_retries = 0u32;
        'send_file: loop {
            'send_data: while pos < total_size {
                if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                    io.send_cancel(stop);
                    return Err(ZOutcomeErr::Cancelled(String::from("Transfer cancelled")));
                }

                let zdata = ZHeader::with_pos(ZDATA, pos as u32);
                io.send_bin_header(&zdata, use_crc32)?;
                let mut window_start_pos = pos;
                let mut window_sent = 0usize;

                while pos < total_size {
                    if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                        io.send_cancel(stop);
                        return Err(ZOutcomeErr::Cancelled(String::from("Transfer cancelled")));
                    }

                    let to_read = ((total_size - pos) as usize).min(SUBPACKET_SIZE);
                    reader.read_exact(&mut chunk[..to_read])?;
                    let next_pos = pos + to_read as u64;
                    window_sent += to_read;

                    let is_last = next_pos >= total_size;
                    let hit_window = rx_buf_len > 0 && window_sent >= rx_buf_len;
                    let frame_end = if is_last {
                        ZCRCE
                    } else if hit_window {
                        ZCRCW
                    } else {
                        ZCRCG
                    };

                    io.write_all_flush(&encode_subpacket(
                        &chunk[..to_read],
                        frame_end,
                        use_crc32,
                    ))?;
                    pos = next_pos;
                    blocks += 1;
                    progress.bytes_transferred = pos;
                    progress.block_number = blocks;
                    emit(progress, false);

                    // Check for ZACK when window boundary was hit, or briefly poll for async
                    // ZRPOS/ZCAN during nonstop ZCRCG streaming without stalling 5s on stray bytes.
                    let is_window_wait = frame_end == ZCRCW;
                    let should_read_reply =
                        is_window_wait || (!is_last && blocks.is_multiple_of(8) && io.try_poll_rx()?);
                    if should_read_reply {
                        let poll_timeout = if is_window_wait {
                            HEADER_TIMEOUT
                        } else {
                            Duration::from_millis(150)
                        };
                        match io.read_header(poll_timeout, cancel, stop) {
                            Ok(hdr) => match hdr.frame_type {
                                ZACK => {
                                    window_sent = 0;
                                    window_start_pos = pos;
                                    if is_window_wait {
                                        continue 'send_data;
                                    }
                                }
                                ZRPOS => {
                                    let rewind_to = (hdr.position() as u64).min(total_size);
                                    data_retries += 1;
                                    progress.retries += 1;
                                    emit(progress, true);
                                    if data_retries > MAX_RETRIES {
                                        io.send_cancel(stop);
                                        return Err(ZOutcomeErr::Failed(anyhow!(
                                            "Aborted after {MAX_RETRIES} ZMODEM ZRPOS retries"
                                        )));
                                    }
                                    pos = rewind_to;
                                    reader.seek(SeekFrom::Start(pos))?;
                                    continue 'send_data;
                                }
                                ZCAN | ZABORT | ZFERR => {
                                    return Err(ZOutcomeErr::Cancelled(String::from(
                                        "Cancelled by remote receiver",
                                    )));
                                }
                                _ => {}
                            },
                            // During nonstop ZCRCG streaming, stray/echo bytes or brief poll
                            // timeouts must NOT abort the open ZDATA frame (which would inject
                            // an illegal ZDATA header mid-subpacket). Keep streaming cleanly.
                            Err(ZHeaderError::Timeout | ZHeaderError::Corrupt)
                                if !is_window_wait => {}
                            Err(ZHeaderError::Timeout | ZHeaderError::Corrupt) => {
                                data_retries += 1;
                                progress.retries += 1;
                                emit(progress, true);
                                if data_retries > MAX_RETRIES {
                                    io.send_cancel(stop);
                                    return Err(ZOutcomeErr::Failed(anyhow!(
                                        "Timed out waiting for ZACK during ZMODEM send"
                                    )));
                                }
                                // Rewind to the unacknowledged window start before retransmitting.
                                pos = window_start_pos;
                                reader.seek(SeekFrom::Start(pos))?;
                                continue 'send_data;
                            }
                            Err(ZHeaderError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
                            Err(ZHeaderError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
                        }
                    }
                }
            }

            // 4. Send ZEOF (covering both non-empty and 0-byte files) and wait for ZRINIT.
            // Retry ZEOF explicitly on timeout/corrupt and ignore stale ZACK frames.
            progress.phase = TransferPhase::Finishing;
            emit(progress, true);
            'send_zeof: loop {
                if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                    io.send_cancel(stop);
                    return Err(ZOutcomeErr::Cancelled(String::from("Transfer cancelled")));
                }

                let zeof = ZHeader::with_pos(ZEOF, total_size as u32);
                io.send_bin_header(&zeof, use_crc32)?;

                let mut stale_replies = 0u32;
                loop {
                    match io.read_header(HEADER_TIMEOUT, cancel, stop) {
                        Ok(hdr) => match hdr.frame_type {
                            ZRINIT => break 'send_file,
                            ZRPOS => {
                                let rewind_to = (hdr.position() as u64).min(total_size);
                                data_retries += 1;
                                progress.retries += 1;
                                progress.phase = TransferPhase::Transferring;
                                emit(progress, true);
                                if data_retries > MAX_RETRIES {
                                    io.send_cancel(stop);
                                    return Err(ZOutcomeErr::Failed(anyhow!(
                                        "Receiver rejected ZEOF after {MAX_RETRIES} retries"
                                    )));
                                }
                                pos = rewind_to;
                                reader.seek(SeekFrom::Start(pos))?;
                                continue 'send_file;
                            }
                            ZACK => {
                                stale_replies += 1;
                                if stale_replies <= MAX_RETRIES {
                                    continue;
                                }
                                data_retries += 1;
                                progress.retries += 1;
                                emit(progress, true);
                                if data_retries > MAX_RETRIES {
                                    io.send_cancel(stop);
                                    return Err(ZOutcomeErr::Failed(anyhow!(
                                        "Receiver did not acknowledge ZEOF with ZRINIT"
                                    )));
                                }
                                continue 'send_zeof;
                            }
                            ZCAN | ZABORT | ZFERR => {
                                return Err(ZOutcomeErr::Cancelled(String::from(
                                    "Cancelled by remote receiver",
                                )));
                            }
                            _ => {
                                data_retries += 1;
                                progress.retries += 1;
                                emit(progress, true);
                                if data_retries > MAX_RETRIES {
                                    io.send_cancel(stop);
                                    return Err(ZOutcomeErr::Failed(anyhow!(
                                        "Unexpected ZMODEM response to ZEOF (type {})",
                                        hdr.frame_type
                                    )));
                                }
                                continue 'send_zeof;
                            }
                        },
                        Err(ZHeaderError::Timeout | ZHeaderError::Corrupt) => {
                            data_retries += 1;
                            progress.retries += 1;
                            emit(progress, true);
                            if data_retries > MAX_RETRIES {
                                io.send_cancel(stop);
                                return Err(ZOutcomeErr::Failed(anyhow!(
                                    "Timed out waiting for ZRINIT after ZEOF"
                                )));
                            }
                            continue 'send_zeof;
                        }
                        Err(ZHeaderError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
                        Err(ZHeaderError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
                    }
                }
            }
        }
    }

    // 5. Session termination: send ZFIN, wait for receiver's ZFIN, reply "OO".
    let zfin = ZHeader::new(ZFIN, [0, 0, 0, 0]);
    for _ in 0..3 {
        io.send_hex_header(&zfin)?;
        if let Ok(hdr) = io.read_header(Duration::from_secs(2), cancel, stop)
            && hdr.frame_type == ZFIN
        {
            let _ = io.write_all_flush(b"OO");
            break;
        }
    }

    Ok(())
}

fn wait_for_zrinit<P, E>(
    io: &mut ZPortIo<'_, P>,
    timeout: Duration,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> Result<ZHeader, ZOutcomeErr>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let deadline = Instant::now() + timeout;
    let zrqinit = ZHeader::new(ZRQINIT, [0, 0, 0, 0]);
    let mut attempts = 0u32;

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
            io.send_cancel(stop);
            return Err(ZOutcomeErr::Cancelled(String::from("Transfer cancelled")));
        }

        io.send_hex_header(&zrqinit)?;
        attempts += 1;

        match io.read_header(PROBE_INTERVAL, cancel, stop) {
            Ok(hdr) if hdr.frame_type == ZRINIT => return Ok(hdr),
            Ok(hdr) if matches!(hdr.frame_type, ZCAN | ZABORT | ZFERR) => {
                return Err(ZOutcomeErr::Cancelled(String::from(
                    "Cancelled by remote receiver",
                )));
            }
            Ok(_) => {}
            Err(ZHeaderError::Timeout | ZHeaderError::Corrupt) => {
                if attempts > 1 {
                    progress.retries = attempts - 1;
                    emit(progress, false);
                }
            }
            Err(ZHeaderError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
            Err(ZHeaderError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
        }
    }

    Err(ZOutcomeErr::Failed(anyhow!(
        "Timed out waiting for ZMODEM receiver (ZRINIT — run `rz` on target)"
    )))
}

fn run_zmodem_receive<P, E>(
    port: &mut P,
    request: &TransferRequest,
    cancel: &AtomicBool,
    stop: &AtomicBool,
    progress: &mut TransferProgress,
    emit: &mut E,
) -> Result<(), ZOutcomeErr>
where
    P: Read + Write + ?Sized,
    E: FnMut(&mut TransferProgress, bool),
{
    let save_dir = if request.path.is_dir() {
        request.path.clone()
    } else {
        request
            .path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    };
    fs::create_dir_all(&save_dir)
        .with_context(|| format!("failed to create directory {}", save_dir.display()))?;

    let mut io = ZPortIo::new(port);
    let zrinit = ZHeader::new(ZRINIT, [0, 0, 0, CANFDX | CANOVIO | CANFC32]);
    let mut files_received = 0u32;
    let mut blocks_total = 0u32;

    // Outer batch loop: supports single or multiple files (`sz file1 file2`).
    loop {
        let wait_limit = if files_received == 0 {
            HANDSHAKE_TIMEOUT
        } else {
            HEADER_TIMEOUT * 2
        };
        let deadline = Instant::now() + wait_limit;

        // 1. Advertise ZRINIT until sender transmits ZFILE or ZFIN.
        let mut send_zrinit = true;
        let zfile_hdr = loop {
            if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                io.send_cancel(stop);
                return Err(ZOutcomeErr::Cancelled(String::from("Transfer cancelled")));
            }
            if Instant::now() >= deadline {
                if files_received > 0 {
                    return Ok(());
                }
                return Err(ZOutcomeErr::Failed(anyhow!(
                    "Timed out waiting for ZMODEM sender (run `sz <file>` on target)"
                )));
            }

            if send_zrinit {
                io.send_hex_header(&zrinit)?;
            }
            send_zrinit = true;

            match io.read_header(PROBE_INTERVAL, cancel, stop) {
                Ok(hdr) => match hdr.frame_type {
                    ZFILE => break hdr,
                    ZFIN => {
                        let zfin = ZHeader::new(ZFIN, [0, 0, 0, 0]);
                        let _ = io.send_hex_header(&zfin);
                        // Wait briefly for sender's "OO" (Over and Out).
                        let oo_deadline = Instant::now() + Duration::from_millis(600);
                        let _ = io.read_byte_until(oo_deadline, cancel, stop);
                        let _ = io.read_byte_until(oo_deadline, cancel, stop);
                        return Ok(());
                    }
                    ZRQINIT => continue,
                    ZSINIT => {
                        match io.read_subpacket(hdr.is_crc32, HEADER_TIMEOUT, cancel, stop) {
                            Ok(_) => {
                                io.send_hex_header(&ZHeader::new(ZACK, [0, 0, 0, 0]))?;
                                // Sender immediately follows ZACK with ZFILE; don't emit an
                                // unsolicited ZRINIT before reading the next header.
                                send_zrinit = false;
                            }
                            Err(ZSubpacketError::Timeout | ZSubpacketError::Corrupt) => {
                                io.send_hex_header(&ZHeader::new(ZNAK, [0, 0, 0, 0]))?;
                                send_zrinit = false;
                            }
                            Err(ZSubpacketError::Cancelled(r)) => {
                                return Err(ZOutcomeErr::Cancelled(r));
                            }
                            Err(ZSubpacketError::Io(e)) => {
                                return Err(ZOutcomeErr::Failed(e.into()));
                            }
                        }
                    }
                    ZCAN | ZABORT | ZFERR => {
                        return Err(ZOutcomeErr::Cancelled(String::from(
                            "Cancelled by remote sender",
                        )));
                    }
                    _ => {}
                },
                Err(ZHeaderError::Timeout | ZHeaderError::Corrupt) => {}
                Err(ZHeaderError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
                Err(ZHeaderError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
            }
        };

        // 2. Read ZFILE metadata subpacket (<filename>\0<size> ...).
        let meta_sub = match io.read_subpacket(zfile_hdr.is_crc32, HEADER_TIMEOUT, cancel, stop) {
            Ok(sub) => sub,
            Err(ZSubpacketError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
            Err(ZSubpacketError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
            Err(ZSubpacketError::Timeout | ZSubpacketError::Corrupt) => {
                progress.retries += 1;
                emit(progress, true);
                let _ = io.send_hex_header(&ZHeader::new(ZNAK, [0, 0, 0, 0]));
                continue;
            }
        };

        let (file_name, expected_size) = parse_zfile_metadata(&meta_sub.data);
        let full_path = save_dir.join(&file_name);
        progress.file_name = file_name;
        progress.total_bytes = expected_size;
        progress.bytes_transferred = 0;
        progress.saved_path = Some(full_path.clone());
        progress.phase = TransferPhase::Transferring;
        emit(progress, true);

        let file = File::create(&full_path)
            .with_context(|| format!("failed to create {}", full_path.display()))?;
        let mut writer = BufWriter::with_capacity(64 * 1024, file);
        let mut written: u64 = 0;
        let mut file_errors = 0u32;

        // 3. Request file data starting from offset 0 (`ZRPOS(0)`).
        io.send_hex_header(&ZHeader::with_pos(ZRPOS, 0))?;

        'recv_file: loop {
            match io.read_header(HEADER_TIMEOUT, cancel, stop) {
                Ok(hdr) => match hdr.frame_type {
                    ZDATA => {
                        let offset = hdr.position() as u64;
                        if offset != written {
                            file_errors += 1;
                            progress.retries += 1;
                            emit(progress, true);
                            if file_errors > MAX_RETRIES {
                                io.send_cancel(stop);
                                return Err(ZOutcomeErr::Failed(anyhow!(
                                    "ZMODEM offset mismatch ({offset} != {written}) after {MAX_RETRIES} retries"
                                )));
                            }
                            io.send_hex_header(&ZHeader::with_pos(ZRPOS, written as u32))?;
                            continue;
                        }

                        // Stream subpackets until ZCRCE / ZCRCW or error.
                        loop {
                            match io.read_subpacket(hdr.is_crc32, HEADER_TIMEOUT, cancel, stop) {
                                Ok(sub) => {
                                    file_errors = 0;
                                    if !sub.data.is_empty() {
                                        writer.write_all(&sub.data)?;
                                        written += sub.data.len() as u64;
                                    }
                                    blocks_total += 1;
                                    progress.bytes_transferred = written;
                                    progress.block_number = blocks_total;
                                    emit(progress, false);

                                    match sub.frame_end {
                                        ZCRCG => continue,
                                        ZCRCE => break,
                                        ZCRCQ => {
                                            io.send_hex_header(&ZHeader::with_pos(
                                                ZACK,
                                                written as u32,
                                            ))?;
                                        }
                                        ZCRCW => {
                                            io.send_hex_header(&ZHeader::with_pos(
                                                ZACK,
                                                written as u32,
                                            ))?;
                                            break;
                                        }
                                        _ => break,
                                    }
                                }
                                Err(ZSubpacketError::Cancelled(r)) => {
                                    return Err(ZOutcomeErr::Cancelled(r));
                                }
                                Err(ZSubpacketError::Io(e)) => {
                                    return Err(ZOutcomeErr::Failed(e.into()));
                                }
                                Err(ZSubpacketError::Timeout | ZSubpacketError::Corrupt) => {
                                    file_errors += 1;
                                    progress.retries += 1;
                                    emit(progress, true);
                                    if file_errors > MAX_RETRIES {
                                        io.send_cancel(stop);
                                        return Err(ZOutcomeErr::Failed(anyhow!(
                                            "ZMODEM data transfer failed after {MAX_RETRIES} retries"
                                        )));
                                    }
                                    io.send_hex_header(&ZHeader::with_pos(ZRPOS, written as u32))?;
                                    break;
                                }
                            }
                        }
                    }
                    ZEOF => {
                        let eof_pos = hdr.position() as u64;
                        if eof_pos == written {
                            writer.flush()?;
                            drop(writer);
                            files_received += 1;
                            progress.phase = TransferPhase::Finishing;
                            emit(progress, true);
                            break 'recv_file;
                        } else {
                            file_errors += 1;
                            progress.retries += 1;
                            emit(progress, true);
                            if file_errors > MAX_RETRIES {
                                io.send_cancel(stop);
                                return Err(ZOutcomeErr::Failed(anyhow!(
                                    "ZMODEM ZEOF size mismatch ({eof_pos} != {written})"
                                )));
                            }
                            io.send_hex_header(&ZHeader::with_pos(ZRPOS, written as u32))?;
                        }
                    }
                    ZFILE => {
                        // Duplicate ZFILE before sender saw ZRPOS(0).
                        io.read_subpacket(hdr.is_crc32, HEADER_TIMEOUT, cancel, stop)
                            .ok();
                        io.send_hex_header(&ZHeader::with_pos(ZRPOS, written as u32))?;
                    }
                    ZCAN | ZABORT | ZFERR => {
                        return Err(ZOutcomeErr::Cancelled(String::from(
                            "Cancelled by remote sender",
                        )));
                    }
                    _ => {}
                },
                Err(ZHeaderError::Timeout | ZHeaderError::Corrupt) => {
                    file_errors += 1;
                    progress.retries += 1;
                    emit(progress, true);
                    if file_errors > MAX_RETRIES {
                        io.send_cancel(stop);
                        return Err(ZOutcomeErr::Failed(anyhow!(
                            "Timed out receiving ZMODEM file data"
                        )));
                    }
                    io.send_hex_header(&ZHeader::with_pos(ZRPOS, written as u32))?;
                }
                Err(ZHeaderError::Cancelled(r)) => return Err(ZOutcomeErr::Cancelled(r)),
                Err(ZHeaderError::Io(e)) => return Err(ZOutcomeErr::Failed(e.into())),
            }
        }
    }
}

fn parse_zfile_metadata(payload: &[u8]) -> (String, Option<u64>) {
    let first_nul = payload.iter().position(|&b| b == 0).unwrap_or(payload.len());
    let raw_name = String::from_utf8_lossy(&payload[..first_nul]).into_owned();
    let file_name = sanitize_filename(&raw_name);

    let file_size = if first_nul + 1 < payload.len() {
        let rest = &payload[first_nul + 1..];
        let end = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
        let meta = std::str::from_utf8(&rest[..end]).unwrap_or("");
        meta.split_ascii_whitespace()
            .next()
            .and_then(|tok| tok.parse::<u64>().ok())
    } else {
        None
    };

    (file_name, file_size)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::{Arc, mpsc};
    use std::thread;

    static ZTEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_zdir(name: &str) -> PathBuf {
        let seq = ZTEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir()
            .join("baud_zmodem_tests")
            .join(format!("{name}_{}_{seq}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    struct ZPipePort {
        tx: mpsc::Sender<u8>,
        rx: mpsc::Receiver<u8>,
    }

    impl ZPipePort {
        fn pair() -> (Self, Self) {
            let (tx_a, rx_b) = mpsc::channel();
            let (tx_b, rx_a) = mpsc::channel();
            (Self { tx: tx_a, rx: rx_a }, Self { tx: tx_b, rx: rx_b })
        }
    }

    impl Read for ZPipePort {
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

    impl Write for ZPipePort {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            for &b in buf {
                self.tx
                    .send(b)
                    .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"))?;
            }
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn crc32_ieee_matches_standard_vector() {
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
    }

    #[test]
    fn detector_identifies_sz_and_rz_auto_triggers_across_split_chunks() {
        let mut det = ZmodemDetector::default();
        assert_eq!(det.feed(b"root@pi5:~# rz\r\nrz waiting to receive."), None);
        // Split `**\x18B01` across two UART read chunks.
        assert_eq!(det.feed(b"**\x18"), None);
        assert_eq!(det.feed(b"B0100000023be50\r\n"), Some(ZmodemOffer::Send));

        // Now test `sz` (`**\x18B00`).
        assert_eq!(
            det.feed(b"rz\r**\x18B00000000000000\r\n\x11"),
            Some(ZmodemOffer::Receive)
        );
    }

    #[test]
    fn zmodem_send_and_receive_roundtrip_with_binary_control_bytes() {
        let dir = temp_zdir("zmodem_rt");
        let src_path = dir.join("kernel_patch.bin");
        let recv_dir = dir.join("out");
        fs::create_dir_all(&recv_dir).expect("mkdir out");

        // Include every tricky ZDLE control byte (0x18, 0x11, 0x13, 0x10, "@\r", 0x7F, 0xFF).
        let mut payload = Vec::with_capacity(4_500);
        payload.extend_from_slice(&[
            0x00, 0x10, 0x11, 0x13, 0x18, 0x18, b'@', 0x0D, 0x7F, 0x90, 0x91, 0x93, 0xFF,
        ]);
        for i in 0..4_487usize {
            payload.push(((i * 73 + 19) & 0xFF) as u8);
        }
        fs::write(&src_path, &payload).expect("write src");

        let (mut tx_port, mut rx_port) = ZPipePort::pair();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let send_req = TransferRequest {
            protocol: TransferProtocol::Zmodem,
            direction: TransferDirection::Send,
            path: src_path,
        };
        let recv_req = TransferRequest {
            protocol: TransferProtocol::Zmodem,
            direction: TransferDirection::Receive,
            path: recv_dir.clone(),
        };

        let c1 = Arc::clone(&cancel);
        let s1 = Arc::clone(&stop);
        let sender =
            thread::spawn(move || run_zmodem_transfer(&mut tx_port, &send_req, &c1, &s1, |_| {}));

        let recv_result = run_zmodem_transfer(&mut rx_port, &recv_req, &cancel, &stop, |_| {});
        let send_result = sender.join().expect("sender join");

        assert_eq!(
            send_result.phase,
            TransferPhase::Completed,
            "{:?}",
            send_result.message
        );
        assert_eq!(
            recv_result.phase,
            TransferPhase::Completed,
            "{:?}",
            recv_result.message
        );
        assert_eq!(recv_result.bytes_transferred, payload.len() as u64);

        let saved = recv_dir.join("kernel_patch.bin");
        assert_eq!(fs::read(&saved).expect("read saved"), payload);

        let _ = fs::remove_dir_all(&dir);
    }
}
