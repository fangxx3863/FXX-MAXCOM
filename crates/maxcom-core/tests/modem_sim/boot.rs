//! 真实 bootloader 与终端软件的 X/YMODEM 接收端，按各自源码的流程、超时与应答逐条照写：
//!
//! - [`st`]：ST 的 `Ymodem_Receive`。STM32Cube 的 IAP 例程（AN4065 一系，HAL，整包一个超时）
//!   与更早的 AN2557 / AN3965（逐字节空转计数，超时长短随主频与编译选项而变）；
//! - [`rt_thread`]：RT-Thread `components/utilities/ymodem`；
//! - [`u_boot`]：U-Boot `common/xyzModem.c`（loady / loadx）；
//! - [`tera_term`]：Tera Term `ttpfile/ymodem.c` 的接收部分；
//! - [`image_boot`]：MCUboot 式的镜像 bootloader。它没有公开的 YMODEM 实现，这里取其要点：
//!   收到哪里擦到哪里，收完先校验镜像再确认，然后直接启动；
//! - [`busybox`]：busybox 的 `rx`，嵌入式 Linux 单板上最常见；
//! - [`homemade`]：可配置的自制 bootloader，含 ferenc-nemeth/stm32-bootloader 与边收边打印文字的几种。
//!
//! 每个接收端是一段 `async` 代码，读起来与原来的 C 循环一一对应；`await` 处就是它阻塞的地方。

use crate::crc16;
use crate::link::{Peer, Us, MS, SEC};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

const SOH: u8 = 1;
const STX: u8 = 2;
const EOT: u8 = 4;
const ACK: u8 = 6;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;

/// 收到的文件与会话结局
#[derive(Default, Debug)]
pub struct Got {
    pub name: Vec<u8>,
    pub size: Option<usize>,
    pub data: Vec<u8>,
    /// 收到了文件结束
    pub complete: bool,
    /// 会话正常收尾（YMODEM 的空块 0，或已跳转到应用）
    pub closed: bool,
    pub gave_up: bool,
}

impl Got {
    pub fn file(&self) -> &[u8] {
        &self.data[..self.size.unwrap_or(self.data.len()).min(self.data.len())]
    }

    /// 除了末块的填充，不该多收任何东西（同一块写了两次就会）
    pub fn no_extra(&self) -> bool {
        self.size.is_none_or(|n| self.data.len() < n + 1024)
    }
}

struct Port {
    now: Us,
    rx: VecDeque<u8>,
    /// 接收缓冲：没有中断 / DMA 的轮询串口只留得住 1 个字节，忙时到达的其余字节全部丢失
    fifo: usize,
    out: Vec<(Us, u8)>,
    /// 正在等：到何时为止，以及收到字节是否算数
    wait: (Us, bool),
    got: Got,
}

#[derive(Clone)]
pub struct Io(Rc<RefCell<Port>>);

impl Io {
    fn now(&self) -> Us {
        self.0.borrow().now
    }

    fn put(&self, bytes: &[u8]) {
        let out = &mut self.0.borrow_mut().out;
        out.extend(bytes.iter().map(|&b| (0, b)));
    }

    /// 等一个字节，至多等到 `until`
    async fn get_until(&self, until: Us) -> Option<u8> {
        std::future::poll_fn(|_| {
            let mut p = self.0.borrow_mut();
            if let Some(b) = p.rx.pop_front() {
                return Poll::Ready(Some(b));
            }
            if p.now >= until {
                return Poll::Ready(None);
            }
            p.wait = (until, true);
            Poll::Pending
        })
        .await
    }

    async fn get(&self, timeout: Us) -> Option<u8> {
        self.get_until(self.now() + timeout).await
    }

    /// 忙着擦写 Flash 之类，不理会串口
    async fn busy(&self, time: Us) {
        let until = self.now() + time;
        std::future::poll_fn(|_| {
            let mut p = self.0.borrow_mut();
            p.wait = (until, false);
            if p.now >= until {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }

    fn got<T>(&self, f: impl FnOnce(&mut Got) -> T) -> T {
        f(&mut self.0.borrow_mut().got)
    }

    /// 文件信息块：名字 NUL 长度
    fn set_info(&self, body: &[u8]) {
        let mut parts = body.split(|&b| b == 0);
        let name = parts.next().unwrap().to_vec();
        let digits = parts.next().unwrap_or_default();
        self.got(|g| {
            g.name = name;
            g.size = std::str::from_utf8(digits)
                .ok()
                .and_then(|s| s.parse().ok());
        });
    }

    async fn store(&self, flash: Flash, body: &[u8]) {
        let at = self.got(|g| g.data.len());
        self.busy(flash.time(at, body.len())).await;
        self.got(|g| g.data.extend_from_slice(body));
    }
}

pub struct Device {
    io: Io,
    program: Option<Pin<Box<dyn Future<Output = ()>>>>,
}

impl Device {
    pub fn new<F: Future<Output = ()> + 'static>(
        fifo: usize,
        program: impl FnOnce(Io) -> F,
    ) -> Self {
        let io = Io(Rc::new(RefCell::new(Port {
            now: 0,
            rx: VecDeque::new(),
            fifo,
            out: vec![],
            wait: (0, false),
            got: Got::default(),
        })));
        Device {
            program: Some(Box::pin(program(io.clone()))),
            io,
        }
    }

    pub fn got_mut(&self) -> std::cell::RefMut<'_, Got> {
        std::cell::RefMut::map(self.io.0.borrow_mut(), |p| &mut p.got)
    }

    fn run(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
        self.io.0.borrow_mut().now = now;
        if let Some(p) = &mut self.program {
            let mut cx = Context::from_waker(Waker::noop());
            if p.as_mut().poll(&mut cx).is_ready() {
                self.program = None;
            }
        }
        out.append(&mut self.io.0.borrow_mut().out);
    }
}

impl Peer for Device {
    fn byte(&mut self, now: Us, b: u8, out: &mut Vec<(Us, u8)>) {
        let listening = {
            let mut p = self.io.0.borrow_mut();
            if p.rx.len() < p.fifo {
                p.rx.push_back(b);
            }
            p.wait.1
        };
        if listening {
            self.run(now, out);
        }
    }

    fn wake_at(&self) -> Option<Us> {
        self.program.is_some().then(|| self.io.0.borrow().wait.0)
    }

    fn wake(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
        self.run(now, out);
    }
}

/// 擦写 Flash 的时间安排
#[derive(Clone, Copy, Debug)]
pub enum Flash {
    /// 每 1K 固定用时
    Even(Us),
    /// 写到页首时先擦这一页：(每页字节数, 擦除, 每 1K 写入)
    Pages(usize, Us, Us),
    /// 只有第一块特别慢（擦整个扇区）
    FirstSlow(Us, Us),
    /// 开头这么多字节，每块都慢一点（程序刚起步）：(字节数, 每块多花, 每 1K 写入)
    Warming(usize, Us, Us),
}

impl Flash {
    pub fn time(self, at: usize, len: usize) -> Us {
        let write = |per_k: Us| per_k * len as Us / 1024;
        match self {
            Flash::Even(k) => write(k),
            Flash::Pages(page, erase, k) => {
                let pages = (at + len).div_ceil(page) - at.div_ceil(page);
                write(k) + erase * pages as Us
            }
            Flash::FirstSlow(erase, k) => write(k) + if at == 0 { erase } else { 0 },
            Flash::Warming(until, more, k) => write(k) + if at < until { more } else { 0 },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct StCfg {
    pub timeout: Us,
    /// HAL：整包共用一个超时；老版本：每个字节各一个，且中止后立即返回
    pub hal: bool,
    /// 收到文件信息后整片擦除
    pub mass_erase: Us,
    pub flash: Flash,
}

enum Packet {
    Data(u8, Vec<u8>),
    Eot,
    Abort,
    Bad,
}

async fn st_packet(io: &Io, cfg: StCfg) -> Packet {
    let len = match io.get(cfg.timeout).await {
        Some(SOH) => 128,
        Some(STX) => 1024,
        Some(EOT) => return Packet::Eot,
        Some(CAN) if io.get(cfg.timeout).await == Some(CAN) => return Packet::Abort,
        Some(b'A' | b'a') => return Packet::Abort,
        _ => return Packet::Bad,
    };
    let whole = io.now() + cfg.timeout;
    let mut buf = Vec::with_capacity(len + 4);
    while buf.len() < len + 4 {
        let until = if cfg.hal {
            whole
        } else {
            io.now() + cfg.timeout
        };
        match io.get_until(until).await {
            Some(b) => buf.push(b),
            None => return Packet::Bad,
        }
    }
    let body = buf[2..2 + len].to_vec();
    if buf[0] != !buf[1] || crc16(&body).to_be_bytes() != buf[2 + len..] {
        return Packet::Bad;
    }
    Packet::Data(buf[0], body)
}

/// 重复的块一律回 NAK，且不计入错误次数；坏块与超时都回 'C'；连续 6 次即中止
pub async fn st(io: Io, cfg: StCfg) {
    let (mut errors, mut begun) = (0, false);
    loop {
        let mut received = 0u8;
        let mut info = true;
        loop {
            match st_packet(&io, cfg).await {
                Packet::Abort => {
                    io.put(&[ACK]);
                    return io.got(|g| g.gave_up = true);
                }
                Packet::Eot => {
                    errors = 0;
                    io.put(&[ACK]);
                    io.got(|g| g.complete = true);
                    break;
                }
                Packet::Data(num, _) if num != received => {
                    errors = 0;
                    io.put(&[NAK]);
                }
                Packet::Data(_, body) => {
                    errors = 0;
                    if !info {
                        io.store(cfg.flash, &body).await;
                        io.put(&[ACK]);
                    } else if body[0] != 0 {
                        io.set_info(&body);
                        io.busy(cfg.mass_erase).await;
                        io.put(&[ACK, b'C']);
                    } else {
                        io.put(&[ACK]);
                        return io.got(|g| g.closed = true);
                    }
                    info = false;
                    received = received.wrapping_add(1);
                    begun = true;
                }
                Packet::Bad => {
                    errors += u32::from(begun);
                    if errors > 5 {
                        io.put(&[CAN, CAN]);
                        io.got(|g| g.gave_up = true);
                        if !cfg.hal {
                            return;
                        }
                    } else {
                        io.put(b"C");
                    }
                }
            }
        }
    }
}

/// 数据块不核对块号：同一块收到两次就写两次。出错与超时（3 秒）都回 NAK，多于 5 次即放弃，不发 CAN
pub async fn rt_thread(io: Io, flash: Flash) {
    const WAIT: Us = 3 * SEC;
    async fn rest(io: &Io, len: usize) -> Option<(u8, Vec<u8>)> {
        let mut buf = vec![];
        while buf.len() < len + 4 {
            buf.push(io.get(WAIT).await?);
        }
        let body = buf[2..2 + len].to_vec();
        let good = buf[0] == !buf[1] && crc16(&body).to_be_bytes() == buf[2 + len..];
        good.then_some((buf[0], body))
    }
    let size = |code| match code {
        Some(SOH) => Some(128),
        Some(STX) => Some(1024),
        _ => None,
    };
    let fail = || io.got(|g| g.gave_up = true);

    let mut len = None;
    for _ in 0..100 {
        io.put(b"C");
        len = size(io.get(WAIT).await);
        if len.is_some() {
            break;
        }
    }
    let Some(len) = len else { return fail() };
    match rest(&io, len).await {
        Some((0, body)) => io.set_info(&body),
        _ => return fail(),
    }

    io.put(&[ACK, b'C']);
    let (mut errors, mut any) = (0, false);
    loop {
        let code = io.get(WAIT).await;
        if code == Some(EOT) {
            break;
        }
        let block = match size(code) {
            Some(len) => rest(&io, len).await,
            None => None,
        };
        match block {
            Some((0, _)) if !any => errors = 0, // 重复的文件信息：不声不响地跳过
            Some((_, body)) => {
                (errors, any) = (0, true);
                io.store(flash, &body).await;
                io.put(&[ACK]);
            }
            None => {
                errors += 1;
                if errors > 5 {
                    return fail();
                }
                io.put(&[NAK]);
            }
        }
    }

    io.put(&[NAK]);
    if io.get(WAIT).await != Some(EOT) {
        return fail();
    }
    io.put(&[ACK, b'C']);
    io.got(|g| g.complete = true);
    let Some(len) = size(io.get(WAIT).await) else {
        return fail();
    };
    if let Some((0, _)) = rest(&io, len).await {
        io.put(&[ACK]);
        io.got(|g| g.closed = true);
    }
}

/// 确认推迟到下次读块头时才发；文件信息块只有 ACK 没有 'C'；
/// 超时（2 秒）后先丢弃输入，直到线路安静 2 秒，再催
pub async fn u_boot(io: Io, ymodem: bool, flash: Flash) {
    const WAIT: Us = 2 * SEC;
    enum Head {
        Block(u8, Vec<u8>),
        Eof,
        Cancel,
        Timeout,
        Bad,
    }
    async fn flush(io: &Io) {
        while io.get(WAIT).await.is_some() {}
    }
    async fn head(io: &Io, ack: &mut bool) -> Head {
        if std::mem::take(ack) {
            io.put(&[ACK]);
        }
        let (mut cans, mut chars) = (0, 0);
        let len = loop {
            chars += 1;
            match io.get(WAIT).await {
                Some(SOH) => break 128,
                Some(STX) => break 1024,
                Some(CAN | 3) => {
                    cans += 1;
                    if cans == 3 {
                        return Head::Cancel;
                    }
                }
                Some(EOT) if chars == 1 => {
                    io.put(&[ACK]);
                    return Head::Eof;
                }
                Some(_) => {}
                None => {
                    flush(io).await;
                    io.busy(250 * MS).await;
                    return Head::Timeout;
                }
            }
        };
        let mut buf = vec![];
        while buf.len() < len + 4 {
            match io.get(WAIT).await {
                Some(b) => buf.push(b),
                None => return Head::Timeout,
            }
        }
        let body = buf[2..2 + len].to_vec();
        if buf[0] != !buf[1] {
            flush(io).await;
            return Head::Bad;
        }
        if crc16(&body).to_be_bytes() != buf[2 + len..] {
            return Head::Bad;
        }
        Head::Block(buf[0], body)
    }

    let mut ack = false;
    io.put(b"C");
    if ymodem {
        loop {
            match head(&io, &mut ack).await {
                Head::Block(num, body) => {
                    if num == 0 {
                        io.set_info(&body);
                        ack = true;
                    }
                    break;
                }
                Head::Timeout => {
                    io.busy(500 * MS).await;
                    io.put(b"C");
                }
                Head::Cancel => return io.got(|g| g.gave_up = true),
                _ => {}
            }
        }
    }
    let mut next = 1u8;
    let mut first = !ymodem;
    loop {
        let mut tries = 20;
        loop {
            if tries == 0 && !first {
                return io.got(|g| g.gave_up = true);
            }
            tries -= 1;
            match head(&io, &mut ack).await {
                Head::Block(num, body) if num == next => {
                    ack = true;
                    first = false;
                    next = next.wrapping_add(1);
                    io.store(flash, &body).await;
                    break;
                }
                Head::Block(num, _) if num == next.wrapping_sub(1) => {
                    io.put(&[ACK]);
                    continue;
                }
                Head::Cancel => return io.got(|g| g.gave_up = true),
                Head::Eof => {
                    io.put(&[ACK]);
                    io.got(|g| g.complete = true);
                    if ymodem {
                        io.put(b"C");
                        head(&io, &mut ack).await;
                        io.put(&[ACK]);
                    }
                    return io.got(|g| g.closed = true);
                }
                _ => {}
            }
            io.put(b"C");
            if first {
                tries = 20;
            }
        }
    }
}

/// 首个 EOT 回 NAK；坏块回 'C'，超时（20 秒）回 NAK；重复块照常确认
pub async fn tera_term(io: Io, flash: Flash) {
    let cancel = || {
        io.put(&[CAN; 5]);
        io.got(|g| g.gave_up = true);
    };
    let (mut last, mut open, mut ended, mut wait) = (0u8, false, false, 3 * SEC);
    io.put(b"C");
    loop {
        let len = match io.get(wait).await {
            Some(SOH) => 128,
            Some(STX) => 1024,
            Some(EOT) if open => {
                open = false;
                ended = true;
                io.put(&[NAK]);
                continue;
            }
            Some(EOT) => {
                io.got(|g| g.complete = ended);
                io.put(&[ACK, b'C']);
                last = 0;
                wait = 3 * SEC;
                continue;
            }
            Some(CAN) => return io.got(|g| g.gave_up = true),
            Some(_) => continue,
            None if last == 0 && !open => {
                io.put(b"C");
                continue;
            }
            None => {
                io.put(&[NAK]);
                continue;
            }
        };
        let mut buf = vec![];
        while buf.len() < len + 4 {
            match io.get(10 * SEC).await {
                Some(b) => buf.push(b),
                None => break,
            }
        }
        if buf.len() < len + 4 {
            io.put(&[NAK]);
            continue;
        }
        let body = buf[2..2 + len].to_vec();
        if buf[0] != !buf[1] || crc16(&body).to_be_bytes() != buf[2 + len..] {
            io.put(b"C");
            continue;
        }
        if !open && buf[0] == 0 && body.iter().all(|&b| b == 0) {
            io.put(&[ACK]);
            return io.got(|g| g.closed = true);
        }
        let ahead = buf[0].wrapping_sub(last);
        if ahead > 1 {
            return cancel();
        }
        io.put(&[ACK]);
        if open && ahead == 0 {
            continue;
        }
        last = buf[0];
        if !open && last == 0 {
            io.set_info(&body);
            (open, wait) = (true, 20 * SEC);
            io.put(b"C");
            continue;
        }
        io.store(flash, &body).await;
    }
}

/// 收到哪里擦到哪里；EOT 之后先校验整个镜像再确认，随即启动，不再理会 YMODEM
pub async fn image_boot(io: Io, flash: Flash, verify: Us) {
    let mut next = 0u8;
    let mut info = true;
    io.put(b"C");
    loop {
        let len = match io.get(SEC).await {
            Some(SOH) => 128,
            Some(STX) => 1024,
            Some(EOT) => {
                io.busy(verify).await;
                io.put(&[ACK]);
                return io.got(|g| (g.complete, g.closed) = (true, true));
            }
            Some(CAN) => return io.got(|g| g.gave_up = true),
            Some(_) => continue,
            None => {
                if info {
                    io.put(b"C");
                }
                continue;
            }
        };
        let mut buf = vec![];
        while buf.len() < len + 4 {
            match io.get(SEC).await {
                Some(b) => buf.push(b),
                None => break,
            }
        }
        let good = buf.len() == len + 4
            && buf[0] == !buf[1]
            && crc16(&buf[2..2 + len]).to_be_bytes() == buf[2 + len..];
        if !good {
            while io.get(100 * MS).await.is_some() {}
            io.put(&[NAK]);
        } else if buf[0] == next.wrapping_sub(1) && !info {
            io.put(&[ACK]);
        } else if buf[0] != next {
            io.put(&[CAN, CAN]);
            return io.got(|g| g.gave_up = true);
        } else if info {
            io.set_info(&buf[2..2 + len]);
            (info, next) = (false, 1);
            io.put(&[ACK, b'C']);
        } else {
            io.store(flash, &buf[2..2 + len]).await;
            next = next.wrapping_add(1);
            io.put(&[ACK]);
        }
    }
}

/// 收到的块先留在内存里，等下一个块头（或 EOT）来了才写进文件；而空等满 1 秒就把它扔掉，
/// 尽管早已确认过，然后照旧重复上一个应答
pub async fn busybox(io: Io, flash: Flash) {
    let (mut held, mut errors, mut want) = (vec![], 0, 1u8);
    let (mut wait, mut answer) = (10 * SEC, b'C');
    io.put(b"C");
    loop {
        let good = 'block: {
            let Some(head) = io.get(wait).await else {
                break 'block false;
            };
            let body = std::mem::take(&mut held);
            if !body.is_empty() {
                io.store(flash, &body).await;
            }
            (wait, answer) = (SEC, NAK);
            let len = match head {
                SOH => 128,
                STX => 1024,
                EOT => {
                    io.put(&[ACK]);
                    return io.got(|g| (g.complete, g.closed) = (true, true));
                }
                _ => break 'block false,
            };
            let Some((num, body)) = block(&io, len, SEC).await else {
                break 'block false;
            };
            if num == want {
                held = body;
                want = want.wrapping_add(1);
            } else if num != want.wrapping_sub(1) {
                break 'block false;
            }
            true
        };
        if good {
            (errors, answer) = (0, ACK);
        } else {
            held.clear();
            errors += 1;
            if errors == 10 {
                io.put(&[CAN; 5]);
                return io.got(|g| g.gave_up = true);
            }
            while io.get(0).await.is_some() {}
        }
        io.put(&[answer]);
    }
}

/// 块头之后的部分；每个字节至多等 `wait`
async fn block(io: &Io, len: usize, wait: Us) -> Option<(u8, Vec<u8>)> {
    let mut buf = vec![];
    while buf.len() < len + 4 {
        buf.push(io.get(wait).await?);
    }
    let body = buf[2..2 + len].to_vec();
    let good = buf[0] == !buf[1] && crc16(&body).to_be_bytes() == buf[2 + len..];
    good.then_some((buf[0], body))
}

/// 同一个串口上又打印给人看的文字
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Says {
    Nothing,
    BeforeAck(&'static str),
    AfterAck(&'static str),
    /// 确认文件信息之后、催第一块之前
    AfterInfo(&'static str),
    AfterEot(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Homemade {
    pub ymodem: bool,
    /// 空等多久催一次、用什么催；坏块也这样回
    pub idle: Us,
    pub ask: u8,
    /// 错几次就 CAN CAN；收到好块是否清零
    pub errors: u32,
    pub forgives: bool,
    /// 如何回应重复的块；0 为不理会。不是 ACK 就也算一次错
    pub repeat: u8,
    pub says: Says,
    pub flash: Flash,
}

pub async fn homemade(io: Io, cfg: Homemade) {
    let first = u8::from(!cfg.ymodem);
    let (mut next, mut errors) = (first, 0);
    let (mut begun, mut ended) = (false, false);
    let ack = || {
        if let Says::BeforeAck(text) = cfg.says {
            io.put(text.as_bytes());
        }
        io.put(&[ACK]);
        if let Says::AfterAck(text) = cfg.says {
            io.put(text.as_bytes());
        }
    };
    io.put(b"C");
    loop {
        let len = match io.get(cfg.idle).await {
            Some(SOH) => Some(128),
            Some(STX) => Some(1024),
            Some(EOT) if (begun || !cfg.ymodem) && !ended => {
                io.put(&[ACK]);
                io.got(|g| (g.complete, g.closed) = (true, !cfg.ymodem));
                if !cfg.ymodem {
                    return;
                }
                if let Says::AfterEot(text) = cfg.says {
                    io.put(text.as_bytes());
                }
                io.busy(100 * MS).await;
                io.put(b"C");
                (ended, next, errors) = (true, 0, 0);
                continue;
            }
            Some(CAN) => return io.got(|g| g.gave_up = true),
            _ => None,
        };
        let got = match len {
            Some(len) => block(&io, len, SEC).await,
            None => None,
        };
        let answer = match got {
            Some((0, _)) if ended => {
                io.put(&[ACK]);
                return io.got(|g| g.closed = true);
            }
            Some((num, body)) if num == next && !ended => {
                if cfg.ymodem && !begun {
                    io.set_info(&body);
                    io.put(&[ACK]);
                    if let Says::AfterInfo(text) = cfg.says {
                        io.put(text.as_bytes());
                        io.busy(100 * MS).await;
                    }
                    io.put(b"C");
                } else {
                    io.store(cfg.flash, &body).await;
                    ack();
                }
                begun = true;
                next = next.wrapping_add(1);
                errors = if cfg.forgives { 0 } else { errors };
                continue;
            }
            Some((num, _)) if num == next.wrapping_sub(1) && begun && cfg.repeat == ACK => {
                ack();
                continue;
            }
            Some((num, _)) if num == next.wrapping_sub(1) && begun => cfg.repeat,
            _ if !begun || ended => b'C',
            _ => cfg.ask,
        };
        errors += u32::from(begun);
        if errors >= cfg.errors {
            io.put(&[CAN, CAN]);
            return io.got(|g| g.gave_up = true);
        }
        if answer != 0 {
            io.put(&[answer]);
        }
    }
}
