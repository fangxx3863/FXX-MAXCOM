//! 会话事件与序列化数据。公开路径统一由 session 模块再导出。
use super::IoDir;
use maxcom_core::framing::TimestampMode;
use maxcom_core::plot::ChannelMetrics;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;

/// 日志条目 DTO（segments 已染色；前端直接渲染）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntryDto {
    pub ts_ms: u64,
    pub text: String,
    pub segments: Vec<maxcom_core::colorize::ColoredSegment>,
    /// 续行时，用含前缀的整行重新匹配得到的颜色段。text、segments 和 raw_hex 仍然只含本次增量。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repaint: Option<Vec<maxcom_core::colorize::ColoredSegment>>,
    /// 原始行字节的 hex（HEX 显示模式用）
    pub raw_hex: String,
    /// 是否未换行结束的部分行（line 分包空闲封行刷出的中间态，前端应续接到当前行而非断行）
    #[serde(default)]
    pub partial: bool,
    /// 本条数据的来源方向：`rx` = 设备发来（正常接收），`tx` = 本机发送后由本地回显回流。
    ///
    /// 意义：本地回显（`SendPayload.echo`）把发送字节按「到达」投进同一条日志管线，
    /// 于是收发区里会混入自己发的行。方向在这里贴上，前端才能在时间戳后标 ←/→ 区分开；
    /// 缺省为 `rx`，老数据/不关心方向的前端仍按接收渲染。
    #[serde(default)]
    pub dir: IoDir,
    /// 不为 0：本条不是数据，而是缺口。日志线程落后太多，此处跳过了这么多字节（`text` 是给
    /// 捕获文件的说明，界面按自己的语言显示）
    #[serde(default, skip_serializing_if = "is_zero")]
    pub skipped: u64,
}

impl LogEntryDto {
    /// 此处跳过了 `n` 字节
    pub(crate) fn gap(ts_ms: u64, n: u64) -> Self {
        Self {
            ts_ms,
            // 纯 ASCII，与「[TX FAILED]」一致
            text: format!("[SKIPPED {n} BYTES]"),
            segments: vec![],
            repaint: None,
            raw_hex: String::new(),
            partial: false,
            dir: IoDir::Rx,
            skipped: n,
        }
    }
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// 绘图快照 DTO（前端 ~50ms 轮询一次）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlotSnapshotDto {
    pub channel_count: usize,
    pub total_points: usize,
    /// 抽稀为分桶 min/max（尖峰不丢）；非有限值在 JSON 中为 null
    #[serde(with = "maxcom_core::plot::nullable_series")]
    pub series: Vec<Vec<f64>>,
    pub metrics: Vec<Option<ChannelMetrics>>,
    /// ASCII 表头智能识别的通道名（无表头为空，前端回退 CHn）
    #[serde(default)]
    pub channel_names: Vec<String>,
    /// 各通道单位（与 series 等长，无单位为空串）
    #[serde(default)]
    pub channel_units: Vec<String>,
    /// 第 i 个点的样本序号 = first_index + i * index_step
    #[serde(default)]
    pub first_index: u64,
    #[serde(default)]
    pub index_step: u64,
}

/// 连接阶段：驱动前端「连接按钮 / 指示灯」状态机的唯一依据。
///
/// 为什么不能只看 `connected`：连接建立（串口 open、SSH 握手，最长 20s）与掉线重连
/// 都是**过程**而非瞬时状态，前端必须能区分「正在连」与「连不上」，才能把按钮切成
/// 「取消 + 转圈」让用户随时放弃（ADR-0020）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConnPhase {
    /// 未连接（空闲）
    #[default]
    Disconnected,
    /// 正在建立连接（按钮 = 取消 + 转圈）
    Connecting,
    /// 掉线后自动重连中（按钮 = 取消 + 转圈，`attempt` = 已尝试次数）
    Reconnecting,
    /// 链路可用
    Connected,
    /// 连接/会话异常结束且不会自动恢复（原因见 `error`）
    Failed,
    /// 用户主动取消连接尝试
    Cancelled,
}

/// 连接状态事件
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnState {
    /// 链路是否可用（自动重连退避期间为 false —— 此时会话仍在，但收不到数据）
    pub connected: bool,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub error: Option<String>,
    /// 连接阶段（旧前端缺省视为 `disconnected`，向后兼容）
    #[serde(default)]
    pub phase: ConnPhase,
    /// 自动重连已尝试次数（`phase == reconnecting` 时有意义）
    #[serde(default)]
    pub attempt: u32,
    /// 实际链路类型（`ConnConfig::kind()` 的取值）。**只在这条链路确实建立/重连中时给出**。
    ///
    /// 用途：前端据此回填顶栏「连接类型」下拉 —— 连接可能由 MCP/AI 侧发起，
    /// 此时下拉还停在用户上次的选择上，显示会与真实链路不符。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// TCP 服务端保持监听时 connected 为 true；没有客户端时省略 tcp_peer。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp_peer: Option<String>,
    /// 链路正常，但有件事该让用户知道（目标停在断点、RTT 因烧录暂停等）。
    /// 见 `TransportRead::notice`；情况解除后随下一条状态消失
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

impl ConnState {
    /// 链路可用
    pub(super) fn up(label: String) -> Self {
        Self {
            connected: true,
            label,
            error: None,
            phase: ConnPhase::Connected,
            attempt: 0,
            kind: None,
            tcp_peer: None,
            notice: None,
        }
    }

    /// 会话结束且不再重连（有 error 归为 failed，否则为普通断开）
    pub fn down(label: String, error: Option<String>) -> Self {
        Self {
            connected: false,
            phase: if error.is_some() {
                ConnPhase::Failed
            } else {
                ConnPhase::Disconnected
            },
            label,
            error,
            attempt: 0,
            kind: None,
            tcp_peer: None,
            notice: None,
        }
    }

    /// 正在建立连接
    pub(super) fn connecting() -> Self {
        Self {
            connected: false,
            label: String::new(),
            error: None,
            phase: ConnPhase::Connecting,
            attempt: 0,
            kind: None,
            tcp_peer: None,
            notice: None,
        }
    }

    /// 掉线后自动重连中（带原因与已尝试次数）
    pub(super) fn reconnecting(label: String, error: Option<String>, attempt: u32) -> Self {
        Self {
            connected: false,
            label,
            error,
            phase: ConnPhase::Reconnecting,
            attempt,
            kind: None,
            tcp_peer: None,
            notice: None,
        }
    }

    /// 用户取消连接尝试
    pub(super) fn cancelled() -> Self {
        Self {
            connected: false,
            label: String::new(),
            error: None,
            phase: ConnPhase::Cancelled,
            attempt: 0,
            kind: None,
            tcp_peer: None,
            notice: None,
        }
    }

    /// 标注这条状态所属的**实际链路类型**（`ConnConfig::kind()`）。
    ///
    /// 只在链路建立 / 重连中调用 —— 前端据此把顶栏「连接类型」下拉回填成真实类型
    /// （连接可能是 MCP/AI 侧发起的，下拉里未必是它）。断开态不标，
    /// 让用户自己的选择保留在界面上，便于原样重连。
    pub(super) fn with_kind(mut self, kind: &'static str) -> Self {
        // 离线源不是用户可选择的物理传输，回放期间保留原来的下拉选择。
        self.kind = (kind != "replay").then(|| kind.to_string());
        self
    }

    pub(super) fn with_tcp_peer(mut self, peer: Option<&SocketAddr>) -> Self {
        self.tcp_peer = peer.map(ToString::to_string);
        self
    }

    pub(super) fn with_notice(mut self, notice: Option<String>) -> Self {
        self.notice = notice;
        self
    }
}

/// 上层事件出口（src-tauri 实现 = tauri emit；测试实现 = 内存记录）
pub trait SessionEvents: Send + Sync {
    fn raw(&self, data: &[u8]);
    fn entries(&self, entries: &[LogEntryDto]);
    fn state(&self, state: &ConnState);
    /// 选项被界面以外的一方（MCP）改了，见 [`super::SessionManager::announce_options`]
    fn options(&self, _options: &SessionOptions) {}
}

/// 界面上有对应控件、而 MCP 也能改的那些选项
#[derive(Debug, Clone, Serialize)]
pub struct SessionOptions {
    pub auto_reconnect: bool,
    pub capturing: bool,
    pub log: LogOptions,
}

/// 日志路径选项
#[derive(Debug, Clone, Serialize)]
pub struct LogOptions {
    pub idle_timeout_ms: u64,
    pub timestamp_mode: TimestampMode,
    pub encoding: String,
    /// 分包方式："timeout"=空闲超时封行（默认）；"line"=仅按换行符分包，不做空闲封行
    pub split_mode: String,
}

impl Default for LogOptions {
    fn default() -> Self {
        Self {
            idle_timeout_ms: 10,
            timestamp_mode: TimestampMode::Absolute,
            encoding: "auto".into(),
            split_mode: "line".into(),
        }
    }
}
