//! 二进制与日志捕获的生命周期、保存和临时文件清理。
use super::{unix_ms, SessionManager};
use crate::logcapture::{copy_range, LogCapture, LogFmt};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// 二进制捕获落盘：流式写入系统临时目录（分块 flush），避免 1GB 级数据驻留内存。
/// save_capture 把内容写到用户选择的目标路径；成功之后才销毁，临时文件随之删除。
pub(crate) struct CaptureSink {
    pub(crate) path: PathBuf,
    /// 开着就表示有人在用，见 [`remove_stale_captures`]。只在析构时为空
    file: Option<std::fs::File>,
    /// 已完整写进临时文件的字节数（写到一半出错时，文件尾部可能多出残片）
    pub(crate) flushed: u64,
    pub(crate) buf: Vec<u8>,
    total: u64,
    /// 用户已点停止。保存失败时仍留着已捕获的数据，可换个位置再存
    stopped: bool,
    /// 临时文件写不进去了（多半是磁盘满）：保住已捕获的，之后的只计数
    failed: bool,
}

/// 每累计 64KB flush 一次到临时文件（控制写盘粒度，兼顾吞吐与故障丢失面）
const CAP_CHUNK: usize = 64 * 1024;

/// 保证同一毫秒内多次创建临时文件也不同名（并发会话/测试）
static CAP_SEQ: AtomicU64 = AtomicU64::new(0);

impl CaptureSink {
    pub(crate) fn new() -> std::io::Result<Self> {
        let (path, file) = loop {
            let seq = CAP_SEQ.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "{CAP_PREFIX}{}-{}-{seq}.bin",
                std::process::id(),
                unix_ms(),
            ));
            let file = create_owned(&path)?;
            // 刚建好、还没来得及占住，就可能被另一个正在启动的实例当成残留删掉
            if path.exists() {
                break (path, file);
            }
        };
        Ok(Self {
            path,
            file: Some(file),
            flushed: 0,
            buf: Vec::with_capacity(CAP_CHUNK),
            total: 0,
            stopped: false,
            failed: false,
        })
    }

    /// 记下一段数据，返回没能记下的字节数
    pub(crate) fn record(&mut self, data: &[u8]) -> u64 {
        if self.stopped {
            return 0;
        }
        if self.failed {
            return data.len() as u64;
        }
        self.buf.extend_from_slice(data);
        self.total += data.len() as u64;
        if self.buf.len() >= CAP_CHUNK {
            match self.file.as_mut().map(|f| f.write_all(&self.buf)) {
                Some(Ok(())) => {
                    self.flushed += self.buf.len() as u64;
                    self.buf.clear();
                }
                _ => self.failed = true,
            }
        }
        0
    }
}

impl Drop for CaptureSink {
    fn drop(&mut self) {
        self.file = None; // Windows 上开着时谁也删不掉
        let _ = std::fs::remove_file(&self.path);
    }
}

const CAP_PREFIX: &str = "maxcom-capture-";

/// 新建临时文件并占住它，直到关闭（或进程以任何方式结束）
#[cfg(windows)]
fn create_owned(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // 共享读写而不共享删除：别人删它会失败
    let share = 0x1 | 0x2; // FILE_SHARE_READ | FILE_SHARE_WRITE
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true)
        .create_new(true)
        .share_mode(share)
        .open(path)
}

#[cfg(not(windows))]
fn create_owned(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    // 不支持锁的文件系统上，别人也锁不了，于是不会删
    if let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
        let _ = std::fs::remove_file(path); // 有人抢先锁住，那就是正要删它；调用方会另起一个
    }
    Ok(file)
}

/// 删掉以往运行（崩溃、被强行结束）留下的捕获文件。可能有几个实例同时在跑，
/// 别人正开着的不动；不靠文件名里的进程号判断，它会被后来的进程重复使用。
pub fn remove_stale_captures() {
    let Ok(dir) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for entry in dir.flatten() {
        let is_file = entry.file_type().is_ok_and(|t| t.is_file());
        if is_file && entry.file_name().to_str().is_some_and(is_capture_name) {
            let path = entry.path();
            // Windows 上正开着的本就删不掉
            #[cfg(not(windows))]
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            #[cfg(not(windows))]
            if file.try_lock().is_err() {
                continue;
            }
            let _ = std::fs::remove_file(path);
        }
    }
}

/// 只认自己起的名字：前缀 + 进程号 - 毫秒 - 序号
fn is_capture_name(name: &str) -> bool {
    let Some(ids) = name
        .strip_prefix(CAP_PREFIX)
        .and_then(|s| s.strip_suffix(".bin"))
    else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    ids.split('-').count() == 3 && ids.split('-').all(digits)
}

impl SessionManager {
    /// 开始捕获接收数据为二进制
    pub fn start_capture(&self) -> Result<(), String> {
        let mut g = self.capture.lock().unwrap();
        if g.is_some() {
            return Err("已有捕获尚未保存，请先保存或取消".into());
        }
        *g = Some(CaptureSink::new().map_err(|e| format!("创建捕获临时文件失败: {e}"))?);
        self.capture_dropped.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// 停止捕获并写到目标路径，返回字节数。失败时已捕获的数据仍在，可换个位置重试。
    pub fn save_capture(&self, path: &str) -> Result<u64, String> {
        // 写目标文件可能很慢（网络盘、大文件），不持锁，否则接收会停下来等
        let (tmp, flushed, tail) = {
            let mut g = self.capture.lock().unwrap();
            let sink = g.as_mut().ok_or("未在捕获中")?;
            sink.stopped = true;
            (sink.path.clone(), sink.flushed, sink.buf.clone())
        };
        let write = || -> std::io::Result<()> {
            let mut src = std::fs::File::open(&tmp)?.take(flushed);
            let mut dst = std::fs::File::create(path)?;
            if std::io::copy(&mut src, &mut dst)? != flushed {
                return Err(std::io::Error::other("临时文件不完整"));
            }
            dst.write_all(&tail)?;
            dst.sync_all()
        };
        write().map_err(|e| format!("写入失败: {e}（已捕获的数据仍在，可换个位置再存）"))?;
        // 期间可能已被取消并重新开始
        (self.capture.lock().unwrap()).take_if(|s| s.path == tmp);
        Ok(flushed + tail.len() as u64)
    }

    /// 取消捕获：丢弃临时文件，不保存。
    pub fn cancel_capture(&self) {
        self.capture.lock().unwrap().take();
    }

    /// 捕获状态：(是否捕获中（含已停止但还没保存成功）, 已捕获字节, 因临时文件写入失败而丢失的字节)
    pub fn capture_state(&self) -> (bool, u64, u64) {
        let g = self.capture.lock().unwrap();
        (
            g.is_some(),
            g.as_ref().map(|s| s.total).unwrap_or(0),
            self.capture_dropped.load(Ordering::Relaxed),
        )
    }

    /// 开始捕获日志。`hex` = 记原始字节的十六进制而非文本，与收发区的显示一致
    pub fn start_log_capture(&self, fmt: LogFmt, hex: bool) -> Result<(), String> {
        let mut g = self.log_capture.lock().unwrap();
        if g.is_some() {
            return Err("已有捕获尚未保存，请先保存或放弃".into());
        }
        *g = Some(LogCapture::new(fmt, hex).map_err(|e| format!("创建捕获临时文件失败: {e}"))?);
        Ok(())
    }

    pub fn set_log_capture_hex(&self, hex: bool) {
        if let Some(cap) = self.log_capture.lock().unwrap().as_mut() {
            cap.hex = hex;
        }
    }

    /// 日志写到目标路径并结束捕获，返回字节数。写完之前仍在捕获；失败时捕获照旧进行，可换个位置重试。
    pub fn save_log_capture(&self, path: &str) -> Result<u64, String> {
        let (tmp, copied) = match &*self.log_capture.lock().unwrap() {
            Some(cap) => cap.begin_save(),
            None => return Err("未在捕获中".into()),
        };
        let write = || -> std::io::Result<Option<u64>> {
            let mut dst = std::fs::File::create(path)?;
            copy_range(&tmp, 0, copied, &mut dst)?;
            dst.sync_all()?;
            let mut g = self.log_capture.lock().unwrap();
            // 期间可能已被放弃并重新开始
            let Some(cap) = g.as_ref().filter(|c| c.begin_save().0 == tmp) else {
                return Ok(None);
            };
            cap.finish_save(&mut dst, copied)?;
            dst.sync_all()?;
            *g = None;
            Ok(Some(dst.metadata()?.len()))
        };
        write()
            .map_err(|e| format!("写入失败: {e}（捕获仍在继续，可换个位置再存）"))?
            .ok_or_else(|| "捕获已被放弃".into())
    }

    /// 放弃日志捕获：丢弃临时文件，不保存。
    pub fn cancel_log_capture(&self) {
        self.log_capture.lock().unwrap().take();
    }

    /// 日志捕获状态：(是否捕获中, 已捕获行数, 因临时文件写入失败而丢失的字节)
    pub fn log_capture_state(&self) -> (bool, u64, u64) {
        let g = self.log_capture.lock().unwrap();
        g.as_ref()
            .map_or((false, 0, 0), |c| (true, c.lines, c.lost))
    }

    /// 会话要关了：未保存的捕获连同临时文件一起丢弃
    pub fn discard_captures(&self) {
        self.cancel_capture();
        self.cancel_log_capture();
    }
}

/// 上一条链路没写完的半行就此结束，不与新链路的第一行粘在一起
pub(super) fn end_captured_line(capture: &Mutex<Option<LogCapture>>) {
    if let Some(cap) = capture.lock().unwrap().as_mut() {
        cap.close_open_line();
    }
}

#[cfg(test)]
mod capture_sink_tests {
    use super::*;

    #[test]
    fn sink_flushes_on_chunk_boundary_and_removes_its_file() {
        let mut sink = CaptureSink::new().unwrap();
        let path = sink.path.clone();
        // 小块累计在内存，未达 CHUNK 不落盘
        assert_eq!(sink.record(&[1u8; 10]), 0);
        assert_eq!((sink.total, sink.flushed), (10, 0));
        assert_eq!(sink.record(&[2u8; CAP_CHUNK]), 0);
        let all = 10 + CAP_CHUNK as u64;
        assert_eq!((sink.total, sink.flushed), (all, all));
        let got = std::fs::read(&path).unwrap();
        assert!(got[..10].iter().all(|&b| b == 1));
        assert!(got[10..].iter().all(|&b| b == 2));
        drop(sink);
        assert!(!path.exists(), "临时文件应随之删除");
    }

    #[test]
    fn only_abandoned_capture_files_are_removed() {
        let mut live = CaptureSink::new().unwrap();
        live.record(&[7u8; CAP_CHUNK]);
        let at = |name: &str| std::env::temp_dir().join(name);
        let pid = std::process::id();
        // 进程号仍在用也照删：它早已不属于当初那个进程
        let stale = at(&format!("{CAP_PREFIX}{pid}-1-0.bin"));
        let foreign = [
            at(&format!("{CAP_PREFIX}{pid}-notes.bin")),
            at(&format!("{CAP_PREFIX}{pid}-1-0.bin.bak")),
        ];
        for f in foreign.iter().chain([&stale]) {
            std::fs::write(f, "x").unwrap();
        }
        remove_stale_captures();
        assert!(!stale.exists());
        assert_eq!(std::fs::read(&live.path).unwrap().len(), CAP_CHUNK);
        for f in foreign {
            std::fs::remove_file(f).expect("别人的文件不该动");
        }
    }

    /// 临时文件写不进去（磁盘满）：已捕获的保住，之后的如实计为丢失
    #[test]
    fn a_full_temp_disk_keeps_what_was_captured() {
        let mut sink = CaptureSink::new().unwrap();
        assert_eq!(sink.record(&[1u8; CAP_CHUNK]), 0);
        // 只读句柄：写入必然失败
        sink.file = Some(std::fs::File::open(&sink.path).unwrap());
        assert_eq!(sink.record(&[2u8; CAP_CHUNK]), 0, "这一块还在内存里");
        assert_eq!(sink.record(&[3u8; 7]), 7);
        assert_eq!(sink.flushed, CAP_CHUNK as u64);
        assert_eq!(sink.buf, [2u8; CAP_CHUNK]);
        assert_eq!(sink.total, 2 * CAP_CHUNK as u64);
    }
}
