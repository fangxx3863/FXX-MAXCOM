//! TCP 客户端和单客户端监听（TP-T06）。读写与超时语义见 [`super::net`]。

use super::{net, ConnPair, TransportRead, TransportWrite};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub fn open(host: &str, port: u16, cancel: &AtomicBool) -> io::Result<ConnPair> {
    let (read, write) = net::connect_tcp(host, port, cancel)?;
    Ok(ConnPair {
        read: Box::new(read),
        write: Box::new(write),
        label: format!("TCP {}", net::display_addr(host, port)),
    })
}

pub(super) fn local_addr(host: &str, port: u16) -> Result<SocketAddr, String> {
    if port == 0 {
        return Err("非法端口: 0".into());
    }
    let ip: IpAddr = net::normalize_host(host)
        .parse()
        .map_err(|_| "TCP 监听地址必须是 IP 地址".to_string())?;
    Ok(SocketAddr::new(ip, port))
}

/// 监听套接字跟随读线程；单个客户端上下线不影响监听。
pub(super) fn listen(host: &str, port: u16, cancel: &AtomicBool) -> io::Result<ConnPair> {
    let addr = local_addr(host, port).map_err(io::Error::other)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "连接已取消"));
    }
    let listener = TcpListener::bind(addr)
        .map_err(|e| io::Error::new(e.kind(), format!("TCP 无法监听 {addr}: {e}")))?;
    listener.set_nonblocking(true)?;
    let write = Arc::new(Mutex::new(None));
    Ok(ConnPair {
        read: Box::new(ServerRead {
            listener,
            client: None,
            draining: false,
            write: write.clone(),
        }),
        write: Box::new(ServerWrite(write)),
        label: format!("TCP Server {addr}"),
    })
}

pub(crate) const WAITING: &str = "TCP 服务端正在等待客户端";
type Writer = Arc<Mutex<Option<net::StreamWrite>>>;

struct ServerWrite(Writer);

impl TransportWrite for ServerWrite {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        self.0
            .lock()
            .unwrap()
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, WAITING))?
            .write_all(data)
    }
}

struct ServerRead {
    listener: TcpListener,
    client: Option<(SocketAddr, net::StreamRead)>,
    /// 旧客户端断开时的候选队列可能超过一轮处理量，取空前仍不能接纳。
    draining: bool,
    write: Writer,
}

impl ServerRead {
    fn release(&mut self) {
        // 先销毁读端，令正等对方接收的写端尽快退出，再等写锁。
        self.client = None;
        *self.write.lock().unwrap() = None;
    }

    // 单客户端：已占用时也要取走并立即关闭额外连接，不能把它排队交给下一轮。
    // 限制单轮次数，避免大量新连接饿死当前客户端或拖延停止。
    fn accept(&mut self) -> io::Result<()> {
        for _ in 0..16 {
            match self.listener.accept() {
                Ok((socket, addr)) if self.client.is_none() && !self.draining => {
                    // 对端可能刚连上就复位，初始化失败只关闭这个客户端。
                    let Ok((read, write)) = net::accepted(socket) else {
                        continue;
                    };
                    *self.write.lock().unwrap() = Some(write);
                    self.client = Some((addr, read));
                    break;
                }
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    self.draining = false;
                    break;
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::Interrupted
                            | io::ErrorKind::ConnectionAborted
                            | io::ErrorKind::ConnectionReset
                    ) =>
                {
                    continue
                }
                Err(e) => {
                    // 监听本身出错，仍须先打断旧写入，再由会话处理断线。
                    self.release();
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

impl Drop for ServerRead {
    fn drop(&mut self) {
        self.release();
    }
}

impl TransportRead for ServerRead {
    fn tcp_peer(&self) -> Option<SocketAddr> {
        self.client.as_ref().map(|(addr, _)| *addr)
    }

    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let waiting = self.client.is_none();
        self.accept()?;
        if waiting {
            if self.client.is_none() {
                std::thread::sleep(net::READ_TICK);
            }
            // 首轮只通知会话客户端已就绪，下一轮才收数据。
            return Ok(0);
        }
        let (_, read) = self.client.as_mut().unwrap();
        match read.read(buf) {
            Ok(n) => Ok(n),
            Err(_) => {
                // 读等待期间可能又来了连接。先拒绝它们，再转回等待。
                self.draining = true;
                self.accept()?;
                self.release();
                Ok(0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::ConnConfig;

    #[test]
    fn server_defaults_to_loopback_and_requires_an_ip_and_nonzero_port() {
        let cfg: ConnConfig = serde_json::from_str(r#"{"type":"tcp_server","port":8901}"#).unwrap();
        assert_eq!(
            cfg,
            ConnConfig::TcpServer {
                host: "127.0.0.1".into(),
                port: 8901
            }
        );
        cfg.validate().unwrap();
        let explicit: ConnConfig =
            serde_json::from_str(r#"{"type":"tcp_server","host":"::1","port":8902}"#).unwrap();
        explicit.validate().unwrap();
        assert_eq!(local_addr("[::1]", 8902).unwrap().to_string(), "[::1]:8902");
        assert!(local_addr("localhost", 8901).is_err());
        assert!(local_addr("127.0.0.1", 0).is_err());
        let cancelled = AtomicBool::new(true);
        assert_eq!(
            listen("127.0.0.1", 8901, &cancelled).err().unwrap().kind(),
            io::ErrorKind::Interrupted
        );
    }
}
