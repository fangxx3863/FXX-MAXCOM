//! 剥离提示符、时间戳、级别与来源标签，保留正文区间。

use super::{
    is_counter_word, is_ident_byte, is_instance, is_level_word, is_source_file, is_source_name,
    is_unit, scan_clock, scan_date, scan_number, scan_unit_run, trim_span, Span, TagKind,
};

/// 剥掉日志前缀后的正文范围
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Body {
    pub start: usize,
    pub end: usize,
    /// `[M1]` 这类设备标号保留为组名
    pub scope: Span,
    /// 其余标签：默认不进通道名，发现它在区分来源时才并入（见 `source`）
    pub tag: Span,
    pub kind: TagKind,
    /// ESP-IDF 自己的启动日志
    pub noise: bool,
    /// 剥掉的时间戳里有几个独占一列（`日期,时间,…`）：表头也要跳过这几个名字
    pub stamps: u8,
}

impl Body {
    fn absorb(&mut self, p: &Prefix) {
        self.noise |= p.noise;
        self.stamps += p.stamps;
        if !p.scope.is_empty() {
            self.scope = p.scope;
        }
        // `[LEFT] [12]`：序号不顶替有名字的标签
        if p.kind != TagKind::None && !(p.kind == TagKind::Number && self.kind == TagKind::Module) {
            (self.tag, self.kind) = (p.tag, p.kind);
        }
    }
}

/// 一段日志前缀
#[derive(Debug, Clone, Copy, Default)]
struct Prefix {
    end: usize,
    scope: Span,
    tag: Span,
    kind: TagKind,
    noise: bool,
    stamps: u8,
}

impl Prefix {
    fn to(end: usize) -> Self {
        Self {
            end,
            ..Default::default()
        }
    }

    fn tagged(end: usize, tag: Span, kind: TagKind) -> Self {
        Self {
            end,
            tag,
            kind,
            ..Default::default()
        }
    }

    /// 按标签内容定性：设备标号直接作组名，其余先记下，级别 / 状态 / 计数丢掉
    fn labelled(end: usize, text: &str, tag: Span) -> Self {
        let mut p = Self::to(end);
        let name = tag.of(text);
        if is_instance(name) {
            p.scope = tag;
        } else if is_source_name(name) {
            (p.tag, p.kind) = (tag, TagKind::Module);
        }
        p
    }
}

/// 剥掉行首的时间戳、级别、标签。只有剥完还有内容才算前缀，
/// 且级别 / 标签后面必须跟着单词：`ERR:15`、`V/f: 5.2` 里它们就是通道名。
/// `from` 之前的内容（已匹配的过滤前缀）不看。
pub fn strip_log_prefix(text: &str, from: usize) -> Body {
    let b = text.as_bytes();
    let mut body = Body {
        start: skip_space(b, from),
        end: trim_end(b).max(from),
        ..Default::default()
    };
    body.start = body.start.min(body.end);
    if let Some(next) = skip_prompt(text, body.start, body.end) {
        body.start = next;
    }
    for _ in 0..6 {
        let Some(prefix) = strip_one_prefix(text, body.start) else {
            break;
        };
        let next = skip_space(b, prefix.end);
        if next >= body.end {
            break;
        }
        body.start = next;
        body.absorb(&prefix);
    }
    // `<1.0,2.0>`、GRBL 的 `<Idle|MPos:0,0>`：起止标记
    let line = &text[body.start..body.end];
    if let Some(inner) = line.strip_prefix('<').and_then(|l| l.strip_suffix('>')) {
        if !inner.trim().is_empty() && !inner.contains(['<', '>']) {
            body.start = skip_space(b, body.start + 1);
            body.end = trim_end(&b[..body.end - 1]).max(body.start);
        }
    }
    body
}

/// 日志打在 shell 提示符后面：`uart:~$ [00:00:01.054] <inf> …`、`esp32> I (12) …`、`msh />[I/adc] …`。
/// 同一条日志时有时无，不去掉就会画成两个通道。后面必须是完整的日志前缀，
/// `CH1 > V: 12`、`temp> 25` 不受影响。
fn skip_prompt(text: &str, at: usize, end: usize) -> Option<usize> {
    let b = &text.as_bytes()[..end];
    if !b.get(at)?.is_ascii_alphabetic() {
        return None;
    }
    let name = |c: &u8| is_ident_byte(*c) || matches!(c, b'-' | b'.' | b'@');
    let mut i = at + b[at..].iter().take(25).take_while(|c| name(c)).count();
    if i > at + 24 {
        return None;
    }
    if b.get(i) == Some(&b':') && matches!(b.get(i + 1), Some(b'~' | b'/')) {
        let path = |c: &&u8| !matches!(c, b' ' | b'$' | b'#' | b'>');
        i += b[i..].iter().take(32).take_while(path).count();
    } else {
        i += usize::from(b.get(i) == Some(&b' '));
        i += usize::from(b.get(i) == Some(&b'/'));
    }
    if !matches!(b.get(i), Some(b'>' | b'$' | b'#')) {
        return None;
    }
    let next = skip_space(b, i + 1);
    let framed = match b.get(next)? {
        b'[' | b'<' | b'0'..=b'9' => strip_one_prefix(text, next).is_some(),
        c if c.is_ascii_uppercase() => {
            strip_esp_level(text, next).is_some() || strip_slash_tag(text, next).is_some()
        }
        _ => false,
    };
    framed.then_some(next)
}

pub(in crate::plot) fn skip_space(b: &[u8], mut i: usize) -> usize {
    while b.get(i).is_some_and(|c| *c <= b' ') {
        i += 1;
    }
    i
}

/// 去掉行尾空白与 NMEA 风格校验 `*hh`
fn trim_end(b: &[u8]) -> usize {
    let trimmed = |mut n: usize| {
        while n > 0 && b[n - 1] <= b' ' {
            n -= 1;
        }
        n
    };
    let n = trimmed(b.len());
    let checksum = n > 3
        && b[n - 3] == b'*'
        && b[n - 2].is_ascii_hexdigit()
        && b[n - 1].is_ascii_hexdigit()
        && matches!(b[0], b'$' | b'!');
    if checksum {
        trimmed(n - 3)
    } else {
        n
    }
}

type Stripped = Option<Prefix>;

fn strip_one_prefix(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    match *b.get(at)? {
        // J-Link RTT Viewer 的终端号：`00> temp 25.3`
        b'0'..=b'9' if b.get(at + 2) == Some(&b'>') && b.get(at + 3) == Some(&b' ') => {
            (b[at + 1].is_ascii_digit() && starts_word(text, skip_space(b, at + 3)))
                .then(|| Prefix::to(at + 4))
        }
        b'0'..=b'9' => match strip_timestamp(text, at) {
            Some(end) => Some(Prefix {
                stamps: u8::from(matches!(b[end - 1], b',' | b';' | b'|')),
                ..Prefix::to(end)
            }),
            None => strip_tick(text, at).map(Prefix::to),
        },
        b'[' => strip_bracket(text, at, "]"),
        0x80.. if text[at..].starts_with('【') => strip_bracket(text, at, "】"),
        b'(' => strip_paren_tick(text, at).map(Prefix::to),
        b'<' => strip_angle_level(text, at),
        b'a'..=b'z' => {
            let end = strip_level_word(text, at).or_else(|| strip_uptime(text, at))?;
            Some(Prefix::to(end))
        }
        b'A'..=b'Z' => strip_esp_level(text, at)
            .or_else(|| strip_slash_tag(text, at))
            .or_else(|| strip_level_word(text, at).map(Prefix::to))
            .or_else(|| strip_uptime(text, at).map(Prefix::to)),
        c @ (b'$' | b'#' | b'*' | b'@') => strip_mark(text, at, c),
        _ => None,
    }
}

/// 帧起始标记 / 注释符。`#1: 25.3` 的 #1 是名字，`#1 rpm=…` 的 #1 可能是设备号
fn strip_mark(text: &str, at: usize, mark: u8) -> Stripped {
    let b = text.as_bytes();
    if b.get(at + 1) == Some(&mark) {
        return None;
    }
    if mark == b'#' {
        let n = b[at + 1..]
            .iter()
            .take_while(|x| x.is_ascii_digit())
            .count();
        let end = at + 1 + n;
        let next = skip_space(b, end);
        if n > 0 && matches!(b.get(next), Some(b':' | b'=')) {
            // `#17: temp=20` 是序号；`#1: 25.3` 是名字
            return starts_word(text, skip_space(b, next + 1))
                .then(|| Prefix::tagged(next + 1, Span::new(at, end), TagKind::Number));
        }
        if n > 0 && next > end && starts_word(text, next) {
            return Some(Prefix::tagged(next, Span::new(at, end), TagKind::Number));
        }
    }
    Some(Prefix::to(at + 1))
}

/// `T+1234 temp=…`：开机以来的时间
fn strip_uptime(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    if !matches!(b[at], b'T' | b't') || b.get(at + 1) != Some(&b'+') {
        return None;
    }
    after_ticks(text, at + 2)
}

/// `1234`、`1234.5ms`，后面隔着 `:` `,` 或空白跟一个单词 → 单词之前的位置
fn after_ticks(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = scan_number(b, at)?;
    let unit = scan_unit_run(text, n.end);
    if !matches!(
        text[n.end..unit].trim(),
        "" | "ms" | "us" | "s" | "sec" | "min"
    ) {
        return None;
    }
    let mut next = skip_space(b, unit);
    if matches!(b.get(next), Some(b':' | b',')) {
        next = skip_space(b, next + 1);
    }
    let colon = b[unit..next].contains(&b':') && unit > n.end;
    let data = starts_word(text, next) || (colon && b.get(next).is_some_and(u8::is_ascii_digit));
    (next > unit && data).then_some(next)
}

/// `2024-05-12 12:34:56.789`、`12:30:45.123 ->`（Arduino IDE 时间戳）
fn strip_timestamp(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    if let Some(end) = scan_date(b, at) {
        return match b.get(end) {
            Some(b'T') => Some(end + 1),
            Some(c) if *c <= b' ' => Some(end),
            // 记录仪的 `日期,时间,…`
            Some(b',' | b';') if scan_clock(b, skip_space(b, end + 1)).is_some() => Some(end + 1),
            _ => None,
        };
    }
    let mut end = scan_clock(b, at)?;
    // 逗号毫秒（Python logging）：恰好三位且后面是空白才算，否则那是下一列
    if b.get(end) == Some(&b',')
        && b[end + 1..]
            .iter()
            .take_while(|c| c.is_ascii_digit())
            .count()
            == 3
        && b.get(end + 4).is_some_and(|c| *c <= b' ')
    {
        end += 4;
    }
    if b.get(end) == Some(&b'Z') {
        end += 1;
    } else if matches!(b.get(end), Some(b'+' | b'-')) && b.get(end + 3) == Some(&b':') {
        end = (end + 6).min(b.len());
        if !text.is_char_boundary(end) {
            return None;
        }
    }
    let next = skip_space(b, end);
    let arrow = ["->", "=>", "→", ">", "-", ",", "|", ";"]
        .iter()
        .find(|a| text[next..].starts_with(**a))
        // 「-」后面直接跟数字是负号
        .filter(|a| **a != "-" || !b.get(next + 1).is_some_and(|c| *c > b' '));
    match arrow {
        Some(a) => Some(next + a.len()),
        None => (next > end).then_some(next),
    }
}

/// `123456: temp=25`：冒号后跟单词的行首整数是 tick
fn strip_tick(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b[at..].iter().take_while(|c| c.is_ascii_digit()).count();
    let colon = skip_space(b, at + n);
    if b.get(colon) == Some(&b':') && starts_word(text, skip_space(b, colon + 1)) {
        return Some(colon + 1);
    }
    // `1273ms: temp=…`：带时间单位的必须有冒号，`100 ms delay` 不是前缀
    let end = after_ticks(text, at)?;
    let gap = &text[at..end];
    let digits = gap.trim_end_matches([':', ' ', '\t']);
    (digits.len() < gap.trim_end().len() && digits.ends_with(|c: char| c.is_alphabetic()))
        .then_some(end)
}

/// `at` 处是否开始一个单词或下一个日志前缀（而不是数值 / 符号）
fn starts_word(text: &str, at: usize) -> bool {
    let b = text.as_bytes();
    match b.get(at) {
        Some(b'[' | b'{' | b'"' | b'<' | b'_' | b'$') => true,
        Some(c) if c.is_ascii_alphabetic() => scan_number(b, at).is_none(),
        // 3V3=…：数字开头但含字母，且后面是冒号 / 等号
        Some(c) if c.is_ascii_digit() => {
            let rest = &text[at..];
            let after = rest.trim_start_matches(|c: char| c.is_alphanumeric() || "_.".contains(c));
            let word = &rest[..rest.len() - after.len()];
            word.bytes().any(|c| c.is_ascii_alphabetic())
                && after.trim_start().starts_with([':', '=', '：'])
        }
        Some(c) if *c >= 0x80 => text[at..].starts_with(|c: char| c == '【' || c.is_alphabetic()),
        _ => false,
    }
}

/// `[tick]`、`[12:34:56]`、`[INFO]`、`[M1]`、`【电机1】`；`[1, 2, 3]` 与 `[1][2][3]` 是数据
fn strip_bracket(text: &str, at: usize, close: &str) -> Stripped {
    let b = text.as_bytes();
    let open = close.len();
    let mut limit = (at + 56).min(text.len());
    while !text.is_char_boundary(limit) {
        limit -= 1;
    }
    let shut = at + open + text.get(at + open..limit)?.find(close)?;
    let content = trim_span(text, Span::new(at + open, shut));
    let inner = content.of(text);
    let after = shut + close.len();
    let next = skip_space(b, after);
    let follow = *b.get(next)?;
    if inner.is_empty() || matches!(follow, b',' | b';' | b')') {
        return None;
    }
    let end = skip_tag_colon(b, after);
    let labelled = !matches!(follow, b':' | b'=') || starts_word(text, skip_space(b, next + 1));
    let start = content.start as usize;
    if scan_clock(b, start).is_some() || scan_date(b, start).is_some() {
        return labelled.then(|| Prefix::to(end));
    }
    // `[1041 ms]`
    let ticks = inner.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    if ticks.len() < inner.len() && matches!(ticks.trim(), "ms" | "us" | "s") {
        return labelled.then(|| Prefix::to(end));
    }
    let number = inner.strip_prefix('#').unwrap_or(inner); // `[#2]`
    if number
        .bytes()
        .all(|c| c.is_ascii_digit() || b" .,:/-+".contains(&c))
    {
        let digits = !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit());
        let tick = digits || inner.bytes().all(|c| c.is_ascii_digit() || c == b'.');
        if !tick || !labelled || (follow == b'[' && !opens_tag(text, next)) {
            return None;
        }
        return Some(match digits {
            true => Prefix::tagged(end, Span::new(at, after), TagKind::Number),
            false => Prefix::to(end),
        });
    }
    // ESPHome `[D][sensor:094]: …`：组件名与源码行号
    if follow == b':' && text[..at].ends_with(']') {
        if let Some((name, line)) = inner.split_once(':') {
            if !line.is_empty() && line.bytes().all(|c| c.is_ascii_digit()) {
                return Some(Prefix::labelled(
                    end,
                    text,
                    Span::new(start, start + name.len()),
                ));
            }
        }
    }
    if inner.contains(['=', '"', ',', '{'])
        || is_bracketed_value(inner, false)
        || (follow == b'[' && all_bracketed_values(&text[at..]))
    {
        return None;
    }
    // EasyLogger `[D/sensor]`：斜杠后才是模块名
    let skip = if b.get(start + 1) == Some(&b'/') {
        2
    } else {
        0
    };
    let tag = Span::new(start + skip, content.end as usize);
    Some(Prefix::labelled(end, text, tag))
}

/// `[temp: 25.3]`、`[speed 1500rpm]`：括号里是一个读数，不是标签。
/// `[main.c:123]`、`[tid 12]`、`[CPU 0]` 仍是标签：没有冒号时要有小数点或单位才算读数，
/// 除非整行都是这样的括号（`sure`）。
fn is_bracketed_value(inner: &str, sure: bool) -> bool {
    let Some((key, value)) = inner.split_once([':', ' ']) else {
        return false;
    };
    let (key, value) = (key.trim(), value.trim());
    let id = matches!(key, "id" | "ID" | "tid" | "pid" | "TID" | "PID" | "line");
    if id || !key.chars().any(char::is_alphabetic) || is_source_file(key) || is_counter_word(key) {
        return false;
    }
    let b = value.as_bytes();
    scan_clock(b, 0).is_none()
        && scan_number(b, 0).is_some_and(|n| {
            let unit = value[n.end..].trim();
            (unit.is_empty() || is_unit(unit))
                && (sure || inner.contains(':') || !unit.is_empty() || value.contains('.'))
        })
}

/// `[speed 1500] [cur 0.3]`：整行由读数括号组成
fn all_bracketed_values(line: &str) -> bool {
    let line = line.trim();
    line.ends_with(']')
        && line.split_inclusive(']').all(|g| {
            match g.trim().strip_prefix('[').and_then(|g| g.strip_suffix(']')) {
                Some(inner) => is_bracketed_value(inner, true),
                None => false,
            }
        })
}

/// `at` 处的方括号里有字母或 `#`：是标签，不是数据
fn opens_tag(text: &str, at: usize) -> bool {
    text[at..]
        .split(']')
        .next()
        .is_some_and(|s| s.contains('#') || s.chars().any(char::is_alphabetic))
}

/// 标签后可有可无的 `:` / `-`（`[M1]: speed=1`、`[INFO] - temp=2`）
fn skip_tag_colon(b: &[u8], at: usize) -> usize {
    let i = skip_space(b, at);
    match b.get(i) {
        Some(b':') => i + 1,
        Some(b'-') if b.get(i + 1).is_some_and(|c| *c <= b' ') => i + 1,
        _ => at,
    }
}

/// `(1234) temp=…`
fn strip_paren_tick(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b[at + 1..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .count();
    let close = at + 1 + n;
    let next = skip_space(b, close + 1);
    (n > 0 && b.get(close) == Some(&b')') && starts_word(text, next)).then_some(next)
}

/// Zephyr `<inf> module: `、syslog `<6>`
fn strip_angle_level(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    let n = b[at + 1..]
        .iter()
        .take_while(|c| c.is_ascii_alphanumeric())
        .count();
    let close = at + 1 + n;
    ((1..=8).contains(&n) && b.get(close) == Some(&b'>')).then(|| strip_module_tag(text, close + 1))
}

/// ESP-IDF `I (1234) TAG: `
fn strip_esp_level(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    if !matches!(b[at], b'E' | b'W' | b'I' | b'D' | b'V') {
        return None;
    }
    let open = skip_space(b, at + 1);
    if b.get(open) != Some(&b'(') {
        return None;
    }
    let n = b[open + 1..]
        .iter()
        .take_while(|c| c.is_ascii_digit() || matches!(c, b':' | b'.' | b' '))
        .count();
    let close = open + 1 + n;
    (n > 0 && b.get(close) == Some(&b')')).then(|| {
        let start = skip_space(b, close + 1);
        Prefix {
            noise: is_idf_log(&text[start..]),
            ..strip_module_tag(text, start)
        }
    })
}

/// IDF 组件自己的日志：每次复位都完整重复一遍，「出现两次才登记」挡不住。
/// 只在 `I (n) TAG:` 这种前缀之后才查，用户叫 `boot` 的通道不受影响。
fn is_idf_log(line: &str) -> bool {
    const TAGS: [&str; 19] = [
        "boot",
        "esp_image",
        "cpu_start",
        "heap_init",
        "spi_flash",
        "esp_psram",
        "app_start",
        "app_init",
        "main_task",
        "efuse_init",
        "sleep",
        "sleep_gpio",
        "coexist",
        "pp",
        "net80211",
        "wifi_init",
        "phy_init",
        "octal_psram",
        "intr_alloc",
    ];
    let Some((tag, rest)) = line.split_once(':') else {
        return false;
    };
    let tag = tag.trim();
    // 驱动库打的是 `wifi:new…`，用户自己的标签冒号后有空格
    TAGS.contains(&tag)
        || tag.starts_with("boot.")
        || (tag == "wifi" && !rest.starts_with(' '))
        || (tag == "gpio" && rest.trim_start().starts_with("GPIO["))
}

/// 框架前缀之后的 `TAG:`：后面是单词才去掉，`ADC: 1023` 的 ADC 就是名字
fn strip_module_tag(text: &str, at: usize) -> Prefix {
    let b = text.as_bytes();
    let start = skip_space(b, at);
    let n = b[start..]
        .iter()
        .take_while(|c| is_ident_byte(**c) || matches!(c, b'.' | b'-' | b'/'))
        .count();
    let colon = start + n;
    let next = skip_space(b, colon + 1);
    if n > 0 && b.get(colon) == Some(&b':') && (starts_word(text, next) || opens_name(text, next)) {
        Prefix::tagged(colon + 1, Span::new(start, colon), TagKind::Module)
    } else {
        Prefix::to(start)
    }
}

/// `3.3V rail: 3.31`、`1 min avg: 0.5`、`1号传感器：25`：数字开头，但到冒号为止是几个词，中间没有别的数
fn opens_name(text: &str, at: usize) -> bool {
    let number = text[at..].trim_start_matches(['+', '-']);
    let rest = number.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let digits = number.len() - rest.len();
    let Some(end) = rest.find([':', '=', '：']) else {
        return false;
    };
    let name = &rest[..end];
    // `+5V = 5.02` 只有一个单位，紧贴着数
    let rail = usize::from(name.starts_with(char::is_alphabetic));
    let words = rail + name.split_whitespace().count();
    (1..=3).contains(&digits)
        && (2..=6).contains(&words)
        && !name.contains(|c: char| c.is_ascii_digit() || matches!(c, ',' | ';' | '|' | '/' | '"'))
}

/// RT-Thread ulog / EasyLogger / logcat：`I/motor.ctrl: speed:…`
fn strip_slash_tag(text: &str, at: usize) -> Stripped {
    let b = text.as_bytes();
    if !matches!(b[at], b'D' | b'I' | b'W' | b'E' | b'V' | b'F' | b'A')
        || b.get(at + 1) != Some(&b'/')
    {
        return None;
    }
    let tag = at + 2;
    let n = b[tag..]
        .iter()
        .take_while(|c| is_ident_byte(**c) || matches!(c, b'.' | b'-'))
        .count();
    // 单字母「标签」更像 V/f 这类比值名
    if n < 2 {
        return None;
    }
    let stripped = strip_module_tag(text, tag);
    if stripped.end > tag {
        return Some(stripped);
    }
    // EasyLogger 的完整格式 `I/sensor [2024-05-01 12:00:01.111 pid:1008] temp:11`
    let next = skip_space(b, tag + n);
    let content = skip_space(b, next + 1);
    if b.get(next) == Some(&b'[')
        && (scan_date(b, content).is_some() || scan_clock(b, content).is_some())
    {
        if let Some(stamp) = strip_bracket(text, next, "]") {
            return Some(Prefix::tagged(
                stamp.end,
                Span::new(tag, tag + n),
                TagKind::Module,
            ));
        }
    }
    matches!(b.get(tag + n), Some(b':' | b' ' | b'\t')).then(|| Prefix::to(tag))
}

/// `INFO speed: 1500`、`warn: temp=80`
fn strip_level_word(text: &str, at: usize) -> Option<usize> {
    let b = text.as_bytes();
    let n = b[at..].iter().take(9);
    let n = n.take_while(|c| is_ident_byte(**c)).count();
    let word = &b[at..at + n];
    if !(3..=8).contains(&n) || !is_level_word(&text[at..at + n]) {
        return None;
    }
    let sep = skip_space(b, at + n);
    let next = match b.get(sep) {
        Some(b':') => sep + 1,
        // 没有冒号时只认全大写：`error speed …` 里的 error 可能就是名字
        Some(b'|' | b'>' | b'-') if word.iter().all(u8::is_ascii_uppercase) => sep + 1,
        Some(_) if sep > at + n && word.iter().all(u8::is_ascii_uppercase) => sep,
        _ => return None,
    };
    starts_word(text, skip_space(b, next)).then_some(next)
}
