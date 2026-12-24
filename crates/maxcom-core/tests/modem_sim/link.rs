//! 虚拟时间里的串行链路：速率、时延、发送缓冲、噪声都可调；对端是事件驱动的接收端模型。
//! 一次几分钟的慢速传输在这里只需几毫秒，因此可以用大量随机种子去撞。

use maxcom_core::modem::{Link, ModemError};
use std::collections::VecDeque;
use std::time::Duration;

/// 微秒
pub type Us = u64;
pub const MS: Us = 1_000;
pub const SEC: Us = 1_000_000;

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        // splitmix64
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        (0..n).map(|_| self.next() as u8).collect()
    }
}

/// 对端：收到字节或到了自己定的时刻就做出反应，应答写进 `out`（延时，字节）
pub trait Peer {
    fn byte(&mut self, now: Us, b: u8, out: &mut Vec<(Us, u8)>);
    fn wake_at(&self) -> Option<Us>;
    fn wake(&mut self, now: Us, out: &mut Vec<(Us, u8)>);
}

#[derive(Clone, Copy, Debug)]
pub struct Line {
    pub bytes_per_sec: u64,
    pub latency: Us,
    /// 本机发送缓冲：装得下就立刻返回
    pub buffer: usize,
    /// 每字节出错概率的倒数，0 = 无噪声。出错时在改值 / 丢失 / 重复 / 插入里随机选一种
    pub noise_out: u64,
    pub noise_in: u64,
    /// 告诉发送端的速率：真实串口等于线速；网络为 0（未知）；USB 虚拟串口则可能毫不相干
    pub declared: u64,
}

impl Line {
    pub const CLEAN: Line = Line {
        bytes_per_sec: 11_520,
        latency: MS,
        buffer: 4096,
        noise_out: 0,
        noise_in: 0,
        declared: 11_520,
    };
}

pub struct Sim<P> {
    pub peer: P,
    pub now: Us,
    pub line: Line,
    pub cancel_at: Option<Us>,
    rng: Rng,
    out: VecDeque<(Us, u8)>,
    back: VecDeque<(Us, u8)>,
    out_free: Us,
    back_free: Us,
}

impl<P: Peer> Sim<P> {
    pub fn new(peer: P, line: Line, seed: u64) -> Self {
        Self {
            peer,
            now: 0,
            line,
            cancel_at: None,
            rng: Rng(seed),
            out: VecDeque::new(),
            back: VecDeque::new(),
            out_free: 0,
            back_free: 0,
        }
    }

    fn garble(rng: &mut Rng, one_in: u64, b: u8) -> Vec<u8> {
        if one_in == 0 || rng.below(one_in) != 0 {
            return vec![b];
        }
        match rng.below(4) {
            0 => vec![b ^ (1 << rng.below(8))],
            1 => vec![],
            2 => vec![b, b],
            _ => vec![rng.next() as u8, b],
        }
    }

    fn reply(&mut self, bytes: Vec<(Us, u8)>) {
        for (delay, b) in bytes {
            for b in Self::garble(&mut self.rng, self.line.noise_in, b) {
                let start = self.back_free.max(self.now + delay);
                self.back_free = start + SEC / self.line.bytes_per_sec;
                self.back.push_back((self.back_free + self.line.latency, b));
            }
        }
    }

    /// 处理下一个不晚于 `limit` 的对端事件；没有则把时钟拨到 `limit`
    fn step(&mut self, limit: Us) -> bool {
        let arrive = self.out.front().map(|e| e.0);
        let wake = self.peer.wake_at().map(|t| t.max(self.now));
        let mut out = Vec::new();
        match (arrive, wake) {
            (Some(a), w) if a <= limit && w.is_none_or(|w| a <= w) => {
                self.now = self.now.max(a);
                let b = self.out.pop_front().unwrap().1;
                self.peer.byte(self.now, b, &mut out);
            }
            (_, Some(w)) if w <= limit => {
                self.now = w;
                self.peer.wake(w, &mut out);
            }
            _ => {
                self.now = self.now.max(limit);
                return false;
            }
        }
        self.reply(out);
        true
    }

    /// 发送端结束后，让在途数据与对端的计时器走完
    pub fn drain(&mut self) {
        let end = self.now + 30 * SEC;
        while self.step(end) {}
    }
}

impl<P: Peer> Link for Sim<P> {
    fn send(&mut self, data: &[u8]) -> Result<(), ModemError> {
        for &b in data {
            // 装不下就等线路腾出位置
            let queued = self.line.buffer as Us * SEC / self.line.bytes_per_sec;
            let room_at = self.out_free.saturating_sub(queued);
            while self.now < room_at {
                self.step(room_at);
            }
            for b in Self::garble(&mut self.rng, self.line.noise_out, b) {
                self.out_free = self.out_free.max(self.now) + SEC / self.line.bytes_per_sec;
                self.out.push_back((self.out_free + self.line.latency, b));
            }
        }
        Ok(())
    }

    fn recv(&mut self, wait: Duration) -> Result<Option<u8>, ModemError> {
        let end = self.now + wait.as_micros() as Us;
        loop {
            if self.cancel_at.is_some_and(|t| self.now >= t) {
                return Err(ModemError::Cancelled);
            }
            let ready = self.back.front().map(|e| e.0);
            if ready.is_some_and(|t| t <= self.now) {
                return Ok(self.back.pop_front().map(|e| e.1));
            }
            let limit = [ready, self.cancel_at]
                .into_iter()
                .flatten()
                .fold(end, Us::min);
            if !self.step(limit) && self.now >= end && ready.is_none_or(|t| t > end) {
                return Ok(None);
            }
        }
    }

    fn now(&self) -> Duration {
        Duration::from_micros(self.now)
    }

    fn wire_time(&self, bytes: usize) -> Duration {
        Duration::from_micros(
            (bytes as u64 * SEC)
                .checked_div(self.line.declared)
                .unwrap_or(0),
        )
    }
}
