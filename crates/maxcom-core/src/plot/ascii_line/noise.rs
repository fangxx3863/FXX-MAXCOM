//! 识别分割线、转储及非数据行。

/// 整行只有数字与冒号（`1000:985:15`）
pub(super) fn is_colon_row(b: &[u8]) -> bool {
    let clock = |c: &u8| c.is_ascii_digit() || matches!(c, b':' | b'.' | b'-' | b'+' | b' ');
    b.first().is_some_and(clock) && b.contains(&b':') && b.iter().all(clock)
}

/// 已知的非数据行：NMEA 语句、ESP32 ROM 引导信息（每次复位都会重复出现，两次确认挡不住）
pub(in crate::plot) fn is_noise(line: &str) -> bool {
    const BOOT: [&str; 11] = [
        "load:0x",
        "load 0x",
        "ho 0 tail ",
        "chksum 0x",
        "csum 0x",
        "rst:0x",
        "entry 0x",
        "configsip:",
        "clk_drv:",
        "ets ",
        "mode:DIO",
    ];
    let b = line.as_bytes();
    let nmea = b.len() > 7
        && matches!(b[0], b'$' | b'!' | b'G')
        && b.iter().take_while(|c| **c != b',').count() <= 7
        && b.iter()
            .skip(usize::from(b[0] != b'G'))
            .take(5)
            .all(u8::is_ascii_uppercase)
        && line.contains(',')
        && ["GP", "GN", "GL", "GA", "GB", "BD"]
            .iter()
            .any(|t| line.trim_start_matches(['$', '!']).starts_with(t));
    let boot = matches!(b.first(), Some(b'l' | b'h' | b'c' | b'r' | b'e' | b'm'))
        && BOOT.iter().any(|p| line.starts_with(p));
    nmea || boot || is_crash_dump(line)
}

/// 崩溃现场：双核各打一遍、反复重启时又重复出现，两次确认挡不住。
/// 寄存器要名字与「0x + 8 位」同时符合，`status=0x00000001` 是正常数据。
fn is_crash_dump(line: &str) -> bool {
    #[rustfmt::skip]
    const REGISTERS: [&str; 14] = [
        "PC", "PS", "LR", "SP", "PSR", "xPSR", "SAR", "EXCCAUSE", "EXCVADDR", "LBEG", "LEND",
        "LCOUNT", "MSP", "PSP",
    ];
    if !line.starts_with(|c: char| c.is_ascii_uppercase() || c == 'x') {
        return false;
    }
    if !line.contains("0x") {
        return ["Guru Meditation", "ELF file SHA256"]
            .iter()
            .any(|p| line.starts_with(p))
            || (line.starts_with("Core ") && line.contains("register dump"));
    }
    if line.starts_with("Backtrace:") {
        return true;
    }
    let mut rest = line;
    let mut found = false;
    while let Some((name, value)) = rest.split_once([':', '=']) {
        let name = name.trim();
        let general = name
            .strip_prefix(['A', 'R'])
            .is_some_and(|n| n.parse::<u8>().is_ok_and(|n| n <= 15));
        let hex = value.trim_start().strip_prefix("0x").unwrap_or("");
        let digits = hex.bytes().take_while(u8::is_ascii_hexdigit).count();
        if digits != 8 || !(general || REGISTERS.contains(&name)) {
            return false;
        }
        rest = hex[8..].trim_start_matches([' ', '\t', ',']);
        found = true;
    }
    found && rest.is_empty()
}

/// `01 03 00 0A 3C`、`RX: 01 03 00 0A 3C`：四个以上两位十六进制，且带前导 0 或字母；
/// 有标签时三个也算，但要有字母——`RTC: 12 05 09` 是数据
///
/// 返回转储之前的内容有多长：`ID=0x101 DLC=4 DATA=5A 3C 7F 1B` 前两个键照画，没有转储就是全长
pub(in crate::plot) fn hex_dump(line: &str) -> usize {
    let pairs = |s: &str| {
        let (mut n, mut zero, mut letter) = (0, false, false);
        let all = s.split_ascii_whitespace().all(|t| {
            let t = t.as_bytes();
            n += 1;
            zero |= t[0] == b'0';
            letter |= t.iter().any(u8::is_ascii_alphabetic);
            t.len() == 2 && t.iter().all(u8::is_ascii_hexdigit)
        });
        (if all { n } else { 0 }, zero, letter)
    };
    let b = line.as_bytes();
    if b.len() < 8 || !b[b.len() - 2..].iter().all(u8::is_ascii_hexdigit) || b[b.len() - 3] != b' '
    {
        return line.len(); // 绝大多数行到此为止
    }
    if is_can_dump(line) {
        return 0;
    }
    let label = line.rfind([':', '=']).map_or(0, |n| n + 1);
    let (n, zero, letter) = pairs(&line[label..]);
    if (n >= 4 && (zero || letter)) || (label > 0 && n == 3 && letter) {
        let key = line[..label].trim_end_matches([':', '=', ' ']);
        return key.rfind([' ', '\t', ',']).map_or(0, |n| n + 1);
    }
    line.len()
}

/// `can0  180   [8]  2A 41 22 …`、`ID=0x180 [8] 21 41 …`：帧号、长度、恰好这么多个字节。
/// `adc [4] 12 34 56 71` 是数据：帧号要带数字，前面还要有接口名或 0x
fn is_can_dump(line: &str) -> bool {
    let Some((head, rest)) = line.split_once(" [") else {
        return false;
    };
    let Some((len, bytes)) = rest.split_once(']') else {
        return false;
    };
    let mut words = head.split([' ', '=', ':']).filter(|w| !w.is_empty()).rev();
    let id = words.next().unwrap_or("");
    let hex = id.trim_start_matches("0x");
    (hex.len() < id.len() || words.next().is_some())
        && (2..=8).contains(&hex.len())
        && hex.bytes().all(|c| c.is_ascii_hexdigit())
        && hex.bytes().any(|c| c.is_ascii_digit())
        && len.trim().parse() == Ok(bytes.split_whitespace().count())
        && bytes
            .split_whitespace()
            .all(|w| w.len() == 2 && w.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// `-----|-----`、`+---+---+`、`=======`
pub(super) fn is_rule(text: &str) -> bool {
    let line = |c| {
        matches!(
            c,
            b'-' | b'=' | b'+' | b'|' | b'_' | b'*' | b':' | b' ' | b'\t'
        )
    };
    text.bytes().all(line) && text.contains(['-', '='])
}
