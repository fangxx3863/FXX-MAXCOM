//! 一行 ASCII 日志 → 字段。
//!
//! 三步：剥日志前缀（[`strip_log_prefix`]）→ 切记号（`Lexer`）→ 按整行形状归约
//! （[`LineParser::parse`]）。是否出图、归哪个通道由上层 [`super::ascii`] 决定。
//!
//! 核心规则：
//! - 数值只能从记号边界开始，`kp2=0.5` 的 2 属于名字；粘连写法 `tmp456` 只在整行
//!   （手选分隔符时为整段）没有别的数时才拆开。
//! - 名字拥有它后面的一串裸数，直到下一个名字：`acc: 0.1, 0.2, 9.8` → acc[0..2]。
//! - 自动与手选分隔符共用这套语法；手选时只多一个兜底：按段逐个解释，段内解释不了即坏行。

use super::number::{
    conversion, is_detached_unit, is_ident_byte, is_unit, is_unit_symbol, scan_clock, scan_date,
    scan_number, scan_opaque, scan_unit_run,
};
use super::source::{
    hash, is_bank_word, is_condition, is_counter_word, is_instance, is_instance_word,
    is_level_word, is_long_number, is_missing_word, is_numbered_state, is_parameter_word, is_rated,
    is_source_file, is_source_name, is_state_total, is_state_word, numbered, Scoped, TagKind,
};

mod kv;
mod noise;
mod positional;
mod prefix;
mod reduce;
mod refine;
mod structured;
mod tokenize;

pub(super) use noise::{hex_dump, is_noise};
pub(super) use prefix::skip_space;
pub use prefix::{strip_log_prefix, Body};
pub(super) use structured::json_start;
pub(super) use tokenize::{strip_counter, trim_span, Kind, Lexer, Tok};

use kv::{is_hex_word, is_plain_name, is_stop_word, names_state, HexKey, Led};
use noise::{is_colon_row, is_rule};
use tokenize::{mark_missing, split_chain, split_glued};

/// 逐点模式单行数值上限：再多就该用分包模式
pub const MAX_VALUES: usize = 64;

/// 源文本中的一段（字节区间）。用下标而不是切片，记号缓冲才能跨行复用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }

    pub fn or(self, other: Self) -> Self {
        if self.is_empty() {
            other
        } else {
            self
        }
    }

    pub fn of(self, text: &str) -> &str {
        &text[self.start as usize..self.end as usize]
    }
}

/// 一个取值
#[derive(Debug, Clone, Copy)]
pub struct Field {
    /// 组名（`M1: speed=…`、`[M1] speed=…` 的 M1），可为空
    pub scope: Span,
    /// 名字；空 = 无名列，此时 `sub` 是列号
    pub name: Span,
    /// 同名的第几个值
    pub sub: u16,
    pub value: f64,
    pub unit: Span,
    /// 设备明确没给读数（空单元格、`ERR`、`--`）：画成断点，不沿用旧值
    pub missing: bool,
    /// 数据行里的文字单元格（`1001,RUN,12.1` 的 RUN）；`missing` 同时为真
    pub text: bool,
    /// 前面的制表符个数：多出来的可能是空单元格，也可能只是对齐
    pub tabs: u8,
}

impl Field {
    /// 空单元格
    fn blank() -> Self {
        Self {
            scope: Span::default(),
            name: Span::default(),
            sub: 0,
            value: f64::NAN,
            unit: Span::default(),
            missing: true,
            text: false,
            tabs: 0,
        }
    }

    fn present(self) -> Self {
        Self {
            missing: false,
            ..self
        }
    }

    fn extra_tabs(&self) -> usize {
        usize::from(self.tabs.saturating_sub(1))
    }
}

/// 列分隔符类别：表头只认用同一类分隔符的数据行
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Sep {
    #[default]
    None,
    Hard(u8),
    Colon,
    Soft,
}

/// 整行形状
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    /// 带名字的值
    Keyed,
    /// 同一通道的一批样本（Teleplot `name:ts:v;ts:v`）
    Samples,
    /// 纯数值行
    Bare,
    /// 只有名字
    Header,
    /// 整行都是「字母+数字」：既可能是数据（T25,H60）也可能是表头（theta1,theta2）
    Glued,
    Rejected(Reason),
}

/// 一行没有出图的原因
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    PrefixMismatch,
    NoNumber,
    Header,
    PendingConfirm,
    WidthMismatch,
    TooManyValues,
    TooManyChannels,
    LineTooLong,
    Malformed,
    EmptyValue,
    ClockOnly,
    BadElement,
    TooManyPoints,
    NotArray,
}

impl Reason {
    /// 稳定代码，前端据此翻译（含义见 `ascii::AsciiParser` 的文档）
    pub fn code(self) -> &'static str {
        match self {
            Reason::PrefixMismatch => "prefix_mismatch",
            Reason::NoNumber => "no_number",
            Reason::Header => "header",
            Reason::PendingConfirm => "pending_confirm",
            Reason::WidthMismatch => "width_mismatch",
            Reason::TooManyValues => "too_many_values",
            Reason::TooManyChannels => "too_many_channels",
            Reason::LineTooLong => "line_too_long",
            Reason::Malformed => "malformed",
            Reason::EmptyValue => "empty_value",
            Reason::ClockOnly => "clock_only",
            Reason::BadElement => "bad_element",
            Reason::TooManyPoints => "too_many_points",
            Reason::NotArray => "not_array",
        }
    }
}

/// 单行解析器。缓冲跨行复用，解析结果读 `fields` / `heads`。
#[derive(Debug, Default)]
pub struct LineParser {
    /// 手选了分隔符：无名列保留，且允许按段兜底
    pub explicit: bool,
    /// 单行数值上限，0 = [`MAX_VALUES`]
    pub max_values: usize,
    pub fields: Vec<Field>,
    /// 表头：名字与单位
    pub heads: Vec<(Span, Span)>,
    pub sep: Sep,
    /// 整行内容都有归属（没有丢下任何词）：足够确定是数据
    pub complete: bool,
    /// 手选分隔符 / JSON 且至少两个字段：不必等第二次出现
    pub immediate: bool,
    /// 纯数值行恰好长得像时钟
    pub clock_like: bool,
    /// 数据行里夹着文字单元格：不如纯数值行可信
    pub texts: bool,
    /// 剥掉的时间戳占了几列
    pub stamps: usize,
    /// 名字来自行首标签的数据行：`sub` 就是列号
    pub rowed: bool,
    /// 已确认在区分来源的标签种类：解析时并入通道名
    pub scoped: Scoped,
    /// 本行的来源标签（尚未并入通道名），供上层观察；文本在原文里
    pub tag: Span,
    pub kind: TagKind,
    /// 剥掉过日志前缀（时间、级别或标签）
    pub logged: bool,
    /// 表头与数据之间的分割线
    pub rule: bool,
    /// 行首的框架标签（`I (12) app: `）；行里还有标签时两个合起来才是来源
    module: Span,
    /// 各种行首词第一次出现时是否算组名：值的位数一变，对齐用的空格就变，不能每行重判
    leads: Vec<(u64, bool)>,
    /// 行首的词领着哪些键：`CC Vout=…` 之后又来 `CV Vout=…`，多半是状态，这个键不再带组名
    led: Vec<Led>,
    /// 行首的 `T1:` 后面有过数：是量名，此后打印 `T1: FAULT` 也不当设备
    quantities: Vec<u64>,
    /// 值像没写 0x 的十六进制的键
    hexes: Vec<HexKey>,
    /// 刚发现这个行首词（哈希）其实不是组名
    pub misled: Option<u64>,
    /// 键在、值缺的字段；`true` = 该名字下的所有通道
    pub gaps: Vec<(Field, bool)>,
    /// 纯数值行首尾的空单元格数：多半只是多打的分隔符，列数对得上时才算
    lead: usize,
    pub tail: usize,
    /// 正文到这里为止；后面还有制表符时最后一格可能是空的
    end: usize,
    /// 去掉过行首的标签：紧接着的 `ERR` 占的是第一个数的位置
    tagged: bool,
    /// 有的单元格不止一个词（`low battery`、`Zone 1`），只在列数已经知道时才算数据
    pub loose: bool,
    /// 冒号前的词当过组名（1），后面跟过文字（2）：`GPS: lat=…` 与 `GPS: no fix, sats=3`
    groups: Vec<(u64, u8)>,
    /// 起初看不出、后来有了凭据的判断：（是什么的哈希，有凭据了吗）
    proofs: Vec<(u64, bool)>,
    /// 刚刚有了凭据：之前的行要重新解释
    pub learned: bool,
    toks: Vec<Tok>,
    /// JSON 展平后的名字不在原文里，放这里；非空时 Span 指向它
    arena: String,
    empties: usize,
}

impl LineParser {
    pub fn new(explicit: bool, max_values: usize) -> Self {
        Self {
            explicit,
            max_values,
            ..Default::default()
        }
    }

    /// 忘掉从前面各行学到的一切
    pub fn forget(&mut self) {
        self.scoped = Scoped::default();
        self.leads.clear();
        self.led.clear();
        self.quantities.clear();
        self.hexes.clear();
        self.groups.clear();
        self.proofs.clear();
    }

    /// 带着同样的认识另起一个（预览在旁边重新解析，不能动正在用的缓冲）
    pub fn sibling(&self) -> Self {
        Self {
            scoped: self.scoped.clone(),
            leads: self.leads.clone(),
            led: self.led.clone(),
            quantities: self.quantities.clone(),
            hexes: self.hexes.clone(),
            groups: self.groups.clone(),
            proofs: self.proofs.clone(),
            ..Self::new(self.explicit, self.max_values)
        }
    }

    /// 字段 Span 所指的文本
    pub fn source<'a>(&'a self, text: &'a str) -> &'a str {
        if self.arena.is_empty() {
            text
        } else {
            &self.arena
        }
    }

    pub fn parse(&mut self, text: &str, body: Body) -> Shape {
        self.fields.clear();
        self.heads.clear();
        self.arena.clear();
        self.toks.clear();
        self.sep = Sep::None;
        self.complete = true;
        self.immediate = false;
        self.clock_like = false;
        self.texts = false;
        self.stamps = usize::from(body.stamps);
        self.rowed = false;
        self.empties = 0;
        self.gaps.clear();
        (self.lead, self.tail) = (0, 0);
        self.misled = None;
        self.learned = false;
        self.end = body.end;
        (self.tagged, self.loose) = (false, false);
        self.logged = text[..body.start].contains(char::is_alphanumeric);
        (self.tag, self.kind) = (Span::default(), TagKind::None);
        self.module = Span::default();
        let scope = self.settle(text, body.scope, body.tag, body.kind);
        if body.scope.is_empty() && body.kind == TagKind::Module {
            self.module = body.tag;
        }

        let mut body = body;
        let (key, end) = (body.start + hex_dump(&text[body.start..body.end]), body.end);
        if key < end {
            // 这一行看得出是十六进制，下一行可能恰好全是数字
            let name = text[key..end].split([':', '=', ' ']).next().unwrap_or("");
            for _ in 0..2 {
                self.note_hex(text, Span::new(key, key + name.len()), None);
            }
            body.end = key;
        }
        let line = &text[body.start..body.end];
        self.rule = is_rule(line);
        if body.noise || line.is_empty() || is_noise(line) {
            return Shape::Rejected(Reason::NoNumber);
        }
        let mut start = body.start;
        if line.starts_with('>') {
            if self.teleplot(text, body, scope) {
                return Shape::Samples;
            }
            let rest = line.trim_start_matches('>');
            if is_hex_word(rest) {
                return Shape::Rejected(Reason::NoNumber); // OBD 提示符后回显的命令：`>010C`
            }
            start += line.len() - rest.len();
        }
        if let Some(at) = json_start(line) {
            return self.json(text, body.start + at, body, scope);
        }
        self.tokens(text, start, body, scope)
    }

    /// 决定标签的去处：设备标号与已确认的来源并入名字，其余只上报
    fn settle(&mut self, text: &str, scope: Span, mut tag: Span, kind: TagKind) -> Span {
        // `I (12) app: Pack 1: V=…`；而 `[1041]` 一类的数字只是时刻
        let lettered = tag.of(text).starts_with(char::is_alphabetic);
        let inner = kind == TagKind::Word || (kind == TagKind::Number && lettered);
        if inner {
            tag = self.with_module(text, tag);
        }
        // 框架标签已经是组名时，里面那层仍要观察：`I (12) app: ACC,…` 与 `app: GYR,…`
        if !scope.is_empty() && (scope != self.module || !inner) {
            return scope;
        }
        if self.scoped.has(tag.of(text)) {
            return tag;
        }
        if inner || (kind != TagKind::None && self.kind != TagKind::Module) {
            (self.tag, self.kind) = (tag, kind);
        }
        scope
    }

    /// `[app] ACC,1`、`I (12) app: ACC,1`：里外两个标签都可能在区分来源，合成一个
    fn with_module(&self, text: &str, tag: Span) -> Span {
        if self.module.is_empty() || tag.start < self.module.end {
            return tag;
        }
        let at = self.module.start as usize;
        let open = usize::from(text[..at].ends_with('['));
        Span::new(at - open, tag.end as usize)
    }

    /// 一个数值都没有时的原因
    pub fn empty_reason(&self) -> Reason {
        if self.empties > 0 {
            Reason::EmptyValue
        } else {
            Reason::NoNumber
        }
    }

    fn limit(&self) -> usize {
        self.max_values.max(MAX_VALUES)
    }

    fn push_field(&mut self, scope: Span, name: Span, sub: usize, tok: Tok, name_unit: Span) {
        let unit = if tok.unit.is_empty() {
            name_unit
        } else {
            tok.unit
        };
        self.fields.push(Field {
            scope,
            name,
            sub: sub as u16,
            value: tok.value,
            unit,
            missing: tok.kind != Kind::Num,
            text: false,
            tabs: tok.tabs,
        });
    }

    /// 已知通道的断点；`whole` = 名字下的所有通道
    fn push_gap(&mut self, scope: Span, name: Span, sub: usize, whole: bool) {
        let gap = Field {
            scope,
            name,
            sub: sub as u16,
            ..Field::blank()
        };
        self.gaps.push((gap, whole));
    }

    /// 名字改动后重新按出现次序编下标，断点也占一个
    pub(super) fn renumber(&mut self, text: &str) {
        let text = if self.arena.is_empty() {
            text
        } else {
            &self.arena
        };
        let gaps = self.gaps.iter_mut().map(|(g, _)| g);
        let mut all: Vec<&mut Field> = self.fields.iter_mut().chain(gaps).collect();
        all.sort_by_key(|f| (f.name.start, f.sub));
        for i in 0..all.len() {
            let (before, rest) = all.split_at_mut(i);
            let id = (rest[0].name.of(text), rest[0].scope.of(text));
            let same = |f: &&mut Field| (f.name.of(text), f.scope.of(text)) == id;
            rest[0].sub = before.iter().filter(|f| same(f)).count() as u16;
        }
    }

    /// 同名字段已有几个（同一行里重复的键按下标区分）
    fn seen(&self, text: &str, scope: Span, name: Span) -> usize {
        let gaps = self.gaps.iter().map(|(g, _)| g);
        let same =
            |f: &&Field| f.name.of(text) == name.of(text) && f.scope.of(text) == scope.of(text);
        self.fields.iter().chain(gaps).filter(same).count()
    }
}

fn is_reading_word(s: &str) -> bool {
    let words = [
        "value", "val", "level", "sensor", "voltage", "reading", "raw",
    ];
    words.iter().any(|w| w.eq_ignore_ascii_case(s))
}

/// 只可能是没有读数，不会是工况：`open` 两者都是
fn is_absent(word: &str) -> bool {
    is_missing_word(word) && !is_condition(word)
}

fn is_shouted(word: &str) -> bool {
    word == "ok" || !word.bytes().any(|c| c.is_ascii_lowercase())
}

/// 组名去掉末尾的状态：`motor RUN` → `motor`；整个就是状态的 → 空。
/// `cell low` 里的小写词可能就是名字的一部分，running、stopped、idle 不会用来起名
fn trim_states(text: &str, mut name: Span) -> Span {
    loop {
        let s = name.of(text);
        // `电机正转 转速:300`：中文状态直接粘在后面
        let glued = s.char_indices().rev().nth(1).map_or(0, |(n, _)| n);
        if glued > 0 && !s[glued..].is_ascii() && is_condition(&s[glued..]) {
            name.end = name.start + glued as u32;
            continue;
        }
        if is_condition(s) {
            return Span::default();
        }
        let last = s.rsplit([' ', '\t']).next().unwrap_or(s);
        let verb = ["ing", "ed", "dle"].iter().any(|e| last.ends_with(e));
        if last.len() == s.len() || !(is_shouted(last) || verb) || !is_condition(last) {
            return name;
        }
        name = trim_span(
            text,
            Span::new(name.start as usize, name.end as usize - last.len()),
        );
    }
}

/// 量名去掉开头的状态：`AUTO RUN speed` → `speed`
fn skip_states(text: &str, mut name: Span) -> Span {
    while let Some((word, rest)) = name.of(text).split_once([' ', '\t']) {
        // `ON time` 与 `OFF time`、`OK count` 与 `FAIL count` 各是一个量
        let counted = is_state_total(rest.trim_start());
        if counted || !is_shouted(word) || !is_condition(word) {
            break;
        }
        name = trim_span(
            text,
            Span::new(name.start as usize + word.len(), name.end as usize),
        );
    }
    name
}

fn keyed_from(toks: &[Tok]) -> bool {
    let key = |w: &[Tok]| w[0].kind == Kind::Word && w[1].kind == Kind::Kv;
    toks.windows(2).any(key)
}

fn kind_at(toks: &[Tok], i: usize) -> Option<Kind> {
    toks.get(i).map(|t| t.kind)
}
