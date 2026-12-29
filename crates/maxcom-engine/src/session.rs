//! 会话编排：连接生命周期（含自动重连）+ 引擎线程组 + 对上层的批量回调。
//!
//! 线程模型（ADR-0015 各引擎独立解析）：
//! - 读线程：阻塞读传输 → 发布 raw 事件 + Bus 扇出；**掉线时按退避重连**（可关）
//! - 日志线程：Bus 消费 → 分行 → 解码 → 染色 → 过滤 → 批量 entry 回调（~30ms 合批）
//! - 绘图线程：Bus 消费 → 帧解析 → ChannelStore（前端轮询快照，零事件风暴）
//!
//! 上层通过 [`SessionEvents`] trait 接收回调；测试用内存记录器验证。

use crate::logcapture::{copy_range, LogCapture, LogFmt};
use crate::logpipe::{LogPipe, HEARTBEAT_MS};
use crate::transport::port_ident::{self, PortMemory};
use crossbeam_channel::{bounded, select, tick, Sender, TryRecvError};
use maxcom_core::bus::Bus;
use maxcom_core::colorize::{ColorRule, ColorizeEngine};
use maxcom_core::filter::FilterRule;
use maxcom_core::framing::TimestampMode;
use maxcom_core::plot::buffer::{PlotBuffer, PlotCsvQuery, PlotViewDto, PlotViewQuery};
use maxcom_core::plot::ChannelMetrics;
use maxcom_core::stats::{StatsSnapshot, StatsTracker};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// 二进制捕获落盘：流式写入系统临时目录（分块 flush），避免 1GB 级数据驻留内存。
/// save_capture 把内容写到用户选择的目标路径；成功之后才销毁，临时文件随之删除。
pub(crate) struct CaptureSink {
    pub(crate) path: PathBuf,
    /// 开着就表示有人在用，见 [`remove_stale_captures`]。只在析构时为空
    file: Option<std::fs::File>,
    /// 已完整写进临时文件的字节数（写到一半出错时，文件尾部可能多出残片）
    pub(crate) flushed: u64,
    pub(crate) buf: Vec<u8>,
    total: u64,
    /// 用户已点停止。保存失败时仍留着已捕获的数据，可换个位置再存
    stopped: bool,
    /// 临时文件写不进去了（多半是磁盘满）：保住已捕获的，之后的只计数
    failed: bool,
}

/// 每累计 64KB flush 一次到临时文件（控制写盘粒度，兼顾吞吐与故障丢失面）
const CAP_CHUNK: usize = 64 * 1024;

/// 保证同一毫秒内多次创建临时文件也不同名（并发会话/测试）
static CAP_SEQ: AtomicU64 = AtomicU64::new(0);

impl CaptureSink {
    pub(crate) fn new() -> std::io::Result<Self> {
        let (path, file) = loop {
            let seq = CAP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "{CAP_PREFIX}{}-{}-{seq}.bin",
                std::process::id(),
                unix_ms(),
            ));
            let file = create_owned(&path)?;
            // 刚建好、还没来得及占住，就可能被另一个正在启动的实例当成残留删掉
            if path.exists() {
                break (path, file);
            }
        };
        Ok(Self {
            path,
            file: Some(file),
            flushed: 0,
            buf: Vec::with_capacity(CAP_CHUNK),
            total: 0,
            stopped: false,
            failed: false,
        })
    }

    /// 记下一段数据，返回没能记下的字节数
    pub(crate) fn record(&mut self, data: &[u8]) -> u64 {
        if self.stopped {
            return 0;
        }
        if self.failed {
            return data.len() as u64;
        }
        self.buf.extend_from_slice(data);
        self.total += data.len() as u64;
        if self.buf.len() >= CAP_CHUNK {
            match self.file.as_mut().map(|f| f.write_all(&self.buf)) {
                Some(Ok(())) => {
                    self.flushed += self.buf.len() as u64;
                    self.buf.clear();
                }
                _ => self.failed = true,
            }
        }
        0
    }
}

impl Drop for CaptureSink {
    fn drop(&mut self) {
        self.file = None; // Windows 上开着时谁也删不掉
        let _ = std::fs::remove_file(&self.path);
    }
}

const CAP_PREFIX: &str = "maxcom-capture-";

/// 新建临时文件并占住它，直到关闭（或进程以任何方式结束）
#[cfg(windows)]
fn create_owned(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // 共享读写而不共享删除：别人删它会失败
    let share = 0x1 | 0x2; // FILE_SHARE_READ | FILE_SHARE_WRITE
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .share_mode(share)
        .open(path)
}

#[cfg(not(windows))]
fn create_owned(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    // 不支持锁的文件系统上，别人也锁不了，于是不会删
    if let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
        let _ = std::fs::remove_file(path); // 有人抢先锁住，那就是正要删它；调用方会另起一个
    }
    Ok(file)
}

/// 删掉以往运行（崩溃、被强行结束）留下的捕获文件。可能有几个实例同时在跑，
/// 别人正开着的不动；不靠文件名里的进程号判断，它会被后来的进程重复使用。
pub fn remove_stale_captures() {
    let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in dir.flatten() {
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if is_file && entry.file_name().to_str().is_some_and(is_capture_name) {
            let path = entry.path();
            // Windows 上正开着的本就删不掉
            #[cfg(not(windows))]
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            #[cfg(not(windows))]
            if file.try_lock().is_err() {
                continue;
            }
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 只认自己起的名字：前缀 + 进程号 - 毫秒 - 序号
fn is_capture_name(name: &str) -> bool {
    let Some(ids) = name
        .strip_prefix(CAP_PREFIX)
        .and_then(|s| s.strip_suffix(".bin"))
    else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    ids.split('-').count() == 3 && ids.split('-').all(digits)
}

/// I/O 记录方向（MCP `read_io` 区分「设备发来的」与「我发出去的」）。
///
/// 直接复用 `maxcom_core::bus::Dir`：总线载荷（谁会到达日志管线）与 I/O 环形缓冲说的是
/// 同一件事，各写一份枚举只会在跨层传参时错配。别名保持既有调用点（`IoDir::Rx`）不变。
pub use maxcom_core::bus::Dir as IoDir;

/// 会话最近 I/O 记录块（原始字节，未解码、未分行）。
///
/// 语义刻意贴着 ADR-0015「单一原始流」：这里存的就是读线程/写路径看到的原始字节，
/// 不做染色/过滤，保证 MCP 侧看到的是事实而非渲染结果。
#[derive(Debug, Clone)]
pub struct IoChunk {
    /// 序号：会话内单调递增。同一毫秒内多块也能精确定序，`io_since` 据此续读。
    pub seq: u64,
    /// 墙钟毫秒（不是单调钟：AI 侧需要能直接读懂"什么时候"）
    pub ts_ms: u64,
    pub dir: IoDir,
    pub data: Vec<u8>,
}

/// 单块上限：一次大读取切分为多块，避免单条记录吃掉整个环（也便于按序续读）。
const IO_CHUNK_MAX: usize = 32 * 1024;
/// 环形缓冲总容量（字节）：超出丢最旧。512 KiB 约合 2 分钟 @ 4 KB/s 的持续流量。
const IO_RING_CAP: usize = 512 * 1024;

/// 会话级 I/O 环形缓冲（固定上限，丢最旧）。
///
/// 为什么需要它：前端只有自己的行模型（`LogViewPage.rows`），后端此前**没有任何**
/// 可查询的历史视图 —— 而 MCP 需要「发一条命令、读回响应」这条最基本的闭环。
/// 这里只保留最近若干字节，长期运行不会无界增长。
#[derive(Default)]
struct IoRing {
    next_seq: u64,
    bytes: usize,
    chunks: VecDeque<IoChunk>,
}

impl IoRing {
    /// 返回所占的序号范围
    fn push(&mut self, dir: IoDir, data: &[u8], ts_ms: u64) -> std::ops::RangeInclusive<u64> {
        let first = self.next_seq + 1;
        for part in data.chunks(IO_CHUNK_MAX) {
            self.next_seq += 1;
            self.bytes += part.len();
            self.chunks.push_back(IoChunk {
                seq: self.next_seq,
                ts_ms,
                dir,
                data: part.to_vec(),
            });
        }
        // 至少保留一块：容量远大于单块上限，正常不会退化为空环
        while self.bytes > IO_RING_CAP && self.chunks.len() > 1 {
            if let Some(old) = self.chunks.pop_front() {
                self.bytes -= old.data.len();
            }
        }
        first..=self.next_seq
    }

    /// 撤回没能发出去的记录
    fn retract(&mut self, seqs: std::ops::RangeInclusive<u64>) {
        self.chunks.retain(|c| !seqs.contains(&c.seq));
        self.bytes = self.chunks.iter().map(|c| c.data.len()).sum();
    }

    /// 取 `seq > after_seq` 的块，累计字节数不超过 `max_bytes`（首块超限也照样返回，保证能推进）。
    fn since(&self, after_seq: u64, max_bytes: usize) -> Vec<IoChunk> {
        let mut out = Vec::new();
        let mut total = 0usize;
        for c in &self.chunks {
            if c.seq <= after_seq {
                continue;
            }
            if !out.is_empty() && total + c.data.len() > max_bytes {
                break;
            }
            total += c.data.len();
            out.push(c.clone());
        }
        out
    }

    fn max_seq(&self) -> u64 {
        self.next_seq
    }

    /// 环内最旧块序号（环为空返回 `next_seq`）。调用方据此识别「中间数据已被覆盖」的断档。
    fn oldest_seq(&self) -> u64 {
        self.chunks.front().map(|c| c.seq).unwrap_or(self.next_seq)
    }

    fn clear(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
    }
}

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
    fn up(label: String) -> Self {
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
    fn connecting() -> Self {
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
    fn reconnecting(label: String, error: Option<String>, attempt: u32) -> Self {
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
    fn cancelled() -> Self {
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
    fn with_kind(mut self, kind: &'static str) -> Self {
        self.kind = Some(kind.to_string());
        self
    }

    fn with_tcp_peer(mut self, peer: Option<&SocketAddr>) -> Self {
        self.tcp_peer = peer.map(ToString::to_string);
        self
    }

    fn with_notice(mut self, notice: Option<String>) -> Self {
        self.notice = notice;
        self
    }
}

/// 上层事件出口（src-tauri 实现 = tauri emit；测试实现 = 内存记录）
pub trait SessionEvents: Send + Sync {
    fn raw(&self, data: &[u8]);
    fn entries(&self, entries: &[LogEntryDto]);
    fn state(&self, state: &ConnState);
    /// 选项被界面以外的一方（MCP）改了，见 [`SessionManager::announce_options`]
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

/// 发送负载：文本或 hex 二选一（对齐发送面板）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendPayload {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub hex: Option<String>,
    /// 追加换行："none" | "\n" | "\r" | "\r\n"
    #[serde(default)]
    pub newline: String,
    /// 本次发送是否参与本地回显（设备不回显时也能在收发区看到自己发了什么）。
    /// 默认 false：终端击键、发文件分块、Modbus 组帧等都不该被当成接收内容刷进日志。
    #[serde(default)]
    pub echo: bool,
}

#[derive(Clone)]
struct ColorSettings {
    master: bool,
    ansi_yield: bool,
    builtins: bool,
    rules: Vec<ColorRule>,
}

enum Cmd {
    SetLogOptions(LogOptions),
    SetFilters(Vec<FilterRule>),
    SetColorRules(ColorSettings),
    ClearLog,
}

/// 会话运行时状态：读线程写入、命令/查询侧读取（Arc 共享，避免为查询加锁）。
///
/// `alive` 让上层能识别「会话已终结但 `active` 尚未回收」的残留：此时必须按未连接
/// 上报（否则前端会拿到 `connected: true`，进而出现「点连接先断开再连、连不上弹报错」）。
#[derive(Default)]
struct SessionStatus {
    /// 会话是否仍在（false = 已终结，`active` 可安全回收）。用锁而非原子量，见 [`Self::end`]
    alive: Mutex<bool>,
    /// 链路是否可用（自动重连退避期间为 false）
    link: AtomicBool,
    /// 是否正在自动重连
    reconnecting: AtomicBool,
    /// 自动重连已尝试次数（重连成功后归零）
    attempt: AtomicU32,
    /// 最近一次错误（掉线原因 / 重连失败原因）
    last_error: Mutex<Option<String>>,
    /// 见 [`ConnState::notice`]
    notice: Mutex<Option<String>>,
    /// 每位客户端分配独立标识；即便复用同一源端口，也不能接到前一人的排队发送。
    tcp_peer: Mutex<Option<Arc<SocketAddr>>>,
}

impl SessionStatus {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            // 会话刚装好 = 读线程在跑、链路可用（`link` 默认 false 会让
            // conn_state() 在连接成功的瞬间误报「未连接」→ 前端再点连接被判重复连接）
            alive: Mutex::new(true),
            link: AtomicBool::new(true),
            ..Default::default()
        })
    }

    fn is_alive(&self) -> bool {
        *self.alive.lock().unwrap()
    }

    /// 标记会话终结，同时发出终结事件。两者须是一步：先标记，新连接的「连接中」可能抢在
    /// 本会话的「已断开」之前；先发事件，用户立刻点连接又会被判「已有活动连接」。
    fn end(&self, notify: impl FnOnce()) {
        let mut alive = self.alive.lock().unwrap();
        self.link.store(false, Ordering::Relaxed);
        self.reconnecting.store(false, Ordering::Relaxed);
        *alive = false;
        notify();
    }

    fn set_error(&self, e: impl Into<String>) {
        *self.last_error.lock().unwrap() = Some(e.into());
    }

    fn clear_error(&self) {
        *self.last_error.lock().unwrap() = None;
    }

    fn error(&self) -> Option<String> {
        self.last_error.lock().unwrap().clone()
    }
}

/// 连接尝试（前端点击「连接」后、连接真正建立前）
struct ConnAttempt {
    /// 连接代次：取消/新尝试都会使旧代次作废，迟到的 open 结果据此丢弃
    gen: u64,
    /// 取消位：置位后本次尝试的结果（无论成功失败）一律丢弃
    cancel: Arc<AtomicBool>,
}

/// DTR / RTS 的设定值；`None` = 用户没动过，保持系统打开端口时的电平
#[derive(Clone, Copy, Default)]
struct ControlLines {
    dtr: Option<bool>,
    rts: Option<bool>,
}

impl ControlLines {
    /// 重新打开设备后恢复电平
    fn apply(self, w: &mut dyn super::transport::TransportWrite) {
        if let Some(on) = self.dtr {
            let _ = w.set_dtr(on);
        }
        if let Some(on) = self.rts {
            let _ = w.set_rts(on);
        }
    }
}

/// 文件传输后要恢复的会话
struct Restore {
    label: String,
    lines: ControlLines,
    /// 仍认准原来的设备；传输成功后允许它换一次身份，见 [`PortMemory::flashed`]
    port: PortMemory,
}

/// 尚未收尾完毕的会话计数。旧会话的设备没放开、积压的数据没处理完之前，
/// 新连接要先等着：否则串口报「被占用」，旧数据还会混进新会话的日志与波形。
#[derive(Default)]
struct Leases {
    count: Mutex<usize>,
    freed: Condvar,
}

/// 会话的各线程与 [`Active`] 各持一份，最后一份销毁即收尾完毕（线程 panic 也算）
struct Lease(Arc<Leases>);

impl Leases {
    fn take(self: &Arc<Self>) -> Arc<Lease> {
        *self.count.lock().unwrap() += 1;
        Arc::new(Lease(self.clone()))
    }

    /// 等旧会话收尾；`cancel` 置位则提前返回
    fn wait_free(&self, cancel: &AtomicBool) {
        let mut n = self.count.lock().unwrap();
        while *n > 0 && !cancel.load(Ordering::Relaxed) {
            n = self
                .freed
                .wait_timeout(n, Duration::from_millis(50))
                .unwrap()
                .0;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        *self.0.count.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
        self.0.freed.notify_all();
    }
}

/// 读线程的收尾，无论怎样退出都会执行。关闭总线后，日志 / 绘图线程取完积压的数据自行结束。
struct ReaderExit {
    status: Arc<SessionStatus>,
    bus: Arc<Bus>,
}

impl Drop for ReaderExit {
    fn drop(&mut self) {
        self.bus.close();
        self.status.end(|| ());
    }
}

/// 用户断开或重新连接后，处理积压数据的时限：要干脆，不能被刷屏的数据拖住
const DRAIN_LIMIT: Duration = Duration::from_secs(1);

/// 日志 / 绘图线程用：已要求停止且超过 [`DRAIN_LIMIT`]
struct Overdue {
    stop: Arc<AtomicBool>,
    since: Option<std::time::Instant>,
}

impl Overdue {
    fn new(stop: &Arc<AtomicBool>) -> Self {
        Self {
            stop: stop.clone(),
            since: None,
        }
    }

    fn check(&mut self) -> bool {
        self.stop.load(Ordering::Relaxed)
            && self
                .since
                .get_or_insert_with(std::time::Instant::now)
                .elapsed()
                > DRAIN_LIMIT
    }
}

/// 一个会话的线程组
struct Threads {
    stop: Arc<AtomicBool>,
    handles: Vec<std::thread::JoinHandle<()>>,
}

impl Threads {
    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for t in self.handles.drain(..) {
            let _ = t.join();
        }
    }
}

/// 一个活动会话的全部资源
struct Active {
    config: super::transport::ConnConfig,
    threads: Threads,
    /// 共享写句柄：自动重连成功后由读线程换新
    write: SharedWrite,
    stats: Arc<StatsTracker>,
    cmd_tx: Sender<Cmd>,
    label: String,
    /// 实际链路类型（`ConnConfig::kind()`）；`conn_state` 据此回填前端的连接类型下拉
    kind: &'static str,
    lines: Arc<Mutex<ControlLines>>,
    /// 原始流总线：本地回显按 "log" 定向投递（不进绘图订阅者）
    bus: Arc<Bus>,
    /// 运行时状态（连接阶段 / 最近错误），供 conn_state 与读线程共享
    status: Arc<SessionStatus>,
    /// 串口背后是哪个设备：端口名会变，见 [`PortMemory`]
    port: Arc<Mutex<PortMemory>>,
    /// 放在最后：其余资源都销毁了才算收尾完毕
    _lease: Arc<Lease>,
}

/// 会话管理器：同一时刻至多一个活动连接（ADR-0016 单连接，多实例满足多端口）。
pub struct SessionManager {
    active: Mutex<Option<Active>>,
    events: Arc<dyn SessionEvents>,
    plot: Arc<Mutex<PlotBuffer>>,
    /// 掉线自动重连开关
    auto_reconnect: Arc<AtomicBool>,
    /// 显式指定的重连起始间隔（ms），0 表示使用该连接类型的默认值。
    reconnect_delay_ms: AtomicU64,
    /// 二进制接收捕获（Some=捕获中，流式写临时文件）
    capture: Arc<Mutex<Option<CaptureSink>>>,
    capture_dropped: Arc<AtomicU64>,
    /// 日志捕获：与收发区同一批条目，见 [`LogCapture`]
    log_capture: Arc<Mutex<Option<LogCapture>>>,
    /// 持久化配置：连接后重放给新线程引擎（修复冷启动时因未连接被丢弃的规则）
    filters: Mutex<Vec<FilterRule>>,
    colors: Mutex<ColorSettings>,
    log_options: Mutex<LogOptions>,
    leases: Arc<Leases>,
    /// 已回收的会话里可能还在处理积压数据的线程，见 [`Self::reap_dead`]
    lingering: Mutex<Option<Threads>>,
    /// 最近一次失败（连接失败，或会话因错误结束）。此时没有会话对象可查，原因存在这里；
    /// 重新连接、断开、取消时清除
    last_failure: Mutex<Option<ConnState>>,
    /// 文件传输正独占链路
    modem_busy: AtomicBool,
    /// modem 传输取消位（停止按钮、断开、关标签页都会置位；每次传输开始时复位）
    modem_cancel: Arc<AtomicBool>,
    /// 传输期间用户断开了会话：结束后不再恢复。同样在传输开始时复位；
    /// 置位与复位都在 `active` 锁内，不会漏掉恰好同时到来的断开
    modem_no_restore: AtomicBool,
    /// 非阻塞连接尝试（Some = 正在连接）：取消位 + 代次
    connecting: Mutex<Option<ConnAttempt>>,
    /// 连接代次：取消或新尝试 +1，用于作废迟到的 open 结果
    conn_gen: AtomicU64,
    /// 最近 I/O 环形缓冲（跨重连保留；MCP `read_io` / 诊断读取）
    io_ring: Arc<Mutex<IoRing>>,
    /// 终端最近一次上报的尺寸（未连接时也记）：建连与自动重连后重放给对端，
    /// 否则断线期间改过窗口、或由 MCP 发起的连接，远端会一直按旧尺寸排版
    term_size: Arc<Mutex<Option<(u16, u16)>>>,
}

type SharedWrite = Arc<Mutex<Box<dyn super::transport::TransportWrite>>>;

const BUSY: &str = "已有活动连接（单连接设计，先断开再连）";
const NOT_CONNECTED: &str = "未连接";
const RECONNECTING: &str = "未连接（自动重连中）";

/// 传输占用标志；无论怎样退出都会清除
struct ModemBusy<'a>(&'a AtomicBool);

impl<'a> ModemBusy<'a> {
    fn set(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for ModemBusy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// 加锁顺序约定（避免死锁）：`active` → `connecting` → `last_failure` / `SessionStatus::last_error`。
/// 任何路径都不得反向获取。状态事件可能在持锁时发出（保证事件次序与实际一致），
/// 因此 [`SessionEvents`] 的实现不得回调本对象。
impl SessionManager {
    pub fn new(events: Arc<dyn SessionEvents>) -> Self {
        Self {
            active: Mutex::new(None),
            events,
            plot: Arc::new(Mutex::new(PlotBuffer::default())),
            auto_reconnect: Arc::new(AtomicBool::new(true)),
            reconnect_delay_ms: AtomicU64::new(0),
            capture: Arc::new(Mutex::new(None)),
            capture_dropped: Arc::new(AtomicU64::new(0)),
            log_capture: Arc::new(Mutex::new(None)),
            filters: Mutex::new(Vec::new()),
            colors: Mutex::new(ColorSettings {
                master: true,
                ansi_yield: true,
                builtins: true,
                rules: Vec::new(),
            }),
            log_options: Mutex::new(LogOptions::default()),
            leases: Arc::default(),
            lingering: Mutex::new(None),
            last_failure: Mutex::new(None),
            modem_busy: AtomicBool::new(false),
            modem_cancel: Arc::new(AtomicBool::new(false)),
            modem_no_restore: AtomicBool::new(false),
            connecting: Mutex::new(None),
            conn_gen: AtomicU64::new(0),
            io_ring: Arc::new(Mutex::new(IoRing::default())),
            term_size: Arc::new(Mutex::new(None)),
        }
    }

    /// 会话是否仍在运行（读线程未退出）。已终结但未回收的残留会返回 false。
    pub fn is_connected(&self) -> bool {
        let mut guard = self.active.lock().unwrap();
        self.reap_dead(&mut guard);
        guard.as_ref().is_some_and(|a| a.status.is_alive())
    }

    /// 回收已终结的会话（读线程已退出、`active` 尚未清理），并记下它的死因。
    /// 日志 / 绘图线程可能还在处理积压的数据：不等它们；用户再点断开或连接时限时收尾。
    fn reap_dead(&self, guard: &mut Option<Active>) {
        if let Some(a) = guard.take_if(|a| !a.status.is_alive()) {
            if let Some(e) = a.status.error() {
                self.set_failure(Some(ConnState::down(a.label.clone(), Some(e))));
            }
            *self.lingering.lock().unwrap() = Some(a.threads);
        }
    }

    /// 新连接在等上一个会话处理积压的数据（见 [`Leases`]）：从现在起计时，不让用户久等
    fn hurry_leftovers(&self) {
        if let Some(t) = &*self.lingering.lock().unwrap() {
            t.stop.store(true, Ordering::Relaxed);
        }
    }

    fn set_failure(&self, st: Option<ConnState>) {
        *self.last_failure.lock().unwrap() = st;
    }

    /// 查询当前连接状态（主动查询，区别于被动 state 事件）。
    /// 按 [`ConnPhase`] 上报，前端据此渲染按钮/指示灯（连接中可取消、重连中可中止）。
    pub fn conn_state(&self) -> ConnState {
        let mut guard = self.active.lock().unwrap();
        self.reap_dead(&mut guard);
        if let Some(a) = &*guard {
            let st = &a.status;
            if st.link.load(Ordering::Relaxed) {
                return ConnState::up(a.label.clone())
                    .with_kind(a.kind)
                    .with_notice(st.notice.lock().unwrap().clone())
                    .with_tcp_peer(st.tcp_peer.lock().unwrap().as_deref());
            }
            if st.reconnecting.load(Ordering::Relaxed) {
                return ConnState::reconnecting(
                    a.label.clone(),
                    st.error(),
                    st.attempt.load(Ordering::Relaxed),
                )
                .with_kind(a.kind);
            }
            return ConnState::down(a.label.clone(), st.error());
        }
        if self.connecting.lock().unwrap().is_some() {
            return ConnState::connecting();
        }
        let failure = self.last_failure.lock().unwrap().clone();
        failure.unwrap_or_else(|| ConnState::down(String::new(), None))
    }

    pub fn set_auto_reconnect(&self, on: bool) {
        self.auto_reconnect.store(on, Ordering::Relaxed);
    }

    pub fn set_reconnect_delay_ms(&self, ms: u64) {
        self.reconnect_delay_ms.store(ms.max(10), Ordering::Relaxed);
    }

    /// 取写句柄后**立即放开** `active`。
    ///
    /// 写入可能因对端不收而等上几秒；持着 `active` 去等，状态查询与断开会一起卡住，
    /// 用户连「断开」都点不动。
    fn with_active<T>(&self, f: impl FnOnce(&Active) -> T) -> Result<T, String> {
        match &*self.active.lock().unwrap() {
            Some(a) => Ok(f(a)),
            None => Err(NOT_CONNECTED.into()),
        }
    }

    /// DTR/RTS：转发给当前传输；重连成功后自动重放
    pub fn set_dtr(&self, on: bool) -> Result<(), String> {
        let w = self.with_active(|a| {
            a.lines.lock().unwrap().dtr = Some(on);
            a.write.clone()
        })?;
        let res = w.lock().unwrap().set_dtr(on);
        res.map_err(|e| e.to_string())
    }

    pub fn set_rts(&self, on: bool) -> Result<(), String> {
        let w = self.with_active(|a| {
            a.lines.lock().unwrap().rts = Some(on);
            a.write.clone()
        })?;
        let res = w.lock().unwrap().set_rts(on);
        res.map_err(|e| e.to_string())
    }

    /// 开始捕获接收数据为二进制
    pub fn start_capture(&self) -> Result<(), String> {
        let mut g = self.capture.lock().unwrap();
        if g.is_some() {
            return Err("已有捕获尚未保存，请先保存或取消".into());
        }
        *g = Some(CaptureSink::new().map_err(|e| format!("创建捕获临时文件失败: {e}"))?);
        self.capture_dropped.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// 停止捕获并写到目标路径，返回字节数。失败时已捕获的数据仍在，可换个位置重试。
    pub fn save_capture(&self, path: &str) -> Result<u64, String> {
        // 写目标文件可能很慢（网络盘、大文件），不持锁，否则接收会停下来等
        let (tmp, flushed, tail) = {
            let mut g = self.capture.lock().unwrap();
            let sink = g.as_mut().ok_or("未在捕获中")?;
            sink.stopped = true;
            (sink.path.clone(), sink.flushed, sink.buf.clone())
        };
        let write = || -> std::io::Result<()> {
            let mut src = std::fs::File::open(&tmp)?.take(flushed);
            let mut dst = std::fs::File::create(path)?;
            if std::io::copy(&mut src, &mut dst)? != flushed {
                return Err(std::io::Error::other("临时文件不完整"));
            }
            dst.write_all(&tail)?;
            dst.sync_all()
        };
        write().map_err(|e| format!("写入失败: {e}（已捕获的数据仍在，可换个位置再存）"))?;
        // 期间可能已被取消并重新开始
        (self.capture.lock().unwrap()).take_if(|s| s.path == tmp);
        Ok(flushed + tail.len() as u64)
    }

    /// 取消捕获：丢弃临时文件，不保存。
    pub fn cancel_capture(&self) {
        self.capture.lock().unwrap().take();
    }

    /// 捕获状态：(是否捕获中（含已停止但还没保存成功）, 已捕获字节, 因临时文件写入失败而丢失的字节)
    pub fn capture_state(&self) -> (bool, u64, u64) {
        let g = self.capture.lock().unwrap();
        (
            g.is_some(),
            g.as_ref().map(|s| s.total).unwrap_or(0),
            self.capture_dropped.load(Ordering::Relaxed),
        )
    }

    /// 开始捕获日志。`hex` = 记原始字节的十六进制而非文本，与收发区的显示一致
    pub fn start_log_capture(&self, fmt: LogFmt, hex: bool) -> Result<(), String> {
        let mut g = self.log_capture.lock().unwrap();
        if g.is_some() {
            return Err("已有捕获尚未保存，请先保存或放弃".into());
        }
        *g = Some(LogCapture::new(fmt, hex).map_err(|e| format!("创建捕获临时文件失败: {e}"))?);
        Ok(())
    }

    pub fn set_log_capture_hex(&self, hex: bool) {
        if let Some(cap) = self.log_capture.lock().unwrap().as_mut() {
            cap.hex = hex;
        }
    }

    /// 日志写到目标路径并结束捕获，返回字节数。写完之前仍在捕获；失败时捕获照旧进行，可换个位置重试。
    pub fn save_log_capture(&self, path: &str) -> Result<u64, String> {
        let (tmp, copied) = match &*self.log_capture.lock().unwrap() {
            Some(cap) => cap.begin_save(),
            None => return Err("未在捕获中".into()),
        };
        let write = || -> std::io::Result<Option<u64>> {
            let mut dst = std::fs::File::create(path)?;
            copy_range(&tmp, 0, copied, &mut dst)?;
            dst.sync_all()?;
            let mut g = self.log_capture.lock().unwrap();
            // 期间可能已被放弃并重新开始
            let Some(cap) = g.as_ref().filter(|c| c.begin_save().0 == tmp) else {
                return Ok(None);
            };
            cap.finish_save(&mut dst, copied)?;
            dst.sync_all()?;
            *g = None;
            Ok(Some(dst.metadata()?.len()))
        };
        write()
            .map_err(|e| format!("写入失败: {e}（捕获仍在继续，可换个位置再存）"))?
            .ok_or_else(|| "捕获已被放弃".into())
    }

    /// 放弃日志捕获：丢弃临时文件，不保存。
    pub fn cancel_log_capture(&self) {
        self.log_capture.lock().unwrap().take();
    }

    /// 日志捕获状态：(是否捕获中, 已捕获行数, 因临时文件写入失败而丢失的字节)
    pub fn log_capture_state(&self) -> (bool, u64, u64) {
        let g = self.log_capture.lock().unwrap();
        g.as_ref()
            .map_or((false, 0, 0), |c| (true, c.lines, c.lost))
    }

    /// 会话要关了：未保存的捕获连同临时文件一起丢弃
    pub fn discard_captures(&self) {
        self.cancel_capture();
        self.cancel_log_capture();
    }

    /// 设置绘图数据格式。与当前相同时保留波形（重连后前端会重发一遍）。
    pub fn set_plot_format(&self, fmt: maxcom_core::plot::format::DataFormat) {
        self.plot.lock().unwrap().set_format(fmt);
    }

    /// 设置绘图缓冲区容量（每通道样本数），已有数据保留最新部分
    pub fn set_plot_buffer(&self, capacity: usize) {
        self.plot.lock().unwrap().set_capacity(capacity);
    }

    /// 清空波形并重新识别通道
    pub fn plot_clear(&self) {
        self.plot.lock().unwrap().clear();
    }

    /// 无帧头的二进制格式错位时跳过 1 字节重新对齐，其余格式不受影响
    pub fn plot_skip_byte(&self) {
        self.plot.lock().unwrap().skip_one();
    }

    /// 冻结 / 解冻当前波形（后台继续采集）
    pub fn plot_hold(&self, on: bool) {
        self.plot.lock().unwrap().set_hold(on);
    }

    /// 按视口取波形
    pub fn plot_view(&self, q: &PlotViewQuery) -> PlotViewDto {
        self.plot.lock().unwrap().view(q)
    }

    /// 全分辨率导出 CSV，返回写入行数。锁内只取数，写盘在锁外，不耽误接收。
    pub fn plot_export_csv(&self, path: &str, q: &PlotCsvQuery) -> Result<usize, String> {
        let table = self.plot.lock().unwrap().csv(q);
        let write = || -> std::io::Result<()> {
            let mut w = std::io::BufWriter::new(std::fs::File::create(path)?);
            table.write(&mut w)?;
            std::io::Write::flush(&mut w)
        };
        write().map_err(|e| e.to_string())?;
        Ok(table.rows())
    }

    /// 全缓冲快照（统计页 / MCP）：整段抽稀到最多 `max_points` 点
    pub fn plot_snapshot(&self, max_points: usize) -> PlotSnapshotDto {
        let v = self.plot_view(&PlotViewQuery {
            last: Some(0),
            max_points,
            ..Default::default()
        });
        let names = v
            .channels
            .iter()
            .map(|c| c.name.clone())
            .collect::<Vec<_>>();
        PlotSnapshotDto {
            channel_count: v.channels.len(),
            total_points: (v.head - v.first) as usize,
            // 全都没名字时给空表，前端据此回退 CHn
            channel_names: if names.iter().all(String::is_empty) {
                Vec::new()
            } else {
                names
            },
            channel_units: v.channels.iter().map(|c| c.unit.clone()).collect(),
            first_index: v.x0,
            index_step: v.dx,
            series: v.series,
            metrics: v.metrics,
        }
    }

    pub fn stats(&self) -> StatsSnapshot {
        match &*self.active.lock().unwrap() {
            Some(a) => a.stats.snapshot(),
            None => StatsSnapshot::default(),
        }
    }

    /// 读取最近 I/O：返回 `seq > after_seq` 的块（累计不超过 `max_bytes`），
    /// 以及 `(当前最大 seq, 环内最旧 seq)`。
    ///
    /// 用法（MCP `read_io`）：首次调用传 `after_seq = 0` 取全量近况，
    /// 之后用上次返回的最大 seq 续读；若 `最旧 seq > after_seq + 1` 说明中间数据
    /// 已被环形缓冲覆盖（客户端应知道自己漏了一截）。
    pub fn io_since(&self, after_seq: u64, max_bytes: usize) -> (Vec<IoChunk>, u64, u64) {
        let ring = self.io_ring.lock().unwrap();
        (
            ring.since(after_seq, max_bytes),
            ring.max_seq(),
            ring.oldest_seq(),
        )
    }

    /// 清空最近 I/O 环形缓冲（MCP `clear_log` 用：与前端显示区的清空各管各的，
    /// 因此不与 `Cmd::ClearLog` 合并 —— 前端清屏不应抹掉 AI 正在读的历史）。
    pub fn clear_io(&self) {
        self.io_ring.lock().unwrap().clear();
    }

    /// 打开连接并启动引擎线程组（**阻塞**：串口 open / SSH 握手会在本线程内完成）。
    ///
    /// 仅供测试与引擎内部（modem 传输后恢复连接）使用；UI 入口必须走
    /// [`SessionManager::begin_connect`]——它会阻塞当前线程（最坏 20s），
    /// 而 Tauri 同步命令跑在主线程上，会直接卡死整个界面。
    pub fn connect(&self, config: super::transport::ConnConfig) -> Result<(), String> {
        config.validate()?;
        self.refuse_during_modem()?;
        if self.is_connected() {
            return Err(BUSY.into());
        }
        self.adopt_term_size(&config);
        self.hurry_leftovers();
        self.leases.wait_free(&AtomicBool::new(false));
        // 建连期间不持 `active`：否则状态查询会陪着等到握手结束
        let pair =
            super::transport::open(&config, &AtomicBool::new(false)).map_err(|e| e.to_string())?;
        let mut guard = self.active.lock().unwrap();
        self.reap_dead(&mut guard);
        if guard.is_some() {
            return Err(BUSY.into());
        }
        self.install(
            &mut guard,
            config,
            pair,
            ControlLines::default(),
            true,
            None,
        )
    }

    /// 传输期间再开一条连接，会和协议抢同一个设备
    fn refuse_during_modem(&self) -> Result<(), String> {
        match self.is_transferring() {
            true => Err("正在传输文件，请先停止传输".into()),
            false => Ok(()),
        }
    }

    pub fn is_transferring(&self) -> bool {
        self.modem_busy.load(Ordering::SeqCst)
    }

    /// 开始一次**非阻塞**连接：立即返回（仅参数错误同步返回），过程与结果通过
    /// state 事件广播 `connecting → connected | failed`。
    ///
    /// 前端点「连接」后可立刻把按钮切成「取消 + 转圈」；点取消调
    /// [`SessionManager::cancel_connect`]，本次尝试的结果（含迟到成功）一律丢弃。
    pub fn begin_connect(
        self: &Arc<Self>,
        config: super::transport::ConnConfig,
    ) -> Result<(), String> {
        self.refuse_during_modem()?;
        self.start_attempt(config, None)
    }

    /// `restore`：文件传输后恢复原会话，失败时按掉线处理（自动重连），而不是到此为止
    fn start_attempt(
        self: &Arc<Self>,
        config: super::transport::ConnConfig,
        restore: Option<Restore>,
    ) -> Result<(), String> {
        config.validate()?;
        self.adopt_term_size(&config);
        let cancel = Arc::new(AtomicBool::new(false));
        let gen = {
            let mut guard = self.active.lock().unwrap();
            self.reap_dead(&mut guard);
            if guard.is_some() {
                return Err(BUSY.into());
            }
            if restore.is_some() && self.modem_no_restore.load(Ordering::SeqCst) {
                return Err("会话已断开，不再恢复".into());
            }
            let gen = self.conn_gen.fetch_add(1, Ordering::Relaxed) + 1;
            let mut cg = self.connecting.lock().unwrap();
            if let Some(old) = cg.replace(ConnAttempt {
                gen,
                cancel: cancel.clone(),
            }) {
                old.cancel.store(true, Ordering::Relaxed); // 旧尝试作废（迟到的结果被丢弃）
            }
            self.set_failure(None);
            self.hurry_leftovers();
            // 在锁内广播：旧会话的「已断开」此后不会再发出来（见 `teardown`）
            self.events.state(&ConnState::connecting());
            gen
        };
        let me = Arc::clone(self);
        let cfg = config.clone();
        std::thread::Builder::new()
            .name("connect".into())
            .spawn(move || {
                me.leases.wait_free(&cancel);
                let (mut cfg, mut restore) = (cfg, restore);
                let at = restore.as_mut().map(|r| r.port.relocate(&cfg));
                let res = at.transpose().and_then(|at| {
                    cfg = at.unwrap_or(cfg.clone());
                    super::transport::open(&cfg, &cancel)
                });
                me.finish_connect(gen, cfg, res.map_err(|e| e.to_string()), restore);
            })
            .map_err(|e| {
                // 线程创建失败：清掉尝试登记，否则前端会永远停在「连接中」
                self.clear_attempt(gen);
                self.events
                    .state(&ConnState::down(String::new(), Some(e.to_string())));
                e.to_string()
            })?;
        Ok(())
    }

    /// 取消进行中的连接尝试（前端「取消」按钮）。返回是否确有尝试被取消。
    ///
    /// 立即返回：底层 open 收到取消标志后尽快收尾，其结果一律丢弃（句柄随之 Drop 释放）。
    pub fn cancel_connect(&self) -> bool {
        let mut cg = self.connecting.lock().unwrap();
        self.set_failure(None);
        match cg.take() {
            Some(c) => {
                c.cancel.store(true, Ordering::Relaxed);
                self.conn_gen.fetch_add(1, Ordering::Relaxed); // 作废该代次
                self.events.state(&ConnState::cancelled());
                true
            }
            None => false,
        }
    }

    /// 以配置里的终端尺寸为起点；此后（含握手期间）`resize_pty` 报来的都比它新
    fn adopt_term_size(&self, config: &super::transport::ConnConfig) {
        if let Some(size) = config.term_size() {
            *self.term_size.lock().unwrap() = Some(size);
        }
    }

    /// 清理指定代次的连接尝试登记（不影响已被取代的新尝试）
    fn clear_attempt(&self, gen: u64) {
        let mut cg = self.connecting.lock().unwrap();
        if cg.as_ref().is_some_and(|c| c.gen == gen) {
            *cg = None;
        }
    }

    /// 连接线程回调：安装会话或广播失败。
    /// 取消 / 已被新尝试取代 → 只释放句柄，不改任何状态（前端已按取消处理）。
    fn finish_connect(
        &self,
        gen: u64,
        cfg: super::transport::ConnConfig,
        res: Result<super::transport::ConnPair, String>,
        restore: Option<Restore>,
    ) {
        let mut guard = self.active.lock().unwrap();
        // 在 `active` 锁内认领本次尝试：此后的取消不再作用于它，断开则会等到安装完成
        let mut cg = self.connecting.lock().unwrap();
        if cg.as_ref().is_none_or(|c| c.gen != gen) {
            drop((cg, guard)); // 释放句柄可能较慢，不要占着锁
            return;
        }
        *cg = None;
        drop(cg);
        self.reap_dead(&mut guard);
        let lines = restore.as_ref().map(|r| r.lines).unwrap_or_default();
        let done = match (res, restore) {
            (Ok(_), _) if guard.is_some() => Err(BUSY.into()), // 兜底，防双开设备
            (Ok(pair), r) => self.install(&mut guard, cfg, pair, lines, true, r.map(|r| r.port)),
            // 烧录后设备重启、端口暂时消失是常态：装成一个「已掉线」的会话，交给自动重连
            (Err(e), Some(r)) if guard.is_none() && self.auto_reconnect.load(Ordering::Relaxed) => {
                let pair = super::transport::ConnPair {
                    read: Box::new(super::transport::DeadRead(e)),
                    write: Box::new(super::transport::DeadWrite(RECONNECTING)),
                    label: r.label,
                };
                self.install(&mut guard, cfg, pair, lines, false, Some(r.port))
            }
            (Err(e), _) => Err(e),
        };
        if let Err(e) = done {
            let st = ConnState::down(String::new(), Some(e));
            self.set_failure(Some(st.clone()));
            self.events.state(&st);
        }
    }

    /// 把已打开的连接装成活动会话（建线程组 + 置 active + 广播 connected）。
    /// `guard` 由调用方持有（单连接互斥），本函数不改其外部锁顺序。
    /// `up` 为假 = 链路此刻不可用，读线程一启动就进入自动重连。
    /// `port` 有值 = 恢复原会话，沿用它认得的设备。
    fn install(
        &self,
        guard: &mut Option<Active>,
        config: super::transport::ConnConfig,
        pair: super::transport::ConnPair,
        lines: ControlLines,
        up: bool,
        port: Option<PortMemory>,
    ) -> Result<(), String> {
        let label = pair.label.clone();
        let kind = config.kind();

        let stop = Arc::new(AtomicBool::new(false));
        let bus = Arc::new(Bus::new(config.has_flow_control()));
        let stats = Arc::new(StatsTracker::new());
        let (cmd_tx, cmd_rx) = bounded::<Cmd>(64);
        let mut write_half = pair.write;
        // 建连已带上配置里的尺寸；握手期间窗口又变过、或配置没给时补发
        match *self.term_size.lock().unwrap() {
            Some((c, r)) if config.term_size() != Some((c, r)) => {
                let _ = write_half.resize_pty(c, r);
            }
            _ => {}
        }
        lines.apply(&mut *write_half);
        let write: SharedWrite = Arc::new(Mutex::new(write_half));
        let lines = Arc::new(Mutex::new(lines));
        let status = SessionStatus::new();
        status.link.store(up, Ordering::Relaxed);
        status.reconnecting.store(!up, Ordering::Relaxed);
        let mut port = port.unwrap_or_else(PortMemory::nothing);
        if up {
            port.opened(&config);
        }
        let port = Arc::new(Mutex::new(port));
        let mut threads = Vec::new();
        let lease = self.leases.take();

        // ── 读线程（含自动重连） ──
        let mut read_half = pair.read;
        let ev = self.events.clone();
        let stop_r = stop.clone();
        let bus_r = bus.clone();
        let stats_r = stats.clone();
        let write_r = write.clone();
        let lines_r = lines.clone();
        let auto_r = self.auto_reconnect.clone();
        let delay_ms = reconnect_base_ms(&config, self.reconnect_delay_ms.load(Ordering::Relaxed));
        let capture_r = self.capture.clone();
        let dropped_r = self.capture_dropped.clone();
        let log_capture_r = self.log_capture.clone();
        let io_r = self.io_ring.clone();
        let label_r = label.clone();
        let cfg_r = config.clone();
        let status_r = status.clone();
        let plot_r = self.plot.clone();
        let term_size_r = self.term_size.clone();
        let port_r = port.clone();
        let lease_r = lease.clone();
        // 读线程等本函数收尾后才开始读：
        // - 日志/绘图线程此刻还没订阅总线，抢先读到的欢迎语会从收发区丢掉；
        // - 对端一连上就关（单客户端设备很常见）时，「掉线」会抢在「已连接」前广播，
        //   界面最后停在已连接。中途返回错误则 go_tx 随之销毁，读线程直接退出。
        let (go_tx, go_rx) = bounded::<()>(1);
        threads.push(
            std::thread::Builder::new()
                .name("reader".into())
                .spawn(move || {
                    let _lease = lease_r;
                    let _exit = ReaderExit {
                        status: status_r.clone(),
                        bus: bus_r.clone(),
                    };
                    if go_rx.recv().is_err() {
                        return;
                    }
                    let mut buf = [0u8; 4096];
                    let mut free_at = 0; // 最近一次被日志、绘图按住到何时
                    let mut moved: Option<String> = None; // 重连后端口换了名字
                    let mut notice: Option<String> = None;
                    let mut peer = None;
                    'session: loop {
                        let up_since = std::time::Instant::now();
                        // ── 读循环 ──
                        loop {
                            if stop_r.load(Ordering::Relaxed) {
                                break 'session;
                            }
                            let got = read_half.read(&mut buf);
                            let current = read_half.tcp_peer();
                            if current != peer {
                                if stop_r.load(Ordering::Relaxed) {
                                    break 'session;
                                }
                                peer = current;
                                // 与发送串行切换。读端已先释放旧客户端，旧写阻塞也能取消。
                                {
                                    let _write = write_r.lock().unwrap();
                                    *status_r.tcp_peer.lock().unwrap() = peer.map(Arc::new);
                                    if peer.is_none() {
                                        bus_r.stream_boundary(now_mono_ms());
                                    }
                                }
                                if got.is_ok() {
                                    ev.state(
                                        &ConnState::up(label_r.clone())
                                            .with_kind(kind)
                                            .with_tcp_peer(peer.as_ref()),
                                    );
                                }
                            }
                            if read_half.take_restarted() {
                                plot_r.lock().unwrap().on_link_up(false);
                            }
                            let now = read_half.notice().or(moved.as_deref());
                            if got.is_ok() && now != notice.as_deref() {
                                notice = now.map(Into::into);
                                *status_r.notice.lock().unwrap() = notice.clone();
                                ev.state(
                                    &ConnState::up(label_r.clone())
                                        .with_kind(cfg_r.kind())
                                        .with_notice(notice.clone()),
                                );
                            }
                            match got {
                                Ok(0) => continue, // 超时节拍
                                Ok(n) => {
                                    // 到达的时刻在此定下，之后谁晚了都不影响时间戳与分包
                                    let at = now_mono_ms();
                                    bus_r.publish(&buf[..n], at, at - free_at);
                                    stats_r.record_rx(n);
                                    // 最近 I/O 快照（MCP read_io）：与 raw 回调同点记录，
                                    // 保证 AI 看到的就是链路实际收到的字节序
                                    let wall = shown_wall_ms(at);
                                    io_r.lock().unwrap().push(IoDir::Rx, &buf[..n], wall);
                                    if let Some(sink) = capture_r.lock().unwrap().as_mut() {
                                        let lost = sink.record(&buf[..n]);
                                        dropped_r.fetch_add(lost, Ordering::Relaxed);
                                    }
                                    ev.raw(&buf[..n]);
                                    // 日志、绘图落后太多时等它们，放在最后：不耽误捕获与终端
                                    if bus_r.throttle() {
                                        free_at = now_mono_ms();
                                    }
                                }
                                Err(e) => {
                                    // 掉线：记下原因，状态在下面改
                                    status_r.set_error(e.to_string());
                                    break;
                                }
                            }
                        }
                        port_r.lock().unwrap().dropped(up_since.elapsed());
                        // ── 掉线：自动重连循环 ──
                        // 先释放旧连接句柄：RttState/串口句柄等被读/写两侧共享持有，
                        // 不 drop 会让重连的 open() 因「设备被占用」一直失败
                        // （RTT 场景：拔 SWD 线后调试器 USB 仍在，旧 probe-rs Session
                        // 仍独占探针 USB 句柄 → 插回 SWD 也重连不上；手点连接成功是因为
                        // disconnect() 已 join 线程、句柄全部 drop）。
                        // 不自动重连时同样要立刻放开：等到有人查询状态才放，USB 串口重新插上会换名字，
                        // 别的程序也打不开它。先放读端：被堵住的写入占着写锁，读端没了它才会放弃。
                        let mut held = Some(read_half);
                        let mut release = |why| {
                            if let Some(read_half) = held.take() {
                                drop(read_half);
                                *write_r.lock().unwrap() =
                                    Box::new(super::transport::DeadWrite(why));
                            }
                        };
                        loop {
                            if stop_r.load(Ordering::Relaxed) {
                                // 外部（disconnect/关标签）终止：状态事件由调用方广播
                                break 'session;
                            }
                            if !auto_r.load(Ordering::Relaxed) {
                                // 掉线且关闭自动重连：结束整个会话（日志/绘图线程处理完积压后退出）。
                                // 会话终结后 active 由 reap_dead() 回收；用户重新插回设备
                                // 需要手动点「连接」（不再有后台残留连接与误报）。
                                // 先放开设备再改状态：反过来的话，查询说未连接，再连却是「已有活动连接」。
                                release(NOT_CONNECTED);
                                status_r.end(|| {
                                    ev.state(&ConnState::down(label_r.clone(), status_r.error()))
                                });
                                break 'session;
                            }
                            // 第 n 次尝试：先广播状态（前端据此显示「自动重连中（第 n 次）」+ 可取消），
                            // 再按退避等待——退避上限 15s，避免设备缺失时高频重试。
                            let attempt = status_r.attempt.fetch_add(1, Ordering::Relaxed) + 1;
                            status_r.reconnecting.store(true, Ordering::Relaxed);
                            status_r.link.store(false, Ordering::Relaxed);
                            ev.state(
                                &ConnState::reconnecting(
                                    label_r.clone(),
                                    status_r.error(),
                                    attempt,
                                )
                                .with_kind(cfg_r.kind()),
                            );
                            // 广播之后才放：探针固件卡死时，光放开就要二十秒，界面不能一直显示已连接
                            release(RECONNECTING);
                            // 分片睡眠，保证 stop / 关闭自动重连都能及时生效
                            let step = 100u64;
                            let wait = reconnect_backoff_ms(delay_ms, attempt);
                            let mut waited = 0u64;
                            while waited < wait {
                                if stop_r.load(Ordering::Relaxed) {
                                    break 'session;
                                }
                                if !auto_r.load(Ordering::Relaxed) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(step.min(wait - waited)));
                                waited += step;
                            }
                            if stop_r.load(Ordering::Relaxed) {
                                break 'session;
                            }
                            if !auto_r.load(Ordering::Relaxed) {
                                continue; // 回到循环顶部 → 走「关闭重连 → 结束会话」
                            }
                            // 传 stop：断开 / 关标签时进行中的建连立即放弃，不拖住 join
                            let at = port_r.lock().unwrap().relocate(&cfg_r);
                            let opened = at.and_then(|c| {
                                super::transport::open(&c, &stop_r).map(|pair| (pair, c))
                            });
                            match opened {
                                Ok((pair, at)) => {
                                    port_r.lock().unwrap().opened(&at);
                                    moved = port_ident::moved(&cfg_r, &at);
                                    notice = None;
                                    *status_r.notice.lock().unwrap() = None;
                                    // 重放 DTR/RTS 与终端尺寸
                                    {
                                        let mut w = write_r.lock().unwrap();
                                        *w = pair.write;
                                        lines_r.lock().unwrap().apply(&mut **w);
                                        if let Some((c, r)) = *term_size_r.lock().unwrap() {
                                            let _ = w.resize_pty(c, r);
                                        }
                                    }
                                    read_half = pair.read;
                                    // 掉线前的半行/半帧作废，波形与通道接续
                                    plot_r.lock().unwrap().on_link_up(cfg_r.joins_midstream());
                                    status_r.attempt.store(0, Ordering::Relaxed);
                                    status_r.reconnecting.store(false, Ordering::Relaxed);
                                    status_r.link.store(true, Ordering::Relaxed);
                                    status_r.clear_error();
                                    end_captured_line(&log_capture_r);
                                    ev.state(
                                        &ConnState::up(label_r.clone()).with_kind(cfg_r.kind()),
                                    );
                                    continue 'session;
                                }
                                Err(e) => {
                                    // 失败原因留到下轮广播（attempt 递增）
                                    status_r.link.store(false, Ordering::Relaxed);
                                    status_r.set_error(e.to_string());
                                }
                            }
                        }
                    }
                })
                .map_err(|e| e.to_string())?,
        );

        // ── 日志线程 ──
        let log_q = bus.subscribe("log");
        let ev = self.events.clone();
        let log_capture = self.log_capture.clone();
        let deliver = move |batch: &mut Vec<LogEntryDto>| {
            if let Some(cap) = log_capture.lock().unwrap().as_mut() {
                cap.feed(batch, wall_anchor_ms());
            }
            ev.entries(batch);
            batch.clear();
        };
        let mut overdue = Overdue::new(&stop);
        let lease_l = lease.clone();
        // 冷启动配置：连接前 set_filters/set_color_rules/set_log_options 可能已被调用，
        // 此处同步播种到日志线程，避免异步 cmd 与数据竞速导致前几行漏过滤
        let mut pipe = LogPipe::new(self.log_options.lock().unwrap().clone());
        for r in self.filters.lock().unwrap().iter() {
            pipe.filter.add_rule(r);
        }
        let colors = self.colors.lock().unwrap().clone();
        set_color_rules(&mut pipe.colorize, colors);
        let run = move || {
            let _lease = lease_l;
            let mut cmd_rx = cmd_rx;
            let mut ended = false; // 读线程已结束，且数据全部取完
            let heartbeat = tick(Duration::from_millis(HEARTBEAT_MS));
            let mut last_flush = std::time::Instant::now();
            loop {
                select! {
                    recv(cmd_rx) -> msg => match msg {
                        Ok(Cmd::SetLogOptions(o)) => pipe.set_options(o),
                        Ok(Cmd::SetFilters(rules)) => {
                            pipe.filter.reset();
                            rules.iter().for_each(|r| pipe.filter.add_rule(r));
                        }
                        Ok(Cmd::SetColorRules(colors)) => {
                            set_color_rules(&mut pipe.colorize, colors);
                        }
                        Ok(Cmd::ClearLog) => pipe.clear(),
                        // 会话对象已回收，但积压的数据还要处理完
                        Err(_) => cmd_rx = crossbeam_channel::never(),
                    },
                    recv(log_q.ready()) -> _ => match log_q.try_recv() {
                        Ok(chunk) => pipe.feed(chunk),
                        Err(TryRecvError::Empty) => {}
                        Err(TryRecvError::Disconnected) => ended = true,
                    },
                    recv(heartbeat) -> _ => {
                        // 还有积压就不算空闲：是本线程落后了，不是设备停了。先取时刻再看队列，
                        // 反过来的话，两步之间到的数据会被当成没有
                        let now = now_mono_ms();
                        if log_q.is_empty() {
                            pipe.idle(now);
                        }
                        if !pipe.batch.is_empty() && last_flush.elapsed() >= Duration::from_millis(30) {
                            deliver(&mut pipe.batch);
                            last_flush = std::time::Instant::now();
                        }
                    }
                }
                if ended || overdue.check() {
                    // 超时放弃的部分同样要注明，不能让日志看上去是完整的
                    match log_q.abandon() {
                        Some(gap) => pipe.feed(gap),
                        None => pipe.finish(),
                    }
                    if !pipe.batch.is_empty() {
                        deliver(&mut pipe.batch);
                    }
                    break;
                }
            }
        };
        let logview = std::thread::Builder::new().name("logview".into());
        threads.push(logview.spawn(run).map_err(|e| e.to_string())?);

        // ── 绘图线程 ──
        let plot_q = bus.subscribe("plot");
        let mut overdue = Overdue::new(&stop);
        let plot = self.plot.clone();
        let lease_p = lease.clone();
        plot.lock().unwrap().on_link_up(config.joins_midstream());
        threads.push(
            std::thread::Builder::new()
                .name("plot".into())
                .spawn(move || {
                    let _lease = lease_p;
                    // 读线程结束后总线关闭，取完积压的数据 recv 才报错
                    while let Ok(chunk) = plot_q.recv() {
                        if chunk.is_boundary() {
                            plot.lock().unwrap().on_link_up(false);
                        } else if chunk.skipped > 0 {
                            plot.lock().unwrap().skip_gap(chunk.skipped);
                        }
                        // 绘图只消费真实接收的字节。本地回显走 publish_to 本来就到不了这里，
                        // 但仍显式挡一道：曲线被自己发出去的内容污染过，就不该再依赖"投递路径"
                        // 这一个隐式前提。
                        if chunk.dir == IoDir::Rx && !chunk.bytes.is_empty() {
                            plot.lock().unwrap().feed(&chunk.bytes);
                        }
                        if overdue.check() {
                            break;
                        }
                    }
                    if let Some(gap) = plot_q.abandon() {
                        plot.lock().unwrap().skip_gap(gap.skipped);
                    }
                })
                .map_err(|e| e.to_string())?,
        );

        self.set_failure(None);
        *guard = Some(Active {
            config,
            threads: Threads {
                stop,
                handles: threads,
            },
            write,
            stats,
            cmd_tx,
            label: label.clone(),
            kind,
            lines,
            bus,
            status,
            port,
            _lease: lease,
        });
        if up {
            end_captured_line(&self.log_capture);
            self.events.state(&ConnState::up(label).with_kind(kind));
        }
        let _ = go_tx.send(());
        Ok(())
    }

    /// 断开当前会话（含中止进行中的连接尝试、自动重连循环与文件传输）。
    /// 返回时设备已释放。加锁顺序：先 `active` 再 `connecting`（与 `begin_connect` 一致）。
    pub fn disconnect(&self) {
        let taken = {
            let mut guard = self.active.lock().unwrap();
            // 不再恢复会话；传输没在进行时这两个标志无人理会
            self.modem_no_restore.store(true, Ordering::SeqCst);
            self.modem_cancel.store(true, Ordering::SeqCst);
            // 进行中的连接尝试一并作废：用户点「取消」时不需等 open 返回
            self.cancel_connect();
            guard.take()
        };
        self.teardown(taken);
        let lingering = self.lingering.lock().unwrap().take();
        if let Some(mut threads) = lingering {
            threads.stop_and_join();
        }
        // 传输线程会很快退出并放开设备；设上限以防驱动卡住时把界面一起拖住
        let start = std::time::Instant::now();
        while self.is_transferring() && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 停掉一个已从 `active` 取下的会话并广播「已断开」
    fn teardown(&self, taken: Option<Active>) {
        let Some(mut a) = taken else { return };
        a.threads.stop_and_join();
        // 读端已随线程销毁，正在等待的写入会很快放弃。等它交还写锁再换掉句柄，
        // 设备才算真正释放 —— 否则刚报「已断开」，重连同一个串口却是「被占用」。
        // 必须在 join 之后：读端还在时写入不会放弃，这里就成了死等。
        *a.write.lock().unwrap_or_else(|e| e.into_inner()) =
            Box::new(super::transport::DeadWrite(NOT_CONNECTED));
        // 这期间用户可能已经又点了连接：旧会话的「已断开」晚到，会盖掉新会话的状态
        let guard = self.active.lock().unwrap();
        if guard.is_none() && self.connecting.lock().unwrap().is_none() {
            self.events.state(&ConnState::down(a.label, None));
        }
    }

    /// 发送数据（文本/hex + 可选换行）。TX 计入统计。
    pub fn send(&self, payload: &SendPayload) -> Result<usize, String> {
        // 编码大块数据前先固定接收方，避免编码或排队期间换了客户端。
        let (write, stats, bus, linked, client) = self.with_active(|a| {
            let linked = a.status.link.load(Ordering::Relaxed);
            let client = (a.kind == "tcp_server")
                .then(|| (a.status.clone(), a.status.tcp_peer.lock().unwrap().clone()));
            (
                a.write.clone(),
                a.stats.clone(),
                a.bus.clone(),
                linked,
                client,
            )
        })?;
        let bytes = payload.encode()?;
        let n = bytes.len();
        // 写锁本身保证多个调用方的数据不会互相穿插
        let mut w = write.lock().unwrap();
        if let Some((status, expected)) = client {
            let peer = expected.ok_or(crate::transport::tcp::WAITING)?;
            if !status.link.load(Ordering::Relaxed)
                || !status
                    .tcp_peer
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &peer))
            {
                return Err("TCP 客户端已切换，发送已取消".into());
            }
        }
        // 先记录、后发送：等写完再记，设备边收边答时，回答会排到命令前面。
        // 链路已断时必然失败，就不记了
        let sent = linked.then(|| {
            // MCP read_io 需要能回看自己发了什么
            let at = now_mono_ms();
            let seqs = (self.io_ring.lock().unwrap()).push(IoDir::Tx, &bytes, shown_wall_ms(at));
            // 本地回显：设备不回显时也能在收发区看到自己发了什么。
            // 只投给 "log"，避免发送内容被绘图线程当成接收帧解析。
            // 方向必须标 Tx：这条字节与真实接收同在一条日志管线上，不标就分不出是自己发的。
            if payload.echo {
                bus.publish_to("log", &bytes, IoDir::Tx, at);
            }
            seqs
        });
        if let Err(e) = w.write_all(&bytes) {
            if let Some(seqs) = sent {
                self.io_ring.lock().unwrap().retract(seqs);
                if payload.echo {
                    // 纯 ASCII：日志可能正按 GBK 等编码解读
                    bus.publish_to("log", b" [TX FAILED]\n", IoDir::Tx, now_mono_ms());
                }
            }
            return Err(e.to_string());
        }
        stats.record_tx(n);
        Ok(n)
    }

    /// 端口映射只改动当前连接，调用失败时原映射保持不变。
    pub fn set_ssh_forwards(
        &self,
        forwards: Vec<super::transport::ssh::SshForward>,
    ) -> Result<(), String> {
        let write = self.with_active(|a| a.write.clone())?;
        let result = write.lock().unwrap().set_ssh_forwards(forwards);
        result.map_err(|e| e.to_string())
    }

    /// 调整终端/PTY 窗口尺寸（SSH WindowChange / Telnet NAWS）。
    /// 未连接时只记下，供下一次建连使用。
    pub fn resize_pty(&self, cols: u16, rows: u16) -> Result<(), String> {
        *self.term_size.lock().unwrap() = Some((cols, rows));
        match self.with_active(|a| a.write.clone()) {
            Ok(w) => {
                let res = w.lock().unwrap().resize_pty(cols, rows);
                res.map_err(|e| e.to_string())
            }
            Err(_) => Ok(()),
        }
    }

    /// 在**当前会话连接**上做 X/Y/ZMODEM 文件传输（烧录页 BL 交互）。
    ///
    /// 传输期间链路被协议独占：先断开会话（释放底层串口/连接句柄），再用同一配置
    /// 重新打开一条全双工连接专供 modem 协议使用，结束后（无论成败、是否取消）恢复原会话；
    /// 设备因烧录而重启、一时连不上的，按掉线自动重连。用户中途断开会话则停止传输、不再恢复。
    /// 对任意传输模式（串口/TCP/Telnet/SSH/UDP）通用。
    pub fn modem_transfer(
        self: &Arc<Self>,
        protocol: super::transport::ModemProtocol,
        path: String,
        on_progress: impl Fn(&super::transport::ModemProgress),
    ) -> Result<(), String> {
        self.refuse_during_modem()?;
        const NEEDS_LINK: &str = "未连接，无法执行 modem 传输";
        const NO_SERVER: &str = "TCP 服务端不支持 MODEM 传输";
        if self
            .with_active(|a| a.kind == "tcp_server")
            .map_err(|_| NEEDS_LINK)?
        {
            return Err(NO_SERVER.into());
        }
        // 整个读进内存：传输要好几分钟，其间重新编译会改写这个文件。
        // 也借此先确认文件可读 —— 路径有误时不该白白断开现有连接
        let data = std::fs::read(&path).map_err(|e| format!("打开文件失败: {e}"))?;

        let (session, _busy) = {
            let mut guard = self.active.lock().unwrap();
            if guard.as_ref().is_some_and(|a| a.kind == "tcp_server") {
                return Err(NO_SERVER.into());
            }
            let a = guard.take().ok_or(NEEDS_LINK)?;
            self.modem_cancel.store(false, Ordering::SeqCst);
            self.modem_no_restore.store(false, Ordering::SeqCst);
            (a, ModemBusy::set(&self.modem_busy))
        };
        // 会话期间端口可能换过名字，用它现在的
        let mut port = std::mem::replace(&mut *session.port.lock().unwrap(), PortMemory::nothing());
        let (mut config, gone) = match port.locate(&session.config) {
            Ok(at) => (at, None),
            Err(e) => (session.config.clone(), Some(e.to_string())),
        };
        // 窗口可能在连接之后变过；临时链路与恢复的会话都用现在的尺寸
        if let Some(size) = *self.term_size.lock().unwrap() {
            config.set_term_size(size);
        }
        let mut restore = Restore {
            label: session.label.clone(),
            lines: *session.lines.lock().unwrap(),
            port,
        };
        // 释放底层句柄（串口不能双开；网络重开无害）
        self.teardown(Some(session));

        let transfer = || {
            // 端口名现在属于别的设备：固件绝不能发给它
            gone.map_or(Ok(()), Err)?;
            let mut pair =
                super::transport::open(&config, &self.modem_cancel).map_err(|e| e.to_string())?;
            // 有的 USB 串口 bootloader 要 DTR 有效才发数据，而 Windows 打开端口时会拉低它
            restore.lines.apply(&mut *pair.write);
            // 临时连接随 link 销毁而关闭
            let mut link = super::transport::modem::ModemLink::new(
                pair,
                config.baud(),
                self.modem_cancel.clone(),
            )
            .map_err(|e| e.to_string())?;
            super::transport::modem::run(&mut link, protocol, &path, &data, &on_progress)
        };
        let mut res = transfer();
        if res.is_err() && self.modem_cancel.load(Ordering::SeqCst) {
            res = Err("cancelled".into()); // 建连途中取消也用同一个标记，前端据此显示「已取消」
        }
        if res.is_ok() {
            restore.port.flashed();
        }
        self.restore_after_modem(config, restore);
        res
    }

    /// 重新连回原会话。对端可达时返回前就已连上（调用方可以接着收发）；
    /// 不可达时不陪着等到超时 —— 之后就是普通的重连，界面上看得到、也能取消。
    fn restore_after_modem(
        self: &Arc<Self>,
        config: super::transport::ConnConfig,
        restore: Restore,
    ) {
        const PATIENCE: Duration = Duration::from_secs(2);
        // 失败只有一种可能：用户已经断开（或已另行连接），听他的
        if self.start_attempt(config, Some(restore)).is_err() {
            return;
        }
        let start = std::time::Instant::now();
        while self.connecting.lock().unwrap().is_some() && start.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 强制停止当前 modem 传输（置位取消位；协议层在下一次轮询/读取时退出）。
    /// 无传输进行时调用无害（下次传输开始会复位）。
    pub fn cancel_modem_transfer(&self) {
        self.modem_cancel.store(true, Ordering::SeqCst);
    }

    pub fn set_log_options(&self, o: LogOptions) {
        *self.log_options.lock().unwrap() = o.clone();
        if let Some(a) = &*self.active.lock().unwrap() {
            let _ = a.cmd_tx.send(Cmd::SetLogOptions(o));
        }
    }

    /// 把当前选项告诉界面。由 MCP 在改动之后调用；界面自己改的不必 ——
    /// 晚到的回声会盖掉用户正在输入的内容。
    pub fn announce_options(&self) {
        self.events.options(&SessionOptions {
            auto_reconnect: self.auto_reconnect.load(Ordering::Relaxed),
            capturing: self.capture_state().0,
            log: self.log_options(),
        });
    }

    /// 当前生效的日志解码/分包选项（`set_log_options` 的当前值；连接前设置的也在）。
    ///
    /// 用途：调用方想**只改其中一项**时必须先拿到现状再合并 —— 否则拿字段缺省值整体覆盖，
    /// 会把别人（界面或 MCP）调好的编码/时间戳模式一起冲掉。
    pub fn log_options(&self) -> LogOptions {
        self.log_options.lock().unwrap().clone()
    }

    pub fn set_filters(&self, rules: Vec<FilterRule>) {
        *self.filters.lock().unwrap() = rules.clone();
        if let Some(a) = &*self.active.lock().unwrap() {
            let _ = a.cmd_tx.send(Cmd::SetFilters(rules));
        }
    }

    pub fn set_color_rules(&self, master: bool, ansi_yield: bool, rules: Vec<ColorRule>) {
        self.set_color_rules_with_builtins(master, ansi_yield, rules, true);
    }

    /// 仅控制系统规则是否装入。用户规则与设备 ANSI 仍按原有优先级生效。
    pub fn set_color_rules_with_builtins(
        &self,
        master: bool,
        ansi_yield: bool,
        rules: Vec<ColorRule>,
        builtins: bool,
    ) {
        let colors = ColorSettings {
            master,
            ansi_yield,
            builtins,
            rules,
        };
        *self.colors.lock().unwrap() = colors.clone();
        if let Some(a) = &*self.active.lock().unwrap() {
            let _ = a.cmd_tx.send(Cmd::SetColorRules(colors));
        }
    }

    pub fn clear_log(&self) {
        if let Some(a) = &*self.active.lock().unwrap() {
            let _ = a.cmd_tx.send(Cmd::ClearLog);
        }
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        self.discard_captures();
        self.disconnect();
    }
}

impl SendPayload {
    fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        if let Some(text) = &self.text {
            out.extend_from_slice(text.as_bytes());
        }
        if let Some(hex) = &self.hex {
            let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
            let bytes = decode_hex(&clean)?;
            out.extend_from_slice(&bytes);
        }
        match self.newline.as_str() {
            "\n" => out.push(b'\n'),
            "\r" => out.push(b'\r'),
            "\r\n" => out.extend_from_slice(b"\r\n"),
            _ => {}
        }
        Ok(out)
    }
}

/// 上一条链路没写完的半行就此结束，不与新链路的第一行粘在一起
fn end_captured_line(capture: &Mutex<Option<LogCapture>>) {
    if let Some(cap) = capture.lock().unwrap().as_mut() {
        cap.close_open_line();
    }
}

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("hex 长度必须为偶数".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| format!("非法 hex: {e}")))
        .collect()
}

/// 换上用户规则（内置规则保留）。界面上的规则没有优先级一栏，这里让它们排在内置规则之前：
/// 否则 `[ERR] motor fail` 会先被等级规则整行染红，用户给 `motor` 配的颜色永远不生效。
fn set_color_rules(engine: &mut ColorizeEngine, colors: ColorSettings) {
    *engine = ColorizeEngine::new(colors.builtins);
    engine.master_enabled = colors.master;
    engine.ansi_yield = colors.ansi_yield;
    for mut r in colors.rules {
        r.priority.get_or_insert(0.0);
        engine.register(r);
    }
}

/// "48 65 6C"
pub(crate) fn hex_of(bytes: &[u8]) -> String {
    let digit = |n: u8| b"0123456789ABCDEF"[usize::from(n & 15)];
    let mut out = Vec::with_capacity(bytes.len() * 3);
    for b in bytes {
        out.extend_from_slice(&[digit(b >> 4), digit(*b), b' ']);
    }
    out.pop();
    String::from_utf8(out).unwrap_or_default()
}

/// 本机设备拔插后尽快跟上。远端登录、探针初始化等开销较大的连接维持原有退避。
fn reconnect_base_ms(config: &super::transport::ConnConfig, configured: u64) -> u64 {
    use super::transport::ConnConfig;
    if configured != 0 {
        return configured;
    }
    match config {
        ConnConfig::Serial { .. } | ConnConfig::Winusb { .. } | ConnConfig::Hid { .. } => 250,
        ConnConfig::TcpClient { .. }
        | ConnConfig::UdpClient { .. }
        | ConnConfig::TcpServer { .. } => 500,
        ConnConfig::Ssh { .. } | ConnConfig::Telnet { .. } | ConnConfig::Rtt { .. } => 2_000,
    }
}

/// 自动重连退避：第 n 次尝试前等待的毫秒数。
/// base、2×、4×、8×…… 上限 15s —— 设备缺失/网络不可达时不要高频重试打日志。
fn reconnect_backoff_ms(base: u64, attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(3);
    base.saturating_mul(1u64 << shift).min(15_000)
}

/// 进程内单调钟基准（`now_mono_ms` 的 0 点）。
/// **必须与 `mono_epoch_wall_ms` 复用同一静态**：两者的相对差就是"墙钟-单调钟"换算，
/// 若各自 `OnceLock` 在不同的首次调用时刻初始化，换算基准就错了。
fn mono_epoch() -> std::time::Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    *START.get_or_init(std::time::Instant::now)
}

fn now_mono_ms() -> u64 {
    // 微秒取整再除 1000：直接用 `as_millis()` 会把单调钟截断到毫秒，
    // 与 `unix_ms()`（同样是毫秒截断）相减时两个截断误差相互抵消，
    // 使 "墙钟−单调钟" 的差出现 ±1ms 的非单调抖动（实测 50ms 采样得 0ms 差）。
    (mono_epoch().elapsed().as_micros() / 1000) as u64
}

pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 单调钟 0 点对应的墙钟（Unix 毫秒）。
///
/// 为什么必须**每次实时重算**而不是启动时取一次：
/// - `ts_ms` 走 `Instant`（`now_mono_ms`），它在**系统休眠/挂起期间不前进**，
///   而墙钟照常前进。软件长时间不关、中间跨过一次系统睡眠后，`Instant` 累计值
///   会比真实经过时间**少**掉睡眠时长。
/// - 若"墙钟−单调钟"的差在启动时取一次就缓存，则 `anchor + ts_ms` 会**偏慢**
///   （睡眠多久就慢多久，几十秒到几分钟量级），且重开软件就恢复正常——
///   正是"软件时间比系统时间慢几十秒、重启后好了"的现象。
/// - 每次实时重算后，`ts_ms` 只承担"批次内相对间隔"的作用（毫秒级精度、不受对时跳变影响），
///   而其**绝对基准每批都与当前墙钟对齐**，因此不会累积漂移。
fn mono_epoch_wall_ms() -> i64 {
    unix_ms() as i64 - now_mono_ms() as i64
}

/// 把一条 monotonic 时间戳（`ts_ms`，以 `mono_epoch()` 为 0 点）换算成当前墙钟 Unix 毫秒。
pub fn wall_from_mono_ms(ts_ms: u64) -> i64 {
    mono_epoch_wall_ms() + ts_ms as i64
}

/// 当前墙钟基准（Unix 毫秒），供事件层作为 `epoch_anchor_ms` 下发。
/// 语义：`显示墙钟 = epoch_anchor_ms + ts_ms`；与 `wall_from_mono_ms(0)` 等价。
///
/// 两个时钟分别取整，差值会来回跳 1 ms；小于 5 ms 的变化不理会，同一行在界面与捕获文件里才是同一时刻。
pub fn wall_anchor_ms() -> i64 {
    static LAST: AtomicI64 = AtomicI64::new(i64::MIN);
    let now = mono_epoch_wall_ms();
    let last = LAST.load(Ordering::Relaxed);
    if now.abs_diff(last) < 5 {
        return last;
    }
    LAST.store(now, Ordering::Relaxed);
    now
}

/// `ts_ms` 在界面与捕获文件里显示成的时刻；MCP 的收发记录用同一个，两边对得上
fn shown_wall_ms(ts_ms: u64) -> u64 {
    (wall_anchor_ms() + ts_ms as i64).max(0) as u64
}

#[cfg(test)]
mod io_ring_tests {
    use super::*;

    fn bytes(n: usize) -> Vec<u8> {
        vec![0xAB; n]
    }

    #[test]
    fn since_returns_chunks_after_given_seq_in_order() {
        let mut ring = IoRing::default();
        ring.push(IoDir::Rx, b"hello", 1_000);
        ring.push(IoDir::Tx, b"world", 1_001);

        let all = ring.since(0, usize::MAX);
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].seq, all[0].dir, all[0].ts_ms),
            (1, IoDir::Rx, 1_000)
        );
        assert_eq!(all[0].data, b"hello");
        assert_eq!((all[1].seq, all[1].dir), (2, IoDir::Tx));
        assert_eq!(all[1].data, b"world");
        assert_eq!(ring.max_seq(), 2);

        // 续读语义：用上次返回的最大 seq 再读，不重不漏
        assert!(ring.since(2, usize::MAX).is_empty());
        let tail = ring.since(1, usize::MAX);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].seq, 2);
    }

    #[test]
    fn oversized_write_is_split_into_bounded_chunks() {
        let mut ring = IoRing::default();
        let big = bytes(IO_CHUNK_MAX * 2 + 7);
        ring.push(IoDir::Rx, &big, 42);
        let chunks = ring.since(0, usize::MAX);
        // 2 个满块 + 1 个残块
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|c| c.data.len() <= IO_CHUNK_MAX));
        assert_eq!(
            chunks.iter().map(|c| c.data.len()).sum::<usize>(),
            big.len(),
            "切分不得丢字节"
        );
        assert_eq!(
            chunks.iter().map(|c| c.seq).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn ring_drops_oldest_and_never_exceeds_capacity() {
        let mut ring = IoRing::default();
        let step = 64 * 1024;
        for _ in 0..16 {
            ring.push(IoDir::Rx, &bytes(step), 7);
        }
        // 16 × 64 KiB = 1 MiB 写入，环只能装 512 KiB
        assert_eq!(ring.bytes, IO_RING_CAP, "环占用应被钳到容量上限");
        assert_eq!(ring.max_seq(), (16 * step).div_ceil(IO_CHUNK_MAX) as u64);
        assert!(ring.oldest_seq() > 1, "最旧块应已被丢弃");

        let kept = ring.since(0, usize::MAX);
        let total: usize = kept.iter().map(|c| c.data.len()).sum();
        assert!(total <= IO_RING_CAP);
        assert_eq!(kept.first().unwrap().seq, ring.oldest_seq());
        assert_eq!(kept.last().unwrap().seq, ring.max_seq());
    }

    #[test]
    fn since_caps_returned_bytes_but_always_returns_first_chunk() {
        let mut ring = IoRing::default();
        for i in 0..4 {
            ring.push(IoDir::Rx, &bytes(100), i);
        }
        // 限额 250：前两块 200 ≤ 250，第三块会越界 → 只回两块
        assert_eq!(ring.since(0, 250).len(), 2);
        // 限额小于单块：仍要回首块，否则客户端永远推不动
        let got = ring.since(0, 10);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].data.len(), 100);
    }

    #[test]
    fn clear_empties_ring_but_keeps_sequence_monotonic() {
        let mut ring = IoRing::default();
        ring.push(IoDir::Rx, b"abc", 1);
        ring.clear();
        assert!(ring.since(0, usize::MAX).is_empty());
        assert_eq!(ring.oldest_seq(), ring.max_seq());

        // 序号不回退：清空后新块仍大于旧序号，客户端按旧 seq 续读不会错位
        ring.push(IoDir::Tx, b"d", 2);
        assert_eq!(ring.max_seq(), 2);
        assert_eq!(ring.since(1, usize::MAX).len(), 1);
    }
}

#[cfg(test)]
mod capture_sink_tests {
    use super::*;

    #[test]
    fn sink_flushes_on_chunk_boundary_and_removes_its_file() {
        let mut sink = CaptureSink::new().unwrap();
        let path = sink.path.clone();
        // 小块累计在内存，未达 CHUNK 不落盘
        assert_eq!(sink.record(&[1u8; 10]), 0);
        assert_eq!((sink.total, sink.flushed), (10, 0));
        assert_eq!(sink.record(&[2u8; CAP_CHUNK]), 0);
        let all = 10 + CAP_CHUNK as u64;
        assert_eq!((sink.total, sink.flushed), (all, all));
        let got = std::fs::read(&path).unwrap();
        assert!(got[..10].iter().all(|&b| b == 1));
        assert!(got[10..].iter().all(|&b| b == 2));
        drop(sink);
        assert!(!path.exists(), "临时文件应随之删除");
    }

    #[test]
    fn only_abandoned_capture_files_are_removed() {
        let mut live = CaptureSink::new().unwrap();
        live.record(&[7u8; CAP_CHUNK]);
        let at = |name: &str| std::env::temp_dir().join(name);
        let pid = std::process::id();
        // 进程号仍在用也照删：它早已不属于当初那个进程
        let stale = at(&format!("{CAP_PREFIX}{pid}-1-0.bin"));
        let foreign = [
            at(&format!("{CAP_PREFIX}{pid}-notes.bin")),
            at(&format!("{CAP_PREFIX}{pid}-1-0.bin.bak")),
        ];
        for f in foreign.iter().chain([&stale]) {
            std::fs::write(f, "x").unwrap();
        }
        remove_stale_captures();
        assert!(!stale.exists());
        assert_eq!(std::fs::read(&live.path).unwrap().len(), CAP_CHUNK);
        for f in foreign {
            std::fs::remove_file(f).expect("别人的文件不该动");
        }
    }

    /// 临时文件写不进去（磁盘满）：已捕获的保住，之后的如实计为丢失
    #[test]
    fn a_full_temp_disk_keeps_what_was_captured() {
        let mut sink = CaptureSink::new().unwrap();
        assert_eq!(sink.record(&[1u8; CAP_CHUNK]), 0);
        // 只读句柄：写入必然失败
        sink.file = Some(std::fs::File::open(&sink.path).unwrap());
        assert_eq!(sink.record(&[2u8; CAP_CHUNK]), 0, "这一块还在内存里");
        assert_eq!(sink.record(&[3u8; 7]), 7);
        assert_eq!(sink.flushed, CAP_CHUNK as u64);
        assert_eq!(sink.buf, [2u8; CAP_CHUNK]);
        assert_eq!(sink.total, 2 * CAP_CHUNK as u64);
    }
}

#[cfg(test)]
mod wall_clock_tests {
    use super::*;

    /// `wall_from_mono_ms(now_mono_ms())` 必须 ≈ 当前真实墙钟。
    ///
    /// 这是用户可见语义的正确性锚点：前端按 `显示墙钟 = epoch_anchor_ms + ts_ms` 渲染，
    /// `ts_ms` 来自单调钟。若换算基准偏离当前墙钟，日志时间就会整体偏快/偏慢。
    /// 容差 1s：覆盖毫秒截断、采样间隔与调度抖动。
    #[test]
    fn wall_conversion_tracks_current_wall_clock() {
        let before = unix_ms() as i64;
        let wall = wall_from_mono_ms(now_mono_ms());
        let after = unix_ms() as i64;
        assert!(
            wall >= before - 1000 && wall <= after + 1000,
            "换算墙钟 {wall} 偏离真实区间 [{before}, {after}]"
        );
    }

    /// `anchor` 是"单调钟 0 点对应的墙钟"，两个钟同步流逝 → 该差在两次采样间应近乎不变。
    /// 这条断言锁住"实时重算"的语义：无论缓存与否，只要换算基准正确，差值就该稳定在 0 附近。
    /// （真正的漂移场景——系统休眠使单调钟滞后于墙钟——无法在单测里伪造，
    ///  只能在实现层通过 `mono_epoch_wall_ms` 每批实时重算来规避，见其文档注释。）
    #[test]
    fn wall_anchor_is_stable_across_samples() {
        let a1 = wall_anchor_ms();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let a2 = wall_anchor_ms();
        let delta = (a2 - a1).abs();
        // 两个钟都走 50ms，差值应≈0；给 5ms 余量吸收截断与调度抖动。
        // 若某天有人把 anchor 改成"固定墙钟常量"（不含单调钟修正），这里会立刻爆掉。
        assert!(delta <= 5, "anchor 两次采样差 {delta}ms，换算基准不稳定");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::TransportWrite;
    use std::io;

    #[test]
    fn reconnect_delays_are_bounded_and_respect_overrides() {
        let schedule = |value, configured| {
            let config = serde_json::from_value(value).unwrap();
            let base = reconnect_base_ms(&config, configured);
            [1, 2, 3, 4, 100].map(|n| reconnect_backoff_ms(base, n))
        };
        let serial = serde_json::json!({"type": "serial", "port": "COM3"});
        assert_eq!(schedule(serial.clone(), 0), [250, 500, 1000, 2000, 2000]);
        assert_eq!(schedule(serial, 100), [100, 200, 400, 800, 800]);
        let tcp = serde_json::json!({"type": "tcp_client", "host": "localhost", "port": 9900});
        assert_eq!(schedule(tcp, 0), [500, 1000, 2000, 4000, 4000]);
        let ssh =
            serde_json::json!({"type": "ssh", "host": "localhost", "port": 22, "username": "demo"});
        assert_eq!(schedule(ssh, 0), [2000, 4000, 8000, 15000, 15000]);
    }

    #[derive(Default)]
    struct Pins(Vec<(&'static str, bool)>);

    impl TransportWrite for Pins {
        fn write_all(&mut self, _: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn set_dtr(&mut self, on: bool) -> io::Result<()> {
            self.0.push(("dtr", on));
            Ok(())
        }
        fn set_rts(&mut self, on: bool) -> io::Result<()> {
            self.0.push(("rts", on));
            Ok(())
        }
    }

    /// 只重放用户设过的：没碰过的线保持系统打开端口时的电平，乱动可能让板子复位
    #[test]
    fn only_lines_the_user_set_are_replayed() {
        let mut pins = Pins::default();
        ControlLines::default().apply(&mut pins);
        assert!(pins.0.is_empty());
        ControlLines {
            dtr: Some(true),
            rts: None,
        }
        .apply(&mut pins);
        assert_eq!(pins.0, [("dtr", true)]);
    }

    /// 放开设备很慢的链路（探针固件卡死时就是这样）：立即掉线，`Drop` 要等放行
    struct SlowRelease(crossbeam_channel::Receiver<()>);
    impl crate::transport::TransportRead for SlowRelease {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::ErrorKind::BrokenPipe.into())
        }
    }
    impl Drop for SlowRelease {
        fn drop(&mut self) {
            let _ = self.0.recv_timeout(Duration::from_secs(10));
        }
    }

    /// 设备还没放开时的状态：自动重连的要马上显示出来；不重连的要等放开，那时才能再连
    #[test]
    fn a_lost_link_is_shown_before_a_slow_release_only_when_reconnecting() {
        for auto in [true, false] {
            let mgr = SessionManager::new(Arc::new(Quiet));
            mgr.set_auto_reconnect(auto);
            let v = serde_json::json!({ "type": "tcp_client", "host": "127.0.0.1", "port": 9 });
            let (go, wait) = bounded(1);
            let pair = crate::transport::ConnPair {
                read: Box::new(SlowRelease(wait)),
                write: Box::new(Pins::default()),
                label: "slow".into(),
            };
            let mut active = mgr.active.lock().unwrap();
            let cfg = serde_json::from_value(v).unwrap();
            mgr.install(&mut active, cfg, pair, ControlLines::default(), true, None)
                .unwrap();
            let status = active.as_ref().unwrap().status.clone();
            drop(active);
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(status.reconnecting.load(Ordering::Relaxed), auto);
            assert_eq!(status.link.load(Ordering::Relaxed), !auto);
            assert!(status.is_alive());
            go.send(()).unwrap();
            mgr.disconnect();
        }
    }

    struct Quiet;
    impl SessionEvents for Quiet {
        fn raw(&self, _: &[u8]) {}
        fn entries(&self, _: &[LogEntryDto]) {}
        fn state(&self, _: &ConnState) {}
    }

    /// 会话认得的 USB 设备已不在这个端口名上（拔掉了，或名字给了别的板子）：
    /// 固件一个字节也不能发出去，会话也不能改连过去
    #[cfg(all(unix, feature = "serial"))]
    #[test]
    fn files_never_go_to_another_device_on_the_same_port_name() {
        use crate::transport::port_ident::tests::plug;
        use serialport::SerialPort;
        use std::io::Read;

        let (mut dev, slave) = serialport::TTYPort::pair().unwrap();
        let name = slave.name().unwrap();
        let v = serde_json::json!({ "type": "serial", "port": name, "baud": 115200 });
        plug(&name, Some((0x5740, "SN-1")));
        let mgr = Arc::new(SessionManager::new(Arc::new(Quiet)));
        mgr.connect(serde_json::from_value(v).unwrap()).unwrap();
        std::thread::sleep(Duration::from_millis(300)); // 认设备在后台进行
        plug(&name, Some((0x5740, "SN-2")));

        let file = std::env::temp_dir().join(format!("maxcom-other-{}", std::process::id()));
        std::fs::write(&file, b"firmware").unwrap();
        let proto = crate::transport::ModemProtocol::Zmodem; // 由发送方先开口
        let e = mgr
            .modem_transfer(proto, file.to_string_lossy().into(), |_| {})
            .unwrap_err();
        let _ = std::fs::remove_file(file);
        plug(&name, None);
        assert!(e.contains("SN-1"), "要说清在等哪个设备: {e}");
        assert!(!mgr.conn_state().connected, "不得改连占用该名字的设备");
        dev.set_timeout(Duration::from_millis(100)).unwrap();
        assert_eq!(dev.read(&mut [0; 64]).unwrap_or(0), 0, "不得发出任何数据");
        mgr.disconnect();
    }

    /// 名字固定的 USB 串口板：bootloader 与应用是同一个名字、不同的 PID
    #[cfg(all(unix, feature = "serial"))]
    struct Board {
        port: std::path::PathBuf,
        sn: String,
        /// 设备端与系统端。后者要一直有人开着，前者才读得到东西
        link: Option<(serialport::TTYPort, serialport::TTYPort)>,
    }

    #[cfg(all(unix, feature = "serial"))]
    impl Board {
        const BOOT: u16 = 0xB007;
        const APP: u16 = 0x5740;

        fn new(tag: &str) -> Self {
            let port = format!("maxcom-board-{tag}-{}", std::process::id());
            let mut me = Self {
                port: std::env::temp_dir().join(port),
                sn: format!("SN-{tag}"),
                link: None,
            };
            me.start(Self::BOOT);
            me
        }

        fn name(&self) -> &str {
            self.port.to_str().unwrap()
        }

        fn start(&mut self, pid: u16) {
            use serialport::SerialPort;
            let (mut dev, slave) = serialport::TTYPort::pair().unwrap();
            dev.set_timeout(Duration::from_millis(20)).unwrap();
            std::os::unix::fs::symlink(slave.name().unwrap(), &self.port).unwrap();
            crate::transport::port_ident::tests::plug(self.name(), Some((pid, &self.sn)));
            self.link = Some((dev, slave));
        }

        fn stop(&mut self) {
            crate::transport::port_ident::tests::plug(self.name(), None);
            let _ = std::fs::remove_file(&self.port);
            self.link = None;
        }

        /// XMODEM 收一个文件
        fn receive(&mut self) {
            use std::io::{Read, Write};
            let dev = &mut self.link.as_mut().unwrap().0;
            let mut body = 0;
            loop {
                let mut b = [0];
                match dev.read(&mut b) {
                    Ok(1) if body > 0 => body -= 1,
                    Ok(1) if b[0] == 1 => body = 132,
                    Ok(1) if b[0] == 4 => return dev.write_all(&[6]).unwrap(),
                    Ok(_) => continue,
                    Err(_) => {
                        let _ = dev.write_all(b"C");
                        continue;
                    }
                }
                if body == 0 {
                    dev.write_all(&[6]).unwrap();
                }
            }
        }
    }

    #[cfg(all(unix, feature = "serial"))]
    impl Drop for Board {
        fn drop(&mut self) {
            self.stop();
        }
    }

    /// 传完固件后，会话要一直跟到应用里去：不论设备等多久才复位（会话可能已经连回 bootloader 上），
    /// 也不论 bootloader 先重新出现过几次
    #[cfg(all(unix, feature = "serial"))]
    #[test]
    fn a_session_follows_the_board_from_bootloader_to_application() {
        // 收完多久复位；其间 bootloader 又出现几次；掉电多久
        let cases = [
            (20, 0, 300),
            (100, 0, 300),
            (800, 0, 300),
            (100, 2, 300),
            (20, 1, 2500), // 恢复时设备不在：会话从「已掉线」开始
        ];
        std::thread::scope(|s| {
            for (i, case) in cases.into_iter().enumerate() {
                s.spawn(move || follow(i, case));
            }
        });

        fn follow(i: usize, (reset, again, off): (u64, u32, u64)) {
            let ms = Duration::from_millis;
            let mut board = Board::new(&format!("follow{i}"));
            let v = serde_json::json!({ "type": "serial", "port": board.name(), "baud": 115200 });
            let mgr = Arc::new(SessionManager::new(Arc::new(Quiet)));
            mgr.reconnect_delay_ms.store(100, Ordering::Relaxed);
            mgr.connect(serde_json::from_value(v).unwrap()).unwrap();
            std::thread::sleep(ms(300));
            let file = std::env::temp_dir().join(format!("maxcom-fw{i}-{}", std::process::id()));
            std::fs::write(&file, vec![7u8; 1000]).unwrap();
            let dev = std::thread::spawn(move || {
                board.receive();
                std::thread::sleep(ms(reset));
                for _ in 0..again {
                    board.stop();
                    std::thread::sleep(ms(off));
                    board.start(Board::BOOT);
                    std::thread::sleep(ms(1500));
                }
                board.stop();
                std::thread::sleep(ms(off));
                board.start(Board::APP);
                board
            });
            let proto = crate::transport::ModemProtocol::Xmodem;
            let path = file.to_string_lossy().into_owned();
            assert_eq!(mgr.modem_transfer(proto, path.clone(), |_| {}), Ok(()));
            let mut board = dev.join().unwrap();
            let t0 = std::time::Instant::now();
            while !mgr.conn_state().connected {
                let st = mgr.conn_state();
                assert!(
                    t0.elapsed() < ms(10_000),
                    "复位 {reset} 出现 {again}: {st:?}"
                );
                std::thread::sleep(ms(50));
            }
            // 从此认的是应用：换成别的设备就不再跟，固件也不发给它
            std::thread::sleep(ms(700));
            board.stop();
            board.sn = "SN-other".into();
            board.start(Board::APP);
            std::thread::sleep(ms(1500));
            assert!(!mgr.conn_state().connected, "复位 {reset} 出现 {again}");
            assert!(mgr.modem_transfer(proto, path, |_| {}).is_err());
            let _ = std::fs::remove_file(file);
            mgr.disconnect();
        }
    }
}
