//! 变形测试：`plot_programs*.txt` 里每个程序是一段固件的打印格式，标明每个数属于哪个通道。
//! 只改数值、状态字、消息次序，或插入无关的行、别的程序、时间戳前缀，通道集合与每个通道的数据都必须不变。
//!
//! 格式：`## 名字 [pkg] [ordered] [bare]`，其下每行 `周期[+相位] 原文`，周期写 `0` 的在开头与中途复位时各打印一次，
//! 写 `e` 的偶尔打印；原文里 `\e`、`\r` 是转义字符与回车，另有占位符：
//! - `{通道<单位>|格式|下限..上限|没有读数时打印的字}`，格式同 printf（`d` `x` `X`，其余是浮点，`e3` 科学计数），
//!   `~` 自动换倍率，`T` 自动换时间单位；通道写 `!` 的数不会画出来（SPEC 里的已知限制）
//! - `{通道*个数|格式|下限..上限|分隔符}` 数组；无名通道写作 `_`
//! - `{=甲/乙*3}` 状态字，每个持续 3 轮；`{#+起点}` 计数；`{@}` 毫秒，`{@hms}` 时刻，`{@clock}` 不带毫秒
mod plot_util;

use std::collections::HashMap;

use maxcom_core::plot::format::AsciiSplit;
use maxcom_core::plot::PlotEvent;
use plot_util::*;

struct Field {
    channel: usize,
    unit: String,
    format: String,
    lo: f64,
    hi: f64,
    /// 数组的元素个数；0 = 单个数
    count: usize,
    /// 没有读数时打印的字；数组的分隔符
    word: Option<String>,
}

enum Part {
    Text(String),
    Value(Field),
    State(Vec<String>, u64),
    Count(u64),
    Millis,
    /// 是否带毫秒
    Clock(bool),
}

struct Line {
    /// 0 = 开机时，`SOMETIMES` = 偶尔
    period: u64,
    phase: u64,
    parts: Vec<Part>,
}

const SOMETIMES: u64 = u64::MAX;

/// 数值不会画出来的「通道」
const HIDDEN: &str = "!";

struct Program {
    name: String,
    package: bool,
    /// 前几行必须齐全：表头要紧挨着第一行数据，同名异单位的量先来的那个不带后缀，
    /// 快慢不一的裸词来源只靠节拍区分（都是 SPEC 里的已知限制）
    ordered: bool,
    /// 加了日志前缀就换了意思：前缀后的表头不认，`app: 64 …` 的 64 归 app，`#1` 前面已有标签
    bare: bool,
    /// (通道名, 单位)；无名通道叫 `_0`、`_1`…
    channels: Vec<(String, String)>,
    lines: Vec<Line>,
}

/// 只改值、不改格式的几种变法
#[derive(Clone, Copy, Debug, PartialEq)]
enum Values {
    /// 在上下限之间均匀取
    Uniform,
    /// 位数忽多忽少，常有 0 与个位数
    Magnitudes,
    /// 长时间不变
    Constant,
    /// 浮点数偶尔是 nan
    Nan,
    /// 慢慢来回扫过各种位数，不管上下限；计数从 1 数过 60，再跳到 100 与 1000 前后
    Digits,
}

#[derive(Clone, Copy, Debug)]
struct Variant {
    values: Values,
    /// 状态持续的轮数乘以它；0 = 每次随机
    hold: u64,
    /// 每行有多大机会（百分比）没打印出来
    lost: usize,
    rounds: u64,
}

const PLAIN: Variant = Variant {
    values: Values::Uniform,
    hold: 1,
    lost: 0,
    rounds: 90,
};

/// 一行原文，与其中的 (通道, 数值)
type Printed = (String, Vec<(usize, Vec<f64>)>);

fn programs() -> Vec<Program> {
    let files = [
        include_str!("plot_programs.txt"),
        include_str!("plot_programs_blind.txt"),
        include_str!("plot_programs_more.txt"),
        include_str!("plot_programs_blind2.txt"),
    ];
    let mut out: Vec<Program> = Vec::new();
    for line in files.iter().flat_map(|f| f.lines()) {
        if let Some(head) = line.strip_prefix("## ") {
            out.push(Program {
                name: head.split(' ').next().unwrap().into(),
                package: head.contains(" pkg"),
                ordered: head.contains(" ordered"),
                bare: head.contains(" bare"),
                channels: Vec::new(),
                lines: Vec::new(),
            });
            continue;
        }
        let program = out.last_mut().expect("先写 ## 名字");
        let (when, text) = line.split_once(' ').expect("周期 原文");
        let (period, phase) = when.split_once('+').unwrap_or((when, "0"));
        let text = text.replace("\\e", "\x1b").replace("\\r", "\r");
        let mut unnamed = program
            .channels
            .iter()
            .filter(|c| c.0.starts_with('_'))
            .count();
        let parts = parse(&text, &mut program.channels, &mut unnamed);
        program.lines.push(Line {
            period: match period {
                "e" => SOMETIMES,
                n => n.parse().expect(line),
            },
            phase: phase.parse().expect(line),
            parts,
        });
    }
    out
}

fn parse(mut text: &str, channels: &mut Vec<(String, String)>, unnamed: &mut usize) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut plain = String::new();
    while !text.is_empty() {
        let field = text
            .strip_prefix('{')
            .and_then(|t| Some((t, t.find('}')?)))
            .filter(|(t, end)| !t[..*end].contains(['{', '"']))
            .and_then(|(t, end)| Some((placeholder(&t[..end], channels, unnamed)?, &t[end + 1..])));
        if let Some((part, rest)) = field {
            parts.push(Part::Text(std::mem::take(&mut plain)));
            parts.push(part);
            text = rest;
        } else {
            let c = text.chars().next().unwrap();
            plain.push(c);
            text = &text[c.len_utf8()..];
        }
    }
    parts.push(Part::Text(plain));
    parts
}

fn placeholder(
    body: &str,
    channels: &mut Vec<(String, String)>,
    unnamed: &mut usize,
) -> Option<Part> {
    if let Some(words) = body.strip_prefix('=') {
        let (words, hold) = words.rsplit_once('*')?;
        let words = words.split('/').map(str::to_string).collect();
        return Some(Part::State(words, hold.parse().ok()?));
    }
    match body {
        "#" => return Some(Part::Count(0)),
        "@" => return Some(Part::Millis),
        "@hms" => return Some(Part::Clock(true)),
        "@clock" => return Some(Part::Clock(false)),
        _ => {}
    }
    if let Some(start) = body.strip_prefix("#+") {
        return Some(Part::Count(start.parse().ok()?));
    }
    let mut cells = body.splitn(4, '|');
    let (label, format) = (cells.next()?, cells.next()?);
    let (lo, hi) = cells.next()?.split_once("..")?;
    let (label, count) = label.split_once('*').map_or((label, 0), |(l, n)| {
        n.parse().map_or((label, 0), |n: usize| (l, n))
    });
    let (name, unit) = label
        .strip_suffix('>')
        .and_then(|l| l.split_once('<'))
        .unwrap_or((label, ""));
    let name = if name == "_" {
        *unnamed += 1;
        format!("_{}", *unnamed - 1)
    } else {
        name.to_string()
    };
    let channel = channels
        .iter()
        .position(|c| c.0 == name)
        .unwrap_or_else(|| {
            channels.push((name, unit.to_string()));
            channels.len() - 1
        });
    Some(Part::Value(Field {
        channel,
        unit: unit.into(),
        format: format.into(),
        lo: lo.parse().ok()?,
        hi: hi.parse().ok()?,
        count,
        word: cells.next().map(str::to_string),
    }))
}

impl Field {
    fn draw(&self, v: Variant, round: u64, rng: &mut Rng) -> f64 {
        let unit = |rng: &mut Rng| rng.below(1_000_001) as f64 / 1e6;
        let (lo, hi) = (self.lo, self.hi);
        match v.values {
            Values::Constant => lo + (hi - lo) * ((round / 40) % 3) as f64 / 3.0,
            _ if self.format == "~" || self.format == "T" => lo * (hi / lo).powf(unit(rng)),
            Values::Digits if lo < hi => {
                let period = 31 + 7 * self.channel as u64;
                let phase = (round % period) as f64 / period as f64;
                let x = 10f64.powf(3.4 - 9.0 * (phase - 0.5).abs()); // 0.08 到 2500
                if lo < 0.0 && round.is_multiple_of(3) {
                    -x
                } else {
                    x
                }
            }
            Values::Magnitudes => {
                let span = lo.abs().max(hi.abs());
                let x = span * 10f64.powi(-(rng.below(6) as i32)) * unit(rng);
                (if lo < 0.0 && rng.below(2) == 0 { -x } else { x }).clamp(lo, hi)
            }
            _ => lo + (hi - lo) * unit(rng),
        }
    }

    /// 打印出来的字与它表示的值（折算到基本单位）
    fn print(&self, x: f64) -> (String, f64) {
        let f = self.format.as_str();
        let scaled = |steps: &[(f64, &str)], base: &str| {
            let (scale, prefix) = steps
                .iter()
                .find(|(scale, _)| x.abs() >= *scale)
                .or(steps.last())
                .expect("非空");
            let digits = format!("{:.2}", x / scale);
            let value = digits.parse::<f64>().unwrap() * scale;
            (format!("{digits}{prefix}{base}"), value)
        };
        match f {
            "~" => scaled(
                &[
                    (1e6, "M"),
                    (1e3, "k"),
                    (1.0, ""),
                    (1e-3, "m"),
                    (1e-6, "u"),
                    (1e-9, "n"),
                ],
                &self.unit,
            ),
            "T" => scaled(&[(7200.0 / 2.0, "h"), (60.0, "min"), (1.0, "s")], ""),
            _ => {
                let flags = f.len() - f.trim_start_matches(['+', '-']).len();
                let (flags, f) = f.split_at(flags);
                let kind = f.chars().last().unwrap();
                let (width, precision) = f.split_once('.').unwrap_or((f, ""));
                let digits = match kind {
                    'd' => format!("{}", x.round() as i64),
                    'x' => format!("{:x}", x as u64),
                    'X' => format!("{:X}", x as u64),
                    _ if f.starts_with('e') => format!("{:.*e}", f[1..].parse().unwrap(), x),
                    _ => format!("{:.*}", precision.parse().unwrap(), x),
                };
                let value = match kind {
                    'x' | 'X' => x.trunc(),
                    _ => digits.parse().unwrap(),
                };
                let digits = if flags == "+" && !digits.starts_with('-') {
                    format!("+{digits}")
                } else {
                    digits
                };
                let width = width.trim_end_matches(['d', 'x', 'X']);
                let n = width.parse().unwrap_or(0);
                let text = match (width.starts_with('0'), flags) {
                    (true, _) if x < 0.0 => format!("-{:0>1$}", &digits[1..], n - 1),
                    (true, _) => format!("{digits:0>n$}"),
                    (_, "-") => format!("{digits:<n$}"),
                    _ => format!("{digits:>n$}"),
                };
                (text, value)
            }
        }
    }
}

/// 逐轮打印；没有读数的写作 NaN
fn run(p: &Program, v: Variant, seed: u64) -> Vec<Vec<Printed>> {
    let mut rng = Rng::new(seed);
    let mut states: HashMap<(usize, usize), (usize, u64)> = HashMap::new();
    let mut prints = vec![0u64; p.lines.len()];
    let mut out = Vec::new();
    for round in 0..v.rounds {
        let mut lines = Vec::new();
        for (l, line) in p.lines.iter().enumerate() {
            let due = match line.period {
                0 => round == 0 || round == v.rounds * 2 / 3,
                SOMETIMES => rng.below(30) == 0,
                n => round % n == line.phase % n && line.phase <= round,
            };
            if !due {
                continue;
            }
            prints[l] += 1;
            let mut text = String::new();
            let mut values = Vec::new();
            for (k, part) in line.parts.iter().enumerate() {
                match part {
                    Part::Text(t) => text += t,
                    Part::Count(start) => {
                        let n = start + prints[l];
                        let n = match n {
                            61..=80 if v.values == Values::Digits => n + 28,
                            81.. if v.values == Values::Digits => n + 908,
                            _ => n,
                        };
                        text += &n.to_string();
                    }
                    Part::Millis => text += &(312 + round * 100 + rng.below(9) as u64).to_string(),
                    Part::Clock(fine) => {
                        let ms = 43_200_000 + round * 100 + rng.below(9) as u64;
                        let (s, ms) = (ms / 1000, ms % 1000);
                        text += &format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
                        if *fine {
                            text += &format!(".{ms:03}");
                        }
                    }
                    Part::State(words, hold) => {
                        let s = states.entry((l, k)).or_insert((0, 0));
                        let hold = match v.hold {
                            0 => 1 + rng.below(4) as u64,
                            n => hold * n,
                        };
                        if s.1 >= hold {
                            *s = ((s.0 + 1) % words.len(), 0);
                        }
                        s.1 += 1;
                        text += &words[s.0];
                    }
                    Part::Value(f) => {
                        let sep = f.word.as_deref().unwrap_or(",");
                        let mut data = Vec::new();
                        for n in 0..f.count.max(1) {
                            if n > 0 {
                                text += sep;
                            }
                            let float = (f.format.contains('.') || f.format.starts_with('e'))
                                && p.channels[f.channel].0 != HIDDEN;
                            if f.count == 0 && f.word.is_some() && round > 3 && rng.below(6) == 0 {
                                text += f.word.as_deref().unwrap();
                                data.push(f64::NAN);
                            } else if v.values == Values::Nan
                                && f.count == 0
                                && float
                                && rng.below(12) == 0
                            {
                                let width = f.format.split('.').next().unwrap();
                                let width = width.trim_start_matches(['+', '-', '0']);
                                let width = width.parse().unwrap_or(0);
                                text += &format!("{:>width$}", "nan");
                                data.push(f64::NAN);
                            } else {
                                let (word, x) = f.print(f.draw(v, round, &mut rng));
                                text += &word;
                                data.push(x);
                            }
                        }
                        values.push((f.channel, data));
                    }
                }
            }
            if rng.below(100) >= v.lost {
                lines.push((text, values));
            }
        }
        out.push(lines);
    }
    out
}

/// 画出来的：每个通道的名字、单位、依次的数据（逐点模式去掉空位）
fn drawn(package: bool, text: &str) -> Vec<(String, String, Vec<Vec<f64>>)> {
    let split = if package {
        AsciiSplit::Package
    } else {
        AsciiSplit::Channel
    };
    let mut p = parser("", None, split, 0);
    let mut data: Vec<Vec<Vec<f64>>> = Vec::new();
    for e in feed(p.as_mut(), text.as_bytes()) {
        match e {
            PlotEvent::Relayout => data.clear(),
            PlotEvent::Row(row) => {
                data.resize(data.len().max(row.len()), Vec::new());
                for (c, x) in row.iter().enumerate().filter(|(_, x)| !x.is_nan()) {
                    data[c].push(vec![*x]);
                }
            }
            PlotEvent::Package { channel, data: d } => {
                data.resize(data.len().max(channel + 1), Vec::new());
                data[channel].push(d);
            }
        }
    }
    let channels = p.channels();
    data.resize(channels.len(), Vec::new());
    let mut unnamed = 0..;
    channels
        .into_iter()
        .zip(data)
        .map(|(c, d)| {
            // 没有名字的列用日志标签当名字
            let name = if c.name.is_empty() || c.name == "app" || c.name.starts_with("app[") {
                format!("_{}", unnamed.next().unwrap())
            } else {
                c.name
            };
            (name, c.unit, d)
        })
        .collect()
}

/// 与真值比对，返回出入
fn compare(p: &Program, printed: &[Vec<Printed>], prefix: &str) -> Vec<String> {
    let mut text = String::new();
    let mut want: Vec<Vec<Vec<f64>>> = vec![Vec::new(); p.channels.len()];
    for (line, values) in printed.iter().flatten() {
        text += line;
        text += "\n";
        for (c, data) in values {
            if !data.iter().all(|x| x.is_nan()) {
                want[*c].push(data.clone());
            }
        }
    }
    let mut got = drawn(p.package, &text);
    if !p.package {
        // 缺席的通道在帧里沿用上一个值：连续相同的只算一次
        want.iter_mut().for_each(Vec::dedup);
        got.iter_mut().for_each(|g| g.2.dedup());
    }
    let mut diff = Vec::new();
    let strip = |name: &str| name.strip_prefix(prefix).unwrap_or(name).to_string();
    for (name, unit, _) in &got {
        if !p.channels.iter().any(|c| c.0 == strip(name)) {
            diff.push(format!("多出 {name}<{unit}>"));
        }
    }
    let shown = |c: &(&(String, String), _)| c.0 .0 != HIDDEN;
    for ((name, unit), want) in p.channels.iter().zip(&want).filter(shown) {
        let Some((_, got_unit, got)) = got.iter().find(|g| strip(&g.0) == *name) else {
            // 只出现过一两次的不必登记
            if want.len() > 2 {
                diff.push(format!("缺少 {name}<{unit}>"));
            }
            continue;
        };
        let scale = match (unit.as_str(), got_unit.as_str()) {
            (a, b) if a == b => 1.0,
            (_, "min") => 60.0,
            (_, "h") => 3600.0,
            (a, b) if b.ends_with(a) => match b.chars().next().unwrap() {
                'M' => 1e6,
                'k' => 1e3,
                'm' => 1e-3,
                'u' => 1e-6,
                'n' => 1e-9,
                _ => 1.0,
            },
            _ => {
                diff.push(format!("{name} 的单位是 {got_unit}，应为 {unit}"));
                continue;
            }
        };
        let equal = |a: &[f64], b: &[f64]| {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(a, b)| a == b || (a - b * scale).abs() <= a.abs() * 1e-9)
        };
        // 第二次出现才登记，已有别的通道时头几个值可能已经过去；最后一帧可能还没攒齐
        let fits = |skip: usize| {
            let rest = &want[skip.min(want.len())..];
            (rest.len().saturating_sub(1)..=rest.len()).contains(&got.len())
                && rest.iter().zip(got).all(|(a, b)| equal(a, b))
        };
        if !(0..=3).any(fits) {
            let at = want.iter().zip(got).position(|(a, b)| !equal(a, b));
            let (n, m) = (got.len(), want.len());
            diff.push(format!("{name} 有 {n} 点，应为 {m}，第 {at:?} 点起不同"));
        }
    }
    if let (false, Some(dir)) = (diff.is_empty(), std::env::var_os("PLOT_TEXT")) {
        let file = std::path::Path::new(&dir).join(p.name.replace([' ', '/'], "_"));
        std::fs::write(file, &text).unwrap();
    }
    diff
}

/// `PLOT_SEED` 换一批随机数，平时固定
fn seed(p: &Program, n: u64) -> u64 {
    let base: u64 = std::env::var("PLOT_SEED").map_or(0, |s| s.parse().unwrap());
    let n = n + base * 1000;
    p.name
        .bytes()
        .fold(n, |h, b| h.wrapping_mul(31).wrapping_add(b.into()))
}

/// 汇总：`PLOT_PROGRAMS=1` 时列出全部，否则遇到出入就失败
fn report(title: &str, total: usize, failures: Vec<String>) {
    if thorough() {
        for f in &failures {
            println!("{title}\t{f}");
        }
        println!("== {title}: {} / {total}", failures.len());
    } else {
        assert!(
            failures.is_empty(),
            "{title}：{} / {total}\n{}",
            failures.len(),
            failures.join("\n")
        );
    }
}

/// `PLOT_PROGRAMS=1`：每个程序跑全部变法（几分钟）；平时每个程序按随机种子抽一种
fn thorough() -> bool {
    std::env::var_os("PLOT_PROGRAMS").is_some()
}

fn each(title: &str, variants: &[Variant], change: impl Fn(&Program, u64, &mut Vec<Vec<Printed>>)) {
    let mut failures = Vec::new();
    let mut total = 0;
    for p in programs() {
        let turn = seed(&p, 0) as usize % variants.len();
        for (n, v) in variants.iter().enumerate() {
            if !thorough() && n != turn {
                continue;
            }
            let seed = seed(&p, n as u64);
            let mut printed = run(&p, *v, seed);
            change(&p, seed, &mut printed);
            let diff = compare(&p, &printed, "app.");
            total += 1;
            if !diff.is_empty() {
                failures.push(format!("{} #{n}: {}", p.name, diff.join("；")));
            }
        }
    }
    report(title, total, failures);
}

/// 同一格式，数值的正负、位数、空位、状态字的节奏怎么变都一样
#[test]
fn values_and_states_do_not_change_the_channels() {
    let mut variants = vec![PLAIN];
    for values in [Values::Magnitudes, Values::Constant, Values::Nan] {
        variants.push(Variant { values, ..PLAIN });
    }
    // 状态很久才变一次、以及早已装不下原文之后
    for (hold, rounds) in [(0, 700), (1, 700), (40, 700), (100, 1200)] {
        variants.push(Variant {
            hold,
            rounds,
            ..PLAIN
        });
    }
    for hold in [0, 2, 5, 30] {
        variants.push(Variant { hold, ..PLAIN });
        variants.push(Variant {
            hold,
            values: Values::Magnitudes,
            rounds: 200,
            ..PLAIN
        });
    }
    each("数值与状态", &variants, |_, _, _| {});
}

/// 数值跨过每一种位数、计数越过 9、49、99、999，同一格式仍是同样的通道，一个点都不少
#[test]
fn digit_counts_do_not_change_the_channels() {
    let digits = Variant {
        values: Values::Digits,
        rounds: 110,
        ..PLAIN
    };
    each("位数", &[digits], |_, _, _| {});
}

/// 丢行、消息次序变化
#[test]
fn order_of_messages_does_not_matter() {
    let lost = [2, 4, 8].map(|lost| Variant { lost, ..PLAIN });
    each("丢行", &lost, |p, seed, printed| {
        if p.ordered {
            *printed = run(p, PLAIN, seed);
        }
    });
}

/// 每行前面加上时间戳或日志前缀
#[test]
fn log_prefixes_do_not_change_the_channels() {
    let add = |logged: bool, make: fn(u64) -> String| {
        move |p: &Program, _: u64, printed: &mut Vec<Vec<Printed>>| {
            if logged && p.bare {
                return;
            }
            let mut n = 0;
            for (line, _) in printed.iter_mut().flatten() {
                n += 1;
                *line = make(n) + line;
            }
        }
    };
    let clock = |n: u64| {
        format!(
            "[12:{:02}:{:02}.{:03}] ",
            n / 600,
            n / 10 % 60,
            n % 10 * 100
        )
    };
    each("时间戳前缀", &[PLAIN], add(false, clock));
    each(
        "日志前缀",
        &[PLAIN],
        add(true, |n| format!("I ({}) app: ", 300 + n * 50)),
    );
}

/// 与数据无关的行：标题、分隔线、句子、空行
const UNRELATED: &[&str] = &[
    "",
    "=== Memory ===",
    "[Stats]",
    "Results:",
    "Test {n}:",
    "--- Report {n} ---",
    "第{n}次测量：",
    "----------------",
    "Motor started, ready",
    "WiFi connected",
    "OK",
    "ready,go,stop",
    "I (12{n}) app: init done",
    "[WARN] low battery",
    "System ready.",
    "初始化完成",
];

fn unrelated(rng: &mut Rng) -> String {
    let line = UNRELATED[rng.below(UNRELATED.len())];
    line.replace("{n}", &(1 + rng.below(300)).to_string())
}

/// 插入无关的行，原来的行照旧
#[test]
fn unrelated_lines_do_not_change_the_channels() {
    let sprinkle = |every: usize| {
        move |p: &Program, seed: u64, printed: &mut Vec<Vec<Printed>>| {
            let mut rng = Rng::new(seed ^ 77);
            let unnamed = p.channels.iter().any(|c| c.0.starts_with('_'));
            for (n, lines) in printed.iter_mut().enumerate() {
                let mut header = false;
                for line in std::mem::take(lines) {
                    let words = unrelated(&mut rng);
                    // 表头要紧挨着数据；反过来，无名数据开始之前紧挨着的一句话就像表头
                    if rng.below(every) == 0 && !header && (n > 3 || !unnamed) {
                        lines.push((words, Vec::new()));
                    }
                    header = line.1.is_empty() && p.ordered;
                    lines.push(line);
                }
            }
        }
    };
    each("无关行 1/3", &[PLAIN, PLAIN], sprinkle(3));
    each("无关行 1/20", &[PLAIN, PLAIN], sprinkle(20));
}

/// 同一标题按周期出现，其下另有数据
#[test]
fn periodic_sections_do_not_change_the_channels() {
    each("周期小节", &[PLAIN], |p, _, printed| {
        if p.package {
            return;
        }
        for (n, lines) in printed.iter_mut().enumerate() {
            let title = match n % 10 {
                3 => "=== Memory ===",
                8 => "[Net]",
                _ => continue,
            };
            lines.push((title.into(), Vec::new()));
        }
    });
}

/// 两个程序的输出交织在一起，互不影响；后一个可能很晚才开始
#[test]
fn interleaved_programs_do_not_disturb_each_other() {
    let all = programs();
    let mut rng = Rng::new(seed(&all[0], 5));
    let mut failures = Vec::new();
    let (mut total, mut tried) = (0, 0);
    while total < 600 && tried < 10_000 {
        tried += 1;
        let (a, b) = (&all[rng.below(all.len())], &all[rng.below(all.len())]);
        // 同名的量、两张无名表本来就分不开；表头要紧挨着数据；很晚才出现的来源分得开、但名字不同
        let base = |c: &(String, String)| {
            let name = c.0.rsplit(['.', '/']).next();
            name.and_then(|n| n.split(['[', '_']).next())
                .map(str::to_string)
        };
        let clash = b
            .channels
            .iter()
            .any(|c| a.channels.iter().any(|d| base(c) == base(d)));
        if clash
            || a.ordered
            || b.ordered
            || a.package
            || b.package
            || a.channels.len() + b.channels.len() > 30
        {
            continue;
        }
        total += 1;
        let mut channels = a.channels.clone();
        channels.extend(b.channels.iter().cloned());
        let both = Program {
            name: format!("{} + {}", a.name, b.name),
            package: false,
            ordered: false,
            bare: false,
            channels,
            lines: Vec::new(),
        };
        let period = [1, 1, 2, 5][rng.below(4)];
        let delay = [0, 0, 7, 400][rng.below(4)];
        // 分辨是不是编号要看够行数，稀疏了就来不及
        if (delay > 7 || period > 1) && b.name.contains("sources") {
            continue;
        }
        let long = Variant {
            rounds: PLAIN.rounds + delay as u64,
            ..PLAIN
        };
        let mut printed = run(a, long, seed(a, tried));
        for (n, lines) in run(b, PLAIN, seed(b, tried)).into_iter().enumerate() {
            let n = delay + n * period;
            if n < printed.len() {
                let shift = |(text, values): Printed| {
                    let values = values.into_iter();
                    let shifted = values.map(|(c, d)| (c + a.channels.len(), d));
                    (text, shifted.collect())
                };
                printed[n].extend(lines.into_iter().map(shift));
            }
        }
        let diff = compare(&both, &printed, "app.");
        if !diff.is_empty() {
            failures.push(format!(
                "{} /{period}+{delay}: {}",
                both.name,
                diff.join("；")
            ));
        }
    }
    report("交织", total, failures);
}
