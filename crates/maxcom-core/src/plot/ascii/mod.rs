//! ASCII 解析器：字节流 → 行 → 通道登记与成帧。
//!
//! 一行的语法在 [`super::ascii_line`]，这里只管跨行状态：
//! - 行组装：按整行解码（UTF-8 → GBK → 有损），被拆包的多字节字符不会损坏；
//! - 通道登记：新名字约 50 行内出现两次、或按相近的间隔出现三次才算数，
//!   启动日志不会占掉通道，再慢的量也终会登记；
//! - 成帧：每个变量各占一行时攒成一帧，缺席的通道保持上一个值，明确缺测的是断点；
//! - 改判：残缺的首行、交替出现的来源标签、一直在变的编号，都要看后面的行才知道；
//!   收到的行还都留着时发出 [`PlotEvent::Relayout`] 从头重放，一帧不丢；装不下以后
//!   新的判断只用于新来的行：通道只增不减，已有的波形不动；
//! - 分包：一行 = 一整组样本，整组替换。
//!
//! 全部判断只依赖行的内容与顺序，不依赖到达时间，也不依赖字节怎样分块。

use std::borrow::Cow;
use std::collections::VecDeque;
use std::ops::Range;

use super::ascii_line::{
    hex_dump, is_noise, json_start, skip_space, strip_counter, strip_log_prefix, trim_span, Body,
    Field, Kind, Lexer, LineParser, Reason, Sep, Shape, Span, Tok,
};
use super::format::AsciiSplit;
use super::number::{
    conflicts, conversion, is_bare_prefix, is_unit, scan_number, split_prefix, Factor,
};
use super::parser::FrameParser;
use super::source::{
    hash, is_instance_word, is_long_number, is_parameter_word, is_state_word, numbered,
    Alternation, Counters, TagKind, Verdict, Writer,
};
use super::{ChannelInfo, Frame, LinePreview, PlotEvent, PreviewField};

mod decode;
mod first_line;
mod packages;
mod registry;

use decode::{decode_line, find_prefix, normalize_delimiter, point_decimals};
use first_line::FirstLine;
use packages::Packages;
use registry::{Ident, Registry};

/// 通道数上限
pub const MAX_CHANNELS: usize = 32;
/// 单个数据包的点数上限
pub const MAX_POINTS: usize = 65536;
/// 逐点模式的行长上限
const STREAM_LINE_LIMIT: usize = 16 * 1024;
/// 分包模式的行长上限：65536 点 × 每点约 24 字符仍有余量
const PACKAGE_LINE_LIMIT: usize = 2 * 1024 * 1024;
/// 换一种列宽要连续这么多行：中途打印的一小段状态表不算。攒下的行随后补画，不丢
const RELOCK_STREAK: usize = 20;
/// 新列宽有表头、或以前用过：证据已经够多，几行就换
const KNOWN_STREAK: usize = 3;
/// 最多记住几种列宽
const MAX_TABLES: usize = 8;
/// 等待确认的名字最多记这么多个，满了丢最早的
const MAX_CANDIDATES: usize = 256;
/// 新名字两次出现的最大间隔（非空行数）
const CONFIRM_WINDOW: u64 = 50;
/// 连续缺席这么多帧后不再等它凑帧
const ABSENT_LIMIT: u8 = 4;
/// 开头这么多行留着原文：识别结果推翻时据此重放。再往后就不再推翻，已有的波形不会消失
const RECENT_LINES: usize = 256;
/// 预览保留的原文字节数 / 展示字符数 / 字段数
const PREVIEW_BYTES: usize = 4096;
const PREVIEW_CHARS: usize = 200;
const PREVIEW_FIELDS: usize = 16;

/// ASCII 解析器配置
#[derive(Debug, Clone, Default)]
pub struct AsciiConfig {
    /// 空串或 `auto` = 自动识别
    pub delimiter: String,
    pub filter_prefix: Option<String>,
    pub split: AsciiSplit,
    /// 0 = 自动。逐点：固定列数；分包：无名数据包轮转的通道数
    pub channel_count: usize,
}

/// ASCII 解析器。
///
/// [`preview`](FrameParser::preview) 的 `reason` 取值：
///
/// | 代码 | 含义 |
/// |---|---|
/// | `prefix_mismatch` | 不含设定的过滤前缀 |
/// | `no_number` | 没有可画的数值（普通文本、日期、IP、十六进制转储…） |
/// | `header` | 表头，只取名字 |
/// | `pending_confirm` | 等后面的行印证：新名字第一次出现、无表头的文字列、重连后首个陌生的数组 |
/// | `width_mismatch` | 列数与已锁定的不同（坏行） |
/// | `too_many_values` | 单行数值超过上限，应改用分包模式（坏行） |
/// | `too_many_channels` | 通道数已达上限（坏行） |
/// | `line_too_long` | 行长超限，整行丢弃（坏行） |
/// | `malformed` | 有数值但某一段 / JSON 不完整（坏行） |
/// | `empty_value` | `Kp=` 后面没有值，常见于 printf 未启用浮点 |
/// | `clock_only` | 整行是一个时钟读数 |
/// | `bad_element` | 分包：组内有坏值或括号不配对，整组丢弃（坏行） |
/// | `too_many_points` | 分包：点数超过 65536（坏行） |
/// | `not_array` | 分包：不是数组（文本，或只有单个数值） |
pub struct AsciiParser {
    prefix: Option<String>,
    /// 语法本身不认识的分隔符：先整体换成逗号
    custom_delimiter: Option<String>,
    /// 手选的是逗号以外的分隔符：逗号可能是小数点
    decimal_comma: Option<char>,
    split: AsciiSplit,
    /// 逐点模式的固定列数，0 = 自动
    fixed: usize,
    /// 尚未遇到换行的半行
    buf: Vec<u8>,
    /// 当前行已超长，丢弃到下一个换行
    discarding: bool,
    errors: u64,
    line: LineParser,
    registry: Registry,
    packages: Packages,
    /// 逐点模式：登记通道以来的全部非空行（装得下时）
    recent: VecDeque<String>,
    /// 已经有收到的行不在 `recent` 里：不能再从头重放
    late: bool,
    /// 非空行计数，只增不减
    no: u64,
    counters: Counters,
    /// 首条数据行可能只剩后半截，由下一条数据行来印证
    first: FirstLine,
    last: LastLine,
}

/// 最近一个非空行；预览被轮询时才重新解析，不拖累热路径
#[derive(Default)]
struct LastLine {
    raw: Vec<u8>,
    truncated: bool,
    reason: Option<Reason>,
}

type Outcome = Result<(), Reason>;
type Sink<'a> = &'a mut dyn FnMut(PlotEvent);

impl Reason {
    /// 是否计入坏行：只算「看起来是数据但用不了」的行，聊天日志不算
    fn is_error(self) -> bool {
        matches!(
            self,
            Reason::WidthMismatch
                | Reason::TooManyValues
                | Reason::TooManyChannels
                | Reason::LineTooLong
                | Reason::Malformed
                | Reason::BadElement
                | Reason::TooManyPoints
        )
    }
}

impl AsciiParser {
    pub fn new(cfg: AsciiConfig) -> Self {
        let delimiter = normalize_delimiter(&cfg.delimiter);
        let auto = delimiter.is_empty() || delimiter.eq_ignore_ascii_case("auto");
        let known = matches!(delimiter.as_str(), "," | ";" | "|" | " " | "\t");
        let tab = delimiter == "\t";
        let fixed = match cfg.split {
            AsciiSplit::Channel => cfg.channel_count,
            AsciiSplit::Package => 0,
        };
        Self {
            prefix: cfg.filter_prefix.filter(|p| !p.trim().is_empty()),
            decimal_comma: delimiter
                .chars()
                .next()
                .filter(|c| known && ";|\t".contains(*c)),
            custom_delimiter: (!auto && !known).then_some(delimiter),
            split: cfg.split,
            fixed,
            buf: Vec::new(),
            discarding: false,
            errors: 0,
            line: LineParser::new(!auto, fixed),
            registry: Registry::default(),
            packages: Packages::new(cfg.channel_count, tab),
            recent: VecDeque::new(),
            late: false,
            no: 0,
            counters: Counters::default(),
            first: FirstLine::default(),
            last: LastLine::default(),
        }
    }

    fn line_limit(&self) -> usize {
        match self.split {
            AsciiSplit::Channel => STREAM_LINE_LIMIT,
            AsciiSplit::Package => PACKAGE_LINE_LIMIT,
        }
    }

    /// 缓存半行；超限就清空并丢弃到行尾
    fn append(&mut self, part: &[u8]) {
        if self.discarding || part.is_empty() {
            return;
        }
        if self.buf.len() + part.len() > self.line_limit() {
            let keep = PREVIEW_BYTES.saturating_sub(self.buf.len()).min(part.len());
            self.buf.extend_from_slice(&part[..keep]);
            let head = std::mem::take(&mut self.buf);
            self.overlong(&head);
            self.discarding = true;
            return;
        }
        self.buf.extend_from_slice(part);
    }

    fn overlong(&mut self, head: &[u8]) {
        if self.split == AsciiSplit::Package {
            let first = head.get(skip_space(head, 0)).copied().unwrap_or(0);
            // 只看得到行首：以字母、中文、`{`、`>` 开头的都是带名字的写法
            let named = first.is_ascii_alphabetic() || matches!(first, b'{' | b'>' | 0x80..);
            self.packages.skip_unnamed(usize::from(!named));
        }
        self.finish_line(head, true, Err(Reason::LineTooLong));
    }

    fn take_line(&mut self, raw: &[u8], out: Sink) {
        if raw.len() > self.line_limit() {
            self.overlong(raw);
            return;
        }
        if raw.iter().all(|b| *b <= b' ') {
            return;
        }
        let text = decode_line(raw);
        if text.trim().is_empty() {
            return;
        }
        let outcome = match self.locate(text) {
            None => Err(Reason::PrefixMismatch),
            Some((text, body)) => match self.split {
                AsciiSplit::Package => {
                    self.packages
                        .line(&mut self.line, &text, body, &mut self.first, out)
                }
                AsciiSplit::Channel if self.fixed > 0 => {
                    let shape = self.line.parse(&text, body);
                    self.registry
                        .fixed(&mut self.line, shape, &text, self.fixed, out)
                }
                AsciiSplit::Channel => self.stream_line(&text, body, out),
            },
        };
        self.finish_line(raw, false, outcome);
    }

    /// 逐点模式的一行：解析 → 登记出帧 → 观察是否推翻了之前的判断
    fn stream_line(&mut self, text: &str, body: Body, out: Sink) -> Outcome {
        self.no += 1;
        let shape = self.line.parse(text, body);
        if self.first.doubts(text, shape) {
            // 上一行是残行，而它是至今唯一的数据：连同它登记的通道一起撤回
            self.restart(out);
            self.recent.clear();
            self.late = false;
        }
        self.remember(text);
        if let Some(word) = self.line.misled.filter(|_| self.late) {
            self.registry.drop_scope(word);
        }
        let learned = self.line.misled.is_some() || self.line.learned;
        if (self.fold_counters(text, true) || learned) && !self.late {
            return self.replay(out);
        }
        let width = self.line.fields.len();
        let result = self.registry.line(&mut self.line, shape, text, out);
        let sources = std::mem::take(&mut self.registry.split);
        if sources.is_empty() {
            return result;
        }
        // 标签在区分来源：此后并入通道名
        self.line.scoped.add(&sources);
        self.line.scoped.rows |= shape == Shape::Bare && self.registry.width() != width;
        if !self.late {
            return self.replay(out);
        }
        self.registry.keep_owners(&sources);
        let shape = self.line.parse(text, body);
        self.fold_counters(text, false);
        self.registry.no -= 1; // 仍是同一行
        self.registry.line(&mut self.line, shape, text, out)
    }

    /// 记下原文，直到装不下为止：登记通道之后的行都还在，改判才能重放、一帧不丢；
    /// 装不下就不再记，此后的改判只影响新来的行，已有的通道与数据都不动。
    fn remember(&mut self, text: &str) {
        if self.late {
            return;
        }
        let mut slot = String::new();
        if self.recent.len() >= RECENT_LINES {
            if !self.registry.is_empty() {
                self.late = true;
                self.recent = VecDeque::new();
                return;
            }
            slot = self.recent.pop_front().unwrap_or_default();
        }
        slot.clear();
        slot.push_str(text);
        self.recent.push_back(slot);
    }

    /// 判断变了：按新的理解把收到的行重放一遍
    fn replay(&mut self, out: Sink) -> Outcome {
        self.restart(out);
        self.registry.replaying = true;
        let lines = std::mem::take(&mut self.recent);
        let mut result = Ok(());
        for l in &lines {
            let Some((text, body)) = self.locate(Cow::Borrowed(l)) else {
                continue;
            };
            let shape = self.line.parse(&text, body);
            self.fold_counters(&text, false);
            result = self.registry.line(&mut self.line, shape, &text, out);
        }
        self.recent = lines;
        self.registry.replaying = false;
        result
    }

    /// 把计数从名字里去掉；返回对某个编号的判断是否刚刚变了
    fn fold_counters(&mut self, text: &str, observe: bool) -> bool {
        let mut changed = false;
        let mut touched = false;
        for i in 0..self.line.fields.len() {
            let source = self.line.source(text);
            let Field {
                mut scope,
                mut name,
                ..
            } = self.line.fields[i];
            for (span, is_scope) in [(&mut scope, true), (&mut name, false)] {
                let Some((stem, n)) = numbered(span.of(source)) else {
                    continue;
                };
                if observe {
                    let verdict = self.counters.observe(stem, n, self.no);
                    changed |= verdict.is_some();
                    if self.late && verdict == Some(Verdict::Identifier) {
                        self.registry.retire_name(stem);
                    }
                }
                if self.counters.folds(stem) {
                    touched = true;
                    let keep = if is_scope { 0 } else { stem.len() };
                    *span = Span::new(span.start as usize, span.start as usize + keep);
                }
            }
            (self.line.fields[i].scope, self.line.fields[i].name) = (scope, name);
        }
        if touched {
            self.line.renumber(text);
        }
        self.registry.events = touched;
        changed
    }

    fn restart(&mut self, out: Sink) {
        if !self.registry.is_empty() {
            out(PlotEvent::Relayout);
        }
        self.registry.restart();
    }

    fn finish_line(&mut self, raw: &[u8], truncated: bool, outcome: Outcome) {
        let keep = raw.len().min(PREVIEW_BYTES);
        self.last.raw.clear();
        self.last.raw.extend_from_slice(&raw[..keep]);
        self.last.truncated = truncated || keep < raw.len();
        self.last.reason = outcome.err();
        self.errors += u64::from(self.last.reason.is_some_and(Reason::is_error));
        // 换列时补画出来的行，先前是按坏行记的
        self.errors -= std::mem::take(&mut self.registry.recovered).min(self.errors);
    }

    /// 应用过滤前缀、日志前缀与自定义分隔符；前缀不符返回 None
    fn locate<'a>(&self, text: Cow<'a, str>) -> Option<(Cow<'a, str>, Body)> {
        let from = match &self.prefix {
            Some(p) => find_prefix(&text, p)? + p.len(),
            None => 0,
        };
        let body = strip_log_prefix(&text, from);
        let Some(d) = &self.custom_delimiter else {
            return Some(match self.decimal_comma.filter(|_| text.contains(',')) {
                Some(d) => (Cow::Owned(point_decimals(&text, body, d)), body),
                None => (text, body),
            });
        };
        // 行首部分原样保留，前缀里的标签下标才继续有效
        let mut line = text[..body.start].to_string();
        line.push_str(&text[body.start..body.end].replace(d.as_str(), ","));
        let body = Body {
            end: line.len(),
            ..body
        };
        Some((Cow::Owned(line), body))
    }
}

impl FrameParser for AsciiParser {
    fn feed(&mut self, data: &[u8], out: &mut dyn FnMut(Frame)) {
        self.feed_events(data, &mut |e| match e {
            PlotEvent::Row(f) => out(f),
            PlotEvent::Package { data, .. } => out(data),
            PlotEvent::Relayout => {}
        });
    }

    fn feed_events(&mut self, data: &[u8], out: &mut dyn FnMut(PlotEvent)) {
        let mut rest = data;
        while let Some(n) = rest.iter().position(|b| matches!(b, b'\n' | b'\r')) {
            let head = &rest[..n];
            rest = &rest[n + 1..];
            if self.buf.is_empty() && !self.discarding {
                self.take_line(head, out); // 整行都在本块里：不必拷贝
                continue;
            }
            self.append(head);
            if !std::mem::take(&mut self.discarding) {
                let mut line = std::mem::take(&mut self.buf);
                self.take_line(&line, out);
                line.clear();
                self.buf = line; // 复用已分配的容量
            }
        }
        self.append(rest);
    }

    /// 文本按换行对齐，跳一字节只是丢掉半行的首字节
    fn skip_one(&mut self) {
        if !self.buf.is_empty() {
            self.buf.remove(0);
        }
    }

    fn reset(&mut self) {
        self.forget();
        self.resync();
    }

    /// 半行与轮转位置都保留：数据流是连续的，下一行该归谁不受清空影响
    fn forget(&mut self) {
        self.registry = Registry::default();
        self.packages.forget();
        self.recent.clear();
        self.late = false;
        self.counters = Counters::default();
        self.line.forget();
        self.first = FirstLine::default();
        self.last = LastLine::default();
    }

    fn trust_first_line(&mut self) {
        self.first = FirstLine::Done;
    }

    fn skip_partial(&mut self) {
        self.buf.clear();
        self.discarding = true;
    }

    /// 重连：丢掉半行与没凑齐的一帧；已登记的通道和单位都保留
    fn resync(&mut self) {
        self.buf.clear();
        self.discarding = false;
        self.registry.resync();
        self.recent.clear();
        self.late = !self.registry.is_empty();
        self.packages.resync();
        // 已有通道时，逐点模式的残行自己登记不了新通道，不必再怀疑
        if self.registry.is_empty() || self.split == AsciiSplit::Package {
            self.first = FirstLine::default();
        }
    }

    fn error_count(&self) -> u64 {
        self.errors
    }

    fn channel_names(&self) -> Vec<String> {
        self.channels().into_iter().map(|c| c.name).collect()
    }

    fn channels(&self) -> Vec<ChannelInfo> {
        match self.split {
            AsciiSplit::Channel => self.registry.channels(),
            AsciiSplit::Package => self.packages.channels(),
        }
    }

    fn preview(&self) -> Option<LinePreview> {
        if self.last.raw.is_empty() {
            return None;
        }
        // 截断的半个多字节字符只影响末尾，展示前已按字符数再截短
        let decoded = decode_line(&self.last.raw);
        let mut raw: String = decoded.trim().chars().take(PREVIEW_CHARS).collect();
        if self.last.truncated || decoded.trim().chars().nth(PREVIEW_CHARS).is_some() {
            raw.push('…');
        }
        Some(LinePreview {
            raw,
            fields: self.preview_fields(decoded),
            accepted: self.last.reason.is_none(),
            reason: self.last.reason.map(|r| r.code().to_string()),
        })
    }
}

impl AsciiParser {
    fn preview_fields(&self, decoded: Cow<'_, str>) -> Vec<PreviewField> {
        let Some((text, body)) = self.locate(decoded) else {
            return Vec::new();
        };
        let mut line = self.line.sibling();
        if self.split == AsciiSplit::Package {
            let mut packages = self.packages.fresh();
            return packages.preview(&mut line, &text, body);
        }
        line.parse(&text, body);
        let source = line.source(&text);
        line.fields
            .iter()
            .take(PREVIEW_FIELDS)
            .map(|f| {
                let several = |g: &Field| g.sub > 0 && g.name == f.name && g.scope == f.scope;
                let ident = Ident::of(f, source);
                PreviewField {
                    name: ident.label(line.fields.iter().any(several)),
                    value: f.value.is_finite().then_some(f.value),
                    unit: f.unit.of(source).to_string(),
                }
            })
            .collect()
    }
}
