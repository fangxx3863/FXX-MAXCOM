//! 发往界面的数据：按窗口确认，来不及处理的先合并，再多就跳过。
//!
//! 界面的处理速度有限，而发事件从不等待：数据一直比它快时，事件无限堆积，内存上涨、窗口失去响应。
//! 这里给每个窗口的每类数据只留 [`IN_FLIGHT`] 批未确认；其余在引擎里攒着合并成下一批。
//! 攒的量也有上限，超出就丢最旧的并记数，由界面注明。**只影响显示**：
//! 捕获、统计、绘图与 MCP 都在更上游取数据，一个字节不少。
//!
//! 没有积压时每批立即发出，内容与顺序不变。

use crate::session::LogEntryDto;
use serde::Deserialize;
use std::collections::VecDeque;
use std::sync::{Condvar, Mutex};

/// 每个窗口每类数据最多有几批发出去了还没确认
const IN_FLIGHT: usize = 2;
/// 一批最多多少，免得单批就让界面停顿
const BATCH_ROWS: usize = 4000;
const BATCH_BYTES: usize = 1024 * 1024;
/// 终端解析比收发区入队慢得多，原始字节一批要小些
const BATCH_RAW: usize = 256 * 1024;
/// 攒着的上限：界面忙上几秒也不必跳过
const MAX_ROWS: usize = 40_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_RAW: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// 原始字节（终端、协议页）
    Raw,
    /// 日志行（收发页）
    Entries,
}

/// 交给界面的一条消息。`S` = 状态类事件，原样转交
#[derive(Debug)]
pub enum Msg<S> {
    Raw {
        window: String,
        session: String,
        /// 这批之前跳过了多少字节
        skipped: u64,
        data: Vec<u8>,
    },
    Entries {
        window: String,
        session: String,
        /// 这批之前跳过了多少行
        skipped: u64,
        anchor_ms: u64,
        items: Vec<LogEntryDto>,
    },
    State(S),
}

#[derive(Default)]
struct Backlog {
    session: String,
    raw: VecDeque<u8>,
    items: VecDeque<LogEntryDto>,
    /// `items` 占用的字节数
    bytes: usize,
    anchor_ms: u64,
    skipped: u64,
    /// 最后丢掉的是未完的行（它的行尾还没到）
    torn: bool,
}

/// 一个窗口订阅的一类数据
struct Stream {
    window: String,
    kind: Kind,
    /// 只要某个会话的（弹出小窗）；`None` = 全部
    only: Option<String>,
    in_flight: usize,
    /// 有积压的会话，轮流发，免得一个刷屏的标签页饿死其他的
    backlogs: VecDeque<Backlog>,
}

struct Inner<S> {
    streams: Vec<Stream>,
    /// 不受确认约束、按序发出的：状态事件，以及必须排在它前面的数据
    urgent: VecDeque<Msg<S>>,
}

pub struct Outbox<S> {
    inner: Mutex<Inner<S>>,
    wake: Condvar,
}

impl<S> Default for Outbox<S> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                streams: Vec::new(),
                urgent: VecDeque::new(),
            }),
            wake: Condvar::new(),
        }
    }
}

impl<S> Outbox<S> {
    /// 窗口开始接收某类数据；重复调用（页面重新加载）从头开始
    pub fn attach(&self, window: &str, kind: Kind, only: Option<String>) {
        let mut g = self.inner.lock().unwrap();
        g.streams.retain(|s| s.window != window || s.kind != kind);
        g.streams.push(Stream {
            window: window.into(),
            kind,
            only,
            in_flight: 0,
            backlogs: VecDeque::new(),
        });
    }

    /// 窗口已关闭
    pub fn detach(&self, window: &str) {
        let mut g = self.inner.lock().unwrap();
        g.streams.retain(|s| s.window != window);
    }

    /// 窗口处理完一批
    pub fn ack(&self, window: &str, kind: Kind) {
        let mut g = self.inner.lock().unwrap();
        for s in g.streams.iter_mut() {
            if s.window == window && s.kind == kind {
                s.in_flight = s.in_flight.saturating_sub(1);
            }
        }
        self.wake.notify_one();
    }

    pub fn raw(&self, session: &str, data: &[u8]) {
        self.push(session, Kind::Raw, |b| b.push_raw(data));
    }

    pub fn entries(&self, session: &str, items: &[LogEntryDto], anchor_ms: u64) {
        self.push(session, Kind::Entries, |b| {
            b.anchor_ms = anchor_ms;
            b.push_items(items);
        });
    }

    fn push(&self, session: &str, kind: Kind, add: impl Fn(&mut Backlog)) {
        let mut g = self.inner.lock().unwrap();
        for s in g.streams.iter_mut() {
            if s.kind == kind && s.only.as_deref().is_none_or(|o| o == session) {
                let at = match s.backlogs.iter().position(|b| b.session == session) {
                    Some(i) => i,
                    None => {
                        s.backlogs.push_back(Backlog {
                            session: session.into(),
                            ..Default::default()
                        });
                        s.backlogs.len() - 1
                    }
                };
                add(&mut s.backlogs[at]);
            }
        }
        self.wake.notify_one();
    }

    /// 状态类事件：不等确认，但此前的数据要排在它前面（否则「已连接」会落在上一条链路的数据之前）
    pub fn state(&self, session: &str, event: S) {
        let mut g = self.inner.lock().unwrap();
        let g = &mut *g;
        for s in g.streams.iter_mut() {
            if let Some(i) = s.backlogs.iter().position(|b| b.session == session) {
                let mut b = s.backlogs.remove(i).unwrap();
                s.in_flight += 1;
                g.urgent
                    .push_back(b.take(&s.window, s.kind, usize::MAX, usize::MAX));
            }
        }
        g.urgent.push_back(Msg::State(event));
        self.wake.notify_one();
    }

    /// 取下一条，没有就等。只该有一个线程在取，顺序由它保证
    pub fn next(&self) -> Msg<S> {
        let mut g = self.inner.lock().unwrap();
        loop {
            if let Some(m) = g.pop() {
                return m;
            }
            g = self.wake.wait(g).unwrap();
        }
    }

    pub fn try_next(&self) -> Option<Msg<S>> {
        self.inner.lock().unwrap().pop()
    }
}

impl<S> Inner<S> {
    fn pop(&mut self) -> Option<Msg<S>> {
        if let Some(m) = self.urgent.pop_front() {
            return Some(m);
        }
        let i = (self.streams.iter())
            .position(|s| s.in_flight < IN_FLIGHT && !s.backlogs.is_empty())?;
        let mut s = self.streams.remove(i);
        let mut b = s.backlogs.pop_front()?;
        let msg = b.take(
            &s.window,
            s.kind,
            BATCH_ROWS,
            match s.kind {
                Kind::Raw => BATCH_RAW,
                Kind::Entries => BATCH_BYTES,
            },
        );
        if !b.is_empty() {
            s.backlogs.push_back(b);
        }
        s.in_flight += 1;
        self.streams.push(s); // 轮到下一个窗口 / 下一类
        Some(msg)
    }
}

impl Backlog {
    fn is_empty(&self) -> bool {
        self.raw.is_empty() && self.items.is_empty()
    }

    fn push_raw(&mut self, data: &[u8]) {
        self.raw.extend(data);
        if self.raw.len() <= MAX_RAW {
            return;
        }
        // 一次让出一半，并从行首接上：从转义序列中间接上，后面的颜色与光标全乱
        let mut cut = self.raw.len() - MAX_RAW / 2;
        let line = self.raw.range(cut..).take(4096).position(|&c| c == b'\n');
        cut += line.map_or(0, |i| i + 1);
        self.raw.drain(..cut);
        self.skipped += cut as u64;
    }

    fn push_items(&mut self, items: &[LogEntryDto]) {
        for e in items {
            self.bytes += size(e);
            self.items.push_back(e.clone());
            // 行首丢了就丢完整行，从下一行接上。缺口的注明不能跟着丢：并成一条留在最前面
            let mut gap: Option<LogEntryDto> = None;
            while self.items.len() > MAX_ROWS
                || (self.items.len() > 1 && (self.bytes > MAX_BYTES || self.torn))
            {
                let e = self.items.pop_front().unwrap();
                self.bytes -= size(&e);
                if e.skipped > 0 {
                    let before = gap.map_or(0, |g| g.skipped);
                    gap = Some(LogEntryDto::gap(e.ts_ms, before + e.skipped));
                    self.torn = false; // 缺口之后本就另起一行
                    continue;
                }
                self.skipped += u64::from(!e.partial);
                self.torn = e.partial;
            }
            if let Some(g) = gap {
                self.bytes += size(&g);
                self.items.push_front(g);
            }
        }
    }

    fn take<S>(&mut self, window: &str, kind: Kind, rows: usize, bytes: usize) -> Msg<S> {
        let (window, session) = (window.to_string(), self.session.clone());
        let skipped = std::mem::take(&mut self.skipped) + u64::from(self.torn);
        self.torn = false;
        match kind {
            Kind::Raw => Msg::Raw {
                window,
                session,
                skipped,
                data: self.raw.drain(..self.raw.len().min(bytes)).collect(),
            },
            Kind::Entries => {
                let mut n = 0;
                let mut sum = 0;
                for e in self.items.iter().take(rows) {
                    sum += size(e);
                    if n > 0 && sum > bytes {
                        sum -= size(e);
                        break;
                    }
                    n += 1;
                }
                self.bytes -= sum;
                Msg::Entries {
                    window,
                    session,
                    skipped,
                    anchor_ms: self.anchor_ms,
                    items: self.items.drain(..n).collect(),
                }
            }
        }
    }
}

/// 占用的字节数（发给界面的 JSON 大致同量级）
fn size(e: &LogEntryDto) -> usize {
    let segments: usize = e
        .segments
        .iter()
        .chain(e.repaint.iter().flatten())
        .map(|s| s.text.len() + 48)
        .sum();
    e.text.len() + e.raw_hex.len() + segments + 96
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(n: usize) -> LogEntryDto {
        LogEntryDto {
            ts_ms: n as u64,
            text: format!("line {n}"),
            segments: vec![],
            repaint: None,
            raw_hex: String::new(),
            partial: false,
            dir: Default::default(),
            skipped: 0,
        }
    }

    fn items(from: usize, to: usize) -> Vec<LogEntryDto> {
        (from..to).map(item).collect()
    }

    #[test]
    fn gaps_survive_skipping() {
        let o = Outbox::<()>::default();
        o.attach("main", Kind::Entries, None);
        let gap = |n| [LogEntryDto::gap(0, n)];
        o.entries("a", &gap(5), 0);
        o.entries("a", &items(0, 10), 0);
        o.entries("a", &gap(7), 0);
        o.entries("a", &items(10, MAX_ROWS + 10), 0);
        let mut skipped = 0;
        let mut got = vec![];
        while let Some(Msg::Entries {
            skipped: n, items, ..
        }) = o.try_next()
        {
            skipped += n;
            got.extend(items.iter().map(|e| (e.ts_ms, e.skipped)));
            o.ack("main", Kind::Entries);
        }
        assert_eq!(got[0], (0, 12), "两处缺口并成一条");
        assert_eq!(got.last(), Some(&(MAX_ROWS as u64 + 9, 0)));
        assert_eq!(skipped as usize + got.len() - 1, MAX_ROWS + 10);
    }

    /// 取出全部能取的，返回 (会话, 跳过数, 各行序号)
    fn drain(o: &Outbox<&'static str>, ack: Option<Kind>) -> Vec<(String, u64, Vec<u64>)> {
        let mut out = vec![];
        while let Some(m) = o.try_next() {
            match m {
                Msg::Entries {
                    window,
                    session,
                    skipped,
                    items,
                    ..
                } => {
                    out.push((session, skipped, items.iter().map(|e| e.ts_ms).collect()));
                    if let Some(k) = ack {
                        o.ack(&window, k);
                    }
                }
                Msg::State(s) => out.push((s.into(), 0, vec![])),
                Msg::Raw { .. } => panic!("没有订阅原始字节"),
            }
        }
        out
    }

    #[test]
    fn passes_every_batch_on_at_once_when_the_window_keeps_up() {
        let o = Outbox::default();
        o.entries("a", &items(0, 1), 7); // 还没有窗口在听
        o.attach("main", Kind::Entries, None);
        let mut n = 0;
        for size in [1, 2, 700, 1, 1000] {
            o.entries("a", &items(n, n + size), 7);
            let got = drain(&o, Some(Kind::Entries));
            assert_eq!(got.len(), 1);
            assert_eq!(got[0].1, 0);
            assert_eq!(got[0].2, (n as u64..(n + size) as u64).collect::<Vec<_>>());
            n += size;
        }
    }

    #[test]
    fn merges_while_waiting_and_then_loses_nothing() {
        let o = Outbox::default();
        o.attach("main", Kind::Entries, None);
        for n in 0..20_000 {
            o.entries("a", &[item(n)], 7);
            if n == 0 || n == 1 {
                assert!(o.try_next().is_some());
            } else {
                assert!(o.try_next().is_none(), "两批未确认，先攒着");
            }
        }
        o.ack("main", Kind::Entries);
        let got = drain(&o, Some(Kind::Entries));
        assert!(got
            .iter()
            .all(|(_, skipped, v)| *skipped == 0 && v.len() <= BATCH_ROWS));
        let all: Vec<u64> = got.into_iter().flat_map(|(_, _, v)| v).collect();
        assert_eq!(all, (2..20_000).collect::<Vec<_>>());
    }

    /// 界面一直不确认：内存有界，跳过的行数恰好对得上
    #[test]
    fn a_stuck_window_skips_the_oldest_and_counts_them() {
        for chunk in [1, 37, 45_000] {
            let o = Outbox::default();
            o.attach("main", Kind::Entries, None);
            let total = 200_000;
            for from in (0..total).step_by(chunk) {
                o.entries("a", &items(from, (from + chunk).min(total)), 7);
                if from % 997 != 0 {
                    continue;
                }
                let g = o.inner.lock().unwrap();
                let b = &g.streams[0].backlogs[0];
                assert!(b.items.len() <= MAX_ROWS && b.bytes <= MAX_BYTES + 1000);
                assert_eq!(b.bytes, b.items.iter().map(size).sum::<usize>());
            }
            let got = drain(&o, Some(Kind::Entries));
            let mut next = 0;
            for (_, skipped, v) in got {
                next += skipped;
                assert_eq!(v, (next..next + v.len() as u64).collect::<Vec<_>>());
                next += v.len() as u64;
            }
            assert_eq!(next, total as u64);
        }
    }

    #[test]
    fn long_lines_are_limited_by_size() {
        let o = Outbox::<&str>::default();
        o.attach("main", Kind::Entries, None);
        let mut big = item(0);
        big.text = "x".repeat(400_000);
        for _ in 0..200 {
            o.entries("a", &[big.clone()], 7);
        }
        let mut seen = 0;
        while let Some(Msg::Entries { skipped, items, .. }) = o.try_next() {
            assert!(items.len() <= 2, "单批不超过 {BATCH_BYTES} 字节");
            seen += skipped + items.len() as u64;
            o.ack("main", Kind::Entries);
        }
        assert_eq!(seen, 200);
        big.text = "x".repeat(MAX_BYTES * 2);
        o.entries("a", &[big], 7);
        assert!(o.try_next().is_some(), "再长的一行也要发出去");
    }

    /// 一行分几段到达：不留半行，也不悄悄丢
    #[test]
    fn skips_whole_lines_when_they_arrive_in_pieces() {
        let o = Outbox::<&str>::default();
        o.attach("main", Kind::Entries, None);
        let total = 60_000;
        for n in 0..total * 3 {
            let mut e = item(n / 3);
            e.partial = n % 3 < 2;
            o.entries("a", &[e], 7);
        }
        let mut next = 0;
        let mut pieces = 0;
        while let Some(Msg::Entries { skipped, items, .. }) = o.try_next() {
            next += skipped;
            for e in items {
                assert_eq!((e.ts_ms, e.partial), (next, pieces < 2));
                pieces = (pieces + 1) % 3;
                next += u64::from(pieces == 0);
            }
            o.ack("main", Kind::Entries);
        }
        assert_eq!((next, pieces), (total as u64, 0));

        // 一直没有换行的长行：也要说跳过了
        for _ in 0..3 {
            let mut e = item(0);
            (e.partial, e.text) = (true, "x".repeat(MAX_BYTES));
            o.entries("a", &[e], 7);
        }
        assert!(matches!(
            o.try_next(),
            Some(Msg::Entries { skipped: 1, .. })
        ));
    }

    #[test]
    fn state_comes_after_the_data_before_it() {
        let o = Outbox::default();
        o.attach("main", Kind::Entries, None);
        for n in 0..3000 {
            o.entries("a", &[item(n)], 7);
        }
        o.entries("b", &[item(0)], 7);
        o.state("a", "a 已断开");
        o.entries("a", &[item(3000)], 7);
        let got = drain(&o, Some(Kind::Entries));
        let names: Vec<_> = got.iter().map(|g| (g.0.as_str(), g.2.len())).collect();
        assert_eq!(names, [("a", 3000), ("a 已断开", 0), ("b", 1), ("a", 1)]);
    }

    #[test]
    fn a_flooding_session_or_window_does_not_starve_the_others() {
        let o = Outbox::<&str>::default();
        o.attach("main", Kind::Entries, None);
        o.attach("popup-1", Kind::Entries, Some("a".into()));
        o.entries("a", &items(0, BATCH_ROWS * 8), 7);
        o.entries("b", &[item(0)], 7);
        // 小窗一直不确认，也不影响主窗口
        let mut main = vec![];
        let mut popup = 0;
        while let Some(Msg::Entries {
            window, session, ..
        }) = o.try_next()
        {
            if window == "main" {
                main.push(session);
                o.ack("main", Kind::Entries);
            } else {
                assert_eq!(session, "a");
                popup += 1;
            }
        }
        assert_eq!(popup, IN_FLIGHT);
        assert_eq!(main.len(), 9);
        assert_eq!(main[1], "b", "轮流发");
        o.detach("popup-1");
        o.attach("main", Kind::Entries, None); // 页面重新加载：不欠旧账
        assert!(o.try_next().is_none());
        assert_eq!(o.inner.lock().unwrap().streams.len(), 1);
    }

    #[test]
    fn raw_bytes_resume_at_a_line_start() {
        let o = Outbox::<&str>::default();
        o.attach("main", Kind::Raw, None);
        let line = b"\x1b[32mok\x1b[0m 0123456789\r\n";
        let mut sent = 0;
        while sent < MAX_RAW * 3 {
            o.raw("a", line);
            sent += line.len();
        }
        let (mut got, mut skips) = (0, 0);
        while let Some(Msg::Raw { skipped, data, .. }) = o.try_next() {
            assert!(data.len() <= BATCH_RAW);
            if skipped > 0 {
                assert!(data.starts_with(line));
                skips += 1;
            }
            got += skipped as usize + data.len();
            o.ack("main", Kind::Raw);
        }
        assert_eq!((got, skips), (sent, 1));
    }
}
