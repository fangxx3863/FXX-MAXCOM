//! 事件总线（ADR-0015：单一原始流扇出 + 各引擎独立消费）。
//!
//! 每个订阅者（日志、绘图）一条按字节计的有界队列，消费者停顿几秒发布方也不会察觉。
//! 队列满了怎么办，取决于数据源有没有流控：
//! - 有（TCP / SSH / Telnet）：读线程在 `throttle` 里等，由此让对端慢下来，一个字节不丢；
//! - 没有（串口 / UDP / USB / RTT）：等就等于让系统那点缓冲溢出，丢了还不知道。
//!   所以照收不误，放不下的跳过并记数，就地交给消费者注明（[`Chunk::skipped`]）。
//!
//! 每块带着到达的时刻：消费者停顿之后补着处理时，时间戳与分包仍按数据到达的时间算。

use crossbeam_channel::{bounded, Receiver, RecvError, Sender, TryRecvError};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};

/// 发布方会等时的积压上限。不宜大：积压多少，收发区就落后多少
const WAIT_LIMIT: usize = 8 * 1024 * 1024;
/// 发布方不能等时的积压上限
const SKIP_LIMIT: usize = 64 * 1024 * 1024;
/// 每块在数据之外的开销（队列格子、分配器的零头），一并计入上限
const CHUNK_OVERHEAD: usize = 64;
/// 来不及取走的、同一毫秒到达的小块并到这么大：一次只到十几个字节时，开销会远大于数据本身。
/// 与读线程一次最多读的量一致，消费者见到的块大小不变
const MERGE_TO: usize = 4096;

/// 数据方向：`Rx` = 链路 → 主机（真实接收），`Tx` = 主机 → 链路（仅本地回显回流）。
///
/// 定义在 core（而非各引擎各写一份）是为了让**总线载荷与引擎 DTO 共用同一个方向概念**：
/// 引擎的 `IoDir`（MCP `read_io`）与 `LogEntryDto.dir`（收发区方向标记）都是它，
/// 避免"同一个语义两套枚举"在跨层传参时发生错配。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    /// 接收（链路 → 主机）
    #[default]
    Rx,
    /// 发送（主机 → 链路）
    Tx,
}

/// 总线载荷：原始字节 + 方向标签。
///
/// 方向必须**随字节一起**走：日志管线由接收与本地回显两条来源共用，只有在入队处就贴上
/// 标签，才能既保住到达顺序、又让下游区分"设备发来的"与"我刚发出去的"。
#[derive(Debug, Clone)]
pub struct Chunk {
    pub bytes: Vec<u8>,
    pub dir: Dir,
    /// 到达的时刻（毫秒，单调钟；基准由发布方定）
    pub at_ms: u64,
    /// 此前至多安静了多久。读线程自己被按住（[`Bus::throttle`]）之后读到的，早就在系统缓冲里了，
    /// 与上一块的时间差不能算作线路空闲
    pub quiet_ms: u64,
    /// 不为 0：不是数据，而是缺口。队列已满，此处从 `at_ms` 起跳过了这么多字节
    pub skipped: u64,
}

/// 一个订阅者的队列
struct Queue {
    state: Mutex<State>,
    /// 腾出了位置，或订阅者走了
    room: Condvar,
    /// 有东西可取（或已关闭）。容量 1：只表示「去看看」
    ready: Sender<()>,
    limit: usize,
    can_wait: bool,
}

#[derive(Default)]
struct State {
    chunks: VecDeque<Chunk>,
    /// 积压量，含每块的开销
    queued: usize,
    /// 已确认是高压预览时，短时间维持较低的重新追赶门槛（按到达时间）。
    preview_until: u64,
    /// 正在跳过：等积压降到一半再接上，否则每腾出一块就断一次
    skipping: bool,
    /// 已跳过、还没告诉消费者的字节数，以及从何时开始
    skipped: u64,
    skipped_at: u64,
    /// 不会再有新数据
    closed: bool,
    /// 订阅者已不在
    gone: bool,
}

impl Queue {
    /// 从不等待
    fn push(&self, data: &[u8], dir: Dir, at_ms: u64, quiet_ms: u64) {
        let mut s = self.state.lock().unwrap();
        if s.gone || data.is_empty() {
            return;
        }
        if !self.can_wait {
            let limit = if s.skipping {
                self.limit / 2
            } else {
                self.limit
            };
            s.skipping = s.queued + data.len() > limit;
            if s.skipping {
                if s.skipped == 0 {
                    s.skipped_at = at_ms;
                }
                s.skipped += data.len() as u64;
                return;
            }
        }
        s.add(data, dir, at_ms, quiet_ms);
        let _ = self.ready.try_send(());
    }

    /// 返回是否等过
    fn throttle(&self) -> bool {
        let mut s = self.state.lock().unwrap();
        let full = self.can_wait && s.queued > self.limit;
        while full && s.queued > self.resume_at() && !s.gone {
            s = self.room.wait(s).unwrap();
        }
        full
    }

    /// 等到积压降到这里才继续：略低于上限，免得每取走一块就来回切换一次线程；
    /// 也不能低太多，等待期间终端同样没有新内容
    fn resume_at(&self) -> usize {
        self.limit - self.limit / 64
    }

    fn close(&self) {
        self.state.lock().unwrap().closed = true;
        let _ = self.ready.try_send(());
    }
}

impl State {
    fn add(&mut self, data: &[u8], dir: Dir, at_ms: u64, quiet_ms: u64) {
        if let Some(gap) = self.take_gap() {
            self.put(gap);
        }
        if let Some(last) = self.chunks.back_mut() {
            // 只并同一毫秒的：隔了多久由消费者判断，不能在这里抹掉
            if (last.dir, last.at_ms, last.skipped) == (dir, at_ms, 0)
                && !last.is_boundary()
                && last.bytes.len() + data.len() <= MERGE_TO
            {
                // 一次要足，免得逐次翻倍、反复搬动
                last.bytes.reserve_exact(MERGE_TO - last.bytes.len());
                last.bytes.extend_from_slice(data);
                self.queued += data.len();
                return;
            }
        }
        self.put(Chunk {
            bytes: data.to_vec(),
            dir,
            at_ms,
            quiet_ms,
            skipped: 0,
        });
    }

    fn put(&mut self, chunk: Chunk) {
        self.queued += chunk.bytes.len() + CHUNK_OVERHEAD;
        self.chunks.push_back(chunk);
    }

    fn take_gap(&mut self) -> Option<Chunk> {
        let skipped = std::mem::take(&mut self.skipped);
        (skipped > 0).then(|| Chunk::gap(skipped, self.skipped_at))
    }

    /// 无流控的实时预览：大流量且明显落后才追到最新一块。以到达时间差判断，
    /// 不因设备停发或时钟经过而丢掉小流量数据。绝不跨越发送回显、换源或已有缺口。
    fn trim_preview(&mut self) -> Option<(Chunk, Vec<Chunk>)> {
        // 低速链路即使消费线程暂停数秒，也应保留原本能放进队列的数据。
        const PREVIEW_BYTES_PER_MS: u64 = 2_000;
        let at = self.chunks.front()?.at_ms;
        let last = self.chunks.back()?.at_ms;
        let lag = last.saturating_sub(at);
        let payload = self.queued - self.chunks.len() * CHUNK_OVERHEAD;
        // 60 MB/s 下 80 ms 就积压了近 5 MB。追赶后先用一帧的门槛，避免反复积起长尾。
        let (backlog, delay) = if last < self.preview_until {
            (512 * 1024, 16)
        } else {
            (2 * 1024 * 1024, 80)
        };
        if payload < backlog
            || lag < delay
            || (payload as u64) < lag.saturating_mul(PREVIEW_BYTES_PER_MS)
        {
            return None;
        }

        let mut dropped = 0;
        let mut bytes = 0;
        for c in self.chunks.iter().take(self.chunks.len() - 1) {
            if c.dir != Dir::Rx || c.bytes.is_empty() {
                break;
            }
            dropped += 1;
            bytes += c.bytes.len();
        }
        if dropped == 0 {
            return None;
        }
        self.preview_until = last.saturating_add(300);
        self.queued -= bytes + dropped * CHUNK_OVERHEAD;
        // 旧块交给消费者在锁外释放，读线程不等数千次释放。
        let old = self.chunks.drain(..dropped).collect();
        Some((Chunk::gap(bytes as u64, at), old))
    }

    fn take(&mut self) -> Option<Chunk> {
        let Some(chunk) = self.chunks.pop_front() else {
            return self.take_gap();
        };
        self.queued -= chunk.bytes.len() + CHUNK_OVERHEAD;
        Some(chunk)
    }
}

impl Chunk {
    /// 有序的流边界，不代表丢包。常规发布会忽略空数据，因此不会与真实载荷混淆。
    pub fn is_boundary(&self) -> bool {
        self.bytes.is_empty() && self.skipped == 0
    }

    fn gap(skipped: u64, at_ms: u64) -> Self {
        Self {
            bytes: Vec::new(),
            dir: Dir::Rx,
            at_ms,
            quiet_ms: u64::MAX,
            skipped,
        }
    }
}

/// 订阅者手里的接收端；放下它就不再收，等着的发布方随即放行
pub struct Subscription {
    queue: Arc<Queue>,
    ready: Receiver<()>,
}

impl Subscription {
    /// 供 `select!` 等待：有动静时醒来，再用 [`Self::try_recv`] 取。可能空跑一次
    pub fn ready(&self) -> &Receiver<()> {
        &self.ready
    }

    pub fn try_recv(&self) -> Result<Chunk, TryRecvError> {
        self.try_recv_inner(false)
    }

    /// 实时预览允许在严重落后时跳过旧接收块并返回精确缺口；有流控的源仍逐块取。
    pub fn try_recv_preview(&self) -> Result<Chunk, TryRecvError> {
        self.try_recv_inner(true)
    }

    fn try_recv_inner(&self, preview: bool) -> Result<Chunk, TryRecvError> {
        let mut s = self.queue.state.lock().unwrap();
        if preview && !self.queue.can_wait {
            if let Some((gap, old)) = s.trim_preview() {
                // 仍有最新一块，下次 select! 需要再次醒来。
                let _ = self.queue.ready.try_send(());
                drop(s);
                drop(old);
                return Ok(gap);
            }
        }
        let got = match s.take() {
            Some(chunk) => Ok(chunk),
            None if s.closed => Err(TryRecvError::Disconnected),
            None => return Err(TryRecvError::Empty),
        };
        // 还有剩的，或已关闭：下一次 select! 仍要醒来
        if s.closed || s.skipped > 0 || !s.chunks.is_empty() {
            let _ = self.queue.ready.try_send(());
        }
        if s.queued <= self.queue.resume_at() {
            self.queue.room.notify_all();
        }
        got
    }

    /// 等到有数据；总线已关闭且取完时报错
    pub fn recv(&self) -> Result<Chunk, RecvError> {
        self.recv_inner(false)
    }

    /// 与 [`Self::try_recv_preview`] 相同的预览策略，等到有数据再返回。
    pub fn recv_preview(&self) -> Result<Chunk, RecvError> {
        self.recv_inner(true)
    }

    fn recv_inner(&self, preview: bool) -> Result<Chunk, RecvError> {
        loop {
            match self.try_recv_inner(preview) {
                Ok(chunk) => return Ok(chunk),
                Err(TryRecvError::Disconnected) => return Err(RecvError),
                Err(TryRecvError::Empty) => self.ready.recv()?,
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        let s = self.queue.state.lock().unwrap();
        s.chunks.is_empty() && s.skipped == 0
    }

    /// 剩下的不处理了，此后也不再收。还有剩的就返回一个代表它们的缺口
    pub fn abandon(&self) -> Option<Chunk> {
        let mut s = self.queue.state.lock().unwrap();
        s.gone = true;
        let mut gap = None;
        while let Some(c) = s.take() {
            let left = c.skipped + c.bytes.len() as u64;
            gap.get_or_insert(Chunk::gap(0, c.at_ms)).skipped += left;
        }
        self.queue.room.notify_all();
        gap
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        self.abandon();
    }
}

/// 多消费者扇出总线。`publish` 对每个订阅者克隆一份数据。
pub struct Bus {
    sinks: Mutex<Vec<(String, Arc<Queue>)>>,
    limit: usize,
    can_wait: bool,
}

impl Bus {
    /// `can_wait`：数据源有流控，读得慢对端就发得慢；为 false 时发布方从不等待
    pub fn new(can_wait: bool) -> Self {
        let limit = if can_wait { WAIT_LIMIT } else { SKIP_LIMIT };
        Self::with_limit(can_wait, limit)
    }

    fn with_limit(can_wait: bool, limit: usize) -> Self {
        Self {
            sinks: Mutex::default(),
            limit,
            can_wait,
        }
    }

    /// 注册订阅者，返回其私有接收端。同名可重复订阅。
    pub fn subscribe(&self, name: &str) -> Subscription {
        let (tx, ready) = bounded(1);
        let queue = Arc::new(Queue {
            state: Mutex::default(),
            room: Condvar::new(),
            ready: tx,
            limit: self.limit,
            can_wait: self.can_wait,
        });
        let mut sinks = self.sinks.lock().unwrap();
        sinks.push((name.to_string(), queue.clone()));
        Subscription { queue, ready }
    }

    /// 按名注销（移除该名的全部订阅）。
    pub fn unsubscribe(&self, name: &str) {
        self.remove(|n| n == name);
    }

    /// 发布 `at_ms` 到达的**接收**方向数据，`quiet_ms` 见 [`Chunk::quiet_ms`]（读线程的唯一入口）。接收端已 drop（引擎停止）→ 忽略；
    /// 无订阅者是正常情况（终端模式原始流直推前端渲染）。
    ///
    /// 从不等待，因此应在读到后立即调用、把其余的事放在后面：晚了，消费者会误以为线路空闲。
    /// 其余的事做完再 [`Self::throttle`]。
    pub fn publish(&self, data: &[u8], at_ms: u64, quiet_ms: u64) {
        for q in self.sinks(|_| true) {
            q.push(data, Dir::Rx, at_ms, quiet_ms);
        }
    }

    /// 让所有订阅者在先前积压的数据之后切断半行 / 半帧，不插入任何伪造字节。
    pub fn stream_boundary(&self, at_ms: u64) {
        for q in self.sinks(|_| true) {
            let mut state = q.state.lock().unwrap();
            if !state.gone && !state.closed {
                if let Some(gap) = state.take_gap() {
                    state.put(gap);
                }
                state.put(Chunk::gap(0, at_ms));
                let _ = q.ready.try_send(());
            }
        }
    }

    /// 数据源有流控而消费者落后太多时，在此等它们腾出位置。返回是否等过
    pub fn throttle(&self) -> bool {
        let sinks = self.sinks(|_| true);
        sinks.iter().fold(false, |held, q| q.throttle() | held)
    }

    /// 先取出来，不占着锁去等
    fn sinks(&self, want: impl Fn(&str) -> bool) -> Vec<Arc<Queue>> {
        let sinks = self.sinks.lock().unwrap();
        let wanted = sinks.iter().filter(|(n, _)| want(n));
        wanted.map(|(_, q)| q.clone()).collect()
    }

    /// 只投递给指定名字的订阅者，并显式给出方向。
    ///
    /// 用于本地回显（`Dir::Tx`）：把本机发送的字节按「到达」喂给日志管线，但**不能**顺带
    /// 喂给绘图订阅者，否则发送内容会被当成接收帧解析、污染曲线。
    pub fn publish_to(&self, name: &str, data: &[u8], dir: Dir, at_ms: u64) {
        for q in self.sinks(|n| n == name) {
            q.push(data, dir, at_ms, u64::MAX);
        }
    }

    /// 不再有新数据：各订阅者取完积压的内容后，`recv` 即报断开。
    pub fn close(&self) {
        self.remove(|_| true);
    }

    fn remove(&self, which: impl Fn(&str) -> bool) {
        self.sinks.lock().unwrap().retain(|(n, q)| {
            let hit = which(n);
            if hit {
                q.close();
            }
            !hit
        });
    }

    pub fn subscriber_count(&self) -> usize {
        self.sinks.lock().unwrap().len()
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn preview_skips_old_rx_only_and_preserves_order_and_counts() {
        let bus = Bus::new(false);
        let view = bus.subscribe("log");
        let full = bus.subscribe("log");
        let block = vec![0; 1024 * 1024];
        bus.publish(&block, 1, 0);
        bus.publish(&block, 2, 0);
        bus.publish_to("log", b"echo", Dir::Tx, 3);
        bus.stream_boundary(4);
        bus.publish(b"fresh", 101, 0);
        view.ready().recv().unwrap();
        let gap = view.try_recv_preview().unwrap();
        assert_eq!((gap.skipped, gap.at_ms), (2 * block.len() as u64, 1));
        view.ready().try_recv().unwrap();
        assert_eq!(view.recv_preview().unwrap().bytes, b"echo");
        assert!(view.recv_preview().unwrap().is_boundary());
        assert_eq!(view.recv_preview().unwrap().bytes, b"fresh");
        assert!(view.is_empty());
        assert_eq!(view.queue.state.lock().unwrap().queued, 0);
        // 同一总线的完整订阅（如日志捕获）没有受影响。
        for _ in 0..2 {
            assert_eq!(full.recv().unwrap().bytes, block);
        }
    }

    #[test]
    fn preview_returns_to_normal_after_the_burst() {
        let bus = Bus::new(false);
        let view = bus.subscribe("plot");
        let block = vec![0; 512 * 1024];
        bus.publish(&vec![0; 2 << 20], 0, 0);
        bus.publish(b"first", 100, 0);
        assert_eq!(view.recv_preview().unwrap().skipped, 2 << 20);
        assert_eq!(view.recv_preview().unwrap().bytes, b"first");
        bus.publish(&block, 101, 0);
        bus.publish(b"latest", 121, 0);
        assert_eq!(view.recv_preview().unwrap().skipped, block.len() as u64);
        assert_eq!(view.recv_preview().unwrap().bytes, b"latest");
        bus.publish(&block, 501, 0);
        bus.publish(b"normal", 521, 0);
        assert_eq!(view.recv_preview().unwrap().bytes, block);
        assert_eq!(view.recv_preview().unwrap().bytes, b"normal");
    }

    #[test]
    fn preview_keeps_small_or_recent_streams_and_throttled_sources() {
        for (wait, size, elapsed) in [
            (false, 1024, 2000),
            (false, 2 << 20, 5),
            (false, 2 << 20, 2000),
            (true, 2 << 20, 100),
        ] {
            let bus = Bus::new(wait);
            let view = bus.subscribe("log");
            bus.publish(&vec![0; size], 0, 0);
            bus.publish(b"last", elapsed, 0);
            assert_eq!(view.recv_preview().unwrap().bytes.len(), size);
            assert_eq!(view.recv_preview().unwrap().bytes, b"last");
        }
    }

    #[test]
    fn publish_to_targets_single_topic() {
        let bus = Bus::new(true);
        let log = bus.subscribe("log");
        let plot = bus.subscribe("plot");
        bus.publish_to("log", b"tx", Dir::Tx, 0);
        let got = log.recv().unwrap();
        assert_eq!(got.bytes, b"tx");
        assert_eq!(
            got.dir,
            Dir::Tx,
            "定向发布须带上调用方给出的方向（本地回显 = Tx）"
        );
        assert!(plot.try_recv().is_err(), "绘图订阅者不应收到定向消息");
    }

    #[test]
    fn empty_input_is_ignored_but_a_blank_line_is_data() {
        let bus = Bus::new(true);
        let log = bus.subscribe("log");
        bus.publish(&[], 1, 0);
        bus.publish_to("log", &[], Dir::Tx, 1);
        assert!(log.is_empty());
        bus.publish(b"\r\n", 2, 0);
        let line = log.recv().unwrap();
        assert!(!line.is_boundary());
        assert_eq!(line.bytes, b"\r\n");
    }

    #[test]
    fn boundary_separates_even_same_tick_data() {
        let bus = Bus::new(true);
        let log = bus.subscribe("log");
        let plot = bus.subscribe("plot");
        bus.publish(b"a", 1, 0);
        bus.stream_boundary(1);
        bus.publish(b"b", 1, 0);
        for sub in [log, plot] {
            assert_eq!(sub.recv().unwrap().bytes, b"a");
            assert!(sub.recv().unwrap().is_boundary());
            assert_eq!(sub.recv().unwrap().bytes, b"b");
        }
    }

    #[test]
    fn fans_out_to_all_subscribers() {
        let bus = Bus::new(true);
        let a = bus.subscribe("logview");
        let b = bus.subscribe("plot");
        bus.publish(b"hello", 0, 0);
        let (ca, cb) = (a.recv().unwrap(), b.recv().unwrap());
        assert_eq!(ca.bytes, b"hello");
        assert_eq!(cb.bytes, b"hello");
        assert_eq!((ca.dir, cb.dir), (Dir::Rx, Dir::Rx), "publish 即接收方向");
        assert_eq!(bus.subscriber_count(), 2);
    }

    /// 方向是逐 chunk 的属性，同一订阅者先后收到两种方向必须分别保真（不能粘上一次的值）。
    #[test]
    fn direction_is_per_chunk() {
        let bus = Bus::new(true);
        let log = bus.subscribe("log");
        bus.publish(b"from device", 0, 0);
        bus.publish_to("log", b"from host", Dir::Tx, 0);
        bus.publish(b"from device again", 0, 0);
        let dirs: Vec<Dir> = (0..3).map(|_| log.recv().unwrap().dir).collect();
        assert_eq!(dirs, vec![Dir::Rx, Dir::Tx, Dir::Rx]);
    }

    /// 序列化取值被前端按 "rx"/"tx" 消费（types.ts 的 LogEntryDto.dir），改动即破坏契约。
    #[test]
    fn dir_serializes_lowercase() {
        assert_eq!(serde_json::to_string(&Dir::Rx).unwrap(), "\"rx\"");
        assert_eq!(serde_json::to_string(&Dir::Tx).unwrap(), "\"tx\"");
        assert_eq!(serde_json::from_str::<Dir>("\"tx\"").unwrap(), Dir::Tx);
        assert_eq!(Dir::default(), Dir::Rx, "缺省方向必须是接收");
    }

    #[test]
    fn unsubscribe_stops_delivery_and_disconnects() {
        let bus = Bus::new(true);
        let a = bus.subscribe("logview");
        bus.unsubscribe("logview");
        bus.publish(b"x", 0, 0);
        assert!(matches!(a.try_recv(), Err(TryRecvError::Disconnected)));
    }

    /// 有流控的源、消费者慢：发布方等它，一个字节不丢；消费者退出后不再等
    #[test]
    fn a_slow_subscriber_holds_the_publisher_back() {
        const LIMIT: usize = 100_000;
        let bus = Arc::new(Bus::with_limit(true, LIMIT));
        let slow = bus.subscribe("log");
        let data: Vec<u8> = (0..LIMIT * 3).map(|i| (i / 7) as u8).collect();
        let (b, d) = (bus.clone(), data.clone());
        let publisher = std::thread::spawn(move || {
            for c in d.chunks(10) {
                b.publish(c, 0, 0);
                b.throttle();
            }
        });
        // Windows CI 的繁忙机器上，发布线程 50 ms 内不一定已填满队列。
        let queued = || slow.queue.state.lock().unwrap().queued;
        let start = std::time::Instant::now();
        while queued() <= LIMIT && start.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let n = queued();
        assert!((LIMIT..LIMIT + 200).contains(&n), "{n}");
        assert_eq!(bus.subscriber_count(), 1, "等待期间不占锁");
        let mut got = vec![];
        while got.len() < LIMIT * 2 {
            let c = slow.recv().unwrap();
            assert!(c.skipped == 0 && c.bytes.len() <= MERGE_TO);
            got.extend(c.bytes);
        }
        assert!(got == data[..got.len()]);
        drop(slow);
        publisher.join().unwrap();
    }

    /// 没有流控的源、消费者停住：发布方照走，跳过的字节就地记数
    #[test]
    fn a_source_without_flow_control_is_never_held_back() {
        const LIMIT: usize = 100_000;
        let bus = Bus::with_limit(false, LIMIT);
        let slow = bus.subscribe("plot");
        let data: Vec<u8> = (0..LIMIT * 5).map(|i| (i / 7) as u8).collect();
        let (first, rest) = data.split_at(LIMIT * 2);
        first.chunks(10).for_each(|c| bus.publish(c, 0, 0));
        // 收下的 + 跳过的 = 发出的，且收下的都在原位
        let mut at = 0;
        let mut gaps = 0;
        let mut take = |c: Chunk| {
            at += c.skipped as usize;
            gaps += u32::from(c.skipped > 0);
            assert!(c.bytes == data[at..at + c.bytes.len()], "{at}");
            at += c.bytes.len();
            at
        };
        while take(slow.try_recv().unwrap()) < LIMIT / 2 {}
        rest.chunks(10).for_each(|c| bus.publish(c, 0, 0));
        bus.close();
        while let Ok(c) = slow.recv() {
            take(c);
        }
        assert_eq!(at, data.len());
        assert_eq!(gaps, 2, "腾出一半才接上，不是每块断一次");
    }

    #[test]
    fn small_chunks_do_not_eat_the_budget() {
        let bus = Bus::new(false);
        let slow = bus.subscribe("log");
        for _ in 0..SKIP_LIMIT / 20 {
            bus.publish(&[7; 10], 0, 0);
        }
        bus.publish_to("log", b"echo", Dir::Tx, 0);
        assert_eq!(slow.queue.state.lock().unwrap().skipped, 0);
        assert_eq!(slow.recv().unwrap().bytes.len(), 4090);
        assert!(!slow.is_empty());
        let left = slow.abandon().unwrap().skipped;
        assert_eq!(left, (SKIP_LIMIT / 20 * 10 + 4 - 4090) as u64);
        assert!(slow.abandon().is_none());
        bus.publish(b"late", 0, 0);
        assert!(slow.is_empty(), "放弃之后不再收");
    }

    #[test]
    fn select_wakes_for_every_chunk_and_the_end() {
        let bus = Bus::new(true);
        let sub = bus.subscribe("log");
        bus.publish(&[1; MERGE_TO], 0, 0);
        bus.publish(&[2; MERGE_TO], 0, 0);
        bus.close();
        let mut seen = vec![];
        loop {
            sub.ready().recv_timeout(Duration::from_secs(5)).unwrap();
            match sub.try_recv() {
                Ok(c) => seen.push(c.bytes[0]),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => break,
            }
        }
        assert_eq!(seen, [1, 2]);
    }

    /// 积压的数据各自带着到达时刻，只有同一毫秒的才合并；缺口记在开始跳过的时刻
    #[test]
    fn chunks_keep_their_arrival_time() {
        let bus = Bus::with_limit(false, 1000);
        let slow = bus.subscribe("log");
        bus.publish(b"a", 5, 0);
        bus.publish(b"b", 5, 0);
        bus.publish_to("log", b"c", Dir::Tx, 5);
        bus.publish(b"d", 6, 0);
        let big = [0; 990];
        bus.publish(&big, 7, 0);
        bus.publish(&big, 8, 0);
        let take = || {
            let c = slow.try_recv().unwrap();
            (c.at_ms, c.bytes.len(), c.skipped)
        };
        assert_eq!([take(), take(), take()], [(5, 2, 0), (5, 1, 0), (6, 1, 0)]);
        bus.publish(b"e", 9, 0);
        bus.publish(&big, 10, 0);
        bus.publish(b"f", 10, 0);
        assert_eq!([take(), take()], [(7, 0, 1980), (9, 1, 0)]);
        assert_eq!([take(), take()], [(10, 0, 990), (10, 1, 0)]);
        bus.publish(b"g", 11, 0);
        bus.publish(b"h", 12, 0);
        let left = slow.abandon().unwrap();
        assert_eq!((left.at_ms, left.skipped), (11, 2));
    }

    #[test]
    fn publish_with_no_subscribers_is_ok() {
        Bus::new(true).publish(b"nobody listens", 0, 0);
    }
}
