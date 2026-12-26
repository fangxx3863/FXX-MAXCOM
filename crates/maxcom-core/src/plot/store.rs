//! 采样存储：逐点滚动缓冲 [`StreamStore`] 与分包整组缓冲 [`PackageStore`]。
//!
//! 两者都以「绝对序号」寻址（滚动缓冲自 epoch 起单调递增；分包为组内下标），
//! 前端的视口因此能锚定在同一批样本上，不随新数据到来而漂移。
//! 抽稀取分桶的 min/max 而非等距取点：单点尖峰、细谱线无论缩到多小都还在。

use std::collections::VecDeque;
use std::ops::Range;

/// 汇总块大小。缩小看长历史时直接合并块，不必逐点扫描。
pub const BLOCK: u64 = 64;

/// 一段连续样本的汇总（忽略非有限值）
#[derive(Debug, Clone, Copy)]
struct Summary {
    min: f64,
    max: f64,
    /// min/max 的绝对序号，决定抽稀时两点的先后
    min_at: u64,
    max_at: u64,
    mean: f64,
    m2: f64,
    n: u64,
}

impl Default for Summary {
    fn default() -> Self {
        Self {
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
            min_at: 0,
            max_at: 0,
            mean: 0.0,
            m2: 0.0,
            n: 0,
        }
    }
}

impl Summary {
    fn push(&mut self, at: u64, v: f64) {
        if !v.is_finite() {
            return;
        }
        if v < self.min {
            self.min = v;
            self.min_at = at;
        }
        if v > self.max {
            self.max = v;
            self.max_at = at;
        }
        self.n += 1;
        let d = v - self.mean;
        self.mean += d / self.n as f64;
        self.m2 += d * (v - self.mean);
    }

    /// 合并相邻的后一段（Chan 公式：大偏置小波动时不会像平方和那样相消）
    fn merge(&mut self, o: &Summary) {
        if o.n == 0 {
            return;
        }
        if self.n == 0 {
            *self = *o;
            return;
        }
        if o.min < self.min {
            self.min = o.min;
            self.min_at = o.min_at;
        }
        if o.max > self.max {
            self.max = o.max;
            self.max_at = o.max_at;
        }
        let n = (self.n + o.n) as f64;
        let d = o.mean - self.mean;
        self.m2 += o.m2 + d * d * (self.n as f64 * o.n as f64) / n;
        self.mean += d * o.n as f64 / n;
        self.n += o.n;
    }

    /// 桶 → 两个点，按出现先后
    fn pair(&self) -> [f64; 2] {
        if self.n == 0 {
            [f64::NAN; 2]
        } else if self.min_at <= self.max_at {
            [self.min, self.max]
        } else {
            [self.max, self.min]
        }
    }

    fn metrics(&self, last: f64) -> Option<ChannelMetrics> {
        if self.n == 0 {
            return None;
        }
        let variance = self.m2 / self.n as f64;
        Some(ChannelMetrics {
            count: self.n as usize,
            last,
            mean: self.mean,
            std: variance.sqrt(),
            variance,
            min: self.min,
            max: self.max,
            peak_to_peak: self.max - self.min,
            rms: (self.mean * self.mean + variance).sqrt(),
            min_at: self.min_at,
            max_at: self.max_at,
        })
    }
}

/// 单通道统计（非有限样本不参与；`last` 为区间内最后一个有限值）
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChannelMetrics {
    pub count: usize,
    /// 当前值（缓冲内最新样本）
    pub last: f64,
    pub mean: f64,
    pub std: f64,
    pub variance: f64,
    pub min: f64,
    pub max: f64,
    pub peak_to_peak: f64,
    pub rms: f64,
    /// 最小 / 最大值所在的绝对序号（并列取最早）。抽稀后的图上读不准峰的位置，要靠它。
    pub min_at: u64,
    pub max_at: u64,
}

/// 抽稀方案：点 `i` 的横坐标 = `x0 + i * dx`，等间隔，无需另传 x 数组。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewPlan {
    pub start: u64,
    pub end: u64,
    /// 每桶样本数；1 = 原始点
    pub bucket: u64,
    pub x0: u64,
    pub dx: u64,
    pub points: usize,
}

/// 桶大小只取决于跨度：平移、跟随时分桶边界不动，波形不会「闪烁」。
pub fn bucket_size(span: u64, max_points: usize) -> u64 {
    let budget = max_points.max(8) as u64;
    if span <= budget {
        return 1;
    }
    // 留 2 桶余量：视口两端可能各跨进半个桶
    (2 * span).div_ceil(budget - 4).next_power_of_two().max(2)
}

/// 在 `[first, head)` 内为视口 `[start, end)` 规划取点。
pub fn plan_view(first: u64, head: u64, start: u64, end: u64, max_points: usize) -> ViewPlan {
    let start = start.clamp(first, head);
    let end = end.clamp(start, head);
    let empty = ViewPlan {
        start,
        end,
        bucket: 1,
        x0: start,
        dx: 1,
        points: 0,
    };
    if start == end || max_points == 0 {
        return empty;
    }
    let bucket = bucket_size(end - start, max_points);
    if bucket == 1 {
        // 两侧各多取一点，线段才能画到视口边缘
        let x0 = start.saturating_sub(1).max(first);
        let x1 = (end + 1).min(head);
        return ViewPlan {
            x0,
            points: (x1 - x0) as usize,
            ..empty
        };
    }
    let b0 = start / bucket;
    let b1 = end.div_ceil(bucket);
    ViewPlan {
        bucket,
        x0: b0 * bucket,
        dx: bucket / 2,
        points: ((b1 - b0) * 2) as usize,
        ..empty
    }
}

fn scan(data: &VecDeque<f64>, first: u64, r: Range<u64>) -> Summary {
    let mut s = Summary::default();
    let (a, b) = ((r.start - first) as usize, (r.end - first) as usize);
    for (i, v) in data.range(a..b).enumerate() {
        s.push(r.start + i as u64, *v);
    }
    s
}

#[derive(Debug, Clone, Default)]
struct Channel {
    data: VecDeque<f64>,
    /// 已写满且未被淘汰的整块；第 0 个对应 `StreamStore::block_base`
    blocks: VecDeque<Summary>,
}

/// 逐点模式：各通道同步增长的滚动缓冲。
#[derive(Debug, Clone)]
pub struct StreamStore {
    channels: Vec<Channel>,
    capacity: usize,
    /// 下一个样本的绝对序号
    head: u64,
    /// `blocks[0]` 的块号
    block_base: u64,
}

impl StreamStore {
    pub fn new(channel_count: usize, capacity: usize) -> Self {
        Self {
            channels: vec![Channel::default(); channel_count],
            capacity: capacity.max(1),
            head: 0,
            block_base: 0,
        }
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    /// 各通道同步增长，长度一致
    pub fn len(&self) -> usize {
        self.channels.first().map_or(0, |c| c.data.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn head(&self) -> u64 {
        self.head
    }

    pub fn first(&self) -> u64 {
        self.head - self.len() as u64
    }

    /// 追加一行；比现有通道宽则先扩通道，更窄的行缺项补 NaN。
    pub fn push_frame(&mut self, frame: &[f64]) {
        if frame.len() > self.channels.len() {
            self.grow_channels(frame.len());
        }
        for (i, c) in self.channels.iter_mut().enumerate() {
            c.data.push_back(frame.get(i).copied().unwrap_or(f64::NAN));
        }
        self.head += 1;
        self.evict();
        if self.head.is_multiple_of(BLOCK) {
            let k = self.head / BLOCK - 1;
            let first = self.first();
            // 整块都还在缓冲里才汇总（容量小于一块时始终走逐点扫描）
            if k * BLOCK >= first {
                if self.channels[0].blocks.is_empty() {
                    self.block_base = k;
                }
                for c in &mut self.channels {
                    let s = scan(&c.data, first, k * BLOCK..self.head);
                    c.blocks.push_back(s);
                }
            }
        }
    }

    /// 把另一段的样本接在后面；`to[i]` = 那边的第 i 个通道是这边的第几个，对不上的丢掉
    pub fn append(&mut self, more: &StreamStore, to: &[Option<usize>]) {
        if to.iter().all(Option::is_none) {
            return;
        }
        let mut frame = vec![f64::NAN; self.channel_count()];
        for i in 0..more.len() {
            for (c, to) in more.channels.iter().zip(to) {
                if let Some(to) = to {
                    frame[*to] = c.data[i];
                }
            }
            self.push_frame(&frame);
        }
    }

    /// 中途出现新通道：旧历史补 NaN，已有波形与序号不动
    pub fn grow_channels(&mut self, n: usize) {
        let len = self.len();
        let blocks = self.channels.first().map_or(0, |c| c.blocks.len());
        while self.channels.len() < n {
            self.channels.push(Channel {
                data: std::iter::repeat_n(f64::NAN, len).collect(),
                blocks: std::iter::repeat_n(Summary::default(), blocks).collect(),
            });
        }
    }

    /// 改容量：保留最新样本，序号连续
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
        self.evict();
    }

    fn evict(&mut self) {
        let excess = self.len().saturating_sub(self.capacity);
        if excess == 0 {
            return;
        }
        for c in &mut self.channels {
            c.data.drain(..excess);
        }
        let first = self.first();
        while self.block_base * BLOCK < first
            && self.channels.first().is_some_and(|c| !c.blocks.is_empty())
        {
            for c in &mut self.channels {
                c.blocks.pop_front();
            }
            self.block_base += 1;
        }
    }

    /// 任意区间汇总：两端逐点、中间合并整块
    fn summarize(&self, ch: usize, r: Range<u64>) -> Summary {
        let c = &self.channels[ch];
        let first = self.first();
        let r = r.start.max(first)..r.end.min(self.head);
        if r.start >= r.end {
            return Summary::default();
        }
        let have = self.block_base..self.block_base + c.blocks.len() as u64;
        let k0 = r.start.div_ceil(BLOCK).max(have.start);
        let k1 = (r.end / BLOCK).min(have.end);
        if k0 >= k1 {
            return scan(&c.data, first, r);
        }
        let mut s = scan(&c.data, first, r.start..k0 * BLOCK);
        for k in k0..k1 {
            s.merge(&c.blocks[(k - have.start) as usize]);
        }
        s.merge(&scan(&c.data, first, k1 * BLOCK..r.end));
        s
    }

    pub fn decimate(&self, ch: usize, p: &ViewPlan) -> Vec<f64> {
        if p.points == 0 {
            return Vec::new();
        }
        if p.bucket == 1 {
            return self.copy_range(ch, p.x0..p.x0 + p.points as u64);
        }
        (0..p.points as u64 / 2)
            .flat_map(|k| {
                let a = p.x0 + k * p.bucket;
                self.summarize(ch, a..a + p.bucket).pair()
            })
            .collect()
    }

    pub fn metrics(&self, ch: usize, r: Range<u64>) -> Option<ChannelMetrics> {
        let end = r.end.min(self.head);
        let last = self.last_finite(ch, r.start..end);
        self.summarize(ch, r).metrics(last)
    }

    fn last_finite(&self, ch: usize, r: Range<u64>) -> f64 {
        let first = self.first();
        let (a, b) = (r.start.max(first), r.end.min(self.head));
        if a >= b {
            return f64::NAN;
        }
        self.channels[ch]
            .data
            .range((a - first) as usize..(b - first) as usize)
            .rev()
            .find(|v| v.is_finite())
            .copied()
            .unwrap_or(f64::NAN)
    }

    pub fn last(&self, ch: usize) -> f64 {
        self.channels[ch].data.back().copied().unwrap_or(f64::NAN)
    }

    pub fn copy_range(&self, ch: usize, r: Range<u64>) -> Vec<f64> {
        let first = self.first();
        let a = r.start.clamp(first, self.head);
        let b = r.end.clamp(a, self.head);
        self.channels[ch]
            .data
            .range((a - first) as usize..(b - first) as usize)
            .copied()
            .collect()
    }
}

/// 分包模式：每通道保存最近一整组，新组到齐才整体替换。
#[derive(Debug, Clone, Default)]
pub struct PackageStore {
    channels: Vec<Package>,
}

#[derive(Debug, Clone, Default)]
struct Package {
    data: Vec<f64>,
    /// 已收到的组数，前端据此显示计数与刷新率
    seq: u64,
}

impl PackageStore {
    pub fn new(channel_count: usize) -> Self {
        Self {
            channels: vec![Package::default(); channel_count],
        }
    }

    pub fn channel_count(&self) -> usize {
        self.channels.len()
    }

    pub fn replace(&mut self, ch: usize, data: Vec<f64>) {
        if ch >= self.channels.len() {
            self.channels.resize_with(ch + 1, Package::default);
        }
        let p = &mut self.channels[ch];
        p.data = data;
        p.seq += 1;
    }

    /// 各通道组长可以不同，视口范围取最长的一组
    pub fn max_len(&self) -> usize {
        self.channels
            .iter()
            .map(|p| p.data.len())
            .max()
            .unwrap_or(0)
    }

    pub fn len(&self, ch: usize) -> usize {
        self.channels[ch].data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.max_len() == 0
    }

    pub fn seq(&self, ch: usize) -> u64 {
        self.channels[ch].seq
    }

    pub fn data(&self, ch: usize) -> &[f64] {
        &self.channels[ch].data
    }

    fn summarize(&self, ch: usize, r: Range<u64>) -> Summary {
        let d = self.data(ch);
        let end = (r.end as usize).min(d.len());
        let start = (r.start as usize).min(end);
        let mut s = Summary::default();
        for (i, v) in d[start..end].iter().enumerate() {
            s.push((start + i) as u64, *v);
        }
        s
    }

    /// 比最长组短的通道，尾部以 NaN 补齐（共用横轴）
    pub fn decimate(&self, ch: usize, p: &ViewPlan) -> Vec<f64> {
        if p.bucket == 1 {
            let d = self.data(ch);
            return (0..p.points)
                .map(|i| d.get(p.x0 as usize + i).copied().unwrap_or(f64::NAN))
                .collect();
        }
        (0..p.points as u64 / 2)
            .flat_map(|k| {
                let a = p.x0 + k * p.bucket;
                self.summarize(ch, a..a + p.bucket).pair()
            })
            .collect()
    }

    pub fn metrics(&self, ch: usize, r: Range<u64>) -> Option<ChannelMetrics> {
        let d = self.data(ch);
        let end = (r.end as usize).min(d.len());
        let start = (r.start as usize).min(end);
        let last = d[start..end].iter().rev().find(|v| v.is_finite());
        self.summarize(ch, r)
            .metrics(last.copied().unwrap_or(f64::NAN))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确定性伪随机（xorshift），避免引入测试依赖
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }
    }

    fn brute(all: &[f64], r: Range<u64>) -> Summary {
        let mut s = Summary::default();
        for i in r {
            s.push(i, all[i as usize]);
        }
        s
    }

    #[test]
    fn ring_keeps_newest_and_absolute_index() {
        let mut st = StreamStore::new(2, 4);
        for i in 0..6 {
            st.push_frame(&[f64::from(i), f64::from(i) * 10.0]);
        }
        assert_eq!((st.len(), st.first(), st.head()), (4, 2, 6));
        assert_eq!(st.copy_range(0, 0..100), vec![2.0, 3.0, 4.0, 5.0]);
        let m = st.metrics(0, 0..100).unwrap();
        assert!((m.mean - 3.5).abs() < 1e-9);
        assert!((m.peak_to_peak - 3.0).abs() < 1e-9);
        assert!((m.rms - (54.0f64 / 4.0).sqrt()).abs() < 1e-9);
        assert_eq!(m.last, 5.0);
    }

    #[test]
    fn summary_matches_brute_force_after_random_history() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for cap in [10usize, 63, 64, 65, 200, 1000] {
            let mut st = StreamStore::new(1, cap);
            let mut all = Vec::new();
            for step in 0..3000u64 {
                let v = match rng.below(20) {
                    0 => f64::NAN,
                    _ => rng.below(2000) as f64 - 1000.0,
                };
                all.push(v);
                st.push_frame(&[v]);
                if step == 1500 {
                    st.set_capacity(cap / 2 + 1);
                }
                if step == 2200 {
                    st.set_capacity(cap);
                }
                if step % 7 != 0 {
                    continue;
                }
                let (f, h) = (st.first(), st.head());
                let a = f + rng.below(h - f);
                let b = a + 1 + rng.below(h - a);
                let (got, want) = (st.summarize(0, a..b), brute(&all, a..b));
                assert_eq!(got.n, want.n);
                assert_eq!((got.min, got.max), (want.min, want.max));
                if want.n > 0 {
                    assert_eq!((got.min_at, got.max_at), (want.min_at, want.max_at));
                    assert!((got.mean - want.mean).abs() < 1e-6);
                    assert!((got.m2 - want.m2).abs() <= 1e-6 * want.m2.max(1.0));
                }
            }
        }
    }

    #[test]
    fn plan_never_exceeds_budget() {
        for max in [8usize, 64, 1000, 2400] {
            for span in [1u64, 7, 8, 9, 100, 1001, 5000, 65_537, 1_000_000] {
                for start in [0u64, 1, 63, 12_345] {
                    let p = plan_view(0, 2_000_000, start, start + span, max);
                    // 原始点视图两侧各多一点
                    assert!(p.points <= max + 2, "max={max} span={span} {p:?}");
                    assert!(p.x0 <= start);
                    assert!(p.x0 + p.points as u64 * p.dx >= start + span);
                }
            }
        }
        // 越界与空视口不 panic
        assert_eq!(plan_view(10, 20, 0, 5, 100).points, 0);
        assert_eq!(plan_view(10, 20, 50, 90, 100).points, 0);
        assert_eq!(plan_view(0, 0, 0, 0, 100).points, 0);
        assert_eq!(plan_view(0, 100, 0, 100, 0).points, 0);
    }

    #[test]
    fn single_spike_survives_full_zoom_out() {
        let mut st = StreamStore::new(1, 1_000_000);
        for i in 0..300_000u32 {
            st.push_frame(&[if i == 123_457 { 99.0 } else { 0.0 }]);
        }
        let p = plan_view(st.first(), st.head(), 0, st.head(), 1000);
        let d = st.decimate(0, &p);
        assert_eq!(d.iter().filter(|v| **v == 99.0).count(), 1);
    }

    #[test]
    fn following_view_does_not_shimmer() {
        let mut st = StreamStore::new(1, 5000);
        let mut rng = Rng(42);
        for _ in 0..5000 {
            st.push_frame(&[rng.below(1000) as f64]);
        }
        let snap = |st: &StreamStore| {
            let p = plan_view(st.first(), st.head(), st.head() - 4000, st.head(), 500);
            let d = st.decimate(0, &p);
            (p, d)
        };
        let (p0, d0) = snap(&st);
        for _ in 0..200 {
            st.push_frame(&[rng.below(1000) as f64]);
            let (p1, d1) = snap(&st);
            assert_eq!(p0.bucket, p1.bucket);
            // 同一绝对位置的桶必须给出同样的值（末桶还在填，除外）
            for (i, v) in d1.iter().enumerate().take(d1.len() - 2) {
                let x = p1.x0 + i as u64 * p1.dx;
                if x < p0.x0 || x + 2 * p0.bucket >= p0.end {
                    continue;
                }
                assert_eq!(*v, d0[((x - p0.x0) / p0.dx) as usize]);
            }
        }
    }

    #[test]
    fn grown_channel_backfills_gap() {
        let mut st = StreamStore::new(1, 1000);
        for i in 0..200 {
            st.push_frame(&[f64::from(i)]);
        }
        for i in 0..200 {
            st.push_frame(&[0.0, f64::from(i)]);
        }
        assert_eq!(st.channel_count(), 2);
        assert!(st.copy_range(1, 0..200).iter().all(|v| v.is_nan()));
        assert_eq!(st.metrics(1, 0..400).unwrap().count, 200);
        assert_eq!(st.metrics(0, 0..200).unwrap().max, 199.0);
    }

    #[test]
    fn metrics_accurate_with_large_bias() {
        let mut st = StreamStore::new(1, 100_000);
        for i in 0..100_000 {
            st.push_frame(&[1e9 + f64::from(i % 2) * 2.0]);
        }
        let m = st.metrics(0, 0..100_000).unwrap();
        assert!((m.std - 1.0).abs() < 1e-6, "std={}", m.std);
        assert!(StreamStore::new(1, 10).metrics(0, 0..10).is_none());
    }

    #[test]
    fn package_replaces_whole_group() {
        let mut st = PackageStore::new(1);
        st.replace(0, vec![1.0; 1024]);
        st.replace(0, vec![2.0, 3.0]);
        assert_eq!(st.data(0), &[2.0, 3.0]);
        assert_eq!(st.seq(0), 2);
        st.replace(2, vec![1.0; 5]);
        assert_eq!((st.channel_count(), st.max_len()), (3, 5));
        let p = plan_view(0, 5, 0, 5, 100);
        let d = st.decimate(0, &p);
        assert_eq!(d.len(), 5);
        assert!(d[2].is_nan());
        assert!(st.metrics(1, 0..5).is_none());
    }

    #[test]
    fn package_peak_survives_decimation() {
        let mut bins = vec![0.01; 32_768];
        bins[20_001] = 5.0;
        let mut st = PackageStore::new(1);
        st.replace(0, bins);
        let p = plan_view(0, 32_768, 0, 32_768, 1200);
        assert!(st.decimate(0, &p).contains(&5.0));
    }

    /// 手动基准：`cargo test -p maxcom-core --release store_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn store_bench() {
        for (ch, cap) in [(8usize, 100_000usize), (8, 1_000_000)] {
            let mut st = StreamStore::new(ch, cap);
            let row = vec![1.0; ch];
            let t = std::time::Instant::now();
            for _ in 0..cap + 77 {
                st.push_frame(&row);
            }
            let push = t.elapsed();
            let t = std::time::Instant::now();
            for _ in 0..20 {
                let p = plan_view(st.first(), st.head(), 0, u64::MAX, 2400);
                for c in 0..ch {
                    std::hint::black_box(st.decimate(c, &p));
                    std::hint::black_box(st.metrics(c, 0..u64::MAX));
                }
            }
            println!(
                "{ch}ch x {cap}: push {push:?}, view+metrics {:?}",
                t.elapsed() / 20
            );
        }
    }
}
