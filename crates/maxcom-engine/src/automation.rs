//! 在已有会话上执行用户显式启动的规则与序列。独立观察 RX 环，不消费日志或图表的数据。
use crate::session::{ConnState, IoDir, LinkIdentity, SendPayload, SessionManager};
use maxcom_core::automation::{Action, Kind, Plan, Rules, Sequence, StepResult};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    Begin {
        round: u32,
        index: usize,
    },
    Step {
        result: StepResult,
    },
    Trigger {
        index: usize,
        elapsed_ms: u64,
        action: Action,
        detail: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Stopped,
}

pub struct Automation {
    link: LinkIdentity,
    rules: Rules,
    sequence: Option<Sequence>,
    capture_dir: Option<PathBuf>,
    capture_min: u64,
    variables: BTreeMap<String, u64>,
    cursor: u64,
    // 发送前后都可能收到数据。下一步只允许匹配本次 TX 之后的字节。
    pending_tx: Option<u64>,
}

fn live(state: &ConnState) -> bool {
    state.connected
        && state.kind.as_deref() != Some("replay")
        && !state.label.starts_with("Offline replay")
        && (state.kind.as_deref() != Some("tcp_server") || state.tcp_peer.is_some())
}

fn check_link(mgr: &SessionManager, link: &LinkIdentity) -> Result<(), String> {
    let state = mgr.conn_state();
    if !live(&state) || !link.current(mgr) || mgr.is_transferring() {
        return Err("连接不可用、目标已变化、正在回放或传输文件，自动化已停止".into());
    }
    Ok(())
}

fn send(
    mgr: &SessionManager,
    link: &LinkIdentity,
    hex: bool,
    value: &str,
) -> Result<usize, String> {
    mgr.send_bound(
        &SendPayload {
            text: (!hex).then(|| value.to_owned()),
            hex: hex.then(|| value.to_owned()),
            newline: String::new(),
            echo: false,
        },
        Some(link),
    )
}

fn save_capture(mgr: &SessionManager, dir: &Path, required: u64) -> Result<String, String> {
    // 接收线程先写 I/O 环，再交给抓包器。避免在触发帧落入抓包器之前就停止保存。
    let until = Instant::now() + Duration::from_millis(500);
    loop {
        let (active, total, lost) = mgr.capture_state();
        if !active || lost != 0 {
            return Err("二进制捕获已结束或存在丢失".into());
        }
        if total >= required {
            break;
        }
        if Instant::now() >= until {
            return Err("触发数据尚未完整进入抓包，请手动保存".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    // create_dir 在名字冲突时直接失败。绝不从导入配置读取文件名或覆盖现有文件。
    let child = dir.join(format!("MAXCOM-{stamp}"));
    std::fs::create_dir(&child).map_err(|e| format!("无法创建抓包目录: {e}"))?;
    let path = child.join("capture.bin");
    let path = path.to_str().ok_or("抓包路径编码无效")?;
    let result = mgr.save_capture(path);
    mgr.announce_options();
    result.map(|_| path.to_owned())
}

impl Automation {
    pub fn prepare(
        mgr: &SessionManager,
        plan: Plan,
        capture_dir: Option<PathBuf>,
    ) -> Result<Self, String> {
        let link = mgr.bind_link()?;
        check_link(mgr, &link)?;
        let capture = plan
            .rules
            .iter()
            .any(|r| r.enabled && r.action == Action::Capture);
        if capture
            && (!mgr.capture_state().0
                || !capture_dir
                    .as_ref()
                    .is_some_and(|p| p.is_absolute() && p.is_dir()))
        {
            return Err("请先开始二进制捕获并指定保存目录".into());
        }
        let rules = Rules::new(plan.rules)?;
        if rules.is_empty() && plan.steps.is_empty() {
            return Err("请启用一条规则或添加步骤".into());
        }
        let sequence = if plan.steps.is_empty() {
            None
        } else {
            Some(Sequence::new(plan.steps, plan.repeat)?)
        };
        Ok(Self {
            link,
            rules,
            sequence,
            capture_dir,
            capture_min: mgr.capture_state().1,
            variables: BTreeMap::new(),
            cursor: mgr.io_since(u64::MAX, 0).1,
            pending_tx: None,
        })
    }

    /// 匹配器忽略 TX，且不能把断档前后的字节组成一条新命令。
    fn receive(&mut self, mgr: &SessionManager) -> Result<(Vec<u8>, usize), String> {
        let (chunks, _, oldest) = mgr.io_since(self.cursor, 64 * 1024);
        if oldest > self.cursor.saturating_add(1) {
            return Err("自动化接收缓冲已被覆盖或清空".into());
        }
        let mut rx = Vec::new();
        let mut start = 0;
        for chunk in chunks {
            self.cursor = chunk.seq;
            if chunk.dir == IoDir::Rx {
                rx.extend_from_slice(&chunk.data);
            } else if self.pending_tx.is_some_and(|mark| chunk.seq > mark) {
                self.pending_tx = None;
                start = rx.len();
            }
        }
        if self.pending_tx.is_some() {
            start = rx.len();
        }
        Ok((rx, start))
    }

    /// 调用方在专用后台线程执行。回调只发送进度与结果，不把发出的命令或原始回包放进报告。
    pub fn run(
        mut self,
        mgr: &SessionManager,
        stopped: impl Fn() -> bool,
        mut emit: impl FnMut(Event) -> Result<(), String>,
    ) -> Result<Outcome, String> {
        let start = Instant::now();
        let now = || start.elapsed().as_millis() as u64;
        let result = (|| loop {
            if stopped() {
                return Ok(Outcome::Stopped);
            }
            check_link(mgr, &self.link)?;
            let (rx, wait_start) = self.receive(mgr)?;
            self.capture_min = self.capture_min.saturating_add(rx.len() as u64);
            let tick = now();
            for (index, rule) in self.rules.feed(tick, &rx) {
                if stopped() {
                    return Ok(Outcome::Stopped);
                }
                check_link(mgr, &self.link)?;
                let detail = match rule.action {
                    Action::Text | Action::Hex => {
                        format!(
                            "{} B",
                            send(mgr, &self.link, rule.action == Action::Hex, &rule.value)?
                        )
                    }
                    Action::Increment => {
                        let count = self.variables.entry(rule.value.clone()).or_default();
                        *count = count.saturating_add(1);
                        format!("{} = {count}", rule.value)
                    }
                    Action::Alert => rule.value.clone(),
                    Action::Capture => {
                        // 一次运行最多保存用户在启动前明确开启的这一份捕获。
                        let Some(dir) = self.capture_dir.take() else {
                            continue;
                        };
                        save_capture(mgr, &dir, self.capture_min)?
                    }
                };
                emit(Event::Trigger {
                    index,
                    elapsed_ms: now(),
                    action: rule.action,
                    detail,
                })?;
            }

            if let Some(seq) = &mut self.sequence {
                // 前一个发送步骤结束后才会进入下一次 receive，快速应答仍在 RX 环内。
                let mut sent = false;
                if let Some((round, index, step)) = seq.begin(tick) {
                    emit(Event::Begin { round, index })?;
                    if matches!(step.kind, Kind::Text | Kind::Hex) {
                        if stopped() {
                            return Ok(Outcome::Stopped);
                        }
                        check_link(mgr, &self.link)?;
                        self.pending_tx = Some(mgr.io_since(u64::MAX, 0).1);
                        send(mgr, &self.link, step.kind == Kind::Hex, &step.value)?;
                        sent = true;
                    }
                }
                if let Some(result) = seq.poll(if sent { now() } else { tick }, &rx[wait_start..]) {
                    let pass = result.pass;
                    emit(Event::Step { result })?;
                    if !pass {
                        return Err("等待期望响应超时".into());
                    }
                }
                if seq.finished() {
                    return Ok(Outcome::Passed);
                }
            }
            let delay = self.sequence.as_ref().map_or(10, |s| s.next_poll_ms(now()));
            if delay != 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
        })();
        if let Some(step) = self.sequence.as_mut().and_then(|s| s.fail(now())) {
            emit(Event::Step { result: step })?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{LogEntryDto, SessionEvents};
    use crate::transport::ConnConfig;
    use serde_json::{json, Value};
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;

    struct Sink;
    impl SessionEvents for Sink {
        fn raw(&self, _: &[u8]) {}
        fn state(&self, _: &ConnState) {}
        fn entries(&self, _: &[LogEntryDto]) {}
    }

    fn loopback() -> (SessionManager, TcpStream) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mgr = SessionManager::new(Arc::new(Sink));
        mgr.connect(ConnConfig::TcpClient {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
        })
        .unwrap();
        let peer = listener.accept().unwrap().0;
        peer.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        (mgr, peer)
    }

    fn plan(value: Value) -> Plan {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn automatic_reply_and_sequence_observe_the_same_rx() {
        let (mgr, mut peer) = loopback();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let mut buf = [0u8; 2];
                peer.read_exact(&mut buf).unwrap();
                assert_eq!(&buf, b"AT");
                peer.write_all(b"OK").unwrap();
                peer.read_exact(&mut buf).unwrap();
                assert_eq!(buf, [0xaa, 0x55]);
            }
            peer
        });
        let plan = plan(json!({
            "rules":[
                {"enabled":true,"mode":"regex","pattern":"O[K]","cooldown_ms":50,"action":"hex","value":"AA 55"},
                {"enabled":true,"mode":"hex","pattern":"4f4b","cooldown_ms":50,"action":"increment","value":"hits"},
                {"enabled":true,"mode":"text","pattern":"OK","cooldown_ms":50,"action":"alert","value":"received"}
            ],
            "steps":[
                {"kind":"text","value":"AT","ms":0,"mode":"text"},
                {"kind":"wait","value":"OK","ms":3000,"mode":"text"},
                {"kind":"delay","value":"","ms":80,"mode":"text"}
            ],
            "repeat":2
        }));
        let mut events = Vec::new();
        let outcome = Automation::prepare(&mgr, plan, None)
            .unwrap()
            .run(
                &mgr,
                || false,
                |e| {
                    events.push(e);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(outcome, Outcome::Passed);
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e,Event::Step{result} if result.pass))
                .count(),
            6
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, Event::Trigger { .. }))
                .count(),
            6
        );
        assert!(events
            .iter()
            .any(|e| matches!(e,Event::Trigger{detail,..} if detail=="hits = 2")));
        server.join().unwrap();
        mgr.disconnect();
    }

    #[test]
    fn own_tx_is_not_a_reply_and_timeout_prevents_the_next_send() {
        let (mgr, mut peer) = loopback();
        let plan = plan(json!({"rules":[],"repeat":5,"steps":[
            {"kind":"hex","value":"AA","ms":0,"mode":"text"},
            {"kind":"wait","value":"AA","ms":40,"mode":"hex"},
            {"kind":"text","value":"NEVER","ms":0,"mode":"text"}
        ]}));
        let mut results = vec![];
        let error = Automation::prepare(&mgr, plan, None)
            .unwrap()
            .run(
                &mgr,
                || false,
                |ev| {
                    if let Event::Step { result } = ev {
                        results.push(result);
                    }
                    Ok(())
                },
            )
            .unwrap_err();
        assert!(error.contains("超时"));
        assert_eq!(results.len(), 2);
        assert!(!results[1].pass && results[1].elapsed_ms >= 40);
        mgr.disconnect();
        let mut data = vec![];
        peer.read_to_end(&mut data).unwrap();
        assert_eq!(data, [0xaa]);
    }

    #[test]
    fn cancelled_run_never_sends_and_offline_replay_is_refused() {
        let (mgr, _peer) = loopback();
        let mut state = mgr.conn_state();
        state.kind = Some("replay".into());
        assert!(!live(&state));
        state.kind = Some("serial".into());
        state.label = "Offline replay".into();
        assert!(!live(&state));
        let job = Automation::prepare(
            &mgr,
            plan(json!({"rules":[],"repeat":1,"steps":[
                {"kind":"text","value":"NEVER","ms":0,"mode":"text"}
            ]})),
            None,
        )
        .unwrap();
        assert_eq!(
            job.run(&mgr, || true, |_| panic!()).unwrap(),
            Outcome::Stopped
        );
        assert_eq!(mgr.io_since(0, 256).1, 0);
        mgr.disconnect();
    }

    #[test]
    fn capture_uses_a_new_directory_and_preserves_existing_file() {
        let (mgr, mut peer) = loopback();
        let root = std::env::temp_dir().join(format!(
            "maxcom-test-auto-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let old = root.join("capture.bin");
        std::fs::write(&old, b"keep").unwrap();
        mgr.start_capture().unwrap();
        let job=Automation::prepare(&mgr,plan(json!({"steps":[],"repeat":1,"rules":[
            {"enabled":true,"mode":"text","pattern":"ERR","cooldown_ms":100,"action":"capture","value":""}
        ]})),Some(root.clone())).unwrap();
        peer.write_all(b"ERR").unwrap();
        let path = std::cell::OnceCell::new();
        let start = Instant::now();
        job.run(
            &mgr,
            || path.get().is_some() || start.elapsed() > Duration::from_secs(5),
            |event| {
                if let Event::Trigger { detail, .. } = event {
                    path.set(PathBuf::from(detail)).unwrap();
                }
                Ok(())
            },
        )
        .unwrap();
        mgr.disconnect();
        let saved = path.into_inner().unwrap();
        assert!(saved.starts_with(&root));
        assert_eq!(std::fs::read(&old).unwrap(), b"keep");
        assert_eq!(std::fs::read(&saved).unwrap(), b"ERR");
        std::fs::remove_file(&saved).unwrap();
        std::fs::remove_dir(saved.parent().unwrap()).unwrap();
        std::fs::remove_file(old).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    fn same_address_reconnect(automatic: bool) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mgr = SessionManager::new(Arc::new(Sink));
        let config = ConnConfig::TcpClient {
            host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(),
        };
        mgr.set_auto_reconnect(automatic);
        mgr.set_reconnect_delay_ms(25);
        mgr.connect(config.clone()).unwrap();
        let (first, _) = listener.accept().unwrap();
        let original = mgr.conn_state();
        let task = Automation::prepare(
            &mgr,
            plan(json!({"rules":[],"repeat":1,"steps":[
                {"kind":"text","value":"old-request","ms":0,"mode":"text"}
            ]})),
            None,
        )
        .unwrap();
        if !automatic {
            mgr.disconnect();
        }
        drop(first);
        if !automatic {
            mgr.connect(config).unwrap();
        }
        listener.set_nonblocking(true).unwrap();
        let started = Instant::now();
        let mut second = loop {
            if let Ok((stream, _)) = listener.accept() {
                break stream;
            }
            assert!(started.elapsed() < Duration::from_secs(5), "没有重新连上");
            std::thread::sleep(Duration::from_millis(10));
        };
        while !mgr.conn_state().connected {
            assert!(started.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        let current = mgr.conn_state();
        assert_eq!(
            (&original.label, &original.kind, &original.tcp_peer),
            (&current.label, &current.kind, &current.tcp_peer)
        );
        // 分别验证任务调度前的只读检查，以及已通过早期检查后、真正写入时的检查。
        let stale_send = send(&mgr, &task.link, false, "queued");
        let result = task.run(&mgr, || false, |_| Ok(()));
        mgr.disconnect();
        second
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut received = Vec::new();
        second.read_to_end(&mut received).unwrap();
        assert!(received.is_empty(), "新连接收到了旧任务数据: {received:?}");
        assert!(result.is_err());
        assert!(stale_send.is_err());
    }

    #[test]
    fn manual_same_address_reconnect_invalidates_jobs() {
        same_address_reconnect(false);
    }

    #[test]
    fn automatic_same_address_reconnect_invalidates_jobs() {
        same_address_reconnect(true);
    }
}
