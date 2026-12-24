//! 非有限值的序列化约定：NaN/±Inf ↔ JSON `null`。
//!
//! serde_json 写出 NaN 时就是 `null`，但读回 `f64` 会报错；前端若把 `null` 当数字用
//! 又会变成 0（凭空多出一个尖峰）。两头统一成「null = 断点」，曲线在该处断开。

use serde::{Deserialize, Deserializer, Serialize, Serializer};

fn wrap(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// `#[serde(with = "nullable")]`，用于单个 `f64`
pub mod nullable {
    use super::*;
    pub fn serialize<S: Serializer>(v: &f64, s: S) -> Result<S::Ok, S::Error> {
        wrap(*v).serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<f64, D::Error> {
        Ok(Option::<f64>::deserialize(d)?.unwrap_or(f64::NAN))
    }
}

/// `#[serde(with = "nullable_series")]`，用于 `Vec<Vec<f64>>`
pub mod nullable_series {
    use super::*;
    use serde::ser::SerializeSeq;

    struct Row<'a>(&'a [f64]);
    impl Serialize for Row<'_> {
        fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            let mut seq = s.serialize_seq(Some(self.0.len()))?;
            for v in self.0 {
                seq.serialize_element(&wrap(*v))?;
            }
            seq.end()
        }
    }
    pub fn serialize<S: Serializer>(v: &[Vec<f64>], s: S) -> Result<S::Ok, S::Error> {
        let mut seq = s.serialize_seq(Some(v.len()))?;
        for row in v {
            seq.serialize_element(&Row(row))?;
        }
        seq.end()
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Vec<f64>>, D::Error> {
        Ok(Vec::<Vec<Option<f64>>>::deserialize(d)?
            .into_iter()
            .map(|r| r.into_iter().map(|v| v.unwrap_or(f64::NAN)).collect())
            .collect())
    }
}
