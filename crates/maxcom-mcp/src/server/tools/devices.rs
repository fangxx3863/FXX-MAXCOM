//! 枚举本机串口、USB、HID、调试探针与目标芯片。

use crate::server::{blocking, json, MaxcomMcp};
use maxcom_engine::transport;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListChipsParams {
    /// 可选：按家族名子串过滤（不区分大小写），减少返回体积
    #[serde(default)]
    pub family: Option<String>,
}

#[tool_router(router = devices_router, vis = "pub(super)")]
impl MaxcomMcp {
    #[tool(
        name = "list_serial_ports",
        description = "列出本机串口，含 device（如 COM3、/dev/ttyUSB0）、描述、USB VID/PID、\
                       序列号、厂商与端口类型。Windows 可额外返回 usb_product（USB 产品名）。连接串口前先用它确认 port 字段的确切取值。"
    )]
    pub async fn list_serial_ports(&self) -> Result<String, String> {
        json(&blocking(transport::discover_serial_ports).await?)
    }

    #[tool(
        name = "list_usb_devices",
        description = "列出 USB 设备（WinUSB/libusb 类原始传输的候选），含 VID/PID、厂商、产品、\
                       序列号与接口列表。用于连接自定义 USB 协议设备。"
    )]
    pub async fn list_usb_devices(&self) -> Result<String, String> {
        json(&blocking(transport::discover_usb_devices).await?)
    }

    #[tool(
        name = "list_hid_devices",
        description = "列出 HID 设备（HID 传输的候选），含 VID/PID、厂商、产品、序列号、\
                       usage page/usage 与接口号。复合设备会列出多项（如键盘 + 自定义接口），\
                       连接时把要用的那一项的 interface_number、usage_page、usage 一并填进 \
                       interface、usage_page、usage，否则打开的是第一项。"
    )]
    pub async fn list_hid_devices(&self) -> Result<String, String> {
        json(&blocking(transport::discover_hid_devices).await?)
    }

    #[tool(
        name = "list_probes",
        description = "列出已连接的调试探针（CMSIS-DAP / J-Link 等），返回可直接回填给 \
                       probe_selector 的选择器串。烧录/ RTT 前先用它确认探针。"
    )]
    pub async fn list_probes(&self) -> Result<String, String> {
        json(&blocking(transport::discover_probes).await?)
    }

    #[tool(
        name = "list_chips",
        description = "列出 probe-rs 内置支持的目标芯片（家族 → 变体）。传入 family 可按家族名\
                       子串过滤，避免返回过大的列表。烧录前用它确认 chip 字段的确切取值。"
    )]
    pub async fn list_chips(
        &self,
        Parameters(p): Parameters<ListChipsParams>,
    ) -> Result<String, String> {
        let mut chips = blocking(transport::chip_list).await?;
        if let Some(f) = p.family.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            let needle = f.to_ascii_lowercase();
            chips.retain(|c| c.family.to_ascii_lowercase().contains(&needle));
        }
        json(&chips)
    }
}
