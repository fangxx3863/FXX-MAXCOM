//! 自动重连时认准同一个 USB 串口。
//!
//! 端口名不等于设备：重新插上后可能换名（ttyACM0 → ttyACM1），原来的名字也可能被另一块板占去。
//! 只按名字重连，会不声不响地连到别的设备上。规则：
//! - 名字还在、也还是那个设备：用它；
//! - 换了名字：仅当设备有序列号、且连接时没有第二个一模一样的，才跟过去；
//! - 名字被别的设备占了：等原设备回来，绝不去连；
//! - 例外：刚给它传完固件，应用启动后换成另一个 VID/PID 是常事，允许认它一次（见 [`PortMemory::flashed`]）；
//! - 查不到 USB 身份的端口：和从前一样，只认名字。

use super::{ConnConfig, PortInfo};
use std::io;
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct UsbId {
    vid: u16,
    pid: u16,
    serial: Option<String>,
    /// 一个设备可以带好几个串口，靠接口号区分
    interface: Option<u8>,
}

impl UsbId {
    fn of(p: &PortInfo) -> Option<Self> {
        Some(Self {
            vid: p.vid?,
            pid: p.pid?,
            serial: usable_serial(p.serial_number.as_deref(), cfg!(windows)),
            interface: p.interface,
        })
    }
}

/// 没有序列号的设备，Windows 给出的是实例路径的第一段（"5"、"6" 之类），不能当序列号用
fn usable_serial(s: Option<&str>, windows: bool) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty() && !(windows && s.len() <= 2))
        .map(Into::into)
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Identity {
    id: UsbId,
    /// 连接时没有别的端口与它身份相同
    unique: bool,
}

impl Identity {
    fn of(ports: &[PortInfo], name: &str) -> Option<Self> {
        let id = UsbId::of(ports.iter().find(|p| p.device == name)?)?;
        let twins = ports.iter().filter(|p| UsbId::of(p).as_ref() == Some(&id));
        // macOS 把同一个串口列成 cu.X 与 tty.X 两项
        let twins = twins.filter(|p| style(&p.device) == style(name)).count();
        Some(Self {
            id,
            unique: twins == 1,
        })
    }

    /// 现在该打开哪个端口
    fn locate(&self, ports: &[PortInfo], name: &str) -> Result<String, String> {
        let named = ports.iter().find(|p| p.device == name);
        if named.is_some_and(|p| UsbId::of(p).as_ref() == Some(&self.id)) {
            return Ok(name.into());
        }
        if self.unique && self.id.serial.is_some() {
            let mut same = ports.iter().filter(|p| {
                UsbId::of(p).as_ref() == Some(&self.id) && style(&p.device) == style(name)
            });
            if let (Some(p), None) = (same.next(), same.next()) {
                return Ok(p.device.clone());
            }
        }
        match named {
            Some(p) => Err(format!(
                "{name} 现在是另一个设备{}，正在等待原来的设备（{}）。要改用它，请断开后重新连接",
                UsbId::of(p).map_or(String::new(), |i| format!("（{}）", describe(&i))),
                describe(&self.id)
            )),
            // 连接时枚举得到，现在却没有，就是还没插回来。不能照旧去打开：枚举到打开之间
            // 若恰有别的设备插入并占用这个名字，就连错了
            None => Err(format!("{name} 不存在（{} 未插入）", describe(&self.id))),
        }
    }
}

fn style(name: &str) -> bool {
    name.starts_with("/dev/tty.")
}

fn describe(id: &UsbId) -> String {
    let sn = id.serial.as_ref().map(|s| format!(" 序列号 {s}"));
    format!("{:04X}:{:04X}{}", id.vid, id.pid, sn.unwrap_or_default())
}

fn list_ports() -> Vec<PortInfo> {
    #[cfg(feature = "serial")]
    let ports = super::serial::discover_for_identity();
    #[cfg(not(feature = "serial"))]
    let ports = super::discover_serial_ports();
    #[cfg(test)]
    let ports = {
        let mut ports = ports;
        ports.extend(tests::PLUGGED.lock().unwrap().iter().cloned());
        ports
    };
    ports
}

/// 传输成功后，链路这样稳定地待上一阵，说明连着的就是应用了，不再允许它换身份
const SETTLED: Duration = Duration::from_secs(30);

/// 会话持有：记住刚连上时的设备，重连时据此找端口
pub(crate) struct PortMemory {
    who: Who,
    /// 刚传完固件：bootloader 随后会变成应用，见 [`Self::flashed`]
    flashed: bool,
}

enum Who {
    /// 不是 USB 串口，或还没连上过
    Nobody,
    /// 枚举要花几十毫秒，放在后台做，不耽误接收
    Learning(JoinHandle<Option<Identity>>),
    Known(Identity),
}

impl PortMemory {
    pub fn nothing() -> Self {
        Self {
            who: Who::Nobody,
            flashed: false,
        }
    }

    /// 传输前调用：返回实际该用的配置（端口可能已换名）。只认原来的设备，固件绝不能发给别的
    pub fn locate(&mut self, config: &ConnConfig) -> io::Result<ConnConfig> {
        self.find(config, false)
    }

    /// 重连前调用：同 [`Self::locate`]，但刚传完固件时允许设备换一次身份
    pub fn relocate(&mut self, config: &ConnConfig) -> io::Result<ConnConfig> {
        self.find(config, self.flashed)
    }

    fn find(&mut self, config: &ConnConfig, may_change: bool) -> io::Result<ConnConfig> {
        self.who = match std::mem::replace(&mut self.who, Who::Nobody) {
            Who::Learning(t) => t.join().ok().flatten().map_or(Who::Nobody, Who::Known),
            who => who,
        };
        let mut config = config.clone();
        if let (Who::Known(id), ConnConfig::Serial { port, .. }) = (&self.who, &mut config) {
            let ports = list_ports();
            match id.locate(&ports, port) {
                Ok(at) => *port = at,
                // bootloader 自己重新出现不算（上一支已经认出它），所以它反复重启也不耽误之后认应用
                Err(_) if may_change && ports.iter().any(|p| p.device == *port) => {
                    self.who = Identity::of(&ports, port).map_or(Who::Nobody, Who::Known);
                    self.flashed = false;
                }
                Err(e) => return Err(io::Error::other(e)),
            }
        }
        Ok(config)
    }

    /// 固件已完整送达：设备会重启进应用，VID/PID 多半不同，而端口名往往不变。
    /// 重启可能在会话恢复之后才发生，bootloader 也可能先重新出现一两次，所以要记着，而不是只在恢复时放宽
    pub fn flashed(&mut self) {
        self.flashed = true;
    }

    /// 链路保持了 `up` 之后断开
    pub fn dropped(&mut self, up: Duration) {
        self.flashed &= up < SETTLED;
    }

    /// 连接成功：还不认得的（第一次连上，或会话从「已掉线」开始），现在记住
    pub fn opened(&mut self, config: &ConnConfig) {
        let (Who::Nobody, ConnConfig::Serial { port, .. }) = (&self.who, config) else {
            return;
        };
        let port = port.clone();
        self.who = std::thread::Builder::new()
            .name("port-ident".into())
            .spawn(move || Identity::of(&list_ports(), &port))
            .map_or(Who::Nobody, Who::Learning);
    }
}

/// 设备换了端口名时给用户的说明
pub(crate) fn moved(from: &ConnConfig, to: &ConnConfig) -> Option<String> {
    match (from, to) {
        (ConnConfig::Serial { port: a, .. }, ConnConfig::Serial { port: b, .. }) if a != b => {
            Some(format!("设备重新插入后端口由 {a} 变为 {b}，已自动跟随"))
        }
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 测试「插上」的端口，与真实枚举到的并列。各测试用各自的名字，可以同时进行
    pub static PLUGGED: Mutex<Vec<PortInfo>> = Mutex::new(Vec::new());

    /// 把端口 `name` 换成 `pid` / `sn` 的设备；`None` = 拔掉
    pub fn plug(name: &str, dev: Option<(u16, &str)>) {
        let mut all = PLUGGED.lock().unwrap();
        all.retain(|p| p.device != name);
        all.extend(dev.map(|(pid, sn)| usb(name, pid, sn, 0)));
    }

    fn serial(port: &str) -> ConnConfig {
        let v = serde_json::json!({ "type": "serial", "port": port, "baud": 115200 });
        serde_json::from_value(v).unwrap()
    }

    fn at(r: io::Result<ConnConfig>) -> Option<String> {
        match r {
            Ok(ConnConfig::Serial { port, .. }) => Some(port),
            _ => None,
        }
    }

    const BOOT: Option<(u16, &str)> = Some((0xB007, "SN-F"));
    const APP: Option<(u16, &str)> = Some((0x5740, "SN-F"));
    const OTHER: Option<(u16, &str)> = Some((0x5740, "SN-X"));

    #[test]
    fn a_flashed_device_may_change_its_identity_once() {
        let (name, cfg) = ("F0", serial("F0"));
        let mut m = PortMemory::nothing();
        plug(name, BOOT);
        m.opened(&cfg);
        assert_eq!(at(m.relocate(&cfg)).as_deref(), Some(name));
        // 没传过固件：换了身份就不是它
        plug(name, APP);
        assert!(at(m.relocate(&cfg)).is_none());

        m.flashed();
        assert!(at(m.locate(&cfg)).is_none(), "再传一次之前仍然只认原设备");
        plug(name, None);
        assert!(at(m.relocate(&cfg)).is_none(), "还没回来，接着等");
        // bootloader 重启了几次，每次都连上过一会儿
        plug(name, BOOT);
        for _ in 0..3 {
            assert!(at(m.relocate(&cfg)).is_some());
            m.opened(&cfg);
            m.dropped(Duration::from_secs(3));
        }
        plug(name, APP);
        assert!(at(m.relocate(&cfg)).is_some(), "应用启动了");
        m.opened(&cfg);
        assert!(at(m.locate(&cfg)).is_some(), "从此认的是应用");
        for dev in [BOOT, OTHER] {
            plug(name, dev);
            assert!(at(m.relocate(&cfg)).is_none(), "只能换一次");
        }
        plug(name, None);
    }

    #[test]
    fn a_flashed_device_keeps_its_identity_once_settled_or_when_found_elsewhere() {
        let (name, cfg) = ("G0", serial("G0"));
        let boot = Some((0xB007, "SN-G"));
        let known = || {
            plug(name, boot);
            let mut m = PortMemory::nothing();
            m.opened(&cfg);
            assert!(at(m.locate(&cfg)).is_some());
            m.flashed();
            m
        };
        // 链路稳定过一阵之后，占了这个名字的就是别的设备
        let mut m = known();
        m.dropped(SETTLED);
        plug(name, OTHER);
        assert!(at(m.relocate(&cfg)).is_none());
        // 原设备换了名字、旧名字给了别人：跟原设备走
        let mut m = known();
        plug(name, OTHER);
        plug("G1", boot);
        assert_eq!(at(m.relocate(&cfg)).as_deref(), Some("G1"));
        plug("G1", None);
        assert!(at(m.relocate(&cfg)).is_some());
        plug(name, None);
    }

    /// 序列号要长于两个字符：更短的在 Windows 上不算数（见 `usable_serial`）
    fn usb(name: &str, pid: u16, sn: &str, itf: u8) -> PortInfo {
        PortInfo {
            device: name.into(),
            description: String::new(),
            usb_product: None,
            system_generic: false,
            port_type: "usb".into(),
            vid: Some(0x1A86),
            pid: Some(pid),
            serial_number: (!sn.is_empty()).then(|| sn.into()),
            manufacturer: None,
            interface: Some(itf),
        }
    }

    fn plain(name: &str) -> PortInfo {
        PortInfo {
            vid: None,
            pid: None,
            interface: None,
            port_type: "unknown".into(),
            ..usb(name, 0, "", 0)
        }
    }

    #[test]
    fn display_names_are_not_reconnect_identity() {
        let mut device = usb("COM7", 0x5740, "SN-A", 2);
        let original = UsbId::of(&device);
        device.usb_product = Some("Custom board".into());
        device.description = "USB Serial Device (COM7)".into();
        device.system_generic = true;
        assert_eq!(UsbId::of(&device), original);
    }

    #[test]
    fn follows_the_device_not_the_name() {
        let me = Identity::of(&[usb("A0", 1, "SN-1", 0), usb("A1", 1, "SN-2", 0)], "A0").unwrap();
        assert_eq!(me.locate(&[usb("A0", 1, "SN-1", 0)], "A0").unwrap(), "A0");
        // 换了名字，且原名被别人占了
        let now = [usb("A0", 1, "SN-2", 0), usb("A5", 1, "SN-1", 0)];
        assert_eq!(me.locate(&now, "A0").unwrap(), "A5");
        // 只有别人在：不连，并说明是谁
        let e = me.locate(&[usb("A0", 1, "SN-2", 0)], "A0").unwrap_err();
        assert!(e.contains("SN-1") && e.contains("SN-2"), "{e}");
        // 同一型号、另一个 PID（bootloader）也不是它
        assert!(me.locate(&[usb("A0", 2, "SN-1", 0)], "A0").is_err());
        // 没插着：不去打开，免得恰好碰上刚插入的别的设备
        assert!(me.locate(&[], "A0").is_err());
        assert!(me.locate(&[plain("X")], "A0").is_err());
    }

    #[test]
    fn without_a_distinct_serial_number_stays_with_the_name() {
        // 没有序列号
        let me = Identity::of(&[usb("A0", 1, "", 0)], "A0").unwrap();
        assert!(me.locate(&[usb("A1", 1, "", 0)], "A0").is_err());
        assert_eq!(me.locate(&[usb("A0", 1, "", 0)], "A0").unwrap(), "A0");
        assert!(me.locate(&[usb("A0", 9, "", 0)], "A0").is_err());
        // 廉价转接板的序列号常常全都一样：拔掉一个，不能跑去连另一个
        let both = [usb("A0", 1, "0001", 0), usb("A1", 1, "0001", 0)];
        let me = Identity::of(&both, "A0").unwrap();
        assert!(me.locate(&both[1..], "A0").is_err());
        // 后来才冒出两个一样的：分不清就不猜
        let me = Identity::of(&both[..1], "A0").unwrap();
        let two = [usb("A2", 1, "0001", 0), usb("A3", 1, "0001", 0)];
        assert!(me.locate(&two, "A0").is_err());
    }

    #[test]
    fn multi_port_device_keeps_the_same_interface() {
        let me = Identity::of(&[usb("A0", 1, "SN-1", 0), usb("A1", 1, "SN-1", 2)], "A1").unwrap();
        let now = [usb("A1", 1, "SN-1", 0), usb("A2", 1, "SN-1", 2)];
        assert_eq!(me.locate(&now, "A1").unwrap(), "A2");
    }

    #[test]
    fn macos_names_come_in_pairs() {
        let pair = |n: &str| {
            [
                usb(&format!("/dev/cu.{n}"), 1, "SN-1", 0),
                usb(&format!("/dev/tty.{n}"), 1, "SN-1", 0),
            ]
        };
        let me = Identity::of(&pair("a"), "/dev/cu.a").unwrap();
        assert_eq!(me.locate(&pair("b"), "/dev/cu.a").unwrap(), "/dev/cu.b");
    }

    #[test]
    fn ports_without_usb_identity_are_left_alone() {
        assert_eq!(Identity::of(&[plain("COM1")], "COM1"), None);
        assert_eq!(Identity::of(&[plain("COM1")], "/dev/pts/3"), None);
    }

    #[test]
    fn windows_placeholder_is_not_a_serial_number() {
        assert_eq!(usable_serial(Some("5"), true), None);
        assert_eq!(usable_serial(Some("5"), false).as_deref(), Some("5"));
        assert_eq!(usable_serial(Some(" "), false), None);
        let real = usable_serial(Some("A702TB52A"), true);
        assert_eq!(real.as_deref(), Some("A702TB52A"));
    }
}
