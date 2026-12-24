//! 串口传输在伪终端上的回环测试（仅 unix；Windows 没有等价物）。
//!
//! 伪终端缓冲只有几 KB：主端不读，就等同于设备用流控按住不收。
#![cfg(all(unix, feature = "serial"))]

use maxcom_engine::session::{
    ConnPhase, ConnState, LogEntryDto, SendPayload, SessionEvents, SessionManager,
};
use maxcom_engine::transport::ConnConfig;
use serialport::{SerialPort, TTYPort};
use std::io::{Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Recorder(Mutex<Vec<u8>>);

impl SessionEvents for Recorder {
    fn raw(&self, data: &[u8]) {
        self.0.lock().unwrap().extend_from_slice(data);
    }
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, _: &ConnState) {}
}

fn cfg(port: &TTYPort) -> ConnConfig {
    let v = serde_json::json!({ "type": "serial", "port": port.name().unwrap(), "baud": 115200 });
    serde_json::from_value(v).unwrap()
}

fn text(s: String) -> SendPayload {
    SendPayload {
        text: Some(s),
        hex: None,
        newline: "none".into(),
        echo: false,
    }
}

fn drain(dev: &mut TTYPort) -> usize {
    let mut buf = [0u8; 4096];
    let mut total = 0;
    while let Ok(n @ 1..) = dev.read(&mut buf) {
        total += n;
    }
    total
}

/// 设备不收时断开：断开与被堵的发送都要很快结束，**同一个口随即就能重新打开**，
/// 且旧数据不会在「已断开」之后继续流向设备。
#[test]
fn stalled_send_releases_port_on_disconnect() {
    let (mut dev, slave) = TTYPort::pair().unwrap();
    dev.set_timeout(Duration::from_millis(50)).unwrap();
    let mgr = Arc::new(SessionManager::new(Arc::new(Recorder::default())));
    mgr.connect(cfg(&slave)).unwrap();
    let (tx, rx) = mpsc::channel();
    let m = mgr.clone();
    std::thread::spawn(move || tx.send(m.send(&text("U".repeat(100_000)))));
    assert!(
        rx.recv_timeout(SEC / 4).is_err(),
        "前提不成立：发送没有堵住"
    );

    let t = Instant::now();
    mgr.disconnect();
    assert!(t.elapsed() < SEC, "断开等了 {:?}", t.elapsed());
    mgr.connect(cfg(&slave)).expect("断开后端口仍被占用");
    let sent = rx.recv_timeout(SEC).expect("断开后发送仍未返回");
    assert!(sent.is_err());

    drain(&mut dev); // 断开前已进到对端缓冲的少量数据
    assert_eq!(drain(&mut dev), 0, "断开后旧数据仍在发送");
    assert_eq!(mgr.send(&text("ok".into())).unwrap(), 2);
    let mut got = [0u8; 2];
    dev.read_exact(&mut got).unwrap();
    assert_eq!(&got, b"ok");
    mgr.disconnect();
}

/// 上一次断开还没收尾就重连同一个口：应当等它放开，而不是报「被占用」。
#[test]
fn reconnecting_during_disconnect_waits_for_the_port() {
    let (_dev, slave) = TTYPort::pair().unwrap();
    let mgr = Arc::new(SessionManager::new(Arc::new(Recorder::default())));
    let wait_connected = || {
        let t = Instant::now();
        while mgr.conn_state().phase == ConnPhase::Connecting && t.elapsed() < 3 * SEC {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(mgr.conn_state().error, None);
        assert!(mgr.conn_state().connected);
    };
    mgr.begin_connect(cfg(&slave)).unwrap();
    for _ in 0..40 {
        wait_connected();
        let m = mgr.clone();
        let t = std::thread::spawn(move || m.disconnect());
        while mgr.begin_connect(cfg(&slave)).is_err() {
            std::thread::yield_now();
        }
        t.join().unwrap();
    }
    wait_connected();
    mgr.disconnect();
}

/// 没能发出去的内容不能出现在 read_io 的发送记录里
#[test]
fn a_failed_send_is_not_recorded_as_sent() {
    let (_dev, slave) = TTYPort::pair().unwrap();
    let mgr = Arc::new(SessionManager::new(Arc::new(Recorder::default())));
    mgr.connect(cfg(&slave)).unwrap();
    mgr.send(&text("ok".into())).unwrap();
    let m = mgr.clone();
    let t = std::thread::spawn(move || m.send(&text("U".repeat(100_000))));
    std::thread::sleep(SEC / 4); // 设备不收，发送堵住
    mgr.disconnect();
    assert!(t.join().unwrap().is_err());
    let sent: Vec<_> = (mgr.io_since(0, usize::MAX).0.into_iter())
        .map(|c| c.data)
        .collect();
    assert_eq!(sent, [b"ok"]);
}

/// 设备慢但一直在收：大块数据完整送达；同时接收方向不受影响。
#[test]
fn slow_device_gets_everything_and_reads_still_work() {
    let (mut dev, slave) = TTYPort::pair().unwrap();
    dev.set_timeout(SEC).unwrap();
    let rec = Arc::new(Recorder::default());
    let mgr = Arc::new(SessionManager::new(rec.clone()));
    mgr.connect(cfg(&slave)).unwrap();
    let data: String = (0..60_000u32)
        .map(|i| (b'0' + (i % 71) as u8) as char)
        .collect();
    let want = data.clone();
    let m = mgr.clone();
    let t = std::thread::spawn(move || m.send(&text(data)));
    dev.write_all(b"hello").unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 1000];
    while got.len() < want.len() {
        let n = dev.read(&mut buf).expect("数据中断");
        got.extend_from_slice(&buf[..n]);
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(t.join().unwrap().unwrap(), want.len());
    assert!(got == want.as_bytes(), "内容不一致");
    let t0 = Instant::now();
    while *rec.0.lock().unwrap() != b"hello" {
        assert!(t0.elapsed() < 2 * SEC, "接收方向被发送堵住");
        std::thread::sleep(Duration::from_millis(5));
    }
    mgr.disconnect();
}

/// 固件发到一半设备不再收：写入堵着时也必须能取消，不能等到兜底时限。
#[test]
fn modem_cancel_aborts_stalled_write() {
    use maxcom_engine::transport::ModemProtocol::Xmodem;
    let file = std::env::temp_dir().join(format!("maxcom-modem-pty-{}", std::process::id()));
    std::fs::write(&file, vec![0x55u8; 64 * 1024]).unwrap();
    let (mut dev, slave) = TTYPort::pair().unwrap();
    let mgr = Arc::new(SessionManager::new(Arc::new(Recorder::default())));
    mgr.connect(cfg(&slave)).unwrap();
    let (started_tx, started) = mpsc::channel();
    let (tx, rx) = mpsc::channel();
    let (m, path) = (mgr.clone(), file.to_string_lossy().into_owned());
    std::thread::spawn(move || {
        tx.send(m.modem_transfer(Xmodem, path, |p| {
            if p.kind == "started" {
                let _ = started_tx.send(());
            }
        }))
    });
    started.recv_timeout(3 * SEC).expect("传输未开始");
    // 只应答、从不读取：数据块很快塞满缓冲，此后写入一直堵着
    dev.write_all(b"C").unwrap();
    dev.write_all(&[0x06; 600]).unwrap();
    assert!(rx.recv_timeout(SEC / 2).is_err());

    let t = Instant::now();
    mgr.cancel_modem_transfer();
    let res = rx.recv_timeout(3 * SEC).expect("取消后未返回");
    assert_eq!(res.unwrap_err(), "cancelled");
    assert!(t.elapsed() < 2 * SEC, "取消等了 {:?}", t.elapsed());
    assert!(mgr.is_connected(), "会话未恢复");
    mgr.disconnect();
    let _ = std::fs::remove_file(file);
}
