//! 按包替换通道数据，维护跨行数组、来源与轮转位置。

use super::{
    conversion, hash, hex_dump, is_instance_word, is_noise, is_parameter_word, is_state_word,
    is_unit, json_start, numbered, scan_number, strip_counter, trim_span, Alternation, Body,
    ChannelInfo, Factor, FirstLine, Kind, Lexer, LineParser, Outcome, PlotEvent, PreviewField,
    Reason, Shape, Sink, Span, TagKind, Tok, MAX_CHANNELS, MAX_POINTS, PREVIEW_FIELDS,
};

mod array;
use array::ArrayScan;

/// 分包模式：一行 = 一个或多个数组，每个数组整组替换一个通道。
///
/// - 带名字的进各自通道，首次出现立即登记；没有名字时用来源标签（`[MAG] 1,2,3`）；
/// - 无名的在 `channel_count`（0 = 1）个通道间按行轮转，位置跨 feed 保持；
/// - 组内有坏值就整组丢弃并计数，绝不跳过坏点——那会让后面的谱线整体错位；
///   无名坏组照样占掉它的轮次，否则后续各组会串通道；
/// - 只有一个数的（`temp: 25`、单独的 `1024`）不是数组，忽略且不计坏行。
#[derive(Default)]
pub(super) struct Packages {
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
    pub(super) fn fresh(&self) -> Self {
        Self::new(self.count, self.tab)
    }

    pub(super) fn forget(&mut self) {
        *self = Self {
            next: self.next,
            ..self.fresh()
        };
    }

    pub(super) fn resync(&mut self) {
        self.next = 0;
        self.held.clear();
        self.wrapped = None;
    }

    pub(super) fn new(count: usize, tab: bool) -> Self {
        Self {
            count,
            tab,
            ..Default::default()
        }
    }

    pub(super) fn channels(&self) -> Vec<ChannelInfo> {
        self.channels.iter().map(|c| c.info.clone()).collect()
    }

    pub(super) fn line(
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
    pub(super) fn skip_unnamed(&mut self, groups: usize) {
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

    pub(super) fn preview(
        &mut self,
        parser: &mut LineParser,
        text: &str,
        body: Body,
    ) -> Vec<PreviewField> {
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
