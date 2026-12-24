//! WinUSB/libusb 类原始 USB 传输。
//!
//! 基于 `nusb`（纯 Rust USB 库）：Windows 走 WinUSB API、Linux 走 usbfs、
//! macOS 走 IOKit —— 与 libusb 语义等价但无需额外安装 libusb 运行时
//! （Windows 侧设备需装 WinUSB/libusb 驱动，可用 Zadig 替换）。
//!
//! 在选定接口的 bulk / interrupt 端点上做原始字节流读写：
//! - 读端 [`InStream`]：始终挂着若干个单包传输；50ms 无数据 → `Ok(0)` 空闲节拍。
//! - 写端 [`OutStream`]：分块提交并等到设备全部收下。
//! - 端点 STALL（设备拒绝传输）只有主机能解除：确实以 STALL 结束后才清除，就地继续。
//!   打开时不做预防性清除 —— 那会把数据翻转位归零，不处理它的自制固件会因此丢一个包。
//! - 端点选择：`out_ep`/`in_ep` 为 0 时自动挑「优先 bulk、回退 interrupt」；
//!   显式给地址则按给定端点（地址/方向/类型须与接口描述符一致，否则报错）。

use super::pace::{CloseOnDrop, Pacer, POLL};
use super::{ConnPair, TransportRead, TransportWrite, UsbDeviceInfo, UsbInterfaceInfo};
use nusb::descriptors::TransferType;
use nusb::transfer::{
    Buffer, Bulk, BulkOrInterrupt, Completion, Direction, EndpointDirection, In, Interrupt, Out,
    TransferError,
};
use nusb::{Endpoint, MaybeFuture};
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const READ_TIMEOUT: Duration = Duration::from_millis(50);
/// 设备一直不取数据（端点持续 NAK）时的等待上限
const WRITE_STALL: Duration = Duration::from_secs(30);
/// OUT 单个传输的大小与同时在途的个数
const OUT_SIZE: usize = 4096;
const OUT_TRANSFERS: usize = 4;
/// 取消后的传输应当立刻返还；等不到说明设备或驱动已经不正常
const CANCEL_WAIT: Duration = Duration::from_secs(1);

/// 枚举所有可见 USB 设备。任何错误 → 空列表，绝不抛异常。
pub fn discover() -> Vec<UsbDeviceInfo> {
    let Ok(devs) = nusb::list_devices().wait() else {
        return Vec::new();
    };
    devs.map(|d| UsbDeviceInfo {
        vid: d.vendor_id(),
        pid: d.product_id(),
        manufacturer: d.manufacturer_string().unwrap_or_default().to_string(),
        product: d.product_string().unwrap_or_default().to_string(),
        serial: d.serial_number().unwrap_or_default().to_string(),
        interfaces: d
            .interfaces()
            .map(|i| UsbInterfaceInfo {
                number: i.interface_number(),
                class: i.class(),
                subclass: i.subclass(),
                protocol: i.protocol(),
            })
            .collect(),
    })
    .collect()
}

/// 打开 USB 设备（bulk/interrupt 原始流）。
///
/// - `serial`：非空时按序列号精确匹配（同 VID:PID 多设备），否则取第一个。
/// - `interface`：`Some(n)` 指定接口号；`None` 自动挑选第一个同时含 IN/OUT
///   数据端点（bulk 或 interrupt）的接口。
/// - `out_ep` / `in_ep`：0 = 自动（优先 bulk，回退 interrupt）；否则按给定地址。
pub fn open(
    vid: u16,
    pid: u16,
    serial: Option<&str>,
    interface: Option<u8>,
    out_ep: u8,
    in_ep: u8,
) -> io::Result<ConnPair> {
    let devs = nusb::list_devices()
        .wait()
        .map_err(|e| io::Error::other(format!("USB 枚举失败: {e}")))?;
    let serial = serial.map(str::trim).filter(|s| !s.is_empty());
    let info = devs
        .into_iter()
        .find(|d| {
            (d.vendor_id(), d.product_id()) == (vid, pid)
                && serial.is_none_or(|s| d.serial_number().map(str::trim) == Some(s))
        })
        .ok_or_else(|| {
            let sn = serial.map_or(String::new(), |s| format!(" SN {s}"));
            io::Error::other(format!(
            "未找到设备 {vid:04X}:{pid:04X}{sn}（请检查连接；WinUSB 类设备需装 WinUSB/libusb 驱动）"
        ))
        })?;
    let product = info.product_string().unwrap_or_default().to_string();
    let device = info
        .open()
        .wait()
        .map_err(|e| io::Error::other(format!("打开设备失败: {e}")))?;

    // ── 选接口并 claim ──
    let iface = match interface {
        Some(n) => device
            .detach_and_claim_interface(n)
            .wait()
            .map_err(|e| io::Error::other(format!("claim 接口 {n} 失败: {e}")))?,
        None => {
            // 自动：逐个尝试 claim，取第一个含可用 IN/OUT 数据端点的接口
            let nums: Vec<u8> = info.interfaces().map(|i| i.interface_number()).collect();
            let mut last_err: Option<nusb::Error> = None;
            let mut chosen = None;
            for n in nums {
                match device.detach_and_claim_interface(n).wait() {
                    Ok(i) => {
                        let usable = i.descriptor().is_some_and(|d| {
                            has_data_ep(&d, Direction::In) && has_data_ep(&d, Direction::Out)
                        });
                        if usable {
                            chosen = Some(i);
                            break;
                        }
                        drop(i); // 无数据端点 → 释放继续试下一个
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            chosen.ok_or_else(|| {
                io::Error::other(
                    last_err
                        .map(|e| format!("无可用接口（均 claim 失败: {e}）"))
                        .unwrap_or_else(|| "设备接口均无可用数据端点（bulk/interrupt）".into()),
                )
            })?
        }
    };

    // ── 选端点（显式地址或自动挑 bulk 优先 / interrupt 回退）──
    let desc = iface
        .descriptor()
        .ok_or_else(|| io::Error::other("读取接口描述符失败"))?;
    let out_addr = resolve_ep(&desc, Direction::Out, out_ep)?;
    let in_addr = resolve_ep(&desc, Direction::In, in_ep)?;

    let out_ty = ep_type_at(&desc, out_addr, Direction::Out)?;
    let in_ty = ep_type_at(&desc, in_addr, Direction::In)?;

    let fail = |dir, addr, e| io::Error::other(format!("打开 {dir} 端点 {addr:02X}: {e}"));
    let input: Box<dyn Pipe> = match in_ty {
        TransferType::Bulk => Box::new(
            iface
                .endpoint::<Bulk, In>(in_addr)
                .map_err(|e| fail("IN", in_addr, e))?,
        ),
        TransferType::Interrupt => Box::new(
            iface
                .endpoint::<Interrupt, In>(in_addr)
                .map_err(|e| fail("IN", in_addr, e))?,
        ),
        _ => {
            return Err(io::Error::other(format!(
                "IN 端点 {in_addr:02X} 不是 bulk/interrupt"
            )))
        }
    };
    let output: Box<dyn Pipe> = match out_ty {
        TransferType::Bulk => Box::new(
            iface
                .endpoint::<Bulk, Out>(out_addr)
                .map_err(|e| fail("OUT", out_addr, e))?,
        ),
        TransferType::Interrupt => Box::new(
            iface
                .endpoint::<Interrupt, Out>(out_addr)
                .map_err(|e| fail("OUT", out_addr, e))?,
        ),
        _ => {
            return Err(io::Error::other(format!(
                "OUT 端点 {out_addr:02X} 不是 bulk/interrupt"
            )))
        }
    };
    let packet = input.packet_size();
    if packet == 0 {
        return Err(io::Error::other(format!(
            "IN 端点 {in_addr:02X} 的最大包长为 0"
        )));
    }

    let label = if product.is_empty() {
        format!("USB {vid:04X}:{pid:04X} iface{}", iface.interface_number())
    } else {
        format!("USB {product} ({vid:04X}:{pid:04X})")
    };
    let (pacer, open) = Pacer::new(WRITE_STALL, "USB 设备未接收数据");
    let broken = Arc::new(AtomicBool::new(false));
    Ok(ConnPair {
        read: Box::new(UsbRead {
            input: InStream::new(input, in_transfers(in_ty)),
            broken: broken.clone(),
            _open: open,
        }),
        write: Box::new(UsbWrite {
            output: OutStream { pipe: output },
            pacer,
            broken,
        }),
        label,
    })
}

/// 方向 + 传输类型是否可作数据端点（bulk 或 interrupt）
fn is_data_ep(ep: &nusb::descriptors::EndpointDescriptor) -> bool {
    matches!(
        ep.transfer_type(),
        TransferType::Bulk | TransferType::Interrupt
    )
}

fn has_data_ep(desc: &nusb::descriptors::InterfaceDescriptor, dir: Direction) -> bool {
    desc.endpoints()
        .any(|e| e.direction() == dir && is_data_ep(&e))
}

/// 解析端点地址：显式非 0 用之；0 则自动挑「优先 bulk、回退 interrupt」。
fn resolve_ep(
    desc: &nusb::descriptors::InterfaceDescriptor,
    dir: Direction,
    explicit: u8,
) -> io::Result<u8> {
    if explicit != 0 {
        return Ok(explicit);
    }
    let eps: Vec<nusb::descriptors::EndpointDescriptor> =
        desc.endpoints().filter(|e| e.direction() == dir).collect();
    let bulk = eps
        .iter()
        .find(|e| e.transfer_type() == TransferType::Bulk)
        .map(|e| e.address());
    let addr = bulk.or_else(|| {
        eps.iter()
            .find(|e| e.transfer_type() == TransferType::Interrupt)
            .map(|e| e.address())
    });
    addr.ok_or_else(|| {
        let d = if dir == Direction::In { "IN" } else { "OUT" };
        io::Error::other(format!("接口内无可用 {d} 数据端点（bulk/interrupt）"))
    })
}

/// 取指定地址端点的传输类型（校验方向）。
fn ep_type_at(
    desc: &nusb::descriptors::InterfaceDescriptor,
    addr: u8,
    dir: Direction,
) -> io::Result<TransferType> {
    desc.endpoints()
        .find(|e| e.address() == addr && e.direction() == dir)
        .map(|e| e.transfer_type())
        .ok_or_else(|| {
            let d = if dir == Direction::In { "IN" } else { "OUT" };
            io::Error::other(format!("端点 {addr:02X} 不存在或方向不是 {d}"))
        })
}

/// IN 方向同时挂起的传输个数。
///
/// 每个传输只装一个包：设备连发整包又不补零长包时（自制固件常见），更大的传输要攒满才完成，
/// 这期间数据已经收到却取不出来。挂 64 个时吞吐不低于 4 个 4 KB 的传输（仿真实测全速 / 高速
/// 设备，再多没有好处）；中断端点每个轮询周期才一包，少量即可。
fn in_transfers(ty: TransferType) -> usize {
    match ty {
        TransferType::Interrupt => 8,
        _ => 64,
    }
}

/// 端点操作的最小集合（便于用仿真端点测试收发逻辑）
trait Pipe: Send {
    fn packet_size(&self) -> usize;
    fn pending(&self) -> usize;
    fn submit(&mut self, buf: Buffer);
    fn wait(&mut self, timeout: Duration) -> Option<Completion>;
    fn cancel_all(&mut self);
    fn clear_halt(&mut self) -> Result<(), String>;
}

impl<T: BulkOrInterrupt, D: EndpointDirection> Pipe for Endpoint<T, D> {
    fn packet_size(&self) -> usize {
        self.max_packet_size()
    }
    fn pending(&self) -> usize {
        Endpoint::pending(self)
    }
    fn submit(&mut self, buf: Buffer) {
        Endpoint::submit(self, buf);
    }
    fn wait(&mut self, timeout: Duration) -> Option<Completion> {
        self.wait_next_complete(timeout)
    }
    fn cancel_all(&mut self) {
        Endpoint::cancel_all(self);
    }
    fn clear_halt(&mut self) -> Result<(), String> {
        Endpoint::clear_halt(self).wait().map_err(|e| e.to_string())
    }
}

/// 解除 STALL。Windows 上拔出设备也报告为 STALL，所以清除失败就按断开处理。
/// 调用前端点上不得有未完成的传输。
fn clear_stall(pipe: &mut dyn Pipe) -> io::Result<()> {
    pipe.clear_halt().map_err(|e| {
        let text = format!("USB 端点停止（STALL）且无法恢复，设备可能已断开: {e}");
        io::Error::new(ErrorKind::BrokenPipe, text)
    })
}

/// 取消在途的传输并逐个收回；`each` 得到每个传输的结果
fn drain(pipe: &mut dyn Pipe, mut each: impl FnMut(Completion)) -> io::Result<()> {
    pipe.cancel_all();
    while pipe.pending() > 0 {
        let c = pipe.wait(CANCEL_WAIT);
        each(c.ok_or_else(|| io::Error::new(ErrorKind::BrokenPipe, "USB 传输无法取消"))?);
    }
    Ok(())
}

/// 关闭前收回在途的传输：留着不管的话，系统要等它们逐个取消完才释放接口，
/// 断开后马上再连会报「接口正忙」
impl Drop for InStream {
    fn drop(&mut self) {
        let _ = drain(&mut *self.pipe, |_| {});
    }
}

impl Drop for OutStream {
    fn drop(&mut self) {
        let _ = drain(&mut *self.pipe, |_| {});
    }
}

struct InStream {
    pipe: Box<dyn Pipe>,
    count: usize,
    /// 已收到、还没交出去的数据；第二项 = 已交出的字节数
    ready: std::collections::VecDeque<(Completion, usize)>,
    /// 端点处于 STALL，到这一刻再清除
    halted: Option<Instant>,
    /// 连续 STALL 的次数，收到数据即清零
    stalls: u32,
    failed: Option<io::Error>,
}

impl InStream {
    fn new(pipe: Box<dyn Pipe>, count: usize) -> Self {
        let mut me = Self {
            pipe,
            count,
            ready: Default::default(),
            halted: None,
            stalls: 0,
            failed: None,
        };
        me.fill();
        me
    }

    fn fill(&mut self) {
        let size = self.pipe.packet_size();
        while self.pipe.pending() < self.count {
            self.pipe.submit(Buffer::new(size));
        }
    }

    /// 收集已到的包，凑满 `out` 或暂时没有更多为止；最多等 [`READ_TIMEOUT`]
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let deadline = Instant::now() + READ_TIMEOUT;
        let mut n = 0;
        loop {
            while let Some((c, pos)) = self.ready.front_mut() {
                let m = (c.actual_len - *pos).min(out.len() - n);
                out[n..n + m].copy_from_slice(&c.buffer[*pos..*pos + m]);
                n += m;
                *pos += m;
                if *pos < c.actual_len {
                    return Ok(n); // out 已满
                }
                self.ready.pop_front();
            }
            if n == out.len() {
                return Ok(n);
            }
            if self.failed.is_some() {
                return if n > 0 {
                    Ok(n)
                } else {
                    Err(self.failed.take().expect("刚检查过"))
                };
            }
            let left = match n {
                0 => deadline.saturating_duration_since(Instant::now()),
                _ => Duration::ZERO,
            };
            if let Some(at) = self.halted {
                let hold = at.saturating_duration_since(Instant::now());
                if hold > left {
                    std::thread::sleep(left);
                    return Ok(n);
                }
                std::thread::sleep(hold);
                self.halted = None;
                self.failed = clear_stall(&mut *self.pipe).err();
                if self.failed.is_none() {
                    self.fill();
                }
                continue;
            }
            match self.pipe.wait(left) {
                None => return Ok(n),
                Some(c) => self.take(c),
            }
        }
    }

    fn take(&mut self, c: Completion) {
        let status = c.status;
        if c.actual_len > 0 {
            self.stalls = 0;
            self.ready.push_back((c, 0));
        }
        match status {
            Ok(()) => self.fill(),
            Err(TransferError::Stall) => {
                let ready = &mut self.ready;
                let r = drain(&mut *self.pipe, |c| {
                    if c.actual_len > 0 {
                        ready.push_back((c, 0));
                    }
                });
                self.failed = r.err();
                // 第一次立即清除；设备若一直拒绝，逐渐放慢，免得空转
                let hold = match self.stalls {
                    0 => 0,
                    n => (10u64 << n.min(6)).min(500),
                };
                self.stalls = self.stalls.saturating_add(1);
                self.halted = Some(Instant::now() + Duration::from_millis(hold));
            }
            Err(e) => self.failed = Some(io::Error::from(e)),
        }
    }

    fn notice(&self) -> Option<&'static str> {
        (self.stalls >= 3).then_some("USB 设备拒绝发送数据（IN 端点反复 STALL），正在重试")
    }
}

struct UsbRead {
    input: InStream,
    broken: Arc<AtomicBool>,
    _open: CloseOnDrop,
}

impl TransportRead for UsbRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.broken.load(Ordering::Relaxed) {
            return Err(stalled());
        }
        self.input.read(buf)
    }

    fn notice(&self) -> Option<&str> {
        self.input.notice()
    }
}

struct OutStream {
    pipe: Box<dyn Pipe>,
}

enum SendError {
    /// 设备以 STALL 拒收；此前它已收下这么多字节
    Refused(usize),
    Other(io::Error),
}

impl OutStream {
    fn send(&mut self, data: &[u8], pacer: &mut Pacer) -> Result<(), SendError> {
        let mut submitted = 0;
        let mut refused = false;
        let pipe = &mut *self.pipe;
        let res = pacer.run(data.len(), |_| {
            while submitted < data.len() && pipe.pending() < OUT_TRANSFERS {
                let part = &data[submitted..data.len().min(submitted + OUT_SIZE)];
                pipe.submit(Buffer::from(part));
                submitted += part.len();
            }
            let Some(c) = pipe.wait(POLL) else {
                return Ok(0);
            };
            match c.status {
                Ok(()) if c.actual_len == c.buffer.len() => Ok(c.actual_len),
                Ok(()) => Err(io::Error::other(format!(
                    "USB 设备只收下 {}/{} 字节",
                    c.actual_len,
                    c.buffer.len()
                ))),
                Err(TransferError::Stall) => {
                    refused = true;
                    submitted = c.actual_len; // 借来带出部分完成的字节数
                    Err(TransferError::Stall.into())
                }
                Err(e) => Err(e.into()),
            }
        });
        match res {
            Ok(()) => Ok(()),
            Err(e) if refused => {
                let mut accepted = e.written + submitted;
                drain(pipe, |c| accepted += c.actual_len)
                    .and_then(|()| clear_stall(pipe))
                    .map_err(SendError::Other)?;
                Err(SendError::Refused(accepted))
            }
            Err(e) => Err(SendError::Other(e.source)),
        }
    }
}

/// 写端。已提交给端点的传输若长时间没有被取走，仅报「发送失败」而保留链路的话，设备恢复后
/// 会照单全收，连同用户重发的那份。所以一旦停收就把整条链路判为断开（`broken`），
/// 由会话重新打开 —— 旧端点销毁时，未完成的传输随之取消。
struct UsbWrite {
    output: OutStream,
    pacer: Pacer,
    broken: Arc<AtomicBool>,
}

fn stalled() -> io::Error {
    io::Error::new(ErrorKind::BrokenPipe, "USB 设备停止接收数据，链路已断开")
}

impl TransportWrite for UsbWrite {
    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.pacer.set_cancel(cancel);
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        if self.broken.load(Ordering::Relaxed) {
            return Err(stalled());
        }
        // 端点可能早已处于 STALL（例如上一个程序留下的），清除后再发一次即可。
        // 只限单个包：多包传输在 Windows 上未必能得知确切收下了多少，重发可能重复
        let mut retry = data.len() <= self.output.pipe.packet_size();
        loop {
            match self.output.send(data, &mut self.pacer) {
                Ok(()) => return Ok(()),
                Err(SendError::Refused(0)) if std::mem::take(&mut retry) => {}
                Err(SendError::Refused(n)) => {
                    return Err(io::Error::other(format!(
                        "USB 设备拒收数据（STALL），已收下 {n}/{} 字节；端点已恢复，可以重新发送",
                        data.len()
                    )))
                }
                Err(SendError::Other(e)) => {
                    self.broken.store(true, Ordering::Relaxed);
                    return Err(e);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::Mutex;

    /// 仿真端点。`script` 依次决定每个传输的结局；用完后传输一直挂着（设备 NAK）
    #[derive(Default)]
    struct Device {
        script: VecDeque<Step>,
        sent: Vec<u8>,
        halted: bool,
        cleared: usize,
        gone: bool,
    }

    enum Step {
        Data(&'static [u8]),
        Accept,
        Stall,
        Gone,
    }

    struct Fake {
        dev: Arc<Mutex<Device>>,
        queue: VecDeque<Buffer>,
        cancelled: bool,
    }

    impl Pipe for Fake {
        fn packet_size(&self) -> usize {
            8
        }
        fn pending(&self) -> usize {
            self.queue.len()
        }
        fn submit(&mut self, buf: Buffer) {
            self.queue.push_back(buf);
        }
        fn wait(&mut self, timeout: Duration) -> Option<Completion> {
            assert!(!self.queue.is_empty(), "nusb 在没有传输时等待会 panic");
            let mut d = self.dev.lock().unwrap();
            let done = |mut buffer: Buffer, data: &[u8], status| {
                if !data.is_empty() {
                    buffer.clear();
                    buffer.extend_from_slice(data);
                }
                Some(Completion {
                    actual_len: data.len(),
                    buffer,
                    status,
                })
            };
            if self.cancelled {
                let b = self.queue.pop_front().unwrap();
                self.cancelled = !self.queue.is_empty();
                return done(b, &[], Err(TransferError::Cancelled));
            }
            let step = match d.halted {
                true => Some(Step::Stall),
                false => d.script.pop_front(),
            };
            let Some(step) = step else {
                drop(d);
                std::thread::sleep(timeout);
                return None;
            };
            let b = self.queue.pop_front().unwrap();
            match step {
                Step::Data(x) => done(b, x, Ok(())),
                Step::Accept => {
                    let x = b.to_vec();
                    d.sent.extend(&x);
                    done(b, &x, Ok(()))
                }
                Step::Stall => {
                    d.halted = true;
                    done(b, &[], Err(TransferError::Stall))
                }
                Step::Gone => done(b, &[], Err(TransferError::Disconnected)),
            }
        }
        fn cancel_all(&mut self) {
            self.cancelled = !self.queue.is_empty();
        }
        fn clear_halt(&mut self) -> Result<(), String> {
            assert!(self.queue.is_empty(), "清除前须收回全部传输");
            let mut d = self.dev.lock().unwrap();
            if d.gone {
                return Err("gone".into());
            }
            d.halted = false;
            d.cleared += 1;
            Ok(())
        }
    }

    fn fake(script: impl IntoIterator<Item = Step>) -> (Arc<Mutex<Device>>, Box<Fake>) {
        let dev = Arc::new(Mutex::new(Device {
            script: script.into_iter().collect(),
            ..Default::default()
        }));
        let pipe = Fake {
            dev: dev.clone(),
            queue: VecDeque::new(),
            cancelled: false,
        };
        (dev, Box::new(pipe))
    }

    fn writer(pipe: Box<Fake>, limit: Duration) -> (UsbWrite, CloseOnDrop) {
        let (pacer, open) = Pacer::new(limit, "停");
        let w = UsbWrite {
            output: OutStream { pipe },
            pacer,
            broken: Arc::new(AtomicBool::new(false)),
        };
        (w, open)
    }

    #[test]
    fn packets_are_merged_and_never_cut() {
        use Step::Data;
        let (_dev, pipe) = fake([Data(b"abcdefgh"), Data(b""), Data(b"ij"), Data(b"klm")]);
        let mut s = InStream::new(pipe, 4);
        let mut buf = [0; 10];
        assert_eq!(s.read(&mut buf).unwrap(), 10);
        assert_eq!(&buf, b"abcdefghij");
        assert_eq!(s.read(&mut buf[..2]).unwrap(), 2);
        assert_eq!(s.read(&mut buf[2..]).unwrap(), 1);
        assert_eq!(&buf[..3], b"klm");
        assert_eq!(s.read(&mut buf).unwrap(), 0, "空闲节拍");
    }

    #[test]
    fn stall_on_in_is_cleared_in_place_without_losing_data() {
        use Step::{Data, Gone, Stall};
        let (dev, pipe) = fake([Data(b"ab"), Stall, Data(b"cd"), Gone]);
        let mut s = InStream::new(pipe, 4);
        assert_eq!(dev.lock().unwrap().cleared, 0, "打开时不预防性清除");
        let mut buf = [0; 64];
        assert_eq!(s.read(&mut buf).unwrap(), 4);
        assert_eq!(&buf[..4], b"abcd");
        assert_eq!(dev.lock().unwrap().cleared, 1);
        assert!(s.read(&mut buf).is_err(), "真正断开照常上报");
    }

    #[test]
    fn endless_stall_backs_off_and_is_reported() {
        let (dev, pipe) = fake((0..1000).map(|_| Step::Stall));
        let mut s = InStream::new(pipe, 4);
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(400) {
            assert_eq!(s.read(&mut [0; 8]).unwrap(), 0);
        }
        assert!(s.notice().is_some());
        let n = dev.lock().unwrap().cleared;
        assert!(n < 12, "应逐渐放慢: {n}");
        dev.lock().unwrap().script = [Step::Data(b"x")].into();
        dev.lock().unwrap().halted = false;
        while s.read(&mut [0; 8]).unwrap() == 0 {}
        assert!(s.notice().is_none(), "恢复后提示消失");
    }

    /// Windows 把拔出也报告为 STALL
    #[test]
    fn stall_that_cannot_be_cleared_means_unplugged() {
        let (dev, pipe) = fake([Step::Stall]);
        dev.lock().unwrap().gone = true;
        assert!(InStream::new(pipe, 2).read(&mut [0; 8]).is_err());
    }

    #[test]
    fn stall_on_out_retries_only_a_single_untouched_packet() {
        let limit = Duration::from_secs(5);
        let (dev, pipe) = fake([Step::Stall, Step::Accept, Step::Stall]);
        let (mut w, _open) = writer(pipe, limit);
        w.write_all(b"cmd").expect("清除后重发一次");
        assert_eq!(dev.lock().unwrap().sent, b"cmd");

        // 多包：不重发，说清收下了多少；链路保留
        let e = w.write_all(&[7; 20]).unwrap_err().to_string();
        assert!(e.contains("0/20"), "{e}");
        assert!(!w.broken.load(Ordering::Relaxed));
        dev.lock().unwrap().script = [Step::Accept].into();
        w.write_all(b"ok").unwrap();
        assert_eq!(dev.lock().unwrap().sent, b"cmdok");

        // 已收下一部分后拒收
        dev.lock().unwrap().script = [Step::Accept, Step::Stall].into();
        let e = w.write_all(&[7; OUT_SIZE + 1]).unwrap_err().to_string();
        assert!(e.contains(&format!("{OUT_SIZE}/{}", OUT_SIZE + 1)), "{e}");

        // 一直拒收：试两次就报错，不死循环
        dev.lock().unwrap().script = [Step::Stall, Step::Stall].into();
        assert!(w.write_all(b"no").is_err());
    }

    /// 设备停收后：链路判为断开以便重开，且「已失败」的发送不再继续排队
    #[test]
    fn device_that_stops_accepting_breaks_the_link() {
        let limit = Duration::from_millis(200);
        let (_dev, pipe) = fake([]);
        let (mut w, open) = writer(pipe, limit);
        let mut r = UsbRead {
            input: InStream::new(fake([]).1, 1),
            broken: w.broken.clone(),
            _open: open,
        };
        assert_eq!(r.read(&mut [0; 8]).unwrap(), 0);
        let e = w.write_all(b"a").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::TimedOut);
        assert!(e.to_string().contains("0/1"), "{e}");
        assert!(r.read(&mut [0; 8]).is_err(), "读端应报告断开");

        let t = Instant::now();
        assert!(w.write_all(b"b").is_err());
        assert!(t.elapsed() < limit / 2, "不应再等一个完整时限");
        assert_eq!(w.output.pipe.pending(), 1, "第二次发送不得排队");
    }
}
