//! 离线回放。保留原始数据区，用偏移表定位，调速或暂停前先结算已播放时间。
use chrono::{NaiveDateTime, NaiveTime, Timelike};
use serde::{Deserialize, Serialize};
use std::{
    io::Read,
    ops::Range,
    sync::{Arc, Mutex},
    time::Instant,
};

const MAX_CAPTURE: u64 = 64 * 1024 * 1024;
const DAY: u64 = 86_400_000;

#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    Log,
    HexLog,
    Binary,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", content = "value", rename_all = "snake_case")]
pub enum Action {
    Pause,
    Play,
    Speed(f64),
    Seek(u64),
    Status,
}

#[derive(Debug, Serialize)]
pub struct Progress {
    pub position_ms: u64,
    pub duration_ms: u64,
    pub speed: f64,
    pub playing: bool,
    pub timed: bool,
    pub finished: bool,
}

#[derive(Default)]
struct Timeline {
    origin: Option<u64>,
    last: u64,
    days: u64,
    timed: bool,
}
impl Timeline {
    fn line<'a>(&mut self, data: &'a [u8]) -> &'a [u8] {
        let Some(n) = data.iter().position(|b| *b == b' ') else {
            return data;
        };
        let Ok(prefix) = std::str::from_utf8(&data[..n]) else {
            return data;
        };
        let mut width = n + 1;
        let time = if let Some(v) = prefix
            .strip_prefix("Δ+")
            .and_then(|s| s.strip_suffix("ms"))
            .and_then(|s| s.parse::<u64>().ok())
        {
            self.last.saturating_add(v)
        } else {
            let absolute = if let Some(ms) = prefix
                .strip_prefix('+')
                .and_then(|s| s.strip_suffix("ms"))
                .and_then(|s| s.parse::<u64>().ok())
            {
                ms
            } else if let Some(t) = NaiveTime::parse_from_str(prefix, "%H:%M:%S%.3f")
                .ok()
                .filter(|_| n == 12)
            {
                let value =
                    t.num_seconds_from_midnight() as u64 * 1000 + t.nanosecond() as u64 / 1_000_000;
                if self.origin.is_some_and(|base| {
                    value + self.days + DAY / 2 < base.saturating_add(self.last)
                }) {
                    self.days += DAY;
                }
                value + self.days
            } else if n == 10 && data.get(23) == Some(&b' ') {
                let Some(t) = std::str::from_utf8(&data[..23])
                    .ok()
                    .and_then(|v| NaiveDateTime::parse_from_str(v, "%Y-%m-%d %H:%M:%S%.3f").ok())
                else {
                    return data;
                };
                width = 24;
                t.and_utc().timestamp_millis().max(0) as u64
            } else {
                return data;
            };
            absolute.saturating_sub(*self.origin.get_or_insert(absolute))
        };
        self.last = time.max(self.last);
        self.timed = true;
        // 日志写入端按字符计宽，Δ 是双字节 UTF-8。
        let padding_end = 12 + prefix.len() - prefix.chars().count();
        while width < padding_end && data.get(width) == Some(&b' ') {
            width += 1;
        }
        &data[width..]
    }
}

struct Frame {
    at: u64,
    bytes: Range<usize>,
}
pub struct Capture {
    bytes: Vec<u8>,
    frames: Vec<Frame>,
    timed: bool,
}
impl Capture {
    pub fn load(path: &str, format: Format) -> Result<Self, String> {
        let mut data = Vec::new();
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX_CAPTURE + 1).read_to_end(&mut data))
            .map_err(|e| e.to_string())?;
        Self::parse(data, format)
    }

    pub fn parse(data: Vec<u8>, format: Format) -> Result<Self, String> {
        if data.len() as u64 > MAX_CAPTURE {
            return Err("回放文件不能超过 64 MiB".into());
        }
        if data.is_empty() {
            return Err("抓包文件为空".into());
        }
        let mut frames = Vec::new();
        let mut clock = Timeline::default();
        let mut decoded = Vec::new();
        if matches!(format, Format::Binary) {
            // .bin 是裸字节，没有采集时间。用固定间隔分块，不猜测波特率。
            for start in (0..data.len()).step_by(512) {
                frames.push(Frame {
                    at: frames.len() as u64 * 10,
                    bytes: start..(start + 512).min(data.len()),
                });
            }
        } else {
            let mut end = 0;
            for line in data.split_inclusive(|&b| b == b'\n') {
                if frames.len() >= 1_000_000 {
                    return Err("回放记录超过一百万条".into());
                }
                end += line.len();
                let payload = clock.line(line);
                let bytes = if matches!(format, Format::HexLog) {
                    let start = decoded.len();
                    for byte in std::str::from_utf8(payload)
                        .map_err(|_| "HEX 日志编码错误")?
                        .split_ascii_whitespace()
                    {
                        if byte.len() != 2 {
                            return Err("HEX 日志应为两位十六进制字节".into());
                        }
                        decoded.push(u8::from_str_radix(byte, 16).map_err(|_| "HEX 字节错误")?);
                    }
                    start..decoded.len()
                } else {
                    end - payload.len()..end
                };
                if bytes.is_empty() {
                    continue;
                }
                if clock.last > 365 * DAY {
                    return Err("回放时长异常".into());
                }
                frames.push(Frame {
                    at: clock.last,
                    bytes,
                });
            }
            if !clock.timed {
                for (i, f) in frames.iter_mut().enumerate() {
                    f.at = i as u64 * 10;
                }
            }
        }
        if frames.is_empty() {
            return Err("没有可回放的数据".into());
        }
        Ok(Self {
            bytes: if matches!(format, Format::HexLog) {
                decoded
            } else {
                data
            },
            frames,
            timed: clock.timed,
        })
    }

    pub(crate) fn drive(
        self,
        control: &Replay,
        stop: &std::sync::atomic::AtomicBool,
        mut send: impl FnMut(&[u8]),
        mut boundary: impl FnMut(),
    ) {
        let mut pos = 0;
        let mut offset = 0;
        while !stop.load(std::sync::atomic::Ordering::Relaxed) {
            let mut state = control.0.lock().unwrap();
            if let Some(at) = state.seek.take() {
                pos = self.frames.partition_point(|f| f.at < at);
                offset = 0;
                drop(state);
                boundary();
                continue;
            }
            let now = state.time();
            if state.playing && self.frames.get(pos).is_some_and(|f| f.at <= now) {
                let bytes = &self.bytes[self.frames[pos].bytes.clone()];
                // 长行逐块交给接收流水线，每次都响应暂停和跳转。回调期间不持有控制锁。
                let end = (offset + 8192).min(bytes.len());
                drop(state);
                send(&bytes[offset..end]);
                offset = end;
                if offset == bytes.len() {
                    offset = 0;
                    pos += 1;
                    if pos == self.frames.len() {
                        let mut state = control.0.lock().unwrap();
                        // 发布最后一块期间若已请求 seek，不能再用旧的结束位置覆盖。
                        if state.seek.is_none() {
                            state.playing = false;
                            state.position = state.duration as f64;
                            state.finished = true;
                        }
                    }
                }
            } else {
                let sleep_ms = if state.playing { 2 } else { 25 };
                drop(state);
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
            }
        }
    }
}

struct Clock {
    tick: Instant,
    position: f64,
    duration: u64,
    playing: bool,
    speed: f64,
    seek: Option<u64>,
    timed: bool,
    finished: bool,
}
impl Clock {
    fn time(&self) -> u64 {
        let delta = if self.playing {
            self.tick.elapsed().as_secs_f64() * self.speed * 1000.0
        } else {
            0.0
        };
        ((self.position + delta) as u64).min(self.duration)
    }
}

#[derive(Clone)]
pub(crate) struct Replay(Arc<Mutex<Clock>>);
impl Replay {
    pub(crate) fn new(capture: &Capture) -> Self {
        Self(Arc::new(Mutex::new(Clock {
            tick: Instant::now(),
            position: 0.0,
            duration: capture.frames.last().unwrap().at,
            playing: false,
            speed: 1.0,
            seek: None,
            timed: capture.timed,
            finished: false,
        })))
    }
    pub(crate) fn control(&self, action: Action) -> Result<Progress, String> {
        let mut s = self.0.lock().unwrap();
        let now = s.time();
        match action {
            Action::Status => {}
            Action::Pause => {
                s.position = now as f64;
                s.playing = false;
            }
            Action::Play => {
                if !s.playing {
                    if s.finished {
                        s.seek = Some(0);
                        s.position = 0.;
                        s.finished = false;
                    }
                    s.tick = Instant::now();
                    s.playing = true;
                }
            }
            Action::Seek(ms) => {
                let target = ms.min(s.duration);
                s.seek = Some(target);
                s.position = target as f64;
                s.finished = false;
                s.tick = Instant::now();
            }
            Action::Speed(speed) => {
                if ![0.5, 1.0, 2.0, 5.0].contains(&speed) {
                    return Err("不支持的回放速度".into());
                }
                s.position = now as f64;
                s.speed = speed;
                s.tick = Instant::now();
            }
        }
        Ok(Progress {
            position_ms: s.time(),
            duration_ms: s.duration,
            speed: s.speed,
            playing: s.playing,
            timed: s.timed,
            finished: s.finished,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{ConnState, LogEntryDto, SendPayload, SessionEvents, SessionManager};
    use maxcom_core::plot::format::{AsciiSplit, DataFormat};
    use std::time::Duration;

    #[test]
    fn time_formats_hex_and_untimed_binary() {
        for (log, ms) in [
            ("23:59:59.900 foo\n00:00:00.025 bar\n", 125),
            (
                "2026-04-01 10:00:05.200 foo\n2026-04-01 10:00:05.215 bar\n",
                15,
            ),
            ("Δ+0ms       foo\nΔ+87ms      bar\n", 87),
            ("+145ms      foo\n+244ms      bar\n", 99),
        ] {
            let c = Capture::parse(log.as_bytes().to_vec(), Format::Log).unwrap();
            assert_eq!(c.frames[1].at, ms);
            assert_eq!(&c.bytes[c.frames[1].bytes.clone()], b"bar\n");
        }
        let hex = Capture::parse(b"+123ms      00 8C 7F FF\n".to_vec(), Format::HexLog).unwrap();
        assert_eq!(hex.bytes, [0, 140, 127, 255]);
        assert!(Capture::parse(b"0xzz\n".to_vec(), Format::HexLog).is_err());
        let raw = Capture::parse(vec![0xff; 1025], Format::Binary).unwrap();
        assert!(!raw.timed);
        assert_eq!(raw.frames[2].at, 20);
        assert_eq!(raw.frames[2].bytes, 1024..1025);
    }

    #[derive(Default)]
    struct Events {
        raw: Mutex<Vec<u8>>,
        log: Mutex<Vec<String>>,
    }
    impl SessionEvents for Events {
        fn raw(&self, bytes: &[u8]) {
            self.raw.lock().unwrap().extend_from_slice(bytes);
        }
        fn entries(&self, entries: &[LogEntryDto]) {
            self.log
                .lock()
                .unwrap()
                .extend(entries.iter().map(|e| e.text.clone()));
        }
        fn state(&self, _: &ConnState) {}
    }
    fn wait(mut ready: impl FnMut() -> bool) {
        let now = Instant::now();
        while !ready() {
            assert!(now.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    #[test]
    fn read_only_session_delivers_raw_log_and_plot_then_seeks() {
        let events = Arc::new(Events::default());
        let mgr = SessionManager::new(events.clone());
        mgr.set_plot_format(DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: AsciiSplit::Package,
            channel_count: 0,
        });
        let capture = || {
            Capture::parse(
                b"+100ms      1,2,3\n+160ms      4,5,6\n".to_vec(),
                Format::Log,
            )
            .unwrap()
        };
        let progress = mgr.start_replay(capture()).unwrap();
        assert!(!progress.playing && progress.timed);
        assert_eq!(progress.duration_ms, 60);
        assert!(mgr.start_replay(capture()).is_err());
        assert_eq!(mgr.conn_state().kind.as_deref(), Some("replay"));
        assert!(mgr
            .send(&SendPayload {
                text: Some("must not send".to_owned()),
                hex: None,
                newline: "none".to_owned(),
                echo: true
            })
            .is_err());
        assert_eq!(mgr.io_since(0, 100).1, 0);
        assert!(mgr.set_dtr(true).is_err());
        assert!(mgr.replay_control(Action::Speed(4.0)).is_err());
        for speed in [0.5, 1.0, 2.0, 5.0] {
            assert_eq!(
                mgr.replay_control(Action::Speed(speed)).unwrap().speed,
                speed
            );
        }
        mgr.replay_control(Action::Play).unwrap();
        wait(|| {
            mgr.replay_control(Action::Status).unwrap().finished
                && mgr.plot_snapshot(20).series.first().map(Vec::as_slice)
                    == Some(&[4., 5., 6.][..])
        });
        wait(|| events.log.lock().unwrap().join("").contains("4,5,6"));
        assert_eq!(*events.raw.lock().unwrap(), b"1,2,3\n4,5,6\n");
        mgr.replay_control(Action::Seek(60)).unwrap();
        mgr.replay_control(Action::Play).unwrap();
        wait(|| events.raw.lock().unwrap().len() == 18);
        assert_eq!(*events.raw.lock().unwrap(), b"1,2,3\n4,5,6\n4,5,6\n");
        mgr.stop_replay().unwrap();
        let log = events.log.lock().unwrap().join("");
        assert!(!log.contains("must not send") && !log.contains("[TX FAILED]"));
        assert!(!mgr.is_connected());
        assert!(mgr.stop_replay().is_err());
    }
    #[test]
    fn seek_interrupts_a_large_frame_and_completion_follows_delivery() {
        let mut input = b"+0ms        ".to_vec();
        input.extend(vec![b'a'; 32_768]);
        input.extend_from_slice(b"\n+1ms        tail\n");
        let capture = Capture::parse(input, Format::Log).unwrap();
        let control = Replay::new(&capture);
        let stop = std::sync::atomic::AtomicBool::new(false);
        control.control(Action::Play).unwrap();
        let mut sent = 0;
        let mut boundaries = 0;
        capture.drive(
            &control,
            &stop,
            |bytes| {
                assert!(!control.control(Action::Status).unwrap().finished);
                sent += 1;
                if sent == 1 {
                    assert_eq!(bytes.len(), 8192);
                    control.control(Action::Pause).unwrap();
                    control.control(Action::Seek(1)).unwrap();
                    control.control(Action::Play).unwrap();
                } else {
                    assert_eq!(bytes, b"tail\n");
                    stop.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
            || boundaries += 1,
        );
        assert_eq!((sent, boundaries), (2, 1));
        assert!(control.control(Action::Status).unwrap().finished);
    }

    #[test]
    fn pause_freezes_long_gap_and_stop_interrupts_it() {
        let mgr = SessionManager::new(Arc::new(Events::default()));
        let file = Capture::parse(b"+100ms      a\n+60100ms    b\n".to_vec(), Format::Log).unwrap();
        mgr.start_replay(file).unwrap();
        mgr.replay_control(Action::Play).unwrap();
        wait(|| !mgr.io_since(0, 100).0.is_empty());
        let at = mgr.replay_control(Action::Pause).unwrap().position_ms;
        std::thread::sleep(Duration::from_millis(18));
        assert_eq!(mgr.replay_control(Action::Status).unwrap().position_ms, at);
        let start = Instant::now();
        mgr.disconnect();
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
