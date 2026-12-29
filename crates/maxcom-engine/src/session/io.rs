//! 原始收发记录与发送。发送失败时撤回记录，本地回显只投给日志。
use super::clock::{now_mono_ms, shown_wall_ms};
use super::{LinkIdentity, SessionManager};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// I/O 记录方向（MCP `read_io` 区分「设备发来的」与「我发出去的」）。
///
/// 直接复用 `maxcom_core::bus::Dir`：总线载荷（谁会到达日志管线）与 I/O 环形缓冲说的是
/// 同一件事，各写一份枚举只会在跨层传参时错配。别名保持既有调用点（`IoDir::Rx`）不变。
pub use maxcom_core::bus::Dir as IoDir;

/// 会话最近 I/O 记录块（原始字节，未解码、未分行）。
///
/// 语义刻意贴着 ADR-0015「单一原始流」：这里存的就是读线程/写路径看到的原始字节，
/// 不做染色/过滤，保证 MCP 侧看到的是事实而非渲染结果。
#[derive(Debug, Clone)]
pub struct IoChunk {
    /// 序号：会话内单调递增。同一毫秒内多块也能精确定序，`io_since` 据此续读。
    pub seq: u64,
    /// 墙钟毫秒（不是单调钟：AI 侧需要能直接读懂"什么时候"）
    pub ts_ms: u64,
    pub dir: IoDir,
    pub data: Vec<u8>,
}

/// 单块上限：一次大读取切分为多块，避免单条记录吃掉整个环（也便于按序续读）。
const IO_CHUNK_MAX: usize = 32 * 1024;
/// 环形缓冲总容量（字节）：超出丢最旧。512 KiB 约合 2 分钟 @ 4 KB/s 的持续流量。
const IO_RING_CAP: usize = 512 * 1024;

/// 会话级 I/O 环形缓冲（固定上限，丢最旧）。
///
/// 为什么需要它：前端只有自己的行模型（`LogViewPage.rows`），后端此前**没有任何**
/// 可查询的历史视图 —— 而 MCP 需要「发一条命令、读回响应」这条最基本的闭环。
/// 这里只保留最近若干字节，长期运行不会无界增长。
#[derive(Default)]
pub(super) struct IoRing {
    next_seq: u64,
    bytes: usize,
    chunks: VecDeque<IoChunk>,
}

impl IoRing {
    /// 返回所占的序号范围
    pub(super) fn push(
        &mut self,
        dir: IoDir,
        data: &[u8],
        ts_ms: u64,
    ) -> std::ops::RangeInclusive<u64> {
        let first = self.next_seq + 1;
        for part in data.chunks(IO_CHUNK_MAX) {
            self.next_seq += 1;
            self.bytes += part.len();
            self.chunks.push_back(IoChunk {
                seq: self.next_seq,
                ts_ms,
                dir,
                data: part.to_vec(),
            });
        }
        // 至少保留一块：容量远大于单块上限，正常不会退化为空环
        while self.bytes > IO_RING_CAP && self.chunks.len() > 1 {
            if let Some(old) = self.chunks.pop_front() {
                self.bytes -= old.data.len();
            }
        }
        first..=self.next_seq
    }

    /// 撤回没能发出去的记录
    fn retract(&mut self, seqs: std::ops::RangeInclusive<u64>) {
        self.chunks.retain(|c| !seqs.contains(&c.seq));
        self.bytes = self.chunks.iter().map(|c| c.data.len()).sum();
    }

    /// 取 `seq > after_seq` 的块，累计字节数不超过 `max_bytes`（首块超限也照样返回，保证能推进）。
    fn since(&self, after_seq: u64, max_bytes: usize) -> Vec<IoChunk> {
        let mut out = Vec::new();
        let mut total = 0usize;
        for c in &self.chunks {
            if c.seq <= after_seq {
                continue;
            }
            if !out.is_empty() && total + c.data.len() > max_bytes {
                break;
            }
            total += c.data.len();
            out.push(c.clone());
        }
        out
    }

    fn max_seq(&self) -> u64 {
        self.next_seq
    }

    /// 环内最旧块序号（环为空返回 `next_seq`）。调用方据此识别「中间数据已被覆盖」的断档。
    fn oldest_seq(&self) -> u64 {
        self.chunks.front().map(|c| c.seq).unwrap_or(self.next_seq)
    }

    fn clear(&mut self) {
        self.chunks.clear();
        self.bytes = 0;
    }
}

/// 发送负载：文本或 hex 二选一（对齐发送面板）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendPayload {
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub hex: Option<String>,
    /// 追加换行："none" | "\n" | "\r" | "\r\n"
    #[serde(default)]
    pub newline: String,
    /// 本次发送是否参与本地回显（设备不回显时也能在收发区看到自己发了什么）。
    /// 默认 false：终端击键、发文件分块、Modbus 组帧等都不该被当成接收内容刷进日志。
    #[serde(default)]
    pub echo: bool,
}

impl SessionManager {
    /// 读取最近 I/O：返回 `seq > after_seq` 的块（累计不超过 `max_bytes`），
    /// 以及 `(当前最大 seq, 环内最旧 seq)`。
    ///
    /// 用法（MCP `read_io`）：首次调用传 `after_seq = 0` 取全量近况，
    /// 之后用上次返回的最大 seq 续读；若 `最旧 seq > after_seq + 1` 说明中间数据
    /// 已被环形缓冲覆盖（客户端应知道自己漏了一截）。
    pub fn io_since(&self, after_seq: u64, max_bytes: usize) -> (Vec<IoChunk>, u64, u64) {
        let ring = self.io_ring.lock().unwrap();
        (
            ring.since(after_seq, max_bytes),
            ring.max_seq(),
            ring.oldest_seq(),
        )
    }

    /// 清空最近 I/O 环形缓冲（MCP `clear_log` 用：与前端显示区的清空各管各的，
    /// 因此不与 `Cmd::ClearLog` 合并 —— 前端清屏不应抹掉 AI 正在读的历史）。
    pub fn clear_io(&self) {
        self.io_ring.lock().unwrap().clear();
    }

    /// 发送数据（文本/hex + 可选换行）。TX 计入统计。
    pub fn send(&self, payload: &SendPayload) -> Result<usize, String> {
        self.send_bound(payload, None)
    }

    pub(crate) fn send_bound(
        &self,
        payload: &SendPayload,
        expected: Option<&LinkIdentity>,
    ) -> Result<usize, String> {
        // 编码大块数据前先固定接收方，避免编码或排队期间换了客户端。
        let (write, stats, bus, linked, client, binding) = self.with_active(|a| {
            let linked = a.status.link.load(Ordering::Relaxed);
            let client = (a.kind == "tcp_server")
                .then(|| (a.status.clone(), a.status.tcp_peer.lock().unwrap().clone()));
            (
                a.write.clone(),
                a.stats.clone(),
                a.bus.clone(),
                linked,
                client,
                expected.map(|id| (id, a.status.clone())),
            )
        })?;
        let bytes = payload.encode()?;
        let n = bytes.len();
        // 写锁本身保证多个调用方的数据不会互相穿插
        let mut w = write.lock().unwrap();
        // 与自动重连和 TCP 客户端切换共用写锁，覆盖队列中等待时发生的换代。
        if binding.is_some_and(|(id, status)| !id.matches(&status)) {
            return Err("自动化目标已变化，发送已取消".into());
        }
        if let Some((status, expected)) = client {
            let peer = expected.ok_or(crate::transport::tcp::WAITING)?;
            if !status.link.load(Ordering::Relaxed)
                || !status
                    .tcp_peer
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|p| Arc::ptr_eq(p, &peer))
            {
                return Err("TCP 客户端已切换，发送已取消".into());
            }
        }
        // 先记录、后发送：等写完再记，设备边收边答时，回答会排到命令前面。
        // 链路已断时必然失败，就不记了
        let sent = linked.then(|| {
            // MCP read_io 需要能回看自己发了什么
            let at = now_mono_ms();
            let seqs = (self.io_ring.lock().unwrap()).push(IoDir::Tx, &bytes, shown_wall_ms(at));
            // 本地回显：设备不回显时也能在收发区看到自己发了什么。
            // 只投给 "log"，避免发送内容被绘图线程当成接收帧解析。
            // 方向必须标 Tx：这条字节与真实接收同在一条日志管线上，不标就分不出是自己发的。
            if payload.echo {
                bus.publish_to("log", &bytes, IoDir::Tx, at);
            }
            seqs
        });
        if let Err(e) = w.write_all(&bytes) {
            if let Some(seqs) = sent {
                self.io_ring.lock().unwrap().retract(seqs);
                if payload.echo {
                    // 纯 ASCII：日志可能正按 GBK 等编码解读
                    bus.publish_to("log", b" [TX FAILED]\n", IoDir::Tx, now_mono_ms());
                }
            }
            return Err(e.to_string());
        }
        stats.record_tx(n);
        Ok(n)
    }
}

impl SendPayload {
    fn encode(&self) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        if let Some(text) = &self.text {
            out.extend_from_slice(text.as_bytes());
        }
        if let Some(hex) = &self.hex {
            let clean: String = hex.chars().filter(|c| !c.is_whitespace()).collect();
            let bytes = decode_hex(&clean)?;
            out.extend_from_slice(&bytes);
        }
        match self.newline.as_str() {
            "\n" => out.push(b'\n'),
            "\r" => out.push(b'\r'),
            "\r\n" => out.extend_from_slice(b"\r\n"),
            _ => {}
        }
        Ok(out)
    }
}

fn decode_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("hex 长度必须为偶数".into());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| format!("非法 hex: {e}")))
        .collect()
}

/// "48 65 6C"
pub(crate) fn hex_of(bytes: &[u8]) -> String {
    let digit = |n: u8| b"0123456789ABCDEF"[usize::from(n & 15)];
    let mut out = Vec::with_capacity(bytes.len() * 3);
    for b in bytes {
        out.extend_from_slice(&[digit(b >> 4), digit(*b), b' ']);
    }
    out.pop();
    String::from_utf8(out).unwrap_or_default()
}

#[cfg(test)]
mod io_ring_tests {
    use super::*;

    fn bytes(n: usize) -> Vec<u8> {
        vec![0xAB; n]
    }

    #[test]
    fn since_returns_chunks_after_given_seq_in_order() {
        let mut ring = IoRing::default();
        ring.push(IoDir::Rx, b"hello", 1_000);
        ring.push(IoDir::Tx, b"world", 1_001);

        let all = ring.since(0, usize::MAX);
        assert_eq!(all.len(), 2);
        assert_eq!(
            (all[0].seq, all[0].dir, all[0].ts_ms),
            (1, IoDir::Rx, 1_000)
        );
        assert_eq!(all[0].data, b"hello");
        assert_eq!((all[1].seq, all[1].dir), (2, IoDir::Tx));
        assert_eq!(all[1].data, b"world");
        assert_eq!(ring.max_seq(), 2);

        // 续读语义：用上次返回的最大 seq 再读，不重不漏
        assert!(ring.since(2, usize::MAX).is_empty());
        let tail = ring.since(1, usize::MAX);
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].seq, 2);
    }

    #[test]
    fn oversized_write_is_split_into_bounded_chunks() {
        let mut ring = IoRing::default();
        let big = bytes(IO_CHUNK_MAX * 2 + 7);
        ring.push(IoDir::Rx, &big, 42);
        let chunks = ring.since(0, usize::MAX);
        // 2 个满块 + 1 个残块
        assert_eq!(chunks.len(), 3);
        assert!(chunks.iter().all(|c| c.data.len() <= IO_CHUNK_MAX));
        assert_eq!(
            chunks.iter().map(|c| c.data.len()).sum::<usize>(),
            big.len(),
            "切分不得丢字节"
        );
        assert_eq!(
            chunks.iter().map(|c| c.seq).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn ring_drops_oldest_and_never_exceeds_capacity() {
        let mut ring = IoRing::default();
        let step = 64 * 1024;
        for _ in 0..16 {
            ring.push(IoDir::Rx, &bytes(step), 7);
        }
        // 16 × 64 KiB = 1 MiB 写入，环只能装 512 KiB
        assert_eq!(ring.bytes, IO_RING_CAP, "环占用应被钳到容量上限");
        assert_eq!(ring.max_seq(), (16 * step).div_ceil(IO_CHUNK_MAX) as u64);
        assert!(ring.oldest_seq() > 1, "最旧块应已被丢弃");

        let kept = ring.since(0, usize::MAX);
        let total: usize = kept.iter().map(|c| c.data.len()).sum();
        assert!(total <= IO_RING_CAP);
        assert_eq!(kept.first().unwrap().seq, ring.oldest_seq());
        assert_eq!(kept.last().unwrap().seq, ring.max_seq());
    }

    #[test]
    fn since_caps_returned_bytes_but_always_returns_first_chunk() {
        let mut ring = IoRing::default();
        for i in 0..4 {
            ring.push(IoDir::Rx, &bytes(100), i);
        }
        // 限额 250：前两块 200 ≤ 250，第三块会越界 → 只回两块
        assert_eq!(ring.since(0, 250).len(), 2);
        // 限额小于单块：仍要回首块，否则客户端永远推不动
        let got = ring.since(0, 10);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].data.len(), 100);
    }

    #[test]
    fn clear_empties_ring_but_keeps_sequence_monotonic() {
        let mut ring = IoRing::default();
        ring.push(IoDir::Rx, b"abc", 1);
        ring.clear();
        assert!(ring.since(0, usize::MAX).is_empty());
        assert_eq!(ring.oldest_seq(), ring.max_seq());

        // 序号不回退：清空后新块仍大于旧序号，客户端按旧 seq 续读不会错位
        ring.push(IoDir::Tx, b"d", 2);
        assert_eq!(ring.max_seq(), 2);
        assert_eq!(ring.since(1, usize::MAX).len(), 1);
    }
}
