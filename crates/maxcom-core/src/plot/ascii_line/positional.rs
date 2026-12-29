//! 处理裸数行、没有显式赋值符的字段与手选分隔符。

use super::{
    is_absent, is_condition, is_instance, is_missing_word, is_numbered_state, is_plain_name,
    is_shouted, is_state_word, is_stop_word, is_unit, mark_missing, split_chain, split_glued,
    Field, Kind, LineParser, Reason, Shape, Span, Tok,
};

impl LineParser {
    // ── 纯数值行 ──

    pub(super) fn bare(&mut self, text: &str) -> Shape {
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
    pub(super) fn share_unit(&mut self, i: usize) {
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
    pub(super) fn header(&mut self, text: &str) -> Option<Shape> {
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
    pub(super) fn weak(&mut self, text: &str, scope: Span) -> Option<Shape> {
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
    pub(super) fn segments(&mut self, text: &str) -> bool {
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

    pub(super) fn push_glued(&mut self, text: &str, i: usize) -> bool {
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
}
