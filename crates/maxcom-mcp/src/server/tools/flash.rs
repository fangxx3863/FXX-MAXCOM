//! 通过调试探针烧录固件。

use crate::server::{blocking, json, MaxcomMcp};
use maxcom_engine::transport::flashing::{self, FlashConfig, FlashProgressDto};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use std::sync::{Arc, Mutex};

#[tool_router(router = flash_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "flash_firmware",
        description = "用 probe-rs 通过调试探针烧录固件（.elf/.hex/.bin/.uf2）。参数同烧录页：\
                       chip 应写明型号（STM32 等多数芯片不支持 auto）、probe_selector 省略则取第一个探针。\
                       默认只擦写固件覆盖到的扇区，其余内容保留；chip_erase=true 会先擦除整片，\
                       连同 bootloader 与参数区，除非用户明确要求否则不要使用。\
                       正在使用同一探针的 RTT 会话会自动暂停，烧录后恢复。\
                       本调用会阻塞到烧录结束，返回结果与最后若干条进度事件。"
    )]
    pub async fn flash_firmware(
        &self,
        Parameters(cfg): Parameters<FlashConfig>,
    ) -> Result<String, String> {
        let target = format!(
            "chip={} path={} format={}",
            if cfg.chip.trim().is_empty() {
                "auto"
            } else {
                cfg.chip.trim()
            },
            cfg.path,
            if cfg.format.trim().is_empty() {
                "auto"
            } else {
                cfg.format.trim()
            }
        );
        // 烧录是长阻塞操作（擦写 + 校验可达数十秒），必须离开 async 工作线程
        let (result, events) = blocking(move || {
            let events: Arc<Mutex<Vec<FlashProgressDto>>> = Arc::new(Mutex::new(Vec::new()));
            let sink = events.clone();
            let r = flashing::flash(&cfg, move |p| {
                if let Ok(mut g) = sink.lock() {
                    g.push(p);
                }
            });
            (r, events)
        })
        .await?;

        let events = events.lock().unwrap();
        let tail_from = events.len().saturating_sub(20);
        json(&serde_json::json!({
            "target": target,
            "ok": result.is_ok(),
            "message": match result { Ok(m) => m, Err(e) => e },
            "progress_events": events.len(),
            "last_events": &events[tail_from..],
        }))
    }
}
