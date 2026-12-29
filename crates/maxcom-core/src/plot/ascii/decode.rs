//! 完整行解码、前缀定位与小数点归一化。

use super::{strip_log_prefix, Body, Cow};

/// 手选分隔符时，仅将整格的十进制小数逗号改成点。前后缀与所有字节偏移保持不变。
pub(super) fn point_decimals(text: &str, body: Body, delimiter: char) -> String {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    // 每个替换都恰好占一个字节。直接写入结果，避免逐格分配、收集和二次拼接。
    let mut result = String::with_capacity(text.len());
    result.push_str(&text[..body.start]);
    for field in text[body.start..body.end].split_inclusive(delimiter) {
        let cell = field.strip_suffix(delimiter).unwrap_or(field);
        if let Some((left, right)) = cell.split_once(',') {
            if digits(left.trim_start().trim_start_matches(['-', '+'])) && digits(right.trim_end())
            {
                result.push_str(left);
                result.push('.');
                result.push_str(&field[left.len() + 1..]);
                continue;
            }
        }
        result.push_str(field);
    }
    result.push_str(&text[body.end..]);
    result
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_fields_keep_the_original_coordinates() {
        for (input, want, delimiter) in [
            ("+1,3 ; -2,0;5,; ,6;;", "+1.3 ; -2.0;5,; ,6;;", ';'),
            ("1,2,3|rpm=2,0|3,4 V|10,5", "1,2,3|rpm=2,0|3,4 V|10.5", '|'),
            ("中文\t+3,14\t-0,25\t", "中文\t+3.14\t-0.25\t", '\t'),
            ("1 ,2;1, 2; 1,2 ", "1 ,2;1, 2; 1.2 ", ';'),
        ] {
            let head = "[01,02] ";
            let s = format!("{head}{input}\r\n");
            let body = Body {
                start: head.len(),
                end: head.len() + input.len(),
                ..Default::default()
            };
            let out = point_decimals(&s, body, delimiter);
            assert_eq!(out.len(), s.len());
            assert_eq!(out, format!("{head}{want}\r\n"));
        }
    }
}
