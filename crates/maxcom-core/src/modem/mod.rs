//! X/Y/ZMODEM 发送端（ADR-0027）：只有协议，链路与时钟经 [`Link`] 注入。
//!
//! 总原则：**只有对端确认过文件的每一个字节，才算成功**。拿不准时宁可报失败 ——
//! 这里发的多半是固件，「显示成功、实际写坏」比失败糟得多。

mod crc;
mod xy;
mod zmodem;

use std::time::Duration;

/// 到对端的双向字节链路
pub trait Link {
    /// 发出全部数据。返回只表示已交给链路，不代表对端收到。
    fn send(&mut self, data: &[u8]) -> Result<(), ModemError>;

    /// 等下一个收到的字节，最多等 `wait`；`None` = 到时仍没有。`wait` 为 0 时只取已经到达的。
    /// 用户取消时返回 [`ModemError::Cancelled`]。
    fn recv(&mut self, wait: Duration) -> Result<Option<u8>, ModemError>;

    /// 单调时钟
    fn now(&self) -> Duration;

    /// 在线路上发完 `bytes` 字节约需多久；速率未知时为 0
    fn wire_time(&self, _bytes: usize) -> Duration {
        Duration::ZERO
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    /// 128 字节块，校验和 / CRC 由接收端决定
    Xmodem,
    /// 1024 字节块，带文件名与长度，单文件
    Ymodem,
    Zmodem,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModemError {
    #[error("已取消")]
    Cancelled,
    /// 链路本身坏了：什么都发不出去，也就不必通知对端
    #[error("{0}")]
    Link(String),
    #[error("{0}")]
    Peer(String),
    #[error("{0}")]
    Failed(String),
}

type Result<T, E = ModemError> = std::result::Result<T, E>;

const CAN: u8 = 0x18;
/// 多个 CAN 让对端停止；随后的退格抹掉可能回显在终端上的乱码
pub const ABORT: [u8; 16] = [
    CAN, CAN, CAN, CAN, CAN, CAN, CAN, CAN, 8, 8, 8, 8, 8, 8, 8, 8,
];

/// 等对端就绪的上限：用户往往先点发送，再去让设备进入接收状态
const READY_LIMIT: Duration = Duration::from_secs(60);
/// 单次发送后等回应的时长。必须长于接收端自己的超时（通常 10 秒）：由它来催，
/// 我们才能确知它缺哪一块；双方同时重发只会多出一份迟到的确认。
const REPLY_WAIT: Duration = Duration::from_secs(15);
/// 反复发送而对端这么久没有任何有效应答，视为已经不在了
const SILENCE_LIMIT: Duration = Duration::from_secs(60);
/// 对端就绪信号是周期性发出的，刚发完就收到的那一个多半是此前发出、还在路上的
const PROMPT_GRACE: Duration = Duration::from_secs(2);

/// 发送一个文件。`progress` 收到的是**对端已确认**的字节数，单调不减。
///
/// 失败或取消时通知对端停止，避免它一直等下去。
pub fn send_file<L: Link>(
    link: &mut L,
    protocol: Protocol,
    name: &str,
    data: &[u8],
    progress: &mut dyn FnMut(usize),
) -> Result<()> {
    let mut high = 0;
    let mut report = |acked: usize| {
        if acked > high {
            high = acked;
            progress(acked);
        }
    };
    let res = match protocol {
        Protocol::Xmodem => xy::send_xmodem(link, data, &mut report),
        Protocol::Ymodem => xy::send_ymodem(link, name, data, &mut report),
        Protocol::Zmodem => zmodem::send(link, name, data, &mut report),
    };
    if matches!(res, Err(ModemError::Cancelled | ModemError::Failed(_))) {
        let _ = link.send(&ABORT);
    }
    res
}

fn no_response() -> ModemError {
    ModemError::Failed("对端长时间没有响应".into())
}

fn peer_aborted() -> ModemError {
    ModemError::Peer("对端中止了传输".into())
}
