//! 按整行形状选择解析路径，处理表头、列对齐和分隔符。

use super::{
    hash, is_absent, is_colon_row, is_counter_word, is_instance, is_instance_word, is_level_word,
    is_missing_word, is_state_word, kind_at, numbered, scan_clock, scan_date, scan_number,
    strip_counter, Body, Field, Kind, Lexer, LineParser, Reason, Sep, Shape, Span, TagKind, Tok,
};

impl LineParser {
    pub(super) fn tokens(
        &mut self,
        text: &str,
        start: usize,
        body: Body,
        mut scope: Span,
    ) -> Shape {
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

    pub(super) fn finish(&mut self, shape: Shape) -> Shape {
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
}
