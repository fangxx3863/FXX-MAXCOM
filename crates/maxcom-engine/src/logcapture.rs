//! 日志捕获：把收发区的行按所选时间戳格式边收边写进临时文件（与二进制捕获同一套临时文件与清理）。
//!
//! 放在引擎而不是前端：数据太快时前端会跳过一部分行不显示，捕获仍须一行不少；
//! 也免得长时间捕获把全部内容压在内存里。
//! 格式与前端 `capture.ts` 一致（浏览器演示仍用它），改动时两边一起改。

use crate::session::{CaptureSink, LogEntryDto};
use chrono::{Local, TimeZone};
use serde::Deserialize;
use std::fs::File;
use std::io::{Error, Read, Seek, Write};
use std::path::PathBuf;

/// 行首时间戳的样式
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogFmt {
    Date,
    Time,
    Relative,
    Delta,
    None,
}

/// 前缀补齐到这个宽度，让正文对齐
const PREFIX_WIDTH: usize = 12;

impl LogFmt {
    fn prefix(self, ts_ms: u64, anchor_ms: i64, prev_ts: Option<u64>) -> String {
        let clock = |f: &str| {
            let at = Local.timestamp_millis_opt(anchor_ms + ts_ms as i64);
            at.single()
                .map(|t| t.format(f).to_string())
                .unwrap_or_default()
        };
        let s = match self {
            LogFmt::None => return String::new(),
            LogFmt::Date => clock("%Y-%m-%d %H:%M:%S%.3f "),
            LogFmt::Time => clock("%H:%M:%S%.3f "),
            LogFmt::Relative => format!("+{ts_ms}ms "),
            LogFmt::Delta => {
                let d = ts_ms as i64 - prev_ts.unwrap_or(ts_ms) as i64;
                format!("Δ{d:+}ms ")
            }
        };
        format!("{s:<PREFIX_WIDTH$}")
    }
}

/// 还没等到换行的行：前半已经写出去了
struct OpenLine {
    ts: u64,
    has_text: bool,
}

pub(crate) struct LogCapture {
    sink: CaptureSink,
    fmt: LogFmt,
    /// 跟随收发区的 HEX 显示：记原始字节而非解码后的文本
    pub(crate) hex: bool,
    prev_ts: Option<u64>,
    open: Option<OpenLine>,
    pub(crate) lines: u64,
    /// 临时文件写不进去而没能记下的字节数
    pub(crate) lost: u64,
}

impl LogCapture {
    pub(crate) fn new(fmt: LogFmt, hex: bool) -> std::io::Result<Self> {
        Ok(Self {
            sink: CaptureSink::new()?,
            fmt,
            hex,
            prev_ts: None,
            open: None,
            lines: 0,
            lost: 0,
        })
    }

    pub(crate) fn feed(&mut self, entries: &[LogEntryDto], anchor_ms: i64) {
        for e in entries {
            if e.skipped > 0 {
                self.close_open_line();
            }
            let hex = self.hex && e.skipped == 0;
            let text = if hex { &e.raw_hex } else { &e.text };
            match &mut self.open {
                Some(line) => {
                    // HEX 串 "48 65" 直接相接会把两个字节粘在一起
                    let gap = self.hex && line.has_text && !text.is_empty();
                    line.has_text |= !text.is_empty();
                    self.lost += self.sink.record(if gap { b" " } else { b"" });
                }
                None => {
                    let prefix = self.fmt.prefix(e.ts_ms, anchor_ms, self.prev_ts);
                    self.lost += self.sink.record(prefix.as_bytes());
                    self.open = Some(OpenLine {
                        ts: e.ts_ms,
                        has_text: !text.is_empty(),
                    });
                }
            }
            self.lost += self.sink.record(text.as_bytes());
            if !e.partial {
                self.close_open_line();
            }
        }
    }

    /// 行到此为止：收到换行，或链路重新建立（上一条链路的半行不与新链路的第一行粘在一起）
    pub(crate) fn close_open_line(&mut self) {
        if let Some(line) = self.open.take() {
            self.lost += self.sink.record(b"\n");
            self.prev_ts = Some(line.ts);
            self.lines += 1;
        }
    }

    /// 第一步：锁内取得要复制的临时文件与已写入的长度；复制本身可能很慢，在锁外做
    pub(crate) fn begin_save(&self) -> (PathBuf, u64) {
        (self.sink.path.clone(), self.sink.flushed)
    }

    /// 第二步（锁内）：补上复制期间新写入的、还在缓冲里的，以及没等到换行的末行
    pub(crate) fn finish_save(&self, dst: &mut File, copied: u64) -> std::io::Result<()> {
        copy_range(&self.sink.path, copied, self.sink.flushed - copied, dst)?;
        dst.write_all(&self.sink.buf)?;
        if self.open.is_some() {
            dst.write_all(b"\n")?;
        }
        Ok(())
    }
}

/// 把临时文件的一段接到 `dst` 后面，边读边写，不整份读进内存
pub(crate) fn copy_range(
    src: &std::path::Path,
    from: u64,
    len: u64,
    dst: &mut File,
) -> std::io::Result<()> {
    if len == 0 {
        return Ok(());
    }
    let mut src = File::open(src)?;
    src.seek(std::io::SeekFrom::Start(from))?;
    match std::io::copy(&mut src.take(len), dst)? == len {
        true => Ok(()),
        false => Err(Error::other("临时文件不完整")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(ts_ms: u64, text: &str, partial: bool) -> LogEntryDto {
        LogEntryDto {
            ts_ms,
            text: text.into(),
            segments: vec![],
            repaint: None,
            raw_hex: crate::session::hex_of(text.as_bytes()),
            partial,
            dir: Default::default(),
            skipped: 0,
        }
    }

    fn saved(cap: &LogCapture) -> String {
        let (tmp, n) = cap.begin_save();
        let path = tmp.with_extension("out");
        let mut dst = File::create(&path).unwrap();
        copy_range(&tmp, 0, n, &mut dst).unwrap();
        cap.finish_save(&mut dst, n).unwrap();
        drop(dst);
        let s = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        s
    }

    fn run(fmt: LogFmt, hex: bool, entries: &[LogEntryDto]) -> String {
        let mut cap = LogCapture::new(fmt, hex).unwrap();
        cap.feed(entries, 0);
        saved(&cap)
    }

    #[test]
    fn joins_partial_lines_under_one_timestamp() {
        let e = [
            entry(5, "a", true),
            entry(9, "", true),
            entry(20, "b", false),
            entry(18, "c", false),
            entry(30, "$ ", true),
        ];
        assert_eq!(
            run(LogFmt::Relative, false, &e),
            "+5ms        ab\n+18ms       c\n+30ms       $ \n"
        );
        assert_eq!(
            run(LogFmt::Delta, false, &e),
            "Δ+0ms       ab\nΔ+13ms      c\nΔ+12ms      $ \n"
        );
        assert_eq!(run(LogFmt::None, true, &e), "61 62\n63\n24 20\n");
        assert_eq!(run(LogFmt::None, false, &[]), "");
        let back = [entry(9, "x", false), entry(5, "y", false)];
        assert_eq!(
            run(LogFmt::Delta, false, &back),
            "Δ+0ms       x\nΔ-4ms       y\n"
        );
    }

    #[test]
    fn a_gap_is_noted_in_the_file() {
        let e = [
            entry(5, "a", true),
            LogEntryDto::gap(7, 300),
            entry(9, "b", false),
        ];
        assert_eq!(
            run(LogFmt::Relative, true, &e),
            "+5ms        61\n+7ms        [SKIPPED 300 BYTES]\n+9ms        62\n"
        );
    }

    #[test]
    fn a_new_link_does_not_continue_the_old_line() {
        let mut cap = LogCapture::new(LogFmt::None, false).unwrap();
        cap.close_open_line();
        cap.feed(&[entry(1, "half", true)], 0);
        cap.close_open_line();
        cap.feed(&[entry(2, "boot", false)], 0);
        assert_eq!((cap.lines, saved(&cap)), (2, "half\nboot\n".into()));
    }

    #[test]
    fn saving_twice_gives_everything_captured_so_far() {
        let mut cap = LogCapture::new(LogFmt::None, false).unwrap();
        let line = "x".repeat(999);
        for _ in 0..300 {
            cap.feed(&[entry(1, &line, false)], 0);
        }
        let (tmp, copied) = cap.begin_save();
        assert!(copied > 0 && copied < 300_000, "一部分还在缓冲里");
        for _ in 0..300 {
            cap.feed(&[entry(1, &line, false)], 0); // 复制期间继续来数据
        }
        let out = tmp.with_extension("out");
        let mut dst = File::create(&out).unwrap();
        copy_range(&tmp, 0, copied, &mut dst).unwrap();
        cap.finish_save(&mut dst, copied).unwrap();
        assert_eq!(std::fs::metadata(&out).unwrap().len(), 600_000);
        std::fs::remove_file(out).unwrap();
        assert_eq!(saved(&cap).len(), 600_000, "保存失败可以再存一次");
        drop(cap);
        assert!(!tmp.exists(), "丢弃后临时文件随之删除");
    }

    #[test]
    fn clock_prefixes_are_local_time() {
        let at = Local.with_ymd_and_hms(2026, 8, 7, 9, 5, 3).unwrap();
        let anchor = at.timestamp_millis() - 1000;
        let line = |fmt| {
            let mut cap = LogCapture::new(fmt, false).unwrap();
            cap.feed(&[entry(1007, "x", false)], anchor);
            saved(&cap)
        };
        assert_eq!(line(LogFmt::Date), "2026-08-07 09:05:03.007 x\n");
        assert_eq!(line(LogFmt::Time), "09:05:03.007 x\n");
    }
}
