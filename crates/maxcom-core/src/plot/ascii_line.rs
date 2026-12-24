//! 一行 ASCII 日志 → 字段（无状态）。
//!
//! 三步：剥日志前缀（[`strip_log_prefix`]）→ 切记号（`Lexer`）→ 按整行形状归约
//! （[`LineParser::parse`]）。是否出图、归哪个通道由上层 `ascii.rs` 决定。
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

// ── 日志前缀 ──

/// 剥掉日志前缀后的正文范围
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Body {
    pub start: usize,
    pub end: usize,
    /// `[M1]` 这类设备标号保留为组名
    pub scope: Span,
    /// 其余标签：默认不进通道名，发现它在区分来源时才并入（见 `source`）
    pub tag: Span,
    pub kind: TagKind,
    /// ESP-IDF 自己的启动日志
    pub noise: bool,
    /// 剥掉的时间戳里有几个独占一列（`日期,时间,…`）：表头也要跳过这几个名字
    pub stamps: u8,
}

impl Body {
    fn absorb(&mut self, p: &Prefix) {
        self.noise |= p.noise;
        self.stamps += p.stamps;
        if !p.scope.is_empty() {
            self.scope = p.scope;
        }
        // `[LEFT] [12]`：序号不顶替有名字的标签
        if p.kind != TagKind::None && !(p.kind == TagKind::Number && self.kind == TagKind::Module) {
            (self.tag, self.kind) = (p.tag, p.kind);
        }
    }
}

/// 一段日志前缀
#[derive(Debug, Clone, Copy, Default)]
struct Prefix {
    end: usize,
    scope: Span,
    tag: Span,
    kind: TagKind,
    noise: bool,
    stamps: u8,
}

impl Prefix {
    fn to(end: usize) -> Self {
        Self {
            end,
            ..Default::default()
        }
    }

    fn tagged(end: usize, tag: Span, kind: TagKind) -> Self {
        Self {
            end,
            tag,
            kind,
            ..Default::default()
        }
    }

    /// 按标签内容定性：设备标号直接作组名，其余先记下，级别 / 状态 / 计数丢掉
    fn labelled(end: usize, text: &str, tag: Span) -> Self {
        let mut p = Self::to(end);
        let name = tag.of(text);
        if is_instance(name) {
            p.scope = tag;
        } else if is_source_name(name) {
            (p.tag, p.kind) = (tag, TagKind::Module);
        }
        p
    }
}

/// 剥掉行首的时间戳、级别、标签。只有剥完还有内容才算前缀，
/// 且级别 / 标签后面必须跟着单词：`ERR:15`、`V/f: 5.2` 里它们就是通道名。
/// `from` 之前的内容（已匹配的过滤前缀）不看。
pub fn strip_log_prefix(text: &str, from: usize) -> Body {
    let b = text.as_bytes();
    let mut body = Body {
        start: skip_space(b, from),
        end: trim_end(b).max(from),
        ..Default::default()
    };
    body.start = body.start.min(body.end);
    if let Some(next) = skip_prompt(text, body.start, body.end) {
        body.start = next;
    }
    for _ in 0..6 {
        let Some(prefix) = strip_one_prefix(text, body.start) else {
            break;
        };
        let next = skip_space(b, prefix.end);
        if next >= body.end {
            break;
        }
        body.start = next;
        body.absorb(&prefix);
    }
    // `<1.0,2.0>`、GRBL 的 `<Idle|MPos:0,0>`：起止标记
    let line = &text[body.start..body.end];
    if let Some(inner) = line.strip_prefix('<').and_then(|l| l.strip_suffix('>')) {
        if !inner.trim().is_empty() && !inner.contains(['<', '>']) {
            body.start = skip_space(b, body.start + 1);
            body.end = trim_end(&b[..body.end - 1]).max(body.start);
        }
    }
    body
}

/// 日志打在 shell 提示符后面：`uart:~$ [00:00:01.054] <inf> …`、`esp32> I (12) …`、`msh />[I/adc] …`。
/// 同一条日志时有时无，不去掉就会画成两个通道。后面必须是完整的日志前缀，
/// `CH1 > V: 12`、`temp> 25` 不受影响。
fn skip_prompt(text: &str, at: usize, end: usize) -> Option<usize> {
    let b = &text.as_bytes()[..end];
    if !b.get(at)?.is_ascii_alphabetic() {
        return None;
    }
    let name = |c: &u8| is_ident_byte(*c) || matches!(c, b'-' | b'.' | b'@');
    let mut i = at + b[at..].iter().take(25).take_while(|c| name(c)).count();
    if i > at + 24 {
        return None;
    }
    if b.get(i) == Some(&b':') && matches!(b.get(i + 1), Some(b'~' | b'/')) {
        let path = |c: &&u8| !matches!(c, b' ' | b'$' | b'#' | b'>');
        i += b[i..].iter().take(32).take_while(path).count();
    } else {
        i += usize::from(b.get(i) == Some(&b' '));
        i += usize::from(b.get(i) == Some(&b'/'));
    }
    if !matches!(b.get(i), Some(b'>' | b'$' | b'#')) {
        return None;
    }
    let next = skip_space(b, i + 1);
    let framed = match b.get(next)? {
        b'[' | b'<' | b'0'..=b'9' => strip_one_prefix(text, next).is_some(),
        c if c.is_ascii_uppercase() => {
            strip_esp_level(text, next).is_some() || strip_slash_tag(text, next).is_some()
        }
        _ => false,
    };
    framed.then_some(next)
}

pub(super) fn skip_space(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| *c <= b' ') {
        i += 1;
    }
    i
}

/// 去掉行尾空白与 NMEA 风格校验 `*hh`
fn trim_end(b: &[u8]) -> usize {
    let trimmed = |mut n: usize| {
        while n > 0 && b[n - 1] <= b' ' {
            n -= 1;
        }
        n
    };
    let n = trimmed(b.len());
    let checksum = n > 3
        && b[n - 3] == b'*'
        && b[n - 2].is_ascii_hexdigit()
        && b[n - 1].is_ascii_hexdigit()
        && matches!(b[0], b'$' | b'!');
    if checksum {
        trimmed(n - 3)
    } else {
        n
    }
}

type Stripped = Option<Prefix>;

fn strip_one_prefix(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    match *b.get(at)? {
        // J-Link RTT Viewer 的终端号：`00> temp 25.3`
        b'0'..=b'9' if b.get(at + 2) == Some(&b'>') && b.get(at + 3) == Some(&b' ') => {
            (b[at + 1].is_ascii_digit() && starts_word(text, skip_space(b, at + 3)))
                .then(|| Prefix::to(at + 4))
        }
        b'0'..=b'9' => match strip_timestamp(text, at) {
            Some(end) => Some(Prefix {
                stamps: u8::from(matches!(b[end - 1], b',' | b';' | b'|')),
                ..Prefix::to(end)
            }),
            None => strip_tick(text, at).map(Prefix::to),
        },
        b'[' => strip_bracket(text, at, "]"),
        0x80.. if text[at..].starts_with('【') => strip_bracket(text, at, "】"),
        b'(' => strip_paren_tick(text, at).map(Prefix::to),
        b'<' => strip_angle_level(text, at),
        b'a'..=b'z' => {
            let end = strip_level_word(text, at).or_else(|| strip_uptime(text, at))?;
            Some(Prefix::to(end))
        }
        b'A'..=b'Z' => strip_esp_level(text, at)
            .or_else(|| strip_slash_tag(text, at))
            .or_else(|| strip_level_word(text, at).map(Prefix::to))
            .or_else(|| strip_uptime(text, at).map(Prefix::to)),
        c @ (b'$' | b'#' | b'*' | b'@') => strip_mark(text, at, c),
        _ => None,
    }
}

/// 帧起始标记 / 注释符。`#1: 25.3` 的 #1 是名字，`#1 rpm=…` 的 #1 可能是设备号
fn strip_mark(text: &str, at: usize, mark: u8) -> Stripped {
    let b = text.as_bytes();
    if b.get(at + 1) == Some(&mark) {
        return None;
    }
    if mark == b'#' {
        let n = b[at + 1..]
            .iter()
            .take_while(|x| x.is_ascii_digit())
            .count();
        let end = at + 1 + n;
        let next = skip_space(b, end);
        if n > 0 && matches!(b.get(next), Some(b':' | b'=')) {
            // `#17: temp=20` 是序号；`#1: 25.3` 是名字
            return starts_word(text, skip_space(b, next + 1))
                .then(|| Prefix::tagged(next + 1, Span::new(at, end), TagKind::Number));
        }
        if n > 0 && next > end && starts_word(text, next) {
            return Some(Prefix::tagged(next, Span::new(at, end), TagKind::Number));
        }
    }
    Some(Prefix::to(at + 1))
}

/// `T+1234 temp=…`：开机以来的时间
fn strip_uptime(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    if !matches!(b[at], b'T' | b't') || b.get(at + 1) != Some(&b'+') {
        return None;
    }
    after_ticks(text, at + 2)
}

/// `1234`、`1234.5ms`，后面隔着 `:` `,` 或空白跟一个单词 → 单词之前的位置
fn after_ticks(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = scan_number(b, at)?;
    let unit = scan_unit_run(text, n.end);
    if !matches!(
        text[n.end..unit].trim(),
        "" | "ms" | "us" | "s" | "sec" | "min"
    ) {
        return None;
    }
    let mut next = skip_space(b, unit);
    if matches!(b.get(next), Some(b':' | b',')) {
        next = skip_space(b, next + 1);
    }
    let colon = b[unit..next].contains(&b':') && unit > n.end;
    let data = starts_word(text, next) || (colon && b.get(next).is_some_and(u8::is_ascii_digit));
    (next > unit && data).then_some(next)
}

/// `2024-05-12 12:34:56.789`、`12:30:45.123 ->`（Arduino IDE 时间戳）
fn strip_timestamp(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    if let Some(end) = scan_date(b, at) {
        return match b.get(end) {
            Some(b'T') => Some(end + 1),
            Some(c) if *c <= b' ' => Some(end),
            // 记录仪的 `日期,时间,…`
            Some(b',' | b';') if scan_clock(b, skip_space(b, end + 1)).is_some() => Some(end + 1),
            _ => None,
        };
    }
    let mut end = scan_clock(b, at)?;
    // 逗号毫秒（Python logging）：恰好三位且后面是空白才算，否则那是下一列
    if b.get(end) == Some(&b',')
        && b[end + 1..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
            == 3
        && b.get(end + 4).is_some_and(|c| *c <= b' ')
    {
        end += 4;
    }
    if b.get(end) == Some(&b'Z') {
        end += 1;
    } else if matches!(b.get(end), Some(b'+' | b'-')) && b.get(end + 3) == Some(&b':') {
        end = (end + 6).min(b.len());
        if !text.is_char_boundary(end) {
            return None;
        }
    }
    let next = skip_space(b, end);
    let arrow = ["->", "=>", "→", ">", "-", ",", "|", ";"]
        .iter()
        .find(|a| text[next..].starts_with(**a))
        // 「-」后面直接跟数字是负号
        .filter(|a| **a != "-" || !b.get(next + 1).is_some_and(|c| *c > b' '));
    match arrow {
        Some(a) => Some(next + a.len()),
        None => (next > end).then_some(next),
    }
}

/// `123456: temp=25`：冒号后跟单词的行首整数是 tick
fn strip_tick(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b[at..].iter().take_while(|c| c.is_ascii_digit()).count();
    let colon = skip_space(b, at + n);
    if b.get(colon) == Some(&b':') && starts_word(text, skip_space(b, colon + 1)) {
        return Some(colon + 1);
    }
    // `1273ms: temp=…`：带时间单位的必须有冒号，`100 ms delay` 不是前缀
    let end = after_ticks(text, at)?;
    let gap = &text[at..end];
    let digits = gap.trim_end_matches([':', ' ', '\t']);
    (digits.len() < gap.trim_end().len() && digits.ends_with(|c: char| c.is_alphabetic()))
        .then_some(end)
}

/// `at` 处是否开始一个单词或下一个日志前缀（而不是数值 / 符号）
fn starts_word(text: &str, at: usize) -> bool {
    let b = text.as_bytes();
    match b.get(at) {
        Some(b'[' | b'{' | b'"' | b'<' | b'_' | b'$') => true,
        Some(c) if c.is_ascii_alphabetic() => scan_number(b, at).is_none(),
        // 3V3=…：数字开头但含字母，且后面是冒号 / 等号
        Some(c) if c.is_ascii_digit() => {
            let rest = &text[at..];
            let after = rest.trim_start_matches(|c: char| c.is_alphanumeric() || "_.".contains(c));
            let word = &rest[..rest.len() - after.len()];
            word.bytes().any(|c| c.is_ascii_alphabetic())
                && after.trim_start().starts_with([':', '=', '：'])
        }
        Some(c) if *c >= 0x80 => text[at..].starts_with(|c: char| c == '【' || c.is_alphabetic()),
        _ => false,
    }
}

/// `[tick]`、`[12:34:56]`、`[INFO]`、`[M1]`、`【电机1】`；`[1, 2, 3]` 与 `[1][2][3]` 是数据
fn strip_bracket(text: &str, at: usize, close: &str) -> Stripped {
    let b = text.as_bytes();
    let open = close.len();
    let mut limit = (at + 56).min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let shut = at + open + text.get(at + open..limit)?.find(close)?;
    let content = trim_span(text, Span::new(at + open, shut));
    let inner = content.of(text);
    let after = shut + close.len();
    let next = skip_space(b, after);
    let follow = *b.get(next)?;
    if inner.is_empty() || matches!(follow, b',' | b';' | b')') {
        return None;
    }
    let end = skip_tag_colon(b, after);
    let labelled = !matches!(follow, b':' | b'=') || starts_word(text, skip_space(b, next + 1));
    let start = content.start as usize;
    if scan_clock(b, start).is_some() || scan_date(b, start).is_some() {
        return labelled.then(|| Prefix::to(end));
    }
    // `[1041 ms]`
    let ticks = inner.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if ticks.len() < inner.len() && matches!(ticks.trim(), "ms" | "us" | "s") {
        return labelled.then(|| Prefix::to(end));
    }
    let number = inner.strip_prefix('#').unwrap_or(inner); // `[#2]`
    if number
        .bytes()
        .all(|c| c.is_ascii_digit() || b" .,:/-+".contains(&c))
    {
        let digits = !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit());
        let tick = digits || inner.bytes().all(|c| c.is_ascii_digit() || c == b'.');
        if !tick || !labelled || (follow == b'[' && !opens_tag(text, next)) {
            return None;
        }
        return Some(match digits {
            true => Prefix::tagged(end, Span::new(at, after), TagKind::Number),
            false => Prefix::to(end),
        });
    }
    // ESPHome `[D][sensor:094]: …`：组件名与源码行号
    if follow == b':' && text[..at].ends_with(']') {
        if let Some((name, line)) = inner.split_once(':') {
            if !line.is_empty() && line.bytes().all(|c| c.is_ascii_digit()) {
                return Some(Prefix::labelled(
                    end,
                    text,
                    Span::new(start, start + name.len()),
                ));
            }
        }
    }
    if inner.contains(['=', '"', ',', '{'])
        || is_bracketed_value(inner, false)
        || (follow == b'[' && all_bracketed_values(&text[at..]))
    {
        return None;
    }
    // EasyLogger `[D/sensor]`：斜杠后才是模块名
    let skip = if b.get(start + 1) == Some(&b'/') {
        2
    } else {
        0
    };
    let tag = Span::new(start + skip, content.end as usize);
    Some(Prefix::labelled(end, text, tag))
}

/// `[temp: 25.3]`、`[speed 1500rpm]`：括号里是一个读数，不是标签。
/// `[main.c:123]`、`[tid 12]`、`[CPU 0]` 仍是标签：没有冒号时要有小数点或单位才算读数，
/// 除非整行都是这样的括号（`sure`）。
fn is_bracketed_value(inner: &str, sure: bool) -> bool {
    let Some((key, value)) = inner.split_once([':', ' ']) else {
        return false;
    };
    let (key, value) = (key.trim(), value.trim());
    let id = matches!(key, "id" | "ID" | "tid" | "pid" | "TID" | "PID" | "line");
    if id || !key.chars().any(char::is_alphabetic) || is_source_file(key) || is_counter_word(key) {
        return false;
    }
    let b = value.as_bytes();
    scan_clock(b, 0).is_none()
        && scan_number(b, 0).is_some_and(|n| {
            let unit = value[n.end..].trim();
            (unit.is_empty() || is_unit(unit))
                && (sure || inner.contains(':') || !unit.is_empty() || value.contains('.'))
        })
}

/// `[speed 1500] [cur 0.3]`：整行由读数括号组成
fn all_bracketed_values(line: &str) -> bool {
    let line = line.trim();
    line.ends_with(']')
        && line.split_inclusive(']').all(|g| {
            match g.trim().strip_prefix('[').and_then(|g| g.strip_suffix(']')) {
                Some(inner) => is_bracketed_value(inner, true),
                None => false,
            }
        })
}

/// `at` 处的方括号里有字母或 `#`：是标签，不是数据
fn opens_tag(text: &str, at: usize) -> bool {
    text[at..]
        .split(']')
        .next()
        .is_some_and(|s| s.contains('#') || s.chars().any(char::is_alphabetic))
}

/// 标签后可有可无的 `:` / `-`（`[M1]: speed=1`、`[INFO] - temp=2`）
fn skip_tag_colon(b: &[u8], at: usize) -> usize {
    let i = skip_space(b, at);
    match b.get(i) {
        Some(b':') => i + 1,
        Some(b'-') if b.get(i + 1).is_some_and(|c| *c <= b' ') => i + 1,
        _ => at,
    }
}

/// `(1234) temp=…`
fn strip_paren_tick(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b[at + 1..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();
    let close = at + 1 + n;
    let next = skip_space(b, close + 1);
    (n > 0 && b.get(close) == Some(&b')') && starts_word(text, next)).then_some(next)
}

/// Zephyr `<inf> module: `、syslog `<6>`
fn strip_angle_level(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    let n = b[at + 1..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric())
        .count();
    let close = at + 1 + n;
    ((1..=8).contains(&n) && b.get(close) == Some(&b'>')).then(|| strip_module_tag(text, close + 1))
}

/// ESP-IDF `I (1234) TAG: `
fn strip_esp_level(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    if !matches!(b[at], b'E' | b'W' | b'I' | b'D' | b'V') {
        return None;
    }
    let open = skip_space(b, at + 1);
    if b.get(open) != Some(&b'(') {
        return None;
    }
    let n = b[open + 1..]
        .iter()
        .take_while(|c| c.is_ascii_digit() || matches!(c, b':' | b'.' | b' '))
        .count();
    let close = open + 1 + n;
    (n > 0 && b.get(close) == Some(&b')')).then(|| {
        let start = skip_space(b, close + 1);
        Prefix {
            noise: is_idf_log(&text[start..]),
            ..strip_module_tag(text, start)
        }
    })
}

/// IDF 组件自己的日志：每次复位都完整重复一遍，「出现两次才登记」挡不住。
/// 只在 `I (n) TAG:` 这种前缀之后才查，用户叫 `boot` 的通道不受影响。
fn is_idf_log(line: &str) -> bool {
    const TAGS: [&str; 19] = [
        "boot",
        "esp_image",
        "cpu_start",
        "heap_init",
        "spi_flash",
        "esp_psram",
        "app_start",
        "app_init",
        "main_task",
        "efuse_init",
        "sleep",
        "sleep_gpio",
        "coexist",
        "pp",
        "net80211",
        "wifi_init",
        "phy_init",
        "octal_psram",
        "intr_alloc",
    ];
    let Some((tag, rest)) = line.split_once(':') else {
        return false;
    };
    let tag = tag.trim();
    // 驱动库打的是 `wifi:new…`，用户自己的标签冒号后有空格
    TAGS.contains(&tag)
        || tag.starts_with("boot.")
        || (tag == "wifi" && !rest.starts_with(' '))
        || (tag == "gpio" && rest.trim_start().starts_with("GPIO["))
}

/// 框架前缀之后的 `TAG:`：后面是单词才去掉，`ADC: 1023` 的 ADC 就是名字
fn strip_module_tag(text: &str, at: usize) -> Prefix {
    let b = text.as_bytes();
    let start = skip_space(b, at);
    let n = b[start..]
        .iter()
        .take_while(|c| is_ident_byte(**c) || matches!(c, b'.' | b'-' | b'/'))
        .count();
    let colon = start + n;
    let next = skip_space(b, colon + 1);
    if n > 0 && b.get(colon) == Some(&b':') && (starts_word(text, next) || opens_name(text, next)) {
        Prefix::tagged(colon + 1, Span::new(start, colon), TagKind::Module)
    } else {
        Prefix::to(start)
    }
}

/// `3.3V rail: 3.31`、`1 min avg: 0.5`、`1号传感器：25`：数字开头，但到冒号为止是几个词，中间没有别的数
fn opens_name(text: &str, at: usize) -> bool {
    let number = text[at..].trim_start_matches(['+', '-']);
    let rest = number.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let digits = number.len() - rest.len();
    let Some(end) = rest.find([':', '=', '：']) else {
        return false;
    };
    let name = &rest[..end];
    // `+5V = 5.02` 只有一个单位，紧贴着数
    let rail = usize::from(name.starts_with(char::is_alphabetic));
    let words = rail + name.split_whitespace().count();
    (1..=3).contains(&digits)
        && (2..=6).contains(&words)
        && !name.contains(|c: char| c.is_ascii_digit() || matches!(c, ',' | ';' | '|' | '/' | '"'))
}

/// RT-Thread ulog / EasyLogger / logcat：`I/motor.ctrl: speed:…`
fn strip_slash_tag(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    if !matches!(b[at], b'D' | b'I' | b'W' | b'E' | b'V' | b'F' | b'A')
        || b.get(at + 1) != Some(&b'/')
    {
        return None;
    }
    let tag = at + 2;
    let n = b[tag..]
        .iter()
        .take_while(|c| is_ident_byte(**c) || matches!(c, b'.' | b'-'))
        .count();
    // 单字母「标签」更像 V/f 这类比值名
    if n < 2 {
        return None;
    }
    let stripped = strip_module_tag(text, tag);
    if stripped.end > tag {
        return Some(stripped);
    }
    // EasyLogger 的完整格式 `I/sensor [2024-05-01 12:00:01.111 pid:1008] temp:11`
    let next = skip_space(b, tag + n);
    let content = skip_space(b, next + 1);
    if b.get(next) == Some(&b'[')
        && (scan_date(b, content).is_some() || scan_clock(b, content).is_some())
    {
        if let Some(stamp) = strip_bracket(text, next, "]") {
            return Some(Prefix::tagged(
                stamp.end,
                Span::new(tag, tag + n),
                TagKind::Module,
            ));
        }
    }
    matches!(b.get(tag + n), Some(b':' | b' ' | b'\t')).then(|| Prefix::to(tag))
}

/// `INFO speed: 1500`、`warn: temp=80`
fn strip_level_word(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b[at..].iter().take(9);
    let n = n.take_while(|c| is_ident_byte(**c)).count();
    let word = &b[at..at + n];
    if !(3..=8).contains(&n) || !is_level_word(&text[at..at + n]) {
        return None;
    }
    let sep = skip_space(b, at + n);
    let next = match b.get(sep) {
        Some(b':') => sep + 1,
        // 没有冒号时只认全大写：`error speed …` 里的 error 可能就是名字
        Some(b'|' | b'>' | b'-') if word.iter().all(u8::is_ascii_uppercase) => sep + 1,
        Some(_) if sep > at + n && word.iter().all(u8::is_ascii_uppercase) => sep,
        _ => return None,
    };
    starts_word(text, skip_space(b, next)).then_some(next)
}

// ── 记号 ──

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Word,
    Num,
    /// 不可解释的内容：日期、IP、`<…>`、字符串值、散落标点
    Text,
    /// `:` 或 `=` 一类
    Kv,
    /// `,` `;` `|`
    Hard,
    Open,
    Close,
    Slash,
    /// `--`、`-.--`：没有读数
    Missing,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Tok {
    pub(super) kind: Kind,
    pub(super) span: Span,
    /// Num：紧跟的单位；Word：括号里的单位 `speed(rpm)`
    pub(super) unit: Span,
    pub(super) value: f64,
    /// Num：可作序号的整数；Kv：是冒号；Hard：是 `|`
    pub(super) flag: bool,
    /// Kv：是箭头 `->` `→`
    arrow: bool,
    /// 前面有空白
    pub(super) gap: bool,
    /// 前面的空白里有几个制表符
    pub(super) tabs: u8,
}

pub(super) struct Lexer<'a> {
    text: &'a str,
    b: &'a [u8],
    pos: usize,
    toks: &'a mut Vec<Tok>,
    nums: usize,
    /// 整行都是数字和冒号：此时 `12:34:56` 是三列还是时钟由上层判断，这里不吞
    colon_row: bool,
}

impl<'a> Lexer<'a> {
    pub(super) fn new(text: &'a str, start: usize, end: usize, toks: &'a mut Vec<Tok>) -> Self {
        toks.clear();
        let b = &text.as_bytes()[..end];
        Self {
            text: &text[..end],
            b,
            pos: start,
            toks,
            nums: 0,
            colon_row: false,
        }
    }

    /// 切完整行；数值超过 `max` 个返回 false。
    /// 记号总数也有上限：一长串逗号不该换来几十倍的内存。
    pub(super) fn run(&mut self, max: usize) -> bool {
        while self.pos < self.b.len() {
            let start = self.pos;
            let mut tabs = 0u8;
            while let Some(c) = self.b.get(self.pos).filter(|c| **c <= b' ') {
                tabs = tabs.saturating_add(u8::from(*c == b'\t'));
                self.pos += 1;
            }
            if self.pos >= self.b.len() {
                break;
            }
            let (gap, before) = (self.pos > start, self.toks.len());
            self.next_token();
            if let Some(t) = self.toks.get_mut(before) {
                t.gap = gap;
                t.tabs = tabs;
            }
            if self.nums > max || self.toks.len() > 4 * max + 256 {
                return false;
            }
        }
        true
    }

    fn push(&mut self, kind: Kind, end: usize) -> &mut Tok {
        self.toks.push(Tok {
            kind,
            span: Span::new(self.pos, end),
            unit: Span::default(),
            value: 0.0,
            flag: false,
            arrow: false,
            gap: false,
            tabs: 0,
        });
        self.pos = end;
        self.toks.last_mut().expect("just pushed")
    }

    fn next_token(&mut self) {
        let c = self.b[self.pos];
        let next = self.b.get(self.pos + 1).copied().unwrap_or(0);
        match c {
            b'0'..=b'9' => self.number(),
            b'+' | b'-' | b'.' if next.is_ascii_digit() => self.number(),
            b'+' | b'-' | b'n' | b'N' | b'i' | b'I' if self.nan_with_unit() => {}
            b'+' | b'-' if next == b'.' || matches!(next | 32, b'n' | b'i') => self.number(),
            b'-' if next == b'>' => self.push(Kind::Kv, self.pos + 2).arrow = true,
            b'-' => match self.dashes() {
                Some(end) => {
                    self.push(Kind::Missing, end);
                }
                None => {
                    self.push(Kind::Text, self.pos + 1);
                }
            },
            // `Dist ~ 25.3 cm`、`Voltage ........ 3.3 V`、`Temperature is 25.3`
            b'~' | b'.' | b'i' if self.filler().is_some() => {
                let end = self.filler().unwrap_or(self.pos + 1);
                self.push(Kind::Kv, end).arrow = true;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => self.word_or_special(),
            b'%' => self.word(),
            b'#' if next.is_ascii_digit() => self.word(),
            b',' | b';' => {
                self.push(Kind::Hard, self.pos + 1);
            }
            b'|' => self.push(Kind::Hard, self.pos + 1).flag = true,
            // `500,=51,502`：残缺的数，不是 51
            b':' | b'=' if self.pos > 0 && self.b[self.pos - 1] == b',' && next != b' ' => {
                self.push(Kind::Text, self.pos + 1);
            }
            b':' | b'=' => self.key_value(1, c == b':'),
            // `Temp *C = 25.3`
            b'*' if matches!(next, b'C' | b'F')
                && self.last_kind() == Some(Kind::Word)
                && self.at_kv(self.pos + 2) =>
            {
                let unit = Span::new(self.pos + 1, self.pos + 2);
                self.toks.last_mut().expect("checked").unit = unit;
                self.pos += 2;
            }
            b'(' | b'[' | b'{' => {
                self.push(Kind::Open, self.pos + 1);
            }
            b')' | b']' | b'}' => {
                self.push(Kind::Close, self.pos + 1);
            }
            b'/' => {
                self.push(Kind::Slash, self.pos + 1);
            }
            b'<' => {
                let group = self.b[self.pos..].iter().take(48).position(|x| *x == b'>');
                let end = self.pos + group.map_or(1, |n| n + 1);
                self.push(Kind::Text, end);
            }
            b'"' | b'\'' => self.quoted(c),
            0x80.. => self.non_ascii(),
            _ => {
                self.push(Kind::Text, self.pos + 1);
            }
        }
    }

    /// 名字与数之间隔着空格的 `~`、`is` 或一串点 → 其后的下标
    fn filler(&self) -> Option<usize> {
        let c = self.b[self.pos];
        let n = match c {
            b'i' => 2,
            _ => self.b[self.pos..].iter().take_while(|x| **x == c).count(),
        };
        let end = self.pos + n;
        let spaced = self.pos > 0 && self.b[self.pos - 1] == b' ' && self.b.get(end) == Some(&b' ');
        let long = match c {
            b'i' => self.b[self.pos..].starts_with(b"is"),
            b'~' => n == 1,
            _ => n > 2,
        };
        let value = || scan_number(self.b, skip_space(self.b, end)).is_some();
        (long && spaced && self.last_kind() == Some(Kind::Word) && value()).then_some(end)
    }

    /// `alt=nanm`、`vz=-infm/s`、`电流 nanA`：printf("%.2fm", NAN)。单位要整串对得上；
    /// 键值符之后才认 inf，`infl 1.0 outfl 2.0` 的 infl 是名字
    fn nan_with_unit(&mut self) -> bool {
        let at = self.pos + usize::from(matches!(self.b[self.pos], b'+' | b'-'));
        let value = match self.b.get(at..at + 3) {
            Some(w) if w.eq_ignore_ascii_case(b"nan") => f64::NAN,
            Some(w) if w.eq_ignore_ascii_case(b"inf") && self.b[self.pos] == b'-' => {
                f64::NEG_INFINITY
            }
            Some(w) if w.eq_ignore_ascii_case(b"inf") => f64::INFINITY,
            _ => return false,
        };
        let unit = at + 3 + usize::from(self.b.get(at + 3) == Some(&b'*')); // nan*C
        let end = scan_unit_run(self.text, unit);
        let valued = self.last_kind() == Some(Kind::Kv);
        // `roll=   nanpitch=   nan`：定宽打印，紧跟着下一个名字
        if valued && value.is_nan() && end > unit && self.at_kv(self.ident_from(end)) {
            self.push_number(value, false, Span::default(), at + 3);
            return true;
        }
        let tail = &self.text[unit..end];
        let known = is_unit(tail) || (valued && tail.contains('/')); // nanL/hour
        if !known || self.continues(end) || self.at_kv(end) {
            return false;
        }
        if !value.is_nan() && !valued {
            return false;
        }
        self.push_number(value, false, Span::new(unit, end), end);
        true
    }

    /// 全角标点、CJK 单词、单位符号
    fn non_ascii(&mut self) {
        let c = self.text[self.pos..].chars().next().unwrap_or(' ');
        let len = c.len_utf8();
        let end = self.pos + len;
        match c {
            '，' | '；' | '、' => {
                self.push(Kind::Hard, end);
            }
            '｜' => self.push(Kind::Hard, end).flag = true,
            '：' => self.key_value(len, true),
            '＝' => self.key_value(len, false),
            '→' | '≈' => self.push(Kind::Kv, end).arrow = true,
            '（' | '【' => {
                self.push(Kind::Open, end);
            }
            '）' | '】' => {
                self.push(Kind::Close, end);
            }
            '\u{2212}' if self.b.get(end).is_some_and(u8::is_ascii_digit) => self.number(),
            c if c.is_whitespace() || c == '\u{feff}' => self.pos = end,
            c if c.is_alphabetic() || is_unit_symbol(c) => self.word(),
            _ => {
                self.push(Kind::Text, end);
            }
        }
    }

    /// `:=` `==` `=>` 归为一个；三个以上是分割线
    fn key_value(&mut self, first_len: usize, colon: bool) {
        let mut end = self.pos + first_len;
        let mut run = 1;
        while matches!(self.b.get(end), Some(b':' | b'=')) {
            end += 1;
            run += 1;
        }
        let arrow = run < 3 && self.b.get(end) == Some(&b'>');
        end += usize::from(arrow);
        if run >= 3 {
            self.push(Kind::Text, end);
        } else {
            let t = self.push(Kind::Kv, end);
            t.flag = colon && run == 1 && !arrow;
            t.arrow = arrow;
        }
    }

    /// 占位的短横：`--`、`---`、`-.--`；单个 `-` 只在两侧都是分隔符时才算
    fn dashes(&self) -> Option<usize> {
        let n = self.b[self.pos..]
            .iter()
            .take_while(|c| matches!(c, b'-' | b'.'))
            .take(6) // 再长就是分割线
            .count();
        let end = self.pos + n;
        let edge = |c: Option<&u8>| {
            c.is_none_or(|c| *c <= b' ' || matches!(c, b',' | b';' | b'|' | b')' | b']' | b'}'))
        };
        let next = self.b.get(skip_space(self.b, end));
        let open = self.pos == 0
            || matches!(
                self.b[self.pos - 1],
                b' ' | b'\t' | b',' | b';' | b'|' | b':' | b'=' | b'(' | b'['
            )
            || self.text[..self.pos].ends_with(['：', '，', '；', '＝']);
        let placed = matches!(self.last_kind(), Some(Kind::Kv | Kind::Hard));
        let full =
            self.text[end..].starts_with(['，', '；', '%', '°', '℃']) || edge(self.b.get(end));
        let ok = match n {
            1 => placed && (next.is_none() || matches!(next, Some(b',' | b';' | b'|'))),
            2..=5 => true,
            _ => false,
        };
        // `temp=--C`、`--.-V`：单位照常打印
        let unit = scan_unit_run(self.text, end);
        if ok && open && n > 1 && is_unit(&self.text[end..unit]) && !self.continues(unit) {
            return Some(unit);
        }
        (ok && open && full).then_some(end)
    }

    /// 引号串：作键（后面不是取值位置）时是单词，作值时是文本
    fn quoted(&mut self, quote: u8) {
        let inner = self.pos + 1;
        let Some(n) = self.b[inner..].iter().position(|c| *c == quote) else {
            self.pos += 1; // 落单的引号当作不存在
            return;
        };
        let end = inner + n;
        // CSV 库会给每一格都加引号：`"1.0","2.0"`
        let number = scan_number(&self.b[..end], inner).filter(|n| n.end == end);
        if let Some(n) = number.filter(|_| !self.at_kv(end + 1)) {
            self.push_number(n.value, false, Span::default(), end + 1);
            return;
        }
        let is_value = self.last_kind() == Some(Kind::Kv);
        let named = self.text[inner..end].chars().any(char::is_alphabetic);
        let tok = self.push(
            if is_value || !named {
                Kind::Text
            } else {
                Kind::Word
            },
            end + 1,
        );
        tok.span = Span::new(inner, end);
    }

    fn last_kind(&self) -> Option<Kind> {
        self.toks.last().map(|t| t.kind)
    }

    fn at_kv(&self, at: usize) -> bool {
        let i = skip_space(self.b, at);
        matches!(self.b.get(i), Some(b':' | b'='))
            || (self.b.get(i).is_some_and(|c| *c >= 0x80)
                && self.text[i..].starts_with(['：', '＝']))
    }

    fn word_or_special(&mut self) {
        // MAC 可能以字母开头；nan / inf 是数，除非它自己带着冒号（那就是名字）
        if self
            .b
            .get(self.pos + 2)
            .is_some_and(|c| matches!(c, b':' | b'-'))
        {
            if let Some(end) = scan_opaque(self.b, self.pos) {
                self.push(Kind::Text, end);
                return;
            }
        }
        if matches!(self.b[self.pos] | 32, b'n' | b'i' | b'o') {
            if let Some(n) = scan_number(self.b, self.pos).filter(|n| !self.at_kv(n.end)) {
                self.push_number(n.value, false, Span::default(), n.end);
                return;
            }
        }
        self.word();
    }

    fn number(&mut self) {
        if let Some(end) = self.numbered_device() {
            self.push(Kind::Word, end);
            return;
        }
        if !self.colon_row {
            if let Some(end) = scan_opaque(self.b, self.pos) {
                self.push(Kind::Text, end);
                return;
            }
        }
        let Some(n) = scan_number(self.b, self.pos) else {
            match self.dashes() {
                Some(end) => self.push(Kind::Missing, end), // `-.--`
                None => self.push(Kind::Text, self.pos + 1),
            };
            return;
        };
        if matches!(self.b.get(n.end), None | Some(b',' | b';')) && !n.bare_hex {
            self.push_number(n.value, n.plain_int, Span::default(), n.end);
            return;
        }
        // `0x40: 20.0`：总线地址是名字；更长的是内存地址，不画
        let hex = self.text[self.pos..].starts_with("0x");
        if hex && self.at_kv(n.end) && self.last_kind() != Some(Kind::Kv) {
            let short = n.end - self.pos <= 6;
            self.push(if short { Kind::Word } else { Kind::Text }, n.end);
            return;
        }
        // 打不出 ° 时的写法：25.3*C、25.3 *C
        let star = skip_space(self.b, n.end);
        let starred =
            self.b.get(star) == Some(&b'*') && matches!(self.b.get(star + 1), Some(b'C' | b'F'));
        if starred && !self.continues(star + 2) && !self.at_kv(star + 2) {
            self.push_number(n.value, false, Span::new(star + 1, star + 2), star + 2);
        } else if self.continues(n.end) {
            self.number_with_tail(n.value, n.end);
        } else if n.bare_hex || self.is_broken(n.end) {
            // `10-20`、`1.0+2.0` 是区间 / 表达式，拆开没有意义；`20\x0315` 坏了一个字节
            let next = self.text[n.end..]
                .chars()
                .next()
                .filter(|_| self.is_broken(n.end));
            let end = n.end + next.map_or(0, char::len_utf8);
            self.push(Kind::Text, self.ident_from(end));
        } else {
            self.push_number(n.value, n.plain_int, Span::default(), n.end);
        }
    }

    /// 数后面的字符说明它不是一个完整的数。单独一个 NUL、0x1C–0x1F（列分隔）与行尾的结束符不算
    fn is_broken(&self, end: usize) -> bool {
        if self.b[end] == b' ' {
            return false; // 绝大多数到此为止
        }
        let c = self.text[end..].chars().next().unwrap_or(' ');
        let next = self.b.get(end + c.len_utf8()).copied().unwrap_or(b'\n');
        match c {
            '\t' | '\r' | '\n' => false,
            '-' | '+' | '~' | '?' | '!' | '$' | '\0' => next.is_ascii_digit(),
            '\u{1}'..='\u{1a}' | '\u{fffd}' => next.is_ascii_digit() || next == b' ',
            _ => false,
        }
    }

    /// `1#温度`、`2#电机`：设备号写在前面
    fn numbered_device(&self) -> Option<usize> {
        let rest = &self.b[self.pos..];
        let n = rest.iter().take_while(|c| c.is_ascii_digit()).count();
        let named = (1..=2).contains(&n)
            && rest.get(n) == Some(&b'#')
            && self.text[self.pos + n + 1..].starts_with(char::is_alphabetic);
        named.then(|| self.ident_end(self.pos + n + 1))
    }

    /// `at` 处的字符是否和前面连成一体（全角标点不算）
    fn continues(&self, at: usize) -> bool {
        match self.b.get(at) {
            Some(b'%') => true,
            Some(0x80..) => self.text[at..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || is_unit_symbol(c)),
            Some(c) => is_ident_byte(*c),
            None => false,
        }
    }

    /// 数值后面紧跟字母：单位、下一个名字（`x=1.5y=2.5`），或者这整串是名字（`3V3=`）
    fn number_with_tail(&mut self, value: f64, end: usize) {
        let run = scan_unit_run(self.text, end);
        let tail = &self.text[end..run];
        let is_value = self.last_kind() == Some(Kind::Kv);
        let closed = !self.continues(run) || self.at_kv(run);
        let sign = match self.b[self.pos] {
            b'+' | b'-' => 1,
            0x80.. => '\u{2212}'.len_utf8(),
            _ => 0,
        };
        // `3V3=…`、`+5V: …`、`-12V=…`：整串（连同正负号）是电源轨的名字
        let whole = self.ident_end(self.pos + sign);
        let word = &self.text[self.pos..whole];
        let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
        let rail = word
            .split_once('V')
            .is_some_and(|(a, b)| digits(a) && digits(b));
        // `3V3 3.31`、`1st motor: 5`
        let label = rail || matches!(tail, "st" | "nd" | "rd" | "th") && run == whole;
        // `Rails: 3.3V: 3.31`：组里的名字，不是粘在下一个名字上的读数（`V:3.3V:I:2`、`T: 25C: ok`）
        let after = |at: usize| skip_space(self.b, self.b.len().min(at));
        let digit = |c: &u8| matches!(c, b'-' | b'0'..=b'9');
        let named = is_value
            && (rail
                || matches!(tail, "V" | "min")
                    && self.b[self.pos - 1] == b' '
                    && self.b.get(after(after(run) + 1)).is_some_and(digit));
        if closed && self.at_kv(run) && !tail.is_empty() && is_value && !named {
            // 尾巴留给下一个记号做名字；`温度:24度湿度:64%` 里先分出单位
            let unit = leading_unit(tail, false);
            self.push_number(value, false, Span::new(end, end + unit), end + unit);
            return;
        }
        if (self.at_kv(whole) && (!is_value || named) && self.b[self.pos] != b'.')
            || (label && !is_value)
        {
            self.push(Kind::Word, whole);
            return;
        }
        // `11in, 271cm`：英寸只认紧贴着写的，隔开就是介词
        let inches = matches!(tail, "in" | "inch");
        let decimal = self.text[self.pos..end].contains('.');
        if closed && (is_unit(tail) || inches || (is_value && is_raw_label(tail, decimal))) {
            self.push_number(value, false, Span::new(end, run), run);
            return;
        }
        self.push(Kind::Text, whole.max(run));
    }

    fn push_number(&mut self, value: f64, plain_int: bool, unit: Span, end: usize) {
        self.nums += 1;
        let mut end = end;
        let mut unit = unit;
        // 数值后的括号：`100 (rpm)` 是单位，`25.3 (max 30)` 是说明；`3.73V (70%)` 的是另一个读数
        if let Some((inner, close)) = self.bracket_at(skip_space(self.b, end)) {
            let text = inner.of(self.text).trim();
            let round = self.b.get(skip_space(self.b, end)) != Some(&b'[');
            if is_unit(text) {
                if unit.is_empty() {
                    unit = trim_span(self.text, inner);
                }
                end = close;
            } else if round && !text.contains([':', '=', '：', '＝']) && !is_reading(text) {
                end = close;
            }
        }
        let skipped_group = end != self.pos && self.b[end - 1] == b')';
        let tok = self.push(Kind::Num, end);
        tok.value = value;
        tok.unit = unit;
        tok.flag = plain_int && unit.is_empty() && !skipped_group;
    }

    /// `at` 处的括号组 → (内容, 组后下标)；只看短的、不嵌套的
    fn bracket_at(&self, at: usize) -> Option<(Span, usize)> {
        let (open_len, close): (usize, &str) = match self.b.get(at)? {
            b'(' => (1, ")"),
            b'[' => (1, "]"),
            0x80.. if self.text[at..].starts_with('（') => (3, "）"),
            _ => return None,
        };
        let inner = at + open_len;
        let mut limit = (inner + 32).min(self.b.len());
        while !self.text.is_char_boundary(limit) {
            limit -= 1;
        }
        let n = self.text[inner..limit].find(close)?;
        let nested = self.text[inner..inner + n].contains(['(', '[']);
        (!nested).then(|| (Span::new(inner, inner + n), inner + n + close.len()))
    }

    /// `Temp.: 20`、`Humidity.....: 50`、`Max. temp: 80`：名字后面的点不算内容 → 点之后的下标
    fn skip_dots(&self, end: usize) -> usize {
        let next = end + self.b[end..].iter().take_while(|c| **c == b'.').count();
        if next == end {
            return end;
        }
        let keyed = |at: usize| {
            let bracket = self.bracket_at(skip_space(self.b, at));
            self.at_kv(at) || bracket.is_some_and(|(_, close)| self.at_kv(close))
        };
        // `Max. temp: 80`、`Hum. % = 45`：点后面只剩一个词；前面还有别的词就更像一句话
        let word = next + 1;
        let abbreviated = next == end + 1
            && self.last_kind() != Some(Kind::Word)
            && self.b.get(next) == Some(&b' ')
            && self
                .b
                .get(word)
                .is_some_and(|c| starts_ident(c) || *c == b'%')
            && !is_state_word(&self.text[self.pos..end])
            && keyed(self.ident_from(word));
        let ends = keyed(next);
        if ends || abbreviated {
            next
        } else {
            end
        }
    }

    fn word(&mut self) {
        let mut end = self.ident_end(self.pos);
        // 下标与限定：adc[0]=、cfg[kp]=、Kp(outer)=
        while let Some((inner, close)) = self.bracket_at(end) {
            let text = inner.of(self.text).trim();
            let index = !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit());
            let absorb = if index {
                self.b[end] == b'[' || self.at_kv(close)
            } else {
                !text.is_empty()
                    && !text.contains([',', '=', ':'])
                    && (!is_unit(text) || matches!(text, "x" | "X"))
                    && !is_state_word(text)
                    && self.at_kv(close)
            };
            if !absorb {
                break;
            }
            end = self.ident_from(close);
        }
        let mut unit = Span::default();
        let mut next = self.skip_dots(end);
        if let Some((inner, close)) = self.bracket_at(skip_space(self.b, next)) {
            let note = inner.of(self.text).trim();
            // `Gyro (x): 1.5`、`Motor (M1): 5`、`Fan (3): 1200` 的是标号，不是「倍」也不是说明；
            // `Loop (3): err=0.1` 的是计数
            let name = &self.text[self.pos..end];
            let id = note.len() <= 2 && note.bytes().all(|c| c.is_ascii_digit());
            let one = !is_unit(note) && note.chars().count() == 1;
            let value = skip_space(self.b, self.b.len().min(skip_space(self.b, close) + 1));
            let value = matches!(self.b.get(value), Some(b'-' | b'+' | b'0'..=b'9'));
            let device = is_instance_word(name) || (value && !is_counter_word(name));
            let label = matches!(note, "x" | "X") || if id { device } else { one };
            // `(M1)`、`(motor 2)` 是标号，`(set 60)` 是说明
            let device = note.split_once(' ').is_none_or(|(w, _)| is_bank_word(w));
            if self.at_kv(close) && (label || device && is_instance(note)) {
                (end, next) = (close, close);
            } else if is_unit(note) {
                unit = trim_span(self.text, inner);
                next = close;
            } else if self.at_kv(close) && is_remark(inner.of(self.text)) {
                next = close; // `Temp (rising): 21`
            } else if !self.at_kv(close)
                && matches!(self.last_kind(), Some(Kind::Kv | Kind::Hard))
                && is_missing_word(&self.text[self.pos..end])
            {
                next = close; // `temp=ERR(-3)`、`T1: timeout (30 ms)`
            }
        }
        self.push(Kind::Word, end).unit = unit;
        self.pos = next;
    }

    /// 从 `at` 起的名字能延伸到哪里；至少吃掉一个字符，保证词法器前进
    fn ident_end(&self, at: usize) -> usize {
        match self.ident_from(at) {
            end if end > at => end,
            _ => at + self.text[at..].chars().next().map_or(0, char::len_utf8),
        }
    }

    fn ident_from(&self, at: usize) -> usize {
        let b = self.b;
        let mut i = at;
        while let Some(&c) = b.get(i) {
            if c.is_ascii_alphanumeric() || c == b'_' {
                i += 1;
                continue;
            }
            let next = b.get(i + 1).copied().unwrap_or(0);
            let prev_alpha = i > at && (b[i - 1].is_ascii_alphabetic() || b[i - 1] >= 0x80);
            i += match c {
                b'%' => 1,
                // V+=12.0、I-: 0.3、Vq* = 3.2（给定值）
                b'+' | b'-' | b'*'
                    if i > at && b[i - 1].is_ascii_alphanumeric() && self.kv_follows(i + 1) =>
                {
                    return i + 1
                }
                b'.' | b'-' if is_ident_byte(next) => 1,
                b'-' if next == b'.' && prev_alpha => 1, // cur-.5
                b'+' if next.is_ascii_digit() && prev_alpha => 1,
                // `V/f`、`M1/speed`；`1500/2000 rpm` 不是名字
                b'/' if next.is_ascii_alphabetic()
                    && self.text[at..i].contains(char::is_alphabetic) =>
                {
                    1
                }
                b'^' if next.is_ascii_digit() || next == b'-' => 1,
                b'#' if next.is_ascii_digit() => 1,
                b'\'' if prev_alpha && next.is_ascii_alphabetic() => 1,
                b'-' if next == b'>'
                    && b.get(i + 2).is_some_and(starts_ident)
                    && scan_number(b, i + 2).is_none() =>
                // `T1->nan`
                {
                    2
                }
                b':' if next == b':' && b.get(i + 2).is_some_and(starts_ident) => 2,
                0x80.. => match self.text[i..].chars().next() {
                    Some(c) if (c.is_alphanumeric() && c != '：') || is_unit_symbol(c) => {
                        c.len_utf8()
                    }
                    _ => break,
                },
                _ => break,
            };
        }
        i
    }
}

impl Lexer<'_> {
    /// `at` 起（可隔空格）是键值符，且不是 `->` 的后半
    fn kv_follows(&self, at: usize) -> bool {
        self.b.get(at) != Some(&b'>') && self.at_kv(at)
    }
}

/// 名字后面括号里的说明 `Temp (rising)`、`Speed (0-100)`、`T1 (PT100)`：会随工况变化，
/// 不进名字。`Loop (12)` 的整数可能是计数，不算
fn is_remark(s: &str) -> bool {
    !s.trim().is_empty() && !s.trim().bytes().all(|c| c.is_ascii_digit())
}

/// 恰好是一个带单位的数
fn is_reading(s: &str) -> bool {
    let end = scan_number(s.as_bytes(), 0).map(|n| n.end);
    let end = end.or(s.starts_with("nan").then_some(3)); // `(nanV)`
    end.is_some_and(|n| is_unit(s[n..].trim_start()))
}

/// 标识符的首字符：`m->speed` 是一个名字，`x->5` 不是
fn starts_ident(b: &u8) -> bool {
    is_ident_byte(*b) && !b.is_ascii_digit()
}

pub(super) fn trim_span(text: &str, s: Span) -> Span {
    let raw = s.of(text);
    let lead = raw.len() - raw.trim_start().len();
    let start = s.start as usize + lead;
    Span::new(start, start + raw.trim().len())
}

/// `cnt=12foo`：键值对里不认识的尾巴照原样当单位；
/// 全由十六进制字符组成的不收——那多半是漏写 0x 的数，读出来必错
fn is_raw_label(tail: &str, decimal: bool) -> bool {
    let letters = |c: char| c.is_alphabetic() || matches!(c, '%' | '°');
    let word = |p: &str| !p.is_empty() && p.chars().all(letters);
    let hex = tail.trim_end_matches(['h', 'H']);
    let number = decimal // 十六进制没有小数点：3.70v、20.6c
        || tail == "E" // 经纬度的半球：121E
        || (tail.len() > 1 // 中文量词一个字就够：12个、72次/分
            && !hex.bytes().all(|b| b.is_ascii_hexdigit())
            && !matches!(tail, "st" | "nd" | "rd" | "th"));
    number && tail.chars().count() <= 12 && tail.split('/').all(word)
}

/// 粘连写法拆成 名字 + 数值 + 单位：`tmp456`、`bar-123`、`Kp1.25`、`电压12.3V`
fn split_glued(text: &str, word: Span) -> Option<(Span, f64, Span)> {
    let end = word.end as usize;
    let b = &text.as_bytes()[..end];
    let start = word.start as usize;
    let mut i = start;
    while i < end {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut name_end = i;
        if name_end > start + 1 && b[name_end - 1] == b'.' && !b[name_end - 2].is_ascii_digit() {
            name_end -= 1;
        }
        if name_end > start && matches!(b[name_end - 1], b'-' | b'+') {
            name_end -= 1;
        }
        let name = &text[start..name_end];
        let hit = scan_number(b, name_end)
            // `CH0.raw` 是名字，不是 0 raw
            .filter(|n| n.end == end || (b[n.end - 1] != b'.' && is_unit(&text[n.end..end])))
            .filter(|_| name.chars().any(char::is_alphabetic) && !name.ends_with(['_', '.', '-']));
        if let Some(n) = hit {
            return Some((Span::new(start, name_end), n.value, Span::new(n.end, end)));
        }
        while i < end && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    // `温度为nan度`
    if text[start..end].is_ascii() {
        return None;
    }
    let at = text[start..end].find("nan").map(|n| start + n)?;
    let (name, unit) = (Span::new(start, at), Span::new(at + 3, end));
    (at > start && (at + 3 == end || is_unit(unit.of(text)))).then_some((name, f64::NAN, unit))
}

/// 粘在下一个名字前面的单位有多长：`度湿度` → 3 字节的「度」。
/// `ascii`：是否也认 `CH60` 里的 C——单看一个字母太容易错，要有别的佐证才开
fn leading_unit(tail: &str, ascii: bool) -> usize {
    tail.char_indices()
        .skip(1)
        .take(4)
        .map(|(n, _)| n)
        .take_while(|n| ascii || !tail[..*n].contains(|c: char| c.is_ascii_alphabetic()))
        .filter(|n| is_unit(&tail[..*n]) && tail[*n..].starts_with(char::is_alphabetic))
        .last()
        .unwrap_or(0)
}

/// 几个读数连着打、中间没有分隔：`温度25度湿度60%`、`T25.3H60.1`。
/// 整个词都要对得上，且至少有一个小数点或中文 / 符号单位：STM32F103、R1C2 是型号
fn split_chain(text: &str, word: Span) -> Option<Vec<(Span, f64, Span)>> {
    let (mut at, end) = (word.start as usize, word.end as usize);
    if end - at > 512 {
        return None; // 真有这么多读数也超过单行上限；往下逐段看尾巴，长了会很慢
    }
    let b = &text.as_bytes()[..end];
    let mut parts = Vec::new();
    let mut sure = false;
    while at < end {
        let name = text[at..end]
            .find(|c: char| c.is_ascii_digit() || matches!(c, '-' | '+'))
            .map(|n| at + n)?;
        if !text[at..name].chars().all(char::is_alphabetic) || name == at {
            return None;
        }
        let n = scan_number(b, name)?;
        let decimal = text[name..n.end].contains('.');
        let tail = &text[n.end..end];
        let unit = n.end
            + match is_unit(tail) {
                true => tail.len(),
                false => leading_unit(tail, decimal),
            };
        sure |= decimal || !text[n.end..unit].is_ascii() || text[n.end..unit].contains('%');
        parts.push((Span::new(at, name), n.value, Span::new(n.end, unit)));
        at = unit;
    }
    (sure && parts.len() >= 2).then_some(parts)
}

/// 去掉行首的计数（`Loop #17`、`第3次`、`seq12:`、`Frame 5:`），否则名字一行一变。
/// 不认识的词加编号（`Zone 1: t=25`）同样去掉，但返回它的位置，由上层观察是不是设备号。
/// `array`：分包模式，`frame12: 1,2,3` 里的编号一定是帧序号。
pub(super) fn strip_counter(text: &str, toks: &mut Vec<Tok>, array: bool) -> Option<Span> {
    if let [a, b, c, ..] = toks[..] {
        // `#17 1,2,3`：井号后的是帧序号
        let hash = text[..a.span.start as usize].ends_with('#');
        if array && hash && a.flag && b.kind == Kind::Num && b.gap && c.kind == Kind::Hard {
            toks.remove(0);
            return Some(Span {
                start: a.span.start - 1,
                end: a.span.end,
            });
        }
    }
    for _ in 0..3 {
        let kind = |i: usize| toks.get(i).map(|t| t.kind);
        if kind(0) != Some(Kind::Word) {
            return None;
        }
        let first = toks[0].span;
        let word = first.of(text);
        if let Some(end) = ordinal_end(text, toks) {
            let used = toks
                .iter()
                .take_while(|t| t.span.end as usize <= end)
                .count();
            // `第3次采样: 2.5`：剩下的是名字
            if toks
                .get(used)
                .is_some_and(|t| (t.span.start as usize) < end)
            {
                toks.drain(..used);
                toks[0].span.start = end as u32;
                return None;
            }
            let colon = usize::from(matches!(kind(used), Some(Kind::Kv | Kind::Hard)));
            toks.drain(..used + colon);
            continue;
        }
        // (编号占用的记号数, 词, 编号之后的下标)
        let hash = kind(1) == Some(Kind::Word) && toks[1].span.of(text).starts_with('#');
        let plain = kind(1) == Some(Kind::Num) && toks[1].flag;
        let (stem, end) = match numbered(word) {
            Some((stem, _)) => (stem, 1),
            None if hash || plain => (word, 2),
            None => return None,
        };
        if is_instance_word(stem) && hash {
            // `Motor #1` 是一个设备标号
            toks[0].span.end = toks[1].span.end;
            toks.remove(1);
            return None;
        }
        if is_instance_word(stem) || kind(end).is_none() {
            return None;
        }
        let counter = is_counter_word(stem) || stem == "No";
        let glued = end == 1;
        let label = Span {
            start: first.start,
            end: toks[end - 1].span.end,
        };
        // `Sample #1 | Temp 25.7`：编号独占一格
        let cell = counter && label.of(text).contains('#') && kind(end) == Some(Kind::Hard);
        let colon = cell || (kind(end) == Some(Kind::Kv) && !toks[end].arrow);
        let after = if colon { kind(end + 1) } else { kind(end) };
        let leads_name = matches!(after, Some(Kind::Word))
            && (colon || hash || glued)
            && toks[end + usize::from(colon)..]
                .windows(2)
                .any(|w| w[0].kind == Kind::Word && matches!(w[1].kind, Kind::Kv | Kind::Num));
        if leads_name && (counter || !glued) {
            toks.drain(..end + usize::from(colon));
            // `mode 1: v=5`：状态再怎么轮换也不是来源
            if (!counter || stem == "No") && !is_numbered_state(label.of(text)) {
                return Some(label);
            }
            continue;
        }
        if leads_name || !counter {
            // `Burst #17: 2.5` 合成一个名字，`zone1: t=25` 原样
            if hash {
                toks[0].span = label;
                toks.remove(1);
            }
            return None;
        }
        // 计数后面直接是数值：`Sample 100: 2.5`、`frame#1 1,2,3` → 去掉编号留下词
        let run = (array && colon)
            || kind(end) == Some(Kind::Open)
            || (kind(end) == Some(Kind::Num) && kind(end + 1) == Some(Kind::Hard));
        if glued && (word.contains('#') || run) {
            toks[0].span.end = first.start + stem.len() as u32;
        } else if !glued && (colon || hash || run) {
            toks.remove(1);
        }
        return None;
    }
    None
}

/// `第1000次`、`第 3 帧：` 的结束位置
fn ordinal_end(text: &str, toks: &[Tok]) -> Option<usize> {
    const UNITS: [&str; 9] = ["次", "帧", "包", "条", "轮", "遍", "回", "圈", "趟"];
    let start = toks[0].span.start as usize;
    let rest = text[start..].strip_prefix('第')?;
    let digits = rest
        .trim_start()
        .trim_start_matches(|c: char| c.is_ascii_digit());
    if digits.len() == rest.trim_start().len() {
        return None;
    }
    let tail = digits.trim_start();
    let unit = UNITS.iter().find(|u| tail.starts_with(**u))?;
    Some(text.len() - tail.len() + unit.len())
}

/// 没有键值符的行里，名字后面大写的 `ERR` / `N/A` 是缺测：`temp ERR hum 44`
fn mark_missing(text: &str, toks: &mut [Tok]) {
    for i in 1..toks.len() {
        let word = toks[i].span.of(text);
        if toks[i].kind == Kind::Word
            && toks[i - 1].kind == Kind::Word
            && !word.bytes().any(|c| c.is_ascii_lowercase())
            && toks.get(i + 1).is_none_or(|t| t.kind != Kind::Num)
            && is_missing_word(word)
        {
            toks[i].kind = Kind::Missing;
        }
    }
}

// ── 归约 ──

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

    fn tokens(&mut self, text: &str, start: usize, body: Body, mut scope: Span) -> Shape {
        let max = self.limit();
        if text[start..body.end].ends_with(']') && self.bracket_readings(text, start, body.end) {
            for f in &mut self.fields {
                f.scope = scope;
            }
            return self.finish(Shape::Keyed);
        }
        let colon_row = is_colon_row(&text.as_bytes()[start..body.end]);
        let mut lexer = Lexer::new(text, start, body.end, &mut self.toks);
        lexer.colon_row = colon_row;
        if !lexer.run(max) {
            return Shape::Rejected(match lexer.nums > max {
                true => Reason::TooManyValues,
                false => Reason::NoNumber,
            });
        }
        if let Some(label) = strip_counter(text, &mut self.toks, false) {
            scope = self.settle(text, scope, label, TagKind::Number);
        }
        scope = self.dashed_lead(text, scope);
        if self.toks.iter().any(|t| t.kind == Kind::Open) {
            if self.indexed(scope) {
                self.sep = self.separator();
                return self.finish(Shape::Keyed);
            }
            self.key_groups();
        }
        self.threshold_name(text);
        self.refine(text);
        if self.name_list(text, scope) {
            self.sep = self.separator();
            return self.finish(Shape::Keyed);
        }
        let dollar = text[..body.start].ends_with('$');
        scope = self.leading_tag(text, scope, dollar);
        let mut counts = [0; Kind::Missing as usize + 1];
        for t in &self.toks {
            counts[t.kind as usize] += 1;
        }
        let count = |k: Kind| counts[k as usize];
        let (words, nums, texts) = (count(Kind::Word), count(Kind::Num), count(Kind::Text));
        let (missing, kvs) = (count(Kind::Missing), count(Kind::Kv));
        self.sep = self.separator();
        let blank = count(Kind::Hard) == self.toks.len();
        let some = nums + missing + words > 0 || blank;
        let plain = words == 0 || kvs == 0; // `open=1` 是键值
        if some && texts == 0 && plain && self.only_missing_words(text) {
            self.clock_like = colon_row && scan_clock(text.as_bytes(), start).is_some();
            let shape = self.bare(text);
            return self.name_row(shape, scope);
        }
        if nums == 0 && texts == 0 && missing == 0 && words > 0 {
            if let Some(shape) = self.header(text) {
                return shape;
            }
        }
        let mut pairs = self.toks.windows(2);
        if kvs > 0 && pairs.any(|w| w[0].kind == Kind::Word && w[1].kind == Kind::Kv) {
            self.keyed(text, scope);
        } else if nums + missing > 0 {
            let shape = if texts == 0 {
                self.weak(text, scope)
            } else {
                None
            };
            if let Some(shape) = shape {
                return self.finish(shape);
            }
            if nums == 0 {
                return Shape::Rejected(Reason::NoNumber);
            }
            let segmented = self.explicit && matches!(self.sep, Sep::Hard(_));
            if !segmented || !self.segments(text) {
                self.fields.clear();
                if self.text_cells(text, dollar) {
                    let shape = self.name_row(Shape::Bare, scope);
                    return shape;
                }
                if segmented {
                    return Shape::Rejected(Reason::Malformed);
                }
            }
        }
        self.finish(Shape::Keyed)
    }

    /// `Particles > 0.3um / 0.1L air: 2000`：整行只有一个冒号，前面写着界限，合起来才是名字
    fn threshold_name(&mut self, text: &str) {
        let kv = self.toks.iter().position(|t| t.kind == Kind::Kv);
        let Some(kv) = kv.filter(|n| (4..=9).contains(n)) else {
            return;
        };
        let limit = |w: &[Tok]| {
            w[0].kind == Kind::Text
                && matches!(w[0].span.of(text), ">" | "<")
                && w[1].kind == Kind::Num
        };
        let named = self.toks[0].kind == Kind::Word && self.toks[..kv].windows(2).any(limit);
        if named && kind_at(&self.toks, kv + 1) == Some(Kind::Num) {
            self.toks[0].span.end = self.toks[kv - 1].span.end;
            self.toks.drain(1..kv);
        }
    }

    /// `R[11526] IR[14232] Hz[50.10]`：整行都是「名字[数]」，名字各不相同。
    /// 至少出现过一个小数或四位数，否则更像 `core[0] task[3]` 的下标
    fn bracket_readings(&mut self, text: &str, start: usize, end: usize) -> bool {
        let mut at = start;
        let mut sure = false;
        let mut id = 0u64;
        for group in text[start..end].split_inclusive(']') {
            let next = at + group.len();
            let inner = group.strip_suffix(']').and_then(|g| g.split_once('['));
            let name = inner.map_or("", |(name, _)| name.trim_matches([' ', ',', '\t']));
            let ident = name.starts_with(char::is_alphabetic)
                && name.chars().all(|c| c.is_alphanumeric() || c == '_');
            let number = inner.and_then(|(_, n)| {
                let n = n.trim();
                scan_number(n.as_bytes(), 0)
                    .filter(|s| s.end == n.len())
                    .map(|s| (n, s.value))
            });
            let (Some((digits, value)), true) = (number, ident) else {
                self.fields.clear();
                return false;
            };
            let from = at + group.find(name).unwrap_or(0);
            let name = Span::new(from, from + name.len());
            if self.seen(text, Span::default(), name) > 0 {
                self.fields.clear();
                return false;
            }
            sure |= digits.contains('.') || digits.len() > 3;
            id = hash(name.of(text)) ^ id.rotate_left(1);
            self.fields.push(Field {
                name,
                value,
                ..Field::blank().present()
            });
            at = next;
        }
        if self.fields.len() < 2 || !self.proven(id, sure) {
            self.fields.clear();
        }
        !self.fields.is_empty()
    }

    /// `Motor A - speed: 1500`、`CH1 > V: 12`、`CH1 => V=12`：符号前面是设备名
    fn dashed_lead(&mut self, text: &str, scope: Span) -> Span {
        let words = |toks: &[Tok]| toks.iter().take_while(|t| t.kind == Kind::Word).count();
        let mut n = words(&self.toks);
        if !(1..=4).contains(&n) || self.toks[..n].iter().any(|t| !t.unit.is_empty()) {
            return scope;
        }
        // `PWM 45 -> Speed: 248` 的 45 是读数
        let noun = self.toks[n - 1].span.of(text);
        let short = |t: &Tok| t.kind == Kind::Num && t.flag && t.span.end - t.span.start <= 2;
        let label = self.toks.get(n).is_some_and(short)
            && (is_instance_word(noun) || is_counter_word(noun));
        n += usize::from(label);
        let splits = self.toks.get(n).is_some_and(|t| match t.kind {
            Kind::Text => matches!(t.span.of(text), "-" | ">" | "–" | "—"),
            _ => t.arrow,
        });
        let rest = self.toks.get(n + 1..).unwrap_or_default();
        let named = words(rest);
        if !splits || named == 0 || rest.get(named).is_none_or(|t| t.kind != Kind::Kv) {
            return scope;
        }
        let label = Span {
            start: self.toks[0].span.start,
            end: self.toks[n - 1].span.end,
        };
        self.toks.drain(..=n);
        self.settle_label(text, scope, label, TagKind::Word)
    }

    /// 行首标签的去处：设备标号直接作组名；状态、级别、计数丢掉；其余先记下，等它表现得像来源再说
    fn settle_label(&mut self, text: &str, scope: Span, label: Span, kind: TagKind) -> Span {
        let name = label.of(text);
        if is_instance(name) {
            return self.settle(text, scope.or(label), Span::default(), TagKind::None);
        }
        if is_state_word(name) || is_level_word(name) || numbered(name).is_some() {
            return scope;
        }
        self.settle(text, scope, label, kind)
    }

    /// `Acc (mg) [ 1, 2, 3 ]`、`acc[1, 2, 3]`：名字带着单位或紧挨着括号、后面一组数，等于省了冒号
    fn key_groups(&mut self) {
        for i in (0..self.toks.len().saturating_sub(3)).rev() {
            let [name, open, first, next] = self.toks[i..i + 4] else {
                break;
            };
            // `T(20.0) H(45.0)`；`INIT(0)`、`ch(1)` 的整数是编号
            let listed = !open.gap && (next.kind != Kind::Close || !first.flag);
            if name.kind == Kind::Word
                && open.kind == Kind::Open
                && first.kind == Kind::Num
                && (!name.unit.is_empty() || listed)
            {
                let mut kv = open;
                (kv.kind, kv.flag, kv.arrow) = (Kind::Kv, false, false);
                self.toks.insert(i + 1, kv);
            }
        }
    }

    /// 所有单词都是 `ERR` / `N/A` 之类：它们占的是数值的位置
    fn only_missing_words(&self, text: &str) -> bool {
        self.toks
            .iter()
            .filter(|t| t.kind == Kind::Word)
            .all(|t| is_missing_word(t.span.of(text)))
    }

    /// `Yaw, Pitch, Roll: 1.0, 2.0, 3.0`：几个名字对几个数
    fn name_list(&mut self, text: &str, scope: Span) -> bool {
        let Some(kv) = self.toks.iter().position(|t| t.kind == Kind::Kv) else {
            return false;
        };
        let (names, values) = (&self.toks[..kv], &self.toks[kv + 1..]);
        let listed = names.len() > 2
            && names.len() == values.len()
            && names
                .iter()
                .zip(values)
                .enumerate()
                .all(|(i, (n, v))| match i % 2 {
                    0 => n.kind == Kind::Word && matches!(v.kind, Kind::Num | Kind::Missing),
                    _ => n.kind == Kind::Hard && v.kind == Kind::Hard,
                });
        if !listed {
            return false;
        }
        for i in (0..kv).step_by(2) {
            let (name, value) = (self.toks[i], self.toks[kv + 1 + i]);
            let sub = self.seen(text, scope, name.span);
            match value.kind {
                Kind::Num => self.push_field(scope, name.span, sub, value, name.unit),
                _ => self.push_gap(scope, name.span, sub, true),
            }
        }
        true
    }

    /// `ACC,11,2,3`、`BMS,PACK,48.1,1.2`、`电机1，转速=…`：行首独占一段的词是标签。
    fn leading_tag(&mut self, text: &str, scope: Span, dollar: bool) -> Span {
        let kind = |i: usize| self.toks.get(i).map(|t| t.kind);
        if kind(0) != Some(Kind::Word) || kind(1) != Some(Kind::Hard) {
            return scope;
        }
        let mut word = self.toks[0].span;
        let name = word.of(text);
        // 数值前面有几个标签：状态字不算进名字
        let mut labels = 1;
        let missing = |i: usize| self.toks.get(i).is_some_and(|t| is_absent(t.span.of(text)));
        while kind(2 * labels) == Some(Kind::Word)
            && kind(2 * labels + 1) == Some(Kind::Hard)
            && !missing(2 * labels)
        {
            labels += 1;
        }
        let rest = &self.toks[2 * labels..];
        let (labels, rest) = match kind(2 * labels) {
            Some(Kind::Num | Kind::Word) if labels <= 3 && rest.len() > 1 => (labels, rest),
            _ => (1, &self.toks[2..]),
        };
        let values = rest.iter().filter(|t| t.kind == Kind::Num).count();
        let keyed = rest
            .windows(2)
            .any(|w| w[0].kind == Kind::Word && w[1].kind == Kind::Kv);
        let row = rest.iter().all(|t| {
            matches!(t.kind, Kind::Num | Kind::Hard | Kind::Missing)
                || (t.kind == Kind::Word && is_missing_word(t.span.of(text)))
        });
        // `speed,100` 是名字和值；`ERR,25,48` 的第一格是缺测
        let applies = values > 0 && (keyed || (row && rest.len() > 1 && !is_missing_word(name)));
        if !applies || (keyed && !self.toks[0].unit.is_empty()) {
            return scope;
        }
        if labels > 1 {
            let mut names = self.toks[..2 * labels].iter().step_by(2).map(|t| t.span);
            let named = |s: &Span| !is_state_word(s.of(text)) && !is_level_word(s.of(text));
            word = names.find(named).unwrap_or(word);
            word.end = names.rfind(named).unwrap_or(word).end;
        }
        self.toks.drain(..2 * labels);
        self.tagged = true;
        let kind = if dollar {
            TagKind::Module
        } else {
            TagKind::Word
        };
        self.settle_label(text, scope, word, kind)
    }

    /// `1001,RUN,12.1,3.2`、`1 25.3 OK`：数据行里有一格是文字。每格恰好一个词或一个数，
    /// 对不上就不是；是否采信由上层看表头或前后几行决定。
    fn text_cells(&mut self, text: &str, dollar: bool) -> bool {
        let hard = matches!(self.sep, Sep::Hard(_));
        let first = kind_at(&self.toks, 0);
        // `$PUBX,00,…`：别家的协议帧；没有分隔符时，以词开头的是一句话
        if (dollar || !hard) && first != Some(Kind::Num) {
            return false;
        }
        let mut filled = !hard;
        for t in &self.toks {
            let stamp = || {
                let b = &text.as_bytes()[t.span.start as usize..];
                scan_clock(b, 0).is_some() || scan_date(b, 0).is_some()
            };
            let mut cell = Field {
                sub: self.fields.len() as u16,
                tabs: t.tabs,
                ..Field::blank()
            };
            match t.kind {
                Kind::Hard if filled && hard => {
                    filled = false;
                    continue;
                }
                // `| 1 | 25.3 |`：行首的分隔符多半是边框
                Kind::Hard if hard && self.fields.is_empty() && self.lead == 0 => {
                    self.lead = 1;
                    continue;
                }
                Kind::Hard if hard => {}
                // `low battery`、`Zone 1`、`1.2.3`：整格当文字
                _ if hard && (filled || (t.kind == Kind::Text && !stamp())) => {
                    self.loose = true;
                    cell.text = true;
                    if filled {
                        self.fields.pop();
                        cell.sub -= 1;
                    }
                }
                Kind::Num => {
                    (cell.value, cell.unit) = (t.value, t.unit);
                    cell.missing = false;
                }
                Kind::Missing => {}
                Kind::Word => cell.text = !is_missing_word(t.span.of(text)),
                Kind::Text if stamp() => cell.text = true,
                _ => {
                    self.fields.clear();
                    return false;
                }
            }
            filled = t.kind != Kind::Hard;
            self.fields.push(cell);
        }
        self.tail = usize::from(hard && !filled);
        self.texts = self.fields.iter().any(|f| f.text);
        if !self.texts || self.fields.len() + self.stamps < 3 {
            self.fields.clear();
        }
        !self.fields.is_empty()
    }

    /// 有来源名的纯数值行：`[M1] 1501,2.1` → M1[0]、M1[1]
    fn name_row(&mut self, shape: Shape, mut scope: Span) -> Shape {
        if scope.is_empty() && self.scoped.rows && self.kind != TagKind::Number {
            scope = std::mem::take(&mut self.tag);
        }
        if shape != Shape::Bare || scope.is_empty() {
            return shape;
        }
        self.rowed = true;
        self.fields.retain(|f| !f.text);
        for (i, f) in self.fields.iter_mut().enumerate() {
            f.name = scope;
            f.sub = i as u16;
        }
        let gaps = self.fields.iter().filter(|f| f.missing);
        self.gaps.extend(gaps.map(|f| (*f, false)));
        self.fields.retain(|f| !f.missing);
        self.finish(Shape::Keyed)
    }

    /// 把纯数值行对到 `want` 列：首尾空单元格、连续制表符只有凑得上列数才算一列
    pub fn fit(&mut self, want: usize) -> bool {
        let n = self.fields.len();
        if want == n {
            return true;
        }
        let blank = Field::blank();
        let extra: usize = self.fields.iter().skip(1).map(Field::extra_tabs).sum();
        if want < n {
            // 多出来的只能是缺测，或行尾新添的状态字（`1,25.3` 变成 `1,25.3,OK`）
            let tail = matches!(self.sep, Sep::Hard(_)) && want >= 2;
            let extra = |(i, f): (usize, &Field)| !f.text || (tail && i >= want);
            if self.fields.iter().filter(|f| !f.missing).count() != want
                || !self.fields.iter().enumerate().all(extra)
            {
                return false;
            }
            self.fields.retain(|f| !f.missing);
        } else if want - n == self.lead {
            self.fields.splice(0..0, vec![blank; self.lead]);
        } else if want - n == self.tail {
            self.fields.resize(want, blank);
        } else if want - n == self.lead + self.tail {
            self.fields.splice(0..0, vec![blank; self.lead]);
            self.fields.resize(want, blank);
        } else if want - n == extra && self.sep == Sep::Soft {
            for i in (1..n).rev() {
                let k = self.fields[i].extra_tabs();
                self.fields.splice(i..i, vec![blank; k]);
            }
        } else {
            return false;
        }
        for (i, f) in self.fields.iter_mut().enumerate() {
            f.sub = i as u16;
        }
        true
    }

    /// 手选分隔符时行首的空单元格也是一列
    pub fn default_width(&self) -> usize {
        // `| 1 | 25.3 |` 行首的竖线是边框，不是空单元格
        let counts = self.explicit && self.sep != Sep::Hard(b'|');
        self.fields.len() + if counts { self.lead } else { 0 }
    }

    fn finish(&mut self, shape: Shape) -> Shape {
        if self.fields.is_empty() && self.gaps.is_empty() {
            return Shape::Rejected(Reason::NoNumber);
        }
        self.immediate = self.explicit
            && self.complete
            && self.fields.len() >= 2
            && matches!(self.sep, Sep::Hard(_));
        shape
    }

    fn separator(&self) -> Sep {
        let first = |k: Kind| self.toks.iter().find(|t| t.kind == k);
        if first(Kind::Hard).is_some_and(|t| t.flag) {
            Sep::Hard(b'|')
        } else if first(Kind::Hard).is_some() {
            Sep::Hard(b',')
        } else if first(Kind::Kv).is_some() {
            Sep::Colon
        } else {
            Sep::Soft
        }
    }

    /// 把隔着空格的单位并进数值，把 `ch 1` 这类编号并进名字
    fn refine(&mut self, text: &str) {
        let worded = |t: &Tok| matches!(t.kind, Kind::Word | Kind::Slash);
        if !self.toks.iter().any(worded) {
            return;
        }
        self.unglue(text);
        let n = self.toks.len();
        let mut out = 0;
        let grouped = self.grouped_name(text);
        let kind = |toks: &[Tok], i: usize| kind_at(toks, i);
        // 本段开头是不是数
        let mut lead = None;
        let mut rated = false;
        let mut i = 0;
        while i < n {
            let t = self.toks[i];
            // 绝大多数记号到此为止
            let kept = match t.kind {
                Kind::Hard | Kind::Kv => !t.arrow,
                Kind::Num => out > 0 && !rated && self.toks[out - 1].kind != Kind::Word,
                _ => false,
            };
            if kept {
                self.keep(i, &mut out, &mut lead);
                i += 1;
                continue;
            }
            // `adc 2047 -> 1.65 V`：箭头两边是同一个量的两种读数
            if t.arrow
                && out >= 2
                && self.toks[out - 1].kind == Kind::Num
                && self.toks[out - 2].kind == Kind::Word
            {
                i += 1;
                continue;
            }
            // `main.c:123: temp=…`：源码位置不是数据
            if t.kind == Kind::Word
                && is_source_file(t.span.of(text))
                && kind(&self.toks, i + 1) == Some(Kind::Kv)
                && kind(&self.toks, i + 2) == Some(Kind::Num)
            {
                i += 3 + usize::from(kind(&self.toks, i + 3) == Some(Kind::Kv));
                continue;
            }
            if t.kind == Kind::Word && out > 0 && self.toks[out - 1].kind == Kind::Num {
                let listed = out >= 2
                    && match self.toks[out - 2].kind {
                        Kind::Kv => !self.toks[out - 2].arrow,
                        Kind::Num => !self.toks[out - 2].unit.is_empty(),
                        _ => false,
                    };
                if let Some((unit, used)) = self.detached_unit(text, i, lead == Some(true), listed)
                {
                    self.toks[out - 1].unit = unit;
                    self.toks[out - 1].flag = false;
                    i += used;
                    continue;
                }
            }
            // `irq=600/s`
            if t.kind == Kind::Slash && !t.gap && out > 0 && self.toks[out - 1].kind == Kind::Num {
                let per = self
                    .toks
                    .get(i + 1)
                    .filter(|p| p.kind == Kind::Word && !p.gap);
                let per = per.filter(|p| conversion(p.span.of(text), "s").is_some());
                if let Some(per) = per.filter(|_| {
                    self.toks[out - 1].unit.is_empty() && kind(&self.toks, i + 2) != Some(Kind::Kv)
                }) {
                    self.toks[out - 1].unit = Span {
                        start: t.span.start,
                        end: per.span.end,
                    };
                    self.toks[out - 1].flag = false;
                    i += 2;
                    continue;
                }
            }
            if t.kind == Kind::Word && self.unit_of_group(text, i, out) {
                i += 1;
                continue;
            }
            let after = matches!(
                kind(&self.toks[..out], out.max(1) - 1),
                Some(Kind::Hard | Kind::Num)
            );
            if (out == 0 || (rated && after)) && self.is_rated_name(text, i) {
                (self.toks[i].kind, self.toks[i].unit) = (Kind::Word, Span::default());
                rated = true;
                continue;
            }
            if t.kind == Kind::Num && out > 0 && self.toks[out - 1].kind == Kind::Word {
                let word = self.toks[out - 1];
                let is_value = out >= 2 && self.toks[out - 2].kind == Kind::Kv;
                let known = is_instance_word(word.span.of(text)) && t.span.end - t.span.start <= 2;
                let (next, after) = (kind(&self.toks, i + 1), kind(&self.toks, i + 2));
                // `ADC: Channel 1: 812`：前一个冒号是组名，编号仍属于名字
                let scoped = is_value
                    && self.toks[out - 2].flag
                    && next == Some(Kind::Kv)
                    && after == Some(Kind::Num);
                // `PM 2.5: 30`、`Zone 3 (C): 20`；`t 0.10: 3.3` 的是时刻
                let read = matches!(after, Some(Kind::Num | Kind::Missing));
                let part = !is_value
                    && word.unit.is_empty()
                    && next == Some(Kind::Kv)
                    && read
                    && !self.toks[i + 1].arrow
                    && !is_parameter_word(word.span.of(text));
                // 带小数的多半是扫描的自变量：`Freq 100.5: 2.36`
                let fixed = !t.span.of(text).contains('.')
                    || matches!(word.span.of(text), "PM" | "Rail" | "rail" | "Vdd" | "VDD");
                let digit = text.as_bytes()[t.span.start as usize].is_ascii_digit();
                if part && !t.flag && digit && fixed {
                    let number = t.span.of(text).split(['(', '[', '（']).next();
                    let len = number.map_or(0, |n| n.trim_end().len());
                    self.toks[out - 1].span.end = t.span.start + len as u32;
                    self.toks[out - 1].unit = t.unit;
                    i += 1;
                    continue;
                }
                let merge = t.flag
                    && (!is_value || scoped)
                    && word.unit.is_empty()
                    && match next {
                        Some(Kind::Kv) => {
                            (after == Some(Kind::Num) && !self.toks[i + 1].arrow) || known
                        }
                        // `Core 48 MHz` 的是读数，`Motor 1 A 2.5` 的是标号
                        Some(Kind::Word) => {
                            let unit = is_detached_unit(self.toks[i + 1].span.of(text));
                            known && !(unit && matches!(after, None | Some(Kind::Hard)))
                        }
                        // `node 1, temp=25`：行首的设备标号
                        Some(Kind::Hard) => {
                            known
                                && out == 1
                                && after == Some(Kind::Word)
                                && keyed_from(&self.toks[i + 2..])
                        }
                        // `Cell 1 3.70V`；`ch 1 25.3` 与 `ch 10 20` 分不清，成组重复才认
                        Some(Kind::Num) => {
                            known
                                && after != Some(Kind::Num)
                                && (grouped.is_some_and(|g| g.of(text) == word.span.of(text))
                                    || self.is_only_reading(text, i + 1, word.span))
                        }
                        _ => false,
                    };
                if merge {
                    self.toks[out - 1].span.end = t.span.end;
                    i += 1;
                    continue;
                }
                // `iter 5: err=0.3`：会变的计数不能进名字，整个丢掉
                let counted = t.flag && !is_value && next == Some(Kind::Kv);
                let shown = || self.toks[i + 1].arrow && !is_counter_word(word.span.of(text));
                if counted && after == Some(Kind::Word) && !shown() {
                    out -= 1;
                    i += 2;
                    continue;
                }
            }
            self.keep(i, &mut out, &mut lead);
            i += 1;
        }
        self.toks.truncate(out);
    }

    /// `温度23.1℃ 湿度: 49.7%`、`湿度为37.0 ％RH`：读数粘在名字上，不拆开它就成了下一个名字的一部分。
    /// 只拆不会是名字的：没人用几度、百分之几来起名，`输出12V`、`LM35C` 却是名字
    fn unglue(&mut self, text: &str) {
        for i in (0..self.toks.len()).rev() {
            let t = self.toks[i];
            let after = |n: usize| self.toks.get(i + n);
            let named = after(1).is_some_and(|t| t.kind == Kind::Kv);
            if t.kind != Kind::Word || named || !t.unit.is_empty() {
                continue;
            }
            let word = t.span.of(text);
            let digit = word.bytes().any(|c| c.is_ascii_digit());
            if !(digit || (!word.is_ascii() && word.contains("nan"))) || word.starts_with('第') {
                continue;
            }
            // `模式: 加热70% 温度: 25` 的是文本值
            let told = i > 1
                && self.toks[i - 1].kind == Kind::Kv
                && names_state(self.toks[i - 2].span.of(text));
            if told {
                continue;
            }
            let Some((name, value, unit)) = split_glued(text, t.span) else {
                continue;
            };
            let latin = name.of(text).is_ascii();
            let decimal = text[name.end as usize..t.span.end as usize].contains('.');
            let glued = match unit.of(text) {
                "" => {
                    let next = after(1).filter(|t| t.kind == Kind::Word);
                    let unit = next.map_or("", |t| t.span.of(text));
                    let ends = after(2).is_none_or(|t| !matches!(t.kind, Kind::Num | Kind::Kv));
                    let sure = decimal || !(latin || (unit.len() == 1 && unit != "%"));
                    // `X1.5 Y2.5 F2` 的 F2 不是「平方法拉」
                    let pair = unit.len() == 2 && unit.ends_with(|c: char| c.is_ascii_digit());
                    ends && sure && !pair && is_detached_unit(unit)
                }
                "C" | "F" => decimal,
                "V" | "A" | "W" => false,
                unit => {
                    !latin
                        || ["%", "°C", "°F"]
                            .iter()
                            .any(|u| conversion(unit, u).is_some())
                }
            };
            // `温度21℃湿度54%` 整串另有拆法
            if glued && split_chain(text, t.span).is_none() {
                self.toks[i].span = name;
                let mut number = t;
                (number.kind, number.value, number.unit) = (Kind::Num, value, unit);
                (number.span.start, number.gap, number.tabs) = (name.end, false, 0);
                self.toks.insert(i + 1, number);
            }
        }
    }

    fn keep(&mut self, i: usize, out: &mut usize, lead: &mut Option<bool>) {
        match self.toks[i].kind {
            Kind::Hard => *lead = None,
            Kind::Open | Kind::Close => {}
            kind => {
                lead.get_or_insert(kind == Kind::Num);
            }
        }
        if *out != i {
            self.toks[*out] = self.toks[i];
        }
        *out += 1;
    }

    /// `3.3V rail: 3.31`、`2.4G RSSI: -40`、`5 min avg: 0.6`：标称值开头的名字。
    /// 只看行首（以及其后同样写法的各段），且至多两位数字；后面的词也要对得上，
    /// `12 s temp: 25.3`、`3.7V temp: 25` 前面的是时刻与读数
    fn is_rated_name(&self, text: &str, i: usize) -> bool {
        let t = self.toks[i];
        let short = |s: &str| {
            let n = s.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
            let digits = s[..s.len() - n.len()].bytes().filter(|c| *c != b'.');
            (1..=2).contains(&digits.count()) && !s.contains(['(', '['])
        };
        if t.kind != Kind::Num || !short(t.span.of(text)) {
            return false;
        }
        let rest = &self.toks[i + 1..];
        let words = rest.iter().take_while(|t| t.kind == Kind::Word).count();
        let apart = t.unit.is_empty();
        let named = rest[..words].get(usize::from(apart));
        let unit = if apart && words > 0 {
            rest[0].span
        } else {
            t.unit
        };
        is_rated(unit.of(text), apart, named.map_or("", |t| t.span.of(text)))
            && rest[words..]
                .first()
                .is_some_and(|t| t.kind == Kind::Kv && !t.arrow)
            && match kind_at(rest, words + 1) {
                Some(Kind::Num | Kind::Missing) => true,
                // `1.0A load: Vout=4.9 ripple=12mV`
                Some(Kind::Word) => kind_at(rest, words + 2) == Some(Kind::Kv),
                _ => false,
            }
    }

    /// 第 i 个数带单位，而且是这一段里最后一个数：前面的编号不是读数。
    /// `motor 50 3.1A` 的 50 却可能是占空比
    fn is_only_reading(&self, text: &str, i: usize, word: Span) -> bool {
        let driven = ["motor", "mot", "servo", "esc", "电机", "舵机"];
        let unit = !self.toks[i].unit.is_empty()
            || self.toks.get(i + 1).is_some_and(|t| {
                t.kind == Kind::Word
                    && is_detached_unit(t.span.of(text))
                    && kind_at(&self.toks, i + 2) != Some(Kind::Kv)
            });
        let mut rest = self.toks[i + 1..]
            .iter()
            .take_while(|t| t.kind != Kind::Hard);
        unit && !driven.iter().any(|w| w.eq_ignore_ascii_case(word.of(text)))
            && rest.all(|t| t.kind != Kind::Num)
    }

    /// `ch 1 25.3 ch 2 26.1`：后面跟着两个数、且不止出现一次的词
    fn grouped_name(&self, text: &str) -> Option<Span> {
        let mut heads = self.toks.windows(3).filter(|w| {
            w[0].kind == Kind::Word && w[1].kind == Kind::Num && w[2].kind == Kind::Num
        });
        let first = heads.next()?[0].span;
        heads
            .any(|w| w[0].span.of(text) == first.of(text))
            .then_some(first)
    }

    /// `[0]=812 [1]=455`、`adc: [0]=812 [1]=455`：方括号里的下标是名字，不是数据。
    /// 整行都是这种写法才算
    fn indexed(&mut self, scope: Span) -> bool {
        let mut name = Span::default();
        let mut i = 0;
        while i < self.toks.len() {
            let rest = &self.toks[i..];
            let next = |n: usize| kind_at(rest, n);
            if rest[0].kind == Kind::Hard && i > 0 {
                i += 1;
            } else if rest[0].kind == Kind::Word && next(1) == Some(Kind::Kv) {
                name = rest[0].span;
                i += 2;
            } else if let [open, index, close, kv, value, ..] = *rest {
                let kinds = [open.kind, index.kind, close.kind, kv.kind, value.kind];
                if kinds != [Kind::Open, Kind::Num, Kind::Close, Kind::Kv, Kind::Num] || !index.flag
                {
                    break;
                }
                let bracket = Span {
                    start: open.span.start,
                    end: close.span.end,
                };
                let sub = if name.is_empty() { 0.0 } else { index.value };
                self.push_field(
                    scope,
                    name.or(bracket),
                    sub as usize,
                    value,
                    Span::default(),
                );
                i += 5;
            } else {
                break;
            }
        }
        if i < self.toks.len() {
            self.fields.clear();
        }
        !self.fields.is_empty()
    }

    /// `acc=[0.1,0.2]g`、`Mag: [14, -2, 3] uT`：括号后面的单位归括号里的每个数
    fn unit_of_group(&mut self, text: &str, i: usize, out: usize) -> bool {
        let t = self.toks[i];
        if out < 3
            || self.toks[out - 1].kind != Kind::Close
            || !t.unit.is_empty()
            || matches!(
                self.toks.get(i + 1).map(|t| t.kind),
                Some(Kind::Kv | Kind::Num)
            )
            || !is_detached_unit(t.span.of(text))
        {
            return false;
        }
        let inside = |t: &Tok| matches!(t.kind, Kind::Num | Kind::Hard);
        let open = self.toks[..out - 1].iter().rposition(|t| !inside(t));
        let Some(open) = open.filter(|o| self.toks[*o].kind == Kind::Open) else {
            return false;
        };
        for v in &mut self.toks[open..out] {
            if v.kind == Kind::Num && v.unit.is_empty() {
                (v.unit, v.flag) = (t.span, false);
            }
        }
        true
    }

    /// 第 i 个单词是否是前一个数值的单位；返回单位与占用的记号数。
    /// `listed`：前一个数值紧跟冒号，或前面已有带单位的数
    fn detached_unit(
        &self,
        text: &str,
        i: usize,
        starts_with_num: bool,
        listed: bool,
    ) -> Option<(Span, usize)> {
        let word = self.toks[i];
        // refine 就地压缩，前一个原始记号一定还没被覆盖
        if self.toks[i - 1].kind != Kind::Num || !self.toks[i - 1].unit.is_empty() {
            return None;
        }
        let mut span = word.span;
        let mut used = 1;
        if matches!(span.of(text), "deg" | "°") {
            if let Some(next) = self.toks.get(i + 1).filter(|n| n.kind == Kind::Word) {
                if matches!(next.span.of(text), "C" | "F") {
                    span.end = next.span.end;
                    used = 2;
                }
            }
        }
        // `转/分`：中文单位被斜杠断成两个词
        if let [_, slash, per, ..] = self.toks[i..] {
            let whole = Span {
                start: span.start,
                end: per.span.end,
            };
            if slash.kind == Kind::Slash && per.kind == Kind::Word && is_unit(whole.of(text)) {
                (span, used) = (whole, 3);
            }
        }
        // `U i=100 V i=200`：又一个「词 + 开头那个键」，不是单位
        let next = self.toks.get(i + used).map(|t| t.span.of(text));
        let repeats = kind_at(&self.toks, i + used + 1) == Some(Kind::Kv)
            && kind_at(&self.toks, 2) == Some(Kind::Kv)
            && self.toks[0].kind == Kind::Word
            && next == Some(self.toks[1].span.of(text));
        let position_ok = match self.toks.get(i + used).map(|t| t.kind) {
            Some(Kind::Kv) => false,
            _ if repeats => false,
            // `T 25.3 H 48.2 %`：以单词开头的段里，数前面的词总是名字
            // 而 `CH1: 12.05 V 1.50 A` 里每个数都带单位：冒号后面是一串读数
            Some(Kind::Num) => {
                let unit = |t: &Tok| t.kind == Kind::Word && is_detached_unit(t.span.of(text));
                let own = !self.toks[i + used].unit.is_empty()
                    || (self.toks.get(i + used + 1).is_some_and(unit)
                        && kind_at(&self.toks, i + used + 2) != Some(Kind::Kv));
                starts_with_num || (listed && own && !matches!(span.of(text), "H" | "T" | "F"))
            }
            _ => true,
        };
        // `5.2 in` 收尾的是英寸；`7.00 pH` 后面没有数
        let after = kind_at(&self.toks, i + 1);
        let last = match span.of(text) {
            "in" => after.is_none(),
            "pH" => match after {
                Some(Kind::Num | Kind::Missing | Kind::Kv) => false,
                Some(Kind::Word) => !next.is_some_and(is_reading_word), // `1.95V pH value: 7.0`
                _ => true,
            },
            _ => false,
        };
        (position_ok && word.unit.is_empty() && (last || is_detached_unit(span.of(text))))
            .then_some((span, used))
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

    // ── 纯数值行 ──

    fn bare(&mut self, text: &str) -> Shape {
        if self.numbered_pairs(text) {
            return self.finish(Shape::Keyed);
        }
        let none = Span::default();
        // 连着的分隔符之间是空单元格；要等后面再出现一格才知道不是行尾多打的
        let (mut filled, mut blanks, mut skipped) = (false, 0, 0);
        for i in 0..self.toks.len() {
            let t = self.toks[i];
            match t.kind {
                Kind::Hard => {
                    blanks += usize::from(!filled);
                    filled = false;
                }
                // 行首的 `ERR,25,48` 也可能是状态字，和空单元格一样看列数定
                Kind::Word
                    if self.fields.is_empty()
                        && blanks + skipped == 0
                        && !(self.tagged && is_absent(t.span.of(text))) =>
                {
                    skipped = 1;
                }
                Kind::Num | Kind::Word | Kind::Missing => {
                    if self.fields.is_empty() {
                        self.lead = blanks.max(skipped);
                    } else {
                        for _ in 0..blanks {
                            let sub = self.fields.len() as u16;
                            self.fields.push(Field {
                                sub,
                                ..Field::blank()
                            });
                        }
                    }
                    blanks = 0;
                    filled = true;
                    let mut cell = t;
                    if t.kind != Kind::Num {
                        cell.value = f64::NAN;
                        cell.unit = none;
                    }
                    self.push_field(none, none, self.fields.len(), cell, none);
                    self.share_unit(i);
                }
                _ => {}
            }
        }
        let hard = self.toks.iter().any(|t| t.kind == Kind::Hard);
        self.tail = if !filled && (hard || skipped > 0) {
            blanks + 1
        } else {
            usize::from(
                !hard && self.toks.iter().any(|t| t.tabs > 0) && text[self.end..].contains('\t'),
            )
        };
        Shape::Bare
    }

    /// `985/1000 rpm`：单位对斜杠两边都有效
    fn share_unit(&mut self, i: usize) {
        let n = self.fields.len();
        if i >= 1 && n >= 2 && self.toks[i - 1].kind == Kind::Slash {
            let unit = self.fields[n - 1].unit;
            if self.fields[n - 2].unit.is_empty() {
                self.fields[n - 2].unit = unit;
            }
        }
    }

    /// `1: 25.3, 2: 26.1`：编号从 0 或 1 起连续，才当名字，否则冒号只是列分隔
    fn numbered_pairs(&mut self, text: &str) -> bool {
        let toks: Vec<Tok> = self
            .toks
            .iter()
            .filter(|t| !matches!(t.kind, Kind::Hard))
            .copied()
            .collect();
        if toks.len() < 6 || !toks.len().is_multiple_of(3) {
            return false;
        }
        let first = toks[0].value;
        let ok = (first == 0.0 || first == 1.0)
            && toks.chunks(3).enumerate().all(|(i, g)| {
                g[0].kind == Kind::Num
                    && g[0].flag
                    && g[0].value == first + i as f64
                    && g[1].kind == Kind::Kv
                    && g[2].kind == Kind::Num
            });
        if ok {
            for g in toks.chunks(3) {
                debug_assert!(!g[0].span.of(text).is_empty());
                self.push_field(Span::default(), g[0].span, 0, g[2], Span::default());
            }
        }
        ok
    }

    // ── 表头 / 粘连 ──

    /// 只有单词的行。返回 None 表示其中有空缺的键值对，交给键值归约处理。
    fn header(&mut self, text: &str) -> Option<Shape> {
        let has = |k: Kind| self.toks.iter().any(|t| t.kind == k);
        let tabs = self.toks.iter().skip(1).any(|t| t.tabs > 0);
        let (hard, kv) = (has(Kind::Hard), has(Kind::Kv));
        if kv {
            // 冒号表头 `target:actual:err`：每个冒号两侧都是单词
            let words = self.toks.len().div_ceil(2);
            let alternate = self.toks.iter().enumerate().all(|(i, t)| match i % 2 {
                0 => t.kind == Kind::Word && !(t.gap && i > 0),
                _ => t.kind == Kind::Kv && t.flag && !t.gap,
            });
            if !alternate || self.toks.len() != 2 * words - 1 {
                return None;
            }
        }
        let mut open = false;
        for t in &self.toks {
            if t.kind != Kind::Word {
                open = false;
                continue;
            }
            let split = !open || (!hard && !kv && (t.tabs > 0 || !tabs));
            if split {
                self.heads.push((t.span, t.unit));
            } else if let Some(last) = self.heads.last_mut() {
                last.0.end = t.span.end;
                last.1 = t.unit;
            }
            open = true;
        }
        self.glued(text);
        Some(match (self.fields.is_empty(), self.heads.len()) {
            (false, _) => Shape::Glued,
            (true, 2..) => Shape::Header,
            _ => Shape::Rejected(Reason::NoNumber),
        })
    }

    /// 整行都是粘连写法时填好 `fields`
    fn glued(&mut self, text: &str) {
        if let [(word, _)] = self.heads[..] {
            if let Some(parts) = split_chain(text, word) {
                for (name, value, unit) in parts {
                    let sub = self.seen(text, Span::default(), name) as u16;
                    self.fields.push(Field {
                        name,
                        sub,
                        value,
                        unit,
                        ..Field::blank().present()
                    });
                }
                return;
            }
        }
        let mut integers = true;
        for &(span, _) in &self.heads {
            let Some((name, value, unit)) = split_glued(text, span) else {
                self.fields.clear();
                return;
            };
            integers &= unit.is_empty()
                && text.as_bytes()[name.end as usize..span.end as usize]
                    .iter()
                    .all(u8::is_ascii_digit);
            self.fields.push(Field {
                name,
                value,
                unit,
                ..Field::blank().present()
            });
        }
        let first = self.fields[0].name.of(text);
        let same = self.fields.iter().all(|f| f.name.of(text) == first);
        // `CH1,CH2` 是表头，单独一个 `Task1` 是标识符：没有小数点 / 符号 / 单位就不拆
        if integers && same && (self.fields.len() > 1 || !self.explicit) {
            self.fields.clear();
            return;
        }
        for i in 1..self.fields.len() {
            let (name, before) = (self.fields[i].name.of(text), &self.fields[..i]);
            self.fields[i].sub = before.iter().filter(|f| f.name.of(text) == name).count() as u16;
        }
    }

    // ── 无 `=` `:` 的写法 ──

    /// `speed 100 cur 2.5`、`ADC 1 2 3`、`speed,100,cur,2.5`、`RUN,1,2.5`。
    /// 形状必须严丝合缝，多出一个词就当散文。
    fn weak(&mut self, text: &str, scope: Span) -> Option<Shape> {
        let kept = |t: &&Tok| !matches!(t.kind, Kind::Open | Kind::Close | Kind::Slash);
        let mut toks = Vec::with_capacity(self.toks.len());
        // `[1] | err 21.9 | u 53.2`：行首剩下的分隔符
        let edge = self.toks.iter().take_while(|t| t.kind == Kind::Hard);
        toks.extend(self.toks[edge.count()..].iter().filter(kept));
        if toks.is_empty() {
            return None;
        }
        mark_missing(text, &mut toks);
        // `1000 iq 0.5 id 0.1`：行首的整数是 tick
        if toks[0].kind == Kind::Num && toks[0].flag {
            let skip = 1 + usize::from(toks.get(1).is_some_and(|t| t.kind == Kind::Hard));
            let pairs = toks[skip..].iter().filter(|t| t.kind == Kind::Num).count();
            let ok = pairs >= 2 && self.weak_pairs(text, scope, &toks[skip..]);
            return ok.then_some(Shape::Keyed);
        }
        let kind = |i: usize| toks.get(i).map(|t| t.kind);
        let only_values = |from: usize| {
            toks[from..]
                .iter()
                .all(|t| matches!(t.kind, Kind::Num | Kind::Hard | Kind::Missing))
        };
        if kind(0) != Some(Kind::Word) {
            return None;
        }
        let first = toks[0].span.of(text);
        if is_stop_word(first) {
            // `in 3.3 out 5.0`：成对出现时 in 才是名字
            let paired = first == "in" && toks.iter().any(|t| t.span.of(text) == "out");
            return (paired && self.weak_pairs(text, scope, &toks)).then_some(Shape::Keyed);
        }
        let values = toks.iter().filter(|t| t.kind == Kind::Num).count();
        if kind(1) == Some(Kind::Num)
            && only_values(1)
            && values >= 2
            && scope.is_empty()
            && is_condition(first)
        {
            self.toks.remove(0); // `RUN 1 2.5`：状态字不是名字
            return Some(self.bare(text));
        }
        // 名字后面一串裸数
        if kind(1) == Some(Kind::Num) && only_values(1) {
            self.push_run(text, scope, toks[0]);
            return Some(Shape::Keyed);
        }
        if kind(1) == Some(Kind::Hard) {
            // `Vbus,24.1,V`：第三格是单位
            let unit = |t: &Tok| t.kind == Kind::Word && is_unit(t.span.of(text));
            let triples = toks.len() % 6 == 5
                && !is_state_word(first)
                && toks.chunks(6).all(|g| {
                    g[0].kind == Kind::Word
                        && g[1].kind == Kind::Hard
                        && g[2].kind == Kind::Num
                        && g[3].kind == Kind::Hard
                        && unit(&g[4])
                });
            if triples {
                for g in toks.chunks(6) {
                    let sub = self.seen(text, scope, g[0].span);
                    self.push_field(scope, g[0].span, sub, g[2], g[4].span);
                }
                return Some(Shape::Keyed);
            }
            // 逗号隔开的 名,值,名,值
            let pairs = toks.len() >= 3
                && toks.iter().enumerate().all(|(i, t)| match i % 4 {
                    0 => t.kind == Kind::Word,
                    2 => {
                        matches!(t.kind, Kind::Num | Kind::Missing)
                            || (t.kind == Kind::Word && is_missing_word(t.span.of(text)))
                    }
                    _ => t.kind == Kind::Hard,
                })
                && matches!(toks.len() % 4, 3 | 0);
            if pairs {
                for g in toks.chunks(4) {
                    let sub = self.seen(text, scope, g[0].span);
                    if g[2].kind == Kind::Num {
                        self.push_field(scope, g[0].span, sub, g[2], g[0].unit);
                    } else {
                        self.push_gap(scope, g[0].span, sub, true);
                    }
                }
                return Some(Shape::Keyed);
            }
        }
        let mut ok = self.weak_pairs(text, scope, &toks);
        if !ok {
            // `Acc 1 2 3 | Gyr 4 5 6`：两组之间的分隔符
            for i in (1..toks.len() - 1).rev() {
                let (a, b) = (toks[i - 1].kind, toks[i + 1].kind);
                if toks[i].kind == Kind::Hard && a == Kind::Num && b == Kind::Word {
                    toks.remove(i);
                }
            }
            ok = self.weak_groups(text, scope, &toks);
        }
        ok.then_some(Shape::Keyed)
    }

    /// `acc 0.1 0.2 9.8 gyr 1 2 3`：至少两组，每组一个名字带若干个值。
    /// 有的组只有一个值时（`acc 0.1 0.2 9.8 temp 25`），多值的那组要有小数点或单位才算数据
    fn weak_groups(&mut self, text: &str, scope: Span, toks: &[Tok]) -> bool {
        let words = |t: &&Tok| t.kind == Kind::Word;
        let clean = toks
            .windows(3)
            .all(|w| w[0].kind != Kind::Word || w[1..].iter().all(|t| t.kind == Kind::Num))
            && toks[toks.len() - 2..].iter().all(|t| t.kind == Kind::Num);
        let uneven = || {
            toks.windows(2)
                .all(|w| w[0].kind != Kind::Word || w[1].kind == Kind::Num)
                && toks[toks.len() - 1].kind == Kind::Num
                && toks
                    .windows(2)
                    .filter(|w| w[0].kind == Kind::Num && w[1].kind == Kind::Num)
                    .any(|w| !w[0].flag && !w[1].flag)
        };
        let ok = (clean || uneven())
            && toks.iter().filter(words).count() >= 2
            && toks
                .iter()
                .all(|t| matches!(t.kind, Kind::Word | Kind::Num))
            && !toks
                .iter()
                .filter(words)
                .any(|t| is_stop_word(t.span.of(text)) || is_state_word(t.span.of(text)));
        let mut name = toks[0];
        for t in toks.iter().filter(|_| ok) {
            if t.kind == Kind::Word {
                name = *t;
            } else {
                let sub = self.seen(text, scope, name.span);
                self.push_field(scope, name.span, sub, *t, name.unit);
            }
        }
        ok
    }

    fn push_run(&mut self, text: &str, scope: Span, name: Tok) {
        let base = self.seen(text, scope, name.span);
        let mut sub = base;
        for i in 0..self.toks.len() {
            let t = self.toks[i];
            match t.kind {
                Kind::Num => {
                    self.push_field(scope, name.span, sub, t, name.unit);
                    self.share_unit(i);
                }
                Kind::Missing => self.push_gap(scope, name.span, sub, false),
                _ => continue,
            }
            sub += 1;
        }
    }

    /// `(名 值 [单位])+`；名字只能是一个词，除非用逗号分段且每段恰好一对
    fn weak_pairs(&mut self, text: &str, mut scope: Span, toks: &[Tok]) -> bool {
        let kind = |i: usize| toks.get(i).map(|t| t.kind);
        // `Temperature value 25.3 ℃`：整行只有一个带单位的数，几个词都是名字
        let sole = toks
            .last()
            .is_some_and(|t| t.kind == Kind::Num && !t.unit.is_empty());
        let split = toks.iter().any(|t| t.kind == Kind::Hard);
        let hard = sole || split;
        let mut i = 0;
        // `Motor 1 speed 100`
        if kind(1) == Some(Kind::Word) && kind(2) == Some(Kind::Num) {
            let first = toks[0].span.of(text);
            // `CPU0 load 12.5, CPU1 load 30.1`：后面还有别的设备，名字各自留全
            let several = || {
                let mut rest = toks[3..].iter().filter(|t| t.kind == Kind::Word);
                rest.any(|t| is_instance(t.span.of(text)))
            };
            if is_numbered_state(first) {
                i = 1;
            } else if is_instance(first) && !(hard && several()) {
                scope = toks[0].span;
                i = 1;
            }
        }
        while i < toks.len() {
            if toks[i].kind == Kind::Hard {
                i += 1;
                continue;
            }
            let start = i;
            while kind(i) == Some(Kind::Word) {
                i += 1;
            }
            let words = i - start;
            // `spd 100 | vbus 20 V | RUN`
            let word = toks[start].span.of(text);
            // `TIME | CH 1 | CH 2` 是表头：第一格是大写的词时，要看得出有读数
            let caps = || {
                word.len() > 1
                    && word.bytes().all(|c| c.is_ascii_uppercase() || c == b'_')
                    && (start > 0 || toks.iter().any(|t| t.kind == Kind::Num && !t.flag))
            };
            if words == 1
                && (start == 0 || toks[start - 1].kind == Kind::Hard)
                && matches!(kind(i), None | Some(Kind::Hard))
                && (caps() || is_state_word(word))
            {
                continue;
            }
            // `speed 100 rpm dir CW`、`Temp 27.1C WARN`：末尾是状态，不是读数；`Test 5 OK` 却是一句话
            let last = toks[i - usize::from(words > 0)].span.of(text);
            let ended = (1..=2).contains(&words) && start > 0 && kind(i).is_none();
            if ended
                && (!toks[start - 1].unit.is_empty() || (words == 1 && self.fields.len() >= 2))
                && !is_stop_word(word)
                && (is_state_word(last) || (last.is_ascii() && is_shouted(last)))
            {
                continue;
            }
            let bounded = (start == 0 || toks[start - 1].kind == Kind::Hard)
                && matches!(kind(i + 1), None | Some(Kind::Hard));
            let ok = matches!(kind(i), Some(Kind::Num | Kind::Missing))
                && !matches!(kind(i + 1), Some(Kind::Num))
                && (words == 1 || (hard && bounded && (2..=4).contains(&words)))
                && (words == 1 || split || is_plain_name(text, &toks[start..i]))
                && !toks[start..i].iter().any(|t| {
                    let w = t.span.of(text);
                    is_stop_word(w) && !(w == "in" && start == 0 && words == 1)
                });
            if !ok {
                self.fields.clear();
                self.gaps.clear();
                return false;
            }
            let last = toks[i - 1];
            let name = Span {
                start: toks[start].span.start,
                end: last.span.end,
            };
            let sub = self.seen(text, scope, name);
            if toks[i].kind == Kind::Num {
                self.push_field(scope, name, sub, toks[i], last.unit);
            } else {
                self.push_gap(scope, name, sub, true);
            }
            i += 1;
        }
        !self.fields.is_empty() || !self.gaps.is_empty()
    }

    /// 手选分隔符的兜底：逐段解释，任何一段没有值就是坏行
    fn segments(&mut self, text: &str) -> bool {
        self.fields.clear();
        let mut from = 0;
        for i in 0..=self.toks.len() {
            if i < self.toks.len() && self.toks[i].kind != Kind::Hard {
                continue;
            }
            if from < i && !self.segment(text, from, i) {
                return false;
            }
            from = i + 1;
        }
        true
    }

    fn segment(&mut self, text: &str, from: usize, to: usize) -> bool {
        let words = self.toks[from..to]
            .iter()
            .take_while(|t| t.kind == Kind::Word)
            .count();
        let values = &self.toks[from + words..to];
        let bad = |t: &Tok| matches!(t.kind, Kind::Word | Kind::Text | Kind::Kv | Kind::Missing);
        if words > 4 || values.iter().any(bad) {
            return false;
        }
        if values.is_empty() {
            return words == 1 && self.push_glued(text, from);
        }
        let name = match words {
            0 => Span::default(),
            _ => Span {
                start: self.toks[from].span.start,
                end: self.toks[from + words - 1].span.end,
            },
        };
        let unit = if words > 0 {
            self.toks[from + words - 1].unit
        } else {
            Span::default()
        };
        for i in from + words..to {
            let t = self.toks[i];
            if t.kind == Kind::Num {
                let sub = if words == 0 {
                    self.fields.len()
                } else {
                    self.seen(text, Span::default(), name)
                };
                self.push_field(Span::default(), name, sub, t, unit);
                self.share_unit(i);
            }
        }
        true
    }

    fn push_glued(&mut self, text: &str, i: usize) -> bool {
        let Some((name, value, unit)) = split_glued(text, self.toks[i].span) else {
            return false;
        };
        let sub = self.seen(text, Span::default(), name) as u16;
        self.fields.push(Field {
            name,
            sub,
            value,
            unit,
            ..Field::blank().present()
        });
        true
    }

    // ── 键值对 ──

    fn keyed(&mut self, text: &str, mut tag: Span) {
        let mut st = KeyedState {
            scope: tag,
            ..Default::default()
        };
        let mut i = 0;
        while i < self.toks.len() {
            let t = self.toks[i];
            match t.kind {
                Kind::Word => {
                    let lone = self.explicit && self.is_lone_segment(i);
                    if lone && self.push_glued(text, i) {
                        st.cur = None;
                    } else {
                        if st.words.is_none() && !st.device.is_empty() {
                            st.scope = std::mem::take(&mut st.device);
                        }
                        st.phrases |= st.words.is_some();
                        st.words = Some((st.words.map_or(i, |w| w.0), i));
                    }
                }
                Kind::Num => self.keyed_number(text, &mut st, i),
                Kind::Kv if st.words.is_some() => match self.after_kv(text, i) {
                    AfterKv::Value => self.device_label(text, &mut tag, &mut st, i, true),
                    AfterKv::Scope => {
                        let (a, b) = st.words.take().expect("checked");
                        st.scope = self.name_span(a, b);
                        st.cur = None;
                        if a == 0 {
                            self.learned |= self.note_group(text, st.scope, 1) == 3;
                        }
                        st.phrases = true;
                    }
                    AfterKv::Empty => {
                        self.empties += 1;
                        self.gap_value(text, &mut st);
                    }
                    AfterKv::Missing(next) => {
                        self.device_label(text, &mut tag, &mut st, i, false);
                        self.gap_value(text, &mut st);
                        i = next;
                        continue;
                    }
                    AfterKv::TextValue(next) => {
                        let (key, value) = (self.toks[i - 1].span, self.toks[next - 1].span);
                        if is_hex_word(value.of(text)) {
                            self.note_hex(text, key, None);
                        }
                        self.device_label(text, &mut tag, &mut st, i, false);
                        let first = st.words.filter(|w| w.0 == 0 && tag.is_empty());
                        self.drop_words(&mut st);
                        if let Some((a, b)) = first {
                            let name = self.name_span(a, b);
                            if self.note_group(text, name, 2) & 1 == 1 {
                                st.scope = name;
                            }
                        }
                        i = next;
                        continue;
                    }
                },
                Kind::Hard => {
                    if st.words.is_some() && !self.gap_in_run(text, &mut st, i) {
                        self.drop_words(&mut st);
                    }
                    // `acc: 1,,3`：空的那格仍占一个下标
                    let next = self.toks.get(i + 1).map(|t| t.kind);
                    if matches!(next, None | Some(Kind::Hard)) {
                        self.gap_at(&mut st);
                    }
                    // `app: 1 | 2 | 3` 仍是同一个名字的一串数
                    // `Orient: x= 0 | y= 1 | z= 2` 仍是同一个组的几个轴
                    let axis = self
                        .toks
                        .get(i + 1)
                        .filter(|_| kind_at(&self.toks, i + 2) == Some(Kind::Kv));
                    let axis = axis.is_some_and(|t| t.span.end - t.span.start == 1);
                    if t.flag && next != Some(Kind::Num) {
                        st.scope = if axis { st.scope } else { tag };
                        st.cur = None;
                    }
                }
                Kind::Text => self.drop_words(&mut st),
                Kind::Missing if st.cur.is_some() && st.words.is_none() => self.gap_at(&mut st),
                Kind::Missing => self.drop_words(&mut st),
                Kind::Open => self.open_group(&mut st, tag, i),
                Kind::Close => {
                    // 名字不跨括号：`Quaternion(w=…)`、`(left) speed=…`
                    if st.words.is_some() && !self.gap_in_run(text, &mut st, i) {
                        self.drop_words(&mut st);
                    }
                    if st.group {
                        st.scope = tag;
                        st.cur = None;
                        st.group = false;
                    }
                }
                Kind::Kv | Kind::Slash => {}
            }
            i += 1;
        }
        if st.words.is_some() {
            self.gap_in_run(text, &mut st, self.toks.len());
        }
        self.complete &= st.words.is_none();
        self.apply_lead(text, &st);
        if st.phrases {
            self.drop_states(text, tag);
        }
    }

    /// 记下冒号前的词当过什么；返回它现在当过的全部，不是刚变成的不重复报
    fn note_group(&mut self, text: &str, name: Span, role: u8) -> u8 {
        let id = hash(name.of(text));
        if let Some(g) = self.groups.iter_mut().find(|g| g.0 == id) {
            let known = g.1;
            g.1 |= role;
            return if role == 1 && known & 1 == 1 { 1 } else { g.1 };
        }
        if self.groups.len() < 64 {
            self.groups.push((id, role));
        }
        role
    }

    /// `id` 有没有过凭据，`now` = 这一行就有。同一种写法不能因为这次的值而换个解释
    fn proven(&mut self, id: u64, now: bool) -> bool {
        let Some(p) = self.proofs.iter_mut().find(|p| p.0 == id) else {
            if self.proofs.len() < 64 {
                self.proofs.push((id, now));
            }
            return now;
        };
        self.learned |= now && !p.1;
        p.1 |= now;
        p.1
    }

    /// 状态字不进名字：`RUN: v=5`、`motor RUN: v=5`、`RUN speed=5`。
    /// 去掉以后同一行里有两个量分不清时（`HIGH limit: 30 LOW limit: 10`），它是量名的一部分，整行照旧
    fn drop_states(&mut self, text: &str, tag: Span) {
        let clean = |f: &Field| {
            let group = match f.scope == tag {
                true => tag,
                false => trim_states(text, f.scope).or(tag),
            };
            (group, skip_states(text, f.name))
        };
        let gaps = self.gaps.iter().map(|(g, _)| g);
        let all: Vec<&Field> = self.fields.iter().chain(gaps).collect();
        if all.iter().all(|f| clean(f) == (f.scope, f.name)) {
            return;
        }
        let key = |(scope, name): (Span, Span)| (scope.of(text), name.of(text));
        let merged = |a: &Field, b: &Field| {
            a.sub == b.sub
                && key(clean(a)) == key(clean(b))
                && key((a.scope, a.name)) != key((b.scope, b.name))
        };
        if (1..all.len()).any(|i| all[..i].iter().any(|f| merged(f, all[i]))) {
            return;
        }
        let gaps = self.gaps.iter_mut().map(|(g, _)| g);
        for f in self.fields.iter_mut().chain(gaps) {
            (f.scope, f.name) = clean(f);
        }
    }

    /// `M1: RUN, rpm=11`：冒号前是设备，后面是它的状态；但也可能是 `Heater1: OFF, temp=25`。
    /// 单看一行分不清，只当来源标签上报；与 `M2: …` 轮换得到印证以后，才作后面各键的组名。
    /// `SW1: ON, SW2: OFF, temp=25`：同一行里还有带编号的同类，是各自的量；后面是数的也是量。
    fn device_label(
        &mut self,
        text: &str,
        tag: &mut Span,
        st: &mut KeyedState,
        kv: usize,
        number: bool,
    ) {
        if st.words.is_none_or(|w| w.0 != 0) || !tag.is_empty() || !self.toks[kv].flag {
            return;
        }
        let label = self.name_span(0, kv - 1);
        let name = label.of(text);
        if !is_instance(name) {
            return;
        }
        fn stem(s: &str) -> &str {
            s.trim_end_matches(|c: char| c.is_ascii_digit())
        }
        let id = hash(name);
        if number && self.quantities.len() < 64 && !self.quantities.contains(&id) {
            self.quantities.push(id);
        }
        if self.quantities.contains(&id) && !self.scoped.has(name) {
            return;
        }
        let key = |w: &[Tok]| w[1].kind == Kind::Kv && stem(w[0].span.of(text)) == stem(name);
        if !self.toks[kv + 1..].windows(2).any(key) {
            *tag = self.settle(text, *tag, label, TagKind::Word);
            st.device = *tag;
        }
    }

    /// `Quaternion(w=0.99, x=…)`、`pid{kp=1}`：括号前的词是组名
    fn open_group(&mut self, st: &mut KeyedState, tag: Span, i: usize) {
        let Some((a, b)) = st.words else {
            return;
        };
        let kind = |i: usize| self.toks.get(i).map(|t| t.kind);
        if kind(i + 1) == Some(Kind::Num) {
            return; // `pos (12.5, -3.2)`
        }
        let named = kind(i + 1) == Some(Kind::Word) && kind(i + 2) == Some(Kind::Kv);
        self.drop_words(st);
        if named {
            st.scope = if tag.is_empty() {
                self.name_span(a, b)
            } else {
                tag
            };
            st.group = true;
            self.complete = true;
        }
    }

    /// `x=`、`temp=ERR`、`temp: --`：名字在、读数没有
    fn gap_value(&mut self, text: &str, st: &mut KeyedState) {
        let (a, b) = st.words.take().expect("checked by caller");
        let name = self.name_span(a, b);
        if b > a {
            self.note_lead(text, st, a, b);
        }
        st.sub = self.seen(text, st.scope, name) + 1;
        self.push_gap(st.scope, name, st.sub - 1, true);
        st.cur = Some((name, self.toks[b].unit));
        self.complete = false;
    }

    /// 一串值中间缺了一个
    fn gap_at(&mut self, st: &mut KeyedState) {
        if let Some((name, _)) = st.cur {
            self.settle_gap(st);
            self.push_gap(st.scope, name, st.sub, false);
            st.sub += 1;
        }
    }

    /// 同名的后面还有值：前一个断点只是其中一格，不是整个名字
    fn settle_gap(&mut self, st: &KeyedState) {
        if let (Some((name, _)), Some((g, whole))) = (st.cur, self.gaps.last_mut()) {
            *whole &= g.name != name;
        }
    }

    /// `acc: 1, ERR, 3` 里单占一格的 ERR
    fn gap_in_run(&mut self, text: &str, st: &mut KeyedState, end: usize) -> bool {
        let Some((a, b)) = st.words.filter(|_| st.cur.is_some()) else {
            return false;
        };
        let bounded = matches!(self.toks[a - 1].kind, Kind::Hard | Kind::Open);
        if a != b || !bounded || b + 1 != end || !is_missing_word(self.toks[a].span.of(text)) {
            return false;
        }
        st.words = None;
        self.gap_at(st);
        true
    }

    fn drop_words(&mut self, st: &mut KeyedState) {
        st.words = None;
        st.cur = None;
        self.complete = false;
    }

    fn name_span(&self, a: usize, b: usize) -> Span {
        // 超过四个词多半是句子，只留紧挨着的那个；但行首就是「一串词: 数」时那就是名字
        let kind = |i: usize| self.toks.get(i).map(|t| t.kind);
        let phrase = a == 0
            && b < 8
            && self.toks[b].span.end - self.toks[a].span.start <= 48
            && kind(b + 1) == Some(Kind::Kv)
            && kind(b + 2) == Some(Kind::Num);
        let first = if b - a >= 4 && !phrase { b } else { a };
        Span {
            start: self.toks[first].span.start,
            end: self.toks[b].span.end,
        }
    }

    fn keyed_number(&mut self, text: &str, st: &mut KeyedState, i: usize) {
        let t = self.toks[i];
        if let Some((a, b)) = st.words.take() {
            let strong = self.is_value_position(i);
            if !strong && !self.weak_pair_ok(text, a, b, i) {
                st.cur = None;
                self.complete = false;
                return;
            }
            if strong && self.is_hex_key(text, self.toks[b].span, t) {
                st.cur = None;
                self.complete = false;
                return;
            }
            let name = self.name_span(a, b);
            if strong && b > a {
                self.note_lead(text, st, a, b);
            }
            st.sub = self.seen(text, st.scope, name);
            st.cur = Some((name, self.toks[b].unit));
        }
        match st.cur {
            Some((name, unit)) => {
                self.settle_gap(st);
                self.push_field(st.scope, name, st.sub, t, unit);
                st.sub += 1;
                self.share_unit(i);
            }
            None if self.explicit && self.is_unnamed_column(i) => {
                let column = self.fields.len();
                self.push_field(Span::default(), Span::default(), column, t, Span::default());
            }
            None => self.complete = false,
        }
    }

    /// `stat=%04X`：印出来有时是 `12E2`、`3A`，有时恰好全是数字或带着「安培」，读出来必错。
    /// 这个键露过几次马脚之后就不再画
    fn is_hex_key(&mut self, text: &str, key: Span, value: Tok) -> bool {
        let unit = value.unit.of(text);
        let letter = match unit.len() {
            1 => "ABCF".find(unit),
            _ => None,
        };
        let number =
            &text[value.span.start as usize..value.unit.start.max(value.span.start) as usize];
        let glued = !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit());
        if letter.is_some() && glued {
            self.note_hex(text, key, letter);
        }
        if self.hexes.is_empty() {
            return false;
        }
        let id = hash(key.of(text));
        let Some(h) = self.hexes.iter_mut().find(|h| h.key == id) else {
            return false;
        };
        let hex = h.score >= 2 * HexKey::SIGN;
        h.score = h.score.saturating_sub(1);
        hex
    }

    /// `letter`：数后面紧跟的是第几个字母；没有 = 整个值就是十六进制的样子。
    /// 同一个键既是安培又是法拉才可疑，摄氏与华氏轮流打印的不算
    fn note_hex(&mut self, text: &str, key: Span, letter: Option<usize>) {
        const DEGREES: u8 = 0b1100;
        let id = hash(key.of(text));
        let i = self
            .hexes
            .iter()
            .position(|h| h.key == id)
            .unwrap_or_else(|| {
                self.hexes.truncate(63);
                self.hexes.push(HexKey {
                    key: id,
                    ..Default::default()
                });
                self.hexes.len() - 1
            });
        let h = &mut self.hexes[i];
        h.letters |= letter.map_or(0, |n| 1 << n);
        if letter.is_none() || (h.letters.count_ones() > 1 && h.letters != DEGREES) {
            h.score = (h.score + HexKey::SIGN).min(64);
        }
    }

    /// 手选分隔符时独占一段的裸数算一列；夹在文字里的数不算
    fn is_unnamed_column(&self, i: usize) -> bool {
        self.starts_segment(i) && self.toks.get(i + 1).is_none_or(|t| t.kind == Kind::Hard)
    }

    /// 数值是否紧跟在 `=` / `:` 之后（中间可隔括号）
    fn is_value_position(&self, i: usize) -> bool {
        self.toks[..i]
            .iter()
            .rev()
            .find(|t| t.kind != Kind::Open)
            .is_some_and(|t| t.kind == Kind::Kv)
    }

    /// 键值行里夹着的 `speed 100`：名字一个词，后面不能再拖着别的词（`lost 3 packets`）
    fn weak_pair_ok(&self, text: &str, a: usize, b: usize, i: usize) -> bool {
        let single = a == b || (self.explicit && b - a < 3 && self.starts_segment(a));
        let kind = |i: usize| self.toks.get(i).map(|t| t.kind);
        // `RTT: 1 min 10 avg 20 max`：数在前、词在后，一路看到这一串的末尾才知道
        let mut end = i + 1;
        while kind(end) == Some(Kind::Word) && kind(end + 1) == Some(Kind::Num) {
            end += 2;
        }
        let tail = match kind(end) {
            Some(Kind::Word) => {
                matches!(kind(end + 1), Some(Kind::Kv | Kind::Word))
                    || (end > i + 1 && is_state_word(self.toks[end].span.of(text)))
            }
            // `Dec 12 2023`：键值行里不认「一个词带一串数」
            Some(Kind::Text | Kind::Num | Kind::Missing) => false,
            _ => true,
        };
        single && tail && !is_stop_word(self.toks[b].span.of(text))
    }

    fn starts_segment(&self, i: usize) -> bool {
        i == 0 || self.toks[i - 1].kind == Kind::Hard
    }

    fn is_lone_segment(&self, i: usize) -> bool {
        self.starts_segment(i)
            && self.toks.get(i + 1).is_none_or(|t| t.kind == Kind::Hard)
            && self.toks.iter().any(|t| t.kind == Kind::Hard)
    }

    /// `=` / `:` 后面是什么
    fn after_kv(&self, text: &str, i: usize) -> AfterKv {
        let mut j = i + 1;
        while self.toks.get(j).is_some_and(|t| t.kind == Kind::Open) {
            j += 1;
        }
        match self.toks.get(j).map(|t| t.kind) {
            Some(Kind::Num) => return AfterKv::Value,
            Some(Kind::Missing) => return AfterKv::Missing(j + 1),
            Some(Kind::Text) => return AfterKv::TextValue(j + 1),
            Some(Kind::Word) => {}
            _ => return AfterKv::Empty,
        }
        let words = self.toks[j..]
            .iter()
            .take_while(|t| t.kind == Kind::Word)
            .count();
        let next = self.toks.get(j + words).map(|t| t.kind);
        // 后面紧跟键值符的那个词是下一个名字，不是这里的值
        let own = words - usize::from(next == Some(Kind::Kv));
        // `status: range valid<TAB>peak signal: 5`：隔着制表符或几个空格，前面的都是文本值
        let wide = |k: &usize| {
            let (a, b) = (self.toks[k - 1], self.toks[*k]);
            b.tabs > 0 || (b.span.start > a.span.end + 1 && a.unit.is_empty() && b.gap)
        };
        let wide = (j + 1..j + words)
            .find(wide)
            .filter(|_| next == Some(Kind::Kv));
        let own = wide.map_or(own, |k| k - j);
        let absent = |t: &Tok| is_missing_word(t.span.of(text));
        if let Some(n) = self.toks[j..j + own.min(3)].iter().position(absent) {
            let value = self.toks[j].span.of(text);
            let used = match next {
                // `Status: OK Error count: 3` 的 Error 是下一个名字的
                Some(Kind::Kv)
                    if is_state_word(value) || is_shouted(value) || value == "Connected" =>
                {
                    1
                }
                Some(Kind::Kv) if wide.is_none() => n + 1,
                _ => own,
            };
            return AfterKv::Missing(j + used);
        }
        if let Some(k) = wide {
            return AfterKv::TextValue(k);
        }
        // `Status: Not charging Vbat: 3.7`
        let not = self.toks[j].span.of(text).eq_ignore_ascii_case("not");
        if not && words > 2 && next == Some(Kind::Kv) {
            return AfterKv::TextValue(j + 2);
        }
        match (words, next) {
            // `M1: spd=…`；而 `Kp= Ki=0.05` 是没打印出来的浮点
            (1, Some(Kind::Kv)) if self.toks[i].flag => AfterKv::Scope,
            (1, Some(Kind::Kv)) => AfterKv::Empty,
            (1, Some(Kind::Num)) if self.toks[i].flag => AfterKv::Scope,
            // `state:RUN speed:100`：第一个词是文本值，其余是下一个名字
            (2.., Some(Kind::Kv)) if self.is_text_value(text, i, j) => AfterKv::TextValue(j + 1),
            // `PID: Max output: 100`：冒号前是组名，后面几个词都是名字
            (2.., Some(Kind::Kv)) => AfterKv::Scope,
            _ => AfterKv::TextValue(j + words),
        }
    }

    /// `state: RUN speed: 100` 与 `PID: Max output: 100` 的分界：第 j 个词是前一个键的文本值吗。
    /// 看不出来就当作名字的一部分——名字长一点无害，丢掉它会把两个量并成一个。
    fn is_text_value(&self, text: &str, kv: usize, j: usize) -> bool {
        let word = self.toks[j].span.of(text);
        let key = self.toks[kv - 1].span.of(text);
        let shouted = word.is_ascii() && !word.bytes().any(|c| c.is_ascii_lowercase());
        !self.toks[kv].flag
            || !self.toks[j].gap
            || shouted
            || is_state_word(word)
            || is_level_word(word)
            || names_state(key)
    }

    /// 行首第一个键前面多出来的词可能是组名：`imu ax:0.1 ay:0.2`、`M1 spd=1, cur=2`
    fn note_lead(&self, text: &str, st: &mut KeyedState, a: usize, b: usize) {
        if !self.fields.is_empty() || !st.scope.is_empty() || a != 0 {
            st.later_multi |= !self.fields.is_empty();
            return;
        }
        let word = self.toks[0].span.of(text);
        let tight = !self.toks[b + 1].gap && !self.toks.get(b + 2).is_some_and(|t| t.gap);
        let spaced = !self.toks.iter().any(|t| t.kind == Kind::Hard);
        let sure = is_instance(word);
        // `ADC1 CH0 raw=…`：标号可以有两级
        let labels = self.toks[1..b.max(1)]
            .iter()
            .map(|t| t.span.of(text))
            .take_while(|w| is_instance(w))
            .count();
        let name = if sure { (1 + labels, b) } else { (b, b) };
        let mut lead = match sure {
            true => self.name_span(0, labels),
            false => trim_states(text, self.name_span(0, b.max(1) - 1)),
        };
        let full = self.with_module(text, lead);
        let proven = !sure && self.scoped.has(full.of(text));
        if proven {
            lead = full;
        }
        // `Accel X: 1, Y: 2, Z: 3`：名字可能本来就带空格，先只当来源标签观察
        if sure || b - a <= 2 {
            st.lead = Some(Lead {
                scope: lead,
                name: self.name_span(name.0, name.1),
                sure: sure || proven,
                proven,
                tight: tight && spaced,
            });
        }
    }

    fn apply_lead(&mut self, text: &str, st: &KeyedState) {
        let Some(lead) = &st.lead else {
            return;
        };
        let gaps = self.gaps.iter().map(|(g, _)| g);
        let names = self.fields.iter().chain(gaps).map(|f| (f.name, f.missing));
        let names: Vec<(Span, bool)> = names.collect();
        let Some((first, _)) = names.iter().copied().min_by_key(|n| n.0.start) else {
            return;
        };
        let others = || names.iter().filter(|n| n.0 != first);
        // `Bus voltage=24 fault=NONE`：从来没有过数的键不算另一个量
        let mut several = false;
        for (name, missing) in others() {
            several |= self.proven(hash(name.of(text)), !missing);
        }
        let grouped = lead.sure
            || (several && !st.later_multi && {
                let key = hash(first.of(text));
                match self.leads.iter().find(|l| l.0 == key) {
                    Some(l) => l.1,
                    None => {
                        if self.leads.len() < 64 {
                            self.leads.push((key, lead.tight));
                        }
                        lead.tight
                    }
                }
            });
        // 上报行首的词，看它在后续各行里是否轮换
        let free = match self.kind {
            TagKind::None | TagKind::Module => true,
            TagKind::Number => is_long_number(self.tag.of(text)), // `[1041] motor[1] …`
            TagKind::Word => false,
        };
        let watched = free && !lead.scope.is_empty();
        if !lead.sure && several && watched {
            (self.tag, self.kind) = (self.with_module(text, lead.scope), TagKind::Word);
        }
        if !grouped {
            return;
        }
        let noun = lead.name.of(text);
        // 后面的键也是多个词，说明这台设备的名字本来就带空格
        if lead.proven && st.later_multi {
            return;
        }
        // `Motor 1 speed: 1500, Motor 2 speed: 900`：每个名字都自带设备号，不归第一台
        if lead.sure && others().any(|n| leads_with_instance(n.0.of(text))) {
            return;
        }
        let word = lead.scope.of(text);
        let alone = lead.sure || word.is_empty() || self.leads_alone(noun, word);
        let scope = if alone { lead.scope } else { Span::default() };
        for f in self
            .fields
            .iter_mut()
            .chain(self.gaps.iter_mut().map(|(g, _)| g))
        {
            if f.scope.is_empty() {
                f.scope = scope;
            }
            if f.name == first {
                f.name = lead.name;
            }
        }
        self.renumber(text);
    }

    /// `IMU ax=…` 的 IMU 是组名；同一个键又换了个词领着，那词就可能只是状态：组名从此去掉，
    /// 等它们轮换得像几个来源再说。
    fn leads_alone(&mut self, key: &str, word: &str) -> bool {
        let (key, word) = (hash(key), hash(word));
        let Some(led) = self.led.iter_mut().find(|l| l.key == key) else {
            if self.led.len() < 64 {
                self.led.push(Led { key, word });
            }
            return true;
        };
        if led.word != word && led.word != 0 {
            self.misled = Some(std::mem::take(&mut led.word));
        }
        led.word == word
    }

    // ── Teleplot ──

    /// `>name:value§unit|flags`、`>name:ts:v;ts:v`。不完全符合就返回 false 走通用语法。
    fn teleplot(&mut self, text: &str, body: Body, scope: Span) -> bool {
        let start = body.start + 1;
        let line = &text[start..body.end];
        let Some(colon) = line.find(':') else {
            return false;
        };
        let name = trim_span(text, Span::new(start, start + colon));
        if !name.of(text).chars().any(char::is_alphabetic)
            || name.of(text).contains([',', '=', ';'])
        {
            return false;
        }
        let mut from = start + colon + 1;
        let mut end = body.end;
        if let Some(bar) = text[from..end].rfind('|') {
            let flags = &text[from + bar + 1..end];
            if flags.contains(['t', 'x']) {
                return true; // 文本遥测 / XY：没有可画的时间序列
            }
            end = from + bar;
        }
        let mut unit = Span::default();
        if let Some(mark) = text[from..end].find('§') {
            unit = trim_span(text, Span::new(from + mark + '§'.len_utf8(), end));
            end = from + mark;
        }
        while from <= end {
            let stop = text[from..end].find(';').map_or(end, |n| from + n);
            // 只取最后一个冒号之后，前面必须是设备时间戳：
            // `>pitch:13.5,roll:-3.2` 是 Serial Plotter 的多变量写法
            let colon = text[from..stop].rfind(':');
            let stamp = colon.map_or("0", |n| text[from..from + n].trim());
            if !stamp.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
                self.fields.clear();
                return false;
            }
            let at = colon.map_or(from, |n| from + n + 1);
            let value = trim_span(text, Span::new(at, stop));
            if value.is_empty() && stop == end && !self.fields.is_empty() {
                break;
            }
            let hit = scan_number(text.as_bytes(), value.start as usize)
                .filter(|n| n.end == value.end as usize);
            let Some(n) = hit.filter(|_| self.fields.len() < self.limit()) else {
                self.fields.clear();
                return false;
            };
            self.fields.push(Field {
                scope,
                name,
                value: n.value,
                unit,
                ..Field::blank().present()
            });
            from = stop + 1;
        }
        !self.fields.is_empty()
    }

    // ── 单行 JSON ──

    /// `at`：左花括号的位置；它前面的词（`RX {…}`、`imu: {…}`）是组名或标签
    fn json(&mut self, text: &str, at: usize, body: Body, mut scope: Span) -> Shape {
        let lead = text[body.start..at].trim_end();
        let name = lead.trim_end_matches([':', '=']).trim_end();
        let name_span = Span::new(body.start, body.start + name.len());
        if is_condition(name) {
            // `RUN {…}`、`RUN: {…}`
        } else if name.len() < lead.len() {
            scope = scope.or(name_span);
        } else if !name.is_empty() {
            scope = self.settle(text, scope, name_span, TagKind::Word);
        }
        let line = &text[at..body.end];
        let mut walker = Json {
            b: line.as_bytes(),
            text: line,
            pos: 0,
            path: scope.of(text).to_string(),
            arena: std::mem::take(&mut self.arena),
            fields: std::mem::take(&mut self.fields),
            gaps: std::mem::take(&mut self.gaps),
            max: self.limit(),
        };
        let mut result = walker.object(0);
        while result.is_ok() && walker.peek() == b'{' {
            result = walker.object(0); // 几个对象连着打在一行
        }
        self.arena = walker.arena;
        self.fields = walker.fields;
        self.gaps = walker.gaps;
        match result {
            Ok(()) if !self.fields.is_empty() || !self.gaps.is_empty() => {
                self.immediate = self.fields.len() >= 2;
                Shape::Keyed
            }
            Ok(()) => Shape::Rejected(Reason::NoNumber),
            Err(reason) => {
                self.fields.clear();
                self.gaps.clear();
                Shape::Rejected(reason)
            }
        }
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

#[derive(Default)]
struct KeyedState {
    /// 行首的设备标号，从第二个键起作组名
    device: Span,
    /// 尚未确定归属的单词（记号下标区间，含两端）
    words: Option<(usize, usize)>,
    /// 当前名字及其括号单位
    cur: Option<(Span, Span)>,
    sub: usize,
    scope: Span,
    lead: Option<Lead>,
    later_multi: bool,
    /// 有组名或几个词的名字，里面可能夹着状态字
    phrases: bool,
    /// 在 `Name(…)` 的括号里，出括号时还原组名
    group: bool,
}

/// 行首第一个键前面多出来的词
struct Lead {
    scope: Span,
    /// 首字段去掉组名后的名字
    name: Span,
    /// 设备标号、状态字，或已确认在区分来源
    sure: bool,
    /// `imu ax:0.1 ay:0.2`：键值紧贴、只用空格分隔
    tight: bool,
    /// 已证实是来源，不只是本来就带空格的名字
    proven: bool,
}

/// 行首的词与它领着的第一个键
#[derive(Debug, Clone, Copy)]
struct Led {
    key: u64,
    /// 0 = 不止一个词领过它
    word: u64,
}

/// 值像没写 0x 的十六进制的键
#[derive(Debug, Clone, Copy, Default)]
struct HexKey {
    key: u64,
    /// 露一次马脚加 [`SIGN`](Self::SIGN)，每个读数减一：线路上偶尔坏一个字节不算
    score: u8,
    /// 紧跟在整数后面的 A、B、C、F 各见过没有
    letters: u8,
}

impl HexKey {
    const SIGN: u8 = 8;
}

/// `3C4`、`F8`：既有数字又有 A–F
fn is_hex_word(s: &str) -> bool {
    (2..=8).contains(&s.len())
        && s.bytes().all(|c| c.is_ascii_hexdigit())
        && s.bytes().any(|c| c.is_ascii_digit())
        && s.bytes().any(|c| c.is_ascii_alphabetic())
}

enum AfterKv {
    Value,
    Scope,
    Empty,
    /// `ERR`、`--`，从给定下标继续
    Missing(usize),
    /// 文本值，从给定下标继续
    TextValue(usize),
}

/// 值通常是文字的键：`state: RUN`、`mode: AUTO`
fn names_state(key: &str) -> bool {
    #[rustfmt::skip]
    const KEYS: [&str; 19] = [
        "state", "status", "mode", "dir", "direction", "name", "type", "cmd", "phase", "gait",
        "gear", "source", "event", "result", "状态", "模式", "方向", "类型", "名称",
    ];
    KEYS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

/// 几个词连着一个读数（`Temperature value 25.3 ℃`）能不能当名字：不能夹着状态（`Motor RUN 2.1 A`）
/// 或可能会变的数（`Block24 write time 25ms`）；`PM2.5`、`BMP280` 是型号
fn is_plain_name(text: &str, words: &[Tok]) -> bool {
    words.iter().enumerate().all(|(i, t)| {
        let w = t.span.of(text);
        let state = i > 0 && is_state_word(w) && (i + 1 == words.len() || is_shouted(w));
        let model = |c: u8| c.is_ascii_uppercase() || c.is_ascii_digit();
        let model = w.starts_with("PM")
            || (w.bytes().all(model) && w.bytes().take_while(u8::is_ascii_uppercase).count() > 1);
        !state && (model || w.starts_with('第') || !w.contains(|c: char| c.is_ascii_digit()))
    })
}

/// `Motor 2 speed`、`CPU1 load`：设备标号后面还有词
fn leads_with_instance(name: &str) -> bool {
    let Some((first, rest)) = name.split_once([' ', '\t']) else {
        return false;
    };
    is_instance(first)
        || (is_instance_word(first) && rest.trim_start().starts_with(|c: char| c.is_ascii_digit()))
}

/// 不可能是通道名的虚词：`from 0x2000`、`at 25`
fn is_stop_word(s: &str) -> bool {
    const WORDS: [&str; 24] = [
        "in", "at", "to", "from", "of", "is", "are", "was", "for", "with", "by", "on", "and", "or",
        "the", "a", "an", "than", "after", "before", "about", "took", "line", "version",
    ];
    s.len() <= 7 && WORDS.contains(&s)
}

/// 整行只有数字与冒号（`1000:985:15`）
fn is_colon_row(b: &[u8]) -> bool {
    let clock = |c: &u8| c.is_ascii_digit() || matches!(c, b':' | b'.' | b'-' | b'+' | b' ');
    b.first().is_some_and(clock) && b.contains(&b':') && b.iter().all(clock)
}

/// 已知的非数据行：NMEA 语句、ESP32 ROM 引导信息（每次复位都会重复出现，两次确认挡不住）
pub(super) fn is_noise(line: &str) -> bool {
    const BOOT: [&str; 11] = [
        "load:0x",
        "load 0x",
        "ho 0 tail ",
        "chksum 0x",
        "csum 0x",
        "rst:0x",
        "entry 0x",
        "configsip:",
        "clk_drv:",
        "ets ",
        "mode:DIO",
    ];
    let b = line.as_bytes();
    let nmea = b.len() > 7
        && matches!(b[0], b'$' | b'!' | b'G')
        && b.iter().take_while(|c| **c != b',').count() <= 7
        && b.iter()
            .skip(usize::from(b[0] != b'G'))
            .take(5)
            .all(u8::is_ascii_uppercase)
        && line.contains(',')
        && ["GP", "GN", "GL", "GA", "GB", "BD"]
            .iter()
            .any(|t| line.trim_start_matches(['$', '!']).starts_with(t));
    let boot = matches!(b.first(), Some(b'l' | b'h' | b'c' | b'r' | b'e' | b'm'))
        && BOOT.iter().any(|p| line.starts_with(p));
    nmea || boot || is_crash_dump(line)
}

/// 崩溃现场：双核各打一遍、反复重启时又重复出现，两次确认挡不住。
/// 寄存器要名字与「0x + 8 位」同时符合，`status=0x00000001` 是正常数据。
fn is_crash_dump(line: &str) -> bool {
    #[rustfmt::skip]
    const REGISTERS: [&str; 14] = [
        "PC", "PS", "LR", "SP", "PSR", "xPSR", "SAR", "EXCCAUSE", "EXCVADDR", "LBEG", "LEND",
        "LCOUNT", "MSP", "PSP",
    ];
    if !line.starts_with(|c: char| c.is_ascii_uppercase() || c == 'x') {
        return false;
    }
    if !line.contains("0x") {
        return ["Guru Meditation", "ELF file SHA256"]
            .iter()
            .any(|p| line.starts_with(p))
            || (line.starts_with("Core ") && line.contains("register dump"));
    }
    if line.starts_with("Backtrace:") {
        return true;
    }
    let mut rest = line;
    let mut found = false;
    while let Some((name, value)) = rest.split_once([':', '=']) {
        let name = name.trim();
        let general = name
            .strip_prefix(['A', 'R'])
            .is_some_and(|n| n.parse::<u8>().is_ok_and(|n| n <= 15));
        let hex = value.trim_start().strip_prefix("0x").unwrap_or("");
        let digits = hex.bytes().take_while(u8::is_ascii_hexdigit).count();
        if digits != 8 || !(general || REGISTERS.contains(&name)) {
            return false;
        }
        rest = hex[8..].trim_start_matches([' ', '\t', ',']);
        found = true;
    }
    found && rest.is_empty()
}

/// `01 03 00 0A 3C`、`RX: 01 03 00 0A 3C`：四个以上两位十六进制，且带前导 0 或字母；
/// 有标签时三个也算，但要有字母——`RTC: 12 05 09` 是数据
///
/// 返回转储之前的内容有多长：`ID=0x101 DLC=4 DATA=5A 3C 7F 1B` 前两个键照画，没有转储就是全长
pub(super) fn hex_dump(line: &str) -> usize {
    let pairs = |s: &str| {
        let (mut n, mut zero, mut letter) = (0, false, false);
        let all = s.split_ascii_whitespace().all(|t| {
            let t = t.as_bytes();
            n += 1;
            zero |= t[0] == b'0';
            letter |= t.iter().any(u8::is_ascii_alphabetic);
            t.len() == 2 && t.iter().all(u8::is_ascii_hexdigit)
        });
        (if all { n } else { 0 }, zero, letter)
    };
    let b = line.as_bytes();
    if b.len() < 8 || !b[b.len() - 2..].iter().all(u8::is_ascii_hexdigit) || b[b.len() - 3] != b' '
    {
        return line.len(); // 绝大多数行到此为止
    }
    if is_can_dump(line) {
        return 0;
    }
    let label = line.rfind([':', '=']).map_or(0, |n| n + 1);
    let (n, zero, letter) = pairs(&line[label..]);
    if (n >= 4 && (zero || letter)) || (label > 0 && n == 3 && letter) {
        let key = line[..label].trim_end_matches([':', '=', ' ']);
        return key.rfind([' ', '\t', ',']).map_or(0, |n| n + 1);
    }
    line.len()
}

/// `can0  180   [8]  2A 41 22 …`、`ID=0x180 [8] 21 41 …`：帧号、长度、恰好这么多个字节。
/// `adc [4] 12 34 56 71` 是数据：帧号要带数字，前面还要有接口名或 0x
fn is_can_dump(line: &str) -> bool {
    let Some((head, rest)) = line.split_once(" [") else {
        return false;
    };
    let Some((len, bytes)) = rest.split_once(']') else {
        return false;
    };
    let mut words = head.split([' ', '=', ':']).filter(|w| !w.is_empty()).rev();
    let id = words.next().unwrap_or("");
    let hex = id.trim_start_matches("0x");
    (hex.len() < id.len() || words.next().is_some())
        && (2..=8).contains(&hex.len())
        && hex.bytes().all(|c| c.is_ascii_hexdigit())
        && hex.bytes().any(|c| c.is_ascii_digit())
        && len.trim().parse() == Ok(bytes.split_whitespace().count())
        && bytes
            .split_whitespace()
            .all(|w| w.len() == 2 && w.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// 单行 JSON 的左花括号位置；前面最多带一个短标签（`RX {"a":1}`）
pub(super) fn json_start(line: &str) -> Option<usize> {
    let at = line.find('{')?;
    let opens = line[at + 1..].trim_start().starts_with(['"', '\'']);
    let lead = &line[..at];
    (opens && at <= 32 && !lead.contains([',', ';', '"', '[', '('])).then_some(at)
}

/// 单行 JSON 展平：`{"imu":{"ax":1},"adc":[1,2]}` → imu.ax、adc[0]、adc[1]。
/// 也接受 Python dict 的单引号与 True / None。截断的对象整行拒绝——最后一个数可能只剩半截。
struct Json<'a> {
    b: &'a [u8],
    text: &'a str,
    pos: usize,
    path: String,
    arena: String,
    fields: Vec<Field>,
    gaps: Vec<(Field, bool)>,
    max: usize,
}

type JsonResult = Result<(), Reason>;

impl Json<'_> {
    fn peek(&mut self) -> u8 {
        self.pos = skip_space(self.b, self.pos);
        self.b.get(self.pos).copied().unwrap_or(0)
    }

    fn string(&mut self) -> Result<Span, Reason> {
        let quote = self.peek();
        if !matches!(quote, b'"' | b'\'') {
            return Err(Reason::Malformed);
        }
        let start = self.pos + 1;
        let mut i = start;
        while let Some(&c) = self.b.get(i) {
            match c {
                b'\\' => i += 2,
                c if c == quote => {
                    self.pos = i + 1;
                    return Ok(Span::new(start, i));
                }
                _ => i += 1,
            }
        }
        Err(Reason::Malformed)
    }

    fn object(&mut self, depth: usize) -> JsonResult {
        self.pos = skip_space(self.b, self.pos) + 1;
        if self.peek() == b'}' {
            self.pos += 1;
            return Ok(());
        }
        loop {
            let key = self.string()?;
            if self.peek() != b':' {
                return Err(Reason::Malformed);
            }
            self.pos += 1;
            let keep = self.path.len();
            if keep > 0 {
                self.path.push('.');
            }
            self.path.push_str(key.of(self.text));
            self.value(depth, None)?;
            self.path.truncate(keep);
            if self.end_of(b'}')? {
                return Ok(());
            }
        }
    }

    /// 吃掉逗号或结束符；是结束符返回 true
    fn end_of(&mut self, close: u8) -> Result<bool, Reason> {
        let c = self.peek();
        self.pos += 1;
        if c == close {
            return Ok(true);
        }
        if c != b',' {
            return Err(Reason::Malformed);
        }
        if self.peek() == close {
            self.pos += 1;
            return Ok(true);
        }
        Ok(false)
    }

    fn array(&mut self, depth: usize) -> JsonResult {
        self.pos += 1;
        if self.peek() == b']' {
            self.pos += 1;
            return Ok(());
        }
        let name = self.name();
        for index in 0.. {
            if matches!(self.peek(), b'{' | b'[') {
                let keep = self.path.len();
                self.path.push_str(&format!("[{index}]"));
                self.value(depth, None)?;
                self.path.truncate(keep);
            } else {
                self.value(depth, Some((name, index)))?;
            }
            if self.end_of(b']')? {
                break;
            }
        }
        Ok(())
    }

    /// 把当前路径写进 arena
    fn name(&mut self) -> Span {
        let start = self.arena.len();
        self.arena.push_str(&self.path);
        Span::new(start, self.arena.len())
    }

    fn value(&mut self, depth: usize, slot: Option<(Span, usize)>) -> JsonResult {
        if depth >= 8 {
            return Err(Reason::Malformed);
        }
        match self.peek() {
            b'{' => return self.object(depth + 1),
            b'[' => return self.array(depth + 1),
            b'"' | b'\'' => {
                let word = self.string()?;
                // `"temp":"N/A"`：已知通道的断点
                if word.is_empty() || is_missing_word(word.of(self.text)) {
                    let (name, sub) = slot.unwrap_or_else(|| (self.name(), 0));
                    let gap = Field {
                        name,
                        sub: sub as u16,
                        ..Field::blank()
                    };
                    self.gaps.push((gap, slot.is_none()));
                    return Ok(());
                }
                // 有的库把数值也打成字符串：`"temp":"25.3"`；`"007"` 是编号
                let text = word.of(self.text);
                let digits = text.trim_start_matches(['-', '+']);
                let id = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
                match scan_number(text.as_bytes(), 0) {
                    Some(n) if n.end == text.len() && !id => return self.emit(n.value, slot),
                    _ => return Ok(()),
                }
            }
            _ => {}
        }
        let word = self.b[self.pos..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let value = match &self.b[self.pos..self.pos + word] {
            b"true" | b"false" | b"True" | b"False" => {
                self.pos += word;
                return Ok(());
            }
            b"null" | b"None" => {
                self.pos += word;
                f64::NAN
            }
            _ => {
                let n = scan_number(self.b, self.pos).ok_or(Reason::Malformed)?;
                self.pos = n.end;
                n.value
            }
        };
        self.emit(value, slot)
    }

    fn emit(&mut self, value: f64, slot: Option<(Span, usize)>) -> JsonResult {
        if self.fields.len() >= self.max {
            return Err(Reason::TooManyValues);
        }
        let (name, sub) = match slot {
            Some(s) => s,
            None => (self.name(), 0),
        };
        self.fields.push(Field {
            name,
            sub: sub as u16,
            value,
            ..Field::blank().present()
        });
        Ok(())
    }
}

/// `-----|-----`、`+---+---+`、`=======`
fn is_rule(text: &str) -> bool {
    let line = |c| {
        matches!(
            c,
            b'-' | b'=' | b'+' | b'|' | b'_' | b'*' | b':' | b' ' | b'\t'
        )
    };
    text.bytes().all(line) && text.contains(['-', '='])
}
