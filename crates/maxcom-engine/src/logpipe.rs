//! 日志线程的加工部分：字节 → 分行 → 解码 → 过滤 → 染色 → [`LogEntryDto`]。
//! 线程、队列与投递在 `session.rs`；这里不碰时钟之外的外部状态，便于单独测试。

use crate::session::{hex_of, IoDir, LogEntryDto, LogOptions};
use maxcom_core::ansistrip::strip_ansi;
use maxcom_core::bus::Chunk;
use maxcom_core::colorize::ColorizeEngine;
use maxcom_core::encoding::{DecodedChunk, StreamDecoder};
use maxcom_core::filter::FilterEngine;
use maxcom_core::splitter::LineSplitter;

/// 长流防护：无换行/无空闲的连续数据（二进制流）累计超过该字节数即强制封行输出。
/// 否则 splitter pending / time_buf 只涨不拆、batch 恒空，前端收不到任何 entries
/// （xterm 走 raw 通道不受影响）；且最终一次性刷出的会是超大单行，前端渲染卡死。
const PARTIAL_FLUSH_CAP: usize = 4096;

/// 日志线程多久看一次是否空闲、投递一批
pub(crate) const HEARTBEAT_MS: u64 = 50;

pub(crate) struct LogPipe {
    decoder: StreamDecoder,
    splitter: LineSplitter,
    /// 超时分包：不按换行拆，整段累积，空闲封行输出为一个时间块
    time_buf: Vec<u8>,
    pub(crate) colorize: ColorizeEngine,
    pub(crate) filter: FilterEngine,
    options: LogOptions,
    /// 当前方向：随每个收到的 chunk 更新，并**保留到下一次来数据**。空闲封行 / 停止收尾
    /// 是在没有 chunk 的时刻产出条目的，此时只能沿用最后一次的方向 —— 那些缓冲字节
    /// 正是它喂进来的（否则 time 分包下回显行会被误标成"接收"）。
    dir: IoDir,
    /// 最后一次有数据到达的时刻
    last_data_ms: u64,
    /// 已加工好、等着投递的条目
    pub(crate) batch: Vec<LogEntryDto>,
    /// 按现在的规则藏掉的行数；清空日志或改了规则后重新计
    pub(crate) filtered: u64,
}

impl LogPipe {
    pub(crate) fn new(options: LogOptions) -> Self {
        let mut splitter = LineSplitter::new();
        splitter.split_on_bare_cr = false; // line mode: split only on LF or CRLF; bare CR is line data
        Self {
            decoder: StreamDecoder::new(&options.encoding),
            splitter,
            time_buf: Vec::new(),
            colorize: ColorizeEngine::new(true),
            filter: FilterEngine::new(),
            options,
            dir: IoDir::Rx,
            last_data_ms: 0,
            batch: Vec::new(),
            filtered: 0,
        }
    }

    pub(crate) fn set_options(&mut self, options: LogOptions) {
        if options.encoding != self.options.encoding {
            self.decoder.set_encoding(&options.encoding);
        }
        self.options = options;
    }

    pub(crate) fn clear(&mut self) {
        self.splitter.clear();
        self.time_buf.clear();
        self.decoder.reset();
        self.filtered = 0;
    }

    fn by_line(&self) -> bool {
        self.options.split_mode == "line"
    }

    pub(crate) fn feed(&mut self, chunk: Chunk) {
        let now = chunk.at_ms;
        if chunk.skipped > 0 {
            // 来不及处理而跳过：前后都不是整行，不能接在一起；就地占一条注明
            self.finish();
            self.batch.push(LogEntryDto::gap(now, chunk.skipped));
            return;
        }
        self.catch_up(now.min(self.last_data_ms.saturating_add(chunk.quiet_ms)));
        self.dir = chunk.dir;
        self.last_data_ms = now;
        if self.by_line() {
            for raw in self.splitter.feed(&chunk.bytes) {
                // ── 流式解码 ──
                // decoder 持有「半个字符」：行末被读块边界切断的汉字不会被劈开，
                // 而是留在解码器内部，等下一行到齐后自动接上还原。
                // 这就是「切界问题」的根治点：切点永远落在字符边界上。
                let mut dec = self.decoder.feed(&raw);
                // 完整行 = **硬边界**：行末残留的半个字符**不可能再补齐**
                // （换行字节不属于任何多字节字符），在此冲掉。
                // 不冲掉的话，它会被带进**下一行**、让下一行整体误判编码
                // → 下一行整行变乱码。
                let tail = self.decoder.close_boundary();
                dec.text.push_str(&tail.text);
                dec.raw.extend_from_slice(&tail.raw);
                self.emit(dec, now, false);
            }
            // 长流防护：连续流无换行（二进制流）时空闲封行永不触发（last_data_ms 持续刷新）、
            // pending 只涨不拆 → batch 恒空 → 前端收发区冻结。pending 超过
            // PARTIAL_FLUSH_CAP 即强制以新行输出（partial=false），保证前端持续收到数据。
            // 只取前 CAP 字节、余量回填 pending：触发式整段取走会因读块(≤4096)叠加
            // 产生近 8KB 的 entry，硬约束单条 ≤ CAP 更稳。
            if self.splitter.pending_bytes() >= PARTIAL_FLUSH_CAP {
                let mut raw = self.splitter.flush_pending_line();
                let excess = raw.split_off(PARTIAL_FLUSH_CAP);
                // 截断点同样不能劈开多字节字符：交给流式解码器 ——
                // 它会把末尾的半个字符**留在内部**，下一批到齐后自动接上。
                // 余量回填 pending（字节顺序：解码器持有的尾巴 → 余量 → 新数据）。
                if !excess.is_empty() {
                    let _ = self.splitter.feed(&excess);
                }
                self.decode(&raw, now, false);
            }
        } else {
            // 超时分包：不按换行拆，整段累积到 time_buf，靠空闲封行输出为时间块
            self.time_buf.extend_from_slice(&chunk.bytes);
            // 长流防护：time 分包同理——time_buf 超限先输出为时间块（partial=false），
            // 避免连续流下无限累积、空闲才一次性吐出巨块。同样只取前 CAP 字节、余量回填。
            if self.time_buf.len() >= PARTIAL_FLUSH_CAP {
                let mut raw = std::mem::take(&mut self.time_buf);
                // 同上：截断点不能劈开多字节字符 → 留给流式解码器持有
                self.time_buf = raw.split_off(PARTIAL_FLUSH_CAP);
                self.decode(&raw, now, false);
            }
        }
    }

    /// 空闲封行：无换行的残余数据在 idle_timeout 后刷出（未结束部分行，前端续行）。
    /// 时间戳取最后活动时刻；对齐 ADR-0008 智能分包语义。`now`：此前没有别的数据到达。
    ///
    /// partial 仅在 line 分包下为 true（未结束部分行，前端续接亂断行，不把提示符与后续命令拆成两行）；
    /// time 分包下为 false（时间块 = 独立一行）。
    pub(crate) fn idle(&mut self, now: u64) {
        if now.saturating_sub(self.last_data_ms) < self.options.idle_timeout_ms {
            return;
        }
        // ── 空闲封行是「软边界」 ──
        // 半个字符**不能**在这里冲掉：它很可能下一批就到齐了。
        // 流式解码器会把它留在内部，等下一批字节自动接上还原，
        // 前端 partial 续行会把它接回同一行 → 不会出现 U+FFFD。
        self.flush(self.by_line());
    }

    /// 线路安静到了 `at`，下一批才到达。若本线程一直跟得上，其间的空闲早已由 [`Self::idle`] 处理；
    /// 落后时才在这里补上，让分包与处理得快慢无关。
    fn catch_up(&mut self, at: u64) {
        // time 分包：间隔就是包的边界，到点即分，不看心跳何时来。
        // line 分包：封行只为早些显示，间隔短于一次心跳的不必拆成两段（每段单独染色、过滤）
        let slack = if self.by_line() { HEARTBEAT_MS } else { 0 };
        self.idle(at.saturating_sub(slack));
    }

    /// 刷出缓冲里还没成行的字节
    fn flush(&mut self, partial: bool) {
        let raw = match self.by_line() {
            true => self.splitter.flush_pending_line(),
            false => std::mem::take(&mut self.time_buf),
        };
        if !raw.is_empty() {
            self.decode(&raw, self.last_data_ms, partial);
        }
    }

    /// 硬边界收尾（会话结束、数据有缺口）：缓冲全部刷出。解码器里残留的半个字符
    /// **不可能再补齐**，按 U+FFFD 冲掉并单独产出一条（数据不丢）。
    pub(crate) fn finish(&mut self) {
        self.flush(false);
        let tail = self.decoder.close_boundary();
        if !tail.text.is_empty() {
            self.emit(tail, self.last_data_ms, false);
        }
    }

    fn decode(&mut self, raw: &[u8], ts: u64, partial: bool) {
        let dec = self.decoder.feed(raw);
        self.emit(dec, ts, partial);
    }

    fn emit(&mut self, dec: DecodedChunk, ts_ms: u64, partial: bool) {
        // 过滤与 DTO.text 用干净文本，染色要看原文里的 ANSI
        let clean = (dec.text.contains('\x1B')).then(|| strip_ansi(&dec.text));
        if !self.filter.should_show(clean.as_ref().unwrap_or(&dec.text)) {
            self.filtered += u64::from(!partial); // 半行还会随整行再来一次
            return;
        }
        self.batch.push(LogEntryDto {
            ts_ms,
            segments: self.colorize.process_line(&dec.text),
            text: clean.unwrap_or(dec.text),
            raw_hex: hex_of(&dec.raw),
            partial,
            dir: self.dir,
            skipped: 0,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe(split_mode: &str) -> LogPipe {
        let options = LogOptions {
            split_mode: split_mode.into(),
            ..Default::default()
        };
        LogPipe::new(options)
    }

    fn chunk(at_ms: u64, text: &[u8]) -> Chunk {
        Chunk {
            bytes: text.to_vec(),
            dir: IoDir::Rx,
            at_ms,
            quiet_ms: u64::MAX,
            skipped: 0,
        }
    }

    fn gap(at_ms: u64) -> Chunk {
        Chunk {
            skipped: 77,
            ..chunk(at_ms, b"")
        }
    }

    fn texts(p: &mut LogPipe) -> Vec<(u64, String, bool)> {
        let batch = std::mem::take(&mut p.batch);
        let row = |e: LogEntryDto| (e.ts_ms, e.text, e.partial);
        batch.into_iter().map(row).collect()
    }

    fn line(at_ms: u64, s: &str) -> (u64, String, bool) {
        (at_ms, s.into(), false)
    }

    /// 缺口前的半行、半个字符就地了结，不与缺口后的拼成一行
    #[test]
    fn a_gap_stands_between_the_lines() {
        let note = |at| line(at, "[SKIPPED 77 BYTES]");
        let mut p = pipe("line");
        p.feed(chunk(1, "一\n半行中".as_bytes()));
        p.feed(gap(2));
        p.feed(chunk(3, b"tail\nnext\n"));
        assert_eq!(
            texts(&mut p),
            [
                line(1, "一"),
                line(1, "半行中"),
                note(2),
                line(3, "tail"),
                line(3, "next")
            ]
        );

        p.feed(chunk(3, b"half \xe4\xb8"));
        p.feed(gap(4));
        assert_eq!(
            texts(&mut p),
            [line(3, "half "), line(3, "\u{fffd}"), note(4)]
        );

        let mut p = pipe("time");
        p.feed(chunk(1, b"a\nb"));
        p.feed(gap(2));
        p.feed(chunk(3, b"c"));
        p.idle(100);
        assert_eq!(texts(&mut p), [line(1, "a\nb"), note(2), line(3, "c")]);
    }

    /// 同样的到达时刻，边到边处理与积压着一口气处理，分包与时间戳一样
    #[test]
    fn a_backlog_is_split_like_live_data() {
        let arrivals: [(u64, &[u8]); 9] = [
            (100, b"p1 "),
            (104, b"p1b "),
            (114, b"p2 "),
            (123, b"p2b "),
            (133, b"p3\n"),
            (400, b"half "),
            (900, b"line\nx"),
            (1000, b"y\n"),
            (1009, b"z\n"),
        ];
        let run = |mode: &str, live: bool| {
            let mut p = pipe(mode);
            let mut tick = 0;
            for (at, text) in arrivals {
                while live && tick < at {
                    p.idle(tick);
                    tick += HEARTBEAT_MS;
                }
                p.feed(chunk(at, text));
            }
            p.idle(5000);
            texts(&mut p)
        };
        let packets = [
            line(104, "p1 p1b "),
            line(123, "p2 p2b "),
            line(133, "p3\n"),
            line(400, "half "),
            line(900, "line\nx"),
            line(1009, "y\nz\n"),
        ];
        assert_eq!(run("time", true), packets);
        assert_eq!(run("time", false), packets);
        let lines = [
            line(133, "p1 p1b p2 p2b p3"),
            (400, "half ".into(), true),
            line(900, "line"),
            (900, "x".into(), true),
            line(1000, "y"),
            line(1009, "z"),
        ];
        assert_eq!(run("line", true), lines);
        assert_eq!(run("line", false), lines);

        // 读线程被按住过：隔得久不等于线路空闲
        let mut p = pipe("time");
        p.feed(chunk(100, b"a"));
        p.feed(Chunk {
            quiet_ms: 9,
            ..chunk(900, b"b")
        });
        p.feed(Chunk {
            quiet_ms: 10,
            ..chunk(910, b"c")
        });
        p.finish();
        assert_eq!(texts(&mut p), [line(900, "ab"), line(910, "c")]);
    }
}
