//! 与真实接收端（lrzsz 的 rx / rb / rz）对照：会话经伪终端发送，逐字节比较收到的文件。
//!
//! 没装 lrzsz 时自动跳过；同样的协议情形由 core 的 `modem_sim` 用接收端模型覆盖。
//! 长时间撞测：`MODEM_SOAK=300 cargo test --release --test modem_lrzsz -- --ignored --nocapture`
#![cfg(all(unix, feature = "serial"))]

use maxcom_engine::session::{ConnState, LogEntryDto, SessionEvents, SessionManager};
use maxcom_engine::transport::{ConnConfig, ModemProtocol};
use serialport::{SerialPort, TTYPort};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ModemProtocol::{Xmodem, Ymodem, Zmodem};

struct Silent;
impl SessionEvents for Silent {
    fn raw(&self, _: &[u8]) {}
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, _: &ConnState) {}
}

/// 只查一次：fork 出的子进程在 exec 之前会短暂持有本进程的串口锁，
/// 别的测试正在传输时去查，会让它重新打开端口时遇到「被占用」。
fn have_lrzsz() -> bool {
    static OK: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        ["rx", "rb", "rz"].iter().all(|cmd| {
            Command::new(cmd)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok()
        })
    });
    if !*OK {
        eprintln!("跳过：未安装 lrzsz");
    }
    *OK
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[(self.next() % of.len() as u64) as usize]
    }
    /// 改值 / 丢失 / 重复 / 插入，每 `one_in` 字节一次；0 = 无噪声
    fn garble(&mut self, one_in: u64, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(data.len());
        for &b in data {
            if one_in == 0 || !self.next().is_multiple_of(one_in) {
                out.push(b);
                continue;
            }
            match self.next() % 4 {
                0 => out.push(b ^ (1 << (self.next() % 8))),
                1 => {}
                2 => out.extend([b, b]),
                _ => out.extend([self.next() as u8, b]),
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug)]
struct Case {
    proto: ModemProtocol,
    len: usize,
    /// rx 默认用校验和，加 -c 才用 CRC
    crc: bool,
    /// 到接收端的速率（字节 / 秒），0 = 不限
    rate: u64,
    /// 接收端多久之后才启动
    late_start: u64,
    /// 应答延时
    ack_delay: u64,
    noise_out: u64,
    noise_in: u64,
    cancel_after: Option<u64>,
    /// 接收端已有同名文件；true = 要求续传（rz -r）
    existing: Option<bool>,
    seed: u64,
}

impl Case {
    fn new(proto: ModemProtocol, len: usize) -> Self {
        Case {
            proto,
            len,
            crc: true,
            rate: 0,
            late_start: 0,
            ack_delay: 0,
            noise_out: 0,
            noise_in: 0,
            cancel_after: None,
            existing: None,
            seed: len as u64,
        }
    }
}

struct Outcome {
    res: Result<(), String>,
    /// 接收端落盘的内容
    file: Option<Vec<u8>>,
    want: Vec<u8>,
    took: Duration,
    /// 取消后多久返回
    cancel_took: Option<Duration>,
    /// 接收端是否在我们返回后很快自行退出（而不是干等）
    receiver_exited: bool,
}

fn scratch() -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("maxcom-lrzsz-{}-{n}", std::process::id()));
    std::fs::create_dir_all(dir.join("in")).unwrap();
    dir
}

const OLD: &[u8] = &[b'x'; 3000];

/// 启动接收端，但停在门口，向其 stdin 写一个换行才真正开始。
///
/// 必须赶在任何串口打开之前启动：fork 出的子进程会短暂继承全部句柄，连同串口的
/// 独占锁，别的用例此时重开自己的串口就会被误报「占用」。
fn spawn_receiver(case: &Case, dir: &Path) -> Child {
    if case.existing.is_some() {
        std::fs::write(dir.join("fw.bin"), OLD).unwrap();
    }
    let cmd = match (case.proto, case.crc) {
        (Zmodem, _) if case.existing == Some(true) => "rz -q -b -r",
        (Xmodem, true) => "rx -c -q fw.bin",
        (Xmodem, false) => "rx -q fw.bin",
        (Ymodem, _) => "rb -q",
        (Zmodem, _) => "rz -q",
    };
    Command::new("sh")
        .args(["-c", &format!("read go && exec {cmd}")])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap()
}

struct Prepared {
    case: Case,
    dir: PathBuf,
    receiver: Child,
}

fn prepare(case: Case) -> Prepared {
    let dir = scratch();
    let receiver = spawn_receiver(&case, &dir.join("in"));
    Prepared {
        case,
        dir,
        receiver,
    }
}

fn transfer(p: Prepared) -> Outcome {
    let Prepared {
        case,
        dir,
        mut receiver,
    } = p;
    let mut rng = Rng(case.seed);
    let want: Vec<u8> = (0..case.len).map(|_| rng.next() as u8).collect();
    let src = dir.join("fw.bin");
    std::fs::write(&src, &want).unwrap();

    let (dev, slave) = TTYPort::pair().unwrap();
    let mgr = Arc::new(SessionManager::new(Arc::new(Silent)));
    let v = serde_json::json!({ "type": "serial", "port": slave.name().unwrap(), "baud": 115200 });
    let cfg: ConnConfig = serde_json::from_value(v).unwrap();
    mgr.connect(cfg).unwrap();

    // 设备：发送真正开始后接收端才启动，否则它的首个就绪信号会被会话读走
    let (mut stdin, mut stdout) = (
        receiver.stdin.take().unwrap(),
        receiver.stdout.take().unwrap(),
    );
    let stop = Arc::new(AtomicBool::new(false));
    let start_receiver = {
        let stop = stop.clone();
        move || {
            std::thread::sleep(Duration::from_millis(case.late_start));
            let _ = stdin.write_all(b"\n");
            let mut to_dev = dev.try_clone_native().unwrap();
            let mut from_host = dev;
            let mut noise = Rng(case.seed ^ 1);
            std::thread::spawn(move || {
                let mut buf = [0u8; 512];
                while let Ok(n @ 1..) = stdout.read(&mut buf) {
                    std::thread::sleep(Duration::from_millis(case.ack_delay));
                    let _ = to_dev.write_all(&noise.garble(case.noise_in, &buf[..n]));
                }
            });
            let mut noise = Rng(case.seed ^ 2);
            from_host.set_timeout(Duration::from_millis(20)).unwrap();
            let step = match case.rate {
                0 => 4096,
                r => (r / 50).max(1) as usize,
            };
            // 尽快取走，再按线速转交：重新打开伪终端会清掉对端还没读的数据，
            // 而真实串口上这些字节已经在线上了
            let (tx, on_wire) = std::sync::mpsc::sync_channel::<Vec<u8>>(8);
            std::thread::spawn(move || {
                let mut due = Instant::now();
                for data in on_wire {
                    if case.rate > 0 {
                        due = due.max(Instant::now())
                            + Duration::from_secs_f64(data.len() as f64 / case.rate as f64);
                        std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    }
                    let _ = stdin.write_all(&noise.garble(case.noise_out, &data));
                }
            });
            let mut buf = vec![0u8; step];
            while !stop.load(Ordering::Relaxed) {
                if let Ok(n @ 1..) = from_host.read(&mut buf) {
                    let _ = tx.send(buf[..n].to_vec());
                }
            }
        }
    };
    let start_receiver = Mutex::new(Some(start_receiver));
    let last = Mutex::new((0, false));
    let began = Instant::now();
    let cancelled_at = Arc::new(Mutex::new(None));
    let res = mgr.modem_transfer(case.proto, src.to_string_lossy().into(), |p| {
        let mut last = last.lock().unwrap();
        assert_eq!(p.total, case.len as u64);
        match p.kind {
            "started" => {
                std::thread::spawn(start_receiver.lock().unwrap().take().unwrap());
                if let Some(ms) = case.cancel_after {
                    let (mgr, at) = (mgr.clone(), cancelled_at.clone());
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(ms));
                        *at.lock().unwrap() = Some(Instant::now());
                        mgr.cancel_modem_transfer();
                    });
                }
            }
            "progress" => assert!(
                p.size > last.0 && p.size < p.total,
                "{} → {}",
                last.0,
                p.size
            ),
            "finished" => assert_eq!(p.size, p.total),
            _ => assert!(p.size < p.total.max(1)),
        }
        assert!(!last.1, "结束后不应再有进度");
        *last = (p.size, matches!(p.kind, "finished" | "failed"));
    });
    let took = began.elapsed();
    let cancel_took = cancelled_at.lock().unwrap().map(|t: Instant| t.elapsed());
    assert!(mgr.is_connected(), "会话应已恢复 {case:?}");

    // 慢速线路上可能还有数据在途；给接收端一点时间自行退出
    let mut receiver_exited = false;
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(8) && !receiver_exited {
        receiver_exited = receiver.try_wait().unwrap().is_some();
        std::thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);
    let _ = receiver.kill();
    let _ = receiver.wait();
    mgr.disconnect();
    let file = std::fs::read(dir.join("in/fw.bin")).ok();
    let _ = std::fs::remove_dir_all(dir);
    Outcome {
        res,
        file,
        want,
        took,
        cancel_took,
        receiver_exited,
    }
}

/// XMODEM 不传长度，末块补 0x1A；其余必须完全一致
fn intact(case: &Case, o: &Outcome) -> bool {
    // rx 收到空文件时可能不建文件
    let empty = vec![];
    let got = match &o.file {
        Some(f) => f,
        None if case.len == 0 => &empty,
        None => return false,
    };
    match case.proto {
        Xmodem => {
            got.starts_with(&o.want)
                && got.len() <= case.len.next_multiple_of(128)
                && got[case.len..].iter().all(|&b| b == 0x1A)
        }
        _ => *got == o.want,
    }
}

/// 与原文件不同的 128 字节块：(序号, 实收累加和, 应收累加和, 应收的末字节)
fn differing_blocks(o: &Outcome) -> Vec<(usize, u8, u8, u8)> {
    let sum = |b: &[u8]| b.iter().fold(0u8, |s, &x| s.wrapping_add(x));
    let mut want = o.want.clone();
    want.resize(want.len().next_multiple_of(128), 0x1A);
    let got = o.file.as_deref().unwrap_or_default();
    (got.chunks(128).zip(want.chunks(128)).enumerate())
        .filter(|(_, (a, b))| a != b)
        .map(|(i, (a, b))| (i, sum(a), sum(b), b[b.len() - 1]))
        .collect()
}

/// 老式 XMODEM 的 8 位累加和约有 1/256 的坏块查不出来，接收端照样确认，发送端无从得知。
/// 是否属于这种情况：长度正确，且每个不同的块，要么累加和恰好相同，要么是途中多出一个字节、
/// 把末字节挤到了校验位上而恰好对得上。
fn checksum_collision(case: &Case, o: &Outcome) -> bool {
    matches!(case.proto, Xmodem)
        && !case.crc
        && o.file.as_ref().map(Vec::len) == Some(case.len.next_multiple_of(128))
        && differing_blocks(o)
            .iter()
            .all(|(_, got, want, last)| got == want || got == last)
}

fn check(p: Prepared) {
    let case = p.case;
    let o = transfer(p);
    assert_eq!(o.res, Ok(()), "{case:?} 用时 {:?}", o.took);
    assert!(
        intact(&case, &o),
        "内容不一致 {case:?} 收到 {:?} 字节",
        o.file.as_ref().map(Vec::len)
    );
    assert!(o.receiver_exited, "接收端没有正常结束 {case:?}");
}

/// 每个用例多半在等协议里的固定间隔，故并行跑。各测试之间串行，理由见 `spawn_receiver`。
fn in_parallel(cases: Vec<Case>, width: usize, f: impl Fn(Prepared) + Sync) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _guard = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let queue = Mutex::new(cases.into_iter().map(prepare).collect::<Vec<_>>());
    std::thread::scope(|s| {
        for _ in 0..width {
            s.spawn(|| loop {
                let Some(p) = queue.lock().unwrap().pop() else {
                    return;
                };
                f(p);
            });
        }
    });
}

#[test]
fn every_size_arrives_intact() {
    if !have_lrzsz() {
        return;
    }
    let mut cases = vec![];
    for len in [
        0, 1, 127, 128, 129, 1023, 1024, 1025, 1124, 2048, 3000, 40_000,
    ] {
        cases.extend([Xmodem, Ymodem, Zmodem].map(|p| Case::new(p, len)));
        cases.push(Case {
            crc: false,
            ..Case::new(Xmodem, len)
        });
    }
    in_parallel(cases, 24, check);
}

/// 接收端晚启动、应答慢、线速低。旧实现在头两种情形下 1 秒左右就放弃，或漏块却报成功。
#[test]
fn late_and_slow_receivers() {
    if !have_lrzsz() {
        return;
    }
    let mut cases = vec![];
    for p in [Xmodem, Ymodem, Zmodem] {
        cases.push(Case {
            late_start: 900,
            ack_delay: 70,
            ..Case::new(p, 5120)
        });
        cases.push(Case {
            rate: 1920,
            ..Case::new(p, 4000)
        });
    }
    in_parallel(cases, 24, check);
}

/// 对端已有同名文件而不肯收：报失败，原文件不动，rz 随即退出而不是占着终端
#[test]
fn refusing_receivers_are_released() {
    if !have_lrzsz() {
        return;
    }
    let cases = [false, true].map(|resume| Case {
        existing: Some(resume),
        ..Case::new(Zmodem, 9000)
    });
    in_parallel(cases.into(), 2, |p| {
        let case = p.case;
        let why = if case.existing == Some(true) {
            "续传"
        } else {
            "拒收"
        };
        let o = transfer(p);
        let e = o.res.unwrap_err();
        assert!(e.contains(why), "{e}");
        assert_eq!(o.file.as_deref(), Some(OLD), "{case:?}");
        assert!(
            o.receiver_exited && o.took < Duration::from_secs(4),
            "{case:?} {:?}",
            o.took
        );
    });
}

#[test]
fn cancel_stops_real_receivers() {
    if !have_lrzsz() {
        return;
    }
    let cases = [Xmodem, Ymodem, Zmodem].map(|p| Case {
        rate: 11_520,
        // lrzsz 启动后先丢弃 1 秒输入才就绪，更早发出的中止它看不到
        cancel_after: Some(2500),
        ..Case::new(p, 200_000)
    });
    in_parallel(cases.into(), 3, |p| {
        let case = p.case;
        let o = transfer(p);
        assert_eq!(o.res, Err("cancelled".into()), "{case:?}");
        let took = o.cancel_took.unwrap();
        assert!(took < Duration::from_secs(2), "{case:?} 取消用了 {took:?}");
        assert!(o.receiver_exited, "接收端没有随之停止 {case:?}");
    });
}

/// 随机长度、线速、时延、噪声、取消时机。允许失败，不允许「报告成功而文件不对」。
#[test]
#[ignore = "长时间撞测，轮数由 MODEM_SOAK 指定"]
fn soak() {
    assert!(have_lrzsz());
    let get = |k: &str, d: u64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (rounds, seed0) = (get("MODEM_SOAK", 60), get("MODEM_SEED", 1000));
    let cases = (0..rounds)
        .map(|i| {
            let mut r = Rng(seed0 + i);
            let rate = r.pick(&[960, 1920, 5760, 11_520, 0]);
            let max = if rate == 0 { 60_000 } else { rate * 8 };
            let noise = r.pick(&[0, 0, 300, 2000, 10_000]);
            let side = r.pick(&[0, 1, 2]);
            Case {
                // 按种子（而非轮次）取，单独重跑某个种子时用例不变
                proto: [Zmodem, Xmodem, Ymodem][((seed0 + i) % 3) as usize],
                len: (r.next() % max) as usize,
                crc: r.pick(&[true, true, false]),
                rate,
                late_start: r.pick(&[0, 0, 900, 4000]),
                ack_delay: r.pick(&[0, 0, 30, 150]),
                noise_out: if side != 1 { noise } else { 0 },
                noise_in: if side != 0 { noise / 20 } else { 0 },
                cancel_after: r
                    .pick(&[None, None, None, Some(9000)])
                    .map(|m| r.next() % m),
                existing: None,
                seed: seed0 + i,
            }
        })
        .collect();
    let tally = Mutex::new(std::collections::BTreeMap::<String, (u32, u32)>::new());
    let bad = Mutex::new(vec![]);
    in_parallel(cases, 64, |p| {
        let case = p.case;
        let o = transfer(p);
        let ok = o.res.is_ok();
        let noise = case.noise_out.max(case.noise_in * 20);
        let cancel = case.cancel_after.is_some();
        let kind = format!("{:?} 噪声=1/{noise} 取消={cancel}", case.proto);
        let mut t = tally.lock().unwrap();
        let e = t.entry(kind).or_default();
        *e = (e.0 + u32::from(ok), e.1 + 1);
        drop(t);
        let must_work = noise == 0 && !cancel;
        let slow_cancel = cancel && !ok && o.cancel_took.is_none_or(|t| t > Duration::from_secs(3));
        if ok && !intact(&case, &o) && checksum_collision(&case, &o) {
            println!("（校验和碰撞，协议固有）{case:?}");
        } else if (ok && !intact(&case, &o)) || (must_work && !ok) || slow_cancel {
            let got = o.file.as_ref().map(Vec::len);
            let differ = differing_blocks(&o);
            let line = format!(
                "{:?} 收到 {got:?} 用时 {:?} {case:?} 不同的块 {differ:?}",
                o.res, o.took
            );
            println!("异常 {line}");
            bad.lock().unwrap().push(line);
        } else if !ok && !cancel {
            println!("（噪声下失败）{:?} {:?} {case:?}", o.res, o.took);
        }
    });
    for (k, (ok, n)) in &*tally.lock().unwrap() {
        println!("{k}: {ok}/{n}");
    }
    let bad = bad.into_inner().unwrap();
    assert!(bad.is_empty(), "{} 例异常: {bad:#?}", bad.len());
}
