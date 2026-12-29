use super::Frame;
use regex::Regex;
use serde::Serialize;
use std::{collections::HashMap, sync::LazyLock};

#[derive(Debug, Serialize)]
pub struct Reading {
    pub name: String,
    pub value: f64,
    pub unit: String,
}

struct Signal {
    name: String,
    unit: String,
    signed: bool,
    scale: f64,
    offset: f64,
    /// 预计算从最低有效位到最高有效位的 DBC 位编号。
    bits: Vec<usize>,
}

impl Signal {
    fn read(&self, data: &[u8]) -> Option<Reading> {
        let mut raw = 0u64;
        for (index, &bit) in self.bits.iter().enumerate() {
            let v = (data.get(bit / 8)? >> (bit % 8)) & 1;
            raw |= (v as u64) << index;
        }
        let number = if self.signed {
            let shift = 64 - self.bits.len();
            (((raw << shift) as i64) >> shift) as f64
        } else {
            raw as f64
        };
        let value = number * self.scale + self.offset;
        value.is_finite().then(|| Reading {
            name: self.name.clone(),
            unit: self.unit.clone(),
            value,
        })
    }
}

#[derive(Default)]
pub struct Dbc {
    messages: HashMap<(u32, bool), Vec<Signal>>,
}

static HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^BO_\s+([0-9]+)\s+\S+\s*:\s*([0-9]+)\b").unwrap());
static SIGNAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^SG_\s+(\w+)\s*:\s*(\d+)\|(\d+)@([01])([+-])\s*",
        r"\(\s*([^,\s]+)\s*,\s*([^\)\s]+)\s*\)\s*",
        r#"(?:\[[^\]]*\]\s*)?"([^"]*)""#
    ))
    .unwrap()
});

impl Dbc {
    /// 经典 CAN 的整数信号子集。无法正确处理的信号（如复用）报告行号，避免伪造读数。
    pub fn parse(text: &str) -> Result<Self, usize> {
        let mut db = Self::default();
        let mut message = None;
        let mut count = 0;
        for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
            let n = index + 1;
            let line = line.trim();
            match line.split_whitespace().next() {
                Some("BO_") => {
                    let m = HEADER.captures(line).ok_or(n)?;
                    let raw = m[1].parse::<u32>().map_err(|_| n)?;
                    let id = raw & 0x7fff_ffff;
                    let size = m[2].parse::<usize>().map_err(|_| n)?;
                    if id > 0x1fff_ffff || size > 8 {
                        return Err(n);
                    }
                    let key = (id, raw != id || id > 0x7ff);
                    if db.messages.insert(key, Vec::new()).is_some() {
                        return Err(n);
                    }
                    message = Some((key, size * 8));
                }
                Some("SG_") => {
                    let (key, limit) = message.ok_or(n)?;
                    let signals = db.messages.get_mut(&key).ok_or(n)?;
                    let m = SIGNAL.captures(line).ok_or(n)?;
                    let start = m[2].parse::<usize>().map_err(|_| n)?;
                    let len = m[3].parse::<usize>().map_err(|_| n)?;
                    let scale = m[6].parse::<f64>().map_err(|_| n)?;
                    let offset = m[7].parse::<f64>().map_err(|_| n)?;
                    if start >= limit
                        || !(1..=64).contains(&len)
                        || !scale.is_finite()
                        || !offset.is_finite()
                        // 名称和单位随每条读数重复序列化，不能让单个字段放大整批响应。
                        || m[1].len() > 128
                        || m[8].len() > 128
                        || signals.len() >= 64
                        || signals.iter().any(|s| s.name == m[1])
                    {
                        return Err(n);
                    }
                    let mut bits = Vec::with_capacity(len);
                    let motorola = &m[4] == "0";
                    let mut bit = start;
                    for _ in 0..len {
                        if bit >= limit {
                            return Err(n);
                        }
                        bits.push(bit);
                        // DBC Motorola 起点为 MSB，位 0 的下一位是下一字节的位 7。
                        bit = if !motorola {
                            bit + 1
                        } else if bit.is_multiple_of(8) {
                            bit + 15
                        } else {
                            bit - 1
                        };
                    }
                    if motorola {
                        bits.reverse();
                    }
                    signals.push(Signal {
                        name: m[1].into(),
                        unit: m[8].into(),
                        signed: &m[5] == "-",
                        scale,
                        offset,
                        bits,
                    });
                    count += 1;
                }
                Some("SIG_VALTYPE_") if line.contains(':') => return Err(n),
                _ => {}
            }
        }
        if count == 0 {
            return Err(0);
        }
        Ok(db)
    }

    pub(super) fn read(&self, frame: &Frame) -> Vec<Reading> {
        self.messages
            .get(&(frame.id, frame.extended))
            .into_iter()
            .flatten()
            .filter_map(|signal| signal.read(&frame.data))
            .collect()
    }
}
