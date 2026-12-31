//! 单一原始流：读线程同步分发，日志与绘图各自订阅总线。
use super::capture::end_captured_line;
use super::clock::{now_mono_ms, shown_wall_ms};
use super::Source;
use super::{
    wall_anchor_ms, Active, CaptureSink, Cmd, ColorSettings, ConnState, ControlLines, IoDir,
    IoRing, LogEntryDto, LogOptions, PlotSnapshotDto, SessionEvents, SessionManager,
    SessionOptions, SessionStatus, SharedWrite, Threads,
};
use crate::logpipe::{LogPipe, HEARTBEAT_MS};
use crate::replay::{Action, Capture, Progress, Replay};
use crate::transport::port_ident::PortMemory;
use crossbeam_channel::{bounded, select, tick, Receiver, TryRecvError};
use maxcom_core::bus::Bus;
use maxcom_core::colorize::{ColorRule, ColorizeEngine};
use maxcom_core::filter::FilterRule;
use maxcom_core::plot::analysis;
use maxcom_core::plot::buffer::{PlotCsvQuery, PlotViewDto, PlotViewQuery};
use maxcom_core::stats::{StatsSnapshot, StatsTracker};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 只克隆读线程需要的资源，避免持有 SessionManager 而阻止最后一个会话引用析构。
pub(super) struct RxPipeline {
    stats: Arc<StatsTracker>,
    io_ring: Arc<Mutex<IoRing>>,
    capture: Arc<Mutex<Option<CaptureSink>>>,
    capture_dropped: Arc<AtomicU64>,
    free_at: u64, // 最近一次被日志、绘图按住到何时
}

impl RxPipeline {
    pub(super) fn new(manager: &SessionManager, active: &Active) -> Self {
        Self {
            stats: active.stats.clone(),
            io_ring: manager.io_ring.clone(),
            capture: manager.capture.clone(),
            capture_dropped: manager.capture_dropped.clone(),
            free_at: 0,
        }
    }

    pub(super) fn publish(&mut self, data: &[u8], bus: &Bus, events: &dyn SessionEvents) {
        // 到达的时刻在此定下，之后谁晚了都不影响时间戳与分包
        let at = now_mono_ms();
        bus.publish(data, at, at - self.free_at);
        self.stats.record_rx(data.len());
        // 最近 I/O 快照（MCP read_io）：与 raw 回调同点记录，
        // 保证 AI 看到的就是链路实际收到的字节序
        let wall = shown_wall_ms(at);
        self.io_ring.lock().unwrap().push(IoDir::Rx, data, wall);
        if let Some(sink) = self.capture.lock().unwrap().as_mut() {
            let lost = sink.record(data);
            self.capture_dropped.fetch_add(lost, Ordering::Relaxed);
        }
        events.raw(data);
        // 日志、绘图落后太多时等它们，放在最后：不耽误捕获与终端
        if bus.throttle() {
            self.free_at = now_mono_ms();
        }
    }
}

/// 提前分批：日志行和原始字节都设上限，防止密集短行或无换行二进制撑大单批。
const LOG_BATCH_ROWS: usize = 4096;
const LOG_BATCH_BYTES: usize = 256 * 1024;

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

impl SessionManager {
    /// 把已打开的连接装成活动会话（建线程组 + 置 active + 广播 connected）。
    /// `guard` 由调用方持有（单连接互斥），本函数不改其外部锁顺序。
    /// `up` 为假 = 链路此刻不可用，读线程一启动就进入自动重连。
    /// `port` 有值 = 恢复原会话，沿用它认得的设备。
    pub(super) fn install(
        &self,
        guard: &mut Option<Active>,
        config: crate::transport::ConnConfig,
        pair: crate::transport::ConnPair,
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
        let mut active = Active {
            source: Source::Live(Box::new(config)),
            threads: Threads {
                stop,
                handles: Vec::new(),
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
            lease: self.leases.take(),
        };

        let go_tx = self.start_reader(&mut active, pair.read)?;
        self.start_log(&mut active, cmd_rx)?;
        self.start_plot(&mut active)?;

        self.set_failure(None);
        *guard = Some(active);
        if up {
            end_captured_line(&self.log_capture);
            self.events.state(&ConnState::up(label).with_kind(kind));
        }
        let _ = go_tx.send(());
        Ok(())
    }

    /// 只在空闲标签页安装离线输入。读端与真实链路共用订阅屏障和接收流水线。
    pub fn start_replay(&self, capture: Capture) -> Result<Progress, String> {
        let mut guard = self.active.lock().unwrap();
        self.reap_dead(&mut guard);
        self.refuse_during_modem()?;
        if guard.is_some()
            || self.connecting.lock().unwrap().is_some()
            || *self.leases.count.lock().unwrap() != 0
        {
            return Err(super::BUSY.into());
        }
        let control = Replay::new(&capture);
        let progress = control.control(Action::Status)?;
        let (cmd_tx, cmd_rx) = bounded(64);
        let stop = Arc::new(AtomicBool::new(false));
        let bus = Arc::new(Bus::new(true));
        let status = SessionStatus::new();
        status.link.store(true, Ordering::Relaxed);
        let mut active = Active {
            source: Source::Replay(control.clone()),
            threads: Threads {
                stop: stop.clone(),
                handles: vec![],
            },
            write: Arc::new(Mutex::new(Box::new(crate::transport::DeadWrite(
                "离线回放只读",
            )))),
            stats: Arc::new(StatsTracker::new()),
            cmd_tx,
            label: "Offline replay".into(),
            kind: "replay",
            lines: Arc::new(Mutex::new(ControlLines::default())),
            bus: bus.clone(),
            status: status.clone(),
            port: Arc::new(Mutex::new(PortMemory::nothing())),
            lease: self.leases.take(),
        };
        let lease = active.lease.clone();
        let mut rx = RxPipeline::new(self, &active);
        let events = self.events.clone();
        let (go, ready) = bounded(1);
        let worker = std::thread::Builder::new()
            .name("replay".into())
            .spawn(move || {
                let _lease = lease;
                // 与真实读线程一致，异常退出时也要关闭订阅，否则停止时会一直等消费线程退出。
                let _exit = super::reconnect::ReaderExit {
                    status,
                    bus: bus.clone(),
                };
                if ready.recv().is_ok() {
                    capture.drive(
                        &control,
                        &stop,
                        |data| rx.publish(data, &bus, events.as_ref()),
                        || bus.stream_boundary(now_mono_ms()),
                    );
                }
            })
            .map_err(|e| e.to_string())?;
        active.threads.handles.push(worker);
        self.start_log(&mut active, cmd_rx)?;
        self.start_plot(&mut active)?;
        self.set_failure(None);
        *guard = Some(active);
        self.events
            .state(&ConnState::up("Offline replay".into()).with_kind("replay"));
        let _ = go.send(());
        Ok(progress)
    }

    pub fn replay_control(&self, action: Action) -> Result<Progress, String> {
        let guard = self.active.lock().unwrap();
        match guard.as_ref().map(|a| &a.source) {
            Some(Source::Replay(replay)) => replay.control(action),
            _ => Err("当前会话未回放".into()),
        }
    }

    pub fn stop_replay(&self) -> Result<(), String> {
        let active = self
            .active
            .lock()
            .unwrap()
            .take_if(|a| matches!(a.source, Source::Replay(_)))
            .ok_or("当前会话未回放")?;
        self.teardown(Some(active));
        Ok(())
    }

    fn start_log(&self, active: &mut Active, cmd_rx: Receiver<Cmd>) -> Result<(), String> {
        let log_q = active.bus.subscribe("log");
        let ev = self.events.clone();
        let log_capture = self.log_capture.clone();
        let recording = log_capture.clone();
        let deliver = move |batch: &mut Vec<LogEntryDto>| {
            if let Some(cap) = log_capture.lock().unwrap().as_mut() {
                cap.feed(batch, wall_anchor_ms());
            }
            for rows in batch.chunks(LOG_BATCH_ROWS) {
                ev.entries(rows);
            }
            batch.clear();
        };
        let mut overdue = Overdue::new(&active.threads.stop);
        let lease_l = active.lease.clone();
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
            let mut batch_bytes = 0;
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
                    recv(log_q.ready()) -> _ => {
                        // 文本捕获需要完整日志，按原有队列上限处理。原始捕获已在读线程独立记录。
                        let next = if recording.lock().unwrap().is_some() {
                            log_q.try_recv()
                        } else {
                            log_q.try_recv_preview()
                        };
                        match next {
                            Ok(chunk) => {
                                batch_bytes += chunk.bytes.len();
                                pipe.feed(chunk);
                                // 纯换行流在一个心跳内可能生成数十万行，避免堆积后长时间占用投递锁。
                                if pipe.batch.len() >= LOG_BATCH_ROWS || batch_bytes >= LOG_BATCH_BYTES {
                                    if !pipe.batch.is_empty() {
                                        deliver(&mut pipe.batch);
                                        last_flush = std::time::Instant::now();
                                    }
                                    batch_bytes = 0;
                                }
                            }
                            Err(TryRecvError::Empty) => {}
                            Err(TryRecvError::Disconnected) => ended = true,
                        }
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
                            batch_bytes = 0;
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
        active
            .threads
            .handles
            .push(logview.spawn(run).map_err(|e| e.to_string())?);
        Ok(())
    }

    fn start_plot(&self, active: &mut Active) -> Result<(), String> {
        let plot_q = active.bus.subscribe("plot");
        let mut overdue = Overdue::new(&active.threads.stop);
        let plot = self.plot.clone();
        let lease_p = active.lease.clone();
        plot.lock().unwrap().on_link_up(
            active
                .source
                .config()
                .is_some_and(|config| config.joins_midstream()),
        );
        active.threads.handles.push(
            std::thread::Builder::new()
                .name("plot".into())
                .spawn(move || {
                    let _lease = lease_p;
                    // 读线程结束后总线关闭，取完积压的数据 recv 才报错
                    while let Ok(chunk) = plot_q.recv_preview() {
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
        Ok(())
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

    /// 只在锁内取当前窗口。FFT 和序列化不占用实时数据的写锁。
    pub fn plot_analysis(
        &self,
        query: Option<analysis::Query>,
    ) -> Result<Option<analysis::Analysis>, String> {
        let samples = self.plot.lock().unwrap().analysis_samples(query)?;
        Ok(samples.map(|s| s.analyze()).transpose()?)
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
