//! RTT 的等待 / 重试 / 续写逻辑，与 probe-rs 隔着 [`RttIo`] 这层小接口。
//!
//! 单独成模块是为了能测：部分写、缓冲区满、控制块迟到这些情形在真机上难以稳定复现，
//! 用假通道则可以逐一验证（没有探针的 CI 也能跑）。
//!
//! 纪律：任何等待都**不持锁**。读写共用一个探针会话，写端若持锁等空间，
//! 读端就停了，而目标板往往正是因为 up 缓冲没人取才不去读 down 缓冲。

use super::pace::{CloseOnDrop, Pacer};
use super::{TransportRead, TransportWrite};
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// 空闲轮询间隔：RTT 没有「数据到达」通知，只能轮询
const IDLE_SLEEP: Duration = Duration::from_millis(5);
/// down 缓冲区一直满时的等待上限（只要还有进展就重新计时）。
/// 比网络 / 串口短得多：腾出一个字节就算进展，不存在窗口攒够了才开的情形，
/// 而固件根本不读 down 通道很常见，应尽早告诉用户。
const WRITE_STALL: Duration = Duration::from_secs(2);
const ATTACH_INTERVAL: Duration = Duration::from_millis(100);

/// 一次非阻塞的通道访问：返回实际传输的字节数，0 = 暂无数据 / 暂无空间
pub(super) trait RttIo: Send {
    fn read_up(&mut self, buf: &mut [u8]) -> io::Result<usize>;
    fn write_down(&mut self, data: &[u8]) -> io::Result<usize>;
    /// 见 [`TransportRead::notice`]
    fn notice(&self) -> Option<&str> {
        None
    }
    /// 见 [`TransportRead::take_restarted`]
    fn take_restarted(&mut self) -> bool {
        false
    }
}

/// 附着失败的两种性质
#[derive(Debug)]
pub(super) enum AttachError {
    /// 目标程序可能还没跑到 RTT 初始化，值得再试
    NotReady(String),
    /// 再试也不会变
    Fatal(String),
}

/// 在 `limit` 内反复尝试附着；至少尝试一次，`cancel` 置位则在两次尝试之间放弃。
///
/// 需要重试的典型场景：刚烧录 / 刚复位就连接，此刻固件还没执行 RTT 初始化，
/// 控制块尚不存在（或只写了一半）。
pub(super) fn attach_with_retry<T>(
    limit: Duration,
    cancel: &AtomicBool,
    mut attempt: impl FnMut() -> Result<T, AttachError>,
) -> io::Result<T> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(ErrorKind::Interrupted, "连接已取消"));
        }
        match attempt() {
            Ok(v) => return Ok(v),
            Err(AttachError::Fatal(e)) => return Err(io::Error::other(e)),
            Err(AttachError::NotReady(e)) if start.elapsed() >= limit => {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    format!("{e}（已等待 {:.1?}）", start.elapsed()),
                ));
            }
            Err(AttachError::NotReady(_)) => std::thread::sleep(ATTACH_INTERVAL.min(limit)),
        }
    }
}

fn lock<I>(io: &Mutex<I>) -> io::Result<MutexGuard<'_, I>> {
    io.lock().map_err(|_| io::Error::other("RTT 锁已污染"))
}

pub(super) fn split<I: RttIo>(io: I) -> (RttRead<I>, RttWrite<I>) {
    let io = Arc::new(Mutex::new(io));
    let (pacer, open) = Pacer::new(
        WRITE_STALL,
        "RTT down 缓冲区持续已满，目标程序可能没有读取该通道",
    );
    let writing = Arc::new(AtomicBool::new(false));
    (
        RttRead {
            io: io.clone(),
            writing: writing.clone(),
            notice: None,
            restarted: false,
            _open: open,
        },
        RttWrite { io, writing, pacer },
    )
}

pub(super) struct RttRead<I> {
    io: Arc<Mutex<I>>,
    /// 写端在等锁。锁不保证公平：数据源源不断时读端放锁即又取得，敲的键要等上近一秒才发出
    writing: Arc<AtomicBool>,
    notice: Option<String>,
    restarted: bool,
    _open: CloseOnDrop,
}

impl<I: RttIo> TransportRead for RttRead<I> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.writing.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let n = {
            let mut io = lock(&self.io)?;
            let n = io.read_up(buf)?;
            self.restarted |= io.take_restarted();
            if io.notice() != self.notice.as_deref() {
                self.notice = io.notice().map(Into::into);
            }
            n
        };
        if n == 0 {
            std::thread::sleep(IDLE_SLEEP);
        }
        Ok(n)
    }

    fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    fn take_restarted(&mut self) -> bool {
        std::mem::take(&mut self.restarted)
    }
}

pub(super) struct RttWrite<I> {
    io: Arc<Mutex<I>>,
    writing: Arc<AtomicBool>,
    pacer: Pacer,
}

impl<I: RttIo> TransportWrite for RttWrite<I> {
    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.pacer.set_cancel(cancel);
    }

    /// 按实际写入量续写直至全部写出；缓冲区满则等目标取走，长时间毫无进展才报错。
    /// 报错只影响这次发送，不算掉线：目标不读 down 通道时，打印输出仍应继续显示。
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let (io, writing) = (&self.io, &self.writing);
        self.pacer
            .run(data.len(), |at| {
                writing.store(true, Ordering::Relaxed);
                let guard = lock(io);
                writing.store(false, Ordering::Relaxed);
                let n = guard?.write_down(&data[at..])?;
                if n == 0 {
                    std::thread::sleep(IDLE_SLEEP);
                }
                Ok(n)
            })
            .map_err(|e| e.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    /// 容量有限的假目标：down 环形缓冲只装 `cap` 字节，每次 `read_up` 时「目标」取走 `drain` 字节
    #[derive(Default)]
    struct Fake {
        cap: usize,
        drain: usize,
        down: VecDeque<u8>,
        consumed: Arc<Mutex<Vec<u8>>>,
        up: VecDeque<io::Result<Vec<u8>>>,
    }

    impl RttIo for Fake {
        fn read_up(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.drain.min(self.down.len());
            self.consumed.lock().unwrap().extend(self.down.drain(..n));
            match self.up.pop_front() {
                Some(Ok(d)) => {
                    buf[..d.len()].copy_from_slice(&d);
                    Ok(d.len())
                }
                Some(Err(e)) => Err(e),
                None => Ok(0),
            }
        }
        fn write_down(&mut self, data: &[u8]) -> io::Result<usize> {
            let n = (self.cap - self.down.len()).min(data.len());
            self.down.extend(&data[..n]);
            Ok(n)
        }
    }

    /// 数据远大于 down 缓冲：必须按实际写入量续写，内容不丢不重；
    /// 而腾空间靠读端推进 —— 写端若持锁等待，这里会直接超时。
    #[test]
    fn write_continues_after_partial_writes_while_reader_runs() {
        let consumed = Arc::new(Mutex::new(Vec::new()));
        let (mut r, mut w) = split(Fake {
            cap: 15,
            drain: 7,
            consumed: consumed.clone(),
            ..Default::default()
        });
        let data: Vec<u8> = (0..500u32).map(|i| i as u8).collect();
        let stop = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let _ = r.read(&mut [0; 8]);
                }
            });
            let res = w.write_all(&data);
            while consumed.lock().unwrap().len() < data.len() && res.is_ok() {
                std::thread::sleep(IDLE_SLEEP);
            }
            stop.store(true, Ordering::Relaxed);
            res.unwrap();
        });
        assert_eq!(*consumed.lock().unwrap(), data);
    }

    #[test]
    fn full_buffer_times_out_with_progress_and_keeps_link() {
        let (mut r, mut w) = split(Fake {
            cap: 4,
            ..Default::default()
        });
        w.pacer.set_limit(Duration::from_millis(40));
        let e = w.write_all(b"abcdefgh").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
        assert!(e.to_string().contains("4/8"), "{e}");
        assert_eq!(r.read(&mut [0; 8]).unwrap(), 0, "读端不受影响");
        w.pacer.set_limit(Duration::from_secs(60));
        assert!(w.write_all(b"i").is_err(), "已知缓冲区满时应快速失败");
        r.io.lock().unwrap().down.clear();
        w.write_all(b"j").expect("目标恢复读取后即可继续");
    }

    #[test]
    fn dropping_reader_aborts_waiting_write() {
        let (r, mut w) = split(Fake::default());
        w.pacer.set_limit(Duration::from_secs(60));
        let t = std::thread::spawn(move || w.write_all(b"x"));
        std::thread::sleep(Duration::from_millis(20));
        drop(r);
        assert_eq!(
            t.join().unwrap().unwrap_err().kind(),
            ErrorKind::NotConnected
        );
    }

    #[test]
    fn read_passes_data_and_errors_through() {
        let (mut r, _w) = split(Fake {
            up: [Ok(b"log".to_vec()), Err(io::Error::other("探针已拔出"))].into(),
            ..Default::default()
        });
        let mut b = [0; 8];
        assert_eq!(r.read(&mut b).unwrap(), 3);
        assert_eq!(&b[..3], b"log");
        assert!(r.read(&mut b).unwrap_err().to_string().contains("探针"));
        assert_eq!(r.read(&mut b).unwrap(), 0);
    }

    #[test]
    fn attach_waits_for_late_control_block() {
        let go = AtomicBool::new(false);
        let mut n = 0;
        let got = attach_with_retry(Duration::from_secs(10), &go, || {
            n += 1;
            if n < 3 {
                Err(AttachError::NotReady("未找到".into()))
            } else {
                Ok(n)
            }
        });
        assert_eq!(got.unwrap(), 3);
    }

    #[test]
    fn attach_stops_on_timeout_fatal_and_cancel() {
        let mut n = 0;
        let mut never = || -> Result<(), _> {
            n += 1;
            Err(AttachError::NotReady("未找到控制块".into()))
        };
        let no = AtomicBool::new(false);
        let e = attach_with_retry(Duration::ZERO, &no, &mut never).unwrap_err();
        assert!(e.to_string().contains("未找到控制块"), "{e}");
        let yes = AtomicBool::new(true);
        let e = attach_with_retry(Duration::from_secs(9), &yes, &mut never).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Interrupted);
        assert_eq!(n, 1, "限时为 0 也要试一次；已取消则一次都不试");

        // 等待途中取消
        let cancel = AtomicBool::new(false);
        let e = attach_with_retry(Duration::from_secs(60), &cancel, || -> Result<(), _> {
            cancel.store(true, Ordering::Relaxed);
            Err(AttachError::NotReady(String::new()))
        });
        assert_eq!(e.unwrap_err().kind(), ErrorKind::Interrupted);

        let mut n = 0;
        let e = attach_with_retry(Duration::from_secs(60), &no, || -> Result<(), _> {
            n += 1;
            Err(AttachError::Fatal("多个控制块".into()))
        });
        assert!(e.is_err() && n == 1, "不可恢复的错误不重试");
    }
}
