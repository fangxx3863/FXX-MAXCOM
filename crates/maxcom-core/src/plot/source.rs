//! 「这一行是谁打印的」：来源标签与编号的判别。
//!
//! 日志里同一个位置可能是设备标号（`[M1]`、`GYR,`）、状态字（`RUN,`）或计数（`Loop #17`），
//! 单看一行分不清，猜错的代价却很大：该分不分，两台设备的值画进一条线；不该分却分了，
//! 每个计数一个通道。能靠词义判断的在这里列表；其余的看它在后续各行里怎样变化。

/// 标签的来历，决定多快相信它是来源标号
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TagKind {
    #[default]
    None,
    /// `[MAG]`、`I (12) motorL: `、`$ACC,`：框架或程序员有意写的标签
    Module,
    /// 行首裸词 `ACC,`、`Accel X:`：也可能是没收录的状态字
    Word,
    /// `#1`、`[1]`、`Zone 1:`：也可能是计数
    Number,
}

/// 忽略大小写的词表。每行都要查好几张，先按长度与首字节筛掉绝大多数
struct Words {
    list: &'static [&'static str],
    first: [u32; 32],
}

impl Words {
    const fn new(list: &'static [&'static str]) -> Self {
        let mut first = [0; 32];
        let mut i = 0;
        while i < list.len() {
            let w = list[i].as_bytes();
            first[w.len()] |= 1 << (w[0] & 31); // 大小写只差 0x20
            i += 1;
        }
        Self { list, first }
    }

    fn has(&self, s: &str) -> bool {
        let Some(c) = s.as_bytes().first() else {
            return false;
        };
        let mask = self.first.get(s.len()).copied().unwrap_or(0);
        mask & (1 << (c & 31)) != 0 && self.list.iter().any(|w| w.eq_ignore_ascii_case(s))
    }
}

/// 会变的计数：它们后面的数字永远不进通道名
pub fn is_counter_word(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "frame", "frm", "seq", "sequence", "sample", "smp", "loop", "iter", "iteration", "packet",
        "pkt", "cycle", "cyc", "tick", "count", "cnt", "counter", "msg", "message", "record", "rec",
        "idx", "index", "round", "epoch", "step", "time", "trial", "no", "num", "shot", "scan",
        "帧", "帧号", "序号", "计数", "循环", "采样", "次数", "包", "样本", "轮次", "时间", "时刻",
    ]);
    WORDS.has(s)
}

/// 数组前面的参数名：`N=4`、`len:3:`，不是数组自己的名字
pub fn is_parameter_word(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "n", "len", "length", "size", "pts", "points", "samples", "bins", "t", "ts", "timestamp",
        "ms", "us", "fs", "rate", "id", "长度", "点数",
    ]);
    WORDS.has(s) || is_counter_word(s)
}

/// 后面可以隔空格跟编号的设备词：`motor 1`、`ch 2`
pub fn is_instance_word(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "motor", "mot", "ch", "chan", "channel", "axis", "node", "leg", "wheel", "joint", "sensor",
        "servo", "cell", "esc", "slave", "zone", "device", "dev", "station", "board", "tank",
        "probe", "string", "从机", "从站", "设备", "区域", "电机", "通道", "节点", "轴", "传感器", "舵机", "关节", "轮", "电池", "路",
        "task", "thread", "core", "tire", "任务", "线程", "轮胎",
    ]);
    WORDS.has(s)
}

/// 名字后面的括号里可以这样编号：`Temp (pack 1)`
pub fn is_bank_word(s: &str) -> bool {
    static WORDS: Words = Words::new(&["pack", "module", "rail", "phase", "bank", "pin", "gpio"]);
    WORDS.has(s) || is_instance_word(s)
}

/// 状态字：随工况变化，不代表另一个信号源。
/// 收发（`TX` / `RX`）不算：那是两个方向各自的量，不是同一个量的两种工况
pub fn is_state_word(s: &str) -> bool {
    is_working_word(s) || is_missing_word(s)
}

/// 状态后面跟着它，说的是这个状态本身：`ON time`、`OK count`
pub fn is_state_total(s: &str) -> bool {
    static WORDS: Words = Words::new(&[
        "time", "count", "cnt", "duration", "cycles", "ticks", "delay",
    ]);
    WORDS.has(s)
}

/// 工况：`RUN`、`充电中`、`MODE1`、`档位2`。`err`、`lost` 一类不算，`err: x=1 y=2` 是误差
pub fn is_condition(s: &str) -> bool {
    is_numbered_state(s) || (is_working_word(s) && !is_level_word(s))
}

fn is_working_word(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "run", "running", "stop", "stopped", "idle", "on", "off", "ok", "true", "false", "yes", "no",
        "high", "low", "open", "close", "closed", "start", "started", "pause", "paused", "ready",
        "busy", "wait", "waiting", "auto", "manual", "fwd", "rev", "forward", "reverse", "cw", "ccw",
        "brake", "coast", "init", "standby", "sleep", "active", "inactive", "enable", "enabled",
        "disable", "disabled", "normal", "fault", "alarm", "charge", "charging", "discharge",
        "discharging", "heat", "cool", "heating", "cooling", "lock", "locked", "unlock", "unlocked",
        "pass", "warn", "cc", "cv", "done", "decel", "cruise", "homing", "holding", "coasting",
        "regen", "preheat", "reflow", "precharge", "derated", "soak", "overtemp", "overcurrent", "undervoltage", "tripped",
        "calibrating", "ramping",
        "运行", "停止", "空闲", "开", "关", "正常", "故障", "报警", "启动", "暂停", "就绪", "等待", "自动",
        "手动", "正转", "反转", "充电", "放电", "加热", "制冷",
        "加速", "减速", "匀速", "巡航", "待机", "停机", "休眠", "保温", "空载", "离线", "在线",
    ]);
    // `加热中`、`保温中`、`待机中`：正在做某事
    let doing = s.ends_with('中') && s.chars().count() == 3;
    WORDS.has(s) || doing
}

/// 带编号的状态：`MODE1`、`Gear 2`、`档位3`。`phase` 不算：三相电的 Phase1 是真的通道
pub fn is_numbered_state(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "mode", "state", "status", "gear", "stage", "模式", "状态", "档位", "档", "阶段",
    ]);
    numbered(s).is_some_and(|(stem, _)| WORDS.has(stem))
}

/// 设备明确打印的「没有读数」
pub fn is_missing_word(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "err", "error", "fail", "failed", "n/a", "na", "null", "none", "nil", "invalid", "ol", "ovld",
        "overload", "overflow", "open", "short", "disconnected", "timeout", "missing", "lost",
        "无效", "错误", "失败", "故障", "断线", "断开", "未连接", "超时", "无",
    ]);
    s.len() <= 12 && WORDS.has(s)
}

/// 与标称值连成一个名字的词：`5 min avg`、`3.3V rail`、`2.4G RSSI`、`10cm moisture`。
/// `apart`：单位与数隔着空格，`12 V bus: 3.1` 前面的更像读数
pub fn is_rated(unit: &str, apart: bool, word: &str) -> bool {
    static SPANS: Words = Words::new(&["avg", "average", "mean", "rms", "window", "load"]);
    static RAILS: Words = Words::new(&["rail", "supply", "line", "reg", "psu", "rssi"]);
    static LOADS: Words = Words::new(&["bus", "out", "output", "load"]);
    match unit {
        "s" | "sec" | "min" | "h" => SPANS.has(word),
        "V" | "A" | "W" | "G" | "GHz" => RAILS.has(word) || (!apart && LOADS.has(word)),
        "cm" => word.eq_ignore_ascii_case("moisture"),
        _ => false,
    }
}

pub fn is_level_word(s: &str) -> bool {
    #[rustfmt::skip]
    static WORDS: Words = Words::new(&[
        "trace", "debug", "info", "warn", "warning", "err", "error", "fatal", "log", "notice",
        "critical", "verbose", "print", "dbg", "inf", "wrn", "crit", "alert", "emerg",
        "i", "w", "e", "d", "v", "f", "a", "调试", "信息", "警告", "错误",
    ]);
    WORDS.has(s)
}

/// 末尾的编号：`Burst 17`、`frame#3`、`seq_12`、`buf[4]`、`zone1` → (词, 编号)
pub fn numbered(s: &str) -> Option<(&str, u32)> {
    let last = *s.as_bytes().last()?;
    if let Some(n) = s.strip_prefix('#') {
        return Some(("#", n.parse().ok()?));
    }
    let body = if last == b']' { &s[..s.len() - 1] } else { s };
    let stem = body.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &body[stem.len()..];
    if digits.is_empty() || digits.len() > 9 || (last == b']') != stem.ends_with('[') {
        return None;
    }
    let stem = stem.trim_end_matches([' ', '\t', '#', '_', '-', '.', '[']);
    stem.chars()
        .any(char::is_alphabetic)
        .then(|| (stem, digits.parse().unwrap_or(u32::MAX)))
}

/// 设备 / 通道标号：字母 + 1~2 位数字（M1、motor 2、电机1）、`Motor A`，或 `第1路`。
/// 只认短数字：更长的多半是会变的计数，做名字会让通道一行一换。
pub fn is_instance(s: &str) -> bool {
    if let Some(rest) = s.strip_prefix('第') {
        let unit = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        return unit.len() < rest.len()
            && matches!(unit, "路" | "组" | "号" | "个" | "节" | "台" | "轴");
    }
    if let Some((word, id)) = s.rsplit_once(' ') {
        if id.len() == 1 && id.bytes().all(|c| c.is_ascii_uppercase()) {
            return is_instance_word(word);
        }
    }
    let name = s.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = s.len() - name.len();
    let name = name.trim_end_matches([' ', '#']);
    (1..=2).contains(&digits)
        && !name.is_empty()
        && name.chars().all(|c| c.is_alphabetic() || c == '_')
        && !is_counter_word(name.trim_end_matches('_'))
        && !is_numbered_state(s)
}

/// 三位以上的编号只会是计数，哪怕它循环得很快
pub fn is_long_number(tag: &str) -> bool {
    tag.bytes().filter(u8::is_ascii_digit).count() > 2
}

/// `main.c`：日志宏打印的源码位置
pub fn is_source_file(s: &str) -> bool {
    let ext = s.rsplit_once('.').map_or("", |(_, ext)| ext);
    matches!(ext, "c" | "h" | "cpp" | "hpp" | "cc" | "py" | "rs" | "ino")
}

/// 方括号里的词能不能当来源名：不是级别、状态、源码位置，也不是计数
pub fn is_source_name(s: &str) -> bool {
    s.len() <= 32
        && s.chars().any(char::is_alphabetic)
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' ' | '.'))
        && !is_source_file(s)
        && !is_level_word(s)
        && !is_state_word(s)
        && !is_numbered_state(s)
        && !numbered(s).is_some_and(|(stem, _)| is_counter_word(stem) || stem == "T")
}

// ── 跨行判别 ──

pub fn hash(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// 已确认在区分来源的标签，解析时要并入通道名。逐个标签算：`#1`、`#2` 是两台设备，
/// 同一份日志里 `[17]` 照样可以是计数
#[derive(Debug, Clone, Default)]
pub struct Scoped {
    tags: Vec<u64>,
    /// `ACC,1,2` 与 `GYR,1,2,3` 列数不同，得到过证实：其余带标签的数值行也各是一个来源
    pub rows: bool,
}

impl Scoped {
    pub fn add(&mut self, tags: &[u64]) {
        self.tags.extend(tags);
    }

    pub fn has(&self, tag: &str) -> bool {
        !self.tags.is_empty() && !tag.is_empty() && self.tags.contains(&hash(tag))
    }
}

/// 同一个通道上谁在写：最近的标签与它连续写了几次，以及写得最多的标签
#[derive(Debug, Clone, Copy, Default)]
pub struct Writer {
    tag: u64,
    run: u32,
    /// 多数标签（Boyer–Moore 投票）
    major: u64,
    votes: u32,
}

impl Writer {
    /// `tag` 写了一次；换了标签时返回前一个标签与它连续写的次数
    pub fn wrote(&mut self, tag: u64) -> Option<(u64, u32)> {
        if self.major == tag {
            self.votes = self.votes.saturating_add(1);
        } else if self.votes == 0 {
            (self.major, self.votes) = (tag, 1);
        } else {
            self.votes -= 1;
        }
        if self.tag == tag {
            self.run = self.run.saturating_add(1);
            return None;
        }
        let from = (self.tag, self.run);
        (self.tag, self.run) = (tag, 1);
        (from.0 != 0).then_some(from)
    }

    /// 写得最多的标签；0 = 没有标签写过
    pub fn major(self) -> u64 {
        self.major
    }
}

/// 一个标签在某个通道上一段一段地写：来源按固定节拍打印，每段几乎一样长；状态说变就变
#[derive(Debug, Clone, Copy)]
struct Rhythm {
    tag: u64,
    /// 上一段有多长
    last: u32,
    /// 一共几段，其中几段只有一次，几段与前一段差不多长
    runs: u32,
    single: u32,
    even: u32,
}

impl Rhythm {
    fn ended(&mut self, run: u32) {
        self.runs += 1;
        self.single += u32::from(run == 1);
        self.even += u32::from(run.abs_diff(self.last) <= (self.last / 8).max(1));
        self.last = run;
    }

    /// 几乎每段都只写一次：八段里容许丢一行
    fn is_single(&self) -> bool {
        self.runs >= 2 && self.single * 8 >= self.runs * 7
    }

    /// 接入时的头一段多半残缺，与它比不出长短
    fn is_even(&self) -> bool {
        self.runs >= SURE_RUNS && (self.even + 1) * 8 >= self.runs * 7
    }
}

/// 一个标签至少要轮到这么多次，才看得出是来源还是状态
const SURE_RUNS: u32 = 4;

/// 观察同一个通道被哪些标签轮流写入。是几个来源还是一个信号的几种状态，只看节拍：
/// 慢的那个每次只插进来一行、两边各段又都一样长，才是两个来源。说不准就不拆——
/// 拆错了一个信号会断成几截，没拆开用户还可以在固件里换个名字。
/// 段长按该通道被写的次数算，1:100 的慢速来源同样分得开。
#[derive(Debug, Default)]
pub struct Alternation {
    tags: Vec<Rhythm>,
    /// 行首的编号到过三位数：是计数，不是设备标号
    pub counting: bool,
}

impl Alternation {
    /// 某通道从 `from`（连续写了 `run` 次）换成 `to` 写入；返回因此可以认定为来源的标签。
    /// `differ`：两边的列数不同，不会是同一个信号换了状态，都来过两次就算
    pub fn switched(
        &mut self,
        from: u64,
        to: u64,
        kind: TagKind,
        run: u32,
        differ: bool,
    ) -> Vec<u64> {
        // 编号超过 8 个更像在计数
        let most = match kind {
            TagKind::Number if self.counting => 0,
            TagKind::Number => 8,
            _ => 32,
        };
        let at = |tags: &[Rhythm], tag| tags.iter().position(|t| t.tag == tag);
        let Some(a) = at(&self.tags, from) else {
            if self.tags.len() < 64 {
                self.tags.push(Rhythm {
                    tag: from,
                    last: run,
                    runs: 1,
                    single: u32::from(run == 1),
                    even: 0,
                });
            }
            return Vec::new();
        };
        self.tags[a].ended(run);
        let Some(b) = at(&self.tags, to).filter(|_| self.tags.len() <= most) else {
            return Vec::new();
        };
        let (a, b) = (self.tags[a], self.tags[b]);
        let steady = [a, b].iter().all(Rhythm::is_even) && (a.is_single() || b.is_single());
        if !(steady || differ && a.runs >= 2) {
            return Vec::new();
        }
        let single = |t: &&Rhythm| t.is_single() || t.tag == from || t.tag == to;
        self.tags.iter().filter(single).map(|t| t.tag).collect()
    }
}

/// 名字末尾的编号是计数还是标识，看它怎样变：从不回头的是计数，并回一个通道；
/// 隔一轮又从头来过的（寄存器号、从机号）是标识，各自成一个通道。
/// 认识的计数词在解析时已去掉，这里管其余的（`Burst 17: 2.5`、`D100: 0`）。
#[derive(Debug, Default)]
pub struct Counters {
    stems: Vec<Stem>,
}

/// 对一个词干的判断刚刚变成了
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Counter,
    Identifier,
}

#[derive(Debug)]
struct Stem {
    hash: u64,
    /// 见过的不同编号
    seen: Vec<u32>,
    /// 这一轮与上一轮依次出现的编号
    pass: Vec<u32>,
    last_pass: Vec<u32>,
    /// 上一次的编号；`pass` 满了就不再记，不能从那里取
    last: u32,
    counter: bool,
    /// 已确定是标识，不再改判
    identifier: bool,
    line: u64,
}

/// 编号多到这个程度就不可能是通道了；一轮的长度也只记到这里
const MANY: usize = 48;

impl Counters {
    /// 是否当作计数
    pub fn folds(&self, stem: &str) -> bool {
        let hash = hash(stem);
        self.stems.iter().any(|s| s.hash == hash && s.counter)
    }

    /// 登记一次出现，返回判断的变化。`line` 只增不减。
    pub fn observe(&mut self, stem: &str, n: u32, line: u64) -> Option<Verdict> {
        let hash = hash(stem);
        let Some(s) = self.stems.iter_mut().find(|s| s.hash == hash) else {
            if self.stems.len() < 64 {
                self.stems.push(Stem {
                    hash,
                    seen: vec![n],
                    pass: vec![n],
                    last_pass: Vec::new(),
                    last: n,
                    counter: false,
                    identifier: false,
                    line,
                });
            }
            return None;
        };
        let last = std::mem::replace(&mut s.last, n) == n;
        let beside = std::mem::replace(&mut s.line, line) == line;
        if s.identifier || last {
            return None;
        }
        // 同一行里就有几个编号，或两轮一模一样：是标识。一次重启也会从头数，但长度不会恰好相同
        let around = s.pass[0] == n;
        let ordered = s.pass.is_sorted();
        let repeats = around
            && s.pass == s.last_pass
            && s.pass.len() <= MANY
            && s.pass.len() >= if ordered { 4 } else { 8 };
        if beside || repeats {
            s.identifier = true;
            return std::mem::take(&mut s.counter).then_some(Verdict::Identifier);
        }
        if around {
            s.last_pass = std::mem::take(&mut s.pass);
        }
        if s.pass.len() <= MANY {
            s.pass.push(n);
        }
        if s.counter || s.seen.contains(&n) {
            return None;
        }
        s.seen.push(n);
        // 三位以上的编号很少有许多个；两位以内的可能是几十节电池
        let word = stem.trim_end_matches(char::is_numeric);
        let large = s.seen.iter().filter(|n| **n >= 100).count();
        s.counter = s.seen.len() > MANY || (large >= 8 && !is_instance_word(word));
        s.counter.then_some(Verdict::Counter)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_forms() {
        for (s, want) in [
            ("Burst 17", Some(("Burst", 17))),
            ("frame#3", Some(("frame", 3))),
            ("Loop #1000", Some(("Loop", 1000))),
            ("buf[4]", Some(("buf", 4))),
            ("zone1", Some(("zone", 1))),
            ("帧12", Some(("帧", 12))),
            ("17", None),
            ("speed", None),
            ("a1b", None),
            ("a[x]", None),
        ] {
            assert_eq!(numbered(s), want, "{s}");
        }
    }

    #[test]
    fn instance_labels() {
        for s in ["M1", "motor 2", "Motor #1", "电机1", "第3路", "esc_4"] {
            assert!(is_instance(s), "{s}");
        }
        for s in ["frame 1", "seq12", "M100", "speed", "12", "第3次"] {
            assert!(!is_instance(s), "{s}");
        }
    }

    /// 按节拍轮流出现才拆；状态与不回头的计数都不拆
    #[test]
    fn sources_keep_a_rhythm_and_states_do_not() {
        let proven = |tags: &str, kind, differ| {
            let mut a = Alternation::default();
            let mut writer = Writer::default();
            let mut sources = tags.bytes().map(u64::from).map(|t| {
                let from = writer.wrote(t);
                from.map_or(Vec::new(), |(from, run)| {
                    a.switched(from, t, kind, run, differ)
                })
            });
            sources.find(|s| !s.is_empty()).map(|s| s.len())
        };
        let word = |tags: &str| proven(tags, TagKind::Word, false);
        assert_eq!(word(&"AB".repeat(5)), Some(2));
        assert_eq!(word(&"ABC".repeat(5)), Some(3));
        assert_eq!(word(&"AAAAB".repeat(5)), Some(2));
        // 快慢悬殊的两个来源
        assert_eq!(word(&format!("{}B", "A".repeat(500)).repeat(5)), Some(2));
        assert_eq!(proven(&"AB".repeat(5), TagKind::Number, false), Some(2));
        assert_eq!(proven("ABABA", TagKind::Module, true), Some(2));
        // 状态：来得太少、时长不一、每段都很长
        assert_eq!(word("ABABA"), None);
        let blips = [30, 4, 1, 17, 60, 9, 2, 25, 41, 3];
        let blips: String = blips.iter().map(|n| "A".repeat(*n) + "B").collect();
        assert_eq!(word(&blips), None);
        assert_eq!(word(&"AAAABBBBCCCC".repeat(20)), None);
        // 计数
        assert_eq!(proven("ABCDEFGHIJKLMNOPQ", TagKind::Number, false), None);
        assert_eq!(
            proven(&"ABCDEFGHIJ".repeat(9), TagKind::Number, false),
            None
        );
    }

    /// 编号从不回头是计数，一轮轮重复是标识；一次重启不算重复
    #[test]
    fn numbers_that_come_round_are_identifiers() {
        let run = |numbers: &[u32]| {
            let mut c = Counters::default();
            for (i, n) in numbers.iter().enumerate() {
                c.observe("D", *n, i as u64);
            }
            c.folds("D")
        };
        let list = |r: std::ops::Range<u32>, times: usize| -> Vec<u32> {
            (0..times).flat_map(|_| r.clone()).collect()
        };
        assert!(run(&list(100..108, 1)));
        assert!(!run(&list(100..110, 3)));
        assert!(run(&[list(100..130, 1), list(100..400, 1)].concat()));
        assert!(run(&list(0..256, 5)));
        assert!(!run(&list(1..41, 5)));
    }
}
