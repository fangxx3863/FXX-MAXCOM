//! SSH 传输：基于 `russh`（纯 Rust，默认 `ring` 后端）实现。
//!
//! 为什么用 `russh` 而不是 `ssh2`/libssh2：
//! - libssh2 在 Windows 上默认走 WinCNG 后端，`LIBSSH2_ED25519=0`（无 curve25519 KEX）
//!   且 `LIBSSH2_ECDSA=0`（无 ecdh KEX），只剩 DH-Group KEX。
//! - 新一点的 OpenSSH 服务器（如 OpenSSH >= 10）默认**只**提供 curve25519 / ecdh /
//!   后量子 KEX，不再提供 DH-Group，于是两端 KEX 无交集 → “Unable to exchange
//!   encryption keys”。而现代 OpenSSH 客户端（pwsh 里的 ssh）用的就是 curve25519。
//! - `russh` 用纯 Rust 密码学（ring/aws-lc-rs），三平台行为一致，curve25519 / ecdh /
//!   post-quantum 都支持，能连新旧服务器。
//!
//! 认证：指定私钥时只用这把密钥。其余连接保留密码或自动查找常用私钥的行为。
//! 通道就绪后，读端按 50ms 心跳节拍返回 `Ok(0)`（会话引擎判断空闲/存活）。

mod forward;
use super::pace::{CloseOnDrop, Pacer, POLL, STALL_LIMIT};
use super::{net, ConnPair, TransportRead, TransportWrite};
use forward::Forwarders;
pub use forward::SshForward;
use russh::client;
use russh::keys::{load_secret_key, PrivateKeyWithHashAlg};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf};
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;

const READ_TIMEOUT_MS: u64 = 50;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// 发送窗口用尽时，隔多久再看一眼对端有没有腾出空间
const WINDOW_TICK: Duration = Duration::from_millis(5);

const KEY_NAMES: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa", "id_dsa"];

/// 仅通过 Tauri 连接命令接收。不要为此类型派生 Serialize 或输出口令。
#[derive(serde::Deserialize, PartialEq)]
pub struct SshKey {
    pub path: String,
    #[serde(default)]
    pub passphrase: String,
}

/// 会话的连接、重连和文件传输副本共享最后一次成功应用的端口映射。
#[derive(Clone, Default)]
pub struct SshOptions {
    key: Option<Arc<SshKey>>,
    forwards: Arc<Mutex<Vec<SshForward>>>,
}

impl std::fmt::Debug for SshOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshOptions").finish_non_exhaustive()
    }
}

impl PartialEq for SshOptions {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key && self.forwards() == other.forwards()
    }
}

impl SshOptions {
    pub fn new(key: Option<SshKey>, forwards: Vec<SshForward>) -> Self {
        Self {
            key: key.map(Arc::new),
            forwards: Arc::new(Mutex::new(forwards)),
        }
    }

    fn forwards(&self) -> Vec<SshForward> {
        self.forwards.lock().unwrap().clone()
    }

    pub(super) fn validate(&self, password: &str) -> io::Result<()> {
        if let Some(key) = &self.key {
            if key.path.trim().is_empty() {
                return Err(io::Error::other("SSH 私钥路径不能为空"));
            }
            if !password.is_empty() {
                return Err(io::Error::other("SSH 密码和指定私钥不能同时使用"));
            }
        }
        forward::validate(&self.forwards())
    }
}

/// 主机密钥校验。此处暂接受所有（与既有实现一致）；
/// 后续可接入 known_hosts 校验。
struct Handler;

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        _server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        Ok(true)
    }
}

/// 读端一次 `block_on` 的结果。
enum Rx {
    Data(Vec<u8>),
    Timeout,
    Closed,
}

pub fn open(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    cols: Option<u16>,
    rows: Option<u16>,
    cancel: &AtomicBool,
) -> io::Result<ConnPair> {
    open_with_options(
        host,
        port,
        username,
        password,
        (cols, rows),
        &SshOptions::default(),
        cancel,
    )
}

pub(super) fn open_with_options(
    host: &str,
    port: u16,
    username: &str,
    password: &str,
    (cols, rows): (Option<u16>, Option<u16>),
    options: &SshOptions,
    cancel: &AtomicBool,
) -> io::Result<ConnPair> {
    options.validate(password)?;
    if username.trim().is_empty() {
        return Err(io::Error::other("SSH 用户名不能为空"));
    }

    // 解析放在共用的常驻 runtime 上：系统解析跑在阻塞线程里、无法中断，而销毁 runtime
    // 要等这种线程退出 —— 放在下面那个随连接销毁的 runtime 里，DNS 不通时取消就不灵了。
    let start = Instant::now();
    let addrs = net::block_on(net::cancellable(
        cancel,
        CONNECT_TIMEOUT,
        "解析主机超时",
        net::resolve(host, port),
    ))??;
    let left = CONNECT_TIMEOUT.saturating_sub(start.elapsed());

    let rt = Runtime::new()?;
    let user_own = username.to_string();
    let pass_own = password.to_string();
    let key = options.key.clone();

    // 连接 + 认证 + 建通道整体跑在一个多线程 runtime 里；用 block_on 把异步收敛回同步。
    // 注意：`tokio::time::timeout` 必须在进入 runtime 上下文后再构造（否则报 no reactor running）。
    let opened = rt.block_on(async move {
        net::cancellable(cancel, left, "SSH 连接超时", async move {
            let config = Arc::new(client::Config::default());
            let stream = net::dial(&addrs).await?;
            // russh 在同一事件循环中读包和冲刷成批的写入。Windows 上默认 TCP
            // 接收缓冲可能只有 64 KiB，双向大流量时两端会同时堵在写入，读不到
            // 对方的窗口更新。留出一个通道接收窗口和封包余量，不下调更大的缓冲。
            #[cfg(windows)]
            {
                let socket = socket2::SockRef::from(&stream);
                let capacity = 2 * config.window_size as usize;
                if socket.recv_buffer_size().is_ok_and(|n| n < capacity) {
                    let _ = socket.set_recv_buffer_size(capacity);
                }
            }
            let mut session = client::connect_stream(config, stream, Handler)
                .await
                .map_err(|e| io::Error::other(format!("SSH 握手失败: {e}")))?;

            if let Some(key) = key {
                // 文件读取和加密私钥解锁不占用异步执行线程，外层仍可取消握手。
                let private = tokio::task::spawn_blocking(move || {
                    let pass = (!key.passphrase.is_empty()).then_some(key.passphrase.as_str());
                    load_secret_key(&key.path, pass)
                })
                .await
                .ok()
                .and_then(Result::ok)
                .ok_or_else(|| io::Error::other("SSH 私钥读取失败，请检查文件和口令"))?;
                if !try_key(&mut session, &user_own, private)
                    .await
                    .map_err(io::Error::other)?
                {
                    return Err(io::Error::other("SSH 私钥认证失败"));
                }
            } else if !pass_own.is_empty() {
                let res = session
                    .authenticate_password(&user_own, pass_own.as_str())
                    .await
                    .map_err(|e| io::Error::other(format!("SSH 认证失败: {e}")))?;
                if !res.success() {
                    return Err(io::Error::other("SSH 密码认证失败"));
                }
            } else {
                // 无密码：尝试 ~/.ssh 下常用私钥
                authenticate_with_keys(&mut session, &user_own).await?;
            }

            let channel = session
                .channel_open_session()
                .await
                .map_err(|e| io::Error::other(format!("SSH 打开通道失败: {e}")))?;
            let pty_cols = cols.unwrap_or(80) as u32;
            let pty_rows = rows.unwrap_or(24) as u32;
            channel
                .request_pty(true, "xterm", pty_cols, pty_rows, 0, 0, &[])
                .await
                .map_err(|e| io::Error::other(format!("SSH 申请 pty 失败: {e}")))?;
            channel
                .request_shell(true)
                .await
                .map_err(|e| io::Error::other(format!("SSH 启动 shell 失败: {e}")))?;

            let mut forwards = Forwarders::new(session);
            forwards.replace(&options.forwards()).await?;
            Ok::<_, io::Error>((channel, forwards))
        })
        .await
    });
    let (channel, forwards) = match opened {
        Ok(c) => c,
        Err(e) => {
            rt.shutdown_background(); // 失败 / 取消要立刻返回，不等残留任务
            return Err(e);
        }
    };

    // 读写各持一半、互不加锁：写端等发送窗口时，读端必须照常收 ——
    // 对端往往正是因为它的输出没人收，才不去读我们发的数据。
    let (rx, tx) = channel.split();
    let rt = Arc::new(rt);
    let (pacer, open) = Pacer::new(STALL_LIMIT, "远端程序未读取输入");
    let broken = Arc::new(AtomicBool::new(false));
    Ok(ConnPair {
        read: Box::new(SshRead {
            rx,
            rt: rt.clone(),
            pending: Vec::new(),
            broken: broken.clone(),
            _open: open,
        }),
        write: Box::new(SshWrite {
            forwards,
            rules: options.forwards.clone(),
            tx,
            rt,
            pacer,
            broken,
        }),
        label: format!("SSH {username}@{}", net::display_addr(host, port)),
    })
}

async fn try_key<H: client::Handler>(
    session: &mut client::Handle<H>,
    username: &str,
    key: russh::keys::PrivateKey,
) -> Result<bool, russh::Error> {
    let hash = session
        .best_supported_rsa_hash()
        .await
        .ok()
        .and_then(|n| n.flatten());
    let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
    Ok(session
        .authenticate_publickey(username, key)
        .await?
        .success())
}

async fn authenticate_with_keys<H: client::Handler>(
    session: &mut client::Handle<H>,
    username: &str,
) -> io::Result<()> {
    let ssh_dir = home_dir().map(|h| h.join(".ssh"));
    let mut last_err: Option<String> = None;
    if let Some(dir) = ssh_dir {
        for name in KEY_NAMES {
            let path = dir.join(name);
            if !path.exists() {
                continue;
            }
            match load_secret_key(&path, None) {
                Ok(key) => match try_key(session, username, key).await {
                    Ok(true) => return Ok(()),
                    Ok(false) => last_err = Some(format!("私钥 {name} 被拒绝")),
                    Err(e) => last_err = Some(format!("私钥 {name} 认证异常: {e}")),
                },
                Err(e) => last_err = Some(format!("读取私钥 {name} 失败: {e}")),
            }
        }
    }
    let msg = last_err.unwrap_or_else(|| "未找到可用私钥".into());
    Err(io::Error::other(format!(
        "SSH 认证失败: {msg}（可指定私钥并输入口令）"
    )))
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOMEDRIVE")
                    .zip(std::env::var_os("HOMEPATH"))
                    .map(|(d, p)| {
                        PathBuf::from(format!("{}{}", d.to_string_lossy(), p.to_string_lossy()))
                    })
            })
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

struct SshRead {
    rx: ChannelReadHalf,
    rt: Arc<Runtime>,
    pending: Vec<u8>,
    /// 写端发现底层连接已不再搬运数据，见 [`SshWrite::transmit`]
    broken: Arc<AtomicBool>,
    _open: CloseOnDrop,
}

impl TransportRead for SshRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if !self.pending.is_empty() {
            let n = self.pending.len().min(buf.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            return Ok(n);
        }
        if self.broken.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "SSH 连接长时间发不出数据，链路已不可用",
            ));
        }

        let rx = &mut self.rx;
        let got = self.rt.block_on(async move {
            loop {
                match tokio::time::timeout(Duration::from_millis(READ_TIMEOUT_MS), rx.wait()).await
                {
                    Ok(Some(ChannelMsg::Data { data })) => return Rx::Data(data.to_vec()),
                    Ok(Some(ChannelMsg::ExtendedData { data, .. })) => {
                        // stderr 合并到终端输出
                        return Rx::Data(data.to_vec());
                    }
                    Ok(Some(_)) => continue,       // 其它控制消息，忽略
                    Ok(None) => return Rx::Closed, // 通道关闭
                    Err(_) => return Rx::Timeout,  // 心跳空闲
                }
            }
        });

        match got {
            Rx::Data(data) => {
                let n = data.len().min(buf.len());
                buf[..n].copy_from_slice(&data[..n]);
                if n < data.len() {
                    self.pending.extend_from_slice(&data[n..]);
                }
                Ok(n)
            }
            Rx::Timeout => Ok(0), // 空闲节拍
            Rx::Closed => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "SSH channel closed",
            )),
        }
    }
}

type SendFuture<'a> = Pin<Box<dyn Future<Output = Result<(), russh::Error>> + Send + 'a>>;

struct SshWrite {
    forwards: Forwarders,
    rules: Arc<Mutex<Vec<SshForward>>>,
    tx: ChannelWriteHalf<client::Msg>,
    rt: Arc<Runtime>,
    pacer: Pacer,
    broken: Arc<AtomicBool>,
}

impl SshWrite {
    /// 按 `next(已写)` 给出的 (字节数, 发送动作) 逐段发出；返回 `None` 表示窗口已用尽。
    ///
    /// 只等窗口而超时：远端程序不读输入，SSH 通道本身完好，链路保留。
    /// 卡在发送动作里超时：底层连接已搬不动数据，且该段可能要永远悬着，按掉线处理。
    fn transmit<'a, F>(
        &'a mut self,
        len: usize,
        next: impl Fn(&'a ChannelWriteHalf<client::Msg>, usize) -> F,
    ) -> io::Result<()>
    where
        F: Future<Output = Option<(usize, SendFuture<'a>)>>,
    {
        let (tx, rt) = (&self.tx, &self.rt);
        let mut inflight: Option<(usize, SendFuture<'a>)> = None;
        let res = self.pacer.run(len, |at| {
            rt.block_on(async {
                if inflight.is_none() {
                    inflight = next(tx, at).await;
                }
                let Some((n, fut)) = &mut inflight else {
                    tokio::time::sleep(WINDOW_TICK).await;
                    return Ok(0);
                };
                let Ok(done) = tokio::time::timeout(POLL, fut).await else {
                    return Ok(0);
                };
                let n = *n;
                inflight = None;
                done.map(|()| n).map_err(io::Error::other)
            })
        });
        if res.is_err() && inflight.is_some() {
            self.broken.store(true, Ordering::Relaxed);
        }
        res.map_err(|e| e.source)
    }
}

impl TransportWrite for SshWrite {
    fn set_ssh_forwards(&mut self, forwards: Vec<SshForward>) -> io::Result<()> {
        self.rt.block_on(self.forwards.replace(&forwards))?;
        *self.rules.lock().unwrap() = forwards;
        Ok(())
    }

    fn set_cancel(&mut self, cancel: Arc<AtomicBool>) {
        self.pacer.set_cancel(cancel);
    }

    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        let bytes = bytes::Bytes::copy_from_slice(data);
        self.transmit(data.len(), |tx, at| {
            let rest = bytes.slice(at..);
            async move {
                // 不超过当前窗口：发送动作因此不会再停下来等窗口，进度始终是准的
                let n = tx.writable_packet_size().await.min(rest.len());
                let send: SendFuture = Box::pin(tx.data_bytes(rest.slice(..n)));
                (n > 0).then_some((n, send))
            }
        })
    }

    fn resize_pty(&mut self, cols: u16, rows: u16) -> io::Result<()> {
        self.transmit(1, |tx, _| async move {
            let send: SendFuture = Box::pin(tx.window_change(cols.into(), rows.into(), 0, 0));
            Some((1, send))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::ConnConfig;

    #[test]
    fn desktop_options_do_not_roundtrip_through_config() {
        let mut config: ConnConfig = serde_json::from_value(serde_json::json!({
            "type":"ssh","host":"localhost","port":22,"username":"test",
            "options":{"key":{"path":"untrusted"},"forwards":[{"local_port":42,"remote_port":43}]}
        }))
        .unwrap();
        let ConnConfig::Ssh { options, .. } = &mut config else {
            unreachable!()
        };
        assert!(options.key.is_none() && options.forwards().is_empty());
        *options = SshOptions::new(
            Some(SshKey {
                path: "test-path".into(),
                passphrase: "test-sequence".into(),
            }),
            vec![],
        );
        assert!(options.validate("password").is_err());
        assert!(config.validate().is_ok());
        let json = serde_json::to_value(&config).unwrap();
        assert!(json.get("options").is_none());
        for rendered in [format!("{config:?}"), json.to_string()] {
            assert!(!rendered.contains("test-sequence") && !rendered.contains("test-path"));
        }
    }

    #[test]
    fn invalid_ports_and_duplicate_listeners_are_rejected() {
        let rule = SshForward {
            local_port: 8080,
            remote_port: 80,
        };
        assert!(forward::validate(&[
            rule,
            SshForward {
                remote_port: 81,
                ..rule
            }
        ])
        .is_err());
        assert!(forward::validate(&[SshForward {
            local_port: 0,
            ..rule
        }])
        .is_err());
        assert!(forward::validate(&[SshForward {
            remote_port: 0,
            ..rule
        }])
        .is_err());
    }
}
