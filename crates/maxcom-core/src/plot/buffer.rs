//! 绘图缓冲门面：格式、解析器、存储、冻结快照归一把锁管。
//!
//! 此前格式/通道名/存储各自加锁，热切换格式的瞬间旧解析器的数据会写进新存储。
//! 这里把「字节 → 事件 → 存储 → 视图」收成一个纯逻辑对象，引擎只负责加锁转发。

use super::analysis::{self, Analyzer};
use super::format::{AsciiSplit, DataFormat};
use super::parser::{make_parser, FrameParser};
use super::store::{plan_view, ChannelMetrics, PackageStore, StreamStore};
use super::wire::{nullable, nullable_series};
use super::{ChannelInfo, LinePreview, PlotEvent};
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::time::{Duration, Instant};

pub const DEFAULT_CAPACITY: usize = 100_000;
const MIN_CAPACITY: usize = 100;
const MAX_CAPACITY: usize = 1_000_000;

#[derive(Debug, Clone)]
enum Data {
    Stream(StreamStore),
    Package(PackageStore),
}

impl Data {
    fn new(package: bool, channels: usize, capacity: usize) -> Self {
        if package {
            Self::Package(PackageStore::new(channels))
        } else {
            Self::Stream(StreamStore::new(channels, capacity))
        }
    }
    fn channel_count(&self) -> usize {
        match self {
            Self::Stream(s) => s.channel_count(),
            Self::Package(p) => p.channel_count(),
        }
    }
    fn first(&self) -> u64 {
        match self {
            Self::Stream(s) => s.first(),
            Self::Package(_) => 0,
        }
    }
    fn head(&self) -> u64 {
        match self {
            Self::Stream(s) => s.head(),
            Self::Package(p) => p.max_len() as u64,
        }
    }
}

/// 一份可独立查询的波形：实时态与冻结态同构，视图代码无需区分。
#[derive(Debug, Clone)]
struct Wave {
    data: Data,
    channels: Vec<ChannelInfo>,
    /// 序号体系的版本：变化即旧视口作废（换格式、清空、列结构改变）
    epoch: u64,
    /// 内容版本：任何改动都递增
    rev: u64,
}

/// 视图查询。`last` 优先：取最新 N 点（0 = 全部）；否则取 `[start, end)`。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotViewQuery {
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub last: Option<u64>,
    /// 每通道最多返回的点数；0 = 只要状态与统计
    pub max_points: usize,
    /// 查冻结快照（未冻结时回落到实时数据）
    pub held: bool,
    /// 上次相同查询拿到的 `(epoch, rev)`；没变化就只回一个 `unchanged`
    pub since: Option<(u64, u64)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ChannelDto {
    pub name: String,
    pub unit: String,
    /// 最新值（不受视口影响）
    #[serde(with = "nullable")]
    pub last: f64,
    /// 样本数；分包模式为当前组长
    pub len: u64,
    /// 分包模式：已收到的组数
    pub seq: u64,
}

/// 视图 DTO：第 i 个点横坐标 = `x0 + i * dx`（绝对序号）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlotViewDto {
    pub package: bool,
    pub epoch: u64,
    pub rev: u64,
    pub unchanged: bool,
    /// 本次数据来自冻结快照
    pub held: bool,
    /// 冻结期间实时侧新到的样本（组）数
    pub pending: u64,
    pub first: u64,
    pub head: u64,
    pub start: u64,
    pub end: u64,
    pub bucket: u64,
    pub x0: u64,
    pub dx: u64,
    pub capacity: usize,
    pub errors: u64,
    /// 来不及解析而跳过的字节数
    pub skipped: u64,
    /// 格式配置无法使用的原因（帧头写错等）
    pub config_error: Option<String>,
    pub channels: Vec<ChannelDto>,
    #[serde(with = "nullable_series")]
    pub series: Vec<Vec<f64>>,
    /// 视口内统计
    pub metrics: Vec<Option<ChannelMetrics>>,
    pub preview: Option<LinePreview>,
}

/// 全量导出参数；`x_name` 非空时多输出一列换算后的横坐标
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlotCsvQuery {
    pub start: Option<u64>,
    pub end: Option<u64>,
    pub held: bool,
    /// 只导出这些通道；空 = 全部
    pub channels: Vec<usize>,
    pub x_name: String,
    pub x_start: f64,
    pub x_step: f64,
}

/// 导出内容：在锁内取数，锁外慢慢写盘
#[derive(Debug, Clone)]
pub struct CsvTable {
    first: u64,
    names: Vec<String>,
    columns: Vec<Vec<f64>>,
    x: Option<(String, f64, f64)>,
}

pub struct PlotBuffer {
    analysis: Option<Analyzer>,
    format: Option<DataFormat>,
    parser: Option<Box<dyn FrameParser>>,
    config_error: Option<String>,
    capacity: usize,
    live: Wave,
    held: Option<Wave>,
    /// 累计收到的样本（组）数；只增不减，波形重建也不归零
    received: u64,
    /// 冻结时刻的 `received`
    held_mark: u64,
    /// 下一行起换新的列结构
    relayout: bool,
    /// 收到的最后一个字节不是换行：此刻换成文本解析器，会从半行开始
    mid_line: bool,
    /// 接通以来收到过换行：此后的行边界是可信的
    line_seen: bool,
    /// 链路刚接通、且设备可能早就在发：据首包到得多快判断是否接在半行中间
    joined_at: Option<Instant>,
    /// 清空以来跳过的字节数，见 [`Self::skip_gap`]
    skipped: u64,
}

/// 接通后这么快就有数据，说明设备正在连续发送，第一行多半只剩后半截
const JOIN_GAP: Duration = Duration::from_millis(50);

impl Default for PlotBuffer {
    fn default() -> Self {
        Self {
            analysis: None,
            format: None,
            parser: None,
            config_error: None,
            capacity: DEFAULT_CAPACITY,
            live: Wave {
                data: Data::new(false, 1, DEFAULT_CAPACITY),
                channels: vec![ChannelInfo::default()],
                epoch: 0,
                rev: 0,
            },
            held: None,
            received: 0,
            held_mark: 0,
            relayout: false,
            mid_line: false,
            line_seen: false,
            joined_at: None,
            skipped: 0,
        }
    }
}

fn is_package(fmt: Option<&DataFormat>) -> bool {
    matches!(
        fmt,
        Some(DataFormat::AsciiDelimited {
            split: AsciiSplit::Package,
            ..
        })
    )
}

impl PlotBuffer {
    /// 设置格式。与当前相同则什么都不做：每次重连前端都会重发一遍，波形不该因此清空。
    pub fn set_format(&mut self, fmt: DataFormat) {
        if self.format.as_ref() == Some(&fmt) {
            return;
        }
        match make_parser(&fmt) {
            Ok(mut p) => {
                if self.mid_line {
                    p.skip_partial();
                }
                if self.line_seen {
                    p.trust_first_line();
                }
                self.parser = Some(p);
                self.config_error = None;
            }
            Err(e) => {
                self.parser = None;
                self.config_error = Some(e.to_string());
            }
        }
        self.format = Some(fmt);
        self.held = None;
        self.rebuild();
    }

    /// 改容量：保留最新数据，且此后换格式也沿用该容量
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.clamp(MIN_CAPACITY, MAX_CAPACITY);
        if let Data::Stream(s) = &mut self.live.data {
            s.set_capacity(self.capacity);
        }
        self.live.rev += 1;
    }

    /// 清空波形并重新识别通道（误识别的通道由此消失）
    pub fn clear(&mut self) {
        if let Some(p) = &mut self.parser {
            p.forget();
            if self.line_seen {
                p.trust_first_line();
            }
        }
        self.held = None;
        self.rebuild();
    }

    /// 无帧头的二进制错位时跳过 1 字节重新对齐；已画出的波形保留。
    /// 其余格式各有边界（换行、帧头），会自己对齐，跳字节只会弄坏手上的半行。
    pub fn skip_one(&mut self) {
        if let (Some(DataFormat::SimpleBinary { .. }), Some(p)) = (&self.format, &mut self.parser) {
            p.skip_one();
        }
    }

    /// 新链路：丢掉上一条链路的半截数据，波形与通道保留。
    /// `midstream`：设备不等人连上就在发（串口、RTT…），首行可能是残行；
    /// 网络连接从对端的第一个字节开始，首行可信。
    pub fn on_link_up(&mut self, midstream: bool) {
        self.reset_stream_analysis();
        if let Some(p) = &mut self.parser {
            p.resync();
        }
        self.mid_line = false;
        self.line_seen = false;
        self.joined_at = midstream.then(Instant::now);
    }

    /// 来不及解析，此处跳过了 `n` 字节：丢掉半行 / 半帧重新对齐，曲线在此断开
    pub fn skip_gap(&mut self, n: u64) {
        self.reset_stream_analysis();
        self.skipped += n;
        self.live.rev += 1;
        self.mid_line = true;
        self.joined_at = None;
        let Some(p) = &mut self.parser else {
            return;
        };
        p.skip_gap(n);
        if let Data::Stream(s) = &mut self.live.data {
            if s.head() > 0 {
                self.received += 1;
                s.push_frame(&[]); // 各通道补 NaN
            }
        }
    }

    /// 按格式声明的通道数重建空存储；0（自动）先占 1 通道
    fn rebuild(&mut self) {
        if let Some(a) = &mut self.analysis {
            a.reset_stream(false);
        }
        let n = self
            .format
            .as_ref()
            .map_or(1, |f| f.channel_count().max(1) as usize);
        self.live.data = Data::new(is_package(self.format.as_ref()), n, self.capacity);
        self.live.channels = vec![ChannelInfo::default(); n];
        self.relayout = false;
        self.skipped = 0;
        self.live.epoch += 1;
        self.live.rev += 1;
    }

    /// 送入链路收到的原始字节
    pub fn feed(&mut self, bytes: &[u8]) {
        let Some(last) = bytes.last() else {
            return;
        };
        let joined_midstream = self
            .joined_at
            .take()
            .is_some_and(|t| t.elapsed() < JOIN_GAP);
        self.mid_line = !matches!(last, b'\n' | b'\r');
        self.line_seen |= bytes.iter().any(|b| matches!(b, b'\n' | b'\r'));
        let Some(mut parser) = self.parser.take() else {
            return;
        };
        if joined_midstream {
            parser.skip_partial();
        }
        let mut changed = false;
        parser.feed_events(bytes, &mut |ev| {
            changed = true;
            self.apply(ev);
        });
        if changed {
            let n = self.live.data.channel_count();
            let mut infos = parser.channels();
            infos.resize(n, ChannelInfo::default());
            if infos != self.live.channels {
                self.live.channels = infos;
            }
            self.live.rev += 1;
        }
        self.parser = Some(parser);
    }

    fn apply(&mut self, ev: PlotEvent) {
        match (&mut self.live.data, ev) {
            (Data::Stream(s), PlotEvent::Row(row)) => {
                if row.is_empty() {
                    return;
                }
                self.received += 1;
                // 列结构变窄 = 换了另一种日志，旧列已对不上
                if std::mem::take(&mut self.relayout) || row.len() < s.channel_count() {
                    *s = StreamStore::new(row.len(), self.capacity);
                    if let Some(a) = &mut self.analysis {
                        a.reset_stream(false);
                    }
                    self.live.epoch += 1;
                }
                s.push_frame(&row);
                if let Some(a) = &mut self.analysis {
                    if !a.config.external {
                        a.feed(&row, false);
                    }
                }
            }
            (Data::Package(p), PlotEvent::Package { channel, data }) => {
                self.received += 1;
                p.replace(channel, data);
            }
            (Data::Stream(s), PlotEvent::Relayout) => self.relayout = s.head() > 0,
            // 分包没有「下一行」可等：旧数组立刻作废，随后的整组写进新存储
            (Data::Package(p), PlotEvent::Relayout) => {
                let n = self
                    .format
                    .as_ref()
                    .map_or(1, |f| f.channel_count().max(1) as usize);
                *p = PackageStore::new(n);
                self.live.epoch += 1;
            }
            // 解析器按格式构造，模式必然一致
            (Data::Stream(_), PlotEvent::Package { .. })
            | (Data::Package(_), PlotEvent::Row(_)) => {}
        }
    }

    /// 冻结 / 解冻。冻结的是一份拷贝：后台继续采集，正在看的那段不会被淘汰。
    pub fn set_hold(&mut self, on: bool) {
        if on && self.held.is_none() {
            self.held_mark = self.received;
            self.held = Some(self.live.clone());
        } else if !on {
            self.held = None;
        }
    }

    fn wave(&self, held: bool) -> &Wave {
        self.held.as_ref().filter(|_| held).unwrap_or(&self.live)
    }

    pub fn view(&self, q: &PlotViewQuery) -> PlotViewDto {
        let w = self.wave(q.held);
        let held = q.held && self.held.is_some();
        let (first, head) = (w.data.first(), w.data.head());
        let mut dto = PlotViewDto {
            package: matches!(w.data, Data::Package(_)),
            epoch: w.epoch,
            rev: w.rev,
            held,
            pending: if held {
                self.received - self.held_mark
            } else {
                0
            },
            first,
            head,
            capacity: self.capacity,
            errors: self.parser.as_ref().map_or(0, |p| p.error_count()),
            skipped: self.skipped,
            config_error: self.config_error.clone(),
            preview: self.parser.as_ref().and_then(|p| p.preview()),
            ..Default::default()
        };
        if q.since == Some((w.epoch, w.rev)) {
            dto.unchanged = true;
            return dto;
        }
        let (start, end) = match q.last {
            Some(0) => (first, head),
            Some(n) => (head.saturating_sub(n), head),
            None => (q.start.unwrap_or(first), q.end.unwrap_or(head)),
        };
        let plan = plan_view(first, head, start, end, q.max_points);
        (dto.start, dto.end) = (plan.start, plan.end);
        (dto.bucket, dto.x0, dto.dx) = (plan.bucket, plan.x0, plan.dx);
        for (ch, info) in w.channels.iter().enumerate() {
            let range = plan.start..plan.end;
            let (last, len, seq, metrics, series) = match &w.data {
                Data::Stream(s) => (
                    s.last(ch),
                    s.len() as u64,
                    0,
                    s.metrics(ch, range),
                    s.decimate(ch, &plan),
                ),
                Data::Package(p) => (
                    p.data(ch).last().copied().unwrap_or(f64::NAN),
                    p.len(ch) as u64,
                    p.seq(ch),
                    p.metrics(ch, range),
                    p.decimate(ch, &plan),
                ),
            };
            dto.channels.push(ChannelDto {
                name: info.name.clone(),
                unit: info.unit.clone(),
                last,
                len,
                seq,
            });
            dto.metrics.push(metrics);
            dto.series.push(series);
        }
        dto
    }

    fn reset_stream_analysis(&mut self) {
        if let Some(a) = &mut self.analysis {
            a.reset_stream(true);
        }
    }

    /// None 关闭分析。逐点采样在 feed 时触发，即使轮询之间整段数据已被覆盖也不会丢掉单次捕获。
    pub fn analysis_samples(
        &mut self,
        query: Option<analysis::Query>,
    ) -> Result<Option<analysis::Samples>, &'static str> {
        let Some(q) = query else {
            self.analysis = None;
            return Ok(None);
        };
        if q.rows.len() > 8192 || q.rows.iter().any(|r| r.len() > 64) {
            return Err("length");
        }
        if !q.config.external && matches!(self.live.data, Data::Package(_)) {
            return Err("package");
        }
        if !q.config.external && q.held {
            let Data::Stream(s) = &self.wave(true).data else {
                return Err("package");
            };
            let mut a = Analyzer::new(q.config)?;
            a.seed(s);
            return Ok(Some(a.snapshot(q.fft)));
        }
        if self.analysis.as_ref().is_none_or(|a| a.config != q.config) {
            self.analysis = None;
            let mut a = Analyzer::new(q.config)?;
            if !a.config.external {
                let Data::Stream(s) = &self.live.data else {
                    return Err("package");
                };
                a.seed(s);
            }
            self.analysis = Some(a);
        }
        let a = self.analysis.as_mut().unwrap();
        if a.config.external {
            for (i, row) in q.rows.iter().enumerate() {
                a.feed(row, i < q.seed);
            }
        }
        Ok(Some(a.snapshot(q.fft)))
    }

    pub fn csv(&self, q: &PlotCsvQuery) -> CsvTable {
        let w = self.wave(q.held);
        let (first, head) = (w.data.first(), w.data.head());
        let start = q.start.unwrap_or(first).clamp(first, head);
        let end = q.end.unwrap_or(head).clamp(start, head);
        let picked: Vec<usize> = (0..w.data.channel_count())
            .filter(|c| q.channels.is_empty() || q.channels.contains(c))
            .collect();
        let columns = picked
            .iter()
            .map(|&ch| match &w.data {
                Data::Stream(s) => s.copy_range(ch, start..end),
                Data::Package(p) => {
                    let d = p.data(ch);
                    d[(start as usize).min(d.len())..(end as usize).min(d.len())].to_vec()
                }
            })
            .collect();
        let names = picked
            .iter()
            .map(|&ch| {
                let c = &w.channels[ch];
                let name = if c.name.is_empty() {
                    format!("CH{}", ch + 1)
                } else {
                    c.name.clone()
                };
                if c.unit.is_empty() {
                    name
                } else {
                    format!("{name}({})", c.unit)
                }
            })
            .collect();
        CsvTable {
            first: start,
            names,
            columns,
            x: (!q.x_name.is_empty()).then(|| (q.x_name.clone(), q.x_start, q.x_step)),
        }
    }
}

/// RFC 4180：含分隔符/引号/换行的字段加引号
fn csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

impl CsvTable {
    pub fn rows(&self) -> usize {
        self.columns.iter().map(Vec::len).max().unwrap_or(0)
    }

    /// 带 BOM（Excel 认中文列名）；NaN 与缺项写空单元格
    pub fn write(&self, w: &mut impl Write) -> io::Result<()> {
        w.write_all("\u{feff}index".as_bytes())?;
        if let Some((name, ..)) = &self.x {
            write!(w, ",{}", csv_field(name))?;
        }
        for n in &self.names {
            write!(w, ",{}", csv_field(n))?;
        }
        w.write_all(b"\r\n")?;
        for i in 0..self.rows() {
            let idx = self.first + i as u64;
            write!(w, "{idx}")?;
            if let Some((_, start, step)) = &self.x {
                write!(w, ",{}", start + idx as f64 * step)?;
            }
            for c in &self.columns {
                match c.get(i).filter(|v| v.is_finite()) {
                    Some(v) => write!(w, ",{v}")?,
                    None => w.write_all(b",")?,
                }
            }
            w.write_all(b"\r\n")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::format::{ByteOrder, DType};
    use super::*;

    fn binary(ch: u32) -> DataFormat {
        DataFormat::SimpleBinary {
            channel_count: ch,
            dtype: DType::F32,
            byte_order: ByteOrder::Little,
        }
    }
    fn ascii(split: AsciiSplit, ch: u32) -> DataFormat {
        DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split,
            channel_count: ch,
        }
    }
    fn all() -> PlotViewQuery {
        PlotViewQuery {
            last: Some(0),
            max_points: 1000,
            ..Default::default()
        }
    }
    fn f32s(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    #[test]
    fn same_format_keeps_wave_and_capacity() {
        let mut b = PlotBuffer::default();
        b.set_capacity(500);
        b.set_format(binary(2));
        b.feed(&f32s(&[1.0, 2.0, 3.0, 4.0]));
        let e = b.view(&all()).epoch;
        b.set_format(binary(2));
        b.on_link_up(false);
        let v = b.view(&all());
        assert_eq!((v.epoch, v.head, v.capacity), (e, 2, 500));
        b.set_format(binary(3));
        let v = b.view(&all());
        assert!(v.epoch > e);
        assert_eq!((v.head, v.capacity, v.channels.len()), (0, 500, 3));
    }

    /// 丢了一个字节之后，每按一次「跳过 1 字节」就移动一格，移满一个样本便重新对齐；
    /// 其他格式自己会对齐，按了没有作用
    #[test]
    fn skipping_bytes_realigns_simple_binary() {
        let bytes = f32s(&(0..40).map(|i| i as f32).collect::<Vec<_>>());
        for presses_at in [13, 14, 21] {
            let mut b = PlotBuffer::default();
            b.set_format(binary(2));
            b.feed(&bytes[..8]);
            b.feed(&bytes[9..presses_at]); // 丢了第 8 个字节
            for _ in 0..7 {
                b.skip_one();
            }
            b.feed(&bytes[presses_at..]);
            let v = b.view(&all());
            let got = &v.series[0];
            assert_eq!(got[got.len() - 3..], [34.0, 36.0, 38.0], "{presses_at}");
        }
        let mut b = PlotBuffer::default();
        b.set_format(ascii(AsciiSplit::Channel, 0));
        b.feed(b"12");
        b.skip_one();
        b.feed(b",3\n");
        assert_eq!(b.view(&all()).series[0], [12.0]);
    }

    /// 清空时已经停在行边界上：下一组是完整的，不再当残行怀疑
    #[test]
    fn the_first_array_after_clear_is_kept() {
        let mut b = PlotBuffer::default();
        b.set_format(ascii(AsciiSplit::Package, 2));
        b.feed(b"0,0,0\n1,1,1,1,1\n");
        b.clear();
        b.feed(b"1,2,3\n4,5,6,7,8\n");
        let v = b.view(&all());
        let points = |i: usize| v.series[i].iter().filter(|x| x.is_finite()).count();
        assert_eq!((points(0), points(1)), (3, 5));
    }

    /// 在任意字节处清空或换格式，后续数据都不能错位、截断或冒出多余通道
    #[test]
    fn clear_or_format_change_at_any_byte_keeps_alignment() {
        let bytes = f32s(&(0..40).map(|i| i as f32).collect::<Vec<_>>());
        for cut in 0..bytes.len() {
            let mut b = PlotBuffer::default();
            b.set_format(binary(2));
            b.feed(&bytes[..cut]);
            b.clear();
            b.feed(&bytes[cut..]);
            let v = b.view(&all());
            let want: Vec<f64> = (cut / 8..20).map(|i| i as f64 * 2.0).collect();
            assert_eq!(v.series[0], want, "cut={cut}");
        }
        for (split, line) in [
            (AsciiSplit::Package, "FFT:10.5,20.5,30.5,40.5\n"),
            (AsciiSplit::Package, "10.5,20.5,30.5,40.5\n"),
            (AsciiSplit::Channel, "10.5,20.5,30.5,40.5\n"),
        ] {
            for cut in 0..=line.len() {
                for switch in [false, true] {
                    let mut b = PlotBuffer::default();
                    b.set_format(if switch { binary(1) } else { ascii(split, 0) });
                    b.feed(&line.as_bytes()[..cut]);
                    if switch {
                        b.set_format(ascii(split, 0));
                    } else {
                        b.clear();
                    }
                    b.feed(&line.as_bytes()[cut..]);
                    b.feed(line.repeat(3).as_bytes());
                    let v = b.view(&all());
                    let tag = format!("{line:?} cut={cut} switch={switch}");
                    assert_eq!(v.errors, 0, "{tag}");
                    let package = split == AsciiSplit::Package;
                    assert_eq!(v.channels.len(), if package { 1 } else { 4 }, "{tag}");
                    for (c, s) in v.series.iter().enumerate() {
                        if package {
                            assert_eq!(s, &[10.5, 20.5, 30.5, 40.5], "{tag}");
                        } else {
                            assert!(
                                s.iter().all(|x| *x == 10.5 + 10.0 * c as f64),
                                "{tag} {s:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn joining_a_busy_device_skips_the_partial_first_line() {
        let run = |midstream, wait| {
            let mut b = PlotBuffer::default();
            b.set_format(ascii(AsciiSplit::Package, 0));
            b.on_link_up(midstream);
            std::thread::sleep(wait);
            b.feed(b".5,3.5,4.5\nFFT:1,2,3,4\n");
            let v = b.view(&all());
            v.channels.into_iter().map(|c| c.name).collect::<Vec<_>>()
        };
        assert_eq!(run(true, Duration::ZERO), ["FFT"]);
        // 接通后安静了一阵才来数据、或网络连接：首行照常使用，但网络串口桥同样会从半行开始，
        // 下一行对不上时要整个撤回，不能留下一个永远不动的无名通道
        assert_eq!(run(true, JOIN_GAP * 2), ["FFT"]);
        assert_eq!(run(false, Duration::ZERO), ["FFT"]);
    }

    #[test]
    fn hold_is_isolated_from_live_and_eviction() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(1));
        b.set_capacity(100);
        b.feed(&f32s(&(0..100).map(|i| i as f32).collect::<Vec<_>>()));
        b.set_hold(true);
        b.feed(&f32s(&[7.0; 300]));
        let q = PlotViewQuery {
            held: true,
            ..all()
        };
        let v = b.view(&q);
        assert!(v.held);
        assert_eq!((v.first, v.head, v.pending), (0, 100, 300));
        assert_eq!(v.series[0][5], 5.0);
        // 再次冻结不替换正在看的内容
        b.set_hold(true);
        assert_eq!(b.view(&q).head, 100);
        assert_eq!(b.view(&all()).head, 400);
        b.set_hold(false);
        assert_eq!(b.view(&q).head, 400);
    }

    /// 换列的同时多出一个带名通道：旧波形不能接到别的通道上，也不会消失
    #[test]
    fn column_removed_while_channel_added_keeps_waves_apart() {
        for start in 0..8 {
            for order in 0..3 {
                let mut b = PlotBuffer::default();
                b.set_format(ascii(AsciiSplit::Channel, 0));
                b.feed("1,2,3\nT=100\n".repeat(20).as_bytes());
                let epoch = b.view(&all()).epoch;
                for i in 0..40 {
                    let mut l = vec!["10,20\n", "T=200\n"];
                    if i >= start {
                        l.insert(order, "H=300\n");
                    }
                    b.feed(l.concat().as_bytes());
                }
                let v = b.view(&all());
                assert_eq!(v.epoch, epoch, "波形没有重建");
                assert_eq!(v.channels.len(), 7);
                let mut columns = [1.0, 2.0, 3.0, 10.0, 20.0].iter();
                for (c, s) in v.channels.iter().zip(&v.series) {
                    let want: &[f64] = match c.name.as_str() {
                        "T" => &[100.0, 200.0],
                        "H" => &[300.0],
                        _ => std::slice::from_ref(columns.next().unwrap()),
                    };
                    assert!(
                        s.iter().all(|x| x.is_nan() || want.contains(x)),
                        "start={start} order={order} {} {s:?}",
                        c.name
                    );
                }
            }
        }
    }

    #[test]
    fn pending_survives_layout_change_while_held() {
        let mut b = PlotBuffer::default();
        b.set_format(ascii(AsciiSplit::Channel, 0));
        b.feed("1,2,3\n".repeat(1000).as_bytes());
        b.set_hold(true);
        b.feed("1,2\n".repeat(500).as_bytes());
        let v = b.view(&PlotViewQuery {
            held: true,
            ..all()
        });
        assert_eq!((v.head, v.pending), (1000, 500));
        assert_eq!(b.view(&all()).head, 1500, "换列不清历史");
    }

    #[test]
    fn unchanged_reply_is_cheap() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(1));
        b.feed(&f32s(&[1.0]));
        let v = b.view(&all());
        let q = PlotViewQuery {
            since: Some((v.epoch, v.rev)),
            ..all()
        };
        let v2 = b.view(&q);
        assert!(v2.unchanged && v2.series.is_empty());
        b.feed(&f32s(&[2.0]));
        assert!(!b.view(&q).unchanged);
    }

    #[test]
    fn nan_is_null_on_the_wire_and_back() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(1));
        b.feed(&f32s(&[1.0, f32::NAN, f32::INFINITY]));
        let v = b.view(&all());
        assert_eq!(v.metrics[0].as_ref().unwrap().count, 1);
        let j = serde_json::to_string(&v).unwrap();
        assert!(j.contains("[1.0,null,null]"), "{j}");
        let back: PlotViewDto = serde_json::from_str(&j).unwrap();
        assert!(back.series[0][1].is_nan() && back.channels[0].last.is_nan());
    }

    #[test]
    fn bad_config_is_reported_not_swallowed() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(0));
        assert!(b.view(&all()).config_error.is_some());
        b.feed(b"1,2\n");
        b.set_format(ascii(AsciiSplit::Channel, 0));
        assert!(b.view(&all()).config_error.is_none());
    }

    #[test]
    fn csv_is_full_resolution_and_quoted() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(2));
        for i in 0..5000 {
            b.feed(&f32s(&[i as f32, if i == 1 { f32::NAN } else { 0.5 }]));
        }
        let t = b.csv(&PlotCsvQuery {
            x_name: "t,s".into(),
            x_step: 0.5,
            ..Default::default()
        });
        assert_eq!(t.rows(), 5000);
        let mut out = Vec::new();
        t.write(&mut out).unwrap();
        let s = String::from_utf8(out).unwrap();
        let mut lines = s.lines();
        assert_eq!(lines.next().unwrap(), "\u{feff}index,\"t,s\",CH1,CH2");
        assert_eq!(lines.next().unwrap(), "0,0,0,0.5");
        assert_eq!(lines.next().unwrap(), "1,0.5,1,");
        assert_eq!(s.lines().count(), 5001);
    }

    #[test]
    fn clear_starts_a_new_epoch() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(1));
        b.feed(&f32s(&[1.0]));
        b.set_hold(true);
        let e = b.view(&all()).epoch;
        b.clear();
        let v = b.view(&PlotViewQuery {
            held: true,
            ..all()
        });
        assert!(v.epoch > e && v.head == 0 && !v.held);
    }

    /// 缺了一段：两边的残行 / 残帧作废，之后照样对得上，曲线断开并记数
    #[test]
    fn a_gap_breaks_the_curve_but_not_the_alignment() {
        let all = |b: &PlotBuffer| {
            let q = PlotViewQuery {
                last: Some(0),
                max_points: 1000,
                ..Default::default()
            };
            b.view(&q)
        };
        let mut b = PlotBuffer::default();
        b.set_format(DataFormat::SimpleBinary {
            channel_count: 1,
            dtype: super::super::format::DType::U16,
            byte_order: super::super::format::ByteOrder::Little,
        });
        let data: Vec<u8> = (1u16..=100).flat_map(u16::to_le_bytes).collect();
        for (cut, lost) in [(20, 31), (21, 30), (21, 31), (20, 30)] {
            b.clear();
            b.feed(&data[..cut]);
            b.skip_gap(lost as u64);
            b.feed(&data[cut + lost..]);
            let v = all(&b);
            let (ys, gaps): (Vec<f64>, Vec<f64>) = v.series[0].iter().partition(|y| y.is_finite());
            assert_eq!((gaps.len(), v.skipped), (1, lost as u64));
            assert_eq!(ys[..10], (1..=10).map(f64::from).collect::<Vec<_>>()[..]);
            let from = (cut + lost).div_ceil(2) as u32 + 1;
            assert_eq!(
                ys[10..],
                (from..=100).map(f64::from).collect::<Vec<_>>()[..]
            );
        }

        b.set_format(DataFormat::AsciiDelimited {
            delimiter: String::new(),
            filter_prefix: None,
            split: AsciiSplit::default(),
            channel_count: 0,
        });
        b.feed(b"a:1\na:2\na:3\na:4\na:5");
        b.skip_gap(9);
        b.feed(b"4\na:7\na:8\n");
        let v = all(&b);
        assert_eq!(v.channels.len(), 1);
        let ys: Vec<String> = v.series[0].iter().map(|y| y.to_string()).collect();
        // 刚接通的首行可能是残行，不画
        assert_eq!(ys, ["2", "3", "4", "NaN", "7", "8"]);
    }

    fn analysis_query() -> analysis::Query {
        serde_json::from_value(serde_json::json!({
            "config":{
                "length":16,"x":0,"y":1,"external":false,"formula":"ch1*2+ch2",
                "trigger":{"mode":"single","edge":"rising","level":0.,"channel":0,"pre":4,"arm":0}
            },
            "held":false
        }))
        .unwrap()
    }

    #[test]
    fn analysis_fires_between_polls_and_holds_raw_xy_and_math_after_rollover() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(2));
        b.set_capacity(100);
        let q = analysis_query();
        let run = |b: &mut PlotBuffer, q| {
            b.analysis_samples(Some(q))
                .unwrap()
                .unwrap()
                .analyze()
                .unwrap()
        };
        b.feed(&f32s(&[-4., 1., -3., 2., -2., 3., -1., 4.]));
        assert_eq!(run(&mut b, q).status, analysis::Status::Waiting);
        let bytes = f32s(&(0..300).flat_map(|i| [i as f32, 10.]).collect::<Vec<_>>());
        b.feed(&bytes);
        let got = run(&mut b, analysis_query());
        assert_eq!(got.status, analysis::Status::Latched);
        assert_eq!(got.trigger, Some(4));
        assert_eq!(got.series[0][0], -4.);
        assert_eq!(got.series[1][4], 10.);
        assert_eq!(got.series[2][15], 32.);
        let mut rearm = analysis_query();
        rearm.config.trigger.arm = 2;
        assert_eq!(run(&mut b, rearm).status, analysis::Status::Waiting);
        assert!(b.analysis_samples(None).unwrap().is_none());
        assert_eq!(b.view(&all()).head, 304);
    }

    #[test]
    fn analysis_stays_armed_during_initial_connect_and_latched_across_reconnect() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(2));
        b.analysis_samples(Some(analysis_query())).unwrap();
        b.on_link_up(false);
        let row = (-4..16).flat_map(|i| [i as f32, 1.]).collect::<Vec<_>>();
        b.feed(&f32s(&row));
        b.on_link_up(false);
        let shot = b
            .analysis_samples(Some(analysis_query()))
            .unwrap()
            .unwrap()
            .analyze()
            .unwrap();
        assert_eq!(shot.status, analysis::Status::Latched);
        assert_eq!(shot.series[0][4], 0.);
        b.clear();
        let cleared = b
            .analysis_samples(Some(analysis_query()))
            .unwrap()
            .unwrap()
            .analyze()
            .unwrap();
        assert_eq!(cleared.status, analysis::Status::Waiting);
    }

    #[test]
    fn analysis_raw_fft_and_protocol_source_do_not_mutate_stream() {
        let mut b = PlotBuffer::default();
        b.set_format(binary(2));
        let row = (0..128)
            .flat_map(|i| [(std::f32::consts::TAU * 5. * i as f32 / 128.).sin(), 1.])
            .collect::<Vec<_>>();
        b.feed(&f32s(&row));
        let mut q = analysis_query();
        q.config.length = 128;
        q.config.trigger.mode = analysis::Mode::Off;
        q.fft = Some(analysis::Fft {
            window: analysis::Window::Hann,
            db: false,
            rate: 1280.,
        });
        let got = b
            .analysis_samples(Some(q))
            .unwrap()
            .unwrap()
            .analyze()
            .unwrap();
        assert_eq!(got.peak.unwrap().frequency, 50.);
        let mut q = analysis_query();
        q.config.trigger.mode = analysis::Mode::Off;
        q.config.external = true;
        q.rows = vec![vec![2., 3.], vec![4., 7.]];
        let got = b
            .analysis_samples(Some(q))
            .unwrap()
            .unwrap()
            .analyze()
            .unwrap();
        assert_eq!(got.series[2], vec![7., 15.]);
        assert_eq!(b.view(&all()).head, 128);
    }
}
