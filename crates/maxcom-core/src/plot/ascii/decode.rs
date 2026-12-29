//! 完整行解码、前缀定位与小数点归一化。

use super::{strip_log_prefix, Body, Cow};

/// `23,5;41,2`：手选了别的分隔符，单元格里的逗号是小数点。只改整格是「数字,数字」的
pub(super) fn point_decimals(text: &str, body: Body, delimiter: char) -> String {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    let cells = text[body.start..body.end].split(delimiter).map(|cell| {
        let number = cell.trim().trim_start_matches(['-', '+']);
        match number.split_once(',') {
            Some((a, b)) if digits(a) && digits(b) => cell.replace(',', "."),
            _ => cell.to_string(),
        }
    });
    let cells: Vec<String> = cells.collect();
    let (head, tail) = (&text[..body.start], &text[body.end..]);
    format!("{head}{}{tail}", cells.join(&delimiter.to_string()))
}

/// 过滤前缀的位置：行首，或紧跟在日志前缀之后（`I (12) TAG: $PID …`）
pub(super) fn find_prefix(text: &str, prefix: &str) -> Option<usize> {
    let at = text.find(prefix)?;
    let head = &text[..at];
    if head.trim().is_empty() {
        return Some(at);
    }
    // 日志前缀要看后文才能认定，而 `$` 之类的过滤前缀不像正文，换成一个普通字段来判断
    let probe = format!("{head}x=1");
    (strip_log_prefix(&probe, 0).start == at).then_some(at)
}

/// 输入框里打的 `\t` 按制表符理解；其余去掉两侧空白，全是空白则为空格
pub(super) fn normalize_delimiter(d: &str) -> String {
    if d.is_empty() {
        return String::new();
    }
    match d.trim() {
        "\\t" => "\t".into(),
        "" if d.contains('\t') => "\t".into(),
        "" => " ".into(),
        t => t.to_string(),
    }
}

/// 按整行解码：UTF-8 → GBK → 有损。
/// 高位字节全都落单时是 Latin-1（`25\xB0C`）：GBK 会把度号和后面的 C 吃成一个汉字。
pub(super) fn decode_line(raw: &[u8]) -> Cow<'_, str> {
    let text = match std::str::from_utf8(raw) {
        Ok(s) => Cow::Borrowed(s),
        Err(_) => {
            let isolated = !raw.windows(2).any(|w| w[0] >= 0x80 && w[1] >= 0x80);
            if isolated {
                Cow::Owned(raw.iter().map(|b| char::from(*b)).collect())
            } else {
                match encoding_rs::GBK.decode_without_bom_handling_and_without_replacement(raw) {
                    Some(s) => Cow::Owned(s.into_owned()),
                    None => Cow::Owned(String::from_utf8_lossy(raw).into_owned()),
                }
            }
        }
    };
    if raw.contains(&0x1B) {
        Cow::Owned(crate::ansistrip::strip_ansi_spaced(&text))
    } else {
        text
    }
}
