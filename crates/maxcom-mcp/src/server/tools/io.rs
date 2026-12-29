//! 原始收发、日志解码与缓冲区管理。

use super::session::SessionRef;
use crate::server::{blocking, json, MaxcomMcp};
use maxcom_core::encoding::{canonical_encoding, SUPPORTED_ENCODINGS};
use maxcom_core::framing::TimestampMode;
use maxcom_engine::session::{IoChunk, IoDir, SendPayload};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// `read_io` 单次返回字节数上限
const READ_IO_MAX_BYTES: u32 = 256 * 1024;
/// `read_io` 单次等待上限（毫秒）
const READ_IO_MAX_WAIT_MS: u32 = 10_000;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 文本内容（按 UTF-8 原样发送）
    #[serde(default)]
    pub text: Option<String>,
    /// HEX 内容，如 "AA 55 01"（空白可省略；长度须为偶数）
    #[serde(default)]
    pub hex: Option<String>,
    /// 追加换行："none"（默认）/ "lf" / "cr" / "crlf"
    #[serde(default)]
    pub newline: Option<String>,
    /// 是否同时写入本地收发区（默认 false，仅发送不回显）
    #[serde(default)]
    pub echo: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadIoParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 只返回 seq 大于该值的块（0 = 取环形缓冲里的全部近况）。
    /// 续读时填上一次返回的 `max_seq`。
    #[serde(default)]
    pub since_seq: Option<u64>,
    /// 本次最多返回字节数（默认 16384，上限 262144）
    #[serde(default)]
    pub max_bytes: Option<u32>,
    /// 暂无新数据时最多等待毫秒数（默认 0 立即返回，上限 10000）。
    /// 发完命令后用 200~2000 通常足够拿到设备响应。
    #[serde(default)]
    pub wait_ms: Option<u32>,
    /// 输出形态："text"（默认，UTF-8 有损解码）/ "hex" / "both"
    #[serde(default)]
    pub format: Option<String>,
    /// 方向过滤："both"（默认）/ "rx" 只要设备发来的 / "tx" 只要本工具发出的。
    /// **发完命令等响应时用 "rx"**：否则自己刚写出的字节会立刻让本调用返回，等不到响应。
    #[serde(default)]
    pub dir: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SetLogOptionsParams {
    /// 会话 id；省略则作用于**用户当前正在查看的页面**（MCP 操作与界面同步）
    #[serde(default)]
    pub session: Option<String>,
    /// 空闲封行超时（毫秒）；缺省取引擎默认 10
    #[serde(default)]
    pub idle_timeout_ms: Option<u64>,
    /// 时间戳模式（缺省取引擎默认 absolute）；取值同前端时间戳设置
    #[serde(default)]
    pub timestamp_mode: Option<String>,
    /// 文本编码（缺省取引擎默认 auto）；如 utf-8 / gbk / gb2312 / latin-1
    #[serde(default)]
    pub encoding: Option<String>,
    /// 分包方式："line"（按换行，缺省）或 "timeout"（按空闲超时）
    #[serde(default)]
    pub split_mode: Option<String>,
}

#[derive(Debug, Serialize)]
struct IoChunkView {
    seq: u64,
    /// 墙钟毫秒
    ts_ms: u64,
    /// "rx" = 设备发来的；"tx" = 本工具发出去的
    dir: &'static str,
    len: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hex: Option<String>,
}

#[derive(Debug, Serialize)]
struct IoView {
    session: String,
    /// 本次请求的起始序号（回显入参，便于续读）
    since_seq: u64,
    /// 本次返回的最后一块的 seq：下次续读传它。无新块时等于 `since_seq`。
    max_seq: u64,
    /// 环形缓冲内最新 seq（含被 `dir` 过滤掉的方向），仅作诊断
    ring_max_seq: u64,
    /// 环形缓冲内最旧 seq
    oldest_seq: u64,
    /// true 表示 `since_seq` 与 `oldest_seq` 之间有数据已被环形缓冲覆盖（断档）
    gap: bool,
    /// 本次生效的方向过滤
    dir: String,
    bytes: usize,
    chunks: Vec<IoChunkView>,
}

#[tool_router(router = io_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "read_io",
        description = "读取会话最近的原始收发字节（RX 设备发来的 + TX 本工具发出的），\
                       按时间顺序分块返回。发完命令后用 dir=\"rx\" + wait_ms 即可等到设备响应。\
                       续读：把上次返回的 max_seq 作为本次 since_seq。"
    )]
    pub async fn read_io(&self, Parameters(p): Parameters<ReadIoParams>) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let since = p.since_seq.unwrap_or(0);
        let max_bytes = p.max_bytes.unwrap_or(16 * 1024).clamp(1, READ_IO_MAX_BYTES) as usize;
        let wait_ms = p.wait_ms.unwrap_or(0).min(READ_IO_MAX_WAIT_MS) as u64;
        let format = p
            .format
            .as_deref()
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase();
        let dir = p
            .dir
            .as_deref()
            .unwrap_or("both")
            .trim()
            .to_ascii_lowercase();

        let keep = |c: &IoChunk| match dir.as_str() {
            "rx" => c.dir == IoDir::Rx,
            "tx" => c.dir == IoDir::Tx,
            _ => true,
        };
        let snapshot = |from: u64| {
            let (chunks, ring_max, oldest) = mgr.io_since(from, max_bytes);
            let picked: Vec<IoChunk> = chunks.into_iter().filter(|c| keep(c)).collect();
            (picked, ring_max, oldest)
        };

        // 有 wait_ms 时轮询等待（工具是 async 的，睡眠不占线程）。
        // 用轮询而非条件变量：环形缓冲是纯快照语义，加信号机制会把它变成事件流，
        // 反而要处理「等待期间会话被重建」这类边界。
        let mut snap = snapshot(since);
        if snap.0.is_empty() && wait_ms > 0 {
            let deadline = Instant::now() + Duration::from_millis(wait_ms);
            while Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(20)).await;
                snap = snapshot(since);
                if !snap.0.is_empty() {
                    break;
                }
            }
        }
        let (chunks, ring_max_seq, oldest_seq) = snap;

        // 续读游标取「本次实际返回的最后一块」，而不是环的最新序号：
        // 按方向过滤时两者会不同（只要 rx 而环里最后一块是 tx），
        // 用环序号会让客户端跳过尚未返回的 rx 块。
        let max_seq = chunks.last().map(|c| c.seq).unwrap_or(since);
        let bytes = chunks.iter().map(|c| c.data.len()).sum();
        json(&IoView {
            session: id,
            since_seq: since,
            max_seq,
            ring_max_seq,
            oldest_seq,
            gap: oldest_seq > since.saturating_add(1),
            dir,
            bytes,
            chunks: chunks.iter().map(|c| render_chunk(c, &format)).collect(),
        })
    }

    #[tool(
        name = "send",
        description = "向会话发送数据。text 按 UTF-8 原样发送，hex 接受 \"AA 55 01\" 形式\
                       （两者可同时给出，先 text 后 hex）。newline 可自动补行尾：none/lf/cr/crlf。"
    )]
    pub async fn send(&self, Parameters(p): Parameters<SendParams>) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let has_text = p.text.as_deref().is_some_and(|s| !s.is_empty());
        let has_hex = p.hex.as_deref().is_some_and(|s| !s.is_empty());
        if !has_text && !has_hex {
            return Err("text 与 hex 至少要给一个（且不能为空串）".into());
        }
        let payload = SendPayload {
            text: p.text,
            hex: p.hex,
            newline: normalize_newline(p.newline.as_deref().unwrap_or("none")),
            echo: p.echo.unwrap_or(false),
        };
        // 对端不收数据时发送会等上几秒，不能占着异步工作线程
        let bytes = blocking(move || mgr.send(&payload)).await??;
        json(&serde_json::json!({ "session": id, "bytes": bytes, "ok": true }))
    }

    #[tool(
        name = "set_log_options",
        description = "设置日志解码/分包选项：idle_timeout_ms（空闲封行毫秒）、\
                       timestamp_mode（absolute/relative/delta/none）、encoding（auto/utf-8/gbk/gb2312/latin-1）、\
                       split_mode（line 按换行 / timeout 按空闲）。\
                       **只改你给出的字段**，其余保持当前值（本工具与界面共用同一份设置，\
                       不传就不动）。返回改完之后生效的完整选项。"
    )]
    pub async fn set_log_options(
        &self,
        Parameters(p): Parameters<SetLogOptionsParams>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;

        // 补丁式合并：只在给出该字段时才改。
        // 早期实现用引擎默认值填缺省字段，导致「只想改分包方式」会把用户在界面上调好的
        // 编码/时间戳模式一起冲回默认 —— 而本工具与界面**共用同一份设置**，属于静默破坏。
        let mut next = mgr.log_options();
        if let Some(ms) = p.idle_timeout_ms {
            next.idle_timeout_ms = ms;
        }
        if let Some(s) = p.timestamp_mode.as_deref() {
            next.timestamp_mode = TimestampMode::parse(s.trim().to_ascii_lowercase().as_str())
                .ok_or_else(|| {
                    format!("timestamp_mode 非法: {s}（可取 absolute / relative / delta / none）")
                })?;
        }
        if let Some(s) = p.encoding {
            next.encoding = canonical_encoding(&s)
                .ok_or_else(|| {
                    format!(
                        "encoding 非法: {s}（可取 auto / {}）",
                        SUPPORTED_ENCODINGS.join(" / ")
                    )
                })?
                .into();
        }
        if let Some(s) = p.split_mode.as_deref() {
            next.split_mode = match s.trim().to_ascii_lowercase().as_str() {
                "line" => "line".into(),
                "timeout" => "timeout".into(),
                other => return Err(format!("split_mode 非法: {other}（可取 line / timeout）")),
            };
        }
        mgr.set_log_options(next.clone());
        mgr.announce_options();

        // 回显合并后的完整选项：AI 据此确认"没被改的字段确实还是原值"，
        // 也让上层调用（如嵌套的工具编排）无需再查一次
        json(&serde_json::json!({
            "session": id,
            "ok": true,
            "idle_timeout_ms": next.idle_timeout_ms,
            "timestamp_mode": next.timestamp_mode.as_str(),
            "encoding": next.encoding,
            "split_mode": next.split_mode,
        }))
    }

    #[tool(
        name = "clear_log",
        description = "清空该会话的最近 I/O 环形缓冲（read_io 的历史）。不影响界面显示区，\
                       也不影响链路——继续收发会立即重新累积。"
    )]
    pub async fn clear_log(&self, Parameters(p): Parameters<SessionRef>) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        mgr.clear_log();
        mgr.clear_io();
        json(&serde_json::json!({ "session": id, "ok": true, "action": "clear_log" }))
    }
}

fn render_chunk(c: &IoChunk, format: &str) -> IoChunkView {
    let want_text = matches!(format, "text" | "both");
    let want_hex = matches!(format, "hex" | "both");
    IoChunkView {
        seq: c.seq,
        ts_ms: c.ts_ms,
        dir: match c.dir {
            IoDir::Rx => "rx",
            IoDir::Tx => "tx",
        },
        len: c.data.len(),
        text: want_text.then(|| String::from_utf8_lossy(&c.data).into_owned()),
        hex: want_hex.then(|| hex_upper(&c.data)),
    }
}

pub(super) fn hex_upper(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        s.push_str(&format!("{b:02X}"));
    }
    s
}

/// 把 LLM 爱写的几种换行写法都归一成引擎认识的值（引擎对未知值静默不追加，容易误判为"没发出去"）
pub(super) fn normalize_newline(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "" | "none" => "none".into(),
        "\\n" | "lf" | "n" => "\n".into(),
        "\\r" | "cr" | "r" => "\r".into(),
        "\\r\\n" | "crlf" | "rn" => "\r\n".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_aliases_normalize_to_engine_values() {
        // 引擎只认 "none"/"\n"/"\r"/"\r\n"，其余静默不追加——这里必须把常见写法都收敛过去
        for (input, want) in [
            ("", "none"),
            ("none", "none"),
            ("NONE", "none"),
            ("lf", "\n"),
            ("\\n", "\n"),
            ("cr", "\r"),
            ("\\r", "\r"),
            ("crlf", "\r\n"),
            ("\\r\\n", "\r\n"),
            ("CRLF", "\r\n"),
        ] {
            assert_eq!(normalize_newline(input), want, "输入 {input:?}");
        }
    }

    #[test]
    fn hex_upper_is_space_separated_and_padded() {
        assert_eq!(hex_upper(&[]), "");
        assert_eq!(hex_upper(&[0x0A, 0xFF, 0x01]), "0A FF 01");
    }

    #[test]
    fn render_chunk_honours_requested_format() {
        let c = IoChunk {
            seq: 3,
            ts_ms: 1_700_000_000_000,
            dir: IoDir::Rx,
            data: b"OK\r\n".to_vec(),
        };
        let text = render_chunk(&c, "text");
        assert_eq!(text.dir, "rx");
        assert_eq!(text.text.as_deref(), Some("OK\r\n"));
        assert!(text.hex.is_none());

        let hex = render_chunk(&c, "hex");
        assert!(hex.text.is_none());
        assert_eq!(hex.hex.as_deref(), Some("4F 4B 0D 0A"));

        let both = render_chunk(&c, "both");
        assert!(both.text.is_some() && both.hex.is_some());

        // 未知形态回退到都不给（而不是 panic）
        let none = render_chunk(&c, "bogus");
        assert!(none.text.is_none() && none.hex.is_none());
    }

    #[test]
    fn render_chunk_does_not_panic_on_invalid_utf8() {
        // 串口上二进制数据是常态：必须是「有损解码」而不是 unwrap 崩溃
        let c = IoChunk {
            seq: 1,
            ts_ms: 0,
            dir: IoDir::Tx,
            data: vec![0xFF, 0xFE, 0x41],
        };
        let v = render_chunk(&c, "text");
        assert!(v.text.unwrap().contains('A'));
    }
}
