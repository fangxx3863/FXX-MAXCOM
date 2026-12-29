//! 只使用本机回环对端，验证工具实际使用的会话、原始流与各自协议。
use super::session::SessionRef;
use crate::{Backend, MaxcomMcp, TestBackend};
use maxcom_core::plot::format::{AsciiSplit, DataFormat};
use maxcom_engine::session::SessionManager;
use rmcp::handler::server::wrapper::Parameters;
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

fn params<T: DeserializeOwned>(value: Value) -> Parameters<T> {
    Parameters(serde_json::from_value(value).unwrap())
}
fn parse(reply: Result<String, String>) -> Value {
    serde_json::from_str(&reply.unwrap()).unwrap()
}

async fn loopback() -> (MaxcomMcp, Arc<SessionManager>, TcpStream) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let backend = Arc::new(TestBackend::new().with_session("ui").with_active("ui"));
    let mgr = backend.session("ui").unwrap();
    let mcp = MaxcomMcp::new(backend);
    let status=parse(mcp.connect(params(json!({"config":{"type":"tcp_client","host":"127.0.0.1","port":listener.local_addr().unwrap().port()}}))).await);
    assert_eq!(status["connected"], true);
    let peer = listener.accept().unwrap().0;
    peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    (mcp, mgr, peer)
}

#[tokio::test]
async fn pattern_tools_exclude_old_responses_and_tx_echo() {
    let (mcp, mgr, mut peer) = loopback().await;
    peer.write_all(b"OK:old").unwrap();
    let old = parse(
        mcp.wait_for_pattern(params(
            json!({"pattern":"OK:old","since_seq":0,"timeout_ms":3000}),
        ))
        .await,
    );
    assert_eq!(old["start_byte"], 0);
    let server = std::thread::spawn(move || {
        let mut cmd = [0; 4];
        peer.read_exact(&mut cmd).unwrap();
        assert_eq!(&cmd, b"OK\r\n");
        peer.write_all(b"#O").unwrap();
        peer.write_all(b"K:new").unwrap();
        peer.read_exact(&mut cmd[..2]).unwrap();
        assert_eq!(&cmd[..2], &[0xff, 0]);
        peer.write_all(&[0xa0, 0xff, 0, 1]).unwrap();
        peer
    });
    let new = parse(
        mcp.send_and_expect(params(
            json!({"text":"OK","newline":"crlf","pattern":"OK","echo":true}),
        ))
        .await,
    );
    assert_eq!(new["session"], "ui");
    assert_eq!(new["start_byte"], 1);
    assert_eq!(new["end_byte"], 3);
    assert_eq!(new["sent_bytes"], 4);
    let hex = parse(
        mcp.send_and_expect(params(
            json!({"hex":"FF 00","pattern":"ff0001","pattern_type":"hex"}),
        ))
        .await,
    );
    assert_eq!(hex["start_byte"], 1);
    assert_eq!(hex["context_hex"], "A0 FF 00 01");
    let mut peer = server.join().unwrap();
    let from = hex["max_seq"].as_u64().unwrap();
    let query = mcp.wait_for_pattern(params(
        json!({"pattern":"ff 03","pattern_type":"hex","since_seq":from}),
    ));
    peer.write_all(&[0xff, 3]).unwrap();
    assert_eq!(parse(query.await)["end_byte"], 2);
    let before = mgr.io_since(u64::MAX, 0).1;
    assert!(mcp
        .send_and_expect(params(json!({"text":"not sent","pattern":"["})))
        .await
        .is_err());
    assert_eq!(mgr.io_since(u64::MAX, 0).1, before);
    let timeout = parse(
        mcp.wait_for_pattern(params(json!({"pattern":"never","timeout_ms":20})))
            .await,
    );
    assert_eq!(timeout["timed_out"], true);
    assert!(timeout["start_byte"].is_null());
    mcp.disconnect(params(json!({}))).await.unwrap();
}

#[tokio::test]
async fn overlapping_requests_do_not_share_an_answer() {
    let (mcp, _mgr, mut peer) = loopback().await;
    let waiter = tokio::spawn({
        let mcp = mcp.clone();
        async move {
            mcp.send_and_expect(params(json!({"text":"Q","pattern":"A"})))
                .await
        }
    });
    let mut peer = tokio::task::spawn_blocking(move || {
        let mut cmd = [0];
        peer.read_exact(&mut cmd).unwrap();
        assert_eq!(&cmd, b"Q");
        peer
    })
    .await
    .unwrap();
    let err = mcp
        .modbus_request(params(
            json!({"unit":1,"function":3,"address":0,"quantity":2}),
        ))
        .await
        .unwrap_err();
    assert!(err.contains("等待应答"));
    peer.write_all(b"A").unwrap();
    assert_eq!(parse(waiter.await.unwrap())["matched"], true);
    mcp.disconnect(params(json!({}))).await.unwrap();
}

#[tokio::test]
async fn plot_stats_handles_empty_session() {
    let backend = TestBackend::new().with_session("ui").with_active("ui");
    let mcp = MaxcomMcp::new(Arc::new(backend));
    let stats = parse(mcp.get_plot_stats(Parameters(SessionRef::default())).await);
    assert_eq!(stats["total_points"], 0);
    assert!(stats["channels"]
        .as_array()
        .unwrap()
        .iter()
        .all(|ch| ch["count"] == 0 && ch["last"].is_null()));
    assert!(mcp
        .get_plot_stats(params(json!({"session":"missing"})))
        .await
        .is_err());
}

#[tokio::test]
async fn plot_stats_uses_all_samples_despite_decimation() {
    let (mcp, mgr, mut peer) = loopback().await;
    mgr.set_plot_format(DataFormat::AsciiDelimited {
        delimiter: ",".into(),
        filter_prefix: None,
        split: AsciiSplit::Channel,
        channel_count: 2,
    });
    peer.write_all(b"1,10\n2,20\n3,30\n4,40\n5,50\n").unwrap();
    let stats = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let view = parse(mcp.get_plot_stats(Parameters(SessionRef::default())).await);
            if view["total_points"] == 5 {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let ch = &stats["channels"][0];
    assert_eq!(ch["count"], 5);
    assert_eq!(ch["last"], 5.0);
    assert_eq!(ch["mean"], 3.0);
    assert_eq!(ch["min"], 1.0);
    assert_eq!(ch["max"], 5.0);
    assert_eq!(ch["peak_to_peak"], 4.0);
    assert!((ch["std"].as_f64().unwrap() - 2f64.sqrt()).abs() < 1e-9);
    assert_eq!(stats["channels"][1]["last"], 50.0);
    mcp.disconnect(params(json!({}))).await.unwrap();
}

#[tokio::test]
async fn modbus_rtu_reads_writes_and_exception_over_tcp() {
    let (mcp, _mgr, mut peer) = loopback().await;
    let server = std::thread::spawn(move || {
        for (request, reply) in [
            ("010300000002c40b", "0103041234abcd0020"),
            ("0101000000037c0b", "01010105918b"),
            ("01040000000271cb", "01040476543210b4b0"),
            ("010200000003380b", "010201022049"),
            ("01050001ff00ddfa", "01050001ff00ddfa"),
            ("010600010003980b", "010600010003980b"),
            ("010f0000000301054f54", "010f0000000315ca"),
            ("011000000002041234abcd09bc", "01100000000241c8"),
            ("010300000002c40b", "018302c0f1"),
            ("010300000002c40b", "0103041234abcd0000"),
        ] {
            let bytes = |s: &str| {
                (0..s.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                    .collect::<Vec<_>>()
            };
            let mut buf = vec![0; request.len() / 2];
            peer.read_exact(&mut buf).unwrap();
            assert_eq!(buf, bytes(request));
            let response = bytes(reply);
            peer.write_all(&response[..2]).unwrap();
            peer.write_all(&response[2..]).unwrap();
        }
        peer
    });
    let read = json!({"unit":1,"function":3,"address":0,"quantity":2});
    let result = parse(mcp.modbus_request(params(read.clone())).await);
    assert_eq!(result["registers"], json!([0x1234, 0xabcd]));
    let bits = parse(
        mcp.modbus_request(params(
            json!({"unit":1,"function":1,"address":0,"quantity":3}),
        ))
        .await,
    );
    assert_eq!(bits["bits"], json!([true, false, true]));
    let input = parse(
        mcp.modbus_request(params(
            json!({"unit":1,"function":4,"address":0,"quantity":2}),
        ))
        .await,
    );
    assert_eq!(input["registers"], json!([0x7654, 0x3210]));
    let digital = parse(
        mcp.modbus_request(params(
            json!({"unit":1,"function":2,"address":0,"quantity":3}),
        ))
        .await,
    );
    assert_eq!(digital["bits"], json!([false, true, false]));
    for (function, address, values) in [
        (5, 1, vec![1]),
        (6, 1, vec![3]),
        (15, 0, vec![1, 0, 1]),
        (16, 0, vec![0x1234, 0xabcd]),
    ] {
        let result = parse(
            mcp.modbus_request(params(
                json!({"unit":1,"function":function,"address":address,"values":values}),
            ))
            .await,
        );
        assert_eq!(result["written"], values.len());
    }
    let err = parse(mcp.modbus_request(params(read.clone())).await);
    assert_eq!(err["exception_code"], 2);
    let mut invalid = read;
    invalid["timeout_ms"] = json!(750);
    let crc = parse(mcp.modbus_request(params(invalid)).await);
    assert_eq!(crc["error"], "invalid_crc");
    server.join().unwrap();
    mcp.disconnect(params(json!({}))).await.unwrap();
}
