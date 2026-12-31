//! 传输层抽象与实现（TP-T01/T02/T06/T07）。
//!
//! 单连接 + 多实例（ADR-0016）：每个 Session 持有一个传输。
//! 串口走 `serialport` crate（feature `serial`，Windows 目标默认启用）；
//! TCP/UDP/Telnet 共用 `net` 底座，全平台可测。

#[cfg(feature = "rtt")]
pub mod flashing;
#[cfg(feature = "usb")]
pub mod hid;
mod net;
mod pace;
pub(crate) mod port_ident;
#[cfg(any(feature = "rtt", test))]
mod probe_lease;
#[cfg(feature = "rtt")]
pub mod rtt;
// 与 probe-rs 无关的部分单独成模块：没有探针、不开 rtt feature 也能测到
#[cfg(any(feature = "rtt", test))]
mod rtt_link;
#[cfg(any(feature = "rtt", test))]
mod rtt_scan;
#[cfg(feature = "serial")]
pub mod serial;
pub mod ssh;
pub mod tcp;
pub mod telnet;
pub mod udp;
#[cfg(feature = "usb")]
pub mod winusb;

use serde::{Deserialize, Serialize};
use std::io;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;

/// 连接配置 DTO（对齐 transport.schema.json；serde tag = "type"）
///
/// `schema` feature 打开时额外派生 `JsonSchema`：MCP 工具直接以本类型作为入参，
/// 保证「契约文档 / 引擎 / AI 工具」三处不会各写一份而漂移。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ConnConfig {
    Serial {
        port: String,
        #[serde(default = "default_baud")]
        baud: u32,
        #[serde(default = "default_data_bits")]
        data_bits: u8,
        #[serde(default = "default_parity")]
        parity: Parity,
        #[serde(default = "default_stop_bits")]
        stop_bits: StopBits,
        #[serde(default)]
        flow_control: FlowControl,
    },
    TcpClient {
        host: String,
        port: u16,
    },
    TcpServer {
        #[serde(default = "default_listen_host")]
        host: String,
        port: u16,
    },
    UdpClient {
        host: String,
        port: u16,
    },
    Ssh {
        host: String,
        port: u16,
        username: String,
        #[serde(default)]
        password: String,
        // 仅由桌面端的连接命令提供，配置文件和 MCP 均不能指定本地私钥或监听端口。
        #[serde(skip)]
        options: ssh::SshOptions,
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
    },
    Telnet {
        host: String,
        port: u16,
        /// 终端初始尺寸（经 NAWS 上报；省略时用会话最近一次已知尺寸，再不行 80x24）
        #[serde(default)]
        cols: Option<u16>,
        #[serde(default)]
        rows: Option<u16>,
    },
    /// probe-rs RTT（仅 `rtt` feature 编译时可用传输；枚举始终存在以便序列化）
    Rtt {
        /// 探针选择器（"VID:PID" 或 "VID:PID:serial"，空 = 第一个探针）
        #[serde(default)]
        probe_selector: String,
        /// 目标芯片名，如 "nrf52840"、"rp2040"、"STM32F103C8"；空或 "auto" → 自动识别
        /// （STM32 等多数芯片不支持自动识别，须写明型号）
        chip: String,
        /// up 通道（目标→主机，打印输出）
        #[serde(default = "default_channel")]
        up_channel: u32,
        /// down 通道（主机→目标，发送）；默认与 up 相同
        #[serde(default = "default_channel")]
        down_channel: u32,
        /// RTT 控制块起始地址（可选；提供后跳过扫描）
        #[serde(default)]
        rtt_address: Option<u64>,
    },
    /// WinUSB/libusb 类原始 USB 传输（nusb；仅 `usb` feature 编译时可用）
    Winusb {
        vid: u16,
        pid: u16,
        /// 接口号；None = 自动挑选第一个含 bulk/interrupt 数据端点的接口
        #[serde(default)]
        interface: Option<u8>,
        /// OUT 端点地址（如 0x01）；0 = 自动（优先 bulk、回退 interrupt）
        #[serde(default)]
        out_ep: u8,
        /// IN 端点地址（如 0x81）；0 = 自动（优先 bulk、回退 interrupt）
        #[serde(default)]
        in_ep: u8,
        /// 序列号（同 VID:PID 多设备时用于精确匹配；空 = 取第一个匹配设备）
        #[serde(default)]
        serial: Option<String>,
    },
    /// HID 传输（hidapi；仅 `usb` feature 编译时可用）
    Hid {
        vid: u16,
        pid: u16,
        /// 序列号（同 VID:PID 多设备时用于精确匹配；空 = 取第一个匹配设备）
        #[serde(default)]
        serial: Option<String>,
        /// 写时前置的 Report ID（单报告设备为 0）
        #[serde(default)]
        report_id: u8,
        /// 读时是否剥掉首字节 Report ID。设备没有编号报告时数据里本就没有这个字节，此项不起作用
        #[serde(default = "default_strip_report_id")]
        strip_report_id: bool,
        /// 接口号（复合设备用，见枚举结果的 `interface_number`；省略 = 第一个匹配的）
        #[serde(default)]
        interface: Option<i32>,
        /// usage page / usage（同一接口上有多个集合时用；省略 = 不限）
        #[serde(default)]
        usage_page: Option<u16>,
        #[serde(default)]
        usage: Option<u16>,
    },
}

fn default_strip_report_id() -> bool {
    true
}

fn default_listen_host() -> String {
    "127.0.0.1".into()
}
fn default_baud() -> u32 {
    115200
}
fn default_data_bits() -> u8 {
    8
}
fn default_parity() -> Parity {
    Parity::None
}
fn default_stop_bits() -> StopBits {
    StopBits::One
}
fn default_channel() -> u32 {
    0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    #[default]
    None,
    Even,
    Odd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum StopBits {
    #[serde(rename = "1")]
    #[default]
    One,
    #[serde(rename = "2")]
    Two,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum FlowControl {
    #[default]
    None,
    Software,
    Hardware,
}

/// 发现串口信息（P4 端口页枚举用；MCP `list_serial_ports` 复用同一枚举）。
///
/// `device`/`description` 为历史契约字段，恒存在；其余为 USB 端口专有细节，
/// 旧版记录中没有的字段均带默认值。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortInfo {
    pub device: String,
    pub description: String,
    /// Windows 物理 USB 节点的总线报告名称，仅供界面展示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usb_product: Option<String>,
    /// 系统通用驱动生成的默认名称，未被用户或厂商重命名。
    #[serde(default)]
    pub system_generic: bool,
    /// 端口类型："usb" | "pci" | "bluetooth" | "unknown"
    #[serde(default)]
    pub port_type: String,
    /// USB 厂商 ID（仅 usb 端口）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vid: Option<u16>,
    /// USB 产品 ID（仅 usb 端口）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u16>,
    /// USB 序列号（仅 usb 端口；设备未提供时为空）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// USB 厂商名（仅 usb 端口）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    /// USB 接口号（一个设备带多个串口时用来区分）
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface: Option<u8>,
}

/// 枚举到的 USB 接口信息（winusb 设备下拉：选设备后选接口）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsbInterfaceInfo {
    pub number: u8,
    pub class: u8,
    pub subclass: u8,
    pub protocol: u8,
}

/// 枚举到的 USB 设备（winusb 设备下拉用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UsbDeviceInfo {
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub interfaces: Vec<UsbInterfaceInfo>,
}

/// 枚举到的 HID 设备（hid 设备下拉用）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HidDeviceInfo {
    pub vid: u16,
    pub pid: u16,
    pub manufacturer: String,
    pub product: String,
    pub serial: String,
    pub usage_page: u16,
    pub usage: u16,
    pub interface_number: i32,
}

/// 串口文件传输协议（烧录页 BL 交互用：X/Y/ZMODEM）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum ModemProtocol {
    #[default]
    Xmodem,
    Ymodem,
    Zmodem,
}

#[cfg(feature = "rtt")]
pub use flashing::FlashConfig;
#[cfg(feature = "rtt")]
pub use rtt::{ChipFamilyInfo, ProbeInfo};

/// 串口文件传输（X/Y/ZMODEM）：仅在 serial feature 下编译（依赖 serialport + 协议 crate）。
pub mod modem;
pub use modem::ModemProgress;

/// 读取端：阻塞读，Ok(0) 表示本次超时无数据（作为空闲判定节拍）。
pub trait TransportRead: Send {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// TCP 服务端当前的唯一客户端；等待时及其他传输均为空。
    fn tcp_peer(&self) -> Option<std::net::SocketAddr> {
        None
    }

    /// 链路仍在，但有件事该让用户知道（如「目标停在断点上」「正在烧录，RTT 已暂停」）。
    /// 会话在每次读之后查询，变化时随状态广播；`None` = 一切正常。
    fn notice(&self) -> Option<&str> {
        None
    }

    /// 自上次查询以来，数据是否从头开始过（目标复位）：此前没收完的半行 / 半帧应作废
    fn take_restarted(&mut self) -> bool {
        false
    }
}

/// 写入端：独立句柄（TCP/UDP clone、串口 try_clone），与读端互不阻塞。
pub trait TransportWrite: Send {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()>;

    /// 指定一个取消位：置位后，正在等待对端的写入也会很快放弃。
    /// 供独占链路的文件传输使用 —— 它同时握着读写两半，「读端销毁」这个放弃信号等不来。
    /// 写入不会长时间等待的传输（UDP / HID）无需实现。
    fn set_cancel(&mut self, _cancel: Arc<AtomicBool>) {}

    /// DTR 引脚（仅串口有意义；其余传输 no-op）
    fn set_dtr(&mut self, _on: bool) -> io::Result<()> {
        Ok(())
    }

    /// RTS 引脚（仅串口有意义；其余传输 no-op）
    fn set_rts(&mut self, _on: bool) -> io::Result<()> {
        Ok(())
    }

    /// 替换当前 SSH 会话的端口映射。
    fn set_ssh_forwards(&mut self, _forwards: Vec<ssh::SshForward>) -> io::Result<()> {
        Err(io::Error::other("SSH 端口映射仅适用于已连接的 SSH 会话"))
    }

    /// 终端 PTY 窗口尺寸调整（SSH WindowChange / Telnet NAWS；其余传输 no-op）
    fn resize_pty(&mut self, _cols: u16, _rows: u16) -> io::Result<()> {
        Ok(())
    }
}

/// 占位写端：掉线重连期间与断开后替换掉旧写句柄（释放底层设备），附带 send 应报的错误。
pub struct DeadWrite(pub &'static str);

impl TransportWrite for DeadWrite {
    fn write_all(&mut self, _data: &[u8]) -> io::Result<()> {
        Err(io::Error::other(self.0))
    }
}

/// 占位读端：一读就报告给定的错误。用来装配一个「一开始就掉线」的会话
pub struct DeadRead(pub String);

impl TransportRead for DeadRead {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other(self.0.clone()))
    }
}

/// 打开一次连接产出（读端 + 写端）。
pub struct ConnPair {
    pub read: Box<dyn TransportRead>,
    pub write: Box<dyn TransportWrite>,
    pub label: String,
}

/// Android 由应用提供 USB Host 驱动。引擎仍使用普通串口配置、读写线程和重连逻辑。
#[cfg(target_os = "android")]
pub trait AndroidSerial: Send + Sync {
    fn discover(&self) -> Vec<PortInfo>;
    fn open(&self, config: &ConnConfig, cancel: &AtomicBool) -> io::Result<ConnPair>;
}

#[cfg(target_os = "android")]
pub static ANDROID_SERIAL: std::sync::OnceLock<Box<dyn AndroidSerial>> = std::sync::OnceLock::new();

/// 打开连接（按配置分发）。串口未编译 feature 时返回明确错误。
///
/// `cancel` 置位后尽快放弃并返回错误。自动重连在会话读线程里调用本函数，
/// 而断开要等该线程退出 —— 传输若自顾自等到握手超时，用户点「断开」就会一直转圈。
/// 网络类与 RTT 会检查它；串口 / USB 的 open 本身很快，不需要。
pub fn open(config: &ConnConfig, cancel: &AtomicBool) -> io::Result<ConnPair> {
    match config {
        ConnConfig::TcpClient { host, port } => tcp::open(host, *port, cancel),
        ConnConfig::TcpServer { host, port } => tcp::listen(host, *port, cancel),
        ConnConfig::UdpClient { host, port } => udp::open(host, *port, cancel),
        ConnConfig::Ssh {
            host,
            port,
            username,
            password,
            options,
            cols,
            rows,
        } => ssh::open_with_options(
            host,
            *port,
            username,
            password,
            (*cols, *rows),
            options,
            cancel,
        ),
        ConnConfig::Telnet {
            host,
            port,
            cols,
            rows,
        } => telnet::open(host, *port, *cols, *rows, cancel),
        #[cfg(feature = "rtt")]
        ConnConfig::Rtt {
            probe_selector,
            chip,
            up_channel,
            down_channel,
            rtt_address,
        } => rtt::open(
            probe_selector,
            chip,
            *up_channel as usize,
            *down_channel as usize,
            *rtt_address,
            cancel,
        ),
        #[cfg(not(feature = "rtt"))]
        ConnConfig::Rtt { .. } => Err(io::Error::other(
            "rtt support not compiled (feature \"rtt\")",
        )),
        #[cfg(feature = "serial")]
        ConnConfig::Serial { .. } => serial::open(config),
        #[cfg(all(target_os = "android", not(feature = "serial")))]
        ConnConfig::Serial { .. } => ANDROID_SERIAL
            .get()
            .ok_or_else(|| io::Error::other("Android USB 串口驱动未初始化"))?
            .open(config, cancel),
        #[cfg(not(any(feature = "serial", target_os = "android")))]
        ConnConfig::Serial { .. } => Err(io::Error::other(
            "serial support not compiled (feature \"serial\")",
        )),
        #[cfg(feature = "usb")]
        ConnConfig::Winusb {
            vid,
            pid,
            interface,
            out_ep,
            in_ep,
            serial,
        } => winusb::open(*vid, *pid, serial.as_deref(), *interface, *out_ep, *in_ep),
        #[cfg(not(feature = "usb"))]
        ConnConfig::Winusb { .. } => Err(io::Error::other(
            "usb support not compiled (feature \"usb\")",
        )),
        #[cfg(feature = "usb")]
        ConnConfig::Hid {
            vid,
            pid,
            serial,
            report_id,
            strip_report_id,
            interface,
            usage_page,
            usage,
        } => hid::open(
            &hid::Which {
                vid: *vid,
                pid: *pid,
                serial: serial.as_deref(),
                interface: *interface,
                usage_page: *usage_page,
                usage: *usage,
            },
            *report_id,
            *strip_report_id,
        ),
        #[cfg(not(feature = "usb"))]
        ConnConfig::Hid { .. } => Err(io::Error::other(
            "usb support not compiled (feature \"usb\")",
        )),
    }
}

/// 枚举串口。非串口 feature / 无端口 → 空列表，绝不抛异常。
pub fn discover_serial_ports() -> Vec<PortInfo> {
    #[cfg(feature = "serial")]
    {
        serial::discover()
    }
    #[cfg(all(target_os = "android", not(feature = "serial")))]
    {
        ANDROID_SERIAL
            .get()
            .map(|driver| driver.discover())
            .unwrap_or_default()
    }
    #[cfg(not(any(feature = "serial", target_os = "android")))]
    {
        Vec::new()
    }
}

/// 枚举调试探针。非 rtt feature / 无探针 → 空列表，绝不抛异常。
#[cfg(feature = "rtt")]
pub fn discover_probes() -> Vec<ProbeInfo> {
    rtt::discover_probes()
}

/// 列出 probe-rs 内置支持的目标芯片（家族 → 变体）。非 rtt feature → 空列表。
#[cfg(feature = "rtt")]
pub fn chip_list() -> Vec<ChipFamilyInfo> {
    rtt::chip_list()
}

/// 枚举 USB 设备（winusb 传输的设备下拉）。非 usb feature / 无设备 → 空列表，绝不抛异常。
pub fn discover_usb_devices() -> Vec<UsbDeviceInfo> {
    #[cfg(feature = "usb")]
    {
        winusb::discover()
    }
    #[cfg(not(feature = "usb"))]
    {
        Vec::new()
    }
}

/// 枚举 HID 设备（hid 传输的设备下拉）。非 usb feature / 无设备 → 空列表，绝不抛异常。
pub fn discover_hid_devices() -> Vec<HidDeviceInfo> {
    #[cfg(feature = "usb")]
    {
        hid::discover()
    }
    #[cfg(not(feature = "usb"))]
    {
        Vec::new()
    }
}

impl ConnConfig {
    /// 传输类型标签 —— 与 serde 的 `type` 判别值**逐字一致**（`kind_matches_serde_tag` 测试盯着）。
    ///
    /// 为什么单独给一个方法：前端顶栏的「连接类型」下拉要按**真实链路**回填
    /// （连接可能是 MCP/AI 侧发起的，未必等于用户上次在下拉里的选择），
    /// 而它用的正是这套字符串，不必另外定义一份枚举再映射。
    pub fn kind(&self) -> &'static str {
        match self {
            ConnConfig::Serial { .. } => "serial",
            ConnConfig::TcpClient { .. } => "tcp_client",
            ConnConfig::TcpServer { .. } => "tcp_server",
            ConnConfig::UdpClient { .. } => "udp_client",
            ConnConfig::Ssh { .. } => "ssh",
            ConnConfig::Telnet { .. } => "telnet",
            ConnConfig::Rtt { .. } => "rtt",
            ConnConfig::Winusb { .. } => "winusb",
            ConnConfig::Hid { .. } => "hid",
        }
    }

    /// 设备不等主机连上就在发数据，接通时可能正处在一行中间
    pub fn joins_midstream(&self) -> bool {
        matches!(
            self,
            ConnConfig::Serial { .. }
                | ConnConfig::Rtt { .. }
                | ConnConfig::Winusb { .. }
                | ConnConfig::Hid { .. }
        )
    }

    /// 读得慢对端就发得慢，不会丢。其余的不等人：读得慢，系统或设备里那点缓冲就溢出
    pub fn has_flow_control(&self) -> bool {
        matches!(
            self,
            ConnConfig::TcpClient { .. }
                | ConnConfig::TcpServer { .. }
                | ConnConfig::Ssh { .. }
                | ConnConfig::Telnet { .. }
        )
    }

    /// 配置里显式给出的终端尺寸 (列, 行)
    pub(crate) fn term_size(&self) -> Option<(u16, u16)> {
        match *self {
            ConnConfig::Ssh { cols, rows, .. } | ConnConfig::Telnet { cols, rows, .. } => {
                cols.zip(rows)
            }
            _ => None,
        }
    }

    /// 用当前终端尺寸取代建连时的（重新打开同一会话时）
    pub(crate) fn set_term_size(&mut self, size: (u16, u16)) {
        if let ConnConfig::Ssh { cols, rows, .. } | ConnConfig::Telnet { cols, rows, .. } = self {
            (*cols, *rows) = (Some(size.0), Some(size.1));
        }
    }

    /// 串口波特率；其他传输为 None
    pub(crate) fn baud(&self) -> Option<u32> {
        match *self {
            ConnConfig::Serial { baud, .. } => Some(baud),
            _ => None,
        }
    }

    /// 参数校验（连接前调用；非法返回 Err）
    pub fn validate(&self) -> Result<(), String> {
        match self {
            ConnConfig::Serial { port, baud, .. } => {
                if port.is_empty() {
                    return Err("串口未选择".into());
                }
                if *baud < 300 {
                    return Err(format!("非法波特率: {baud}"));
                }
                Ok(())
            }
            ConnConfig::TcpServer { host, port } => tcp::local_addr(host, *port).map(|_| ()),
            ConnConfig::TcpClient { host, port }
            | ConnConfig::UdpClient { host, port }
            | ConnConfig::Ssh { host, port, .. }
            | ConnConfig::Telnet { host, port, .. } => {
                if let ConnConfig::Ssh {
                    password, options, ..
                } = self
                {
                    options.validate(password).map_err(|e| e.to_string())?;
                }
                if host.trim().is_empty() {
                    return Err("主机为空".into());
                }
                if *port == 0 {
                    return Err(format!("非法端口: {port}"));
                }
                Ok(())
            }
            ConnConfig::Rtt { .. } => {
                // 空芯片名 / "auto" → probe-rs 自动识别目标芯片，无需强制填写
                Ok(())
            }
            ConnConfig::Winusb { vid, pid, .. } => {
                if *vid == 0 {
                    return Err("USB VID 无效（未选择设备）".into());
                }
                if *pid == 0 {
                    return Err("USB PID 无效（未选择设备）".into());
                }
                Ok(())
            }
            ConnConfig::Hid { vid, pid, .. } => {
                if *vid == 0 {
                    return Err("HID VID 无效（未选择设备）".into());
                }
                if *pid == 0 {
                    return Err("HID PID 无效（未选择设备）".into());
                }
                Ok(())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每种传输各来一个样本配置（新增传输时必须在此补一行）。
    fn sample_configs() -> Vec<ConnConfig> {
        vec![
            ConnConfig::Serial {
                port: "COM1".into(),
                baud: 115200,
                data_bits: 8,
                parity: Parity::None,
                stop_bits: StopBits::One,
                flow_control: FlowControl::None,
            },
            ConnConfig::TcpClient {
                host: "127.0.0.1".into(),
                port: 5000,
            },
            ConnConfig::TcpServer {
                host: "127.0.0.1".into(),
                port: 5002,
            },
            ConnConfig::UdpClient {
                host: "127.0.0.1".into(),
                port: 5001,
            },
            ConnConfig::Ssh {
                host: "127.0.0.1".into(),
                port: 22,
                username: "u".into(),
                password: String::new(),
                options: Default::default(),
                cols: None,
                rows: None,
            },
            ConnConfig::Telnet {
                host: "127.0.0.1".into(),
                port: 23,
                cols: None,
                rows: None,
            },
            ConnConfig::Rtt {
                probe_selector: String::new(),
                chip: "rp2040".into(),
                up_channel: 0,
                down_channel: 0,
                rtt_address: None,
            },
            ConnConfig::Winusb {
                vid: 0x1234,
                pid: 0x5678,
                interface: None,
                out_ep: 0,
                in_ep: 0,
                serial: None,
            },
            ConnConfig::Hid {
                vid: 0x1234,
                pid: 0x5678,
                serial: None,
                report_id: 0,
                strip_report_id: true,
                interface: None,
                usage_page: None,
                usage: None,
            },
        ]
    }

    /// 旧版本保存的配置没有后来加的字段，仍要能读
    #[test]
    fn configs_saved_by_older_versions_still_parse() {
        let hid =
            r#"{"type":"hid","vid":1,"pid":2,"serial":"a:b","report_id":0,"strip_report_id":true}"#;
        let usb = r#"{"type":"winusb","vid":1,"pid":2,"interface":null}"#;
        for s in [hid, usb] {
            serde_json::from_str::<ConnConfig>(s).expect(s);
        }
    }

    /// `kind()` 必须与 serde 的 `type` 判别值逐字一致。
    ///
    /// 为什么值得测：前端把 `kind()` 的字符串**直接当作顶栏「连接类型」下拉的取值**
    /// 回填（见 ConnState.kind）。两者一旦漂移（比如把 `tcp_client` 写成 `tcp`），
    /// 下拉会切到一个不存在的项，表现为「连接成功后类型选择框变空白」。
    #[test]
    fn kind_matches_serde_tag() {
        for c in &sample_configs() {
            let tag = serde_json::to_value(c).expect("序列化失败")["type"]
                .as_str()
                .expect("ConnConfig 应有 type 判别字段")
                .to_string();
            assert_eq!(tag, c.kind(), "{c:?} 的 kind() 与 serde tag 不一致");
        }
    }

    /// 样本应覆盖全部变体：kind 值不得重复，且数量与变体数一致。
    #[test]
    fn sample_configs_cover_every_variant() {
        let kinds: Vec<&'static str> = sample_configs().iter().map(|c| c.kind()).collect();
        let unique: std::collections::HashSet<&str> = kinds.iter().copied().collect();
        assert_eq!(
            unique.len(),
            kinds.len(),
            "kind() 出现重复：{kinds:?}（新增传输时忘了在 kind() 里给出新取值？）"
        );
        assert_eq!(
            kinds.len(),
            9,
            "传输变体数变了：请在 sample_configs 与 kind() 各补一行，并同步前端下拉项"
        );
    }
}
