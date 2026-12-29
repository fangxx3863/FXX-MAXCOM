//! 维护通道身份、来源与单位换算，按输入形状选择登记策略并成帧。

use super::{
    conflicts, conversion, hash, is_bare_prefix, is_long_number, is_unit, split_prefix,
    Alternation, ChannelInfo, Factor, Field, LineParser, Outcome, PlotEvent, Range, Reason, Sep,
    Shape, Sink, TagKind, VecDeque, Writer, ABSENT_LIMIT, CONFIRM_WINDOW, KNOWN_STREAK,
    MAX_CANDIDATES, MAX_CHANNELS, MAX_TABLES, RELOCK_STREAK,
};

mod named;
mod table;

/// 通道身份：组名 + 名字 + 同名序号。名字为空的是无名列，序号即列号。
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Ident {
    scope: String,
    name: String,
    sub: u16,
    /// 同名但量纲不同的第二个量，用单位区分：`Battery: 3.71 V` 与 `Battery: 81 %`
    unit: String,
    /// 只剩显示用的组名（见 `drop_scope`）
    shown: String,
}

impl Ident {
    pub(super) fn of(f: &Field, source: &str) -> Self {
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
    pub(super) fn label(&self, indexed: bool) -> String {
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
    pub(super) no: u64,
    values: Vec<Pending>,
}

struct Header {
    pub(super) no: u64,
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
    pub(super) no: u64,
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
    pub(super) no: u64,
    gap: u64,
}

#[derive(Default)]
pub(super) struct Registry {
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
    pub(super) recovered: u64,
    /// 非空行计数，两次确认的窗口以此为准
    pub(super) no: u64,
    /// 还没有任何通道时的行，确认后整体回放，首个值因此不丢
    log: VecDeque<PendingLine>,
    /// 首次出现重复名字时，那个名字所在行的行号：一轮从这里开始
    cycle: Option<u64>,
    candidates: Vec<Candidate>,
    /// 本行名字里去掉过计数：是一条条的事件，不是慢速量
    pub(super) events: bool,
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
    pub(super) split: Vec<u64>,
    /// 重放中：不再重复观察
    pub(super) replaying: bool,
    /// 上一行各字段对应的通道号，绝大多数行顺序不变，免去查找
    hint: Vec<usize>,
    /// 前多少个通道的名字已经定下
    named: usize,
    ids: Vec<(usize, f64)>,
}

impl Registry {
    pub(super) fn restart(&mut self) {
        *self = Self {
            sources: std::mem::take(&mut self.sources),
            ..Default::default()
        };
    }

    pub(super) fn is_empty(&self) -> bool {
        self.channels.is_empty()
    }

    pub(super) fn width(&self) -> usize {
        self.columns.len()
    }

    pub(super) fn channels(&self) -> Vec<ChannelInfo> {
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
    pub(super) fn resync(&mut self) {
        for c in &mut self.channels {
            c.row = None;
        }
        self.log.clear();
        self.cycle = None;
        self.candidates.clear();
        self.pending = None;
        self.header = None;
    }

    pub(super) fn line(
        &mut self,
        line: &mut LineParser,
        shape: Shape,
        text: &str,
        out: Sink,
    ) -> Outcome {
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
    pub(super) fn keep_owners(&mut self, sources: &[u64]) {
        for c in &mut self.channels {
            let major = c.writer.major();
            if c.ident.scope.is_empty() && c.owner == 0 && sources.contains(&major) {
                c.owner = major;
            }
        }
    }

    /// 这个组名其实是状态：通道名已经定了，此后不带组名的同名量照旧画进来
    pub(super) fn drop_scope(&mut self, scope: u64) {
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
    pub(super) fn retire_name(&mut self, stem: &str) {
        for c in self.channels.iter_mut().filter(|c| c.ident.name == stem) {
            c.retire();
        }
    }

    // ── 固定列数 ──

    /// 固定列数：按位置，列数不符即坏行。名字取自首个带名字的行，此后同名的按名字归位，
    /// 名字不同的行（恰好也有这么多个值）是别的日志
    pub(super) fn fixed(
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
