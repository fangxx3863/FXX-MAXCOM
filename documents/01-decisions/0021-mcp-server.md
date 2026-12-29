# ADR-0021: MCP 服务端 —— 内嵌 Streamable HTTP + 全量工具

- 状态：**accepted**
- 日期：2026-10-09
- 裁决人：项目负责人（口头指令："增加 MCP 功能，能够使 AI 连接 MCP 获得列出串口、获取串口信息等等的功能"；
  并就形态/范围/实现三项明确选择：**内嵌 HTTP** / **全量（含烧录）** / **官方 rmcp SDK**）
- Supersedes：无
- 涉及契约：无新增契约文件；工具入参直接复用 `transport.schema.json` 对应的 Rust DTO
  （`ConnConfig` / `FlashConfig` / `ModemProtocol`）

## 背景

MAXCOM 已是完整的串口/网络调试台，但所有能力都只能由人在界面上操作。要让 AI 助手参与调试
（"帮我看看这个板子在发什么"、"试几个波特率"、"把这版固件烧进去"），需要一个标准化的、
可被任意 MCP 客户端接入的接口。

需求边界（本轮明确）：

1. 列出串口并给出**足够选设备的信息**（原生 `PortInfo` 此前只有 `device` + `description`，
   到了多设备/多 USB 转串口场景就分不清哪个是哪个）；
2. 不只是枚举，还要能**操作真正的会话** —— 打开端口、发命令、读回响应、看统计、烧录。

## 决策

### 部署形态：内嵌 Streamable HTTP

在运行中的 MAXCOM 进程内起一个 MCP 服务（`axum` + rmcp 的 `StreamableHttpService`），
AI 客户端通过 URL 接入。

| 方案 | 取舍 |
|---|---|
| **内嵌 HTTP（选定）** | AI 操作的是**用户眼前那个会话**：已打开的串口、正在刷的日志、当前统计。单一事实源，不存在"GUI 占着串口、MCP 打不开"的双开冲突。代价：应用必须在运行；需要一个本地监听端口。 |
| 独立 stdio 二进制 | 不依赖 GUI 在跑、无监听端口，但看不到也动不了 GUI 的会话；且它自己 `open()` 同一个串口会因被占用而失败（`serialport` 单开）。 |
| 混合（stdio 桥接 HTTP） | 兼容性最好，但要多维护一条 stdio↔HTTP 转发链路。本轮不做。 |

### 安全边界：硬约束只绑回环

这个服务能开串口、发任意字节、把固件烧进芯片。因此 `serve_http` **拒绝**任何非回环绑定地址
（`io::ErrorKind::InvalidInput`），而不是"警告后继续"—— 一旦监听 `0.0.0.0`，同网段任何人
都能远程刷写你的设备，且没有任何鉴权层能挡住（MCP 客户端普遍不带凭据）。

关闭与改端口走环境变量：`MAXCOM_MCP=off`、`MAXCOM_MCP_PORT=<port>`（默认 8765）。
环境变量是**硬开关**，优先级高于设置页的界面开关 —— 否则用户设了 `off` 却被界面重新打开，
「我明明关了」会变成安全错觉；界面尝试打开时会显式报出「已被环境变量强制关闭」。

### 实现：官方 rmcp SDK

`rmcp = "3.5"`（`default-features = false`，features：`server` + `macros` + `transport-streamable-http-server`）。

选官方 SDK 而非手写 JSON-RPC：MCP 规范仍在演进（transport 语义、capability 协商、
会话管理都在动），手写实现会持续产生"规范已改但我们对不上"的维护成本。
代价是引入较重的依赖树（tokio / axum / hyper / tower / schemars / sse-stream）。

### 工具范围：全量（含烧录）

| 分组 | 工具 |
|---|---|
| 发现（只读） | `list_serial_ports`、`list_usb_devices`、`list_hid_devices`、`list_probes`、`list_chips`、`list_sessions`、`server_info` |
| 会话状态（只读） | `get_session_status`、`get_stats`、`read_io`、`get_plot_snapshot`、`get_capture_state` |
| 会话控制 | `connect`、`cancel_connect`、`disconnect`、`close_session`（标签页的会话只断开）、`send`、`set_dtr`、`set_rts`、`set_auto_reconnect`、`set_log_options`、`clear_log` |
| 调试查询（只读） | `wait_for_pattern`、`get_plot_stats` |
| 发送与应答 | `send_and_expect`、`modbus_request` |
| 捕获 | `start_capture`、`save_capture`、`cancel_capture` |
| 烧录 / 文件传输 | `flash_firmware`、`modem_transfer`、`cancel_modem_transfer` |

**不纳入**：纯 UI 妆点（自动染色规则、行过滤规则、主题、绘图配色）。它们只影响界面观感，
不改变数据或设备状态；放进工具面只会增加 LLM 的选择负担。

### 闭环调试

四个工具沿用已有会话寻址规则。它们不会创建会话、打开串口或主动重连。

- `wait_for_pattern` 从调用时刻等待新的 RX 字节。传入 `since_seq` 时先检查该序号之后的环内数据，历史已丢失则返回错误。需要检查启动日志时，可用上次 `read_io` 返回的 `max_seq` 续读。
- `send_and_expect` 接受与 `send` 相同的发送字段，先验证匹配式，再发送一次。以引擎写入前记录的 TX 为界，只检查这次发送之后的 RX，保留写入返回前到达的快速应答。
- 两者都需要 `pattern`，`pattern_type` 可选 `regex`（默认）或 `hex`。匹配式最多 4096 字节。支持跨接收块匹配，最近 128 KiB 的连续 RX 始终保留，更长的正则跨度可能被滚动窗口截断。返回值中的 `start_byte`、`end_byte` 是相对本次 RX 起点从零开始的左闭右开字节位置。上下文同时给出 UTF-8 文本和 HEX，`context_bytes` 默认 512，最大 4096。未匹配时返回 `timed_out: true` 和末尾片段。
- `get_plot_stats` 返回当前绘图缓冲的通道名、单位、有效样本数 `count`、均值 `mean`、总体标准差 `std`、极值 `min/max`、峰峰值 `peak_to_peak` 和最新有限值 `last`。沿用引擎在抽稀前计算的指标，空通道计数为零，其余指标为 null。
- `modbus_request` 在已有链路收发 Modbus RTU 原始帧。指定 `unit`（1–247）、十进制 `function` 和零基 `address`。读 1/2（最多 2000 位）和 3/4（最多 125 个寄存器）用 `quantity`。写 5/6 用单个元素的 `values` 数组，写 15/16 最多 1968 位或 123 个寄存器，线圈值仅允许 0/1。应答校验从站、功能码、长度、CRC 和写回显。成功返回 `bits`、`registers` 或 `written`，设备异常返回 `exception_code`。校验失败或超时返回 `ok: false` 和 `error`。写操作会改变设备状态，必须确认站号和目标地址，且应关闭物理链路的本地回显，尤其是请求和响应相同的 5/6。
- 等待应答的 `timeout_ms` 默认为 3000，上限 120000，0 表示仅检查已到达数据。发送工具在写入完成后开始计时，写超时由传输层控制。同一会话只允许一笔 `send_and_expect` 或 `modbus_request` 在途，不自动重发。普通发送和外部流量仍可能干扰设备应答，调试期间应避免其他发送源。

以下是两个调用参数示例。

```json
{"text":"AT","newline":"crlf","pattern":"OK|ERROR","timeout_ms":1000}
```

```json
{"unit":1,"function":3,"address":0,"quantity":2}
```

### 只读资源与排障模板

`resources/list` 列出 `maxcom://active/status`（活动会话状态与统计）和 `maxcom://active/log`（最新 RX 文本，最多 16 KiB 原始字节）。`resources/read` 按请求时的活动页面取 JSON，不创建会话。日志只含 RX，仍可能包含设备回显或敏感信息。`prompts/list` 和 `prompts/get` 提供 `serial-garbled` 与 `boot-log` 两个只读诊断模板，读取模板不会触发设备操作。

### 架构落位：新增 `crates/maxcom-mcp`

```
maxcom-core          纯逻辑
  └ maxcom-engine    传输 + 会话编排
      └ maxcom-mcp   ← 新增：MCP 协议与工具契约（不依赖 Tauri）
          └ app/src-tauri   只实现 Backend（会话寻址）+ 启动 HTTP 服务
```

分层不破（core ↛ engine ↛ tauri 原样保持）。`maxcom-mcp` 对上层只要求一件事 ——
`Backend` trait（`list_sessions` / `session` / `session_or_create` / `close_session`）；
其余工具全部直接调用 engine 的自由函数（`discover_serial_ports`、`discover_probes`、
`chip_list`、`flashing::flash`…），因此这个 trait 只有 4 个方法，Tauri 侧实现约 20 行。

### 入参契约：复用引擎 DTO，不镜像

MCP 工具需要 JSON Schema，而 `ConnConfig`/`FlashConfig` 此前只派生 `Serialize`/`Deserialize`。
本 ADR 选择**给 engine 加一个可选 feature `schema`**（`dep:schemars`，纯编译期派生），
而不是在 MCP 侧镜像一份 DTO —— 镜像会产生"契约文档 / 引擎 / AI 工具"三份定义，
是这类项目最典型的长期腐化源。

工具**输出**刻意用 JSON 文本而非 rmcp 的结构化输出（`Json<T>`）：后者要求返回类型派生
`JsonSchema`，会把 schemars 一路传染到 `maxcom-core`（`StatsSnapshot`/`ChannelMetrics`…）。
入参 schema 才决定 LLM 调用准确率，出参用 JSON 文本信息量不减。

### 引擎侧新增：会话级 I/O 环形缓冲

`read_io` 需要"最近发生了什么"，但后端此前**没有任何可查询的历史**（日志只经回调流向
前端 `LogViewPage.rows`，后端不留存）。因此在 `SessionManager` 加一个固定上限（512 KiB、
丢最旧）的环形缓冲：读线程记 RX、`send()` 记 TX，每块带单调递增 `seq` 与墙钟 `ts_ms`。
语义贴着 ADR-0015 的"单一原始流"—— 存原始字节，不做染色/过滤，AI 看到的是事实而非渲染结果。

跨重连保留（挂在 `SessionManager` 而非 `Active` 上）。`clear_log` 会同时清缓冲，
但**不与前端的 `Cmd::ClearLog` 合并**：前端清屏不该抹掉 AI 正在读的历史。

### feature 门控

`maxcom-mcp` 的实现整体位于其 `server` feature（默认关）。这样工作区 CI 的轻量路径
`cargo clippy/test --workspace --no-default-features` 不会被 rmcp/axum/probe-rs 拖慢；
由 `app/src-tauri` 的 `desktop` feature 打开（`maxcom-mcp/server`），移动端不编译。
CI 另加专门步骤覆盖 `--features server` 的 clippy 与 test。

R7 技术栈锁以本 ADR 追加 `rmcp` / `axum` / `schemars` 三枚 crate 入锁（`tokio`、`tokio-util`
engine 已在用）。

### 端口：可配 + 冲突时自动 +1

- **可配**：设置页「监听端口」；前端持久化（与开关同一模式），启动时同步给后端。
  正在运行时改端口会**重启监听**（先停旧再按新端口拉起）—— 端口要写进客户端配置，
  改了不重启等于没改。
- **环境变量优先**：`MAXCOM_MCP_PORT` 存在时端口被锁定，界面输入框禁用并说明原因。
  与 `MAXCOM_MCP=off` 同一取向：环境变量是运维/自动化场景的硬设定，不该被界面悄悄改掉。
- **冲突自动 +1**：绑定返回 `AddrInUse` 时按 `port+1` 重试，最多 `MAX_PORT_PROBES`（32）次。
  只对"被占用"让格 —— 权限不足（<1024）之类让格也没用，直接上报。请求端口 0（交给内核分配）
  不参与自增，那是"随便给一个"的语义。
- **不许假定实际端口 == 请求端口**：这是自增带来的隐形前提。`HttpHandle` 同时给出
  `local_addr` 与 `requested_port`，状态里也拆成 `port` / `requested_port` 两个字段。
  一旦有人（包括未来的我自己）图省事写成 `local_addr.port()` 之外的值，
  用户拿到的端点就会指向没人监听的端口，而现象只是"客户端连不上"。
- **界面必须提示自增**：端点显示**实际**端口，状态行给出「端口 X 被占用，已自动改用 Y」。
  这是自增的代价所在 —— 用户照着请求端口去配客户端会连不上。

### 设置页接线（前端）

设置页新增「AI 接入（MCP）」卡片：开关、只读端点输入框 + 复制按钮、三态状态行。

- **开关持久化沿用项目既有模式**：与窗口尺寸记忆一致（前端 `localStorage` 持久化 +
  启动时同步给后端），而不是在 Rust 侧另建一套配置存储。代价是启动时有约一秒服务处于
  「默认开启」而用户上次选择是关闭的窗口；要保证全程关闭请用 `MAXCOM_MCP=off`。
- **状态是全局的，但设置页 DOM 是每标签页克隆一份**（`PRISTINE` → `SessionApp.el`），
  因此状态变更要广播到所有标签页；并缓存最近一次状态，供新建标签页立即渲染，
  不必每个标签页都打一次 IPC。
- **三态渲染把「启动失败」排在「实际运行」之前**：开关是开的但没在跑，若被渲染成
  「运行中」，用户据此去配客户端只会连不上。
- **端点始终显示**（未运行时给出「若开启会是这个地址」），用户随时能复制，
  不必先成功启动一次。
- **「恢复默认」保留开关**：它是功能性设置，不在「恢复外观默认」的语义范围内。

### 默认作用会话 = 用户当前页面（同日修订）

**起因（用户实测）**：MCP 默认在自己另开的隐藏会话上操作，于是打开某个串口后，
用户在主界面再点「连接」同一端口必然失败 —— 而他还看不到 AI 那边在干什么。

两个问题其实是同一个根因的两面：

1. **串口是独占资源。** 两条 `SessionManager` 就是两个设备句柄，第二条 `open()` 必然失败。
2. **隐藏会话没有界面出口。** 它挂的是丢弃式事件出口，AI 的连接/收发在界面上完全不可见。

**决策**：工具省略 `session` 参数时，目标改为**用户在界面上正在查看的那个会话**
（前端在 `activate()` 时通过 `set_active_session` 同步给后端）。

这样拿到的是**同一个 `SessionManager` 本体**，两个问题同时消失：不存在第二个设备句柄，
而且事件本来就按 session 标签路由（`onState` → `sessions.get(e.session)`），
界面的连接指示灯、收发区、终端、绘图、统计全部自动跟上，无需任何额外同步机制。

配套约定：

- `list_sessions` / `get_session_status` 增加 `active` 字段标明哪个是用户当前页面。
- `connect` 在目标会话已连接时**提前**返回可操作的错误（先 `disconnect`，或显式换一个
  `session id`），而不是把引擎的「已有活动连接（单连接设计，先断开再连）」原样抛给 LLM 去猜。
- 显式传入一个**不存在**的 `session id` 仍会新建无界面的独立会话 —— 保留「AI 要一条
  不打扰用户的链路」这个能力，但必须显式要求，不再是默认行为。
- 前端 `onLinkUp` 的 DTR/RTS 补发改为**无条件**下发（原先按本地 `connKind === "serial"` 门控）。
  连接可能是 MCP 侧发起的，此时顶栏下拉的选择未必等于真实链路，按 `connKind` 门控会漏掉
  这次补发；非串口传输的 `setDtr/setRts` 是 no-op，多发无副作用。

**配套：连接类型也回填**。同一次修订里给 `ConnState` 加了 `kind`（取值即 `ConnConfig::kind()`），
只在该链路**确实建立/重连中**时给出。前端据此把顶栏「连接类型」下拉切到真实类型 ——
否则会出现「AI 连的是串口，表单整块显示成 TCP」这种肉眼可见的不符。

刻意**只回填类型、不动地址输入**：那几栏是用户"下一次连接"的填写区，覆盖掉会让用户白填；
而本次链路的确切目标由顶栏 `#conn-label`（引擎给的 label，如「串口 COM3 @ 115200」）权威表示。
断开态不回填，让用户自己的选择留着便于原样重连。

`ConnConfig::kind()` 单独存在（而不是让前端再写一份枚举）并由 `kind_matches_serde_tag`
测试盯住与 serde `type` 判别值的一致性 —— 两者漂移会表现为「连接成功后类型下拉变空白」。

## 后果

- 正面：
  - AI 可端到端参与调试：选设备 → 连接 → 发命令 → 读回字节 → 看统计/波形 → 烧录。
  - `PortInfo` 富化（`port_type`/`vid`/`pid`/`serial_number`/`manufacturer`）同时让界面端口下拉
    具备区分多设备的能力；新增字段全部 `Option` + 缺省不序列化，前端契约向后兼容。
  - 工具入参与引擎 DTO 单一事实源，规范或字段变更只需改一处。
- 负面 / 风险：
  - 依赖树显著变重（rmcp + axum + hyper + tower）。仅在 `desktop` feature 下编译，
    但桌面构建时间与产物体积都会增加。
  - MCP 客户端普遍在"用户已授权其访问本机"的前提下工作；服务本身不再是第二道防线 ——
    只绑回环 + 用户自控开关是仅有的边界，这一点已写进 `server_info` 的 `safety` 字段。
  - 环形缓冲的 512 KiB 是固定值：高频大流量（如 1 Mbps 串口）下只够几秒历史。
    需要更长历史用 `start_capture`/`save_capture`（落盘），或后续按需把上限做成可配。
  - 与用户页面共用设置（日志解码/分包选项）意味着 MCP 改这些会**立刻改变界面行为**。
    因此 `set_log_options` 做成**补丁式**（只改给出的字段，其余保持当前值，并回显完整结果），
    非法取值直接报错并列出可选值 —— 不做「缺省即默认值」的整体覆盖：那会让 AI 只想改
    分包方式，却把用户调好的编码/时间戳模式一起冲掉（静默破坏用户页面）。
    改动随即通知界面（`conn://options`），对应标签页的控件跟着更新；否则控件显示旧值，
    用户下次一动又把旧值整体写回去。

## 未纳入本轮

- 未做资源（resources）/提示（prompts）/采样（sampling）能力，只暴露 tools。
- 未做鉴权（token）层：服务只绑回环，且远程客户端无法访问。
