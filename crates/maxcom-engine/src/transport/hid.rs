//! HID 传输。
//!
//! 注意：`nusb` 不提供 HID 支持（HID 设备由操作系统 HID 驱动栈管理，不在
//! WinUSB/libusb 层），因此这里用 `hidapi` 跨平台接入 —— 与 probe-rs 驱动
//! CMSIS-DAP v1 探针同一库，Windows 走纯 Rust 原生后端，无需额外驱动。
//!
//! 语义（HID 报告传输）：
//! - 读：每个输入报告一次返回（非阻塞模式，无数据 → `Ok(0)` 空闲节拍）。
//!   设备使用编号报告时首字节是 Report ID，默认剥掉（`strip_report_id`）；
//!   没有编号报告时系统不会添加这个字节，数据原样返回。
//! - 写：自动在负载前补 Report ID 字节（`report_id`，无编号报告填 0x00）。
//!   报告定长：超出的部分分成多个报告发送，不足的补零。

use super::{ConnPair, HidDeviceInfo, TransportRead, TransportWrite};
use hidapi::{DeviceInfo, HidApi, HidDevice};
use std::io;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const IDLE_SLEEP: Duration = Duration::from_millis(5);
/// 读缓冲：须不小于最大输入报告长度（HID 报告上限 64B 数据 + 1B Report ID）
const READ_BUF: usize = 4096;

/// 枚举所有 HID 设备。任何错误 → 空列表，绝不抛异常。
pub fn discover() -> Vec<HidDeviceInfo> {
    let Ok(api) = HidApi::new() else {
        return Vec::new();
    };
    api.device_list().map(info_of).collect()
}

fn info_of(d: &DeviceInfo) -> HidDeviceInfo {
    HidDeviceInfo {
        vid: d.vendor_id(),
        pid: d.product_id(),
        manufacturer: d.manufacturer_string().unwrap_or_default().to_string(),
        product: d.product_string().unwrap_or_default().to_string(),
        serial: d.serial_number().unwrap_or_default().to_string(),
        usage_page: d.usage_page(),
        usage: d.usage(),
        interface_number: d.interface_number(),
    }
}

/// 选中哪个 HID 设备。除 VID/PID 外均可省略；复合设备（如键盘 + 自定义接口）在系统里是多项，
/// 靠接口号与 usage 区分。有多项符合时取第一项。
#[derive(Debug)]
pub struct Which<'a> {
    pub vid: u16,
    pub pid: u16,
    pub serial: Option<&'a str>,
    pub interface: Option<i32>,
    pub usage_page: Option<u16>,
    pub usage: Option<u16>,
}

impl Which<'_> {
    fn serial(&self) -> Option<&str> {
        self.serial.map(str::trim).filter(|s| !s.is_empty())
    }

    fn matches(&self, d: &HidDeviceInfo) -> bool {
        (d.vid, d.pid) == (self.vid, self.pid)
            && self.serial().is_none_or(|s| s == d.serial.trim())
            && self.interface.is_none_or(|i| i == d.interface_number)
            && self.usage_page.is_none_or(|u| u == d.usage_page)
            && self.usage.is_none_or(|u| u == d.usage)
    }
}

impl std::fmt::Display for Which<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{:04X}:{:04X}", self.vid, self.pid)?;
        if let Some(s) = self.serial() {
            write!(f, " SN {s}")?;
        }
        if let Some(i) = self.interface {
            write!(f, " 接口 {i}")?;
        }
        if let (Some(p), Some(u)) = (self.usage_page, self.usage) {
            write!(f, " usage {p:04X}:{u:04X}")?;
        }
        Ok(())
    }
}

/// 打开 HID 设备。
pub fn open(which: &Which, report_id: u8, strip_report_id: bool) -> io::Result<ConnPair> {
    let api = HidApi::new().map_err(|e| io::Error::other(format!("HID 初始化失败: {e}")))?;
    let path = api
        .device_list()
        .find(|d| which.matches(&info_of(d)))
        .map(|d| d.path().to_owned())
        .ok_or_else(|| io::Error::other(format!("未找到 HID 设备 {which}（请检查连接）")))?;
    let dev = api
        .open_path(&path)
        .map_err(|e| io::Error::other(format!("打开 HID 设备 {which} 失败: {e}")))?;
    // 非阻塞：无数据立即返回 Ok(0)（跨平台确定性；不依赖 read_timeout 的平台差异实现）
    dev.set_blocking_mode(false)
        .map_err(|e| io::Error::other(format!("设置非阻塞失败: {e}")))?;
    let layout = Layout::of(&dev);
    let out_len = layout.as_ref().map_or(0, |l| l.out_len(report_id));

    // 设备迟迟不收输出报告时，系统的写调用会阻塞几秒。读端若与它共用一把锁就跟着停摆，
    // 期间的输入报告会丢。所以写端尽量单独开一个句柄；系统不允许时（如 macOS 独占打开）才共用
    let read = Arc::new(Mutex::new(dev));
    let write = api
        .open_path(&path)
        .map_or_else(|_| read.clone(), |d| Arc::new(Mutex::new(d)));
    Ok(ConnPair {
        read: Box::new(HidRead {
            dev: read,
            // 描述符读不到时无从判断，按用户的设置办
            strip_report_id: strip_report_id && layout.is_none_or(|l| l.numbered),
        }),
        write: Box::new(HidWrite {
            dev: write,
            report_id,
            out_len,
        }),
        label: format!("HID {:04X}:{:04X}", which.vid, which.pid),
    })
}

/// 从报告描述符得知的报告格式
struct Layout {
    /// 使用编号报告：每个报告前有一个 Report ID 字节
    numbered: bool,
    /// 各 Report ID 的输出报告位数
    out_bits: [usize; 256],
}

impl Layout {
    fn of(dev: &HidDevice) -> Option<Self> {
        let mut buf = [0u8; hidapi::MAX_REPORT_DESCRIPTOR_SIZE];
        let n = dev.get_report_descriptor(&mut buf).ok()?;
        Self::parse(buf.get(..n)?)
    }

    /// HID 1.11 §6.2.2。只关心 Report ID / Size / Count 与 Output；
    /// 空的或残缺的描述符 → `None`，不拿猜测去改动数据
    fn parse(mut d: &[u8]) -> Option<Self> {
        if d.is_empty() {
            return None;
        }
        let mut out = Self {
            numbered: false,
            out_bits: [0; 256],
        };
        let (mut id, mut size, mut count) = (0u8, 0usize, 0usize);
        let mut stack = Vec::new();
        while let Some((&prefix, rest)) = d.split_first() {
            if prefix == 0xFE {
                // 长项目：长度在下一字节，另有一个标签字节
                d = rest.get(2 + usize::from(*rest.first()?)..)?;
                continue;
            }
            let n = [0, 1, 2, 4][usize::from(prefix & 3)];
            let v = (rest.get(..n)?.iter().rev()).fold(0usize, |a, b| a << 8 | usize::from(*b));
            d = &rest[n..];
            match prefix & 0xFC {
                0x84 => {
                    id = v as u8;
                    out.numbered = true;
                }
                0x74 => size = v,
                0x94 => count = v,
                0xA4 => stack.push((id, size, count)),
                0xB4 => (id, size, count) = stack.pop()?,
                0x90 => {
                    let bits = &mut out.out_bits[usize::from(id)];
                    *bits = bits.saturating_add(size.saturating_mul(count));
                }
                _ => {}
            }
        }
        Some(out)
    }

    /// 输出报告的负载字节数（不含 ID）；0 = 没有这个报告，或长度离谱不可信
    fn out_len(&self, id: u8) -> usize {
        let n = self.out_bits[usize::from(id)].div_ceil(8);
        if n < READ_BUF {
            n
        } else {
            0
        }
    }
}

struct HidRead {
    dev: Arc<Mutex<HidDevice>>,
    strip_report_id: bool,
}

impl TransportRead for HidRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut report = [0u8; READ_BUF];
        let got = lock(&self.dev)?.read(&mut report);
        let n = match got {
            Ok(0) => {
                // 非阻塞无数据：短睡一个节拍避免读循环空转（此时已放开句柄锁，写端可插入）
                std::thread::sleep(IDLE_SLEEP);
                return Ok(0);
            }
            Ok(n) => n,
            Err(e) => {
                return Err(io::Error::other(format!("HID 读取失败: {e}")));
            }
        };
        let payload = if self.strip_report_id && n > 1 {
            &report[1..n]
        } else {
            &report[..n]
        };
        let m = payload.len().min(buf.len());
        buf[..m].copy_from_slice(&payload[..m]);
        Ok(m)
    }
}

struct HidWrite {
    dev: Arc<Mutex<HidDevice>>,
    report_id: u8,
    /// 该 Report ID 的输出报告负载长度；0 = 未知，此时一次调用 = 一个报告，不拆不补
    out_len: usize,
}

fn lock(dev: &Mutex<HidDevice>) -> io::Result<MutexGuard<'_, HidDevice>> {
    dev.lock().map_err(|_| io::Error::other("HID 句柄锁已污染"))
}

impl TransportWrite for HidWrite {
    /// 等待时长由系统 HID 驱动限定（几秒内必返回）。中途失败即停：后面的报告不再发
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        for report in reports(data, self.report_id, self.out_len) {
            let sent = lock(&self.dev)?.write(&report);
            check_report_sent(sent.map_err(|e| e.to_string()), report.len())?;
        }
        Ok(())
    }
}

/// 把负载装进报告：每个都以 Report ID 开头（无编号报告 = 0x00），定长、不足补零。
/// 拆开后的每一段都必须带上 ID，否则负载的首字节会被当成 ID。
fn reports(data: &[u8], id: u8, out_len: usize) -> Vec<Vec<u8>> {
    let size = if out_len == 0 { data.len() } else { out_len };
    data.chunks(size.max(1))
        .map(|part| {
            let mut r = Vec::with_capacity(size + 1);
            r.push(id);
            r.extend_from_slice(part);
            r.resize(size + 1, 0);
            r
        })
        .collect()
}

/// 返回值按平台差异解释：Windows 会把短报告补齐到报告长度，返回的字节数可以**大于**请求；
/// 写入同步完成时它返回 0，这同样是成功。只有「少于请求」说明报告装不下这份负载。
fn check_report_sent(sent: Result<usize, String>, want: usize) -> io::Result<()> {
    const HINT: &str = "Report ID 可能不对；没有编号报告的设备应填 0";
    match sent {
        Err(e) => Err(io::Error::other(format!(
            "HID 写入失败: {e}（设备没有接收；{HINT}）"
        ))),
        Ok(n) if n > 0 && n < want => Err(io::Error::other(format!(
            "HID 报告只发出 {n}/{want} 字节（超过设备的报告长度；{HINT}）"
        ))),
        Ok(_) => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 64 字节厂商自定义报告，无编号
    const PLAIN: &[u8] = &[
        0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x75, 0x08, 0x95,
        0x40, 0x09, 0x01, 0x81, 0x02, 0x09, 0x01, 0x91, 0x02, 0xC0,
    ];

    #[test]
    fn unnumbered_reports_have_no_id_byte() {
        let l = Layout::parse(PLAIN).unwrap();
        assert!(!l.numbered);
        assert_eq!((l.out_len(0), l.out_len(1)), (64, 0));
    }

    #[test]
    fn numbered_reports_are_sized_per_id() {
        #[rustfmt::skip]
        let d = [
            0x85, 1, 0x75, 8, 0x95, 8, 0x91, 2,         // ID 1：8 字节
            0xA4, 0x85, 2, 0x75, 1, 0x95, 3, 0x91, 2,   // Push；ID 2：3 位
            0x95, 7, 0x91, 3, 0xB4,                     // 再加 7 位 = 10 位；Pop 回到 ID 1
            0xFE, 2, 0x10, 0x91, 0x91,                  // 长项目：内容不参与解析
            0x91, 2,                                    // ID 1 再加 8 字节
            0x85, 3, 0x81, 2,                           // ID 3 只有输入
        ];
        let l = Layout::parse(&d).unwrap();
        assert!(l.numbered);
        assert_eq!([1, 2, 3, 0].map(|i| l.out_len(i)), [16, 2, 0, 0]);
    }

    /// 设备给什么都不能崩溃，也不能据此改动数据
    #[test]
    fn malformed_descriptors_are_not_trusted() {
        for bad in [&[][..], &[0x26, 0xFF], &[0xFE], &[0xFE, 9, 0], &[0xB4]] {
            assert!(Layout::parse(bad).is_none(), "{bad:02X?}");
        }
        for n in 1..PLAIN.len() {
            let _ = Layout::parse(&PLAIN[..n]);
        }
        let huge = [
            0x77, 255, 255, 255, 255, 0x97, 255, 255, 255, 255, 0x91, 2, 0x91, 2,
        ];
        assert_eq!(Layout::parse(&huge).unwrap().out_len(0), 0);
        let mut seed = 1u32;
        for _ in 0..20_000 {
            let mut next = || {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            };
            let d: Vec<u8> = (0..next() % 40).map(|_| next()).collect();
            let _ = Layout::parse(&d);
        }
    }

    #[test]
    fn payload_is_split_and_padded_to_the_report_length() {
        assert_eq!(
            reports(&[1, 2, 3, 4, 5], 7, 3),
            [vec![7, 1, 2, 3], vec![7, 4, 5, 0]]
        );
        assert_eq!(reports(&[1, 2, 3], 0, 3), [vec![0, 1, 2, 3]]);
        // 长度未知：原样发出
        assert_eq!(reports(&[1, 2, 3, 4], 0, 0), [vec![0, 1, 2, 3, 4]]);
        assert!(reports(&[], 0, 0).is_empty() && reports(&[], 0, 8).is_empty());
    }

    #[test]
    fn composite_device_needs_interface_or_usage() {
        let dev = |interface_number, usage_page, usage| HidDeviceInfo {
            vid: 1,
            pid: 2,
            manufacturer: String::new(),
            product: String::new(),
            serial: "S".into(),
            usage_page,
            usage,
            interface_number,
        };
        let all = [dev(0, 1, 6), dev(1, 0xFF00, 1), dev(1, 0xFF00, 2)];
        let mut w = Which {
            vid: 1,
            pid: 2,
            serial: Some(" "),
            interface: None,
            usage_page: None,
            usage: None,
        };
        let pick = |w: &Which| all.iter().position(|d| w.matches(d));
        assert_eq!(pick(&w), Some(0), "什么都不指定：第一个，与旧版本一致");
        w.interface = Some(1);
        assert_eq!(pick(&w), Some(1));
        w.usage = Some(2);
        assert_eq!(pick(&w), Some(2));
        w.serial = Some("别的");
        assert_eq!(pick(&w), None);
    }

    /// 补齐后的长度大于请求（Windows）曾让切片越界崩溃；返回 0 曾导致同一报告被重发
    #[test]
    fn write_result_is_interpreted_per_report() {
        for ok in [0, 9, 65] {
            assert!(check_report_sent(Ok(ok), 9).is_ok(), "{ok}");
        }
        let e = check_report_sent(Ok(65), 101).unwrap_err().to_string();
        assert!(e.contains("65/101"), "{e}");
        assert!(check_report_sent(Err("拒绝".into()), 9).is_err());
    }
}
