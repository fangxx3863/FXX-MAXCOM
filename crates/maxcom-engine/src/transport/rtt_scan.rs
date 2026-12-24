//! 在目标内存里找 RTT 控制块并判断真伪（纯逻辑，内存读取由调用方注入）。
//!
//! 不用 probe-rs 自带的扫描：它每个 RAM 区域只取第一处 "SEGGER RTT"。复位不清 SRAM，
//! 上一版固件的控制块、甚至一段同名文本都可能排在前面，于是要么连不上，要么显示旧日志。

use std::collections::VecDeque;
use std::io;
use std::ops::Range;

pub(super) const ID: [u8; 16] = *b"SEGGER RTT\0\0\0\0\0\0";
/// 每次读取的字节数：慢速探针上约几十毫秒，两次读取之间可以取消
const CHUNK: u64 = 2048;
/// 控制块头：ID + 两个通道数
pub(super) const HEADER: usize = 24;
/// 正常固件只有个位数的通道
const MAX_CHANNELS: u32 = 64;

/// 逐块扫描，可随时停下、跨调用继续
pub(super) struct Scanner {
    ranges: VecDeque<Range<u64>>,
    /// 上一块末尾，用来识别跨块的 ID
    tail: Vec<u8>,
    hits: Vec<u64>,
}

impl Scanner {
    pub fn new(ranges: Vec<Range<u64>>) -> Self {
        Self {
            ranges: ranges.into(),
            tail: Vec::new(),
            hits: Vec::new(),
        }
    }

    /// 读一块；`Ok(true)` = 已全部扫完。读取失败时位置不变，可重试或 [`Self::skip_range`]
    pub fn step(
        &mut self,
        read: impl FnOnce(u64, &mut [u8]) -> io::Result<()>,
    ) -> io::Result<bool> {
        let Some(r) = self.ranges.front_mut() else {
            return Ok(true);
        };
        let len = CHUNK.min(r.end.saturating_sub(r.start)) as usize;
        let mut buf = std::mem::take(&mut self.tail);
        let keep = buf.len();
        buf.resize(keep + len, 0);
        if let Err(e) = read(r.start, &mut buf[keep..]) {
            buf.truncate(keep);
            self.tail = buf;
            return Err(e);
        }
        let base = r.start - keep as u64;
        for (i, w) in buf.windows(ID.len()).enumerate() {
            let at = base + i as u64;
            // 控制块由 32 位字组成，不对齐的只可能是文本
            if w == ID && at.is_multiple_of(4) && !self.hits.contains(&at) {
                self.hits.push(at);
            }
        }
        r.start += len as u64;
        if r.start >= r.end {
            self.ranges.pop_front();
        } else {
            self.tail = buf.split_off(buf.len().saturating_sub(ID.len() - 1));
        }
        Ok(self.ranges.is_empty())
    }

    /// 当前区域读不了（芯片型号选大了，或该区域断电）：跳到下一个
    pub fn skip_range(&mut self) {
        self.ranges.pop_front();
        self.tail.clear();
    }

    pub fn into_hits(self) -> Vec<u64> {
        self.hits
    }
}

/// 一个通道描述符
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Desc {
    pub buf: u64,
    pub size: u32,
    pub wr: u32,
    pub rd: u32,
}

impl Desc {
    /// 描述符长度（指针为 32 / 64 位）
    pub fn len(wide: bool) -> usize {
        if wide {
            32
        } else {
            24
        }
    }

    pub fn parse(b: &[u8], wide: bool) -> Option<Self> {
        let u = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
        let (buf, rest) = if wide {
            (u64::from(u(8)?) | u64::from(u(12)?) << 32, 16)
        } else {
            (u(4)?.into(), 8)
        };
        Some(Self {
            buf,
            size: u(rest)?,
            wr: u(rest + 4)?,
            rd: u(rest + 8)?,
        })
    }

    /// 缓冲区里还没被取走的字节数
    fn pending(&self) -> u32 {
        match self.wr >= self.rd {
            true => self.wr - self.rd,
            false => self.size - self.rd + self.wr,
        }
    }

    fn sane(&self, in_ram: impl Fn(Range<u64>) -> bool) -> bool {
        self.wr < self.size
            && self.rd < self.size
            && self
                .buf
                .checked_add(self.size.into())
                .is_some_and(|end| in_ram(self.buf..end))
    }
}

/// 控制块头里的通道数；`None` = 不是控制块
pub(super) fn channel_counts(header: &[u8]) -> Option<(usize, usize)> {
    let n = |at: usize| Some(u32::from_le_bytes(header.get(at..at + 4)?.try_into().ok()?));
    let (up, down) = (n(16)?, n(20)?);
    (header.starts_with(&ID) && (1..=MAX_CHANNELS).contains(&up) && down <= MAX_CHANNELS)
        .then_some((up as usize, down as usize))
}

/// 通过检查的控制块
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Candidate {
    pub addr: u64,
    /// 所用 up 通道的描述符；未配置则为 `None`
    pub up: Option<Desc>,
    /// 全部已配置的 up 通道号（报错用）
    pub up_ids: Vec<usize>,
    /// 观察期间写偏移变过：目标正在往里写
    pub moving: bool,
}

/// 检查一处命中。`descs` 是紧跟在头后面的全部通道描述符。
/// 已配置的通道必须全部合理 —— probe-rs 附着时同样要求如此。
pub(super) fn examine(
    addr: u64,
    header: &[u8],
    descs: &[u8],
    wide: bool,
    up_channel: usize,
    in_ram: impl Fn(Range<u64>) -> bool,
) -> Option<Candidate> {
    let (up, down) = channel_counts(header)?;
    let size = Desc::len(wide);
    let mut c = Candidate {
        addr,
        up: None,
        up_ids: Vec::new(),
        moving: false,
    };
    for i in 0..up + down {
        let d = Desc::parse(descs.get(i * size..(i + 1) * size)?, wide)?;
        if d.buf == 0 {
            continue; // 未配置
        }
        if !d.sane(&in_ram) {
            return None;
        }
        if i < up {
            c.up_ids.push(i);
            if i == up_channel {
                c.up = Some(d);
            }
        }
    }
    Some(c)
}

/// 好的排前面。正在写的一定是真的；都没动静时，缓冲区里积压多的更可能是真的：
/// 主机没在读，活着的固件会把它写满（写满后偏移就不动了），而上次连接用过的旧块已被取空。
pub(super) fn rank(list: &mut [Candidate]) {
    list.sort_by_key(|c| {
        std::cmp::Reverse((
            c.up.is_some(),
            c.moving,
            c.up.map_or(0, |d| {
                u64::from(d.pending()) * 1000 / u64::from(d.size.max(1))
            }),
            std::cmp::Reverse(c.addr),
        ))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAM: Range<u64> = 0x2000_0000..0x2000_4000;

    fn ram(r: Range<u64>) -> bool {
        RAM.start <= r.start && r.end <= RAM.end
    }

    fn block(up: &[(u32, u32, u32, u32)], down: u32) -> Vec<u8> {
        let mut b = ID.to_vec();
        for v in [up.len() as u32, down] {
            b.extend(v.to_le_bytes());
        }
        for (buf, size, wr, rd) in up {
            for v in [0, *buf, *size, *wr, *rd, 0] {
                b.extend(v.to_le_bytes());
            }
        }
        b.resize(b.len() + 24 * down as usize, 0);
        b
    }

    fn look(b: &[u8], ch: usize) -> Option<Candidate> {
        examine(0x2000_0000, b, &b[HEADER..], false, ch, ram)
    }

    fn scan(mem: &[u8], ranges: Vec<Range<u64>>) -> Vec<u64> {
        let mut s = Scanner::new(ranges);
        while !s
            .step(|at, buf| {
                let o = (at - RAM.start) as usize;
                buf.copy_from_slice(&mem[o..o + buf.len()]);
                Ok(())
            })
            .unwrap()
        {}
        s.into_hits()
    }

    #[test]
    fn finds_every_hit_including_across_chunks() {
        let mut mem = vec![0u8; 0x4000];
        let at = [0usize, 0x700, 2048 - 8, 4096 - 4, 0x4000 - 16];
        for o in at {
            mem[o..o + 16].copy_from_slice(&ID);
        }
        mem[0x2001..0x2011].copy_from_slice(&ID); // 不对齐：只是一段文本
        let want: Vec<u64> = at.iter().map(|o| RAM.start + *o as u64).collect();
        assert_eq!(scan(&mem, vec![RAM]), want);
        // 重叠的区域不重复报；长度不足一个 ID 的区域无妨
        let some = vec![RAM, RAM.start..RAM.start + 8, RAM.start..RAM.start + 64];
        assert_eq!(scan(&mem, some), want);
        assert!(scan(&mem, vec![]).is_empty());
    }

    #[test]
    fn unreadable_range_can_be_skipped() {
        let mut s = Scanner::new(vec![0..16, 16..32]);
        assert!(s.step(|_, _| Err(io::Error::other("fault"))).is_err());
        s.skip_range();
        assert!(s
            .step(|at, b| {
                assert_eq!(at, 16);
                b.copy_from_slice(&ID);
                Ok(())
            })
            .unwrap());
        assert_eq!(s.into_hits(), [16]);
    }

    #[test]
    fn rejects_lookalikes() {
        let good = block(&[(0x2000_0100, 64, 5, 1), (0, 0, 0, 0)], 1);
        let c = look(&good, 0).unwrap();
        assert_eq!((c.up_ids.as_slice(), c.up.unwrap().wr), (&[0][..], 5));
        assert_eq!(look(&good, 1).unwrap().up, None, "通道未配置");

        for (why, bad) in [
            ("只是文本", [&ID[..], b"viewer started, all fine"].concat()),
            ("通道数为 0", block(&[], 1)),
            ("缓冲区不在 RAM", block(&[(0x0800_0000, 64, 0, 0)], 0)),
            ("缓冲区越界", block(&[(0x2000_3FFF, 64, 0, 0)], 0)),
            ("写偏移越界", block(&[(0x2000_0100, 64, 64, 0)], 0)),
            ("读偏移越界", block(&[(0x2000_0100, 64, 0, 99)], 0)),
            ("长度为 0", block(&[(0x2000_0100, 0, 0, 0)], 0)),
            (
                "别的通道损坏",
                block(&[(0x2000_0100, 64, 0, 0), (7, 7, 7, 7)], 0),
            ),
            ("描述符不完整", good[..60].to_vec()),
        ] {
            assert_eq!(look(&bad, 0), None, "{why}");
        }
    }

    #[test]
    fn parses_64_bit_descriptors() {
        let mut b = ID.to_vec();
        for v in [1u32, 0, 0, 0, 0x2000_0100, 0, 64, 9, 3, 0] {
            b.extend(v.to_le_bytes());
        }
        let c = examine(0, &b, &b[HEADER..], true, 0, ram).unwrap();
        let want = Desc {
            buf: 0x2000_0100,
            size: 64,
            wr: 9,
            rd: 3,
        };
        assert_eq!(c.up, Some(want));
    }

    #[test]
    fn best_candidate_comes_first() {
        let c = |addr, wr, rd, moving| Candidate {
            addr,
            up: Some(Desc {
                buf: 0x2000_0100,
                size: 100,
                wr,
                rd,
            }),
            up_ids: vec![0],
            moving,
        };
        let order = |mut v: Vec<Candidate>| {
            rank(&mut v);
            v.iter().map(|c| c.addr).collect::<Vec<_>>()
        };
        assert_eq!(order(vec![c(1, 99, 0, false), c(2, 5, 5, true)]), [2, 1]);
        // 都没动静：写满的（含回绕）排在取空的前面
        assert_eq!(order(vec![c(1, 5, 5, false), c(2, 4, 5, false)]), [2, 1]);
        assert_eq!(order(vec![c(2, 0, 0, false), c(1, 0, 0, false)]), [1, 2]);
        let mut none = c(1, 9, 0, true);
        none.up = None;
        assert_eq!(order(vec![none, c(2, 0, 0, false)]), [2, 1], "要有所需通道");
    }
}
