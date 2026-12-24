//! 各传输写端共用的写入节奏：按实际进展续写、断开即放弃、限时兜底。
//!
//! 判断「对端不收了」没有可靠的短时限：接收方一直在读，TCP 接收窗口仍可能关上 5 秒以上
//! （要腾出足够空间才重新打开）；串口的 XOFF / CTS 按住几十秒也合法；Linux 串口驱动
//! 要等缓冲几乎排空才报可写，300 波特就是两分钟。误判的代价是数据截断甚至掉线，
//! 所以时限按分钟计，及时性靠 `closed`：用户点断开，正在等的写入几十毫秒内就放弃。

use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// 毫无进展多久才报错
pub(super) const STALL_LIMIT: Duration = Duration::from_secs(180);
/// 单次尝试最多等这么久，也就是响应断开的最大延迟
pub(super) const POLL: Duration = Duration::from_millis(50);

/// 用户取消后，写入若这么久没有进展就放弃。留一点余地是为了发完手头的数据块：
/// 块停在半截的话，随后的中止通知会被对端当成块的内容。
const CANCEL_GRACE: Duration = Duration::from_millis(500);

/// 由读端持有：读端销毁（断开 / 掉线处理中）即通知写端放弃等待
pub(super) struct CloseOnDrop(Arc<AtomicBool>);

impl Drop for CloseOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// 写失败时附带**确切**已发出的字节数：0 表示流未受损、可以安全重试
#[derive(Debug)]
pub(super) struct WriteError {
    pub written: usize,
    pub source: io::Error,
}

pub(super) struct Pacer {
    closed: Arc<AtomicBool>,
    /// 额外的取消位，见 [`super::TransportWrite::set_cancel`]
    cancel: Option<Arc<AtomicBool>>,
    limit: Duration,
    /// 超时报错的主语，如「对端未接收数据」
    stalled: &'static str,
    /// 上次发送因无进展而超时。此后的发送只短暂试探，直到重新写得进去 ——
    /// 否则终端里敲的每个键都要排队各等一遍完整时限。
    stuck: bool,
}

impl Pacer {
    pub fn new(limit: Duration, stalled: &'static str) -> (Self, CloseOnDrop) {
        let closed = Arc::new(AtomicBool::new(false));
        let me = Self {
            closed: closed.clone(),
            cancel: None,
            limit,
            stalled,
            stuck: false,
        };
        (me, CloseOnDrop(closed))
    }

    pub fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.cancel = Some(cancel);
    }

    #[cfg(test)]
    pub fn set_limit(&mut self, limit: Duration) {
        self.limit = limit;
    }

    /// 连接已断开，或本次独占传输已取消
    #[cfg(feature = "serial")]
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed) || self.is_cancelled()
    }

    fn is_cancelled(&self) -> bool {
        self.cancel
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
    }

    /// 反复调用 `step(已写字节数)` 直到写满 `len`。
    /// `step` 返回本次写出的字节数；`Ok(0)` = 没有进展，且它自己已经等过片刻（不超过 [`POLL`]）。
    pub fn run(
        &mut self,
        len: usize,
        mut step: impl FnMut(usize) -> io::Result<usize>,
    ) -> Result<(), WriteError> {
        let mut written = 0;
        let mut progress = Instant::now();
        while written < len {
            let fail = |source| WriteError { written, source };
            let stalled = progress.elapsed();
            if self.closed.load(Ordering::Relaxed)
                || (stalled >= CANCEL_GRACE && self.is_cancelled())
            {
                return Err(fail(io::Error::new(
                    ErrorKind::NotConnected,
                    "连接已断开，发送中止",
                )));
            }
            match step(written) {
                Ok(0) => {}
                Ok(n) => {
                    written += n;
                    progress = Instant::now();
                    self.stuck = false;
                    continue;
                }
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(fail(e)),
            }
            let limit = if self.stuck { POLL } else { self.limit };
            if progress.elapsed() >= limit {
                self.stuck = true;
                return Err(fail(io::Error::new(
                    ErrorKind::TimedOut,
                    format!(
                        "{}（{limit:.0?} 无进展，已发出 {written}/{len} 字节）",
                        self.stalled
                    ),
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(5);

    fn idle() -> io::Result<usize> {
        std::thread::sleep(TICK);
        Ok(0)
    }

    /// 时限按真实时间、从最近一次进展算起；慢而不停的对端永远不会超时。
    #[test]
    fn limit_counts_real_time_since_last_progress() {
        let limit = Duration::from_millis(100);
        let (mut p, _open) = Pacer::new(limit, "停");
        let mut calls = 0;
        let t = Instant::now();
        p.run(8, |_| {
            calls += 1;
            if calls % 6 == 0 {
                Ok(1)
            } else {
                idle()
            }
        })
        .expect("一直有进展");
        assert!(t.elapsed() > limit, "总时长应超过时限才有意义");

        let t = Instant::now();
        let e = p
            .run(8, |at| if at < 3 { Ok(1) } else { idle() })
            .unwrap_err();
        assert_eq!((e.written, e.source.kind()), (3, ErrorKind::TimedOut));
        assert!(e.source.to_string().contains("3/8"), "{}", e.source);
        assert!(t.elapsed() >= limit && t.elapsed() < limit * 5);
    }

    #[test]
    fn after_a_stall_sends_only_probe_until_progress_resumes() {
        let (mut p, _open) = Pacer::new(Duration::ZERO, "停");
        assert!(p.run(1, |_| idle()).is_err());
        p.limit = Duration::from_secs(60);
        let t = Instant::now();
        assert!(p.run(1, |_| idle()).is_err());
        assert!(t.elapsed() < Duration::from_secs(5), "已知停收时应快速失败");
        // 恢复一点进展后，回到完整时限
        let mut idles = 0;
        p.run(2, |at| match at {
            0 => Ok(1),
            _ if idles < 20 => {
                idles += 1;
                idle()
            }
            _ => Ok(1),
        })
        .unwrap();
    }

    #[test]
    fn dropping_reader_side_aborts_waiting_write() {
        let (mut p, open) = Pacer::new(STALL_LIMIT, "停");
        let t = std::thread::spawn(move || p.run(1, |_| idle()));
        std::thread::sleep(TICK * 4);
        drop(open);
        let e = t.join().unwrap().unwrap_err();
        assert_eq!(e.source.kind(), ErrorKind::NotConnected);
    }

    /// 5 秒级的时限曾把 1–50 KB/s 的正常接收方误判为停收，见模块说明
    #[test]
    fn stall_limit_stays_in_minutes() {
        assert!(STALL_LIMIT >= Duration::from_secs(120));
    }
}
