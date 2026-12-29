//! MCP 工具集：把 MAXCOM 的枚举 / 会话 / 数据 / 烧录能力暴露为 MCP tools（ADR-0021）。
//!
//! 设计取舍（为什么长这样）：
//!
//! 1. **工具输出是 JSON 文本**，不是 `Json<T>` 结构化输出。结构化输出要求返回类型
//!    派生 `JsonSchema`，那会把 schemars 一路传染到 `maxcom-core`（`StatsSnapshot`、
//!    `ChannelMetrics`…）。入参 schema 才是决定 LLM 调用准确率的部分，所以只在入参上
//!    付出这个代价；出参用 JSON 文本，信息一点不少。
//! 2. **入参直接复用引擎 DTO**（`ConnConfig` / `FlashConfig` / `ModemProtocol`，
//!    经 `maxcom-engine/schema` 派生 `JsonSchema`）。若在 MCP 侧镜像一份，就会出现
//!    「契约文档 / 引擎 / AI 工具」三份定义互相漂移 —— 这是这类项目最典型的长期腐化。
//! 3. **只读工具与写入工具走不同的会话获取路径**：只读用 `session()`（拼错就报错），
//!    写入用 `session_or_create()`（允许 AI 自建会话来开端口）。

mod tools;

use crate::backend::Backend;
use maxcom_engine::session::SessionManager;
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::{tool_handler, ServerHandler};
use serde::Serialize;
use std::sync::Arc;

/// 未显式指定会话时使用的专用会话 id。
///
/// 刻意用一个固定名字而不是每次自动生成：AI 的多次调用之间是**无状态**的，
/// 「上次那个会话」必须靠一个可预测的名字接续，否则第二次调用就会对着空会话读。
pub const DEFAULT_SESSION: &str = "mcp";

/// MAXCOM MCP 服务端。每个 MCP 会话克隆一份，共享同一个 [`Backend`]。
#[derive(Clone)]
pub struct MaxcomMcp {
    backend: Arc<dyn Backend>,
    endpoint: Option<String>,
    tool_router: ToolRouter<Self>,
}

impl MaxcomMcp {
    pub fn new(backend: Arc<dyn Backend>) -> Self {
        Self {
            backend,
            endpoint: None,
            tool_router: Self::tool_router(),
        }
    }

    /// 附带对外端点（`server_info` 展示用；绑定端口后才可知）
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    /// 省略 `session` 时的目标会话：**用户在界面上正在查看的那个页面**。
    ///
    /// 这是刻意的默认值，不是图省事。MCP 若默认在自己另开的隐藏会话里操作，会出现
    /// 两个问题：① 用户在界面上什么都看不到（AI 说"已连接"而他眼前还是未连接）；
    /// ② **串口是独占资源**，AI 打开后用户再点「连接」同一端口必然失败。
    /// 把默认目标对准用户当前页面，两个问题同时消失 —— 拿到的是同一个 `SessionManager`，
    /// 事件按 session 路由，界面的指示灯 / 收发区 / 终端 / 统计全部自动跟上。
    ///
    /// 回退到 [`DEFAULT_SESSION`] 只在「前端尚未把活动会话同步过来」时发生
    /// （应用启动瞬间），那时会建一个无界面的会话 —— 与旧的单会话方案相比没有退化。
    fn default_session(&self) -> String {
        self.backend
            .active_session()
            .unwrap_or_else(|| DEFAULT_SESSION.to_string())
    }

    /// 同名的旧会话还在断开时要等它完成，所以放到后台线程
    async fn mgr(&self, id: &str) -> Result<Arc<SessionManager>, String> {
        let (backend, id) = (self.backend.clone(), id.to_string());
        blocking(move || backend.session_or_create(&id)).await
    }

    /// 取已存在的会话；不存在则报错（只读工具用，避免对着空会话反复读）
    fn existing(&self, session: Option<&str>) -> Result<(String, Arc<SessionManager>), String> {
        let id = session
            .map(str::to_string)
            .unwrap_or_else(|| self.default_session());
        match self.backend.session(&id) {
            Some(m) => Ok((id, m)),
            None => Err(format!(
                "会话不存在: {id}（可用 list_sessions 查看当前会话；控制类工具会自动创建会话）"
            )),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MaxcomMcp {}

/// 把阻塞型引擎调用丢到阻塞线程池（枚举串口/USB 可能耗时上百毫秒，烧录可达数十秒）
async fn blocking<T, F>(f: F) -> Result<T, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| format!("后台任务异常: {e}"))
}

fn json<T: Serialize + ?Sized>(v: &T) -> Result<String, String> {
    serde_json::to_string_pretty(v).map_err(|e| format!("序列化结果失败: {e}"))
}
