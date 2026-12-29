//! 会话起止阶段的回归测试：断开后马上重连、结束时的收尾、失败后还能查到原因。

use maxcom_core::colorize::ColorRule;
use maxcom_core::plot::format::DataFormat;
use maxcom_engine::session::{
    ConnPhase, ConnState, IoDir, LogEntryDto, SendPayload, SessionEvents, SessionManager,
};
use maxcom_engine::transport::ConnConfig;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const SEC: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Recorder {
    entries: Mutex<Vec<LogEntryDto>>,
    states: Mutex<Vec<ConnState>>,
}

impl SessionEvents for Recorder {
    fn raw(&self, _: &[u8]) {}
    fn entries(&self, es: &[LogEntryDto]) {
        self.entries.lock().unwrap().extend(es.iter().cloned());
    }
    fn state(&self, s: &ConnState) {
        self.states.lock().unwrap().push(s.clone());
    }
}

impl Recorder {
    fn phases(&self) -> Vec<ConnPhase> {
        let g = self.states.lock().unwrap();
        g.iter().map(|s| s.phase).collect()
    }

    /// 机器忙时一行可能分几段到达（`partial`），这里拼回整行
    fn lines(&self) -> Vec<String> {
        let mut lines = vec![String::new()];
        for e in self.entries.lock().unwrap().iter() {
            *lines.last_mut().unwrap() += &e.text;
            if !e.partial {
                lines.push(String::new());
            }
        }
        lines.pop();
        lines
    }
}

fn session() -> (Arc<SessionManager>, Arc<Recorder>) {
    let rec = Arc::new(Recorder::default());
    let mgr = Arc::new(SessionManager::new(rec.clone()));
    mgr.set_auto_reconnect(false);
    (mgr, rec)
}

fn wait_until(limit: Duration, cond: impl Fn() -> bool) -> bool {
    let start = Instant::now();
    while !cond() {
        if start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

/// 对每条连接执行 `serve`
fn server(serve: impl Fn(TcpStream) + Send + Sync + 'static) -> ConnConfig {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let serve = Arc::new(serve);
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let serve = serve.clone();
            std::thread::spawn(move || serve(s));
        }
    });
    ConnConfig::TcpClient {
        host: "127.0.0.1".into(),
        port,
    }
}

/// 一直开着，直到对端关闭
fn hold(mut s: TcpStream) {
    let _ = std::io::copy(&mut s, &mut std::io::sink());
}

fn text(s: &str, echo: bool) -> SendPayload {
    SendPayload {
        text: Some(s.into()),
        hex: None,
        newline: "\n".into(),
        echo,
    }
}

fn numbered(n: usize) -> String {
    (0..n).map(|i| format!("{i},{}\n", i * 2)).collect()
}

/// 断开还没收尾就点了连接：最后一个状态必须是「已连接」，旧会话的「已断开」不得晚到。
#[test]
fn reconnecting_during_disconnect_ends_up_connected() {
    let cfg = server(hold);
    let (mgr, rec) = session();
    mgr.begin_connect(cfg.clone()).unwrap();
    for gap in (0..60u64).map(|i| i % 12 * 100) {
        assert!(wait_until(3 * SEC, || mgr.conn_state().connected));
        rec.states.lock().unwrap().clear();
        let m = mgr.clone();
        let t = std::thread::spawn(move || m.disconnect());
        std::thread::sleep(Duration::from_micros(gap));
        let started = wait_until(SEC, || mgr.begin_connect(cfg.clone()).is_ok());
        t.join().unwrap();
        // 断开若晚于连接执行，作废这次连接是对的，再连一次即可
        if !started || !wait_until(SEC / 2, || mgr.conn_state().connected) {
            assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);
            mgr.begin_connect(cfg.clone()).unwrap();
            assert!(wait_until(3 * SEC, || mgr.conn_state().connected));
        }
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(
            rec.phases().last(),
            Some(&ConnPhase::Connected),
            "{:?}",
            rec.phases()
        );
    }
    mgr.disconnect();
}

/// 取消与「刚好连上」撞在一起：界面收到的最后一个状态必须与实际一致，
/// 取消返回 true 就不能再连上。
#[test]
fn cancel_racing_with_success_never_leaves_a_hidden_session() {
    let cfg = server(hold);
    let (mgr, rec) = session();
    let mut cancelled = 0;
    for i in 0..400u64 {
        mgr.begin_connect(cfg.clone()).unwrap();
        let t = Instant::now();
        while t.elapsed() < Duration::from_micros(i % 40 * 25) {
            std::hint::spin_loop();
        }
        let hit = mgr.cancel_connect();
        std::thread::sleep(Duration::from_micros(500));
        let now = mgr.conn_state();
        if hit {
            cancelled += 1;
            assert_eq!(now.phase, ConnPhase::Disconnected);
            assert_eq!(rec.phases().last(), Some(&ConnPhase::Cancelled));
        } else {
            assert_eq!(now.phase, ConnPhase::Connected);
            assert_eq!(rec.phases().last(), Some(&ConnPhase::Connected));
        }
        mgr.disconnect();
    }
    assert!(
        (1..400).contains(&cancelled),
        "没撞上，测试无意义：{cancelled}"
    );
}

/// 设备发完就关：最后一批数据必须全部进日志与波形，即使上层立刻查询状态（会触发回收）。
#[test]
fn data_sent_right_before_the_peer_closes_is_not_lost() {
    for (n, plot) in [(1, false), (1000, true), (20_000, true)] {
        let cfg = server(move |mut s| s.write_all(numbered(n).as_bytes()).unwrap());
        let (mgr, rec) = session();
        mgr.set_plot_format(DataFormat::AsciiDelimited {
            delimiter: ",".into(),
            filter_prefix: None,
            split: Default::default(),
            channel_count: 2,
        });
        mgr.connect(cfg).unwrap();
        assert!(wait_until(5 * SEC, || !mgr.conn_state().connected));
        let want: Vec<String> = numbered(n).lines().map(str::to_owned).collect();
        wait_until(5 * SEC, || rec.lines().len() == n);
        let got = rec.lines();
        assert_eq!(got.len(), want.len(), "n={n}");
        assert!(got == want, "n={n} 内容不一致");
        if plot {
            let points = || mgr.plot_snapshot(10).total_points;
            assert!(
                wait_until(5 * SEC, || points() == n),
                "波形只有 {} 点",
                points()
            );
        }
    }
}

/// 用户主动断开：已经收到的数据照样处理完，且断开不拖沓。
#[test]
fn disconnect_keeps_what_was_already_received() {
    let n = 3000;
    let cfg = server(move |mut s| {
        s.write_all(numbered(n).as_bytes()).unwrap();
        hold(s);
    });
    for _ in 0..5 {
        let (mgr, rec) = session();
        mgr.connect(cfg.clone()).unwrap();
        let all = numbered(n).len() as u64;
        assert!(wait_until(3 * SEC, || mgr.stats().rx_bytes == all));
        let t = Instant::now();
        mgr.disconnect();
        assert!(t.elapsed() < SEC, "{:?}", t.elapsed());
        assert_eq!(rec.lines().len(), n);
        assert_eq!(rec.phases().last(), Some(&ConnPhase::Disconnected));
    }
}

/// 会话已经掉线结束、但积压还没处理完：断开同样要限时收尾，不留后台线程。
#[test]
fn disconnect_also_stops_the_leftovers_of_a_dead_session() {
    struct Slow;
    impl SessionEvents for Slow {
        fn raw(&self, _: &[u8]) {}
        fn entries(&self, _: &[LogEntryDto]) {
            std::thread::sleep(Duration::from_millis(100));
        }
        fn state(&self, _: &ConnState) {}
    }
    let cfg = server(|mut s| s.write_all(numbered(100_000).as_bytes()).unwrap());
    let events = Arc::new(Slow);
    let mgr = SessionManager::new(events.clone());
    mgr.set_auto_reconnect(false);
    mgr.connect(cfg).unwrap();
    assert!(wait_until(5 * SEC, || !mgr.conn_state().connected));
    assert!(Arc::strong_count(&events) > 2, "前提不成立：没有积压");
    let t = Instant::now();
    mgr.disconnect();
    assert!(t.elapsed() < 2 * SEC, "{:?}", t.elapsed());
    assert_eq!(Arc::strong_count(&events), 2, "还有线程没退出");
}

/// 掉线且不自动重连：不必等人来查询状态，设备就要放开。
#[test]
fn a_dropped_link_is_released_without_being_asked() {
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = Mutex::new(tx);
    let cfg = server(move |mut s| {
        s.shutdown(std::net::Shutdown::Write).unwrap();
        s.set_read_timeout(Some(2 * SEC)).unwrap();
        // 客户端真正关闭 socket 才会读到 0
        let released = matches!(s.read(&mut [0u8; 8]), Ok(0));
        let _ = tx.lock().unwrap().send(released);
    });
    let (mgr, rec) = session();
    mgr.connect(cfg).unwrap();
    assert!(rx.recv_timeout(4 * SEC).unwrap(), "链路没有放开");
    assert!(wait_until(SEC, || rec.phases().last() == Some(&ConnPhase::Failed)));
    assert_eq!(mgr.send(&text("x", false)).unwrap_err(), "未连接");
}

/// 失败原因要一直查得到（MCP 只能靠查询），直到用户重新操作。
#[test]
fn the_reason_of_a_failure_stays_available() {
    let gone = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let refused = ConnConfig::TcpClient {
        host: "127.0.0.1".into(),
        port: gone,
    };
    let (mgr, _) = session();
    mgr.begin_connect(refused.clone()).unwrap();
    assert!(wait_until(10 * SEC, || mgr.conn_state().phase != ConnPhase::Connecting));
    for _ in 0..2 {
        let st = mgr.conn_state();
        assert_eq!(st.phase, ConnPhase::Failed);
        assert!(st.error.is_some_and(|e| !e.is_empty()));
    }
    mgr.disconnect();
    assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);

    // 连上之后掉线
    mgr.connect(server(drop)).unwrap();
    assert!(wait_until(3 * SEC, || !mgr.conn_state().connected));
    for _ in 0..2 {
        let st = mgr.conn_state();
        assert_eq!((st.phase, st.error.is_some()), (ConnPhase::Failed, true));
        assert!(st.label.contains("127.0.0.1"), "{st:?}");
    }
    // 下一次成功的连接不再带着旧错误
    mgr.connect(server(hold)).unwrap();
    mgr.disconnect();
    assert_eq!(mgr.conn_state().phase, ConnPhase::Disconnected);
}

/// 边收边答的设备：回显里命令必须排在回答之前。
#[test]
fn echo_and_history_put_the_command_before_its_answer() {
    let (mgr, rec) = session();
    mgr.connect(server(hold_echo)).unwrap();
    const N: usize = 1000;
    for i in 0..N {
        mgr.send(&text(&format!("cmd {i}"), true)).unwrap();
        assert!(wait_until(3 * SEC, || {
            mgr.io_since(0, usize::MAX).0.len() == 2 * (i + 1)
        }));
    }
    assert!(wait_until(3 * SEC, || {
        rec.entries.lock().unwrap().len() == 2 * N
    }));
    // 每条命令的两次出现：先 Tx 后 Rx
    let wrong = |seen: Vec<(IoDir, String)>| {
        let at = |dir, i: usize| {
            let line = format!("cmd {i}");
            let hit = |(d, t): &(IoDir, String)| *d == dir && t.trim_end() == line;
            seen.iter().position(hit).expect("缺行")
        };
        (0..N)
            .filter(|&i| at(IoDir::Tx, i) > at(IoDir::Rx, i))
            .count()
    };
    let log = rec.entries.lock().unwrap();
    let log = log.iter().map(|e| (e.dir, e.text.clone())).collect();
    let io = mgr.io_since(0, usize::MAX).0.into_iter();
    let io = io.map(|c| (c.dir, String::from_utf8(c.data).unwrap()));
    assert_eq!(wrong(log), 0, "收发区次序颠倒");
    assert_eq!(wrong(io.collect()), 0, "read_io 次序颠倒");
    mgr.disconnect();
}

/// 保存到写不了的位置：报错，但捕获的数据还在，换个位置能存上。
#[test]
fn a_failed_capture_save_can_be_retried() {
    let data = numbered(50_000);
    let sent = data.clone();
    let cfg = server(move |mut s| {
        s.write_all(sent.as_bytes()).unwrap();
        hold(s);
    });
    let dir = std::env::temp_dir().join(format!("maxcom-capsave-{}", std::process::id()));
    let out = dir.with_extension("bin");
    let (mgr, _) = session();
    mgr.start_capture().unwrap();
    assert!(mgr.start_capture().is_err(), "再次开始不能丢掉已有的捕获");
    mgr.connect(cfg).unwrap();
    let all = data.len() as u64;
    assert!(wait_until(5 * SEC, || mgr.capture_state().1 == all));

    let bad = dir.join("no-such-dir").join("x.bin");
    assert!(mgr.save_capture(bad.to_str().unwrap()).is_err());
    assert_eq!(mgr.capture_state(), (true, all, 0));
    assert_eq!(mgr.save_capture(out.to_str().unwrap()).unwrap(), all);
    assert!(std::fs::read(&out).unwrap() == data.as_bytes());
    assert!(!mgr.capture_state().0);
    std::fs::remove_file(out).unwrap();
    mgr.start_capture().unwrap();
    mgr.disconnect();
}

/// 内置染色规则默认开启；用户规则（界面不设优先级）优先于它们。
#[test]
fn builtin_colours_apply_and_user_rules_win() {
    let rule = |pattern: &str| ColorRule {
        name: "u0".into(),
        pattern: pattern.into(),
        target: "match".into(),
        color: "#123456".into(),
        bg_color: None,
        bold: false,
        enabled: true,
        priority: None,
    };
    let cfg = server(hold_echo);
    let (mgr, rec) = session();
    let colour_of = |line: &str, word: &str| {
        let before = rec.entries.lock().unwrap().len();
        mgr.send(&text(line, false)).unwrap();
        assert!(wait_until(3 * SEC, || rec.entries.lock().unwrap().len() > before));
        let g = rec.entries.lock().unwrap();
        let seg = g[before].segments.iter().find(|s| s.text.contains(word));
        seg.expect(word).fg.clone()
    };
    // 连接前关闭内置规则：仍保留用户规则和设备的 ANSI 颜色。
    mgr.set_color_rules_with_builtins(true, true, vec![rule("motor")], false);
    mgr.connect(cfg).unwrap();
    assert_eq!(colour_of("[E] pump", "pump"), None);
    assert_eq!(colour_of("[E] motor", "motor").as_deref(), Some("#123456"));
    assert_eq!(
        colour_of("\x1b[32mpump\x1b[0m", "pump").as_deref(),
        Some("green")
    );
    // 老接口默认开启内置规则。
    mgr.set_color_rules(true, true, vec![rule("motor")]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(colour_of("[E] pump", "pump").as_deref(), Some("red"));
    assert_eq!(colour_of("[E] motor", "motor").as_deref(), Some("#123456"));
    // 连接中更换
    mgr.set_color_rules(true, true, vec![rule("pump")]);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(colour_of("[E] pump", "pump").as_deref(), Some("#123456"));
    assert_eq!(colour_of("[E] motor", "motor").as_deref(), Some("red"));
    mgr.set_color_rules_with_builtins(true, true, vec![rule("pump")], false);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(colour_of("[E] motor", "motor"), None);
    assert_eq!(colour_of("[E] pump", "pump").as_deref(), Some("#123456"));
    mgr.disconnect();
}

/// 收到什么回什么
fn hold_echo(mut s: TcpStream) {
    s.set_nodelay(true).unwrap();
    let mut out = s.try_clone().unwrap();
    let _ = std::io::copy(&mut s, &mut out);
}
