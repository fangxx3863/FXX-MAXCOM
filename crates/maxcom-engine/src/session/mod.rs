//! 会话编排：连接生命周期（含自动重连）+ 引擎线程组 + 对上层的批量回调。
//!
//! 线程模型（ADR-0015 各引擎独立解析）：
//! - 读线程：阻塞读传输 → 发布 raw 事件 + Bus 扇出；**掉线时按退避重连**（可关）
//! - 日志线程：Bus 消费 → 分行 → 解码 → 染色 → 过滤 → 批量 entry 回调（~30ms 合批）
//! - 绘图线程：Bus 消费 → 帧解析 → ChannelStore（前端轮询快照，零事件风暴）
//!
//! 上层通过 [`SessionEvents`] trait 接收回调；测试用内存记录器验证。

mod capture;
mod clock;
mod io;
mod modem;
mod pipeline;
mod reconnect;
#[cfg(test)]
mod tests;
mod types;

pub use capture::remove_stale_captures;
pub(crate) use capture::CaptureSink;
pub use clock::{unix_ms, wall_anchor_ms, wall_from_mono_ms};
pub(crate) use io::hex_of;
pub use io::{IoChunk, IoDir, SendPayload};
pub use types::{
    ConnPhase, ConnState, LogEntryDto, LogOptions, PlotSnapshotDto, SessionEvents, SessionOptions,
};

use crate::logcapture::LogCapture;
use crate::transport::port_ident::PortMemory;
use crossbeam_channel::Sender;
use io::IoRing;
use maxcom_core::bus::Bus;
use maxcom_core::colorize::ColorRule;
use maxcom_core::filter::FilterRule;
use maxcom_core::plot::buffer::PlotBuffer;
use maxcom_core::stats::StatsTracker;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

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
    /// 同一个 Active 在自动重连或 TCP 服务端换客户端后仍会复用，写端代次随实际接收方变化。
    writer_epoch: AtomicU64,
}

/// 自动化运行期间绑定首次确认的写端。手动重连会换掉 status，自动重连会换代。
pub(crate) struct LinkIdentity {
    status: Arc<SessionStatus>,
    writer_epoch: u64,
}

impl LinkIdentity {
    fn matches(&self, status: &Arc<SessionStatus>) -> bool {
        Arc::ptr_eq(&self.status, status)
            && status.link.load(Ordering::Acquire)
            && self.writer_epoch == status.writer_epoch.load(Ordering::Acquire)
    }

    pub(crate) fn current(&self, mgr: &SessionManager) -> bool {
        mgr.with_active(|a| self.matches(&a.status))
            .unwrap_or(false)
    }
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
    fn apply(self, w: &mut dyn crate::transport::TransportWrite) {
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

enum Source {
    Live(Box<crate::transport::ConnConfig>),
    Replay(crate::replay::Replay),
}

impl Source {
    fn config(&self) -> Option<&crate::transport::ConnConfig> {
        match self {
            Self::Live(config) => Some(config),
            Self::Replay(_) => None,
        }
    }
}

/// 一个活动会话的全部资源
struct Active {
    source: Source,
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
    lease: Arc<Lease>,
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

type SharedWrite = Arc<Mutex<Box<dyn crate::transport::TransportWrite>>>;

const BUSY: &str = "已有活动连接（单连接设计，先断开再连）";
const NOT_CONNECTED: &str = "未连接";
const RECONNECTING: &str = "未连接（自动重连中）";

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

    /// 取写句柄后**立即放开** `active`。
    ///
    /// 写入可能因对端不收而等上几秒；持着 `active` 去等，状态查询与断开会一起卡住，
    /// 用户连「断开」都点不动。
    fn with_active<T>(&self, f: impl FnOnce(&Active) -> T) -> Result<T, String> {
        match &*self.active.lock().unwrap() {
            // 写路径在选中会话时拒绝回放：不能先记入 I/O、投递本地回显，再让 DeadWrite 报错。
            Some(a) if matches!(a.source, Source::Replay(_)) => Err("离线回放只读".into()),
            Some(a) => Ok(f(a)),
            None => Err(NOT_CONNECTED.into()),
        }
    }

    pub(crate) fn bind_link(&self) -> Result<LinkIdentity, String> {
        self.with_active(|a| LinkIdentity {
            status: a.status.clone(),
            writer_epoch: a.status.writer_epoch.load(Ordering::Acquire),
        })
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

    /// 打开连接并启动引擎线程组（**阻塞**：串口 open / SSH 握手会在本线程内完成）。
    ///
    /// 仅供测试与引擎内部（modem 传输后恢复连接）使用；UI 入口必须走
    /// [`SessionManager::begin_connect`]——它会阻塞当前线程（最坏 20s），
    /// 而 Tauri 同步命令跑在主线程上，会直接卡死整个界面。
    pub fn connect(&self, config: crate::transport::ConnConfig) -> Result<(), String> {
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
            crate::transport::open(&config, &AtomicBool::new(false)).map_err(|e| e.to_string())?;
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

    /// 开始一次**非阻塞**连接：立即返回（仅参数错误同步返回），过程与结果通过
    /// state 事件广播 `connecting → connected | failed`。
    ///
    /// 前端点「连接」后可立刻把按钮切成「取消 + 转圈」；点取消调
    /// [`SessionManager::cancel_connect`]，本次尝试的结果（含迟到成功）一律丢弃。
    pub fn begin_connect(
        self: &Arc<Self>,
        config: crate::transport::ConnConfig,
    ) -> Result<(), String> {
        self.refuse_during_modem()?;
        self.start_attempt(config, None)
    }

    /// `restore`：文件传输后恢复原会话，失败时按掉线处理（自动重连），而不是到此为止
    fn start_attempt(
        self: &Arc<Self>,
        config: crate::transport::ConnConfig,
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
                    crate::transport::open(&cfg, &cancel)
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
    fn adopt_term_size(&self, config: &crate::transport::ConnConfig) {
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
        cfg: crate::transport::ConnConfig,
        res: Result<crate::transport::ConnPair, String>,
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
                let pair = crate::transport::ConnPair {
                    read: Box::new(crate::transport::DeadRead(e)),
                    write: Box::new(crate::transport::DeadWrite(RECONNECTING)),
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
            Box::new(crate::transport::DeadWrite(NOT_CONNECTED));
        // 这期间用户可能已经又点了连接：旧会话的「已断开」晚到，会盖掉新会话的状态
        let guard = self.active.lock().unwrap();
        if guard.is_none() && self.connecting.lock().unwrap().is_none() {
            self.events.state(&ConnState::down(a.label, None));
        }
    }

    /// 端口映射只改动当前连接，调用失败时原映射保持不变。
    pub fn set_ssh_forwards(
        &self,
        forwards: Vec<crate::transport::ssh::SshForward>,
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
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        self.discard_captures();
        self.disconnect();
    }
}
