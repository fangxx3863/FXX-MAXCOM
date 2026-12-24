//! 没有流控的数据源（串口、UDP…）遇上日志线程停住：读线程不能跟着停，否则系统缓冲溢出、
//! 数据丢了还不知道。二进制捕获与字节计数须完整；日志要么完整，要么就地注明缺了多少。

use maxcom_engine::logcapture::LogFmt;
use maxcom_engine::session::{
    wall_anchor_ms, ConnState, IoDir, LogEntryDto, LogOptions, SendPayload, SessionEvents,
    SessionManager,
};
use maxcom_engine::transport::ConnConfig;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

/// 投递第一批日志时停住 5 秒（磁盘刷盘、CPU 被占满），之后照常
#[derive(Default)]
struct Stall {
    stalled: AtomicBool,
    released: AtomicBool,
    skipped: AtomicU64,
    seen: Mutex<Vec<(u64, String)>>,
}

impl SessionEvents for Stall {
    fn raw(&self, _: &[u8]) {}
    fn entries(&self, es: &[LogEntryDto]) {
        let skipped = es.iter().map(|e| e.skipped).sum();
        self.skipped.fetch_add(skipped, Ordering::Relaxed);
        if es[0].text.starts_with("packet") {
            let rows = es.iter().map(|e| (e.ts_ms, e.text.clone()));
            self.seen.lock().unwrap().extend(rows);
        }
        if !self.stalled.swap(true, Ordering::Relaxed) {
            std::thread::sleep(5 * SEC);
            self.released.store(true, Ordering::Relaxed);
        }
    }
    fn state(&self, _: &ConnState) {}
}

struct Rig {
    ev: Arc<Stall>,
    mgr: SessionManager,
}

impl Rig {
    fn new(cfg: ConnConfig, options: LogOptions) -> Self {
        let ev = Arc::new(Stall::default());
        let mgr = SessionManager::new(ev.clone());
        // 建连时同步播种。连接后再设，首包与设置会走两条独立的队列。
        mgr.set_log_options(options);
        mgr.start_capture().unwrap();
        mgr.start_log_capture(LogFmt::None, false).unwrap();
        mgr.connect(cfg).unwrap();
        Self { ev, mgr }
    }

    /// 发 `data`，每次 `step` 字节、平均每秒 `rate` 字节。返回对端最久等了多久才又收下一些。
    /// 没读走的不超过 `window` 字节：测试机忙时读线程也会晚到，那不该算作它停住了
    fn send(&self, data: &[u8], step: usize, rate: f64, window: usize, put: impl Fn(&[u8])) -> f64 {
        let start = Instant::now();
        let mut worst = Duration::ZERO;
        for (i, piece) in data.chunks(step).enumerate() {
            let sent = i * step;
            if i % 64 == 0 {
                let due = Duration::from_secs_f64(sent as f64 / rate);
                std::thread::sleep(due.saturating_sub(start.elapsed()));
                let at = Instant::now();
                while self.received() + window < sent && at.elapsed() < 10 * SEC {
                    std::thread::sleep(Duration::from_micros(200));
                }
                worst = worst.max(at.elapsed());
            }
            let at = Instant::now();
            put(piece);
            worst = worst.max(at.elapsed());
        }
        self.wait(10, || self.received() == data.len());
        worst.as_secs_f64()
    }

    fn received(&self) -> usize {
        self.mgr.stats().rx_bytes as usize
    }

    fn wait(&self, secs: u32, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() && start.elapsed() < secs * SEC {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// (二进制捕获, 日志捕获)
    fn saved(&self) -> (Vec<u8>, Vec<u8>) {
        let id = std::thread::current().id();
        let name = format!("maxcom-overload-{}-{id:?}", std::process::id());
        let path = std::env::temp_dir().join(name);
        let p = path.to_str().unwrap();
        self.mgr.save_capture(p).unwrap();
        let binary = std::fs::read(p).unwrap();
        self.mgr.save_log_capture(p).unwrap();
        let log = std::fs::read(p).unwrap();
        std::fs::remove_file(p).unwrap();
        (binary, log)
    }
}

fn lines(bytes: usize, width: usize) -> Vec<u8> {
    let line = |n| format!("{n:>w$}\n", w = width - 1);
    let text: String = (0..bytes / width).map(line).collect();
    text.into_bytes()
}

/// 7 秒、每秒 1 MB、每次 10 字节，其间日志停住 5 秒：什么都不缺，对端也没有被拖住
fn a_pause_goes_unnoticed(rig: Rig, put: impl Fn(&[u8])) {
    let data = lines(7_000_000, 35);
    let worst = rig.send(&data, 10, 1e6, 8000, put);
    assert_eq!(rig.received(), data.len());
    println!("对端最久等了 {worst:.3} 秒");
    assert!(worst < 2.0, "读线程跟着日志一起停了 {worst} 秒");
    rig.wait(120, || {
        rig.mgr.log_capture_state().1 == data.len() as u64 / 35
    });
    let (binary, log) = rig.saved();
    assert!(binary == data);
    assert!(log == data);
    assert!(rig.ev.released.load(Ordering::Relaxed));
    assert_eq!(rig.ev.skipped.load(Ordering::Relaxed), 0);
}

/// UDP 对端：套接字，以及连上本机的会话
fn udp(options: LogOptions) -> (Rig, impl Fn(&[u8])) {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let rig = Rig::new(
        ConnConfig::UdpClient {
            host: "127.0.0.1".into(),
            port: sock.local_addr().unwrap().port(),
        },
        options,
    );
    let hello = SendPayload {
        text: Some("hi".into()),
        hex: None,
        newline: "none".into(),
        echo: false,
    };
    rig.mgr.send(&hello).unwrap();
    let (_, peer) = sock.recv_from(&mut [0; 16]).unwrap();
    (rig, move |piece: &[u8]| {
        sock.send_to(piece, peer).unwrap();
    })
}

#[test]
fn udp_survives_a_stalled_log() {
    let (rig, put) = udp(LogOptions::default());
    a_pause_goes_unnoticed(rig, put);
}

#[cfg(all(unix, feature = "serial"))]
#[test]
fn serial_survives_a_stalled_log() {
    use serialport::{SerialPort, TTYPort};
    use std::io::Write;
    let (mut dev, slave) = TTYPort::pair().unwrap();
    dev.set_timeout(10 * SEC).unwrap();
    let cfg =
        serde_json::json!({ "type": "serial", "port": slave.name().unwrap(), "baud": 921600 });
    let rig = Rig::new(serde_json::from_value(cfg).unwrap(), LogOptions::default());
    let dev = std::cell::RefCell::new(dev);
    a_pause_goes_unnoticed(rig, |piece| dev.borrow_mut().write_all(piece).unwrap());
}

/// 停住期间到的包：各自成块，时间戳是到达的时刻，与 MCP 的收发记录一致
#[test]
fn packets_during_a_stall_keep_their_time_and_boundaries() {
    let (rig, put) = udp(LogOptions {
        split_mode: "time".into(),
        idle_timeout_ms: 100,
        ..Default::default()
    });
    let start = Instant::now();
    let mut sent = vec![];
    for i in 0..10 {
        std::thread::sleep((SEC * 3 / 10 * (i + 1)).saturating_sub(start.elapsed()));
        sent.push(start.elapsed().as_millis() as i64);
        put(format!("packet {i} ").as_bytes());
        put(b"end");
    }
    assert!(!rig.ev.released.load(Ordering::Relaxed));
    let seen = || rig.ev.seen.lock().unwrap().clone();
    rig.wait(20, || seen().len() == 10);
    let io = rig.mgr.io_since(0, usize::MAX).0;
    let io: Vec<_> = io.into_iter().filter(|c| c.dir == IoDir::Rx).collect();
    let seen = seen();
    assert_eq!((seen.len(), io.len()), (10, 20), "{seen:?}");
    let late = |i: usize| (seen[i].0 as i64 - sent[i]) - (seen[0].0 as i64 - sent[0]);
    for (i, (ts, text)) in seen.iter().enumerate() {
        assert_eq!(*text, format!("packet {i} end"));
        assert!(late(i).abs() < 100, "第 {i} 包差 {} 毫秒", late(i));
        let shown = wall_anchor_ms() + *ts as i64;
        assert!((io[i * 2 + 1].ts_ms as i64 - shown).abs() < 10);
    }
}

/// 核对日志捕获：写下的 + 注明跳过的 = 收到的，且写下的都在原位。返回缺口数
fn check_gaps(data: &[u8], log: &[u8], width: usize) -> usize {
    let (mut at, mut gaps) = (0, 0);
    for line in log.split_inclusive(|&b| b == b'\n') {
        let text = std::str::from_utf8(line).unwrap();
        if let Some(n) = text.strip_prefix("[SKIPPED ") {
            at += n.split(' ').next().unwrap().parse::<usize>().unwrap();
            gaps += 1;
            continue;
        }
        // 缺口前的半行也占一行，多出的换行不是数据
        let body = match data[at..].starts_with(line) {
            true => line,
            false => line.strip_suffix(b"\n").unwrap(),
        };
        assert!(data[at..].starts_with(body), "{at}: {text}");
        assert!(body.len() == line.len() || at % width + body.len() < width);
        at += body.len();
    }
    assert_eq!(at, data.len());
    gaps
}

/// 停得太久、超出积压上限时断开：捕获与计数仍完整，日志注明其余的没有处理
#[test]
fn what_the_log_could_not_take_is_counted() {
    let (rig, put) = udp(LogOptions::default());
    let data = lines(80_000_000, 4000);
    rig.send(&data, 4000, 1e9, 200_000, put);
    assert_eq!(rig.received(), data.len());
    rig.mgr.disconnect();
    let (binary, log) = rig.saved();
    assert!(binary == data);
    assert_eq!(check_gaps(&data, &log, 4000), 1);
    assert!(rig.ev.skipped.load(Ordering::Relaxed) > 16_000_000);
}

/// 同上但不断开：日志追上来之后从缺口后面接着走。要处理 100 多 MB，只适合发布版：
/// `cargo test --release --test overload -- --ignored`
#[test]
#[ignore = "调试版太慢"]
fn the_log_resumes_after_the_gap() {
    let (rig, put) = udp(LogOptions::default());
    let data = lines(200_000_000, 100);
    let (first, rest) = data.split_at(100_000_000);
    rig.send(first, 4000, 1e9, 200_000, &put);
    let lines = || rig.mgr.log_capture_state().1;
    rig.wait(60, || lines() > 500_000);
    rest.chunks(4000).enumerate().for_each(|(i, piece)| {
        while i % 64 == 0 && rig.received() + 200_000 < first.len() + i * 4000 {
            std::thread::sleep(Duration::from_micros(200));
        }
        put(piece);
    });
    rig.wait(10, || rig.received() == data.len());
    let before = std::cell::Cell::new(0);
    rig.wait(60, || {
        std::thread::sleep(SEC / 2);
        before.replace(lines()) == lines()
    });
    let (binary, log) = rig.saved();
    assert!(binary == data);
    let gaps = check_gaps(&data, &log, 100);
    println!(
        "{gaps} 处缺口，共 {} 字节",
        rig.ev.skipped.load(Ordering::Relaxed)
    );
    assert!(gaps >= 1);
}
