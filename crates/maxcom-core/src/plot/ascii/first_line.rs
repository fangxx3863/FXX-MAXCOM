//! 用后一行的形状判定接入时的首行是否残缺。

use super::Shape;

/// 接入时设备可能正打印到一行中间，收到的第一行只有后半截。单看它无从分辨，
/// 又不能一律丢掉（有的设备一次只发一行），所以先照常使用，等下一条数据行来印证：
/// 若它恰好像下一行的尾巴，就撤回。
#[derive(Default)]
pub(super) enum FirstLine {
    #[default]
    Armed,
    Seen(Vec<Part>),
    Done,
}

/// 一行的骨架：数值抹掉内容，连续的数值并成一串
#[derive(Debug, PartialEq)]
pub(super) enum Part {
    Char(char),
    Numbers(usize),
}

impl FirstLine {
    pub(super) fn is_armed(&self) -> bool {
        matches!(self, Self::Armed)
    }

    /// 送入一条数据行；返回上一条（首行）是否应当撤回
    pub(super) fn doubts(&mut self, text: &str, shape: Shape) -> bool {
        if matches!(self, Self::Done) {
            return false;
        }
        if matches!(shape, Shape::Rejected(_) | Shape::Header) {
            // 只有接入后的头一行可能残缺：它不是数据，后面的就都完整
            if self.is_armed() {
                *self = Self::Done;
            }
            return false;
        }
        let parts = outline(text);
        match std::mem::replace(self, Self::Done) {
            Self::Seen(first) => is_tail(&first, &parts),
            _ => {
                *self = Self::Seen(parts);
                false
            }
        }
    }
}

fn outline(text: &str) -> Vec<Part> {
    let b = text.as_bytes();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    let starts = |i: usize| match b.get(i) {
        Some(b'+' | b'-') => digit(i + 1) || (b.get(i + 1) == Some(&b'.') && digit(i + 2)),
        Some(b'.') => digit(i + 1),
        _ => digit(i),
    };
    let mut parts = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if starts(i) {
            i += 1;
            while digit(i) || b.get(i) == Some(&b'.') {
                i += 1;
            }
            if matches!(b.get(i), Some(b'e' | b'E')) && (digit(i + 1) || starts(i + 1)) {
                i += 2;
                while digit(i) {
                    i += 1;
                }
            }
            match parts.last_mut() {
                Some(Part::Numbers(n)) => *n += 1,
                _ => parts.push(Part::Numbers(1)),
            }
            let gap = b[i..]
                .iter()
                .take_while(|c| matches!(c, b' ' | b'\t' | b',' | b';' | b'|'))
                .count();
            if starts(i + gap) {
                // `39.8,,38.3`：空着的一格也占一列
                let cells = b[i..i + gap]
                    .iter()
                    .filter(|c| matches!(c, b',' | b';'))
                    .count();
                if let Some(Part::Numbers(n)) = parts.last_mut() {
                    *n += cells.saturating_sub(1);
                }
                i += gap;
            }
            continue;
        }
        let c = text[i..].chars().next().unwrap_or(' ');
        i += c.len_utf8();
        if !c.is_whitespace() {
            parts.push(Part::Char(c));
        }
    }
    parts
}

fn is_tail(first: &[Part], next: &[Part]) -> bool {
    if first == next {
        return false; // `| 1 | 2 |` 每行都以分隔符开头
    }
    let lead = |p: &[Part]| {
        p.iter()
            .take_while(|p| matches!(p, Part::Char(',' | ';' | '|' | ':' | '=')))
            .count()
    };
    let (first, next) = (&first[lead(first)..], &next[lead(next)..]);
    if first.is_empty() || first.len() > next.len() {
        return false;
    }
    let whole = first.len() == next.len();
    let next = &next[next.len() - first.len()..];
    let head = match (&first[0], &next[0]) {
        (Part::Numbers(a), Part::Numbers(b)) => a < b || (a == b && !whole),
        (a, b) => a == b && !whole,
    };
    // 后面各串的长度可以不同：数组本来就可能变长
    let alike =
        |(a, b): (&Part, &Part)| a == b || matches!((a, b), (Part::Numbers(_), Part::Numbers(_)));
    head && first[1..].iter().zip(&next[1..]).all(alike)
}
