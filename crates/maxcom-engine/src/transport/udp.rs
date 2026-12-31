//! UDP 客户端传输（TP-T07）：connect 固定对端，收发同一 socket。
//!
//! UDP 没有连接：对端没开机、正在重启、网线刚插上，都只会让某次收发带回一个 ICMP 错误，
//! 会话本身没有任何东西「断」了。所以这类错误一律不算掉线，对端恢复后直接继续收发。

use super::{net, ConnPair, TransportRead, TransportWrite};
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// 能装下任何 UDP 报文；用更小的缓冲收，多出的部分会被内核直接丢掉
const DATAGRAM_BUF: usize = 65536;
/// 60 MB/s 下 1 MiB 只能缓冲约 17 ms。为短暂的调度停顿申请约 140 ms 余量，
/// 系统可按自身上限缩减。队列满时 UDP 仍可能丢包。
const RECV_BUFFER: usize = 8 << 20;
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);

pub fn open(host: &str, port: u16, cancel: &AtomicBool) -> io::Result<ConnPair> {
    let addrs = net::block_on(net::cancellable(
        cancel,
        OPEN_TIMEOUT,
        "解析主机超时",
        net::resolve(host, port),
    ))??;
    let mut last = None;
    let sock = addrs.into_iter().find_map(|addr| match connect(addr) {
        Ok(s) => Some(s),
        Err(e) => {
            last = Some(io::Error::new(e.kind(), format!("{addr}: {e}")));
            None
        }
    });
    let sock = sock.ok_or_else(|| last.unwrap_or(ErrorKind::AddrNotAvailable.into()))?;
    let socket = socket2::SockRef::from(&sock);
    if socket.set_recv_buffer_size(RECV_BUFFER).is_err() {
        let _ = socket.set_recv_buffer_size(1 << 20);
    }
    let max_payload = max_payload(sock.peer_addr()?);
    let sock = Arc::new(sock);
    Ok(ConnPair {
        read: Box::new(UdpRead {
            sock: sock.clone(),
            buf: vec![0; DATAGRAM_BUF],
            pos: 0,
            len: 0,
        }),
        write: Box::new(UdpWrite { sock, max_payload }),
        label: format!("UDP {}", net::display_addr(host, port)),
    })
}

/// 本地地址族必须与对端一致，否则 connect 直接失败
fn bind_addr(peer: SocketAddr) -> SocketAddr {
    match peer {
        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
    }
}

/// 单个报文的载荷上限：IPv4 总长 65535 - IP 头 20 - UDP 头 8；IPv6 的 40 字节头不计入长度
fn max_payload(peer: SocketAddr) -> usize {
    if peer.is_ipv4() {
        65507
    } else {
        65527
    }
}

fn connect(peer: SocketAddr) -> io::Result<UdpSocket> {
    let s = UdpSocket::bind(bind_addr(peer))?;
    s.connect(peer)?;
    s.set_read_timeout(Some(net::READ_TICK))?;
    Ok(s)
}

/// 由 ICMP 带回的错误（端口 / 主机 / 网络不可达、需要分片等）：只说明某个报文没送到。
/// 端口不可达在 Linux 上是 ConnectionRefused，在 Windows 上是 ConnectionReset。
fn is_icmp_error(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        ErrorKind::ConnectionRefused
            | ErrorKind::ConnectionReset
            | ErrorKind::HostUnreachable
            | ErrorKind::NetworkUnreachable
            | ErrorKind::NetworkDown
    ) || e.raw_os_error().is_some_and(|c| ICMP_ERRNOS.contains(&c))
}

/// 其余由 ICMP 转来、std 没有对应 ErrorKind 的错误：需要分片、主机关机、协议不可达、参数问题
#[cfg(unix)]
const ICMP_ERRNOS: &[i32] = &[
    libc::EMSGSIZE,
    libc::EHOSTDOWN,
    libc::ENOPROTOOPT,
    libc::EPROTO,
    libc::EOPNOTSUPP,
    #[cfg(any(target_os = "linux", target_os = "android"))]
    libc::ENONET,
];
/// WSAENETRESET：途中 TTL 耗尽
#[cfg(not(unix))]
const ICMP_ERRNOS: &[i32] = &[10052];

struct UdpRead {
    sock: Arc<UdpSocket>,
    /// 当前报文；会话每次只取 4096 字节，剩余部分留给后续 read
    buf: Vec<u8>,
    pos: usize,
    len: usize,
}

impl TransportRead for UdpRead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos == self.len {
            (self.pos, self.len) = match self.sock.recv(&mut self.buf) {
                Ok(n) => (0, n), // 空报文 → 本次返回 0，等同空闲节拍
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => (0, 0),
                Err(e) if is_icmp_error(&e) => {
                    // 错误已被取走；稍等片刻，防止个别系统上连续报错变成空转
                    std::thread::sleep(Duration::from_millis(5));
                    (0, 0)
                }
                Err(e) => return Err(e),
            };
        }
        let n = (self.len - self.pos).min(out.len());
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct UdpWrite {
    sock: Arc<UdpSocket>,
    max_payload: usize,
}

impl TransportWrite for UdpWrite {
    /// 一次调用 = 一个报文（不自动拆分：报文边界对设备有意义，拆开等于换了协议）。
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        if data.len() > self.max_payload {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                format!(
                    "UDP 单个报文最多 {} 字节，本次 {} 字节，请分段发送",
                    self.max_payload,
                    data.len()
                ),
            ));
        }
        // 内核把**上一包**引来的 ICMP 错误记在 socket 上，由下一次调用带回，
        // 此时本次数据并没有发出去 —— 错误取走后要重发，否则对端刚起来的第一包必丢。
        // 「需要分片」同理：内核已记下更小的路径 MTU，重发时会自行分片。
        let mut tries = 0;
        loop {
            match self.sock.send(data) {
                Ok(_) => return Ok(()),
                Err(e) if is_icmp_error(&e) && tries < 3 => tries += 1,
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_family_follows_peer() {
        for (peer, max) in [("1.2.3.4:5", 65507), ("[fe80::1]:5", 65527)] {
            let p: SocketAddr = peer.parse().unwrap();
            assert_eq!(bind_addr(p).is_ipv6(), p.is_ipv6());
            assert!(bind_addr(p).ip().is_unspecified());
            assert_eq!(max_payload(p), max);
        }
    }

    #[test]
    fn icmp_errors_cover_linux_and_windows() {
        for k in [ErrorKind::ConnectionRefused, ErrorKind::ConnectionReset] {
            assert!(is_icmp_error(&k.into()));
        }
        #[cfg(unix)]
        for c in [libc::EMSGSIZE, libc::EHOSTDOWN, libc::ENOPROTOOPT] {
            assert!(is_icmp_error(&io::Error::from_raw_os_error(c)));
        }
        assert!(!is_icmp_error(&ErrorKind::PermissionDenied.into()));
    }
}
