//! 事件出口：SessionEvents trait 的 Tauri 实现（emit 到前端）。
//! 多会话：所有负载携带 session 标签，前端按标签路由到对应标签页。

use base64::Engine;
use maxcom_engine::outbox::{Msg, Outbox};
use maxcom_engine::session::{ConnState, LogEntryDto, SessionEvents, SessionOptions};
use serde::Serialize;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};

pub const EV_RAW: &str = "conn://raw";
pub const EV_ENTRIES: &str = "conn://entries";
pub const EV_STATE: &str = "conn://state";
pub const EV_OPTIONS: &str = "conn://options";
#[cfg(feature = "desktop")]
pub const EV_FLASH: &str = "flash://progress";

#[derive(Serialize, Clone)]
struct RawPayload {
    session: String,
    /// 这批之前跳过了多少字节（界面来不及处理）
    skipped: u64,
    b64: String,
}

#[derive(Serialize, Clone)]
struct EntriesPayload {
    session: String,
    /// 这批之前跳过了多少行（界面来不及处理）
    skipped: u64,
    epoch_anchor_ms: u64,
    items: Vec<LogEntryDto>,
}

/// 连接状态负载：嵌套 { session, state }（与前端 api.ts / mock.ts 的形状一致）
#[derive(Serialize, Clone)]
struct StatePayload<'a> {
    session: String,
    state: &'a ConnState,
}

/// 选项负载：同样嵌套，{ session, options }
#[derive(Serialize, Clone)]
struct OptionsPayload<'a> {
    session: String,
    options: &'a SessionOptions,
}

/// 烧录进度负载（全局：烧录是跨标签单探针操作，不携带 session 标签）。
/// 前端各 FlashPage 监听，仅当前处于烧录中的页面响应。
#[cfg(feature = "desktop")]
#[derive(Serialize, Clone)]
pub struct FlashProgressPayload {
    pub progress: maxcom_engine::transport::flashing::FlashProgressDto,
}

/// 发往界面的数据都经过这里：按窗口确认、合并、超量跳过，见 [`maxcom_engine::outbox`]。
/// 状态类事件是 (事件名, 负载)
pub type UiOutbox = Outbox<(&'static str, serde_json::Value)>;

/// 唯一的发送线程。Tauri 从不同线程发出的事件不保证先后，只用一个线程才能保持顺序
pub fn pump(app: AppHandle, outbox: Arc<UiOutbox>) {
    loop {
        let _ = match outbox.next() {
            Msg::Raw {
                window,
                session,
                skipped,
                data,
            } => {
                let b64 = base64::engine::general_purpose::STANDARD.encode(data);
                let payload = RawPayload {
                    session,
                    skipped,
                    b64,
                };
                app.emit_to(window, EV_RAW, payload)
            }
            Msg::Entries {
                window,
                session,
                skipped,
                anchor_ms,
                items,
            } => {
                let payload = EntriesPayload {
                    session,
                    skipped,
                    epoch_anchor_ms: anchor_ms,
                    items,
                };
                app.emit_to(window, EV_ENTRIES, payload)
            }
            Msg::State((name, payload)) => app.emit(name, payload),
        };
    }
}

pub struct TauriEvents {
    outbox: Arc<UiOutbox>,
    session: String,
}

impl TauriEvents {
    pub fn new(outbox: Arc<UiOutbox>, session: String) -> Self {
        Self { outbox, session }
    }

    fn state_like(&self, name: &'static str, payload: impl Serialize) {
        if let Ok(v) = serde_json::to_value(payload) {
            self.outbox.state(&self.session, (name, v));
        }
    }
}

impl SessionEvents for TauriEvents {
    fn raw(&self, data: &[u8]) {
        self.outbox.raw(&self.session, data);
    }

    fn entries(&self, entries: &[LogEntryDto]) {
        // anchor 每批实时重算（而非启动时缓存）：`ts_ms` 走单调钟，系统休眠期间不前进，
        // 长跑进程跨过一次睡眠后 "anchor(启动时) + ts_ms" 会比真实墙钟偏慢（睡眠多久慢多久）。
        // 实时取 `wall_anchor_ms()` 让每个批次的绝对基准都对齐当前墙钟，消除该漂移。
        let anchor = maxcom_engine::session::wall_anchor_ms().max(0) as u64;
        self.outbox.entries(&self.session, entries, anchor);
    }

    fn state(&self, state: &ConnState) {
        let session = self.session.clone();
        self.state_like(EV_STATE, StatePayload { session, state });
    }

    fn options(&self, options: &SessionOptions) {
        let session = self.session.clone();
        self.state_like(EV_OPTIONS, OptionsPayload { session, options });
    }
}
