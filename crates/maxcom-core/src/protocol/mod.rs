//! 经典 CAN（0–8 字节）。只处理文本帧与信号，不拥有串口或文件句柄。
mod dbc;
pub use dbc::{Dbc, Reading};
use serde::Serialize;

/// 保留帧格式，扩展帧 00000123 与标准帧 123 可以共存。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    id: u32,
    extended: bool,
    data: Vec<u8>,
    remote: Option<u8>,
}

#[derive(Debug, Serialize)]
pub struct Decoded {
    pub id: String,
    pub data: String,
    pub dlc: u8,
    pub remote: bool,
    pub signals: Vec<Reading>,
}

fn hex(s: &str) -> Option<u32> {
    (!s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .then(|| u32::from_str_radix(s, 16).ok())?
}

fn dlc(s: &str) -> Option<u8> {
    match s.as_bytes() {
        [n @ b'0'..=b'8'] => Some(n - b'0'),
        _ => None,
    }
}

impl Frame {
    pub fn new(id: &str, extended: bool, data: &str, remote: Option<u8>) -> Option<Self> {
        let id = id.trim();
        let id = id
            .strip_prefix("0x")
            .or_else(|| id.strip_prefix("0X"))
            .unwrap_or(id);
        Self::from_digits(id, extended, data, remote)
    }

    // 只有界面输入和文本适配器接受一次 0x 前缀。SLCAN 的定宽字段只能含十六进制数字。
    fn from_digits(id: &str, extended: bool, data: &str, remote: Option<u8>) -> Option<Self> {
        if id.len() > 8 {
            return None;
        }
        let id = hex(id)?;
        let max_id = if extended { 0x1fff_ffff } else { 0x7ff };
        if id > max_id || remote.is_some_and(|n| n > 8) {
            return None;
        }
        let mut bytes = Vec::with_capacity(8);
        for group in data.split_ascii_whitespace() {
            if remote.is_some()
                || !group.is_ascii()
                || !group.len().is_multiple_of(2)
                || group.len() / 2 > 8 - bytes.len()
            {
                return None;
            }
            for i in (0..group.len()).step_by(2) {
                bytes.push(hex(&group[i..i + 2])? as u8);
            }
        }
        Some(Self {
            id,
            extended,
            data: bytes,
            remote,
        })
    }

    /// Lawicel t/T/r/R，可带 4 位时间戳。文本格式支持 candump、cansend 与 ID: XX XX。
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        if !line.is_ascii() {
            return None;
        }
        if matches!(line.as_bytes().first(), Some(b't' | b'T' | b'r' | b'R')) {
            let kind = line.as_bytes()[0];
            let extended = kind.is_ascii_uppercase();
            let end = if extended { 9 } else { 4 };
            let id = line.get(1..end)?;
            let len = dlc(line.get(end..=end)?)?;
            let remote = kind.eq_ignore_ascii_case(&b'r');
            let payload = &line[end + 1..];
            let size = if remote { 0 } else { 2 * len as usize };
            let data = payload.get(..size)?;
            let timestamp = &payload[size..];
            if (!timestamp.is_empty() && (timestamp.len() != 4 || hex(timestamp).is_none()))
                || !data.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return None;
            }
            return Self::from_digits(id, extended, data, remote.then_some(len));
        }

        let mut words = line.split_ascii_whitespace().peekable();
        if words.peek()?.starts_with('(') && words.peek()?.ends_with(')') {
            words.next();
        }
        // candump 可带接口名前缀（can0 / vcan0 / slcan0）。
        let interface = words
            .peek()?
            .trim_end_matches(|ch: char| ch.is_ascii_digit());
        if ["can", "vcan", "slcan"]
            .iter()
            .any(|p| interface.eq_ignore_ascii_case(p))
        {
            words.next();
        }
        let token = words.next()?;
        let (id, packed) = token.split_once('#').map_or(
            (token.strip_suffix(':').unwrap_or(token), None),
            |(id, body)| (id, Some(body)),
        );
        let id = id
            .strip_prefix("0x")
            .or_else(|| id.strip_prefix("0X"))
            .unwrap_or(id);
        if id.len() > 8 {
            return None;
        }
        let extended = id.len() > 3 || hex(id)? > 0x7ff;
        if let Some(packed) = packed {
            if words.next().is_some() {
                return None;
            }
            if let Some(n) = packed.strip_prefix('R') {
                let len = if n.is_empty() { 0 } else { dlc(n)? };
                return Self::from_digits(id, extended, "", Some(len));
            }
            return Self::from_digits(id, extended, packed, None);
        }
        let declared = if words.peek()?.starts_with('[') {
            Some(dlc(words.next()?.strip_prefix('[')?.strip_suffix(']')?)?)
        } else {
            None
        };
        let body = words.collect::<Vec<_>>().join(" ");
        if body.eq_ignore_ascii_case("remote request") {
            return Self::from_digits(id, extended, "", Some(declared?));
        }
        let frame = Self::from_digits(id, extended, &body, None)?;
        if declared.is_some_and(|n| n != frame.dlc()) {
            return None;
        }
        Some(frame)
    }

    fn dlc(&self) -> u8 {
        self.remote.unwrap_or(self.data.len() as u8)
    }
    fn identifier(&self) -> String {
        format!(
            "{:0width$X}",
            self.id,
            width = if self.extended { 8 } else { 3 }
        )
    }
    fn payload(&self) -> String {
        self.data.iter().map(|b| format!("{b:02X}")).collect()
    }

    /// 不含行结束符。调用方分别为 SLCAN / 文本添加 CR / LF。
    pub fn encode(&self, slcan: bool) -> String {
        let id = self.identifier();
        if slcan {
            let kind = match (self.extended, self.remote.is_some()) {
                (false, false) => 't',
                (true, false) => 'T',
                (false, true) => 'r',
                (true, true) => 'R',
            };
            format!("{kind}{id}{}{}", self.dlc(), self.payload())
        } else if let Some(n) = self.remote {
            format!("{id}#R{n}")
        } else {
            format!("{id}#{}", self.payload())
        }
    }

    pub fn decode(&self, dbc: Option<&Dbc>) -> Decoded {
        Decoded {
            id: self.identifier(),
            data: self.payload(),
            dlc: self.dlc(),
            remote: self.remote.is_some(),
            signals: dbc.map_or_else(Vec::new, |db| db.read(self)),
        }
    }
}

#[cfg(test)]
mod tests;
