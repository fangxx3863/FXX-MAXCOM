//! 会话发现、连接管理、串口引脚与自动重连。

use crate::server::{blocking, json, MaxcomMcp};
use maxcom_engine::session::{ConnPhase, ConnState};
use maxcom_engine::transport::ConnConfig;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// 只指定会话（其余参数缺省）
#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct SessionRef {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ConnectParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 连接配置（与 documents/02-contracts/transport.schema.json 同构）
    pub config: ConnConfig,
    /// 等待连接建立的最长毫秒数（默认 30000；SSH 握手最坏 20s，故不宜过小）
    #[serde(default)]
    pub timeout_ms: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CloseSessionParams {
    /// 要关闭的会话 id
    pub session: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetPinParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// true = 置位，false = 清除
    pub on: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetAutoReconnectParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    pub on: bool,
}

#[derive(Debug, Serialize)]
struct SessionView {
    id: String,
    connected: bool,
    phase: ConnPhase,
    label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    tcp_peer: Option<String>,
    /// 是否是用户当前正在查看的页面（= 省略 `session` 时工具的作用对象）
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    attempt: u32,
}

impl SessionView {
    fn of(id: &str, st: ConnState, active: bool) -> Self {
        Self {
            id: id.to_string(),
            connected: st.connected,
            phase: st.phase,
            label: st.label,
            tcp_peer: st.tcp_peer,
            active,
            error: st.error,
            attempt: st.attempt,
        }
    }
}

#[tool_router(router = session_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "list_sessions",
        description = "列出 MAXCOM 当前的所有会话（界面标签页 + AI 自建的会话）及各自连接状态。\
                       操作某个会话前先用它确认会话 id。"
    )]
    pub async fn list_sessions(&self) -> Result<String, String> {
        // 在这里排序而不是在 Backend 实现里：工具输出必须确定。
        // 否则 HashMap（Tauri 侧）与 Vec（测试侧）会给出不同顺序，
        // 同一次提问在不同实现下返回不同结果，对 LLM 是纯粹的噪声。
        let mut ids = self.backend.list_sessions();
        ids.sort();
        let active = self.backend.active_session();
        let views: Vec<SessionView> = ids
            .into_iter()
            .filter_map(|id| {
                let st = self.backend.session(&id)?.conn_state();
                let is_active = active.as_deref() == Some(id.as_str());
                Some(SessionView::of(&id, st, is_active))
            })
            .collect();
        json(&views)
    }

    #[tool(
        name = "server_info",
        description = "返回本 MCP 服务的自描述信息：端点、版本、默认作用会话、可用传输类型与\
                       典型调用顺序。不确定从哪开始时先调它。"
    )]
    pub async fn server_info(&self) -> Result<String, String> {
        let sessions = self.backend.list_sessions();
        let active = self.backend.active_session();
        json(&serde_json::json!({
            "name": "maxcom",
            "version": self.backend.app_version(),
            "endpoint": self.endpoint,
            "default_session": self.default_session(),
            "user_page_session": active,
            "default_session_rule": "省略 session 的工具作用于 user_page_session（用户在界面上\
                                     正在查看的页面），因此 AI 的连接/收发会实时显示在他眼前；\
                                     user_page_session 为 null 时回退到专用会话 \"mcp\"。\
                                     显式传入一个不存在的 id 会新建**无界面**的独立会话。",
            "tool_count": self.tool_router.list_all().len(),
            "sessions": sessions,
            "transports": [
                "serial", "tcp_client", "tcp_server", "udp_client", "ssh", "telnet", "rtt", "winusb", "hid"
            ],
            "suggested_flow": [
                "list_serial_ports / list_usb_devices / list_hid_devices / list_probes 挑选设备",
                "connect 建立连接（config.type 决定传输类型；省略 session 即操作用户当前页面）",
                "send 发送命令（newline 可自动补 \\r\\n）",
                "read_io 读取最近收发字节（先取 max_seq，再以此为 since_seq 续读）",
                "get_stats / get_plot_snapshot 看统计与波形；flash_firmware 烧录",
            ],
            "safety": "服务仅监听回环地址；本工具可读写串口并烧录固件，请确认目标设备无误再操作。",
        }))
    }

    // ── 会话状态（只读） ──

    #[tool(
        name = "get_session_status",
        description = "查询单个会话的连接阶段（disconnected/connecting/reconnecting/connected/\
                       failed/cancelled）、连接标签与最近一次错误。TCP 服务器监听时 connected=true，有客户端时返回 tcp_peer。"
    )]
    pub async fn get_session_status(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let active = self.backend.active_session().as_deref() == Some(id.as_str());
        json(&SessionView::of(&id, mgr.conn_state(), active))
    }

    #[tool(
        name = "get_stats",
        description = "查询会话的收发统计：RX/TX 累计字节与速率等。用于判断链路是否真的在\
                       收数据、以及吞吐量。"
    )]
    pub async fn get_stats(&self, Parameters(p): Parameters<SessionRef>) -> Result<String, String> {
        let (_id, mgr) = self.existing(p.session.as_deref())?;
        json(&mgr.stats())
    }

    // ── 会话控制（写入） ──

    #[tool(
        name = "connect",
        description = "建立连接。config.type 决定传输：serial / tcp_client / tcp_server / udp_client / ssh / \
                       telnet / rtt / winusb / hid。tcp_server 在本地 IP 和端口上监听，默认 127.0.0.1，\
                       同时只接入一台客户端，绑定成功即返回，tcp_peer 为空时等待接入。省略 session 时**作用于用户当前查看的页面**\
                       —— 连接状态、收发数据会实时显示在他的界面上（这是推荐用法）。调用会等待\
                       连接建立完成（最长 timeout_ms）并返回最终状态，失败原因在 error 字段。"
    )]
    pub async fn connect(
        &self,
        Parameters(p): Parameters<ConnectParams>,
    ) -> Result<String, String> {
        let id = p.session.clone().unwrap_or_else(|| self.default_session());
        let target = describe(&p.config);
        let timeout = Duration::from_millis(p.timeout_ms.unwrap_or(30_000).clamp(100, 120_000));
        let mgr = self.mgr(&id).await?;

        // 单连接设计（ADR-0016）：先给出可操作的提示，而不是把引擎的
        // 「已有活动连接（单连接设计，先断开再连）」原样抛给 LLM 让它猜。
        if mgr.is_connected() {
            return Err(format!(
                "会话 {id} 已连接（MAXCOM 每个会话只支持一条连接）。\
                 先调用 disconnect 断开，或显式指定另一个 session id 另开一条不影响界面的链路。"
            ));
        }
        mgr.begin_connect(p.config)?;

        // 只等 connecting 阶段：连上/失败/被取消都会立刻跳出，
        // 因此正常情况几乎不耗时间，只有真正握手才等到超时。
        let mut st = mgr.conn_state();
        let deadline = Instant::now() + timeout;
        while st.phase == ConnPhase::Connecting && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(25)).await;
            st = mgr.conn_state();
        }
        let timed_out = st.phase == ConnPhase::Connecting;
        let active = self.backend.active_session().as_deref() == Some(id.as_str());
        let view = SessionView::of(&id, st, active);
        json(&serde_json::json!({
            "session": view.id,
            "target": target,
            "connected": view.connected,
            "phase": view.phase,
            "label": view.label,
            "tcp_peer": view.tcp_peer,
            "error": view.error,
            "attempt": view.attempt,
            "timed_out": timed_out,
            "on_user_page": view.active,
        }))
    }

    #[tool(
        name = "cancel_connect",
        description = "取消进行中的连接尝试（例如目标不可达时正在握手）。立即返回；\
                       迟到的握手成功结果会被丢弃。"
    )]
    pub async fn cancel_connect(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let cancelled = mgr.cancel_connect();
        json(&serde_json::json!({ "session": id, "cancelled": cancelled }))
    }

    #[tool(
        name = "disconnect",
        description = "断开当前会话（含中止自动重连与进行中的连接尝试），保留会话对象本身。"
    )]
    pub async fn disconnect(
        &self,
        Parameters(p): Parameters<SessionRef>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        blocking(move || mgr.disconnect()).await?;
        json(&serde_json::json!({ "session": id, "ok": true, "action": "disconnect" }))
    }

    #[tool(
        name = "close_session",
        description = "关闭会话。你自己创建的会话：断开连接并移除，之后不再出现在 \
                       list_sessions 中（removed = true）。用户界面上标签页的会话：只断开连接，\
                       标签页及其设置、未保存的捕获都保留（removed = false）。"
    )]
    pub async fn close_session(
        &self,
        Parameters(p): Parameters<CloseSessionParams>,
    ) -> Result<String, String> {
        let id = p.session;
        let backend = self.backend.clone();
        let id2 = id.clone();
        let removed = blocking(move || backend.close_session(&id2)).await?;
        json(&serde_json::json!({
            "session": id, "ok": true, "action": "close_session", "removed": removed
        }))
    }

    #[tool(
        name = "set_dtr",
        description = "设置串口 DTR 引脚电平（部分开发板靠它复位/进入下载模式）。\
                       对非串口传输无效。重连后会自动重放。"
    )]
    pub async fn set_dtr(&self, Parameters(p): Parameters<SetPinParams>) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.set_dtr(p.on)?;
        json(&serde_json::json!({ "session": id, "dtr": p.on }))
    }

    #[tool(
        name = "set_rts",
        description = "设置串口 RTS 引脚电平。对非串口传输无效。重连后会自动重放。"
    )]
    pub async fn set_rts(&self, Parameters(p): Parameters<SetPinParams>) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.set_rts(p.on)?;
        json(&serde_json::json!({ "session": id, "rts": p.on }))
    }

    #[tool(
        name = "set_auto_reconnect",
        description = "开关掉线自动重连。关闭后掉线即终结会话（需要手动重新 connect）。"
    )]
    pub async fn set_auto_reconnect(
        &self,
        Parameters(p): Parameters<SetAutoReconnectParams>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.set_auto_reconnect(p.on);
        mgr.announce_options();
        json(&serde_json::json!({ "session": id, "auto_reconnect": p.on }))
    }
}

/// 连接配置的人类可读摘要（回填给 AI 便于自检"连的是不是我以为的那个设备"）
fn describe(config: &ConnConfig) -> String {
    match config {
        ConnConfig::Serial { port, baud, .. } => format!("串口 {port} @ {baud}"),
        ConnConfig::TcpClient { host, port } => format!("TCP {host}:{port}"),
        ConnConfig::TcpServer { host, port } => {
            let host = host.trim_matches(['[', ']']);
            if host.contains(':') {
                format!("TCP Server [{host}]:{port}")
            } else {
                format!("TCP Server {host}:{port}")
            }
        }
        ConnConfig::UdpClient { host, port } => format!("UDP {host}:{port}"),
        ConnConfig::Ssh {
            host,
            port,
            username,
            ..
        } => format!("SSH {username}@{host}:{port}"),
        ConnConfig::Telnet { host, port, .. } => format!("Telnet {host}:{port}"),
        ConnConfig::Rtt { chip, .. } => format!(
            "RTT {}",
            if chip.trim().is_empty() {
                "auto"
            } else {
                chip.trim()
            }
        ),
        ConnConfig::Winusb { vid, pid, .. } => format!("WinUSB {vid:04X}:{pid:04X}"),
        ConnConfig::Hid { vid, pid, .. } => format!("HID {vid:04X}:{pid:04X}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describe_covers_every_transport() {
        // 穷举所有变体：新增传输时这里编译不过也就提醒补 describe
        let cases = [
            ConnConfig::Serial {
                port: "COM7".into(),
                baud: 115200,
                data_bits: 8,
                parity: Default::default(),
                stop_bits: Default::default(),
                flow_control: Default::default(),
            },
            ConnConfig::TcpClient {
                host: "127.0.0.1".into(),
                port: 5000,
            },
            ConnConfig::UdpClient {
                host: "127.0.0.1".into(),
                port: 5001,
            },
            ConnConfig::Ssh {
                host: "h".into(),
                port: 22,
                username: "u".into(),
                password: String::new(),
                options: Default::default(),
                cols: None,
                rows: None,
            },
            ConnConfig::Telnet {
                host: "h".into(),
                port: 23,
                cols: None,
                rows: None,
            },
            ConnConfig::Rtt {
                probe_selector: String::new(),
                chip: "rp2040".into(),
                up_channel: 0,
                down_channel: 0,
                rtt_address: None,
            },
            ConnConfig::Winusb {
                vid: 0x1234,
                pid: 0x5678,
                interface: None,
                out_ep: 0,
                in_ep: 0,
                serial: None,
            },
            ConnConfig::Hid {
                vid: 0x1234,
                pid: 0x5678,
                serial: None,
                report_id: 0,
                strip_report_id: true,
                interface: None,
                usage_page: None,
                usage: None,
            },
            ConnConfig::TcpServer {
                host: "::1".into(),
                port: 8888,
            },
        ];
        assert_eq!(describe(cases.last().unwrap()), "TCP Server [::1]:8888");
        for c in &cases {
            let s = describe(c);
            assert!(!s.is_empty(), "{c:?} 的摘要为空");
        }
        assert!(describe(&cases[0]).contains("COM7"));
        assert!(describe(&cases[5]).contains("rp2040"));
    }
}
