use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use gpui_kit::SharedString;
use serde::{Deserialize, Serialize};
use serialport::{DataBits, FlowControl, Parity, SerialPortType, StopBits};

use crate::core::config::AutoTrigger;
use crate::core::log_store::DiskLogWriter;
use crate::core::terminal::SharedTerminal;
use crate::core::transfer::{
    RawFileSender, RawStepOutcome, TransferDirection, TransferPhase, TransferProgress,
    TransferProtocol, TransferRequest, run_transfer,
};
use crate::core::trigger::{TriggerEngine, TriggerHitEvent};
use crate::core::zmodem::{ZmodemDetector, ZmodemOffer};

/// Batch interval for disk flush + UI wakeup (25ms ≈ 40 Hz, within the 16ms–33ms spec).
const FLUSH_NOTIFY_INTERVAL: Duration = Duration::from_millis(25);

/// Serial read timeout on the dedicated worker thread (`10ms` = 100 Hz idle poll; when RX data
/// arrives, Win32 `MAXDWORD` interval timeouts return immediately in `< 0.1ms`).
const SERIAL_READ_TIMEOUT: Duration = Duration::from_millis(10);

/// Maximum queued paced-paste chunks (`2048 * 32B ≈ 64 KiB`) to bound memory under paste spam.
const MAX_QUEUED_PASTE_CHUNKS: usize = 2048;
const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";
const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";

#[derive(Default)]
struct PacedPasteQueue {
    chunks: VecDeque<(Vec<u8>, u64)>,
    next_due: Option<Instant>,
    /// True after `\x1b[200~` has been transmitted over the wire until `\x1b[201~` is sent,
    /// guaranteeing remote shells/readline never stay trapped inside bracketed-paste mode.
    wire_in_bracketed_paste: bool,
}

impl PacedPasteQueue {
    fn is_empty(&self) -> bool {
        self.chunks.is_empty()
    }

    fn enqueue_paste(&mut self, incoming: Vec<(Vec<u8>, u64)>, now: Instant) {
        self.enqueue_paste_capped(incoming, now, MAX_QUEUED_PASTE_CHUNKS);
    }

    fn enqueue_paste_capped(&mut self, incoming: Vec<(Vec<u8>, u64)>, now: Instant, cap: usize) {
        if incoming.is_empty() {
            return;
        }
        let room = cap.saturating_sub(self.chunks.len());
        if room == 0 {
            return;
        }
        let is_bracketed = incoming
            .first()
            .is_some_and(|(b, _)| b.starts_with(BRACKETED_PASTE_START))
            && incoming
                .last()
                .is_some_and(|(b, _)| b.ends_with(BRACKETED_PASTE_END));

        if self.chunks.is_empty() {
            self.next_due = Some(now);
        }

        if incoming.len() <= room {
            self.chunks.extend(incoming);
        } else {
            let mut truncated: Vec<(Vec<u8>, u64)> = incoming.into_iter().take(room).collect();
            if is_bracketed
                && let Some((last_buf, last_delay)) = truncated.last_mut()
            {
                if !last_buf.ends_with(BRACKETED_PASTE_END) {
                    last_buf.extend_from_slice(BRACKETED_PASTE_END);
                }
                *last_delay = 0;
            }
            self.chunks.extend(truncated);
        }
    }

    fn enqueue_fifo_keystroke(&mut self, payload: Vec<u8>) {
        if !payload.is_empty() {
            self.chunks.push_back((payload, 0));
        }
    }

    fn abort_and_take_close_seq(&mut self) -> Option<&'static [u8]> {
        self.chunks.clear();
        self.next_due = None;
        if self.wire_in_bracketed_paste {
            self.wire_in_bracketed_paste = false;
            Some(BRACKETED_PASTE_END)
        } else {
            None
        }
    }

    fn pop_ready(&mut self, now: Instant) -> Option<Vec<u8>> {
        if self.chunks.is_empty() {
            self.next_due = None;
            return None;
        }
        if self.next_due.is_some_and(|due| now < due) {
            return None;
        }
        let (chunk, delay_after_ms) = self.chunks.pop_front()?;
        if chunk.starts_with(BRACKETED_PASTE_START) {
            self.wire_in_bracketed_paste = true;
        }
        if chunk.ends_with(BRACKETED_PASTE_END) {
            self.wire_in_bracketed_paste = false;
        }
        self.next_due = if self.chunks.is_empty() {
            None
        } else if delay_after_ms > 0 {
            Some(now + Duration::from_millis(delay_after_ms))
        } else {
            Some(now)
        };
        Some(chunk)
    }
}

/// Delay between automatic reconnect attempts when a cable is unplugged.
const RECONNECT_RETRY_DELAY: Duration = Duration::from_millis(1000);

/// Polling interval for modem input status pins (CTS / DSR / DCD / RI); UI is notified only on change.
const MODEM_POLL_INTERVAL: Duration = Duration::from_millis(150);

/// Immediate flush watermark when high-speed 921600/1.5M baud bursts arrive.
const HIGH_WATERMARK_BYTES: usize = 64 * 1024;

/// Output modem control lines driven by the host (`DTR` / `RTS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModemControlLines {
    pub dtr: bool,
    pub rts: bool,
}

impl Default for ModemControlLines {
    fn default() -> Self {
        Self {
            dtr: true,
            rts: false,
        }
    }
}

/// Input modem status lines read from the remote serial device (`CTS` / `DSR` / `DCD` / `RI`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ModemInputSignals {
    pub cts: bool,
    pub dsr: bool,
    pub dcd: bool,
    pub ri: bool,
}

impl ModemInputSignals {
    fn read_from(port: &mut dyn serialport::SerialPort) -> Self {
        Self {
            cts: port.read_clear_to_send().unwrap_or(false),
            dsr: port.read_data_set_ready().unwrap_or(false),
            dcd: port.read_carrier_detect().unwrap_or(false),
            ri: port.read_ring_indicator().unwrap_or(false),
        }
    }
}

/// UART framing & flow-control parameters (DataBits / Parity / StopBits / FlowControl).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SerialFraming {
    pub data_bits: DataBits,
    pub parity: Parity,
    pub stop_bits: StopBits,
    pub flow_control: FlowControl,
}

impl Default for SerialFraming {
    fn default() -> Self {
        Self {
            data_bits: DataBits::Eight,
            parity: Parity::None,
            stop_bits: StopBits::One,
            flow_control: FlowControl::None,
        }
    }
}

impl SerialFraming {
    /// Compact hardware notation such as `"8N1"`, `"8E1"`, `"7O2"`, or `"8N1·HW"`.
    pub fn short_label(self) -> SharedString {
        let d = match self.data_bits {
            DataBits::Five => '5',
            DataBits::Six => '6',
            DataBits::Seven => '7',
            DataBits::Eight => '8',
        };
        let p = match self.parity {
            Parity::None => 'N',
            Parity::Odd => 'O',
            Parity::Even => 'E',
        };
        let s = match self.stop_bits {
            StopBits::One => '1',
            StopBits::Two => '2',
        };
        let flow = match self.flow_control {
            FlowControl::None => "",
            FlowControl::Hardware => "·HW",
            FlowControl::Software => "·SW",
        };
        SharedString::from(format!("{d}{p}{s}{flow}"))
    }

    pub fn parse_data_bits(label: &str) -> DataBits {
        match label {
            "5" => DataBits::Five,
            "6" => DataBits::Six,
            "7" => DataBits::Seven,
            _ => DataBits::Eight,
        }
    }

    pub fn parse_parity(label: &str) -> Parity {
        match label {
            "Even" | "E" => Parity::Even,
            "Odd" | "O" => Parity::Odd,
            _ => Parity::None,
        }
    }

    pub fn parse_stop_bits(label: &str) -> StopBits {
        match label {
            "2" => StopBits::Two,
            _ => StopBits::One,
        }
    }

    pub fn parse_flow_control(label: &str) -> FlowControl {
        match label {
            "RTS/CTS" | "Hardware" => FlowControl::Hardware,
            "XON/XOFF" | "Software" => FlowControl::Software,
            _ => FlowControl::None,
        }
    }
}

/// Line ending appended to ASCII transmit payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineEnding {
    #[default]
    CrLf,
    Lf,
    Cr,
    None,
}

impl LineEnding {
    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::CrLf => b"\r\n",
            Self::Lf => b"\n",
            Self::Cr => b"\r",
            Self::None => b"",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::CrLf => "CRLF",
            Self::Lf => "LF",
            Self::Cr => "CR",
            Self::None => "None",
        }
    }

    pub fn cycle(self) -> Self {
        match self {
            Self::CrLf => Self::Lf,
            Self::Lf => Self::Cr,
            Self::Cr => Self::None,
            Self::None => Self::CrLf,
        }
    }
}

/// Parse a user-entered HEX string (e.g. `"AA 55 01 0F"`, `"0xAA, 0x55"`, or `"AA5501"`)
/// into raw bytes for CPLD / binary UART register transmission.
pub fn parse_hex_bytes(input: &str) -> Result<Vec<u8>> {
    let mut cleaned = String::with_capacity(input.len());
    for token in input.split(|c: char| c.is_ascii_whitespace() || c == ',' || c == ';' || c == '-')
    {
        if token.is_empty() {
            continue;
        }
        let hex = token
            .strip_prefix("0x")
            .or_else(|| token.strip_prefix("0X"))
            .unwrap_or(token);
        if hex.is_empty() {
            bail!("empty hex token");
        }
        if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            bail!("invalid hex byte '{token}'");
        }
        // Single hex digit token like "A" -> pad to "0A" when space-separated.
        if hex.len() == 1 {
            cleaned.push('0');
        }
        cleaned.push_str(hex);
    }

    if cleaned.is_empty() {
        bail!("hex payload is empty");
    }
    if !cleaned.len().is_multiple_of(2) {
        bail!("hex string must have an even number of digits");
    }

    let mut out = Vec::with_capacity(cleaned.len() / 2);
    let raw = cleaned.as_bytes();
    for pair in raw.as_chunks::<2>().0 {
        let s = std::str::from_utf8(pair).expect("ascii hex");
        let byte = u8::from_str_radix(s, 16)?;
        out.push(byte);
    }
    Ok(out)
}

/// Format raw bytes as uppercase space-separated hex (e.g. `"AA 55 01 0F"`).
pub fn format_hex_bytes(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().saturating_mul(3));
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

/// Optional automatic checksum / CRC trailer appended when transmitting HEX payloads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HexChecksum {
    /// Transmit raw parsed HEX bytes with no trailer.
    #[default]
    None,
    /// 8-bit arithmetic sum (`sum(bytes) & 0xFF`, 1 byte).
    Sum8,
    /// 8-bit two's-complement checksum (`0u8.wrapping_sub(sum)`, 1 byte; frame sum mod 256 == 0).
    Sum8Neg,
    /// 8-bit XOR / BCC checksum (1 byte).
    Xor8,
    /// CRC-8/SMBUS (poly `0x07`, init `0x00`, non-reflected, 1 byte).
    Crc8,
    /// CRC-8/MAXIM-DOW (poly `0x31`, init `0x00`, reflected, 1 byte; 1-Wire / sensors).
    Crc8Maxim,
    /// CRC-16/MODBUS (poly `0x8005`, init `0xFFFF`, reflected, Little-Endian Lo-Hi, 2 bytes).
    Crc16Modbus,
    /// CRC-16/MODBUS in Big-Endian (Hi-Lo, 2 bytes).
    Crc16ModbusBe,
    /// CRC-16/XMODEM (poly `0x1021`, init `0x0000`, non-reflected, Big-Endian Hi-Lo, 2 bytes).
    Crc16Xmodem,
    /// CRC-16/CCITT-FALSE (poly `0x1021`, init `0xFFFF`, non-reflected, Big-Endian Hi-Lo, 2 bytes).
    Crc16CcittFalse,
    /// CRC-32/ISO-HDLC (IEEE 802.3, Little-Endian, 4 bytes).
    Crc32Le,
    /// CRC-32/ISO-HDLC (IEEE 802.3, Big-Endian, 4 bytes).
    Crc32Be,
}

impl HexChecksum {
    pub const ALL: &'static [Self] = &[
        Self::None,
        Self::Crc16Modbus,
        Self::Crc16ModbusBe,
        Self::Crc16CcittFalse,
        Self::Crc16Xmodem,
        Self::Sum8,
        Self::Sum8Neg,
        Self::Xor8,
        Self::Crc8,
        Self::Crc8Maxim,
        Self::Crc32Le,
        Self::Crc32Be,
    ];

    pub fn is_enabled(self) -> bool {
        self != Self::None
    }

    /// Compact label for toolbar buttons and Quick Command badges.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::None => "CRC",
            Self::Sum8 => "Sum8",
            Self::Sum8Neg => "-Sum8",
            Self::Xor8 => "XOR8",
            Self::Crc8 => "CRC8",
            Self::Crc8Maxim => "CRC8-M",
            Self::Crc16Modbus => "Modbus",
            Self::Crc16ModbusBe => "Modbus BE",
            Self::Crc16Xmodem => "XMODEM",
            Self::Crc16CcittFalse => "CCITT-FF",
            Self::Crc32Le => "CRC32 LE",
            Self::Crc32Be => "CRC32 BE",
        }
    }

    /// Descriptive bilingual label for dropdown menus.
    pub fn menu_label(self, zh: bool) -> &'static str {
        if zh {
            match self {
                Self::None => "不追加校验 (None)",
                Self::Crc16Modbus => "CRC-16/MODBUS (LE · 低字节在前)",
                Self::Crc16ModbusBe => "CRC-16/MODBUS (BE · 高字节在前)",
                Self::Crc16CcittFalse => "CRC-16/CCITT-FALSE (0xFFFF · BE)",
                Self::Crc16Xmodem => "CRC-16/XMODEM (0x0000 · BE)",
                Self::Sum8 => "Sum8 (8-bit 累加和)",
                Self::Sum8Neg => "-Sum8 (8-bit 补码校验)",
                Self::Xor8 => "XOR8 / BCC (8-bit 异或)",
                Self::Crc8 => "CRC-8 (SMBus · 0x07)",
                Self::Crc8Maxim => "CRC-8/MAXIM (1-Wire · 0x31)",
                Self::Crc32Le => "CRC-32 IEEE (LE · 低字节在前)",
                Self::Crc32Be => "CRC-32 IEEE (BE · 高字节在前)",
            }
        } else {
            match self {
                Self::None => "None (Raw HEX)",
                Self::Crc16Modbus => "CRC-16/MODBUS (LE · Lo-Hi)",
                Self::Crc16ModbusBe => "CRC-16/MODBUS (BE · Hi-Lo)",
                Self::Crc16CcittFalse => "CRC-16/CCITT-FALSE (0xFFFF · BE)",
                Self::Crc16Xmodem => "CRC-16/XMODEM (0x0000 · BE)",
                Self::Sum8 => "Sum8 (8-bit Checksum)",
                Self::Sum8Neg => "-Sum8 (8-bit Two's Complement)",
                Self::Xor8 => "XOR8 / BCC (8-bit XOR)",
                Self::Crc8 => "CRC-8 (SMBus · 0x07)",
                Self::Crc8Maxim => "CRC-8/MAXIM (1-Wire · 0x31)",
                Self::Crc32Le => "CRC-32 IEEE (LE)",
                Self::Crc32Be => "CRC-32 IEEE (BE)",
            }
        }
    }

    /// Compute the checksum trailer bytes without heap allocation, returning `(bytes, len)`.
    pub fn compute(self, data: &[u8]) -> ([u8; 4], usize) {
        let mut out = [0u8; 4];
        match self {
            Self::None => (out, 0),
            Self::Sum8 => {
                let sum = data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
                out[0] = sum;
                (out, 1)
            }
            Self::Sum8Neg => {
                let sum = data.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
                out[0] = 0u8.wrapping_sub(sum);
                (out, 1)
            }
            Self::Xor8 => {
                let xor = data.iter().fold(0u8, |acc, &b| acc ^ b);
                out[0] = xor;
                (out, 1)
            }
            Self::Crc8 => {
                out[0] = crc8_smbus(data);
                (out, 1)
            }
            Self::Crc8Maxim => {
                out[0] = crc8_maxim(data);
                (out, 1)
            }
            Self::Crc16Modbus => {
                let [lo, hi] = crc16_modbus(data).to_le_bytes();
                out[0] = lo;
                out[1] = hi;
                (out, 2)
            }
            Self::Crc16ModbusBe => {
                let [hi, lo] = crc16_modbus(data).to_be_bytes();
                out[0] = hi;
                out[1] = lo;
                (out, 2)
            }
            Self::Crc16Xmodem => {
                let [hi, lo] = crc16_ccitt_with_init(data, 0x0000).to_be_bytes();
                out[0] = hi;
                out[1] = lo;
                (out, 2)
            }
            Self::Crc16CcittFalse => {
                let [hi, lo] = crc16_ccitt_with_init(data, 0xFFFF).to_be_bytes();
                out[0] = hi;
                out[1] = lo;
                (out, 2)
            }
            Self::Crc32Le => {
                out = crc32_ieee(data).to_le_bytes();
                (out, 4)
            }
            Self::Crc32Be => {
                out = crc32_ieee(data).to_be_bytes();
                (out, 4)
            }
        }
    }

    /// Format the computed checksum bytes for live UI preview (e.g. `"C5 CD"`), or `None` when disabled.
    pub fn preview_hex(self, data: &[u8]) -> Option<String> {
        let (bytes, len) = self.compute(data);
        (len > 0).then(|| format_hex_bytes(&bytes[..len]))
    }
}

fn crc8_smbus(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x80) != 0 {
                crc = (crc << 1) ^ 0x07;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn crc8_maxim(data: &[u8]) -> u8 {
    let mut crc = 0u8;
    for &byte in data {
        crc ^= byte;
        for _ in 0..8 {
            if (crc & 0x01) != 0 {
                crc = (crc >> 1) ^ 0x8C;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn crc16_modbus(data: &[u8]) -> u16 {
    let mut crc = 0xFFFFu16;
    for &byte in data {
        crc ^= u16::from(byte);
        for _ in 0..8 {
            if (crc & 0x0001) != 0 {
                crc = (crc >> 1) ^ 0xA001;
            } else {
                crc >>= 1;
            }
        }
    }
    crc
}

fn crc16_ccitt_with_init(data: &[u8], mut crc: u16) -> u16 {
    for &byte in data {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            if (crc & 0x8000) != 0 {
                crc = (crc << 1) ^ 0x1021;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Metadata for a selectable serial port, pairing the OS port identifier with its
/// human-friendly device name (e.g. `COM4` + `USB-Enhanced-SERIAL-A CH344`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortDescriptor {
    /// OS device identifier passed to `serialport::new` (e.g. `"COM4"`, `"/dev/ttyUSB0"`).
    pub port_name: SharedString,
    /// Cleaned friendly description (e.g. `"USB-Enhanced-SERIAL-A CH344"`), empty if unavailable.
    pub friendly_name: SharedString,
    /// Full title shown in the selector (Device Manager style, e.g. `"USB-Enhanced-SERIAL-A CH344 (COM4)"`).
    pub display_title: SharedString,
    /// Compact label for the Dock tab (e.g. `"SERIAL-A CH344 (COM4)"`).
    pub tab_label: SharedString,
}

impl PortDescriptor {
    pub fn from_physical(port_name: String, raw_friendly: Option<String>) -> Self {
        let cleaned = raw_friendly
            .as_deref()
            .map(|s| strip_trailing_port_paren(s, &port_name))
            .unwrap_or_default();

        let display_title = if cleaned.is_empty() {
            SharedString::from(port_name.clone())
        } else {
            SharedString::from(format!("{cleaned} ({port_name})"))
        };

        let tab_label = build_compact_tab_label(&port_name, &cleaned);

        Self {
            port_name: SharedString::from(port_name),
            friendly_name: SharedString::from(cleaned),
            display_title,
            tab_label,
        }
    }
}

/// Enumerate all physical serial ports with friendly OS device names, sorted in Device Manager
/// order (friendly name with natural numeric ordering, breaking ties naturally by port name)
/// so multi-channel adapters such as CH344 keep channels A/B/C/D consecutive.
pub fn enumerate_serial_ports() -> Vec<PortDescriptor> {
    let mut ports: Vec<PortDescriptor> = Vec::new();

    #[cfg(windows)]
    let win_friendly_map = query_windows_com_friendly_names();
    #[cfg(not(windows))]
    let win_friendly_map: HashMap<String, String> = HashMap::new();

    if let Ok(available) = serialport::available_ports() {
        for info in available {
            #[cfg(target_os = "macos")]
            if !should_include_macos_port(&info.port_name, &info.port_type) {
                continue;
            }

            let from_serialport = friendly_name_from_port_type(info.port_type);

            let friendly = win_friendly_map
                .get(&info.port_name.to_ascii_uppercase())
                .cloned()
                .or(from_serialport);

            ports.push(PortDescriptor::from_physical(info.port_name, friendly));
        }
    }

    ports.sort_by(compare_port_descriptors);
    ports
}

/// Filter out non-physical macOS serial nodes (duplicate `/dev/tty.*` dial-in nodes,
/// Bluetooth virtual serial ports such as speakers/headsets/`Bluetooth-Incoming-Port`,
/// and built-in Apple Silicon `debug-console`).
///
/// Note: on modern macOS (DriverKit `IOUserBluetoothSerialDriver` and `AppleSimpleUARTSync`),
/// `serialport` falls back to `SerialPortType::PciPort` for any device that isn't an
/// `IOUSBHostInterface` or legacy `IOBluetoothSerialClient`, so we only allow `UsbPort`
/// or known USB-to-serial driver `/dev/cu.*` naming conventions.
#[cfg(any(target_os = "macos", test))]
fn should_include_macos_port(port_name: &str, port_type: &SerialPortType) -> bool {
    let Some(device) = port_name.strip_prefix("/dev/cu.") else {
        return false;
    };

    match port_type {
        SerialPortType::UsbPort(_) => true,
        SerialPortType::BluetoothPort => false,
        SerialPortType::PciPort | SerialPortType::Unknown => {
            let lower = device.to_ascii_lowercase();
            const USB_SERIAL_PREFIXES: &[&str] = &[
                "usbserial",
                "usbmodem",
                "wchusbserial",
                "slab_usbtouart",
                "pl2303",
                "ch34",
                "ftdi",
                "usb-serial",
            ];
            USB_SERIAL_PREFIXES
                .iter()
                .any(|prefix| lower.starts_with(prefix))
        }
    }
}

fn friendly_name_from_port_type(port_type: SerialPortType) -> Option<String> {
    match port_type {
        SerialPortType::UsbPort(usb) => usb
            .product
            .filter(|s| !s.trim().is_empty())
            .or_else(|| usb.manufacturer.filter(|s| !s.trim().is_empty()))
            .or_else(|| Some(format!("USB {:04X}:{:04X}", usb.vid, usb.pid))),
        #[cfg(target_os = "macos")]
        SerialPortType::PciPort => None,
        #[cfg(not(target_os = "macos"))]
        SerialPortType::PciPort => Some(String::from("PCI Serial Port")),
        SerialPortType::BluetoothPort => Some(String::from("Bluetooth Serial")),
        SerialPortType::Unknown => None,
    }
}

fn strip_trailing_port_paren(friendly: &str, port_name: &str) -> String {
    let trimmed = friendly.trim();
    if trimmed.is_empty() {
        return String::new();
    }

    // Windows SPDRP_FRIENDLYNAME typically ends with " (COM4)" — strip the duplicate suffix.
    let ascii_suffix = format!("({port_name})");
    if let Some(prefix) = strip_suffix_ignore_ascii_case(trimmed, &ascii_suffix) {
        return prefix.trim_end().to_owned();
    }
    let fullwidth_suffix = format!("（{port_name}）");
    if let Some(prefix) = strip_suffix_ignore_ascii_case(trimmed, &fullwidth_suffix) {
        return prefix.trim_end().to_owned();
    }

    trimmed.to_owned()
}

fn strip_suffix_ignore_ascii_case<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    if s.len() < suffix.len() {
        return None;
    }
    let split = s.len() - suffix.len();
    if !s.is_char_boundary(split) {
        return None;
    }
    let tail = &s[split..];
    if tail.eq_ignore_ascii_case(suffix) {
        Some(&s[..split])
    } else {
        None
    }
}

fn build_compact_tab_label(port_name: &str, friendly: &str) -> SharedString {
    let short_port = port_name.rsplit(['/', '\\']).next().unwrap_or(port_name);
    if friendly.is_empty() {
        return SharedString::from(short_port.to_owned());
    }

    // Trim verbose common USB bridge prefixes so channel identifiers (e.g. CH344 A/B/C/D)
    // remain immediately visible inside narrow split-pane Dock tabs.
    let concise = friendly
        .strip_prefix("USB-Enhanced-")
        .or_else(|| friendly.strip_prefix("USB-"))
        .or_else(|| friendly.strip_prefix("USB "))
        .unwrap_or(friendly)
        .trim();

    let concise_short: String = concise.chars().take(18).collect();
    SharedString::from(format!("{concise_short} ({short_port})"))
}

fn compare_port_descriptors(a: &PortDescriptor, b: &PortDescriptor) -> std::cmp::Ordering {
    let a_key = if a.friendly_name.is_empty() {
        a.port_name.as_ref()
    } else {
        a.friendly_name.as_ref()
    };
    let b_key = if b.friendly_name.is_empty() {
        b.port_name.as_ref()
    } else {
        b.friendly_name.as_ref()
    };

    natural_ascii_case_insensitive_cmp(a_key, b_key)
        .then_with(|| natural_port_cmp(&a.port_name, &b.port_name))
}

fn natural_ascii_case_insensitive_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let (mut i, mut j) = (0usize, 0usize);

    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let i0 = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let j0 = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let a_trimmed = &a[i0..i].trim_start_matches('0');
            let b_trimmed = &b[j0..j].trim_start_matches('0');
            let ord = a_trimmed
                .len()
                .cmp(&b_trimmed.len())
                .then_with(|| a_trimmed.cmp(b_trimmed))
                .then_with(|| (i - i0).cmp(&(j - j0)));
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ab[i].to_ascii_lowercase().cmp(&bb[j].to_ascii_lowercase());
            if ord != std::cmp::Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }

    ab.len().cmp(&bb.len())
}

fn natural_port_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    fn split_prefix_num(s: &str) -> (&str, Option<u32>) {
        let digit_start = s
            .char_indices()
            .rev()
            .take_while(|(_, c)| c.is_ascii_digit())
            .last()
            .map(|(idx, _)| idx);
        match digit_start {
            Some(idx) => (&s[..idx], s[idx..].parse::<u32>().ok()),
            None => (s, None),
        }
    }

    let (pa, na) = split_prefix_num(a);
    let (pb, nb) = split_prefix_num(b);
    match pa.cmp(pb) {
        std::cmp::Ordering::Equal => match (na, nb) {
            (Some(x), Some(y)) => x.cmp(&y),
            _ => a.cmp(b),
        },
        other => other,
    }
}

/// Query Windows SetupAPI `SPDRP_FRIENDLYNAME` for every present `Ports` / `Modem` device,
/// ensuring friendly names (such as WCH CH344 A/B/C/D) are always resolved even for drivers
/// that `serialport` classifies as `SerialPortType::Unknown`.
#[cfg(windows)]
fn query_windows_com_friendly_names() -> HashMap<String, String> {
    use std::ptr;
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        DIGCF_PRESENT, DIREG_DEV, SP_DEVINFO_DATA, SPDRP_FRIENDLYNAME, SetupDiClassGuidsFromNameW,
        SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
        SetupDiGetDeviceRegistryPropertyW, SetupDiOpenDevRegKey,
    };
    use windows_sys::Win32::Foundation::{FALSE, INVALID_HANDLE_VALUE, MAX_PATH};
    use windows_sys::Win32::System::Registry::{HKEY, KEY_READ, REG_SZ, RegCloseKey, RegQueryValueExW};
    use windows_sys::core::GUID;

    fn to_utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    fn from_utf16_trimmed(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_owned()
    }

    let mut result = HashMap::new();
    let port_name_key = to_utf16("PortName");

    for class_name in ["Ports", "Modem"] {
        let class_w = to_utf16(class_name);
        let mut required: u32 = 0;
        unsafe {
            SetupDiClassGuidsFromNameW(class_w.as_ptr(), ptr::null_mut(), 0, &mut required);
        }
        if required == 0 {
            continue;
        }
        let mut guids = vec![GUID::from_u128(0); required as usize];
        let ok = unsafe {
            SetupDiClassGuidsFromNameW(
                class_w.as_ptr(),
                guids.as_mut_ptr(),
                guids.len() as u32,
                &mut required,
            )
        };
        if ok == FALSE {
            continue;
        }

        for guid in guids.into_iter().take(required as usize) {
            let hdi = unsafe { SetupDiGetClassDevsW(&guid, ptr::null(), 0, DIGCF_PRESENT) };
            if hdi == INVALID_HANDLE_VALUE {
                continue;
            }

            let mut idx: u32 = 0;
            loop {
                let mut devinfo: SP_DEVINFO_DATA = unsafe { std::mem::zeroed() };
                devinfo.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
                let has_dev = unsafe { SetupDiEnumDeviceInfo(hdi, idx, &mut devinfo) };
                if has_dev == FALSE {
                    break;
                }
                idx += 1;

                // Read PortName (e.g. "COM4") from device registry key.
                let hkey: HKEY = unsafe {
                    SetupDiOpenDevRegKey(
                        hdi,
                        &devinfo,
                        1, /* DICS_FLAG_GLOBAL */
                        0,
                        DIREG_DEV,
                        KEY_READ,
                    )
                };
                if hkey == 0 || hkey == INVALID_HANDLE_VALUE {
                    continue;
                }
                let mut port_buf = [0u16; MAX_PATH as usize];
                let mut byte_len = (port_buf.len() * 2) as u32;
                let mut value_type: u32 = 0;
                let reg_status = unsafe {
                    RegQueryValueExW(
                        hkey,
                        port_name_key.as_ptr(),
                        ptr::null_mut(),
                        &mut value_type,
                        port_buf.as_mut_ptr() as *mut u8,
                        &mut byte_len,
                    )
                };
                unsafe {
                    RegCloseKey(hkey);
                }
                if reg_status != 0 || value_type != REG_SZ {
                    continue;
                }
                let port_name = from_utf16_trimmed(&port_buf);
                if port_name.is_empty() {
                    continue;
                }

                // Read SPDRP_FRIENDLYNAME (e.g. "USB-Enhanced-SERIAL-A CH344 (COM4)").
                let mut friendly_buf = [0u16; MAX_PATH as usize];
                let mut prop_type: u32 = 0;
                let got_friendly = unsafe {
                    SetupDiGetDeviceRegistryPropertyW(
                        hdi,
                        &devinfo,
                        SPDRP_FRIENDLYNAME,
                        &mut prop_type,
                        friendly_buf.as_mut_ptr() as *mut u8,
                        (friendly_buf.len() * 2) as u32,
                        ptr::null_mut(),
                    )
                };
                if got_friendly != FALSE && prop_type == REG_SZ {
                    let friendly = from_utf16_trimmed(&friendly_buf);
                    if !friendly.is_empty() {
                        result.insert(port_name.to_ascii_uppercase(), friendly);
                    }
                }
            }

            unsafe {
                SetupDiDestroyDeviceInfoList(hdi);
            }
        }
    }

    result
}

/// Configuration used to spawn a background serial worker thread.
#[derive(Debug, Clone)]
pub struct SerialConfig {
    pub port_name: String,
    pub baud_rate: u32,
    pub framing: SerialFraming,
    pub modem_lines: ModemControlLines,
    pub triggers: Vec<AutoTrigger>,
    pub auto_reconnect: bool,
    pub timestamp_prefix: bool,
    pub log_rotate_bytes: u64,
}

impl SerialConfig {
    pub fn channel_tag(&self) -> String {
        port_channel_tag(&self.port_name)
    }
}

/// Short channel badge derived from an OS port name (e.g. `COM4`, `ttyUSB0`).
pub fn port_channel_tag(port_name: &str) -> String {
    port_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(port_name)
        .chars()
        .take(8)
        .collect()
}

/// Outbound command queued from the UI to the dedicated serial I/O OS thread.
#[derive(Debug, Clone)]
pub enum SerialCommand {
    Write {
        payload: Vec<u8>,
        echo_line: Option<String>,
    },
    PacedWrite {
        chunks: Vec<(Vec<u8>, u64)>,
    },
    SendBreak {
        duration_ms: u64,
    },
    SetDtr(bool),
    SetRts(bool),
    UpdateTriggers {
        rules: Vec<AutoTrigger>,
        rearm_all: bool,
        rearm_ids: Vec<String>,
    },
    InsertMarker {
        line: String,
    },
    StartTransfer(TransferRequest),
}

/// Classification of why a serial session disconnected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisconnectKind {
    /// Clean user-initiated disconnect.
    Normal,
    /// Port is already held by another process or access was denied.
    PortBusy(String),
    /// Any other open or runtime I/O error.
    Error,
}

/// Events emitted by the background serial OS thread to the GPUI main thread.
#[derive(Debug, Clone)]
pub enum SerialEvent {
    Connected {
        label: String,
        baud_rate: u32,
        framing: SerialFraming,
        log_path: PathBuf,
    },
    BatchCommitted {
        delta_lines: usize,
        delta_rx_bytes: u64,
    },
    LogRotated {
        path: PathBuf,
        part_number: usize,
    },
    TxCommitted {
        bytes_sent: u64,
    },
    ModemSignals(ModemInputSignals),
    ControlLineFailed {
        line: &'static str,
        error: String,
    },
    TransferProgress(TransferProgress),
    ZmodemOffer(ZmodemOffer),
    TriggerFired(TriggerHitEvent),
    Reconnecting {
        label: String,
        reason: String,
    },
    Disconnected {
        kind: DisconnectKind,
        reason: String,
    },
}

/// Handle to a running background serial I/O OS thread.
pub struct SerialWorkerHandle {
    stop: Arc<AtomicBool>,
    transfer_cancel: Arc<AtomicBool>,
    auto_reconnect: Arc<AtomicBool>,
    timestamp_prefix: Arc<AtomicBool>,
    log_rotate_bytes: Arc<AtomicU64>,
    cmd_sender: Sender<SerialCommand>,
    join_handle: Option<JoinHandle<()>>,
}

impl SerialWorkerHandle {
    /// Spawn a dedicated OS thread for blocking serial I/O (test helper without predecessor join).
    #[cfg(test)]
    pub fn spawn(
        config: SerialConfig,
        writer: DiskLogWriter,
        terminal: SharedTerminal,
    ) -> Result<(Self, async_channel::Receiver<SerialEvent>)> {
        Self::spawn_after(config, writer, terminal, None)
    }

    /// Spawn a serial I/O worker thread, optionally joining `prev_worker` off the UI thread before
    /// opening the port so rapid disconnect+reconnect never races on exclusive OS COM handles.
    pub fn spawn_after(
        config: SerialConfig,
        writer: DiskLogWriter,
        terminal: SharedTerminal,
        prev_worker: Option<JoinHandle<()>>,
    ) -> Result<(Self, async_channel::Receiver<SerialEvent>)> {
        let (event_tx, event_rx) = async_channel::bounded(128);
        let (cmd_sender, cmd_receiver) = mpsc::channel::<SerialCommand>();

        let stop = Arc::new(AtomicBool::new(false));
        let transfer_cancel = Arc::new(AtomicBool::new(false));
        let auto_reconnect = Arc::new(AtomicBool::new(config.auto_reconnect));
        let timestamp_prefix = Arc::new(AtomicBool::new(config.timestamp_prefix));
        let log_rotate_bytes = Arc::new(AtomicU64::new(config.log_rotate_bytes));

        let stop_flag = Arc::clone(&stop);
        let transfer_cancel_flag = Arc::clone(&transfer_cancel);
        let reconnect_flag = Arc::clone(&auto_reconnect);
        let ts_flag = Arc::clone(&timestamp_prefix);
        let rotate_flag = Arc::clone(&log_rotate_bytes);

        let thread_name = format!("baud-io-{}", config.channel_tag());
        let join_handle = thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                if let Some(prev) = prev_worker {
                    let _ = prev.join();
                }
                if stop_flag.load(Ordering::Relaxed) {
                    let _ = event_tx.send_blocking(SerialEvent::Disconnected {
                        kind: DisconnectKind::Normal,
                        reason: format!("Disconnected from {}", config.port_name),
                    });
                    return;
                }
                run_physical_loop(
                    config.port_name,
                    config.baud_rate,
                    config.framing,
                    config.modem_lines,
                    config.triggers,
                    writer,
                    terminal,
                    event_tx,
                    cmd_receiver,
                    stop_flag,
                    transfer_cancel_flag,
                    reconnect_flag,
                    ts_flag,
                    rotate_flag,
                );
            })
            .context("failed to spawn serial I/O worker thread")?;

        Ok((
            Self {
                stop,
                transfer_cancel,
                auto_reconnect,
                timestamp_prefix,
                log_rotate_bytes,
                cmd_sender,
                join_handle: Some(join_handle),
            },
            event_rx,
        ))
    }

    /// Update auto-reconnect behavior on the live worker thread.
    pub fn set_auto_reconnect(&self, enabled: bool) {
        self.auto_reconnect.store(enabled, Ordering::Relaxed);
    }

    /// Update line-start timestamp prefixing on the live worker thread.
    pub fn set_timestamp_prefix(&self, enabled: bool) {
        self.timestamp_prefix.store(enabled, Ordering::Relaxed);
    }

    /// Update automatic `.log` rotation size threshold in bytes (`0` = Off) on the live worker.
    pub fn set_log_rotate_bytes(&self, max_bytes: u64) {
        self.log_rotate_bytes.store(max_bytes, Ordering::Relaxed);
    }

    /// Queue raw bytes to transmit over the serial port (with optional TX echo logged to disk).
    pub fn send_bytes(&self, payload: Vec<u8>, echo_line: Option<String>) -> Result<()> {
        self.cmd_sender
            .send(SerialCommand::Write { payload, echo_line })
            .map_err(|_| anyhow::anyhow!("serial worker TX channel closed"))
    }

    /// Queue FIFO-safe paced `(bytes, delay_after_ms)` chunks (used for large terminal pastes
    /// so RX continues streaming between chunks and `Ctrl+C` can abort remaining paste bytes).
    pub fn send_paced_chunks(&self, chunks: Vec<(Vec<u8>, u64)>) -> Result<()> {
        self.cmd_sender
            .send(SerialCommand::PacedWrite { chunks })
            .map_err(|_| anyhow::anyhow!("serial worker TX channel closed"))
    }

    /// Queue a hardware UART Break pulse (e.g. 250ms) on the serial TX line.
    pub fn send_break(&self, duration_ms: u64) -> Result<()> {
        self.cmd_sender
            .send(SerialCommand::SendBreak { duration_ms })
            .map_err(|_| anyhow::anyhow!("serial worker TX channel closed"))
    }

    /// Drive the hardware DTR (Data Terminal Ready) output line on the active port.
    pub fn set_dtr(&self, level: bool) -> Result<()> {
        self.cmd_sender
            .send(SerialCommand::SetDtr(level))
            .map_err(|_| anyhow::anyhow!("serial worker TX channel closed"))
    }

    /// Drive the hardware RTS (Request To Send) output line on the active port.
    pub fn set_rts(&self, level: bool) -> Result<()> {
        self.cmd_sender
            .send(SerialCommand::SetRts(level))
            .map_err(|_| anyhow::anyhow!("serial worker TX channel closed"))
    }

    /// Hot-reload active auto-trigger rules while atomically re-arming all or selected one-shots.
    pub fn update_triggers_with_rearm(
        &self,
        rules: Vec<AutoTrigger>,
        rearm_all: bool,
        rearm_ids: Vec<String>,
    ) {
        let _ = self.cmd_sender.send(SerialCommand::UpdateTriggers {
            rules,
            rearm_all,
            rearm_ids,
        });
    }

    /// Insert a timeline marker banner line into the active `.log` stream immediately
    /// (works both while connected and while waiting in auto-reconnect).
    pub fn insert_marker(&self, line: String) -> Result<()> {
        self.cmd_sender
            .send(SerialCommand::InsertMarker { line })
            .map_err(|_| anyhow::anyhow!("serial worker channel closed"))
    }

    /// Queue an XMODEM / YMODEM file transfer on the active serial port.
    pub fn start_transfer(&self, request: TransferRequest) -> Result<()> {
        self.transfer_cancel.store(false, Ordering::Relaxed);
        self.cmd_sender
            .send(SerialCommand::StartTransfer(request))
            .map_err(|_| anyhow::anyhow!("serial worker TX channel closed"))
    }

    /// Cancel an active XMODEM / YMODEM file transfer cleanly.
    pub fn cancel_transfer(&self) {
        self.transfer_cancel.store(true, Ordering::Relaxed);
    }

    /// Signal the worker thread to stop cleanly without blocking the UI thread, returning its
    /// `JoinHandle` so a subsequent reconnect can hand off port closure cleanly off the UI thread.
    pub fn stop(&mut self) -> Option<JoinHandle<()>> {
        self.transfer_cancel.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
        self.join_handle.take()
    }
}

impl Drop for SerialWorkerHandle {
    fn drop(&mut self) {
        self.transfer_cancel.store(true, Ordering::Relaxed);
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn open_configured_serial_port(
    port_name: &str,
    baud_rate: u32,
    framing: SerialFraming,
    dtr_on_open: bool,
) -> serialport::Result<Box<dyn serialport::SerialPort>> {
    #[cfg(test)]
    if let Some(mock_result) = mock_serial::try_open(port_name, baud_rate, framing, dtr_on_open) {
        return mock_result;
    }

    let builder = serialport::new(port_name, baud_rate)
        .data_bits(framing.data_bits)
        .parity(framing.parity)
        .stop_bits(framing.stop_bits)
        .flow_control(framing.flow_control)
        .dtr_on_open(dtr_on_open)
        .timeout(SERIAL_READ_TIMEOUT);

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Devices::Communication::{
            COMMTIMEOUTS, PURGE_RXCLEAR, PurgeComm, SetCommTimeouts, SetupComm,
        };
        use windows_sys::Win32::Foundation::HANDLE;

        let com = builder.open_native()?;
        let handle = com.as_raw_handle() as HANDLE;
        // Expand Windows USB-UART driver RX/TX ring buffers to 64 KiB (matching PuTTY/TeraTerm),
        // decouple `WriteTotalTimeoutConstant` (2000ms) from `ReadTotalTimeoutConstant` (10ms) so
        // `serialport-rs`'s shared short timeout never causes premature WriteZero or IRP races,
        // and discard stale RX bytes buffered at any previous baud rate.
        unsafe {
            let _ = SetupComm(handle, 65_536, 65_536);
            let timeouts = COMMTIMEOUTS {
                ReadIntervalTimeout: u32::MAX,
                ReadTotalTimeoutMultiplier: u32::MAX,
                ReadTotalTimeoutConstant: SERIAL_READ_TIMEOUT.as_millis() as u32,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 2_000,
            };
            let _ = SetCommTimeouts(handle, &timeouts);
            let _ = PurgeComm(handle, PURGE_RXCLEAR);
        }
        Ok(Box::new(com))
    }

    #[cfg(not(windows))]
    {
        let port = builder.open()?;
        // Discard stale RX bytes left in the OS TTY input buffer from a previous baud rate.
        let _ = port.clear(serialport::ClearBuffer::Input);
        Ok(port)
    }
}

#[allow(clippy::too_many_arguments)]
fn run_physical_loop(
    port_name: String,
    baud_rate: u32,
    framing: SerialFraming,
    mut modem_lines: ModemControlLines,
    initial_triggers: Vec<AutoTrigger>,
    mut writer: DiskLogWriter,
    terminal: SharedTerminal,
    event_tx: async_channel::Sender<SerialEvent>,
    cmd_rx: Receiver<SerialCommand>,
    stop: Arc<AtomicBool>,
    transfer_cancel: Arc<AtomicBool>,
    auto_reconnect: Arc<AtomicBool>,
    timestamp_prefix: Arc<AtomicBool>,
    log_rotate_bytes: Arc<AtomicU64>,
) {
    let mut read_buf = [0u8; 16 * 1024];
    let mut ever_connected = false;
    let mut trigger_engine = TriggerEngine::new(&initial_triggers);
    let mut coalescer = EventCoalescer::default();

    while !stop.load(Ordering::Relaxed) {
        let open_result =
            open_configured_serial_port(&port_name, baud_rate, framing, modem_lines.dtr);

        let mut port = match open_result {
            Ok(mut port) => {
                ever_connected = true;
                let _ = port.write_data_terminal_ready(modem_lines.dtr);
                if framing.flow_control != FlowControl::Hardware {
                    let _ = port.write_request_to_send(modem_lines.rts);
                }
                let _ = event_tx.send_blocking(SerialEvent::Connected {
                    label: port_name.clone(),
                    baud_rate,
                    framing,
                    log_path: writer.path().to_path_buf(),
                });
                let initial_signals = ModemInputSignals::read_from(port.as_mut());
                let _ = event_tx.try_send(SerialEvent::ModemSignals(initial_signals));
                port
            }
            Err(err) => {
                let is_busy_or_denied = is_port_busy_open_error(&port_name, &err);
                let reason = if is_busy_or_denied {
                    format!("{port_name} is already in use by another application ({err})")
                } else {
                    format!("Failed to open {port_name}: {err}")
                };

                // If initial connect fails because another app/session already holds the port,
                // fail immediately instead of spinning silently in Reconnecting mode.
                let should_retry = auto_reconnect.load(Ordering::Relaxed)
                    && !stop.load(Ordering::Relaxed)
                    && (ever_connected || !is_busy_or_denied);

                if should_retry {
                    let _ = event_tx.send_blocking(SerialEvent::Reconnecting {
                        label: port_name.clone(),
                        reason,
                    });
                    if !sleep_reconnect_with_commands(
                        RECONNECT_RETRY_DELAY,
                        &stop,
                        &timestamp_prefix,
                        &log_rotate_bytes,
                        &cmd_rx,
                        &mut writer,
                        &event_tx,
                        &mut coalescer,
                        &mut trigger_engine,
                        &mut modem_lines,
                    ) {
                        break;
                    }
                    continue;
                } else {
                    let kind = if is_busy_or_denied {
                        DisconnectKind::PortBusy(port_name.clone())
                    } else {
                        DisconnectKind::Error
                    };
                    let _ = event_tx.send_blocking(SerialEvent::Disconnected { kind, reason });
                    return;
                }
            }
        };

        let mut last_flush = Instant::now();
        let mut last_modem_poll = Instant::now();
        let mut last_modem_signals = ModemInputSignals::read_from(port.as_mut());
        let mut unflushed_bytes = 0usize;
        let mut disconnect_reason: Option<String> = None;
        let mut zmodem_detector = ZmodemDetector::default();
        let mut last_zmodem_offer: Option<Instant> = None;
        let mut active_raw_sender: Option<RawFileSender> = None;
        let mut paced_paste = PacedPasteQueue::default();
        trigger_engine.reset_line_buffer();

        while !stop.load(Ordering::Relaxed) {
            writer.set_timestamp_prefix(timestamp_prefix.load(Ordering::Relaxed));
            writer.set_max_part_bytes(log_rotate_bytes.load(Ordering::Relaxed));

            // Drain any pending outbound TX / Break commands without stalling RX.
            while let Ok(cmd) = cmd_rx.try_recv() {
                match cmd {
                    SerialCommand::Write { payload, echo_line } => {
                        // Ctrl+C (0x03) immediately aborts any remaining queued clipboard paste
                        // (closing an open `\x1b[200~` bracketed paste first if needed).
                        if payload == [0x03] {
                            if let Some(close_seq) = paced_paste.abort_and_take_close_seq()
                                && let Err(err) = port.write_all(close_seq)
                            {
                                disconnect_reason =
                                    Some(format!("Write error on {port_name}: {err}"));
                                break;
                            }
                        } else if !paced_paste.is_empty() && echo_line.is_none() {
                            // Keep interactive terminal keystrokes (e.g. pressing Enter right
                            // after Ctrl+Shift+V) strictly in FIFO order behind the closing
                            // `\x1b[201~` marker instead of injecting mid-paste.
                            paced_paste.enqueue_fifo_keystroke(payload);
                            continue;
                        }
                        // Never call `port.flush()` (`FlushFileBuffers` on Win32): `WriteFile`
                        // already queues directly to the kernel UART TX buffer, whereas synchronous
                        // `IRP_MJ_FLUSH_BUFFERS` can deadlock Windows USB-Serial drivers (WCH/CP210x)
                        // under rapid full-duplex bursts.
                        if let Err(err) = port.write_all(&payload) {
                            disconnect_reason = Some(format!("Write error on {port_name}: {err}"));
                            break;
                        }
                        if let Some(echo) = echo_line {
                            let _ = writer.append_annotation_line(&echo);
                            flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                            last_flush = Instant::now();
                            unflushed_bytes = 0;
                        }
                        coalescer.emit_tx(&event_tx, payload.len() as u64);
                    }
                    SerialCommand::PacedWrite { chunks } => {
                        paced_paste.enqueue_paste(chunks, Instant::now());
                    }
                    SerialCommand::SendBreak { duration_ms } => {
                        if let Err(err) = port.set_break() {
                            disconnect_reason = Some(format!("Break error on {port_name}: {err}"));
                            break;
                        }
                        let break_deadline =
                            Instant::now() + Duration::from_millis(duration_ms.clamp(50, 1000));
                        while !stop.load(Ordering::Relaxed) && Instant::now() < break_deadline {
                            let rem = break_deadline.saturating_duration_since(Instant::now());
                            thread::sleep(rem.min(Duration::from_millis(10)));
                        }
                        let _ = port.clear_break();
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let echo = format!("[TX] >> <UART BREAK {duration_ms}ms>");
                        let _ = writer.append_annotation_line(&echo);
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        last_flush = Instant::now();
                        unflushed_bytes = 0;
                    }
                    SerialCommand::SetDtr(level) => {
                        modem_lines.dtr = level;
                        if let Err(err) = port.write_data_terminal_ready(level) {
                            let _ = event_tx.try_send(SerialEvent::ControlLineFailed {
                                line: "DTR",
                                error: err.to_string(),
                            });
                        } else {
                            let next = ModemInputSignals::read_from(port.as_mut());
                            if next != last_modem_signals {
                                last_modem_signals = next;
                                let _ = event_tx.try_send(SerialEvent::ModemSignals(next));
                            }
                            last_modem_poll = Instant::now();
                        }
                    }
                    SerialCommand::SetRts(level) => {
                        modem_lines.rts = level;
                        if framing.flow_control != FlowControl::Hardware {
                            if let Err(err) = port.write_request_to_send(level) {
                                let _ = event_tx.try_send(SerialEvent::ControlLineFailed {
                                    line: "RTS",
                                    error: err.to_string(),
                                });
                            } else {
                                let next = ModemInputSignals::read_from(port.as_mut());
                                if next != last_modem_signals {
                                    last_modem_signals = next;
                                    let _ = event_tx.try_send(SerialEvent::ModemSignals(next));
                                }
                                last_modem_poll = Instant::now();
                            }
                        }
                    }
                    SerialCommand::UpdateTriggers {
                        rules,
                        rearm_all,
                        rearm_ids,
                    } => {
                        trigger_engine.update_rules_with_rearm(&rules, rearm_all, &rearm_ids);
                    }
                    SerialCommand::InsertMarker { line } => {
                        let _ = writer.append_marker_line(&line);
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        last_flush = Instant::now();
                        unflushed_bytes = 0;
                    }
                    SerialCommand::StartTransfer(request) => {
                        if let Some(close_seq) = paced_paste.abort_and_take_close_seq() {
                            let _ = port.write_all(close_seq);
                        }
                        if writer.has_pending() {
                            flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        }

                        if let TransferProtocol::Raw(mode) = request.protocol {
                            let start_line = format!(
                                "[RAW] >> Send started: {} ({})",
                                request.path.display(),
                                mode.summary_label()
                            );
                            let _ = writer.append_annotation_line(&start_line);
                            flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);

                            match RawFileSender::open(&request) {
                                Ok(sender) => {
                                    let _ = event_tx.try_send(SerialEvent::TransferProgress(
                                        sender.initial_progress(),
                                    ));
                                    active_raw_sender = Some(sender);
                                }
                                Err(err) => {
                                    let file_name = request
                                        .path
                                        .file_name()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or("file")
                                        .to_owned();
                                    let err_str = err.to_string();
                                    let _ = event_tx.send_blocking(SerialEvent::TransferProgress(
                                        TransferProgress {
                                            protocol: request.protocol,
                                            direction: TransferDirection::Send,
                                            phase: TransferPhase::Failed,
                                            file_name,
                                            saved_path: None,
                                            bytes_transferred: 0,
                                            total_bytes: None,
                                            block_number: 0,
                                            retries: 0,
                                            bytes_per_sec: 0.0,
                                            elapsed_ms: 0,
                                            message: Some(err_str.clone()),
                                        },
                                    ));
                                    let fail_line = format!("[RAW] >> Send failed: {err_str}");
                                    let _ = writer.append_annotation_line(&fail_line);
                                    flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                                }
                            }
                            last_flush = Instant::now();
                            unflushed_bytes = 0;
                            continue;
                        }

                        let dir_label = match request.direction {
                            TransferDirection::Send => "Send",
                            TransferDirection::Receive => "Receive",
                        };
                        let start_line = format!(
                            "[XFER] >> {} {dir_label} started: {}",
                            request.protocol.short_label(),
                            request.path.display()
                        );
                        let _ = writer.append_annotation_line(&start_line);
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);

                        let final_prog = run_transfer(
                            port.as_mut(),
                            &request,
                            &transfer_cancel,
                            &stop,
                            |prog| {
                                if prog.phase.is_running() {
                                    let _ = event_tx.try_send(SerialEvent::TransferProgress(prog));
                                } else {
                                    let _ =
                                        event_tx.send_blocking(SerialEvent::TransferProgress(prog));
                                }
                            },
                        );

                        if final_prog.bytes_transferred > 0 {
                            match request.direction {
                                TransferDirection::Send => {
                                    coalescer.emit_tx(&event_tx, final_prog.bytes_transferred);
                                }
                                TransferDirection::Receive => {
                                    coalescer.emit_batch(
                                        &event_tx,
                                        0,
                                        final_prog.bytes_transferred,
                                        false,
                                    );
                                }
                            }
                        }

                        let end_line = match final_prog.phase {
                            TransferPhase::Completed => format!(
                                "[XFER] >> {} {dir_label} complete: {} ({} bytes in {:.1}s)",
                                final_prog.protocol.short_label(),
                                final_prog.file_name,
                                final_prog.bytes_transferred,
                                final_prog.elapsed_ms as f64 / 1000.0
                            ),
                            TransferPhase::Cancelled => format!(
                                "[XFER] >> {} {dir_label} cancelled ({})",
                                final_prog.protocol.short_label(),
                                final_prog.message.as_deref().unwrap_or("cancelled")
                            ),
                            _ => format!(
                                "[XFER] >> {} {dir_label} failed: {}",
                                final_prog.protocol.short_label(),
                                final_prog.message.as_deref().unwrap_or("error")
                            ),
                        };
                        let _ = writer.append_annotation_line(&end_line);
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        last_flush = Instant::now();
                        unflushed_bytes = 0;
                        zmodem_detector.reset();
                        trigger_engine.reset_line_buffer();
                        last_zmodem_offer = Some(Instant::now());
                    }
                }
            }
            if disconnect_reason.is_some() {
                break;
            }

            if let Some(mut sender) = active_raw_sender.take() {
                match sender.step(port.as_mut(), &transfer_cancel, &stop) {
                    RawStepOutcome::Waiting(_) => {
                        active_raw_sender = Some(sender);
                    }
                    RawStepOutcome::Sent {
                        wire_bytes_sent,
                        progress,
                    } => {
                        if wire_bytes_sent > 0 {
                            coalescer.emit_tx(&event_tx, wire_bytes_sent);
                        }
                        if let Some(prog) = progress {
                            let _ = event_tx.try_send(SerialEvent::TransferProgress(prog));
                        }
                        active_raw_sender = Some(sender);
                    }
                    RawStepOutcome::Finished {
                        wire_bytes_sent,
                        progress: final_prog,
                    } => {
                        if wire_bytes_sent > 0 {
                            coalescer.emit_tx(&event_tx, wire_bytes_sent);
                        }
                        let _ =
                            event_tx.send_blocking(SerialEvent::TransferProgress(final_prog.clone()));
                        let end_line = match final_prog.phase {
                            TransferPhase::Completed => format!(
                                "[RAW] >> Send complete: {} ({} bytes, #{} in {:.1}s)",
                                final_prog.file_name,
                                final_prog.bytes_transferred,
                                final_prog.block_number,
                                final_prog.elapsed_ms as f64 / 1000.0
                            ),
                            TransferPhase::Cancelled => format!(
                                "[RAW] >> Send cancelled: {} ({} bytes sent)",
                                final_prog.file_name, final_prog.bytes_transferred
                            ),
                            _ => format!(
                                "[RAW] >> Send failed: {}",
                                final_prog.message.as_deref().unwrap_or("error")
                            ),
                        };
                        let _ = writer.append_annotation_line(&end_line);
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        last_flush = Instant::now();
                        unflushed_bytes = 0;
                    }
                }
            }

            while let Some(chunk) = paced_paste.pop_ready(Instant::now()) {
                if !chunk.is_empty() {
                    if let Err(err) = port.write_all(&chunk) {
                        disconnect_reason = Some(format!("Paste write error on {port_name}: {err}"));
                        let _ = paced_paste.abort_and_take_close_seq();
                        break;
                    }
                    coalescer.emit_tx(&event_tx, chunk.len() as u64);
                }
            }
            if disconnect_reason.is_some() {
                break;
            }

            match port.read(&mut read_buf) {
                Ok(0) => {
                    disconnect_reason = Some(format!("Port {port_name} closed (EOF)"));
                    break;
                }
                Ok(n) => {
                    let chunk = &read_buf[..n];
                    if let Some(offer) = zmodem_detector.feed(chunk)
                        && last_zmodem_offer
                            .is_none_or(|ts| ts.elapsed() >= Duration::from_secs(5))
                    {
                        last_zmodem_offer = Some(Instant::now());
                        send_critical_event(&event_tx, &stop, SerialEvent::ZmodemOffer(offer));
                    }
                    let replies = terminal.feed_bytes(chunk);
                    // Suppress unsolicited VT100 DSR/DA auto-replies while streaming a raw file
                    // or paced bracketed paste so replies never corrupt the outbound byte stream.
                    if active_raw_sender.is_none() && paced_paste.is_empty() {
                        for reply in replies {
                            if port.write_all(&reply).is_ok() {
                                coalescer.emit_tx(&event_tx, reply.len() as u64);
                            }
                        }
                    }
                    let trigger_hits = trigger_engine.feed_bytes(chunk, Instant::now());
                    for hit in trigger_hits {
                        send_critical_event(&event_tx, &stop, SerialEvent::TriggerFired(hit));
                    }
                    if let Err(err) = writer.append_bytes(chunk) {
                        disconnect_reason = Some(format!("Log disk write error: {err}"));
                        break;
                    }
                    unflushed_bytes += n;
                    if last_flush.elapsed() >= FLUSH_NOTIFY_INTERVAL
                        || unflushed_bytes >= HIGH_WATERMARK_BYTES
                    {
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        last_flush = Instant::now();
                        unflushed_bytes = 0;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::TimedOut => {
                    if writer.has_pending() {
                        flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                        last_flush = Instant::now();
                        unflushed_bytes = 0;
                    } else {
                        coalescer.flush_pending(&event_tx);
                    }
                }
                Err(err) => {
                    disconnect_reason = Some(classify_serial_error(&port_name, &err));
                    break;
                }
            }

            let due_replies = trigger_engine.take_due_replies(Instant::now());
            if !due_replies.is_empty() {
                for reply in due_replies {
                    if let Err(err) = port.write_all(&reply.payload) {
                        disconnect_reason = Some(format!("Trigger TX error on {port_name}: {err}"));
                        break;
                    }
                    let _ = writer.append_annotation_line(&reply.echo_line);
                    flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
                    last_flush = Instant::now();
                    unflushed_bytes = 0;
                    coalescer.emit_tx(&event_tx, reply.payload.len() as u64);
                }
                if disconnect_reason.is_some() {
                    break;
                }
            }

            if last_modem_poll.elapsed() >= MODEM_POLL_INTERVAL {
                last_modem_poll = Instant::now();
                let next = ModemInputSignals::read_from(port.as_mut());
                if next != last_modem_signals {
                    last_modem_signals = next;
                    let _ = event_tx.try_send(SerialEvent::ModemSignals(next));
                }
            }
        }

        if let Some(sender) = active_raw_sender.take()
            && !stop.load(Ordering::Relaxed)
        {
            let mut failed_prog = sender.initial_progress();
            failed_prog.phase = TransferPhase::Failed;
            failed_prog.message = Some(String::from("Port disconnected during raw send"));
            let _ = event_tx.send_blocking(SerialEvent::TransferProgress(failed_prog));
        }

        if writer.has_pending() {
            flush_and_notify(&mut writer, &event_tx, &mut coalescer, &stop);
        }
        coalescer.flush_pending(&event_tx);
        drop(port);

        if stop.load(Ordering::Relaxed) {
            let _ = event_tx.send_blocking(SerialEvent::Disconnected {
                kind: DisconnectKind::Normal,
                reason: format!("Disconnected from {port_name}"),
            });
            return;
        }

        let reason = disconnect_reason.unwrap_or_else(|| format!("{port_name} disconnected"));
        if auto_reconnect.load(Ordering::Relaxed) {
            let _ = event_tx.send_blocking(SerialEvent::Reconnecting {
                label: port_name.clone(),
                reason,
            });
            if !sleep_reconnect_with_commands(
                RECONNECT_RETRY_DELAY,
                &stop,
                &timestamp_prefix,
                &log_rotate_bytes,
                &cmd_rx,
                &mut writer,
                &event_tx,
                &mut coalescer,
                &mut trigger_engine,
                &mut modem_lines,
            ) {
                let _ = event_tx.send_blocking(SerialEvent::Disconnected {
                    kind: DisconnectKind::Normal,
                    reason: format!("Disconnected from {port_name}"),
                });
                return;
            }
        } else {
            let _ = event_tx.send_blocking(SerialEvent::Disconnected {
                kind: DisconnectKind::Error,
                reason,
            });
            return;
        }
    }
}

/// Coalesces delta metrics (`BatchCommitted` / `TxCommitted`) whenever the bounded UI event channel
/// is temporarily full so RX/TX byte counters never silently drift under high-baud bursts.
#[derive(Default)]
struct EventCoalescer {
    pending_lines: usize,
    pending_rx_bytes: u64,
    pending_batch_notify: bool,
    pending_tx_bytes: u64,
}

impl EventCoalescer {
    fn emit_batch(
        &mut self,
        event_tx: &async_channel::Sender<SerialEvent>,
        delta_lines: usize,
        delta_rx_bytes: u64,
        force_notify: bool,
    ) {
        self.pending_lines = self.pending_lines.saturating_add(delta_lines);
        self.pending_rx_bytes = self.pending_rx_bytes.saturating_add(delta_rx_bytes);
        if force_notify || delta_lines > 0 || delta_rx_bytes > 0 {
            self.pending_batch_notify = true;
        }
        self.flush_batch(event_tx);
        self.flush_tx(event_tx);
    }

    fn emit_tx(&mut self, event_tx: &async_channel::Sender<SerialEvent>, bytes_sent: u64) {
        if bytes_sent == 0 {
            return;
        }
        self.pending_tx_bytes = self.pending_tx_bytes.saturating_add(bytes_sent);
        self.flush_tx(event_tx);
    }

    fn flush_pending(&mut self, event_tx: &async_channel::Sender<SerialEvent>) {
        self.flush_batch(event_tx);
        self.flush_tx(event_tx);
    }

    fn flush_batch(&mut self, event_tx: &async_channel::Sender<SerialEvent>) {
        if !self.pending_batch_notify {
            return;
        }
        if event_tx
            .try_send(SerialEvent::BatchCommitted {
                delta_lines: self.pending_lines,
                delta_rx_bytes: self.pending_rx_bytes,
            })
            .is_ok()
        {
            self.pending_lines = 0;
            self.pending_rx_bytes = 0;
            self.pending_batch_notify = false;
        }
    }

    fn flush_tx(&mut self, event_tx: &async_channel::Sender<SerialEvent>) {
        if self.pending_tx_bytes == 0 {
            return;
        }
        if event_tx
            .try_send(SerialEvent::TxCommitted {
                bytes_sent: self.pending_tx_bytes,
            })
            .is_ok()
        {
            self.pending_tx_bytes = 0;
        }
    }
}

/// Deliver a low-frequency critical event (`TriggerFired`, `LogRotated`, `ZmodemOffer`) with brief
/// stop-aware retry when the bounded channel is full, avoiding silent drops during UI stalls.
fn send_critical_event(
    event_tx: &async_channel::Sender<SerialEvent>,
    stop: &AtomicBool,
    mut event: SerialEvent,
) {
    let deadline = Instant::now() + Duration::from_millis(200);
    loop {
        match event_tx.try_send(event) {
            Ok(()) => return,
            Err(async_channel::TrySendError::Closed(_)) => return,
            Err(async_channel::TrySendError::Full(returned)) => {
                if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                    return;
                }
                event = returned;
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
}

fn flush_and_notify(
    writer: &mut DiskLogWriter,
    event_tx: &async_channel::Sender<SerialEvent>,
    coalescer: &mut EventCoalescer,
    stop: &AtomicBool,
) {
    if let Ok(summary) = writer.flush_and_publish() {
        if summary.delta_lines > 0
            || summary.delta_rx_bytes > 0
            || summary.delta_file_bytes > 0
        {
            coalescer.emit_batch(
                event_tx,
                summary.delta_lines,
                summary.delta_rx_bytes,
                summary.delta_file_bytes > 0,
            );
        }
        if let Some((path, part_number)) = summary.rotated_to {
            send_critical_event(event_tx, stop, SerialEvent::LogRotated { path, part_number });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sleep_reconnect_with_commands(
    duration: Duration,
    stop: &AtomicBool,
    timestamp_prefix: &AtomicBool,
    log_rotate_bytes: &AtomicU64,
    cmd_rx: &Receiver<SerialCommand>,
    writer: &mut DiskLogWriter,
    event_tx: &async_channel::Sender<SerialEvent>,
    coalescer: &mut EventCoalescer,
    trigger_engine: &mut TriggerEngine,
    modem_lines: &mut ModemControlLines,
) -> bool {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        writer.set_timestamp_prefix(timestamp_prefix.load(Ordering::Relaxed));
        writer.set_max_part_bytes(log_rotate_bytes.load(Ordering::Relaxed));
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SerialCommand::InsertMarker { line } => {
                    let _ = writer.append_marker_line(&line);
                    flush_and_notify(writer, event_tx, coalescer, stop);
                }
                SerialCommand::UpdateTriggers {
                    rules,
                    rearm_all,
                    rearm_ids,
                } => {
                    trigger_engine.update_rules_with_rearm(&rules, rearm_all, &rearm_ids);
                }
                SerialCommand::SetDtr(level) => modem_lines.dtr = level,
                SerialCommand::SetRts(level) => modem_lines.rts = level,
                SerialCommand::StartTransfer(request) => {
                    let file_name = request
                        .path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file")
                        .to_owned();
                    let _ = event_tx.send_blocking(SerialEvent::TransferProgress(
                        TransferProgress {
                            protocol: request.protocol,
                            direction: request.direction,
                            phase: TransferPhase::Failed,
                            file_name,
                            saved_path: None,
                            bytes_transferred: 0,
                            total_bytes: None,
                            block_number: 0,
                            retries: 0,
                            bytes_per_sec: 0.0,
                            elapsed_ms: 0,
                            message: Some(String::from("Disconnected")),
                        },
                    ));
                }
                _ => {}
            }
        }
        coalescer.flush_pending(event_tx);
        let remaining = deadline.saturating_duration_since(Instant::now());
        thread::sleep(remaining.min(Duration::from_millis(25)));
    }
    !stop.load(Ordering::Relaxed)
}

fn classify_serial_error(port_name: &str, err: &io::Error) -> String {
    match err.kind() {
        io::ErrorKind::BrokenPipe | io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof => {
            format!("{port_name} unplugged or lost ({err})")
        }
        io::ErrorKind::PermissionDenied => {
            format!("{port_name} access denied ({err})")
        }
        _ => format!("{port_name} I/O error ({err})"),
    }
}

/// Determine whether a failed `serialport::open` indicates the port is already occupied
/// by another process or access-denied.
///
/// On Windows, `serialport` collapses `ERROR_ACCESS_DENIED` (5) and `ERROR_FILE_NOT_FOUND` (2)
/// into `ErrorKind::NoDevice`. Probing the Win32 device path directly with exclusive
/// `share_mode(0)` reliably distinguishes an occupied COM port from a missing device,
/// regardless of the Windows display language.
fn is_port_busy_open_error(port_name: &str, err: &serialport::Error) -> bool {
    if matches!(
        err.kind(),
        serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied)
    ) {
        return true;
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;

        if matches!(
            err.kind(),
            serialport::ErrorKind::NoDevice | serialport::ErrorKind::Io(_)
        ) {
            let dev_path = win32_device_path(port_name);
            if let Err(io_err) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&dev_path)
            {
                return io_err.kind() == io::ErrorKind::PermissionDenied
                    || matches!(io_err.raw_os_error(), Some(5 | 32));
            }
        }
    }

    #[cfg(not(windows))]
    let _ = port_name;

    false
}

#[cfg(any(windows, test))]
fn win32_device_path(port_name: &str) -> String {
    if port_name.starts_with(r"\\.\") || port_name.starts_with(r"\\?\") {
        port_name.to_owned()
    } else {
        format!(r"\\.\{port_name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_hex_bytes_accepts_common_formats() {
        assert_eq!(
            parse_hex_bytes("AA 55 01 0F").expect("space separated"),
            vec![0xAA, 0x55, 0x01, 0x0F]
        );
        assert_eq!(
            parse_hex_bytes("0xaa, 0x55, 0x1").expect("0x comma separated"),
            vec![0xAA, 0x55, 0x01]
        );
        assert_eq!(
            parse_hex_bytes("deADbeEF").expect("packed hex"),
            vec![0xDE, 0xAD, 0xBE, 0xEF]
        );
    }

    #[test]
    fn parse_hex_bytes_rejects_invalid_inputs() {
        assert!(parse_hex_bytes("").is_err());
        assert!(parse_hex_bytes("   ").is_err());
        assert!(parse_hex_bytes("ZZ 01").is_err());
        assert!(parse_hex_bytes("ABC").is_err());
    }

    #[test]
    fn hex_checksum_matches_standard_reveng_and_modbus_rtu_vectors() {
        let check = b"123456789";

        assert_eq!(HexChecksum::None.compute(check), ([0, 0, 0, 0], 0));
        assert_eq!(HexChecksum::None.preview_hex(check), None);

        assert_eq!(HexChecksum::Sum8.preview_hex(check).as_deref(), Some("DD"));
        assert_eq!(
            HexChecksum::Sum8Neg.preview_hex(check).as_deref(),
            Some("23")
        );
        // Verify two's-complement invariant: (sum(data) + (-sum)) mod 256 == 0.
        let (neg_bytes, neg_len) = HexChecksum::Sum8Neg.compute(check);
        assert_eq!(neg_len, 1);
        let full_sum = check
            .iter()
            .copied()
            .chain(std::iter::once(neg_bytes[0]))
            .fold(0u8, u8::wrapping_add);
        assert_eq!(full_sum, 0);

        assert_eq!(HexChecksum::Xor8.preview_hex(check).as_deref(), Some("31"));
        assert_eq!(HexChecksum::Crc8.preview_hex(check).as_deref(), Some("F4"));
        assert_eq!(
            HexChecksum::Crc8Maxim.preview_hex(check).as_deref(),
            Some("A1")
        );
        assert_eq!(
            HexChecksum::Crc16Modbus.preview_hex(check).as_deref(),
            Some("37 4B")
        );
        assert_eq!(
            HexChecksum::Crc16ModbusBe.preview_hex(check).as_deref(),
            Some("4B 37")
        );
        assert_eq!(
            HexChecksum::Crc16Xmodem.preview_hex(check).as_deref(),
            Some("31 C3")
        );
        assert_eq!(
            HexChecksum::Crc16CcittFalse.preview_hex(check).as_deref(),
            Some("29 B1")
        );
        assert_eq!(
            HexChecksum::Crc32Le.preview_hex(check).as_deref(),
            Some("26 39 F4 CB")
        );
        assert_eq!(
            HexChecksum::Crc32Be.preview_hex(check).as_deref(),
            Some("CB F4 39 26")
        );

        // Real-world Modbus RTU Read Holding Registers (slave 1, addr 0, qty 10) -> C5 CD.
        let modbus_read = parse_hex_bytes("01 03 00 00 00 0A").unwrap();
        assert_eq!(
            HexChecksum::Crc16Modbus
                .preview_hex(&modbus_read)
                .as_deref(),
            Some("C5 CD")
        );
        // Modbus RTU Write Single Register (slave 1, addr 1, val 3) -> 98 0B.
        let modbus_write = parse_hex_bytes("01 06 00 01 00 03").unwrap();
        assert_eq!(
            HexChecksum::Crc16Modbus
                .preview_hex(&modbus_write)
                .as_deref(),
            Some("98 0B")
        );
    }

    #[test]
    fn serial_framing_short_labels() {
        assert_eq!(SerialFraming::default().short_label().as_ref(), "8N1");
        let cpld = SerialFraming {
            data_bits: DataBits::Seven,
            parity: Parity::Even,
            stop_bits: StopBits::Two,
            flow_control: FlowControl::Hardware,
        };
        assert_eq!(cpld.short_label().as_ref(), "7E2·HW");
    }

    #[test]
    fn port_descriptor_formats_ch344_friendly_names_and_sorts_naturally() {
        let p4 = PortDescriptor::from_physical(
            String::from("COM4"),
            Some(String::from("USB-Enhanced-SERIAL-A CH344 (COM4)")),
        );
        assert_eq!(p4.port_name.as_ref(), "COM4");
        assert_eq!(p4.friendly_name.as_ref(), "USB-Enhanced-SERIAL-A CH344");
        assert_eq!(p4.display_title.as_ref(), "USB-Enhanced-SERIAL-A CH344 (COM4)");
        assert_eq!(p4.tab_label.as_ref(), "SERIAL-A CH344 (COM4)");

        let mut names = vec!["COM10", "COM4", "COM7", "COM5", "COM6", "COM2"];
        names.sort_by(|a, b| natural_port_cmp(a, b));
        assert_eq!(names, vec!["COM2", "COM4", "COM5", "COM6", "COM7", "COM10"]);

        let mut descriptors = [
            PortDescriptor::from_physical(
                "COM3".into(),
                Some("USB-Enhanced-SERIAL-C CH344 (COM3)".into()),
            ),
            PortDescriptor::from_physical(
                "COM4".into(),
                Some("USB-Enhanced-SERIAL-A CH344 (COM4)".into()),
            ),
            PortDescriptor::from_physical(
                "COM5".into(),
                Some("USB-Enhanced-SERIAL-D CH344 (COM5)".into()),
            ),
            PortDescriptor::from_physical(
                "COM6".into(),
                Some("USB-Enhanced-SERIAL-B CH344 (COM6)".into()),
            ),
            PortDescriptor::from_physical(
                "COM10".into(),
                Some("USB Serial Port (COM10)".into()),
            ),
            PortDescriptor::from_physical(
                "COM7".into(),
                Some("USB Serial Port (COM7)".into()),
            ),
        ];
        descriptors.sort_by(compare_port_descriptors);
        let ordered: Vec<&str> = descriptors.iter().map(|d| d.display_title.as_ref()).collect();
        assert_eq!(
            ordered,
            vec![
                "USB Serial Port (COM7)",
                "USB Serial Port (COM10)",
                "USB-Enhanced-SERIAL-A CH344 (COM4)",
                "USB-Enhanced-SERIAL-B CH344 (COM6)",
                "USB-Enhanced-SERIAL-C CH344 (COM3)",
                "USB-Enhanced-SERIAL-D CH344 (COM5)",
            ]
        );
    }

    #[test]
    fn formats_win32_device_paths_and_detects_permission_denied() {
        assert_eq!(win32_device_path("COM7"), r"\\.\COM7");
        assert_eq!(win32_device_path("COM12"), r"\\.\COM12");
        assert_eq!(win32_device_path(r"\\.\COM7"), r"\\.\COM7");

        let denied = serialport::Error::new(
            serialport::ErrorKind::Io(io::ErrorKind::PermissionDenied),
            "access denied",
        );
        assert!(is_port_busy_open_error("COM7", &denied));

        let missing = serialport::Error::new(serialport::ErrorKind::NoDevice, "not found");
        assert!(!is_port_busy_open_error("COM255", &missing));
    }

    #[test]
    fn filters_macos_virtual_bluetooth_debug_and_dialin_ports() {
        let usb = SerialPortType::UsbPort(serialport::UsbPortInfo {
            vid: 0x1A86,
            pid: 0x55D4,
            serial_number: None,
            manufacturer: Some("wch.cn".into()),
            product: Some("USB Single Serial".into()),
        });

        // Keep real macOS USB call-out ports.
        assert!(should_include_macos_port("/dev/cu.usbserial-1410", &usb));
        assert!(should_include_macos_port("/dev/cu.usbmodem14201", &usb));
        assert!(should_include_macos_port(
            "/dev/cu.wchusbserial587601234",
            &SerialPortType::PciPort,
        ));
        assert!(should_include_macos_port(
            "/dev/cu.SLAB_USBtoUART",
            &SerialPortType::Unknown,
        ));

        // Drop duplicate dial-in /dev/tty.* nodes even for USB devices.
        assert!(!should_include_macos_port("/dev/tty.usbserial-1410", &usb));
        assert!(!should_include_macos_port(
            "/dev/tty.Bluetooth-Incoming-Port",
            &SerialPortType::PciPort,
        ));

        // Drop built-in debug-console and Bluetooth virtual serial ports.
        assert!(!should_include_macos_port(
            "/dev/cu.debug-console",
            &SerialPortType::PciPort,
        ));
        assert!(!should_include_macos_port(
            "/dev/cu.Bluetooth-Incoming-Port",
            &SerialPortType::PciPort,
        ));
        assert!(!should_include_macos_port(
            "/dev/cu.Bluetooth-Incoming-Port",
            &SerialPortType::BluetoothPort,
        ));
        assert!(!should_include_macos_port(
            "/dev/cu.EDIFIERMR5BT",
            &SerialPortType::PciPort,
        ));
    }

    #[test]
    fn paced_paste_queue_preserves_bracketed_close_on_cap_and_abort() {
        let mut q = PacedPasteQueue::default();
        let t0 = Instant::now();
        let batch = vec![
            (b"\x1b[200~echo 1\r".to_vec(), 6),
            (b"echo 2\r".to_vec(), 6),
            (b"echo 3\x1b[201~".to_vec(), 0),
        ];

        // Cap = 2 truncates 3-chunk bracketed paste to 2 chunks while preserving `\x1b[201~`.
        q.enqueue_paste_capped(batch.clone(), t0, 2);
        // When full (len == cap), an extra paste is dropped whole without injecting an orphan `\x1b[200~`.
        q.enqueue_paste_capped(batch, t0, 2);

        let first = q.pop_ready(t0).expect("chunk 0 ready");
        assert_eq!(first, b"\x1b[200~echo 1\r");
        assert!(q.pop_ready(t0).is_none(), "chunk 1 must wait 6ms");

        // Pressing Enter (`\r`) while paste is draining queues strictly behind `\x1b[201~`.
        q.enqueue_fifo_keystroke(vec![b'\r']);

        let t1 = t0 + Duration::from_millis(7);
        let second = q.pop_ready(t1).expect("chunk 1 ready");
        assert_eq!(second, b"echo 2\r\x1b[201~");
        let enter = q.pop_ready(t1).expect("FIFO Enter ready immediately after paste");
        assert_eq!(enter, b"\r");
        assert!(q.is_empty());
        assert_eq!(q.abort_and_take_close_seq(), None);
    }

    #[test]
    fn paced_paste_ctrl_c_abort_closes_open_bracketed_paste() {
        let mut q = PacedPasteQueue::default();
        let t0 = Instant::now();
        q.enqueue_paste(
            vec![
                (b"\x1b[200~sleep 10\r".to_vec(), 10),
                (b"uname -a\x1b[201~".to_vec(), 0),
            ],
            t0,
        );
        let _ = q.pop_ready(t0).expect("opened bracketed paste");
        assert!(!q.is_empty());

        // Simulating Ctrl+C mid-paste: remaining chunks clear and `\x1b[201~` is returned.
        assert_eq!(q.abort_and_take_close_seq(), Some(BRACKETED_PASTE_END));
        assert!(q.is_empty());
    }

    #[test]
    fn e2e_mock_serial_rx_log_terminal_triggers_paced_paste_and_modem() {
        use crate::core::config::{AutoTrigger, SavedLineEnding, TriggerAction};
        use crate::core::log_store::LogStore;
        use crate::core::terminal::SharedTerminal;

        let port_name = format!("MOCK_E2E_MAIN_{}", std::process::id());
        let peer = mock_serial::MockSerialHandle::register(&port_name);
        peer.set_modem_inputs(true, true, false, false);

        let log_path = std::env::temp_dir()
            .join("baud_e2e_tests")
            .join(format!("e2e_main_{}.log", std::process::id()));
        let (store, writer) = LogStore::create_disk(&log_path, &port_name, true).expect("log");
        let terminal = SharedTerminal::new(80, 24);

        let login_trigger = AutoTrigger {
            id: String::from("trg-login"),
            name: String::from("Auto Login"),
            enabled: true,
            pattern: String::from("login:"),
            use_regex: false,
            case_sensitive: false,
            one_shot: true,
            action: TriggerAction::Reply,
            reply_payload: String::from("root"),
            reply_hex: false,
            reply_line_ending: SavedLineEnding::Lf,
            delay_ms: 0,
            cooldown_ms: 500,
        };

        let config = SerialConfig {
            port_name: port_name.clone(),
            baud_rate: 115_200,
            framing: SerialFraming::default(),
            modem_lines: ModemControlLines::default(),
            triggers: vec![login_trigger],
            auto_reconnect: false,
            timestamp_prefix: true,
            log_rotate_bytes: 0,
        };

        let (mut worker, rx) =
            SerialWorkerHandle::spawn(config, writer, terminal.clone()).expect("spawn worker");

        // 1. Wait for Connected event and verify initial modem input snapshot.
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut saw_connected = false;
        let mut saw_cts_dsr = false;
        while Instant::now() < deadline && (!saw_connected || !saw_cts_dsr) {
            if let Ok(ev) = rx.recv_blocking() {
                match ev {
                    SerialEvent::Connected { .. } => saw_connected = true,
                    SerialEvent::ModemSignals(sig) if sig.cts && sig.dsr => saw_cts_dsr = true,
                    _ => {}
                }
            }
        }
        assert!(saw_connected, "worker must emit Connected");
        assert!(saw_cts_dsr, "worker must report initial CTS/DSR");

        // 2. Drive DTR/RTS and verify mock hardware pins flip on the worker loop.
        worker.set_dtr(false).expect("set_dtr");
        worker.set_rts(true).expect("set_rts");
        let pin_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < pin_deadline && (peer.dtr() || !peer.rts()) {
            thread::sleep(Duration::from_millis(10));
        }
        assert!(!peer.dtr(), "DTR must be deasserted");
        assert!(peer.rts(), "RTS must be asserted");

        // 3. Push remote `rpi5 login: ` without trailing newline -> trigger auto-replies `root\n`.
        peer.push_rx(b"rpi5 login: ");
        let tx = peer.wait_for_tx_contains(b"root\n", Duration::from_secs(3));
        assert!(
            memchr::memmem::find(&tx, b"root\n").is_some(),
            "auto-trigger must transmit 'root\\n', got {:?}",
            String::from_utf8_lossy(&tx)
        );

        // 4. Send paced multi-line bracketed paste, then abort mid-flight with Ctrl+C (0x03),
        //    verifying `\x1b[201~` closes cleanly before `0x03` and dropped lines never transmit.
        let _ = peer.take_tx();
        worker
            .send_paced_chunks(vec![
                (b"\x1b[200~echo first\r".to_vec(), 250),
                (b"echo NEVER_SENT\x1b[201~".to_vec(), 0),
            ])
            .expect("send_paced_chunks");
        let _ = peer.wait_for_tx_contains(b"\x1b[200~echo first\r", Duration::from_secs(2));
        worker.send_bytes(vec![0x03], None).expect("send Ctrl+C");
        let aborted_tx = peer.wait_for_tx_contains(b"\x1b[201~\x03", Duration::from_secs(2));
        assert!(
            memchr::memmem::find(&aborted_tx, b"NEVER_SENT").is_none(),
            "Ctrl+C must cancel queued paste chunks"
        );

        // 5. Push binary RX + newline + insert timeline marker -> verify LogStore, HEX pure RX, and Terminal.
        peer.push_rx(b"OK\r\n\xAA\x55\x01\x02");
        worker
            .insert_marker(String::from("===== [MARK #1] test ====="))
            .expect("insert_marker");

        let wait_end = Instant::now() + Duration::from_secs(2);
        while Instant::now() < wait_end
            && (store.visible_marker_count() == 0 || store.visible_bytes() < 20)
        {
            thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(store.visible_marker_count(), 1);
        assert!(store.visible_bytes() >= 20);
        let term_row = terminal.row_display_text(0).unwrap_or_default();
        assert!(term_row.contains("rpi5 login: OK"));

        worker.stop();
        drop(store);
        let _ = std::fs::remove_file(&log_path);
    }

    #[test]
    fn e2e_mock_serial_auto_reconnect_and_zmodem_detect() {
        use crate::core::log_store::LogStore;
        use crate::core::terminal::SharedTerminal;
        use crate::core::zmodem::ZmodemOffer;

        let port_name = format!("MOCK_E2E_RECONN_{}", std::process::id());
        let peer = mock_serial::MockSerialHandle::register(&port_name);

        let log_path = std::env::temp_dir()
            .join("baud_e2e_tests")
            .join(format!("e2e_reconn_{}.log", std::process::id()));
        let (store, writer) = LogStore::create_disk(&log_path, &port_name, true).expect("log");
        let terminal = SharedTerminal::new(80, 24);

        let config = SerialConfig {
            port_name: port_name.clone(),
            baud_rate: 115_200,
            framing: SerialFraming::default(),
            modem_lines: ModemControlLines::default(),
            triggers: Vec::new(),
            auto_reconnect: true,
            timestamp_prefix: true,
            log_rotate_bytes: 0,
        };

        let (mut worker, rx) =
            SerialWorkerHandle::spawn(config, writer, terminal).expect("spawn worker");

        // Wait for initial Connected.
        let mut connected_count = 0usize;
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline && connected_count == 0 {
            if let Ok(SerialEvent::Connected { .. }) = rx.try_recv() {
                connected_count += 1;
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(connected_count, 1);

        // Inject a cable unplug (`BrokenPipe`) -> worker emits Reconnecting and reopens port.
        peer.inject_disconnect();
        let mut saw_reconnecting = false;
        let reconnect_deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < reconnect_deadline && connected_count < 2 {
            match rx.try_recv() {
                Ok(SerialEvent::Reconnecting { .. }) => saw_reconnecting = true,
                Ok(SerialEvent::Connected { .. }) => connected_count += 1,
                _ => thread::sleep(Duration::from_millis(15)),
            }
        }
        assert!(saw_reconnecting, "worker must enter Reconnecting after unplug");
        assert_eq!(connected_count, 2, "worker must automatically reconnect");
        assert!(peer.open_count() >= 2);

        // Push a remote ZMODEM `sz` ZRQINIT frame (`**\x18B00000000000000\r\n`) -> worker emits ZmodemOffer.
        peer.push_rx(b"**\x18B00000000000000\r\n");
        let mut saw_offer = None;
        let z_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < z_deadline && saw_offer.is_none() {
            if let Ok(SerialEvent::ZmodemOffer(offer)) = rx.try_recv() {
                saw_offer = Some(offer);
            } else {
                thread::sleep(Duration::from_millis(10));
            }
        }
        assert_eq!(saw_offer, Some(ZmodemOffer::Receive));

        worker.stop();
        drop(store);
        let _ = std::fs::remove_file(&log_path);
    }
}

#[cfg(test)]
pub(crate) mod mock_serial {
    use std::collections::{HashMap, VecDeque};
    use std::io::{self, Read, Write};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use serialport::{ClearBuffer, DataBits, FlowControl, Parity, SerialPort, StopBits};

    use super::SerialFraming;

    struct MockSerialInner {
        rx_queue: VecDeque<u8>,
        tx_log: Vec<u8>,
        dtr: bool,
        rts: bool,
        cts: bool,
        dsr: bool,
        cd: bool,
        ri: bool,
        open_count: usize,
        break_count: usize,
        inject_read_error: Option<io::ErrorKind>,
        baud_rate: u32,
        framing: SerialFraming,
    }

    impl Default for MockSerialInner {
        fn default() -> Self {
            Self {
                rx_queue: VecDeque::new(),
                tx_log: Vec::new(),
                dtr: true,
                rts: false,
                cts: false,
                dsr: false,
                cd: false,
                ri: false,
                open_count: 0,
                break_count: 0,
                inject_read_error: None,
                baud_rate: 115_200,
                framing: SerialFraming::default(),
            }
        }
    }

    type SharedMock = Arc<(Mutex<MockSerialInner>, Condvar)>;

    fn registry() -> &'static Mutex<HashMap<String, SharedMock>> {
        static REG: OnceLock<Mutex<HashMap<String, SharedMock>>> = OnceLock::new();
        REG.get_or_init(|| Mutex::new(HashMap::new()))
    }

    /// RAII mock serial port handle shared by tests to push RX bytes, inspect TX bytes,
    /// drive modem pins, and inject disconnect errors without physical UART hardware.
    pub(crate) struct MockSerialHandle {
        port_name: String,
        shared: SharedMock,
    }

    impl MockSerialHandle {
        pub(crate) fn register(port_name: &str) -> Self {
            let shared: SharedMock = Arc::new((Mutex::new(MockSerialInner::default()), Condvar::new()));
            registry()
                .lock()
                .expect("mock serial registry poisoned")
                .insert(port_name.to_owned(), Arc::clone(&shared));
            Self {
                port_name: port_name.to_owned(),
                shared,
            }
        }

        pub(crate) fn push_rx(&self, bytes: &[u8]) {
            let (lock, cv) = &*self.shared;
            let mut inner = lock.lock().expect("mock serial lock poisoned");
            inner.rx_queue.extend(bytes);
            cv.notify_all();
        }

        pub(crate) fn inject_disconnect(&self) {
            let (lock, cv) = &*self.shared;
            let mut inner = lock.lock().expect("mock serial lock poisoned");
            inner.inject_read_error = Some(io::ErrorKind::BrokenPipe);
            cv.notify_all();
        }

        pub(crate) fn set_modem_inputs(&self, cts: bool, dsr: bool, cd: bool, ri: bool) {
            let (lock, _) = &*self.shared;
            let mut inner = lock.lock().expect("mock serial lock poisoned");
            inner.cts = cts;
            inner.dsr = dsr;
            inner.cd = cd;
            inner.ri = ri;
        }

        pub(crate) fn dtr(&self) -> bool {
            self.shared.0.lock().expect("mock serial lock poisoned").dtr
        }

        pub(crate) fn rts(&self) -> bool {
            self.shared.0.lock().expect("mock serial lock poisoned").rts
        }

        pub(crate) fn open_count(&self) -> usize {
            self.shared
                .0
                .lock()
                .expect("mock serial lock poisoned")
                .open_count
        }

        pub(crate) fn take_tx(&self) -> Vec<u8> {
            let mut inner = self.shared.0.lock().expect("mock serial lock poisoned");
            std::mem::take(&mut inner.tx_log)
        }

        pub(crate) fn wait_for_tx_contains(&self, needle: &[u8], timeout: Duration) -> Vec<u8> {
            let (lock, cv) = &*self.shared;
            let deadline = Instant::now() + timeout;
            let mut inner = lock.lock().expect("mock serial lock poisoned");
            loop {
                if memchr::memmem::find(&inner.tx_log, needle).is_some() {
                    return inner.tx_log.clone();
                }
                let now = Instant::now();
                if now >= deadline {
                    return inner.tx_log.clone();
                }
                let (next, _) = cv
                    .wait_timeout(inner, deadline - now)
                    .expect("mock serial condvar poisoned");
                inner = next;
            }
        }
    }

    impl Drop for MockSerialHandle {
        fn drop(&mut self) {
            if let Ok(mut reg) = registry().lock() {
                reg.remove(&self.port_name);
            }
        }
    }

    struct MockSerialPort {
        name: String,
        shared: SharedMock,
        timeout: Duration,
    }

    pub(super) fn try_open(
        port_name: &str,
        baud_rate: u32,
        framing: SerialFraming,
        dtr_on_open: bool,
    ) -> Option<serialport::Result<Box<dyn SerialPort>>> {
        let shared = registry()
            .lock()
            .expect("mock serial registry poisoned")
            .get(port_name)
            .cloned()?;
        {
            let mut inner = shared.0.lock().expect("mock serial lock poisoned");
            inner.open_count += 1;
            inner.inject_read_error = None;
            inner.baud_rate = baud_rate;
            inner.framing = framing;
            inner.dtr = dtr_on_open;
        }
        Some(Ok(Box::new(MockSerialPort {
            name: port_name.to_owned(),
            shared,
            timeout: super::SERIAL_READ_TIMEOUT,
        })))
    }

    impl Read for MockSerialPort {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let (lock, cv) = &*self.shared;
            let deadline = Instant::now() + self.timeout;
            let mut inner = lock.lock().expect("mock serial lock poisoned");
            loop {
                if let Some(kind) = inner.inject_read_error.take() {
                    return Err(io::Error::new(kind, "mock serial cable unplugged"));
                }
                if !inner.rx_queue.is_empty() {
                    let take = buf.len().min(inner.rx_queue.len());
                    for slot in &mut buf[..take] {
                        *slot = inner.rx_queue.pop_front().expect("non-empty queue");
                    }
                    return Ok(take);
                }
                let now = Instant::now();
                if now >= deadline {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "mock read timeout"));
                }
                let (next, _) = cv
                    .wait_timeout(inner, deadline - now)
                    .expect("mock serial condvar poisoned");
                inner = next;
            }
        }
    }

    impl Write for MockSerialPort {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (lock, cv) = &*self.shared;
            let mut inner = lock.lock().expect("mock serial lock poisoned");
            inner.tx_log.extend_from_slice(buf);
            cv.notify_all();
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl SerialPort for MockSerialPort {
        fn name(&self) -> Option<String> {
            Some(self.name.clone())
        }
        fn baud_rate(&self) -> serialport::Result<u32> {
            Ok(self.shared.0.lock().unwrap().baud_rate)
        }
        fn data_bits(&self) -> serialport::Result<DataBits> {
            Ok(self.shared.0.lock().unwrap().framing.data_bits)
        }
        fn flow_control(&self) -> serialport::Result<FlowControl> {
            Ok(self.shared.0.lock().unwrap().framing.flow_control)
        }
        fn parity(&self) -> serialport::Result<Parity> {
            Ok(self.shared.0.lock().unwrap().framing.parity)
        }
        fn stop_bits(&self) -> serialport::Result<StopBits> {
            Ok(self.shared.0.lock().unwrap().framing.stop_bits)
        }
        fn timeout(&self) -> Duration {
            self.timeout
        }
        fn set_baud_rate(&mut self, baud_rate: u32) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().baud_rate = baud_rate;
            Ok(())
        }
        fn set_data_bits(&mut self, data_bits: DataBits) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().framing.data_bits = data_bits;
            Ok(())
        }
        fn set_flow_control(&mut self, flow_control: FlowControl) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().framing.flow_control = flow_control;
            Ok(())
        }
        fn set_parity(&mut self, parity: Parity) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().framing.parity = parity;
            Ok(())
        }
        fn set_stop_bits(&mut self, stop_bits: StopBits) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().framing.stop_bits = stop_bits;
            Ok(())
        }
        fn set_timeout(&mut self, timeout: Duration) -> serialport::Result<()> {
            self.timeout = timeout;
            Ok(())
        }
        fn write_request_to_send(&mut self, level: bool) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().rts = level;
            Ok(())
        }
        fn write_data_terminal_ready(&mut self, level: bool) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().dtr = level;
            Ok(())
        }
        fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
            Ok(self.shared.0.lock().unwrap().cts)
        }
        fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
            Ok(self.shared.0.lock().unwrap().dsr)
        }
        fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
            Ok(self.shared.0.lock().unwrap().ri)
        }
        fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
            Ok(self.shared.0.lock().unwrap().cd)
        }
        fn bytes_to_read(&self) -> serialport::Result<u32> {
            Ok(self.shared.0.lock().unwrap().rx_queue.len() as u32)
        }
        fn bytes_to_write(&self) -> serialport::Result<u32> {
            Ok(0)
        }
        fn clear(&self, buffer_to_clear: ClearBuffer) -> serialport::Result<()> {
            let mut inner = self.shared.0.lock().unwrap();
            match buffer_to_clear {
                ClearBuffer::Input => inner.rx_queue.clear(),
                ClearBuffer::Output => inner.tx_log.clear(),
                ClearBuffer::All => {
                    inner.rx_queue.clear();
                    inner.tx_log.clear();
                }
            }
            Ok(())
        }
        fn try_clone(&self) -> serialport::Result<Box<dyn SerialPort>> {
            Ok(Box::new(Self {
                name: self.name.clone(),
                shared: Arc::clone(&self.shared),
                timeout: self.timeout,
            }))
        }
        fn set_break(&self) -> serialport::Result<()> {
            self.shared.0.lock().unwrap().break_count += 1;
            Ok(())
        }
        fn clear_break(&self) -> serialport::Result<()> {
            Ok(())
        }
    }
}
