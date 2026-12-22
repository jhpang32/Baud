<p align="center">
  <img src="assets/baud.png" width="108" height="108" alt="Baud icon" />
</p>

<h1 align="center">Baud</h1>

<p align="center">
  基于 <strong>Rust</strong> 与 <strong>GPUI (<code>gpui-kit</code>)</strong> 构建的高性能、低内存、跨平台多通道串口调试工具。
</p>

<p align="center">
  <a href="README.md">English</a> | 简体中文
</p>

<p align="center">
  <img alt="Version" src="https://img.shields.io/badge/version-0.0.1-0ea5e9" />
  <img alt="Rust" src="https://img.shields.io/badge/rust-2024_edition-f97316" />
  <img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-22c55e" />
</p>

---

## 功能特性

- **磁盘落盘 + 平稳内存**：串口原始字节在独立 OS 线程通过 `BufWriter` 直接写入带时间戳的 `.log` 文件；内存中仅保存行偏移索引（`Vec<u64>`），可见区域通过 `memmap2` 按需读取，百万行日志下内存占用依然平稳。
- **高帧率虚拟滚动**：基于 GPUI `uniform_list` 固定行高与 25ms 批量 UI 刷新节流，在持续高波特率输出下仍保持流畅滚动、搜索与输入。
- **多标签与自由分屏**：内置 `DockArea`，支持单窗口多会话标签页、每个分屏独立的 `+` 新建标签按钮（`Cmd+T` / `Ctrl+T`）、右键标签自定义备注、拖拽左右/上下分屏，以及分屏下的单窗格放大查看。
- **串口发现、独占保护与自定义波特率**：
  - 后台自动监听 USB-UART 热插拔：Windows 下按设备管理器风格显示友好名称并自然排序（如 `USB-Enhanced-SERIAL-A CH344 (COM4)`）；macOS 下自动过滤蓝牙虚拟串口、内置 `debug-console` 及重复的 `/dev/tty.*` 拨入节点，仅保留干净的 `/dev/cu.*` USB 串口设备。
  - 应用内强制串口独占保护（已占用串口显示 `占用` 标记，新建标签自动选择下一个空闲串口）；当串口被其他程序占用时直接给出错误横幅提示。
  - 支持常见预设波特率（`9600`–`2000000`），并可在波特率下拉框最底部的 **新增…** 中输入任意自定义波特率（`110`–`20000000`）。
  - 完整 UART 帧参数配置（数据位 `5/6/7/8`、校验位 `None/Even/Odd`、停止位 `1/2`、流控 `None/RTS-CTS/XON-XOFF`）及拔线自动重连开关。
- **日志高亮、搜索与过滤**：
  - 自动对常见固件/启动/系统日志中的错误（Error）与警告（Warning）行进行语法高亮。
  - 后台线程执行 `memchr` SIMD / `regex` 全量与增量搜索，支持区分大小写、正则、仅看命中行的过滤视图（`Alt+F`），以及 Vim 风格 `/`、`?`、`n`、`N`、`Esc` 导航。搜索栏默认隐藏，按需触发。
- **日志选择与复制**：
  - 支持字符级行内与跨行鼠标拖拽选择、`Shift+Click` 扩展选区、右键菜单（复制 / 复制含时间戳 / 全选 / 取消选择），以及 `Ctrl+C` / `Ctrl+A` 快捷键。
  - 支持 Vim Visual 模式（`v` / `V`、`j`/`k`、`gg`/`G`、`Ctrl+D`/`Ctrl+U`、`o`、`y`），并可在 Visual 模式下结合 `/` / `?` / `n` / `N` 搜索跳转扩展选区。
- **发送栏（TX Bar）**：
  - 默认隐藏，可通过工具栏 **发送** 按钮或 ``Ctrl+` `` 开关。
  - 支持 ASCII（可切换 `CRLF` / `LF` / `CR` / `None` 行尾符）与 HEX 发送、拖拽拉高多行输入、本地回显、发送历史记录以及 250ms 硬件 UART Break 信号。
- **串口文件传输（ZMODEM / YMODEM / XMODEM）**：
  - **ZMODEM 自动触发**：在远端 Linux 终端直接输入 `rz` 或 `sz <文件>`，Baud 自动检测握手并弹出系统原生文件/目录选择框（CRC-32 流式传输，弹窗取消自动中止远端）。
  - 工具栏 **传文件** 菜单支持手动发起 **YMODEM**（`rb` / `sb` / U-Boot `loady`）与 **XMODEM-1K / XMODEM-128**（`rx` / `sx` / BusyBox `rx` / U-Boot `loadx`），提供实时进度条、速率、重试计数与接收文件一键定位。
- **VT100 / ANSI 交互终端模式**：
  - 基于 `vte` 的终端模拟器，内置有界回滚缓冲、跟随深/浅色主题的 16/256/TrueColor 配色、键盘透传、粘贴（`Ctrl+Shift+V`）、复制当前屏幕（`Ctrl+Shift+C`）及终端搜索（`Ctrl+Shift+F`）。
  - 终端模式下原始串口数据仍同步落盘至 `.log`，可随时一键切换回「日志模式」进行全文检索。
- **跨平台桌面体验**：
  - 无边框一体化标题栏、深/浅色主题切换、英文（默认）/ 简体中文实时切换、一键在系统文件管理器中定位并选中当前 `.log` 文件。
  - Windows 发布版无控制台黑窗并内嵌应用图标；macOS 支持独立 `.app` 应用包（`Baud.app`）、原生菜单栏、Apple HIG 规范 Dock 图标、启动自动置顶并铺满可见桌面，以及 `Cmd+T` / `Cmd+W` / `Cmd+Shift+W` / `Cmd+Q` / `Cmd+H` / `Cmd+M` 快捷键。

---

## 编译与运行

### 环境要求

- **Rust 工具链**：最新 Stable（支持 Rust Edition 2024，要求 `>= 1.100`，由 `gpui-kit 1.1` 依赖要求）
- **Windows**：已安装 Visual Studio Build Tools（含 **C++ 桌面开发** 与 **Windows SDK**，提供 `link.exe` 和 `rc.exe`）
- **macOS**：已安装 Xcode Command Line Tools（`xcode-select --install`）
- **Linux（Ubuntu / Debian）**：需安装 `serialport`（`libudev`）与 GPUI（`fontconfig`、`freetype`、`xkbcommon`、`xcb`、`wayland`、`vulkan`）所需的系统开发库：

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

> **Linux 运行提示**：
> - **串口权限**：将当前用户加入串口组（Ubuntu/Debian 为 `dialout`，Arch 为 `uucp`）：`sudo usermod -aG dialout $USER`，重新登录后生效。
> - **虚拟机 / 无独显环境**：若运行时提示找不到 Vulkan GPU，安装 `mesa-vulkan-drivers`（提供软件渲染 `lavapipe`）即可。

### 从源码运行

```bash
git clone https://github.com/jhpang32/Baud.git
cd Baud

# 开发模式运行
cargo run
```

### 构建 Release 发布版

```bash
cargo build --release
```

编译产物路径：
- Windows：`target/release/baud.exe`（自动内嵌多分辨率图标，`.cargo/config.toml` 已配置 8 MB 主线程栈大小）
- Linux：`target/release/baud`
- macOS `.app` 应用包（推荐，Finder / 聚焦搜索直接双击启动图形界面，不弹出终端窗口）：

```bash
./scripts/bundle_macos.sh
# 生成 target/release/Baud.app
# 可选安装到应用程序目录：cp -R target/release/Baud.app /Applications/
```

### 代码检查与测试

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

---

## 使用指南

### 1. 连接串口与多通道分屏
1. 插入 USB-UART 串口设备，Baud 会自动刷新串口列表（也可点击刷新按钮手动扫描）。
2. 选择目标串口与波特率（默认 `115200`）；如需自定义波特率，展开波特率下拉列表并点击最底部的 **新增波特率…**，输入数值后按 `Enter` 确认。
3. 点击工具栏上的帧参数按钮（如 `8N1`）可配置数据位 / 校验位 / 停止位 / 流控。
4. 点击 **连接** 开始采集，日志自动写入 `logs/<端口>_<时间戳>.log`（通过 macOS `Baud.app` 启动时自动写入 `~/Library/Logs/Baud/<端口>_<时间戳>.log`）。
5. 点击标签栏右侧的 `+` 按钮（或按 `Cmd+T` / `Ctrl+T`）创建更多会话，右键标签可添加设备备注，直接拖拽标签即可左右或上下分屏；点击工具栏中的 **文件夹图标** 可在文件管理器中直接定位当前 `.log` 文件。

### 2. 日志模式：搜索、过滤与复制
- 默认开启自动滚底跟随；向上滚动或进入搜索时自动暂停，滚回底部、按 `End` 或点击跟随按钮恢复。
- 搜索栏默认隐藏，可通过搜索按钮、`Ctrl+F`、`/` 或 `?` 打开；支持大小写敏感（`Aa`）、正则（`.*`）与仅看匹配行（`Alt+F`）。
- 支持鼠标拖拽、`Shift+Click` 或按 `v` 进入 Vim Visual 模式选行，按 `Ctrl+C`、`y` 或右键菜单复制。

### 3. 发送栏（ASCII / HEX / Break）
- 默认隐藏，点击 **发送** 或按 ``Ctrl+` `` 开关。
- **ASCII 模式**：支持切换追加 `CRLF` / `LF` / `CR` / `None`，单行直接 `Enter` 发送，多行使用 `Ctrl+Enter` 发送。
- **HEX 模式**：支持空格、逗号、`0x` 前缀或连续十六进制字节（如 `AA 55 01 0F`）。
- 拖动发送栏顶部边缘或点击展开按钮可调整多行高度；点击 **Break** 发送 250ms UART Break 脉冲。

### 4. 交互终端模式（VT100 / ANSI）
- 点击工具栏的 **日志 / 终端** 按钮即可切换。
- 支持直接键盘输入（`Tab`、方向键、`Ctrl+C` / `Ctrl+D` / `Ctrl+L`、`Ctrl+Shift+V` 粘贴、`Ctrl+Shift+C` 复制屏幕、`Ctrl+Shift+F` 搜索终端内容），同时原始字节持续写入磁盘 `.log`。

---

## 快捷键一览

### 通用
| 快捷键 | 功能 |
| :--- | :--- |
| `Cmd+T` / `Ctrl+T` | 在当前活动窗格新建串口标签页（Windows/Linux 终端模式聚焦时不拦截 `Ctrl+T`） |
| ``Ctrl+` `` | 显示 / 隐藏底部发送栏 |
| `Cmd+W` / `Ctrl+W` | 关闭当前标签页，关闭最后一个标签页时退出（Windows/Linux 终端模式聚焦时不拦截 `Ctrl+W`） |
| `Cmd+Shift+W` / `Cmd+Q` / `Cmd+H` / `Cmd+M` | 关闭窗口 / 退出 / 隐藏 / 最小化（macOS） |

### 日志模式（Log Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `/` | 进入 Vim 向前搜索（自动暂停滚底并开启正则） |
| `?` | 进入 Vim 向后搜索（自动暂停滚底并开启正则） |
| `Ctrl+F` | 展开并聚焦搜索框 |
| `Enter` / `Shift+Enter` | 在搜索框中确认搜索 / 跳至下一条或上一条匹配 |
| `n` / `N` | 按当前搜索方向跳至下一条 / 反方向跳至上一条匹配 |
| `Alt+F` | 开关「过滤视图」（仅显示匹配行） |
| `v` / `V` | 进入 / 退出 Vim Visual 行选择模式 |
| `j` / `k` / `↑` / `↓` | 逐行移动光标或滚动日志 |
| `Ctrl+D` / `Ctrl+U` | 向下 / 向上半页滚动 |
| `gg` / `G` / `Home` / `End` | 跳至顶部 / 跳至底部（`End` / `G` 恢复自动跟随） |
| `o` | 在 Visual 模式下交换选区首尾 |
| `y` / `Ctrl+C` / `Ctrl+Shift+C` | 复制选中行（或当前行）到剪贴板 |
| `Ctrl+A` | 全选当前显示行 |
| `PgUp` / `PgDn` | 向上 / 向下翻页 |
| `Esc` | 退出选择/Visual 模式，或关闭搜索并清空高亮与过滤 |

### 发送栏（TX Bar）
| 快捷键 | 功能 |
| :--- | :--- |
| `Enter` | 单行紧凑模式下立即发送（多行模式下换行） |
| `Shift+Enter` | 紧凑模式下自动展开为多行并换行 |
| `Ctrl+Enter` | 单行 / 多行模式下均立即发送 |

### 交互终端模式（Terminal Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `Ctrl+A` – `Ctrl+Z` | 透传标准 ASCII 控制码（如 `Ctrl+C`、`Ctrl+D`、`Ctrl+L`） |
| `方向键` / `Home` / `End` / `PgUp` / `PgDn` / `Tab` / `Esc` | 透传标准 VT100/ANSI 转义序列 |
| `Ctrl+Shift+F` | 展开并聚焦终端搜索框 |
| `Ctrl+Shift+V` | 粘贴剪贴板文本到串口 |
| `Ctrl+Shift+C` | 复制当前终端可见内容到剪贴板 |

---

## 目录结构

```text
Baud/
├── .cargo/config.toml        # Windows MSVC 8 MB 主线程栈配置
├── assets/                   # 应用图标资源（baud.png / baud-64.png / baud.ico / baud.rc）
├── build.rs                  # Windows 图标资源嵌入构建脚本
├── scripts/
│   └── bundle_macos.sh       # 打包 macOS target/release/Baud.app
├── Cargo.toml
└── src/
    ├── main.rs               # 入口：初始化 gpui-kit、国际化、串口目录与 macOS 集成
    ├── core/
    │   ├── log_store.rs      # 追加写磁盘 + Vec<u64> 行索引 + memmap2 读取 + 告警分类
    │   ├── search.rs         # 后台线程 SIMD memchr / regex 全量与增量搜索
    │   ├── serial.rs         # 独立 OS 线程阻塞串口读写、热重连与端口枚举
    │   ├── session.rs        # 会话生命周期、收发控制与实时吞吐统计
    │   └── terminal.rs       # 基于 vte 的有界 VT100/ANSI 终端屏幕缓冲
    └── ui/
        ├── i18n.rs           # 零分配中/英双语字符串表
        ├── log_view.rs       # 固定行高日志渲染、语法高亮、搜索高亮与选区样式
        ├── port_catalog.rs   # 后台热插拔串口目录与 RAII 独占串口租约
        ├── session_panel.rs  # 可停靠会话面板（控制、搜索、Vim 导航与复制）
        ├── terminal_view.rs  # VT100 终端视图、主题自适应 ANSI 色板与按键编码
        ├── toolbar.rs        # 工具栏、自定义波特率选择、帧参数栏、搜索栏与发送栏
        └── workspace.rs      # 主工作区：无边框 TitleBar 与 DockArea 布局
```

---

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 协议开源。
