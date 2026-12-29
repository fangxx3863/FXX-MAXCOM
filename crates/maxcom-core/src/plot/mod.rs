//! 绘图引擎（PLT，ADR-0015：订阅原始流，不经分包）。
//!
//! - [`format`]：数据格式配置 DTO（契约 plot-config.schema.json，R6）
//! - [`parser`]：Simple Binary / ASCII / 自定义帧解析器 + 数据错位跳过（INV-2 本地游标）
//! - [`store`]：绝对序号寻址的滚动缓冲与分包缓冲，min/max 分桶抽稀
//! - [`buffer`]：以上三者的门面，引擎只与它打交道
//!
//! [`analysis`] 可对逐点通道做本机分析。设备给出的整组频谱仍走分包路径（ADR-0025）。

pub mod analysis;
pub mod ascii;
pub mod ascii_line;
pub mod buffer;
pub mod format;
pub mod number;
pub mod parser;
mod source;
pub mod store;
mod wire;

pub use store::ChannelMetrics;
pub use wire::nullable_series;

/// 单帧采样结果：各通道一个值
pub type Frame = Vec<f64>;

/// 通道描述：名字与单位（无则为空串，前端回退 CHn）
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChannelInfo {
    pub name: String,
    pub unit: String,
}

/// 解析产物。两种模式对应两种事件，存储层据此决定「追加」还是「整组替换」。
#[derive(Debug, Clone, PartialEq)]
pub enum PlotEvent {
    /// 逐点：一行 = 各通道一个点，下标即通道号。
    /// 行宽等于当时的通道数；变宽 = 新增通道（历史补 NaN），变窄 = 列结构已换。
    Row(Frame),
    /// 分包：一行 = 某个通道的一整组样本，整组替换该通道
    Package { channel: usize, data: Vec<f64> },
    /// 列结构已换：此后的行不再与已画的列对应，波形从头开始。
    /// 单看行宽不够——减一列的同时又多出一个带名通道，行宽是不变的。
    Relayout,
}

/// 解析预览：最近一行原文与识别结果，供用户核对「到底解析成了什么」
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LinePreview {
    /// 原文（已解码，过长截断）
    pub raw: String,
    pub fields: Vec<PreviewField>,
    /// 本行是否出图
    pub accepted: bool,
    /// 未出图的原因代码（前端翻译），出图时为 None
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PreviewField {
    pub name: String,
    /// 非有限值序列化为 null
    pub value: Option<f64>,
    pub unit: String,
}
