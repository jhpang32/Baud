# AGENTS.md — Baud Engineering Guide

## 1. Project Overview
**Baud** is a high-performance, low-memory, cross-platform multi-session serial port debugging workbench built with **Rust (Edition 2024)** and **GPUI (`gpui-kit`)**.
It targets real-world firmware, server, and embedded debugging workflows (BIOS/UEFI, EC, BMC, CPLD, Linux serial consoles), combining disk-backed high-throughput log streaming with an interactive VT100/ANSI terminal.

### Hard Performance Targets
- **Idle / light load RAM**: < 40 MB.
- **Sustained heavy load (1M+ lines / 100 MB+ log files)**: Memory growth must remain flat (bounded strictly by `Vec<u64>` line offsets + fixed viewport rows + bounded terminal scrollback).
- **UI responsiveness**: 60–120 FPS scrolling, searching, and typing even under continuous 921600 / 1.5M / 2M baud output.

---

## 2. Tech Stack & Key Dependencies
- **Language**: Rust (Edition 2024, stable toolchain `>= 1.100`)
- **UI Framework**: `gpui-kit 1.1` (re-exporting official `gpui 0.3`, `gpui-base 1.1`, `gpui-component 1.1`, and Lucide icons)
- **Serial I/O**: `serialport` (blocking I/O strictly on dedicated OS threads)
- **Async / Concurrency**: `async-channel` (bridging background OS threads to GPUI `cx.spawn`), `std::sync::mpsc` (UI -> worker TX/Break commands)
- **Log Storage & Search**: `memmap2` (read-only mmap for historical lines), `memchr` + `regex` (off-thread SIMD/DFA search)
- **Terminal Emulation**: `vte` (VT100/ANSI parser with bounded scrollback)
- **Platform Integration**: `windows-sys` (SetupAPI `SPDRP_FRIENDLYNAME` friendly COM names), `embed-resource` (Windows `.ico` resource ID `1` via `build.rs`), `objc2` / `objc2-app-kit` / `objc2-foundation` / `block2` (macOS HIG-padded Dock icon)

---

## 3. Repository Structure
```text
Baud/
├── .cargo/config.toml        # Windows MSVC linker stack size (/STACK:8388608)
├── AGENTS.md                 # Engineering rules & architecture guide
├── Cargo.toml
├── build.rs                  # Compiles assets/baud.rc into Windows resource ID 1
├── assets/                   # baud.png, baud-64.png, baud.ico, baud.rc
├── scripts/
│   └── bundle_macos.sh       # Packages signed target/release/Baud.app with HIG-padded Baud.icns
└── src/
    ├── main.rs               # Entry point: gpui_kit init, i18n, port_catalog, shortcuts, macOS menu/icon/window bounds
    ├── core/
    │   ├── mod.rs
    │   ├── log_store.rs      # Append-only BufWriter + Vec<u64> LineIndex + lazy memmap2 / seek_read reader
    │   ├── search.rs         # Background memchr/regex full & incremental scans returning Vec<usize> only
    │   ├── serial.rs         # Dedicated OS thread for physical serial read/write, Break, auto-reconnect & port enumeration
    │   ├── session.rs        # Session lifecycle tying LogStore + SharedTerminal + SerialWorkerHandle + metrics
    │   └── terminal.rs       # vte-based ANSI/VT100 screen emulator with capped scrollback (MAX_SCROLLBACK_ROWS)
    └── ui/
        ├── mod.rs
        ├── i18n.rs           # Zero-allocation static ZH / EN string table
        ├── log_view.rs       # Fixed-height uniform_list log row renderer + match highlighting
        ├── port_catalog.rs   # Single background hot-plug port poller + RAII PortLease exclusive port lock
        ├── session_panel.rs  # Dockable Panel: controls, Vim/Ctrl+F search, paging, TX bar, focus management
        ├── terminal_view.rs  # Fixed-height VT100 renderer, theme-aware ANSI 16-color palettes, key encoder
        ├── toolbar.rs        # Session toolbar, framing bar, search bar, resizable multi-line TX bar
        └── workspace.rs      # Top-level BaudWorkspace: unified TitleBar + DockArea
```

---

## 4. Architectural Invariants & Red Lines

### 4.1 Never Store Full Logs in RAM
- **FORBIDDEN**: Storing `Vec<String>` of all received serial lines in memory.
- **REQUIRED**:
  1. Serial worker appends raw incoming bytes directly to a timestamped `.log` file via `BufWriter` (`./logs/*.log` from CLI, or `~/Library/Logs/Baud/*.log` when launched as a macOS `.app` bundle).
  2. Maintain only an in-memory `Vec<u64>` byte-offset index (`LineIndex`) plus a soft-clear watermark (`view_start_line` so clearing the viewport never truncates disk data).
  3. UI reads **only** the visible viewport `Range<usize>` on demand via `memmap2` (remapped lazily every 64 KiB) or positional `seek_read`/`read_at` for the hot tail.
  4. Truncate single abnormally long newline-free rows when decoding for render (`MAX_RENDER_LINE_BYTES = 4096`) while preserving full raw bytes on disk.
  5. Keep `TerminalScreen` scrollback strictly capped (`MAX_SCROLLBACK_ROWS`) and store only matched line indices (`Vec<usize>`) in `SearchState`.

### 4.2 Strict Thread Isolation & UI Throttling
- **NEVER** perform blocking serial I/O, port enumeration, disk flush, or full-file regex search on the GPUI main thread.
- **Batch UI wakeups**: Accumulate incoming serial data and notify GPUI at most every **16ms–33ms** (currently 25ms / 64 KiB high watermark).
- **Exclusive port ownership**: Every active session must hold a `PortLease` from `PortCatalog` (released automatically on disconnect, error, or tab close) so two tabs never contend on the same physical port.

### 4.3 GPUI & `gpui-kit` Conventions
- Bootstrap with `gpui_kit::application().with_assets(gpui_kit::assets::Assets)` and `gpui_kit::init(cx)` / `gpui_kit::open_window(...)`.
- Own stateful interactive controls (`InputState`, `TextareaState`, `SelectState`) as `Entity<T>` on the parent view.
- Always use `uniform_list` with a **fixed row height** (`LOG_ROW_HEIGHT`, `TERM_ROW_HEIGHT`) for O(1) layout cost.
- Prefer `SharedString` over `String` for static labels, UI chrome, and visible row data.
- Call `cx.notify()` after mutating view state inside listeners or `cx.spawn` tasks.
- **Windows `TitleBar` click-through rule**: Interactive controls placed inside `gpui_component::TitleBar` (`WindowControlArea::Drag` / `HTCAPTION`) must sit inside a bubble-phase `.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())` wrapper so Windows `DefWindowProcW(WM_NCLBUTTONDOWN)` does not hijack button clicks into a window drag.
- **Windows debug stack size**: Keep `.cargo/config.toml` setting `-C link-arg=/STACK:8388608` on `windows` + `msvc` to prevent stack overflows in deeply nested GPUI debug builds.
- **Keyboard focus & shortcuts**:
  - Use `.capture_key_down(...)` when intercepting keys consumed by child inputs (`Esc`, `Ctrl+F`, `Alt+F`).
  - Defer focus handoffs (`cx.defer_in`) when mounting/unmounting viewports or transitioning from `/` / `?` so Windows `WM_CHAR` does not leak stray characters into newly focused inputs.
  - Keep terminal mode key passthrough clean (never steal `Ctrl+F` or other terminal control chords when `SessionViewMode::Terminal` is active).

### 4.4 Error Handling & Resilience
- Handle serial cable unplugs (`BrokenPipe`, `NotFound`, `UnexpectedEof`) gracefully with clear UI status and optional auto-reconnect.
- Do **not** silently loop on initial `PermissionDenied` (port held by another process); surface the error immediately and remain `Disconnected`.
- Use `anyhow::Result` in `core/` and present localized (`i18n.rs`, ZH + EN) user-facing messages in `ui/`.
- Keep all UI colors theme-aware (`cx.theme()` / Dark & Light ANSI palettes) — avoid hardcoding dark-only or light-only backgrounds.

---

## 5. Verification Checklist
Before completing any code change, run:
1. `cargo check` — verify clean compilation.
2. `cargo clippy --all-targets -- -D warnings` — zero warnings allowed.
3. `cargo test` — all unit tests passing (add/update unit tests for any new `core/` or `ui/` logic).
4. `cargo build` (and `cargo run` when modifying UI layout/interactions) — verify visual rendering, theme switching, and responsiveness.

---

## 6. Git Workflow Rules
- **Commit only with explicit permission**: Never run `git commit` unless the user explicitly allows or requests a commit.
- **Never push proactively**: Never run `git push` on your own — only push when the user explicitly instructs you to push (permission to commit does **not** imply permission to push).
