//! 合并分离的单位与编号，细化带下标或粘连的记号。

use super::{
    conversion, is_counter_word, is_detached_unit, is_instance_word, is_parameter_word, is_rated,
    is_reading_word, is_source_file, is_unit, keyed_from, kind_at, names_state, split_chain,
    split_glued, Kind, LineParser, Span, Tok,
};

impl LineParser {
    /// 把隔着空格的单位并进数值，把 `ch 1` 这类编号并进名字
    pub(super) fn refine(&mut self, text: &str) {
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
    pub(super) fn indexed(&mut self, scope: Span) -> bool {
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
}
