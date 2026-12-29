//! 跨领域的工具契约、真实会话与 TCP 回环测试。

use super::io::{ReadIoParams, SendParams, SetLogOptionsParams};
use super::session::{CloseSessionParams, ConnectParams, SessionRef, SetAutoReconnectParams};
use crate::backend::{Backend, TestBackend};
use crate::server::{MaxcomMcp, DEFAULT_SESSION};
use maxcom_core::framing::TimestampMode;
use maxcom_engine::session::{ConnState, LogOptions, SessionManager};
use maxcom_engine::transport::ConnConfig;
use rmcp::handler::server::wrapper::Parameters;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

// 保留拆分前的所有入口与参数，允许随后添加新工具和可选参数。
#[test]
fn merged_router_preserves_existing_tools_and_parameters() {
    let router = MaxcomMcp::tool_router();
    let existing: &[(&str, &[&str])] = &[
        ("cancel_capture", &["session"]),
        ("cancel_connect", &["session"]),
        ("cancel_modem_transfer", &["session"]),
        ("clear_log", &["session"]),
        ("close_session", &["session"]),
        ("connect", &["config", "session", "timeout_ms"]),
        ("disconnect", &["session"]),
        (
            "flash_firmware",
            &[
                "bin_base_address",
                "chip",
                "chip_erase",
                "format",
                "path",
                "probe_selector",
                "reset",
                "verify",
            ],
        ),
        ("get_capture_state", &["session"]),
        ("get_plot_snapshot", &["max_points", "session"]),
        ("get_session_status", &["session"]),
        ("get_stats", &["session"]),
        ("list_chips", &["family"]),
        ("list_hid_devices", &[]),
        ("list_probes", &[]),
        ("list_serial_ports", &[]),
        ("list_sessions", &[]),
        ("list_usb_devices", &[]),
        ("modem_transfer", &["path", "protocol", "session"]),
        (
            "read_io",
            &[
                "dir",
                "format",
                "max_bytes",
                "session",
                "since_seq",
                "wait_ms",
            ],
        ),
        ("save_capture", &["path", "session"]),
        ("send", &["echo", "hex", "newline", "session", "text"]),
        ("server_info", &[]),
        ("set_auto_reconnect", &["on", "session"]),
        ("set_dtr", &["on", "session"]),
        (
            "set_log_options",
            &[
                "encoding",
                "idle_timeout_ms",
                "session",
                "split_mode",
                "timestamp_mode",
            ],
        ),
        ("set_rts", &["on", "session"]),
        ("start_capture", &["session"]),
    ];
    for &(name, keys) in existing {
        let tool = router
            .get(name)
            .unwrap_or_else(|| panic!("遗漏工具 {name}"));
        for &key in keys {
            assert!(
                tool.input_schema["properties"].get(key).is_some(),
                "{name} 遗漏参数 {key}"
            );
        }
    }
}

fn server_with(backend: TestBackend) -> MaxcomMcp {
    let backend: Arc<dyn Backend> = Arc::new(backend);
    MaxcomMcp::new(backend)
}

/// 回显服务器：收到什么原样回什么（单连接逐批处理）
fn spawn_echo_server() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut s = stream;
            let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
            loop {
                let mut buf = [0u8; 1024];
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if s.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });
    port
}

fn parse(s: &str) -> serde_json::Value {
    serde_json::from_str(s).expect("工具返回的不是合法 JSON")
}

fn sess(id: &str) -> SessionRef {
    SessionRef {
        session: Some(id.to_string()),
    }
}

#[tokio::test]
async fn list_sessions_reports_every_backend_session() {
    let mcp = server_with(TestBackend::new().with_session("tab-1").with_session("mcp"));
    let v = parse(&mcp.list_sessions().await.unwrap());
    let ids: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["mcp", "tab-1"]);
    assert_eq!(v[0]["connected"].as_bool(), Some(false));
    assert_eq!(v[0]["phase"].as_str(), Some("disconnected"));
}

#[tokio::test]
async fn read_tools_reject_unknown_session_instead_of_inventing_one() {
    let mcp = server_with(TestBackend::new());
    let err = mcp
        .read_io(Parameters(ReadIoParams {
            session: Some("nope".into()),
            since_seq: None,
            max_bytes: None,
            wait_ms: None,
            format: None,
            dir: None,
        }))
        .await
        .expect_err("未知会话必须报错");
    assert!(err.contains("nope"), "错误信息应指出会话 id: {err}");
    // 关键：不能因为一次只读查询就凭空造出会话
    assert!(mcp.list_sessions().await.unwrap().trim() == "[]");
}

#[tokio::test]
async fn server_info_is_self_describing_json() {
    let mcp = server_with(TestBackend::new().with_session("tab-9"));
    let v = parse(&mcp.server_info().await.unwrap());
    assert_eq!(v["name"].as_str(), Some("maxcom"));
    assert_eq!(v["default_session"].as_str(), Some(DEFAULT_SESSION));
    assert_eq!(v["sessions"].as_array().unwrap().len(), 1);
    // 工具总数应与实际注册数一致（写死数字会随加工具而漂移，故取运行时值比对下界）
    assert!(v["tool_count"].as_u64().unwrap() >= 25);
    assert!(v["transports"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t.as_str() == Some("serial")));
}

#[tokio::test]
async fn tcp_server_reports_listener_and_peer_separately() {
    let mcp = server_with(TestBackend::new());
    let id = "tcp-listen";
    let addr = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let state = parse(
        &mcp.connect(Parameters(ConnectParams {
            session: Some(id.into()),
            config: ConnConfig::TcpServer {
                host: "127.0.0.1".into(),
                port: addr.port(),
            },
            timeout_ms: Some(5000),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(state["connected"], true);
    assert!(state["tcp_peer"].is_null());
    let client = std::net::TcpStream::connect(addr).unwrap();
    let peer = client.local_addr().unwrap().to_string();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = parse(&mcp.get_session_status(Parameters(sess(id))).await.unwrap());
            if status["tcp_peer"] == peer {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("未上报 TCP 客户端");
    mcp.disconnect(Parameters(sess(id))).await.unwrap();
}

#[tokio::test]
async fn send_requires_payload_and_a_live_link() {
    let mcp = server_with(TestBackend::new().with_session("mcp"));
    // 空载荷：参数校验先拦下
    let err = mcp
        .send(Parameters(SendParams {
            session: None,
            text: Some(String::new()),
            hex: None,
            newline: None,
            echo: None,
        }))
        .await
        .expect_err("空载荷应报错");
    assert!(err.contains("text"), "{err}");
    // 有载荷但没连接：错误必须来自链路而不是静默成功
    let err = mcp
        .send(Parameters(SendParams {
            session: None,
            text: Some("x".into()),
            hex: None,
            newline: None,
            echo: None,
        }))
        .await
        .expect_err("未连接时应报错");
    assert!(err.contains("连接"), "{err}");
}

#[tokio::test]
async fn empty_session_read_io_returns_empty_view_without_waiting() {
    let mcp = server_with(TestBackend::new().with_session("mcp"));
    let t0 = Instant::now();
    let v = parse(
        &mcp.read_io(Parameters(ReadIoParams {
            session: None,
            since_seq: None,
            max_bytes: None,
            wait_ms: Some(0),
            format: None,
            dir: None,
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["chunks"].as_array().unwrap().len(), 0);
    assert_eq!(v["gap"].as_bool(), Some(false));
    assert_eq!(v["max_seq"].as_u64(), Some(0));
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "wait_ms=0 不应等待"
    );
}

#[tokio::test]
async fn close_session_removes_it_from_the_backend() {
    let mcp = server_with(TestBackend::new().with_session("gone"));
    mcp.close_session(Parameters(CloseSessionParams {
        session: "gone".into(),
    }))
    .await
    .unwrap();
    assert_eq!(
        parse(&mcp.list_sessions().await.unwrap())
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

/// 端到端：MCP 工具 → 引擎会话 → 真实 TCP 回环。
///
/// 这是本 crate 唯一覆盖「工具层 + 引擎接线」的测试，重点锁三件事：
/// 1. `connect` 真的等到 connected 才返回（而不是发起后立刻报完成）；
/// 2. `send` 的字节确实进了链路，`read_io` 能把 TX 与 RX 都读回来；
/// 3. `read_io` 的续读游标语义正确（`max_seq` 之后无新块）。
#[tokio::test]
async fn end_to_end_connect_send_read_over_tcp_echo() {
    let port = spawn_echo_server();
    let mcp = server_with(TestBackend::new());
    let target = "e2e";

    let v = parse(
        &mcp.connect(Parameters(ConnectParams {
            session: Some(target.into()),
            config: ConnConfig::TcpClient {
                host: "127.0.0.1".into(),
                port,
            },
            timeout_ms: Some(5_000),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["connected"].as_bool(), Some(true), "connect 未连上: {v}");
    assert_eq!(v["timed_out"].as_bool(), Some(false));
    assert_eq!(v["phase"].as_str(), Some("connected"));
    assert!(v["target"].as_str().unwrap().contains(&port.to_string()));

    // 发送：文本 + CRLF → 6 字节
    let v = parse(
        &mcp.send(Parameters(SendParams {
            session: Some(target.into()),
            text: Some("PING".into()),
            hex: None,
            newline: Some("crlf".into()),
            echo: None,
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["bytes"].as_u64(), Some(6));

    // 只要 RX：必须等到设备回显，而不是被自己刚写出的 TX 直接满足
    let v = parse(
        &mcp.read_io(Parameters(ReadIoParams {
            session: Some(target.into()),
            since_seq: None,
            max_bytes: None,
            wait_ms: Some(3_000),
            format: None,
            dir: Some("rx".into()),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["dir"].as_str(), Some("rx"));
    let chunks = v["chunks"].as_array().unwrap();
    assert!(!chunks.is_empty(), "wait_ms 内未等到回显: {v}");
    assert!(chunks.iter().all(|c| c["dir"].as_str() == Some("rx")));
    let rx: String = chunks.iter().filter_map(|c| c["text"].as_str()).collect();
    assert_eq!(rx, "PING\r\n");
    let max_seq = v["max_seq"].as_u64().unwrap();
    assert!(max_seq > 0, "续读游标应指向实际返回的块");
    // dir=rx 时续读游标必须取「返回的最后一块」而非环最新序号
    assert!(v["ring_max_seq"].as_u64().unwrap() >= max_seq);

    // 双向都能读到（both 模式覆盖 TX）
    let v = parse(
        &mcp.read_io(Parameters(ReadIoParams {
            session: Some(target.into()),
            since_seq: None,
            max_bytes: None,
            wait_ms: None,
            format: Some("hex".into()),
            dir: Some("tx".into()),
        }))
        .await
        .unwrap(),
    );
    let tx_hex: String = v["chunks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|c| c["hex"].as_str())
        .collect();
    assert_eq!(tx_hex, "50 49 4E 47 0D 0A", "TX 十六进制应为 PING\\r\\n");

    // 续读：从 max_seq 之后应无新块
    let v = parse(
        &mcp.read_io(Parameters(ReadIoParams {
            session: Some(target.into()),
            since_seq: Some(max_seq),
            max_bytes: None,
            wait_ms: None,
            format: None,
            dir: Some("rx".into()),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["chunks"].as_array().unwrap().len(), 0);
    assert_eq!(v["max_seq"].as_u64(), Some(max_seq), "无新块时游标不动");

    // 统计与状态
    let v = parse(&mcp.get_stats(Parameters(sess(target))).await.unwrap());
    assert!(v["rx_bytes"].as_u64().unwrap() >= 6);
    assert!(v["tx_bytes"].as_u64().unwrap() >= 6);

    // 清空历史不影响链路
    mcp.clear_log(Parameters(sess(target))).await.unwrap();
    let v = parse(
        &mcp.read_io(Parameters(ReadIoParams {
            session: Some(target.into()),
            since_seq: None,
            max_bytes: None,
            wait_ms: None,
            format: None,
            dir: None,
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["chunks"].as_array().unwrap().len(), 0);

    // 断开后状态回落
    mcp.disconnect(Parameters(sess(target))).await.unwrap();
    let v = parse(
        &mcp.get_session_status(Parameters(sess(target)))
            .await
            .unwrap(),
    );
    assert_eq!(v["connected"].as_bool(), Some(false));
}

#[tokio::test]
async fn connect_surfaces_invalid_config_as_error() {
    let mcp = server_with(TestBackend::new());
    let err = mcp
        .connect(Parameters(ConnectParams {
            session: Some("bad".into()),
            config: ConnConfig::TcpClient {
                host: String::new(),
                port: 0,
            },
            timeout_ms: Some(1_000),
        }))
        .await
        .expect_err("空主机应被校验拦下");
    assert!(err.contains("主机"), "{err}");
}

// ── 默认作用会话 = 用户当前页面（回归：MCP 与界面共用一条链路）──

/// 回归（用户实测）：MCP 在自己另开的隐藏会话里打开串口，用户界面上既看不到，
/// 又因为**串口是独占资源**而再点「连接」同一端口必然失败。
///
/// 本测试锁的是核心不变量：MCP 的连接必须落在**界面那个 `SessionManager` 本体**上，
/// 而不是另开一条链路 —— 因此断言的是「界面对象自己 `is_connected()`」，
/// 而不是「MCP 返回了 connected」。后者在两条链路时同样会通过。
#[tokio::test]
async fn connect_through_mcp_lands_on_the_user_page_session() {
    let port = spawn_echo_server();
    let backend = Arc::new(TestBackend::new().with_session("ui-1").with_active("ui-1"));
    let ui = backend.session("ui-1").expect("界面会话应存在");
    let mcp = MaxcomMcp::new(backend.clone());

    let v = parse(
        &mcp.connect(Parameters(ConnectParams {
            session: None, // 省略 → 应落到用户当前页面
            config: ConnConfig::TcpClient {
                host: "127.0.0.1".into(),
                port,
            },
            timeout_ms: Some(5_000),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(
        v["session"].as_str(),
        Some("ui-1"),
        "省略 session 应作用于用户页面"
    );
    assert_eq!(v["connected"].as_bool(), Some(true), "未连上: {v}");
    assert_eq!(v["on_user_page"].as_bool(), Some(true));
    assert!(
        ui.is_connected(),
        "MCP 的连接没有落到界面会话上——用户界面仍会显示未连接，且串口被别的链路占着"
    );

    // 反向：界面侧断开，MCP 立刻看到（同一条链路，双向透明）
    ui.disconnect();
    let v = parse(
        &mcp.get_session_status(Parameters(SessionRef { session: None }))
            .await
            .unwrap(),
    );
    assert_eq!(v["id"].as_str(), Some("ui-1"));
    assert_eq!(v["connected"].as_bool(), Some(false));
}

/// 省略 `session` 时：只读工具落在活动页面；控制类工具**不得**凭空多造一个会话。
#[tokio::test]
async fn default_session_is_the_active_page_not_a_spare_one() {
    let backend = Arc::new(
        TestBackend::new()
            .with_session("ui-1")
            .with_session("ui-2")
            .with_active("ui-2"),
    );
    let mcp = MaxcomMcp::new(backend.clone());

    // 只读：命中活动页 ui-2（而不是专用会话 mcp）
    let v = parse(
        &mcp.get_session_status(Parameters(SessionRef { session: None }))
            .await
            .unwrap(),
    );
    assert_eq!(v["id"].as_str(), Some("ui-2"));
    assert_eq!(v["active"].as_bool(), Some(true));

    // list_sessions 标出活动页，且只有一个
    let v = parse(&mcp.list_sessions().await.unwrap());
    let active: Vec<&str> = v
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["active"].as_bool() == Some(true))
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(active, vec!["ui-2"]);

    // 写入类：未连接故报错，但**不许**顺手创建一个 mcp 会话
    let _ = mcp
        .send(Parameters(SendParams {
            session: None,
            text: Some("x".into()),
            hex: None,
            newline: None,
            echo: None,
        }))
        .await
        .expect_err("未连接应报错");
    let after = parse(&mcp.list_sessions().await.unwrap());
    let ids: Vec<&str> = after
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s["id"].as_str())
        .collect();
    assert_eq!(ids, vec!["ui-1", "ui-2"], "不应凭空多出会话");

    // server_info 如实报告默认目标
    let v = parse(&mcp.server_info().await.unwrap());
    assert_eq!(v["default_session"].as_str(), Some("ui-2"));
    assert_eq!(v["user_page_session"].as_str(), Some("ui-2"));
}

/// 无活动会话（前端尚未同步）时回退到专用会话 —— 与改动前行为一致，不制造回归。
#[tokio::test]
async fn falls_back_to_dedicated_session_without_a_user_page() {
    let mcp = server_with(TestBackend::new());
    let v = parse(&mcp.server_info().await.unwrap());
    assert_eq!(v["default_session"].as_str(), Some(DEFAULT_SESSION));
    assert!(v["user_page_session"].is_null());
}

/// 显式指定一个已存在的界面会话 id，应作用于它（AI 可精确指定"哪个标签页"）。
#[tokio::test]
async fn explicit_session_overrides_the_active_page() {
    let backend = Arc::new(
        TestBackend::new()
            .with_session("ui-1")
            .with_session("ui-2")
            .with_active("ui-2"),
    );
    let mcp = MaxcomMcp::new(backend);
    let v = parse(
        &mcp.get_session_status(Parameters(sess("ui-1")))
            .await
            .unwrap(),
    );
    assert_eq!(v["id"].as_str(), Some("ui-1"));
    assert_eq!(v["active"].as_bool(), Some(false), "ui-1 不是活动页");
}

/// 已连接的会话再 connect：错误信息必须直接告诉 LLM 怎么办，
/// 而不是把引擎的「已有活动连接（单连接设计，先断开再连）」原样抛出让它猜。
#[tokio::test]
async fn connect_on_a_busy_session_explains_how_to_proceed() {
    let port = spawn_echo_server();
    let backend = Arc::new(TestBackend::new().with_session("ui-1").with_active("ui-1"));
    let mcp = MaxcomMcp::new(backend);
    let cfg = || ConnectParams {
        session: None,
        config: ConnConfig::TcpClient {
            host: "127.0.0.1".into(),
            port,
        },
        timeout_ms: Some(5_000),
    };
    parse(&mcp.connect(Parameters(cfg())).await.unwrap());

    let err = mcp
        .connect(Parameters(cfg()))
        .await
        .expect_err("单连接设计下重复连接应报错");
    assert!(err.contains("disconnect"), "应提示可先 disconnect: {err}");
    assert!(err.contains("session id"), "应提示可换会话 id: {err}");
}

/// `set_log_options` 必须是**补丁式**的：只改给出的字段。
///
/// 回归：早期实现用引擎默认值填充缺省字段，于是 AI 想改一下分包方式，
/// 就会把用户在界面上调好的编码/时间戳模式一并冲回默认 ——
/// 本工具与界面**共用同一份设置**，那等于"AI 悄悄破坏用户页面"。
#[tokio::test]
async fn set_log_options_patches_instead_of_resetting() {
    let backend = Arc::new(TestBackend::new().with_session("ui-1").with_active("ui-1"));
    let mgr = backend.session("ui-1").expect("会话应存在");
    let mcp = MaxcomMcp::new(backend);

    // 用户在界面上调好的设置
    mgr.set_log_options(LogOptions {
        idle_timeout_ms: 250,
        timestamp_mode: TimestampMode::Delta,
        encoding: "gbk".into(),
        split_mode: "timeout".into(),
    });

    // AI 只想改分包方式
    let v = parse(
        &mcp.set_log_options(Parameters(SetLogOptionsParams {
            session: None,
            idle_timeout_ms: None,
            timestamp_mode: None,
            encoding: None,
            split_mode: Some("line".into()),
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["split_mode"].as_str(), Some("line"), "给出的字段应生效");
    assert_eq!(
        v["idle_timeout_ms"].as_u64(),
        Some(250),
        "未给出的字段不得被重置"
    );
    assert_eq!(v["timestamp_mode"].as_str(), Some("delta"));
    assert_eq!(v["encoding"].as_str(), Some("gbk"));

    // 引擎侧的实际值也要一致，不能只是回显好看
    let cur = mgr.log_options();
    assert_eq!(cur.idle_timeout_ms, 250);
    assert_eq!(cur.encoding, "gbk");
    assert_eq!(cur.split_mode, "line");
    assert_eq!(cur.timestamp_mode, TimestampMode::Delta);

    // 非法取值必须报错并给出可选值，而不是静默按"其它"处理
    let err = mcp
        .set_log_options(Parameters(SetLogOptionsParams {
            session: None,
            idle_timeout_ms: None,
            timestamp_mode: Some("bogus".into()),
            encoding: None,
            split_mode: None,
        }))
        .await
        .expect_err("非法 timestamp_mode 应报错");
    assert!(err.contains("absolute"), "错误信息应列出可选值: {err}");
    let err = mcp
        .set_log_options(Parameters(SetLogOptionsParams {
            session: None,
            idle_timeout_ms: None,
            timestamp_mode: None,
            encoding: None,
            split_mode: Some("bogus".into()),
        }))
        .await
        .expect_err("非法 split_mode 应报错");
    assert!(err.contains("line"), "错误信息应列出可选值: {err}");

    let err = mcp
        .set_log_options(Parameters(SetLogOptionsParams {
            session: None,
            idle_timeout_ms: None,
            timestamp_mode: None,
            encoding: Some("klingon".into()),
            split_mode: None,
        }))
        .await
        .expect_err("认不得的编码应报错，否则按 latin-1 静默乱码");
    assert!(err.contains("gb2312"), "错误信息应列出可选值: {err}");
    assert_eq!(mgr.log_options().encoding, "gbk");

    // 报错路径不得改动任何设置
    assert_eq!(mgr.log_options().timestamp_mode, TimestampMode::Delta);
    assert_eq!(mgr.log_options().split_mode, "line");
}

/// 常见别名收敛成解码器认的名字
#[tokio::test]
async fn encoding_aliases_are_normalized() {
    let backend = Arc::new(TestBackend::new().with_session("ui-1"));
    let mgr = backend.session("ui-1").unwrap();
    let mcp = MaxcomMcp::new(backend);
    for (given, want) in [("UTF8", "utf-8"), (" GBK ", "gbk"), ("latin1", "latin-1")] {
        let p = SetLogOptionsParams {
            session: Some("ui-1".into()),
            idle_timeout_ms: None,
            timestamp_mode: None,
            encoding: Some(given.into()),
            split_mode: None,
        };
        mcp.set_log_options(Parameters(p)).await.unwrap();
        assert_eq!(mgr.log_options().encoding, want);
    }
}

/// 连接失败的原因必须随 connect 的结果返回，之后也还查得到
#[tokio::test]
async fn connect_reports_why_it_failed() {
    let backend = Arc::new(TestBackend::new());
    let mcp = MaxcomMcp::new(backend.clone());
    let v = parse(
        &mcp.connect(Parameters(ConnectParams {
            session: Some("s".into()),
            config: ConnConfig::Serial {
                port: "/no/such/port".into(),
                baud: 9600,
                data_bits: 8,
                parity: Default::default(),
                stop_bits: Default::default(),
                flow_control: Default::default(),
            },
            timeout_ms: None,
        }))
        .await
        .unwrap(),
    );
    assert_eq!(v["connected"], false);
    assert_eq!(v["phase"], "failed");
    assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()), "{v}");
    let st = backend.session("s").unwrap().conn_state();
    assert_eq!(st.error.as_deref(), v["error"].as_str());
}

/// 界面与本工具共用同一份选项：这里改了，界面必须得到通知，否则控件显示旧值，
/// 用户下次一动又把旧值整体写回来。
#[tokio::test]
async fn option_changes_are_announced_to_the_window() {
    use maxcom_engine::session::{LogEntryDto, SessionEvents, SessionOptions};
    #[derive(Default)]
    struct Window(std::sync::Mutex<Vec<SessionOptions>>);
    impl SessionEvents for Window {
        fn raw(&self, _: &[u8]) {}
        fn entries(&self, _: &[LogEntryDto]) {}
        fn state(&self, _: &ConnState) {}
        fn options(&self, o: &SessionOptions) {
            self.0.lock().unwrap().push(o.clone());
        }
    }
    struct Tab(Arc<SessionManager>);
    impl Backend for Tab {
        fn list_sessions(&self) -> Vec<String> {
            vec!["ui".into()]
        }
        fn session(&self, _: &str) -> Option<Arc<SessionManager>> {
            Some(self.0.clone())
        }
        fn active_session(&self) -> Option<String> {
            Some("ui".into())
        }
        fn session_or_create(&self, _: &str) -> Arc<SessionManager> {
            self.0.clone()
        }
        fn close_session(&self, _: &str) -> bool {
            false
        }
    }
    let win = Arc::new(Window::default());
    let mgr = Arc::new(SessionManager::new(win.clone()));
    let mcp = MaxcomMcp::new(Arc::new(Tab(mgr.clone())));
    let me = || Parameters(SessionRef { session: None });
    let last = |n: usize| {
        let g = win.0.lock().unwrap();
        assert_eq!(g.len(), n, "每次改动通知一次");
        serde_json::to_value(g.last().unwrap()).unwrap()
    };

    let off = SetAutoReconnectParams {
        session: None,
        on: false,
    };
    mcp.set_auto_reconnect(Parameters(off)).await.unwrap();
    assert_eq!(last(1)["auto_reconnect"], false);

    let p = SetLogOptionsParams {
        session: None,
        idle_timeout_ms: Some(77),
        timestamp_mode: Some("relative".into()),
        encoding: Some("gbk".into()),
        split_mode: Some("timeout".into()),
    };
    mcp.set_log_options(Parameters(p)).await.unwrap();
    // 字段名与取值就是前端 `SessionOptionsDto` 所认的
    assert_eq!(
        last(2),
        serde_json::json!({
            "auto_reconnect": false,
            "capturing": false,
            "log": {
                "idle_timeout_ms": 77,
                "timestamp_mode": "relative",
                "encoding": "gbk",
                "split_mode": "timeout",
            },
        })
    );

    mcp.start_capture(me()).await.unwrap();
    assert_eq!(last(3)["capturing"], true);
    mcp.cancel_capture(me()).await.unwrap();
    assert_eq!(last(4)["capturing"], false);

    // 界面自己改的不回传
    mgr.set_auto_reconnect(true);
    mgr.start_capture().unwrap();
    last(4);
}
