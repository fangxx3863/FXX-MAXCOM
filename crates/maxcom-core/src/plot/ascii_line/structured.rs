//! Teleplot 与单行 JSON 解析。

use super::{
    is_condition, is_missing_word, scan_number, skip_space, trim_span, Body, Field, LineParser,
    Reason, Shape, Span, TagKind,
};

impl LineParser {
    // ── Teleplot ──

    /// `>name:value§unit|flags`、`>name:ts:v;ts:v`。不完全符合就返回 false 走通用语法。
    pub(super) fn teleplot(&mut self, text: &str, body: Body, scope: Span) -> bool {
        let start = body.start + 1;
        let line = &text[start..body.end];
        let Some(colon) = line.find(':') else {
            return false;
        };
        let name = trim_span(text, Span::new(start, start + colon));
        if !name.of(text).chars().any(char::is_alphabetic)
            || name.of(text).contains([',', '=', ';'])
        {
            return false;
        }
        let mut from = start + colon + 1;
        let mut end = body.end;
        if let Some(bar) = text[from..end].rfind('|') {
            let flags = &text[from + bar + 1..end];
            if flags.contains(['t', 'x']) {
                return true; // 文本遥测 / XY：没有可画的时间序列
            }
            end = from + bar;
        }
        let mut unit = Span::default();
        if let Some(mark) = text[from..end].find('§') {
            unit = trim_span(text, Span::new(from + mark + '§'.len_utf8(), end));
            end = from + mark;
        }
        while from <= end {
            let stop = text[from..end].find(';').map_or(end, |n| from + n);
            // 只取最后一个冒号之后，前面必须是设备时间戳：
            // `>pitch:13.5,roll:-3.2` 是 Serial Plotter 的多变量写法
            let colon = text[from..stop].rfind(':');
            let stamp = colon.map_or("0", |n| text[from..from + n].trim());
            if !stamp.bytes().all(|c| c.is_ascii_digit() || c == b'.') {
                self.fields.clear();
                return false;
            }
            let at = colon.map_or(from, |n| from + n + 1);
            let value = trim_span(text, Span::new(at, stop));
            if value.is_empty() && stop == end && !self.fields.is_empty() {
                break;
            }
            let hit = scan_number(text.as_bytes(), value.start as usize)
                .filter(|n| n.end == value.end as usize);
            let Some(n) = hit.filter(|_| self.fields.len() < self.limit()) else {
                self.fields.clear();
                return false;
            };
            self.fields.push(Field {
                scope,
                name,
                value: n.value,
                unit,
                ..Field::blank().present()
            });
            from = stop + 1;
        }
        !self.fields.is_empty()
    }

    // ── 单行 JSON ──

    /// `at`：左花括号的位置；它前面的词（`RX {…}`、`imu: {…}`）是组名或标签
    pub(super) fn json(&mut self, text: &str, at: usize, body: Body, mut scope: Span) -> Shape {
        let lead = text[body.start..at].trim_end();
        let name = lead.trim_end_matches([':', '=']).trim_end();
        let name_span = Span::new(body.start, body.start + name.len());
        if is_condition(name) {
            // `RUN {…}`、`RUN: {…}`
        } else if name.len() < lead.len() {
            scope = scope.or(name_span);
        } else if !name.is_empty() {
            scope = self.settle(text, scope, name_span, TagKind::Word);
        }
        let line = &text[at..body.end];
        let mut walker = Json {
            b: line.as_bytes(),
            text: line,
            pos: 0,
            path: scope.of(text).to_string(),
            arena: std::mem::take(&mut self.arena),
            fields: std::mem::take(&mut self.fields),
            gaps: std::mem::take(&mut self.gaps),
            max: self.limit(),
        };
        let mut result = walker.object(0);
        while result.is_ok() && walker.peek() == b'{' {
            result = walker.object(0); // 几个对象连着打在一行
        }
        self.arena = walker.arena;
        self.fields = walker.fields;
        self.gaps = walker.gaps;
        match result {
            Ok(()) if !self.fields.is_empty() || !self.gaps.is_empty() => {
                self.immediate = self.fields.len() >= 2;
                Shape::Keyed
            }
            Ok(()) => Shape::Rejected(Reason::NoNumber),
            Err(reason) => {
                self.fields.clear();
                self.gaps.clear();
                Shape::Rejected(reason)
            }
        }
    }
}

/// 单行 JSON 的左花括号位置；前面最多带一个短标签（`RX {"a":1}`）
pub(in crate::plot) fn json_start(line: &str) -> Option<usize> {
    let at = line.find('{')?;
    let opens = line[at + 1..].trim_start().starts_with(['"', '\'']);
    let lead = &line[..at];
    (opens && at <= 32 && !lead.contains([',', ';', '"', '[', '('])).then_some(at)
}

/// 单行 JSON 展平：`{"imu":{"ax":1},"adc":[1,2]}` → imu.ax、adc[0]、adc[1]。
/// 也接受 Python dict 的单引号与 True / None。截断的对象整行拒绝——最后一个数可能只剩半截。
struct Json<'a> {
    b: &'a [u8],
    text: &'a str,
    pos: usize,
    path: String,
    arena: String,
    fields: Vec<Field>,
    gaps: Vec<(Field, bool)>,
    max: usize,
}

type JsonResult = Result<(), Reason>;

impl Json<'_> {
    fn peek(&mut self) -> u8 {
        self.pos = skip_space(self.b, self.pos);
        self.b.get(self.pos).copied().unwrap_or(0)
    }

    fn string(&mut self) -> Result<Span, Reason> {
        let quote = self.peek();
        if !matches!(quote, b'"' | b'\'') {
            return Err(Reason::Malformed);
        }
        let start = self.pos + 1;
        let mut i = start;
        while let Some(&c) = self.b.get(i) {
            match c {
                b'\\' => i += 2,
                c if c == quote => {
                    self.pos = i + 1;
                    return Ok(Span::new(start, i));
                }
                _ => i += 1,
            }
        }
        Err(Reason::Malformed)
    }

    fn object(&mut self, depth: usize) -> JsonResult {
        self.pos = skip_space(self.b, self.pos) + 1;
        if self.peek() == b'}' {
            self.pos += 1;
            return Ok(());
        }
        loop {
            let key = self.string()?;
            if self.peek() != b':' {
                return Err(Reason::Malformed);
            }
            self.pos += 1;
            let keep = self.path.len();
            if keep > 0 {
                self.path.push('.');
            }
            self.path.push_str(key.of(self.text));
            self.value(depth, None)?;
            self.path.truncate(keep);
            if self.end_of(b'}')? {
                return Ok(());
            }
        }
    }

    /// 吃掉逗号或结束符；是结束符返回 true
    fn end_of(&mut self, close: u8) -> Result<bool, Reason> {
        let c = self.peek();
        self.pos += 1;
        if c == close {
            return Ok(true);
        }
        if c != b',' {
            return Err(Reason::Malformed);
        }
        if self.peek() == close {
            self.pos += 1;
            return Ok(true);
        }
        Ok(false)
    }

    fn array(&mut self, depth: usize) -> JsonResult {
        self.pos += 1;
        if self.peek() == b']' {
            self.pos += 1;
            return Ok(());
        }
        let name = self.name();
        for index in 0.. {
            if matches!(self.peek(), b'{' | b'[') {
                let keep = self.path.len();
                self.path.push_str(&format!("[{index}]"));
                self.value(depth, None)?;
                self.path.truncate(keep);
            } else {
                self.value(depth, Some((name, index)))?;
            }
            if self.end_of(b']')? {
                break;
            }
        }
        Ok(())
    }

    /// 把当前路径写进 arena
    fn name(&mut self) -> Span {
        let start = self.arena.len();
        self.arena.push_str(&self.path);
        Span::new(start, self.arena.len())
    }

    fn value(&mut self, depth: usize, slot: Option<(Span, usize)>) -> JsonResult {
        if depth >= 8 {
            return Err(Reason::Malformed);
        }
        match self.peek() {
            b'{' => return self.object(depth + 1),
            b'[' => return self.array(depth + 1),
            b'"' | b'\'' => {
                let word = self.string()?;
                // `"temp":"N/A"`：已知通道的断点
                if word.is_empty() || is_missing_word(word.of(self.text)) {
                    let (name, sub) = slot.unwrap_or_else(|| (self.name(), 0));
                    let gap = Field {
                        name,
                        sub: sub as u16,
                        ..Field::blank()
                    };
                    self.gaps.push((gap, slot.is_none()));
                    return Ok(());
                }
                // 有的库把数值也打成字符串：`"temp":"25.3"`；`"007"` 是编号
                let text = word.of(self.text);
                let digits = text.trim_start_matches(['-', '+']);
                let id = digits.len() > 1 && digits.starts_with('0') && !digits.starts_with("0.");
                match scan_number(text.as_bytes(), 0) {
                    Some(n) if n.end == text.len() && !id => return self.emit(n.value, slot),
                    _ => return Ok(()),
                }
            }
            _ => {}
        }
        let word = self.b[self.pos..]
            .iter()
            .take_while(|c| c.is_ascii_alphabetic())
            .count();
        let value = match &self.b[self.pos..self.pos + word] {
            b"true" | b"false" | b"True" | b"False" => {
                self.pos += word;
                return Ok(());
            }
            b"null" | b"None" => {
                self.pos += word;
                f64::NAN
            }
            _ => {
                let n = scan_number(self.b, self.pos).ok_or(Reason::Malformed)?;
                self.pos = n.end;
                n.value
            }
        };
        self.emit(value, slot)
    }

    fn emit(&mut self, value: f64, slot: Option<(Span, usize)>) -> JsonResult {
        if self.fields.len() >= self.max {
            return Err(Reason::TooManyValues);
        }
        let (name, sub) = match slot {
            Some(s) => s,
            None => (self.name(), 0),
        };
        self.fields.push(Field {
            name,
            sub: sub as u16,
            value,
            ..Field::blank().present()
        });
        Ok(())
    }
}
