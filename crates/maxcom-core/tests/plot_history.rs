//! 长时间运行：已经画出来的波形不会被后来的行清掉，慢速与偶发的内容各归各位。
//!
//! 约定见 ADR-0025「改判」一节：开头装得下的行可以推倒重放（一帧不丢），
//! 此后新的判断只影响新来的行——通道只增不减，帧只多不少。

mod plot_util;

use maxcom_core::plot::format::AsciiSplit;
use maxcom_core::plot::PlotEvent;
use plot_util::*;

/// 喂完之后屏幕上还留着的内容：Relayout 会清掉之前的帧
struct Screen {
    parser: Parser,
    rows: Vec<Vec<f64>>,
    relayouts: usize,
}

impl Screen {
    fn new(delimiter: &str) -> Self {
        Self {
            parser: stream(delimiter),
            rows: Vec::new(),
            relayouts: 0,
        }
    }

    fn line(&mut self, line: &str) {
        for e in feed(self.parser.as_mut(), format!("{line}\n").as_bytes()) {
            match e {
                PlotEvent::Row(r) => self.rows.push(r),
                PlotEvent::Relayout => {
                    self.rows.clear();
                    self.relayouts += 1;
                }
                PlotEvent::Package { .. } => panic!("逐点模式"),
            }
        }
    }

    fn names(&self) -> Vec<String> {
        names(self.parser.as_ref())
    }

    /// 某通道出现过的有限值
    fn values(&self, name: &str) -> Vec<f64> {
        let id = self.names().iter().position(|n| n == name);
        self.column(id.unwrap_or_else(|| panic!("没有通道 {name}：{:?}", self.names())))
    }

    fn column(&self, id: usize) -> Vec<f64> {
        let cells = self.rows.iter().filter_map(|r| r.get(id).copied());
        cells.filter(|v| v.is_finite()).collect()
    }
}

/// `background` 重复 `n` 行，每 `every` 行插一行 `event(k)`
fn mixed(background: &str, n: usize, every: usize, event: impl Fn(usize) -> String) -> Screen {
    let mut s = Screen::new("");
    let mut k = 0;
    for i in 1..=n {
        s.line(background);
        if i % every == 0 {
            s.line(&event(k));
            k += 1;
        }
    }
    s
}

/// 偶发的带编号事件：不清历史，也不占通道
#[test]
fn rare_numbered_events_do_not_touch_the_history() {
    let forms = [
        "Job {}: 12.5",
        "E{}: 3",
        "Error {}: 3 retries",
        "Upload #{}: 512 bytes",
        "Ping {}: 12.5 ms",
        "Uptime {}: 25.3",
    ];
    for form in forms {
        for (start, step, every) in [(1000, 37, 1000), (100, 1, 200), (90, 1, 200), (1, 1, 150)] {
            let s = mixed("temp=20.1 hum=41", 10_000, every, |k| {
                form.replace("{}", &(start + k * step).to_string())
            });
            assert!(s.rows.len() >= 10_000, "{form} {start}: {}", s.rows.len());
            assert_eq!(s.relayouts, 0, "{form} {start}");
            assert_eq!(s.names()[..2], ["temp", "hum"], "{form} {start}");
            assert!(s.names().len() <= 3, "{form} {start}: {:?}", s.names());
        }
    }
    // 换着花样的事件
    let s = mixed("temp=20.1 hum=41", 10_000, 40, |k| {
        let word = (b'a' + (k / 9) as u8 % 26) as char;
        format!("Ev{word} {}: 3", 1000 + k)
    });
    assert_eq!((s.rows.len(), s.relayouts), (10_000, 0));
}

/// 每 100 行、甚至每 3000 行才来一次的量，第三次出现时登记
#[test]
fn slow_channels_appear_whatever_their_rate() {
    for every in [51, 60, 100, 1000, 3000] {
        let mut s = mixed("spd=5 iq=2", 10_000, every, |k| format!("vbat={}", 12 + k));
        s.line("spd=5 iq=2");
        assert_eq!(s.names(), ["spd", "iq", "vbat"], "1:{every}");
        assert!(s.rows.len() >= 9_999, "1:{every} {}", s.rows.len());
        let last = *s.values("vbat").last().unwrap();
        assert_eq!(last, (12 + 10_000 / every - 1) as f64, "1:{every}");
        let s = mixed("5,2", 10_000, every, |_| "vbat=12.3".into());
        assert_eq!(s.names(), ["", "", "vbat"], "1:{every}");
    }
    let s = mixed("imu: 1,2,3", 10_000, 100, |_| "bat: 12.5,81,1".into());
    let want = ["imu[0]", "imu[1]", "imu[2]", "bat[0]", "bat[1]", "bat[2]"];
    assert_eq!(s.names(), want);
    // 只有一个慢速量，其余都是文字
    let s = mixed("still waiting", 1000, 100, |_| "temp=25".into());
    assert_eq!((s.names(), s.rows.len()), (vec!["temp".into()], 8));
    // 间隔忽长忽短的是事件
    let mut s = Screen::new("");
    for i in 0..10_000 {
        s.line("spd=5 iq=2");
        if [100, 400, 2000, 7000].contains(&i) {
            s.line("wifi rssi=-60");
        }
    }
    assert_eq!(s.names(), ["spd", "iq"]);
}

/// 慢速来源不写进快速来源的曲线。来过四次、间隔都一样才认得出它不是一种状态，此前的点留在原处
#[test]
fn a_slow_source_gets_its_own_channels() {
    let cases = [
        ("[IMU] 3,2,3", "[BAT] 312.5,381,301", 100),
        ("[IMU] 3,2,3", "[BAT] 312.5,381", 100),
        ("[LEFT] rpm=3", "[RIGHT] rpm=301", 100),
        ("I (1) imu: x=1 y=2", "I (1) mag: x=301 y=340", 100),
        ("#1 x=1 y=2", "#2 x=301 y=340", 100),
        ("$ACC,3,2,3", "$GPS,331.5,321.3,309", 60),
        ("IMU,3,2,3", "BAT,312.5,381,301", 20),
        ("IMU,3,2,3", "BAT,312.5,381,301", 500),
        ("[LEFT] rpm=3", "[RIGHT] rpm=301", 1000),
    ];
    for (fast, slow, every) in cases {
        let lines = 5000.max(8 * every);
        let s = mixed(fast, lines, every, |_| slow.into());
        let label = format!("{fast} / {slow} 1:{every} {:?}", s.names());
        assert!(s.rows.len() >= lines, "{label}: {}", s.rows.len());
        let width = s.names().len();
        let columns: Vec<Vec<f64>> = (0..width).map(|i| s.column(i)).collect();
        for c in &columns {
            let (low, high) = (c.iter().filter(|v| **v < 100.0).count(), c.len());
            let high = high - low;
            assert!(low == 0 || high <= 4, "{label}: {low} 与 {high} 混在一起");
        }
        assert!(
            columns
                .iter()
                .any(|c| c.iter().all(|v| *v > 100.0) && !c.is_empty()),
            "{label}: 慢速来源没有自己的通道"
        );
    }
}

/// 状态不是来源，换多少次都不拆，更不清历史
#[test]
fn cycling_states_stay_in_one_set() {
    let runs: &[(&[&str], usize, usize)] = &[
        (
            &["[ACCEL] v=5 i=2", "[COASTING] v=5 i=2", "[DECEL] v=5 i=2"],
            15,
            2,
        ),
        (&["[加速] 5,2", "[匀速] 5,2", "[减速] 5,2"], 12, 2),
        (&["加速,5,2", "匀速,5,2", "减速,5,2"], 4, 2),
        (&["ACCEL,5,2", "COASTING,5,2", "DECEL,5,2"], 4, 2),
        (
            &["mode 1: v=5 i=2", "mode 2: v=5 i=2", "mode 3: v=5 i=2"],
            10,
            2,
        ),
        (&["[1] v=5 i=2", "[2] v=5 i=2", "[3] v=5 i=2"], 10, 2),
        (&["[MODE1] v=5 i=2", "[MODE2] v=5 i=2"], 30, 2),
        (&["State1 v=5 i=2", "State2 v=5 i=2"], 1, 2),
        (&["Gear1,5,2", "Gear2,5,2"], 1, 2),
        (&["模式1 速度=5 电流=2", "模式2 速度=5 电流=2"], 30, 2),
        (&["档位1，速度=5，电流=2", "档位2，速度=5，电流=2"], 30, 2),
    ];
    for (lines, len, channels) in runs {
        let mut s = Screen::new("");
        for _ in 0..10_000 {
            s.line(lines[0]);
        }
        for k in 0..300 {
            s.line(lines[k / len % lines.len()]);
        }
        assert_eq!(s.names().len(), *channels, "{lines:?}: {:?}", s.names());
        assert_eq!((s.rows.len(), s.relayouts), (10_300, 0), "{lines:?}");
    }
}

/// 寄存器号、设备号一轮轮重复：每个号一个通道，不会当成计数并在一起
#[test]
fn numbers_that_come_round_are_separate_channels() {
    let registers: Vec<String> = (0..10)
        .map(|k| format!("D{}: {}", 100 + k, k * 10))
        .collect();
    let reg: Vec<String> = (0..10)
        .map(|k| format!("Reg {} = {}", 100 + k, k * 10 + 5))
        .collect();
    let ids = [100, 101, 102, 200, 201, 202, 300, 301];
    let ids: Vec<String> = ids.iter().map(|n| format!("ID{n}: {n}")).collect();
    for (lines, warm_up) in [&registers, &reg, &ids]
        .into_iter()
        .flat_map(|l| [(l, 0), (l, 1000)])
    {
        let mut s = Screen::new("");
        for _ in 0..warm_up {
            s.line("temp=1");
        }
        for _ in 0..20 {
            lines.iter().for_each(|l| s.line(l));
        }
        for l in lines {
            let (name, value) = l.split_once([':', '=']).unwrap();
            let got = s.values(name.trim());
            assert!(got.len() >= 15, "{l}: {}", got.len());
            let want: f64 = value.trim().parse().unwrap();
            assert!(got.iter().all(|v| *v == want), "{l}: {got:?}");
        }
        assert!(s.rows.len() >= warm_up);
    }
}

/// 一直往上数的是计数，设备重启也不改变这一点
#[test]
fn a_reboot_does_not_turn_a_counter_into_channels() {
    let mut s = Screen::new("");
    for n in [30, 500, 80, 400] {
        for i in 0..n {
            s.line(&format!("Burst {}: 2.5", 1000 + i));
        }
    }
    assert_eq!(s.names(), ["Burst"]);
    assert_eq!(s.rows.len(), 1010);
}

// ── 换列 ──

#[test]
fn a_one_off_table_neither_wipes_nor_renames() {
    let dumps: [Vec<String>; 4] = [
        (0..5).map(|i| format!("{i},{}", i * i)).collect(),
        (0..6).map(|i| format!("{i},0,0,0,0,1")).collect(),
        (0..19).map(|i| format!("{i},{}", i * i)).collect(),
        (0..5).map(|i| format!("{i} {}", i * i)).collect(),
    ];
    for dump in dumps {
        let mut s = Screen::new("");
        s.line("t,temp,hum");
        for i in 0..2000 {
            s.line(&format!("{i},2,3"));
        }
        dump.iter().for_each(|l| s.line(l));
        for i in 2000..4000 {
            s.line(&format!("{i},2,3"));
        }
        assert_eq!(s.names(), ["t", "temp", "hum"], "{dump:?}");
        assert_eq!((s.rows.len(), s.relayouts), (4000, 0), "{dump:?}");
        assert_eq!(s.parser.error_count(), dump.len() as u64);
    }
}

/// 长表是另一张表：另开通道，回来后原来的名字接着用，一行都不丢
#[test]
fn a_long_table_gets_its_own_columns() {
    let mut s = Screen::new("");
    s.line("t,temp,hum");
    for i in 0..1000 {
        s.line(&format!("{i},2,3"));
    }
    for i in 0..100 {
        s.line(&format!("{i},50"));
    }
    for i in 1000..2000 {
        s.line(&format!("{i},2,3"));
    }
    assert_eq!(s.names(), ["t", "temp", "hum", "", ""]);
    assert_eq!((s.rows.len(), s.relayouts), (2100, 0));
    assert_eq!(s.parser.error_count(), 0, "补画的行不算坏行");
    let t: Vec<f64> = (0..2000).map(f64::from).collect();
    assert_eq!(s.values("t"), t);
    assert!(s.column(1).iter().all(|v| *v == 2.0));
    assert!(s.rows[1050][0].is_nan(), "换表期间原来的曲线断开");
}

/// 改了固件：新表头随即生效，同名的列接着画
#[test]
fn a_new_header_after_reflashing_is_used() {
    for d in ["", ","] {
        let mut s = Screen::new(d);
        s.line("t,temp,hum");
        for i in 0..3000 {
            s.line(&format!("{i},2,3"));
        }
        s.line("t,temp,hum,vbat");
        for i in 0..3000 {
            s.line(&format!("{i},2,3,4"));
        }
        assert_eq!(s.names(), ["t", "temp", "hum", "vbat"]);
        assert_eq!((s.rows.len(), s.relayouts), (6000, 0));
        assert_eq!(s.values("temp").len(), 6000);
        assert_eq!(s.values("vbat").len(), 3000);
        // 只改了其中一列的名字
        s.line("t,temp,press,vbat");
        for i in 0..10 {
            s.line(&format!("{i},2,1013,4"));
        }
        assert_eq!(s.names(), ["t", "temp", "hum", "vbat", "press"]);
        assert_eq!(s.values("press"), [1013.0; 10]);
        assert_eq!(s.values("hum").len(), 6000);
        // 运行中的告警文字不是表头
        for text in ["WARN,OVERTEMP,STOP,NOW", "t,temp,press,vbat", "ERROR,STOP"] {
            s.line(text);
            for _ in 0..5 {
                s.line("0,2,1013,4");
            }
        }
        assert_eq!(s.names().len(), 5);
    }
}

/// 没有名字的列只有位置可依：加一列就在末尾加，原来的接着画
#[test]
fn unnamed_columns_grow_at_the_end() {
    let mut s = Screen::new("");
    for i in 0..1000 {
        s.line(&format!("{i},2,3"));
    }
    for i in 1000..2000 {
        s.line(&format!("{i},2,3,4"));
    }
    assert_eq!(s.names().len(), 4);
    assert_eq!((s.rows.len(), s.relayouts), (2000, 0));
    assert_eq!(s.column(0).len(), 2000);
    // 换宽要连续 20 行：两种宽度交替出现时永远不换
    let mut s = Screen::new("");
    for i in 0..500 {
        s.line(if i % 25 < 19 { "1,2" } else { "1,2,3" });
    }
    assert_eq!(s.names().len(), 2);
}

// ── 文字列 ──

#[test]
fn a_status_column_does_not_stop_the_plot() {
    for (d, tail) in [("", "OK"), (",", "OK"), ("", "正常")] {
        let mut s = Screen::new(d);
        for i in 0..1000 {
            s.line(&format!("{i},25.5"));
        }
        for i in 1000..2000 {
            s.line(&format!("{i},25.5,{tail}"));
        }
        assert_eq!((s.names().len(), s.rows.len()), (2, 2000), "{tail}");
    }
    // 文字列头一次有了数值才占一个通道，名字取自表头
    let mut s = Screen::new("");
    for l in ["t,mode,v", "0,RUN,5", "1,STOP,5", "2,RUN,ERR", "3,7,5"] {
        s.line(l);
    }
    assert_eq!(s.names(), ["t", "v", "mode"]);
    assert_eq!(s.values("t"), [0.0, 1.0, 2.0, 3.0]);
    assert_eq!(s.values("v"), [5.0; 3]);
    // 混在日志里的短句不开通道，协议帧也不开
    let mut s = Screen::new("");
    for _ in 0..50 {
        for l in [
            "ACK,1,OK",
            "LED,3,on",
            "1 25 OK",
            "$PUBX,00,123519,N,5,E",
            "speed=1",
        ] {
            s.line(l);
        }
    }
    assert_eq!(s.names(), ["speed"]);
}

// ── 噪声 ──

/// 崩溃现场打印多少遍都不占通道
#[test]
fn crash_dumps_take_no_channels() {
    let dump = [
        "Guru Meditation Error: Core  1 panic'ed (LoadProhibited). Exception was unhandled.",
        "Core  1 register dump:",
        "PC      : 0x400d1234  PS      : 0x00060730  A0      : 0x800d1234  A1      : 0x3ffb1f90",
        "A2      : 0x00000000  A3      : 0x00000001  A14     : 0x00000000  A15     : 0x00000000",
        "SAR     : 0x0000001c  EXCCAUSE: 0x0000001c  EXCVADDR: 0x00000000  LBEG    : 0x4000c46c",
        "LEND    : 0x4000c477  LCOUNT  : 0x00000000",
        "Backtrace: 0x400d1231:0x3ffb1f90 0x400d2345:0x3ffb1fb0",
        "ELF file SHA256: 0123456789abcdef",
        "R0  = 0x00000000  R1  = 0x20000100",
        "PSR = 0x21000000",
    ];
    let mut s = Screen::new("");
    for i in 0..500 {
        s.line(&format!("temp={i}"));
        if i % 100 < 8 {
            dump.iter().for_each(|l| s.line(l));
        }
    }
    assert_eq!((s.names(), s.rows.len()), (vec!["temp".into()], 500));
    // 正常的十六进制数据不受影响
    let mut s = Screen::new("");
    for _ in 0..3 {
        s.line("status=0x00000001 A0=5");
    }
    assert_eq!(s.names(), ["status", "A0"]);
}

/// 重放之后行号从头数起，不能算出负的间隔
#[test]
fn replay_does_not_confuse_line_numbers() {
    let mut s = Screen::new("");
    (0..100).for_each(|_| s.line("[AAA] x=1 y=1"));
    s.line("[BBB] x=1 y=2");
    (0..5).for_each(|_| s.line("[AAA] x=1 y=1"));
    (100..109).for_each(|i| s.line(&format!("Job {i}: 5")));
    s.line("[BBB] x=1 y=1");
    s.line("[AAA] x=1 y=1");
    assert!(s.rows.len() >= 107, "{}", s.rows.len());
}

// ── 固定列数 ──

#[test]
fn fixed_count_places_named_values_by_name() {
    let mut p = parser("", None, AsciiSplit::Channel, 3);
    let mut run = |text: &str| rows_of(&feed(p.as_mut(), format!("{text}\n").as_bytes()));
    assert_eq!(run("a=1 b=2 c=3"), [[1.0, 2.0, 3.0]]);
    assert_eq!(run("c=3 b=2 a=5"), [[5.0, 2.0, 3.0]], "换了顺序仍按名字");
    let gap = run("a=5 b=ERR c=3");
    assert!(same_rows(&gap, &[vec![5.0, f64::NAN, 3.0]]), "{gap:?}");
    assert!(run("WiFi rssi=-60 ch=6 snr=9").is_empty(), "别的日志");
    assert!(run("1,2").is_empty());
    assert_eq!(p.error_count(), 2);
    assert_eq!(names(p.as_ref()), ["a", "b", "c"]);

    let mut p = parser("", None, AsciiSplit::Channel, 3);
    let mut rows = 0;
    for i in 0..50 {
        rows += feed(p.as_mut(), format!("{i},2,3\n").as_bytes()).len();
        feed(p.as_mut(), b"WiFi rssi=-60 ch=6 snr=9\n");
    }
    assert_eq!((rows, names(p.as_ref())), (50, vec![String::new(); 3]));
    // 多出来的文字列不算
    let mut p = parser(",", None, AsciiSplit::Channel, 3);
    assert_eq!(
        rows_of(&feed(p.as_mut(), b"1,2,3,RUN\n")),
        [[1.0, 2.0, 3.0]]
    );
}

// ── 分包 ──

/// 分包模式喂完后的通道与 Relayout 次数
fn packages(lines: impl Iterator<Item = String>) -> (Vec<String>, usize, Vec<usize>) {
    let mut p = package("", 0);
    let (mut relayouts, mut writes) = (0, vec![0; 64]);
    for l in lines {
        for e in feed(p.as_mut(), format!("{l}\n").as_bytes()) {
            match e {
                PlotEvent::Package { channel, .. } => writes[channel] += 1,
                _ => relayouts += 1,
            }
        }
    }
    let names = names(p.as_ref());
    writes.truncate(names.len());
    (names, relayouts, writes)
}

#[test]
fn a_reboot_does_not_scatter_burst_arrays() {
    for form in [
        "Burst {}",
        "Spectrum {}",
        "block_{}",
        "Capture {}",
        "Trigger #{}",
        "#{}",
    ] {
        let numbers = (1..=10).chain(1..=200);
        let lines = numbers.map(|i| form.replace("{}", &i.to_string()) + ": 1,2,3,4");
        let (names, relayouts, writes) = packages(lines);
        assert_eq!(relayouts, 0, "{form}");
        assert_eq!(names.len(), 1, "{form}: {names:?}");
        assert_eq!(writes, [210], "{form}");
    }
    // 四个缓冲轮流：编号是标识
    let (names, ..) = packages((0..40).map(|i| format!("Buf {}: 1,2,3,4", i % 4 + 1)));
    assert_eq!(names.len(), 4, "{names:?}");
}

/// 通道占满时并掉序号，别的数组一个不丢
#[test]
fn running_out_of_channels_keeps_the_other_arrays() {
    let lines = (0..300).flat_map(|i| [format!("buf{i}: 1,2,3,4"), "mag: 1,2,3".into()]);
    let (names, relayouts, writes) = packages(lines);
    assert_eq!(relayouts, 0);
    let at = |n: &str| names.iter().position(|x| x == n).expect("通道还在");
    assert_eq!(writes[at("mag")], 300);
    assert!(writes[at("buf")] > 200, "{writes:?}");
}

/// 重连后的首行：名字认识就直接画；不认识的等下一行印证，都不清掉已有的数组
#[test]
fn reconnecting_keeps_every_array() {
    let cycle = "min: 1,2,3,4\nin: 1,2,3,4\nfft: 1,2,3,4\n";
    for (text, want, extra) in [
        ("in: 1,2,3,4\nmin: 1,2,3,4\n", 2, None),
        ("t: 2,3,4\nfft: 1,2,3,4\n", 1, None),
        ("2,3,4\nfft: 1,2,3,4\n", 1, None),
        ("new: 1,2,3\nfft: 1,2,3,4\n", 2, Some("new")),
    ] {
        let mut p = package("", 0);
        feed(p.as_mut(), cycle.repeat(2).as_bytes());
        p.resync();
        let events = feed(p.as_mut(), text.as_bytes());
        assert!(
            !events.iter().any(|e| matches!(e, PlotEvent::Relayout)),
            "{text}"
        );
        assert_eq!(events.len(), want, "{text}");
        let mut names = names(p.as_ref());
        assert_eq!(names.split_off(3), Vec::from_iter(extra), "{text}");
        assert_eq!(names, ["min", "in", "fft"]);
    }
}

// ── 任意混合 ──

/// 两份语料里出现过的全部行
fn corpus() -> Vec<&'static str> {
    let pool = include_str!("plot_corpus.rs")
        .lines()
        .chain(include_str!("plot_realistic.rs").lines())
        .flat_map(|l| l.split('"').skip(1).step_by(2))
        .flat_map(|l| l.split("\\n"))
        .filter(|l| !l.is_empty() && !l.contains('\\'));
    let pool: Vec<&str> = pool.collect();
    assert!(pool.len() > 300, "取到了语料：{}", pool.len());
    pool
}

/// 一段段重复的几种行，才走得到改判的分支
fn mixture(pool: &[&str], rng: &mut Rng, bursts: usize) -> Vec<String> {
    let mut out = Vec::new();
    for i in 0..bursts {
        let from = rng.below(pool.len());
        let some = &pool[from..(from + 1 + rng.below(4)).min(pool.len())];
        for k in 0..rng.below(30) {
            let l = some[k % some.len()].replace("{i}", &(i * 7 + k).to_string());
            out.push(l.replace("{n}", &(k % 7).to_string()));
        }
    }
    out
}

/// 预热之后不管再来什么：帧只多不少，已有通道的名字不消失、不挪位
#[test]
fn nothing_ever_disappears_after_the_start() {
    let pool = corpus();
    let warm_ups = [
        "temp=20.1 hum=41",
        "1,2,3",
        "[IMU] 1,2,3",
        "a: 1\nb: 2",
        "Burst {i}: 2.5",
    ];
    let mut rng = Rng::new(5);
    for round in 0..20 {
        let mut s = Screen::new(["", ","][round % 2]);
        for i in 0..300 {
            let warm_up = warm_ups[round % warm_ups.len()].replace("{i}", &(1000 + i).to_string());
            warm_up.lines().for_each(|l| s.line(l));
        }
        let restarts = s.relayouts;
        let mut known = s.names();
        for l in mixture(&pool, &mut rng, 200) {
            let rows = s.rows.len();
            s.line(&l);
            assert!(s.rows.len() >= rows, "第 {round} 轮，{l:?} 之后帧变少了");
            let names = s.names();
            assert_eq!(names[..known.len()], known, "第 {round} 轮，{l:?} 之后");
            known = names;
        }
        assert_eq!(s.relayouts, restarts);
    }
}

/// 分包模式同样如此；中途重连也不例外
#[test]
fn no_array_ever_disappears_after_the_start() {
    let pool = corpus();
    let mut rng = Rng::new(6);
    for round in 0..20 {
        let mut p = package("", 0);
        feed(p.as_mut(), "min: 1,2,3\nfft: 1,2,3\n".repeat(20).as_bytes());
        let mut known = names(p.as_ref());
        for (i, l) in mixture(&pool, &mut rng, 200).iter().enumerate() {
            if i % 500 == 499 {
                p.resync();
            }
            let events = feed(p.as_mut(), format!("{l}\n").as_bytes());
            assert!(
                !events.iter().any(|e| matches!(e, PlotEvent::Relayout)),
                "{l}"
            );
            let names = names(p.as_ref());
            // 通道占满时，最后一个只写过一次的 `buf31` 改叫 `buf`，位置不变
            assert!(names.len() >= known.len(), "第 {round} 轮，{l:?} 之后");
            assert_eq!(names[..2], known[..2], "第 {round} 轮，{l:?} 之后");
            known = names;
        }
    }
}

/// 上述任何内容，怎样切块都得到同样的事件
#[test]
fn long_mixtures_do_not_depend_on_chunks() {
    let pool = corpus();
    for seed in 1..=6 {
        let text = mixture(&pool, &mut Rng::new(seed), 100).join("\n") + "\n";
        for make in [|| stream(""), || stream(","), || package("", 0)] {
            let whole = whole_outcome(&make, text.as_bytes());
            for max in [1, 40, 5000] {
                assert_random_chunks("混合", &make, text.as_bytes(), &whole, seed, max);
            }
        }
    }
}

// ── 同一种格式永远画进同样的通道 ──

/// 把 `block(k)` 依次喂进去：通道正好是 `want`，一帧不清，每个值都在
fn steady(label: &str, n: usize, want: &[&str], block: impl Fn(usize) -> Vec<String>) -> Screen {
    let mut s = Screen::new("");
    for k in 0..n {
        for line in block(k) {
            s.line(&line);
        }
    }
    assert_eq!(s.names(), want, "{label}");
    assert_eq!(s.relayouts, 0, "{label}");
    s
}

/// 小节标题（带不带编号、缩不缩进）都不进名字，也不影响别的行
#[test]
fn headings_change_nothing() {
    let headings = [
        "第{}次测量：",
        "第{}轮：",
        "===== 第{}次采样 =====",
        "Test {}:",
        "Run {}:",
        "数据{}:",
        "--- Report {} ---",
        "Motor {}:",
        "=== Memory ===",
        "[Stats]",
        "Results:",
    ];
    for heading in headings {
        for (start, indent) in [(1, ""), (95, ""), (1, "  ")] {
            let title = |k: usize| heading.replace("{}", &(start + k).to_string());
            let s = steady(heading, 200, &["电压", "电流"], |k| {
                let body = [format!("电压：3.{k:03}V"), format!("电流：{k}mA")];
                let body = body.map(|l| format!("{indent}{l}"));
                [title(k), body[0].clone(), body[1].clone()].to_vec()
            });
            assert!(s.rows.len() >= 199, "{heading}: {}", s.rows.len());
        }
        // 一直在打印的量，中间夹着周期小节
        let title = |k: usize| heading.replace("{}", &k.to_string());
        let s = steady(heading, 600, &["rpm", "cur", "heap"], |k| {
            let mut lines = vec![format!("rpm: {k}, cur: 0.3")];
            if k % 10 == 0 {
                lines.extend([title(k), format!("heap: {}", 20000 + k)]);
            }
            lines
        });
        let rpm: Vec<f64> = (0..600).map(f64::from).collect();
        let mut got = s.values("rpm");
        got.dedup();
        assert_eq!(got, rpm, "{heading}");
    }
}

/// 状态、数值与说明怎样变，名字都不变：每种写法几行轮换，换得快、换得慢、
/// 早已画了几千行才第一次换，结果都一样
#[test]
fn states_and_remarks_never_split_a_signal() {
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["ON temp={} set=22.0", "OFF temp={} set=22.0"],
            &["temp", "set"],
        ),
        (&["HEAT temp={}", "COOL temp={}"], &["temp"]),
        (&["开 温度={}", "关 温度={}"], &["温度"]),
        (&["HIGH temp={}", "LOW temp={}"], &["temp"]),
        (&["CC V={} I=1", "CV V={} I=1"], &["V", "I"]),
        (
            &[
                "Heater1: OFF, temp: {}, set: 60",
                "Heater1: OFF, temp: {}, set: 61",
            ],
            &["temp", "set"],
        ),
        (
            &[
                "M1: SPINUP, rpm={}",
                "M1: RUN, rpm={}",
                "M1: BRAKING, rpm={}",
            ],
            &["rpm"],
        ),
        (&["Temp (rising): {} C", "Temp (falling): {} C"], &["Temp"]),
        (
            &["RSSI (excellent): {}", "RSSI (good): {}", "RSSI (poor): {}"],
            &["RSSI"],
        ),
        (
            &["Battery (charging): {}%", "Battery (full): {}%"],
            &["Battery"],
        ),
    ];
    for (forms, want) in cases {
        for (hold, before) in [
            (1, 0),
            (2, 0),
            (3, 0),
            (40, 0),
            (1, 5000),
            (2, 5000),
            (7, 5000),
        ] {
            let label = format!("{} ×{hold}+{before}", forms[0]);
            let n = before + 400;
            let s = steady(&label, n, want, |k| {
                let turn = k.saturating_sub(before) / hold;
                vec![forms[turn % forms.len()].replace("{}", &k.to_string())]
            });
            assert!(s.rows.len() >= n - 1, "{label}: {}", s.rows.len());
        }
    }
    // 有时是数、有时是状态字的量：同一行里别的量不受影响
    let cases = [
        ("Heater1: {}, temp: 25, set: 60", "45%", "OFF"),
        ("T1: {}, hum: 25", "23", "FAULT"),
        ("PWM1: {} temp: 25", "23", "OFF"),
    ];
    for (form, number, word) in cases {
        for first in [number, word] {
            let mut s = Screen::new("");
            let other = if first == number { word } else { number };
            for k in 0..400 {
                let value = if k / 5 % 2 == 0 { first } else { other };
                s.line(&form.replace("{}", value));
            }
            let names = s.names();
            let count = form.matches(':').count();
            assert_eq!(names.len(), count, "{form} {first}: {names:?}");
            assert!(names.iter().all(|n| !n.contains('.')), "{form}: {names:?}");
            assert!(s.rows.len() >= 390, "{form} {first}: {}", s.rows.len());
        }
    }
}

/// 状态字打在哪个位置都不进名字，每行一换也不拆
#[test]
fn a_state_may_stand_anywhere() {
    #[rustfmt::skip]
    let forms: &[(&[&str], &[&str])] = &[
        (&["v", "i"], &[
            "{S}: v={} i=2", "{S} v={} i=2", "{S}, v={}, i=2", "{S} | v={} | i=2", "[{S}] v: {}, i: 2",
            "({S}) v={} i=2", "<{S}> v={} i=2", "<{S}|v:{}|i:2>", "{S} -> v={} i=2", "== {S} == v={} i=2",
            "state={S} v={} i=2", "State: {S} v: {} i: 2", "Mode={S}; v={}; i=2", "v={} i=2 {S}",
            "v={} i=2 ({S})", "v={}, {S}, i=2", "v={} | {S} | i=2", "v: {} V ({S}), i: 2 A",
            "Motor: {S} v={} i=2", "[motor] {S}: v={} i=2", "I (12) motor: {S} v={} i=2",
            "I (12) motor: {S}: v={} i=2", "{S} {\"v\":{},\"i\":2}", "{S}: {\"v\":{},\"i\":2}",
            "{\"state\":\"{S}\",\"v\":{},\"i\":2}", "M1: {S} v={} i=2", "M1: {S}, v={}, i=2",
        ]),
        (&["", ""], &["{S} {} 2", "{S},{},2", "[{S}] {} 2", "{},2,{S}", "{},{S},2", "I (12) motor: {S},{},2"]),
        (&["M1.v", "M1.i"], &["[M1] {S}: v={} i=2", "[M1][{S}] v={} i=2"]),
        (&["电压", "电流"], &[
            "{S}，电压：{}V，电流：2A", "状态：{S}，电压：{}V，电流：2A", "【{S}】电压：{}V 电流：2A",
        ]),
        (&["speed"], &["speed ({S}): {} rpm", "speed: {} rpm {S}", "speed={}({S})"]),
    ];
    // 小写的状态字夹在名字中间时，与名字分不清
    #[rustfmt::skip]
    let shouted: &[(&[&str], &[&str])] = &[
        (&["v", "i"], &["v={} {S} i=2"]),
        (&["motor.v", "motor.i"], &["motor {S}: v={} i=2", "motor {S} v={} i=2"]),
        (&["M1.v", "M1.i"], &["M1 {S} v={} i=2", "M1 {S}: v={} i=2", "[M1] {S} v={} i=2"]),
        (&["speed"], &["{S} speed: {} rpm", "{S} speed={}"]),
    ];
    let upper: &[&[&str]] = &[
        &["RUN", "STOP"],
        &["ON", "OFF"],
        &["CC", "CV"],
        &["MODE1", "MODE2"],
    ];
    let lower: &[&[&str]] = &[
        &["run", "stop", "idle"],
        &["Charging", "Idle"],
        &["运行", "停止"],
    ];
    let mut wrong = Vec::new();
    let mut check = |forms: &[(&[&str], &[&str])], words: &[&[&str]]| {
        for (want, form) in forms.iter().flat_map(|f| f.1.iter().map(|t| (f.0, t))) {
            // `speed(MODE1)`：带编号的不是说明
            let words = words
                .iter()
                .filter(|w| w[0] != "MODE1" || !form.contains("speed"));
            for (words, hold) in words.flat_map(|w| [1, 3, 17].map(|hold| (w, hold))) {
                let mut s = Screen::new("");
                for k in 0..200 {
                    let state = words[k / hold % words.len()];
                    s.line(
                        &form
                            .replace("{S}", state)
                            .replace("{}", &(k % 37).to_string()),
                    );
                }
                if s.names() != want {
                    wrong.push(format!("{form} {}/{hold}: {:?}", words[0], s.names()));
                }
            }
        }
    };
    check(forms, upper);
    check(forms, lower);
    check(shouted, upper);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    // 同一行里两个都有，状态字是量名的一部分
    for (form, want) in [
        ("HIGH limit: {} LOW limit: 10", ["HIGH limit", "LOW limit"]),
        ("ON time={} OFF time=3", ["ON time", "OFF time"]),
        ("charge: v={} | discharge: v=3", ["charge.v", "discharge.v"]),
        ("sent: n={} | lost: n=3", ["sent.n", "lost.n"]),
    ] {
        steady(
            form,
            50,
            &want,
            |k| vec![form.replace("{}", &k.to_string())],
        );
    }
}

/// 带日志前缀的一句话，不是后面裸数据的表头
#[test]
fn a_logged_sentence_is_no_header() {
    let want = ["", "", "temp"];
    let s = steady("warning", 20, &want, |k| {
        let mut lines = vec![format!("[INFO] temp={k}")];
        lines.extend((k % 5 == 0).then(|| "[WARN] temp high".to_string()));
        lines.push(format!("{k}.5 7.1"));
        lines
    });
    assert_eq!(s.values("temp").len(), 18); // 头两次用来确认名字
}

/// 名字里的方括号照原样；`|` 结束一组；括号里的编号不是源码行号
#[test]
fn printed_names_are_kept() {
    let cases: &[(&str, &[&str])] = &[
        (
            "Motor[1] Speed: {} Motor[2] Speed: -5",
            &["Motor[1] Speed", "Motor[2] Speed"],
        ),
        ("Cell[1] Voltage: {} mV", &["Cell[1] Voltage"]),
        (
            "I (300) EXAMPLE: ADC1 Channel[2] Raw Data: {}",
            &["ADC1.Channel[2] Raw Data"],
        ),
        (
            "axis0: pos {} vel 0.2 | axis1: pos 0.3 vel 0.4 | vbus 24.1",
            &["axis0.pos", "axis0.vel", "axis1.pos", "axis1.vel", "vbus"],
        ),
        (
            "acc: x={} y=2 | gyr: x=1 y=2 | temp=25",
            &["acc.x", "acc.y", "gyr.x", "gyr.y", "temp"],
        ),
        (
            "左轮: 转速={} | 右轮: 转速=2 | 电压=24.1",
            &["左轮.转速", "右轮.转速", "电压"],
        ),
        (
            "Motor: rpm={} | cur=2 | Temp: 30 | Batt: v=3.7 pct=80 | uptime=5",
            &["Motor.rpm", "cur", "Temp", "Batt.v", "Batt.pct", "uptime"],
        ),
        ("[node:01] temp={} hum=40", &["node", "temp", "hum"]),
        ("infl {} outfl 2.0", &["infl", "outfl"]),
    ];
    for (form, want) in cases {
        let s = steady(form, 50, want, |k| vec![form.replace("{}", &k.to_string())]);
        assert!(s.rows.len() >= 49, "{form}");
    }
    // 同一个量换了单位，换算到最初的单位
    let units = [("t=30s", 30.0), ("t=1.5min", 90.0), ("t=2h", 7200.0)];
    let s = steady("t", 9, &["t"], |k| vec![units[k / 3].0.into()]);
    let mut got = s.values("t");
    got.dedup();
    assert_eq!(got, units.map(|u| u.1));
}
