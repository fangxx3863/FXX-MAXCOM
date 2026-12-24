//! 发送端对各种真实接收端（见 [`boot`]）：干净线路上必须成功，而且不能无谓地慢。

use crate::boot::{self, Device, Flash, Got, Homemade, Says, StCfg};
use crate::link::{Line, Rng, Sim, Us, MS, SEC};
use crate::{first_seed, in_parallel, noisy_line, payload, same, seeds, soak, xy, Verdict};
use maxcom_core::modem::{Link, Protocol};
use std::time::Duration;

/// 轮询串口（没有中断 / DMA）与中断缓冲
const POLLED: usize = 1;
const BUFFERED: usize = 4096;

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    St(StCfg),
    RtThread(Flash),
    UBoot { ymodem: bool, flash: Flash },
    TeraTerm(Flash),
    ImageBoot(Flash, Us),
    Lrzsz { ymodem: bool, flash: Flash },
    Busybox(Flash),
    Homemade(Homemade),
}

impl Kind {
    pub fn proto(self) -> Protocol {
        match self {
            Kind::UBoot { ymodem: false, .. }
            | Kind::Lrzsz { ymodem: false, .. }
            | Kind::Homemade(Homemade { ymodem: false, .. })
            | Kind::Busybox(_) => Protocol::Xmodem,
            _ => Protocol::Ymodem,
        }
    }

    fn device(self) -> Device {
        match self {
            Kind::St(cfg) => Device::new(POLLED, move |io| boot::st(io, cfg)),
            Kind::RtThread(f) => Device::new(BUFFERED, move |io| boot::rt_thread(io, f)),
            Kind::UBoot { ymodem, flash } => {
                Device::new(BUFFERED, move |io| boot::u_boot(io, ymodem, flash))
            }
            Kind::TeraTerm(f) => Device::new(BUFFERED, move |io| boot::tera_term(io, f)),
            Kind::ImageBoot(f, verify) => {
                Device::new(POLLED, move |io| boot::image_boot(io, f, verify))
            }
            Kind::Busybox(f) => Device::new(BUFFERED, move |io| boot::busybox(io, f)),
            Kind::Homemade(cfg) => Device::new(BUFFERED, move |io| boot::homemade(io, cfg)),
            Kind::Lrzsz { .. } => unreachable!("用 xy::Recv"),
        }
    }

    /// 发送一次；返回（结果，发送端用时，收到的文件）
    pub fn receive<T>(
        self,
        line: Line,
        seed: u64,
        send: impl FnOnce(&mut dyn Link) -> T,
    ) -> (T, Us, Got) {
        if let Kind::Lrzsz { ymodem, flash } = self {
            let mut cfg = xy::Cfg::new(ymodem);
            cfg.flash = Some(flash);
            let mut sim = Sim::new(xy::Recv::new(cfg), line, seed);
            let res = send(&mut sim);
            let took = sim.now;
            sim.drain();
            let got = Got {
                name: sim.peer.name.clone(),
                size: sim.peer.size,
                data: sim.peer.data.clone(),
                complete: sim.peer.complete,
                closed: sim.peer.closed || !ymodem,
                gave_up: sim.peer.cancelled,
            };
            return (res, took, got);
        }
        let mut sim = Sim::new(self.device(), line, seed);
        let res = send(&mut sim);
        let took = sim.now;
        sim.drain();
        let got = std::mem::take(&mut *sim.peer.got_mut());
        (res, took, got)
    }
}

/// 理想的发送端：明知线路没有任何差错，见到确认就发下一块。它的用时就是「所需」的时间。
fn ideal(link: &mut dyn Link, ymodem: bool, jumps: bool, block: usize, data: &[u8]) {
    fn until(link: &mut dyn Link, want: u8) {
        for _ in 0..1000 {
            if link.recv(Duration::from_secs(40)).unwrap() == Some(want) {
                return;
            }
        }
        panic!("理想发送端等不到 {want:#x}");
    }
    fn frame(num: u8, body: &[u8], pad: u8) -> Vec<u8> {
        let size = if body.len() <= 128 { 128 } else { 1024 };
        let mut out = vec![if size == 128 { 1 } else { 2 }, num, !num];
        out.extend_from_slice(body);
        out.resize(3 + size, pad);
        let crc = crate::crc16(&out[3..]);
        out.extend(crc.to_be_bytes());
        out
    }
    until(link, b'C');
    if ymodem {
        link.send(&frame(0, format!("f\0{}\0", data.len()).as_bytes(), 0))
            .unwrap();
        until(link, 6);
        until(link, b'C');
    }
    for (i, chunk) in data.chunks(block).enumerate() {
        link.send(&frame((i + 1) as u8, chunk, 0x1A)).unwrap();
        until(link, 6);
    }
    link.send(&[4]).unwrap();
    for i in 0.. {
        assert!(i < 1000, "理想发送端等不到 EOT 的确认");
        match link.recv(Duration::from_secs(40)).unwrap() {
            Some(6) => break,
            Some(0x15) => link.send(&[4]).unwrap(),
            _ => {}
        }
    }
    if ymodem && !jumps {
        until(link, b'C');
        link.send(&frame(0, &[], 0)).unwrap();
        until(link, 6);
    }
}

const FLASHES: [Flash; 10] = [
    Flash::Even(0),
    Flash::Even(12 * MS),
    // F1 的 2K 页、按 4K 与 128K 扇区擦
    Flash::Pages(2048, 25 * MS, 8 * MS),
    Flash::Pages(4096, 45 * MS, 3 * MS),
    Flash::Pages(128 * 1024, 900 * MS, 6 * MS),
    Flash::FirstSlow(300 * MS, 10 * MS),
    Flash::FirstSlow(1800 * MS, 2 * MS),
    // 每 8 个短块擦一页；开头两三块稍慢
    Flash::Pages(1024, 40 * MS, 24 * MS),
    Flash::Warming(256, 20 * MS, 8 * MS),
    Flash::Warming(3072, 60 * MS, 8 * MS),
];

/// 空等 1 秒回 NAK：自制 bootloader 最常见的写法
const PLAIN: Homemade = Homemade {
    ymodem: false,
    idle: SEC,
    ask: 0x15,
    errors: 10,
    forgives: true,
    repeat: 6,
    says: Says::Nothing,
    flash: Flash::Even(8 * MS),
};

/// 不涉及写 Flash 节奏的变化
fn homemade() -> Vec<Homemade> {
    let mut all = vec![];
    for ymodem in [false, true] {
        for repeat in [6, 0x15, 0] {
            all.push(Homemade {
                ymodem,
                repeat,
                ..PLAIN
            });
        }
        // ferenc-nemeth/stm32-bootloader：错误从不清零，满 3 次即中止
        all.push(Homemade {
            ymodem,
            repeat: 0x15,
            errors: 3,
            forgives: false,
            ..PLAIN
        });
        // 空等半秒就催，什么都用 'C' 回
        all.push(Homemade {
            ymodem,
            idle: SEC / 2,
            ask: b'C',
            repeat: b'C',
            ..PLAIN
        });
    }
    all
}

/// 边收边打印文字的
fn talkative() -> Vec<Homemade> {
    let mut all = vec![];
    for text in [
        "CRC OK\r\n",
        "Block 12 CRC Correct\r\n",
        "OK\r\n",
        "\r\n",
        ".",
        "\0",
        "File received\r\n",
        "C",
    ] {
        for ymodem in [false, true] {
            for repeat in [6, 0x15, 0] {
                let mut says = vec![Says::BeforeAck(text), Says::AfterAck(text)];
                if ymodem {
                    says.extend([Says::AfterInfo(text), Says::AfterEot(text)]);
                }
                // 单独一个 'C' 就是在催，不能算文字
                says.retain(|s| text != "C" || matches!(s, Says::AfterEot(_)));
                all.extend(says.into_iter().map(|says| Homemade {
                    ymodem,
                    repeat,
                    says,
                    ..PLAIN
                }));
            }
        }
    }
    all
}

pub fn st(timeout: Us, hal: bool, mass_erase: Us, flash: Flash) -> Kind {
    Kind::St(StCfg {
        timeout,
        hal,
        mass_erase,
        flash,
    })
}

/// 全部接收端 × 全部擦写方式
pub fn kinds() -> Vec<Kind> {
    let mut all = vec![];
    for flash in FLASHES {
        // HAL：例程用 1 秒，新版 Cube 为 5 秒，另有改成 10 秒与 500 毫秒的
        for timeout in [500 * MS, SEC, 5 * SEC, 10 * SEC] {
            all.push(st(timeout, true, 0, flash));
        }
        // 老版本按空转计数，随主频不同
        for timeout in [100 * MS, 130 * MS, 240 * MS, 600 * MS] {
            all.push(st(timeout, false, 0, flash));
        }
        all.push(Kind::RtThread(flash));
        all.push(Kind::TeraTerm(flash));
        all.push(Kind::ImageBoot(flash, 1500 * MS));
        for ymodem in [false, true] {
            all.push(Kind::UBoot { ymodem, flash });
            all.push(Kind::Lrzsz { ymodem, flash });
        }
        all.push(Kind::Busybox(flash));
        all.extend(
            homemade()
                .into_iter()
                .map(|h| Kind::Homemade(Homemade { flash, ..h })),
        );
    }
    all.extend(talkative().into_iter().map(Kind::Homemade));
    // 收到文件信息后整片擦除
    for erase in [4 * SEC, 25 * SEC] {
        all.push(st(SEC, true, erase, Flash::Even(5 * MS)));
        all.push(st(240 * MS, false, erase, Flash::Even(5 * MS)));
    }
    all
}

/// 线路：(每秒字节, 时延, 告诉发送端的速率)。后者按每字节 11 位算，与引擎一致
fn lines() -> Vec<Line> {
    [
        (11_520, MS, 10_472),
        (92_160, MS, 83_781),
        // 转接芯片攒满 16 毫秒才交货
        (960, 16 * MS, 872),
        // USB 虚拟串口：波特率形同虚设
        (1_000_000, 300, 10_472),
        // 网络：速率未知
        (1_000_000, 2 * MS, 0),
        (92_160, 20 * MS, 0),
        (11_520, 5 * MS, 0),
    ]
    .map(|(bytes_per_sec, latency, declared)| Line {
        bytes_per_sec,
        latency,
        declared,
        ..Line::CLEAN
    })
    .to_vec()
}

/// 固定开销的上限：末块之后再听一会儿，个别接收端此时会多要一次末块；再加收尾
const FIXED: Us = 5 * SEC / 2;

/// 在干净线路上发一次，返回（与理想用时之比，经过，问题）
fn clean_run(kind: Kind, line: Line, seed: u64, len: usize) -> (f64, String, Option<String>) {
    let data = payload(seed, len);
    let ymodem = kind.proto() == Protocol::Ymodem;
    // 确认 EOT 后直接启动的设备，只能靠「一直没有 'C'」得知
    let jumps = matches!(kind, Kind::ImageBoot(..));
    let slow = line.declared > 0 && 1029 * SEC / line.declared > 450 * MS;
    let block = if ymodem && !slow { 1024 } else { 128 };
    let ((), best, _) = kind.receive(line, seed, |l| ideal(l, ymodem, jumps, block, &data));
    let (res, took, got) = kind.receive(line, seed, |l| crate::send(l, kind.proto(), &data));
    let what = format!(
        "{kind:?} {}B/s 时延{} 声称{} len={len}：{:.1}s / 理想 {:.1}s",
        line.bytes_per_sec,
        line.latency,
        line.declared,
        took as f64 / 1e6,
        best as f64 / 1e6
    );
    let intact = same(kind.proto(), got.file(), &data) && got.no_extra();
    let jump = if jumps { 11 * SEC } else { 0 };
    let wrong = if res != Ok(()) || !got.complete || !got.closed || got.gave_up || !intact {
        Some(format!("失败 {res:?} intact={intact}"))
    } else if took > best * 3 / 2 + FIXED + jump {
        Some("太慢".into())
    } else {
        None
    };
    (took as f64 / best as f64, what, wrong)
}

/// 种子即序号。调试构建慢得多，只跑三种长度；`cargo test --release` 才跑全
#[test]
fn every_receiver_on_a_clean_line() {
    let lens = [1000, 1, 5000, 0, 128, 1024, 20_000, 40_000, 100_000];
    let lens = &lens[..if cfg!(debug_assertions) { 3 } else { 9 }];
    let mut cases = vec![];
    for kind in kinds() {
        for line in lines() {
            cases.extend(lens.iter().map(|&len| (kind, line, len)));
        }
    }
    let slowest = std::sync::Mutex::new(vec![]);
    let total = in_parallel(0, cases.len() as u64, |i| {
        let (kind, line, len) = cases[i as usize];
        let (ratio, what, wrong) = clean_run(kind, line, len as u64, len);
        if len == 100_000 {
            slowest.lock().unwrap().push((ratio, what.clone()));
        }
        wrong.map(|w| format!("{w} {what}"))
    });
    let mut slowest = slowest.into_inner().unwrap();
    slowest.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (ratio, what) in slowest.iter().take(5) {
        println!("{ratio:.2} 倍 {what}");
    }
    println!("{} / {} 例有问题", total.len(), cases.len());
    assert!(total.is_empty(), "{total:#?}");
}

/// 上面那张表之外的任意超时、擦写节奏、波特率与时延
#[test]
fn random_receivers_on_a_clean_line() {
    let bad = in_parallel(first_seed(), seeds(), |seed| {
        let mut rng = Rng(seed ^ 0xC3C3);
        let mut upto = |n: Us| rng.below(n + 1);
        let line = match upto(2) {
            0 => {
                let baud = [9600, 19_200, 57_600, 115_200, 460_800, 2_000_000];
                let rate = baud[upto(5) as usize] / 10;
                (rate, upto(2 * MS), rate)
            }
            1 => (800_000 + upto(1_000_000), upto(2 * MS), 960 << upto(7)),
            _ => (20_000 + upto(1_000_000), upto(100 * MS), 0),
        };
        let line = Line {
            bytes_per_sec: line.0,
            latency: line.1,
            declared: line.2,
            ..Line::CLEAN
        };
        // 超时短于一个来回的设备，再理想的发送端也喂不饱
        let block = if (1..2288).contains(&line.declared) {
            133
        } else {
            1029
        };
        let least = block * SEC / line.bytes_per_sec * 5 / 4 + line.latency * 5 / 2 + 110 * MS;
        let flash = match upto(2) {
            0 => Flash::Even(upto(400 * MS)),
            1 => Flash::Pages(1024 << upto(7), upto(2 * SEC), upto(40 * MS)),
            _ => Flash::FirstSlow(upto(12 * SEC), upto(40 * MS)),
        };
        let kind = match upto(12) {
            0..=3 => {
                let timeout = least + upto(1200 * MS) * [1, 8][upto(1) as usize];
                let erase = [0, upto(28 * SEC)][upto(1) as usize];
                st(timeout, upto(1) == 0, erase, flash)
            }
            4 => Kind::RtThread(flash),
            5 => Kind::TeraTerm(flash),
            6 => Kind::ImageBoot(flash, upto(5 * SEC)),
            7 => Kind::UBoot {
                ymodem: upto(1) == 0,
                flash,
            },
            8 => Kind::Lrzsz {
                ymodem: upto(1) == 0,
                flash,
            },
            9 => Kind::Busybox(flash),
            10 => {
                let all = talkative();
                Kind::Homemade(Homemade {
                    flash,
                    ..all[upto(all.len() as u64 - 1) as usize]
                })
            }
            _ => Kind::Homemade(Homemade {
                ymodem: upto(1) == 0,
                idle: SEC / 2 + upto(3 * SEC) * upto(1),
                ask: [b'C', 0x15][upto(1) as usize],
                errors: [3, 5, 10][upto(2) as usize],
                forgives: upto(1) == 0,
                repeat: [6, 0x15, b'C', 0][upto(3) as usize],
                says: Says::Nothing,
                flash,
            }),
        };
        let most = [300, 5000, 60_000][upto(2) as usize];
        let len = upto(most) as usize;
        let (_, what, wrong) = clean_run(kind, line, seed, len);
        wrong.map(|w| format!("seed={seed} {w} {what}"))
    });
    println!("{} 例中 {} 例有问题", seeds(), bad.len());
    assert!(bad.is_empty(), "{bad:#?}");
}

fn noisy_case(seed: u64) -> (Kind, Line, Vec<u8>) {
    let kinds = kinds();
    let mut rng = Rng(seed ^ 0x5A5A);
    let data = payload(seed, rng.below(12_000) as usize);
    let (mut line, _) = noisy_line(&mut rng);
    let kind = kinds[rng.below(kinds.len() as u64) as usize];
    if matches!(kind, Kind::RtThread(_) | Kind::Busybox(_)) {
        // 确认一丢，怎么发都没用：前者不认重复的块，文件里就多出一块；
        // 后者空等 1 秒便扔掉那一块，再发它也只说「已经有了」
        line.noise_in = 0;
    }
    (kind, line, data)
}

/// 内容完好，只多出末块的填充
fn padded(got: &[u8], want: &[u8]) -> bool {
    got.len() < want.len() + 1024
        && got.starts_with(want)
        && got[want.len()..].iter().all(|&b| b == 0x1A)
}

/// 同样的随机噪声，对端换成真实的接收端
#[test]
fn every_receiver_on_a_noisy_line() {
    let t = soak(|seed| {
        let (kind, line, data) = noisy_case(seed);
        let (proto, len) = (kind.proto(), data.len());
        let light = line.noise_out.max(line.noise_in * 20) >= 20_000;
        let (res, _, got) = kind.receive(line, seed, |l| crate::send(l, proto, &data));
        let file = got.file();
        let verdict = match res {
            Err(_) => Verdict::Failed,
            Ok(()) if file.len() >= len && !file.starts_with(&data) => Verdict::Collided,
            Ok(()) if same(proto, file, &data) && got.no_extra() => Verdict::Ok,
            Ok(()) if got.size.is_none() && padded(file, &data) => Verdict::Unnamed,
            Ok(()) => Verdict::FalseSuccess(format!(
                "{kind:?} {line:?} len={len}，收到 {}，声明长度 {:?}",
                got.data.len(),
                got.size
            )),
        };
        (light, verdict)
    });
    // 重噪声下坏块的残渣恰好像个 EOT，ST 例程就以为文件到此为止，之后的应答与正常收完时一模一样
    let allowed = seeds() as usize / 20_000;
    assert!(t.bad.len() <= allowed, "误报成功 {} 例", t.bad.len());
}
