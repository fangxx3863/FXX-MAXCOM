//! 按列登记、保存表头、识别和切换表格。

use super::{
    Cell, Channel, ChannelInfo, Column, Field, Header, Ident, LineParser, NewTable, Outcome,
    Reason, Registry, Sep, Sink, CONFIRM_WINDOW, KNOWN_STREAK, MAX_CHANNELS, MAX_TABLES,
    RELOCK_STREAK,
};

impl Registry {
    pub(super) fn keep_header(&mut self, line: &LineParser, text: &str) {
        // 运行中的告警文字不能给通道改名：已有数据后，只留意明确用分隔符写的表头，
        // 而且要由紧随其后的几行数据印证（见 `bare`）
        let hard = matches!(line.sep, Sep::Hard(_));
        if !self.channels.is_empty() && (self.columns.is_empty() || !hard) {
            return;
        }
        let names = line
            .heads
            .iter()
            .map(|(name, unit)| ChannelInfo {
                name: name
                    .of(text)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                unit: unit.of(text).to_string(),
            })
            .collect();
        self.header = Some(Header {
            no: self.no,
            log: self.log_tag(),
            logged: line.logged,
            sep: line.sep,
            names,
        });
    }

    // ── 无名列 ──

    pub(super) fn bare(&mut self, line: &mut LineParser, source: &str, out: Sink) -> Outcome {
        let (active, log) = (self.columns.len(), self.log_tag());
        let mut names = self
            .header
            .take()
            .filter(|h| h.no + 1 == self.no && h.log == log && h.sep == line.sep)
            .filter(|h| line.logged || !h.logged)
            // 本行正好是现有的列数：上一行是一句带逗号的话
            .filter(|h| line.fields.len() != active || h.names.len() - line.stamps == active)
            .and_then(|h| match_header(line, h.names));
        let count = |line: &LineParser| line.fields.iter().filter(|f| !f.missing).count();
        if active > 0 && names.is_none() && !line.fit(active) {
            if count(line) == 0 {
                return Err(Reason::NoNumber);
            }
            // 列数不同的行不会是同一个信号换了状态：来过两次就算
            let from = match self.columns.iter().find_map(|c| c.id) {
                Some(id) if self.tag != 0 => self.channels[id].writer.wrote(self.tag),
                _ => None,
            };
            if self.switched(from, true) {
                return Err(Reason::PendingConfirm);
            }
        } else if active == 0 && names.is_none() {
            line.fit(line.default_width());
        }
        let (width, numbers) = (line.fields.len(), count(line));
        if line.clock_like && width != active {
            return Err(Reason::ClockOnly);
        }
        if width > MAX_CHANNELS {
            return Err(Reason::TooManyChannels);
        }
        if active > 0 && width == active {
            // 重复打印的表头，或一行恰好同样长的文字；有一部分名字对得上才是表头真的改了
            names = names.filter(|n| {
                let same = |(c, n): (&Column, &ChannelInfo)| c.info.name == n.name;
                let same = self.columns.iter().zip(n).filter(|p| same(*p)).count();
                (1..width).contains(&same)
            });
        }
        if !self.trusts_texts(line, numbers, names.is_some()) {
            return Err(match line.explicit {
                true => Reason::Malformed,
                false => Reason::NoNumber,
            });
        }
        if active == 0 {
            return self.first_table(line, names, numbers, source, out);
        }
        let following = self
            .pending
            .as_ref()
            .is_some_and(|p| p.header.is_some() && p.width == width);
        if width == active && names.is_none() && !following {
            self.trailing = line.tail == 1;
            self.outvote();
            return self.commit_cells(
                line.fields.iter().map(|f| (f.value, f.unit.of(source))),
                out,
            );
        }
        // `100,200,` 之后的 `100,200,1001`：最后一格终于有值了。
        // 头一次只画前面几列，第二次加一列
        if self.trailing && line.tail == 0 && width == active + 1 && names.is_none() {
            self.wider += 1;
            if self.wider < 2 {
                let known = line.fields.iter().take(active);
                return self.commit_cells(known.map(|f| (f.value, f.unit.of(source))), out);
            }
            self.pending = None;
            self.hold(line, None, source, 0);
            return self.switch_table(out);
        }
        // 只是列数不同的才算坏行；夹着文字的可能是一句话
        let bad = width != active && !line.texts;
        if self.hold(line, names, source, u64::from(bad)) < self.needed(width) {
            return Err(match bad {
                true => Reason::WidthMismatch,
                false => Reason::PendingConfirm,
            });
        }
        let recovered = self.pending.as_ref().map_or(0, |p| p.errors);
        let result = self.switch_table(out);
        // 本行没有记作坏行
        self.recovered += recovered - u64::from(bad);
        result
    }

    /// 数据行里夹着文字时采不采信
    fn trusts_texts(&self, line: &LineParser, numbers: usize, header: bool) -> bool {
        // `STM32 Bootloader Menu` 下面的 `1 Download image` 不是表格
        let table = matches!(line.sep, Sep::Hard(_)) || numbers >= 2;
        if !line.texts || (header && table) {
            return true;
        }
        let known = line.fields.len() == self.columns.len()
            && self
                .columns
                .iter()
                .zip(&line.fields)
                .all(|(c, f)| c.id.is_none() || !f.text);
        let texts = line.fields.iter().filter(|f| f.text).count();
        let numbers = numbers + line.stamps;
        if line.loose {
            return known; // `Loaded 3 modules, 5, 2 failed` 是一句话
        }
        let split = matches!(line.sep, Sep::Hard(_)) || line.fields[1..].iter().all(|f| f.tabs > 0);
        known || (split && numbers >= 2 && texts <= numbers)
    }

    /// 还没有列结构时的数值行
    fn first_table(
        &mut self,
        line: &mut LineParser,
        names: Option<Vec<ChannelInfo>>,
        numbers: usize,
        source: &str,
        out: Sink,
    ) -> Outcome {
        let width = line.fields.len();
        let blank = line.fields.iter().any(|f| f.missing && !f.text);
        if numbers == 0 || (line.sep == Sep::Soft && blank && names.is_none()) {
            return Err(Reason::NoNumber); // 缺测值不能凭空开出一列
        }
        let fresh = self.channels.is_empty();
        if fresh && width == 1 && names.is_none() {
            // 单独一个数可能只是启动时打印的波特率，也等第二次
            line.immediate = false;
            return self.keyed(line, 0..1, source, out);
        }
        if line.explicit && width == self.channels.len() && !line.texts {
            // 手选分隔符：带标签的行之后省略了标签，按位置对应
            self.ids.clear();
            for (id, f) in line.fields.iter().enumerate() {
                let v = self.channels[id].scaled(f.value, f.unit.of(source));
                self.ids.push((id, v));
            }
            return self.commit_ids(out);
        }
        // 夹着文字的行、或已有带名通道时的数值行，要再来一行印证
        let sure = names.is_some() || (fresh && !line.texts);
        self.hold(line, names, source, 0);
        if !sure {
            let texts = self.pending.as_ref().map_or(0, |p| p.texts);
            let key = (texts << 8 | width as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            if !self.sighted(key) {
                return Err(Reason::PendingConfirm);
            }
        }
        self.leave_startup();
        self.trailing = line.tail == 1;
        self.switch_table(out)
    }

    /// 攒下与当前列结构不同的一行；返回连续攒了几行
    fn hold(
        &mut self,
        line: &LineParser,
        header: Option<Vec<ChannelInfo>>,
        source: &str,
        errors: u64,
    ) -> usize {
        let bits = |test: fn(&Field) -> bool| {
            let cells = line.fields.iter().enumerate();
            cells.fold(0u64, |m, (i, f)| m | (u64::from(test(f)) << i))
        };
        let (numbers, texts) = (bits(|f| !f.missing), bits(|f| f.text));
        let row = line.fields.iter().map(|f| Cell {
            value: f.value,
            unit: f.unit.of(source).to_string(),
        });
        let row: Vec<Cell> = row.collect();
        let now = self.no;
        let fits = |p: &NewTable| {
            header.is_none()
                && p.width == row.len()
                && now - p.no <= CONFIRM_WINDOW
                && (p.numbers | numbers) & (p.texts | texts) == 0
        };
        if !self.pending.as_ref().is_some_and(fits) {
            self.pending = None;
        }
        let p = self.pending.get_or_insert_with(|| NewTable {
            width: row.len(),
            header,
            numbers: 0,
            texts: 0,
            no: now,
            errors: 0,
            rows: Vec::new(),
            votes: 0,
        });
        p.numbers |= numbers;
        p.texts |= texts;
        p.no = now;
        p.errors += errors;
        p.rows.push(row);
        p.votes += 1;
        p.votes
    }

    /// 来了一行现有列宽的：攒着的那种要占到多数才换，只补画最后没断开的几行
    fn outvote(&mut self) {
        let Some(p) = &mut self.pending else {
            return;
        };
        p.votes -= 1;
        p.errors = 0;
        p.rows.clear();
        if p.votes == 0 || p.header.is_some() {
            self.pending = None;
        }
    }

    fn needed(&self, width: usize) -> usize {
        let header = self.pending.as_ref().is_some_and(|p| p.header.is_some());
        match header || self.tables.iter().any(|t| t.len() == width) {
            true => KNOWN_STREAK,
            false => RELOCK_STREAK,
        }
    }

    /// 换到攒下的那种列结构并补画。原来的通道与数据都留着，只是不再更新
    fn switch_table(&mut self, out: Sink) -> Outcome {
        let Some(p) = self.pending.take() else {
            return Err(Reason::PendingConfirm);
        };
        let columns = self.table_for(&p)?;
        let old = std::mem::replace(&mut self.columns, columns);
        for id in old.iter().filter_map(|c| c.id) {
            if !self.columns.iter().any(|c| c.id == Some(id)) {
                self.channels[id].retire();
            }
        }
        for id in self.columns.iter().filter_map(|c| c.id) {
            self.channels[id].awaited = true;
            self.channels[id].absent = 0;
        }
        if !old.is_empty() {
            if self.tables.len() >= MAX_TABLES {
                self.tables.remove(0);
            }
            self.tables.push(old);
        }
        self.hint.clear();
        let mut result = Ok(());
        for row in &p.rows {
            result = self.commit_cells(row.iter().map(|c| (c.value, c.unit.as_str())), out);
        }
        result
    }

    /// 各列对应的通道：表头按名字找；没有表头时用过的列宽接着用；
    /// 无名列只有位置可依，变宽就在末尾加列；其余另开新通道，免得两个量画进一条线
    fn table_for(&mut self, p: &NewTable) -> Result<Vec<Column>, Reason> {
        if p.header.is_none() {
            let used = self.tables.iter().rposition(|t| t.len() == p.width);
            if let Some(i) = used {
                return Ok(self.tables.remove(i));
            }
        }
        let unnamed = self.columns.iter().all(|c| c.info.name.is_empty());
        let mut table = match p.header.is_none() && unnamed && p.width > self.columns.len() {
            true => self.columns.clone(),
            false => Vec::new(),
        };
        let mut added = Vec::new();
        for i in table.len()..p.width {
            let info = p
                .header
                .as_ref()
                .map_or_else(ChannelInfo::default, |h| h[i].clone());
            let hidden = p.texts >> i & 1 == 1 && p.numbers >> i & 1 == 0;
            let known = self.channels.iter().position(|c| {
                !info.name.is_empty()
                    && c.ident.name == info.name
                    && c.ident.scope.is_empty()
                    && c.ident.sub == 0
            });
            let known = known.filter(|id| !table.iter().any(|c: &Column| c.id == Some(*id)));
            let id = match (hidden, known) {
                (true, _) => None,
                (false, Some(id)) => Some(id),
                (false, None) => {
                    added.push(new_column(i, &info));
                    Some(self.channels.len() + added.len() - 1)
                }
            };
            table.push(Column { id, info });
        }
        if self.channels.len() + added.len() > MAX_CHANNELS {
            return Err(Reason::TooManyChannels);
        }
        self.channels.append(&mut added);
        Ok(table)
    }

    /// 一行各列的值写进通道
    fn commit_cells<'a>(
        &mut self,
        cells: impl Iterator<Item = (f64, &'a str)>,
        out: Sink,
    ) -> Outcome {
        self.ids.clear();
        for (i, (value, unit)) in cells.enumerate() {
            let column = &mut self.columns[i];
            let id = match column.id {
                Some(id) => id,
                // 一直是文字的列头一次有了数值
                None if value.is_finite() && self.channels.len() < MAX_CHANNELS => {
                    self.channels.push(new_column(i, &column.info));
                    *column.id.insert(self.channels.len() - 1)
                }
                None => continue,
            };
            // 无名列里换了一种量纲：是另一个量
            if !self.channels[id].measures(unit) {
                return Err(Reason::Malformed);
            }
            self.ids.push((id, self.channels[id].scaled(value, unit)));
        }
        self.commit_ids(out)
    }

    fn commit_ids(&mut self, out: Sink) -> Outcome {
        if self.ids.is_empty() {
            return Err(Reason::NoNumber);
        }
        if self.note_source() {
            return Err(Reason::PendingConfirm);
        }
        self.commit(out);
        Ok(())
    }
}

/// 表头能否对上这一行。时间戳列已经剥掉，对应的名字也要跳过
fn match_header(line: &mut LineParser, mut names: Vec<ChannelInfo>) -> Option<Vec<ChannelInfo>> {
    let stamps = line.stamps;
    if stamps > 0 && names.len() > stamps && line.fit(names.len() - stamps) {
        names.drain(..stamps);
        return Some(names);
    }
    line.fit(names.len()).then_some(names)
}

fn new_column(i: usize, info: &ChannelInfo) -> Channel {
    let ident = Ident {
        scope: String::new(),
        name: info.name.clone(),
        sub: if info.name.is_empty() { i as u16 } else { 0 },
        unit: String::new(),
        shown: String::new(),
    };
    Channel::new(ident, &info.unit)
}
