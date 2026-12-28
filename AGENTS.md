# AGENTS.md — Baud Engineering Guide

## 1. Project Overview
**Baud** is a high-performance, low-memory, cross-platform multi-session serial port debugging workbench built with **Rust (Edition 2024)** and **GPUI (`gpui-kit`)**.
It combines disk-backed high-throughput log streaming, a pure-wire HEX receive view, an interactive VT100/ANSI terminal, serial file transfers, and serial automation in a single lightweight native binary.

### Hard Performance Targets
- **Idle / light load RAM**: < 40 MB.
- **Sustained heavy load (1M+ lines / 100 MB+ log files)**: Memory growth must remain flat (bounded strictly by `Vec<u64>` line offsets + coalesced `RxSpan` table + fixed viewport rows + bounded terminal scrollback + capped search match vectors).
- **UI responsiveness**: 60–120 FPS scrolling, searching, and typing even under continuous 921600 / 1.5M / 2M baud output.

---

## 2. Tech Stack & Key Dependencies
- **Language**: Rust (Edition 2024, stable toolchain `>= 1.100`)
- **UI Framework**: `gpui-kit 1.2` (re-exporting official `gpui 0.3`, `gpui-base 1.2`, `gpui-component 1.2`, and Lucide icons)
- **Serial I/O**: `serialport` (blocking I/O strictly on dedicated OS threads)
- **Async / Concurrency**: `async-channel` (bridging background OS threads to GPUI `cx.spawn`), `std::sync::mpsc` (UI -> worker TX/Break/transfer/trigger commands)
- **Log Storage & Search**: `memmap2` (read-only mmap for historical lines & HEX slices), `memchr` + `regex` (off-thread SIMD/DFA line & HEX byte search)
- **Terminal Emulation**: `vte` (VT100/ANSI parser with bounded scrollback and alternate screen)
- **Config & Highlight Rules**: `serde` + `toml` + `chrono` (atomic `config.toml` persistence & hot-reloadable external TOML highlight profiles)
- **Self-Updater**: `reqwest` (`rustls-tls-native-roots`), `serde_json`, `semver`, `sha2`, `flate2` (rate-limit-free GitHub Releases 302 check, SHA-256 verification, pure-Rust `.zip`/`.tar.gz` & macOS `.dmg` extraction, atomic in-place replacement)
- **Platform Integration**: `windows-sys` (SetupAPI `SPDRP_FRIENDLYNAME` friendly COM names + `Win32_Devices_Communication` `SetupComm` / decoupled `SetCommTimeouts`), `embed-resource` (Windows `.ico` resource ID `1` via `build.rs`), `objc2` / `objc2-app-kit` / `objc2-foundation` / `block2` (macOS HIG-padded Dock icon)

---

## 3. Repository Structure
```text
Baud/
├── .cargo/config.toml              # Windows MSVC linker stack size (/STACK:8388608) & static CRT (+crt-static)
├── .github/workflows/
│   ├── ci.yml                      # Multi-OS CI (Linux x86_64/arm64, macOS, Windows): check, clippy -D warnings, test
│   └── release.yml                 # Tag-triggered 6-target Release CD (.dmg, .zip, -setup.exe, .tar.gz, .deb + SHA256SUMS.txt)
├── AGENTS.md                       # Engineering rules & architecture guide
├── Cargo.toml
├── build.rs                        # Windows icon resource ID 1 + macOS dev Mach-O Info.plist
├── assets/                         # baud.png, baud-64.png, baud.ico, baud.rc
├── scripts/
│   ├── baud.iss                    # Inno Setup 6 Windows installer script (x64 & arm64, per-user default, .log context menu, optional PATH)
│   ├── bundle_macos.sh             # Packages ad-hoc signed Baud.app & optional .dmg with HIG-padded Baud.icns
│   ├── package_deb.sh              # Packages Debian / Ubuntu / Raspberry Pi OS .deb (amd64 & arm64) with desktop entry & icons
│   ├── package_windows_installer.ps1 # Wraps ISCC.exe to build Windows x86_64/arm64 `-setup.exe` installers
│   ├── verify.sh                   # Local macOS/Linux verification script mirroring CI
│   └── verify.ps1                  # Local Windows PowerShell verification script mirroring CI
└── src/
    ├── main.rs                     # Entry point: startup .old cleanup, gpui_kit init, config_store, i18n, port_catalog, shortcuts, CLI log args, window bounds
    ├── core/
    │   ├── mod.rs
    │   ├── config.rs               # Atomic config.toml persistence (ports, bauds, fonts, log rotation, workspace layout, automation, updates)
    │   ├── highlight.rs            # Built-in default & external TOML syntax highlight profiles
    │   ├── log_store.rs            # Append-only BufWriter + auto log rotation + read-only offline indexer (`open_readonly`) + LineIndex + RxSpan + memmap2 + markers + export
    │   ├── search.rs               # Off-thread SIMD/regex Log/Terminal search (include & exclude filter) + streaming HEX/ASCII search & offset parser
    │   ├── serial.rs               # Dedicated OS thread serial I/O, SetupComm/timeouts, PacedPasteQueue, HEX CRC/checksum, DTR/RTS, Break, mock serial
    │   ├── session.rs              # Session lifecycle (live serial & read-only `.log` viewer) tying LogStore + SharedTerminal + SerialWorkerHandle + pure RX/TX metrics
    │   ├── terminal.rs             # vte-based ANSI/VT100 emulator (ITU TrueColor, italic/strikethrough, DA2, capped scrollback & alt screen)
    │   ├── transfer.rs             # XMODEM / XMODEM-1K / YMODEM streaming transfers & cooperative O(1)-RAM RawFileSender (Line & Chunk modes)
    │   ├── trigger.rs              # Real-time expect/auto-reply & watchdog alert trigger engine on the serial worker thread
    │   ├── updater.rs              # Rate-limit-free GitHub Releases update check, SHA-256 verification & cross-platform in-place replacement
    │   └── zmodem.rs               # Streaming CRC-32 ZMODEM auto-detect (`rz` / `sz`) & transfer protocol
    └── ui/
        ├── mod.rs
        ├── broadcast.rs            # Workspace-wide Broadcast TX state & target selector menu (Off / All / Selected)
        ├── config_store.rs         # Shared GPUI global config store & change-revision notifications
        ├── fonts.rs                # System font discovery, Nerd Font prioritization & global UI/Mono/Terminal font overrides
        ├── help_prefs_modal.rs     # Centered Shortcuts & Syntax Cheatsheet + Preferences + Software Update modal
        ├── hex_view.rs             # Fixed-height 16-byte HEX + ASCII row renderer with byte-class & search/jump highlights
        ├── i18n.rs                 # Zero-allocation static ZH / EN string table
        ├── log_view.rs             # Fixed-height uniform_list log row renderer + syntax/search/selection highlight merging
        ├── port_catalog.rs         # Single background hot-plug port poller + RAII PortLease exclusive port lock
        ├── quick_commands.rs       # Right-side drawer for Quick Commands, Timed Command Sequences & Auto-Triggers
        ├── terminal_view.rs        # Fixed-height VT100 renderer, theme-aware ANSI palettes, key encoder & paced paste chunker
        ├── toolbar.rs              # Responsive session & read-only log toolbars, framing/modem bar, Log/Term/HEX search & offset bar, marker/raw/TX bars
        ├── ui_tests.rs             # Headless GPUI UI integration tests (mock serial, splits, broadcast, fonts, updater, offline log viewer, close guard)
        ├── workspace.rs            # Top-level BaudWorkspace: unified TitleBar, DockArea, drag-and-drop/Cmd-O log opening, layout persistence, updater & close guard
        └── session_panel/
            ├── mod.rs              # SessionPanel struct, init, port/baud/profile lifecycle, connection loop, status bar, Panel/Render impls
            ├── selectors.rs        # PortSelectItem, BaudSelectItem/Value & custom baud context menu
            ├── selection.rs        # O(1)-RAM LogSelection (line, char, Vim Visual) & HexCopyMode
            ├── automation.rs       # Quick Commands CRUD/send, Command Sequence editor/runner, Auto-Trigger editor/handlers
            ├── tx_transfer.rs      # DTR/RTS controls, TX bar (send/checksum/history/repeat/break), Raw file send & X/Y/ZMODEM transfer UI
            ├── search_markers.rs   # Log/Term/HEX search orchestration, exclude filter, offset jump, timeline markers & filtered log export
            ├── viewports.rs        # Log/Terminal/HEX viewport rendering, copy/selection, Vim key handlers, font zoom & h-scroll
            └── helpers.rs          # Shortcut matchers, parsers, file-explorer reveal, formatting & unit tests
```

---

## 4. Architectural Invariants & Red Lines

### 4.1 Never Store Full Logs in RAM
- **FORBIDDEN**: Storing `Vec<String>` of all received serial lines or duplicate raw byte buffers in memory.
- **REQUIRED**:
  1. Serial worker appends raw incoming bytes directly to a timestamped `.log` file via `BufWriter` (`./logs/*.log` from CLI/portable, `%LOCALAPPDATA%\Baud\logs\*.log` in Windows installed builds, `~/Library/Logs/Baud/*.log` in macOS `.app` bundles, `$XDG_STATE_HOME/baud/logs/*.log` or `~/.local/share/baud/logs/*.log` in Linux `.deb` installs, or user-configured `log_dir`).
  2. Maintain only an in-memory `Vec<u64>` byte-offset index (`LineIndex`), a coalesced `RxSpan` table (mapping pure physical wire RX bytes into `.log` slices while skipping timestamps & `[TX]`/`[TRIG]`/`[XFER]`/`[MARK]` annotations), and soft-clear watermarks (`view_start_line` / `view_start_rx_byte`) so clearing the viewport never truncates disk data.
  3. UI reads **only** the visible viewport `Range<usize>` on demand via `memmap2` (remapped lazily every 64 KiB) or positional `seek_read`/`read_at` for the hot tail.
  4. Truncate single abnormally long newline-free rows when decoding for render (`MAX_RENDER_LINE_BYTES = 4096`) while preserving full raw bytes on disk.
  5. Keep `TerminalScreen` scrollback strictly capped (`MAX_SCROLLBACK_ROWS`), store only matched line indices (`Vec<usize>`) in `SearchState`, and stream HEX searches in bounded `256 KiB` chunks storing only matched byte offsets (`Vec<u64>`, capped at `MAX_HEX_MATCHES`).
  6. Offline historical `.log` opening (`LogStore::open_readonly`) must likewise stream-index in bounded `256 KiB` chunks on a background OS thread, reject all disk mutations (`read_only: true`), and be excluded from persisted `config.toml` serial workspace layouts.

### 4.2 Strict Thread Isolation, Win32 Serial Safety & UI Throttling
- **NEVER** perform blocking serial I/O, port enumeration, disk flush, file transfer, offline log indexing, or full-file search/export on the GPUI main thread.
- **Windows serial driver red line**: Configure `SetupComm(64 KiB)` and decoupled `SetCommTimeouts` (`ReadTotalTimeoutConstant = 10ms` with `MAXDWORD` interval return, `WriteTotalTimeoutConstant = 2000ms`) **once** when opening a COM port. **NEVER** call `port.flush()` (`FlushFileBuffers`) on routine TX / paste / raw-file writes or call `port.set_timeout(...)` inside the hot I/O loop — doing so can deadlock Windows USB-Serial drivers (`WCH CH34x`, `CP210x`, `usbser.sys`) under rapid full-duplex bursts.
- **Paced terminal paste**: Large / multi-line pastes must stream cooperatively on the serial worker thread (`PacedPasteQueue`), preserving FIFO ordering for subsequent keystrokes and always closing open `\x1b[200~` bracketed-paste sequences with `\x1b[201~` on `Ctrl+C` abort or queue cap.
- **Batch UI wakeups**: Accumulate incoming serial data and notify GPUI at most every **16ms–33ms** (currently 25ms / 64 KiB high watermark).
- **Exclusive port ownership**: Every active session must hold a `PortLease` from `PortCatalog` (released automatically on disconnect, error, or tab close) so two tabs never contend on the same physical port.

### 4.3 GPUI & `gpui-kit` Conventions
- Bootstrap with `gpui_kit::application().with_assets(gpui_kit::assets::Assets)` and `gpui_kit::init(cx)` / `gpui_kit::open_window(...)`.
- Own stateful interactive controls (`InputState`, `TextareaState`, `SelectState`) as `Entity<T>` on the parent view.
- Always use `uniform_list` with a **fixed row height** (`log_row_height`, `term_row_height`, `hex_row_height`) for O(1) layout cost.
- Prefer `SharedString` over `String` for static labels, UI chrome, and visible row data.
- Call `cx.notify()` after mutating view state inside listeners or `cx.spawn` tasks.
- **Windows `TitleBar` click-through rule**: Interactive controls placed inside `gpui_component::TitleBar` (`WindowControlArea::Drag` / `HTCAPTION`) must sit inside a bubble-phase `.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` wrapper so Windows `DefWindowProcW(WM_NCLBUTTONDOWN)` does not hijack button clicks into a window drag.
- **Windows debug stack size**: Keep `.cargo/config.toml` setting `-C link-arg=/STACK:8388608` on `windows` + `msvc` to prevent stack overflows in deeply nested GPUI debug builds.
- **Keyboard focus & shortcuts**:
  - Use `.capture_key_down(...)` when intercepting keys consumed by child inputs (`Esc`, `Ctrl+F`, `Ctrl+G`, `Alt+F`).
  - Defer focus handoffs (`cx.defer_in`) when mounting/unmounting viewports or transitioning from `/` / `?` so Windows `WM_CHAR` does not leak stray characters into newly focused inputs.
  - Keep terminal mode key passthrough clean (never steal `Ctrl+F`, `Ctrl+M`, `Ctrl+C`, `Tab`, etc. when `SessionViewMode::Terminal` is active).

### 4.4 Error Handling & Resilience
- Handle serial cable unplugs (`BrokenPipe`, `NotFound`, `UnexpectedEof`) gracefully with clear UI status and optional auto-reconnect.
- Do **not** silently loop on initial `PermissionDenied` (port held by another process); surface the error immediately and remain `Disconnected`.
- Guard closing tabs/windows with active serial capture or file transfer via an explicit confirmation modal (`PendingCloseConfirm`).
- Use `anyhow::Result` in `core/` and present localized (`i18n.rs`, ZH + EN) user-facing messages in `ui/`.
- Keep all UI colors theme-aware (`cx.theme()` / Dark & Light ANSI palettes) — avoid hardcoding dark-only or light-only backgrounds.

---

## 5. Verification Checklist
Before completing any code change, run:
1. `cargo check --locked --all-targets` — verify clean compilation.
2. `cargo clippy --locked --all-targets -- -D warnings` — zero warnings allowed.
3. `cargo test --locked` — all unit, mock-serial E2E, mock-HTTP updater, and headless GPUI UI tests passing (or run `./scripts/verify.sh` / `.\scripts\verify.ps1`).
4. `cargo build --locked` (and `cargo run` when modifying UI layout/interactions) — verify visual rendering, theme switching, and responsiveness.
5. For `LogStore` / `TerminalEmulator` / search hot-path changes, also run `cargo test --release --locked -- --ignored --nocapture` to verify 1M-line log & 500K-line terminal throughput and bounded memory.

---

## 6. Git Workflow Rules
- **Commit only with explicit permission**: Never run `git commit` unless the user explicitly allows or requests a commit.
- **Never push proactively**: Never run `git push` on your own — only push when the user explicitly instructs you to push (permission to commit does **not** imply permission to push).
