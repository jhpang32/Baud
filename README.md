<p align="center">
  <img src="assets/baud.png" width="108" height="108" alt="Baud icon" />
</p>

<h1 align="center">Baud</h1>

<p align="center">
  A fast, low-memory, cross-platform multi-session serial port debugging workbench built with <strong>Rust</strong> and <strong>GPUI (<code>gpui-kit</code>)</strong>.
</p>

<p align="center">
  English | <a href="README.zh-CN.md">简体中文</a>
</p>

<p align="center">
  <a href="https://github.com/jhpang32/Baud/actions/workflows/ci.yml">
    <img alt="CI" src="https://github.com/jhpang32/Baud/actions/workflows/ci.yml/badge.svg" />
  </a>
  <a href="https://github.com/jhpang32/Baud/releases">
    <img alt="Release" src="https://img.shields.io/github/v/release/jhpang32/Baud?include_prereleases&color=0ea5e9" />
  </a>
  <img alt="Rust" src="https://img.shields.io/badge/rust-2024_edition-f97316" />
  <img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-22c55e" />
</p>

---

## Features

- **Disk-Backed Log Storage, Auto Rotation & Flat Memory**: Incoming serial bytes stream directly to timestamped `.log` files via `BufWriter` on a dedicated OS thread (automatically including tab notes in filenames, with optional size-based `_part002.log` rotation configurable in Preferences). Only a `Vec<u64>` line-offset index and coalesced `RxSpan` table stay in RAM, with visible rows read on demand via `memmap2` so memory remains flat across millions of lines and 100 MB+ captures.
- **Offline Read-Only `.log` Viewer & Drag-and-Drop**: Open historical `.log` files directly without connecting a serial port via **drag-and-drop** onto the window, **`Cmd+O` / `Ctrl+O`** (or macOS `File -> Open Log File…`), or CLI arguments (`baud path/to/capture.log`). Files are indexed off-thread in streaming 256 KiB chunks with zero mutation on disk, supporting `Log | HEX` switching, regex search/filter/exclude/export, syntax highlighting, timestamp modes, historical marker detection (`[` / `]`), and one-click reload when appended externally.
- **High-FPS Virtualized Rendering**: Fixed-height GPUI `uniform_list` rows with 25ms batched UI wakeups, dynamic font zoom (`Ctrl+Plus` / `Ctrl+Minus` / `Ctrl+0` / `Ctrl+Wheel`), and horizontal scrolling for extra-long lines (`Shift+Wheel`, trackpad swipe, or `h` / `l`).
- **Multi-Tab, Split-Pane Persistence & Close Guard**: Built on `DockArea` with concurrent serial tabs, per-pane `+` tab creation (`Cmd+T` / `Ctrl+T`), right-click custom tab notes, drag-to-split horizontal/vertical panes, persistent split-pane/tab workspace restore, pane zoom, and confirmation prompts when closing or restarting with active capture or file transfers.
- **Port Discovery, Hardware Signals & Custom Baud Rates**:
  - Background hot-plug port polling with Device Manager style friendly names and natural sorting on Windows (e.g. `USB-Enhanced-SERIAL-A CH344 (COM4)`), and clean `/dev/cu.*` USB-UART filtering on macOS.
  - Exclusive in-app port ownership (`In Use` badge, automatic next-free-port selection) plus clear busy-port errors.
  - Preset baud rates (`9600`–`2000000`) plus **Custom…** baud rates (`110`–`20000000`) with right-click deletion.
  - Full UART framing (`5/6/7/8`, `None/Even/Odd`, `1/2`, `None/RTS-CTS/XON-XOFF`), manual **DTR / RTS** control, live **CTS / DSR / DCD / RI** modem status indicators, pure wire **RX / TX** byte counters (click to reset), and optional auto-reconnect on cable unplug.
- **Log Mode: Custom Highlighting, Include/Exclude Filter, Export & Timeline Markers**:
  - Built-in default error/warning highlight rules plus user-extensible external TOML profiles in `highlights/` with one-click reload.
  - Switchable timestamp modes: **Absolute** (`HH:MM:SS.mmm`), **Relative Δt** (line-to-line elapsed latency with slow-gap coloring), and **Off**; ANSI escapes and inline `\r`/backspace edits are cleaned automatically in Log view while keeping raw bytes intact on disk.
  - Off-thread `memchr` SIMD and `regex` full/incremental search across rotated log parts, case sensitivity (`Aa`), match-only **Include** & inverted **Exclude** filter views (`Alt+F`), one-click streaming export of filtered lines, and Vim navigation (`/` `?` `n` `N` `v` `j`/`k` `gg`/`G` `Ctrl+D`/`Ctrl+U` `y` `Esc`).
  - **Timeline Markers**: Insert numbered timestamped markers online or offline (`Ctrl+M` quick mark, `Ctrl+Shift+M` with note) and jump between markers with `[` and `]`.
- **HEX Receive View: Byte Search, Offset Jump & Vim Mode**:
  - Reconstructs 100% pure physical wire RX bytes from disk (excluding timestamps and `[TX]`/`[MARK]` annotations) into a virtualized 16-byte HEX + ASCII view with byte-class coloring.
  - Off-thread streaming **HEX** byte search (supporting `??` single-byte wildcards like `AA ?? 55`) and **ASCII** byte search across span/row/part boundaries, plus **`Ctrl+G`** offset jump (hex default `0x1A0`/`1A0`, decimal `#1024`, percentage `50%`, relative `+0x20`/`-10`) with dual-column byte highlighting.
  - Full Vim workflow (`/` `?` `Enter` `n` `N` `j`/`k` `gg`/`G` `Ctrl+D`/`Ctrl+U` `v` `y` raw HEX / `Y` formatted dump).
- **Interactive VT100 / ANSI Terminal Mode**:
  - `vte`-based emulator with capped scrollback, alternate screen (`vim`, `htop`, `less`), CJK width-2 wide-character grid alignment, native OS IME composition input (with cursor-tracking candidate popup and inline preedit preview), theme-aware 16/256/TrueColor (including ITU colon SGR, italic & strikethrough) palettes, dynamic grid sizing with one-click remote `stty` sync, terminal search (`Ctrl+Shift+F`), and `Ctrl+Shift+C` / `Ctrl+Insert` copy.
  - **Paced Multi-Line Paste** (`Ctrl+Shift+V` / `Shift+Insert`): Automatically chunks large/multi-line pastes with FIFO-safe pacing to avoid UART RX overrun on 3-wire serial links, supports immediate `Ctrl+C` paste abort, and preserves bracketed-paste closure.
- **Transmit Bar, Broadcast TX, HEX Checksums, Sequences & Auto-Triggers**:
  - Bottom **TX** bar (``Ctrl+` ``): ASCII (`CRLF`/`LF`/`CR`/`None`) and HEX send with optional automatic **CRC / Checksum** appending (Modbus RTU CRC-16, CCITT/XMODEM, CRC-32, SUM8, XOR8), resizable multi-line editor, local TX echo, 50-entry send history, periodic cyclic send, and 250ms hardware UART Break.
  - **Multi-Tab Broadcast TX** (`Cmd+Shift+B` / `Ctrl+Shift+B`): Broadcast TX bar payloads, Quick Commands, or live Terminal keystrokes simultaneously to all connected tabs or a selected subset.
  - Right-side **Quick Commands** drawer (`Ctrl+Shift+K`): reusable commands, timed multi-step **Command Sequences** (per-step delay & loop), and real-time **Auto-Triggers** (expect/auto-reply with delay/cooldown/one-shot & watchdog alert banner).
- **Serial File Transfer (ZMODEM / YMODEM / XMODEM / Raw Paced Send)**:
  - Automatic ZMODEM detection (`rz` / `sz <file>`) with native file/folder picker and streaming CRC-32.
  - Manual **YMODEM** (`rb` / `sb` / `loady`), **XMODEM-1K / XMODEM-128** (`rx` / `sx` / `loadx`), and non-blocking **Raw File Send** in **Line** mode (configurable EOL, per-line delay, auto UTF-8 BOM strip) or **Chunk** binary mode.
- **Preferences, Fonts, Persistence & In-App Self-Updater**:
  - Built-in **Shortcuts & Syntax Cheatsheet** (`F1`) and **Preferences** modal (`Cmd+,` / `Ctrl+,`) to configure language (EN / ZH), theme (Dark / Light), font size, dedicated **Global UI / Monospace / Terminal Nerd Fonts**, log directory, auto log rotation, and software updates.
  - **Rate-Limit-Free In-App Self-Updater**: Checks GitHub Releases via HTTP 302 redirect (bypassing unauthenticated API rate limits), streams downloads with live progress & cancel, verifies `SHA256SUMS.txt`, atomically replaces the installed binary (or `Baud.app` on macOS), and safely relaunches.
  - Atomic `config.toml` persistence (portable next to the executable if present, or OS config directory), frameless title bar, statically linked Windows `Baud.exe` with embedded icon and version metadata, and macOS `Baud.app` with native menu bar and HIG-padded Dock icon.

---

## Download & Install

Prebuilt binaries for **macOS (Apple Silicon & Intel)**, **Windows (x86_64 & ARM64 — `-setup.exe` installer + portable `.zip`)**, and **Linux (x86_64 & ARM64 — `.deb` + `.tar.gz`, built on `glibc 2.35` for Ubuntu 22.04+, Debian 12+, and 64-bit Raspberry Pi OS)** are available on the [GitHub Releases](https://github.com/jhpang32/Baud/releases) page.

> **Windows installer vs portable**:
> - **Setup Installer (`Baud-*-windows-x86_64-setup.exe` / `windows-arm64-setup.exe`)**: Defaults to per-user install (`%LOCALAPPDATA%\Programs\Baud`, no UAC admin prompt, supports in-app self-updates; All Users install also selectable in the wizard) with Start Menu / optional Desktop shortcuts, `.log` right-click **Open with Baud**, and optional `PATH` registration. Installed builds save logs to `%LOCALAPPDATA%\Baud\logs` and highlight profiles to `%APPDATA%\Baud\highlights`.
> - **Portable (`.zip`)**: Extract and run `Baud.exe` directly (statically linked CRT; no VC++ Redistributable required). Logs default to `./logs`.

> **macOS first-launch note**: The macOS `.dmg` bundle is currently ad-hoc signed (not Apple notarized). After dragging `Baud.app` into `/Applications`, run the following command once in Terminal to clear the Gatekeeper quarantine attribute before opening:
>
> ```bash
> xattr -cr /Applications/Baud.app
> ```

> **Linux (Ubuntu / Debian / Raspberry Pi OS) `.deb` install**:
>
> ```bash
> # x86_64
> sudo apt install ./Baud-*-linux-x86_64.deb
> # ARM64 (Raspberry Pi 4 / 5 64-bit, etc.)
> sudo apt install ./Baud-*-linux-arm64.deb
> ```
>
> This automatically installs runtime libraries (`libudev`, `vulkan`, `xkbcommon`, `fontconfig`), registers the desktop launcher icon, and recommends `mesa-vulkan-drivers` (hardware `v3dv` Vulkan on Pi 4/5 or software `lavapipe` fallback in VMs). Portable `.tar.gz` archives are also published for Arch / Fedora and in-app self-updates.

---

## Build & Run

### Prerequisites

- **Rust toolchain**: Stable Rust supporting Edition 2024 (`>= 1.100`, required by `gpui-kit 1.2`)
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
  libx11-dev \
  libx11-xcb-dev \
  libxkbcommon-dev \
  libxkbcommon-x11-dev \
  libxcb1-dev \
  libxcb-shape0-dev \
  libxcb-xfixes0-dev \
  libxcb-render0-dev \
  libxcb-present-dev \
  libxcb-shm0-dev \
  libxcb-randr0-dev \
  libxcb-xkb-dev \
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
- Windows: `target/release/Baud.exe` (single self-contained executable with embedded icon & version metadata; 8 MB main-thread stack configured in `.cargo/config.toml`)
- Linux: `target/release/Baud` (installed as `/usr/bin/baud` by `.deb` and packaged as `baud` in `.tar.gz`)
- macOS `.app` bundle (recommended so launching from Finder/Spotlight opens the GUI directly without spawning Terminal.app):

```bash
./scripts/bundle_macos.sh
# Outputs target/release/Baud.app
# Optional: cp -R target/release/Baud.app /Applications/
```

### Checks, Tests & Benchmarks

```bash
# Full local verification (mirrors GitHub Actions CI)
./scripts/verify.sh        # macOS / Linux
.\scripts\verify.ps1       # Windows PowerShell

# Or run individually:
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

# Heavy 1M-line LogStore & 500K-line Terminal throughput / memory stress benchmarks:
cargo test --release --locked -- --ignored --nocapture
```

---

## Usage

### 1. Connecting, Multi-Pane & Log Storage
1. Plug in a USB-UART device; Baud polls ports automatically (or click refresh to scan immediately).
2. Choose a port and baud rate (default `115200`). Select **Custom…** at the bottom of the baud dropdown to add non-standard rates, or right-click a custom rate to delete it.
3. Click the framing button (e.g. `8N1`) to configure framing, toggle **DTR / RTS**, or monitor **CTS / DSR / DCD / RI**.
4. Click **Connect** to capture to `logs/[note_]<port>_<timestamp>.log` (or `%LOCALAPPDATA%\Baud\logs` in Windows installed builds, `~/Library/Logs/Baud/` in macOS `Baud.app`, and `$XDG_STATE_HOME/baud/logs` / `~/.local/share/baud/logs` for Linux `.deb` installs). Click the folder icon to reveal the active `.log` file; change or reset the default log directory and auto-rotation in **Preferences**.
5. Click `+` on any tab bar (or `Cmd+T` / `Ctrl+T`) for more sessions, right-click tabs to set a device note, and drag tabs to split panes.

### 2. Log, Terminal, HEX Views & Offline `.log` Inspection
- Switch freely between **Log**, **Term**, and **HEX** in the toolbar—all three share the same live serial session and disk `.log` file.
- **Log**: Use `Ctrl+F` / `/` / `?` to search, `Alt+F` / `Alt+Shift+F` to include/exclude filter, **Export** to save filtered lines, `Ctrl+M` / `Ctrl+Shift+M` to insert timeline markers (`[` / `]` to jump), and click the highlight icon to switch or reload external TOML rules from `highlights/`.
- **Term**: Type directly into Linux/U-Boot/UEFI consoles, click the `cols×rows Sync` badge to send `stty rows R cols C`, and paste large scripts safely with `Ctrl+Shift+V` / `Shift+Insert` (`Ctrl+C` aborts remaining paste chunks).
- **HEX**: Press `Ctrl+F` / `/` / `?` to search HEX byte patterns (e.g. `AA ?? 55`) or switch to `ASCII`, and press `Ctrl+G` (or click `OFFSET`) to jump to hex (`1A0`), decimal (`#416`), percentage (`50%`), or relative (`+0x20`) offsets.
- **Offline `.log` Viewer**: Drag and drop `.log` files onto the window, press `Cmd+O` / `Ctrl+O` (or macOS `File -> Open Log File…`), or launch `baud path/to/capture.log` to inspect historical captures in a read-only `Log | HEX` tab (use the toolbar reload button if the file is appended externally).

### 3. Transmit Bar, Automation & File Transfers
- Toggle **TX** (``Ctrl+` ``) for single/multi-line ASCII or HEX sends, cyclic repeat, send history, and UART Break.
- Toggle **Cmds** (`Ctrl+Shift+K`) to manage Quick Commands, timed Command Sequences, and real-time Auto-Triggers.
- Use **Transfer** for YMODEM / XMODEM / Raw File Paced Send, or simply run `rz` / `sz <file>` in a remote shell for automatic ZMODEM transfer.

---

## Keyboard Shortcuts

### General
| Shortcut | Action |
| :--- | :--- |
| `F1` | Open / close the built-in Shortcuts & Syntax cheatsheet modal |
| `Cmd+,` / `Ctrl+,` | Open / close the Preferences & Software Update modal |
| `Cmd+Shift+B` / `Ctrl+Shift+B` | Quick-toggle workspace-wide Broadcast TX |
| `Cmd+T` / `Ctrl+T` | Open a new serial tab in the active pane (`Ctrl+T` passes through in Terminal mode on Windows/Linux) |
| `Cmd+O` / `Ctrl+O` | Open historical `.log` file(s) in a read-only viewer tab (`Ctrl+O` passes through in Terminal mode on Windows/Linux) |
| ``Ctrl+` `` | Toggle the bottom TX bar |
| `Cmd+Shift+K` / `Ctrl+Shift+K` | Toggle the right-side Quick Commands / Sequences / Triggers drawer |
| `Cmd+Plus` / `Minus` / `0` (`Ctrl+...` on Win/Linux, or `Cmd`/`Ctrl+Wheel`) | Zoom Log / Terminal / HEX font size in / out / reset |
| `Cmd+W` / `Ctrl+W` | Close active tab (with confirmation if connected/transferring; passes through in Terminal mode on Windows/Linux) |
| `Cmd+Shift+W` / `Cmd+Q` / `Cmd+H` / `Cmd+M` | Close window / Quit / Hide / Minimize (macOS) |

### Log Mode
| Shortcut | Action |
| :--- | :--- |
| `/` / `?` | Start forward / backward Vim search (pauses auto-follow, enables regex) |
| `Cmd+F` / `Ctrl+F` | Open and focus the search bar |
| `Enter` / `Shift+Enter` | Confirm search / jump to next or previous match |
| `n` / `N` | Jump to next / reverse match |
| `Option+F` / `Alt+F`, `Option+Shift+F` / `Alt+Shift+F` | Toggle Include filter view (matching lines only) / Exclude filter view (hide matching lines) |
| `Ctrl+M` / `Cmd+Shift+M` (`Ctrl+Shift+M`) | Insert quick timeline marker / open annotated marker note bar |
| `[` / `]` | Jump to previous / next timeline marker |
| `v` / `V` | Toggle Vim Visual line selection mode (`o` swaps ends) |
| `j` / `k` / `↑` / `↓` | Move cursor / scroll line by line |
| `h` / `l` / `←` / `→` / `0` / `$` / `Shift+Wheel` | Scroll long log lines horizontally |
| `Ctrl+D` / `Ctrl+U` / `PgUp` / `PgDn` | Half-page / full-page scroll |
| `gg` / `G` / `Home` / `End` | Jump to top / bottom (`End` resumes auto-follow) |
| `y` / `yy` / `Cmd+C` / `Ctrl+C` / `Ctrl+Shift+C` | Copy selected lines/characters to clipboard |
| `Cmd+A` / `Ctrl+A` | Select all displayed lines |
| `Esc` | Clear selection/Visual mode, or close search & reset highlights/filter |

### HEX Mode
| Shortcut | Action |
| :--- | :--- |
| `/` / `?` / `Cmd+F` / `Ctrl+F` | Open HEX/ASCII byte search bar (`Enter` jumps and returns focus to HEX viewport) |
| `Cmd+G` / `Ctrl+G` | Open and focus the Offset Jump input (`1A0`, `0x1A0`, `#1024`, `50%`, `+0x20`) |
| `n` / `N` | Step to next / reverse byte match |
| `j` / `k` / `gg` / `G` / `Ctrl+D` / `Ctrl+U` | Vim row navigation and half-page scroll |
| `v` / `V` / `o` | Vim Visual multi-row HEX selection |
| `Cmd+A` / `Ctrl+A` | Select all HEX rows |
| `y` / `yy` / `Cmd+C` / `Ctrl+C` | Copy selected rows as raw HEX bytes |
| `Y` (`Shift+Y`) | Copy selected rows as formatted `OFFSET  HEX  |ASCII|` dump |
| `Ctrl+M` / `Cmd+Shift+M` (`Ctrl+Shift+M`) | Insert quick / annotated timeline marker |
| `Esc` | Clear selection/Visual mode, close search bar, or clear jump highlight |

### TX Bar
| Shortcut | Action |
| :--- | :--- |
| `Enter` | Send immediately in compact single-line mode (newline in multi-line mode) |
| `Shift+Enter` | Expand compact TX bar to multi-line and insert newline |
| `Ctrl+Enter` / `Cmd+Enter` | Send immediately in both single-line and multi-line modes |

### Terminal Mode
| Shortcut | Action |
| :--- | :--- |
| `Ctrl+A` – `Ctrl+Z` | Send standard ASCII control codes (`Ctrl+C` also aborts any in-flight paced paste) |
| `Arrows` / `Home` / `End` / `PgUp` / `PgDn` / `Tab` / `F1`–`F12` / `Esc` | Send standard VT100/ANSI/xterm escape sequences |
| `Ctrl+Shift+F` / `Cmd+F` | Open and focus terminal search bar |
| `Ctrl+Shift+V` / `Shift+Insert` / `Cmd+V` | Paced FIFO-safe clipboard paste to serial port |
| `Ctrl+Shift+C` / `Ctrl+Insert` / `Cmd+C` | Copy selected terminal text or visible screen |
| `Ctrl+Shift+M` / `Cmd+Shift+M` | Insert quick timeline marker without stealing `Ctrl+M` (`CR`) |

---

## Project Structure

```text
Baud/
├── .cargo/config.toml              # Windows MSVC 8 MB main-thread stack & static CRT (+crt-static)
├── .github/workflows/
│   ├── ci.yml                      # Multi-OS CI (Linux x86_64/arm64, macOS, Windows): check, clippy -D warnings, test
│   └── release.yml                 # Tag-triggered 6-target Release CD (.dmg, .zip, -setup.exe, .tar.gz, .deb + SHA256SUMS.txt)
├── AGENTS.md                       # Architecture invariants & engineering guide
├── assets/                         # Application icons (baud.png, baud-64.png, baud.ico, baud.rc)
├── build.rs                        # Embeds Windows icon resource ID 1 & macOS dev Mach-O Info.plist
├── scripts/
│   ├── baud.iss                    # Inno Setup 6 Windows installer script (x64 & arm64, per-user default, .log context menu, PATH)
│   ├── bundle_macos.sh             # Packages ad-hoc signed Baud.app & optional .dmg with HIG-padded Baud.icns
│   ├── package_deb.sh              # Packages Debian / Ubuntu / Raspberry Pi OS .deb (amd64 & arm64) with desktop icon
│   ├── package_windows_installer.ps1 # Wraps ISCC.exe to build Windows x86_64/arm64 `-setup.exe` installers
│   ├── verify.sh                   # Local macOS / Linux verification script mirroring CI
│   └── verify.ps1                  # Local Windows PowerShell verification script mirroring CI
├── Cargo.toml
└── src/
    ├── main.rs                     # Entry point: .old cleanup, gpui-kit init, config, i18n, port catalog, shortcuts, CLI log args
    ├── core/
    │   ├── config.rs               # Atomic config.toml persistence (ports, bauds, fonts, log rotation, workspace layout, automation, updates)
    │   ├── highlight.rs            # Built-in & external TOML syntax highlight profiles
    │   ├── log_store.rs            # Append-only disk log, auto rotation, read-only offline indexer, LineIndex + RxSpan + memmap2, markers/export
    │   ├── search.rs               # Off-thread SIMD/regex Log/Term search (include & exclude) + streaming HEX/ASCII byte search & offset parser
    │   ├── serial.rs               # Dedicated OS thread serial I/O, paced paste queue, HEX CRC/checksum, DTR/RTS, Break, mock serial
    │   ├── session.rs              # Session lifecycle (live serial & read-only log viewer), TX/RX coordination & pure wire counters/metrics
    │   ├── terminal.rs             # vte-based VT100/ANSI emulator with bounded scrollback & alt screen
    │   ├── transfer.rs             # XMODEM / YMODEM transfers & cooperative O(1)-RAM raw file sender
    │   ├── trigger.rs              # Real-time expect/auto-reply & watchdog alert engine
    │   ├── updater.rs              # Rate-limit-free GitHub Releases 302 update check, SHA-256 verification & in-place replacement
    │   └── zmodem.rs               # Streaming CRC-32 ZMODEM auto-detection & transfer
    └── ui/
        ├── broadcast.rs            # Workspace-wide Broadcast TX state & target selector menu (Off / All / Selected)
        ├── config_store.rs         # Shared GPUI global config store & change-revision notifications
        ├── fonts.rs                # System font discovery, Nerd Font prioritization & global UI/Mono/Terminal font overrides
        ├── help_prefs_modal.rs     # Centered Shortcuts & Syntax Cheatsheet + Preferences + Software Update modal
        ├── hex_view.rs             # Fixed-height 16-byte HEX + ASCII renderer with per-byte highlights
        ├── i18n.rs                 # Zero-allocation EN / ZH string table
        ├── log_view.rs             # Fixed-height log row renderer, syntax/search/selection highlights
        ├── port_catalog.rs         # Background hot-plug port poller & RAII exclusive port lease
        ├── quick_commands.rs       # Quick Commands, Timed Sequences & Auto-Triggers drawer
        ├── terminal_view.rs        # Fixed-height VT100 view, theme-aware ANSI palettes, key encoder & paste chunker
        ├── toolbar.rs              # Responsive session & read-only log toolbars, framing/modem, search/offset, marker/raw/TX bars
        ├── ui_tests.rs             # Headless GPUI UI integration tests (mock serial, splits, broadcast, fonts, updater, offline log viewer)
        ├── workspace.rs            # Top-level BaudWorkspace: frameless TitleBar, DockArea, drag-and-drop log opening, updater & close guard
        └── session_panel/          # Modular dockable session panel (mod, selectors, selection, automation, tx_transfer, search_markers, viewports, helpers)
```

---

## License

Licensed under the [Apache License 2.0](LICENSE).
