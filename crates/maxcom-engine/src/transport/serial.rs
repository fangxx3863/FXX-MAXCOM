//! 串口传输 + 枚举（TP-T02）。`serialport` crate 封装；仅 Windows/装了 libudev 的 Linux 编译。

use super::pace::{CloseOnDrop, Pacer, STALL_LIMIT};
use super::{ConnConfig, ConnPair, Parity, PortInfo, StopBits, TransportRead, TransportWrite};
use serialport::SerialPort;
use std::io::{self, ErrorKind};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

const READ_TIMEOUT: Duration = Duration::from_millis(50);

#[cfg(any(windows, test))]
mod usb_names;

pub fn discover() -> Vec<PortInfo> {
    let ports = discover_for_identity();
    #[cfg(windows)]
    let ports = usb_names::with_products(ports);
    ports
}

/// 重连和固件传输只需原有身份信息，不查询额外的 Windows 显示属性。
pub(super) fn discover_for_identity() -> Vec<PortInfo> {
    serialport::available_ports()
        .unwrap_or_default()
        .into_iter()
        .map(|p| {
            // 匹配写法与既有代码保持一致：只认 UsbPort，其余走 `other` 兜底。
            // 非 USB 端口的细分类型用 `matches!` 判定 —— 对 `#[non_exhaustive]` 枚举
            // 既不会漏臂、也不会触发 unreachable_patterns（CI 带 -D warnings）。
            let interface = match &p.port_type {
                serialport::SerialPortType::UsbPort(info) => info.interface,
                _ => None,
            };
            let (port_type, vid, pid, serial_number, manufacturer, description) = match &p.port_type
            {
                serialport::SerialPortType::UsbPort(info) => (
                    "usb".to_string(),
                    Some(info.vid),
                    Some(info.pid),
                    info.serial_number.clone(),
                    info.manufacturer.clone(),
                    info.product
                        .clone()
                        .or_else(|| info.manufacturer.clone())
                        .unwrap_or_default(),
                ),
                other => (
                    if matches!(other, serialport::SerialPortType::PciPort) {
                        "pci"
                    } else if matches!(other, serialport::SerialPortType::BluetoothPort) {
                        "bluetooth"
                    } else {
                        "unknown"
                    }
                    .to_string(),
                    None,
                    None,
                    None,
                    None,
                    String::new(),
                ),
            };
            PortInfo {
                device: p.port_name,
                description,
                usb_product: None,
                system_generic: false,
                port_type,
                vid,
                pid,
                serial_number,
                manufacturer,
                interface,
            }
        })
        .collect()
}

pub fn open(config: &ConnConfig) -> io::Result<ConnPair> {
    let ConnConfig::Serial {
        port,
        baud,
        data_bits,
        parity,
        stop_bits,
        flow_control,
    } = config
    else {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "not a serial config",
        ));
    };
    let builder = serialport::new(port.as_str(), *baud)
        .data_bits(match *data_bits {
            5 => serialport::DataBits::Five,
            6 => serialport::DataBits::Six,
            7 => serialport::DataBits::Seven,
            _ => serialport::DataBits::Eight,
        })
        .parity(match parity {
            Parity::None => serialport::Parity::None,
            Parity::Even => serialport::Parity::Even,
            Parity::Odd => serialport::Parity::Odd,
        })
        .stop_bits(match stop_bits {
            StopBits::One => serialport::StopBits::One,
            StopBits::Two => serialport::StopBits::Two,
        })
        .flow_control(match flow_control {
            super::FlowControl::None => serialport::FlowControl::None,
            super::FlowControl::Software => serialport::FlowControl::Software,
            super::FlowControl::Hardware => serialport::FlowControl::Hardware,
        })
        .timeout(READ_TIMEOUT);
    let port_obj = open_port(builder)?;
    let write_half = port_obj
        .try_clone()
        .map_err(|e| io::Error::other(e.to_string()))?;
    let label = format!("串口 {port} @ {baud}");
    let (pacer, open) = Pacer::new(
        STALL_LIMIT,
        "串口发送停滞，设备可能一直在用流控（CTS / XOFF）按住发送",
    );
    Ok(ConnPair {
        read: Box::new(SerialRead {
            port: port_obj,
            _open: open,
        }),
        write: Box::new(SerialWrite {
            port: write_half,
            baud: *baud,
            pacer,
        }),
        label,
    })
}

/// serialport 打开后会清掉 O_NONBLOCK，于是一次大块 write() 要到**整块**都进了驱动才返回，
/// 期间谁也打断不了。改回非阻塞后每次只写进驱动装得下的部分；读写本来就先 poll 限时等待。
/// 该标志由 dup 出来的写端共享。
#[cfg(unix)]
fn open_port(builder: serialport::SerialPortBuilder) -> io::Result<Box<dyn SerialPort>> {
    use std::os::fd::AsRawFd;
    let port = builder.open_native()?; // From<serialport::Error> for io::Error
    let fd = port.as_raw_fd();
    // SAFETY: fd 在 `port` 存活期间有效；F_GETFL / F_SETFL 不涉及内存访问
    let ok = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    };
    if ok {
        Ok(Box::new(port))
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Windows 的写入自带 50ms 总超时，会如实返回已写字节数
#[cfg(not(unix))]
fn open_port(builder: serialport::SerialPortBuilder) -> io::Result<Box<dyn SerialPort>> {
    Ok(builder.open()?)
}

struct SerialRead {
    port: Box<dyn SerialPort>,
    _open: CloseOnDrop,
}

impl TransportRead for SerialRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.port.read(buf) {
            Ok(n) => Ok(n),
            Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => Ok(0),
            Err(e) => Err(e),
        }
    }
}

struct SerialWrite {
    port: Box<dyn SerialPort>,
    baud: u32,
    pacer: Pacer,
}

/// 写成功只代表进了驱动。带着没发完的数据关闭端口，Linux 会一直等它们排空：设备用 CTS 按住时
/// 长达 30 秒（`closing_wait`），断开就卡在那里。因此先等一小会儿让刚发的内容走完，
/// 一旦不再有进展就丢弃，再关闭。
impl Drop for SerialWrite {
    fn drop(&mut self) {
        let port = &self.port;
        if !wait_sent(self.baud, || port.bytes_to_write().ok(), std::thread::sleep) {
            let _ = port.clear(serialport::ClearBuffer::Output);
        }
    }
}

/// 等驱动里的数据发完，返回是否发完。`pending` 是剩余字节数，查询失败（设备已不在）按发不完处理。
///
/// 剩余字节数是成块下降的：Linux 的 cdc-acm 每次提交 1280 字节，整块发完才扣掉。
/// 低波特率下一块要一秒多，其间没有变化不等于卡住了。
fn wait_sent(
    baud: u32,
    mut pending: impl FnMut() -> Option<u32>,
    mut sleep: impl FnMut(Duration),
) -> bool {
    const TICK_MS: u64 = 5;
    const LIMIT_MS: u64 = 3000;
    let stuck_ms = 200 + 1300 * 10 * 1000 / u64::from(baud.max(1));
    let (mut last, mut quiet) = (u32::MAX, 0);
    for _ in 0..LIMIT_MS / TICK_MS {
        match pending() {
            None => return false,
            Some(0) => return true,
            Some(n) if n < last => (last, quiet) = (n, 0),
            Some(_) => quiet += TICK_MS,
        }
        if quiet >= stuck_ms {
            return false;
        }
        sleep(Duration::from_millis(TICK_MS));
    }
    false
}

impl TransportWrite for SerialWrite {
    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.pacer.set_cancel(cancel);
    }

    /// 按实际写入量续写：部分 USB 虚拟串口驱动（WCH/CH34x 等）在内部 FIFO 满时
    /// 返回短写甚至 Ok(0)/超时，std write_all 会报错或静默丢数据（大文件场景）。
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let port = &mut self.port;
        let res = self
            .pacer
            .run(data.len(), |at| match port.write(&data[at..]) {
                Ok(n @ 1..) => Ok(n),
                Err(e) if !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    Err(e)
                }
                _ => {
                    std::thread::sleep(Duration::from_millis(1));
                    Ok(0)
                }
            });
        if res.is_err() && self.pacer.is_closed() {
            // 已断开：丢掉还压在驱动里的旧数据。否则设备会在「已断开」之后继续收到它们，
            // Linux 关闭端口时还要为排空它们等上 30 秒。
            let _ = self.port.clear(serialport::ClearBuffer::Output);
        }
        res.map_err(|e| e.source)
    }

    fn set_dtr(&mut self, on: bool) -> io::Result<()> {
        self.port
            .write_data_terminal_ready(on)
            .map_err(io::Error::from)
    }

    fn set_rts(&mut self, on: bool) -> io::Result<()> {
        self.port.write_request_to_send(on).map_err(io::Error::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 以给定的剩余字节变化跑一遍，返回 (是否发完, 等了多少毫秒)
    fn run(baud: u32, mut left: impl FnMut(u64) -> Option<u32>) -> (bool, u64) {
        let ms = std::cell::Cell::new(0);
        let done = wait_sent(
            baud,
            || left(ms.get()),
            |d| ms.set(ms.get() + d.as_millis() as u64),
        );
        (done, ms.get())
    }

    #[test]
    fn closing_waits_for_moving_data_but_not_for_a_blocked_device() {
        assert_eq!(run(9600, |_| Some(0)), (true, 0));
        assert_eq!(run(9600, |_| None), (false, 0), "设备已拔出");
        // CTS 一直按住：很快放弃，波特率越低容得越久，但不超过 3 秒
        for (baud, limit) in [(115_200, 320), (9600, 1560), (300, 3000)] {
            let (done, ms) = run(baud, |_| Some(12));
            assert!(!done && ms <= limit, "{baud}: {ms}");
        }
        // 9600 波特发 2000 字节，驱动每 1280 字节才报一次进展
        let sent = |ms: u64| ms as u32 * 96 / 100;
        let (done, ms) = run(9600, |ms| {
            Some(match sent(ms) {
                0..1280 => 2000,
                1280..2000 => 720,
                _ => 0,
            })
        });
        assert!(done, "{ms}");
        // 1200 波特发 60 字节要 500ms，一直在动就等它发完
        assert_eq!(
            run(1200, |ms| Some(60u32.saturating_sub(ms as u32 * 12 / 100))),
            (true, 500)
        );
        // 发得动但数据太多：3 秒封顶
        let (done, ms) = run(115_200, |ms| Some(9000 - ms as u32));
        assert!(!done && ms <= 3000, "{ms}");
    }
}
