<p align="center">
  <img src="assets/baud.png" width="108" height="108" alt="Baud icon" />
</p>

<h1 align="center">Baud</h1>

<p align="center">
  A fast, low-memory, cross-platform multi-session serial port debugging tool built with <strong>Rust</strong> and <strong>GPUI (<code>gpui-kit</code>)</strong>.
</p>

<p align="center">
  English | <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <img alt="Version" src="https://img.shields.io/badge/version-0.0.1-0ea5e9" />
  <img alt="Rust" src="https://img.shields.io/badge/rust-2024_edition-f97316" />
  <img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-22c55e" />
</p>

---

## Features

- **Disk-Backed Log Storage & Bounded Memory**: Incoming serial bytes are written directly to timestamped `.log` files via `BufWriter` on a dedicated OS thread. Only a `Vec<u64>` line-offset index is kept in memory, and visible rows are read on demand via `memmap2` so memory usage stays flat across millions of lines.
- **High-FPS Virtualized Rendering**: Fixed-height GPUI `uniform_list` rows with 25ms batched UI wakeups keep scrolling, searching, and typing smooth even under sustained high-baud output.
- **Multi-Tab & Split-Pane Workspace**: Built on `DockArea`, supporting multiple concurrent serial tabs, per-pane `+` tab creation (`Cmd+T` / `Ctrl+T`), right-click custom tab notes, drag-to-split horizontal/vertical panes, and pane zoom when split.
- **Port Discovery, Locking & Custom Baud Rates**:
  - Background hot-plug port polling with Device Manager style friendly names and natural sorting on Windows (e.g. `USB-Enhanced-SERIAL-A CH344 (COM4)`), and clean `/dev/cu.*` USB-UART filtering on macOS (automatically hiding virtual Bluetooth ports, `debug-console`, and duplicate `/dev/tty.*` dial-in nodes).
  - Exclusive in-app port ownership (`In Use` badge, automatic selection of the next available port for new tabs) plus clear error banners when a port is already held by another process.
  - Standard preset baud rates (`9600`–`2000000`) plus a **Custom…** entry at the bottom of the dropdown for arbitrary baud rates (`110`–`20000000`).
  - Full UART framing configuration (Data Bits `5/6/7/8`, Parity `None/Even/Odd`, Stop Bits `1/2`, Flow Control `None/RTS-CTS/XON-XOFF`) and optional auto-reconnect on cable unplug.
- **Log Highlighting, Search & Filtering**:
  - Automatic error and warning syntax highlighting for common firmware/boot/system log patterns.
  - Off-thread `memchr` SIMD and `regex` full/incremental search with case-sensitivity toggle, match-only filter view (`Alt+F`), and Vim-style search navigation (`/` `?` `n` `N` `Esc`). The search bar stays hidden until triggered.
- **Log Selection & Copy**:
  - Character-level intra-line and multi-line mouse selection, `Shift+Click` extension, right-click context menu (`Copy`, `Copy with Timestamp`, `Select All`, `Clear Selection`), and `Ctrl+C` / `Ctrl+A` shortcuts.
  - Vim Visual mode (`v` / `V`, `j`/`k`, `gg`/`G`, `Ctrl+D`/`Ctrl+U`, `o`, `y`), including extending a Visual selection across `/` / `?` / `n` / `N` search jumps.
- **Transmit (TX) Bar**:
  - Hidden by default; toggle with the **TX** button or ``Ctrl+` ``.
  - Supports ASCII (configurable `CRLF` / `LF` / `CR` / `None` line endings) and HEX input, resizable multi-line editor, local TX echo, send history, and 250ms hardware UART Break signaling.
- **Serial File Transfer (ZMODEM / YMODEM / XMODEM)**:
  - Automatic ZMODEM detection: type `rz` or `sz <file>` in the remote Linux shell and Baud automatically opens the native file/folder picker (streaming CRC-32 with clean cancel on dialog dismiss).
  - Toolbar **Transfer** menu for manual YMODEM (`rb` / `sb` / U-Boot `loady`) and XMODEM-1K / XMODEM-128 (`rx` / `sx` / BusyBox `rx` / U-Boot `loadx`), with live progress bar, speed, retry counters, and one-click reveal of received files.
- **Interactive VT100 / ANSI Terminal Mode**:
  - `vte`-based terminal emulator with capped scrollback, theme-aware 16/256/TrueColor palettes, keyboard passthrough, clipboard paste (`Ctrl+Shift+V`), screen copy (`Ctrl+Shift+C`), and terminal search (`Ctrl+Shift+F`).
  - Raw serial data continues logging to disk in the background so you can switch seamlessly between **Log** and **Term** views at any time.
- **Desktop Experience**:
  - Frameless title bar, Dark / Light themes, runtime English (default) / Chinese UI switching, and one-click reveal of the active `.log` file in the system file manager.
  - Console-free release builds with embedded icon on Windows; native macOS `.app` bundle (`Baud.app`), menu bar, HIG-padded Dock icon, automatic foreground activation, full-screen visible window sizing, and `Cmd+T` / `Cmd+W` / `Cmd+Shift+W` / `Cmd+Q` / `Cmd+H` / `Cmd+M` shortcuts.

---

## Build & Run

### Prerequisites

- **Rust toolchain**: Stable Rust supporting Edition 2024 (`>= 1.100`, required by `gpui-kit 1.1`)
- **Windows**: Visual Studio Build Tools with **Desktop development with C++** and **Windows SDK** (`link.exe` and `rc.exe`)
- **macOS**: Xcode Command Line Tools (`xcode-select --install`)
- **Linux (Ubuntu / Debian)**: Install the native development libraries required by `serialport` (`libudev`) and GPUI (`fontconfig`, `freetype`, `xkbcommon`, `xcb`, `wayland`, `vulkan`):

```bash
sudo apt update
sudo apt install -y \
  build-essential \
  pkg-config \
  libudev-dev \
  libfontconfig1-dev \
  libfreetype6-dev \
  libxkbcommon-dev \
  libxkbcommon-x11-dev \
  libxcb1-dev \
  libxcb-shape0-dev \
  libxcb-xfixes0-dev \
  libxcb-render0-dev \
  libxcb-present-dev \
  libwayland-dev \
  libvulkan-dev
```

> **Linux runtime notes**:
> - Grant serial port access by adding your user to the `dialout` group (or `uucp` on Arch): `sudo usermod -aG dialout $USER`, then log out and back in.
> - In VMs or environments without a hardware Vulkan GPU, install `mesa-vulkan-drivers` for software Vulkan (`lavapipe`) rendering.

### Run from Source

```bash
git clone https://github.com/jhpang32/Baud.git
cd Baud

# Development build
cargo run
```

### Release Build

```bash
cargo build --release
```

Output binaries:
- Windows: `target/release/baud.exe` (embedded multi-resolution icon; 8 MB main-thread stack configured in `.cargo/config.toml`)
- Linux: `target/release/baud`
- macOS `.app` bundle (recommended so launching from Finder/Spotlight opens the GUI directly without spawning Terminal.app):

```bash
./scripts/bundle_macos.sh
# Outputs target/release/Baud.app
# Optional: cp -R target/release/Baud.app /Applications/
```

### Checks & Tests

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

---

## Usage

### 1. Connecting & Multi-Pane Sessions
1. Plug in a USB-UART device; Baud polls ports automatically (or click the refresh button to scan immediately).
2. Choose a port and baud rate (default `115200`). To use a non-standard baud rate, open the baud dropdown and select **Custom…** at the bottom, type the rate, and press `Enter`.
3. Click the framing button (e.g. `8N1`) to adjust data bits, parity, stop bits, or flow control.
4. Click **Connect** to start capture. Incoming data is written to `logs/<port>_<timestamp>.log` (or `~/Library/Logs/Baud/<port>_<timestamp>.log` when launched as macOS `Baud.app`).
5. Click the `+` button next to the tabs (or press `Cmd+T` / `Ctrl+T`) to open additional sessions, right-click any tab to add a device note, and drag tabs to split the window horizontally or vertically. Click the folder icon in a session toolbar to reveal its `.log` file in your file manager.

### 2. Log Mode: Search, Filter & Copy
- Auto-follow stays pinned to the bottom by default; scrolling up or opening search pauses it, and scrolling back down, pressing `End`, or clicking the follow button resumes it.
- The search bar is hidden by default—open it via the toolbar search button, `Ctrl+F`, `/`, or `?`. Toggle case sensitivity (`Aa`), regex (`.*`), or match-only filtering (`Alt+F`).
- Select lines by dragging with the mouse, `Shift+Click`, or pressing `v` for Vim Visual mode; copy via `Ctrl+C`, `y`, or the right-click menu.

### 3. Transmit Bar (ASCII / HEX / Break)
- Hidden by default; click **TX** or press ``Ctrl+` `` to toggle.
- **ASCII mode**: Choose `CRLF` / `LF` / `CR` / `None`. Press `Enter` to send in single-line mode, or `Ctrl+Enter` in multi-line mode.
- **HEX mode**: Accepts space/comma-separated, `0x`-prefixed, or contiguous hex bytes (e.g. `AA 55 01 0F`).
- Drag the top edge of the TX bar or click the expand toggle to resize for multi-line editing. Click **Break** to send a 250ms UART Break pulse.

### 4. Interactive Terminal Mode (VT100 / ANSI)
- Click **Log / Term** in the toolbar to switch modes.
- Type directly into the terminal (`Tab`, arrow keys, `Ctrl+C` / `Ctrl+D` / `Ctrl+L`, `Ctrl+Shift+V` to paste, `Ctrl+Shift+C` to copy screen, `Ctrl+Shift+F` to search terminal output). Raw bytes remain logged to disk for full-file search in Log mode.

---

## Keyboard Shortcuts

### General
| Shortcut | Action |
| :--- | :--- |
| `Cmd+T` / `Ctrl+T` | Open a new serial tab in the active pane (`Ctrl+T` passes through when focused in Terminal mode on Windows/Linux) |
| ``Ctrl+` `` | Toggle the bottom TX bar |
| `Cmd+W` / `Ctrl+W` | Close active tab, or close window when closing the last tab (`Ctrl+W` passes through when focused in Terminal mode on Windows/Linux) |
| `Cmd+Shift+W` / `Cmd+Q` / `Cmd+H` / `Cmd+M` | Close window / Quit / Hide / Minimize (macOS) |

### Log Mode
| Shortcut | Action |
| :--- | :--- |
| `/` | Start forward Vim search (pauses auto-follow, enables regex) |
| `?` | Start backward Vim search (pauses auto-follow, enables regex) |
| `Ctrl+F` | Open and focus the search bar |
| `Enter` / `Shift+Enter` | Confirm search / jump to next or previous match |
| `n` / `N` | Jump to next / reverse match |
| `Alt+F` | Toggle filter-only view (show matching lines only) |
| `v` / `V` | Toggle Vim Visual line selection mode |
| `j` / `k` / `↑` / `↓` | Move cursor / scroll line by line |
| `Ctrl+D` / `Ctrl+U` | Half-page down / up |
| `gg` / `G` / `Home` / `End` | Jump to top / bottom (`End` / `G` resumes auto-follow) |
| `o` | Swap selection anchor and cursor in Visual mode |
| `y` / `Ctrl+C` / `Ctrl+Shift+C` | Copy selected lines (or current line) to clipboard |
| `Ctrl+A` | Select all displayed lines |
| `PgUp` / `PgDn` | Page up / down |
| `Esc` | Clear selection/Visual mode, or close search & reset highlights/filter |

### TX Bar
| Shortcut | Action |
| :--- | :--- |
| `Enter` | Send immediately in compact single-line mode (newline in multi-line mode) |
| `Shift+Enter` | Expand compact TX bar to multi-line and insert newline |
| `Ctrl+Enter` | Send immediately in both single-line and multi-line modes |

### Terminal Mode
| Shortcut | Action |
| :--- | :--- |
| `Ctrl+A` – `Ctrl+Z` | Send standard ASCII control codes (`Ctrl+C`, `Ctrl+D`, `Ctrl+L`, etc.) |
| `Arrows` / `Home` / `End` / `PgUp` / `PgDn` / `Tab` / `Esc` | Send standard VT100/ANSI escape sequences |
| `Ctrl+Shift+F` | Open and focus terminal search bar |
| `Ctrl+Shift+V` | Paste clipboard text to serial port |
| `Ctrl+Shift+C` | Copy active terminal screen to clipboard |

---

## Project Structure

```text
Baud/
├── .cargo/config.toml        # Windows MSVC 8 MB main-thread stack setting
├── assets/                   # Application icons (baud.png, baud-64.png, baud.ico, baud.rc)
├── build.rs                  # Embeds Windows icon resource ID 1
├── scripts/
│   └── bundle_macos.sh       # Packages target/release/Baud.app
├── Cargo.toml
└── src/
    ├── main.rs               # Entry point: gpui-kit init, i18n, port catalog, macOS app setup
    ├── core/
    │   ├── log_store.rs      # Append-only disk log + Vec<u64> offset index + memmap2 reader + severity classifier
    │   ├── search.rs         # Off-thread SIMD memchr / regex full & incremental search
    │   ├── serial.rs         # Dedicated OS thread serial I/O, Break, auto-reconnect & port enumeration
    │   ├── session.rs        # Session lifecycle, TX/RX coordination & live metrics
    │   └── terminal.rs       # vte-based VT100/ANSI emulator with bounded scrollback
    └── ui/
        ├── i18n.rs           # Zero-allocation EN / ZH string table
        ├── log_view.rs       # Fixed-height log row renderer, syntax & search highlights, selection styling
        ├── port_catalog.rs   # Background hot-plug port poller & RAII exclusive port lease
        ├── session_panel.rs  # Dockable session panel: controls, search, Vim navigation, selection & copy
        ├── terminal_view.rs  # Fixed-height VT100 view, theme-aware ANSI palettes & key encoder
        ├── toolbar.rs        # Session toolbar, custom baud selector, framing bar, search bar & TX bar
        └── workspace.rs      # Top-level BaudWorkspace: frameless TitleBar & DockArea
```

---

## License

Licensed under the [Apache License 2.0](LICENSE).
