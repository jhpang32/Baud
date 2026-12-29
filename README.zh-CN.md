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

## 功能特性

- **磁盘落盘、自动分卷与平稳内存**：串口原始字节在独立 OS 线程通过 `BufWriter` 直接写入带时间戳的 `.log` 文件（自动带上标签备注名，并在偏好设置中支持按容量自动分卷 `_part002.log`）；内存中仅保存行偏移索引（`Vec<u64>`）与纯线字节跨度表（`RxSpan`），可见区域通过 `memmap2` 按需读取，百万行 / 100 MB+ 日志下内存依然平稳。
- **离线只读 `.log` 查看与拖拽打开**：无需连接串口即可直接查看历史 `.log` 文件——支持将文件**拖入窗口**、按 **`Cmd+O` / `Ctrl+O`**（或 macOS `File -> Open Log File…`）以及命令行传参（`baud path/to/capture.log`）。后台线程按 256 KiB 流式分块索引、严格只读不修改原文件，支持 `Log | HEX` 切换、正则搜索/过滤/排除/导出、语法高亮、时间戳模式切换、历史标记识别（`[` / `]` 跳转）及外部追加后一键重载。
- **高帧率虚拟滚动与显示增强**：基于 GPUI `uniform_list` 固定行高与 25ms 批量 UI 刷新节流，支持字号缩放（`Ctrl+加/减/0` 或 `Ctrl+滚轮`）与超长行水平滚动（`Shift+滚轮` / 触控板横滑 / `h` `l`）。
- **多标签、分屏持久化与防误关保护**：内置 `DockArea`，支持单窗口多会话标签页、分屏独立 `+` 新建标签（`Cmd+T` / `Ctrl+T`）、右键自定义标签备注、拖拽左右/上下分屏、跨重启恢复分屏与标签布局、单窗格放大，以及在连接采集中或文件传输中关闭/重启时的确认防误关弹窗。
- **串口发现、硬件信号与自定义波特率**：
  - 后台热插拔监听：Windows 按设备管理器风格显示友好名称并自然排序（如 `USB-Enhanced-SERIAL-A CH344 (COM4)`）；macOS 自动过滤蓝牙虚拟串口与重复 `/dev/tty.*`，仅保留干净的 `/dev/cu.*` USB 串口。
  - 应用内串口独占锁（`占用` 标记，新建标签自动选下一个空闲口）及跨进程占用报错提示。
  - 预设波特率（`9600`–`2000000`）+ 下拉底部的 **新增自定义波特率**（`110`–`20000000`），自定义波特率支持右键删除。
  - 完整 UART 帧参数（`5/6/7/8`、`None/Even/Odd`、`1/2`、`None/RTS-CTS/XON-XOFF`）、手动 **DTR / RTS** 控制、实时 **CTS / DSR / DCD / RI** 输入信号监测、纯线 **RX / TX** 字节统计（点击一键清零）以及拔线自动重连。
- **日志视图：自定义高亮、包含/排除过滤、导出与调试打标**：
  - 内置基础错误/警告语法高亮规则，支持在 `highlights/` 目录下编写并热重载自定义 TOML 高亮规则。
  - 时间戳三态切换：**绝对时间**（`HH:MM:SS.mmm`）/ **相对行间耗时 Δt** / **关闭**；日志视图自动清理 ANSI 转义码与行内 `\r`/退格覆写，同时磁盘完整保留原始字节。
  - 后台线程 `memchr` SIMD / `regex` 跨分卷全量与增量搜索、大小写开关（`Aa`）、仅看命中行的 **过滤视图** 与隐藏噪声行的 **反转排除过滤**（`Alt+F`）、过滤结果一键流式导出 `.log`，以及完整 Vim 导航与选区（`/` `?` `n` `N` `v` `j`/`k` `gg`/`G` `Ctrl+D`/`Ctrl+U` `y` `Esc`）。
  - **时间轴打标**：在线或断线后均可随时插入编号时间戳标记（`Ctrl+M` 快捷打标，`Ctrl+Shift+M` 带备注打标），按 `[` / `]` 快速在标记间跳转。
- **HEX 接收视图：字节检索、偏移跳转与 Vim 模式**：
  - 直接从磁盘还原 100% 纯物理串口 RX 字节（自动跳过时间戳与 `[TX]`/`[MARK]` 本地注释），16 字节对齐展示 HEX + ASCII 并按字节类别着色。
  - 后台流式 **HEX 字节检索**（支持 `??` 单字节通配符，如 `AA ?? 55`）与 **ASCII 字节检索**（支持跨时间戳、跨行与跨分卷边界、实时增量命中）；支持 **`Ctrl+G`** 偏移量跳转（默认十六进制 `1A0`/`0x1A0`，支持 `#十进制`、`50%`、相对 `+0x20`/`-10`），HEX 与 ASCII 双列逐字节联动高亮。
  - 与日志视图一致的 Vim 体验（`/` `?` `Enter` `n` `N` `j`/`k` `gg`/`G` `Ctrl+D`/`Ctrl+U` `v` `y` 纯 HEX / `Y` 完整转储）。
- **VT100 / ANSI 交互终端模式**：
  - 基于 `vte` 的终端模拟器，支持有界回滚、备用屏幕（`vim` / `htop` / `less`）、CJK 宽字符（宽度 2）双列对齐与跨平台原生 OS IME 中文输入法（光标跟随候选框 + 预编辑预览）、深浅色自适应 16/256/TrueColor（含 ITU 冒号真彩色、斜体与删除线）配色、动态列行尺寸与一键 `stty` 同步、终端搜索（`Ctrl+Shift+F`）与 `Ctrl+Shift+C` / `Ctrl+Insert` 复制。
  - **大段粘贴自动流控防吞字**（`Ctrl+Shift+V` / `Shift+Insert`）：多行或超长粘贴自动按 32B UTF-8 与行尾边界分片平滑发送，避免三线无流控串口丢字；支持 `Ctrl+C` 随时中断并保证括号粘贴序列正确闭合。
- **发送栏、多标签广播、HEX 自动校验和、命令序列与自动触发器**：
  - 底部 **发送栏**（``Ctrl+` ``）：ASCII（`CRLF`/`LF`/`CR`/`None`）与 HEX 发送（可选自动追加 **CRC / 校验和**：Modbus RTU CRC-16、CCITT/XMODEM、CRC-32、SUM8、XOR8）、拖拽拉高多行编辑、本地回显、最近 50 条历史、定时循环发送及 250ms 硬件 UART Break。
  - **多标签广播发送（Broadcast TX）**（`Cmd+Shift+B` / `Ctrl+Shift+B`）：一键将发送栏、快捷命令或终端按键同步广播至全部已连接会话或指定子集。
  - 右侧 **快捷面板**（`Ctrl+Shift+K`）：常用单条快捷命令、多步带延时/循环的 **命令序列**，以及实时 **自动触发器**（匹配关键字/正则自动延时回复，或触发看门狗告警横幅并中止发送）。
- **串口文件传输（ZMODEM / YMODEM / XMODEM / 原始文件流控发送）**：
  - **ZMODEM 自动触发**：远端输入 `rz` 或 `sz <文件>` 自动弹系统原生文件/目录选择框（流式 CRC-32）。
  - 工具栏 **传文件** 支持 **YMODEM**（`rb`/`sb`/`loady`）、**XMODEM-1K / 128**（`rx`/`sx`/`loadx`）以及非阻塞 **发送原始文件**（按行发送支持行尾转换、行间延时与自动去 UTF-8 BOM；按块发送支持二进制原样分块）。
- **偏好设置、字体定制、配置持久化与应用内自更新**：
  - 内置 **速查手册（`F1`）** 与 **偏好设置（`Cmd+,` / `Ctrl+,`）** 弹窗，统一配置中/英文界面、深/浅色主题、字号、**全局界面 / 等宽 / 终端 Nerd Font 字体**、日志目录、自动分卷与软件更新。
  - **免限流应用内自更新**：通过 GitHub Releases 302 重定向检测版本（绕过匿名 API 限流），支持流式进度条与取消、`SHA256SUMS.txt` 完整性校验、跨平台原子就地替换单文件（或 macOS `Baud.app`）及安全重启。
  - 原子写入 `config.toml`（与可执行文件同目录存在时自动便携模式，否则存至系统配置目录），静态链接 MSVC CRT 的 Windows 单文件 `Baud.exe`（无黑窗、内嵌图标与版本信息）与 macOS `Baud.app` 原生应用包。

---

## 下载与安装

可在 [GitHub Releases](https://github.com/jhpang32/Baud/releases) 页面直接下载 **macOS（Apple Silicon / Intel）**、**Windows（x86_64 / ARM64，提供 `-setup.exe` 安装向导与便携 `.zip`）** 与 **Linux（x86_64 / ARM64，提供 `.deb` 与 `.tar.gz`，基于 `glibc 2.35` 构建，兼容 Ubuntu 22.04+、Debian 12+ 与树莓派 64 位系统）** 预编译安装包。

> **Windows 安装版与便携版说明**：
> - **安装向导（`Baud-*-windows-x86_64-setup.exe` / `windows-arm64-setup.exe`）**：默认当前用户免管理员安装（`%LOCALAPPDATA%\Programs\Baud`，无需 UAC 且开箱支持应用内一键自更新，向导内也支持切换为所有用户安装），提供开始菜单/可选桌面快捷方式、`.log` 文件右键 **使用 Baud 打开** 及可选添加到 `PATH`。安装版默认日志写入 `%LOCALAPPDATA%\Baud\logs`，高亮规则写入 `%APPDATA%\Baud\highlights`。
> - **便携版（`.zip`）**：解压即用（已静态链接 CRT，无需额外安装 VC++ 运行库），日志默认写入同目录 `./logs`。

> **macOS 首次打开说明**：当前 macOS `.dmg` 安装包采用免费 ad-hoc 自签名（未经 Apple 公证）。将 `Baud.app` 拖入「应用程序（`/Applications`）」后，首次打开前请在终端执行以下命令以移除系统的隔离属性：
>
> ```bash
> xattr -cr /Applications/Baud.app
> ```

> **Linux（Ubuntu / Debian / 树莓派 OS）`.deb` 一键安装**：
>
> ```bash
> # x86_64
> sudo apt install ./Baud-*-linux-x86_64.deb
> # ARM64（树莓派 4 / 5 64 位系统等）
> sudo apt install ./Baud-*-linux-arm64.deb
> ```
>
> 通过 `.deb` 安装会自动补齐运行时依赖（`libudev` / `vulkan` / `xkbcommon` / `fontconfig` 等）、自动注册开始菜单图标，并推荐安装 `mesa-vulkan-drivers`（树莓派 4/5 启用硬件 `v3dv` Vulkan 加速，虚拟机下自动走 `lavapipe` 软渲染）。Arch / Fedora 或需要便携模式与应用内自更新的用户可下载对应的 `.tar.gz` 压缩包。

---

## 编译与运行

### 环境要求

- **Rust 工具链**：最新 Stable（支持 Rust Edition 2024，要求 `>= 1.100`，由 `gpui-kit 1.2` 依赖要求）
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
- Windows：`target/release/Baud.exe`（独立单文件并自动内嵌多分辨率图标与版本信息，`.cargo/config.toml` 已配置 8 MB 主线程栈大小）
- Linux：`target/release/Baud`（`.deb` 安装至 `/usr/bin/baud`，`.tar.gz` 内打包为 `baud`）
- macOS `.app` 应用包（推荐，Finder / 聚焦搜索直接双击启动图形界面，不弹出终端窗口）：

```bash
./scripts/bundle_macos.sh
# 生成 target/release/Baud.app
# 可选安装到应用程序目录：cp -R target/release/Baud.app /Applications/
```

### 代码检查、测试与压测

```bash
# 一键本地全量校验（与 GitHub Actions CI 一致）
./scripts/verify.sh        # macOS / Linux
.\scripts\verify.ps1       # Windows PowerShell

# 或分步执行：
cargo check --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked

# 百万行日志写入 / mmap 检索 & 50 万行终端刷屏性能压测：
cargo test --release --locked -- --ignored --nocapture
```

---

## 使用指南

### 1. 连接串口、多通道分屏与日志目录
1. 插入 USB-UART 设备，Baud 自动刷新串口列表（也可点击刷新手动扫描）。
2. 选择串口与波特率（默认 `115200`）；下拉底部选 **新增…** 添加自定义波特率，右键自定义波特率可删除。
3. 点击帧参数按钮（如 `8N1`）调整数据位/校验位/停止位/流控、切换 **DTR / RTS** 或观察 **CTS / DSR / DCD / RI**。
4. 点击 **连接** 自动写入 `logs/[备注_]<端口>_<时间戳>.log`（Windows 安装版默认写入 `%LOCALAPPDATA%\Baud\logs`，macOS `Baud.app` 默认写入 `~/Library/Logs/Baud/`，Linux `.deb` 安装默认写入 `$XDG_STATE_HOME/baud/logs` 或 `~/.local/share/baud/logs`）。点击日志文件夹按钮在资源管理器中定位当前 `.log`，默认日志保存目录与自动分卷可在 **偏好设置** 中修改或重置。
5. 点击标签栏 `+`（或 `Cmd+T` / `Ctrl+T`）新建会话，右键标签编辑备注，拖拽标签自由分屏。

### 2. 日志 / 终端 / HEX 三视图与离线查看历史 `.log`
- 工具栏可随时在 **日志**、**终端**、**HEX** 之间无缝切换，三者共享同一物理串口与磁盘 `.log`。
- **日志**：`Ctrl+F` / `/` / `?` 搜索、`Alt+F` / `Alt+Shift+F` 包含或排除过滤、**导出** 过滤后日志、`Ctrl+M` / `Ctrl+Shift+M` 调试打标（`[` / `]` 跳转），高亮菜单可切换或重载 `highlights/` 下的外部 TOML 规则。
- **终端**：直接交互操作 Linux / U-Boot / UEFI，点击 `列×行 同步` 按钮同步远端 `stty` 尺寸，使用 `Ctrl+Shift+V` / `Shift+Insert` 安全流控粘贴大段脚本（`Ctrl+C` 随时中断）。
- **HEX**：`Ctrl+F` / `/` / `?` 检索 HEX 字节（如 `AA ?? 55`）或切 `ASCII` 检索；`Ctrl+G`（或点表头 `OFFSET`）按十六进制（`1A0`）、十进制（`#416`）、百分比（`50%`）或相对偏移（`+0x20`）跳转。
- **离线查看历史日志**：直接把 `.log` 文件拖进窗口、按 `Cmd+O` / `Ctrl+O`（或 macOS `File -> Open Log File…`），或命令行执行 `baud path/to/capture.log`，即可在只读 `Log | HEX` 标签页中检索与分析历史日志（外部进程继续追加写入时可点击工具栏刷新按钮重新索引）。

### 3. 发送栏、自动化与文件传输
- 打开 **发送**（``Ctrl+` ``）进行单/多行 ASCII 或 HEX 发送、定时循环、历史回溯及 UART Break。
- 打开 **快捷**（`Ctrl+Shift+K`）管理快捷命令、定时命令序列与自动应答/告警触发器。
- 点击 **传文件** 发起 YMODEM / XMODEM / 原始文件流控发送，或在远端 shell 直接运行 `rz` / `sz <文件>` 自动触发 ZMODEM 传输。

---

## 快捷键一览

### 通用
| 快捷键 | 功能 |
| :--- | :--- |
| `F1` | 打开 / 关闭内置快捷键与语法速查手册 |
| `Cmd+,` / `Ctrl+,` | 打开 / 关闭偏好设置与软件更新弹窗 |
| `Cmd+Shift+B` / `Ctrl+Shift+B` | 快速开关全局多标签广播发送 |
| `Cmd+T` / `Ctrl+T` | 在当前活动窗格新建串口标签页（Windows/Linux 终端模式聚焦时不拦截 `Ctrl+T`） |
| `Cmd+O` / `Ctrl+O` | 离线打开历史 `.log` 日志文件（只读标签页；Windows/Linux 终端模式聚焦时不拦截 `Ctrl+O`） |
| ``Ctrl+` `` | 显示 / 隐藏底部发送栏 |
| `Cmd+Shift+K` / `Ctrl+Shift+K` | 显示 / 隐藏右侧快捷命令 / 命令序列 / 自动触发器面板 |
| `Cmd+加` / `减` / `0`（Win/Linux 用 `Ctrl`，或 `Cmd`/`Ctrl+滚轮`） | 放大 / 缩小 / 重置日志、终端与 HEX 字号 |
| `Cmd+W` / `Ctrl+W` | 关闭当前标签页（连接中或传输中弹窗防误关；Windows/Linux 终端模式聚焦时不拦截） |
| `Cmd+Shift+W` / `Cmd+Q` / `Cmd+H` / `Cmd+M` | 关闭窗口 / 退出 / 隐藏 / 最小化（macOS） |

### 日志模式（Log Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `/` / `?` | 进入 Vim 向前 / 向后搜索（自动暂停滚底并开启正则） |
| `Cmd+F` / `Ctrl+F` | 展开并聚焦搜索框 |
| `Enter` / `Shift+Enter` | 确认搜索 / 跳至下一条或上一条匹配 |
| `n` / `N` | 按当前搜索方向跳至下一条 / 反方向跳至上一条匹配 |
| `Option+F` / `Alt+F`、`Option+Shift+F` / `Alt+Shift+F` | 开关「包含过滤视图」（仅看匹配行）/ 「排除过滤视图」（隐藏匹配行） |
| `Ctrl+M` / `Cmd+Shift+M`（`Ctrl+Shift+M`） | 快速插入调试标记 / 打开带备注打标栏 |
| `[` / `]` | 跳至上一条 / 下一条调试标记 |
| `v` / `V` | 进入 / 退出 Vim Visual 行选择模式（`o` 交换首尾） |
| `j` / `k` / `↑` / `↓` | 逐行移动光标或滚动日志 |
| `h` / `l` / `←` / `→` / `0` / `$` / `Shift+滚轮` | 超长行水平滚动 |
| `Ctrl+D` / `Ctrl+U` / `PgUp` / `PgDn` | 半页 / 整页滚动 |
| `gg` / `G` / `Home` / `End` | 跳至顶部 / 跳至底部（`End` 恢复自动跟随） |
| `y` / `yy` / `Cmd+C` / `Ctrl+C` / `Ctrl+Shift+C` | 复制选中行或字符到剪贴板 |
| `Cmd+A` / `Ctrl+A` | 全选当前显示行 |
| `Esc` | 退出选区/Visual 模式，或关闭搜索并清空高亮与过滤 |

### HEX 模式（HEX Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `/` / `?` / `Cmd+F` / `Ctrl+F` | 打开 HEX/ASCII 字节搜索栏（回车跳转并自动归还焦点给 HEX 视口） |
| `Cmd+G` / `Ctrl+G` | 打开并聚焦偏移量跳转框（支持 `1A0`、`0x1A0`、`#1024`、`50%`、`+0x20`） |
| `n` / `N` | 按当前方向跳至下一条 / 反方向跳至上一条字节命中 |
| `j` / `k` / `gg` / `G` / `Ctrl+D` / `Ctrl+U` | Vim 行导航与半页滚动 |
| `v` / `V` / `o` | Vim Visual 多行 HEX 选区 |
| `Cmd+A` / `Ctrl+A` | 全选 HEX 行 |
| `y` / `yy` / `Cmd+C` / `Ctrl+C` | 复制选中行的纯 HEX 字节 |
| `Y`（`Shift+Y`） | 复制选中行的完整 `偏移  HEX  |ASCII|` 转储 |
| `Ctrl+M` / `Cmd+Shift+M`（`Ctrl+Shift+M`） | 插入快捷 / 带备注调试标记 |
| `Esc` | 退出选区、关闭搜索栏或清除偏移跳转高亮 |

### 发送栏（TX Bar）
| 快捷键 | 功能 |
| :--- | :--- |
| `Enter` | 单行紧凑模式下立即发送（多行模式下换行） |
| `Shift+Enter` | 紧凑模式下自动展开为多行并换行 |
| `Ctrl+Enter` / `Cmd+Enter` | 单行 / 多行模式下均立即发送 |

### 交互终端模式（Terminal Mode）
| 快捷键 | 功能 |
| :--- | :--- |
| `Ctrl+A` – `Ctrl+Z` | 透传标准 ASCII 控制码（`Ctrl+C` 同时立即中断进行中的大段流控粘贴） |
| `方向键` / `Home` / `End` / `PgUp` / `PgDn` / `Tab` / `F1`–`F12` / `Esc` | 透传标准 VT100/ANSI/xterm 转义序列 |
| `Ctrl+Shift+F` / `Cmd+F` | 展开并聚焦终端搜索框 |
| `Ctrl+Shift+V` / `Shift+Insert` / `Cmd+V` | 流控分片粘贴剪贴板文本到串口 |
| `Ctrl+Shift+C` / `Ctrl+Insert` / `Cmd+C` | 复制终端选区或当前屏幕内容 |
| `Ctrl+Shift+M` / `Cmd+Shift+M` | 插入快捷调试标记（不抢占终端 `Ctrl+M` 回车） |

---

## 目录结构

```text
Baud/
├── .cargo/config.toml              # Windows MSVC 8 MB 主线程栈与静态 CRT（+crt-static）配置
├── .github/workflows/
│   ├── ci.yml                      # 多平台 CI（Linux x86_64/arm64、macOS、Windows）：check、clippy -D warnings、test
│   └── release.yml                 # Tag 触发 6 目标 Release CD（.dmg / .zip / -setup.exe / .tar.gz / .deb + SHA256SUMS.txt）
├── AGENTS.md                       # 架构红线与工程规范
├── assets/                         # 应用图标资源（baud.png / baud-64.png / baud.ico / baud.rc）
├── build.rs                        # Windows 图标资源 ID 1 与 macOS 开发期 Mach-O Info.plist 嵌入
├── scripts/
│   ├── baud.iss                    # Inno Setup 6 Windows 安装包脚本（x64 & arm64、默认当前用户、.log 右键菜单、可选 PATH）
│   ├── bundle_macos.sh             # 打包 ad-hoc 签名 Baud.app 及可选 .dmg（含 HIG 缩放 Baud.icns）
│   ├── package_deb.sh              # 打包 Debian / Ubuntu / 树莓派 OS .deb（amd64 & arm64，含桌面图标）
│   ├── package_windows_installer.ps1 # 调用 ISCC.exe 生成 Windows x86_64/arm64 `-setup.exe` 安装包
│   ├── verify.sh                   # 本地 macOS / Linux 全量校验脚本（与 CI 一致）
│   └── verify.ps1                  # 本地 Windows PowerShell 全量校验脚本（与 CI 一致）
├── Cargo.toml
└── src/
    ├── main.rs                     # 入口：清理 .old、初始化 gpui-kit、配置、国际化、串口目录、快捷键与 CLI 日志参数
    ├── core/
    │   ├── config.rs               # 原子写入 config.toml（端口、波特率、字体、分卷、布局、自动化、更新配置）
    │   ├── highlight.rs            # 内置默认与外部 TOML 语法高亮规则加载器
    │   ├── log_store.rs            # 追加写磁盘、自动分卷、只读离线索引、LineIndex + RxSpan + memmap2、打标与导出
    │   ├── search.rs               # 后台 SIMD/regex 文本搜索（包含/排除过滤）+ 流式 HEX/ASCII 字节检索与偏移解析
    │   ├── serial.rs               # 独立 OS 线程串口读写、流控粘贴队列、HEX 校验和、DTR/RTS、Break 与虚拟测试串口
    │   ├── session.rs              # 会话生命周期（在线串口与只读离线日志）、收发控制与纯线 RX/TX 统计
    │   ├── terminal.rs             # 基于 vte 的有界 VT100/ANSI 终端模拟器与备用屏幕
    │   ├── transfer.rs             # XMODEM / YMODEM 传输与非阻塞 O(1) 内存原始文件流控发送器
    │   ├── trigger.rs              # 实时关键字/正则自动应答与看门狗告警触发引擎
    │   ├── updater.rs              # 免 API 限流 GitHub Releases 302 检测、SHA-256 校验与跨平台原地替换
    │   └── zmodem.rs               # 流式 CRC-32 ZMODEM 自动检测与收发协议
    └── ui/
        ├── broadcast.rs            # 全局多标签广播发送状态与目标选择菜单（关 / 全部 / 指定）
        ├── config_store.rs         # 全局共享配置存储与变更通知
        ├── fonts.rs                # 系统字体枚举、Nerd Font 优先排序与全局 UI/等宽/终端字体覆写
        ├── help_prefs_modal.rs     # 居中速查手册 + 偏好设置 + 软件更新弹窗
        ├── hex_view.rs             # 固定行高 16 字节 HEX + ASCII 渲染器与逐字节高亮
        ├── i18n.rs                 # 零分配中/英双语字符串表
        ├── log_view.rs             # 固定行高日志渲染、语法/搜索/选区高亮合并
        ├── port_catalog.rs         # 后台热插拔串口目录与 RAII 独占串口租约
        ├── quick_commands.rs       # 快捷命令、命令序列与自动触发器侧边抽屉
        ├── terminal_view.rs        # VT100 终端视图、主题自适应 ANSI 色板、按键编码与流控粘贴分片
        ├── toolbar.rs              # 响应式会话与只读日志工具栏、帧参数/信号栏、搜索/偏移栏、打标/原文件/发送栏
        ├── ui_tests.rs             # Headless GPUI UI 集成测试（虚拟串口、分屏、广播、字体、更新、离线日志查看器）
        ├── workspace.rs            # 主工作区：无边框 TitleBar、DockArea、拖拽打开日志、布局记忆、自更新与防误关弹窗
        └── session_panel/          # 模块化会话面板（mod、selectors、selection、automation、tx_transfer、search_markers、viewports、helpers）
```

---

## 开源协议

本项目基于 [Apache License 2.0](LICENSE) 协议开源。
