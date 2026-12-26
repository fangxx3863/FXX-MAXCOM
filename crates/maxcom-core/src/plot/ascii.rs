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
use super::parser::{FrameParser, Known};
use super::source::{
    hash, is_instance_word, is_long_number, is_parameter_word, is_state_word, numbered,
    Alternation, Counters, TagKind, Verdict, Writer,
};
use super::{ChannelInfo, Frame, LinePreview, PlotEvent, PreviewField};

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

/// 清空时忘掉的那些，撤销时原样收回
struct Remembered {
    registry: Registry,
    packages: Packages,
    line: LineParser,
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
        self.line.scoped.rows |= shape == Shape::Bare && self.registry.columns.len() != width;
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
            if !self.registry.channels.is_empty() {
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
        if !self.registry.channels.is_empty() {
            out(PlotEvent::Relayout);
        }
        self.registry = Registry {
            sources: std::mem::take(&mut self.registry.sources),
            ..Default::default()
        };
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

/// `23,5;41,2`：手选了别的分隔符，单元格里的逗号是小数点。只改整格是「数字,数字」的
fn point_decimals(text: &str, body: Body, delimiter: char) -> String {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let cells = text[body.start..body.end].split(delimiter).map(|cell| {
        let number = cell.trim().trim_start_matches(['-', '+']);
        match number.split_once(',') {
            Some((a, b)) if digits(a) && digits(b) => cell.replace(',', "."),
            _ => cell.to_string(),
        }
    });
    let cells: Vec<String> = cells.collect();
    let (head, tail) = (&text[..body.start], &text[body.end..]);
    format!("{head}{}{tail}", cells.join(&delimiter.to_string()))
}

/// 过滤前缀的位置：行首，或紧跟在日志前缀之后（`I (12) TAG: $PID …`）
fn find_prefix(text: &str, prefix: &str) -> Option<usize> {
    let at = text.find(prefix)?;
    let head = &text[..at];
    if head.trim().is_empty() {
        return Some(at);
    }
    // 日志前缀要看后文才能认定，而 `$` 之类的过滤前缀不像正文，换成一个普通字段来判断
    let probe = format!("{head}x=1");
    (strip_log_prefix(&probe, 0).start == at).then_some(at)
}

/// 输入框里打的 `\t` 按制表符理解；其余去掉两侧空白，全是空白则为空格
fn normalize_delimiter(d: &str) -> String {
    if d.is_empty() {
        return String::new();
    }
    match d.trim() {
        "\\t" => "\t".into(),
        "" if d.contains('\t') => "\t".into(),
        "" => " ".into(),
        t => t.to_string(),
    }
}

/// 按整行解码：UTF-8 → GBK → 有损。
/// 高位字节全都落单时是 Latin-1（`25\xB0C`）：GBK 会把度号和后面的 C 吃成一个汉字。
fn decode_line(raw: &[u8]) -> Cow<'_, str> {
    let text = match std::str::from_utf8(raw) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => {
            let isolated = !raw.windows(2).any(|w| w[0] >= 0x80 && w[1] >= 0x80);
            if isolated {
                Cow::Owned(raw.iter().map(|b| char::from(*b)).collect())
            } else {
                match encoding_rs::GBK.decode_without_bom_handling_and_without_replacement(raw) {
                    Some(s) => Cow::Owned(s.into_owned()),
                    None => Cow::Owned(String::from_utf8_lossy(raw).into_owned()),
                }
            }
        }
    };
    if raw.contains(&0x1B) {
        Cow::Owned(crate::ansistrip::strip_ansi_spaced(&text))
    } else {
        text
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
    fn forget(&mut self) -> Known {
        let fresh = Packages {
            next: self.packages.next,
            ..Packages::new(self.packages.count, self.packages.tab)
        };
        let known = Remembered {
            registry: std::mem::take(&mut self.registry),
            packages: std::mem::replace(&mut self.packages, fresh),
            line: self.line.sibling(),
        };
        self.recent.clear();
        self.late = false;
        self.counters = Counters::default();
        self.line.forget();
        self.first = FirstLine::default();
        self.last = LastLine::default();
        Box::new(known)
    }

    fn recall(&mut self, known: Known) {
        let Ok(known) = known.downcast::<Remembered>() else {
            return;
        };
        self.registry = known.registry;
        self.registry.resync();
        let next = self.packages.next;
        self.packages = known.packages;
        self.packages.next = next;
        self.packages.held.clear();
        self.packages.wrapped = None;
        self.line = known.line;
        self.recent.clear();
        self.late = true; // 清空前后的行接不成一段，不能从头重放
        self.counters = Counters::default();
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
        self.late = !self.registry.channels.is_empty();
        self.packages.next = 0;
        self.packages.held.clear();
        self.packages.wrapped = None;
        // 已有通道时，逐点模式的残行自己登记不了新通道，不必再怀疑
        if self.registry.channels.is_empty() || self.split == AsciiSplit::Package {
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
            let mut packages = Packages::new(self.packages.count, self.packages.tab);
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

// ── 首行 ──

/// 接入时设备可能正打印到一行中间，收到的第一行只有后半截。单看它无从分辨，
/// 又不能一律丢掉（有的设备一次只发一行），所以先照常使用，等下一条数据行来印证：
/// 若它恰好像下一行的尾巴，就撤回。
#[derive(Default)]
enum FirstLine {
    #[default]
    Armed,
    Seen(Vec<Part>),
    Done,
}

/// 一行的骨架：数值抹掉内容，连续的数值并成一串
#[derive(Debug, PartialEq)]
enum Part {
    Char(char),
    Numbers(usize),
}

impl FirstLine {
    fn is_armed(&self) -> bool {
        matches!(self, Self::Armed)
    }

    /// 送入一条数据行；返回上一条（首行）是否应当撤回
    fn doubts(&mut self, text: &str, shape: Shape) -> bool {
        if matches!(self, Self::Done) {
            return false;
        }
        if matches!(shape, Shape::Rejected(_) | Shape::Header) {
            // 只有接入后的头一行可能残缺：它不是数据，后面的就都完整
            if self.is_armed() {
                *self = Self::Done;
            }
            return false;
        }
        let parts = outline(text);
        match std::mem::replace(self, Self::Done) {
            Self::Seen(first) => is_tail(&first, &parts),
            _ => {
                *self = Self::Seen(parts);
                false
            }
        }
    }
}

fn outline(text: &str) -> Vec<Part> {
    let b = text.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let starts = |i: usize| match b.get(i) {
        Some(b'+' | b'-') => digit(i + 1) || (b.get(i + 1) == Some(&b'.') && digit(i + 2)),
        Some(b'.') => digit(i + 1),
        _ => digit(i),
    };
    let mut parts = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if starts(i) {
            i += 1;
            while digit(i) || b.get(i) == Some(&b'.') {
                i += 1;
            }
            if matches!(b.get(i), Some(b'e' | b'E')) && (digit(i + 1) || starts(i + 1)) {
                i += 2;
                while digit(i) {
                    i += 1;
                }
            }
            match parts.last_mut() {
                Some(Part::Numbers(n)) => *n += 1,
                _ => parts.push(Part::Numbers(1)),
            }
            let gap = b[i..]
                .iter()
                .take_while(|c| matches!(c, b' ' | b'\t' | b',' | b';' | b'|'))
                .count();
            if starts(i + gap) {
                // `39.8,,38.3`：空着的一格也占一列
                let cells = b[i..i + gap]
                    .iter()
                    .filter(|c| matches!(c, b',' | b';'))
                    .count();
                if let Some(Part::Numbers(n)) = parts.last_mut() {
                    *n += cells.saturating_sub(1);
                }
                i += gap;
            }
            continue;
        }
        let c = text[i..].chars().next().unwrap_or(' ');
        i += c.len_utf8();
        if !c.is_whitespace() {
            parts.push(Part::Char(c));
        }
    }
    parts
}

fn is_tail(first: &[Part], next: &[Part]) -> bool {
    if first == next {
        return false; // `| 1 | 2 |` 每行都以分隔符开头
    }
    let lead = |p: &[Part]| {
        p.iter()
            .take_while(|p| matches!(p, Part::Char(',' | ';' | '|' | ':' | '=')))
            .count()
    };
    let (first, next) = (&first[lead(first)..], &next[lead(next)..]);
    if first.is_empty() || first.len() > next.len() {
        return false;
    }
    let whole = first.len() == next.len();
    let next = &next[next.len() - first.len()..];
    let head = match (&first[0], &next[0]) {
        (Part::Numbers(a), Part::Numbers(b)) => a < b || (a == b && !whole),
        (a, b) => a == b && !whole,
    };
    // 后面各串的长度可以不同：数组本来就可能变长
    let alike =
        |(a, b): (&Part, &Part)| a == b || matches!((a, b), (Part::Numbers(_), Part::Numbers(_)));
    head && first[1..].iter().zip(&next[1..]).all(alike)
}

// ── 通道登记 ──

/// 通道身份：组名 + 名字 + 同名序号。名字为空的是无名列，序号即列号。
#[derive(Debug, Clone, Default, PartialEq)]
struct Ident {
    scope: String,
    name: String,
    sub: u16,
    /// 同名但量纲不同的第二个量，用单位区分：`Battery: 3.71 V` 与 `Battery: 81 %`
    unit: String,
    /// 只剩显示用的组名（见 `drop_scope`）
    shown: String,
}

impl Ident {
    fn of(f: &Field, source: &str) -> Self {
        Self {
            scope: f.scope.of(source).to_string(),
            name: f.name.of(source).to_string(),
            sub: f.sub,
            unit: String::new(),
            shown: String::new(),
        }
    }

    fn is(&self, f: &Field, source: &str) -> bool {
        self.sub == f.sub && self.name == f.name.of(source) && self.scope == f.scope.of(source)
    }

    /// 展示名。`indexed`：同名的值不止一个，需要带下标
    fn label(&self, indexed: bool) -> String {
        if self.name.is_empty() {
            return String::new();
        }
        let mut s = String::new();
        let scope = match self.shown.is_empty() {
            true => &self.scope,
            false => &self.shown,
        };
        if !scope.is_empty() {
            push_label(&mut s, scope);
            s.push('.');
        }
        push_label(&mut s, &self.name);
        if s.contains("  ") || s.contains('\t') {
            s = s.split_whitespace().collect::<Vec<_>>().join(" ");
        }
        if indexed {
            s.push_str(&format!("[{}]", self.sub));
        }
        if !self.unit.is_empty() {
            s.push_str(&format!(" ({})", self.unit));
        }
        s
    }
}

/// 两层标签合成的来源，原文是 `[app] ACC`、`[I/app] ACC` 或 `app: ACC`，写成 `app.ACC`；
/// `Motor[1] Speed` 本来就是一个名字
fn push_label(s: &mut String, label: &str) {
    let inner = label.strip_prefix('[').unwrap_or(label);
    let bracket = inner.split_once("] ").filter(|l| !l.0.contains('['));
    match bracket.or_else(|| label.split_once(": ")) {
        Some((outer, inner)) => {
            s.push_str(outer);
            s.push('.');
            s.push_str(inner.trim_start());
        }
        None => s.push_str(label),
    }
}

/// 同名而量纲冲突的量另算一个身份
fn unit_hash(ident: u64, unit: &str) -> u64 {
    ident ^ hash(split_prefix(unit).0).rotate_left(7)
}

/// 登记前的身份只用哈希比对，启动阶段才不会为每行分配一堆字符串
fn ident_hash(f: &Field, source: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |bytes: &[u8]| {
        for b in bytes.iter().chain(&[0xFF]) {
            h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    eat(f.scope.of(source).as_bytes());
    eat(f.name.of(source).as_bytes());
    eat(&f.sub.to_le_bytes());
    h
}

struct Channel {
    ident: Ident,
    unit: String,
    /// 最近一次换算过的其他单位及其 10 的幂
    other_unit: Option<(String, Factor)>,
    /// 名字带不带下标；`None` = 未定（固定列数时名字随后才来）
    indexed: Option<bool>,
    /// 有过有限值。此前见到的第一个单位照单全收，不做换算
    seen: bool,
    /// 哪些来源标签写过它
    writer: Writer,
    /// 已有历史之后才发现标签在区分来源：本通道归写得最多的那个标签（哈希，0 = 未指定），
    /// 名字不改，其余来源另开通道
    owner: u64,
    /// 上一帧的值，缺席时沿用
    last: f64,
    /// 正在凑的这一帧里的值
    row: Option<f64>,
    present: u8,
    absent: u8,
    /// 凑帧时要不要等它：偶尔才打印一次的通道不等
    awaited: bool,
}

impl Channel {
    fn new(ident: Ident, unit: &str) -> Self {
        Self {
            ident,
            unit: unit.to_string(),
            other_unit: None,
            indexed: None,
            seen: false,
            writer: Writer::default(),
            owner: 0,
            last: f64::NAN,
            row: None,
            present: 0,
            absent: 0,
            awaited: true,
        }
    }

    /// 是不是字段 `f` 的通道：名字相同，单位也说得通
    fn takes(&self, f: &Field, source: &str) -> bool {
        self.ident.is(f, source) && self.measures(f.unit.of(source))
    }

    /// 单位与本通道是同一个量纲，或至少有一个不认识
    fn measures(&self, unit: &str) -> bool {
        unit.is_empty()
            || unit == self.unit
            || self.other_unit.as_ref().is_some_and(|(u, _)| u == unit)
            || !conflicts(unit, &self.unit)
    }

    /// 不再有数据写入：曲线到此为止，不拖一条平线
    fn retire(&mut self) {
        self.row = None;
        self.last = f64::NAN;
        self.awaited = false;
        self.present = 0;
    }

    /// 换算到本通道首个单位。数值本身按原样，只有同一通道中途换前缀才乘 10 的幂。
    fn scaled(&mut self, value: f64, unit: &str) -> f64 {
        if !self.seen {
            if self.unit.is_empty() {
                self.unit = unit.to_string();
            }
            self.seen = value.is_finite();
        }
        if unit == self.unit {
            return value;
        }
        let factor = match &self.other_unit {
            Some((u, f)) if u == unit => *f,
            _ => {
                let f = self.factor_of(unit);
                self.other_unit = Some((unit.to_string(), f));
                f
            }
        };
        factor.apply(value)
    }

    fn factor_of(&mut self, unit: &str) -> Factor {
        if unit.is_empty() {
            // 4.7k 之后的 980 是没到千；而 kΩ 通道里的裸数多半只是省了单位
            if !is_bare_prefix(&self.unit) {
                return Factor::default();
            }
            let f = split_prefix(&self.unit).1;
            return Factor {
                exp: -f.exp,
                bin: -f.bin,
                sixty: 0,
            };
        }
        if self.unit.is_empty() {
            // 此前没有单位：视为基本单位，980 之后的 1.2kΩ 是 1200 Ω
            let (base, factor) = split_prefix(unit);
            // `35mV` 坏成 `35mZ`：不认识的不能从此挂在通道上
            if is_unit(unit) {
                self.unit = base.to_string();
            }
            return factor;
        }
        conversion(unit, &self.unit).unwrap_or_default()
    }
}

/// 登记前暂存的一个取值
struct Pending {
    hash: u64,
    ident: Ident,
    value: f64,
    unit: String,
    /// 只是断点：不算一次出现，也不能单独登记出通道
    gap: bool,
}

struct PendingLine {
    no: u64,
    values: Vec<Pending>,
}

struct Header {
    no: u64,
    /// 那一行的日志标签：`I (12) app: init done` 不是后面裸数据的表头
    log: u64,
    logged: bool,
    sep: Sep,
    names: Vec<ChannelInfo>,
}

/// 纯数值行的一列。只出现过文字的列（状态、名称）不占通道，头一次有数值才登记
#[derive(Clone, Default)]
struct Column {
    id: Option<usize>,
    info: ChannelInfo,
}

/// 与当前列结构对不上的行先攒着，够数了才换，换时一并补画
struct NewTable {
    width: usize,
    header: Option<Vec<ChannelInfo>>,
    /// 出现过数值 / 文字的列（位图）
    numbers: u64,
    texts: u64,
    /// 最近一行的行号
    no: u64,
    /// 其中几行已记作坏行
    errors: u64,
    rows: Vec<Vec<Cell>>,
    /// 这种行比现有列宽的多来了几行
    votes: usize,
}

struct Cell {
    value: f64,
    unit: String,
}

/// 已有通道之后的新名字
struct Candidate {
    hash: u64,
    /// 最近一次出现的行号，以及与再前一次隔了多少行（0 = 只见过一次）
    no: u64,
    gap: u64,
}

#[derive(Default)]
struct Registry {
    channels: Vec<Channel>,
    /// 当前列宽的各列
    columns: Vec<Column>,
    /// 用过的其他列宽：换回来时接着用原来的通道与名字
    tables: Vec<Vec<Column>>,
    pending: Option<NewTable>,
    /// 当前列结构的行以分隔符结尾：最后可能还有一格，一直是空的
    trailing: bool,
    /// 这一格有过几次值
    wider: u8,
    /// 换列时补画的行里，先前记作坏行的条数
    recovered: u64,
    /// 非空行计数，两次确认的窗口以此为准
    no: u64,
    /// 还没有任何通道时的行，确认后整体回放，首个值因此不丢
    log: VecDeque<PendingLine>,
    /// 首次出现重复名字时，那个名字所在行的行号：一轮从这里开始
    cycle: Option<u64>,
    candidates: Vec<Candidate>,
    /// 本行名字里去掉过计数：是一条条的事件，不是慢速量
    events: bool,
    header: Option<Header>,
    /// 上一行粘连写法的（名字，数值）
    glued: (u64, u64),
    /// 本帧由第一个通道开头
    opened_by_first: bool,
    /// 本行的来源标签（哈希，0 = 没有）
    tag: u64,
    kind: TagKind,
    sources: Alternation,
    /// 刚认定这类标签在区分来源，本行因此还没有写入
    split: Vec<u64>,
    /// 重放中：不再重复观察
    replaying: bool,
    /// 上一行各字段对应的通道号，绝大多数行顺序不变，免去查找
    hint: Vec<usize>,
    /// 前多少个通道的名字已经定下
    named: usize,
    ids: Vec<(usize, f64)>,
}

impl Registry {
    fn channels(&self) -> Vec<ChannelInfo> {
        if self.channels.is_empty() {
            // 数据还没来就先亮出表头；只限明确用分隔符写的，免得把一句话显示成几个通道
            return self
                .header
                .as_ref()
                .filter(|h| h.no == self.no && matches!(h.sep, Sep::Hard(_)))
                .map_or_else(Vec::new, |h| h.names.clone());
        }
        self.channels
            .iter()
            .map(|c| {
                let indexed = c.indexed.unwrap_or_else(|| self.has_siblings(&c.ident));
                ChannelInfo {
                    name: c.ident.label(indexed),
                    unit: c.unit.clone(),
                }
            })
            .collect()
    }

    /// 同名的值不止一个
    fn has_siblings(&self, id: &Ident) -> bool {
        let same = |o: &Ident| o.sub > 0 && o.name == id.name && o.scope == id.scope;
        !id.name.is_empty() && self.channels.iter().any(|c| same(&c.ident))
    }

    /// 半截的一轮不能和重连后的数据拼成一帧；断线前后的行也不算「先后出现两次」
    fn resync(&mut self) {
        for c in &mut self.channels {
            c.row = None;
        }
        self.log.clear();
        self.cycle = None;
        self.candidates.clear();
        self.pending = None;
        self.header = None;
    }

    fn line(&mut self, line: &mut LineParser, shape: Shape, text: &str, out: Sink) -> Outcome {
        self.no += 1;
        let result = self.take_shape(line, shape, text, out);
        // 登记它的那一行过后名字就定下来：之后同名的又多出几个值，`x` 也不改叫 `x[0]`
        for i in self.named..self.channels.len() {
            self.channels[i].indexed = Some(self.has_siblings(&self.channels[i].ident));
        }
        self.named = self.channels.len();
        result
    }

    fn take_shape(
        &mut self,
        line: &mut LineParser,
        shape: Shape,
        text: &str,
        out: Sink,
    ) -> Outcome {
        self.kind = line.kind;
        if line.kind == TagKind::Number && is_long_number(line.tag.of(text)) {
            self.sources.counting = true;
        }
        self.tag = match line.kind {
            TagKind::None => 0,
            _ => hash(line.tag.of(text)),
        };
        // 表头与数据之间的分割线：`-----|-----`
        if let Some(h) = self.header.as_mut().filter(|h| h.no + 1 == self.no) {
            if line.rule {
                h.no += 1;
                return Err(Reason::NoNumber);
            }
        }
        match shape {
            Shape::Rejected(reason) => Err(reason),
            Shape::Bare => self.bare(line, text, out),
            Shape::Header => {
                self.keep_header(line, text);
                Err(match line.sep {
                    Sep::Soft => Reason::NoNumber, // 几个空格隔开的词更可能是一句话
                    _ => Reason::Header,
                })
            }
            Shape::Glued => {
                if !self.is_glued_data(line, text) {
                    return Err(Reason::Header);
                }
                // `温度25℃,湿度60%` 的单位紧跟着数，不会是表头；`CH1.V,CH2.V` 可能是
                let named =
                    |f: &Field| f.unit.is_empty() || text[..f.unit.start as usize].ends_with('.');
                if line.heads.len() > 1 && line.fields.iter().all(named) {
                    self.keep_header(line, text);
                }
                self.keyed(line, 0..line.fields.len(), text, out)
            }
            Shape::Keyed => self.keyed(line, 0..line.fields.len(), text, out),
            Shape::Samples if line.fields.is_empty() => Err(Reason::NoNumber),
            Shape::Samples => {
                // 一批样本 = 同一通道的多个时刻
                let mut result = Err(Reason::PendingConfirm);
                for i in 0..line.fields.len() {
                    let one = self.keyed(line, i..i + 1, text, out);
                    result = result.or(one);
                }
                result
            }
        }
    }

    /// 已在画无名列时，`ch1,ch2` 是重复打印的表头，`T25.3 H60.1` 是另一种数据：
    /// 同样的名字，数变了才是数据
    fn is_glued_data(&mut self, line: &LineParser, text: &str) -> bool {
        let source = line.source(text);
        let fold = |f: fn(&Field, &str) -> u64| {
            line.fields.iter().fold(1, |h: u64, x| {
                h.wrapping_mul(0x0100_0000_01b3) ^ f(x, source)
            })
        };
        let now = (fold(ident_hash), fold(|f, _| f.value.to_bits()));
        let last = std::mem::replace(&mut self.glued, now);
        let known = |f: &Field| self.channels.iter().any(|c| c.ident.is(f, source));
        self.columns.is_empty()
            || (last.0 == now.0 && last.1 != now.1)
            || line.fields.iter().all(known)
    }

    // ── 来源标签 ──

    /// 记下是谁写的这些通道；返回是否刚认定标签在区分来源，此时本行不能写入
    fn note_source(&mut self) -> bool {
        if self.tag == 0 {
            return false;
        }
        let mut from = None;
        for (id, _) in &self.ids {
            from = self.channels[*id].writer.wrote(self.tag).or(from);
        }
        self.switched(from, false)
    }

    fn switched(&mut self, from: Option<(u64, u32)>, differ: bool) -> bool {
        let Some((from, run)) = from.filter(|_| !self.replaying) else {
            return false;
        };
        let sources = &mut self.sources;
        self.split = sources.switched(from, self.tag, self.kind, run, differ);
        !self.split.is_empty()
    }

    /// 已有的历史留在原通道，归写得最多的那个来源继续用
    fn keep_owners(&mut self, sources: &[u64]) {
        for c in &mut self.channels {
            let major = c.writer.major();
            if c.ident.scope.is_empty() && c.owner == 0 && sources.contains(&major) {
                c.owner = major;
            }
        }
    }

    /// 这个组名其实是状态：通道名已经定了，此后不带组名的同名量照旧画进来
    fn drop_scope(&mut self, scope: u64) {
        for i in 0..self.channels.len() {
            let id = &self.channels[i].ident;
            let taken = |c: &Channel| c.ident.scope.is_empty() && c.ident.name == id.name;
            if hash(&id.scope) == scope && !self.channels.iter().any(taken) {
                let c = &mut self.channels[i].ident;
                c.shown = std::mem::take(&mut c.scope);
            }
        }
    }

    /// 带组名的字段对应的、尚未带组名的老通道
    fn unscoped(&self, f: &Field, source: &str, rowed: bool) -> Option<usize> {
        if rowed {
            return self.columns.get(usize::from(f.sub))?.id;
        }
        let same = |c: &Channel| {
            c.owner != 0
                && c.ident.scope.is_empty()
                && c.ident.sub == f.sub
                && c.ident.name == f.name.of(source)
        };
        self.channels.iter().position(same)
    }

    /// 发现来源之前就登记的通道，归它原来的主人
    fn owned(&self, f: &Field, source: &str, rowed: bool) -> Option<usize> {
        let owner = if rowed { f.name } else { f.scope };
        let id = self.unscoped(f, source, rowed)?;
        (!owner.is_empty() && self.channels[id].owner == hash(owner.of(source))).then_some(id)
    }

    /// 计数被改判为标识：并在一起的那条曲线到此为止
    fn retire_name(&mut self, stem: &str) {
        for c in self.channels.iter_mut().filter(|c| c.ident.name == stem) {
            c.retire();
        }
    }

    // ── 固定列数 ──

    /// 固定列数：按位置，列数不符即坏行。名字取自首个带名字的行，此后同名的按名字归位，
    /// 名字不同的行（恰好也有这么多个值）是别的日志
    fn fixed(
        &mut self,
        line: &mut LineParser,
        shape: Shape,
        text: &str,
        count: usize,
        out: Sink,
    ) -> Outcome {
        match shape {
            Shape::Rejected(Reason::TooManyValues) => return Err(Reason::TooManyValues),
            Shape::Rejected(_) | Shape::Header => return Err(Reason::Malformed),
            _ if line.fields.is_empty() && self.channels.is_empty() => {
                return Err(Reason::Malformed)
            }
            Shape::Bare => {
                if line.texts && line.fields.len() != count {
                    line.fields.retain(|f| !f.text); // `1,2,3,RUN` 是三列数值
                }
                if !line.fit(count) {
                    return Err(Reason::WidthMismatch);
                }
            }
            _ => {}
        }
        let source = line.source(text);
        if self.channels.is_empty() {
            let columns = (0..count).map(|i| Ident {
                sub: i as u16,
                ..Default::default()
            });
            self.channels = columns.map(|id| Channel::new(id, "")).collect();
        }
        self.ids.clear();
        let named = shape != Shape::Bare && line.fields.iter().all(|f| !f.name.is_empty());
        let settled = self
            .channels
            .iter()
            .any(|c| c.seen || !c.ident.name.is_empty());
        if named && settled {
            for f in &line.fields {
                let Some(id) = self.channels.iter().position(|c| c.ident.is(f, source)) else {
                    return Err(Reason::WidthMismatch);
                };
                self.ids.push((id, f.value));
            }
            self.add_gaps(line, source);
            if self.ids.len() != count {
                return Err(Reason::WidthMismatch);
            }
            for (f, (id, v)) in line.fields.iter().zip(&mut self.ids) {
                *v = self.channels[*id].scaled(f.value, f.unit.of(source));
            }
            self.commit(out);
            return Ok(());
        }
        if line.fields.len() != count {
            return Err(Reason::WidthMismatch);
        }
        for (i, f) in line.fields.iter().enumerate() {
            let c = &mut self.channels[i];
            if !f.name.is_empty() && !c.ident.is(f, source) {
                c.ident = Ident::of(f, source);
            }
            self.ids.push((i, c.scaled(f.value, f.unit.of(source))));
        }
        self.commit(out);
        Ok(())
    }

    fn log_tag(&self) -> u64 {
        match self.kind {
            TagKind::Module => self.tag,
            _ => 0, // `[107] 575 96` 的 107 每行都不同
        }
    }

    fn keep_header(&mut self, line: &LineParser, text: &str) {
        // 运行中的告警文字不能给通道改名：已有数据后，只留意明确用分隔符写的表头，
        // 而且要由紧随其后的几行数据印证（见 `bare`）
        let hard = matches!(line.sep, Sep::Hard(_));
        if !self.channels.is_empty() && (self.columns.is_empty() || !hard) {
            return;
        }
        let names = line
            .heads
            .iter()
            .map(|(name, unit)| ChannelInfo {
                name: name
                    .of(text)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                unit: unit.of(text).to_string(),
            })
            .collect();
        self.header = Some(Header {
            no: self.no,
            log: self.log_tag(),
            logged: line.logged,
            sep: line.sep,
            names,
        });
    }

    // ── 无名列 ──

    fn bare(&mut self, line: &mut LineParser, source: &str, out: Sink) -> Outcome {
        let (active, log) = (self.columns.len(), self.log_tag());
        let mut names = self
            .header
            .take()
            .filter(|h| h.no + 1 == self.no && h.log == log && h.sep == line.sep)
            .filter(|h| line.logged || !h.logged)
            // 本行正好是现有的列数：上一行是一句带逗号的话
            .filter(|h| line.fields.len() != active || h.names.len() - line.stamps == active)
            .and_then(|h| match_header(line, h.names));
        let count = |line: &LineParser| line.fields.iter().filter(|f| !f.missing).count();
        if active > 0 && names.is_none() && !line.fit(active) {
            if count(line) == 0 {
                return Err(Reason::NoNumber);
            }
            // 列数不同的行不会是同一个信号换了状态：来过两次就算
            let from = match self.columns.iter().find_map(|c| c.id) {
                Some(id) if self.tag != 0 => self.channels[id].writer.wrote(self.tag),
                _ => None,
            };
            if self.switched(from, true) {
                return Err(Reason::PendingConfirm);
            }
        } else if active == 0 && names.is_none() {
            line.fit(line.default_width());
        }
        let (width, numbers) = (line.fields.len(), count(line));
        if line.clock_like && width != active {
            return Err(Reason::ClockOnly);
        }
        if width > MAX_CHANNELS {
            return Err(Reason::TooManyChannels);
        }
        if active > 0 && width == active {
            // 重复打印的表头，或一行恰好同样长的文字；有一部分名字对得上才是表头真的改了
            names = names.filter(|n| {
                let same = |(c, n): (&Column, &ChannelInfo)| c.info.name == n.name;
                let same = self.columns.iter().zip(n).filter(|p| same(*p)).count();
                (1..width).contains(&same)
            });
        }
        if !self.trusts_texts(line, numbers, names.is_some()) {
            return Err(match line.explicit {
                true => Reason::Malformed,
                false => Reason::NoNumber,
            });
        }
        if active == 0 {
            return self.first_table(line, names, numbers, source, out);
        }
        let following = self
            .pending
            .as_ref()
            .is_some_and(|p| p.header.is_some() && p.width == width);
        if width == active && names.is_none() && !following {
            self.trailing = line.tail == 1;
            self.outvote();
            return self.commit_cells(
                line.fields.iter().map(|f| (f.value, f.unit.of(source))),
                out,
            );
        }
        // `100,200,` 之后的 `100,200,1001`：最后一格终于有值了。
        // 头一次只画前面几列，第二次加一列
        if self.trailing && line.tail == 0 && width == active + 1 && names.is_none() {
            self.wider += 1;
            if self.wider < 2 {
                let known = line.fields.iter().take(active);
                return self.commit_cells(known.map(|f| (f.value, f.unit.of(source))), out);
            }
            self.pending = None;
            self.hold(line, None, source, 0);
            return self.switch_table(out);
        }
        // 只是列数不同的才算坏行；夹着文字的可能是一句话
        let bad = width != active && !line.texts;
        if self.hold(line, names, source, u64::from(bad)) < self.needed(width) {
            return Err(match bad {
                true => Reason::WidthMismatch,
                false => Reason::PendingConfirm,
            });
        }
        let recovered = self.pending.as_ref().map_or(0, |p| p.errors);
        let result = self.switch_table(out);
        // 本行没有记作坏行
        self.recovered += recovered - u64::from(bad);
        result
    }

    /// 数据行里夹着文字时采不采信
    fn trusts_texts(&self, line: &LineParser, numbers: usize, header: bool) -> bool {
        // `STM32 Bootloader Menu` 下面的 `1 Download image` 不是表格
        let table = matches!(line.sep, Sep::Hard(_)) || numbers >= 2;
        if !line.texts || (header && table) {
            return true;
        }
        let known = line.fields.len() == self.columns.len()
            && self
                .columns
                .iter()
                .zip(&line.fields)
                .all(|(c, f)| c.id.is_none() || !f.text);
        let texts = line.fields.iter().filter(|f| f.text).count();
        let numbers = numbers + line.stamps;
        if line.loose {
            return known; // `Loaded 3 modules, 5, 2 failed` 是一句话
        }
        let split = matches!(line.sep, Sep::Hard(_)) || line.fields[1..].iter().all(|f| f.tabs > 0);
        known || (split && numbers >= 2 && texts <= numbers)
    }

    /// 还没有列结构时的数值行
    fn first_table(
        &mut self,
        line: &mut LineParser,
        names: Option<Vec<ChannelInfo>>,
        numbers: usize,
        source: &str,
        out: Sink,
    ) -> Outcome {
        let width = line.fields.len();
        let blank = line.fields.iter().any(|f| f.missing && !f.text);
        if numbers == 0 || (line.sep == Sep::Soft && blank && names.is_none()) {
            return Err(Reason::NoNumber); // 缺测值不能凭空开出一列
        }
        let fresh = self.channels.is_empty();
        if fresh && width == 1 && names.is_none() {
            // 单独一个数可能只是启动时打印的波特率，也等第二次
            line.immediate = false;
            return self.keyed(line, 0..1, source, out);
        }
        if line.explicit && width == self.channels.len() && !line.texts {
            // 手选分隔符：带标签的行之后省略了标签，按位置对应
            self.ids.clear();
            for (id, f) in line.fields.iter().enumerate() {
                let v = self.channels[id].scaled(f.value, f.unit.of(source));
                self.ids.push((id, v));
            }
            return self.commit_ids(out);
        }
        // 夹着文字的行、或已有带名通道时的数值行，要再来一行印证
        let sure = names.is_some() || (fresh && !line.texts);
        self.hold(line, names, source, 0);
        if !sure {
            let texts = self.pending.as_ref().map_or(0, |p| p.texts);
            let key = (texts << 8 | width as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            if !self.sighted(key) {
                return Err(Reason::PendingConfirm);
            }
        }
        self.leave_startup();
        self.trailing = line.tail == 1;
        self.switch_table(out)
    }

    /// 攒下与当前列结构不同的一行；返回连续攒了几行
    fn hold(
        &mut self,
        line: &LineParser,
        header: Option<Vec<ChannelInfo>>,
        source: &str,
        errors: u64,
    ) -> usize {
        let bits = |test: fn(&Field) -> bool| {
            let cells = line.fields.iter().enumerate();
            cells.fold(0u64, |m, (i, f)| m | (u64::from(test(f)) << i))
        };
        let (numbers, texts) = (bits(|f| !f.missing), bits(|f| f.text));
        let row = line.fields.iter().map(|f| Cell {
            value: f.value,
            unit: f.unit.of(source).to_string(),
        });
        let row: Vec<Cell> = row.collect();
        let now = self.no;
        let fits = |p: &NewTable| {
            header.is_none()
                && p.width == row.len()
                && now - p.no <= CONFIRM_WINDOW
                && (p.numbers | numbers) & (p.texts | texts) == 0
        };
        if !self.pending.as_ref().is_some_and(fits) {
            self.pending = None;
        }
        let p = self.pending.get_or_insert_with(|| NewTable {
            width: row.len(),
            header,
            numbers: 0,
            texts: 0,
            no: now,
            errors: 0,
            rows: Vec::new(),
            votes: 0,
        });
        p.numbers |= numbers;
        p.texts |= texts;
        p.no = now;
        p.errors += errors;
        p.rows.push(row);
        p.votes += 1;
        p.votes
    }

    /// 来了一行现有列宽的：攒着的那种要占到多数才换，只补画最后没断开的几行
    fn outvote(&mut self) {
        let Some(p) = &mut self.pending else {
            return;
        };
        p.votes -= 1;
        p.errors = 0;
        p.rows.clear();
        if p.votes == 0 || p.header.is_some() {
            self.pending = None;
        }
    }

    fn needed(&self, width: usize) -> usize {
        let header = self.pending.as_ref().is_some_and(|p| p.header.is_some());
        match header || self.tables.iter().any(|t| t.len() == width) {
            true => KNOWN_STREAK,
            false => RELOCK_STREAK,
        }
    }

    /// 换到攒下的那种列结构并补画。原来的通道与数据都留着，只是不再更新
    fn switch_table(&mut self, out: Sink) -> Outcome {
        let Some(p) = self.pending.take() else {
            return Err(Reason::PendingConfirm);
        };
        let columns = self.table_for(&p)?;
        let old = std::mem::replace(&mut self.columns, columns);
        for id in old.iter().filter_map(|c| c.id) {
            if !self.columns.iter().any(|c| c.id == Some(id)) {
                self.channels[id].retire();
            }
        }
        for id in self.columns.iter().filter_map(|c| c.id) {
            self.channels[id].awaited = true;
            self.channels[id].absent = 0;
        }
        if !old.is_empty() {
            if self.tables.len() >= MAX_TABLES {
                self.tables.remove(0);
            }
            self.tables.push(old);
        }
        self.hint.clear();
        let mut result = Ok(());
        for row in &p.rows {
            result = self.commit_cells(row.iter().map(|c| (c.value, c.unit.as_str())), out);
        }
        result
    }

    /// 各列对应的通道：表头按名字找；没有表头时用过的列宽接着用；
    /// 无名列只有位置可依，变宽就在末尾加列；其余另开新通道，免得两个量画进一条线
    fn table_for(&mut self, p: &NewTable) -> Result<Vec<Column>, Reason> {
        if p.header.is_none() {
            let used = self.tables.iter().rposition(|t| t.len() == p.width);
            if let Some(i) = used {
                return Ok(self.tables.remove(i));
            }
        }
        let unnamed = self.columns.iter().all(|c| c.info.name.is_empty());
        let mut table = match p.header.is_none() && unnamed && p.width > self.columns.len() {
            true => self.columns.clone(),
            false => Vec::new(),
        };
        let mut added = Vec::new();
        for i in table.len()..p.width {
            let info = p
                .header
                .as_ref()
                .map_or_else(ChannelInfo::default, |h| h[i].clone());
            let hidden = p.texts >> i & 1 == 1 && p.numbers >> i & 1 == 0;
            let known = self.channels.iter().position(|c| {
                !info.name.is_empty()
                    && c.ident.name == info.name
                    && c.ident.scope.is_empty()
                    && c.ident.sub == 0
            });
            let known = known.filter(|id| !table.iter().any(|c: &Column| c.id == Some(*id)));
            let id = match (hidden, known) {
                (true, _) => None,
                (false, Some(id)) => Some(id),
                (false, None) => {
                    added.push(new_column(i, &info));
                    Some(self.channels.len() + added.len() - 1)
                }
            };
            table.push(Column { id, info });
        }
        if self.channels.len() + added.len() > MAX_CHANNELS {
            return Err(Reason::TooManyChannels);
        }
        self.channels.append(&mut added);
        Ok(table)
    }

    /// 一行各列的值写进通道
    fn commit_cells<'a>(
        &mut self,
        cells: impl Iterator<Item = (f64, &'a str)>,
        out: Sink,
    ) -> Outcome {
        self.ids.clear();
        for (i, (value, unit)) in cells.enumerate() {
            let column = &mut self.columns[i];
            let id = match column.id {
                Some(id) => id,
                // 一直是文字的列头一次有了数值
                None if value.is_finite() && self.channels.len() < MAX_CHANNELS => {
                    self.channels.push(new_column(i, &column.info));
                    *column.id.insert(self.channels.len() - 1)
                }
                None => continue,
            };
            // 无名列里换了一种量纲：是另一个量
            if !self.channels[id].measures(unit) {
                return Err(Reason::Malformed);
            }
            self.ids.push((id, self.channels[id].scaled(value, unit)));
        }
        self.commit_ids(out)
    }

    fn commit_ids(&mut self, out: Sink) -> Outcome {
        if self.ids.is_empty() {
            return Err(Reason::NoNumber);
        }
        if self.note_source() {
            return Err(Reason::PendingConfirm);
        }
        self.commit(out);
        Ok(())
    }

    // ── 带名字的行 ──

    fn keyed(&mut self, line: &LineParser, range: Range<usize>, text: &str, out: Sink) -> Outcome {
        let (fields, source) = (&line.fields[range], line.source(text));
        if self.channels.is_empty() {
            return self.startup(line, fields, source, out);
        }
        self.ids.clear();
        let mut unknown = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            match self.find(i, f, source, line.rowed) {
                Some(id) => {
                    let v = self.channels[id].scaled(f.value, f.unit.of(source));
                    self.ids.push((id, v));
                }
                None => unknown.push(f),
            }
        }
        self.add_gaps(line, source);
        if self.note_source() {
            return Err(Reason::PendingConfirm);
        }
        let mut fresh = Vec::new();
        let mut full = false;
        for f in unknown {
            if self.channels.len() >= MAX_CHANNELS {
                full = true;
                continue;
            }
            // 同一个量换了来源：名字早已确认过，不必再等
            let proven = self
                .unscoped(f, source, line.rowed)
                .is_some_and(|id| self.channels[id].owner != 0);
            let unit = f.unit.of(source);
            let mut ident = Ident::of(f, source);
            let mut hash = ident_hash(f, source);
            if self.channels.iter().any(|c| c.ident.is(f, source)) {
                hash = unit_hash(hash, unit);
                ident.unit = unit.to_string();
            }
            if proven || self.sighted(hash) {
                let mut c = Channel::new(ident, "");
                fresh.push((self.channels.len(), c.scaled(f.value, f.unit.of(source))));
                self.channels.push(c);
            }
        }
        if !self.ids.is_empty() {
            self.ids.append(&mut fresh);
            self.commit(out);
            return Ok(());
        }
        if fields.is_empty() {
            return Err(line.empty_reason());
        }
        // 整行都是新名字：不为它单独出一帧（会给别的通道添一个假样本），值随下一帧给出
        for (id, v) in &fresh {
            self.channels[*id].last = *v;
        }
        match (fresh.is_empty(), full) {
            (false, _) => Ok(()),
            (true, true) => Err(Reason::TooManyChannels),
            (true, false) => Err(Reason::PendingConfirm),
        }
    }

    /// 设备打印了「没有读数」的已知通道：本帧是断点。不认识的名字不因此登记。
    fn add_gaps(&mut self, line: &LineParser, source: &str) {
        for (g, whole) in &line.gaps {
            let owned = self.owned(g, source, line.rowed);
            for (id, c) in self.channels.iter().enumerate() {
                let hit = c.ident.name == g.name.of(source)
                    && c.ident.scope == g.scope.of(source)
                    && (*whole || c.ident.sub == g.sub);
                if (hit || owned == Some(id)) && !self.ids.iter().any(|(i, _)| *i == id) {
                    self.ids.push((id, f64::NAN));
                }
            }
        }
    }

    fn find(&mut self, i: usize, f: &Field, source: &str, rowed: bool) -> Option<usize> {
        if let Some(&id) = self.hint.get(i) {
            if self.channels.get(id).is_some_and(|c| c.takes(f, source)) {
                return Some(id);
            }
        }
        let own = self.channels.iter().position(|c| c.takes(f, source));
        let id = own.or_else(|| {
            let id = self.owned(f, source, rowed)?;
            self.channels[id].measures(f.unit.of(source)).then_some(id)
        })?;
        if self.hint.len() <= i {
            self.hint.resize(i + 1, usize::MAX);
        }
        self.hint[i] = id;
        Some(id)
    }

    /// 记一次出现；返回是否可以登记：窗口内出现过，或虽然很慢但间隔稳定。
    /// 1 Hz 的量夹在 100 Hz 的数据里，第三次出现时登记。
    fn sighted(&mut self, hash: u64) -> bool {
        let Some(i) = self.candidates.iter().position(|c| c.hash == hash) else {
            self.note_candidate(hash, self.no);
            return false;
        };
        let gap = self.no - self.candidates[i].no;
        let known = gap <= CONFIRM_WINDOW || self.steady(hash);
        if known {
            self.candidates.swap_remove(i);
        } else {
            self.note_candidate(hash, self.no);
        }
        known
    }

    /// 上两次间隔与这次相差不到一倍
    fn steady(&self, hash: u64) -> bool {
        let c = self.candidates.iter().find(|c| c.hash == hash);
        c.filter(|c| c.gap > 0 && !self.events).is_some_and(|c| {
            let gap = self.no - c.no;
            gap <= 2 * c.gap && c.gap <= 2 * gap
        })
    }

    fn note_candidate(&mut self, hash: u64, no: u64) {
        if let Some(c) = self.candidates.iter_mut().find(|c| c.hash == hash) {
            c.gap = no - c.no;
            c.no = no;
            return;
        }
        if self.candidates.len() >= MAX_CANDIDATES {
            self.candidates.remove(0);
        }
        self.candidates.push(Candidate { hash, no, gap: 0 });
    }

    /// 还没有通道时：先攒着，等一轮里的名字都出现过两次再整体回放。
    /// 这样多行一组的日志从第一帧起就是对齐的，首个值也不丢。
    fn startup(&mut self, line: &LineParser, fields: &[Field], source: &str, out: Sink) -> Outcome {
        let pending = |f: &Field, gap| {
            let unit = f.unit.of(source);
            let hash = ident_hash(f, source);
            let mut ident = Ident::of(f, source);
            // 攒着的行里同名的量若是另一种量纲，这是第二个量
            let clash = |hash: u64| {
                let past = self.log.iter().flat_map(|l| &l.values);
                past.filter(|p| p.hash == hash)
                    .any(|p| conflicts(&p.unit, unit))
            };
            let other = !unit.is_empty() && clash(hash);
            if other {
                ident.unit = unit.to_string();
            }
            Pending {
                hash: if other { unit_hash(hash, unit) } else { hash },
                ident,
                value: f.value,
                unit: unit.to_string(),
                gap,
            }
        };
        let values: Vec<Pending> = fields
            .iter()
            .map(|f| pending(f, false))
            .chain(line.gaps.iter().map(|(g, _)| pending(g, true)))
            .collect();
        // `12 cm` 与 `4.7 in` 各占一行：没有名字分不成两个通道，只画先来的
        let nameless = |p: &Pending| p.ident.name.is_empty() && p.ident.scope.is_empty();
        if values
            .iter()
            .any(|p| nameless(p) && !p.ident.unit.is_empty())
        {
            return Err(Reason::Malformed);
        }
        if fields.is_empty() && self.log.is_empty() {
            return Err(line.empty_reason());
        }
        let has = |l: &PendingLine| {
            l.values
                .iter()
                .any(|p| values.iter().any(|v| v.hash == p.hash && !v.gap && !p.gap))
        };
        let oldest = self.no.saturating_sub(CONFIRM_WINDOW);
        while self.log.front().is_some_and(|l| l.no < oldest) {
            let Some(l) = self.log.pop_front() else {
                break;
            };
            for p in l.values.iter().filter(|p| !p.gap) {
                self.note_candidate(p.hash, l.no);
            }
        }
        if self.cycle.is_none() {
            self.cycle = self.log.iter().find(|l| has(l)).map(|l| l.no);
        }
        // 直接可信，或虽然很慢、但这已是第三次按同样的间隔出现
        let first = (line.immediate && self.log.is_empty())
            || values.iter().any(|v| !v.gap && self.steady(v.hash));
        self.log.push_back(PendingLine {
            no: self.no,
            values,
        });
        if first {
            self.replay(self.no, 1, out);
            return Ok(());
        }
        let Some(start) = self.cycle else {
            return Err(Reason::PendingConfirm);
        };
        // 都确认了；或某个名字已第三次出现，说明第二轮也走完了；或等到了窗口边缘
        let counts = self.counts(start);
        let ready = counts.iter().all(|(_, n)| *n >= 2)
            || counts.iter().any(|(_, n)| *n >= 3)
            || start <= oldest;
        if !ready {
            return Err(Reason::PendingConfirm);
        }
        self.replay(start, 2, out);
        Ok(())
    }

    /// 从 `start` 行起各名字的出现次数，按首次出现排序
    fn counts(&self, start: u64) -> Vec<(u64, usize)> {
        let mut counts: Vec<(u64, usize)> = Vec::new();
        for p in self
            .log
            .iter()
            .filter(|l| l.no >= start)
            .flat_map(|l| &l.values)
            .filter(|p| !p.gap)
        {
            match counts.iter_mut().find(|(h, _)| *h == p.hash) {
                Some((_, n)) => *n += 1,
                None => counts.push((p.hash, 1)),
            }
        }
        counts
    }

    /// 登记出现次数达到 `need` 的名字，并从 `start` 行起回放
    fn replay(&mut self, start: u64, need: usize, out: Sink) {
        let mut admitted = self.counts(start);
        admitted.retain(|(_, n)| *n >= need);
        admitted.truncate(MAX_CHANNELS);
        let log = std::mem::take(&mut self.log);
        self.cycle = None;
        for line in log.iter().filter(|l| l.no >= start) {
            for p in &line.values {
                let id = self.channels.len();
                // admitted 按首次出现排序，因此通道号就是它的下标
                if !p.gap && admitted.get(id).is_some_and(|(h, _)| *h == p.hash) {
                    if p.ident.name.is_empty() && line.values.len() == 1 {
                        // 单列纯数值行
                        self.columns.push(Column {
                            id: Some(id),
                            ..Default::default()
                        });
                    }
                    self.channels.push(Channel::new(p.ident.clone(), &p.unit));
                }
            }
        }
        let slot = |hash: u64| admitted.iter().position(|(h, _)| *h == hash);
        for line in log {
            self.ids.clear();
            for p in line.values {
                match slot(p.hash).filter(|_| line.no >= start) {
                    Some(id) => {
                        let v = self.channels[id].scaled(p.value, &p.unit);
                        self.ids.push((id, v));
                    }
                    None if p.gap => {}
                    None => self.note_candidate(p.hash, line.no),
                }
            }
            if !self.ids.is_empty() {
                self.commit(out);
            }
        }
    }

    /// 无名列先到：启动期见过的名字转为普通候选
    fn leave_startup(&mut self) {
        self.cycle = None;
        for l in std::mem::take(&mut self.log) {
            for p in l.values.iter().filter(|p| !p.gap).take(32) {
                self.note_candidate(p.hash, l.no);
            }
        }
    }

    // ── 成帧 ──

    /// 把 `ids` 并入当前帧；该等的通道都到齐就输出
    fn commit(&mut self, out: Sink) {
        let first = self.channels.iter().position(|c| c.awaited);
        let has_first = self.ids.iter().any(|(id, _)| Some(*id) == first);
        let open = self.channels.iter().any(|c| c.row.is_some());
        if open {
            let repeated = self
                .ids
                .iter()
                .any(|(id, _)| self.channels[*id].row.is_some());
            // 新一轮已经开始，而手上是丢了开头的上一轮：先结掉，否则会一直错位一行。
            // 只含「不等」的通道时不算——那是慢速通道，直接并进来，不多出一帧。
            let next_cycle = has_first
                && !self.opened_by_first
                && self.channels.iter().any(|c| c.awaited && c.row.is_some());
            if repeated || next_cycle {
                self.emit(out);
                self.opened_by_first = has_first;
            }
        } else {
            self.opened_by_first = has_first;
        }
        for (id, v) in &self.ids {
            self.channels[*id].row = Some(*v);
        }
        if self.channels.iter().all(|c| !c.awaited || c.row.is_some()) {
            self.emit(out);
        }
    }

    fn emit(&mut self, out: Sink) {
        let mut frame = Vec::with_capacity(self.channels.len());
        for c in &mut self.channels {
            if let Some(v) = c.row.take() {
                c.last = v;
                c.absent = 0;
                c.present = c.present.saturating_add(1);
                c.awaited |= c.present >= 2;
            } else {
                c.present = 0;
                c.absent = c.absent.saturating_add(1);
                c.awaited &= c.absent < ABSENT_LIMIT;
            }
            frame.push(c.last);
        }
        out(PlotEvent::Row(frame));
    }
}

/// 表头能否对上这一行。时间戳列已经剥掉，对应的名字也要跳过
fn match_header(line: &mut LineParser, mut names: Vec<ChannelInfo>) -> Option<Vec<ChannelInfo>> {
    let stamps = line.stamps;
    if stamps > 0 && names.len() > stamps && line.fit(names.len() - stamps) {
        names.drain(..stamps);
        return Some(names);
    }
    line.fit(names.len()).then_some(names)
}

fn new_column(i: usize, info: &ChannelInfo) -> Channel {
    let ident = Ident {
        scope: String::new(),
        name: info.name.clone(),
        sub: if info.name.is_empty() { i as u16 } else { 0 },
        unit: String::new(),
        shown: String::new(),
    };
    Channel::new(ident, &info.unit)
}

// ── 分包 ──

/// 分包模式：一行 = 一个或多个数组，每个数组整组替换一个通道。
///
/// - 带名字的进各自通道，首次出现立即登记；没有名字时用来源标签（`[MAG] 1,2,3`）；
/// - 无名的在 `channel_count`（0 = 1）个通道间按行轮转，位置跨 feed 保持；
/// - 组内有坏值就整组丢弃并计数，绝不跳过坏点——那会让后面的谱线整体错位；
///   无名坏组照样占掉它的轮次，否则后续各组会串通道；
/// - 只有一个数的（`temp: 25`、单独的 `1024`）不是数组，忽略且不计坏行。
#[derive(Default)]
struct Packages {
    channels: Vec<PackageChannel>,
    /// 设定的轮转通道数
    count: usize,
    /// 手选了制表符：连着两个是缺了一格
    tab: bool,
    /// 无名数组占用的首个通道号
    unnamed: Option<usize>,
    next: usize,
    /// 上一个完好的行里有几个无名数组
    per_line: usize,
    /// 名字带编号、又不是已知设备词的
    serials: Vec<Serial>,
    /// 同名数组来自不同标签：标签并入名字
    split: bool,
    sources: Alternation,
    no: u64,
    /// 首行登记通道之前的 (通道数, unnamed, next)，首行是残行时据此撤回
    before: (usize, Option<usize>, usize),
    /// 重连后的首行，名字没见过：多半是残行，等下一行印证了再画
    held: Vec<Group>,
    /// 前面有一行的括号没有闭合：一个数组打成了好几行
    wrapped: Option<Wrapped>,
    /// 连续画了多少组不带括号的无名数组。设备一直这样打印时，突然冒出的左括号是坏字符，
    /// 不能因此丢掉后面的行
    bare: u8,
    toks: Vec<Tok>,
    groups: Vec<Group>,
}

/// 折行打印的数组（numpy 的 print、C 初始化列表）。一行 = 一个数组，拼接不在支持之列，
/// 但也不能把中间各行当成完整的数组来画。
#[derive(Clone, Copy)]
struct Wrapped {
    /// 开头那行的缩进
    indent: usize,
    /// 确实是折行：上一行以分隔符结尾，或后续行缩进更深、以分隔符或右括号结尾。
    /// 单凭一个没闭合的括号不算，那可能只是坏了一个字符
    sure: bool,
    /// 最多再丢多少行
    left: u8,
    /// 已经记过一次坏组
    counted: bool,
    /// 还要占掉几个无名数组的轮次
    turns: usize,
}

/// 一行里的一个数组
struct Group {
    name: String,
    tag: String,
    kind: TagKind,
    unit: String,
    values: Vec<f64>,
}

impl Group {
    fn is_unnamed(&self) -> bool {
        self.name.is_empty()
    }
}

#[derive(Clone, Default)]
struct PackageChannel {
    info: ChannelInfo,
    /// 不含标签的名字
    base: String,
    /// 最近写入它的标签
    tag: String,
    /// 连续写了几组（换标签时重新数），以及总共几组
    run: u32,
    writes: u32,
}

/// `Burst 17: 1,2,3` 的编号可能是帧序号，也可能区分不同的数组（`FFT 512` / `FFT 1024`）。
/// 编号换了就先当序号、并在一个通道里；旧编号再次出现才证明是两个数组，此时分开。
struct Serial {
    stem: String,
    seen: Vec<u32>,
    last: u32,
    /// 从头数过一次时，那一轮有多长：再来一轮同样长的才是标识，否则只是设备重启
    wrap: usize,
    /// 当前用词干当名字
    folded: bool,
    settled: bool,
}

impl Packages {
    fn new(count: usize, tab: bool) -> Self {
        Self {
            count,
            tab,
            ..Default::default()
        }
    }

    fn channels(&self) -> Vec<ChannelInfo> {
        self.channels.iter().map(|c| c.info.clone()).collect()
    }

    fn line(
        &mut self,
        parser: &mut LineParser,
        text: &str,
        body: Body,
        first: &mut FirstLine,
        out: Sink,
    ) -> Outcome {
        self.no += 1;
        let wrapped = self.wrapped.take();
        let result = self.scan(parser, text, body);
        if let Some(w) = wrapped.filter(|_| self.wrapped.is_none()) {
            if self.continues(w, text, body) {
                // 整个数组只记一次坏组：开头那行没有数时在这里记
                self.skip_unnamed(w.turns);
                return Err(if w.counted {
                    Reason::NotArray
                } else {
                    Reason::BadElement
                });
            }
        }
        if let Err(reason) = result {
            // JSON 对象里的数组都有名字，不占无名数组的轮次
            if reason.is_error() && json_start(&text[body.start..body.end]).is_none() {
                // 坏字符会把一组断成两组：按上一个完好的行有几组算
                let unnamed = self.groups.is_empty() || self.groups.iter().any(Group::is_unnamed);
                self.skip_unnamed(if unnamed { self.per_line.max(1) } else { 0 });
            }
            return Err(reason);
        }
        let mut groups = std::mem::take(&mut self.groups);
        groups.retain(|g| g.values.len() >= 2);
        if groups.is_empty() {
            return Err(Reason::NotArray);
        }
        if first.is_armed() {
            self.before = (self.channels.len(), self.unnamed, self.next);
            if !self.channels.is_empty() && !groups.iter().all(|g| self.registered(g)) {
                first.doubts(text, Shape::Keyed);
                self.held = groups;
                return Err(Reason::PendingConfirm);
            }
        }
        let mut held = std::mem::take(&mut self.held);
        if first.doubts(text, Shape::Keyed) {
            held.clear();
            // 只在还没有别的数组时撤回：重连后的残行不能清掉已有的
            if self.before.0 == 0 {
                self.retract(groups[0].name.is_empty(), out);
            }
        }
        self.per_line = groups.iter().filter(|g| g.is_unnamed()).count();
        if groups[0].name.is_empty() && self.toks.iter().all(|t| t.kind != Kind::Open) {
            self.bare = self.bare.saturating_add(1);
        }
        for g in held.into_iter().chain(groups) {
            let Some(channel) = self.channel_for(&g) else {
                return Err(Reason::TooManyChannels);
            };
            let c = &mut self.channels[channel];
            c.info.unit = g.unit;
            c.writes = c.writes.saturating_add(1);
            c.run = c.run.saturating_add(1);
            out(PlotEvent::Package {
                channel,
                data: g.values,
            });
        }
        Ok(())
    }

    /// 这一行是不是折行数组的后续；是就继续等右括号
    fn continues(&mut self, mut w: Wrapped, text: &str, body: Body) -> bool {
        let pure = |t: &Tok| matches!(t.kind, Kind::Num | Kind::Hard | Kind::Close);
        let named = !body.scope.is_empty() || !body.tag.is_empty();
        let Some(last) = self.toks.last().filter(|_| !named) else {
            return false;
        };
        if !self.toks.iter().all(pure) {
            return false;
        }
        w.sure |= last.kind != Kind::Num || indent_of(text, body) > w.indent;
        (w.counted, w.turns) = (true, 0);
        if !w.sure {
            return false;
        }
        w.left -= 1;
        if w.left > 0 && !self.toks.iter().any(|t| t.kind == Kind::Close) {
            self.wrapped = Some(w);
        }
        true
    }

    /// 这个数组已有通道
    fn registered(&self, g: &Group) -> bool {
        if g.name.is_empty() {
            return self.unnamed.is_some();
        }
        let stem = numbered(&g.name).map(|(stem, _)| stem);
        let known = |c: &PackageChannel| c.base == g.name || Some(c.base.as_str()) == stem;
        self.channels.iter().any(known)
    }

    /// 上一行只是某一行的后半截：撤掉它画的半组与它登记的通道
    fn retract(&mut self, unnamed: bool, out: Sink) {
        let (len, base, next) = self.before;
        let was_unnamed = self.next != next || self.unnamed != base;
        if unnamed && self.count <= 1 && (was_unnamed || self.channels.len() == len) {
            return; // 同一个通道，本行随即整组盖掉它
        }
        if !unnamed || !was_unnamed {
            self.channels.truncate(len);
            self.unnamed = base;
            self.next = next;
        }
        out(PlotEvent::Relayout);
    }

    fn channel_for(&mut self, g: &Group) -> Option<usize> {
        if g.name.is_empty() {
            let count = self.count.max(1);
            let base = match self.unnamed {
                Some(base) => base,
                None => {
                    let base = self.channels.len();
                    self.channels
                        .resize_with(base + count, PackageChannel::default);
                    self.unnamed = Some(base);
                    base
                }
            };
            let id = base + self.next % count;
            self.next = (self.next + 1) % count;
            return Some(id);
        }
        let name = self.settle_serial(&g.name);
        if let Some(id) = self.known(&name, g) {
            return Some(id);
        }
        if self.channels.len() >= MAX_CHANNELS.max(self.count) {
            return self.fold_overflow(&name);
        }
        Some(self.add(name, g))
    }

    fn add(&mut self, base: String, g: &Group) -> usize {
        let mut c = PackageChannel {
            base,
            tag: g.tag.clone(),
            ..Default::default()
        };
        c.rename(self.split);
        self.channels.push(c);
        self.channels.len() - 1
    }

    /// 已登记的同名通道；标签不同则是另一个来源
    fn known(&mut self, name: &str, g: &Group) -> Option<usize> {
        let named = |c: &PackageChannel| c.base == name && !c.info.name.is_empty();
        if !self.split {
            let id = self.channels.iter().position(named)?;
            let old = &self.channels[id].tag;
            if g.tag.is_empty() || old.is_empty() || *old == g.tag {
                if old.is_empty() {
                    self.channels[id].tag = g.tag.clone();
                }
                return Some(id);
            }
            let (from, to) = (hash(old), hash(&g.tag));
            // `[LEFT] mag:` 与 `[RIGHT] mag:` 一眼可辨；裸词和编号要看它们是否交替
            let run = std::mem::take(&mut self.channels[id].run);
            let split = g.kind == TagKind::Module
                || !self
                    .sources
                    .switched(from, to, g.kind, run, false)
                    .is_empty();
            if !split {
                self.channels[id].tag = g.tag.clone();
                return Some(id);
            }
            self.split = true;
            for c in &mut self.channels {
                c.rename(true);
            }
        }
        self.channels
            .iter()
            .position(|c| named(c) && c.tag == g.tag)
    }

    /// 带编号的名字该用全名还是词干
    fn settle_serial(&mut self, name: &str) -> String {
        let Some((stem, n)) = numbered(name) else {
            return name.to_string();
        };
        // `adc1`、`ch 2` 是名字；隔开写的、或三位以上的编号才可疑
        let glued = name.len() - stem.len() == n.to_string().len();
        let word = stem.rsplit(['.', ' ']).next().unwrap_or(stem);
        let tracked = self.serials.iter().any(|s| s.stem == stem);
        let marked = stem == "#";
        if !tracked
            && !marked
            && ((glued && n < 100) || name.ends_with(']') || is_instance_word(word))
        {
            return name.to_string();
        }
        let Some(s) = self.serials.iter_mut().find(|s| s.stem == stem) else {
            self.serials.push(Serial {
                stem: stem.to_string(),
                seen: vec![n],
                last: n,
                wrap: 0,
                folded: false,
                settled: false,
            });
            return name.to_string();
        };
        let last = std::mem::replace(&mut s.last, n);
        if n != last && !s.settled {
            let gap = name[stem.len()..].trim_end_matches(|c: char| c.is_ascii_digit());
            let full = |n: u32| format!("{stem}{gap}{n}");
            let counted = s.folded
                && s.seen.len() >= 3
                && s.seen.windows(2).all(|w| w[1] == w[0] + 1)
                && s.seen.last() == Some(&last)
                && n == s.seen[0];
            if counted && s.wrap != s.seen.len() {
                // 一直加一、又从头数起：先当设备重启了
                s.wrap = s.seen.len();
                s.seen = vec![n];
            } else if s.seen.contains(&n) {
                // 旧编号又出现了：它在区分不同的数组
                s.settled = true;
                if std::mem::take(&mut s.folded) {
                    let old = full(last);
                    rename_base(&mut self.channels, stem, &old, self.split);
                }
            } else if s
                .seen
                .iter()
                .chain([&n])
                .all(|n| n.is_power_of_two() && *n >= 16)
            {
                s.seen.push(n); // `FFT 512` / `FFT 1024`：点数，不是序号
            } else {
                s.seen.push(n);
                s.settled = s.seen.len() > 48; // 从不回头：就是序号
                if !std::mem::replace(&mut s.folded, true) {
                    rename_base(&mut self.channels, &full(last), stem, self.split);
                }
            }
        }
        if s.folded {
            stem.to_string()
        } else {
            name.to_string()
        }
    }

    /// 通道占满，而且多半是同一个词加不同编号、每个只来过一次：那是没认出来的序号。
    /// 最后一个改用词干当名字，以后都写进它；别的数组不受影响。
    fn fold_overflow(&mut self, name: &str) -> Option<usize> {
        let (stem, n) = numbered(name)?;
        let number = |c: &PackageChannel| match numbered(&c.base) {
            Some((s, n)) if s == stem => Some(n),
            _ => None,
        };
        let same = || self.channels.iter().filter(|c| number(c).is_some());
        if same().count() * 2 < MAX_CHANNELS || same().any(|c| c.writes > 1) {
            return None;
        }
        let mut seen: Vec<u32> = same().filter_map(number).collect();
        seen.push(n);
        let id = self.channels.iter().rposition(|c| number(c).is_some())?;
        self.serials.retain(|s| s.stem != stem);
        self.serials.push(Serial {
            stem: stem.to_string(),
            seen,
            last: n,
            wrap: 0,
            folded: true,
            settled: false,
        });
        self.channels[id].base = stem.to_string();
        self.channels[id].rename(self.split);
        Some(id)
    }

    /// 丢掉的无名组也要占掉它的轮次
    fn skip_unnamed(&mut self, groups: usize) {
        self.next = (self.next + groups) % self.count.max(1);
    }

    fn scan(&mut self, parser: &mut LineParser, text: &str, body: Body) -> Outcome {
        self.groups.clear();
        self.toks.clear();
        let line = &text[body.start..body.end];
        if body.noise || is_noise(line) || hex_dump(line) < line.len() {
            return Err(Reason::NotArray);
        }
        if json_start(line).is_some() {
            self.json(parser, text, body)?;
        } else {
            self.arrays(text, body)?;
        }
        if self.groups.iter().any(|g| g.values.len() > MAX_POINTS) {
            return Err(Reason::TooManyPoints);
        }
        Ok(())
    }

    /// `{"fft":[…],"phase":[…]}`：每个数组一个通道，标量字段忽略
    fn json(&mut self, parser: &mut LineParser, text: &str, body: Body) -> Outcome {
        parser.max_values = 2 * MAX_POINTS;
        match parser.parse(text, body) {
            Shape::Rejected(Reason::Malformed) => {
                let line = &text[body.start..body.end];
                if line.rfind('[') > line.rfind(']') && line.ends_with(['[', ',']) {
                    self.wrapped = Some(Wrapped {
                        indent: 0,
                        sure: true,
                        left: 128,
                        counted: true,
                        turns: 0,
                    });
                }
                return Err(Reason::BadElement);
            }
            Shape::Rejected(Reason::TooManyValues) => return Err(Reason::TooManyPoints),
            Shape::Rejected(_) => return Err(Reason::NotArray),
            _ => {}
        }
        let source = parser.source(text);
        for run in parser.fields.chunk_by(|a, b| a.name == b.name) {
            // 下标不连续 = 数组里夹着字符串或布尔
            if run
                .iter()
                .enumerate()
                .any(|(i, f)| usize::from(f.sub) != i % 65536)
            {
                return Err(Reason::BadElement);
            }
            self.groups.push(Group {
                name: run[0].name.of(source).to_string(),
                tag: parser.tag.of(text).to_string(),
                kind: parser.kind,
                unit: String::new(),
                values: run.iter().map(|f| f.value).collect(),
            });
        }
        Ok(())
    }

    fn arrays(&mut self, text: &str, body: Body) -> Outcome {
        let (start, end, unit) = teleplot_frame(text, body);
        let mut toks = std::mem::take(&mut self.toks);
        let complete = Lexer::new(text, start, end, &mut toks).run(2 * MAX_POINTS);
        let (mut tag, mut kind) = (body.tag, body.kind);
        if let Some(label) = strip_counter(text, &mut toks, true) {
            if kind == TagKind::None {
                (tag, kind) = (label, TagKind::Number);
            }
        }
        // `RUN,1,2,3`：状态字不是数组名
        let state = toks
            .first()
            .is_some_and(|t| t.kind == Kind::Word && is_state_word(t.span.of(text)));
        if state && toks.get(1).is_some_and(|t| t.kind == Kind::Hard) {
            toks.drain(..2);
        }
        if start == body.start {
            drop_parameters(text, &mut toks);
        }
        let mut scan = ArrayScan {
            text,
            toks: &toks,
            scope: body.scope.of(text),
            tag: tag.of(text),
            kind,
            teleplot: start > body.start,
            groups: &mut self.groups,
            valid: 0,
            bad: 0,
            open: false,
            from_start: false,
            need_value: false,
            sentence: false,
        };
        scan.run();
        let sentence = scan.sentence && toks.iter().all(|t| t.kind != Kind::Kv);
        let (open, from_start) = (scan.open, scan.from_start);
        let truncated = open && scan.valid > 0;
        let (valid, mut bad) = (scan.valid, scan.bad);
        if self.tab {
            // `1\t\t3`：缺了一格；每处都是同样多个制表符的是对齐
            let mut gaps = toks
                .windows(2)
                .filter(|w| w.iter().all(|t| t.kind == Kind::Num))
                .map(|w| w[1].tabs);
            let first = gaps.next();
            bad += usize::from(gaps.any(|n| Some(n) != first));
        }
        if toks.iter().any(|t| t.kind == Kind::Close) {
            self.bare = 0;
        }
        // `adc = {`、`[`：左括号独占一行；`menu [` 只是一句话
        let bracket = toks.iter().rposition(|t| t.kind == Kind::Open);
        let named = bracket.is_some_and(|i| i > 0 && toks[i - 1].kind == Kind::Kv);
        if open && from_start && self.bare < 8 && (truncated || named || bracket == Some(0)) {
            let last = toks.last().map(|t| t.kind);
            let unnamed = self.groups.iter().any(|g| g.name.is_empty());
            self.wrapped = Some(Wrapped {
                indent: indent_of(text, body),
                sure: named || !truncated || last == Some(Kind::Hard),
                left: 128,
                counted: truncated,
                turns: usize::from(unnamed && !truncated),
            });
        }
        self.toks = toks;
        if !unit.is_empty() {
            for g in &mut self.groups {
                g.unit = unit.of(text).to_string();
            }
        }
        if !complete {
            return Err(Reason::TooManyPoints);
        }
        if sentence {
            return Err(Reason::NotArray);
        }
        if truncated || (bad > 0 && valid >= 2 && valid > bad) {
            return Err(Reason::BadElement);
        }
        if bad > 0 {
            return Err(Reason::NotArray); // 坏的比好的多：这是一句话，不是数组
        }
        Ok(())
    }

    fn preview(&mut self, parser: &mut LineParser, text: &str, body: Body) -> Vec<PreviewField> {
        let _ = self.scan(parser, text, body);
        self.groups
            .iter()
            .flat_map(|g| {
                let indexed = g.values.len() > 1;
                g.values.iter().enumerate().map(move |(i, v)| PreviewField {
                    name: match (g.name.is_empty(), indexed) {
                        (true, _) => String::new(),
                        (false, true) => format!("{}[{i}]", g.name),
                        (false, false) => g.name.clone(),
                    },
                    value: v.is_finite().then_some(*v),
                    unit: g.unit.clone(),
                })
            })
            .take(PREVIEW_FIELDS)
            .collect()
    }
}

/// `FFT N=4 fs=1000: 1,2,3,4`、`FFT (4 pts): …`、`wave(23.7V): …`：
/// 数组前面的参数不是名字也不是数据，只留行首的词。`FFT 1024:` 的编号属于名字，不动
fn drop_parameters(text: &str, toks: &mut Vec<Tok>) {
    for t in toks.iter_mut().filter(|t| t.kind == Kind::Word) {
        let word = t.span.of(text);
        let reading = |s: &str| {
            let n = scan_number(s.as_bytes(), 0)?;
            Some(s.contains('.') || is_unit(s[n.end..].trim()))
        };
        if let Some((name, inner)) = word.strip_suffix(')').and_then(|w| w.split_once('(')) {
            if reading(inner) == Some(true) {
                t.span.end = t.span.start + name.len() as u32;
            }
        }
    }
    let Some(last) = toks.iter().rposition(|t| t.kind == Kind::Kv) else {
        return;
    };
    let list = &toks[last + 1..];
    let pure = |t: &Tok| matches!(t.kind, Kind::Num | Kind::Hard | Kind::Open | Kind::Close);
    if !list.iter().all(pure) || list.iter().filter(|t| t.kind == Kind::Num).count() < 2 {
        return;
    }
    let head = &toks[..last];
    let keyed = head.iter().any(|t| t.kind == Kind::Kv);
    let parameter = match head {
        [.., t] if t.kind == Kind::Close => true,
        [.., t] if t.kind == Kind::Num => keyed,
        // `FFT 4 pts:`
        [.., n, t] if n.kind == Kind::Num && t.kind == Kind::Word => {
            matches!(
                t.span.of(text),
                "pts" | "points" | "samples" | "bins" | "点"
            )
        }
        _ => false,
    };
    if !parameter {
        return;
    }
    let mut words = head.iter().take_while(|t| t.kind == Kind::Word).count();
    // `N=4` 的 N 是参数名；而 `FFT:1024:` 的 FFT 是名字，1024 才是参数
    if let Some(kv) = head.get(words).filter(|t| words > 0 && t.kind == Kind::Kv) {
        let named = words == 1 && kv.flag && !is_parameter_word(head[0].span.of(text));
        words -= usize::from(!named);
    }
    toks.drain(words..last + usize::from(words == 0));
}

/// 行首空白的宽度
fn indent_of(text: &str, body: Body) -> usize {
    let head = &text[..body.start];
    head.len() - head.trim_end().len()
}

impl PackageChannel {
    fn rename(&mut self, split: bool) {
        self.info.name = if split && !self.tag.is_empty() && !self.base.is_empty() {
            format!("{}.{}", self.tag, self.base)
        } else {
            self.base.clone()
        };
    }
}

fn rename_base(channels: &mut [PackageChannel], from: &str, to: &str, split: bool) {
    if channels.iter().any(|c| c.base == to) {
        return;
    }
    for c in channels.iter_mut().filter(|c| c.base == from) {
        c.base = to.to_string();
        c.rename(split);
    }
}

/// Teleplot 外框 `>name:…§unit|flags` → (正文起点, 正文终点, 单位)
fn teleplot_frame(text: &str, body: Body) -> (usize, usize, Span) {
    let line = &text[body.start..body.end];
    if !line.starts_with('>') {
        return (body.start, body.end, Span::default());
    }
    let start = body.start + line.len() - line.trim_start_matches('>').len();
    let mut end = body.end;
    if let Some(bar) = text[start..end].rfind('|') {
        let flags = &text[start + bar + 1..end];
        if flags.chars().all(|c| c.is_ascii_alphabetic() || c == ',') {
            end = start + bar;
        }
    }
    match text[start..end].find('§') {
        Some(mark) => {
            let unit = Span::new(start + mark + '§'.len_utf8(), end);
            (start, start + mark, trim_span(text, unit))
        }
        None => (start, end, Span::default()),
    }
}

/// 把记号归成数组。遇到解释不了的元素只计数、不中断：
/// 要看完整行才能区分「坏掉的数组」与「带几个数字的文本」。
struct ArrayScan<'a> {
    text: &'a str,
    toks: &'a [Tok],
    scope: &'a str,
    tag: &'a str,
    kind: TagKind,
    teleplot: bool,
    groups: &'a mut Vec<Group>,
    valid: usize,
    bad: usize,
    /// 在括号内
    open: bool,
    /// 括号在这个数组的第一个数之前
    from_start: bool,
    /// 刚过一个分隔符，等一个元素
    need_value: bool,
    /// 数后面隔着空格跟一个词：`100 samples, 5 dropped` 是一句话，不是坏掉的数组
    sentence: bool,
}

impl ArrayScan<'_> {
    fn kind(&self, i: usize) -> Option<Kind> {
        self.toks.get(i).map(|t| t.kind)
    }

    fn run(&mut self) {
        let tail = self
            .toks
            .iter()
            .rposition(|t| !matches!(t.kind, Kind::Hard | Kind::Close))
            .map_or(0, |n| n + 1);
        let mut i = 0;
        let mut closed = false;
        while let Some(t) = self.toks.get(i).copied() {
            i += 1;
            match t.kind {
                Kind::Num => {
                    if i >= 2 && self.broken_number(self.toks[i - 2], t) {
                        self.bad += 1;
                    }
                    if self.groups.is_empty() || closed {
                        self.start_group(String::new(), String::new());
                        closed = false;
                    }
                    self.push_value(t);
                }
                Kind::Word => {
                    if let Some(next) = self.name(i - 1) {
                        closed = false;
                        i = next;
                    } else {
                        self.stray_word(t, i);
                    }
                }
                Kind::Hard => {
                    // 连续分隔符中间缺了一个元素；行尾多余的不算
                    if self.need_value && i < tail {
                        self.bad += 1;
                    }
                    let empty = self.groups.last().is_none_or(|g| g.values.is_empty());
                    if empty && !closed {
                        self.bad += 1;
                    }
                    self.need_value = true;
                }
                Kind::Open => {
                    let fresh = self.groups.last().is_none_or(|g| g.values.is_empty()) && !closed;
                    if self.open {
                        self.bad += 1;
                    } else if !fresh
                        && !closed
                        && self.groups.last().is_some_and(|g| g.values.len() == 1)
                    {
                        // `4 [1,2,3,4]`：前面的数是长度
                        self.groups.last_mut().expect("checked").values.clear();
                    } else if !fresh || self.groups.is_empty() {
                        self.start_group(String::new(), String::new());
                    }
                    closed = false;
                    self.need_value = false;
                    self.open = true;
                    self.from_start = self.groups.last().is_some_and(|g| g.values.is_empty());
                }
                Kind::Close => {
                    self.bad += usize::from(!self.open);
                    self.open = false;
                    self.need_value = false;
                    closed = true;
                }
                Kind::Kv => self.colon_between_values(),
                Kind::Text | Kind::Slash | Kind::Missing => self.bad_element(),
            }
        }
    }

    /// `20<NUL>05`、`6s.000`、`20"05`：一个数中间坏了一个字符，不是两个数
    fn broken_number(&self, prev: Tok, t: Tok) -> bool {
        if prev.kind != Kind::Num {
            return false;
        }
        let between = &self.text.as_bytes()[prev.span.end as usize..t.span.start as usize];
        between.is_ascii() && !between.contains(&b' ') && !between.contains(&b'\t')
    }

    fn start_group(&mut self, name: String, unit: String) {
        // 没有名字的数组用来源标签当名字：`[MAG] 1,2,3`、`[M1] 1,2,3`
        let (name, tag) = if !name.is_empty() {
            (name, self.tag)
        } else if !self.scope.is_empty() {
            (self.scope.to_string(), "")
        } else if self.kind == TagKind::Module {
            (self.tag.to_string(), "")
        } else {
            (name, self.tag)
        };
        self.groups.push(Group {
            name,
            tag: tag.to_string(),
            kind: self.kind,
            unit,
            values: Vec::new(),
        });
        self.need_value = false;
    }

    fn push_value(&mut self, t: Tok) {
        let unit = t.unit.of(self.text);
        let g = self.groups.last_mut().expect("group started");
        let mut v = t.value;
        if !unit.is_empty() && unit != g.unit {
            if g.unit.is_empty() {
                g.unit = unit.to_string();
            } else {
                v = conversion(unit, &g.unit).unwrap_or_default().apply(v);
            }
        }
        g.values.push(v);
        self.valid += 1;
        self.need_value = false;
    }

    /// 第 i 个记号起是否是数组名；返回名字之后的下标
    fn name(&mut self, i: usize) -> Option<usize> {
        let words = self.toks[i..]
            .iter()
            .take(5)
            .take_while(|t| t.kind == Kind::Word)
            .count();
        let last = i + words - 1;
        // `FFT 1024: 1,2,3`：冒号前的数属于名字
        let numbered =
            self.kind(last + 1) == Some(Kind::Num) && self.kind(last + 2) == Some(Kind::Kv);
        let end = last + usize::from(numbered);
        let next = match self.kind(end + 1) {
            Some(Kind::Kv) => end + 2,
            // 没有冒号时只认行首的一个词：`fft 1 2 3`、`fft,1,2,3`
            Some(Kind::Hard) if i == 0 && words == 1 => end + 2,
            Some(Kind::Num | Kind::Open) if i == 0 && words == 1 => end + 1,
            // `Acc (mg) [1, 2, 3], Gyr (dps) [4, 5, 6]`
            Some(Kind::Open) if !self.toks[last].unit.is_empty() => end + 1,
            _ => return None,
        };
        if words > 4 || self.open {
            return None;
        }
        let span = Span {
            start: self.toks[i].span.start,
            end: self.toks[end].span.end,
        };
        let mut name = String::new();
        if !self.scope.is_empty() {
            name = format!("{}.", self.scope);
        }
        name.push_str(
            &span
                .of(self.text)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
        let unit = self.toks[last].unit.of(self.text).to_string();
        self.start_group(name, unit);
        Some(next)
    }

    /// 数组后面单独的单位、或代表缺测的 null；否则是坏元素
    fn stray_word(&mut self, t: Tok, next: usize) {
        let word = t.span.of(self.text);
        if matches!(word, "null" | "None" | "NULL") && !self.groups.is_empty() {
            let mut gap = t;
            gap.value = f64::NAN;
            gap.unit = Span::default();
            self.push_value(gap);
            return;
        }
        let after = next >= 2 && self.toks[next - 2].kind == Kind::Num;
        let last = next == self.toks.len() && !self.need_value && self.valid > 0;
        // `3.70 V, 3.71 V`：单位前后一致；`25.1 C, 60.2 %` 是两个量
        let group = self.groups.last_mut();
        if let Some(g) = group.filter(|g| {
            let same = g.unit.is_empty() || conversion(word, &g.unit) == Some(Factor::default());
            is_unit(word) && same && (last || (after && (g.values.len() == 1 || g.unit == word)))
        }) {
            g.unit = word.to_string();
            return;
        }
        let listed = next < 2 || self.toks[next - 2].kind == Kind::Hard;
        self.sentence |= self.valid > 0 && t.gap && !listed;
        self.bad_element();
    }

    /// 坏元素自己占一个位置，不再算作两个分隔符之间的空缺
    fn bad_element(&mut self) {
        self.bad += 1;
        self.need_value = false;
    }

    /// 值与值之间的冒号：行首的帧序号 `12: 1,2,3`，或 Teleplot 的时间戳 `ts:v;ts:v`
    fn colon_between_values(&mut self) {
        let leading = self.groups.len() == 1
            && self.groups[0].name.is_empty()
            && self.groups[0].values.len() == 1
            && self.valid == 1;
        let dropped = (self.teleplot || leading)
            && self
                .groups
                .last_mut()
                .is_some_and(|g| g.values.pop().is_some());
        if dropped {
            self.valid -= 1;
        } else {
            self.bad += 1;
        }
    }
}
