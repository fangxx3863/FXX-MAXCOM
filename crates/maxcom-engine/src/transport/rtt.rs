//! probe-rs RTT（Real-Time Transfer）打印传输。
//!
//! 通过调试探针（J-Link / ST-Link / CMSIS-DAP / nRF 等，依赖 probe-rs）附着到目标芯片
//! 内存，读取 RTT 控制块中的 ring buffer，实现目标 `printf`-style 日志的实时打印。
//!
//! 方向：
//! - **读**：up channel（目标 → 主机），默认 0。
//! - **写**：down channel（主机 → 目标），默认 0；目标未暴露该通道时发送会报错。
//!
//! probe-rs 的 RTT 读/写均为**非阻塞**（能传多少传多少，立即返回）；附着重试、空闲轮询、
//! 缓冲区满时的续写都在 [`super::rtt_link`]，本文件只做 probe-rs 侧的访问。
//!
//! 依赖提示：probe-rs 使用 `nusb`（纯 Rust USB）枚举常见探针；`cmsisdap_v1`（HID）为可选。

use super::probe_lease::{self, ProbeLease};
use super::rtt_link::{self, AttachError, RttIo};
use super::rtt_scan::{self, Candidate, Desc, Scanner, HEADER};
use super::ConnPair;
use probe_rs::config::{Registry, TargetSelector};
use probe_rs::probe::list::Lister;
use probe_rs::probe::{DebugProbeInfo, DebugProbeSelector};
use probe_rs::rtt::{Error as RttError, Rtt};
use probe_rs::{Core, CoreStatus, HaltReason, MemoryInterface, Permissions, Session};
use std::io;
use std::ops::Range;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// 等待目标程序建立 RTT 控制块的上限（刚烧录 / 刚复位时它还不存在）
const ATTACH_TIMEOUT: Duration = Duration::from_secs(5);
/// 多久确认一次目标的状态：控制块还在不在、有没有复位过、内核是否停着
const CHECK_INTERVAL: Duration = Duration::from_millis(250);
/// 目标刚复位的这段时间里频繁去原地址看，少丢启动日志
const EAGER: Duration = Duration::from_secs(2);
const EAGER_POLL: Duration = Duration::from_millis(20);
/// 有多个控制块时，选中的这个多久没有新数据就换下一个看看
const SILENT: Duration = Duration::from_secs(1);
/// 控制块消失多久才提示用户：正常复位很快就回来，不必打扰
const MISSING: Duration = Duration::from_millis(1500);
/// 单次扫描占用探针的时长，期间不能收发
const SCAN_SLICE: Duration = Duration::from_millis(15);

/// 探针信息（前端下拉枚举用）
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ProbeInfo {
    /// 可直接回填给 `probe_selector` 的选择器串（"VID:PID" 或 "VID:PID:serial"）
    pub selector: String,
    pub identifier: String,
    pub vendor_id: String,
    pub product_id: String,
    pub serial: String,
}

/// 芯片家族（对应 probe-rs 内置 target 家族；前端 chip 下拉候选用）
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ChipFamilyInfo {
    /// 家族名，如 "nRF52840"、"STM32F1"（对应 `probe-rs chip list` 的族标题）
    pub family: String,
    /// 该家族下可附着的目标芯片名列表（即传给 `attach` / `TargetSelector` 的 base 名）
    pub variants: Vec<String>,
}

/// 附着后的探针会话。字段顺序即销毁顺序：先放开探针，再归还使用权
pub(crate) struct Link {
    pub session: Session,
    lease: ProbeLease,
}

impl Link {
    /// 烧录后、复位前抹掉旧固件的 RTT 控制块。复位不清 SRAM，
    /// 而新固件的控制块往往换了地方，留着旧的会让随后的 RTT 先连到它上面。
    pub fn forget_old_rtt(&mut self) {
        let Some(at) = self.lease.rtt_at() else {
            return;
        };
        let Ok(mut core) = self.session.core(0) else {
            return;
        };
        let mut id = [0u8; 16];
        if core.read(at, &mut id).is_ok() && id == rtt_scan::ID {
            let _ = core.write(at, &[0u8; 16]);
        }
    }
}

/// 用探针做什么
#[derive(Clone, Copy)]
pub(crate) enum Purpose<'a> {
    /// RTT 会话及其名称
    Rtt(&'a str),
    Flash,
}

struct Params {
    selector: String,
    chip: String,
    up: usize,
    down: usize,
    address: Option<u64>,
    label: String,
}

#[derive(Clone, Copy, PartialEq)]
enum CoreState {
    Running,
    Halted,
    Lockup,
}

/// 正在使用的控制块
struct Attached {
    rtt: Rtt,
    addr: u64,
    /// 附着那一刻的 up 通道
    desc: Desc,
    /// 附着之后目标写过新数据，确认是活的
    live: bool,
    since: Instant,
}

/// 备选的控制块
struct Other {
    addr: u64,
    up: Desc,
    tried: bool,
}

/// 目标复位、换固件时探针会话仍然有效，因此控制块失效后就地重找，不断开会话：
/// 重新建立探针会话要好几秒，启动日志早已被冲掉。只有探针或内存访问出错才上抛。
struct ProbeIo {
    want: Params,
    /// `None` = 探针让给了烧录
    link: Option<Link>,
    key: String,
    /// 芯片的 RAM；空 = 芯片描述里没有
    ram: Vec<Range<u64>>,
    rtt: Option<Attached>,
    /// 上次所在的地址：复位后多半还在原处
    home: Option<u64>,
    others: Vec<Other>,
    /// 找到过一个以上正在写入的控制块（多核、或两份固件并存）
    rivals: bool,
    scan: Option<Scanner>,
    /// 目标复位过，控制块可能换了地方：选中的一直没动静就再扫一遍
    rescan: bool,
    checked: Instant,
    polled: Instant,
    scanned: Instant,
    lost: Option<Instant>,
    core: CoreState,
    /// 附着之后确实见过内核在运行
    seen_running: bool,
    /// 访问出过错，正常结束以外的情形
    broken: bool,
    restarted: bool,
    notice: Option<String>,
}

/// 目标复位后偏移量归零 / 控制块被清零：探针会话仍然有效，只需重新附着 RTT
fn is_stale(e: &RttError) -> bool {
    matches!(
        e,
        RttError::ReadPointerChanged
            | RttError::ControlBlockCorrupted(_)
            | RttError::ControlBlockNotFound
    )
}

/// 按**通道号**取通道。probe-rs 的 `up_channel(i)` 是按下标取的，而未初始化的通道
/// 不进列表 —— 目标只配了 0 号和 2 号时，下标 1 拿到的其实是 2 号。
macro_rules! channel {
    ($list:expr, $number:expr) => {
        $list.iter_mut().find(|c| c.number() == $number)
    };
}

/// 读内核状态，返回 (状态, 自上次读取以来是否复位过)。
/// 读不出不算掉线：有的目标休眠时关掉调试寄存器，而 RAM 照常可读；真断线时随后读 RAM 会报错
fn observe(core: &mut Core) -> (CoreState, bool) {
    const DHCSR: u64 = 0xE000_EDF0;
    if !core.core_type().is_cortex_m() {
        return match core.core_halted() {
            Ok(true) => (CoreState::Halted, false),
            _ => (CoreState::Running, false),
        };
    }
    let v = core.read_word_32(DHCSR).unwrap_or(0);
    let state = match v {
        _ if v & 1 << 19 != 0 => CoreState::Lockup,
        _ if v & 1 << 17 != 0 => CoreState::Halted,
        _ => CoreState::Running,
    };
    (state, v & 1 << 25 != 0) // S_RESET_ST 读后自动清零
}

/// 探针与目标是否还连得上。扫描时某处读失败，靠它区分「这片内存不存在」与「断线」
fn alive(core: &mut Core) -> io::Result<()> {
    if core.core_type().is_cortex_m() {
        core.read_word_32(0xE000_ED00).map(drop)
    } else {
        core.core_halted().map(drop)
    }
    .map_err(to_io)
}

/// 读出并检查 `addr` 处的控制块
fn read_block(
    core: &mut Core,
    addr: u64,
    up: usize,
    ram: &[Range<u64>],
) -> io::Result<Option<Candidate>> {
    let wide = core.is_64_bit();
    // RAM 末尾的一段同名文本：后面没有东西可读，不能因此当成访问出错
    let end = (ram.iter().find(|r| r.contains(&addr))).map_or(u64::MAX, |r| r.end);
    let fits = |len: usize| addr.checked_add(len as u64).is_some_and(|e| e <= end);
    if !fits(HEADER) {
        return Ok(None);
    }
    let mut words = [0u32; HEADER / 4];
    core.read_32(addr, &mut words).map_err(to_io)?;
    let header: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let Some((ups, downs)) = rtt_scan::channel_counts(&header) else {
        return Ok(None);
    };
    let size = (ups + downs) * Desc::len(wide);
    if !fits(HEADER + size) {
        return Ok(None);
    }
    let mut words = vec![0u32; size / 4];
    core.read_32(addr + HEADER as u64, &mut words)
        .map_err(to_io)?;
    let descs: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    Ok(rtt_scan::examine(addr, &header, &descs, wide, up, |r| {
        ram.is_empty() || ram.iter().any(|m| m.start <= r.start && r.end <= m.end)
    }))
}

/// 使用 `addr` 处的控制块；`None` = 那里没有可用的（可能还没初始化完）
fn attach_block(
    core: &mut Core,
    addr: u64,
    up: usize,
    ram: &[Range<u64>],
) -> io::Result<Option<Attached>> {
    let Some(desc) = read_block(core, addr, up, ram)?.and_then(|c| c.up) else {
        return Ok(None);
    };
    match Rtt::attach_at(core, addr) {
        Ok(rtt) if rtt.up_channels.iter().any(|c| c.number() == up) => Ok(Some(Attached {
            rtt,
            addr,
            desc,
            live: false,
            since: Instant::now(),
        })),
        Ok(_) => Ok(None),
        Err(e) if is_stale(&e) => Ok(None),
        Err(e) => Err(to_io(e)),
    }
}

/// 相邻的 RAM 合并成一段：缓冲区可以跨过两段的交界
fn merged(mut v: Vec<Range<u64>>) -> Vec<Range<u64>> {
    v.sort_by_key(|r| r.start);
    let mut out: Vec<Range<u64>> = Vec::new();
    for r in v {
        match out.last_mut() {
            Some(l) if r.start <= l.end => l.end = l.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

impl ProbeIo {
    fn new(want: Params, mut link: Link) -> io::Result<Self> {
        let now = Instant::now();
        let ram = {
            let core = link.session.core(0).map_err(to_io)?;
            let all = core.memory_regions().filter_map(|m| m.as_ram_region());
            merged(all.map(|r| r.range.clone()).collect())
        };
        let mut me = Self {
            key: link.lease.key().into(),
            home: want.address,
            want,
            link: Some(link),
            ram,
            rtt: None,
            others: Vec::new(),
            rivals: false,
            scan: None,
            rescan: false,
            checked: now,
            polled: now,
            scanned: now,
            lost: None,
            core: CoreState::Running,
            seen_running: false,
            broken: false,
            restarted: false,
            notice: None,
        };
        me.settle().inspect_err(|_| me.broken = true)?;
        Ok(me)
    }

    /// 附着之后确认内核在不在跑。
    ///
    /// probe-rs 附着与释放时会短暂停住内核（约 1ms）。线若恰在那一刻松脱，内核就一直停着，
    /// 而再次附着时 probe-rs 见它「本来就停着」便不去恢复 —— 目标板从此死机。
    /// 所以：刚与运行中的目标断过联系、且停因不是断点之类，才替它恢复运行。
    /// 其余情形可能是用户用别的调试器特意停下的，只提示，不动它。
    fn settle(&mut self) -> io::Result<()> {
        let link = self.link.as_mut().expect("已附着");
        let mut core = link.session.core(0).map_err(to_io)?;
        self.core = CoreState::Running;
        if let CoreStatus::Halted(why) = core.status().map_err(to_io)? {
            if link.lease.lost_running() && matches!(why, HaltReason::Request | HaltReason::Unknown)
            {
                core.run().map_err(to_io)?;
            } else {
                self.core = CoreState::Halted;
            }
        }
        self.seen_running = self.core == CoreState::Running;
        link.lease.set_lost_running(false);
        Ok(())
    }

    /// 首次附着：找到控制块且所需 up 通道已配置才算成功
    fn first_attach(&mut self, cancel: &AtomicBool) -> Result<(), AttachError> {
        let r = self.try_first_attach(cancel);
        self.broken = matches!(r, Err(Miss::Io(_)));
        r.map_err(|m| match m {
            Miss::Io(e) => AttachError::NotReady(format!("访问目标失败: {e}")),
            Miss::Fatal(e) => AttachError::Fatal(e),
            Miss::NotFound(e) if self.core == CoreState::Halted => AttachError::NotReady(format!(
                "目标内核处于暂停状态，请先让它运行（复位，或在调试器里继续）。{e}"
            )),
            Miss::NotFound(e) => AttachError::NotReady(e),
        })
    }

    fn try_first_attach(&mut self, cancel: &AtomicBool) -> Result<(), Miss> {
        let up = self.want.up;
        let link = self.link.as_mut().expect("首次附着时探针在手");
        let mut core = link.session.core(0).map_err(to_io)?;
        self.core = observe(&mut core).0;
        let hits = match self.want.address {
            Some(a) => vec![a],
            None => {
                let ranges = scan_ranges(&core);
                if ranges.is_empty() {
                    let e = "该芯片不支持自动扫描，请指定 RTT 地址";
                    return Err(Miss::Fatal(e.into()));
                }
                let mut scan = Scanner::new(ranges);
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(Miss::NotFound(String::new())); // 由重试循环报告取消
                    }
                    if link.lease.flash_waiting() {
                        return Err(Miss::Fatal("探针让给了烧录，请等烧录结束再连接".into()));
                    }
                    if scan_step(&mut scan, &mut core)? {
                        break scan.into_hits();
                    }
                }
            }
        };
        let mut found = Vec::new();
        for a in &hits {
            found.extend(read_block(&mut core, *a, up, &self.ram)?);
        }
        if found.iter().filter(|c| c.up.is_some()).count() > 1 {
            // 分辨真假的最好办法是看谁在动
            std::thread::sleep(Duration::from_millis(100));
            for c in &mut found {
                let now = read_block(&mut core, c.addr, up, &self.ram)?;
                c.moving = now.is_some_and(|n| n.up.map(|d| d.wr) != c.up.map(|d| d.wr));
            }
        }
        drop(core);
        match self.choose(found.clone())? {
            true => Ok(()),
            false => Err(Miss::NotFound(why_not(&hits, &found, up))),
        }
    }

    /// 从找到的控制块里选一个用，其余留作备选
    fn choose(&mut self, mut found: Vec<Candidate>) -> io::Result<bool> {
        rtt_scan::rank(&mut found);
        self.rivals = found.iter().filter(|c| c.moving).count() > 1;
        let mut list: Vec<Other> = found
            .iter()
            .filter_map(|c| {
                Some(Other {
                    addr: c.addr,
                    up: c.up?,
                    tried: false,
                })
            })
            .collect();
        for i in 0..list.len() {
            let addr = list[i].addr;
            if self.use_block(addr)? {
                list.remove(i);
                self.others = list;
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn use_block(&mut self, addr: u64) -> io::Result<bool> {
        let Some(link) = &mut self.link else {
            return Ok(false);
        };
        let mut core = link.session.core(0).map_err(to_io)?;
        let Some(a) = attach_block(&mut core, addr, self.want.up, &self.ram)? else {
            return Ok(false);
        };
        link.lease.set_rtt_at(addr);
        self.rtt = Some(a);
        self.home = Some(addr);
        self.lost = None;
        Ok(true)
    }

    /// 控制块失效（目标复位 / 换了固件）
    fn lose(&mut self) {
        self.rtt = None;
        self.restarted = true;
        self.rescan = true;
        self.rivals = false;
        self.others.clear();
        self.scan = None;
        self.lost = Some(Instant::now());
        self.polled = ago(EAGER_POLL);
    }

    /// 烧录要用探针：放开它，结束后由 [`Self::come_back`] 接回
    fn step_aside(&mut self) {
        self.lose();
        self.link = None;
        self.home = self.want.address; // 固件会变，旧地址不可信
        self.lost = None;
        self.notice = Some("正在用该探针烧录，RTT 已暂停，结束后自动恢复".into());
    }

    fn come_back(&mut self) -> io::Result<bool> {
        if self.polled.elapsed() < CHECK_INTERVAL {
            return Ok(false);
        }
        self.polled = Instant::now();
        if probe_lease::is_flashing(&self.key) {
            return Ok(false);
        }
        let since = *self.lost.get_or_insert_with(Instant::now);
        let who = Purpose::Rtt(&self.want.label);
        match attach_session(&self.want.selector, &self.want.chip, who) {
            Ok(link) => {
                self.link = Some(link);
                self.settle()?;
                self.lost = Some(Instant::now());
                self.refresh_notice();
                Ok(true)
            }
            // 刚烧完时目标正在复位，探针也可能还没缓过来
            Err(_) if since.elapsed() < ATTACH_TIMEOUT => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn checkup(&mut self) -> io::Result<()> {
        self.checked = Instant::now();
        let Some(link) = &mut self.link else {
            return Ok(());
        };
        let mut core = link.session.core(0).map_err(to_io)?;
        let (state, reset) = observe(&mut core);
        self.core = state;
        let (up, ram) = (self.want.up, &self.ram);
        let mut next = None;
        if let Some(a) = &mut self.rtt {
            match read_block(&mut core, a.addr, up, ram)?.and_then(|c| c.up) {
                Some(d) if !reset && (d.buf, d.size) == (a.desc.buf, a.desc.size) => {
                    a.live |= d.wr != a.desc.wr;
                }
                _ => {
                    drop(core);
                    self.lose();
                    self.refresh_notice();
                    return Ok(());
                }
            }
            if !a.live {
                let silent = a.since.elapsed() >= SILENT;
                for o in &mut self.others {
                    let Some(d) = read_block(&mut core, o.addr, up, ram)?.and_then(|c| c.up) else {
                        continue;
                    };
                    let moved = d.wr != o.up.wr;
                    if moved || (silent && !o.tried && next.is_none() && d.wr != d.rd) {
                        next = Some(o.addr);
                    }
                    if moved {
                        break;
                    }
                }
                if silent && self.rescan && self.want.address.is_none() {
                    self.rescan = false;
                    self.scan = Some(Scanner::new(scan_ranges(&core)));
                }
            }
        }
        drop(core);
        if let Some(addr) = next {
            self.switch_to(addr)?;
        }
        self.refresh_notice();
        Ok(())
    }

    /// 换用另一个控制块，现在这个退为备选
    fn switch_to(&mut self, addr: u64) -> io::Result<()> {
        let old = self.rtt.as_ref().map(|a| (a.addr, a.desc));
        self.others.iter_mut().for_each(|o| {
            o.tried |= o.addr == addr;
        });
        if self.use_block(addr)? {
            self.restarted = true;
            self.others.retain(|o| o.addr != addr);
            self.others.extend(old.map(|(addr, up)| Other {
                addr,
                up,
                tried: true,
            }));
        }
        Ok(())
    }

    /// 找控制块：先看原来的地址，再分片扫描全部 RAM
    fn search(&mut self) -> io::Result<()> {
        if let (None, Some(since)) = (&self.rtt, self.lost) {
            let gap = match since.elapsed() < EAGER {
                true => EAGER_POLL,
                false => CHECK_INTERVAL,
            };
            if self.polled.elapsed() >= gap {
                self.polled = Instant::now();
                if let Some(home) = self.home {
                    if self.use_block(home)? {
                        self.scan = None;
                        self.refresh_notice();
                        return Ok(());
                    }
                }
            }
            if self.scan.is_none()
                && self.want.address.is_none()
                && self.scanned.elapsed() >= 2 * CHECK_INTERVAL
                && (self.home.is_none() || since.elapsed() >= CHECK_INTERVAL)
            {
                let link = self.link.as_mut().expect("调用方已确认");
                let core = link.session.core(0).map_err(to_io)?;
                self.scan = Some(Scanner::new(scan_ranges(&core)));
            }
        }
        let Some(scan) = &mut self.scan else {
            return Ok(());
        };
        let link = self.link.as_mut().expect("调用方已确认");
        let mut core = link.session.core(0).map_err(to_io)?;
        let start = Instant::now();
        while start.elapsed() < SCAN_SLICE {
            if !scan_step(scan, &mut core)? {
                continue;
            }
            let hits = self.scan.take().expect("刚扫完").into_hits();
            let mut found = Vec::new();
            for a in hits {
                found.extend(read_block(&mut core, a, self.want.up, &self.ram)?);
            }
            drop(core);
            self.scanned = Instant::now();
            match &self.rtt {
                Some(cur) => {
                    let at = cur.addr;
                    self.others = found
                        .iter()
                        .filter(|c| c.addr != at)
                        .filter_map(|c| {
                            Some(Other {
                                addr: c.addr,
                                up: c.up?,
                                tried: false,
                            })
                        })
                        .collect();
                }
                None => {
                    if self.choose(found)? {
                        self.rescan = false;
                    }
                }
            }
            self.refresh_notice();
            break;
        }
        Ok(())
    }

    fn pump(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.link.as_ref()).is_some_and(|l| l.lease.flash_waiting()) {
            self.step_aside();
        }
        if self.link.is_none() && !self.come_back()? {
            return Ok(0);
        }
        if self.checked.elapsed() >= CHECK_INTERVAL {
            self.checkup()?;
        }
        if let (Some(a), Some(link)) = (&mut self.rtt, &mut self.link) {
            let mut core = link.session.core(0).map_err(to_io)?;
            let res = channel!(a.rtt.up_channels, self.want.up)
                .ok_or_else(|| missing("up", self.want.up, &[]))?
                .read(&mut core, buf);
            match res {
                Ok(0) => {}
                Ok(n) => return Ok(n),
                Err(e) if is_stale(&e) => {
                    drop(core);
                    self.lose();
                }
                Err(e) => return Err(to_io(e)),
            }
        }
        self.search()?;
        Ok(0)
    }

    fn refresh_notice(&mut self) {
        let gone = self.lost.is_some_and(|t| t.elapsed() >= MISSING);
        let doubt = self.rtt.as_ref().filter(|a| {
            let undecided = !a.live && a.since.elapsed() >= SILENT && !self.others.is_empty();
            undecided || self.rivals
        });
        self.notice = match self.core {
            CoreState::Halted => Some(
                "目标内核已暂停（断点，或被其他调试器停住），不会有新输出；让它继续运行或复位即可"
                    .into(),
            ),
            CoreState::Lockup => Some("目标内核已锁死（HardFault 中再次出错），复位后才会恢复".into()),
            CoreState::Running if gone => Some(
                "目标复位后没有重新建立 RTT，正在等待（可能停在 bootloader，或固件还没初始化 RTT）"
                    .into(),
            ),
            CoreState::Running => doubt.map(|a| {
                let rest: Vec<u64> = self.others.iter().map(|o| o.addr).collect();
                format!(
                    "发现多个 RTT 控制块：正在使用 {:#010x}，另有 {}；输出不对的话，请在「RTT 地址」里指定",
                    a.addr,
                    hex_list(&rest)
                )
            }),
        };
    }
}

/// 首次附着没成的原因
enum Miss {
    NotFound(String),
    Fatal(String),
    Io(io::Error),
}

impl From<io::Error> for Miss {
    fn from(e: io::Error) -> Self {
        Miss::Io(e)
    }
}

fn scan_ranges(core: &Core) -> Vec<Range<u64>> {
    core.memory_regions()
        .filter_map(|m| m.as_ram_region())
        .filter(|r| !r.is_alias)
        .map(|r| r.range.clone())
        .collect()
}

fn scan_step(scan: &mut Scanner, core: &mut Core) -> io::Result<bool> {
    let r = scan.step(|at, buf| core.read(at, buf).map_err(to_io));
    r.or_else(|_| {
        alive(core)?;
        scan.skip_range();
        Ok(false)
    })
}

fn why_not(hits: &[u64], found: &[Candidate], up: usize) -> String {
    match (found.first(), hits) {
        (Some(c), _) if c.up.is_none() => missing_text("up", up, &c.up_ids), // 0 号以外的通道通常由应用稍后配置
        (_, []) => "没有找到 RTT 控制块（确认目标程序已运行 rtt_init；或指定 RTT 地址）".into(),
        _ => format!(
            "{} 处没有有效的 RTT 控制块（确认目标程序已运行 rtt_init，且芯片型号、RTT 地址无误）",
            hex_list(hits)
        ),
    }
}

fn hex_list(v: &[u64]) -> String {
    let v: Vec<String> = v.iter().map(|a| format!("{a:#010x}")).collect();
    v.join("、")
}

/// 视为 `d` 之前的时刻（系统刚启动时可能没有那么早）
fn ago(d: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(d).unwrap_or(now)
}

impl Drop for ProbeIo {
    fn drop(&mut self) {
        if let Some(link) = &self.link {
            let was_running = self.seen_running && self.core != CoreState::Halted;
            if self.broken && (was_running || link.lease.lost_running()) {
                link.lease.set_lost_running(true);
            }
        }
    }
}

impl RttIo for ProbeIo {
    fn read_up(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.pump(buf).inspect_err(|_| self.broken = true)
    }

    fn write_down(&mut self, data: &[u8]) -> io::Result<usize> {
        let Some(link) = &mut self.link else {
            return Err(io::Error::other("正在用该探针烧录，RTT 已暂停"));
        };
        let Some(a) = &mut self.rtt else {
            return match self.lost {
                Some(t) if t.elapsed() >= MISSING => {
                    Err(io::Error::other("目标复位后没有重新建立 RTT，暂时无法发送"))
                }
                _ => Ok(0), // 复位途中，稍后就好
            };
        };
        let mut core = link.session.core(0).map_err(to_io)?;
        if channel!(a.rtt.down_channels, self.want.down).is_none() {
            // 固件可能在附着之后才配置该通道：重读一次描述符
            if let Ok(fresh) = Rtt::attach_at(&mut core, a.addr) {
                a.rtt.down_channels = fresh.down_channels;
            }
        }
        let have: Vec<usize> = a.rtt.down_channels.iter().map(|c| c.number()).collect();
        channel!(a.rtt.down_channels, self.want.down)
            .ok_or_else(|| missing("down", self.want.down, &have))?
            .write(&mut core, data)
            .or_else(|e| match is_stale(&e) {
                true => Ok(0), // 刚复位；读端会重新附着
                false => Err(to_io(e)),
            })
    }

    fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    fn take_restarted(&mut self) -> bool {
        std::mem::take(&mut self.restarted)
    }
}

fn missing(dir: &str, want: usize, have: &[usize]) -> io::Error {
    io::Error::other(missing_text(dir, want, have))
}

fn missing_text(dir: &str, want: usize, have: &[usize]) -> String {
    format!("RTT {dir} 通道 {want} 不存在（目标已配置的 {dir} 通道: {have:?}）")
}

/// 同一个探针不论怎样选中（留空、只写 VID:PID、带序列号），都得到同一个键
fn probe_key(p: &DebugProbeInfo) -> String {
    let sn = p.serial_number.as_deref().unwrap_or_default();
    format!("{:04x}:{:04x}:{sn}", p.vendor_id, p.product_id)
}

/// 按选择器打开调试探针并附着到目标芯片（RTT 与烧录共用）。
///
/// `chip` 为空字符串或 "auto" 时，让 probe-rs 自动识别目标芯片
/// （读取 ROM table / 目标 ID 信息，见 `TargetSelector::Auto`）。
pub(crate) fn attach_session(
    probe_selector: &str,
    chip: &str,
    purpose: Purpose,
) -> io::Result<Link> {
    let use_auto = chip.trim().is_empty() || chip.trim().eq_ignore_ascii_case("auto");
    let target: TargetSelector = if use_auto {
        TargetSelector::Auto
    } else {
        TargetSelector::Unspecified(chip.trim().to_string())
    };

    let lister = Lister::new();
    let (info, selector) = if probe_selector.trim().is_empty() {
        let first = lister.list_all().into_iter().next();
        let none = || io::Error::other("未找到调试探针（请检查 USB 连接/驱动）");
        (Some(first.ok_or_else(none)?), None)
    } else {
        let sel: DebugProbeSelector = probe_selector.trim().parse().map_err(|_| {
            io::Error::other("探针选择器格式错误（应为 VID:PID 或 VID:PID:serial）")
        })?;
        (lister.list(Some(&sel)).into_iter().next(), Some(sel))
    };
    let key = info.as_ref().map_or_else(
        || probe_selector.trim().to_ascii_lowercase(), // 没枚举到也照样去打开，由它报错
        probe_key,
    );
    let lease = match purpose {
        Purpose::Rtt(who) => ProbeLease::for_rtt(&key, who)?,
        Purpose::Flash => ProbeLease::for_flash(&key)?,
    };

    let attach = || {
        let probe = match (selector, info) {
            (Some(s), _) => lister.open(s),
            (None, Some(i)) => i.open(),
            (None, None) => unreachable!("没有选择器时必有枚举结果"),
        }
        .map_err(|e| io::Error::other(format!("打开探针失败: {}", chain(&e))))?;
        probe.attach(target, Permissions::default()).map_err(|e| {
            let e = chain(&e);
            io::Error::other(if e.contains("erase_all") {
                // 读保护的芯片只有整片擦除才能解锁，这等于清空用户的固件：不替他决定
                format!("芯片已锁定（读保护），须先用厂商工具整片擦除来解锁: {e}")
            } else if use_auto {
                format!("目标芯片自动识别失败: {e}（STM32 等多数芯片不支持自动识别，请选择型号）")
            } else {
                format!("附着芯片 {} 失败: {e}", chip.trim())
            })
        })
    };
    let session = attach().inspect_err(|_| {
        if lease.lost_running() {
            lease.set_lost_running(true); // 续期：这次尝试也可能把内核停在半路
        }
    })?;
    Ok(Link { session, lease })
}

pub fn open(
    probe_selector: &str,
    chip: &str,
    up_channel: usize,
    down_channel: usize,
    rtt_address: Option<u64>,
    cancel: &AtomicBool,
) -> io::Result<ConnPair> {
    let label = if chip.trim().is_empty() {
        format!("RTT(自动)#{up_channel}")
    } else {
        format!("RTT {chip}#{up_channel}")
    };
    let link = attach_session(probe_selector, chip, Purpose::Rtt(&label))?;
    let want = Params {
        selector: probe_selector.into(),
        chip: chip.into(),
        up: up_channel,
        down: down_channel,
        address: rtt_address,
        label: label.clone(),
    };
    let mut io = ProbeIo::new(want, link)?;
    rtt_link::attach_with_retry(ATTACH_TIMEOUT, cancel, || io.first_attach(cancel))?;
    io.refresh_notice();
    let (read, write) = rtt_link::split(io);
    Ok(ConnPair {
        read: Box::new(read),
        write: Box::new(write),
        label,
    })
}

/// 枚举当前可用的调试探针。任何错误 → 空列表，绝不抛异常。
pub fn discover_probes() -> Vec<ProbeInfo> {
    Lister::new()
        .list_all()
        .into_iter()
        .map(|p| ProbeInfo {
            selector: {
                let mut s = format!("{:04x}:{:04x}", p.vendor_id, p.product_id);
                if let Some(serial) = &p.serial_number {
                    s.push(':');
                    s.push_str(serial);
                }
                s
            },
            identifier: p.identifier.clone(),
            vendor_id: format!("{:04x}", p.vendor_id),
            product_id: format!("{:04x}", p.product_id),
            serial: p.serial_number.clone().unwrap_or_default(),
        })
        .collect()
}

/// 列出所有内置目标芯片（家族 → 变体），与 `probe-rs chip list` 同源。
/// 任何错误 → 空列表，绝不抛异常。
pub fn chip_list() -> Vec<ChipFamilyInfo> {
    Registry::from_builtin_families()
        .families()
        .iter()
        .map(|f| ChipFamilyInfo {
            family: f.name.clone(),
            variants: f.variants().iter().map(|c| c.name.clone()).collect(),
        })
        .collect()
}

/// probe-rs 的顶层错误往往只有一句「An ARM specific error occurred.」，原因全在 source 链里
pub(super) fn chain(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut cur = e.source();
    while let Some(s) = cur {
        let t = s.to_string();
        if !out.contains(&t) {
            out.push_str(": ");
            out.push_str(&t);
        }
        cur = s.source();
    }
    out
}

fn to_io(e: impl std::error::Error + 'static) -> io::Error {
    io::Error::other(chain(&e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 内置 target 芯片列表应由 probe-rs 提供，且非空（不为空才能支持芯片下拉）。
    #[test]
    fn chip_list_is_populated() {
        let list = chip_list();
        assert!(!list.is_empty(), "probe-rs 内置 target 列表不应为空");
        assert!(list.iter().all(|f| !f.family.is_empty()));
        // 常见家族应存在（大小写不敏感；至少能按前缀命中变体）
        let names: Vec<String> = list
            .iter()
            .flat_map(|f| f.variants.iter().cloned())
            .map(|n| n.to_ascii_lowercase())
            .collect();
        for probe in ["nrf52840", "rp2040", "stm32f103"] {
            assert!(
                names.iter().any(|n| n.starts_with(probe)),
                "缺少常见芯片 `{probe}`"
            );
        }
    }
}
