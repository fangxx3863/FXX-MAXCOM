//! 二进制接收捕获。

use super::session::SessionRef;
use crate::server::{blocking, json, MaxcomMcp};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SaveCaptureParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 目标文件绝对路径
    pub path: String,
}

#[tool_router(router = capture_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "get_capture_state",
        description = "查询二进制接收捕获状态：(capturing 是否捕获中, bytes 已捕获字节, \
                       dropped 超限丢弃字节)。"
    )]
    pub async fn get_capture_state(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let (capturing, bytes, dropped) = mgr.capture_state();
        json(&serde_json::json!({
            "session": id, "capturing": capturing, "bytes": bytes, "dropped": dropped
        }))
    }

    #[tool(
        name = "start_capture",
        description = "开始把接收数据流式捕获为二进制文件（存临时目录，分块落盘，不占内存）。\
                       结束后用 save_capture 落盘、或 cancel_capture 丢弃。"
    )]
    pub async fn start_capture(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.start_capture()?;
        mgr.announce_options();
        let (capturing, bytes, dropped) = mgr.capture_state();
        json(&serde_json::json!({
            "session": id, "capturing": capturing, "bytes": bytes, "dropped": dropped
        }))
    }

    #[tool(
        name = "save_capture",
        description = "停止捕获并把已捕获数据写入目标绝对路径，返回写入字节数。写入失败时数据不丢，\
                       可换个路径重试，或用 cancel_capture 丢弃。"
    )]
    pub async fn save_capture(
        &self,
        Parameters(p): Parameters<SaveCaptureParams>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let path = p.path;
        let path2 = path.clone();
        let bytes = blocking(move || {
            let res = mgr.save_capture(&path2);
            mgr.announce_options();
            res
        })
        .await??;
        json(&serde_json::json!({ "session": id, "path": path, "bytes": bytes }))
    }

    #[tool(
        name = "cancel_capture",
        description = "取消捕获并丢弃临时文件（不落盘）。"
    )]
    pub async fn cancel_capture(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.cancel_capture();
        mgr.announce_options();
        json(&serde_json::json!({ "session": id, "ok": true, "action": "cancel_capture" }))
    }
}
