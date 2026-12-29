//! 流式分析使用抽稀前的原始采样。只保存当前选择的两个信号和一条数学通道。
//! UI 取数时先复制有限的触发窗口，频谱在绘图锁外计算。
mod fft;
mod math;
mod trigger;

pub use fft::{spectrum, Fft, Peak, Window};
pub use trigger::{Edge, Mode, Status, Trigger};

use super::store::StreamStore;
use math::Expr;
use serde::{Deserialize, Serialize};
use trigger::{Sample, Scope};

#[derive(Debug, PartialEq, Deserialize)]
pub struct Config {
    pub length: usize,
    /// 通道从 0 计，None 表示数学通道。
    pub x: Option<usize>,
    pub y: Option<usize>,
    pub formula: String,
    pub trigger: Trigger,
    pub external: bool,
}

#[derive(Debug, Deserialize)]
pub struct Query {
    pub config: Config,
    pub fft: Option<Fft>,
    pub held: bool,
    /// 协议解码的点，独立于原始字节流。切换数据源时由前端重新填充。
    #[serde(default, with = "super::nullable_series")]
    pub rows: Vec<Vec<f64>>,
    #[serde(default)]
    pub seed: usize,
}

pub struct Samples {
    status: Status,
    trigger: Option<usize>,
    data: Vec<Sample>,
    fft: Option<Fft>,
}

#[derive(Debug, Serialize)]
pub struct Analysis {
    pub status: Status,
    pub trigger: Option<usize>,
    pub count: usize,
    #[serde(with = "super::nullable_series")]
    pub series: Vec<Vec<f64>>,
    pub peak: Option<Peak>,
}

impl Samples {
    pub fn analyze(self) -> Result<Analysis, &'static str> {
        let mut output = Analysis {
            status: self.status,
            trigger: self.trigger,
            count: self.data.len(),
            series: Vec::new(),
            peak: None,
        };
        if let Some(options) = self.fft {
            if self.data.is_empty() {
                return Ok(output);
            }
            let values: Vec<_> = self.data.iter().map(|p| p[0]).collect();
            let (bins, peak) = spectrum(&values, options)?;
            output.series.push(bins);
            output.peak = peak;
        } else {
            output.series = (0..3)
                .map(|i| self.data.iter().map(|p| p[i]).collect())
                .collect();
        }
        Ok(output)
    }
}

pub(super) struct Analyzer {
    pub config: Config,
    math: Option<Expr>,
    scope: Scope,
}

impl Analyzer {
    pub fn new(config: Config) -> Result<Self, &'static str> {
        if !(16..=8192).contains(&config.length)
            || !config.length.is_power_of_two()
            || config.trigger.pre >= config.length
        {
            return Err("length");
        }
        if !config.trigger.level.is_finite() {
            return Err("level");
        }
        let math = if config.formula.trim().is_empty() {
            None
        } else {
            Some(Expr::parse(&config.formula)?)
        };
        let scope = Scope::new(config.trigger, config.length);
        Ok(Self {
            config,
            math,
            scope,
        })
    }

    /// 换链路或丢字节时只清历史，保留布防，首批数据可能在下次轮询前就到齐。
    pub fn reset_stream(&mut self, keep_latched: bool) {
        if self.config.external || (keep_latched && self.scope.latched()) {
            return;
        }
        self.scope = Scope::new(self.config.trigger, self.config.length);
        if self.math.is_some() {
            self.math = Expr::parse(&self.config.formula).ok();
        }
    }

    /// 从已有环形缓冲补齐窗口，避免打开 FFT 时必须再等一个周期。
    pub fn seed(&mut self, store: &StreamStore) {
        let end = store.head();
        let start = store
            .first()
            .max(end.saturating_sub(self.config.length as u64));
        if start == end {
            return;
        }
        // 只拷贝参与计算的通道。多路输入时避免为未选择的波形复制整个窗口。
        let mut selected = vec![self.config.trigger.channel];
        selected.extend(self.config.x);
        selected.extend(self.config.y);
        if let Some(math) = &self.math {
            math.channels(&mut selected);
        }
        selected.sort_unstable();
        selected.dedup();
        let columns: Vec<_> = selected
            .into_iter()
            .filter(|&ch| ch < store.channel_count())
            .map(|ch| (ch, store.copy_range(ch, start..end)))
            .collect();
        let mut row = vec![f64::NAN; store.channel_count()];
        for i in 0..(end - start) as usize {
            for (ch, c) in &columns {
                row[*ch] = c[i];
            }
            self.feed(&row, true);
        }
    }

    pub fn feed(&mut self, row: &[f64], seed: bool) {
        if self.scope.latched() {
            return;
        }
        let math = self.math.as_mut().map_or(f64::NAN, |e| e.eval(row));
        let get = |i: usize| row.get(i).copied().unwrap_or(f64::NAN);
        self.scope.feed(
            [
                self.config.x.map_or(math, get),
                self.config.y.map_or(math, get),
                math,
            ],
            get(self.config.trigger.channel),
            seed,
        );
    }

    pub fn snapshot(&self, fft: Option<Fft>) -> Samples {
        let (status, trigger, mut data) = self.scope.snapshot();
        if fft.is_some() && data.len() < self.config.length {
            data.clear();
        }
        Samples {
            status,
            trigger,
            data,
            fft,
        }
    }
}
