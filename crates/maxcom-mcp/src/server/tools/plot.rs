//! 读取绘图通道与波形快照。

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
}
