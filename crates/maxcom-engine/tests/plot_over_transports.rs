//! 绘图真实链路：设备日志经 TCP / UDP / Telnet 进入会话，核对最终画出来的通道与数值。

use maxcom_core::plot::buffer::PlotViewQuery;
use maxcom_core::plot::format::{AsciiSplit, DataFormat};
use maxcom_engine::session::{ConnState, LogEntryDto, SessionEvents, SessionManager};
use maxcom_engine::transport::ConnConfig;
use std::io::Write;
use std::net::{TcpListener, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Sink;
impl SessionEvents for Sink {
    fn raw(&self, _: &[u8]) {}
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, _: &ConnState) {}
}

#[derive(Clone, Copy, Debug)]
enum Link {
    Tcp,
    Udp,
    Telnet,
}

/// 故意用不整除行长的块发送，行与中文字符都会被切开
const CHUNK: usize = 1021;

/// 设备端：等主机连上（UDP 等首个报文）后把 `data` 切块发出
fn device(link: Link, data: Vec<u8>) -> ConnConfig {
    let host = String::from("127.0.0.1");
    match link {
        Link::Udp => {
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            let port = sock.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (_, peer) = sock.recv_from(&mut [0u8; 64]).unwrap();
                for c in data.chunks(CHUNK) {
                    sock.send_to(c, peer).unwrap();
                    // UDP 没有流控，发太快会被本机套接字缓冲丢弃
                    std::thread::sleep(Duration::from_micros(300));
                }
            });
            ConnConfig::UdpClient { host, port }
        }
        Link::Tcp | Link::Telnet => {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let (mut s, _) = l.accept().unwrap();
                for c in data.chunks(CHUNK) {
                    s.write_all(c).unwrap();
                }
                // 保持连接，断开会触发重连逻辑
                std::thread::sleep(Duration::from_secs(20));
            });
            match link {
                Link::Tcp => ConnConfig::TcpClient { host, port },
                _ => ConnConfig::Telnet {
                    host,
                    port,
                    cols: None,
                    rows: None,
                },
            }
        }
    }
}

fn run(
    link: Link,
    split: AsciiSplit,
    data: String,
    done: impl Fn(&SessionManager) -> bool,
) -> SessionManager {
    let mgr = SessionManager::new(Arc::new(Sink));
    mgr.set_plot_format(DataFormat::AsciiDelimited {
        delimiter: String::new(),
        filter_prefix: None,
        split,
        channel_count: 0,
    });
    mgr.connect(device(link, data.into_bytes()))
        .expect("connect");
    if matches!(link, Link::Udp) {
        mgr.send(&maxcom_engine::session::SendPayload {
            text: Some("start".into()),
            hex: None,
            newline: "none".into(),
            echo: false,
        })
        .expect("send");
    }
    let t0 = Instant::now();
    while !done(&mgr) && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(10));
    }
    mgr
}

fn all(mgr: &SessionManager) -> maxcom_core::plot::buffer::PlotViewDto {
    mgr.plot_view(&PlotViewQuery {
        last: Some(0),
        max_points: 100_000,
        ..Default::default()
    })
}

#[test]
fn mixed_firmware_log_plots_the_same_over_every_link() {
    const N: usize = 2000;
    let mut log = String::from("ESP-ROM:esp32s3-20210327\r\nI (24) boot: chip revision: v0.2\r\nI (31) wifi: ip 192.168.4.1\r\n");
    for i in 0..N {
        let t = 1000 + i;
        log += &format!("\x1b[0;32mI ({t}) foc: target2={}rpm speed={:.1}rpm iq=-0.{:02}A 温度1：{}℃\x1b[0m\r\n", 500 + i, i as f64 * 0.5, i % 100, 20 + i % 30);
        if i % 50 == 7 {
            log += &format!("W ({t}) wifi: beacon timeout\r\n");
        }
    }
    std::thread::scope(|s| {
        for link in [Link::Tcp, Link::Udp, Link::Telnet] {
            let log = log.clone();
            s.spawn(move || {
                let mgr = run(link, AsciiSplit::Channel, log, |m| all(m).head >= N as u64);
                let v = all(&mgr);
                let names: Vec<_> = v
                    .channels
                    .iter()
                    .map(|c| (c.name.as_str(), c.unit.as_str()))
                    .collect();
                assert_eq!(
                    names,
                    [
                        ("target2", "rpm"),
                        ("speed", "rpm"),
                        ("iq", "A"),
                        ("温度1", "℃")
                    ],
                    "{link:?}"
                );
                assert_eq!((v.head, v.errors), (N as u64, 0), "{link:?}");
                for i in [0, 1, 999, N - 1] {
                    let got: Vec<f64> = v.series.iter().map(|s| s[i]).collect();
                    let want = [
                        500.0 + i as f64,
                        i as f64 * 0.5,
                        -((i % 100) as f64) / 100.0,
                        20.0 + (i % 30) as f64,
                    ];
                    assert!(
                        got.iter().zip(want).all(|(a, b)| (a - b).abs() < 1e-9),
                        "{link:?} #{i} {got:?} != {want:?}"
                    );
                }
            });
        }
    });
}

#[test]
fn fft_packages_arrive_whole_over_every_link() {
    const GROUPS: usize = 30;
    let mut data = String::new();
    for g in 0..GROUPS {
        for ch in ["fft_a", "fft_b"] {
            let v: Vec<String> = (0..1024)
                .map(|i| {
                    if i == 50 + g {
                        "87.5".into()
                    } else {
                        format!("{}.25", i % 3)
                    }
                })
                .collect();
            data += &format!("{ch}: [{}]\n", v.join(", "));
        }
    }
    std::thread::scope(|s| {
        for link in [Link::Tcp, Link::Udp, Link::Telnet] {
            let data = data.clone();
            s.spawn(move || {
                let last = |m: &SessionManager| {
                    let v = all(m);
                    // 过程中任何时刻都不允许出现半组
                    assert!(
                        v.series.iter().all(|s| s.is_empty() || s.len() == 1024),
                        "{link:?} 出现半组"
                    );
                    v.channels.len() == 2 && v.channels.iter().all(|c| c.seq == GROUPS as u64)
                };
                let mgr = run(link, AsciiSplit::Package, data, last);
                let v = all(&mgr);
                assert!(last(&mgr), "{link:?} {:?} 坏行 {}", v.channels, v.errors);
                for s in &v.series {
                    let peak = s
                        .iter()
                        .enumerate()
                        .max_by(|a, b| a.1.total_cmp(b.1))
                        .unwrap();
                    assert_eq!((peak.0, *peak.1), (49 + GROUPS, 87.5), "{link:?}");
                }
            });
        }
    });
}

/// 对端全速发、解析跟不上：读线程等它，每一行都画出来，值与次序不变
#[test]
fn a_flood_is_plotted_completely() {
    const N: usize = 200_000;
    let value = |i: usize| ((i * 7919) % 100_003) as f64 / 8.0 - 5000.0;
    let mut log = String::new();
    for i in 0..N {
        log += &format!("I ({i}) adc: raw={} volt={}\r\n", i, value(i));
    }
    let mgr = SessionManager::new(Arc::new(Sink));
    mgr.set_plot_buffer(N * 2);
    mgr.set_plot_format(DataFormat::AsciiDelimited {
        delimiter: String::new(),
        filter_prefix: None,
        split: AsciiSplit::Channel,
        channel_count: 0,
    });
    mgr.connect(device(Link::Tcp, log.into_bytes())).unwrap();
    let head = || mgr.plot_view(&PlotViewQuery::default()).head as usize;
    let t0 = Instant::now();
    while head() < N && t0.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let v = mgr.plot_view(&PlotViewQuery {
        last: Some(0),
        max_points: N * 2,
        ..Default::default()
    });
    assert_eq!(
        (v.head as usize, v.bucket, v.skipped, v.errors),
        (N, 1, 0, 0)
    );
    assert_eq!(v.channels.len(), 2);
    for i in 0..N {
        assert_eq!((v.series[0][i], v.series[1][i]), (i as f64, value(i)));
    }
}
