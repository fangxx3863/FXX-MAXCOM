//! 单边幅度谱。频率间隔为 fs/N，幅值按窗函数的相干增益校正。
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Window {
    Rect,
    Hann,
    Hamming,
}

#[derive(Clone, Copy, Debug, Deserialize)]
pub struct Fft {
    pub window: Window,
    pub db: bool,
    pub rate: f64,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Peak {
    pub bin: usize,
    pub frequency: f64,
    pub amplitude: f64,
}

/// 输入必须是一整段未抽稀的连续样本。缺失值不能按零补齐，否则会产生不存在的频率分量。
pub fn spectrum(data: &[f64], options: Fft) -> Result<(Vec<f64>, Option<Peak>), &'static str> {
    let n = data.len();
    if !(2..=8192).contains(&n) || !n.is_power_of_two() {
        return Err("length");
    }
    if !(0.0..=1e12).contains(&options.rate) || options.rate == 0.0 {
        return Err("rate");
    }
    if data.iter().any(|v| !v.is_finite()) {
        return Err("gap");
    }
    // 先分离直流偏置，再对交流分量加窗，避免大偏置泄漏到第一个频点。
    let mean = data.iter().sum::<f64>() / n as f64;
    let mut re = Vec::with_capacity(n);
    let mut im = vec![0.; n];
    let mut sum = 0.;
    let angle = std::f64::consts::TAU / n as f64;
    for (i, &v) in data.iter().enumerate() {
        let w = match options.window {
            Window::Rect => 1.,
            Window::Hann => 0.5 - 0.5 * (angle * i as f64).cos(),
            Window::Hamming => 0.54 - 0.46 * (angle * i as f64).cos(),
        };
        re.push((v - mean) * w);
        sum += w;
    }
    // 原位基 2 FFT。虚部初值均为零，位逆序时只需调整实部。
    for i in 0..n {
        let j = i.reverse_bits() >> (usize::BITS - n.trailing_zeros());
        if j > i {
            re.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let (sin, cos) = (-std::f64::consts::TAU / len as f64).sin_cos();
        for start in (0..n).step_by(len) {
            let (mut wr, mut wi) = (1., 0.);
            for a in start..start + len / 2 {
                let b = a + len / 2;
                let (r, i) = (wr * re[b] - wi * im[b], wi * re[b] + wr * im[b]);
                re[b] = re[a] - r;
                im[b] = im[a] - i;
                re[a] += r;
                im[a] += i;
                (wr, wi) = (wr * cos - wi * sin, wr * sin + wi * cos);
            }
        }
        len *= 2;
    }
    // 直流与奈奎斯特频点没有对应的负频率，不翻倍。主频从非直流点中选择。
    re.truncate(n / 2 + 1);
    let mut peak: Option<Peak> = None;
    for (bin, v) in re.iter_mut().enumerate() {
        let k = if bin == 0 || bin == n / 2 { 1. } else { 2. };
        let linear = if bin == 0 {
            mean.abs()
        } else {
            v.hypot(im[bin]) * k / sum
        };
        if !linear.is_finite() {
            return Err("gap");
        }
        *v = if options.db {
            20. * linear.max(1e-12).log10()
        } else {
            linear
        };
        if bin > 0 && linear > 1e-12 && peak.is_none_or(|p| *v > p.amplitude) {
            peak = Some(Peak {
                bin,
                frequency: options.rate * bin as f64 / n as f64,
                amplitude: *v,
            });
        }
    }
    Ok((re, peak))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sine_peak_respects_window_gain_and_sample_rate() {
        let data: Vec<_> = (0..1024)
            .map(|i| 12. + 2. * (std::f64::consts::TAU * 37. * i as f64 / 1024.).sin())
            .collect();
        for window in [Window::Rect, Window::Hann, Window::Hamming] {
            for db in [true, false] {
                let (bins, p) = spectrum(
                    &data,
                    Fft {
                        window,
                        db,
                        rate: 2048.,
                    },
                )
                .unwrap();
                let p = p.unwrap();
                assert_eq!(bins.len(), 513);
                if !db {
                    assert!((bins[0] - 12.).abs() < 1e-8);
                }
                assert_eq!(p.frequency, 74.);
                let expected = if db { 20. * 2_f64.log10() } else { 2. };
                assert!((p.amplitude - expected).abs() < 1e-8);
            }
        }
    }

    #[test]
    fn no_mirroring_dc_or_nyquist_or_bridging_gaps() {
        let cfg = Fft {
            window: Window::Rect,
            db: false,
            rate: 1000.,
        };
        let (bins, peak) = spectrum(&[2., 0., 2., 0.], cfg).unwrap();
        assert_eq!(bins, vec![1., 0., 1.]);
        assert_eq!(peak.unwrap().frequency, 500.);
        assert_eq!(spectrum(&[0., f64::NAN], cfg).unwrap_err(), "gap");
        assert!(spectrum(&[0.; 3], cfg).is_err());
    }
}
