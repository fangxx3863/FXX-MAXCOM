//! Tauri commands：前端 invoke 的入口。全部是薄转发，逻辑在 maxcom-engine。
//! 多会话：每个标签页一个独立 SessionManager，按前端传来的 session id 索引；
//! 首次访问惰性创建（自带会话标签的事件出口），close_session 时移除并断开。

use crate::events::{TauriEvents, UiOutbox};
use maxcom_core::colorize::ColorRule;
use maxcom_core::filter::FilterRule;
use maxcom_core::plot::buffer::{PlotCsvQuery, PlotViewDto, PlotViewQuery};
use maxcom_core::plot::format::DataFormat;
use maxcom_core::stats::StatsSnapshot;
use maxcom_engine::logcapture::LogFmt;
use maxcom_engine::outbox::Kind;
use maxcom_engine::registry::{Closing, SessionRegistry};
use maxcom_engine::session::{ConnState, LogOptions, PlotSnapshotDto, SendPayload, SessionManager};
use maxcom_engine::transport::ssh::{SshForward, SshKey, SshOptions};
#[cfg(feature = "desktop")]
use maxcom_engine::transport::{ChipFamilyInfo, FlashConfig, ProbeInfo};
use maxcom_engine::transport::{ConnConfig, PortInfo};
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};

/// 全局应用状态：session id → 会话管理器
///
/// `Clone` 是刻意的：MCP 服务需要与 Tauri managed state 共享同一张会话表
/// （见 `crate::mcp::AppBackend`），而克隆只是 `Arc` 计数 +1，不是复制数据。
#[derive(Clone)]
pub struct AppState {
    app: AppHandle,
    pub outbox: Arc<UiOutbox>,
    sessions: SessionRegistry,
    /// 用户正在查看的会话 id（前端 activate 时同步）。
    /// MCP 用它决定「省略 session 时操作哪个会话」—— 把 AI 的动作直接落在用户眼前
    /// 那个页面上，而不是一条谁也看不见的隐藏链路里。
    active: Arc<Mutex<Option<String>>>,
}

impl AppState {
    pub fn new(app: AppHandle) -> Self {
        let outbox = Arc::new(UiOutbox::default());
        let (ui, handle) = (outbox.clone(), app.clone());
        std::thread::spawn(move || crate::events::pump(handle, ui));
        Self {
            app,
            outbox,
            sessions: SessionRegistry::default(),
            active: Arc::new(Mutex::new(None)),
        }
    }

    /// 对标签页的会话执行闭包；标签页已关闭则返回默认值。
    pub fn with<T: Default>(&self, session: &str, f: impl FnOnce(&SessionManager) -> T) -> T {
        self.tab(session).map_or_else(T::default, |mgr| f(&mgr))
    }

    /// 标签页的会话，见 [`SessionRegistry::tab`]。界面的命令一律经它：不等待，也不复活已关闭的
    pub fn tab(&self, session: &str) -> Option<Arc<SessionManager>> {
        let events = || TauriEvents::new(self.outbox.clone(), session.into());
        self.sessions
            .tab(session, || SessionManager::new(Arc::new(events())))
    }

    /// 取（或创建）会话，供 MCP 使用：它自建的会话没有界面，`events` 是丢弃式出口
    /// （`maxcom_mcp::NullEvents`），避免每个接收字节都做一次 base64 + emit。
    /// 已存在的会话一律返回原对象（事件出口已是既定事实，不中途替换）。
    pub fn get_or_create(
        &self,
        session: &str,
        events: Arc<dyn maxcom_engine::session::SessionEvents>,
    ) -> Arc<SessionManager> {
        self.sessions
            .get_or_create(session, || SessionManager::new(events))
    }

    /// 取出会话句柄（Arc 克隆）；会话不存在返回 None。
    pub fn get_mgr(&self, session: &str) -> Option<Arc<SessionManager>> {
        self.sessions.get(session)
    }

    /// 列出当前所有会话 id（前端标签页 + MCP 自建会话）。顺序不定，调用方自行排序。
    pub fn session_ids(&self) -> Vec<String> {
        self.sessions.ids()
    }

    /// 记录用户当前正在查看的会话（前端切标签页时同步）。
    pub fn set_active(&self, session: &str) {
        *self.active.lock().unwrap() = Some(session.to_string());
    }

    /// 用户当前正在查看的会话；前端尚未同步过时返回 None。
    pub fn active_session(&self) -> Option<String> {
        self.active.lock().unwrap().clone()
    }

    /// MCP 关闭会话，见 [`SessionRegistry::release`]
    pub fn release(&self, session: &str) -> bool {
        self.sessions.release(session)
    }

    /// 标签页关闭：从会话表里移除，立即返回；断开连接由返回的 [`Closing`] 完成，可能要几秒。
    pub fn begin_close(&self, session: &str) -> Option<Closing> {
        let closing = self.sessions.begin_close(session);
        // 活动会话被关掉时清空记录：前端切到下一个标签页之前，MCP 不能指向一个已不存在的页面。
        let mut act = self.active.lock().unwrap();
        if act.as_deref() == Some(session) {
            *act = None;
        }
        closing
    }

    /// 程序退出前的收尾，见 [`SessionRegistry::shutdown`]
    pub fn shutdown(&self) {
        self.sessions.shutdown();
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct LogOptionsDto {
    pub idle_timeout_ms: u64,
    pub timestamp_mode: String,
    pub encoding: String,
    #[serde(default)]
    pub split_mode: String,
}

impl From<LogOptionsDto> for LogOptions {
    fn from(d: LogOptionsDto) -> Self {
        Self {
            idle_timeout_ms: d.idle_timeout_ms,
            timestamp_mode: maxcom_core::framing::TimestampMode::parse(&d.timestamp_mode)
                .unwrap_or_default(),
            encoding: d.encoding,
            split_mode: if d.split_mode == "line" {
                "line".into()
            } else {
                "timeout".into()
            },
        }
    }
}

const CLOSED: &str = "会话已关闭";

/// 枚举串口。系统枚举（尤其含蓝牙虚拟串口时）可能耗时上百毫秒，
/// 丢到阻塞线程池，避免同步命令在主线程上卡住界面。
#[tauri::command]
pub async fn list_ports() -> Result<Vec<PortInfo>, String> {
    tauri::async_runtime::spawn_blocking(maxcom_engine::transport::discover_serial_ports)
        .await
        .map_err(|e| format!("枚举串口异常: {e}"))
}

/// 按编码把字符串转为字节（校验计算器等工具用）。返回 (字节数组, 是否含无法编码字符)。
/// enc 支持 utf-8 / gbk / gb2312 / latin-1（与 maxcom-core SUPPORTED_ENCODINGS 对齐）。
#[tauri::command]
pub fn encode_text(text: String, encoding: String) -> Result<(Vec<u8>, bool), String> {
    Ok(maxcom_core::encoding::encode(&text, &encoding))
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn list_probes() -> Result<Vec<ProbeInfo>, String> {
    tauri::async_runtime::spawn_blocking(maxcom_engine::transport::discover_probes)
        .await
        .map_err(|e| format!("枚举探针异常: {e}"))
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub fn list_chips() -> Vec<ChipFamilyInfo> {
    maxcom_engine::transport::chip_list()
}

/// 枚举 USB 设备（winusb 传输的设备下拉）
#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn list_usb_devices() -> Result<Vec<maxcom_engine::transport::UsbDeviceInfo>, String> {
    tauri::async_runtime::spawn_blocking(maxcom_engine::transport::discover_usb_devices)
        .await
        .map_err(|e| format!("枚举 USB 设备异常: {e}"))
}

/// 枚举 HID 设备（hid 传输的设备下拉）
#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn list_hid_devices() -> Result<Vec<maxcom_engine::transport::HidDeviceInfo>, String> {
    tauri::async_runtime::spawn_blocking(maxcom_engine::transport::discover_hid_devices)
        .await
        .map_err(|e| format!("枚举 HID 设备异常: {e}"))
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn flash_firmware(config: FlashConfig, app: AppHandle) -> Result<String, String> {
    use crate::events::{FlashProgressPayload, EV_FLASH};
    let app2 = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        maxcom_engine::transport::flashing::flash(&config, move |p| {
            let _ = app2.emit(EV_FLASH, FlashProgressPayload { progress: p });
        })
    })
    .await
    .map_err(|e| format!("烧录任务异常: {e}"))?
}

#[cfg(feature = "desktop")]
#[tauri::command]
pub async fn modem_transfer(
    session: String,
    protocol: maxcom_engine::transport::ModemProtocol,
    path: String,
    state: State<'_, AppState>,
) -> Result<(), String> {
    use crate::events::{FlashProgressPayload, EV_FLASH};
    // 先取出会话句柄（释放 sessions 全局锁），再把阻塞的协议传输丢到阻塞线程池，
    // 避免主线程/全局锁被长达数分钟的传输卡死 UI。
    let mgr = state
        .get_mgr(&session)
        .ok_or_else(|| "会话不存在或已关闭".to_string())?;
    let app = state.app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        mgr.modem_transfer(
            protocol,
            path,
            move |p: &maxcom_engine::transport::ModemProgress| {
                let _ = app.emit(
                    EV_FLASH,
                    FlashProgressPayload {
                        progress: maxcom_engine::transport::flashing::FlashProgressDto {
                            kind: p.kind.to_string(),
                            operation: p.operation.clone(),
                            size: p.size,
                            total: p.total,
                            message: p.message.clone().unwrap_or_default(),
                        },
                    },
                );
            },
        )
    })
    .await
    .map_err(|e| format!("modem 传输任务异常: {e}"))?
}

/// 强制停止当前会话的 modem 传输（置位取消位；协议层在下一轮轮询/读取时退出）。
/// 标量调用，无阻塞，无传输进行时无害。
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn cancel_modem_transfer(session: String, state: State<'_, AppState>) -> Result<(), String> {
    let mgr = state
        .get_mgr(&session)
        .ok_or_else(|| "会话不存在或已关闭".to_string())?;
    mgr.cancel_modem_transfer();
    Ok(())
}

/// 开始一次连接（**非阻塞**）：立即返回，过程/结果经 `conn://state` 事件广播
/// （connecting → connected | failed）。前端据此把按钮切成「取消 + 转圈」，
/// 点取消调 [`cancel_connect`]。
///
/// 为什么不能同步做 open：串口 open / SSH 握手（超时 20s）会阻塞调用线程，
/// 而 Tauri 同步命令跑在主线程 → 高延迟网络下点「连接」直接卡死整个界面。
#[tauri::command]
pub async fn connect(
    session: String,
    mut config: ConnConfig,
    ssh_key: Option<SshKey>,
    ssh_forwards: Option<Vec<SshForward>>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    if let ConnConfig::Ssh { options, .. } = &mut config {
        *options = SshOptions::new(ssh_key, ssh_forwards.unwrap_or_default());
    } else if ssh_key.is_some() || ssh_forwards.is_some() {
        return Err("私钥和端口映射仅适用于 SSH 连接".into());
    }
    let mgr = state.tab(&session).ok_or(CLOSED)?;
    tauri::async_runtime::spawn_blocking(move || mgr.begin_connect(config))
        .await
        .map_err(|e| format!("连接任务异常: {e}"))?
}

/// 取消进行中的连接尝试（立即返回；底层握手结果会被丢弃）
#[tauri::command]
pub fn cancel_connect(session: String, state: State<'_, AppState>) -> bool {
    state.with(&session, |mgr| mgr.cancel_connect())
}

/// 断开当前会话（含中止自动重连循环与进行中的连接尝试）。
/// join 引擎线程可能短暂等待，故丢到阻塞线程池，避免卡主线程。
#[tauri::command]
pub async fn disconnect(session: String, state: State<'_, AppState>) -> Result<(), String> {
    let Some(mgr) = state.tab(&session) else {
        return Ok(());
    };
    tauri::async_runtime::spawn_blocking(move || mgr.disconnect())
        .await
        .map_err(|e| format!("断开任务异常: {e}"))
}

/// 是否正在传输文件或烧录，此时关闭会留下不完整的固件。
/// `session` 省略 = 整个程序（含 MCP 发起的）；烧录不属于任何标签页，关标签页也不会打断它
#[tauri::command]
pub fn transfer_running(session: Option<String>, state: State<'_, AppState>) -> bool {
    #[cfg(feature = "desktop")]
    if session.is_none() && maxcom_engine::transport::flashing::is_running() {
        return true;
    }
    state.sessions.is_transferring(session.as_deref())
}

/// 主动查询当前连接状态（按 ConnPhase 上报，前端据此渲染按钮/指示灯）
#[tauri::command]
pub fn conn_state(session: String, state: State<'_, AppState>) -> ConnState {
    let mgr = state.tab(&session);
    mgr.map_or_else(|| ConnState::down(String::new(), None), |m| m.conn_state())
}

/// 在阻塞线程池里使用写通道（发送 / 引脚 / 窗口尺寸）。
///
/// 同步命令跑在主线程上，而对端停止接收时一次写入会一直等着 —— 期间整个界面
/// 连「断开」都点不了。代价是线程池不保证先后，顺序由前端 `callqueue.ts` 逐个下发保证。
///
/// 会话由调用方取好传入：迟到的调用不得把已关闭的会话重新造出来。
async fn on_write_path<T: Send + 'static>(
    mgr: Option<Arc<SessionManager>>,
    f: impl FnOnce(&SessionManager) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let mgr = mgr.ok_or("未连接")?;
    tauri::async_runtime::spawn_blocking(move || f(&mgr))
        .await
        .map_err(|e| format!("发送任务异常: {e}"))?
}

#[tauri::command]
pub async fn send(
    session: String,
    payload: SendPayload,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    on_write_path(state.get_mgr(&session), move |mgr| mgr.send(&payload)).await
}

#[tauri::command]
pub async fn set_ssh_forwards(
    session: String,
    forwards: Vec<SshForward>,
    state: State<'_, AppState>,
) -> Result<(), String> {
    on_write_path(state.get_mgr(&session), move |mgr| {
        mgr.set_ssh_forwards(forwards)
    })
    .await
}

#[tauri::command]
pub async fn resize_pty(
    session: String,
    cols: u16,
    rows: u16,
    state: State<'_, AppState>,
) -> Result<(), String> {
    // 尺寸在连接之前就会上报（供 MCP 发起的连接使用），所以唯独这里允许创建会话
    on_write_path(state.tab(&session), move |mgr| mgr.resize_pty(cols, rows)).await
}

#[tauri::command]
pub fn set_log_options(session: String, o: LogOptionsDto, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.set_log_options(o.into()));
}

#[tauri::command]
pub fn set_filters(session: String, rules: Vec<FilterRule>, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.set_filters(rules));
}

#[tauri::command]
pub fn set_color_rules(
    session: String,
    master: bool,
    ansi_yield: bool,
    rules: Vec<ColorRule>,
    builtins: Option<bool>,
    state: State<'_, AppState>,
) {
    state.with(&session, |mgr| {
        mgr.set_color_rules_with_builtins(master, ansi_yield, rules, builtins.unwrap_or(true))
    });
}

/// 逐条判断规则的正则能否编译（引擎对编译不过的规则只会静默跳过）
#[tauri::command(async)]
pub fn check_patterns(patterns: Vec<String>) -> Vec<bool> {
    patterns
        .iter()
        .map(|p| maxcom_core::filter::pattern_ok(p))
        .collect()
}

#[tauri::command]
pub fn clear_log(session: String, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.clear_log());
}

#[tauri::command]
pub fn get_stats(session: String, state: State<'_, AppState>) -> StatsSnapshot {
    state.with(&session, |mgr| mgr.stats())
}

#[tauri::command]
pub fn set_plot_format(session: String, fmt: DataFormat, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.set_plot_format(fmt));
}

#[tauri::command]
pub fn set_plot_buffer(session: String, capacity: u32, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.set_plot_buffer(capacity as usize));
}

/// 绘图取数类命令一律在阻塞线程池执行：同步命令跑在主线程上，大缓冲时会拖住界面。
async fn plot_job<T: Send + 'static>(
    session: String,
    state: State<'_, AppState>,
    f: impl FnOnce(&SessionManager) -> T + Send + 'static,
) -> Result<T, String> {
    let mgr = state.tab(&session).ok_or(CLOSED)?;
    tauri::async_runtime::spawn_blocking(move || f(&mgr))
        .await
        .map_err(|e| format!("绘图任务异常: {e}"))
}

#[tauri::command]
pub async fn plot_snapshot(
    session: String,
    max_points: u32,
    state: State<'_, AppState>,
) -> Result<PlotSnapshotDto, String> {
    plot_job(session, state, move |m| {
        m.plot_snapshot(max_points as usize)
    })
    .await
}

#[tauri::command]
pub async fn plot_view(
    session: String,
    query: PlotViewQuery,
    state: State<'_, AppState>,
) -> Result<PlotViewDto, String> {
    plot_job(session, state, move |m| m.plot_view(&query)).await
}

#[tauri::command]
pub async fn plot_analysis(
    session: String,
    query: Option<maxcom_core::plot::analysis::Query>,
    state: State<'_, AppState>,
) -> Result<Option<maxcom_core::plot::analysis::Analysis>, String> {
    plot_job(session, state, move |m| m.plot_analysis(query)).await?
}

/// 冻结 / 解冻波形（后台继续采集）
#[tauri::command]
pub async fn plot_hold(
    session: String,
    on: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    plot_job(session, state, move |m| m.plot_hold(on)).await
}

#[tauri::command]
pub async fn plot_clear(session: String, state: State<'_, AppState>) -> Result<(), String> {
    plot_job(session, state, |m| m.plot_clear()).await
}

/// 无帧头的二进制格式错位时跳过 1 字节重新对齐
#[tauri::command]
pub async fn plot_skip_byte(session: String, state: State<'_, AppState>) -> Result<(), String> {
    plot_job(session, state, |m| m.plot_skip_byte()).await
}

/// 全分辨率导出波形（path 由前端 dialog 插件取得），返回写入行数
#[tauri::command]
pub async fn plot_export_csv(
    session: String,
    path: String,
    query: PlotCsvQuery,
    state: State<'_, AppState>,
) -> Result<usize, String> {
    plot_job(session, state, move |m| m.plot_export_csv(&path, &query)).await?
}

#[tauri::command]
pub async fn set_dtr(session: String, on: bool, state: State<'_, AppState>) -> Result<(), String> {
    on_write_path(state.get_mgr(&session), move |mgr| mgr.set_dtr(on)).await
}

#[tauri::command]
pub async fn set_rts(session: String, on: bool, state: State<'_, AppState>) -> Result<(), String> {
    on_write_path(state.get_mgr(&session), move |mgr| mgr.set_rts(on)).await
}

#[tauri::command]
pub fn set_auto_reconnect(session: String, on: bool, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.set_auto_reconnect(on));
}

// 捕获相关的命令都不占界面线程：保存可能要复制几个 GB，磁盘忙时查询状态也要等正在进行的写入

#[tauri::command(async)]
pub fn start_capture(session: String, state: State<'_, AppState>) -> Result<(), String> {
    state.tab(&session).ok_or(CLOSED)?.start_capture()
}

/// 停止捕获并落盘（path 由前端 dialog 插件取得），返回写入字节数
#[tauri::command(async)]
pub fn save_capture(
    session: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<u64, String> {
    state.tab(&session).ok_or(CLOSED)?.save_capture(&path)
}

/// 取消捕获：丢弃临时文件，不保存
#[tauri::command(async)]
pub fn cancel_capture(session: String, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.cancel_capture());
}

/// (捕获中?, 已捕获字节, 临时文件写入失败而丢失的字节)
#[tauri::command(async)]
pub fn capture_state(session: String, state: State<'_, AppState>) -> (bool, u64, u64) {
    state.with(&session, |mgr| mgr.capture_state())
}

#[tauri::command(async)]
pub fn start_log_capture(
    session: String,
    fmt: LogFmt,
    hex: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    (state.tab(&session).ok_or(CLOSED)?).start_log_capture(fmt, hex)
}

/// 捕获中切换 HEX 显示
#[tauri::command(async)]
pub fn set_log_capture_hex(session: String, hex: bool, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.set_log_capture_hex(hex));
}

/// 把日志捕获写到 path 并结束捕获，返回写入字节数
#[tauri::command(async)]
pub fn save_log_capture(
    session: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<u64, String> {
    state.tab(&session).ok_or(CLOSED)?.save_log_capture(&path)
}

/// 放弃日志捕获：丢弃临时文件，不保存
#[tauri::command(async)]
pub fn cancel_log_capture(session: String, state: State<'_, AppState>) {
    state.with(&session, |mgr| mgr.cancel_log_capture());
}

/// (捕获中?, 已捕获行数, 临时文件写入失败而丢失的字节)
#[tauri::command(async)]
pub fn log_capture_state(session: String, state: State<'_, AppState>) -> (bool, u64, u64) {
    state.with(&session, |mgr| mgr.log_capture_state())
}

/// 窗口开始接收一类数据（`session` = 只要这个会话的）；页面重新加载后再调一次即从头开始
#[tauri::command(async)]
pub fn attach_events(
    window: tauri::WebviewWindow,
    kind: Kind,
    session: Option<String>,
    state: State<'_, AppState>,
) {
    state.outbox.attach(window.label(), kind, session);
}

/// 窗口处理完一批，见 [`maxcom_engine::outbox`]
#[tauri::command(async)]
pub fn ack_events(window: tauri::WebviewWindow, kind: Kind, state: State<'_, AppState>) {
    state.outbox.ack(window.label(), kind);
}

/// 标签页关闭时调用：销毁该会话。断开连接可能要几秒，放到后台，免得窗口跟着卡住。
#[tauri::command]
pub fn close_session(session: String, state: State<'_, AppState>) {
    if let Some(closing) = state.begin_close(&session) {
        tauri::async_runtime::spawn_blocking(move || closing.finish());
    }
}

/// 保存任意文本文件（CSV 导出等；path 由前端 dialog 插件取得），返回写入字节数
#[tauri::command]
pub fn save_text_file(path: String, contents: String) -> Result<usize, String> {
    std::fs::write(&path, contents.as_bytes()).map_err(|e| e.to_string())?;
    Ok(contents.len())
}

/// 同步「用户当前正在查看的会话」给后端（前端切标签页时调用）。
///
/// MCP 的默认操作目标据此确定 —— 让 AI 的动作直接落在用户眼前那个页面上，
/// 而不是在一条看不见的独立链路里跑（串口是独占资源，两条链路必然互相抢占）。
#[tauri::command]
pub fn set_active_session(session: String, state: State<'_, AppState>) {
    state.set_active(&session);
}

/// 查询内嵌 MCP 服务的状态（端点 / 端口 / 启动错误）。
/// 工具实现与协议在 `maxcom-mcp` crate；此处只做状态转发。
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn mcp_status(state: State<'_, crate::mcp::McpService>) -> crate::mcp::McpStatus {
    state.status()
}

/// 开/关内嵌 MCP 服务（设置页开关），返回开关后的最新状态。
/// 环境变量 `MAXCOM_MCP=off` 是硬开关，界面无法覆盖（会在 `error` 里说明原因）。
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn mcp_set_enabled(
    on: bool,
    state: State<'_, AppState>,
    mcp: State<'_, crate::mcp::McpService>,
) -> crate::mcp::McpStatus {
    crate::mcp::set_enabled(&mcp, state.inner().clone(), on)
}

/// 设置 MCP 监听端口（设置页）。正在运行时重启监听；端口被占用会自动 +1
/// 并在返回的状态里如实给出实际端口。`MAXCOM_MCP_PORT` 是硬锁定，界面无法覆盖。
#[cfg(feature = "desktop")]
#[tauri::command]
pub fn mcp_set_port(
    port: u16,
    state: State<'_, AppState>,
    mcp: State<'_, crate::mcp::McpService>,
) -> crate::mcp::McpStatus {
    crate::mcp::set_port(&mcp, state.inner().clone(), port)
}

// 工程快照与离线输入。ZIP 路径永远不会成为磁盘上的解压路径。
use maxcom_core::project::{Project, MAX_BYTES};
use maxcom_engine::replay::{Action, Capture, Format, Progress};

#[tauri::command]
pub async fn project_export(path: String, project: Project) -> Result<(), String> {
    use std::io::Write;
    tauri::async_runtime::spawn_blocking(move || {
        let dest = std::path::Path::new(&path);
        if !dest
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("maxcomprj"))
        {
            return Err("工程扩展名应为 .maxcomprj".to_owned());
        }
        let data = project.pack()?;
        let mut file = tempfile::NamedTempFile::new_in(dest.parent().ok_or("路径无效")?)
            .map_err(|e| e.to_string())?;
        file.write_all(&data)
            .and_then(|_| file.as_file().sync_all())
            .map_err(|e| e.to_string())?;
        file.persist(dest).map_err(|e| e.to_string())?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn project_open(path: String) -> Result<Project, String> {
    use std::io::Read;
    tauri::async_runtime::spawn_blocking(move || {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_BYTES + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        Project::unpack(&bytes)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn replay_open(
    session: String,
    path: String,
    format: Format,
    state: State<'_, AppState>,
) -> Result<Progress, String> {
    let capture = tauri::async_runtime::spawn_blocking(move || Capture::load(&path, format))
        .await
        .map_err(|e| e.to_string())??;
    state.tab(&session).ok_or(CLOSED)?.start_replay(capture)
}

#[tauri::command]
pub fn replay_control(
    session: String,
    control: Action,
    state: State<'_, AppState>,
) -> Result<Progress, String> {
    state
        .get_mgr(&session)
        .ok_or(CLOSED)?
        .replay_control(control)
}

#[tauri::command]
pub async fn replay_stop(session: String, state: State<'_, AppState>) -> Result<(), String> {
    on_write_path(state.get_mgr(&session), SessionManager::stop_replay).await
}
