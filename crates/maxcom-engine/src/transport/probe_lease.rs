//! 同一个调试探针在本进程内同时只归一方使用。
//!
//! CMSIS-DAP v1（HID）探针允许多方同时打开，两边的命令与应答会混在一起：RTT 会话掉线、
//! 烧录失败。因此 RTT 与烧录都必须先在这里登记。烧录优先：RTT 会话发现有烧录在等
//! （[`ProbeLease::flash_waiting`]）就让出探针，烧录结束后再回来。

use std::collections::BTreeMap;
use std::io::{self, ErrorKind};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// 烧录等 RTT 会话让出探针的上限。平时几十毫秒就让出；会话恰好在附着时要等它附着完
const HANDOVER: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
enum User {
    /// RTT 会话及其名称（报错时告诉用户是谁占着）
    Rtt(String),
    Flash,
}

/// 与目标失去联系后多久之内，内核停着仍算是我们造成的。重连最长每 15 秒一次，每次都会续期
const BLAME: Duration = Duration::from_secs(60);

#[derive(Default)]
struct Slot {
    user: Option<User>,
    flash_waiting: bool,
    /// 目标内核本来在运行，我们却突然与它失去联系的时刻
    lost_running: Option<Instant>,
    /// 最近一次使用的 RTT 控制块地址
    rtt_at: Option<u64>,
}

static SLOTS: Mutex<BTreeMap<String, Slot>> = Mutex::new(BTreeMap::new());
static CHANGED: Condvar = Condvar::new();

fn slots() -> MutexGuard<'static, BTreeMap<String, Slot>> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner())
}

/// 使用权，销毁即归还
#[derive(Debug)]
pub(super) struct ProbeLease {
    key: String,
}

impl ProbeLease {
    /// RTT 会话取得探针；正被使用则立即报错（`ResourceBusy`）
    pub fn for_rtt(key: &str, who: &str) -> io::Result<Self> {
        let mut g = slots();
        let s = g.entry(key.into()).or_default();
        let busy = match &s.user {
            Some(User::Rtt(other)) => format!("探针正被另一个会话「{other}」使用，请先断开它"),
            Some(User::Flash) => FLASHING.into(),
            None if s.flash_waiting => FLASHING.into(),
            None => {
                s.user = Some(User::Rtt(who.into()));
                return Ok(Self { key: key.into() });
            }
        };
        Err(io::Error::new(ErrorKind::ResourceBusy, busy))
    }

    /// 烧录取得探针：请 RTT 会话让出，并等它放开
    pub fn for_flash(key: &str) -> io::Result<Self> {
        Self::for_flash_within(key, HANDOVER)
    }

    fn for_flash_within(key: &str, limit: Duration) -> io::Result<Self> {
        let deadline = Instant::now() + limit;
        let mut g = slots();
        let s = g.entry(key.into()).or_default();
        if s.flash_waiting || s.user == Some(User::Flash) {
            return Err(io::Error::new(
                ErrorKind::ResourceBusy,
                "该探针正在进行另一次烧录",
            ));
        }
        s.flash_waiting = true;
        loop {
            let s = g.entry(key.into()).or_default();
            let left = deadline.saturating_duration_since(Instant::now());
            match &s.user {
                None => {
                    s.flash_waiting = false;
                    s.user = Some(User::Flash);
                    return Ok(Self { key: key.into() });
                }
                Some(User::Rtt(who)) if left.is_zero() => {
                    let e = format!("探针正被 RTT 会话「{who}」使用且没有让出，请先断开它再烧录");
                    s.flash_waiting = false;
                    return Err(io::Error::new(ErrorKind::ResourceBusy, e));
                }
                Some(_) => {}
            }
            g = CHANGED
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// 有烧录在等这个探针
    pub fn flash_waiting(&self) -> bool {
        slots().get(&self.key).is_some_and(|s| s.flash_waiting)
    }

    /// 刚与运行中的目标断了联系：此时发现内核停着，多半是我们自己停的
    pub fn lost_running(&self) -> bool {
        (slots().get(&self.key).and_then(|s| s.lost_running)).is_some_and(|t| t.elapsed() < BLAME)
    }

    pub fn set_lost_running(&self, lost: bool) {
        slots().entry(self.key.clone()).or_default().lost_running = lost.then(Instant::now);
    }

    pub fn rtt_at(&self) -> Option<u64> {
        slots().get(&self.key).and_then(|s| s.rtt_at)
    }

    pub fn set_rtt_at(&self, at: u64) {
        slots().entry(self.key.clone()).or_default().rtt_at = Some(at);
    }

    pub fn key(&self) -> &str {
        &self.key
    }
}

impl Drop for ProbeLease {
    fn drop(&mut self) {
        if let Some(s) = slots().get_mut(&self.key) {
            s.user = None;
        }
        CHANGED.notify_all();
    }
}

const FLASHING: &str = "探针正在烧录固件，请等烧录结束";

/// 探针正在（或即将）用于烧录
pub(super) fn is_flashing(key: &str) -> bool {
    slots()
        .get(key)
        .is_some_and(|s| s.flash_waiting || s.user == Some(User::Flash))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_user_per_probe() {
        let a = ProbeLease::for_rtt("t1", "甲").unwrap();
        let e = ProbeLease::for_rtt("t1", "乙").unwrap_err();
        assert_eq!(e.kind(), ErrorKind::ResourceBusy);
        assert!(e.to_string().contains("甲"), "要说清是谁占着: {e}");
        let _other = ProbeLease::for_rtt("t1-other", "乙").expect("别的探针不受影响");
        drop(a);
        ProbeLease::for_rtt("t1", "乙").expect("归还后可用");
    }

    #[test]
    fn flash_makes_rtt_step_aside_and_keeps_it_out() {
        let rtt = ProbeLease::for_rtt("t2", "甲").unwrap();
        let t = std::thread::spawn(|| ProbeLease::for_flash("t2").unwrap());
        while !rtt.flash_waiting() {
            std::thread::sleep(Duration::from_millis(1));
        }
        drop(rtt);
        // 从让出的那一刻起，重连就不得插队
        assert!(ProbeLease::for_rtt("t2", "甲").is_err());
        let flash = t.join().unwrap();
        assert!(is_flashing(flash.key()));
        assert!(ProbeLease::for_flash("t2").is_err(), "同时只烧一次");
        drop(flash);
        assert!(!is_flashing("t2"));
        ProbeLease::for_rtt("t2", "甲").unwrap();
    }

    #[test]
    fn remembers_the_target_between_sessions() {
        let a = ProbeLease::for_rtt("t4", "甲").unwrap();
        assert!(!a.lost_running() && a.rtt_at().is_none());
        a.set_lost_running(true);
        a.set_rtt_at(0x2000_0000);
        drop(a);
        let b = ProbeLease::for_rtt("t4", "甲").unwrap();
        assert!(b.lost_running() && b.rtt_at() == Some(0x2000_0000));
        b.set_lost_running(false);
        assert!(!b.lost_running());
    }

    #[test]
    fn flash_gives_up_with_the_holders_name() {
        let rtt = ProbeLease::for_rtt("t3", "甲").unwrap();
        let e = ProbeLease::for_flash_within("t3", Duration::from_millis(20)).unwrap_err();
        assert!(e.to_string().contains("甲"), "{e}");
        assert!(!rtt.flash_waiting(), "放弃后不再要求让出");
    }
}
