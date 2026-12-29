# FXX-MAXCOM

一站式串口/网络调试与数据可视化平台。设计文档在 [`documents/`](documents/README.md)。

## 主分支 `main`（ADR-0018）

桌面端以 **Rust + Tauri 2** 重写（supersedes ADR-0005/0006/0017）。原 Python 实现已从本分支移除，
需要参照时 `git checkout main` 查看。

```
crates/
  maxcom-core/      纯逻辑引擎（编码/分包/分行/过滤/染色/统计/绘图解析），全量单测
  maxcom-engine/    传输层（串口/TCP/UDP/SSH/Telnet/RTT/USB/HID）+ 会话线程编排
  maxcom-mcp/       MCP 服务端（AI 工具接口，feature `server`，见 ADR-0021）
app/
  src/              前端 TypeScript（Vite；终端用 xterm.js，波形用 uPlot；图标一律用 icons.ts 自绘 SVG，不用 Emoji）
  src-tauri/        Tauri 薄胶水（commands/events + MCP 服务启动）
documents/          设计与决策单一事实源（契约/ADR/SPEC 不变）
```

## MCP（AI 接入）

桌面端启动时会拉起一个**只监听回环地址**的 MCP 服务（Streamable HTTP，默认
`http://127.0.0.1:8765/mcp`），把串口/USB/HID/探针枚举、会话收发、统计、固件烧录
暴露为 MCP 工具，供任意 MCP 客户端（WorkBuddy / Claude / Cursor…）接入。

- 开关/端口：设置页 →「AI 接入（MCP）」（可停止/重开、改监听端口、复制端点）；持久化在前端设置里
- 端口冲突：绑定失败（`AddrInUse`）时**自动 +1 重试**（最多 32 次）；界面提示实际端口 ——
  任何地方都**不许假定实际端口 == 请求端口**（状态里 `port` 与 `requested_port` 是分开的）
- 作用目标：工具省略 `session` 时作用于**用户当前查看的标签页**（前端 `activate()` 时经
  `set_active_session` 同步），因此 AI 的连接/收发与界面是同一条链路、实时可见
- 环境变量（均优先于界面）：`MAXCOM_MCP=off` 强制关闭、`MAXCOM_MCP_PORT=9000` 锁定端口
- 仅桌面端编译（`desktop` feature）；工具实现见 [`crates/maxcom-mcp`](crates/maxcom-mcp)，
  设计决策见 [ADR-0021](documents/01-decisions/0021-mcp-server.md)

## 模块入口

- `maxcom-core/src/plot/{ascii,ascii_line}/` 处理跨行状态与单行语法，`plot/analysis/` 处理 FFT、数学通道和触发。协议编解码在 `protocol/`，规则与序列状态机在 `automation.rs`。工程 ZIP 的内存编解码在 `project.rs`。
- `maxcom-engine/src/session/` 管理会话、重连、原始流分发和捕获。`replay.rs` 按时间线注入离线数据。`automation.rs` 处理实时会话上的动作，不能把回放流当成要应答的设备。
- `maxcom-mcp/src/server/tools/` 按领域注册工具，`server/context.rs` 提供只读资源和模板。等待、发送匹配、绘图统计、Modbus 的接口见 ADR-0021。
- `app/src/main.ts` 负责装配，`app/src/app/` 管理各控制器，`app/src/pages/tools/` 管理工具卡片。增改语言词条要同步 `app/src/locales/{zh,en}.ts`。

## 开发

```bash
cargo test --workspace
cargo test -p maxcom-mcp --features server
cargo bench -p maxcom-core --bench stream
cd app && npm ci
npm run check                     # 先构建，再并行回归
# 前端演示可单独运行 npm run dev
cargo tauri dev                   # 桌面外壳（Windows/macOS 或装了 webkit2gtk 的 Linux）
```

技术栈与分层规则见 [ADR-0018](documents/01-decisions/0018-rust-tauri-rewrite.md)。

### 性能对比

在同一台机器、相同构建配置下先跑 `cargo bench -p maxcom-core --bench stream -- --save-baseline before`，再对修改后的代码跑 `cargo bench -p maxcom-core --bench stream -- --baseline before`。按 8N1 的 10 ms 载荷统计，1 Mbps 每批 20 行，5 Mbps 每批 100 行，每行 50 字节。FFT 单独按窗口统计。不要将 CPU 吞吐量当成硬件链路实测值。
