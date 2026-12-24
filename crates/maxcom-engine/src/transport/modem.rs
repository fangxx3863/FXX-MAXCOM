//! 会话文件传输（X/Y/ZMODEM）：烧录页 BL 交互用。
//!
//! 协议本身在 [`maxcom_core::modem`]（无 IO，可仿真）；这里把一条会话链路接给它，
//! 并把结果转成进度事件。对任意传输模式（串口 / TCP / SSH …）通用。

use super::{ConnPair, ModemProtocol, TransportRead, TransportWrite};
use crossbeam_channel::{Receiver, RecvTimeoutError};
use maxcom_core::modem::{send_file, Link, ModemError, Protocol, ABORT};
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// 等待对端期间检查取消位的间隔
const POLL: Duration = Duration::from_millis(50);
const SEC: Duration = Duration::from_secs(1);

/// 进度回调负载（复用烧录进度事件语义）。
pub struct ModemProgress {
    /// 事件类型：started | progress | finished | failed
    pub kind: &'static str,
    /// 阶段文案（协议名，如 "xmodem"）
    pub operation: String,
    /// 对端**已确认**的字节数。等于 `total` 只出现在 finished：数据收齐后还有结束握手，
    /// 那之前显示 100% 会让人以为可以断电了
    pub size: u64,
    pub total: u64,
    /// 附加消息（failed 详情）
    pub message: Option<String>,
}

/// 供 modem 协议独占的链路。
///
/// 读端放在单独的线程里：各传输的 `read` 没有数据时会占住一整拍（约 50ms），
/// 而协议每发一块前都要看一眼「有没有残留的应答」，在同一线程里做会把吞吐拖垮。
pub struct ModemLink {
    write: Box<dyn TransportWrite>,
    incoming: Receiver<io::Result<Vec<u8>>>,
    /// 已收到、尚未取用的字节
    chunk: std::vec::IntoIter<u8>,
    /// 用户取消位（命令层与传输共享）
    cancel: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    reader: Option<JoinHandle<()>>,
    start: Instant,
    baud: Option<u32>,
    /// 写入失败过
    jammed: bool,
}

impl ModemLink {
    /// `baud`：串口波特率，用来估计一块数据要发多久；其他链路为 `None`
    pub fn new(pair: ConnPair, baud: Option<u32>, cancel: Arc<AtomicBool>) -> io::Result<Self> {
        let ConnPair {
            read, mut write, ..
        } = pair;
        write.set_cancel(cancel.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, incoming) = crossbeam_channel::unbounded();
        let stopped = stop.clone();
        let reader = std::thread::Builder::new()
            .name("modem-rx".into())
            .spawn(move || pump(read, &stopped, &tx))?;
        Ok(Self {
            write,
            incoming,
            chunk: Vec::new().into_iter(),
            cancel,
            stop,
            reader: Some(reader),
            start: Instant::now(),
            baud,
            jammed: false,
        })
    }
}

fn pump(
    mut read: Box<dyn TransportRead>,
    stop: &AtomicBool,
    tx: &crossbeam_channel::Sender<io::Result<Vec<u8>>>,
) {
    let mut buf = [0u8; 4096];
    while !stop.load(Ordering::Relaxed) {
        let got = match read.read(&mut buf) {
            Ok(0) => continue, // 空闲节拍
            Ok(n) => Ok(buf[..n].to_vec()),
            Err(e) => Err(e),
        };
        let last = got.is_err();
        if tx.send(got).is_err() || last {
            return;
        }
    }
}

impl ModemLink {
    /// 用户取消后再通知对端一次。首次通知往往紧跟在数据块后面，而 lrzsz 应答每块之前会清掉
    /// 已经到达的输入，通知随之丢失，对端便一直等下去。所以等它应答之后再发一次。
    fn repeat_abort(&mut self) {
        if self.jammed {
            return; // 连数据都发不出去，不必再等
        }
        // 手头这块（最多 1K 多一点）可能还在线上
        let wait = Duration::from_millis(300) + self.wire_time(1100).min(SEC);
        match self.incoming.recv_timeout(wait) {
            // 对端回了 CAN：已经收到通知
            Ok(Ok(reply)) if reply.contains(&ABORT[0]) => {}
            Ok(Err(_)) | Err(RecvTimeoutError::Disconnected) => {}
            Ok(Ok(_)) | Err(RecvTimeoutError::Timeout) => {
                let _ = self.write.write_all(&ABORT);
            }
        }
    }
}

impl Drop for ModemLink {
    /// 等读线程退出：返回时设备已真正释放，会话随即就能重新打开它
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.reader.take() {
            let _ = t.join();
        }
    }
}

impl Link for ModemLink {
    fn send(&mut self, data: &[u8]) -> Result<(), ModemError> {
        // 取消只在 recv 里报告；这里被取消打断说明链路已经堵死，再发什么都没有意义
        self.write.write_all(data).map_err(|e| {
            self.jammed = true;
            ModemError::Link(format!("发送失败: {e}"))
        })
    }

    fn recv(&mut self, wait: Duration) -> Result<Option<u8>, ModemError> {
        let end = Instant::now() + wait;
        loop {
            if self.cancel.load(Ordering::SeqCst) {
                return Err(ModemError::Cancelled);
            }
            if let Some(b) = self.chunk.next() {
                return Ok(Some(b));
            }
            let left = end.saturating_duration_since(Instant::now());
            match self.incoming.recv_timeout(left.min(POLL)) {
                Ok(Ok(data)) => self.chunk = data.into_iter(),
                Ok(Err(e)) => return Err(ModemError::Link(format!("链路中断: {e}"))),
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(ModemError::Link("链路中断".into()))
                }
                Err(RecvTimeoutError::Timeout) if left <= POLL => return Ok(None),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn now(&self) -> Duration {
        self.start.elapsed()
    }

    fn wire_time(&self, bytes: usize) -> Duration {
        // 起始位 + 8 位数据 + 停止位，按 11 位留点余量
        let bits = bytes as f64 * 11.0;
        self.baud.filter(|&b| b > 0).map_or(Duration::ZERO, |b| {
            Duration::from_secs_f64(bits / f64::from(b))
        })
    }
}

/// 在 `link` 上发送一个文件并上报进度。
///
/// 用户取消时返回统一错误串 `"cancelled"`，前端据此显示「已取消」而不是失败；
/// 取消不产生 failed 进度事件。
pub fn run(
    link: &mut ModemLink,
    protocol: ModemProtocol,
    path: &str,
    data: &[u8],
    on_progress: &impl Fn(&ModemProgress),
) -> Result<(), String> {
    let (proto, operation) = match protocol {
        ModemProtocol::Xmodem => (Protocol::Xmodem, "xmodem"),
        ModemProtocol::Ymodem => (Protocol::Ymodem, "ymodem"),
        ModemProtocol::Zmodem => (Protocol::Zmodem, "zmodem"),
    };
    let total = data.len() as u64;
    let report = |kind, size, message| {
        on_progress(&ModemProgress {
            kind,
            operation: operation.into(),
            size,
            total,
            message,
        })
    };
    let name = Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "firmware.bin".into());

    report("started", 0, None);
    let mut acked = 0;
    let res = send_file(link, proto, &name, data, &mut |n| {
        acked = n as u64;
        if acked < total {
            report("progress", acked, None);
        }
    });
    match res {
        Ok(()) => {
            report("finished", total, None);
            Ok(())
        }
        Err(_) if link.cancel.load(Ordering::SeqCst) => {
            link.repeat_abort();
            Err("cancelled".into())
        }
        Err(e) => {
            let e = format!("{} 发送失败: {e}", operation.to_uppercase());
            report(
                "failed",
                acked.min(total.saturating_sub(1)),
                Some(e.clone()),
            );
            Err(e)
        }
    }
}
