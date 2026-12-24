//! Telnet 传输：协议解析在 [`maxcom_core::telnet`]，这里只负责把它接到 TCP 上。
//!
//! 读写各用 TCP 的一半，互不等待。唯一的交叉点是协商应答：它由读端产生、却要从写端发出，
//! 而写端可能正被大块数据占着。若读端排队等写锁，就会「对端等我们收、我们等对端收」互相卡死，
//! 所以应答先入队，谁拿得到写锁谁顺手发掉，读端任何时候都不等。
//!
//! 锁顺序：`tx` → `proto`。`proto` 只在内存运算期间持有。

use super::net::{self, StreamRead, StreamWrite};
use super::{ConnPair, TransportRead, TransportWrite};
use maxcom_core::telnet::TelnetCodec;
use std::io;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

struct Proto {
    codec: TelnetCodec,
    /// 待发的协商应答（完整报文或其尚未发出的后半段）。必须先于任何后续用户数据发出。
    replies: Vec<u8>,
}

struct Shared {
    proto: Mutex<Proto>,
    tx: Mutex<StreamWrite>,
}

fn lock<T>(m: &Mutex<T>) -> io::Result<MutexGuard<'_, T>> {
    m.lock().map_err(|_| io::Error::other("telnet 锁已污染"))
}

impl Shared {
    /// 尽力发出排队的应答，绝不等待；没发完的留在队列里，等下一个读节拍或下一次发送。
    fn flush_replies(&self) -> io::Result<()> {
        if lock(&self.proto)?.replies.is_empty() {
            return Ok(());
        }
        let mut tx = match self.tx.try_lock() {
            Ok(g) => g,
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Poisoned(_)) => return Err(io::Error::other("telnet 锁已污染")),
        };
        let mut p = lock(&self.proto)?;
        let n = tx.write_available(&p.replies)?;
        p.replies.drain(..n);
        Ok(())
    }
}

pub fn open(
    host: &str,
    port: u16,
    cols: Option<u16>,
    rows: Option<u16>,
    cancel: &AtomicBool,
) -> io::Result<ConnPair> {
    let (stream, tx) = net::connect_tcp(host, port, cancel)?;
    let shared = Arc::new(Shared {
        proto: Mutex::new(Proto {
            codec: TelnetCodec::new(cols.unwrap_or(80), rows.unwrap_or(24)),
            replies: Vec::new(),
        }),
        tx: Mutex::new(tx),
    });
    Ok(ConnPair {
        read: Box::new(TelnetRead {
            stream,
            shared: shared.clone(),
            pending: Vec::new(),
            pos: 0,
        }),
        write: Box::new(TelnetWrite { shared }),
        label: format!("Telnet {}", net::display_addr(host, port)),
    })
}

struct TelnetRead {
    stream: StreamRead,
    shared: Arc<Shared>,
    /// 已解码、尚未交给上层的数据
    pending: Vec<u8>,
    pos: usize,
}

impl TransportRead for TelnetRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.pending.len() {
            self.pending.clear();
            self.pos = 0;
            // 应答写失败不在这里报：读端可能还有对端关闭前发来的数据没取完，
            // 掉线统一由下面的 read 判定。
            let _ = self.shared.flush_replies();
            let mut raw = [0u8; 4096];
            let n = self.stream.read(&mut raw)?;
            {
                let mut p = lock(&self.shared.proto)?;
                let Proto { codec, replies } = &mut *p;
                codec.decode(&raw[..n], &mut self.pending, replies);
            }
            let _ = self.shared.flush_replies();
        }
        let n = (self.pending.len() - self.pos).min(buf.len());
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct TelnetWrite {
    shared: Arc<Shared>,
}

impl TransportWrite for TelnetWrite {
    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        if let Ok(mut tx) = self.shared.tx.lock() {
            tx.set_cancel(cancel);
        }
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let mut tx = lock(&self.shared.tx)?;
        // 取应答与编码放在同一临界区：保证「WILL BINARY」这类应答一定先于按新模式编码的数据
        let (wire, queued) = {
            let mut p = lock(&self.shared.proto)?;
            let mut wire = std::mem::take(&mut p.replies);
            let queued = wire.len();
            p.codec.encode(data, &mut wire);
            (wire, queued)
        };
        tx.write_tracked(&wire).map_err(|e| {
            // 一个字节都没发出去 → 流完好、链路保留，应答不能跟着丢
            if e.written == 0 {
                if let Ok(mut p) = self.shared.proto.lock() {
                    let newer = std::mem::replace(&mut p.replies, wire[..queued].to_vec());
                    p.replies.extend(newer);
                }
            }
            e.source
        })
    }

    fn resize_pty(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        {
            let mut p = lock(&self.shared.proto)?;
            let Proto { codec, replies } = &mut *p;
            codec.resize(cols, rows, replies);
        }
        self.shared.flush_replies()
    }
}
