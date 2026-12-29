//! 带键的字段、组名和缺值归属。

use super::{
    hash, is_instance, is_instance_word, is_level_word, is_long_number, is_missing_word,
    is_shouted, is_state_word, kind_at, skip_states, trim_states, Field, Kind, LineParser, Span,
    TagKind, Tok,
};

impl LineParser {
    // ── 键值对 ──

    pub(super) fn keyed(&mut self, text: &str, mut tag: Span) {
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
    pub(super) fn proven(&mut self, id: u64, now: bool) -> bool {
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
    pub(super) fn note_hex(&mut self, text: &str, key: Span, letter: Option<usize>) {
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
pub(super) struct Led {
    key: u64,
    /// 0 = 不止一个词领过它
    word: u64,
}

/// 值像没写 0x 的十六进制的键
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct HexKey {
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
pub(super) fn is_hex_word(s: &str) -> bool {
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
pub(super) fn names_state(key: &str) -> bool {
    #[rustfmt::skip]
    const KEYS: [&str; 19] = [
        "state", "status", "mode", "dir", "direction", "name", "type", "cmd", "phase", "gait",
        "gear", "source", "event", "result", "状态", "模式", "方向", "类型", "名称",
    ];
    KEYS.iter().any(|k| k.eq_ignore_ascii_case(key))
}

/// 几个词连着一个读数（`Temperature value 25.3 ℃`）能不能当名字：不能夹着状态（`Motor RUN 2.1 A`）
/// 或可能会变的数（`Block24 write time 25ms`）；`PM2.5`、`BMP280` 是型号
pub(super) fn is_plain_name(text: &str, words: &[Tok]) -> bool {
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
pub(super) fn is_stop_word(s: &str) -> bool {
    const WORDS: [&str; 24] = [
        "in", "at", "to", "from", "of", "is", "are", "was", "for", "with", "by", "on", "and", "or",
        "the", "a", "an", "than", "after", "before", "about", "took", "line", "version",
    ];
    s.len() <= 7 && WORDS.contains(&s)
}
