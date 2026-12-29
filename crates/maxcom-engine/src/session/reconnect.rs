//! 读线程的链路状态、客户端切换、自动重连与退避调度。
use super::capture::end_captured_line;
use super::clock::now_mono_ms;
use super::pipeline::RxPipeline;
use super::{
    Active, ConnState, ControlLines, SessionEvents, SessionManager, SessionStatus, SharedWrite,
    NOT_CONNECTED, RECONNECTING,
};
use crate::logcapture::LogCapture;
use crate::transport::port_ident::{self, PortMemory};
use crate::transport::{ConnConfig, TransportRead};
use crossbeam_channel::{bounded, Sender};
use maxcom_core::bus::Bus;
use maxcom_core::plot::buffer::PlotBuffer;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// 读线程的收尾，无论怎样退出都会执行。关闭总线后，日志 / 绘图线程取完积压的数据自行结束。
pub(super) struct ReaderExit {
    pub(super) status: Arc<SessionStatus>,
    pub(super) bus: Arc<Bus>,
}

impl Drop for ReaderExit {
    fn drop(&mut self) {
        self.bus.close();
        self.status.end(|| ());
    }
}

/// 读线程独占重连状态，链路替换时沿用原有订阅、统计和抓包。
struct Reader {
    status: Arc<SessionStatus>,
    stop: Arc<AtomicBool>,
    auto: Arc<AtomicBool>,
    delay_ms: u64,
    config: ConnConfig,
    label: String,
    port: Arc<Mutex<PortMemory>>,
    lines: Arc<Mutex<ControlLines>>,
    term_size: Arc<Mutex<Option<(u16, u16)>>>,
    write: SharedWrite,
    plot: Arc<Mutex<PlotBuffer>>,
    log_capture: Arc<Mutex<Option<LogCapture>>>,
    events: Arc<dyn SessionEvents>,
    bus: Arc<Bus>,
    rx: RxPipeline,
    moved: Option<String>, // 重连后端口换了名字
    notice: Option<String>,
    peer: Option<SocketAddr>,
}

impl SessionManager {
    pub(super) fn start_reader(
        &self,
        active: &mut Active,
        mut read_half: Box<dyn TransportRead>,
    ) -> Result<Sender<()>, String> {
        let config = active.source.config().ok_or("回放不支持重连")?;
        let mut reader = Reader {
            status: active.status.clone(),
            stop: active.threads.stop.clone(),
            auto: self.auto_reconnect.clone(),
            delay_ms: reconnect_base_ms(config, self.reconnect_delay_ms.load(Ordering::Relaxed)),
            config: config.clone(),
            label: active.label.clone(),
            port: active.port.clone(),
            lines: active.lines.clone(),
            term_size: self.term_size.clone(),
            write: active.write.clone(),
            plot: self.plot.clone(),
            log_capture: self.log_capture.clone(),
            events: self.events.clone(),
            bus: active.bus.clone(),
            rx: RxPipeline::new(self, active),
            moved: None,
            notice: None,
            peer: None,
        };
        let lease = active.lease.clone();
        // 读线程等 `install` 收尾后才开始读：
        // - 日志/绘图线程此刻还没订阅总线，抢先读到的欢迎语会从收发区丢掉；
        // - 对端一连上就关（单客户端设备很常见）时，「掉线」会抢在「已连接」前广播，
        //   界面最后停在已连接。中途返回错误则 go_tx 随之销毁，读线程直接退出。
        let (go_tx, go_rx) = bounded::<()>(1);
        active.threads.handles.push(
            std::thread::Builder::new()
                .name("reader".into())
                .spawn(move || {
                    let _lease = lease;
                    let _exit = ReaderExit {
                        status: reader.status.clone(),
                        bus: reader.bus.clone(),
                    };
                    if go_rx.recv().is_err() {
                        return;
                    }
                    loop {
                        let up_since = std::time::Instant::now();
                        match reader.read_until_loss(&mut *read_half) {
                            Ok(()) => break, // 用户断开，状态由调用方广播
                            Err(e) => reader.status.set_error(e.to_string()),
                        }
                        reader.port.lock().unwrap().dropped(up_since.elapsed());
                        let Some(next) = reader.reopen(read_half) else {
                            break;
                        };
                        read_half = next;
                    }
                })
                .map_err(|e| e.to_string())?,
        );
        Ok(go_tx)
    }

    pub fn set_auto_reconnect(&self, on: bool) {
        self.auto_reconnect.store(on, Ordering::Relaxed);
    }

    pub fn set_reconnect_delay_ms(&self, ms: u64) {
        self.reconnect_delay_ms.store(ms.max(10), Ordering::Relaxed);
    }
}

impl Reader {
    /// 主动断开正常返回，只有底层读失败才进入重连。
    fn read_until_loss(&mut self, read_half: &mut dyn TransportRead) -> std::io::Result<()> {
        let mut buf = [0u8; 4096];
        loop {
            if self.stop.load(Ordering::Relaxed) {
                return Ok(());
            }
            let got = read_half.read(&mut buf);
            let current = read_half.tcp_peer();
            if current != self.peer {
                if self.stop.load(Ordering::Relaxed) {
                    return Ok(());
                }
                self.peer = current;
                // 与发送串行切换。读端已先释放旧客户端，旧写阻塞也能取消。
                {
                    let _write = self.write.lock().unwrap();
                    *self.status.tcp_peer.lock().unwrap() = self.peer.map(Arc::new);
                    self.status.writer_epoch.fetch_add(1, Ordering::Release);
                    if self.peer.is_none() {
                        self.bus.stream_boundary(now_mono_ms());
                    }
                }
                if got.is_ok() {
                    self.events.state(
                        &ConnState::up(self.label.clone())
                            .with_kind(self.config.kind())
                            .with_tcp_peer(self.peer.as_ref()),
                    );
                }
            }
            if read_half.take_restarted() {
                self.plot.lock().unwrap().on_link_up(false);
            }
            let now = read_half.notice().or(self.moved.as_deref());
            if got.is_ok() && now != self.notice.as_deref() {
                self.notice = now.map(Into::into);
                *self.status.notice.lock().unwrap() = self.notice.clone();
                self.events.state(
                    &ConnState::up(self.label.clone())
                        .with_kind(self.config.kind())
                        .with_notice(self.notice.clone()),
                );
            }
            match got {
                Ok(0) => continue, // 超时节拍
                Ok(n) => self.rx.publish(&buf[..n], &self.bus, self.events.as_ref()),
                Err(e) => return Err(e),
            }
        }
    }

    /// 交出失效的读端。取消或关闭自动重连时结束会话，否则返回新读端。
    fn reopen(&mut self, read_half: Box<dyn TransportRead>) -> Option<Box<dyn TransportRead>> {
        // 先释放旧连接句柄：RttState/串口句柄等被读/写两侧共享持有，
        // 不 drop 会让重连的 open() 因「设备被占用」一直失败
        // （RTT 场景：拔 SWD 线后调试器 USB 仍在，旧 probe-rs Session
        // 仍独占探针 USB 句柄 → 插回 SWD 也重连不上；手点连接成功是因为
        // disconnect() 已 join 线程、句柄全部 drop）。
        // 不自动重连时同样要立刻放开：等到有人查询状态才放，USB 串口重新插上会换名字，
        // 别的程序也打不开它。先放读端：被堵住的写入占着写锁，读端没了它才会放弃。
        let mut held = Some(read_half);
        let mut release = |why| {
            if let Some(read_half) = held.take() {
                drop(read_half);
                *self.write.lock().unwrap() = Box::new(crate::transport::DeadWrite(why));
            }
        };
        loop {
            if self.stop.load(Ordering::Relaxed) {
                // 外部（disconnect/关标签）终止：状态事件由调用方广播
                return None;
            }
            if !self.auto.load(Ordering::Relaxed) {
                // 掉线且关闭自动重连：结束整个会话（日志/绘图线程处理完积压后退出）。
                // 会话终结后 active 由 reap_dead() 回收；用户重新插回设备
                // 需要手动点「连接」（不再有后台残留连接与误报）。
                // 先放开设备再改状态：反过来的话，查询说未连接，再连却是「已有活动连接」。
                release(NOT_CONNECTED);
                self.status.end(|| {
                    self.events
                        .state(&ConnState::down(self.label.clone(), self.status.error()))
                });
                return None;
            }
            // 第 n 次尝试：先广播状态（前端据此显示「自动重连中（第 n 次）」+ 可取消），
            // 再按退避等待——退避上限 15s，避免设备缺失时高频重试。
            let attempt = self.status.attempt.fetch_add(1, Ordering::Relaxed) + 1;
            self.status.reconnecting.store(true, Ordering::Relaxed);
            self.status.link.store(false, Ordering::Relaxed);
            self.events.state(
                &ConnState::reconnecting(self.label.clone(), self.status.error(), attempt)
                    .with_kind(self.config.kind()),
            );
            // 广播之后才放：探针固件卡死时，光放开就要二十秒，界面不能一直显示已连接
            release(RECONNECTING);
            // 分片睡眠，保证 stop / 关闭自动重连都能及时生效
            let step = 100u64;
            let wait = reconnect_backoff_ms(self.delay_ms, attempt);
            let mut waited = 0u64;
            while waited < wait {
                if self.stop.load(Ordering::Relaxed) {
                    return None;
                }
                if !self.auto.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(step.min(wait - waited)));
                waited += step;
            }
            if self.stop.load(Ordering::Relaxed) {
                return None;
            }
            if !self.auto.load(Ordering::Relaxed) {
                continue; // 回到循环顶部 → 走「关闭重连 → 结束会话」
            }
            // 传 stop：断开 / 关标签时进行中的建连立即放弃，不拖住 join
            let at = self.port.lock().unwrap().relocate(&self.config);
            let opened =
                at.and_then(|c| crate::transport::open(&c, &self.stop).map(|pair| (pair, c)));
            match opened {
                Ok((pair, at)) => {
                    self.port.lock().unwrap().opened(&at);
                    self.moved = port_ident::moved(&self.config, &at);
                    self.notice = None;
                    *self.status.notice.lock().unwrap() = None;
                    // 重放 DTR/RTS 与终端尺寸
                    {
                        let mut w = self.write.lock().unwrap();
                        *w = pair.write;
                        self.status.writer_epoch.fetch_add(1, Ordering::Release);
                        self.lines.lock().unwrap().apply(&mut **w);
                        if let Some((c, r)) = *self.term_size.lock().unwrap() {
                            let _ = w.resize_pty(c, r);
                        }
                    }

                    // 掉线前的半行/半帧作废，波形与通道接续
                    self.plot
                        .lock()
                        .unwrap()
                        .on_link_up(self.config.joins_midstream());
                    self.status.attempt.store(0, Ordering::Relaxed);
                    self.status.reconnecting.store(false, Ordering::Relaxed);
                    self.status.link.store(true, Ordering::Relaxed);
                    self.status.clear_error();
                    end_captured_line(&self.log_capture);
                    self.events
                        .state(&ConnState::up(self.label.clone()).with_kind(self.config.kind()));
                    return Some(pair.read);
                }
                Err(e) => {
                    // 失败原因留到下轮广播（attempt 递增）
                    self.status.link.store(false, Ordering::Relaxed);
                    self.status.set_error(e.to_string());
                }
            }
        }
    }
}

/// 本机设备拔插后尽快跟上。远端登录、探针初始化等开销较大的连接维持原有退避。
fn reconnect_base_ms(config: &ConnConfig, configured: u64) -> u64 {
    if configured != 0 {
        return configured;
    }
    match config {
        ConnConfig::Serial { .. } | ConnConfig::Winusb { .. } | ConnConfig::Hid { .. } => 250,
        ConnConfig::TcpClient { .. }
        | ConnConfig::UdpClient { .. }
        | ConnConfig::TcpServer { .. } => 500,
        ConnConfig::Ssh { .. } | ConnConfig::Telnet { .. } | ConnConfig::Rtt { .. } => 2_000,
    }
}

/// 自动重连退避：第 n 次尝试前等待的毫秒数。
/// base、2×、4×、8×…… 上限 15s —— 设备缺失/网络不可达时不要高频重试打日志。
fn reconnect_backoff_ms(base: u64, attempt: u32) -> u64 {
    let shift = attempt.saturating_sub(1).min(3);
    base.saturating_mul(1u64 << shift).min(15_000)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconnect_delays_are_bounded_and_respect_overrides() {
        let schedule = |value, configured| {
            let config = serde_json::from_value(value).unwrap();
            let base = reconnect_base_ms(&config, configured);
            [1, 2, 3, 4, 100].map(|n| reconnect_backoff_ms(base, n))
        };
        let serial = serde_json::json!({"type": "serial", "port": "COM3"});
        assert_eq!(schedule(serial.clone(), 0), [250, 500, 1000, 2000, 2000]);
        assert_eq!(schedule(serial, 100), [100, 200, 400, 800, 800]);
        let tcp = serde_json::json!({"type": "tcp_client", "host": "localhost", "port": 9900});
        assert_eq!(schedule(tcp, 0), [500, 1000, 2000, 4000, 4000]);
        let ssh =
            serde_json::json!({"type": "ssh", "host": "localhost", "port": 22, "username": "demo"});
        assert_eq!(schedule(ssh, 0), [2000, 4000, 8000, 15000, 15000]);
    }
}
