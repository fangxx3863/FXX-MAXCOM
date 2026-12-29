//! 读取绘图通道与波形快照。

use super::session::SessionRef;
use crate::server::{json, MaxcomMcp};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PlotParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 每通道最多返回的点数（默认 1000，上限 100000）
    #[serde(default)]
    pub max_points: Option<u32>,
}

#[tool_router(router = plot_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "get_plot_snapshot",
        description = "读取绘图页的最新通道数据快照（各通道抽稀后的点序列、点数、单位与通道指标）。\
                       抽稀为分桶最小/最大值，均值等统计请看 metrics，不要自行由点序列计算；\
                       null 表示该处无有效数据。\
                       读取前需先通过前端界面或连接配置选好数据格式。"
    )]
    pub async fn get_plot_snapshot(
        &self,
        Parameters(p): Parameters<PlotParams>,
    ) -> Result<String, String> {
        let (_id, mgr) = self.existing(p.session.as_deref())?;
        let max_points = p.max_points.unwrap_or(1000).clamp(1, 100_000) as usize;
        json(&mgr.plot_snapshot(max_points))
    }

    #[tool(
        name = "get_plot_stats",
        description = "取当前绘图缓冲区内每个通道的有效样本数 count、均值 mean、总体标准差 std、min/max、峰峰值 peak_to_peak 和最新有限值 last，不传回波形点。"
    )]
    pub async fn get_plot_stats(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        // metrics 在原始点上计算，与快照的抽稀点数无关。
        let plot = mgr.plot_snapshot(2);
        let channels:Vec<_>=(0..plot.channel_count).map(|index|{
            let m=plot.metrics.get(index).and_then(Option::as_ref);
            serde_json::json!({
                "index":index,
                "name":plot.channel_names.get(index).filter(|s|!s.is_empty()).cloned().unwrap_or_else(||format!("CH{}",index+1)),
                "unit":plot.channel_units.get(index).map(String::as_str).unwrap_or(""),
                "count":m.map_or(0,|m|m.count),
                "mean":m.map(|m|m.mean),
                "std":m.map(|m|m.std),
                "min":m.map(|m|m.min),
                "max":m.map(|m|m.max),
                "peak_to_peak":m.map(|m|m.peak_to_peak),
                "last":m.map(|m|m.last),
            })
        }).collect();
        json(
            &serde_json::json!({"session":id,"total_points":plot.total_points,"channels":channels}),
        )
    }
}
