//! 逐点模式的跨行行为：成帧、通道登记、表头、换列、重连、编码、上限、预览原因。

mod plot_util;

use maxcom_core::plot::format::AsciiSplit;
use maxcom_core::plot::PlotEvent;
use plot_util::*;

const NAN: f64 = f64::NAN;

/// 喂若干行，返回全部帧
fn lines(p: &mut Parser, text: &[impl AsRef<str>]) -> Vec<Vec<f64>> {
    let mut rows = Vec::new();
    for l in text {
        let line = format!("{}\n", l.as_ref());
        rows.extend(rows_of(&feed(p.as_mut(), line.as_bytes())));
    }
    rows
}

// ── 成帧 ──

#[test]
fn one_value_per_line_becomes_one_row_per_cycle() {
    let mut p = stream("");
    let rows: Vec<_> = (0..100)
        .flat_map(|i| {
            let l = [
                format!("Temp: {i} C"),
                format!("Hum = {} %", i + 1),
                format!("P: {}", i + 2),
            ];
            lines(&mut p, &l)
        })
        .collect();
    assert_eq!(rows.len(), 100);
    for (i, r) in rows.iter().enumerate() {
        let i = i as f64;
        assert_eq!(*r, [i, i + 1.0, i + 2.0], "每一帧都来自同一轮");
    }
}

/// 慢速量夹在快速行中间：帧数只由快速行决定，慢速量保持上一个值
#[test]
fn slow_key_neither_adds_nor_steals_rows() {
    let mut p = stream("");
    let mut rows = Vec::new();
    for i in 0..500 {
        rows.extend(lines(&mut p, &[format!("spd={i} iq={}", i * 2)]));
        if i % 25 == 24 {
            rows.extend(lines(&mut p, &[format!("temp={i}")]));
        }
    }
    assert_eq!(names(p.as_ref()), ["spd", "iq", "temp"]);
    // 末尾那帧可能还在等 temp
    assert!((499..=500).contains(&rows.len()), "{}", rows.len());
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(r[..2], [i as f64, i as f64 * 2.0]);
    }
    let last = rows.last().unwrap();
    assert_eq!(last[2], 474.0, "慢速量保持最近一次的值");
}

/// 丢一行只影响那一轮，之后立即重新对齐
#[test]
fn a_lost_line_does_not_shift_later_rows() {
    for lost in 0..4 {
        let mut p = stream("");
        let mut rows = Vec::new();
        for i in 0..40 {
            for (k, name) in ["a", "b", "c", "d"].iter().enumerate() {
                if i == 20 && k == lost {
                    continue;
                }
                rows.extend(lines(&mut p, &[format!("{name}: {i}")]));
            }
        }
        assert_eq!(rows.len(), 40, "丢第 {lost} 行");
        for (i, r) in rows.iter().enumerate() {
            let mut want = [i as f64; 4];
            if i == 20 {
                want[lost] = 19.0;
            }
            assert_eq!(*r, want, "丢第 {lost} 行，第 {i} 帧");
        }
    }
}

#[test]
fn missing_keys_hold_and_order_does_not_matter() {
    let mut p = stream("");
    let rows = lines(
        &mut p,
        &[
            "a=1 b=2 c=3",
            "a=4 b=5 c=6",
            "c=9 a=7 b=8",
            "a=10 c=12",
            "b=14 a=13 c=15",
        ],
    );
    assert_eq!(names(p.as_ref()), ["a", "b", "c"]);
    let want = [
        vec![1.0, 2.0, 3.0],
        vec![4.0, 5.0, 6.0],
        vec![7.0, 8.0, 9.0],
        vec![10.0, 8.0, 12.0],
        vec![13.0, 14.0, 15.0],
    ];
    assert!(same_rows(&rows, &want), "{rows:?}");
}

/// 一个量消失后不再等它；回来后又能凑成整帧
#[test]
fn a_key_that_stops_does_not_stall_the_plot() {
    let mut p = stream("");
    let mut rows = 0;
    for i in 0..50 {
        rows += lines(&mut p, &[format!("a: {i}"), format!("b: {i}")]).len();
    }
    for i in 0..50 {
        rows += lines(&mut p, &[format!("a: {i}")]).len();
    }
    assert!(rows >= 99, "b 停发后 a 仍逐行出帧：{rows}");
    let mut tail = Vec::new();
    for i in 100..120 {
        tail.extend(lines(&mut p, &[format!("a: {i}"), format!("b: {i}")]));
    }
    assert_eq!(tail.last().unwrap(), &[119.0, 119.0]);
}

// ── 通道登记 ──

#[test]
fn first_value_is_backfilled() {
    let mut p = stream("");
    assert!(lines(&mut p, &["temp:25"]).is_empty());
    assert_eq!(reason(p.as_ref()).as_deref(), Some("pending_confirm"));
    assert_eq!(lines(&mut p, &["temp:26"]), [[25.0], [26.0]]);
}

/// 名字间隔超过 50 行才重复：当作两次互不相干的打印
#[test]
fn confirmation_window_is_counted_in_lines() {
    for (gap, plotted) in [(40, true), (60, false)] {
        let mut p = stream("");
        lines(&mut p, &["x: 1"]);
        let chat: Vec<_> = (0..gap).map(|_| "still waiting for sensor").collect();
        lines(&mut p, &chat);
        assert_eq!(!lines(&mut p, &["x: 2"]).is_empty(), plotted, "间隔 {gap}");
    }
}

#[test]
fn boot_chatter_does_not_take_channels() {
    let mut p = stream("");
    let boot = [
        "SPI Speed : 40MHz",
        "heap: 293 KB",
        "baud=115200",
        "I (31) boot: chip revision: 3",
    ];
    lines(&mut p, &boot);
    let mut rows = 0;
    for i in 0..100 {
        rows += lines(&mut p, &[format!("spd={i} iq=1")]).len();
    }
    assert_eq!(names(p.as_ref()), ["spd", "iq"]);
    assert_eq!(rows, 100);
    lines(&mut p, &boot); // 中途复位一次
    assert_eq!(names(p.as_ref()), ["spd", "iq"]);
}

/// 新名字只追加在末尾，已有下标不变
#[test]
fn new_channels_append_at_the_end() {
    let mut p = stream("");
    lines(&mut p, &["b=1 a=2", "b=1 a=2"]);
    lines(&mut p, &["aa=9 b=1 a=2"]);
    assert_eq!(names(p.as_ref()), ["b", "a"]);
    let rows = lines(&mut p, &["aa=9 b=1 a=2"]);
    assert_eq!(names(p.as_ref()), ["b", "a", "aa"]);
    assert_eq!(rows, [[1.0, 2.0, 9.0]]);
}

#[test]
fn named_and_unnamed_lines_share_the_plot() {
    let mut p = stream("");
    let mut rows = Vec::new();
    for i in 0..10 {
        rows.extend(lines(&mut p, &[format!("{i},{i}"), format!("temp={i}")]));
    }
    assert_eq!(names(p.as_ref()), ["", "", "temp"]);
    assert_eq!(rows.last().unwrap(), &[9.0, 9.0, 9.0]);
}

// ── 单位 ──

#[test]
fn unit_prefix_switches_are_scaled_to_the_first_unit() {
    for (text, unit, want) in [
        (["I=950mA", "I=1.02A"], "mA", [950.0, 1020.0]),
        (["I=1.02A", "I=950mA"], "A", [1.02, 0.95]),
        (["R=4.7k", "R=980"], "k", [4.7, 0.98]),
        (["R=980", "R=1.2kΩ"], "Ω", [980.0, 1200.0]),
        (["C=100nF", "C=0.22uF"], "nF", [100.0, 220.0]),
        (["R=4.7kΩ", "R=5kΩ"], "kΩ", [4.7, 5.0]),
        // 有一方不是已知单位：分不清是不是另一个量，数值照旧
        (["x=5V", "x=6widgets"], "V", [5.0, 6.0]),
    ] {
        let mut p = stream("");
        let rows = lines(&mut p, &text);
        assert_eq!(rows, [[want[0]], [want[1]]], "{text:?}");
        assert_eq!(p.channels()[0].unit, unit, "{text:?}");
    }
}

/// 同名而量纲冲突的是两个量：各自成通道，谁也不写进对方
#[test]
fn incompatible_units_are_separate_channels() {
    let mut p = stream("");
    lines(&mut p, &["x=5V", "x=6A", "x=7V", "x=8A", "x=9V"]);
    assert_eq!(p.channels(), [info("x", "V"), info("x (A)", "A")]);
}

// ── 表头 ──

#[test]
fn header_applies_only_right_before_matching_data() {
    // (各行, 期望名字)
    for (text, want) in [
        (vec!["a,b", "1,2"], vec!["a", "b"]),
        (vec!["a\tb", "1\t2"], vec!["a", "b"]),
        (vec!["a,b,c", "1,2"], vec!["", ""]),
        (vec!["a,b", "System init OK", "1,2"], vec!["", ""]),
        (vec!["a,b", "1 2"], vec!["", ""]),
        (vec!["1,2", "a,b", "3,4"], vec!["", ""]),
        (vec!["a,b", "1,2", "c,d", "3,4"], vec!["a", "b"]),
    ] {
        let mut p = stream("");
        lines(&mut p, &text);
        assert_eq!(names(p.as_ref()), want, "{text:?}");
    }
}

// ── 换列 ──

#[test]
fn relock_needs_a_steady_new_width() {
    let mut p = stream(",");
    lines(&mut p, &["1,2,3", "1,2,3"]);
    assert_eq!(p.channels().len(), 3);
    let rows = lines(&mut p, &["1,2", "1,2", "1,2", "1,2", "1,2,3", "1,2"]);
    assert_eq!(rows, [[1.0, 2.0, 3.0]], "断断续续的短行都是坏行");
    assert_eq!(p.error_count(), 5);
    assert!(lines(&mut p, &["8,9"; 15]).is_empty());
    let rows = lines(&mut p, &["8,9"]);
    // 比三列的行多出 20 条：换列，补画最后没断开的 17 条；原来三列留着，不再更新
    assert_eq!(p.channels().len(), 5);
    assert_eq!((rows.len(), p.error_count()), (17, 4));
    assert!(same(&rows[0], &[NAN, NAN, NAN, 1.0, 2.0]), "{rows:?}");
    assert!(same(&rows[16], &[NAN, NAN, NAN, 8.0, 9.0]), "{rows:?}");
}

#[test]
fn relock_keeps_named_channels() {
    let mut p = stream("");
    for _ in 0..3 {
        lines(&mut p, &["1,2,3", "temp=25"]);
    }
    assert_eq!(names(p.as_ref()), ["", "", "", "temp"]);
    let mut last = Vec::new();
    for _ in 0..30 {
        last = lines(&mut p, &["7,8", "temp=26"]);
    }
    assert_eq!(names(p.as_ref()), ["", "", "", "temp", "", ""]);
    assert!(
        same_rows(&last, &[vec![NAN, NAN, NAN, 26.0, 7.0, 8.0]]),
        "{last:?}"
    );
}

// ── 重连与重置 ──

#[test]
fn resync_drops_the_partial_line_and_keeps_channels() {
    let mut p = stream("");
    lines(&mut p, &["a=1 b=2", "a=1 b=2"]);
    assert!(feed(p.as_mut(), b"a=3 b=99").is_empty());
    p.resync();
    assert_eq!(names(p.as_ref()), ["a", "b"]);
    // 重连后第一段是半行的尾巴
    assert_eq!(lines(&mut p, &["a=5 b=6"]), [[5.0, 6.0]]);
    p.reset();
    assert!(p.channels().is_empty());
    assert!(p.preview().is_none());
}

#[test]
fn resync_does_not_join_halves_of_two_cycles() {
    let mut p = stream("");
    for i in 0..5 {
        lines(&mut p, &[format!("a: {i}"), format!("b: {i}")]);
    }
    lines(&mut p, &["a: 100"]);
    p.resync();
    let rows = lines(&mut p, &["b: 6", "a: 7", "b: 7"]);
    assert!(rows.iter().all(|r| r[0] != 100.0), "{rows:?}");
    assert_eq!(rows.last().unwrap(), &[7.0, 7.0]);
}

#[test]
fn skip_one_is_safe_on_an_empty_buffer() {
    let mut p = stream("");
    p.skip_one();
    feed(p.as_mut(), b"x1,2,3");
    p.skip_one();
    assert_eq!(rows_of(&feed(p.as_mut(), b"\n")), [[1.0, 2.0, 3.0]]);
    p.skip_one();
}

// ── 编码 ──

#[test]
fn encodings_are_decoded_per_line() {
    let gbk = encoding_rs::GBK.encode("温度：25.3℃，湿度：48.2%\n").0;
    let latin1: &[u8] = b"temp=25.3\xB0C\n";
    let broken: &[u8] = b"\xFF\xFF\xFEtemp=1\n";
    for (bytes, want) in [
        (gbk.as_ref(), vec![info("温度", "℃"), info("湿度", "%")]),
        (latin1, vec![info("temp", "°C")]),
    ] {
        let mut p = stream("");
        feed(p.as_mut(), &bytes.repeat(2));
        assert_eq!(p.channels(), want);
        assert_chunking_invariant("编码", || stream(""), &bytes.repeat(2));
    }
    // 乱码不影响后面的正常行
    let mut p = stream("");
    feed(p.as_mut(), broken);
    assert_eq!(lines(&mut p, &["1,2", "3,4"]).len(), 2);
}

#[test]
fn every_line_ending_works() {
    for eol in ["\n", "\r\n", "\r", "\n\n", "\n\r"] {
        let mut p = stream("");
        let text = ["1,2", "3,4", ""].join(eol);
        assert_eq!(
            rows_of(&feed(p.as_mut(), text.as_bytes())),
            [[1.0, 2.0], [3.0, 4.0]],
            "{eol:?}"
        );
    }
}

// ── 前缀与自定义分隔符 ──

#[test]
fn filter_prefix_selects_lines_before_or_after_the_log_prefix() {
    for line in [
        "$PID kp=1 ki=2",
        "I (12) TAG: $PID kp=1 ki=2",
        "[12:34:56] $PID kp=1 ki=2",
    ] {
        let mut p = parser("", Some("$PID"), AsciiSplit::Channel, 0);
        assert_eq!(
            lines(&mut p, &[line, line]),
            [[1.0, 2.0], [1.0, 2.0]],
            "{line}"
        );
        lines(&mut p, &["other=1", "other=1"]);
        assert_eq!(names(p.as_ref()), ["kp", "ki"]);
        assert_eq!(reason(p.as_ref()).as_deref(), Some("prefix_mismatch"));
        assert_eq!(p.error_count(), 0);
    }
}

#[test]
fn unusual_delimiters() {
    for (d, line) in [
        ("#", "1#2#3"),
        ("--", "1--2--3"),
        ("\\t", "1\t2\t3"),
        ("&", "1&2&3"),
    ] {
        let mut p = stream(d);
        assert_eq!(lines(&mut p, &[line]), [[1.0, 2.0, 3.0]], "{d:?}");
    }
    let mut p = stream("#");
    lines(&mut p, &["kp1=1#kp2=2", "kp1=1#kp2=2"]);
    assert_eq!(names(p.as_ref()), ["kp1", "kp2"]);
    let mut p = stream("#");
    lines(&mut p, &["[M1] spd=1#iq=2", "[M1] spd=1#iq=2"]);
    assert_eq!(names(p.as_ref()), ["M1.spd", "M1.iq"]);
}

// ── 上限 ──

#[test]
fn channel_and_value_limits() {
    let row = |n: usize| join(0..n, ",");
    for (n, code) in [
        (32, None),
        (33, Some("too_many_channels")),
        (64, Some("too_many_channels")),
        (65, Some("too_many_values")),
    ] {
        let mut p = stream("");
        let rows = lines(&mut p, &[row(n)]);
        assert_eq!(reason(p.as_ref()).as_deref(), code, "{n} 列");
        assert_eq!(rows.len(), usize::from(code.is_none()));
        assert_eq!(p.error_count(), u64::from(code.is_some()));
    }
    // 名字不断变化也不会无限长通道
    let mut p = stream("");
    for i in 0..200 {
        let l = format!("k{i}x=1");
        lines(&mut p, &[l.clone(), l]);
    }
    assert_eq!(p.channels().len(), 32);
}

#[test]
fn overlong_line_is_discarded_up_to_the_newline() {
    let mut p = stream("");
    lines(&mut p, &["1,2"]);
    let junk = "7,8,".repeat(10_000);
    for chunk in junk.as_bytes().chunks(1000) {
        assert!(feed(p.as_mut(), chunk).is_empty(), "不得切成几段当数据");
    }
    assert_eq!(rows_of(&feed(p.as_mut(), b"9,9\n3,4\n")), [[3.0, 4.0]]);
    assert_eq!(p.error_count(), 1);
    let text = format!("1,2\n{junk}\n");
    let whole = whole_outcome(&|| stream(""), text.as_bytes());
    for seed in 1..5 {
        assert_random_chunks(
            "超长行",
            &|| stream(""),
            text.as_bytes(),
            &whole,
            seed,
            3000,
        );
    }
}

// ── 预览 ──

#[test]
fn preview_reason_for_every_stream_code() {
    let long = "x".repeat(20_000);
    let wide = join(0..100, ",");
    let many = join(0..40, ",");
    let cases: &[(&[&str], Option<&str>, u64)] = &[
        (&["1,2"], None, 0),
        (&["hello world"], Some("no_number"), 0),
        (&["vol,cur"], Some("header"), 0),
        (&["temp:25"], Some("pending_confirm"), 0),
        (&["1,2,3", "1,2"], Some("width_mismatch"), 1),
        (&[&wide], Some("too_many_values"), 1),
        (&[&many], Some("too_many_channels"), 1),
        (&[&long], Some("line_too_long"), 1),
        (&[r#"{"a":1,"b":"#], Some("malformed"), 1),
        (&["Kp= Ki= Kd="], Some("empty_value"), 0),
        (&["12:34:56"], Some("clock_only"), 0),
    ];
    for (text, code, errors) in cases {
        let mut p = stream("");
        lines(&mut p, text);
        let v = p.preview().expect("有预览");
        assert_eq!(v.reason.as_deref(), *code, "{:.40?}", text);
        assert_eq!(v.accepted, code.is_none());
        assert_eq!(p.error_count(), *errors, "{:.40?}", text);
        assert!(v.raw.chars().count() <= 201);
        assert!(v.fields.len() <= 16);
    }
}

#[test]
fn preview_shows_what_was_recognised() {
    let mut p = stream("");
    lines(
        &mut p,
        &["\u{1b}[32mI (12) FOC: Iq=2.31A pos=(1,nan)\u{1b}[0m", "   "],
    );
    let v = p.preview().unwrap();
    assert_eq!(v.raw, "I (12) FOC: Iq=2.31A pos=(1,nan)");
    let got: Vec<_> = v
        .fields
        .iter()
        .map(|f| (f.name.as_str(), f.value, f.unit.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("Iq", Some(2.31), "A"),
            ("pos[0]", Some(1.0), ""),
            ("pos[1]", None, "")
        ]
    );
}

// ── 健壮性 ──

/// 任意输入都要满足的约定
fn check_invariants(p: &mut Parser, bytes: &[u8]) {
    let mut last = None;
    p.feed_events(bytes, &mut |e| match e {
        PlotEvent::Row(r) => {
            assert!((1..=32).contains(&r.len()));
            last = Some(r.len());
        }
        PlotEvent::Package { data, .. } => assert!((2..=65536).contains(&data.len())),
        PlotEvent::Relayout => {}
    });
    if let Some(n) = last {
        assert_eq!(n, p.channels().len(), "帧宽与通道数一致：{bytes:?}");
    }
    if let Some(v) = p.preview() {
        assert_eq!(v.accepted, v.reason.is_none());
    }
}

fn every_config() -> Vec<Parser> {
    let mut all = Vec::new();
    for split in [AsciiSplit::Channel, AsciiSplit::Package] {
        for d in ["", ",", ";", " ", "\t", "|", "#", "ab"] {
            for (prefix, count) in [(None, 0), (None, 3), (Some("$"), 0)] {
                all.push(parser(d, prefix, split, count));
            }
        }
    }
    all
}

#[test]
fn random_bytes_never_panic() {
    let mut rng = Rng::new(7);
    for mut p in every_config() {
        for _ in 0..150 {
            let n = rng.below(120);
            let mut bytes: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
            bytes.push(b'\n');
            check_invariants(&mut p, &bytes);
            if rng.below(10) == 0 {
                p.skip_one();
                p.resync();
            }
        }
    }
}

/// 随机拼接语法片段：比纯随机字节更容易走到深处
#[test]
fn random_fragments_never_panic() {
    #[rustfmt::skip]
    const PARTS: &[&str] = &[
        "a", "kp1", "温度", "M1", "1", "-2.5", "0x1F", "1e400", "nan", "-", "+", ".", "e5", "=", ":",
        "：", "，", ",", ";", "|", " ", "  ", "\t", "[", "]", "(", ")", "{", "}", "\"", "'", "°C", "%",
        "kΩ", "m/s^2", "§", ">", "<", "/", "*", "#", "$", "->", ":=", "I (12) ", "12:34:56", "::",
        "2024-05-12", "192.168.1.1", "null", "true", "\\", "\u{1b}[0m", "\u{1b}[", "−", "\u{2028}", "é",
        "99999999999999999999", "0b", "0x", "1.#INF", "...", "_", "{\"a\":", "[1,2", "\u{0}",
    ];
    let mut rng = Rng::new(11);
    for mut p in every_config() {
        for _ in 0..400 {
            let mut line: String = (0..1 + rng.below(12))
                .map(|_| PARTS[rng.below(PARTS.len())])
                .collect();
            line.push('\n');
            check_invariants(&mut p, line.as_bytes());
        }
    }
}

#[test]
fn random_logs_are_chunking_invariant() {
    #[rustfmt::skip]
    const LINES: &[&str] = &[
        "a=1 b=2", "a: 3", "b: 4", "1,2,3", "4,5", "temp:25.3℃", "x,y,z", "hello", "{\"a\":1}", "",
        "12:34:56", "Kp=", ">t:1:2;3:4§V", "R=1.2kΩ", "R=980", "[M1] a=1", "a=1,,b=2",
    ];
    let mut rng = Rng::new(3);
    for round in 0..40 {
        let mut text = String::new();
        for _ in 0..25 {
            text.push_str(LINES[rng.below(LINES.len())]);
            text.push('\n');
        }
        for d in ["", ","] {
            let make = || stream(d);
            let whole = whole_outcome(&make, text.as_bytes());
            for max in [1, 3, 17, 90] {
                let label = format!("{text:?}");
                assert_random_chunks(&label, &make, text.as_bytes(), &whole, round + 1, max);
            }
        }
    }
}

#[test]
fn a_value_never_seen_is_nan() {
    let mut p = stream("");
    lines(&mut p, &["1,2", "temp=5", "3,4"]);
    let rows = lines(&mut p, &["1,2 "]);
    assert_eq!(rows, [[1.0, 2.0]]);
    // 固定列数时缺的列不会凭空补齐
    let mut p = parser(",", None, AsciiSplit::Channel, 3);
    assert!(lines(&mut p, &["1,2"]).is_empty());
    assert_eq!(p.error_count(), 1);
    let mut p = stream(",");
    let rows = lines(&mut p, &["a=1,b=2", "c=5,b=3", "c=6,b=4"]);
    assert!(same_rows(&rows[..1], &[vec![1.0, 2.0]]));
    let mut q = stream(",");
    let rows = lines(&mut q, &["a=nan,b=2"]);
    assert!(same_rows(&rows, &[vec![NAN, 2.0]]));
}
