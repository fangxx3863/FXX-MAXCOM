//! TCP 客户端传输（TP-T06）。读写与超时语义见 [`super::net`]。

use super::{net, ConnPair};
use std::io;
use std::sync::atomic::AtomicBool;

pub fn open(host: &str, port: u16, cancel: &AtomicBool) -> io::Result<ConnPair> {
    let (read, write) = net::connect_tcp(host, port, cancel)?;
    Ok(ConnPair {
        read: Box::new(read),
        write: Box::new(write),
        label: format!("TCP {}", net::display_addr(host, port)),
    })
}
