//! SSH 传输回环测试：进程内起一个最小 russh 服务端，不需要系统 sshd / 网络 / 权限。
//!
//! 盯的是「一端慢下来时另一端还能不能动」：发送窗口耗尽、对端不读、认证迟迟不回。

use maxcom_engine::session::{ConnState, LogEntryDto, SendPayload};
use maxcom_engine::session::{SessionEvents, SessionManager};
use maxcom_engine::transport::ssh::{SshForward, SshKey, SshOptions};
use maxcom_engine::transport::ConnConfig;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::{Cipher, Kdf, LineEnding, PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session};
use russh::{Channel, ChannelId, Pty};
use std::io::{Read, Seek, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Recorder(Mutex<Vec<u8>>);

impl SessionEvents for Recorder {
    fn raw(&self, data: &[u8]) {
        self.0.lock().unwrap().extend_from_slice(data);
    }
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, _: &ConnState) {}
}

/// 服务端开关与观测点
#[derive(Default)]
struct Ctl {
    /// 置位后收到数据既不读走也不应答（远端程序不读 stdin）
    mute: AtomicBool,
    /// 置位后认证一直不回
    hold_auth: AtomicBool,
    /// 让服务端在下一次收到数据时主动断开一次
    disconnect_once: AtomicBool,
    auths: AtomicUsize,
    /// 依次记录 pty 申请与窗口变更的 (列, 行)
    sizes: Mutex<Vec<(u32, u32)>>,
    /// direct-tcpip 的目标仅做记录，由已有的 data 回调原样回显，不连接外部端口。
    destinations: Mutex<Vec<(String, u32)>>,
}

struct Handler(Arc<Ctl>);

impl server::Handler for Handler {
    type Error = russh::Error;

    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        self.0.auths.fetch_add(1, Ordering::SeqCst);
        while self.0.hold_auth.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        Ok(Auth::Accept)
    }

    async fn auth_publickey(&mut self, user: &str, key: &PublicKey) -> Result<Auth, Self::Error> {
        let expected = PrivateKey::from(Ed25519Keypair::from_seed(&[9; 32]));
        Ok(if user == "u" && key == expected.public_key() {
            Auth::Accept
        } else {
            Auth::reject()
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn channel_open_direct_tcpip(
        &mut self,
        _: Channel<Msg>,
        host: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.0
            .destinations
            .lock()
            .unwrap()
            .push((host.into(), port));
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_session(
        &mut self,
        _: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn pty_request(
        &mut self,
        ch: ChannelId,
        _: &str,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        self.0.sizes.lock().unwrap().push((cols, rows));
        s.channel_success(ch)
    }

    async fn window_change_request(
        &mut self,
        _: ChannelId,
        cols: u32,
        rows: u32,
        _: u32,
        _: u32,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.0.sizes.lock().unwrap().push((cols, rows));
        Ok(())
    }

    async fn data(
        &mut self,
        ch: ChannelId,
        data: &[u8],
        s: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.0.disconnect_once.swap(false, Ordering::SeqCst) {
            return s.disconnect(russh::Disconnect::ByApplication, "test", "en");
        }
        while self.0.mute.load(Ordering::SeqCst) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        s.data(ch, data.to_vec())
    }
}

/// 起服务端，返回 (端口, 开关)。线程随测试进程退出。
fn serve() -> (u16, Arc<Ctl>) {
    let ctl = Arc::new(Ctl::default());
    let c = ctl.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async move {
            let config = Arc::new(server::Config {
                keys: vec![Ed25519Keypair::from_seed(&[7; 32]).into()],
                ..Default::default()
            });
            let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            tx.send(l.local_addr().unwrap().port()).unwrap();
            while let Ok((s, _)) = l.accept().await {
                let (config, h) = (config.clone(), Handler(c.clone()));
                tokio::spawn(async move {
                    if let Ok(run) = server::run_stream(config, s, h).await {
                        let _ = run.await;
                    }
                });
            }
        });
    });
    (rx.recv().unwrap(), ctl)
}

fn cfg(port: u16) -> ConnConfig {
    configured(port, "p", SshOptions::default())
}

fn configured(port: u16, password: &str, options: SshOptions) -> ConnConfig {
    ConnConfig::Ssh {
        host: "127.0.0.1".into(),
        port,
        username: "u".into(),
        password: password.into(),
        options,
        cols: Some(80),
        rows: Some(24),
    }
}

fn session() -> (Arc<Recorder>, Arc<SessionManager>) {
    let rec = Arc::new(Recorder::default());
    (rec.clone(), Arc::new(SessionManager::new(rec)))
}

fn wait_until(cond: impl Fn() -> bool, timeout: Duration) -> bool {
    let t = Instant::now();
    while !cond() {
        if t.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

fn text(n: usize) -> SendPayload {
    let line = "0123456789abcdefghijklmnopqrstuvw\n";
    SendPayload {
        text: Some(line.repeat(n / line.len() + 1)[..n].into()),
        hex: None,
        newline: "none".into(),
        echo: false,
    }
}

/// 在后台线程执行并限时取回结果：被测代码一旦死锁，测试要失败而不是跟着挂住
fn bounded<T: Send + 'static>(
    limit: Duration,
    what: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(f()));
    rx.recv_timeout(limit)
        .unwrap_or_else(|_| panic!("{what} 未在 {limit:?} 内返回"))
}

/// 密钥只用测试种子临时生成，断言失败时也删除，不依赖用户的 ~/.ssh。
#[test]
fn explicit_identity_accepts_plain_and_encrypted_keys() {
    struct TempKey(std::path::PathBuf);
    impl Drop for TempKey {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let (port, ctl) = serve();
    let path = std::env::temp_dir().join(format!("maxcom-key-{}-{port}", std::process::id()));
    let mut file = std::fs::File::create_new(&path).unwrap();
    let key_file = TempKey(path);
    let key = PrivateKey::from(Ed25519Keypair::from_seed(&[9; 32]));
    let login = |passphrase: &str| {
        let identity = SshKey {
            path: key_file.0.to_string_lossy().into_owned(),
            passphrase: passphrase.into(),
        };
        configured(port, "", SshOptions::new(Some(identity), vec![]))
    };
    key.write_openssh(&mut file, LineEnding::LF).unwrap();
    let (_, mgr) = session();
    mgr.connect(login("")).unwrap();
    mgr.disconnect();

    let kdf = Kdf::Bcrypt {
        salt: vec![3; 16],
        rounds: 16,
    };
    file.rewind().unwrap();
    file.set_len(0).unwrap();
    key.encrypt_with(Cipher::Aes256Ctr, kdf, 123, "test passphrase")
        .unwrap()
        .write_openssh(&mut file, LineEnding::LF)
        .unwrap();
    drop(file);
    let error = mgr.connect(login("incorrect phrase")).unwrap_err();
    assert!(!error.contains("incorrect phrase"));
    mgr.connect(login("test passphrase")).unwrap();
    assert_eq!(ctl.auths.load(Ordering::SeqCst), 0, "不应退回密码认证");
    mgr.disconnect();
}

fn forward() -> SshForward {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    SshForward {
        local_port: listener.local_addr().unwrap().port(),
        remote_port: 8080,
    }
}

fn echo(port: u16) -> TcpStream {
    let mut stream =
        TcpStream::connect_timeout(&(Ipv4Addr::LOCALHOST, port).into(), 2 * SEC).unwrap();
    stream.set_read_timeout(Some(2 * SEC)).unwrap();
    stream.write_all(b"abc\0xyz").unwrap();
    let mut data = [0; 7];
    stream.read_exact(&mut data).unwrap();
    assert_eq!(&data, b"abc\0xyz");
    stream
}

fn assert_stopped(mut stream: TcpStream, port: u16) {
    match stream.read(&mut [0]) {
        Ok(0) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
            ) => {}
        other => panic!("已有转发未停止：{other:?}"),
    }
    let addr = (Ipv4Addr::LOCALHOST, port).into();
    assert!(wait_until(
        || TcpStream::connect_timeout(&addr, SEC / 4).is_err(),
        2 * SEC
    ));
}

#[test]
fn live_forwards_are_atomic_and_stop_existing_streams() {
    let (port, ctl) = serve();
    let (_, mgr) = session();
    mgr.connect(cfg(port)).unwrap();
    let rule = forward();
    mgr.set_ssh_forwards(vec![rule]).unwrap();
    let stream = echo(rule.local_port);
    assert_eq!(
        *ctl.destinations.lock().unwrap(),
        [("127.0.0.1".into(), 8080)]
    );

    let busy = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let conflict = SshForward {
        local_port: busy.local_addr().unwrap().port(),
        remote_port: 9090,
    };
    let extra = forward();
    assert!(mgr.set_ssh_forwards(vec![extra, conflict]).is_err());
    TcpListener::bind((Ipv4Addr::LOCALHOST, extra.local_port)).expect("新监听没有回滚");
    drop(echo(rule.local_port)); // 原监听仍可接受连接
    mgr.set_ssh_forwards(vec![]).unwrap();
    assert_stopped(stream, rule.local_port);
    assert!(mgr.is_connected());
    mgr.disconnect();
}

#[test]
fn reconnect_restores_only_the_latest_forwards() {
    let (port, ctl) = serve();
    let (_, mgr) = session();
    mgr.set_reconnect_delay_ms(50);
    let old = forward();
    mgr.connect(configured(port, "p", SshOptions::new(None, vec![old])))
        .unwrap();
    let new = forward();
    mgr.set_ssh_forwards(vec![new]).unwrap();
    // 占住已删除的端口。若重连仍试图恢复旧配置，就不能成功。
    let _occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, old.local_port)).unwrap();
    ctl.disconnect_once.store(true, Ordering::SeqCst);
    mgr.send(&text(1)).unwrap();
    assert!(wait_until(
        || ctl.auths.load(Ordering::SeqCst) >= 2 && mgr.conn_state().connected,
        5 * SEC
    ));
    drop(echo(new.local_port));
    mgr.disconnect();
}

#[test]
fn cancelled_login_releases_port_and_disconnect_stops_forward() {
    let (port, ctl) = serve();
    let (_, mgr) = session();
    let rule = forward();
    let config = configured(port, "p", SshOptions::new(None, vec![rule]));
    ctl.hold_auth.store(true, Ordering::SeqCst);
    mgr.begin_connect(config.clone()).unwrap();
    assert!(wait_until(
        || ctl.auths.load(Ordering::SeqCst) == 1,
        5 * SEC
    ));
    assert!(mgr.cancel_connect());
    ctl.hold_auth.store(false, Ordering::SeqCst);
    assert!(wait_until(
        || TcpListener::bind((Ipv4Addr::LOCALHOST, rule.local_port)).is_ok(),
        2 * SEC
    ));
    mgr.connect(config).unwrap();
    let stream = echo(rule.local_port);
    mgr.disconnect();
    assert_stopped(stream, rule.local_port);
}

/// 对端边收边回、总量超过窗口：写端等窗口时读端必须照常收，否则双方互等。
#[test]
fn echoing_peer_beyond_window_does_not_deadlock() {
    let (port, _ctl) = serve();
    let (rec, mgr) = session();
    mgr.connect(cfg(port)).unwrap();
    let p = text(5 << 20); // 双方窗口各约 2 MiB
    let want = p.text.clone().unwrap();
    let m = mgr.clone();
    let n = bounded(20 * SEC, "send", move || m.send(&p)).unwrap();
    assert_eq!(n, want.len());
    wait_until(|| rec.0.lock().unwrap().len() >= want.len(), 20 * SEC);
    assert!(*rec.0.lock().unwrap() == want.as_bytes(), "回显内容不一致");
    bounded(2 * SEC, "disconnect", move || mgr.disconnect());
}

/// 远端程序不读输入：发送等着，但断开必须及时，且等着的发送随之结束。
#[test]
fn disconnect_aborts_send_waiting_for_window() {
    let (port, ctl) = serve();
    ctl.mute.store(true, Ordering::SeqCst);
    let (_rec, mgr) = session();
    mgr.connect(cfg(port)).unwrap();
    let (tx, rx) = mpsc::channel();
    let m = mgr.clone();
    std::thread::spawn(move || tx.send(m.send(&text(8 << 20))));
    assert!(
        rx.recv_timeout(SEC / 2).is_err(),
        "前提不成立：发送没有堵住"
    );
    let m = mgr.clone();
    bounded(2 * SEC, "disconnect", move || m.disconnect());
    let sent = rx.recv_timeout(SEC).expect("断开后发送仍未返回");
    assert!(sent.is_err());
}

/// 握手期间改了窗口：连上后远端必须拿到新尺寸，而不是发起连接时的那个。
#[test]
fn resize_during_handshake_reaches_remote() {
    let (port, ctl) = serve();
    ctl.hold_auth.store(true, Ordering::SeqCst);
    let (_rec, mgr) = session();
    mgr.begin_connect(cfg(port)).unwrap();
    assert!(wait_until(
        || ctl.auths.load(Ordering::SeqCst) == 1,
        5 * SEC
    ));
    mgr.resize_pty(132, 50).unwrap();
    ctl.hold_auth.store(false, Ordering::SeqCst);
    let last = || ctl.sizes.lock().unwrap().last().copied();
    assert!(
        wait_until(|| last() == Some((132, 50)), 5 * SEC),
        "远端停在 {:?}",
        last()
    );
    mgr.disconnect();
}

/// 文件传输会重开链路：之后的 shell 应是窗口现在的尺寸，不是最初连接时的
#[test]
fn modem_transfer_keeps_window_size() {
    use maxcom_engine::transport::ModemProtocol;
    let file = std::env::temp_dir().join(format!("maxcom-modem-size-{}", std::process::id()));
    std::fs::write(&file, [0u8; 64]).unwrap();
    let (port, ctl) = serve();
    let (_rec, mgr) = session();
    mgr.connect(cfg(port)).unwrap();
    mgr.resize_pty(132, 50).unwrap();
    let count = || ctl.sizes.lock().unwrap().len();
    assert!(wait_until(|| count() == 2, 5 * SEC));

    let m = mgr.clone();
    let path = file.to_string_lossy().into_owned();
    let res = mgr.modem_transfer(ModemProtocol::Xmodem, path, |_| m.cancel_modem_transfer());
    assert_eq!(res.unwrap_err(), "cancelled");
    assert!(wait_until(|| count() == 4, 5 * SEC));
    // 前两个是最初的连接与改尺寸，后两个是临时链路与恢复的会话
    assert_eq!(ctl.sizes.lock().unwrap()[2..], [(132, 50), (132, 50)]);
    mgr.disconnect();
    let _ = std::fs::remove_file(file);
}

/// 为文件传输重开链路时取消（认证迟迟不回）：报统一的 "cancelled"，且原会话要恢复。
#[test]
fn modem_cancel_while_opening_link_restores_session() {
    use maxcom_engine::session::ConnPhase;
    use maxcom_engine::transport::ModemProtocol;
    let file = std::env::temp_dir().join(format!("maxcom-modem-ssh-{}", std::process::id()));
    std::fs::write(&file, [0u8; 64]).unwrap();
    let path = file.to_string_lossy().into_owned();
    let (port, ctl) = serve();
    let (_rec, mgr) = session();
    mgr.connect(cfg(port)).unwrap();

    ctl.hold_auth.store(true, Ordering::SeqCst);
    let (tx, rx) = mpsc::channel();
    let m = mgr.clone();
    let p = path.clone();
    std::thread::spawn(move || tx.send(m.modem_transfer(ModemProtocol::Xmodem, p, |_| {})));
    assert!(wait_until(
        || ctl.auths.load(Ordering::SeqCst) == 2,
        5 * SEC
    ));
    mgr.cancel_modem_transfer();
    std::thread::sleep(Duration::from_millis(100));
    ctl.hold_auth.store(false, Ordering::SeqCst);
    let res = rx.recv_timeout(5 * SEC).expect("取消后未返回");
    assert_eq!(res.unwrap_err(), "cancelled");
    assert!(
        wait_until(|| mgr.conn_state().phase == ConnPhase::Connected, 5 * SEC),
        "会话未恢复"
    );

    // 文件打不开：根本不该动现有连接
    let e = mgr.modem_transfer(ModemProtocol::Xmodem, path + ".missing", |_| {});
    assert!(e.unwrap_err().contains("打开文件失败"));
    assert_eq!(mgr.conn_state().phase, ConnPhase::Connected);
    mgr.disconnect();
    let _ = std::fs::remove_file(file);
}
