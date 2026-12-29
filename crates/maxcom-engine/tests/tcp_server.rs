//! TCP 服务端会话回环：只绑定本机，服务端口由系统临时分配。

use maxcom_engine::session::{
    ConnPhase, ConnState, IoDir, LogEntryDto, LogOptions, SendPayload, SessionEvents,
    SessionManager,
};
use maxcom_engine::transport::{ConnConfig, ModemProtocol};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Recorder {
    raw: Mutex<Vec<u8>>,
    log: Mutex<Vec<LogEntryDto>>,
    states: Mutex<Vec<ConnState>>,
}

impl SessionEvents for Recorder {
    fn raw(&self, data: &[u8]) {
        self.raw.lock().unwrap().extend_from_slice(data);
    }
    fn entries(&self, entries: &[LogEntryDto]) {
        self.log.lock().unwrap().extend_from_slice(entries);
    }
    fn state(&self, state: &ConnState) {
        self.states.lock().unwrap().push(state.clone());
    }
}

fn wait_for(what: &str, ready: impl Fn() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(start.elapsed() < LIMIT, "超时：{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Server {
    addr: SocketAddr,
    mgr: Arc<SessionManager>,
    rec: Arc<Recorder>,
}

impl Server {
    fn start() -> Self {
        Self::with_log(LogOptions::default())
    }

    fn with_log(log: LogOptions) -> Self {
        let rec = Arc::new(Recorder::default());
        let mgr = Arc::new(SessionManager::new(rec.clone()));
        mgr.set_auto_reconnect(false);
        mgr.set_log_options(log);
        let addr = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        mgr.connect(ConnConfig::TcpServer {
            host: addr.ip().to_string(),
            port: addr.port(),
        })
        .unwrap();
        let server = Self { addr, mgr, rec };
        server.wait_peer(None);
        server
    }

    // 主动查询和事件订阅应一致，等待客户端时仍然处于监听状态。
    fn wait_peer(&self, peer: Option<SocketAddr>) {
        let expected = peer.map(|addr| addr.to_string());
        let matches = |s: &ConnState| {
            s.connected
                && s.phase == ConnPhase::Connected
                && s.kind.as_deref() == Some("tcp_server")
                && s.label == format!("TCP Server {}", self.addr)
                && s.tcp_peer == expected
        };
        wait_for("等待监听状态和对端地址", || {
            matches(&self.mgr.conn_state())
                && self.rec.states.lock().unwrap().last().is_some_and(matches)
        });
    }

    fn client(&self) -> TcpStream {
        let stream = TcpStream::connect_timeout(&self.addr, LIMIT).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        self.wait_peer(Some(stream.local_addr().unwrap()));
        stream
    }
}

fn binary(echo: bool) -> SendPayload {
    SendPayload {
        text: None,
        hex: Some("00 80 FF 0A".into()),
        newline: "none".into(),
        echo,
    }
}

#[test]
fn listener_owns_port_but_waiting_send_leaves_no_echo_or_history() {
    let s = Server::start();
    let other = SessionManager::new(Arc::new(Recorder::default()));
    assert!(other
        .connect(ConnConfig::TcpServer {
            host: s.addr.ip().to_string(),
            port: s.addr.port(),
        })
        .is_err());
    assert!(!other.is_connected());
    assert!(s.mgr.send(&binary(true)).is_err());
    assert_eq!(s.mgr.stats().tx_bytes, 0);
    assert!(s.mgr.io_since(0, 1024).0.is_empty());
    s.mgr.disconnect();
    assert!(s.rec.log.lock().unwrap().is_empty());
    assert_eq!(s.mgr.conn_state().phase, ConnPhase::Disconnected);
    TcpListener::bind(s.addr).expect("停服后应能立刻重新监听");
}

#[test]
fn second_client_is_closed_and_first_still_exchanges_binary_data() {
    let s = Server::start();
    let mut first = s.client();
    let mut second = TcpStream::connect_timeout(&s.addr, LIMIT).unwrap();
    second.set_read_timeout(Some(LIMIT)).unwrap();
    match second.read(&mut [0]) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::ConnectionReset | ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("没有拒绝第二个客户端：{other:?}"),
    }
    s.wait_peer(Some(first.local_addr().unwrap()));
    let data = [0xff, 0, 0x80, b'\r', b'\n'];
    first.write_all(&data).unwrap();
    wait_for("原始接收", || *s.rec.raw.lock().unwrap() == data);
    assert_eq!(s.mgr.send(&binary(false)).unwrap(), 4);
    let mut reply = [0; 4];
    first.read_exact(&mut reply).unwrap();
    assert_eq!(reply, [0, 0x80, 0xff, b'\n']);
    s.mgr.disconnect();
}

#[test]
fn next_client_gets_a_fresh_line_even_with_auto_reconnect_off() {
    let s = Server::start();
    let mut first = s.client();
    first.write_all(b"old").unwrap();
    wait_for("上一客户端的半行已送到前端", || {
        s.rec
            .log
            .lock()
            .unwrap()
            .last()
            .is_some_and(|e| e.partial && e.text == "old")
    });
    drop(first);
    s.wait_peer(None);
    assert!(s.mgr.send(&binary(true)).is_err());
    let mut second = s.client();
    second.write_all(b"new\n").unwrap();
    wait_for("新客户端日志", || {
        s.rec
            .log
            .lock()
            .unwrap()
            .last()
            .is_some_and(|e| e.text.trim_end() == "new")
    });
    // 日志页会把 partial 后的条目续到上一行，仅重置解码器不足以断行。
    let log = s.rec.log.lock().unwrap();
    assert!(!log[log.len() - 2].partial);
    assert!(log.last().unwrap().repaint.is_none());
    assert!(log.iter().all(|e| e.dir == IoDir::Rx));
    drop(log);
    assert!(s.rec.states.lock().unwrap().iter().all(|e| e.connected));
    s.mgr.disconnect();
}

#[test]
fn timeout_frames_end_at_peer_boundaries() {
    let s = Server::with_log(LogOptions {
        split_mode: "timeout".into(),
        idle_timeout_ms: 60_000, // 测试期间只有客户端切换能封包
        ..Default::default()
    });
    for bytes in [b"old", b"new"] {
        let mut client = s.client();
        client.write_all(bytes).unwrap();
        drop(client);
        s.wait_peer(None);
    }
    wait_for("两次断线分开封包", || {
        s.rec.log.lock().unwrap().len() >= 2
    });
    let log = s.rec.log.lock().unwrap();
    assert_eq!(
        log.iter().map(|e| e.text.as_str()).collect::<Vec<_>>(),
        ["old", "new"]
    );
    drop(log);
    s.mgr.disconnect();
}

#[test]
fn plot_does_not_join_partial_frames_across_clients() {
    use maxcom_core::plot::format::{AsciiSplit, DataFormat};

    let s = Server::start();
    s.mgr.set_plot_format(DataFormat::AsciiDelimited {
        delimiter: ",".into(),
        filter_prefix: None,
        split: AsciiSplit::Package,
        channel_count: 0,
    });
    let mut first = s.client();
    first.write_all(b"123").unwrap();
    wait_for("收到半帧", || *s.rec.raw.lock().unwrap() == b"123");
    drop(first);
    s.wait_peer(None);
    let mut next = s.client();
    next.write_all(b"4,5,6\n").unwrap();
    wait_for("新客户端的绘图帧", || {
        s.mgr
            .plot_snapshot(10)
            .series
            .first()
            .is_some_and(|v| !v.is_empty())
    });
    assert_eq!(s.mgr.plot_snapshot(10).series[0], [4.0, 5.0, 6.0]);
    s.mgr.disconnect();
}

#[test]
fn modem_is_rejected_without_interrupting_the_client() {
    let s = Server::start();
    let mut client = s.client();
    // 即使路径为空，也应在尝试打开文件或重建连接之前拒绝 MODEM。
    let err = s
        .mgr
        .modem_transfer(ModemProtocol::Xmodem, String::new(), |_| {})
        .unwrap_err();
    assert!(err.contains("MODEM"), "{err}");
    assert!(!s.mgr.is_transferring());
    client.write_all(b"still here").unwrap();
    wait_for("原客户端仍可收发", || {
        *s.rec.raw.lock().unwrap() == b"still here"
    });
    s.mgr.disconnect();
}

#[test]
fn stop_interrupts_blocked_send_to_an_idle_client() {
    let s = Server::start();
    let client = s.client();
    let mgr = s.mgr.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let payload = SendPayload {
            text: Some("x".repeat(32 << 20)),
            hex: None,
            newline: "none".into(),
            echo: false,
        };
        let _ = tx.send(mgr.send(&payload));
    });
    assert_eq!(client.peek(&mut [0]).unwrap(), 1);
    assert!(matches!(
        rx.recv_timeout(Duration::from_millis(200)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));

    let (done, stopped) = mpsc::channel();
    std::thread::spawn(move || {
        s.mgr.disconnect();
        let _ = done.send(());
    });
    stopped.recv_timeout(LIMIT).expect("慢客户端阻塞了停服");
    assert!(rx.recv_timeout(LIMIT).expect("停服后发送未返回").is_err());
}
