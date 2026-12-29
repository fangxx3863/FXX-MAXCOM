//! X/Y/ZMODEM 独占链路，传输完成后按用户意图恢复原会话。
use super::{Restore, SessionManager};
use crate::transport::port_ident::PortMemory;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// 传输占用标志；无论怎样退出都会清除
struct ModemBusy<'a>(&'a AtomicBool);

impl<'a> ModemBusy<'a> {
    fn set(flag: &'a AtomicBool) -> Self {
        flag.store(true, Ordering::SeqCst);
        Self(flag)
    }
}

impl Drop for ModemBusy<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl SessionManager {
    /// 传输期间再开一条连接，会和协议抢同一个设备
    pub(super) fn refuse_during_modem(&self) -> Result<(), String> {
        match self.is_transferring() {
            true => Err("正在传输文件，请先停止传输".into()),
            false => Ok(()),
        }
    }

    pub fn is_transferring(&self) -> bool {
        self.modem_busy.load(Ordering::SeqCst)
    }

    /// 在**当前会话连接**上做 X/Y/ZMODEM 文件传输（烧录页 BL 交互）。
    ///
    /// 传输期间链路被协议独占：先断开会话（释放底层串口/连接句柄），再用同一配置
    /// 重新打开一条全双工连接专供 modem 协议使用，结束后（无论成败、是否取消）恢复原会话；
    /// 设备因烧录而重启、一时连不上的，按掉线自动重连。用户中途断开会话则停止传输、不再恢复。
    /// 对任意传输模式（串口/TCP/Telnet/SSH/UDP）通用。
    pub fn modem_transfer(
        self: &Arc<Self>,
        protocol: crate::transport::ModemProtocol,
        path: String,
        on_progress: impl Fn(&crate::transport::ModemProgress),
    ) -> Result<(), String> {
        self.refuse_during_modem()?;
        const NEEDS_LINK: &str = "未连接，无法执行 modem 传输";
        let check_source = |a: &super::Active| match a.kind {
            "tcp_server" => Err("TCP 服务端不支持 MODEM 传输".to_string()),
            "replay" => Err("离线回放不支持 MODEM 传输".to_string()),
            _ => Ok(()),
        };
        check_source(self.active.lock().unwrap().as_ref().ok_or(NEEDS_LINK)?)?;
        // 整个读进内存：传输要好几分钟，其间重新编译会改写这个文件。
        // 也借此先确认文件可读 —— 路径有误时不该白白断开现有连接
        let data = std::fs::read(&path).map_err(|e| format!("打开文件失败: {e}"))?;

        let (session, _busy) = {
            let mut guard = self.active.lock().unwrap();
            check_source(guard.as_ref().ok_or(NEEDS_LINK)?)?;
            let a = guard.take().ok_or(NEEDS_LINK)?;
            self.modem_cancel.store(false, Ordering::SeqCst);
            self.modem_no_restore.store(false, Ordering::SeqCst);
            (a, ModemBusy::set(&self.modem_busy))
        };
        // 会话期间端口可能换过名字，用它现在的
        let live = session.source.config().ok_or(NEEDS_LINK)?;
        let mut port = std::mem::replace(&mut *session.port.lock().unwrap(), PortMemory::nothing());
        let (mut config, gone) = match port.locate(live) {
            Ok(at) => (at, None),
            Err(e) => (live.clone(), Some(e.to_string())),
        };
        // 窗口可能在连接之后变过；临时链路与恢复的会话都用现在的尺寸
        if let Some(size) = *self.term_size.lock().unwrap() {
            config.set_term_size(size);
        }
        let mut restore = Restore {
            label: session.label.clone(),
            lines: *session.lines.lock().unwrap(),
            port,
        };
        // 释放底层句柄（串口不能双开；网络重开无害）
        self.teardown(Some(session));

        let transfer = || {
            // 端口名现在属于别的设备：固件绝不能发给它
            gone.map_or(Ok(()), Err)?;
            let mut pair =
                crate::transport::open(&config, &self.modem_cancel).map_err(|e| e.to_string())?;
            // 有的 USB 串口 bootloader 要 DTR 有效才发数据，而 Windows 打开端口时会拉低它
            restore.lines.apply(&mut *pair.write);
            // 临时连接随 link 销毁而关闭
            let mut link = crate::transport::modem::ModemLink::new(
                pair,
                config.baud(),
                self.modem_cancel.clone(),
            )
            .map_err(|e| e.to_string())?;
            crate::transport::modem::run(&mut link, protocol, &path, &data, &on_progress)
        };
        let mut res = transfer();
        if res.is_err() && self.modem_cancel.load(Ordering::SeqCst) {
            res = Err("cancelled".into()); // 建连途中取消也用同一个标记，前端据此显示「已取消」
        }
        if res.is_ok() {
            restore.port.flashed();
        }
        self.restore_after_modem(config, restore);
        res
    }

    /// 重新连回原会话。对端可达时返回前就已连上（调用方可以接着收发）；
    /// 不可达时不陪着等到超时 —— 之后就是普通的重连，界面上看得到、也能取消。
    fn restore_after_modem(
        self: &Arc<Self>,
        config: crate::transport::ConnConfig,
        restore: Restore,
    ) {
        const PATIENCE: Duration = Duration::from_secs(2);
        // 失败只有一种可能：用户已经断开（或已另行连接），听他的
        if self.start_attempt(config, Some(restore)).is_err() {
            return;
        }
        let start = std::time::Instant::now();
        while self.connecting.lock().unwrap().is_some() && start.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// 强制停止当前 modem 传输（置位取消位；协议层在下一次轮询/读取时退出）。
    /// 无传输进行时调用无害（下次传输开始会复位）。
    pub fn cancel_modem_transfer(&self) {
        self.modem_cancel.store(true, Ordering::SeqCst);
    }
}
