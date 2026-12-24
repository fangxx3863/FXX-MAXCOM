//! probe-rs 固件烧录（Flash 编程）。
//!
//! 与 RTT 共用同一个探针附着逻辑（`rtt::attach_session`），通过 probe-rs 的
//! built-in formats 支持 ELF / Intel HEX / BIN / UF2 固件文件。
//!
//! 烧录成功后可选复位目标芯片；"一键运行"由前端在同一会话里继续走 RTT 连接。

use super::rtt::{attach_session, chain, Purpose};
use probe_rs::config::MemoryRegion;
use probe_rs::flashing::{
    download_file_with_options, BinLoader, BinOptions, DownloadOptions, ElfLoader, FlashProgress,
    HexLoader, ProgressEvent, ProgressOperation, Uf2Loader,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// 前端烧录请求 DTO（与 app/src/types.ts 的 FlashConfig 对齐）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FlashConfig {
    /// 探针选择器（"VID:PID" 或 "VID:PID:serial"，空 = 第一个探针）
    #[serde(default)]
    pub probe_selector: String,
    /// 目标芯片名，如 "nrf52840"、"rp2040"、"STM32F103C8"；空或 "auto" → 自动识别
    /// （STM32 等多数芯片不支持自动识别，须写明型号）
    pub chip: String,
    /// 固件文件绝对路径
    pub path: String,
    /// 固件格式："auto" 或 "elf" / "hex" / "bin" / "uf2"
    #[serde(default = "default_format")]
    pub format: String,
    /// BIN 文件烧录基址（仅 format=bin 有效；空 = 目标的启动 Flash 起始地址）
    #[serde(default)]
    pub bin_base_address: Option<u64>,
    /// 烧录后回读校验
    #[serde(default = "default_true")]
    pub verify: bool,
    /// 烧录完成后复位芯片
    #[serde(default = "default_true")]
    pub reset: bool,
    /// 烧录前擦除整片 Flash（连同 bootloader、参数区；部分芯片还包括 UICR 之类的配置）。
    /// 默认只擦固件覆盖到的扇区，其余内容原样保留
    #[serde(default)]
    pub chip_erase: bool,
}

fn default_format() -> String {
    "auto".into()
}

fn default_true() -> bool {
    true
}

fn infer_format(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "elf" | "out" | "axf" => Some("elf"),
        "hex" | "ihex" | "ihx" => Some("hex"),
        "bin" | "binary" => Some("bin"),
        "uf2" => Some("uf2"),
        _ => None,
    }
}

/// 烧录进度事件 DTO（前端进度条/阶段文本渲染）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct FlashProgressDto {
    /// 事件类型：layout | add | started | progress | finished | failed | message
    pub kind: String,
    /// 操作阶段：erase | fill | program | verify | ""（未知）
    pub operation: String,
    /// progress 时已处理字节；finished 时为该阶段总字节
    pub size: u64,
    /// 操作总量（未知为 0，前端据此显示不确定进度）
    pub total: u64,
    /// 附加消息（DiagnosticMessage / failed 详情）
    pub message: String,
}

fn op_str(op: ProgressOperation) -> String {
    match op {
        ProgressOperation::Erase => "erase".into(),
        ProgressOperation::Fill => "fill".into(),
        ProgressOperation::Program => "program".into(),
        ProgressOperation::Verify => "verify".into(),
    }
}

fn dto_of(ev: ProgressEvent) -> FlashProgressDto {
    use ProgressEvent::*;
    match ev {
        FlashLayoutReady { .. } => FlashProgressDto {
            kind: "layout".into(),
            operation: String::new(),
            size: 0,
            total: 0,
            message: String::new(),
        },
        AddProgressBar { operation, total } => FlashProgressDto {
            kind: "add".into(),
            operation: op_str(operation),
            size: 0,
            total: total.unwrap_or(0),
            message: String::new(),
        },
        Started(operation) => FlashProgressDto {
            kind: "started".into(),
            operation: op_str(operation),
            size: 0,
            total: 0,
            message: String::new(),
        },
        Progress {
            operation, size, ..
        } => FlashProgressDto {
            kind: "progress".into(),
            operation: op_str(operation),
            size,
            total: 0,
            message: String::new(),
        },
        Failed(operation) => FlashProgressDto {
            kind: "failed".into(),
            operation: op_str(operation),
            size: 0,
            total: 0,
            message: String::new(),
        },
        Finished(operation) => FlashProgressDto {
            kind: "finished".into(),
            operation: op_str(operation),
            size: 0,
            total: 0,
            message: String::new(),
        },
        DiagnosticMessage { message } => FlashProgressDto {
            kind: "message".into(),
            operation: String::new(),
            size: 0,
            total: 0,
            message,
        },
    }
}

/// 没填 BIN 基址时用哪里：启动 Flash 的起始地址。
///
/// probe-rs 把「未指定」当作地址 0（其源码注明应为启动区、尚未实现），在 STM32 等
/// Flash 不从 0 开始的芯片上只会报「该地址没有 Flash」。
/// 芯片描述没标启动区、但 0 处有 Flash（如 CH32V 的映射）时保持 0；都不满足则返回 None。
fn default_bin_base(map: &[MemoryRegion]) -> Option<u64> {
    let nvm = || map.iter().filter_map(MemoryRegion::as_nvm_region);
    nvm()
        .filter(|r| r.is_boot_memory() && !r.is_alias)
        .map(|r| r.range.start)
        .min()
        .or_else(|| nvm().any(|r| r.range.contains(&0)).then_some(0))
}

/// 从进度事件里得知的情况
#[derive(Default)]
struct Seen {
    /// 要写入 Flash 的字节数
    program: u64,
    /// 读回扇区原有内容时失败（此时还没有擦除任何东西）
    fill_failed: bool,
}

static RUNNING: AtomicUsize = AtomicUsize::new(0);

struct Running;

impl Running {
    fn start() -> Self {
        RUNNING.fetch_add(1, Ordering::SeqCst);
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// 是否有烧录正在进行
pub fn is_running() -> bool {
    RUNNING.load(Ordering::SeqCst) > 0
}

/// 执行一次烧录，成功返回人类可读的完成信息。`on_progress` 在烧录过程中被同步回调（阶段事件）。
///
/// 探针若正被 RTT 会话使用，会请它暂时让出，烧录结束后它自行恢复。
pub fn flash(
    config: &FlashConfig,
    on_progress: impl FnMut(FlashProgressDto) + Send + 'static,
) -> Result<String, String> {
    if config.path.trim().is_empty() {
        return Err("请选择固件文件".into());
    }
    let path = Path::new(&config.path);
    if !path.is_file() {
        return Err(format!("固件文件不存在: {}", config.path));
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() == 0) {
        return Err(format!("固件文件是空的: {}", config.path));
    }
    let format = if config.format == "auto" || config.format.is_empty() {
        infer_format(path)
            .ok_or_else(|| format!("无法自动识别固件格式，请手动选择: {}", config.path))?
    } else {
        config.format.as_str()
    };

    let _running = Running::start();
    let mut link = attach_session(&config.probe_selector, &config.chip, Purpose::Flash)
        .map_err(|e| e.to_string())?;
    let session = &mut link.session;

    let seen = Arc::new(Mutex::new(Seen::default()));
    let on_progress = Arc::new(Mutex::new(on_progress));
    let mut download = |keep: bool| {
        let (seen, on_progress) = (seen.clone(), on_progress.clone());
        let mut o = DownloadOptions::new();
        o.verify = config.verify;
        o.do_chip_erase = config.chip_erase;
        // Flash 按扇区擦除。镜像只占扇区的一部分时，先读出其余内容、擦除后写回
        o.keep_unwritten_bytes = keep;
        o.progress = FlashProgress::new(move |ev| {
            let mut s = seen.lock().unwrap();
            match &ev {
                ProgressEvent::AddProgressBar {
                    operation: ProgressOperation::Program,
                    total,
                } => s.program += total.unwrap_or(0),
                ProgressEvent::Failed(ProgressOperation::Fill) => {
                    s.fill_failed = true;
                    return; // 随后会换个方式再来，不是最终失败
                }
                _ => {}
            }
            (on_progress.lock().unwrap())(dto_of(ev));
        });
        let res = match format {
            "elf" => download_file_with_options(session, path, ElfLoader(Default::default()), o),
            "hex" | "ihex" | "intelhex" => download_file_with_options(session, path, HexLoader, o),
            "bin" | "binary" => {
                let base = config
                    .bin_base_address
                    .or_else(|| default_bin_base(&session.target().memory_map))
                    .ok_or("无法确定该芯片的 Flash 起始地址，请填写 BIN 烧录基址")?;
                let options = BinOptions {
                    base_address: Some(base),
                    skip: 0,
                };
                download_file_with_options(session, path, BinLoader(options), o)
            }
            "uf2" => download_file_with_options(session, path, Uf2Loader, o),
            other => {
                return Err(format!("不支持的固件格式: {other}（支持 elf/hex/bin/uf2）"));
            }
        };
        res.map_err(|e| format!("烧录失败: {}", chain(&e)))
    };

    let mut note = "";
    let mut res = download(!config.chip_erase);
    if res.is_err() && std::mem::take(&mut seen.lock().unwrap().fill_failed) {
        // 有的芯片（如 LPC55）读空白 Flash 会报错：无法读回，也就谈不上保留
        note = "（读不出同一扇区里的原有内容，固件以外的部分未能保留）";
        res = download(false);
    }
    res?;
    if seen.lock().unwrap().program == 0 {
        return Err("没有向 Flash 写入任何内容：文件里没有数据，或地址不在 Flash 范围内".into());
    }

    if config.reset {
        link.forget_old_rtt();
        let fail = |e: &dyn std::fmt::Display| format!("已写入，但烧录后复位失败: {e}");
        let mut core = link.session.core(0).map_err(|e| fail(&chain(&e)))?;
        core.reset().map_err(|e| fail(&chain(&e)))?;
    } else {
        note = match note {
            "" => "（未复位，目标停在暂停状态）",
            n => n,
        };
    }

    Ok(format!("烧录完成: {}{note}", config.path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use probe_rs::config::Registry;

    /// 旧设置与不知道 `chip_erase` 的调用方：不整片擦除
    #[test]
    fn chip_erase_is_opt_in() {
        let c: FlashConfig = serde_json::from_str(r#"{"chip":"x","path":"a.bin"}"#).unwrap();
        assert!(!c.chip_erase && c.verify && c.reset);
    }

    #[test]
    fn bin_without_base_goes_to_boot_flash() {
        let reg = Registry::from_builtin_families();
        for (chip, want) in [
            ("STM32F103C8", Some(0x0800_0000)),
            ("STM32H743ZITx", Some(0x0800_0000)), // 双 bank 取低地址
            ("nRF52840_xxAA", Some(0)),
            ("RP2040", Some(0x1000_0000)),
            ("CH32V003F4P6", Some(0)), // 未标启动区，0 处是 Flash 映射
            ("MEC1727N_B0_SZ", None),
        ] {
            let t = reg.get_target_by_name(chip).unwrap();
            assert_eq!(default_bin_base(&t.memory_map), want, "{chip}");
        }
    }
}
