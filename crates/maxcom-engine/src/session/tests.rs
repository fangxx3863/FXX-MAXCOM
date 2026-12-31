mod usb_hs;

use super::*;
use crate::transport::TransportWrite;
use crossbeam_channel::bounded;
use std::io;

#[derive(Default)]
struct Pins(Vec<(&'static str, bool)>);

impl TransportWrite for Pins {
    fn write_all(&mut self, _: &[u8]) -> io::Result<()> {
        Ok(())
    }
    fn set_dtr(&mut self, on: bool) -> io::Result<()> {
        self.0.push(("dtr", on));
        Ok(())
    }
    fn set_rts(&mut self, on: bool) -> io::Result<()> {
        self.0.push(("rts", on));
        Ok(())
    }
}

/// 只重放用户设过的：没碰过的线保持系统打开端口时的电平，乱动可能让板子复位
#[test]
fn only_lines_the_user_set_are_replayed() {
    let mut pins = Pins::default();
    ControlLines::default().apply(&mut pins);
    assert!(pins.0.is_empty());
    ControlLines {
        dtr: Some(true),
        rts: None,
    }
    .apply(&mut pins);
    assert_eq!(pins.0, [("dtr", true)]);
}

/// 放开设备很慢的链路（探针固件卡死时就是这样）：立即掉线，`Drop` 要等放行
struct SlowRelease(crossbeam_channel::Receiver<()>);
impl crate::transport::TransportRead for SlowRelease {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        Err(io::ErrorKind::BrokenPipe.into())
    }
}
impl Drop for SlowRelease {
    fn drop(&mut self) {
        let _ = self.0.recv_timeout(Duration::from_secs(10));
    }
}

/// 设备还没放开时的状态：自动重连的要马上显示出来；不重连的要等放开，那时才能再连
#[test]
fn a_lost_link_is_shown_before_a_slow_release_only_when_reconnecting() {
    for auto in [true, false] {
        let mgr = SessionManager::new(Arc::new(Quiet));
        mgr.set_auto_reconnect(auto);
        let v = serde_json::json!({ "type": "tcp_client", "host": "127.0.0.1", "port": 9 });
        let (go, wait) = bounded(1);
        let pair = crate::transport::ConnPair {
            read: Box::new(SlowRelease(wait)),
            write: Box::new(Pins::default()),
            label: "slow".into(),
        };
        let mut active = mgr.active.lock().unwrap();
        let cfg = serde_json::from_value(v).unwrap();
        mgr.install(&mut active, cfg, pair, ControlLines::default(), true, None)
            .unwrap();
        let status = active.as_ref().unwrap().status.clone();
        drop(active);
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(status.reconnecting.load(Ordering::Relaxed), auto);
        assert_eq!(status.link.load(Ordering::Relaxed), !auto);
        assert!(status.is_alive());
        go.send(()).unwrap();
        mgr.disconnect();
    }
}

struct Quiet;
impl SessionEvents for Quiet {
    fn raw(&self, _: &[u8]) {}
    fn entries(&self, _: &[LogEntryDto]) {}
    fn state(&self, _: &ConnState) {}
}

/// 会话认得的 USB 设备已不在这个端口名上（拔掉了，或名字给了别的板子）：
/// 固件一个字节也不能发出去，会话也不能改连过去
#[cfg(all(unix, feature = "serial"))]
#[test]
fn files_never_go_to_another_device_on_the_same_port_name() {
    use crate::transport::port_ident::tests::plug;
    use serialport::SerialPort;
    use std::io::Read;

    let (mut dev, slave) = serialport::TTYPort::pair().unwrap();
    let name = slave.name().unwrap();
    let v = serde_json::json!({ "type": "serial", "port": name, "baud": 115200 });
    plug(&name, Some((0x5740, "SN-1")));
    let mgr = Arc::new(SessionManager::new(Arc::new(Quiet)));
    mgr.connect(serde_json::from_value(v).unwrap()).unwrap();
    std::thread::sleep(Duration::from_millis(300)); // 认设备在后台进行
    plug(&name, Some((0x5740, "SN-2")));

    let file = std::env::temp_dir().join(format!("maxcom-other-{}", std::process::id()));
    std::fs::write(&file, b"firmware").unwrap();
    let proto = crate::transport::ModemProtocol::Zmodem; // 由发送方先开口
    let e = mgr
        .modem_transfer(proto, file.to_string_lossy().into(), |_| {})
        .unwrap_err();
    let _ = std::fs::remove_file(file);
    plug(&name, None);
    assert!(e.contains("SN-1"), "要说清在等哪个设备: {e}");
    assert!(!mgr.conn_state().connected, "不得改连占用该名字的设备");
    dev.set_timeout(Duration::from_millis(100)).unwrap();
    assert_eq!(dev.read(&mut [0; 64]).unwrap_or(0), 0, "不得发出任何数据");
    mgr.disconnect();
}

/// 名字固定的 USB 串口板：bootloader 与应用是同一个名字、不同的 PID
#[cfg(all(unix, feature = "serial"))]
struct Board {
    port: std::path::PathBuf,
    sn: String,
    /// 设备端与系统端。后者要一直有人开着，前者才读得到东西
    link: Option<(serialport::TTYPort, serialport::TTYPort)>,
}

#[cfg(all(unix, feature = "serial"))]
impl Board {
    const BOOT: u16 = 0xB007;
    const APP: u16 = 0x5740;

    fn new(tag: &str) -> Self {
        let port = format!("maxcom-board-{tag}-{}", std::process::id());
        let mut me = Self {
            port: std::env::temp_dir().join(port),
            sn: format!("SN-{tag}"),
            link: None,
        };
        me.start(Self::BOOT);
        me
    }

    fn name(&self) -> &str {
        self.port.to_str().unwrap()
    }

    fn start(&mut self, pid: u16) {
        use serialport::SerialPort;
        let (mut dev, slave) = serialport::TTYPort::pair().unwrap();
        dev.set_timeout(Duration::from_millis(20)).unwrap();
        std::os::unix::fs::symlink(slave.name().unwrap(), &self.port).unwrap();
        crate::transport::port_ident::tests::plug(self.name(), Some((pid, &self.sn)));
        self.link = Some((dev, slave));
    }

    fn stop(&mut self) {
        crate::transport::port_ident::tests::plug(self.name(), None);
        let _ = std::fs::remove_file(&self.port);
        self.link = None;
    }

    /// XMODEM 收一个文件
    fn receive(&mut self) {
        use std::io::{Read, Write};
        let dev = &mut self.link.as_mut().unwrap().0;
        let mut body = 0;
        loop {
            let mut b = [0];
            match dev.read(&mut b) {
                Ok(1) if body > 0 => body -= 1,
                Ok(1) if b[0] == 1 => body = 132,
                Ok(1) if b[0] == 4 => return dev.write_all(&[6]).unwrap(),
                Ok(_) => continue,
                Err(_) => {
                    let _ = dev.write_all(b"C");
                    continue;
                }
            }
            if body == 0 {
                dev.write_all(&[6]).unwrap();
            }
        }
    }
}

#[cfg(all(unix, feature = "serial"))]
impl Drop for Board {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 传完固件后，会话要一直跟到应用里去：不论设备等多久才复位（会话可能已经连回 bootloader 上），
/// 也不论 bootloader 先重新出现过几次
#[cfg(all(unix, feature = "serial"))]
#[test]
fn a_session_follows_the_board_from_bootloader_to_application() {
    // 收完多久复位；其间 bootloader 又出现几次；掉电多久
    let cases = [
        (20, 0, 300),
        (100, 0, 300),
        (800, 0, 300),
        (100, 2, 300),
        (20, 1, 2500), // 恢复时设备不在：会话从「已掉线」开始
    ];
    std::thread::scope(|s| {
        for (i, case) in cases.into_iter().enumerate() {
            s.spawn(move || follow(i, case));
        }
    });

    fn follow(i: usize, (reset, again, off): (u64, u32, u64)) {
        let ms = Duration::from_millis;
        let mut board = Board::new(&format!("follow{i}"));
        let v = serde_json::json!({ "type": "serial", "port": board.name(), "baud": 115200 });
        let mgr = Arc::new(SessionManager::new(Arc::new(Quiet)));
        mgr.reconnect_delay_ms.store(100, Ordering::Relaxed);
        mgr.connect(serde_json::from_value(v).unwrap()).unwrap();
        std::thread::sleep(ms(300));
        let file = std::env::temp_dir().join(format!("maxcom-fw{i}-{}", std::process::id()));
        std::fs::write(&file, vec![7u8; 1000]).unwrap();
        let dev = std::thread::spawn(move || {
            board.receive();
            std::thread::sleep(ms(reset));
            for _ in 0..again {
                board.stop();
                std::thread::sleep(ms(off));
                board.start(Board::BOOT);
                std::thread::sleep(ms(1500));
            }
            board.stop();
            std::thread::sleep(ms(off));
            board.start(Board::APP);
            board
        });
        let proto = crate::transport::ModemProtocol::Xmodem;
        let path = file.to_string_lossy().into_owned();
        assert_eq!(mgr.modem_transfer(proto, path.clone(), |_| {}), Ok(()));
        let mut board = dev.join().unwrap();
        let t0 = std::time::Instant::now();
        while !mgr.conn_state().connected {
            let st = mgr.conn_state();
            assert!(
                t0.elapsed() < ms(10_000),
                "复位 {reset} 出现 {again}: {st:?}"
            );
            std::thread::sleep(ms(50));
        }
        // 从此认的是应用：换成别的设备就不再跟，固件也不发给它
        std::thread::sleep(ms(700));
        board.stop();
        board.sn = "SN-other".into();
        board.start(Board::APP);
        std::thread::sleep(ms(1500));
        assert!(!mgr.conn_state().connected, "复位 {reset} 出现 {again}");
        assert!(mgr.modem_transfer(proto, path, |_| {}).is_err());
        let _ = std::fs::remove_file(file);
        mgr.disconnect();
    }
}
