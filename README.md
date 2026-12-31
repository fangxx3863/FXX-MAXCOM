<div align="center">

[**中文**](#chinese) &nbsp;·&nbsp; [**English**](#english)

</div>

<a id="chinese"></a>

# MAXCOM

> 一站式串口 / 网络调试与数据可视化平台

MAXCOM 是一款面向嵌入式与现场调试的跨平台桌面工具，**Rust + Tauri 2** 驱动核心，**TypeScript + Vite + xterm.js + uPlot** 构建界面。它把终端、收发、波形绘图、统计、固件烧录、协议解析和常用工程计算器整合进一个窗口，直接对标 VOFA+、SuperCom、SSCOM、SerialPlot、SecureCRT 等工具的常见痛点。

![主界面](screenshoots/main_ui.png)

## ✨ 功能

- **终端（Terminal）** — 交互式终端，基于 xterm.js 的 ANSI 解析渲染，击键直传。
- **串口名称** — 在「设置 → 串口显示名称」选择自动、系统友好名称或 USB 产品名（iProduct）。Windows 自动模式遇到通用名称时优先显示产品名，保留 COM 号；切换名称不会断开连接。
- **收发（Log View）** — 传统串口助手：时间戳（三格式）、自动染色、行过滤、HEX 显示、自动滚动、智能分包。
- **绘图（Plot）** — 实时波形，滚轮 / 拖动缩放平移、冻结、双光标测量、CSV / PNG 导出。两种模式：**逐点**（来一条加一条）与**分包**（来一组整组重画，适合设备端算好的 FFT 等）。文本日志自动识别名称、数值与单位，也支持 Simple Binary 与自定义帧。
- **统计（Stats）** — RX / TX / 速率与通道指标仪表盘。
- **烧录（Flash）** — 探针 + 芯片的固件烧录（.elf / .hex / .bin / .uf2），可选烧录后校验 / 复位、烧录并打开 RTT。
- **信号分析** — 从原始采样窗口计算 FFT，支持矩形、Hann、Hamming 窗和 dB 切换。可添加数学通道，设置单次、自动或正常触发，或选两路数据绘制 XY 轨迹。
- **协议（Protocol）** — Modbus RTU、经典 CAN / SLCAN 与 AT 指令。导入 DBC 后可将解码信号送入绘图。AT 页提供模组模板、响应耗时和 URC 提示。
- **工程与回放** — 在设置中导出或打开 `.maxcomprj`。工程记录本页的连接选项、发送命令、规则和绘图配置，不保存 SSH 密码。打开工程会创建新标签页，连接和发送需手动启动。带时间戳的日志可调速、暂停和定位。无时间戳的文件按固定节拍回放。
- **自动化** — 用文本、正则或 HEX 触发应答和告警，或编排发送、等待、延时及循环步骤。先核对当前设备与发送内容，再手动运行。支持 JSON 导入导出与测试报告。
- **工具（Tools）** — 40+ 内嵌工程计算器（带手绘电路图、可点击的二进制码盘、KaTeX 公式渲染）：
  - 电路：555 定时器 / 衰减器（Pi / 桥T / 反射式 / T 型）/ 欧姆定律 / LED 限流 / 分压 / 分流 / RC 时间常数 / 电抗 / 滤波器 / 三相功率
  - 元器件：电阻色码 / 三位与 EIA-96 SMD 电阻 / SMD 电容 / 电容换算 / 串并联电阻电容 / 热敏电阻 NTC
  - 高频 PCB：走线阻抗 / 印制线宽度（IPC-2221）/ 频率波长 / 线径 AWG
  - 单位换算：长度 / 重量 / 体积 / 温度 / 压力 / 能量 / 功率 / 力 / 电感
- **MCP（AI 接入）** — 内嵌 MCP 服务端（仅监听本机回环），把串口 / USB / HID / 探针枚举、会话收发、统计、固件烧录暴露为 MCP 工具，任意 MCP 客户端可直接驱动调试会话。
- **双语界面** — 中 / 英界面语言切换，设置即时生效并持久化。
- **多主题** — 跟随系统、浅色、深色、彩色，共 23 套；点标题栏右侧的调色板图标即可切换，终端、波形、弹窗同步变色。

## 🖥 连接方式

串口、USB（WinUSB）、HID、TCP 客户端和服务器、UDP、Telnet、SSH、RTT（调试探针），支持 DTR / RTS / 自动重连等常用控制。

选择 **TCP 服务器**，填写本地 IP 和端口后点「开始监听」。默认 `127.0.0.1:8888` 只接受本机连接。局域网调试时填写本机网卡的 IP。蓝灯表示等待客户端，绿灯表示可收发。每个标签页同时只接入一个客户端，多余连接会被关闭。对端断开后继续监听，定时和循环发送会停止。点「停止监听」释放端口。

## 🤖 AI 接入（MCP）

应用启动时会自动起一个 **MCP 服务端**（Model Context Protocol），把 MAXCOM 的能力开放给 AI 助手：

- **端点**：`http://127.0.0.1:8765/mcp`（Streamable HTTP）
- **安全边界**：**只监听回环地址**，不对外网开放 —— 它能读写串口并烧录固件
- **开关与端口**：设置页 →「AI 接入（MCP）」可随时开关、改监听端口并复制端点；
  **端口被占用会自动 +1**（界面会提示实际端口，请按端点上显示的配置客户端）
- **环境变量**：`MAXCOM_MCP=off` 强制关闭、`MAXCOM_MCP_PORT=9000` 锁定端口（两者均优先于界面）
- **能力**（32 个工具）：列串口（含 VID/PID/序列号/厂商）、列 USB / HID / 探针 / 芯片、列出与查询会话、
  连接 / 断开 / 发送 / 读回最近收发字节、收发统计与波形快照、DTR / RTS、自动重连、
  二进制捕获、probe-rs 固件烧录、X/Y/ZMODEM 文件传输
- **自动调试** — `wait_for_pattern`、`send_and_expect`、`get_plot_stats` 与 `modbus_request`。可读取活动会话、近期接收数据和常见排障模板。
- **与界面同步**：AI 的连接与收发**作用于你当前查看的标签页** —— 指示灯、收发区、终端、
  统计都是同一条链路。串口是独占资源，共享会话也避免了「AI 占着端口、界面连不上」

在客户端（WorkBuddy / Claude / Cursor…）中把上面的端点加为 MCP 服务器即可接入。
设计决策见 [ADR-0021](documents/01-decisions/0021-mcp-server.md)。

## 🧱 技术栈

| 层 | 技术 |
|---|---|
| 桌面外壳 | Tauri 2（Rust） |
| 核心引擎 | Rust 工作区（`maxcom-core` 纯逻辑 + `maxcom-engine` 传输层） |
| AI 接入 | `maxcom-mcp`（MCP 服务端，rmcp + axum，仅桌面端） |
| 前端 | TypeScript + Vite 8（严格模式） |
| 终端 | xterm.js |
| 波形 | uPlot |
| 公式渲染 | KaTeX |

分层铁律：**core 不依赖 engine，engine 不依赖 tauri**。业务逻辑全部位于 Rust 纯逻辑核心（全量单测），前端薄胶水只做参数搬运与渲染。

## 🚀 开发 / 构建

```bash
# 核心引擎测试（无系统依赖）
cargo test --workspace

# 前端
cd app
npm install
npm run dev          # 浏览器演示模式（自动注入模拟后端），http://localhost:1420
npm run build        # 选择器、图标、tsc、Vite 双入口
npm test             # 并发回归。npm run check 连续执行构建与测试

# 桌面（Windows 推荐目标平台；Linux 需 webkit2gtk-4.1 开发包）
npm run tauri dev
npm run tauri build  # NSIS 安装包
```

在仓库根目录运行 `cargo bench -p maxcom-core --bench stream`。基准按 8N1 下 1 Mbps 和 5 Mbps 每 10 ms 的有效载荷构造输入，分别为 1,000 和 5,000 字节。分包、染色、过滤和 ASCII 解析各自独立计时。平均每行耗时取每批耗时除以 20 或 100。FFT 单独按每个 1,024 点窗口计时。这些数据衡量内存处理能力，不包含串口和界面延迟。

## 📦 发布产物

PR 的 Actions 提供 `MAXCOM-windows-x64`。上游 main 通过检查后更新 [Windows 预览版](https://github.com/fangxx3863/FXX-MAXCOM/releases/tag/beta)，包含便携 EXE 和 SHA-256 校验文件。

推送 `v*` tag 会自动构建 Release；tag 中带 `-`（例如 `v0.2.0-rc.1`）会标记为 pre-release。

- **Windows**：NSIS 安装器、便携单文件 `.exe`、便携单文件 `.zip`
- **Linux**：`.deb` / `.AppImage`、便携单文件、便携单文件 `.zip`
- **macOS**（构建成功时）：`.dmg`、便携 `MAXCOM.app` 的 `.zip`
- **Android**：可安装 `.apk`，支持通过 OTG 连接 [USB 串口](app/scripts/android/README.md)。

## 📁 项目结构

```
FXX-MAXCOM/
├── crates/
│   ├── maxcom-core/      # 纯逻辑引擎（编码/分包/过滤/统计/绘图解析），全量单测
│   ├── maxcom-core/benches/  # Criterion 流式处理与 FFT 基准
│   ├── maxcom-engine/    # 传输层（串口/TCP/UDP/SSH/Telnet/RTT/USB/HID）+ 会话线程编排
│   └── maxcom-mcp/       # MCP 服务端（AI 工具接口，feature `server`）
├── app/
│   ├── src/              # 前端 TypeScript（Vite；xterm.js 终端，uPlot 波形）
│   ├── src/app/          # 标签页、会话、设置和工程
│   ├── src/locales/      # zh / en
│   ├── src/pages/        # 终端 / 收发 / 绘图 / 统计 / 烧录 / 协议 / 自动化 / 工具 / 设置
│   ├── src-tauri/        # Tauri 薄胶水（commands / events）
│   └── scripts/          # 构建期回归测试（选择器/冒烟/plot/modbus/tools/DOM）
├── documents/            # 设计与决策单一事实源（契约 / ADR / SPEC，CI 可校验）
├── AGENT.md              # 面向开发者/AI 的架构与分层说明（原 README）
└── screenshoots/         # 界面截图
```

## 📄 许可

[MIT](LICENSE) © [fangxx3863](https://github.com/fangxx3863)

## 🌟 参与开源

本项目已开源至 [github.com/fangxx3863/FXX-MAXCOM](https://github.com/fangxx3863/FXX-MAXCOM)。欢迎 **Star**、提 **Issue**、提交 **PR**，一起共建一个顺手、开源、可扩展的调试工具。

---

<a id="english"></a>

# MAXCOM

> One-stop serial / network debugging and data visualization platform

MAXCOM is a cross-platform desktop tool for embedded and field debugging, with a **Rust + Tauri 2** core and a **TypeScript + Vite + xterm.js + uPlot** frontend. It brings terminal, send/receive, waveform plotting, stats, firmware flashing, protocol parsing and common engineering calculators together in one window, taking aim at the recurring pain points of tools like VOFA+, SuperCom, SSCOM, SerialPlot and SecureCRT.

![Main interface](screenshoots/main_ui_en.png)

## ✨ Features

- **Terminal** — interactive terminal with xterm.js ANSI parsing/rendering and direct keystroke passthrough.
- **Serial port names** — Under Settings → Serial port display name, choose Auto, System friendly name or USB product name (iProduct). On Windows, Auto prefers the product name for generic ports. Changing the label keeps the COM number and the current connection.
- **Log View** — classic serial assistant: timestamps (three formats), auto-coloring, line filtering, HEX display, auto-scroll, smart packet framing.
- **Plot** — real-time waveform with wheel / drag zoom and pan, freeze, two-cursor measurement and CSV / PNG export. Two modes: **Stream** (append each record) and **Package** (redraw a whole array at once, e.g. an FFT computed on the device). Text logs are parsed for names, values and units automatically; Simple Binary and custom frames are also supported.
- **Stats** — RX / TX / rate and channel-metric dashboard.
- **Flash** — probe + chip firmware flashing (.elf / .hex / .bin / .uf2), optional verify / reset after flashing, and flash-and-open RTT.
- **Signal analysis** — Compute an FFT from raw samples with a rectangular, Hann or Hamming window and optional dB scaling. Add a math channel, use single, auto or normal triggering, or choose two channels for XY plots.
- **Protocols** — Modbus RTU, classic CAN / SLCAN and AT commands. Import a DBC and plot decoded signals. The AT panel includes modem templates, response timing and URC indicators.
- **Projects and replay** — Export a tab to `.maxcomprj` in Settings. Projects include connection settings, commands, rules and plot configuration. SSH passwords stay out of the file. Opening a project creates a new tab without connecting or sending. Play timestamped logs at different speeds, pause or seek. Untimed captures use a fixed interval.
- **Automation** — Use text, regular expressions or hex bytes to trigger replies and alerts. Build sequences with sends, waits, delays and repeats. Verify the target and commands before starting. Plans support JSON import and export, with reports for test runs.
- **Tools** — 40+ embedded engineering calculators (hand-drawn circuit diagrams, clickable binary code wheels, KaTeX formula rendering):
  - Circuit: 555 timer / attenuator (Pi / Bridged-T / Reflex / T) / Ohm's law / LED current limit / voltage divider / current divider / RC time constant / reactance / filter / three-phase power
  - Components: resistor color code / 3-digit and EIA-96 SMD resistors / SMD capacitors / capacitor conversion / series-parallel R-C / NTC thermistor
  - High-frequency PCB: trace impedance / conductor width (IPC-2221) / frequency-wavelength / wire gauge AWG
  - Unit conversion: length / weight / volume / temperature / pressure / energy / power / force / inductance
- **MCP (AI access)** — built-in MCP server (loopback only) that exposes serial / USB / HID / probe enumeration, session I/O, stats and firmware flashing as MCP tools, so any MCP client can drive a live debugging session.
- **Bilingual UI** — Chinese / English interface language toggle that applies instantly and persists.
- **Multiple themes** — follow system, light, dark, colorful, 23 in total; switch from the palette icon in the title bar, and the terminal, plots and pop-out windows follow.

## 🖥 Connections

Serial, USB (WinUSB), HID, TCP client and server, UDP, Telnet, SSH and RTT (debug probe), with common controls like DTR / RTS / auto-reconnect.

Select **TCP Server**, enter a local IP and port, then click **Start listening**. The default `127.0.0.1:8888` accepts local connections only. For LAN access, enter the IP of the local network adapter. Blue means waiting, green means ready to exchange data. Each tab accepts one client at a time and closes additional connections. When the client leaves, timed and looped sends stop and the listener waits for the next client. **Stop listening** releases the port.

## 🤖 AI integration (MCP)

MAXCOM starts a **Model Context Protocol** server on launch, exposing its capabilities to AI assistants:

- **Endpoint**: `http://127.0.0.1:8765/mcp` (Streamable HTTP)
- **Security boundary**: **loopback only** — it can read/write serial ports and flash firmware
- **Toggle & port**: Settings → "AI access (MCP)" switches it on/off, changes the listen port
  and copies the endpoint; **a busy port is auto-incremented** (the UI shows the actual port —
  configure your client with that)
- **Environment**: `MAXCOM_MCP=off` force-disables it and `MAXCOM_MCP_PORT=9000` pins the port
  (both take precedence over the UI)
- **Capabilities** (32 tools): list serial ports (with VID/PID/serial/manufacturer), list USB / HID /
  probes / chips, list and inspect sessions, connect / disconnect / send / read back I/O, stats and
  plot snapshots, DTR / RTS, auto-reconnect, binary capture, probe-rs flashing, X/Y/ZMODEM transfer
- **Debugging** — `wait_for_pattern`, `send_and_expect`, `get_plot_stats` and `modbus_request`, plus resources for session state and recent input and two troubleshooting prompts.
- **In sync with the UI**: AI connections and I/O act on **the tab you are viewing** — indicator,
  log view, terminal and stats all share one link. Serial ports are exclusive, so a shared session
  also avoids "the AI holds the port and the UI can't connect"

Add the endpoint above as an MCP server in your client (WorkBuddy / Claude / Cursor…).
See [ADR-0021](documents/01-decisions/0021-mcp-server.md) for the design rationale.

## 🧱 Tech stack

| Layer | Technology |
|---|---|
| Desktop shell | Tauri 2 (Rust) |
| Core engine | Rust workspace (`maxcom-core` pure logic + `maxcom-engine` transport layer) |
| AI access | `maxcom-mcp` (MCP server, rmcp + axum, desktop only) |
| Frontend | TypeScript + Vite 8 (strict mode) |
| Terminal | xterm.js |
| Waveform | uPlot |
| Formula rendering | KaTeX |

Hard layering rule: **core must not depend on engine; engine must not depend on tauri**. All business logic lives in the Rust pure-logic core (fully unit-tested); the frontend is thin glue that only passes parameters and renders.

## 🚀 Development / Build

```bash
# Core engine tests (no system dependencies)
cargo test --workspace

# Frontend
cd app
npm install
npm run dev          # browser demo mode (auto-injects a mock backend), http://localhost:1420
npm run build        # selectors, icons, tsc and both Vite entries
npm test             # parallel regressions. npm run check runs both steps

# Desktop (Windows recommended target; Linux requires webkit2gtk-4.1 dev package)
npm run tauri dev
npm run tauri build  # NSIS installer
```

From the repository root, run `cargo bench -p maxcom-core --bench stream`. At 1 and 5 Mbps with 8N1, a 10 ms payload is 1,000 or 5,000 bytes. Framing, coloring, filtering and ASCII parsing are timed independently. Divide each batch time by 20 or 100 to get time per line. FFT timings cover one 1,024-sample window. These in-memory measurements exclude device and UI latency.

## 📦 Release artifacts

PR workflows provide a `MAXCOM-windows-x64` artifact. Successful upstream main builds refresh the [Windows beta](https://github.com/fangxx3863/FXX-MAXCOM/releases/tag/beta) with a portable EXE and SHA-256 checksum.

Pushing a `v*` tag creates a release automatically. Tags containing `-` (for example `v0.2.0-rc.1`) are marked as pre-releases.

- **Windows**: NSIS installer, portable single-file `.exe`, and portable `.zip`
- **Linux**: `.deb` / `.AppImage`, portable single-file, and portable `.zip`
- **macOS** packages a `.dmg` and a portable `MAXCOM.app` `.zip` when the build succeeds.
- **Android**: installable `.apk` with [USB serial](app/scripts/android/README.md) over OTG.

## 📁 Project structure

```
FXX-MAXCOM/
├── crates/
│   ├── maxcom-core/      # pure logic engine (encoding/framing/filtering/stats/plot parsing), fully unit-tested
│   ├── maxcom-core/benches/  # Criterion streaming and FFT benchmarks
│   ├── maxcom-engine/    # transport layer (serial/TCP/UDP/SSH/Telnet/RTT/USB/HID) + session thread orchestration
│   └── maxcom-mcp/       # MCP server (AI tool interface, feature `server`)
├── app/
│   ├── src/              # frontend TypeScript (Vite; xterm.js terminal, uPlot waveform)
│   ├── src/app/          # tabs, sessions, settings, projects
│   ├── src/locales/      # zh / en
│   ├── src/pages/        # terminal / log view / plot / stats / flash / protocol / automation / tools / settings
│   ├── src-tauri/        # Tauri thin glue (commands / events)
│   └── scripts/          # build-time regression tests (selectors/smoke/plot/modbus/tools/DOM)
├── documents/            # single source of truth for design & decisions (contracts / ADR / SPEC, CI-validated)
├── AGENT.md              # architecture & layering guide for developers/AI (former README)
└── screenshoots/         # UI screenshots
```

## 📄 License

[MIT](LICENSE) © [fangxx3863](https://github.com/fangxx3863)

## 🌟 Contributing

This project is open source at [github.com/fangxx3863/FXX-MAXCOM](https://github.com/fangxx3863/FXX-MAXCOM). We welcome **Stars**, **Issues** and **PRs** — let's build a handy, open, extensible debugging tool together.
