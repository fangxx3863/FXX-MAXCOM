//! ZMODEM 发送端。
//!
//! 数据按「帧」发送：一帧含若干子包，末尾要求确认，收到确认才发下一帧。
//! 不做全速流式：那样在途数据可能有几百 KB，一旦出错全部作废，在慢速链路上反而更慢，
//! 进度也不准。帧长按确认的快慢自动伸缩。
//!
//! 所有确认都带文件偏移，因此没有 XMODEM 那种「确认对不上号」的问题。

use super::crc::{crc16, crc32};
use super::{
    no_response, peer_aborted, Link, ModemError, Result, CAN, PROMPT_GRACE, READY_LIMIT,
    REPLY_WAIT, SILENCE_LIMIT,
};
use std::time::Duration;

// 帧类型
const ZRQINIT: u8 = 0;
const ZRINIT: u8 = 1;
const ZACK: u8 = 3;
const ZFILE: u8 = 4;
const ZSKIP: u8 = 5;
const ZNAK: u8 = 6;
const ZABORT: u8 = 7;
const ZFIN: u8 = 8;
const ZRPOS: u8 = 9;
const ZDATA: u8 = 10;
const ZEOF: u8 = 11;
const ZFERR: u8 = 12;
const ZCHALLENGE: u8 = 14;
const ZCAN: u8 = 16;

// 子包结尾
const ZCRCG: u8 = b'i'; // 后面还有子包，不必应答
const ZCRCW: u8 = b'k'; // 本帧结束，要求应答

const ZPAD: u8 = b'*';
const ZDLE: u8 = CAN;
const XON: u8 = 0x11;

// ZRINIT 能力位
const CANFC32: u8 = 0x20;
const ESCCTL: u8 = 0x40;

const MAX_SUBPACKET: usize = 1024;
const MIN_WINDOW: usize = 128;
const MAX_WINDOW: usize = 64 * 1024;
/// 没有任何进展的情况下最多重来几次
const TRIES: u32 = 20;

struct Header {
    kind: u8,
    arg: [u8; 4],
}

impl Header {
    fn pos(&self) -> usize {
        u32::from_le_bytes(self.arg) as usize
    }
}

pub fn send<L: Link>(
    link: &mut L,
    name: &str,
    data: &[u8],
    progress: &mut dyn FnMut(usize),
) -> Result<()> {
    if u32::try_from(data.len()).is_err() {
        return Err(ModemError::Failed("ZMODEM 不支持 4 GB 以上的文件".into()));
    }
    let mut tx = Sender {
        link,
        parser: Parser::default(),
        cans: 0,
        crc32: false,
        escape_all: false,
        sent: 0,
        heard: Duration::ZERO,
        max_window: MAX_WINDOW,
        refused: false,
    };
    let res = tx.transfer(name, data, progress);
    // 收完了，或对端不要这个文件：都得礼貌地结束会话。否则 rz 会一直占着终端催；
    // 也不能改用 CAN 中止，那样 rz 会删掉对端原有的文件。没有回应也不影响结果
    if res.is_ok() || tx.refused {
        let _ = tx.close();
    }
    res
}

struct Sender<'a, L> {
    link: &'a mut L,
    parser: Parser,
    /// 连续收到的 CAN 个数。单个 CAN 是帧头的一部分，五个才是中止
    cans: u32,
    crc32: bool,
    escape_all: bool,
    max_window: usize,
    /// 已发送到的最远处。确认丢失时对端会走在我们前面，凡不超过这里的位置都可信
    sent: usize,
    /// 最近一次听到对端答话（哪怕已损坏）的时刻
    heard: Duration,
    /// 这个文件不传了，但会话还在
    refused: bool,
}

impl<L: Link> Sender<'_, L> {
    fn transfer(&mut self, name: &str, data: &[u8], progress: &mut dyn FnMut(usize)) -> Result<()> {
        self.open()?;
        self.offer(name, data.len())?;
        let mut from = Some(0);
        for _ in 0..TRIES {
            let Some(pos) = from else { return Ok(()) };
            self.send_data(data, pos, progress)?;
            from = self.finish_file(data.len())?; // Some = 对端还缺后面一截
        }
        match from {
            None => Ok(()),
            Some(_) => Err(ModemError::Failed("对端反复要求重发文件末尾".into())),
        }
    }

    /// 等下一个完好的帧头。`None` = 到时仍没有；若对端答过、只是答话在途中损坏，
    /// 它此刻正等着我们，因此安静片刻就提前返回，好尽快重发。
    fn header(&mut self, until: Duration) -> Result<Option<Header>> {
        match self.any_header(until)? {
            Some(h) if h.kind == ZSKIP => {
                self.refused = true;
                Err(ModemError::Peer(
                    "对端拒收该文件（可能已存在同名文件）".into(),
                ))
            }
            h => Ok(h),
        }
    }

    fn any_header(&mut self, until: Duration) -> Result<Option<Header>> {
        loop {
            let mut left = until.saturating_sub(self.link.now());
            if self.parser.garbled {
                left = left.min(Duration::from_secs(2));
            }
            let Some(b) = self.link.recv(left)? else {
                self.parser.garbled = false;
                return Ok(None);
            };
            self.cans = if b == CAN { self.cans + 1 } else { 0 };
            if self.cans >= 5 {
                return Err(peer_aborted());
            }
            let Some(h) = self.parser.push(b) else {
                if self.parser.garbled {
                    self.heard = self.link.now();
                }
                continue;
            };
            self.heard = self.link.now();
            match h.kind {
                ZABORT | ZFERR | ZCAN => return Err(peer_aborted()),
                _ => return Ok(Some(h)),
            }
        }
    }

    fn silent(&self) -> bool {
        self.link.now() - self.heard >= SILENCE_LIMIT
    }

    /// 发出 `wire`，返回等待应答的截止时刻
    fn send(&mut self, wire: &[u8]) -> Result<Duration> {
        self.link.send(wire)?;
        Ok(self.link.now() + REPLY_WAIT + self.link.wire_time(wire.len()) * 2)
    }

    fn open(&mut self) -> Result<()> {
        let end = self.link.now() + READY_LIMIT;
        while self.link.now() < end {
            self.send(&hex_header(ZRQINIT, [0; 4]))?;
            let until = self.link.now() + Duration::from_secs(3);
            while let Some(h) = self.header(until)? {
                match h.kind {
                    ZRINIT => {
                        let [lo, hi, _, caps] = h.arg;
                        self.crc32 = caps & CANFC32 != 0;
                        self.escape_all = caps & ESCCTL != 0;
                        // 非零 = 对端缓冲有限，一帧不能超过它
                        let buffer = usize::from(u16::from_le_bytes([lo, hi]));
                        if buffer > 0 {
                            self.max_window = buffer.clamp(MIN_WINDOW, MAX_WINDOW);
                        }
                        return Ok(());
                    }
                    ZCHALLENGE => {
                        self.send(&hex_header(ZACK, h.arg))?;
                    }
                    _ => {}
                }
            }
        }
        Err(ModemError::Failed(
            "对端没有进入接收状态（1 分钟内未应答）".into(),
        ))
    }

    /// 告知文件名与长度，等对端要求从头发送
    fn offer(&mut self, name: &str, size: usize) -> Result<()> {
        let mut wire = self.bin_header(ZFILE, [0, 0, 0, 1]); // ZF0 = 1：按二进制原样保存
        let info = format!("{name}\0{size}\0");
        self.subpacket(info.as_bytes(), ZCRCW, &mut wire);
        self.heard = self.link.now();
        for _ in 0..TRIES {
            let until = self.send(&wire)?;
            let stale_until = until - REPLY_WAIT + PROMPT_GRACE;
            loop {
                let Some(h) = self.header(until)? else {
                    if self.silent() {
                        return Err(no_response());
                    }
                    break;
                };
                match h.kind {
                    ZRPOS if h.pos() == 0 => return Ok(()),
                    // 续传要求对端已有的部分与本文件一致，而这无从核实
                    ZRPOS => {
                        // 先说明跳过这个文件，对端才会保留已有的部分
                        self.refused = true;
                        self.send(&hex_header(ZSKIP, [0; 4]))?;
                        return Err(ModemError::Peer(format!(
                            "对端要求从第 {} 字节续传，请先删除对端的旧文件再发送",
                            h.pos()
                        )));
                    }
                    ZNAK => break,
                    // 对端可能对先前的多次询问各答一遍，刚发完就收到的不当真
                    ZRINIT if self.link.now() >= stale_until => break,
                    _ => continue,
                }
            }
        }
        Err(ModemError::Failed("对端始终没有接受文件信息".into()))
    }

    /// 从 `pos` 发到文件末尾，直到对端全部确认
    fn send_data(
        &mut self,
        data: &[u8],
        mut pos: usize,
        progress: &mut dyn FnMut(usize),
    ) -> Result<()> {
        let mut acked = pos;
        // 到过的最远处：来回倒退不算进展
        let mut high = pos;
        let mut window = MAX_SUBPACKET.min(self.max_window);
        let mut clean = 0;
        let mut stuck = 0;
        while acked < data.len() {
            let end = data.len().min(pos + window);
            let began = self.link.now();
            let next = self.send_frame(data, pos, end)?;
            if next.is_none() && self.silent() {
                return Err(at_offset(no_response(), acked, data.len()));
            }
            // 没有应答就从已确认处重发
            let next = next.unwrap_or(acked);
            if next == end {
                clean += 1;
                let took = self.link.now() - began;
                if clean >= 2 && took < Duration::from_secs(1) {
                    window = (window * 2).min(self.max_window);
                } else if took > Duration::from_secs(4) {
                    window = (window / 2).max(MIN_WINDOW);
                }
            } else {
                clean = 0;
                window = (window / 2).max(MIN_WINDOW);
            }
            if next > high {
                high = next;
                stuck = 0;
                progress(next);
            } else {
                stuck += 1;
                if stuck >= TRIES {
                    let e = ModemError::Failed("线路错误过多".into());
                    return Err(at_offset(e, acked, data.len()));
                }
            }
            acked = next;
            pos = next;
        }
        Ok(())
    }

    /// 发送一帧。返回对端接下来要的位置；`None` = 没有应答。
    fn send_frame(&mut self, data: &[u8], start: usize, end: usize) -> Result<Option<usize>> {
        self.link
            .send(&self.bin_header(ZDATA, (start as u32).to_le_bytes()))?;
        let mut at = start;
        while at < end {
            let stop = end.min(at + MAX_SUBPACKET);
            let last = stop == end;
            let mut wire = Vec::new();
            self.subpacket(&data[at..stop], if last { ZCRCW } else { ZCRCG }, &mut wire);
            self.link.send(&wire)?;
            at = stop;
            self.sent = self.sent.max(at);
            // 对端中途发现出错就别再往下发了
            if !last {
                let now = self.link.now();
                while let Some(h) = self.header(now)? {
                    if h.kind == ZRPOS && h.pos() <= self.sent {
                        return self.latest_pos(h.pos()).map(Some);
                    }
                }
            }
        }
        let until = self.link.now() + REPLY_WAIT + self.link.wire_time(end - start) * 2;
        while let Some(h) = self.header(until)? {
            match h.kind {
                ZACK if (end..=self.sent).contains(&h.pos()) => return Ok(Some(h.pos())),
                ZRPOS if h.pos() <= self.sent => return self.latest_pos(h.pos()).map(Some),
                ZNAK => return self.latest_pos(start).map(Some),
                _ => {}
            }
        }
        Ok(None)
    }

    /// 出错时对端可能连发几次位置要求，以最后一个为准
    fn latest_pos(&mut self, mut pos: usize) -> Result<usize> {
        let end = self.link.now() + Duration::from_secs(1);
        while self.link.now() < end {
            match self.header(self.link.now() + Duration::from_millis(100))? {
                Some(h) if h.kind == ZRPOS && h.pos() <= self.sent => pos = h.pos(),
                Some(_) => {}
                None => break,
            }
        }
        Ok(pos)
    }

    /// 告知文件结束。`Some(pos)` = 对端仍缺 `pos` 之后的内容。
    fn finish_file(&mut self, size: usize) -> Result<Option<usize>> {
        let wire = self.bin_header(ZEOF, (size as u32).to_le_bytes());
        for _ in 0..TRIES {
            let until = self.send(&wire)?;
            while let Some(h) = self.header(until)? {
                match h.kind {
                    ZRINIT => return Ok(None),
                    ZRPOS if h.pos() < size => return self.latest_pos(h.pos()).map(Some),
                    ZRPOS | ZNAK => break, // 没收到 ZEOF
                    _ => {}
                }
            }
            if self.silent() {
                break;
            }
        }
        Err(no_end())
    }

    fn close(&mut self) -> Result<()> {
        for _ in 0..3 {
            self.send(&hex_header(ZFIN, [0; 4]))?;
            let until = self.link.now() + Duration::from_secs(3);
            while let Some(h) = self.any_header(until)? {
                if h.kind == ZFIN {
                    self.send(b"OO")?;
                    return Ok(());
                }
            }
        }
        Ok(())
    }

    fn bin_header(&self, kind: u8, arg: [u8; 4]) -> Vec<u8> {
        let mut raw = vec![kind];
        raw.extend_from_slice(&arg);
        let mut out = vec![ZPAD, ZDLE, if self.crc32 { b'C' } else { b'A' }];
        self.push_crc(&mut raw, None);
        self.escape(&raw, &mut out);
        out
    }

    fn subpacket(&self, data: &[u8], end: u8, out: &mut Vec<u8>) {
        self.escape(data, out);
        out.extend_from_slice(&[ZDLE, end]);
        let mut raw = data.to_vec();
        self.push_crc(&mut raw, Some(end));
        self.escape(&raw[data.len()..], out);
        if end == ZCRCW {
            out.push(XON);
        }
    }

    /// 追加校验；`end` 参与计算但不写进 `raw`
    fn push_crc(&self, raw: &mut Vec<u8>, end: Option<u8>) {
        let bytes = raw.iter().copied().chain(end);
        if self.crc32 {
            let c = crc32(bytes);
            raw.extend_from_slice(&c.to_le_bytes());
        } else {
            let c = crc16(bytes);
            raw.extend_from_slice(&c.to_be_bytes());
        }
    }

    fn escape(&self, data: &[u8], out: &mut Vec<u8>) {
        for &b in data {
            // 流控字符会被途中的设备吃掉；CR 在 Telnet 类链路上另有含义。最高位是 1 的同样处理
            let special = matches!(b & 0x7f, 0x10 | 0x11 | 0x13 | 0x0d) || b == ZDLE;
            if special || (self.escape_all && b & 0x60 == 0) {
                out.extend_from_slice(&[ZDLE, b ^ 0x40]);
            } else {
                out.push(b);
            }
        }
    }
}

fn hex_header(kind: u8, arg: [u8; 4]) -> Vec<u8> {
    let mut raw = vec![kind];
    raw.extend_from_slice(&arg);
    let crc = crc16(raw.iter().copied());
    raw.extend_from_slice(&crc.to_be_bytes());
    let mut out = vec![ZPAD, ZPAD, ZDLE, b'B'];
    for b in raw {
        out.extend_from_slice(format!("{b:02x}").as_bytes());
    }
    out.extend_from_slice(b"\r\x8a");
    if kind != ZFIN && kind != ZACK {
        out.push(XON);
    }
    out
}

/// 从字节流里找出十六进制帧头（协议规定接收端只发这一种），校验不符的丢弃
#[derive(Default)]
struct Parser {
    /// 已匹配的前缀长度：`*` ZDLE `B` + 14 位十六进制
    seen: usize,
    raw: [u8; 7],
    /// 最近一个帧头已损坏，其后还没有完好的
    garbled: bool,
}

impl Parser {
    fn push(&mut self, b: u8) -> Option<Header> {
        let digit = (b as char).to_digit(16).map(|d| d as u8);
        if self.seen > 0 && b != ZPAD {
            self.garbled = true; // 完整收下时再撤销
        }
        self.seen = match (self.seen, b, digit) {
            (1, ZDLE, _) => 2,
            (2, b'B', _) => 3,
            (n @ 3.., _, Some(d)) => {
                let byte = &mut self.raw[(n - 3) / 2];
                *byte = *byte << 4 | d;
                n + 1
            }
            (_, ZPAD, _) => 1,
            _ => 0,
        };
        if self.seen < 17 {
            return None;
        }
        self.seen = 0;
        let [kind, arg @ .., hi, lo] = self.raw;
        self.garbled = crc16(self.raw[..5].iter().copied()) != u16::from_be_bytes([hi, lo]);
        (!self.garbled).then_some(Header { kind, arg })
    }
}

fn no_end() -> ModemError {
    ModemError::Failed("数据已全部确认，但对端没有确认文件结束，请检查设备是否已写入".into())
}

fn at_offset(e: ModemError, acked: usize, total: usize) -> ModemError {
    match e {
        ModemError::Failed(why) => {
            ModemError::Failed(format!("{why}（对端已确认 {acked}/{total} 字节）"))
        }
        e => e,
    }
}
