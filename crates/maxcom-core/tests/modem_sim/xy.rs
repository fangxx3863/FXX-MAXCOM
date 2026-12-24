//! XMODEM / YMODEM 接收端模型。默认行为仿 lrzsz；各开关覆盖常见 bootloader 的差异。

use crate::boot::Flash;
use crate::link::{Peer, Us, MS, SEC};

const SOH: u8 = 1;
const STX: u8 = 2;
const EOT: u8 = 4;
const ACK: u8 = 6;
const NAK: u8 = 0x15;
const CAN: u8 = 0x18;

#[derive(Clone, Debug)]
pub struct Cfg {
    pub ymodem: bool,
    /// 只认校验和，以 NAK 起头
    pub checksum: bool,
    /// 首个就绪信号前的等待，以及此后的重复周期
    pub first: Us,
    pub period: Us,
    /// 数据阶段的错误与超时也用 'C' 催（STM32 IAP）
    pub ask_with_c: bool,
    pub nak_first_eot: bool,
    /// 每块写 Flash 的时间；块 0 另加整片擦除
    pub ack_delay: Us,
    /// 比 `ack_delay` 更细的安排
    pub flash: Option<Flash>,
    pub erase: Us,
    /// EOT 确认后直接跳转应用，不再理会任何数据
    pub jump_after_eot: bool,
    /// 应用启动 1 秒后输出的内容
    pub app_output: &'static [u8],
    /// 只收不催：从不发 NAK，全靠发送端超时重发
    pub mute: bool,
    /// 开场打印的文字
    pub banner: &'static str,
    /// 收到这么多块后主动中止
    pub abort_after: Option<usize>,
    /// 把第 n 个收到的（完好的）数据块当成坏块
    pub reject: Vec<usize>,
    /// 不发出第 n 个 ACK（从 1 计）
    pub lose_ack: Vec<usize>,
}

impl Cfg {
    pub fn new(ymodem: bool) -> Self {
        Cfg {
            ymodem,
            checksum: false,
            first: 10 * MS,
            period: 3 * SEC,
            ask_with_c: false,
            nak_first_eot: false,
            ack_delay: 0,
            flash: None,
            erase: 0,
            jump_after_eot: false,
            app_output: b"",
            mute: false,
            banner: "",
            abort_after: None,
            reject: vec![],
            lose_ack: vec![],
        }
    }
}

#[derive(PartialEq, Clone, Copy, Debug)]
enum St {
    /// 等块头；尚未收到任何数据
    Ready,
    Head,
    Body,
    /// 收到 EOT：后面紧跟着别的字节，就只是乱码里碰巧有它（lrzsz 同样这么判断）
    MaybeEot,
    Purge,
    Done,
}

pub struct Recv {
    cfg: Cfg,
    st: St,
    timer: Us,
    buf: Vec<u8>,
    want: usize,
    expect: u8,
    /// YMODEM：正在等文件信息块
    info: bool,
    cans: u32,
    blocks: usize,
    acks: usize,
    eots: usize,
    /// 收到过完好的块；连续催了多少次
    started: bool,
    asks: u32,
    pub name: Vec<u8>,
    pub size: Option<usize>,
    pub data: Vec<u8>,
    /// 收到 EOT 并确认
    pub complete: bool,
    /// 会话正常收尾（YMODEM 的空块 0）
    pub closed: bool,
    pub cancelled: bool,
    pub block_kinds: Vec<u8>,
}

impl Recv {
    pub fn new(cfg: Cfg) -> Self {
        Recv {
            timer: cfg.first,
            info: cfg.ymodem,
            expect: u8::from(!cfg.ymodem),
            cfg,
            st: St::Ready,
            buf: vec![],
            want: 0,
            cans: 0,
            blocks: 0,
            acks: 0,
            eots: 0,
            started: false,
            asks: 0,
            name: vec![],
            size: None,
            data: vec![],
            complete: false,
            closed: false,
            cancelled: false,
            block_kinds: vec![],
        }
    }

    /// 落盘内容：YMODEM 按长度截断；XMODEM 不知道长度，保留填充
    pub fn file(&self) -> &[u8] {
        &self.data[..self.size.unwrap_or(self.data.len()).min(self.data.len())]
    }

    fn go(&self) -> u8 {
        if self.cfg.checksum {
            NAK
        } else {
            b'C'
        }
    }

    fn head(&mut self, now: Us) {
        self.st = St::Head;
        self.timer = now + if self.cfg.ask_with_c { SEC } else { 10 * SEC };
    }

    /// 出错：等线路安静再催
    fn purge(&mut self, now: Us) {
        self.st = St::Purge;
        self.timer = now + if self.cfg.ask_with_c { 100 * MS } else { SEC };
    }

    fn eot(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
        self.head(now);
        if self.info {
            // 上一个 EOT 的确认丢了
            self.ack(0, out);
            out.push((MS, self.go()));
            return;
        }
        self.eots += 1;
        if self.cfg.nak_first_eot && self.eots == 1 {
            out.push((0, NAK));
            return;
        }
        self.ack(0, out);
        self.complete = true;
        if self.cfg.jump_after_eot || !self.cfg.ymodem {
            self.st = St::Done;
            out.extend(self.cfg.app_output.iter().map(|&b| (SEC, b)));
        } else {
            out.push((MS, self.go()));
            self.info = true;
            self.expect = 0;
        }
    }

    fn ack(&mut self, delay: Us, out: &mut Vec<(Us, u8)>) {
        self.acks += 1;
        if !self.cfg.lose_ack.contains(&self.acks) {
            out.push((delay, ACK));
        }
    }

    fn quit(&mut self, out: &mut Vec<(Us, u8)>) {
        out.extend([(0, CAN); 5]);
        self.st = St::Done;
        self.cancelled = true;
    }

    fn block(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
        let (num, inv) = (self.buf[0], self.buf[1]);
        let body_len = if self.want > 1000 { 1024 } else { 128 };
        let (body, sum) = self.buf[2..].split_at(body_len);
        let good = if self.cfg.checksum {
            body.iter().fold(0u8, |a, &b| a.wrapping_add(b)) == sum[0]
        } else {
            crate::crc16(body).to_be_bytes() == *sum
        };
        self.blocks += 1;
        if num != !inv || !good || self.cfg.reject.contains(&self.blocks) {
            self.purge(now);
            return;
        }
        let body = body.to_vec();
        self.started = true;
        self.asks = 0;
        self.head(now);
        if self.info && num == 0 {
            if body[0] == 0 {
                self.ack(0, out);
                self.closed = true;
                self.st = St::Done;
                return;
            }
            let mut parts = body.split(|&b| b == 0);
            self.name = parts.next().unwrap().to_vec();
            let digits = parts.next().unwrap();
            self.size = Some(std::str::from_utf8(digits).unwrap().parse().unwrap());
            self.info = false;
            self.expect = 1;
            self.ack(self.cfg.erase, out);
            out.push((self.cfg.erase + MS, self.go()));
            self.timer += self.cfg.erase;
        } else if num == self.expect && !self.info {
            self.block_kinds
                .push(if body_len == 1024 { STX } else { SOH });
            let work = match self.cfg.flash {
                Some(f) => f.time(self.data.len(), body.len()),
                None => self.cfg.ack_delay,
            };
            self.data.extend_from_slice(&body);
            self.expect = self.expect.wrapping_add(1);
            self.ack(work, out);
            self.timer += work;
            if self.cfg.abort_after == Some(self.block_kinds.len()) {
                self.quit(out);
            }
        } else if num == self.expect.wrapping_sub(1) {
            self.ack(0, out); // 重复块：确认但不存
            if num == 0 {
                out.push((MS, self.go()));
            }
        } else {
            self.quit(out); // 块号对不上，无法恢复
        }
    }
}

impl Peer for Recv {
    fn byte(&mut self, now: Us, b: u8, out: &mut Vec<(Us, u8)>) {
        match self.st {
            St::Done => {}
            St::MaybeEot | St::Purge => self.purge(now),
            St::Body => {
                self.buf.push(b);
                self.timer = now + SEC;
                if self.buf.len() == self.want {
                    self.block(now, out);
                }
            }
            St::Ready | St::Head => {
                self.cans = if b == CAN { self.cans + 1 } else { 0 };
                match b {
                    SOH | STX => {
                        self.st = St::Body;
                        self.buf.clear();
                        let body = if b == STX { 1024 } else { 128 };
                        self.want = 2 + body + if self.cfg.checksum { 1 } else { 2 };
                        self.timer = now + SEC;
                    }
                    EOT => {
                        self.st = St::MaybeEot;
                        self.timer = now + 100 * MS;
                    }
                    CAN if self.cans >= 2 => {
                        self.cancelled = true;
                        self.st = St::Done;
                    }
                    CAN => {}
                    _ if self.st == St::Ready => {}
                    _ => self.purge(now),
                }
            }
        }
    }

    fn wake_at(&self) -> Option<Us> {
        (self.st != St::Done).then_some(self.timer)
    }

    fn wake(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
        match self.st {
            St::Ready => {
                out.extend(self.cfg.banner.bytes().map(|b| (0, b)));
                self.cfg.banner = "";
                out.push((40 * MS, self.go()));
                self.timer = now + self.cfg.period;
            }
            St::Body => {
                self.st = St::Purge;
                self.timer = now;
            }
            St::MaybeEot => self.eot(now, out),
            St::Head | St::Purge => {
                self.head(now);
                if !self.cfg.mute {
                    self.asks += 1;
                    if self.asks > 10 {
                        return self.quit(out);
                    }
                    let ask = if self.cfg.ask_with_c || !self.started {
                        self.go()
                    } else {
                        NAK
                    };
                    out.push((0, ask));
                }
            }
            St::Done => {}
        }
    }
}
