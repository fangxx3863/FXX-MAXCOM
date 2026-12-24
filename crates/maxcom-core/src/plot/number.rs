//! 数值与单位扫描（无状态）。
//!
//! 只认「站得住」的数：日期、时钟、IP、MAC、版本号这类带数字的串由 [`scan_opaque`]
//! 整体识别后跳过，不会被拆出一截当数值。单位只用于显示与同量纲换算，数值一律按原样给出。

/// 扫描到的一个数
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scanned {
    pub value: f64,
    /// 数值之后的字节下标
    pub end: usize,
    /// 不带符号、小数点、指数的十进制整数（只有它可能是名字里的序号）
    pub plain_int: bool,
    /// `12E4`：格式化输出的指数总带正负号，这样的多半是没写 0x 的十六进制。
    /// 手写的 `1e6`、`2.5e3` 不算
    pub bare_hex: bool,
}

/// f64 能精确表示的 10 的幂；尾数 ≤ 2^53 且 |指数| ≤ 22 时一次乘除即为正确舍入
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// 从 `at` 处扫描一个数：十进制 / 指数 / 0x / 0b / nan / inf / ovf。
/// 只判断数本身，后面紧跟的字母是单位还是垃圾由调用方决定。
pub fn scan_number(s: &[u8], at: usize) -> Option<Scanned> {
    let (negative, digits) = scan_sign(s, at);
    let first = *s.get(digits)?;
    if first.is_ascii_alphabetic() {
        return scan_special(s, digits, negative);
    }
    if first == b'0' {
        if let Some(hit) = scan_radix(s, digits, negative) {
            return Some(hit);
        }
    }
    scan_decimal(s, digits, negative, digits > at)
}

/// 正负号：ASCII 与 U+2212（−，从文档里复制来的格式串常见）
fn scan_sign(s: &[u8], at: usize) -> (bool, usize) {
    match s.get(at) {
        Some(b'+') => (false, at + 1),
        Some(b'-') => (true, at + 1),
        Some(0xE2) if s[at..].starts_with("\u{2212}".as_bytes()) => (true, at + 3),
        _ => (false, at),
    }
}

fn signed(negative: bool, v: f64) -> f64 {
    if negative {
        -v
    } else {
        v
    }
}

/// 名字 / 单词能继续下去的字符（数值后面紧跟它们就不是独立的数）
pub fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// `at` 处是否还是同一个单词。全角标点也是多字节，但它结束单词：`nan，25`
fn continues_word(s: &[u8], at: usize) -> bool {
    match s.get(at) {
        Some(0x80..) => std::str::from_utf8(&s[at..s.len().min(at + 4)])
            .or_else(|e| std::str::from_utf8(&s[at..at + e.valid_up_to()]))
            .ok()
            .and_then(|t| t.chars().next())
            .is_none_or(char::is_alphanumeric),
        Some(b) => is_ident_byte(*b),
        None => false,
    }
}

/// printf 对非有限值的各种写法；Arduino 的 `ovf`、MSVC 的 `nan(ind)` 也在内。
fn scan_special(s: &[u8], at: usize, negative: bool) -> Option<Scanned> {
    const WORDS: [(&[u8], f64); 5] = [
        (b"nan(ind)", f64::NAN),
        (b"nan", f64::NAN),
        (b"infinity", f64::INFINITY),
        (b"inf", f64::INFINITY),
        (b"ovf", f64::NAN),
    ];
    if !matches!(s[at], b'n' | b'N' | b'i' | b'I' | b'o' | b'O') {
        return None;
    }
    WORDS.iter().find_map(|(word, value)| {
        let end = at + word.len();
        let hit = s.get(at..end)?.eq_ignore_ascii_case(word) && !continues_word(s, end);
        hit.then(|| Scanned {
            value: signed(negative, *value),
            end,
            plain_int: false,
            bare_hex: false,
        })
    })
}

fn scan_radix(s: &[u8], at: usize, negative: bool) -> Option<Scanned> {
    let radix = match s.get(at + 1)? {
        b'x' | b'X' => 16,
        b'b' | b'B' => 2,
        _ => return None,
    };
    let mut end = at + 2;
    let mut value: u64 = 0;
    while let Some(d) = s.get(end).and_then(|b| (*b as char).to_digit(radix)) {
        value = value
            .checked_mul(u64::from(radix))?
            .checked_add(u64::from(d))?;
        end += 1;
    }
    (end > at + 2).then(|| Scanned {
        value: signed(negative, value as f64),
        end,
        plain_int: false,
        bare_hex: false,
    })
}

fn scan_decimal(s: &[u8], at: usize, negative: bool, has_sign: bool) -> Option<Scanned> {
    let mut i = at;
    let mut mantissa: u64 = 0;
    let mut exact = true;
    let mut digits = 0usize;
    let mut fraction = 0i32;
    let mut take = |i: &mut usize| {
        let start = *i;
        while let Some(b) = s.get(*i).filter(|b| b.is_ascii_digit()) {
            match mantissa
                .checked_mul(10)
                .and_then(|m| m.checked_add(u64::from(b - b'0')))
            {
                Some(m) => mantissa = m,
                None => exact = false,
            }
            *i += 1;
        }
        digits += *i - start;
        (*i - start) as i32
    };
    take(&mut i);
    let mut plain_int = !has_sign;
    let mut bare_hex = false;
    let dotted = s.get(i) == Some(&b'.');
    if dotted {
        i += 1;
        fraction = take(&mut i);
        plain_int = false;
    }
    if digits == 0 {
        return None;
    }
    if let Some(hit) = scan_msvc_special(s, i, negative) {
        return Some(hit);
    }
    // 指数只有在后面真有数字时才算；否则 e 留给单位判断
    let mut exponent = 0i32;
    if matches!(s.get(i), Some(b'e' | b'E')) {
        let (exp_neg, mut k) = match s.get(i + 1) {
            Some(b'-') => (true, i + 2),
            Some(b'+') => (false, i + 2),
            _ => (false, i + 1),
        };
        let start = k;
        while let Some(b) = s.get(k).filter(|b| b.is_ascii_digit()) {
            exponent = exponent
                .saturating_mul(10)
                .saturating_add(i32::from(b - b'0'));
            k += 1;
        }
        if k > start {
            exponent = if exp_neg { -exponent } else { exponent };
            bare_hex = start == i + 1 && digits > 1 && !dotted;
            i = k;
            plain_int = false;
        } else {
            exponent = 0;
        }
    }
    let scale = exponent.saturating_sub(fraction);
    let value = if exact && mantissa <= 1 << 53 && scale.unsigned_abs() <= 22 {
        apply_pow10(mantissa as f64, scale)
    } else {
        // 位数过多或指数过大：交给标准库保证正确舍入
        std::str::from_utf8(&s[at..i]).ok()?.parse().ok()?
    };
    Some(Scanned {
        value: signed(negative, value),
        end: i,
        plain_int,
        bare_hex,
    })
}

/// 旧版 MSVC 运行库：`1.#INF`、`-1.#IND`、`1.#QNAN`
fn scan_msvc_special(s: &[u8], at: usize, negative: bool) -> Option<Scanned> {
    let rest = s.get(at..).filter(|r| r.first() == Some(&b'#'))?;
    let (word, value): (&[u8], f64) = [
        (&b"#INF"[..], f64::INFINITY),
        (b"#IND", f64::NAN),
        (b"#QNAN", f64::NAN),
    ]
    .into_iter()
    .find(|(w, _)| rest.starts_with(w))?;
    let tail = rest[word.len()..]
        .iter()
        .take_while(|b| **b == b'0')
        .count();
    Some(Scanned {
        value: signed(negative, value),
        end: at + word.len() + tail,
        plain_int: false,
        bare_hex: false,
    })
}

/// 乘以 10 的幂。负指数用除法：0.001 不可精确表示，除以 1000 才不引入误差。
pub fn apply_pow10(v: f64, power: i32) -> f64 {
    let n = power.unsigned_abs() as usize;
    match (POW10.get(n), power < 0) {
        (Some(p), true) => v / p,
        (Some(p), false) => v * p,
        (None, _) => v * 10f64.powi(power),
    }
}

// ── 不是数值的数字串 ──

/// 日期、时钟、IP、版本号、MAC：返回整串的结束下标。
pub fn scan_opaque(s: &[u8], at: usize) -> Option<usize> {
    if let Some(end) = scan_mac(s, at) {
        return Some(end);
    }
    let n = count_digits(s, at);
    if n == 0 {
        return None;
    }
    match s.get(at + n)? {
        b'.' => scan_dotted(s, at),
        b':' => scan_clock(s, at),
        b'-' | b'/' => {
            let end = scan_date(s, at)?;
            // ISO 8601：`2024-05-12T12:34:56Z`、`…+08:00` 是一个整体
            let clock = (s.get(end) == Some(&b'T')).then(|| scan_clock(s, end + 1));
            let Some(end) = clock.flatten() else {
                return Some(end);
            };
            Some(match s.get(end) {
                Some(b'Z') => end + 1,
                Some(b'+' | b'-') if s.get(end + 3) == Some(&b':') => {
                    let digits = s[end + 4..].iter().take(2);
                    end + 4 + digits.take_while(|c| c.is_ascii_digit()).count()
                }
                _ => end,
            })
        }
        _ => None,
    }
}

fn count_digits(s: &[u8], at: usize) -> usize {
    s[at.min(s.len())..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .count()
}

/// 读 `min..=max` 位十进制数
fn small_int(s: &[u8], at: usize, min: usize, max: usize) -> Option<(u32, usize)> {
    let n = count_digits(s, at);
    if n < min || n > max {
        return None;
    }
    let v = s[at..at + n]
        .iter()
        .fold(0u32, |a, b| a * 10 + u32::from(b - b'0'));
    Some((v, at + n))
}

/// 两个以上小数点：版本号或 IPv4（连同端口 / 掩码 / 后缀一起吞掉）
fn scan_dotted(s: &[u8], at: usize) -> Option<usize> {
    let mut i = at;
    let mut dots = 0;
    loop {
        let n = count_digits(s, i);
        i += n;
        if n > 0 && s.get(i) == Some(&b'.') && s.get(i + 1).is_some_and(u8::is_ascii_digit) {
            dots += 1;
            i += 1;
        } else {
            break;
        }
    }
    if dots < 2 {
        return None;
    }
    while continues_word(s, i) || matches!(s.get(i), Some(b':' | b'/' | b'-' | b'.' | b'+')) {
        i += 1;
    }
    Some(i)
}

/// `H:MM:SS[.frac]`，各段必须在时钟范围内，且不是更长的冒号数列的一部分
pub fn scan_clock(s: &[u8], at: usize) -> Option<usize> {
    let (h, i) = small_int(s, at, 1, 2)?;
    let (m, i) = small_int(s, expect(s, i, b":")?, 2, 2)?;
    let (sec, mut i) = small_int(s, expect(s, i, b":")?, 2, 2)?;
    if h > 23 || m > 59 || sec > 60 {
        return None;
    }
    if s.get(i) == Some(&b'.') {
        i += 1 + count_digits(s, i + 1);
    }
    (s.get(i) != Some(&b':')).then_some(i)
}

fn expect(s: &[u8], at: usize, set: &[u8]) -> Option<usize> {
    s.get(at).filter(|b| set.contains(b)).map(|_| at + 1)
}

/// `YYYY-M-D` / `D-M-YYYY`（分隔符 `-` 或 `/`），年月日必须合理
pub fn scan_date(s: &[u8], at: usize) -> Option<usize> {
    let (a, i) = small_int(s, at, 1, 4)?;
    let sep = *s.get(i).filter(|b| matches!(b, b'-' | b'/'))?;
    let (b, i) = small_int(s, i + 1, 1, 2)?;
    let (c, i) = small_int(s, expect(s, i, &[sep])?, 1, 4)?;
    let year = |y: u32| (1970..2100).contains(&y);
    let day = |d: u32| (1..=31).contains(&d);
    let ok = (year(a) && (1..=12).contains(&b) && day(c)) || (day(a) && day(b) && year(c));
    let joined = s.get(i).is_some_and(|x| x.is_ascii_digit() || *x == sep);
    (ok && !joined).then_some(i)
}

/// 5 组以上的两位十六进制，用同一种 `:` / `-` 连接
fn scan_mac(s: &[u8], at: usize) -> Option<usize> {
    let sep = *s.get(at + 2).filter(|b| matches!(b, b':' | b'-'))?;
    let mut i = at;
    let mut groups = 0;
    while s.get(i..i + 2)?.iter().all(u8::is_ascii_hexdigit) {
        groups += 1;
        i += 2;
        if s.get(i) != Some(&sep) || s.len() < i + 3 {
            break;
        }
        i += 1;
    }
    (groups >= 5 && !continues_word(s, i)).then_some(i)
}

// ── 单位 ──

/// 单位的量纲与倍率。`rest` 是复合单位里首个原子之后的部分（`m/s` 的 `/s`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Scale<'a> {
    base: &'static str,
    exp: i32,
    /// 1024 的幂（KiB → 1）
    bin: i32,
    rest: &'a str,
}

/// 换算倍率：`10^exp × 1024^bin × 60^sixty`。分开存幂次，乘的时候才不引入多余的舍入误差。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Factor {
    pub exp: i32,
    pub bin: i32,
    pub sixty: i32,
}

impl Factor {
    pub fn pow10(exp: i32) -> Self {
        Self {
            exp,
            ..Default::default()
        }
    }

    pub fn apply(self, v: f64) -> f64 {
        if self == Self::default() {
            return v;
        }
        apply_pow10(v, self.exp) * 1024f64.powi(self.bin) * 60f64.powi(self.sixty)
    }
}

/// 是否是认识的单位（整串匹配）
pub fn is_unit(s: &str) -> bool {
    parse_unit(s).is_some()
}

/// 可以和数值隔着空格写的单位。单个小写前缀（`5 n`、`3 u`）更可能是变量名，
/// `1 raw 512` 的 raw 是下一个名字，不算。
pub fn is_detached_unit(s: &str) -> bool {
    !matches!(
        s,
        "pH" | "u"
            | "µ"
            | "μ"
            | "n"
            | "p"
            | "G"
            | "x"
            | "X"
            | "R"
            | "raw"
            | "Raw"
            | "RAW"
            | "adc"
            | "ADC"
            | "Lx" // Lx、Ly、Lz；`1000 Lux 350`
            | "Lux"
            | "LUX"
    ) && is_unit(s)
}

/// 把以 `from` 为单位的数换到 `to` 需要乘的倍率；量纲不同返回 None。
/// 只有倍率的单位（`1.2k`）按对方的量纲理解：Hz 通道里的 1.2k 就是 1.2 kHz。
pub fn conversion(from: &str, to: &str) -> Option<Factor> {
    let (f, t) = (parse_unit(from)?, parse_unit(to)?);
    // `90 s` 之后的 `2 min` 还是同一段时间
    let sixty = |u: &Scale| ["s", "min", "h"].iter().position(|b| *b == u.base);
    let time = sixty(&f).zip(sixty(&t));
    let same = (f.base == t.base || time.is_some()) && f.rest == t.rest;
    // 温度通道里的 K 是开尔文，不是千
    let bare = |a: &Scale, b: &Scale| {
        a.base.is_empty() && b.rest.is_empty() && !matches!(b.base, "°C" | "°F" | "K" | "%")
    };
    (same || bare(&f, &t) || bare(&t, &f)).then_some(Factor {
        exp: f.exp - t.exp,
        bin: f.bin - t.bin,
        sixty: time.map_or(0, |(f, t)| f as i32 - t as i32),
    })
}

/// 两个都认识、却不是同一个量纲的单位（V 与 %、°C 与 °F）：同名也是两个量
pub fn conflicts(a: &str, b: &str) -> bool {
    let inch = |s| if s == "in" { "inch" } else { s }; // 单看 in 多半是介词，不在单位表里
    let (a, b) = (inch(a), inch(b));
    let (Some(x), Some(y)) = (parse_unit(a), parse_unit(b)) else {
        return false;
    };
    // `N.m` 与 `Nm` 只是写法不同；`度` 既是角度也是温度
    let letters =
        |s: &'_ str| -> Vec<char> { s.chars().filter(|c| !"·⋅*.".contains(*c)).collect() };
    let degree = |a: &str, y: &Scale| matches!(a, "度" | "°") && y.base == "°C";
    conversion(a, b).is_none() && !degree(a, &y) && !degree(b, &x) && letters(a) != letters(b)
}

/// 去掉倍率前缀后的单位及其倍率（`kΩ` → (`Ω`, 10³)）；不认识的单位原样返回、倍率为 1
pub fn split_prefix(unit: &str) -> (&str, Factor) {
    // 公斤、公里的「公」不是倍率
    let scaled = |u: &Scale| (u.exp != 0 || u.bin != 0) && !unit.starts_with('公');
    let Some(u) = parse_unit(unit).filter(scaled) else {
        return (unit, Factor::default());
    };
    let skip = unit.chars().next().map_or(0, char::len_utf8) + usize::from(u.bin != 0);
    let factor = Factor {
        exp: u.exp,
        bin: u.bin,
        sixty: 0,
    };
    (&unit[skip..], factor)
}

/// 只有倍率没有量纲的单位（`4.7K`、`100n`）
pub fn is_bare_prefix(unit: &str) -> bool {
    parse_unit(unit).is_some_and(|u| u.base.is_empty())
}

fn parse_unit(s: &str) -> Option<Scale<'_>> {
    if s.is_empty() || s.len() > 24 {
        return None;
    }
    if let Some((base, exp)) = atom(s) {
        return Some(Scale {
            base,
            exp,
            bin: 0,
            rest: "",
        });
    }
    // 复合单位：每个原子都要认识；换算只看首个原子的前缀
    let mut parts = s.split(['/', '·', '⋅', '*', '.']);
    let first = parts.next()?;
    let (name, power) = split_power(first);
    let (base, exp, bin) = match binary_bytes(name) {
        Some(bin) => ("B", 0, bin),
        None => atom(name).map(|(base, exp)| (base, exp, 0))?,
    };
    for part in parts {
        atom(split_power(part).0)?;
    }
    Some(Scale {
        base,
        exp: exp * power,
        bin: bin * power,
        rest: &s[name.len()..],
    })
}

/// KiB / MiB / GiB → 1024 的幂
fn binary_bytes(s: &str) -> Option<i32> {
    match s {
        "KiB" | "kiB" => Some(1),
        "MiB" => Some(2),
        "GiB" => Some(3),
        _ => None,
    }
}

/// 去掉幂次：`s^2`、`m²`、`s2`
fn split_power(s: &str) -> (&str, i32) {
    if let Some((name, p)) = s.split_once('^') {
        return match p.parse::<i32>() {
            Ok(n) if (-9..=9).contains(&n) => (name, n),
            _ => (s, 1),
        };
    }
    for (mark, n) in [("²", 2), ("³", 3), ("2", 2), ("3", 3)] {
        if let Some(name) = s.strip_suffix(mark) {
            return (name, n);
        }
    }
    (s, 1)
}

/// 单个单位 → (量纲, 10 的幂)。先查整词再拆前缀，`min`、`Pa`、`dB` 因此不会被拆。
fn atom(s: &str) -> Option<(&'static str, i32)> {
    let exact = match s {
        "V" | "volt" | "volts" | "Volt" | "Volts" | "伏" | "伏特" => ("V", 0),
        "A" | "amp" | "amps" | "Amp" | "Amps" | "安" | "安培" => ("A", 0),
        "W" | "watt" | "watts" | "Watt" | "Watts" | "瓦" => ("W", 0),
        // U+03A9 希腊字母与 U+2126 欧姆符号都有人用；220R 是电阻的习惯写法
        "Ω" | "\u{2126}" | "ohm" | "Ohm" | "OHM" | "ohms" | "Ohms" | "欧" | "欧姆" | "R" => {
            ("Ω", 0)
        }
        "Hz" | "HZ" | "hz" | "Hertz" | "hertz" | "赫兹" => ("Hz", 0),
        "s" | "S" | "sec" | "secs" | "second" | "seconds" | "秒" => ("s", 0),
        "毫秒" => ("s", -3),
        "微秒" => ("s", -6),
        "毫伏" => ("V", -3),
        "毫安" => ("A", -3),
        "微安" => ("A", -6),
        "千欧" => ("Ω", 3),
        "兆欧" => ("Ω", 6),
        "千赫" => ("Hz", 3),
        "千瓦" => ("W", 3),
        "min" | "分" | "分钟" => ("min", 0),
        "h" | "hr" | "hrs" | "小时" => ("h", 0),
        "m" | "meter" | "meters" | "米" => ("m", 0),
        "厘米" => ("m", -2),
        "毫米" => ("m", -3),
        "g" | "克" => ("g", 0),
        "千克" | "公斤" => ("g", 3),
        "N" | "牛" => ("N", 0),
        "Nm" | "NM" => ("Nm", 0),
        "Pa" | "帕" => ("Pa", 0),
        "bar" => ("bar", 0),
        "mb" => ("bar", -3),
        "psi" => ("psi", 0),
        "mmHg" => ("mmHg", 0),
        "inHg" => ("inHg", 0),
        "atm" => ("atm", 0),
        "F" => ("F", 0),
        "H" => ("H", 0),
        "J" => ("J", 0),
        "pH" => ("pH", 0), // 不是皮亨
        "T" => ("T", 0),
        "Gs" | "gauss" | "Gauss" => ("Gs", 0),
        "L" | "l" => ("L", 0),
        "dL" | "dl" => ("dL", 0),
        "B" | "byte" | "bytes" => ("B", 0),
        "bit" | "bits" => ("bit", 0),
        "bps" => ("bps", 0),
        "C" | "celsius" | "Celsius" | "°C" | "℃" | "degC" | "deg C" | "° C" | "摄氏度" => {
            ("°C", 0)
        }
        "°F" | "℉" | "degF" | "deg F" | "° F" => ("°F", 0),
        "K" => ("", 3), // 可能是千也可能是开尔文：只标不乘，换前缀时按千处理
        "°K" => ("K", 0),
        "k" => ("", 3),
        "M" => ("", 6),
        "G" => ("", 9),
        "u" | "µ" | "μ" => ("", -6),
        "n" => ("", -9),
        "p" => ("", -12),
        "rpm" | "RPM" | "转" | "转/分" | "r" | "rev" | "圈" => ("rot", 0),
        "rps" | "RPS" => ("rps", 0),
        "rad" => ("rad", 0),
        "deg" | "degree" | "degrees" | "°" | "度" => ("deg", 0),
        "dps" | "DPS" => ("dps", 0),
        "%" | "percent" | "pct" | "％" | "%RH" | "%rh" | "%Rh" | "RH" | "％RH" => ("%", 0),
        "‰" => ("‰", 0),
        "dB" | "db" | "dBm" | "dBV" | "dBu" | "dBA" | "dBFS" | "dBi" | "dBuV" | "dBµV" | "dBμV" => {
            ("dB", 0)
        }
        "ppm" | "PPM" => ("ppm", 0),
        "ppb" | "PPB" => ("ppm", -3),
        "lx" | "lux" | "Lx" | "Lux" | "LUX" | "lm" | "cd" => ("light", 0),
        "元" => ("元", 0),
        "LSB" | "lsb" | "raw" | "Raw" | "RAW" | "adc" | "ADC" | "cnt" | "count" | "counts"
        | "cnts" | "tick" | "ticks" | "step" | "steps" | "pulse" | "pulses" | "pcs" | "px"
        | "个" | "次" | "步" | "件" | "帧" | "包" | "条" | "只" | "台" | "张" | "块" | "点" => {
            ("count", 0)
        }
        "升" => ("L", 0),
        "毫升" => ("L", -3),
        "千帕" => ("Pa", 3),
        "兆帕" => ("Pa", 6),
        "兆赫" => ("Hz", 6),
        "微米" => ("m", -6),
        "公里" | "千米" => ("m", 3),
        "毫克" => ("g", -3),
        "分贝" => ("dB", 0),
        "倍" => ("x", 0),
        "弧度" => ("rad", 0),
        "天" | "day" | "days" => ("day", 0),
        "Ah" | "AH" => ("Ah", 0),
        "Wh" | "WH" => ("Wh", 0),
        "VA" => ("VA", 0),
        "var" | "Var" | "VAR" => ("var", 0),
        "eV" => ("eV", 0),
        "Vpp" | "Vrms" | "Vdc" | "Vac" | "VDC" | "VAC" => ("V", 0),
        "Arms" | "App" => ("A", 0),
        "kph" | "kmh" => ("kph", 0),
        "mph" => ("mph", 0),
        "knot" | "knots" | "kt" | "kts" => ("knot", 0),
        "krpm" => ("rot", 3),
        "SPS" | "sps" => ("sps", 0),
        // 英制各自成一个量纲：不与公制互换。单独的 in 是介词，不收
        "inch" | "inches" => ("inch", 0),
        "ft" | "feet" => ("ft", 0),
        "lb" | "lbs" => ("lb", 0),
        "oz" => ("oz", 0),
        "bpm" | "BPM" => ("bpm", 0),
        "fps" | "FPS" => ("fps", 0),
        "cpm" | "CPM" => ("cpm", 0),
        "NTU" => ("NTU", 0),
        "SLPM" | "slm" => ("SLPM", 0),
        "sccm" | "SCCM" => ("SLPM", -3),
        "LPM" | "lpm" => ("LPM", 0),
        "cmH2O" => ("cmH2O", 0),
        "Sv" => ("Sv", 0),
        "Bq" => ("Bq", 0),
        "cps" | "CPS" => ("cps", 0),
        "GPM" | "gpm" => ("GPM", 0),
        "mol" => ("mol", 0),
        "%LEL" => ("%LEL", 0),
        "x" | "X" => ("x", 0),
        _ => return prefixed(s).or_else(|| lenient(s)),
    };
    Some(exact)
}

fn prefixed(s: &str) -> Option<(&'static str, i32)> {
    let prefix = s.chars().next()?;
    let body = &s[prefix.len_utf8()..];
    let exp = match prefix {
        'p' => -12,
        'n' => -9,
        'u' | 'µ' | 'μ' => -6,
        'm' => -3,
        'c' if matches!(body, "m" | "N") => -2,
        'd' if body == "m" => -1,
        'h' if body == "Pa" => 2,
        'k' | 'K' => 3,
        'M' => 6,
        'G' => 9,
        _ => return None,
    };
    let base = match body {
        "V" | "A" | "W" | "Ω" | "\u{2126}" | "ohm" | "Ohm" | "OHM" | "ohms" | "Ohms" | "Hz"
        | "HZ" | "hz" | "s" | "m" | "g" | "N" | "Nm" | "Pa" | "bar" | "F" | "H" | "J" | "T"
        | "L" | "l" | "B" | "bit" | "bits" | "bps" | "Ah" | "AH" | "Wh" | "WH" | "VA" | "var"
        | "eV" | "Vpp" | "Vrms" | "Arms" | "rad" | "deg" | "dps" | "°" | "°C" | "℃" | "LSB"
        | "SPS" | "sps" | "Sv" | "Bq" | "mol" => atom(body)?.0,
        "K" => "K",
        "G" => "G",
        _ => return None,
    };
    Some((base, exp))
}

/// 不分大小写的常见误写；只收没有歧义的（ma 不可能是兆安）
fn lenient(s: &str) -> Option<(&'static str, i32)> {
    if s.len() > 4 || !s.is_ascii() {
        return None;
    }
    Some(match s.to_ascii_lowercase().as_str() {
        "ma" => ("A", -3),
        "ua" => ("A", -6),
        "mv" => ("V", -3),
        "uv" => ("V", -6),
        "kv" => ("V", 3),
        "khz" => ("Hz", 3),
        "mhz" => ("Hz", 6),
        "ghz" => ("Hz", 9),
        "kw" => ("W", 3),
        "kpa" => ("Pa", 3),
        "hpa" => ("Pa", 2),
        "mpa" => ("Pa", 6),
        "uf" => ("F", -6),
        "nf" => ("F", -9),
        "pf" => ("F", -12),
        "uh" => ("H", -6),
        "mah" => ("Ah", -3),
        "mwh" => ("Wh", -3),
        "kwh" => ("Wh", 3),
        "ms" => ("s", -3),
        "us" => ("s", -6),
        "kg" => ("g", 3),
        "mm" => ("m", -3),
        "cm" => ("m", -2),
        "km" => ("m", 3),
        _ => return None,
    })
}

/// 从 `at` 起能构成单位的最长一串（不判断是否认识）
pub fn scan_unit_run(s: &str, at: usize) -> usize {
    let mut end = at;
    let mut prev = '\0';
    let mut chars = s[at..].char_indices().peekable();
    while let Some((off, c)) = chars.next() {
        let next = chars.peek().map(|(_, c)| *c);
        let ok = match c {
            'a'..='z' | 'A'..='Z' => true,
            '/' | '.' | '*' => {
                (prev.is_alphabetic() || is_unit_symbol(prev) || prev.is_ascii_digit())
                    && prev != '\0'
                    && next.is_some_and(|n| n.is_alphabetic() || is_unit_symbol(n))
            }
            '^' => next.is_some_and(|n| n.is_ascii_digit() || n == '-'),
            '-' => prev == '^',
            '0'..='9' => matches!(prev, '^' | '-' | 'm' | 's') || s[at..].starts_with("cmH2O"),
            _ => is_unit_symbol(c) || (!c.is_ascii() && c.is_alphabetic()),
        };
        if !ok {
            break;
        }
        end = at + off + c.len_utf8();
        prev = c;
    }
    end
}

/// 不算字母但会出现在单位里的符号
pub fn is_unit_symbol(c: char) -> bool {
    matches!(
        c,
        '%' | '％' | '‰' | '°' | '℃' | '℉' | '²' | '³' | '·' | '⋅' | 'µ' | '\u{2126}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn num(s: &str) -> Option<(f64, usize)> {
        scan_number(s.as_bytes(), 0).map(|n| (n.value, n.end))
    }

    #[test]
    fn number_spellings() {
        for (text, want, used) in [
            ("0", 0.0, 1),
            ("-15,", -15.0, 3),
            ("+0.80", 0.8, 5),
            (".5", 0.5, 2),
            ("-.05", -0.05, 4),
            ("1.", 1.0, 2),
            ("1.5e-03", 0.0015, 7),
            ("-2.5E+02", -250.0, 8),
            ("3e4", 30000.0, 3),
            ("0x1F", 31.0, 4),
            ("0X0010", 16.0, 6),
            ("0xFFFFFFFFFFFFFFFF", u64::MAX as f64, 18),
            ("0b101", 5.0, 5),
            ("\u{2212}3.5", -3.5, 6),
            ("5e", 5.0, 1), // 指数没有数字：e 不属于数值
            ("5V", 5.0, 1),
            ("inf", f64::INFINITY, 3),
            ("-INF", f64::NEG_INFINITY, 4),
            ("Infinity ", f64::INFINITY, 8),
            ("-1.#INF00", f64::NEG_INFINITY, 9),
        ] {
            assert_eq!(num(text), Some((want, used)), "{text}");
        }
        for text in ["nan", "-nan", "NaN", "nan(ind)", "ovf", "1.#IND", "1.#QNAN"] {
            let (v, used) = num(text).unwrap();
            assert!(v.is_nan() && used == text.len(), "{text}");
        }
        for text in ["", "-", ".", "abc", "nano", "info", "+-1", "e5"] {
            assert_eq!(num(text), None, "{text}");
        }
    }

    #[test]
    fn decimal_matches_std_rounding() {
        // 快速路径与回退路径都必须和标准库逐位一致
        for text in [
            "0.1",
            "0.25119019",
            "100.571289",
            "1627551892437.123",
            "9007199254740993",
            "123456789012345678901234567890",
            "1.7976931348623157e308",
            "4.9e-324",
            "1e400",
            "0.000000000000000000000000123456",
            "3.141592653589793238462643383279",
        ] {
            assert_eq!(num(text).unwrap().0, text.parse::<f64>().unwrap(), "{text}");
        }
    }

    #[test]
    fn opaque_runs_are_not_numbers() {
        for text in [
            "192.168.1.1",
            "192.168.1.10:8080",
            "10.0.0.0/24",
            "1.2.3",
            "5.1.2-rc1",
            "12:34:56",
            "9:05:00.123",
            "2024-05-12",
            "2024/5/2",
            "12/05/2024",
            "24:6F:28:AE:12:34",
            "AE:6F:28:AE:12:34",
            "00-11-22-33-44-55",
        ] {
            assert_eq!(scan_opaque(text.as_bytes(), 0), Some(text.len()), "{text}");
        }
        for text in [
            "1000:985:15",
            "10:20:30:40",
            "25.3",
            "25.3:26.1:27.1",
            "985/1000",
            "1000/10/15",
            "12:34",
            "1.5,2.5",
            "5",
        ] {
            assert_eq!(scan_opaque(text.as_bytes(), 0), None, "{text}");
        }
    }

    #[test]
    fn known_and_unknown_units() {
        for u in [
            "V",
            "mA",
            "kΩ",
            "k\u{2126}",
            "ohm",
            "kohm",
            "uohm",
            "KΩ",
            "K",
            "k",
            "M",
            "°C",
            "℃",
            "C",
            "degC",
            "%",
            "rpm",
            "krpm",
            "r/min",
            "rad/s",
            "deg/s",
            "°/s",
            "m/s",
            "m/s^2",
            "m/s2",
            "m/s²",
            "N.m",
            "N·m",
            "kg·m²",
            "uV/V",
            "LSB/g",
            "V/krpm",
            "Hz",
            "kHz",
            "MHz",
            "mhz",
            "ma",
            "us",
            "µs",
            "μF",
            "min",
            "mAh",
            "dBm",
            "hPa",
            "R",
            "KiB",
            "欧姆",
            "千欧",
            "度",
            "转/分",
            "%RH",
            "mm",
        ] {
            assert!(is_unit(u), "{u}");
        }
        for u in [
            "", "foo", "speed", "retries", "nd", "bites", "from", "Iq", "/s", "m/", "V/foo",
        ] {
            assert!(!is_unit(u), "{u}");
        }
    }

    #[test]
    fn conversion_is_same_dimension_only() {
        for (from, to, exp) in [
            ("A", "mA", 3),
            ("Ω", "kohm", -3),
            ("km/s", "m/s", 3),
            ("℃", "C", 0),
            ("KB", "B", 3),
            ("k", "Hz", 3),
            ("k", "kHz", 0),
            ("kΩ", "k", 0),
        ] {
            assert_eq!(
                conversion(from, to),
                Some(Factor::pow10(exp)),
                "{from}→{to}"
            );
        }
        for (from, to) in [("V", "A"), ("°C", "°F"), ("m/s", "m"), ("K", "℃")] {
            assert_eq!(conversion(from, to), None, "{from}→{to}");
        }
        assert_eq!(conversion("KiB", "B").unwrap().apply(1.5), 1536.0);
        assert_eq!(conversion("MiB", "KiB").unwrap().apply(2.0), 2048.0);
        assert_eq!(conversion("KiB/s", "B/s").unwrap().apply(1.0), 1024.0);
        assert_eq!(split_prefix("kΩ"), ("Ω", Factor::pow10(3)));
        assert_eq!(
            split_prefix("KiB"),
            (
                "B",
                Factor {
                    bin: 1,
                    ..Default::default()
                }
            )
        );
        assert_eq!(split_prefix("%"), ("%", Factor::default()));
        assert_eq!(apply_pow10(1.02, 3), 1020.0);
        assert_eq!(apply_pow10(980.0, -3), 0.98);
    }

    #[test]
    fn unit_run_extent() {
        for (text, want) in [
            ("m/s^2 ay", "m/s^2"),
            ("m/s2,", "m/s2"),
            ("V,", "V"),
            ("%)", "%"),
            ("N.m|", "N.m"),
            ("rpm.", "rpm"),
            ("kΩ  NTC", "kΩ"),
            ("5", ""),
            ("V/2", "V"),
        ] {
            assert_eq!(&text[..scan_unit_run(text, 0)], want, "{text}");
        }
    }
}
