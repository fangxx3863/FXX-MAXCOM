//! 把正文切成可复用的记号序列，识别数值、词和缺测标记。

use super::{
    is_bank_word, is_counter_word, is_ident_byte, is_instance, is_instance_word, is_missing_word,
    is_numbered_state, is_state_word, is_unit, is_unit_symbol, numbered, scan_number, scan_opaque,
    scan_unit_run, skip_space, Span,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::plot) enum Kind {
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
pub(in crate::plot) struct Tok {
    pub(in crate::plot) kind: Kind,
    pub(in crate::plot) span: Span,
    /// Num：紧跟的单位；Word：括号里的单位 `speed(rpm)`
    pub(in crate::plot) unit: Span,
    pub(in crate::plot) value: f64,
    /// Num：可作序号的整数；Kv：是冒号；Hard：是 `|`
    pub(in crate::plot) flag: bool,
    /// Kv：是箭头 `->` `→`
    pub(super) arrow: bool,
    /// 前面有空白
    pub(in crate::plot) gap: bool,
    /// 前面的空白里有几个制表符
    pub(in crate::plot) tabs: u8,
}

pub(in crate::plot) struct Lexer<'a> {
    text: &'a str,
    b: &'a [u8],
    pos: usize,
    toks: &'a mut Vec<Tok>,
    pub(super) nums: usize,
    /// 整行都是数字和冒号：此时 `12:34:56` 是三列还是时钟由上层判断，这里不吞
    pub(super) colon_row: bool,
}

impl<'a> Lexer<'a> {
    pub(in crate::plot) fn new(
        text: &'a str,
        start: usize,
        end: usize,
        toks: &'a mut Vec<Tok>,
    ) -> Self {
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
    pub(in crate::plot) fn run(&mut self, max: usize) -> bool {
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

pub(in crate::plot) fn trim_span(text: &str, s: Span) -> Span {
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
pub(super) fn split_glued(text: &str, word: Span) -> Option<(Span, f64, Span)> {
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
pub(super) fn split_chain(text: &str, word: Span) -> Option<Vec<(Span, f64, Span)>> {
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
pub(in crate::plot) fn strip_counter(text: &str, toks: &mut Vec<Tok>, array: bool) -> Option<Span> {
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
pub(super) fn mark_missing(text: &str, toks: &mut [Tok]) {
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
