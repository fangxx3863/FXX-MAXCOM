//! 带名字的字段登记、确认窗口和启动期重放。

use super::{
    conflicts, ident_hash, unit_hash, Candidate, Channel, Column, Field, Ident, LineParser,
    Outcome, Pending, PendingLine, Range, Reason, Registry, Sink, CONFIRM_WINDOW, MAX_CANDIDATES,
    MAX_CHANNELS,
};

impl Registry {
    pub(super) fn keyed(
        &mut self,
        line: &LineParser,
        range: Range<usize>,
        text: &str,
        out: Sink,
    ) -> Outcome {
        let (fields, source) = (&line.fields[range], line.source(text));
        if self.channels.is_empty() {
            return self.startup(line, fields, source, out);
        }
        self.ids.clear();
        let mut unknown = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            match self.find(i, f, source, line.rowed) {
                Some(id) => {
                    let v = self.channels[id].scaled(f.value, f.unit.of(source));
                    self.ids.push((id, v));
                }
                None => unknown.push(f),
            }
        }
        self.add_gaps(line, source);
        if self.note_source() {
            return Err(Reason::PendingConfirm);
        }
        let mut fresh = Vec::new();
        let mut full = false;
        for f in unknown {
            if self.channels.len() >= MAX_CHANNELS {
                full = true;
                continue;
            }
            // 同一个量换了来源：名字早已确认过，不必再等
            let proven = self
                .unscoped(f, source, line.rowed)
                .is_some_and(|id| self.channels[id].owner != 0);
            let unit = f.unit.of(source);
            let mut ident = Ident::of(f, source);
            let mut hash = ident_hash(f, source);
            if self.channels.iter().any(|c| c.ident.is(f, source)) {
                hash = unit_hash(hash, unit);
                ident.unit = unit.to_string();
            }
            if proven || self.sighted(hash) {
                let mut c = Channel::new(ident, "");
                fresh.push((self.channels.len(), c.scaled(f.value, f.unit.of(source))));
                self.channels.push(c);
            }
        }
        if !self.ids.is_empty() {
            self.ids.append(&mut fresh);
            self.commit(out);
            return Ok(());
        }
        if fields.is_empty() {
            return Err(line.empty_reason());
        }
        // 整行都是新名字：不为它单独出一帧（会给别的通道添一个假样本），值随下一帧给出
        for (id, v) in &fresh {
            self.channels[*id].last = *v;
        }
        match (fresh.is_empty(), full) {
            (false, _) => Ok(()),
            (true, true) => Err(Reason::TooManyChannels),
            (true, false) => Err(Reason::PendingConfirm),
        }
    }

    /// 设备打印了「没有读数」的已知通道：本帧是断点。不认识的名字不因此登记。
    pub(super) fn add_gaps(&mut self, line: &LineParser, source: &str) {
        for (g, whole) in &line.gaps {
            let owned = self.owned(g, source, line.rowed);
            for (id, c) in self.channels.iter().enumerate() {
                let hit = c.ident.name == g.name.of(source)
                    && c.ident.scope == g.scope.of(source)
                    && (*whole || c.ident.sub == g.sub);
                if (hit || owned == Some(id)) && !self.ids.iter().any(|(i, _)| *i == id) {
                    self.ids.push((id, f64::NAN));
                }
            }
        }
    }

    pub(super) fn find(&mut self, i: usize, f: &Field, source: &str, rowed: bool) -> Option<usize> {
        if let Some(&id) = self.hint.get(i) {
            if self.channels.get(id).is_some_and(|c| c.takes(f, source)) {
                return Some(id);
            }
        }
        let own = self.channels.iter().position(|c| c.takes(f, source));
        let id = own.or_else(|| {
            let id = self.owned(f, source, rowed)?;
            self.channels[id].measures(f.unit.of(source)).then_some(id)
        })?;
        if self.hint.len() <= i {
            self.hint.resize(i + 1, usize::MAX);
        }
        self.hint[i] = id;
        Some(id)
    }

    /// 记一次出现；返回是否可以登记：窗口内出现过，或虽然很慢但间隔稳定。
    /// 1 Hz 的量夹在 100 Hz 的数据里，第三次出现时登记。
    pub(super) fn sighted(&mut self, hash: u64) -> bool {
        let Some(i) = self.candidates.iter().position(|c| c.hash == hash) else {
            self.note_candidate(hash, self.no);
            return false;
        };
        let gap = self.no - self.candidates[i].no;
        let known = gap <= CONFIRM_WINDOW || self.steady(hash);
        if known {
            self.candidates.swap_remove(i);
        } else {
            self.note_candidate(hash, self.no);
        }
        known
    }

    /// 上两次间隔与这次相差不到一倍
    fn steady(&self, hash: u64) -> bool {
        let c = self.candidates.iter().find(|c| c.hash == hash);
        c.filter(|c| c.gap > 0 && !self.events).is_some_and(|c| {
            let gap = self.no - c.no;
            gap <= 2 * c.gap && c.gap <= 2 * gap
        })
    }

    fn note_candidate(&mut self, hash: u64, no: u64) {
        if let Some(c) = self.candidates.iter_mut().find(|c| c.hash == hash) {
            c.gap = no - c.no;
            c.no = no;
            return;
        }
        if self.candidates.len() >= MAX_CANDIDATES {
            self.candidates.remove(0);
        }
        self.candidates.push(Candidate { hash, no, gap: 0 });
    }

    /// 还没有通道时：先攒着，等一轮里的名字都出现过两次再整体回放。
    /// 这样多行一组的日志从第一帧起就是对齐的，首个值也不丢。
    fn startup(&mut self, line: &LineParser, fields: &[Field], source: &str, out: Sink) -> Outcome {
        let pending = |f: &Field, gap| {
            let unit = f.unit.of(source);
            let hash = ident_hash(f, source);
            let mut ident = Ident::of(f, source);
            // 攒着的行里同名的量若是另一种量纲，这是第二个量
            let clash = |hash: u64| {
                let past = self.log.iter().flat_map(|l| &l.values);
                past.filter(|p| p.hash == hash)
                    .any(|p| conflicts(&p.unit, unit))
            };
            let other = !unit.is_empty() && clash(hash);
            if other {
                ident.unit = unit.to_string();
            }
            Pending {
                hash: if other { unit_hash(hash, unit) } else { hash },
                ident,
                value: f.value,
                unit: unit.to_string(),
                gap,
            }
        };
        let values: Vec<Pending> = fields
            .iter()
            .map(|f| pending(f, false))
            .chain(line.gaps.iter().map(|(g, _)| pending(g, true)))
            .collect();
        // `12 cm` 与 `4.7 in` 各占一行：没有名字分不成两个通道，只画先来的
        let nameless = |p: &Pending| p.ident.name.is_empty() && p.ident.scope.is_empty();
        if values
            .iter()
            .any(|p| nameless(p) && !p.ident.unit.is_empty())
        {
            return Err(Reason::Malformed);
        }
        if fields.is_empty() && self.log.is_empty() {
            return Err(line.empty_reason());
        }
        let has = |l: &PendingLine| {
            l.values
                .iter()
                .any(|p| values.iter().any(|v| v.hash == p.hash && !v.gap && !p.gap))
        };
        let oldest = self.no.saturating_sub(CONFIRM_WINDOW);
        while self.log.front().is_some_and(|l| l.no < oldest) {
            let Some(l) = self.log.pop_front() else {
                break;
            };
            for p in l.values.iter().filter(|p| !p.gap) {
                self.note_candidate(p.hash, l.no);
            }
        }
        if self.cycle.is_none() {
            self.cycle = self.log.iter().find(|l| has(l)).map(|l| l.no);
        }
        // 直接可信，或虽然很慢、但这已是第三次按同样的间隔出现
        let first = (line.immediate && self.log.is_empty())
            || values.iter().any(|v| !v.gap && self.steady(v.hash));
        self.log.push_back(PendingLine {
            no: self.no,
            values,
        });
        if first {
            self.replay(self.no, 1, out);
            return Ok(());
        }
        let Some(start) = self.cycle else {
            return Err(Reason::PendingConfirm);
        };
        // 都确认了；或某个名字已第三次出现，说明第二轮也走完了；或等到了窗口边缘
        let counts = self.counts(start);
        let ready = counts.iter().all(|(_, n)| *n >= 2)
            || counts.iter().any(|(_, n)| *n >= 3)
            || start <= oldest;
        if !ready {
            return Err(Reason::PendingConfirm);
        }
        self.replay(start, 2, out);
        Ok(())
    }

    /// 从 `start` 行起各名字的出现次数，按首次出现排序
    fn counts(&self, start: u64) -> Vec<(u64, usize)> {
        let mut counts: Vec<(u64, usize)> = Vec::new();
        for p in self
            .log
            .iter()
            .filter(|l| l.no >= start)
            .flat_map(|l| &l.values)
            .filter(|p| !p.gap)
        {
            match counts.iter_mut().find(|(h, _)| *h == p.hash) {
                Some((_, n)) => *n += 1,
                None => counts.push((p.hash, 1)),
            }
        }
        counts
    }

    /// 登记出现次数达到 `need` 的名字，并从 `start` 行起回放
    pub(super) fn replay(&mut self, start: u64, need: usize, out: Sink) {
        let mut admitted = self.counts(start);
        admitted.retain(|(_, n)| *n >= need);
        admitted.truncate(MAX_CHANNELS);
        let log = std::mem::take(&mut self.log);
        self.cycle = None;
        for line in log.iter().filter(|l| l.no >= start) {
            for p in &line.values {
                let id = self.channels.len();
                // admitted 按首次出现排序，因此通道号就是它的下标
                if !p.gap && admitted.get(id).is_some_and(|(h, _)| *h == p.hash) {
                    if p.ident.name.is_empty() && line.values.len() == 1 {
                        // 单列纯数值行
                        self.columns.push(Column {
                            id: Some(id),
                            ..Default::default()
                        });
                    }
                    self.channels.push(Channel::new(p.ident.clone(), &p.unit));
                }
            }
        }
        let slot = |hash: u64| admitted.iter().position(|(h, _)| *h == hash);
        for line in log {
            self.ids.clear();
            for p in line.values {
                match slot(p.hash).filter(|_| line.no >= start) {
                    Some(id) => {
                        let v = self.channels[id].scaled(p.value, &p.unit);
                        self.ids.push((id, v));
                    }
                    None if p.gap => {}
                    None => self.note_candidate(p.hash, line.no),
                }
            }
            if !self.ids.is_empty() {
                self.commit(out);
            }
        }
    }

    /// 无名列先到：启动期见过的名字转为普通候选
    pub(super) fn leave_startup(&mut self) {
        self.cycle = None;
        for l in std::mem::take(&mut self.log) {
            for p in l.values.iter().filter(|p| !p.gap).take(32) {
                self.note_candidate(p.hash, l.no);
            }
        }
    }

    // ── 成帧 ──
}
