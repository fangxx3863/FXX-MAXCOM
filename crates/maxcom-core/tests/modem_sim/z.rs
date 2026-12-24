//! ZMODEM 接收端模型，行为仿 lrzsz 的 rz。

use crate::link::{Peer, Us, SEC};

const ZDLE: u8 = 0x18;
const ZRQINIT: u8 = 0;
const ZRINIT: u8 = 1;
const ZACK: u8 = 3;
const ZFILE: u8 = 4;
const ZSKIP: u8 = 5;
const ZNAK: u8 = 6;
const ZFIN: u8 = 8;
const ZRPOS: u8 = 9;
const ZDATA: u8 = 10;
const ZEOF: u8 = 11;
const ZCHALLENGE: u8 = 14;

#[derive(Clone, Debug)]
pub struct Cfg {
    pub first: Us,
    /// ZRINIT 的能力位与缓冲长度
    pub caps: u8,
    pub buffer: u16,
    pub ack_delay: Us,
    pub skip: bool,
    pub resume_at: Option<u32>,
    pub challenge: bool,
    /// 收下一切但不确认文件结束
    pub mute_eof: bool,
    /// 结束后不理会 ZFIN
    pub mute_fin: bool,
    /// 从第几个 ZACK 起连丢两次应答（从 1 数起）：确认本身，与随后等不到数据时的催促
    pub lose_ack: u32,
    /// 根本没在接收
    pub deaf: bool,
}

impl Default for Cfg {
    fn default() -> Self {
        Cfg {
            first: 0,
            caps: 0x23,
            buffer: 0,
            ack_delay: 0,
            skip: false,
            resume_at: None,
            challenge: false,
            mute_eof: false,
            mute_fin: false,
            lose_ack: 0,
            deaf: false,
        }
    }
}

enum St {
    /// 找帧头：0 无，1 `*`，2 `*`ZDLE
    Hunt(u8),
    Hex(Vec<u8>),
    Bin(Vec<u8>, usize),
    /// 子包：已解码内容，结尾符，还差几个校验字节
    Sub(Vec<u8>, Option<(u8, usize)>),
    Done,
}

pub struct Recv {
    cfg: Cfg,
    st: St,
    esc: bool,
    crc32: bool,
    frame: u8,
    timer: Us,
    tries: u32,
    cans: u32,
    in_file: bool,
    pub name: Vec<u8>,
    pub size: usize,
    pub data: Vec<u8>,
    pub complete: bool,
    pub closed: bool,
    pub cancelled: bool,
    pub skipped: bool,
    pub largest_frame: usize,
    frame_len: usize,
    acks: u32,
    lost_twice: bool,
    /// 收到过的原始控制字符（检查转义）
    pub raw_ctrl: usize,
}

impl Recv {
    pub fn new(cfg: Cfg) -> Self {
        Recv {
            timer: cfg.first,
            cfg,
            st: St::Hunt(0),
            esc: false,
            crc32: false,
            frame: 0,
            tries: 0,
            cans: 0,
            in_file: false,
            name: vec![],
            size: 0,
            data: vec![],
            complete: false,
            closed: false,
            cancelled: false,
            skipped: false,
            largest_frame: 0,
            frame_len: 0,
            acks: 0,
            lost_twice: false,
            raw_ctrl: 0,
        }
    }

    fn say(&self, delay: Us, kind: u8, arg: [u8; 4], out: &mut Vec<(Us, u8)>) {
        let mut raw = vec![kind];
        raw.extend(arg);
        raw.extend(crate::crc16(&raw).to_be_bytes());
        let hex: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let text = [b"**\x18B".as_slice(), hex.as_bytes(), b"\r\x8a\x11"].concat();
        out.extend(text.into_iter().map(|b| (delay, b)));
    }

    fn rinit(&self, out: &mut Vec<(Us, u8)>) {
        let [lo, hi] = self.cfg.buffer.to_le_bytes();
        self.say(0, ZRINIT, [lo, hi, 0, self.cfg.caps], out);
    }

    fn rpos(&self, delay: Us, out: &mut Vec<(Us, u8)>) {
        let pos = match self.cfg.resume_at {
            Some(p) if self.data.is_empty() => p,
            _ => self.data.len() as u32,
        };
        self.say(delay, ZRPOS, pos.to_le_bytes(), out);
    }

    fn fail(&mut self, out: &mut Vec<(Us, u8)>) {
        self.st = St::Hunt(0);
        if self.in_file {
            self.rpos(0, out);
        } else {
            self.say(0, ZNAK, [0; 4], out);
        }
    }

    fn header(&mut self, raw: [u8; 5], out: &mut Vec<(Us, u8)>) {
        self.tries = 0;
        self.st = St::Hunt(0);
        self.frame = raw[0];
        let pos = u32::from_le_bytes(raw[1..].try_into().unwrap()) as usize;
        match raw[0] {
            ZRQINIT if self.cfg.challenge => self.say(0, ZCHALLENGE, [1, 2, 3, 4], out),
            ZACK if self.cfg.challenge && raw[1..] == [1, 2, 3, 4] => {
                self.cfg.challenge = false;
                self.rinit(out);
            }
            ZRQINIT if !self.in_file => self.rinit(out),
            // 续传一半的文件若不先说明跳过就结束，rz 会把它删掉
            ZSKIP if self.in_file => {
                self.skipped = true;
                self.in_file = false;
                self.rinit(out);
            }
            ZFILE => self.st = St::Sub(vec![], None),
            ZDATA if self.in_file => {
                if pos == self.data.len() {
                    self.frame_len = 0;
                    self.st = St::Sub(vec![], None);
                } else {
                    self.rpos(0, out);
                }
            }
            ZEOF if self.in_file && pos == self.data.len() && !self.cfg.mute_eof => {
                self.complete = true;
                self.in_file = false;
                self.rinit(out);
            }
            ZFIN if !self.cfg.mute_fin => {
                self.say(0, ZFIN, [0; 4], out);
                self.closed = true;
            }
            _ => {}
        }
    }

    fn subpacket(&mut self, body: Vec<u8>, end: u8, out: &mut Vec<(Us, u8)>) {
        self.tries = 0;
        if self.frame == ZFILE {
            self.st = St::Hunt(0);
            if self.cfg.skip {
                return self.say(0, ZSKIP, [0; 4], out);
            }
            if !self.in_file && !self.complete {
                let mut parts = body.split(|&b| b == 0);
                self.name = parts.next().unwrap().to_vec();
                let info = std::str::from_utf8(parts.next().unwrap()).unwrap();
                self.size = info.split(' ').next().unwrap().parse().unwrap();
                self.in_file = true;
            }
            return self.rpos(0, out);
        }
        self.frame_len += body.len();
        self.largest_frame = self.largest_frame.max(self.frame_len);
        self.data.extend(body);
        if end == b'k' {
            self.st = St::Hunt(0);
            let pos = (self.data.len() as u32).to_le_bytes();
            self.acks += 1;
            if self.acks != self.cfg.lose_ack {
                self.say(self.cfg.ack_delay, ZACK, pos, out);
            }
        } else {
            self.st = St::Sub(vec![], None);
        }
    }
}

impl Peer for Recv {
    fn byte(&mut self, now: Us, b: u8, out: &mut Vec<(Us, u8)>) {
        if self.cfg.deaf {
            return;
        }
        self.timer = now + 10 * SEC;
        self.cans = if b == ZDLE { self.cans + 1 } else { 0 };
        if self.cans >= 5 {
            self.cancelled = true;
            self.st = St::Done;
        }
        match &mut self.st {
            St::Done => return,
            St::Hunt(n) => {
                *n = match (*n, b) {
                    (_, b'*') => 1,
                    (1, ZDLE) => 2,
                    (2, b'B') => return self.st = St::Hex(vec![]),
                    (2, b'A' | b'C') => {
                        self.crc32 = b == b'C';
                        self.esc = false;
                        self.st = St::Bin(vec![], if b == b'C' { 9 } else { 7 });
                        return;
                    }
                    _ => 0,
                };
                return;
            }
            St::Hex(v) => {
                let Some(d) = (b as char).to_digit(16) else {
                    return self.fail(out);
                };
                v.push(d as u8);
                if v.len() == 14 {
                    let raw: Vec<u8> = v.chunks(2).map(|c| c[0] << 4 | c[1]).collect();
                    if crate::crc16(&raw) == 0 {
                        self.header(raw[..5].try_into().unwrap(), out);
                    } else {
                        self.fail(out);
                    }
                }
                return;
            }
            _ => {}
        }
        // 以下为二进制内容：先去转义
        if !self.esc && matches!(b, 0x11 | 0x13 | 0x91 | 0x93) {
            return; // 流控字符不属于数据
        }
        if !self.esc && b & 0x60 == 0 && b != ZDLE {
            self.raw_ctrl += 1;
        }
        if !self.esc && b == ZDLE {
            self.esc = true;
            return;
        }
        let mut end = None;
        let mut val = b;
        if std::mem::take(&mut self.esc) {
            match b {
                b'h'..=b'k' if matches!(self.st, St::Sub(_, None)) => end = Some(b),
                _ if b & 0x60 == 0x40 => val = b ^ 0x40,
                _ => return self.fail(out),
            }
        }
        let crc_len = if self.crc32 { 4 } else { 2 };
        let ok = |raw: &[u8]| match crc_len {
            4 => {
                let (d, c) = raw.split_at(raw.len() - 4);
                crate::crc32(d).to_le_bytes() == *c
            }
            _ => crate::crc16(raw) == 0,
        };
        match &mut self.st {
            St::Bin(v, need) => {
                v.push(val);
                if v.len() == *need {
                    if ok(v) {
                        let raw = v[..5].try_into().unwrap();
                        self.header(raw, out);
                    } else {
                        self.fail(out);
                    }
                }
            }
            St::Sub(v, tail) => match tail {
                None if end.is_some() => *tail = end.map(|e| (e, crc_len)),
                None => {
                    v.push(val);
                    if v.len() > 1024 {
                        self.fail(out);
                    }
                }
                Some((e, left)) => {
                    v.push(val);
                    *left -= 1;
                    if *left == 0 {
                        let e = *e;
                        let mut raw = std::mem::take(v);
                        let body = raw[..raw.len() - crc_len].to_vec();
                        raw.insert(body.len(), e);
                        if ok(&raw) {
                            self.subpacket(body, e, out);
                        } else {
                            self.fail(out);
                        }
                    }
                }
            },
            _ => {}
        }
    }

    fn wake_at(&self) -> Option<Us> {
        (!matches!(self.st, St::Done) && !self.closed && !self.cfg.deaf).then_some(self.timer)
    }

    fn wake(&mut self, now: Us, out: &mut Vec<(Us, u8)>) {
        self.timer = now + 10 * SEC;
        self.tries += 1;
        if self.tries > 10 {
            self.st = St::Done;
            return;
        }
        self.st = St::Hunt(0);
        if self.cfg.lose_ack > 0 && self.acks == self.cfg.lose_ack && !self.lost_twice {
            self.lost_twice = true;
        } else if self.in_file {
            self.rpos(0, out);
        } else {
            self.rinit(out);
        }
    }
}
