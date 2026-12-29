//! X/Y/ZMODEM 文件传输。

use super::session::SessionRef;
use crate::server::{blocking, json, MaxcomMcp};
use maxcom_engine::transport::ModemProtocol;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use std::sync::{Arc, Mutex};

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ModemParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 文件传输协议
    pub protocol: ModemProtocol,
    /// 本地文件绝对路径
    pub path: String,
}

#[tool_router(router = modem_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "modem_transfer",
        description = "在当前会话链路上做 X/Y/ZMODEM 文件传输（常见于设备 Bootloader 升级）。\
                       传输期间链路被协议独占：会话会先断开、再用同一配置重开，结束后自动重连恢复\
                       （设备重启中则由自动重连接手）。只有设备确认收齐整个文件才返回成功。\
                       本调用会阻塞到传输结束（最多等 60 秒让设备就绪）；期间 disconnect 会中止传输。"
    )]
    pub async fn modem_transfer(
        &self,
        Parameters(p): Parameters<ModemParams>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let protocol = p.protocol;
        let path = p.path;
        let (result, events) = blocking(move || {
            let events: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            let r = mgr.modem_transfer(protocol, path, move |pr| {
                if let Ok(mut g) = sink.lock() {
                    g.push(serde_json::json!({
                        "kind": pr.kind.to_string(),
                        "operation": pr.operation.clone(),
                        "size": pr.size,
                        "total": pr.total,
                        "message": pr.message.clone(),
                    }));
                }
            });
            (r, events)
        })
        .await?;

        let events = events.lock().unwrap();
        let tail_from = events.len().saturating_sub(20);
        json(&serde_json::json!({
            "session": id,
            "protocol": format!("{protocol:?}").to_ascii_lowercase(),
            "ok": result.is_ok(),
            "message": match result { Ok(()) => "传输完成".to_string(), Err(e) => e },
            "progress_events": events.len(),
            "last_events": &events[tail_from..],
        }))
    }

    #[tool(
        name = "cancel_modem_transfer",
        description = "强制停止进行中的 X/Y/ZMODEM 传输（协议层在下一轮轮询时退出）。\
                       无传输进行时调用无害。"
    )]
    pub async fn cancel_modem_transfer(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.cancel_modem_transfer();
        json(&serde_json::json!({ "session": id, "ok": true, "action": "cancel_modem_transfer" }))
    }
}
