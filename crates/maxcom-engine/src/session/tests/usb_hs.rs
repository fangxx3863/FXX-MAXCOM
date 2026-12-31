//! 无硬件峰值复现。只替换设备读端，复用会话的读线程、总线、日志、绘图和临时文件捕获。
//! cargo test --release -p maxcom-engine --lib usb_hs_preview -- --ignored --nocapture

use super::{ConnState, ControlLines, LogEntryDto, Pins, SessionEvents, SessionManager};
use crate::transport::{ConnConfig, ConnPair, TransportRead};
use std::io;
use std::sync::{
    atomic::{AtomicU64, Ordering::Relaxed},
    Arc,
};
use std::time::{Duration, Instant};

const RATE: usize = 60_000_000; // 480 Mbit/s 合成输入，不代表物理 USB 有效载荷速率
const TOTAL: usize = RATE * 2;

struct Stream {
    data: [u8; 4096],
    sent: usize,
    started: Option<Instant>,
}

impl TransportRead for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.sent == TOTAL {
            std::thread::sleep(Duration::from_millis(2));
            return Ok(0);
        }
        let start = self.started.get_or_insert_with(Instant::now);
        if self.sent.is_multiple_of(256 * 1024) {
            let due = Duration::from_secs_f64(self.sent as f64 / RATE as f64);
            std::thread::sleep(due.saturating_sub(start.elapsed()));
        }
        let n = buf.len().min(self.data.len()).min(TOTAL - self.sent);
        buf[..n].copy_from_slice(&self.data[..n]);
        self.sent += n;
        Ok(n)
    }
}

#[derive(Default)]
struct Monitor {
    raw: AtomicU64,
    peak: AtomicU64,
    skipped: AtomicU64,
    lag: AtomicU64,
}

impl SessionEvents for Monitor {
    fn raw(&self, data: &[u8]) {
        self.raw.fetch_add(data.len() as u64, Relaxed);
    }

    fn entries(&self, batch: &[LogEntryDto]) {
        self.peak.fetch_max(batch.len() as u64, Relaxed);
        self.skipped
            .fetch_add(batch.iter().map(|e| e.skipped).sum(), Relaxed);
        if let Some(row) = batch.iter().find(|e| e.skipped == 0) {
            self.lag.fetch_max(
                super::super::clock::now_mono_ms().saturating_sub(row.ts_ms),
                Relaxed,
            );
        }
    }

    fn state(&self, _: &ConnState) {}
}

#[test]
#[ignore = "每组捕获 120 MB，需发布构建与足够的临时磁盘空间"]
fn usb_hs_preview() {
    for (name, data) in [
        ("binary", std::array::from_fn(|i| i as u8)),
        ("no newline", [0xa5; 4096]),
        (
            "plot",
            std::array::from_fn(|i| b"10,15,23,36,101\n"[i % 16]),
        ),
        ("empty lines", [b'\n'; 4096]),
    ] {
        let ev = Arc::new(Monitor::default());
        let mgr = SessionManager::new(ev.clone());
        let pair = ConnPair {
            read: Box::new(Stream {
                data,
                sent: 0,
                started: None,
            }),
            write: Box::new(Pins::default()),
            label: "USB HS mock".into(),
        };
        let cfg = ConnConfig::Winusb {
            vid: 1,
            pid: 2,
            serial: None,
            interface: None,
            in_ep: 0,
            out_ep: 0,
        };
        mgr.set_plot_format(maxcom_core::plot::format::DataFormat::AsciiDelimited {
            delimiter: "auto".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 0,
        });
        mgr.start_capture().unwrap();
        let mut active = mgr.active.lock().unwrap();
        let start = Instant::now();
        mgr.install(&mut active, cfg, pair, ControlLines::default(), true, None)
            .unwrap();
        drop(active);
        let mut poll = Duration::ZERO;
        while ev.raw.load(Relaxed) < TOTAL as u64 && start.elapsed().as_secs() < 15 {
            std::thread::sleep(Duration::from_millis(20));
            let t = Instant::now();
            let _ = mgr.stats();
            let _ = mgr.plot_snapshot(128);
            poll = poll.max(t.elapsed());
        }
        let elapsed = start.elapsed();
        assert_eq!(ev.raw.load(Relaxed), TOTAL as u64);
        assert_eq!(mgr.stats().rx_bytes, TOTAL as u64);
        assert_eq!(mgr.capture_state(), (true, TOTAL as u64, 0));

        let stop = Instant::now();
        mgr.disconnect();
        let peak = ev.peak.load(Relaxed);
        println!("{name}: {elapsed:.2?} for {TOTAL} bytes, longest poll {poll:.2?}, peak rows {peak}, max log lag {}ms, log/plot skipped {}/{}, close {:.2?}",
            ev.lag.load(Relaxed), ev.skipped.load(Relaxed), mgr.plot_view(&Default::default()).skipped, stop.elapsed());
        assert!((1..=4096).contains(&peak));
    }
}
