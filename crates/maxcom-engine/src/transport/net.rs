//! TCP / Telnet 共用的网络底座：限时可取消的建连、读写两半；地址解析也供 UDP 使用。
//!
//! 为什么用 tokio 的非阻塞 socket，而不是 std 的 `set_write_timeout`：
//! std 的写超时在 Windows 上走 `SO_SNDTIMEO`，超时后「到底发出去多少」是未定义的，
//! 而写到一半必须知道确切字节数才能判断链路还能不能用。非阻塞写每次都返回准确的计数，
//! 顺带让建连可以随时放弃。对外仍是同步接口（与 SSH 传输同样的收敛方式）。

use super::pace::{CloseOnDrop, Pacer, WriteError, POLL, STALL_LIMIT};
use super::{TransportRead, TransportWrite};
use std::future::Future;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{lookup_host, TcpStream};
use tokio::runtime::Runtime;
use tokio::time::timeout;

/// 读端空闲节拍：会话读循环靠它检查停止标志
pub(super) const READ_TICK: Duration = Duration::from_millis(50);
/// 单个地址的建连上限。系统默认要重试两分多钟，设备没开机时等于卡死。
const CONNECT_PER_ADDR: Duration = Duration::from_secs(5);
/// 解析 + 逐个地址尝试的总上限
const CONNECT_TOTAL: Duration = Duration::from_secs(15);
/// 单次交给内核的上限。Windows 的非阻塞 send 只要还有一点空间就会整块照单全收，
/// 几十 MB 会瞬间「写完」，停收检测与已发计数都成了摆设。
const WRITE_CHUNK: usize = 64 * 1024;

/// 全部 TCP 连接共用一个单线程 runtime，仅用来驱动 IO 事件与定时器。
fn runtime() -> io::Result<&'static Runtime> {
    static RT: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("net-io")
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| io::Error::other(format!("网络运行时启动失败: {e}")))
}

pub(super) fn block_on<F: Future>(f: F) -> io::Result<F::Output> {
    Ok(runtime()?.block_on(f))
}

/// 限时执行 `fut`，期间 `cancel` 置位则尽快放弃。
///
/// 自动重连的建连跑在会话读线程里，而断开要 join 该线程 —— 不可取消的建连
/// 会让「断开」一直等到握手超时。
pub(super) async fn cancellable<T>(
    cancel: &AtomicBool,
    limit: Duration,
    timeout_msg: &str,
    fut: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    let start = Instant::now();
    let mut fut = pin!(fut);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(io::Error::new(ErrorKind::Interrupted, "连接已取消"));
        }
        let left = limit.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(io::Error::new(ErrorKind::TimedOut, timeout_msg));
        }
        if let Ok(r) = timeout(POLL.min(left), fut.as_mut()).await {
            return r;
        }
    }
}

/// 规整主机输入：去首尾空白；`[::1]` 这种带方括号的 IPv6 写法去掉括号
pub(super) fn normalize_host(host: &str) -> &str {
    let h = host.trim();
    h.strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(h)
}

/// `主机:端口` 展示串；IPv6 必须带方括号，否则与端口粘在一起无法分辨
pub(super) fn display_addr(host: &str, port: u16) -> String {
    let h = normalize_host(host);
    if h.contains(':') {
        format!("[{h}]:{port}")
    } else {
        format!("{h}:{port}")
    }
}

/// IPv4 优先（各族内保持解析器给出的顺序）。
///
/// 嵌入式设备几乎都只有 IPv4；`localhost` 常先解析出 `::1`，对 TCP 是白等一次拒绝，
/// 对 UDP 更糟 —— 它没有握手，选错地址族就是无声地发进黑洞。
fn prefer_ipv4(addrs: impl IntoIterator<Item = SocketAddr>) -> Vec<SocketAddr> {
    let mut v: Vec<SocketAddr> = Vec::new();
    for a in addrs {
        if !v.contains(&a) {
            v.push(a);
        }
    }
    v.sort_by_key(|a| a.is_ipv6());
    v
}

pub(super) async fn resolve(host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
    let h = normalize_host(host);
    let fail = |why: String| io::Error::other(format!("无法解析主机 \"{h}\": {why}"));
    let found = lookup_host((h, port))
        .await
        .map_err(|e| fail(e.to_string()))?;
    let addrs = prefer_ipv4(found);
    if addrs.is_empty() {
        return Err(fail("没有可用地址".into()));
    }
    Ok(addrs)
}

/// 依次尝试每个地址，第一个成功即用；全部失败时把每个地址的原因都带上。
async fn first_ok<T, F: Future<Output = io::Result<T>>>(
    addrs: &[SocketAddr],
    per_addr: Duration,
    mut connect: impl FnMut(SocketAddr) -> F,
) -> io::Result<T> {
    let mut kind = ErrorKind::Other;
    let mut why = Vec::new();
    for &a in addrs {
        match timeout(per_addr, connect(a)).await {
            Ok(Ok(s)) => return Ok(s),
            Ok(Err(e)) => {
                kind = e.kind();
                why.push(format!("{a}: {e}"));
            }
            Err(_) => {
                kind = ErrorKind::TimedOut;
                why.push(format!("{a}: 连接超时（{} 秒无应答）", per_addr.as_secs()));
            }
        }
    }
    Err(io::Error::new(kind, why.join("；")))
}

/// 逐个尝试地址，返回已设好选项的连接（TCP / Telnet / SSH 共用）
pub(super) async fn dial(addrs: &[SocketAddr]) -> io::Result<TcpStream> {
    let stream = first_ok(addrs, CONNECT_PER_ADDR, TcpStream::connect).await?;
    configure(stream)
}

/// 主动建连和接受连接使用相同的保活、超时与写入节奏。
pub(super) fn accepted(stream: std::net::TcpStream) -> io::Result<(StreamRead, StreamWrite)> {
    stream.set_nonblocking(true)?;
    let stream = block_on(async { TcpStream::from_std(stream) })??;
    Ok(split(configure(stream)?, STALL_LIMIT))
}

fn configure(stream: TcpStream) -> io::Result<TcpStream> {
    stream.set_nodelay(true)?;
    // 设备断电 / 拔网线时不会有 FIN，只收不发的会话会永远显示「已连接」。
    // 保活让内核在约半分钟内发现并报错，从而触发自动重连。设置失败不影响使用。
    let ka = socket2::TcpKeepalive::new()
        .with_time(Duration::from_secs(10))
        .with_interval(Duration::from_secs(3));
    let _ = socket2::SockRef::from(&stream).set_tcp_keepalive(&ka);
    Ok(stream)
}

/// 建立 TCP 连接并拆成互不阻塞的读写两半
pub(super) fn connect_tcp(
    host: &str,
    port: u16,
    cancel: &AtomicBool,
) -> io::Result<(StreamRead, StreamWrite)> {
    block_on(cancellable(cancel, CONNECT_TOTAL, "连接超时", async move {
        let addrs = resolve(host, port).await?;
        Ok(split(dial(&addrs).await?, STALL_LIMIT))
    }))?
}

fn split(stream: TcpStream, limit: Duration) -> (StreamRead, StreamWrite) {
    let (r, w) = stream.into_split();
    let (pacer, open) = Pacer::new(limit, "对端未接收数据");
    let broken = Arc::new(AtomicBool::new(false));
    (
        StreamRead {
            half: r,
            broken: broken.clone(),
            _open: open,
        },
        StreamWrite {
            half: w,
            broken,
            pacer,
        },
    )
}

pub(super) struct StreamRead {
    half: OwnedReadHalf,
    /// 写到一半时对端停收：流已残缺，读端据此报掉线，由会话重建连接
    broken: Arc<AtomicBool>,
    _open: CloseOnDrop,
}

impl TransportRead for StreamRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + READ_TICK;
        loop {
            if self.broken.load(Ordering::Relaxed) {
                return Err(io::Error::new(
                    ErrorKind::TimedOut,
                    "对端停止接收，数据只发出一部分，链路已不可用",
                ));
            }
            match self.half.try_read(buf) {
                Ok(0) => return Err(io::Error::new(ErrorKind::UnexpectedEof, "对端已关闭连接")),
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(0); // 空闲节拍
            }
            if let Ok(r) = block_on(async { timeout(left, self.half.readable()).await })? {
                r?;
            }
        }
    }
}

pub(super) struct StreamWrite {
    half: OwnedWriteHalf,
    broken: Arc<AtomicBool>,
    pacer: Pacer,
}

impl StreamWrite {
    /// 写完 `data`。节奏与放弃条件见 [`super::pace`]。
    ///
    /// 写到一半超时**不重试也不假装成功**：重发会让对端看到重复数据，
    /// 所以把链路标记为不可用，交给会话按掉线处理。
    pub fn write_tracked(&mut self, data: &[u8]) -> Result<(), WriteError> {
        let half = &self.half;
        let res = self.pacer.run(data.len(), |at| {
            match try_chunk(half, &data[at..]) {
                Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                r => return r,
            }
            // 等可写只为省下空转；等满一拍也回去再试一次，见 try_chunk
            if let Ok(r) = block_on(async { timeout(POLL, half.writable()).await })? {
                r?;
            }
            Ok(0)
        });
        if let Err(e) = &res {
            if e.source.kind() == ErrorKind::TimedOut && e.written > 0 {
                self.broken.store(true, Ordering::Relaxed);
            }
        }
        res
    }

    /// 能写多少写多少，绝不等待；返回写出的字节数
    pub fn write_available(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut written = 0;
        while written < data.len() {
            match try_chunk(&self.half, &data[written..]) {
                Ok(0) => break,
                Ok(n) => written += n,
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(written)
    }
}

/// 非阻塞写一块。
///
/// tokio 在一次 WouldBlock 之后只认内核的「可写」事件，而 Linux 要等发送缓冲空出三分之一
/// （自动调大后是上 MB）才报：对端慢慢收着，这里却看不到任何进展。所以再直接问一次内核。
fn try_chunk(half: &OwnedWriteHalf, data: &[u8]) -> io::Result<usize> {
    let data = &data[..data.len().min(WRITE_CHUNK)];
    match half.try_write(data) {
        Err(e) if e.kind() == ErrorKind::WouldBlock => {
            // 与 std 一致：对端已关闭时返回错误，而不是给进程发 SIGPIPE
            #[cfg(any(target_os = "linux", target_os = "android"))]
            const FLAGS: i32 = libc::MSG_NOSIGNAL;
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            const FLAGS: i32 = 0;
            let stream: &TcpStream = half.as_ref();
            socket2::SockRef::from(stream).send_with_flags(data, FLAGS)
        }
        r => r,
    }
}

impl TransportWrite for StreamWrite {
    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.pacer.set_cancel(cancel);
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.write_tracked(data).map_err(|e| e.source)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;

    fn a(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    #[test]
    fn host_forms() {
        for (raw, host, shown) in [
            ("::1", "::1", "[::1]:23"),
            (" [fe80::1%3] ", "fe80::1%3", "[fe80::1%3]:23"),
            (" 10.0.0.2 ", "10.0.0.2", "10.0.0.2:23"),
            ("dev.local", "dev.local", "dev.local:23"),
        ] {
            assert_eq!(normalize_host(raw), host);
            assert_eq!(display_addr(raw, 23), shown);
        }
    }

    /// 字面量解析不依赖系统是否启用 IPv6
    #[test]
    fn resolves_literals_and_sorts_ipv4_first() {
        for h in ["::1", "[::1]"] {
            assert_eq!(block_on(resolve(h, 7)).unwrap().unwrap(), [a("[::1]:7")]);
        }
        let mixed = [a("[::1]:7"), a("1.1.1.1:7"), a("[::2]:7"), a("1.1.1.1:7")];
        assert_eq!(
            prefer_ipv4(mixed),
            [a("1.1.1.1:7"), a("[::1]:7"), a("[::2]:7")]
        );
        let e = block_on(resolve("no such host", 7)).unwrap().unwrap_err();
        assert!(e.to_string().contains("no such host"), "{e}");
    }

    /// 前面的地址拒绝 / 无应答都不该妨碍后面的；全失败时每个地址的原因都要在。
    #[test]
    fn tries_every_address_with_its_own_timeout() {
        let addrs = [a("1.1.1.1:1"), a("2.2.2.2:2"), a("3.3.3.3:3")];
        let short = Duration::from_millis(30);
        let dial = |ok: u16| {
            move |s: SocketAddr| async move {
                match s.port() {
                    p if p == ok => Ok(p),
                    1 => Err(ErrorKind::ConnectionRefused.into()),
                    _ => std::future::pending().await,
                }
            }
        };
        let got = block_on(async { first_ok(&addrs, short, dial(3)).await });
        assert_eq!(got.unwrap().unwrap(), 3);
        let e = block_on(async { first_ok(&addrs, short, dial(99)).await })
            .unwrap()
            .unwrap_err();
        let msg = e.to_string();
        assert!(addrs.iter().all(|x| msg.contains(&x.to_string())), "{msg}");
        assert_eq!(e.kind(), ErrorKind::TimedOut);
    }

    #[test]
    fn hanging_connect_obeys_cancel_and_total_limit() {
        let never = || std::future::pending::<io::Result<()>>();
        let cancel = AtomicBool::new(false);
        let t = Instant::now();
        let e = block_on(cancellable(&cancel, POLL, "超时", never()))
            .unwrap()
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);

        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(60));
                cancel.store(true, Ordering::Relaxed);
            });
            let e = block_on(cancellable(&cancel, CONNECT_TOTAL, "超时", never()))
                .unwrap()
                .unwrap_err();
            assert_eq!(e.kind(), ErrorKind::Interrupted);
        });
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    fn pair(stall: Duration) -> (StreamRead, StreamWrite, std::net::TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let s = block_on(TcpStream::connect(addr)).unwrap().unwrap();
        let (r, w) = split(s, stall);
        (r, w, l.accept().unwrap().0)
    }

    /// 对端停收：限时报错、报告确切进度；对端实际收到的正是前 `written` 字节，
    /// 且读端随即报掉线（而不是让用户在残缺的流上继续发）。
    #[test]
    fn stalled_write_reports_exact_progress_and_breaks_link() {
        let (mut r, mut w, mut peer) = pair(Duration::from_millis(200));
        assert_eq!(r.read(&mut [0; 8]).unwrap(), 0, "空闲节拍");
        let data: Vec<u8> = (0..32u32 << 20).map(|i| (i % 251) as u8).collect();
        let e = w.write_tracked(&data).unwrap_err();
        assert_eq!(e.source.kind(), ErrorKind::TimedOut);
        assert!(e.written > 0 && e.written < data.len());
        assert!(r.read(&mut [0; 8]).is_err(), "残缺的流必须按掉线处理");
        drop((r, w));
        let mut got = Vec::new();
        peer.read_to_end(&mut got).unwrap();
        assert!(got == data[..e.written], "进度与对端实收不符");
    }

    /// 一个字节都没发出去时流未受损：报错但链路保留，对端恢复后可继续。
    #[test]
    fn stall_without_progress_keeps_link() {
        let (mut r, mut w, mut peer) = pair(Duration::from_millis(100));
        // 填满两端缓冲（等到连续一段时间写不进为止，避开内核还在搬运的窗口）
        let chunk = vec![1u8; 1 << 20];
        let mut idle = 0;
        while idle < 10 {
            if w.write_available(&chunk).unwrap() > 0 {
                idle = 0;
            } else {
                idle += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let e = w.write_tracked(b"x").unwrap_err();
        assert_eq!(e.written, 0);
        assert_eq!(r.read(&mut [0; 8]).unwrap(), 0, "链路应保留");
        let t = std::thread::spawn(move || {
            let mut last = 0;
            let mut buf = vec![0u8; 1 << 16];
            while let Ok(n @ 1..) = peer.read(&mut buf) {
                last = buf[n - 1];
            }
            last
        });
        while w.write_all(b"z").is_err() {} // 对端恢复读取后即可继续
        drop((r, w));
        assert_eq!(t.join().unwrap(), b'z');
    }

    /// 对端匀速慢收：每拍都有进展就不能超时，哪怕内核迟迟不报「可写」。
    /// 时间按比例缩小（时限 0.5 秒、对端约 0.8 MB/s）；真实时长的版本见
    /// `tests/transports_loopback.rs` 的 `tcp_steady_slow_reader_is_not_a_stall`。
    #[test]
    fn steady_slow_reader_is_progress() {
        let (_r, mut w, mut peer) = pair(Duration::from_millis(500));
        // 不 join：剩下几 MB 要慢慢读完，与断言无关
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            while matches!(peer.read(&mut buf), Ok(1..)) {
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        // 先瞬间灌满两端缓冲，再写一截：这一截全靠对端慢慢腾出来
        while w.write_available(&[0; WRITE_CHUNK]).unwrap() > 0 {}
        w.write_tracked(&vec![0u8; 1 << 20]).expect("对端一直在收");
    }

    #[test]
    fn dropping_reader_aborts_blocked_write() {
        let (r, mut w, _peer) = pair(Duration::from_secs(60));
        let t = std::thread::spawn(move || w.write_all(&vec![0u8; 32 << 20]));
        std::thread::sleep(Duration::from_millis(100));
        drop(r);
        let t0 = Instant::now();
        assert!(t.join().unwrap().is_err());
        assert!(t0.elapsed() < Duration::from_secs(1));
    }
}
