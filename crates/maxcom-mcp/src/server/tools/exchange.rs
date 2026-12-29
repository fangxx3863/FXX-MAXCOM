//! 会话内的请求与应答共享一个 RX 游标，不消费其他工具的历史。
use crate::server::blocking;
use maxcom_engine::session::{IoDir, SendPayload, SessionManager};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::time::Instant;

// 同一引擎会话可能由不同 MCP 客户端共享。一条链路不能同时有两笔待判定的请求。
static PENDING: Mutex<Vec<Weak<SessionManager>>> = Mutex::new(Vec::new());

pub(super) struct Exchange {
    session: Arc<SessionManager>,
    pub after_seq: u64,
    pub sent: usize,
}

impl Drop for Exchange {
    fn drop(&mut self) {
        let key = Arc::downgrade(&self.session);
        PENDING.lock().unwrap().retain(|s| !s.ptr_eq(&key));
    }
}

pub(super) fn latest(mgr: &SessionManager) -> u64 {
    mgr.io_since(u64::MAX, 0).1
}

impl Exchange {
    pub async fn send(session: Arc<SessionManager>, payload: SendPayload) -> Result<Self, String> {
        let key = Arc::downgrade(&session);
        {
            let mut pending = PENDING.lock().unwrap();
            if pending.iter().any(|s| s.ptr_eq(&key)) {
                return Err("该会话已有请求正在等待应答".into());
            }
            pending.push(key);
        }
        let mut request = Self {
            session,
            after_seq: 0,
            sent: 0,
        };
        blocking(move || {
            let mgr = &request.session;
            let before = latest(mgr);
            request.sent = mgr.send(&payload)?;
            // 引擎在写入链路之前记录 TX。跳过发送前的 RX，同时保留写操作返回前的快速应答。
            let (chunks, _, oldest) = mgr.io_since(before, usize::MAX);
            if oldest > before.saturating_add(1) {
                return Err("发送期间 I/O 已被覆盖，无法确定应答起点".to_string());
            }
            let mut bytes = 0;
            for c in chunks {
                if c.dir == IoDir::Tx {
                    bytes += c.data.len();
                    request.after_seq = c.seq;
                }
            }
            if bytes != request.sent || request.sent == 0 {
                return Err("发送记录不完整或夹杂其他发送，无法确认应答起点".into());
            }
            Ok(request)
        })
        .await?
    }
}

/// 逐批读取，游标包含经过的 TX，匹配器只看到 RX。超时为 0 时仅查一次。
pub(super) async fn receive<T>(
    session: &SessionManager,
    since: u64,
    timeout_ms: u64,
    mut on_rx: impl FnMut(&[u8]) -> Option<T>,
) -> Result<(Option<T>, u64), String> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    let mut cursor = since;
    let mut initial_head = None;
    loop {
        let (chunks, head, oldest) = session.io_since(cursor, 64 * 1024);
        if oldest > cursor.saturating_add(1) {
            return Err("等待期间 I/O 环已覆盖或清空，不能拼接断档两侧的数据".into());
        }
        // 将碎片合批交给匹配器，避免一次读取几万个单字节块时反复扫描同一段历史。
        let mut rx = Vec::new();
        if chunks.is_empty() {
            cursor = cursor.max(head);
        }
        for c in chunks {
            cursor = c.seq;
            if c.dir == IoDir::Rx {
                rx.extend_from_slice(&c.data);
            }
        }
        if !rx.is_empty() {
            if let Some(found) = on_rx(&rx) {
                return Ok((Some(found), cursor));
            }
        }
        // timeout_ms=0 也应检查调用时已经在环内的所有批次。
        let initial = *initial_head.get_or_insert(head);
        if Instant::now() >= deadline && cursor >= initial {
            return Ok((None, cursor));
        }
        if cursor >= head {
            tokio::time::sleep_until(deadline.min(Instant::now() + Duration::from_millis(10)))
                .await;
        } else {
            tokio::task::yield_now().await;
        }
    }
}

pub(super) fn timeout(ms: Option<u64>) -> Result<u64, String> {
    let ms = ms.unwrap_or(3000);
    if ms > 120_000 {
        return Err("timeout_ms 不可大于 120000".to_string());
    }
    Ok(ms)
}
