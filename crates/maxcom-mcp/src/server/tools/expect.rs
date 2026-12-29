//! 在 RX 字节流里等待正则或 HEX 序列，匹配位置与上下文按原始字节计数。
use super::exchange::{latest, receive, timeout, Exchange};
use super::io::{hex_upper, normalize_newline, SendParams};
use crate::server::{json, MaxcomMcp};
use maxcom_engine::session::{SendPayload, SessionManager};
use regex::bytes::Regex;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

const WINDOW: usize = 256 * 1024;
const MAX_CONTEXT: usize = 4096;

#[derive(Debug, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "lowercase")]
enum PatternType {
    #[default]
    Regex,
    Hex,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct Expectation {
    /// 要匹配的正则（默认）或十六进制字节串（如 AA 55 FF）。
    pattern: String,
    /// regex 匹配 UTF-8，hex 匹配任意字节。
    #[serde(default)]
    pattern_type: PatternType,
    /// 等待毫秒数，默认 3000，最长 120000。0 表示只检查当前数据。
    timeout_ms: Option<u64>,
    /// 返回的 RX 上下文字节数，默认 512，最大 4096。
    context_bytes: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct WaitParams {
    /// 省略时使用当前活动会话。
    session: Option<String>,
    /// 从该块之后开始，0 表示从首块查找（若历史已覆盖则报错）。省略时只等调用后收到的字节。
    since_seq: Option<u64>,
    #[serde(flatten)]
    expect: Expectation,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendExpectParams {
    #[serde(flatten)]
    send: SendParams,
    #[serde(flatten)]
    expect: Expectation,
}

fn hex_digits(hex: &str) -> Result<String, String> {
    let digits: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
    if !digits.len().is_multiple_of(2) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("HEX 需要成对的十六进制数字".into());
    }
    Ok(digits)
}

struct Matcher {
    regex: Regex,
    timeout_ms: u64,
    context: usize,
}

impl Expectation {
    fn compile(self) -> Result<Matcher, String> {
        if self.pattern.len() > 4096 || self.pattern.is_empty() {
            return Err("pattern 需要 1 至 4096 字节".into());
        }
        let pattern = match self.pattern_type {
            PatternType::Regex => self.pattern,
            PatternType::Hex => {
                let raw = hex_digits(&self.pattern)?;
                let mut literal = String::from("(?-u:");
                for i in (0..raw.len()).step_by(2) {
                    literal.push_str(r"\x");
                    literal.push_str(&raw[i..i + 2]);
                }
                literal.push(')');
                literal
            }
        };
        let regex = regex::bytes::RegexBuilder::new(&pattern)
            .size_limit(2 * 1024 * 1024)
            .build()
            .map_err(|e| format!("pattern 无效: {e}"))?;
        if regex.is_match(b"") {
            return Err("pattern 不能匹配空串".into());
        }
        Ok(Matcher {
            regex,
            timeout_ms: timeout(self.timeout_ms)?,
            context: self.context_bytes.unwrap_or(512).clamp(1, MAX_CONTEXT),
        })
    }
}

#[derive(Default)]
struct Window {
    bytes: Vec<u8>,
    offset: usize,
}

impl Window {
    fn feed(&mut self, data: &[u8], pattern: &Regex) -> Option<Range<usize>> {
        self.bytes.extend_from_slice(data);
        // 淘汰历史后保留一个前导字节，防止窗口边界被误认作 ^ 或行首。
        let found = pattern
            .find_at(&self.bytes, usize::from(self.offset > 0))
            .map(|m| m.range());
        // 保留足够的跨块上下文，分批淘汰已扫描的旧数据以控制常驻内存。
        if found.is_none() && self.bytes.len() > WINDOW {
            let drop = self.bytes.len() - WINDOW / 2;
            self.bytes.drain(..drop);
            self.offset += drop;
        }
        found
    }

    fn context(&self, found: Option<&Range<usize>>, limit: usize) -> Range<usize> {
        let start = match found {
            Some(m) => m.start.saturating_sub(limit.saturating_sub(m.len()) / 2),
            None => self.bytes.len(),
        }
        .min(self.bytes.len().saturating_sub(limit));
        start..(start + limit).min(self.bytes.len())
    }
}

impl Matcher {
    async fn wait(
        self,
        id: &str,
        mgr: &SessionManager,
        from: u64,
        sent: usize,
    ) -> Result<String, String> {
        let started = Instant::now();
        let mut rx = Window::default();
        let (found, cursor) = receive(mgr, from, self.timeout_ms, |chunk| {
            rx.feed(chunk, &self.regex)
        })
        .await?;
        let span = rx.context(found.as_ref(), self.context);
        let context = &rx.bytes[span.clone()];
        json(&serde_json::json!({
            "session": id,
            "matched": found.is_some(),
            "timed_out": found.is_none(),
            "since_seq": from,
            "max_seq": cursor,
            "sent_bytes": sent,
            "received_bytes": rx.offset + rx.bytes.len(),
            "start_byte": found.as_ref().map(|m| rx.offset + m.start),
            "end_byte": found.as_ref().map(|m| rx.offset + m.end),
            "context_start": rx.offset + span.start,
            "context_text": String::from_utf8_lossy(context),
            "context_hex": hex_upper(context),
            "elapsed_ms": started.elapsed().as_millis()
        }))
    }
}

#[tool_router(router = expect_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "wait_for_pattern",
        description = "等待 RX 正则或 HEX 跨块匹配。默认等待新数据，since_seq 可续读历史。返回从零开始的字节范围 [start_byte,end_byte)、上下文和超时状态。"
    )]
    pub async fn wait_for_pattern(
        &self,
        Parameters(p): Parameters<WaitParams>,
    ) -> Result<String, String> {
        let (id, mgr) = self.existing(p.session.as_deref())?;
        let cursor = p.since_seq.unwrap_or_else(|| latest(&mgr));
        p.expect.compile()?.wait(&id, &mgr, cursor, 0).await
    }

    #[tool(
        name = "send_and_expect",
        description = "先验证目标匹配式，再发送一次 text 和/或 hex，等待本次发送之后的 RX 匹配。pattern_type 为 regex 或 hex，返回字节位置、上下文和超时状态。不会自动重发。"
    )]
    pub async fn send_and_expect(
        &self,
        Parameters(p): Parameters<SendExpectParams>,
    ) -> Result<String, String> {
        let matcher = p.expect.compile()?;
        let SendParams {
            session,
            text,
            hex,
            newline,
            echo,
        } = p.send;
        let (id, mgr) = self.existing(session.as_deref())?;
        let hex = hex.as_deref().map(hex_digits).transpose()?;
        if text.as_deref().unwrap_or("").is_empty() && hex.as_deref().unwrap_or("").is_empty() {
            return Err("text 与 hex 至少要给一个非空值".into());
        }
        let newline = normalize_newline(newline.as_deref().unwrap_or("none"));
        if !matches!(newline.as_str(), "none" | "\r" | "\n" | "\r\n") {
            return Err("newline 仅支持 none / lf / cr / crlf".into());
        }
        let tx = Exchange::send(
            Arc::clone(&mgr),
            SendPayload {
                text,
                hex,
                newline,
                echo: echo.unwrap_or(false),
            },
        )
        .await?;
        matcher.wait(&id, &mgr, tx.after_seq, tx.sent).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn compile(v: serde_json::Value) -> Result<Matcher, String> {
        serde_json::from_value::<Expectation>(v).unwrap().compile()
    }

    #[test]
    fn invalid_matchers_are_rejected_before_sending() {
        for v in [
            json!({"pattern":"["}),
            json!({"pattern":"a*"}),
            json!({"pattern_type":"hex","pattern":"0A1"}),
            json!({"pattern_type":"hex","pattern":"AA é"}),
            json!({"pattern":"ok","timeout_ms":120001}),
        ] {
            assert!(compile(v).is_err());
        }
    }

    #[test]
    fn split_utf8_and_binary_matches_use_byte_positions() {
        let matcher = compile(json!({"pattern":"温度=[0-9]+C"})).unwrap();
        let mut rx = Window::default();
        let data = "!温度=35C\n".as_bytes();
        assert!(rx.feed(&data[..3], &matcher.regex).is_none());
        let found = rx.feed(&data[3..], &matcher.regex).unwrap();
        assert_eq!(found, 1..11);
        assert_eq!(&rx.bytes[rx.context(Some(&found), 4)], &data[1..5]);
        let raw = compile(json!({"pattern_type":"hex","pattern":"ff 00 80"})).unwrap();
        assert!(rx.feed(&[0xff, 0], &raw.regex).is_none());
        assert_eq!(
            rx.feed(&[0x80], &raw.regex),
            Some(data.len()..data.len() + 3)
        );
    }

    #[test]
    fn rolling_window_preserves_offsets_and_timeout_tail() {
        let matcher = compile(json!({"pattern":"hello"})).unwrap();
        let mut rx = Window::default();
        let data = vec![b'x'; WINDOW + 1];
        assert!(rx.feed(&data, &matcher.regex).is_none());
        assert!(rx.bytes.len() <= WINDOW);
        assert!(rx.feed(b"he", &matcher.regex).is_none());
        let found = rx.feed(b"llo", &matcher.regex).unwrap();
        assert_eq!(rx.offset + found.start, data.len());
        assert_eq!(&rx.bytes[rx.context(None, 3)], b"llo");
    }
}
