//! 网络传输回环测试：TCP / UDP / Telnet 经 [`SessionManager`] 的真实链路。
//!
//! 与 `session_loopback.rs` 的分工：那边盯会话编排（日志/过滤/重连阶段），这里盯传输本身 ——
//! 数据完整性、对端关闭/复位/不收/未启动、地址族、断开是否及时。全部绑 0 端口、
//! 不依赖外部程序；等待都用「条件 + 上限」，不用固定睡眠推断时序。

use maxcom_engine::session::SessionManager;
use maxcom_engine::session::{ConnPhase, ConnState, LogEntryDto, SendPayload, SessionEvents};
use maxcom_engine::transport::ConnConfig;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Recorder {
    raw: Mutex<Vec<u8>>,
    states: Mutex<Vec<ConnState>>,
}

impl SessionEvents for Recorder {
    fn raw(&self, data: &[u8]) {
        self.raw.lock().unwrap().extend_from_slice(data);
    }
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, s: &ConnState) {
        self.states.lock().unwrap().push(s.clone());
    }
}

impl Recorder {
    fn raw_len(&self) -> usize {
        self.raw.lock().unwrap().len()
    }
    fn take_raw(&self) -> Vec<u8> {
        std::mem::take(&mut *self.raw.lock().unwrap())
    }
    /// 是否出现过「非已连接」的状态 —— 用来断言链路从未掉过
    fn ever_down(&self) -> bool {
        self.states.lock().unwrap().iter().any(|s| !s.connected)
    }
    fn connected_count(&self) -> usize {
        let g = self.states.lock().unwrap();
        g.iter().filter(|s| s.connected).count()
    }
}

fn session() -> (Arc<Recorder>, Arc<SessionManager>) {
    let rec = Arc::new(Recorder::default());
    let mgr = Arc::new(SessionManager::new(rec.clone()));
    mgr.set_reconnect_delay_ms(20);
    (rec, mgr)
}

fn wait_until<F: Fn() -> bool>(cond: F, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if cond() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    cond()
}

fn tcp(host: &str, port: u16) -> ConnConfig {
    ConnConfig::TcpClient {
        host: host.into(),
        port,
    }
}

fn udp(host: &str, port: u16) -> ConnConfig {
    ConnConfig::UdpClient {
        host: host.into(),
        port,
    }
}

fn send(mgr: &SessionManager, data: &[u8]) -> Result<usize, String> {
    use std::fmt::Write as _;
    let mut hex = String::with_capacity(data.len() * 2);
    for b in data {
        let _ = write!(hex, "{b:02X}");
    }
    mgr.send(&SendPayload {
        text: None,
        hex: Some(hex),
        newline: "none".into(),
        echo: false,
    })
}

/// 含全部字节值、周期与 2 的幂互质的测试数据：错位 / 重复 / 丢块都会被比较抓出来
fn pattern(n: usize) -> Vec<u8> {
    let mut x = 0x2545_F491u32;
    (0..n)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x >> 11) as u8
        })
        .collect()
}

/// 不打印整段内容的相等断言（1 MiB 的 assert_eq 输出没法看）
fn assert_same(got: &[u8], want: &[u8], what: &str) {
    assert_eq!(got.len(), want.len(), "{what}: 长度不符");
    if let Some(i) = (0..want.len()).find(|&i| got[i] != want[i]) {
        panic!("{what}: 第 {i} 字节不符 {:02X} != {:02X}", got[i], want[i]);
    }
}

/// 逐连接交给 `f` 处理的 TCP 服务端
fn tcp_server(host: &str, f: impl Fn(usize, TcpStream) + Send + 'static) -> Option<u16> {
    let listener = TcpListener::bind((host, 0)).ok()?;
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (i, s) in listener.incoming().flatten().enumerate() {
            f(i, s);
        }
    });
    Some(port)
}

fn echo(mut s: TcpStream) {
    let mut buf = [0u8; 16 * 1024];
    while let Ok(n) = s.read(&mut buf) {
        if n == 0 || s.write_all(&buf[..n]).is_err() {
            break;
        }
    }
}

/// 重新绑定刚释放的端口（TIME_WAIT / 句柄尚未完全释放时短暂重试）
fn rebind_tcp(addr: SocketAddr) -> TcpListener {
    let t0 = Instant::now();
    loop {
        match TcpListener::bind(addr) {
            Ok(l) => return l,
            Err(e) if t0.elapsed() > 3 * SEC => panic!("端口无法重新绑定: {e}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

// ───────────────────────── TCP ─────────────────────────

/// 单次发送 2 MiB、对端边收边回：双向都不得丢、重、乱。
#[test]
fn tcp_large_payload_roundtrip_is_intact() {
    let port = tcp_server("127.0.0.1", |_, s| echo(s)).unwrap();
    let (rec, mgr) = session();
    mgr.connect(tcp("127.0.0.1", port)).unwrap();
    let data = pattern(2 << 20);
    assert_eq!(send(&mgr, &data).unwrap(), data.len());
    wait_until(|| rec.raw_len() >= data.len(), 10 * SEC);
    assert_same(&rec.take_raw(), &data, "TCP 回显");
    assert_eq!(mgr.stats().tx_bytes, data.len() as u64);
    mgr.disconnect();
}

/// IPv6 字面量（带或不带方括号）与主机名都要能连。
#[test]
fn tcp_accepts_ipv6_literals_and_hostnames() {
    let v4 = tcp_server("127.0.0.1", |_, s| echo(s)).unwrap();
    let mut cases = vec![("localhost", v4), (" 127.0.0.1 ", v4)];
    if let Some(v6) = tcp_server("::1", |_, s| echo(s)) {
        cases.push(("::1", v6));
        cases.push(("[::1]", v6));
    }
    for (host, port) in cases {
        let (rec, mgr) = session();
        mgr.connect(tcp(host, port))
            .unwrap_or_else(|e| panic!("{host:?} 连不上: {e}"));
        send(&mgr, b"hi").unwrap();
        assert!(
            wait_until(|| rec.raw_len() == 2, 3 * SEC),
            "{host:?} 无回显"
        );
        mgr.disconnect();
    }
}

/// 对端发完即关：关闭前的数据必须先全部交付，再报掉线；服务端重启后自动连回并可继续收发。
#[test]
fn tcp_peer_close_delivers_tail_then_reconnects_after_restart() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let tail = pattern(300_000);
    let tail2 = tail.clone();
    let srv = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.write_all(&tail2).unwrap();
        // 连同监听口一起释放：此后到重启前，重连都会被拒绝
    });
    let (rec, mgr) = session();
    mgr.connect(tcp("127.0.0.1", addr.port())).unwrap();
    srv.join().unwrap();
    assert!(
        wait_until(
            || mgr.conn_state().phase == ConnPhase::Reconnecting,
            3 * SEC
        ),
        "对端关闭未被识别"
    );
    assert_same(&rec.take_raw(), &tail, "关闭前的数据");

    let listener = rebind_tcp(addr);
    std::thread::spawn(move || echo(listener.accept().unwrap().0));
    assert!(
        wait_until(|| mgr.conn_state().phase == ConnPhase::Connected, 10 * SEC),
        "服务端重启后未自动连回"
    );
    send(&mgr, b"again").unwrap();
    assert!(wait_until(|| rec.raw_len() == 5, 3 * SEC));
    assert_eq!(rec.take_raw(), b"again");
    mgr.disconnect();
}

/// 对端复位（留着未读数据直接关 → RST）：按掉线处理，不残留、不卡住。
#[test]
fn tcp_reset_ends_session_when_reconnect_is_off() {
    let port = tcp_server("127.0.0.1", |_, s| {
        // 等到确有数据到达但不读走它，再关闭 → 内核发 RST
        let mut b = [0u8; 1];
        let _ = s.peek(&mut b);
    })
    .unwrap();
    let (_rec, mgr) = session();
    mgr.set_auto_reconnect(false);
    mgr.connect(tcp("127.0.0.1", port)).unwrap();
    let _ = send(&mgr, b"unread");
    assert!(wait_until(|| !mgr.is_connected(), 3 * SEC), "复位未被识别");
    assert!(send(&mgr, b"x").is_err());
    mgr.disconnect();
}

/// 对端不收：写入会堵住。堵住期间状态查询与断开必须照常及时返回，且被堵的发送以错误结束。
///
/// 为什么要紧：前端的发送/状态查询与「断开」按钮共用同一个会话对象，
/// 任何一处握着锁等对端，用户就再也点不动断开。
#[test]
fn tcp_blocked_write_does_not_block_state_or_disconnect() {
    let hold = Arc::new(AtomicBool::new(true));
    let hold2 = hold.clone();
    let (started_tx, started_rx) = mpsc::channel();
    let port = tcp_server("127.0.0.1", move |_, s| {
        let _ = s.peek(&mut [0u8; 1]);
        let _ = started_tx.send(());
        while hold2.load(Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(s);
    })
    .unwrap();
    let (_rec, mgr) = session();
    mgr.connect(tcp("127.0.0.1", port)).unwrap();

    let m = mgr.clone();
    let (tx, rx) = mpsc::channel();
    let payload = SendPayload {
        text: Some("U".repeat(32 << 20)), // 远大于两端内核缓冲
        hex: None,
        newline: "none".into(),
        echo: false,
    };
    std::thread::spawn(move || {
        let _ = tx.send(m.send(&payload));
    });
    started_rx.recv_timeout(5 * SEC).expect("发送未开始");
    assert!(
        rx.recv_timeout(Duration::from_millis(300)).is_err(),
        "前提不成立：发送没有堵住"
    );

    let m = mgr.clone();
    let (dtx, drx) = mpsc::channel();
    std::thread::spawn(move || {
        let t = Instant::now();
        let connected = m.conn_state().connected;
        let query = t.elapsed();
        let t = Instant::now();
        m.disconnect();
        let _ = dtx.send((connected, query, t.elapsed()));
    });
    let res = drx.recv_timeout(3 * SEC);
    let sent = rx.recv_timeout(2 * SEC);
    hold.store(false, Ordering::Relaxed); // 先放开服务端再断言，失败时不留死锁线程
    let (connected, query, dis) = res.expect("写入堵住时 disconnect 也被堵住");
    assert!(connected);
    assert!(query < SEC / 2, "状态查询等了 {query:?}");
    assert!(dis < SEC, "断开等了 {dis:?}");
    assert!(sent.expect("断开后被堵的发送仍未返回").is_err());
}

/// 对端一直在读、只是很慢（1 KB/s 的串口服务器，两端默认缓冲）：不能判成「不收」。
/// 真实时长（接收窗口可以关上 5 秒以上），故不进常规测试：
/// `cargo test -p maxcom-engine --test transports_loopback -- --ignored`
#[test]
#[ignore = "耗时约 25 秒"]
fn tcp_steady_slow_reader_is_not_a_stall() {
    let handles: Vec<_> = [1_000usize, 11_500, 50_000]
        .into_iter()
        .map(|rate| {
            std::thread::spawn(move || {
                let port = tcp_server("127.0.0.1", move |_, mut s| {
                    let mut buf = vec![0u8; rate / 50];
                    while matches!(s.read(&mut buf), Ok(1..)) {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                })
                .unwrap();
                let (rec, mgr) = session();
                mgr.connect(tcp("127.0.0.1", port)).unwrap();
                let m = mgr.clone();
                let (tx, rx) = mpsc::channel();
                std::thread::spawn(move || {
                    // 与界面发文件相同的分块方式
                    while let Ok(n) = send(&m, &[0x55; 512]) {
                        let _ = tx.send(Ok(n));
                    }
                    let _ = tx.send(Err(()));
                });
                let t0 = Instant::now();
                while t0.elapsed() < 25 * SEC {
                    if let Ok(Err(())) = rx.recv_timeout(SEC) {
                        panic!("{rate} B/s：{:?} 后发送失败", t0.elapsed());
                    }
                }
                assert!(!rec.ever_down());
                mgr.disconnect();
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}

/// X/YMODEM 等应答时强制停止：立刻以统一标记返回，原会话恢复连接。
#[test]
fn modem_cancel_returns_and_restores_session() {
    use maxcom_engine::transport::ModemProtocol::{Xmodem, Ymodem, Zmodem};
    let file = std::env::temp_dir().join(format!("maxcom-modem-tcp-{}", std::process::id()));
    std::fs::write(&file, [0u8; 64]).unwrap();
    for proto in [Xmodem, Ymodem, Zmodem] {
        // 收下一切、从不应答
        let port = tcp_server("127.0.0.1", |_, mut s| {
            std::thread::spawn(move || while matches!(s.read(&mut [0u8; 64]), Ok(1..)) {});
        })
        .unwrap();
        let (_rec, mgr) = session();
        mgr.connect(tcp("127.0.0.1", port)).unwrap();
        let (tx, rx) = mpsc::channel();
        let (started_tx, started_rx) = mpsc::channel();
        let (m, path) = (mgr.clone(), file.to_string_lossy().into_owned());
        std::thread::spawn(move || {
            let _ = tx.send(m.modem_transfer(proto, path, |p| {
                if p.kind == "started" {
                    let _ = started_tx.send(());
                }
            }));
        });
        started_rx.recv_timeout(3 * SEC).expect("传输未开始");
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
        mgr.cancel_modem_transfer();
        let res = rx
            .recv_timeout(2 * SEC)
            .unwrap_or_else(|_| panic!("{proto:?} 取消后未返回"));
        assert_eq!(res.unwrap_err(), "cancelled", "{proto:?}");
        assert!(
            wait_until(|| mgr.conn_state().phase == ConnPhase::Connected, 3 * SEC),
            "{proto:?} 后会话未恢复"
        );
        mgr.disconnect();
    }
    let _ = std::fs::remove_file(file);
}

/// 重连阶段卡在建连里（SYN 无应答）时，断开也必须立即返回，而不是等到连接超时。
/// 用塞满 backlog 的监听口制造「无应答」；该手法只在 Linux 成立（Windows 会直接回 RST）。
#[cfg(target_os = "linux")]
#[test]
fn tcp_disconnect_is_prompt_while_reconnect_attempt_hangs() {
    use socket2::{Domain, Socket, Type};
    let sock = Socket::new(Domain::IPV4, Type::STREAM, None).unwrap();
    sock.bind(&"127.0.0.1:0".parse::<SocketAddr>().unwrap().into())
        .unwrap();
    sock.listen(0).unwrap();
    let listener: TcpListener = sock.into();
    let addr = listener.local_addr().unwrap();

    let (_rec, mgr) = session();
    mgr.connect(tcp("127.0.0.1", addr.port())).unwrap();
    let first = listener.accept().unwrap().0;
    // 占满已完成队列，此后新的 SYN 被静默丢弃
    let mut fill = Vec::new();
    while let Ok(s) = TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
        fill.push(s);
        assert!(fill.len() < 64, "backlog 塞不满");
    }
    drop(first);
    assert!(wait_until(
        || mgr.conn_state().phase == ConnPhase::Reconnecting,
        3 * SEC
    ));
    std::thread::sleep(Duration::from_millis(300)); // 越过退避，进入建连
    let t = Instant::now();
    mgr.disconnect();
    assert!(t.elapsed() < SEC, "断开等了 {:?}", t.elapsed());

    // 首次连接同理：取消后建连线程应很快退出
    mgr.begin_connect(tcp("127.0.0.1", addr.port())).unwrap();
    assert!(mgr.cancel_connect());
    assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);
}

/// 端口没人监听：给出失败，而不是停在连接中。
#[test]
fn tcp_refused_reports_failure() {
    let port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let (rec, mgr) = session();
    mgr.begin_connect(tcp("127.0.0.1", port)).unwrap();
    assert!(wait_until(
        || rec
            .states
            .lock()
            .unwrap()
            .iter()
            .any(|s| s.phase == ConnPhase::Failed && s.error.is_some()),
        5 * SEC
    ));
}

// ───────────────────────── UDP ─────────────────────────

fn udp_echo(sock: UdpSocket, stop: Arc<AtomicBool>) -> std::thread::JoinHandle<()> {
    sock.set_read_timeout(Some(Duration::from_millis(20)))
        .unwrap();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 65536];
        while !stop.load(Ordering::Relaxed) {
            if let Ok((n, from)) = sock.recv_from(&mut buf) {
                let _ = sock.send_to(&buf[..n], from);
            }
        }
    })
}

/// 大报文（远超会话 4096 字节读缓冲）不得截断；空报文不影响后续；逐包往返累计 1 MiB 以上。
#[test]
fn udp_large_and_empty_datagrams_are_intact() {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let srv = udp_echo(sock, stop.clone());
    let (rec, mgr) = session();
    mgr.connect(udp("127.0.0.1", port)).unwrap();

    // 逐包一问一答：UDP 不保证送达，并发灌包测到的只会是内核缓冲大小
    for size in [1usize, 4095, 4096, 4097, 9000, 0, 65507, 1472]
        .into_iter()
        .chain(std::iter::repeat_n(60_000, 18))
    {
        let data = pattern(size);
        send(&mgr, &data).unwrap();
        wait_until(|| rec.raw_len() >= size, 3 * SEC);
        assert_same(&rec.take_raw(), &data, "UDP 回显");
    }
    assert!(!rec.ever_down());
    mgr.disconnect();
    stop.store(true, Ordering::Relaxed);
    srv.join().unwrap();
}

/// 对端还没启动（端口不可达）→ 链路保持；对端启动 / 重启后同一会话直接恢复收发。
#[test]
fn udp_survives_unreachable_peer_and_restart() {
    let probe = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = probe.local_addr().unwrap();
    drop(probe);
    let (rec, mgr) = session();
    mgr.set_auto_reconnect(false); // 一旦误判掉线，会话就终结，断言才抓得住
    mgr.connect(udp("127.0.0.1", addr.port())).unwrap();

    for round in 0..2 {
        // 对端不在：每次发送都会引来 ICMP 端口不可达
        for _ in 0..5 {
            send(&mgr, b"nobody").unwrap();
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(80)); // 给读端时间收到错误
        assert!(mgr.is_connected(), "第 {round} 轮：ICMP 不可达被当成掉线");

        let t0 = Instant::now();
        let sock = loop {
            match UdpSocket::bind(addr) {
                Ok(s) => break s,
                Err(e) if t0.elapsed() > 3 * SEC => panic!("{e}"),
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let srv = udp_echo(sock, stop.clone());
        send(&mgr, b"hello").unwrap(); // 对端刚起来的第一包就要送到，不能被旧错误吃掉
        assert!(wait_until(|| rec.raw_len() == 5, 3 * SEC), "第 {round} 轮");
        assert_eq!(rec.take_raw(), b"hello");
        stop.store(true, Ordering::Relaxed);
        srv.join().unwrap();
    }
    assert!(!rec.ever_down());
    mgr.disconnect();
}

/// 超过单个报文上限：明确报错、一个字节都不发，链路照常可用。
#[test]
fn udp_oversized_send_is_a_clear_error() {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let srv = udp_echo(sock, stop.clone());
    let (rec, mgr) = session();
    mgr.connect(udp("127.0.0.1", port)).unwrap();
    let err = send(&mgr, &vec![1u8; 65508]).unwrap_err();
    assert!(err.contains("65507"), "错误未说明上限: {err}");
    send(&mgr, b"ok").unwrap();
    assert!(wait_until(|| rec.raw_len() == 2, 3 * SEC));
    assert!(!rec.ever_down());
    mgr.disconnect();
    stop.store(true, Ordering::Relaxed);
    srv.join().unwrap();
}

#[test]
fn udp_ipv6_loopback() {
    let Ok(sock) = UdpSocket::bind("[::1]:0") else {
        return; // 环境没有 IPv6
    };
    let port = sock.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let srv = udp_echo(sock, stop.clone());
    for host in ["::1", "[::1]"] {
        let (rec, mgr) = session();
        mgr.connect(udp(host, port)).unwrap();
        send(&mgr, b"v6").unwrap();
        assert!(wait_until(|| rec.raw_len() == 2, 3 * SEC), "{host}");
        mgr.disconnect();
    }
    stop.store(true, Ordering::Relaxed);
    srv.join().unwrap();
}

// ───────────────────────── Telnet ─────────────────────────

const IAC: u8 = 255;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

fn telnet(port: u16) -> ConnConfig {
    serde_json::from_value(
        serde_json::json!({ "type": "telnet", "host": "127.0.0.1", "port": port }),
    )
    .unwrap()
}

/// 读到 `want` 为止（协商应答逐字节核对用）
fn expect_bytes(s: &mut TcpStream, want: &[u8]) {
    s.set_read_timeout(Some(3 * SEC)).unwrap();
    let mut got = vec![0u8; want.len()];
    s.read_exact(&mut got)
        .unwrap_or_else(|e| panic!("等 {want:?} 时出错: {e}"));
    assert_eq!(got, want);
}

/// 服务端把协商与数据拆成单字节 TCP 段发出：结果必须与整包一致，协商逐条得到应答。
#[test]
fn telnet_negotiation_split_across_segments() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let srv = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        s.set_nodelay(true).unwrap();
        let mut script = vec![b'a', IAC, DO, 24, IAC, WILL, 1, b'b', IAC, IAC, b'c'];
        script.extend([IAC, WILL, 3, IAC, DO, 39, IAC, WILL, 42, b'\r', 0, b'd']);
        script.extend([IAC, SB, 24, 1, IAC, SE, b'e']);
        for b in script {
            s.write_all(&[b]).unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
        expect_bytes(
            &mut s,
            &[
                IAC, WILL, 24, IAC, DO, 1, IAC, DO, 3, IAC, WONT, 39, IAC, DONT, 42,
            ],
        );
        expect_bytes(&mut s, &[IAC, SB, 24, 0]);
        expect_bytes(&mut s, b"xterm-256color");
        expect_bytes(&mut s, &[IAC, SE]);
        // 发送方向：0xFF 双写；已确认对端讲 Telnet → 裸 CR 补 NUL
        expect_bytes(&mut s, &[b'x', IAC, IAC, b'\r', 0, b'y', b'\r', b'\n']);
    });
    let (rec, mgr) = session();
    mgr.set_auto_reconnect(false);
    mgr.connect(telnet(port)).unwrap();
    assert!(
        wait_until(|| rec.raw_len() >= 7, 3 * SEC),
        "{:?}",
        rec.take_raw()
    );
    send(&mgr, b"x\xFF\ry\r\n").unwrap();
    srv.join().unwrap();
    assert_eq!(rec.take_raw(), b"ab\xFFc\rde");
    mgr.disconnect();
}

/// 双向各 1 MiB 任意字节（含大量 0xFF / CR）穿过转义后逐字节一致。
/// 服务端边收边回，协商夹在数据中间，验证读端应答不会与正在进行的大写入互相等死。
#[test]
fn telnet_binary_payload_roundtrip_is_intact() {
    let port = tcp_server("127.0.0.1", |_, mut s| {
        // 先亮明 Telnet 身份：此后双方都按 NVT 规则处理 CR
        s.write_all(&[IAC, WILL, 3, b'!']).unwrap();
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = s.read(&mut buf) {
            // 客户端发来的（数据 + 协商应答）原样弹回仍是合法的 Telnet 流，
            // 顺带验证应答被弹回也不会来回打转
            if n == 0 || s.write_all(&buf[..n]).is_err() {
                break;
            }
            // 只在确定不是转义 / 命令中间的位置插入新协商
            if n >= 2 && buf[n - 2..n].iter().all(|b| *b < SE && *b != b'\r') {
                let _ = s.write_all(&[IAC, WILL, 42, IAC, DO, 42]);
            }
        }
    })
    .unwrap();
    let (rec, mgr) = session();
    mgr.connect(telnet(port)).unwrap();
    assert!(wait_until(|| rec.raw_len() == 1, 3 * SEC));
    assert_eq!(rec.take_raw(), b"!");
    let mut data = pattern(1 << 20);
    data.extend([IAC; 257]);
    data.extend(b"\r\r\n\r\0\r\xFF\r");
    send(&mgr, &data).unwrap();
    wait_until(|| rec.raw_len() >= data.len(), 10 * SEC);
    assert_same(&rec.take_raw(), &data, "Telnet 回显");
    assert!(!rec.ever_down());
    mgr.disconnect();
}

/// 窗口尺寸：连接前已知的尺寸随协商上报，改动即时上报，重连后上报的是**最新**尺寸。
#[test]
fn telnet_reports_window_size_initially_on_resize_and_after_reconnect() {
    let naws = |c: u8, r: u8| [IAC, SB, 31, 0, c, 0, r, IAC, SE];
    let (tx, rx) = mpsc::channel();
    let port = tcp_server("127.0.0.1", move |i, mut s| {
        s.write_all(&[IAC, DO, 31]).unwrap();
        expect_bytes(&mut s, &[IAC, WILL, 31]);
        if i == 0 {
            expect_bytes(&mut s, &naws(100, 30));
            tx.send(()).unwrap();
            expect_bytes(&mut s, &naws(120, 40));
            tx.send(()).unwrap();
            let _ = s.shutdown(Shutdown::Both);
        } else {
            expect_bytes(&mut s, &naws(120, 40));
            tx.send(()).unwrap();
            let _ = s.read(&mut [0u8; 1]);
        }
    })
    .unwrap();
    let (rec, mgr) = session();
    mgr.resize_pty(100, 30).unwrap(); // 未连接时终端页就会上报尺寸
    mgr.connect(telnet(port)).unwrap();
    rx.recv_timeout(3 * SEC).expect("未上报初始尺寸");
    mgr.resize_pty(120, 40).unwrap();
    rx.recv_timeout(3 * SEC).expect("未上报改动");
    rx.recv_timeout(5 * SEC).expect("重连后未上报最新尺寸");
    assert!(wait_until(|| rec.connected_count() == 2, SEC));
    mgr.disconnect();
}

/// 对端说完就关 → 数据先到、给出可读的掉线原因，且最后一条状态必须是「断开」。
#[test]
fn telnet_peer_close_ends_session() {
    let port = tcp_server("127.0.0.1", |_, mut s| {
        let _ = s.write_all(b"bye");
    })
    .unwrap();
    let (rec, mgr) = session();
    mgr.set_auto_reconnect(false);
    mgr.connect(telnet(port)).unwrap();
    assert!(wait_until(|| !mgr.is_connected(), 3 * SEC));
    assert_eq!(rec.take_raw(), b"bye");
    let states = rec.states.lock().unwrap();
    let err = states.last().and_then(|s| s.error.clone()).unwrap();
    assert!(err.contains("关闭"), "{err}");
}
