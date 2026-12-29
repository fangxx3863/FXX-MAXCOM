//! 每条映射只在本机回环监听。每个本地连接复用已认证 SSH 会话，目标固定为对端回环。
use super::{Handler, CONNECT_TIMEOUT};
use russh::client;
use std::collections::{HashMap, HashSet};
use std::io;
use std::net::Ipv4Addr;
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::{JoinHandle, JoinSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize)]
pub struct SshForward {
    pub local_port: u16,
    pub remote_port: u16,
}

pub(super) fn validate(rules: &[SshForward]) -> io::Result<()> {
    let mut ports = HashSet::new();
    for r in rules {
        if r.local_port == 0 || r.remote_port == 0 {
            return Err(io::Error::other("SSH 映射端口必须为 1–65535"));
        }
        if !ports.insert(r.local_port) {
            return Err(io::Error::other(format!(
                "SSH 映射本地端口重复: {}",
                r.local_port
            )));
        }
    }
    Ok(())
}

struct Active {
    remote_port: u16,
    listener: Arc<TcpListener>,
    task: JoinHandle<()>,
}

impl Drop for Active {
    fn drop(&mut self) {
        // 取消监听同时释放任务持有的 JoinSet，终止所有该规则的在途连接。
        self.task.abort();
    }
}

pub(super) struct Forwarders {
    session: Arc<client::Handle<Handler>>,
    active: HashMap<u16, Active>,
}

impl Forwarders {
    pub(super) fn new(session: client::Handle<Handler>) -> Self {
        Self {
            session: Arc::new(session),
            active: HashMap::new(),
        }
    }

    pub(super) async fn replace(&mut self, rules: &[SshForward]) -> io::Result<()> {
        validate(rules)?;
        // 先占住全部新增端口。失败时临时监听随函数退出释放，旧映射和已有连接均不动。
        let mut listeners = Vec::new();
        for &rule in rules {
            let listener = match self.active.get(&rule.local_port) {
                Some(old) if old.remote_port == rule.remote_port => continue,
                Some(old) => old.listener.clone(),
                None => {
                    let addr = (Ipv4Addr::LOCALHOST, rule.local_port);
                    let socket = TcpListener::bind(addr).await.map_err(|e| {
                        io::Error::new(
                            e.kind(),
                            format!("SSH 无法监听 127.0.0.1:{}: {e}", rule.local_port),
                        )
                    })?;
                    Arc::new(socket)
                }
            };
            listeners.push((rule, listener));
        }
        for (local_port, mut old) in std::mem::take(&mut self.active) {
            if rules.contains(&SshForward {
                local_port,
                remote_port: old.remote_port,
            }) {
                self.active.insert(local_port, old);
            } else {
                old.task.abort();
                let _ = (&mut old.task).await;
            }
        }
        for (rule, listener) in listeners {
            let remote_port = rule.remote_port;
            let task = tokio::spawn(serve(listener.clone(), self.session.clone(), remote_port));
            self.active.insert(
                rule.local_port,
                Active {
                    remote_port,
                    listener,
                    task,
                },
            );
        }
        Ok(())
    }
}

async fn serve(
    listener: Arc<TcpListener>,
    session: Arc<client::Handle<Handler>>,
    remote_port: u16,
) {
    let mut clients = JoinSet::new();
    loop {
        let Ok((mut tcp, peer)) = listener.accept().await else {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            continue;
        };
        while clients.try_join_next().is_some() {}
        let session = session.clone();
        clients.spawn(async move {
            let open = session.channel_open_direct_tcpip(
                "127.0.0.1",
                remote_port.into(),
                peer.ip().to_string(),
                peer.port().into(),
            );
            // 通道被拒绝或远端无响应时仅关闭这条连接，保留监听和交互终端。
            if let Ok(Ok(channel)) = tokio::time::timeout(CONNECT_TIMEOUT, open).await {
                let _ = tokio::io::copy_bidirectional(&mut tcp, &mut channel.into_stream()).await;
            }
        });
    }
}
