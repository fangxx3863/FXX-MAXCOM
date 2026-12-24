//! XMODEM / YMODEM 发送端。
//!
//! 这两个协议的确认不带块号，是全部难点所在：一份迟到或重复的 ACK 会被当成下一块的确认，
//! 之后每一步都早一拍，最后一块坏了也照样「成功」。对策：
//! - 尽量由接收端来催（见 [`super::REPLY_WAIT`]），少造成重复；
//! - 某块发过不止一次，确认后先等线路安静，把多余的确认丢掉；
//! - 快得不合理的确认多半属于上一块，再等等真正的那个。正常的设备也会忽快忽慢（擦完一页之后
//!   就只剩写入），所以查证过一次就记住它能有多快，不再为同样的速度停下来；
//! - 发 EOT 之前总要再听一会儿：此时来的 NAK 说明最后一块其实没收好。

use super::crc::crc16;
use super::{
    no_response, peer_aborted, Link, ModemError, Result, CAN, PROMPT_GRACE, READY_LIMIT,
    REPLY_WAIT, SILENCE_LIMIT,
};
use std::time::Duration;

const SOH: u8 = 0x01;
const STX: u8 = 0x02;
const EOT: u8 = 0x04;
const ACK: u8 = 0x06;
const NAK: u8 = 0x15;
/// 接收端就绪并要求 CRC；多数 bootloader 在数据阶段也用它代替 NAK
const CRC_REQ: u8 = b'C';
const PAD: u8 = 0x1A;

/// EOT 确认后等对端来催的时长：比常见的最长超时（10 秒）略长
const CLOSE_WAIT: Duration = Duration::from_millis(11_000);
/// 比见过的最快确认还快这么多，就值得查证：代价只是每刷新一次记录停一两秒
const FASTER: f64 = 0.8;
/// 同一块最多发几次
const TRIES: u32 = 10;
/// 首块被连续拒绝这么多次后，猜测接收端只认另一种校验方式
const SWITCH_CHECK_AFTER: u32 = 3;
/// 就绪字符之后要有这么久的安静才算数：设备打印的提示文字里也有字母 C
const PROMPT_QUIET: Duration = Duration::from_millis(30);
/// 有的设备催得比这更密，永远等不到安静：连着这么多个相同的就绪字符也算数（提示文字里常见 "CCC"）
const PROMPT_RUN: u32 = 5;
/// 停下来听动静，最多这么久；加上往返时延则不超过 [`PATIENCE`]。很多接收端空等满 1 秒就当作出错：
/// busybox 的 rx 会扔掉刚确认过、还没写盘的那一块；有的总共只容许三次错误
const LISTEN: Duration = Duration::from_millis(700);
const PATIENCE: Duration = Duration::from_millis(850);
/// 一切正常时只听这么久：有的接收端半秒就不耐烦
const LISTEN_CALM: Duration = Duration::from_millis(400);
const PATIENCE_CALM: Duration = Duration::from_millis(450);
/// 早于这个时刻的 'C' 可能是说「刚才那块坏了」，晚于它的只是等得不耐烦
const EARLY: Duration = Duration::from_millis(600);
/// EOT 之后设备又打印了不少东西：可能已在运行新程序，不值得等满 [`CLOSE_WAIT`]
const CLOSE_AFTER_TEXT: Duration = Duration::from_secs(3);
const ECHO: &str =
    "线路把发出的内容原样传了回来，分辨不出对端的应答；若用两线 RS-485 转接器，请在发送时关闭接收";
/// 顶替夹在文字里的 'C'
const TEXT: u8 = b' ';

pub fn send_xmodem<L: Link>(
    link: &mut L,
    data: &[u8],
    progress: &mut dyn FnMut(usize),
) -> Result<()> {
    let mut tx = Sender::new(link);
    tx.handshake()?;
    tx.send_data(data, 128, progress)?;
    tx.send_eot().map(|_| ())
}

pub fn send_ymodem<L: Link>(
    link: &mut L,
    name: &str,
    data: &[u8],
    progress: &mut dyn FnMut(usize),
) -> Result<()> {
    let mut tx = Sender::new(link);
    tx.handshake()?;

    // 块 0：文件名 NUL 十进制长度 NUL
    let mut info = name.as_bytes()[..name.len().min(1000)].to_vec();
    info.push(0);
    info.extend_from_slice(data.len().to_string().as_bytes());
    info.push(0);
    let prompted = tx
        .deliver(Frame::Block(0, &info, 0), &Policy::FIRST)?
        .prompted;
    if !prompted {
        // 就绪信号丢了也照发数据：收不到它的接收端自会催
        tx.wait_prompt(Duration::from_secs(12))?;
    }

    // 1K 块配校验和的组合没有规范，对方只会校验和时退回 128。
    // 线速很低时也用短块：ST 的例程要求整块在 1 秒（有的 0.5 秒）内收完
    let quick = tx.link.wire_time(1029) < Duration::from_millis(450);
    let block = if tx.crc && quick { 1024 } else { 128 };
    tx.send_data(data, block, progress)?;
    let prompted = tx.send_eot()?;

    // 至此文件已完整送达。空的块 0 只是告诉对端「没有下一个文件了」，而不少 bootloader
    // 收到 EOT 就直接跳转应用，所以这一步没有回应不算失败；对端明确中止则算。
    match tx.close_batch(prompted) {
        Err(e @ ModemError::Peer(_)) => Err(e),
        _ => Ok(()),
    }
}

#[derive(Clone, Copy)]
enum Frame<'a> {
    /// 块号、内容、填充字节
    Block(u8, &'a [u8], u8),
    Eot,
}

impl Frame<'_> {
    fn encode(&self, crc: bool) -> Vec<u8> {
        let Frame::Block(num, body, pad) = *self else {
            return vec![EOT];
        };
        let (kind, size) = if body.len() <= 128 {
            (SOH, 128)
        } else {
            (STX, 1024)
        };
        let mut out = vec![kind, num, !num];
        out.extend_from_slice(body);
        out.resize(3 + size, pad);
        if crc {
            let sum = crc16(out[3..].iter().copied());
            out.extend_from_slice(&sum.to_be_bytes());
        } else {
            out.push(out[3..].iter().fold(0, |a, &b| a.wrapping_add(b)));
        }
        out
    }
}

struct Policy {
    /// 本次会话的第一块：校验方式尚可协商，对端可能还在周期性地催
    first: bool,
    tries: u32,
    wait: Duration,
    /// 这一块已被确认过，只是对端又催了一次
    acked: bool,
    /// 确认得太快就查证一番。只对数据块：别的帧之前刚听过一阵，线路是安静的
    wary: bool,
}

impl Policy {
    const NORMAL: Self = Self {
        first: false,
        tries: TRIES,
        wait: REPLY_WAIT,
        acked: false,
        wary: true,
    };
    /// 不少 bootloader 收到文件信息或首块后才擦除 Flash，十几秒后才应答
    const ERASING: Self = Self {
        wait: Duration::from_secs(30),
        ..Self::NORMAL
    };
    const FIRST: Self = Self {
        first: true,
        wary: false,
        ..Self::ERASING
    };
    const LAST_AGAIN: Self = Self {
        tries: 3,
        acked: true,
        ..Self::NORMAL
    };
    const EOT: Self = Self {
        wary: false,
        ..Self::NORMAL
    };
    const CLOSING: Self = Self {
        wary: false,
        tries: 3,
        wait: Duration::from_secs(3),
        ..Self::NORMAL
    };
}

enum Reply {
    Ack,
    /// 要求重发；附带是哪个字节、何时听到
    Again(u8, Duration),
    /// 拒收之后不到一帧的工夫又确认：说的不会是同一帧。多半是坏块里的残渣恰好像个 EOT，
    /// 对端以为文件到此为止
    Glued,
    Silence,
}

/// 对一个快得可疑的确认查证的结果
enum Doubt {
    /// 没有别的应答：它是真的
    Genuine,
    /// 真正的确认这才到
    Another,
    Again(u8, Duration),
}

#[derive(Default)]
struct Delivered {
    /// 确认之后又收到了就绪信号
    prompted: bool,
    /// 确认之后已经听过一阵，没有别的动静
    settled: bool,
}

struct Sender<'a, L> {
    link: &'a mut L,
    crc: bool,
    /// 连续收到的 CAN 个数：单个可能是噪声，两个才是中止
    cans: u32,
    /// 见过的最长应答时延，用来估计「迟到的应答最晚什么时候到」
    latency: Option<Duration>,
    /// 最近一次应答时延，往返时延不会比它更长
    round_trip: Duration,
    /// 见过的最快确认：(帧长, 从开始发送到确认的时间)
    fastest: Option<(usize, Duration)>,
    /// 上一项由几次确认得来
    samples: u32,
    /// 链路声称的速率当真：确认不可能早于整块发完。USB 虚拟串口并不理会波特率
    paced: bool,
    /// 对端可能已经以为文件到此为止（见 [`Reply::Glued`]）。此后它的 NAK 说的是「不认识这块」，
    /// 而不是「这块已经有了」
    ended: bool,
    /// 出过差错：补发过，或听到过多余的应答。从此才可能有迟到的 ACK 混进来，才值得怀疑；
    /// 一切正常时停下来查证，反而会惊动等得不耐烦的接收端
    disturbed: bool,
    /// 最近听到的字节是何时到的、其中最近一个「文字」是何时到的
    heard_at: Duration,
    text_at: Option<Duration>,
    /// 多看了一眼、还没用掉的字节及其到达时间
    ahead: Option<(u8, Duration)>,
}

impl<'a, L: Link> Sender<'a, L> {
    fn new(link: &'a mut L) -> Self {
        Self {
            link,
            crc: true,
            cans: 0,
            latency: None,
            round_trip: Duration::ZERO,
            fastest: None,
            samples: 0,
            paced: true,
            ended: false,
            disturbed: false,
            heard_at: Duration::ZERO,
            text_at: None,
            ahead: None,
        }
    }

    fn pull(&mut self, until: Duration) -> Result<Option<(u8, Duration)>> {
        if let Some((_, at)) = self.ahead {
            return Ok(self.ahead.take_if(|_| at <= until));
        }
        let got = self.link.recv(until.saturating_sub(self.link.now()))?;
        Ok(got.map(|b| (b, self.link.now())))
    }

    /// 不晚于 `until` 到达的下一个字节，到达时间记在 `heard_at`。
    ///
    /// 设备常在同一个串口上打印文字（"CRC OK"）：夹在文字里的 'C' 不是在催，换成 [`TEXT`]。
    fn next(&mut self, until: Duration) -> Result<Option<u8>> {
        let Some((mut b, at)) = self.pull(until)? else {
            return Ok(None);
        };
        if b == CRC_REQ {
            let after = |t| at.saturating_sub(t) < PROMPT_QUIET;
            if self.text_at.is_some_and(after) {
                b = TEXT;
            } else {
                // 链路就此断开则留给下一次去发现
                self.ahead = or_gone(self.pull(at + PROMPT_QUIET))?;
                if self.ahead.is_some_and(|(next, _)| is_text(next)) {
                    b = TEXT;
                }
            }
        }
        self.heard_at = at;
        if is_text(b) {
            self.text_at = Some(at);
        }
        let got = Some(b);
        match got {
            Some(CAN) => {
                self.cans += 1;
                if self.cans >= 2 {
                    return Err(peer_aborted());
                }
            }
            Some(_) => self.cans = 0,
            None => {}
        }
        Ok(got)
    }

    /// 等接收端就绪，由它决定校验方式
    fn handshake(&mut self) -> Result<()> {
        match self.wait_prompt(READY_LIMIT)? {
            Some(b) => {
                self.crc = b == CRC_REQ;
                Ok(())
            }
            None => Err(ModemError::Failed(
                "对端没有进入接收状态（1 分钟内未发来就绪信号）".into(),
            )),
        }
    }

    fn wait_prompt(&mut self, limit: Duration) -> Result<Option<u8>> {
        let end = self.link.now() + limit;
        let mut got = None;
        let mut run = 0;
        loop {
            // 上一个就绪字符之后要安静一会儿才算数
            let until = got.map_or(end, |_| end.min(self.heard_at + PROMPT_QUIET));
            match self.next(until)? {
                Some(b) if b == CRC_REQ || b == NAK => {
                    run = if got == Some(b) { run + 1 } else { 1 };
                    got = Some(b);
                }
                Some(_) => got = None,
                None => return Ok(got),
            }
            if got.is_some() && (run >= PROMPT_RUN || self.link.now() >= end) {
                return Ok(got);
            }
        }
    }

    fn send_data(
        &mut self,
        data: &[u8],
        block: usize,
        progress: &mut dyn FnMut(usize),
    ) -> Result<()> {
        // 块号从 1 起，到 255 后回绕
        let mut num = 1u8;
        let mut acked = 0;
        for chunk in data.chunks(block) {
            let policy = match acked {
                _ if self.latency.is_none() => Policy::FIRST,
                0 => Policy::ERASING,
                _ => Policy::NORMAL,
            };
            let done = self
                .deliver(Frame::Block(num, chunk, PAD), &policy)
                .map_err(|e| at_offset(e, acked, data.len()))?;
            acked += chunk.len();
            // 刚查证过就不必再听：加起来超过 3 秒，对端会等得不耐烦（见 LISTEN）
            if acked == data.len() && !done.settled {
                self.confirm_last(Frame::Block(num, chunk, PAD), done.prompted)?;
            }
            progress(acked);
            num = num.wrapping_add(1);
        }
        Ok(())
    }

    /// 最后一块的确认可能是前面迟到的，也可能是噪声。再听一会儿：对端回 NAK 就补发。
    ///
    /// - 只补一次：有的接收端一空闲就周期性地发 NAK。
    /// - 'C' 更含糊：空闲超时（短的半秒）和坏块都可能发它，所以只认来得早的；
    ///   若此前一切正常，补发又不被接受，那就是前一种（紧跟着确认就来的除外：没有这么短的超时）。
    ///
    /// `prompted`：补发并得到确认之后，紧接着又被催过了，不必再听。
    fn confirm_last(&mut self, frame: Frame, prompted: bool) -> Result<()> {
        let began = self.link.now();
        let disturbed = self.disturbed;
        let heard = if prompted {
            Some((CRC_REQ, began))
        } else {
            self.settle(self.listen(1029), true)?
        };
        match heard {
            Some((NAK, _)) => self.deliver(frame, &Policy::NORMAL).map(|_| ()),
            Some((CRC_REQ, at)) if at.saturating_sub(began) < EARLY => {
                let idle = at.saturating_sub(began) >= PROMPT_QUIET;
                match self.deliver(frame, &Policy::LAST_AGAIN) {
                    Err(ModemError::Failed(_)) if idle && !disturbed => Ok(()),
                    r => r.map(|_| ()),
                }
            }
            _ => Ok(()),
        }
    }

    fn send_eot(&mut self) -> Result<bool> {
        self.deliver(Frame::Eot, &Policy::EOT)
            .map(|d| d.prompted)
            .map_err(|e| match e {
                ModemError::Failed(why) => ModemError::Failed(format!(
                    "数据已全部确认，但对端没有确认传输结束（{why}），请检查设备是否已写入"
                )),
                e => e,
            })
    }

    /// 告诉对端没有下一个文件了。
    ///
    /// 要等它来催：ST 的例程确认 EOT 之后并不马上发 'C'，而是空等一个超时（新版 5 秒，
    /// 也有改成 10 秒的）；没等到就走，它便一直停在接收状态，不去启动刚写好的程序。
    /// 已经跳转到应用的设备不会再催，但多半会打印启动信息，看到就少等一会儿。
    fn close_batch(&mut self, prompted: bool) -> Result<()> {
        let began = self.link.now();
        let mut end = began + CLOSE_WAIT;
        let mut other = 0;
        let mut prompted = prompted;
        while !prompted {
            let got = match self.next(end) {
                // 应用已经在输出，里面的两个 0x18 不是中止
                Err(ModemError::Peer(_)) if other > 0 => return Ok(()),
                got => got?,
            };
            match got {
                // 设备说完「收到了」之类的话再催的也有，只看它是否单独出现
                Some(CRC_REQ) => prompted = true,
                Some(NAK) if other == 0 => prompted = true,
                Some(ACK | NAK | CAN) => {}
                Some(_) => {
                    other += 1;
                    if other >= 8 {
                        end = end.min(began + CLOSE_AFTER_TEXT);
                    }
                }
                None => return Ok(()),
            }
        }
        self.deliver(Frame::Block(0, &[], 0), &Policy::CLOSING)?;
        Ok(())
    }

    /// 发出一帧直到被确认
    fn deliver(&mut self, frame: Frame, policy: &Policy) -> Result<Delivered> {
        let mut heard = self.link.now();
        let mut refused = 0;
        let mut rechecked = false;
        // 此帧被确认过（哪怕存疑）、被 'C' 催过、催过之后又被 NAK 了几次
        let mut acked = policy.acked;
        let mut asked = policy.acked;
        let mut dup_naks = 0;
        // 查证期间听到的那个快速确认；若后来证明它是真的，就按它的速度来
        let mut quick = None;
        let mut settled = false;
        self.drain()?;
        for attempt in 0..policy.tries {
            self.disturbed |= attempt > 0;
            let wire = frame.encode(self.crc);
            let began = self.link.now();
            self.link.send(&wire)?;
            let sent = self.link.now();
            let mut reply = self.reply(&wire, policy)?;
            let answered = self.heard_at;
            if matches!(reply, Reply::Ack) {
                let took = answered.saturating_sub(began);
                self.round_trip = answered.saturating_sub(sent + self.link.wire_time(wire.len()));
                if policy.first {
                    self.paced &= !self.too_early(wire.len(), took);
                } else if policy.wary && !self.disturbed {
                    self.trust(wire.len(), took);
                } else if policy.wary && self.too_fast(wire.len(), took) {
                    acked = true;
                    match self.second_opinion(wire.len())? {
                        Doubt::Genuine => {
                            settled = true;
                            self.trust(wire.len(), took);
                        }
                        Doubt::Another => {}
                        Doubt::Again(b, at) => {
                            quick = Some(took);
                            reply = Reply::Again(b, at);
                        }
                    }
                } else {
                    self.note_speed(wire.len(), took);
                }
            }
            match reply {
                Reply::Ack => {
                    if let Some(took) = quick {
                        // 补发也被确认：说不准当初那个是真是假，信一半
                        self.trust(wire.len(), took.max(self.usual(wire.len()) / 2));
                    }
                    if attempt == 0 {
                        self.latency = Some(self.latency.unwrap_or_default().max(self.round_trip));
                        return Ok(Delivered {
                            settled,
                            ..Default::default()
                        });
                    }
                    self.latency.get_or_insert(Duration::from_secs(1));
                    // 确认 EOT 之后的 'C' 就是在等下一个文件，不必再听
                    let hasty = matches!(frame, Frame::Eot);
                    let after = if settled {
                        None
                    } else {
                        or_gone(self.settle(Duration::from_millis(200), hasty))?
                    };
                    let data = matches!(frame, Frame::Block(..)) && !policy.first;
                    if data && !rechecked && matches!(after, Some((NAK, _))) {
                        // 确认之后又来了 NAK：不知哪个作数，再发一次总没错。
                        // 只此一次，免得和周期性发 NAK 的接收端没完没了
                        rechecked = true;
                        continue;
                    }
                    return Ok(Delivered {
                        prompted: after.is_some(),
                        settled: after.is_none(),
                    });
                }
                Reply::Glued => {
                    heard = self.link.now();
                    self.ended = true;
                }
                Reply::Again(b, at) => {
                    heard = self.link.now();
                    refused += 1;
                    if b == CRC_REQ {
                        asked = true;
                        dup_naks = 0;
                    } else if asked && self.at_once(sent, wire.len(), at) {
                        dup_naks += 1;
                    }
                    // ST 的例程用 'C' 催坏块与超时，用 NAK 拒收重复的块：催过之后补发，
                    // 却立刻得到 NAK，就是说这块它早已收下
                    let block = matches!(frame, Frame::Block(..));
                    if block && !self.ended && (dup_naks >= 2 || dup_naks == 1 && acked) {
                        if let Some(took) = quick {
                            self.trust(wire.len(), took);
                        }
                        self.latency.get_or_insert(Duration::from_secs(1));
                        let after = self.settle(Duration::from_millis(200), true)?;
                        let prompted = after.is_some_and(|(b, _)| b == CRC_REQ);
                        return Ok(Delivered {
                            prompted,
                            ..Default::default()
                        });
                    }
                    if policy.first && self.latency.is_none() {
                        if b == CRC_REQ {
                            self.crc = true;
                        } else if refused % SWITCH_CHECK_AFTER == 0 {
                            self.crc = !self.crc;
                        }
                    }
                }
                Reply::Silence => {
                    if self.link.now() - heard >= SILENCE_LIMIT {
                        return Err(no_response());
                    }
                }
            }
        }
        Err(ModemError::Failed(format!(
            "连续 {} 次发送未被对端接受",
            policy.tries
        )))
    }

    /// 丢掉与下一帧无关的残留应答。线路噪声会让一个确认变成两个，后一个紧跟着就到，
    /// 所以多听三个字节的工夫；速率不明时听往返时间的二十分之一，不至于拖慢本来很快的链路
    fn drain(&mut self) -> Result<()> {
        let three = self.link.wire_time(3);
        let gap = if self.paced && !three.is_zero() {
            three
        } else {
            let longest = Duration::from_millis(2);
            self.fastest
                .map_or(longest, |_| (self.usual(1029) / 20).min(longest))
        };
        let until = self.link.now() + gap;
        let mut asked = false;
        while let Some(b) = self.next(until)? {
            asked |= matches!(b, NAK | CRC_REQ);
            self.ended |= asked && b == ACK;
            self.disturbed |= matches!(b, NAK | ACK);
        }
        Ok(())
    }

    /// 按声称的速率，这一帧此刻还没发完
    fn too_early(&self, len: usize, took: Duration) -> bool {
        took < self.link.wire_time(len).mul_f64(0.8)
    }

    /// 此帧多半不会早于这个时间被确认（由见过的最快一次推算）
    fn usual(&self, len: usize) -> Duration {
        self.fastest.map_or(Duration::ZERO, |(l, t)| {
            t.mul_f64((len as f64 / l as f64).min(1.0))
        })
    }

    /// 快得不像是给这一帧的确认
    fn too_fast(&self, len: usize, took: Duration) -> bool {
        if self.paced && !self.link.wire_time(len).is_zero() {
            self.too_early(len, took)
        } else {
            took + Duration::from_millis(5) < self.usual(len).mul_f64(FASTER)
        }
    }

    fn note_speed(&mut self, len: usize, took: Duration) {
        self.samples += 1;
        match &mut self.fastest {
            Some((l, t)) if *l == len => *t = took.min(*t),
            f => *f = Some((len, took)),
        }
    }

    /// 这么快也是真的，往后不必再疑
    fn trust(&mut self, len: usize, took: Duration) {
        self.paced &= !self.too_early(len, took);
        self.note_speed(len, took);
    }

    /// `at` 听到的应答紧跟在帧尾之后，而不是对端等了一阵才催的
    fn at_once(&self, sent: Duration, len: usize, at: Duration) -> bool {
        let latency = self.latency.unwrap_or_default().min(LISTEN * 2);
        at.saturating_sub(sent)
            < Duration::from_millis(500) + self.link.wire_time(len) * 2 + latency
    }

    /// 停下来听多久。`len` 是等着听其下文的那一帧
    fn listen(&self, len: usize) -> Duration {
        let slow = self.usual(len);
        if self.disturbed && slow > PATIENCE && self.samples >= 3 {
            // 不知速率的慢线（而不是头一两块擦得慢）：刚才若是迟到的确认，真正的那个要到这时才来
            return slow.mul_f64(1.2).min(LISTEN * 2);
        }
        let (patience, most) = if self.disturbed {
            (PATIENCE, LISTEN)
        } else {
            (PATIENCE_CALM, LISTEN_CALM)
        };
        patience
            .saturating_sub(self.round_trip)
            .clamp(Duration::from_millis(100), most)
    }

    /// 刚才的确认可疑：再听一会儿。
    /// 链路就此断开也当它是真的：不少设备确认 EOT 后立刻重启。（若还有数据要发，下一次发送自会报错。）
    fn second_opinion(&mut self, len: usize) -> Result<Doubt> {
        let began = self.link.now();
        let until = began + self.listen(len);
        while let Some(b) = or_gone(self.next(until))? {
            let at = self.heard_at;
            match b {
                ACK => return Ok(Doubt::Another),
                // 确认之后空等到超时：它已经在等下一块了
                CRC_REQ if at.saturating_sub(began) >= EARLY => break,
                NAK | CRC_REQ => return Ok(Doubt::Again(b, at)),
                _ => {}
            }
        }
        Ok(Doubt::Genuine)
    }

    fn reply(&mut self, wire: &[u8], policy: &Policy) -> Result<Reply> {
        let len = wire.len();
        let sent = self.link.now();
        let on_wire = self.link.wire_time(len) * 2;
        let end = sent + policy.wait + on_wire;
        let stale_until = sent + PROMPT_GRACE + on_wire;
        // 接收端开始收数据之前周期性发出的字符：刚发完就收到的第一个不当真
        let prompt = if self.crc { CRC_REQ } else { NAK };
        let mut doubted = false;
        let mut asked_at = None;
        let mut echoed = 0;
        loop {
            let Some(b) = self.next(end)? else {
                return Ok(Reply::Silence);
            };
            if policy.first {
                // 首块的块头原样回来了：再往下，回声里的 0x06、0x15 都会被当成应答
                echoed = if b == wire[echoed] { echoed + 1 } else { 0 };
                if echoed == 3 {
                    return Err(ModemError::Failed(ECHO.into()));
                }
            }
            match b {
                ACK => return Ok(self.weigh(sent, asked_at, len, policy)),
                NAK | CRC_REQ => {
                    let at = self.heard_at;
                    asked_at = Some(at);
                    let may_be_stale = b == prompt && (b == CRC_REQ || policy.first);
                    if may_be_stale && !doubted && at < stale_until {
                        doubted = true;
                        continue;
                    }
                    // 校验和模式下只有首块可能被要求改用 CRC
                    if b == CRC_REQ && !self.crc && !policy.first {
                        continue;
                    }
                    // 确认可能紧跟在后面；顺便让成串的 NAK 收完
                    let until = at + Duration::from_millis(300);
                    let mut last = at;
                    while self.link.now() < until {
                        match self.next(self.link.now() + Duration::from_millis(100))? {
                            Some(ACK) => return Ok(self.weigh(sent, Some(last), len, policy)),
                            Some(NAK | CRC_REQ) => last = self.heard_at,
                            Some(_) => {}
                            None => break,
                        }
                    }
                    return Ok(Reply::Again(b, at));
                }
                _ => {} // 噪声，或设备打印的文字
            }
        }
    }

    /// 听到了确认，而此前（`asked`）刚被催过：两者之间容得下一整块吗？
    fn weigh(&self, sent: Duration, asked: Option<Duration>, len: usize, policy: &Policy) -> Reply {
        let Some(asked) = asked.filter(|_| policy.wary) else {
            return Reply::Ack;
        };
        let now = self.heard_at;
        let usual = self.usual(len);
        let least = if self.paced && !self.link.wire_time(len).is_zero() {
            self.link.wire_time(len).mul_f64(0.8)
        } else if asked.saturating_sub(sent) < usual.mul_f64(FASTER)
            && now.saturating_sub(sent) >= usual.mul_f64(FASTER)
        {
            // 催得太早，这一帧还没到它那里；而确认不早不晚：是空等超时的催促与这一帧在途中错过了
            Duration::ZERO
        } else {
            // 没有可信的速率，取往返时间的一小部分
            usual / 20
        };
        // 至少认出同一瞬间到的
        if now - asked < least.max(Duration::from_millis(2)) {
            Reply::Glued
        } else {
            Reply::Ack
        }
    }

    /// 等线路安静下来（至少 `min`），丢弃多余的应答。返回此后最先听到的催促（就绪 / 重发）及其时刻，NAK 优先。
    ///
    /// `hasty`：听到 'C' 就返回。用空转计数当超时的 bootloader 0.1 秒催一次，催满 6 次便放弃。
    fn settle(&mut self, min: Duration, hasty: bool) -> Result<Option<(u8, Duration)>> {
        let most = self.listen(1029).max(min);
        let quiet = (self.latency.unwrap_or_default() * 2).clamp(min, most);
        let mut until = self.link.now() + quiet;
        let limit = until + quiet * 3;
        let mut prompted = None;
        while let Some(b) = self.next(until)? {
            match b {
                ACK => {
                    self.ended |= prompted.is_some();
                    prompted = None;
                }
                NAK => prompted = Some((b, self.heard_at)),
                CRC_REQ => {
                    prompted.get_or_insert((b, self.heard_at));
                    if hasty {
                        break;
                    }
                }
                _ => {}
            }
            // 只有应答才说明后面可能还有；周期性的 'C' 与设备打印的文字不必等
            if b == ACK || b == NAK {
                until = limit.min(self.link.now() + quiet);
            }
        }
        Ok(prompted)
    }
}

fn at_offset(e: ModemError, acked: usize, total: usize) -> ModemError {
    match e {
        ModemError::Failed(why) => {
            ModemError::Failed(format!("{why}（对端已确认 {acked}/{total} 字节）"))
        }
        e => e,
    }
}

/// 与协议无关的字节：设备打印的文字，或噪声
fn is_text(b: u8) -> bool {
    !matches!(b, ACK | NAK | CAN | CRC_REQ)
}

/// 链路断开等同于「再没有别的应答」。仅用于已经收到确认之后
fn or_gone<T>(r: Result<Option<T>>) -> Result<Option<T>> {
    match r {
        Err(ModemError::Link(_)) => Ok(None),
        r => r,
    }
}
