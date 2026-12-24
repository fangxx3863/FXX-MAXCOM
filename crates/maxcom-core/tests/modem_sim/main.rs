//! X/Y/ZMODEM 发送端的仿真测试：真实协议时序，虚拟时钟，不碰任何设备。
//!
//! 每次传输都检查同一条铁律：**报告成功 ⇒ 对端拿到的文件逐字节一致**；
//! 以及进度单调、不超过总长。对真实 lrzsz 的对照测试在 engine 的 `modem_lrzsz.rs`。

mod boot;
mod devices;
mod link;
mod xy;
mod z;

use link::{Line, Peer, Rng, Sim, Us, MS, SEC};
use maxcom_core::modem::{send_file, Link, ModemError, Protocol};
use std::time::Duration;

pub fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |crc, &b| {
        (0..8).fold(crc ^ (u16::from(b) << 8), |c, _| {
            (c << 1) ^ if c & 0x8000 != 0 { 0x1021 } else { 0 }
        })
    })
}

pub fn crc32(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |crc, &b| {
        (0..8).fold(crc ^ u32::from(b), |c, _| {
            (c >> 1) ^ if c & 1 != 0 { 0xEDB8_8320 } else { 0 }
        })
    })
}

/// 各种容易出错的长度：块边界两侧、块号回绕、需要转义的长度
const SIZES: [usize; 16] = [
    0, 1, 127, 128, 129, 1023, 1024, 1025, 1124, 1151, 1152, 1153, 2048, 3000, 34_000, 270_000,
];

/// 运行一次并检查进度；返回结果与仿真现场
fn run<P: Peer>(
    peer: P,
    line: Line,
    seed: u64,
    proto: Protocol,
    name: &str,
    data: &[u8],
    cancel_at: Option<Us>,
) -> (Result<(), ModemError>, Sim<P>) {
    let mut sim = Sim::new(peer, line, seed);
    sim.cancel_at = cancel_at;
    let mut last = 0;
    let res = send_file(&mut AnyLink(&mut sim), proto, name, data, &mut |n| {
        assert!(n > last && n <= data.len(), "进度 {last} → {n}");
        last = n;
    });
    if res.is_ok() {
        assert_eq!(last, data.len(), "成功时应已全部确认");
    }
    sim.drain();
    (res, sim)
}

/// 排查单个种子：`MODEM_TRACE=种子 cargo test … noisy -- --nocapture` 打印往来的字节
fn traced() -> Option<u64> {
    static SEED: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *SEED.get_or_init(|| env("MODEM_TRACE"))
}

struct AnyLink<'a>(&'a mut dyn Link);
impl Link for AnyLink<'_> {
    fn send(&mut self, data: &[u8]) -> Result<(), ModemError> {
        if traced().is_some() {
            let head = &data[..data.len().min(3)];
            println!("{:>10.3?} 发 {head:02x?} 共 {}", self.0.now(), data.len());
        }
        self.0.send(data)
    }
    fn recv(&mut self, wait: Duration) -> Result<Option<u8>, ModemError> {
        let got = self.0.recv(wait)?;
        if let (Some(b), true) = (got, traced().is_some()) {
            println!("{:>10.3?}      收 {b:02x}", self.0.now());
        }
        Ok(got)
    }
    fn now(&self) -> Duration {
        self.0.now()
    }
    fn wire_time(&self, bytes: usize) -> Duration {
        self.0.wire_time(bytes)
    }
}

/// 只发送，不检查
fn send(link: &mut dyn Link, proto: Protocol, data: &[u8]) -> Result<(), ModemError> {
    send_file(&mut AnyLink(link), proto, "fw.bin", data, &mut |_| {})
}

fn payload(seed: u64, len: usize) -> Vec<u8> {
    Rng(seed).bytes(len)
}

/// XMODEM 不传长度，末块补 0x1A；YMODEM / ZMODEM 必须完全一致
fn same(proto: Protocol, got: &[u8], want: &[u8]) -> bool {
    match proto {
        Protocol::Xmodem => {
            got.len() == want.len().next_multiple_of(128)
                && got.starts_with(want)
                && got[want.len()..].iter().all(|&b| b == 0x1A)
        }
        _ => got == want,
    }
}

#[track_caller]
fn xy_ok(cfg: xy::Cfg, line: Line, len: usize) -> Sim<xy::Recv> {
    let proto = if cfg.ymodem {
        Protocol::Ymodem
    } else {
        Protocol::Xmodem
    };
    let data = payload(len as u64, len);
    let what = format!("{cfg:?} {line:?} len={len}");
    let (res, sim) = run(xy::Recv::new(cfg), line, 1, proto, "fw.bin", &data, None);
    assert_eq!(res, Ok(()), "{what}");
    assert!(sim.peer.complete, "{what}");
    assert!(same(proto, sim.peer.file(), &data), "内容不一致 {what}");
    sim
}

#[test]
fn xy_all_sizes() {
    for len in SIZES {
        for checksum in [false, true] {
            for ymodem in [false, true] {
                let mut cfg = xy::Cfg::new(ymodem);
                cfg.checksum = checksum;
                let sim = xy_ok(cfg, Line::CLEAN, len);
                if ymodem {
                    assert_eq!(sim.peer.name, b"fw.bin");
                    assert_eq!(sim.peer.size, Some(len));
                    assert!(sim.peer.closed, "YMODEM 会话应以空块 0 收尾");
                }
            }
        }
    }
}

/// 1024 块之后不超过 128 字节的零头用短块，且真的是短块
#[test]
fn ymodem_block_kinds() {
    let kinds = |len| xy_ok(xy::Cfg::new(true), Line::CLEAN, len).peer.block_kinds;
    assert_eq!(kinds(1124), [2, 1]);
    assert_eq!(kinds(1152), [2, 1]);
    assert_eq!(kinds(1153), [2, 2]);
    assert_eq!(kinds(2048), [2, 2]);
}

#[test]
fn ymodem_long_and_unicode_names() {
    for name in [
        "n".repeat(122),
        "n".repeat(255),
        "固件_v1.2 (最终).bin".into(),
    ] {
        let data = payload(3, 1500);
        let peer = xy::Recv::new(xy::Cfg::new(true));
        let (res, sim) = run(peer, Line::CLEAN, 1, Protocol::Ymodem, &name, &data, None);
        assert_eq!(res, Ok(()));
        assert_eq!(sim.peer.name, name.as_bytes());
        assert_eq!(sim.peer.file(), data);
    }
}

/// 线速、时延、写 Flash 时间、就绪信号的早晚与周期，任意组合都要成功
#[test]
fn xy_slow_links_and_slow_devices() {
    for bytes_per_sec in [120, 960, 11_520, 1_000_000] {
        for latency in [0, 5 * MS, 400 * MS] {
            for ack_delay in [0, 70 * MS, 900 * MS] {
                for rate_known in [true, false] {
                    if bytes_per_sec == 120 && !rate_known {
                        continue; // 1200 波特且不告知速率：1K 块自己就要近 9 秒
                    }
                    for ymodem in [false, true] {
                        let mut cfg = xy::Cfg::new(ymodem);
                        cfg.ack_delay = ack_delay;
                        cfg.first = 900 * MS;
                        cfg.period = SEC;
                        cfg.ask_with_c = ymodem;
                        let line = Line {
                            bytes_per_sec,
                            latency,
                            declared: if rate_known { bytes_per_sec } else { 0 },
                            ..Line::CLEAN
                        };
                        xy_ok(cfg, line, 5120);
                    }
                }
            }
        }
    }
}

#[test]
fn xy_receiver_quirks() {
    type Tweak = fn(&mut xy::Cfg);
    let tweaks: [(&str, Tweak); 14] = [
        ("首个 EOT 回 NAK", |c| c.nak_first_eot = true),
        ("EOT 后直接跳转", |c| c.jump_after_eot = true),
        ("用 C 催发", |c| c.ask_with_c = true),
        ("擦除 25 秒", |c| c.erase = 25 * SEC),
        ("50 秒后才就绪", |c| c.first = 50 * SEC),
        ("就绪信号很密", |c| c.period = 100 * MS),
        ("就绪信号不留空隙", |c| c.period = 20 * MS),
        ("就绪信号连成一片", |c| c.period = 5 * MS),
        ("提示文字含 C", |c| {
            c.banner = "\r\nBOOT v1.0 CRC OK\r\nSend file via YMODEM, C to start: CCC wait\r\n"
        }),
        ("首块坏", |c| c.reject = vec![1]),
        ("中间与末块坏", |c| c.reject = vec![2, 5, 6]),
        ("同一块连坏 6 次", |c| c.reject = (3..9).collect()),
        ("首个与末尾 ACK 丢失", |c| c.lose_ack = vec![1, 4, 5]),
        ("从不发 NAK", |c| {
            c.mute = true;
            c.reject = vec![3]
        }),
    ];
    for (what, tweak) in tweaks {
        for ymodem in [false, true] {
            for checksum in [false, true] {
                for len in [0, 100, 512, 4096] {
                    let mut cfg = xy::Cfg::new(ymodem);
                    cfg.checksum = checksum;
                    tweak(&mut cfg);
                    if len == 0 {
                        // 空文件没有数据块，块级的设定可能落不到
                        cfg.reject.clear();
                        cfg.lose_ack.clear();
                    }
                    println!("{what} ymodem={ymodem} checksum={checksum} len={len}");
                    xy_ok(cfg, Line::CLEAN, len);
                }
            }
        }
    }
}

/// 设备确认 EOT 后直接启动应用：看到它的输出就不必再等，里面的 0x18 也不是中止
#[test]
fn application_output_ends_the_session() {
    let mut cfg = xy::Cfg::new(true);
    cfg.jump_after_eot = true;
    cfg.app_output = b"App v1\r\n\x18\x18";
    let sim = xy_ok(cfg.clone(), Line::CLEAN, 5000);
    // 其中 30 秒是 drain
    assert!(sim.now < 36 * SEC, "{} us", sim.now);
    // 输出太短、又没有下文
    cfg.app_output = b"OK\x18\x18";
    xy_ok(cfg, Line::CLEAN, 5000);
}

/// 两线 RS-485 转接器收得到自己发出的内容：说清楚，而不是把回声当成应答
#[test]
fn echoing_line_is_named() {
    struct Echo(xy::Recv);
    impl Peer for Echo {
        fn byte(&mut self, now: Us, b: u8, out: &mut Vec<(Us, u8)>) {
            out.push((0, b));
            self.0.byte(now, b, out);
        }
        fn wake_at(&self) -> Option<Us> {
            self.0.wake_at()
        }
        fn wake(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
            self.0.wake(now, out);
        }
    }
    for proto in [Protocol::Xmodem, Protocol::Ymodem] {
        for seed in 0..50 {
            let data = payload(seed, 3000);
            let peer = Echo(xy::Recv::new(xy::Cfg::new(proto == Protocol::Ymodem)));
            let (res, sim) = run(peer, Line::CLEAN, seed, proto, "fw.bin", &data, None);
            let e = res.expect_err("应当失败").to_string();
            assert!(e.contains("原样传了回来"), "{e}");
            assert!(sim.peer.0.cancelled && sim.now < 40 * SEC, "应立即中止");
        }
    }
}

/// USB 虚拟串口不理会波特率：实际比设定快上千倍时，不能因为「确认来得太快」而放慢
#[test]
fn declared_rate_may_be_meaningless() {
    for ymodem in [false, true] {
        let line = Line {
            bytes_per_sec: 1_000_000,
            declared: 120,
            ..Line::CLEAN
        };
        let sim = xy_ok(xy::Cfg::new(ymodem), line, 100_000);
        let started_and_ended = 8 * SEC; // 就绪、收尾的固定等待，外加仿真结束后的静置
        assert!(sim.now < 30 * SEC + started_and_ended, "耗时 {}", sim.now);
    }
}

/// 传输 `data` 直到结束，返回错误文字
fn xy_err(cfg: xy::Cfg, len: usize) -> (ModemError, Sim<xy::Recv>) {
    let proto = if cfg.ymodem {
        Protocol::Ymodem
    } else {
        Protocol::Xmodem
    };
    let data = payload(9, len);
    let (res, sim) = run(
        xy::Recv::new(cfg),
        Line::CLEAN,
        1,
        proto,
        "fw.bin",
        &data,
        None,
    );
    (res.expect_err("应当失败"), sim)
}

#[test]
fn xy_failures_are_reported() {
    for ymodem in [false, true] {
        // 对端中止
        let mut cfg = xy::Cfg::new(ymodem);
        cfg.abort_after = Some(3);
        let (e, sim) = xy_err(cfg, 8000);
        assert!(matches!(e, ModemError::Peer(_)), "{e:?}");
        assert!(sim.now < 40 * SEC, "应立即发现，而不是等超时");

        // 同一块始终被拒：放弃并通知对端
        let mut cfg = xy::Cfg::new(ymodem);
        cfg.reject = (3..100).collect();
        let (e, sim) = xy_err(cfg, 8000);
        assert!(matches!(e, ModemError::Failed(_)), "{e:?}");
        assert!(sim.peer.cancelled);

        // 从未就绪
        let mut cfg = xy::Cfg::new(ymodem);
        cfg.first = 1000 * SEC;
        let (e, sim) = xy_err(cfg, 8000);
        assert!(e.to_string().contains("没有进入接收状态"), "{e}");
        assert!(sim.now < 100 * SEC);
    }
    // 数据都确认了，但对端不确认 EOT：不能报成功
    let mut cfg = xy::Cfg::new(false);
    cfg.lose_ack = (5..100).collect();
    let (e, _) = xy_err(cfg, 512);
    assert!(e.to_string().contains("没有确认传输结束"), "{e}");
}

fn z_run(cfg: z::Cfg, line: Line, len: usize) -> (Result<(), ModemError>, Sim<z::Recv>, Vec<u8>) {
    let data = payload(len as u64 + 7, len);
    let (res, sim) = run(
        z::Recv::new(cfg),
        line,
        1,
        Protocol::Zmodem,
        "固件 1.bin",
        &data,
        None,
    );
    (res, sim, data)
}

#[track_caller]
fn z_ok(cfg: z::Cfg, line: Line, len: usize) -> Sim<z::Recv> {
    let what = format!("{cfg:?} {line:?} len={len}");
    let (res, sim, data) = z_run(cfg, line, len);
    assert_eq!(res, Ok(()), "{what}");
    assert!(sim.peer.complete && sim.peer.data == data, "{what}");
    assert_eq!(sim.peer.name, "固件 1.bin".as_bytes());
    assert_eq!(sim.peer.size, len);
    sim
}

#[test]
fn zmodem_sizes_and_capabilities() {
    for len in SIZES {
        for (caps, buffer) in [(0x23, 0), (0x03, 0), (0x63, 0), (0x23, 512), (0, 128)] {
            let cfg = z::Cfg {
                caps,
                buffer,
                ..Default::default()
            };
            let sim = z_ok(cfg, Line::CLEAN, len);
            assert!(sim.peer.closed);
            if buffer > 0 {
                assert!(sim.peer.largest_frame <= buffer.into(), "超出对端缓冲");
            }
            if caps & 0x40 != 0 {
                assert_eq!(sim.peer.raw_ctrl, 0, "对端要求转义全部控制字符");
            }
        }
    }
}

/// 总时长没有上限：只要对端在确认就一直发
#[test]
fn zmodem_slow_links() {
    for bytes_per_sec in [30, 960, 11_520, 1_000_000] {
        for latency in [0, 400 * MS] {
            for rate_known in [true, false] {
                for ack_delay in [0, 2 * SEC] {
                    if bytes_per_sec == 30 && !rate_known {
                        continue; // 300 波特且不告知速率：一个子包就要半分钟
                    }
                    let line = Line {
                        bytes_per_sec,
                        latency,
                        declared: if rate_known { bytes_per_sec } else { 0 },
                        buffer: 1 << 20,
                        ..Line::CLEAN
                    };
                    let cfg = z::Cfg {
                        first: 5 * SEC,
                        ack_delay,
                        ..Default::default()
                    };
                    let sim = z_ok(cfg, line, 150_000);
                    if bytes_per_sec == 960 {
                        assert!(sim.now > 150 * SEC, "前提：超过旧的 120 秒上限");
                    }
                }
            }
        }
    }
}

/// 确认丢失后对端已走在前面：重发时它只会要求更靠后的位置（rz 如此），必须跟上去
#[test]
fn zmodem_follows_the_peer_after_a_lost_ack() {
    for lose_ack in 1..=8 {
        let cfg = z::Cfg {
            lose_ack,
            ..Default::default()
        };
        z_ok(cfg, Line::CLEAN, 150_000);
    }
}

#[test]
fn zmodem_refusals_are_not_success() {
    let err = |cfg: z::Cfg| {
        let (res, sim, _) = z_run(cfg, Line::CLEAN, 5000);
        (res.expect_err("应当失败").to_string(), sim)
    };
    let base = z::Cfg::default;
    // 不收这个文件，会话仍须好好结束：否则 rz 会占着终端一直催
    let (e, sim) = err(z::Cfg {
        skip: true,
        ..base()
    });
    assert!(e.contains("拒收"), "{e}");
    assert!(sim.peer.closed && !sim.peer.cancelled);
    let (e, sim) = err(z::Cfg {
        resume_at: Some(100),
        ..base()
    });
    assert!(e.contains("续传"), "{e}");
    assert!(sim.peer.closed && !sim.peer.cancelled && sim.peer.skipped);
    let (e, sim) = err(z::Cfg {
        mute_eof: true,
        ..base()
    });
    assert!(e.contains("没有确认文件结束"), "{e}");
    assert!(sim.peer.cancelled);
    let (e, sim) = err(z::Cfg {
        deaf: true,
        ..base()
    });
    assert!(e.contains("没有进入接收状态"), "{e}");
    assert!(sim.now < 100 * SEC);

    // 质询是正常流程，应答后照常传输
    let cfg = z::Cfg {
        challenge: true,
        ..base()
    };
    z_ok(cfg, Line::CLEAN, 5000);
}

/// 设备确认 EOT 后立刻重启，链路随之断开：文件已完整收下，不能报失败
#[test]
fn link_lost_right_after_the_end_is_success() {
    use maxcom_core::modem::{Link, ModemError};
    use std::time::Duration;

    #[derive(Default)]
    struct Rebooting {
        now: Duration,
        blocks: usize,
        inbox: Vec<u8>,
        gone: bool,
    }

    impl Link for Rebooting {
        fn send(&mut self, data: &[u8]) -> Result<(), ModemError> {
            assert!(!self.gone, "设备已重启");
            self.inbox.push(0x06);
            if data == [0x04] {
                self.gone = true;
            } else {
                self.blocks += 1;
                self.now += Duration::from_millis(100); // 写 Flash；EOT 则立即确认
            }
            Ok(())
        }
        fn recv(&mut self, wait: Duration) -> Result<Option<u8>, ModemError> {
            if let Some(b) = self.inbox.pop() {
                return Ok(Some(b));
            }
            if self.gone {
                return Err(ModemError::Link("断开".into()));
            }
            self.now += wait;
            Ok(if self.blocks == 0 && wait > Duration::from_millis(500) {
                Some(b'C')
            } else {
                None
            })
        }
        fn now(&self) -> Duration {
            self.now
        }
    }

    let mut link = Rebooting::default();
    let res = send_file(&mut link, Protocol::Xmodem, "a", &[7; 1000], &mut |_| {});
    assert_eq!(res, Ok(()));
    assert_eq!((link.blocks, link.gone), (8, true));
}

fn env(name: &str) -> Option<u64> {
    std::env::var(name).ok()?.parse().ok()
}

/// 种子数。平时跑一小批；`MODEM_SEEDS=200000 cargo test --release` 做大规模撞测
/// （误报率在十万分之一上下，两万个种子看不出差别）。`MODEM_FIRST` 指定从哪个种子起。
fn seeds() -> u64 {
    env("MODEM_SEEDS").unwrap_or(60)
}

fn first_seed() -> u64 {
    env("MODEM_FIRST").unwrap_or(0)
}

#[derive(PartialEq, Debug)]
enum Verdict {
    Ok,
    Failed,
    /// 坏块恰好通过了 16 位校验（协议固有，约六万分之一）：长度对、内容错
    Collided,
    /// 内容完好，但对端没收到文件信息，不知道末块要截到哪里。块 0 前的一个杂散字节恰好是 EOT 时，
    /// U-Boot 与 Tera Term 会确认它，与确认块 0 无从区分
    Unnamed,
    FalseSuccess(String),
}

#[derive(Default)]
struct Tally {
    ok: usize,
    light: (usize, usize),
    collisions: usize,
    unnamed: usize,
    bad: Vec<String>,
}

/// 多线程跑 `count` 个种子，收集结果；设了 `MODEM_TRACE` 则只跑那一个
fn in_parallel<T: Send>(first: u64, count: u64, one: impl Fn(u64) -> Option<T> + Sync) -> Vec<T> {
    if let Some(seed) = traced() {
        return one(seed).into_iter().collect();
    }
    let next = std::sync::atomic::AtomicU64::new(first);
    let found = std::sync::Mutex::new(vec![]);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let seed = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if seed >= first + count {
                    return;
                }
                let got = one(seed);
                found.lock().unwrap().extend(got);
            });
        }
    });
    found.into_inner().unwrap()
}

/// 跑完全部种子并统计。`one` 返回（是否轻噪声，结论）
fn soak(one: impl Fn(u64) -> (bool, Verdict) + Sync) -> Tally {
    let mut t = Tally::default();
    for (seed, light, verdict) in in_parallel(first_seed(), seeds(), |seed| {
        let (light, verdict) = one(seed);
        Some((seed, light, verdict))
    }) {
        if traced().is_some() {
            println!("{verdict:?}");
        }
        let ok = verdict != Verdict::Failed;
        t.ok += usize::from(ok);
        t.light.0 += usize::from(ok && light);
        t.light.1 += usize::from(light);
        match verdict {
            Verdict::Collided => t.collisions += 1,
            Verdict::Unnamed => t.unnamed += 1,
            Verdict::FalseSuccess(what) => t.bad.push(format!("seed={seed} {what}")),
            _ => {}
        }
    }
    println!(
        "成功 {}/{}，轻噪声 {}/{}，校验碰撞 {}，缺文件信息 {}，误报 {}: {:#?}",
        t.ok,
        seeds(),
        t.light.0,
        t.light.1,
        t.collisions,
        t.unnamed,
        t.bad.len(),
        t.bad
    );
    t
}

/// 随机线路。返回（线路，坏字节的间隔）
fn noisy_line(rng: &mut Rng) -> (Line, u64) {
    let one_in = [300, 2_000, 20_000][rng.below(3) as usize];
    let sides = rng.below(3);
    let bytes_per_sec = [960, 11_520, 100_000][rng.below(3) as usize];
    let line = Line {
        bytes_per_sec,
        latency: rng.below(300) * MS,
        buffer: 1 << rng.below(17),
        noise_out: if sides != 1 { one_in } else { 0 },
        noise_in: if sides != 0 { one_in / 20 } else { 0 },
        declared: rng.below(2) * bytes_per_sec,
    };
    (line, one_in)
}

/// 随机噪声（改值 / 丢失 / 重复 / 插入，双向）+ 随机设备 + 随机线速。
/// 允许失败，但不允许「报告成功而文件不对」；轻噪声下绝大多数应能成功。
///
/// X/YMODEM 的确认不带块号，理论上无法根除误报：须同时有一个伪造的 ACK、且恰好最后一块损坏。
/// 故大规模撞测时放行极少数；默认规模不放行。
#[test]
fn random_noise_never_yields_false_success() {
    let t = soak(|seed| {
        let mut rng = Rng(seed ^ 0xA5A5);
        let len = rng.below(12_000) as usize;
        let data = payload(seed, len);
        let (line, one_in) = noisy_line(&mut rng);
        let proto = [Protocol::Xmodem, Protocol::Ymodem, Protocol::Zmodem][rng.below(3) as usize];
        let collided = |got: &[u8]| got.len() >= len && !got.starts_with(&data);
        let (res, good, collided) = if proto == Protocol::Zmodem {
            let cfg = z::Cfg {
                caps: [0x23, 0x03, 0x63][rng.below(3) as usize],
                ack_delay: rng.below(3) * 200 * MS,
                ..Default::default()
            };
            let (res, sim) = run(z::Recv::new(cfg), line, seed, proto, "fw.bin", &data, None);
            let got = &sim.peer.data;
            (res, sim.peer.complete && *got == data, collided(got))
        } else {
            let mut cfg = xy::Cfg::new(proto == Protocol::Ymodem);
            cfg.ask_with_c = rng.below(2) == 0;
            cfg.nak_first_eot = rng.below(2) == 0;
            cfg.ack_delay = rng.below(3) * 100 * MS;
            cfg.period = [SEC, 3 * SEC][rng.below(2) as usize];
            let (res, sim) = run(xy::Recv::new(cfg), line, seed, proto, "fw.bin", &data, None);
            let got = sim.peer.file();
            (res, same(proto, got, &data), collided(got))
        };
        let verdict = match res {
            Err(_) => Verdict::Failed,
            Ok(()) if collided => Verdict::Collided,
            Ok(()) if good => Verdict::Ok,
            Ok(()) => Verdict::FalseSuccess(format!("{proto:?} {line:?} len={len}")),
        };
        (one_in == 20_000, verdict)
    });
    let allowed = seeds() as usize / 100_000;
    assert!(t.bad.len() <= allowed, "误报成功 {} 例", t.bad.len());
    assert!(t.light.0 * 10 >= t.light.1 * 9, "轻噪声下成功率过低");
}

/// 任意时刻取消：立即返回「已取消」，对端也收到中止（或已经收完），而不是干等
#[test]
fn cancel_at_any_point_stops_both_sides() {
    for seed in 0..seeds() {
        let mut rng = Rng(seed);
        let data = payload(seed, 6000);
        let at = rng.below(9 * SEC);
        let proto = [Protocol::Xmodem, Protocol::Ymodem, Protocol::Zmodem][seed as usize % 3];
        let line = Line {
            bytes_per_sec: 960,
            ..Line::CLEAN
        };
        let what = format!("seed={seed} {proto:?} at={at}");
        let (res, cancelled, complete) = if proto == Protocol::Zmodem {
            let peer = z::Recv::new(z::Cfg::default());
            let (r, s) = run(peer, line, seed, proto, "f", &data, Some(at));
            (r, s.peer.cancelled, s.peer.data == data)
        } else {
            let peer = xy::Recv::new(xy::Cfg::new(proto == Protocol::Ymodem));
            let (r, s) = run(peer, line, seed, proto, "f", &data, Some(at));
            let all = s.peer.file().starts_with(&data);
            (r, s.peer.cancelled, all)
        };
        match res {
            Ok(()) => assert!(complete, "{what}"),
            Err(e) => {
                assert_eq!(e, ModemError::Cancelled, "{what}");
                assert!(cancelled || complete, "对端没有收到中止 {what}");
            }
        }
    }
}
