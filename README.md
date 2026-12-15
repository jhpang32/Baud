<p align="center">
  <img src="assets/baud.png" width="108" height="108" alt="Baud icon" />
</p>

<h1 align="center">Baud</h1>

<p align="center">
  基于 <strong>Rust</strong> 与 <strong>GPUI (<code>gpui-kit</code>)</strong> 构建的高性能、低内存、跨平台多通道串口调试工作台。
</p>

<p align="center">
  <img alt="Version" src="https://img.shields.io/badge/version-0.0.1-0ea5e9" />
  <img alt="Rust" src="https://img.shields.io/badge/rust-2024_edition-f97316" />
  <img alt="License" src="https://img.shields.io/badge/license-Apache--2.0-22c55e" />
</p>

---

## 简介

**Baud** 专为固件、服务器与嵌入式调试场景（如 BIOS / UEFI、EC、BMC、CPLD、Linux 串口控制台）打造，解决传统串口工具在持续高波特率输出下内存暴涨、滚动卡顿、多串口难以分辨以及交互终端与日志落盘割裂的问题：

- **磁盘驱动 + 平稳内存**：串口原始字节在独立 OS 线程直接通过 `BufWriter` 落盘为带时间戳的 `.log` 文件，内存中仅保存行偏移索引（`Vec<u64>`）与当前可见视口（`memmap2` 按需读取），百万行日志下内存增长依然平缓。
- **高帧率虚拟滚动**：基于 GPUI `uniform_list` 固定行高与 25ms 批量 UI 刷新节流，在 921600 / 1.5M / 2M 高波特率持续输出下仍保持 60–120 FPS 流畅滚动与交互。
- **多标签与自由分屏**：内置 `DockArea`，支持单窗口多标签页、拖拽左右/上下分屏，同屏监控多个通道（如 CH344 四路串口 A/B/C/D）。
- **串口友好名称与热插拔**：Windows 下通过 SetupAPI 解析完整设备友好名称（如 `COM4 — USB-Enhanced-SERIAL-A CH344`），后台自动监听 USB-UART 插拔，并在应用内强制串口独占保护（已占用串口显示 `占用` 标记，新建标签自动选择下一个空闲串口）。
- **实时搜索与 Vim 导航**：后台线程执行 `memchr` SIMD / `regex` 增量扫描，支持区分大小写、正则、仅看命中行的过滤视图，以及 Vim 风格 `/`、`?`、`n`、`N`、`Esc` 与 `Ctrl+F`、`Alt+F`。
- **完整发送与帧参数控制**：支持数据位（5/6/7/8）、校验位（None/Even/Odd）、停止位（1/2）、流控（None/RTS-CTS/XON-XOFF）；底部发送栏支持 ASCII / HEX（适用于 CPLD 与二进制协议）、多行拖拽拉高、行尾符切换、历史命令、回显以及 250ms 硬件 UART Break 信号。
- **VT100 / ANSI 交互终端**：基于 `vte` 解析器，支持 16/256/TrueColor 色彩、光标控制、键盘透传、粘贴与屏幕复制，同时后台完整保留原始 `.log` 落盘，随时一键在「日志模式」与「终端模式」之间切换。
- **开箱即用的现代体验**：一体化深/浅色无边框标题栏、中文 / English 实时切换、一键打开资源管理器并精准选中当前日志文件。

---

## 编译与运行

### 环境要求

- **Rust 工具链**：最新 Stable（支持 Rust Edition 2024，建议 `>= 1.85`）
- **Windows**：已安装 Visual Studio Build Tools（含 **C++ 桌面开发** 与 **Windows SDK**，提供 `link.exe` 和 `rc.exe` 用于链接与嵌入应用图标）
- **Linux / macOS**：标准系统 C/C++ 编译工具链及对应平台的串口访问权限（Linux 用户通常需加入 `dialout` 或 `uucp` 用户组）

### 获取源码并运行

```bash
git clone git@github.com:jhpang32/Baud.git
cd Baud

# 开发模式运行
cargo run
```

### 构建 Release 发布版

```bash
cargo build --release
```

编译产物位于：
- Windows：`target/release/baud.exe`（自动内嵌多分辨率应用图标，已通过 `.cargo/config.toml` 配置 8 MB 主线程栈大小）
- Linux / macOS：`target/release/baud`

### 代码检查与测试

```bash
cargo check
cargo clippy --all-targets -- -D warnings
cargo test
```

---

## 使用指南

### 1. 连接串口与多通道分屏
1. 插入 USB-UART 串口设备，Baud 会在 1.5 秒内自动刷新串口列表并显示友好名称（也可点击刷新按钮手动扫描）。
2. 选择目标串口与波特率（默认 `115200`，最高支持 `2000000`）；如需修改数据位 / 校验位 / 停止位 / 流控，点击工具栏上的帧参数按钮（如 `8N1`）展开配置栏。
3. 点击 **连接** 开始采集，日志自动写入工作目录下的 `logs/<端口>_<时间戳>.log`。
4. 点击顶部 **+ 新建标签** 可创建更多会话，直接拖拽标签页即可左右或上下分屏；每个物理串口同一时间仅允许一个会话占用，避免多标签互抢串口。
5. 点击工具栏中的 **文件夹图标** 可直接打开文件管理器并高亮选中当前会话的 `.log` 文件。

### 2. 日志模式：搜索、过滤与翻页
- 默认自动跟随日志底部；向上滚轮或进入搜索时自动暂停跟随，滚回底部、按 `End` 或点击跟随按钮可恢复。
- 支持实时关键字搜索与正则表达式（`.*`）、大小写敏感（`Aa`）以及 **过滤视图**（仅显示命中行）。

### 3. 发送栏（ASCII / HEX / Break）
- 点击工具栏 **发送** 可展开或收起底部发送区。
- **ASCII 模式**：支持切换追加 `CRLF` / `LF` / `CR` / `None`，单行直接 `Enter` 发送，多行使用 `Ctrl+Enter` 发送。
- **HEX 模式**：支持空格、逗号、`0x` 前缀或连续十六进制字节（如 `AA 55 01 0F`），适合 CPLD 寄存器和二进制协议调试。
- 拖动发送框顶部边缘或点击展开按钮可自由调整多行输入高度。
- 点击 **Break** 可发送 250ms 硬件 UART Break 脉冲。

### 4. 交互终端模式（VT100 / ANSI）
- 点击工具栏的 **日志 / 终端** 按钮即可切换。
- 终端模式下直接键盘输入（支持 `Tab` 补全、方向键、`Ctrl+C` / `Ctrl+D` / `Ctrl+L`、`Ctrl+Shift+V` 粘贴、`Ctrl+Shift+C` 复制屏幕），同时所有原始收发数据依然持续写入磁盘 `.log`，切回日志模式即可全文搜索。

---

## 快捷键一览

### 日志模式（Log Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `/` | 进入 Vim 向前搜索（自动暂停滚动并开启正则） |
| `?` | 进入 Vim 向后搜索（自动暂停滚动并开启正则） |
| `Ctrl+F` | 展开并聚焦搜索框（保留当前关键词） |
| `Enter` / `Shift+Enter` | 在搜索框中确认搜索 / 跳至下一条或上一条匹配 |
| `n` / `N` | 按当前搜索方向跳至下一条 / 反方向跳至上一条匹配 |
| `Alt+F` | 开关「过滤视图」（仅显示匹配行） |
| `Esc` | 退出搜索并清空高亮与过滤，焦点返回日志区 |
| `Home` / `End` | 跳至日志顶部 / 跳至底部并恢复自动跟随 |
| `PgUp` / `PgDn` / `↑` / `↓` | 翻页或逐行滚动日志 |

### 发送栏（TX Bar）
| 快捷键 | 功能 |
| :--- | :--- |
| `Enter` | 单行紧凑模式下立即发送（展开多行模式时换行） |
| `Shift+Enter` | 紧凑模式下自动展开为多行并换行 |
| `Ctrl+Enter` | 单行 / 多行模式下均立即发送 |

### 交互终端模式（Terminal Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `Ctrl+A` ~ `Ctrl+Z` | 透传标准 ASCII 控制码（如 `Ctrl+C`、`Ctrl+D`、`Ctrl+L`） |
| `方向键` / `Home` / `End` / `PgUp` / `PgDn` / `Tab` / `Esc` | 透传标准 VT100/ANSI 转义序列 |
| `Ctrl+Shift+V` | 粘贴剪贴板文本到串口 |
| `Ctrl+Shift+C` | 复制当前终端可见内容到剪贴板 |

---

## 目录结构

```text
Baud/
├── .cargo/config.toml        # Windows MSVC 8 MB 主线程栈配置
├── assets/                   # 应用图标资源（baud.png / baud-64.png / baud.ico / baud.rc）
├── build.rs                  # Windows 图标资源嵌入构建脚本
├── Cargo.toml
└── src/
    ├── main.rs               # 入口：初始化 gpui-kit、国际化、串口目录与主窗口
    ├── core/
    │   ├── log_store.rs      # 追加写磁盘 + Vec<u64> 行索引 + memmap2 按需读取
    │   ├── search.rs         # 后台线程 SIMD memchr / regex 全量与增量搜索
    │   ├── serial.rs         # 独立 OS 线程阻塞串口读写、热重连、Windows 友好名称枚举
    │   ├── session.rs        # 会话生命周期、收发控制与实时吞吐统计
    │   └── terminal.rs       # 基于 vte 的有界 VT100/ANSI 终端屏幕缓冲
    └── ui/
        ├── i18n.rs           # 零分配中/英双语字符串表
        ├── log_view.rs       # 固定行高日志行渲染与匹配高亮
        ├── port_catalog.rs   # 后台热插拔串口目录与 RAII 独占串口租约
        ├── session_panel.rs  # 可停靠会话面板（快捷键、搜索、滚动与连接管理）
        ├── terminal_view.rs  # VT100 终端视图与深/浅色 ANSI 16 色板
        ├── toolbar.rs        # 工具栏、帧参数栏、搜索栏与可调高发送栏
        └── workspace.rs      # 主工作区：一体化 TitleBar 与 DockArea 布局
```

---

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 协议开源。
