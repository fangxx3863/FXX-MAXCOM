//! 窗口中心由触发点决定。触发后的样本齐了才发布，新窗口未满时保留上一次完整捕获。
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Off,
    Auto,
    Normal,
    Single,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Rising,
    Falling,
    Above,
    Below,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
pub struct Trigger {
    pub mode: Mode,
    pub edge: Edge,
    pub level: f64,
    pub channel: usize,
    pub pre: usize,
    /// 手动重新布防。相同参数下的轮询不会误清单次锁存。
    pub arm: u32,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Live,
    Waiting,
    Collecting,
    Fired,
    Latched,
}

pub(super) type Sample = [f64; 3];

pub(super) struct Scope {
    cfg: Trigger,
    len: usize,
    previous: f64,
    ring: VecDeque<Sample>,
    remaining: Option<usize>,
    captured: Option<Vec<Sample>>,
    age: usize,
}

impl Scope {
    pub(super) fn new(cfg: Trigger, len: usize) -> Self {
        Self {
            cfg,
            len,
            previous: f64::NAN,
            ring: VecDeque::with_capacity(len),
            remaining: None,
            captured: None,
            age: 0,
        }
    }

    pub(super) fn latched(&self) -> bool {
        self.cfg.mode == Mode::Single && self.captured.is_some()
    }

    /// seed 仅填充预触发区，重新布防不能被旧数据触发。
    pub(super) fn feed(&mut self, sample: Sample, v: f64, seed: bool) {
        if self.latched() {
            return;
        }
        if self.ring.len() == self.len {
            self.ring.pop_front();
        }
        self.ring.push_back(sample);
        let prev = std::mem::replace(&mut self.previous, v);
        if seed || self.cfg.mode == Mode::Off {
            return;
        }
        self.age = self.age.saturating_add(1);
        if let Some(left) = self.remaining.as_mut() {
            *left -= 1;
        } else {
            let level = self.cfg.level;
            let crossed = match self.cfg.edge {
                Edge::Rising => prev < level && v >= level,
                Edge::Falling => prev > level && v <= level,
                Edge::Above => v >= level,
                Edge::Below => v <= level,
            };
            if !crossed || self.ring.len() <= self.cfg.pre {
                return;
            }
            self.remaining = Some(self.len - self.cfg.pre - 1);
        }
        if self.remaining == Some(0) {
            let frame = self
                .captured
                .get_or_insert_with(|| Vec::with_capacity(self.len));
            frame.clear();
            frame.extend(self.ring.iter().copied());
            self.remaining = None;
            self.age = 0;
        }
    }

    pub(super) fn snapshot(&self) -> (Status, Option<usize>, Vec<Sample>) {
        let status = if self.latched() {
            Status::Latched
        } else if self.remaining.is_some() {
            Status::Collecting
        } else if self.cfg.mode == Mode::Off
            || (self.cfg.mode == Mode::Auto && (self.captured.is_none() || self.age >= self.len))
        {
            Status::Live
        } else if self.captured.is_some() {
            Status::Fired
        } else {
            Status::Waiting
        };
        if status != Status::Live {
            if let Some(data) = &self.captured {
                return (status, Some(self.cfg.pre), data.clone());
            }
            return (status, None, Vec::new());
        }
        (status, None, self.ring.iter().copied().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(mode: Mode, edge: Edge) -> Scope {
        Scope::new(
            Trigger {
                mode,
                edge,
                level: 0.,
                channel: 0,
                pre: 2,
                arm: 0,
            },
            4,
        )
    }
    fn feed(scope: &mut Scope, vals: &[f64]) {
        for &v in vals {
            scope.feed([v; 3], v, false);
        }
    }
    #[test]
    fn single_waits_for_post_trigger_and_latches() {
        let mut s = scope(Mode::Single, Edge::Rising);
        feed(&mut s, &[-8., -2., -1., 0.]);
        assert_eq!(s.snapshot().0, Status::Collecting);
        feed(&mut s, &[1., -3., -2., 9., 10.]);
        let (st, index, data) = s.snapshot();
        assert_eq!(st, Status::Latched);
        assert_eq!(index, Some(2));
        assert_eq!(
            data.iter().map(|v| v[0]).collect::<Vec<_>>(),
            [-2., -1., 0., 1.]
        );
    }

    #[test]
    fn normal_rearms_auto_runs_free_and_levels_work() {
        let mut s = scope(Mode::Normal, Edge::Falling);
        feed(&mut s, &[4., 2., 1.]);
        assert_eq!(s.snapshot().0, Status::Waiting);
        feed(&mut s, &[-1., -3., 2., 3., 0., -2.]);
        assert_eq!(s.snapshot().2[3][0], -2.);
        let mut s = scope(Mode::Auto, Edge::Rising);
        feed(&mut s, &[-2., -1., 0., 1.]);
        assert_eq!(s.snapshot().0, Status::Fired);
        feed(&mut s, &[2.; 4]);
        assert_eq!(s.snapshot().0, Status::Live);
        for (edge, v) in [(Edge::Above, 3.), (Edge::Below, -3.)] {
            let mut s = scope(Mode::Normal, edge);
            feed(&mut s, &[v; 4]);
            assert_eq!(s.snapshot().0, Status::Fired);
        }
    }
}
