//! 把分包记号归约为数组。

use super::{conversion, is_unit, Factor, Group, Kind, Span, TagKind, Tok};

/// 把记号归成数组。遇到解释不了的元素只计数、不中断：
/// 要看完整行才能区分「坏掉的数组」与「带几个数字的文本」。
pub(super) struct ArrayScan<'a> {
    pub(super) text: &'a str,
    pub(super) toks: &'a [Tok],
    pub(super) scope: &'a str,
    pub(super) tag: &'a str,
    pub(super) kind: TagKind,
    pub(super) teleplot: bool,
    pub(super) groups: &'a mut Vec<Group>,
    pub(super) valid: usize,
    pub(super) bad: usize,
    /// 在括号内
    pub(super) open: bool,
    /// 括号在这个数组的第一个数之前
    pub(super) from_start: bool,
    /// 刚过一个分隔符，等一个元素
    pub(super) need_value: bool,
    /// 数后面隔着空格跟一个词：`100 samples, 5 dropped` 是一句话，不是坏掉的数组
    pub(super) sentence: bool,
}

impl ArrayScan<'_> {
    fn kind(&self, i: usize) -> Option<Kind> {
        self.toks.get(i).map(|t| t.kind)
    }

    pub(super) fn run(&mut self) {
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
