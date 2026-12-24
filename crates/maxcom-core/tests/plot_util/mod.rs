//! 绘图解析测试共用的小工具。
#![allow(dead_code)] // 每个测试文件各取所需

use maxcom_core::plot::format::{AsciiSplit, DataFormat};
use maxcom_core::plot::parser::{make_parser, FrameParser};
use maxcom_core::plot::{ChannelInfo, PlotEvent};

pub type Parser = Box<dyn FrameParser>;

pub fn parser(delimiter: &str, prefix: Option<&str>, split: AsciiSplit, count: u32) -> Parser {
    make_parser(&DataFormat::AsciiDelimited {
        delimiter: delimiter.into(),
        filter_prefix: prefix.map(str::to_string),
        split,
        channel_count: count,
    })
    .expect("合法配置")
}

/// 逐点模式，自动列数
pub fn stream(delimiter: &str) -> Parser {
    parser(delimiter, None, AsciiSplit::Channel, 0)
}

/// 分包模式
pub fn package(delimiter: &str, count: u32) -> Parser {
    parser(delimiter, None, AsciiSplit::Package, count)
}

pub fn feed(p: &mut dyn FrameParser, data: &[u8]) -> Vec<PlotEvent> {
    let mut out = Vec::new();
    p.feed_events(data, &mut |e| out.push(e));
    out
}

pub fn rows_of(events: &[PlotEvent]) -> Vec<Vec<f64>> {
    events
        .iter()
        .filter_map(|e| match e {
            PlotEvent::Row(r) => Some(r.clone()),
            _ => None,
        })
        .collect()
}

pub fn reason(p: &dyn FrameParser) -> Option<String> {
    p.preview().and_then(|v| v.reason)
}

pub fn info(name: &str, unit: &str) -> ChannelInfo {
    ChannelInfo {
        name: name.into(),
        unit: unit.into(),
    }
}

pub fn names(p: &dyn FrameParser) -> Vec<String> {
    p.channels().into_iter().map(|c| c.name).collect()
}

pub fn join<T: std::fmt::Display>(items: impl Iterator<Item = T>, sep: &str) -> String {
    items.map(|v| v.to_string()).collect::<Vec<_>>().join(sep)
}

/// 逐位相等；NaN 与 NaN 视为相等
pub fn same(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(x, y)| x == y || (x.is_nan() && y.is_nan()))
}

pub fn same_rows(a: &[Vec<f64>], b: &[Vec<f64>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same(x, y))
}

/// 事件、通道、错误数、预览的完整快照（Debug 文本里 NaN 可比较）
fn outcome(p: &mut dyn FrameParser, chunks: &mut dyn Iterator<Item = &[u8]>) -> String {
    let mut events = Vec::new();
    for c in chunks {
        p.feed_events(c, &mut |e| events.push(e));
    }
    format!(
        "{events:?} {:?} {} {:?}",
        p.channels(),
        p.error_count(),
        p.preview()
    )
}

/// 从每个位置切开、逐字节、以及若干种随机切法，结果都必须和一次喂入相同
pub fn assert_chunking_invariant(label: &str, make: impl Fn() -> Parser, bytes: &[u8]) {
    let whole = outcome(make().as_mut(), &mut std::iter::once(bytes));
    for cut in 1..bytes.len() {
        let (a, b) = bytes.split_at(cut);
        let got = outcome(make().as_mut(), &mut [a, b].into_iter());
        assert_eq!(got, whole, "{label} 在 {cut} 处切开");
    }
    assert_random_chunks(label, &make, bytes, &whole, 1, 1);
    for seed in 1..=8 {
        assert_random_chunks(label, &make, bytes, &whole, seed, 24);
    }
}

/// 按随机长度（1..=max）切块喂入
pub fn assert_random_chunks(
    label: &str,
    make: &impl Fn() -> Parser,
    bytes: &[u8],
    whole: &str,
    seed: u64,
    max: usize,
) {
    let mut rng = Rng::new(seed);
    let mut chunks = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let (a, b) = rest.split_at((1 + rng.below(max)).min(rest.len()));
        chunks.push(a);
        rest = b;
    }
    let got = outcome(make().as_mut(), &mut chunks.into_iter());
    assert_eq!(got, whole, "{label} 随机切块 seed={seed} max={max}");
}

pub fn whole_outcome(make: &impl Fn() -> Parser, bytes: &[u8]) -> String {
    outcome(make().as_mut(), &mut std::iter::once(bytes))
}

/// 确定性伪随机数（xorshift64*）：测试可复现，不引入依赖
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n
    }
}
