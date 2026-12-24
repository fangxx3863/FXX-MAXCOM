//! 文件传输与会话的配合：临时链路、取消、断开、退出程序、设备重启后的恢复。
//! 对端是脚本化的 XMODEM-CRC 接收端（TCP），协议细节另见 core 的 `modem_sim`。

use maxcom_engine::registry::SessionRegistry;
use maxcom_engine::session::{ConnPhase, ConnState, LogEntryDto, SessionEvents, SessionManager};
use maxcom_engine::transport::{ConnConfig, ModemProtocol::Xmodem};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);
const MS: Duration = Duration::from_millis(1);
const CAN: u8 = 0x18;

#[derive(Default)]
struct Recorder(Mutex<Vec<ConnPhase>>);

impl SessionEvents for Recorder {
    fn raw(&self, _: &[u8]) {}
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, s: &ConnState) {
        self.0.lock().unwrap().push(s.phase);
    }
}

fn session() -> (Arc<Recorder>, Arc<SessionManager>) {
    let rec = Arc::new(Recorder::default());
    (rec.clone(), Arc::new(SessionManager::new(rec)))
}

fn cfg(l: &TcpListener) -> ConnConfig {
    let port = l.local_addr().unwrap().port();
    let v = serde_json::json!({ "type": "tcp_client", "host": "127.0.0.1", "port": port });
    serde_json::from_value(v).unwrap()
}

fn wait_until(cond: impl Fn() -> bool, limit: Duration) -> bool {
    let t = Instant::now();
    while !cond() {
        if t.elapsed() > limit {
            return false;
        }
        std::thread::sleep(5 * MS);
    }
    true
}

struct TempFile(PathBuf, Vec<u8>);

impl TempFile {
    fn new(tag: &str, len: usize) -> Self {
        let path = std::env::temp_dir().join(format!("maxcom-{tag}-{}", std::process::id()));
        let data: Vec<u8> = (0..len).map(|i| (i * 7 + i / 128) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        Self(path, data)
    }
    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Debug, PartialEq)]
enum Got {
    File(Vec<u8>),
    Cancelled,
    Lost,
}

/// lrzsz 应答每块之前都会清掉已经到达的输入
fn purge(s: &mut TcpStream) {
    s.set_nonblocking(true).unwrap();
    while matches!(s.read(&mut [0u8; 256]), Ok(1..)) {}
    s.set_nonblocking(false).unwrap();
}

/// 收一个文件；每块等 `ack_delay` 再应答
fn receive(s: &mut TcpStream, first_c: Duration, ack_delay: Duration) -> Got {
    let mut file = vec![];
    std::thread::sleep(first_c);
    s.write_all(b"C").unwrap();
    let mut next = 1u8;
    loop {
        let mut head = [0u8; 1];
        if s.read_exact(&mut head).is_err() {
            return Got::Lost;
        }
        match head[0] {
            0x01 => {
                let mut b = [0u8; 132];
                if s.read_exact(&mut b).is_err() {
                    return Got::Lost;
                }
                std::thread::sleep(ack_delay);
                if b[0] == next {
                    file.extend_from_slice(&b[2..130]);
                    next = next.wrapping_add(1);
                }
                purge(s);
                s.write_all(&[0x06]).unwrap();
            }
            0x04 => {
                s.write_all(&[0x06]).unwrap();
                return Got::File(file);
            }
            CAN => return Got::Cancelled,
            _ => {}
        }
    }
}

/// 第一条连接是原会话，第二条是临时链路
fn accept_transfer(l: &TcpListener) -> TcpStream {
    let (_first, _) = l.accept().unwrap();
    l.accept().unwrap().0
}

/// 接收端就绪得晚、应答又慢。旧实现前者直接放弃；后者把确认与后面的块错配，漏了块仍报成功。
#[test]
fn late_prompt_and_slow_acks() {
    let file = TempFile::new("slow", 5000);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (_rec, mgr) = session();
    let conn = cfg(&l);
    let dev = std::thread::spawn(move || {
        let got = receive(&mut accept_transfer(&l), 900 * MS, 70 * MS);
        (got, l)
    });
    mgr.connect(conn).unwrap();
    assert_eq!(mgr.modem_transfer(Xmodem, file.path(), |_| {}), Ok(()));
    let mut want = file.1.clone();
    want.resize(5120, 0x1A);
    assert_eq!(dev.join().unwrap().0, Got::File(want));
    mgr.disconnect();
}

/// 在最后一次 ACK 前关闭监听，确保恢复原会话时端口已消失。
/// Windows 的一次 connect 可能跨过数秒的端口空窗，不能用固定延时模拟首次恢复失败。
fn rebooting_device(l: TcpListener) -> std::thread::JoinHandle<Got> {
    std::thread::spawn(move || {
        let mut link = accept_transfer(&l);
        drop(l);
        receive(&mut link, Duration::ZERO, Duration::ZERO)
    })
}

/// 传完后设备重启，端口消失一阵再回来：会话要按自动重连开关决定是否连回去
#[test]
fn session_returns_after_device_reboot() {
    for auto in [true, false] {
        let file = TempFile::new(if auto { "reboot-a" } else { "reboot-b" }, 300);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (rec, mgr) = session();
        mgr.set_auto_reconnect(auto);
        mgr.set_reconnect_delay_ms(50);
        let conn = cfg(&l);
        let dev = rebooting_device(l);
        mgr.connect(conn).unwrap();
        let t = Instant::now();
        assert_eq!(mgr.modem_transfer(Xmodem, file.path(), |_| {}), Ok(()));
        assert!(t.elapsed() < 5 * SEC, "不应陪着等设备回来");
        assert!(matches!(dev.join().unwrap(), Got::File(_)));
        let expected = if auto {
            ConnPhase::Reconnecting
        } else {
            ConnPhase::Failed
        };
        assert!(
            wait_until(|| mgr.conn_state().phase == expected, 6 * SEC),
            "首次恢复没有进入 {expected:?}，当前状态 {:?}",
            mgr.conn_state()
        );
        let l = TcpListener::bind(addr).unwrap();
        l.set_nonblocking(true).unwrap();
        let back = wait_until(
            || mgr.conn_state().phase == ConnPhase::Connected,
            if auto { 5 * SEC } else { SEC },
        );
        // 断言失败时也不能带着记录锁展开栈，否则断开回调会因锁中毒再次 panic。
        let phases = rec.0.lock().unwrap().clone();
        assert_eq!(back, auto, "{phases:?}");
        assert_eq!(l.accept().is_ok(), auto);
        mgr.disconnect();
        assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);
    }
}

/// 设备一直不回来时，用户断开（或关标签页）要能终止自动重连
#[test]
fn disconnect_ends_the_reconnect_loop() {
    let file = TempFile::new("gone", 300);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let (_rec, mgr) = session();
    mgr.set_auto_reconnect(true);
    mgr.set_reconnect_delay_ms(250);
    let conn = cfg(&l);
    let dev = rebooting_device(l);
    mgr.connect(conn).unwrap();
    mgr.modem_transfer(Xmodem, file.path(), |_| {}).unwrap();
    assert!(matches!(dev.join().unwrap(), Got::File(_)));
    // 首次恢复已失败、自动重连正在退避时断开，避开原连接仍在握手的窗口。
    assert!(wait_until(
        || mgr.conn_state().phase == ConnPhase::Reconnecting,
        6 * SEC
    ));
    mgr.disconnect();
    assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);
    let l = TcpListener::bind(addr).unwrap();
    l.set_nonblocking(true).unwrap();
    std::thread::sleep(SEC / 2);
    assert!(l.accept().is_err(), "断开后仍在重连");
}

/// 传输途中断开会话：停止发送、通知对端，且不把用户关掉的会话又连回来
#[test]
fn disconnect_stops_the_transfer_for_good() {
    let file = TempFile::new("close", 200 * 128);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (rec, mgr) = session();
    let conn = cfg(&l);
    let dev = std::thread::spawn(move || {
        let got = receive(&mut accept_transfer(&l), Duration::ZERO, 10 * MS);
        (got, l)
    });
    mgr.connect(conn.clone()).unwrap();
    let (tx, rx) = mpsc::channel();
    let (tx2, started) = mpsc::channel();
    let (m, path) = (mgr.clone(), file.path());
    std::thread::spawn(move || {
        tx.send(m.modem_transfer(Xmodem, path, |p| {
            if p.kind == "progress" {
                let _ = tx2.send(());
            }
        }))
    });
    started.recv_timeout(3 * SEC).expect("传输未开始");

    // 传输独占设备期间，别的连接与传输都要被挡下
    let busy = mgr.connect(conn.clone()).unwrap_err();
    assert!(busy.contains("正在传输文件"), "{busy}");
    assert!(mgr.begin_connect(conn).is_err());
    let again = mgr.modem_transfer(Xmodem, file.path(), |_| {});
    assert!(again.unwrap_err().contains("正在传输文件"));

    let t = Instant::now();
    mgr.disconnect();
    assert!(t.elapsed() < SEC, "断开等了 {:?}", t.elapsed());
    let res = rx.recv_timeout(SEC / 10).expect("断开返回时传输应已停下");
    assert_eq!(res, Err("cancelled".into()));
    let (got, l) = dev.join().unwrap();
    assert_eq!(got, Got::Cancelled);
    l.set_nonblocking(true).unwrap();
    std::thread::sleep(SEC / 2);
    assert!(l.accept().is_err(), "断开后又自行重连");
    assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);
    assert_eq!(rec.0.lock().unwrap().last(), Some(&ConnPhase::Disconnected));
}

/// 传输途中退出程序：通知对端中止，也不再把端口打开；空闲的会话不拖慢退出
#[test]
fn quitting_aborts_the_transfer_in_order() {
    let file = TempFile::new("quit", 200 * 128);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let conn = cfg(&l);
    let reg = SessionRegistry::default();
    let mgr = reg
        .tab("t", || SessionManager::new(Arc::<Recorder>::default()))
        .unwrap();
    reg.tab("idle", || SessionManager::new(Arc::<Recorder>::default()))
        .unwrap();
    let dev = std::thread::spawn(move || {
        let got = receive(&mut accept_transfer(&l), Duration::ZERO, 10 * MS);
        (got, l)
    });
    mgr.connect(conn).unwrap();
    let (tx, started) = mpsc::channel();
    let path = file.path();
    let t = std::thread::spawn(move || {
        mgr.modem_transfer(Xmodem, path, |p| {
            if p.kind == "progress" {
                let _ = tx.send(());
            }
        })
    });
    started.recv_timeout(3 * SEC).expect("传输未开始");
    assert!(reg.is_transferring(None) && reg.is_transferring(Some("t")));
    assert!(!reg.is_transferring(Some("idle")));
    let began = Instant::now();
    reg.shutdown();
    assert!(began.elapsed() < SEC, "退出等了 {:?}", began.elapsed());
    assert_eq!(t.join().unwrap(), Err("cancelled".into()));
    let (got, l) = dev.join().unwrap();
    assert_eq!(got, Got::Cancelled);
    l.set_nonblocking(true).unwrap();
    std::thread::sleep(SEC / 2);
    assert!(l.accept().is_err(), "退出途中又把端口打开了");
}

/// 「停止」按钮只停传输，会话照常恢复
#[test]
fn cancel_keeps_the_session() {
    let file = TempFile::new("stop", 200 * 128);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (_rec, mgr) = session();
    let conn = cfg(&l);
    let dev = std::thread::spawn(move || {
        let got = receive(&mut accept_transfer(&l), Duration::ZERO, 10 * MS);
        (got, l.accept().unwrap())
    });
    mgr.connect(conn).unwrap();
    let m = mgr.clone();
    let res = mgr.modem_transfer(Xmodem, file.path(), |p| {
        if p.size > 1000 {
            m.cancel_modem_transfer();
        }
    });
    assert_eq!(res, Err("cancelled".into()));
    assert_eq!(dev.join().unwrap().0, Got::Cancelled);
    assert!(mgr.is_connected());
    mgr.disconnect();
}
