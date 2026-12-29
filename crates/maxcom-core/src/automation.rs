//! 自动化纯逻辑。外层提供单调毫秒与 RX 字节，这里不持有会话、文件或定时器。
use regex::bytes::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};

const MAX_PATTERN: usize = 2048;
const HISTORY: usize = 16 * 1024;
const MAX_TIME: u64 = 3_600_000;

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Text,
    Regex,
    Hex,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Text,
    Hex,
    Increment,
    Capture,
    Alert,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub enabled: bool,
    pub mode: Mode,
    pub pattern: String,
    pub cooldown_ms: u64,
    pub action: Action,
    pub value: String,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Hex,
    Wait,
    Delay,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub kind: Kind,
    pub mode: Mode,
    pub value: String,
    pub ms: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub rules: Vec<Rule>,
    pub steps: Vec<Step>,
    pub repeat: u32,
}

fn hex_digits(input: &str) -> Result<String, String> {
    let digits: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.is_empty()
        || !digits.len().is_multiple_of(2)
        || !digits.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("HEX 需要成对的十六进制数字".into());
    }
    Ok(digits)
}

fn validate_value(value: &str, hex: bool) -> Result<(), String> {
    if value.is_empty() || value.len() > 16384 {
        return Err("动作内容需为 1 至 16384 字节".into());
    }
    if hex {
        hex_digits(value)?;
    }
    Ok(())
}

#[derive(Debug)]
struct Matcher {
    regex: Regex,
    tail: Vec<u8>,
    shifted: bool,
}

impl Matcher {
    fn new(mode: Mode, pattern: &str) -> Result<Self, String> {
        if pattern.is_empty() || pattern.len() > MAX_PATTERN {
            return Err(format!("匹配式需为 1 至 {MAX_PATTERN} 字节"));
        }
        let source = match mode {
            Mode::Text => regex::escape(pattern),
            Mode::Regex => pattern.to_owned(),
            Mode::Hex => {
                let digits = hex_digits(pattern)?;
                let mut s = String::from("(?-u:");
                for index in (0..digits.len()).step_by(2) {
                    s.push_str(r"\x");
                    s.push_str(&digits[index..index + 2]);
                }
                s.push(')');
                s
            }
        };
        let regex = RegexBuilder::new(&source)
            .size_limit(512 * 1024)
            .build()
            .map_err(|e| e.to_string())?;
        if regex.is_match(b"") {
            return Err("匹配式不能匹配空串".into());
        }
        Ok(Self {
            regex,
            tail: Vec::new(),
            shifted: false,
        })
    }

    fn reset(&mut self) {
        self.tail.clear();
        self.shifted = false;
    }

    // 以接收批为单位触发。同一批只动作一次，避免积压的多行回复引发应答风暴。
    fn feed(&mut self, rx: &[u8]) -> bool {
        if rx.is_empty() {
            return false;
        }
        self.tail.extend_from_slice(rx);
        if self
            .regex
            .find_at(&self.tail, usize::from(self.shifted))
            .is_some()
        {
            self.reset();
            return true;
        }
        if self.tail.len() > HISTORY * 2 {
            self.tail.drain(..self.tail.len() - HISTORY - 1);
            self.shifted = true;
        }
        false
    }
}

#[derive(Debug)]
struct Trigger {
    index: usize,
    rule: Rule,
    matcher: Matcher,
    next: u64,
}

pub struct Rules(Vec<Trigger>);

impl Rules {
    pub fn new(rules: Vec<Rule>) -> Result<Self, String> {
        if rules.len() > 32 {
            return Err("最多 32 条触发规则".into());
        }
        let mut active = Vec::new();
        for (index, rule) in rules
            .into_iter()
            .enumerate()
            .filter(|(_, rule)| rule.enabled)
        {
            let matcher = Matcher::new(rule.mode, &rule.pattern)
                .map_err(|e| format!("规则 {}: {e}", index + 1))?;
            if !(50..=MAX_TIME).contains(&rule.cooldown_ms) {
                return Err(format!(
                    "规则 {} 的冷却时间应为 50 至 {MAX_TIME} ms",
                    index + 1
                ));
            }
            match rule.action {
                Action::Capture if !rule.value.is_empty() => {
                    return Err("抓包目录仅在启动时选择".into())
                }
                Action::Capture => {}
                Action::Increment if rule.value.trim().is_empty() || rule.value.len() > 64 => {
                    return Err("变量名需为 1 至 64 字节".into())
                }
                _ => validate_value(&rule.value, rule.action == Action::Hex)?,
            }
            active.push(Trigger {
                index,
                rule,
                matcher,
                next: 0,
            });
        }
        Ok(Self(active))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn feed<'a>(
        &'a mut self,
        now: u64,
        rx: &'a [u8],
    ) -> impl Iterator<Item = (usize, &'a Rule)> {
        self.0.iter_mut().filter_map(move |tr| {
            // 冷却时仍消费匹配，结束后不能补发过期应答。
            if tr.matcher.feed(rx) && now >= tr.next {
                tr.next = now.saturating_add(tr.rule.cooldown_ms);
                Some((tr.index, &tr.rule))
            } else {
                None
            }
        })
    }
}

struct Prepared {
    step: Step,
    matcher: Option<Matcher>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct StepResult {
    pub round: u32,
    pub index: usize,
    pub elapsed_ms: u64,
    pub pass: bool,
}

pub struct Sequence {
    steps: Vec<Prepared>,
    repeat: u32,
    round: u32,
    index: usize,
    started: Option<u64>,
    finished: bool,
}

impl Sequence {
    pub fn new(steps: Vec<Step>, repeat: u32) -> Result<Self, String> {
        if steps.is_empty()
            || steps.len() > 128
            || !(1..=10000).contains(&repeat)
            || steps.len() * repeat as usize > 100_000
        {
            return Err("序列需要 1 至 128 步，循环 1 至 10000 次，合计最多 100000 步".into());
        }
        let mut prepared = Vec::new();
        for (index, step) in steps.into_iter().enumerate() {
            let matcher = match step.kind {
                Kind::Text | Kind::Hex => {
                    validate_value(&step.value, step.kind == Kind::Hex)?;
                    None
                }
                Kind::Delay | Kind::Wait => {
                    if !(1..=MAX_TIME).contains(&step.ms) {
                        return Err(format!("步骤 {} 的时长应为 1 至 {MAX_TIME} ms", index + 1));
                    }
                    if step.kind == Kind::Wait {
                        Some(
                            Matcher::new(step.mode, &step.value)
                                .map_err(|e| format!("步骤 {}: {e}", index + 1))?,
                        )
                    } else {
                        None
                    }
                }
            };
            prepared.push(Prepared { step, matcher });
        }
        Ok(Self {
            steps: prepared,
            repeat,
            round: 1,
            index: 0,
            started: None,
            finished: false,
        })
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// 应答等待在发完后立即开始，短延时也不必消耗完整的 10 ms 轮询周期。
    pub fn next_poll_ms(&self, now: u64) -> u64 {
        if self.finished {
            return 0;
        }
        let step = &self.steps[self.index].step;
        match (self.started, step.kind) {
            (None, Kind::Wait | Kind::Delay) => 0,
            (Some(start), Kind::Wait | Kind::Delay) => {
                step.ms.saturating_sub(now.saturating_sub(start)).min(10)
            }
            _ => 10,
        }
    }

    /// 每步仅返回一次。先发出开始事件，发送完成后由调用方立即 poll。
    pub fn begin(&mut self, now: u64) -> Option<(u32, usize, &Step)> {
        if self.finished || self.started.is_some() {
            return None;
        }
        self.started = Some(now);
        let current = &mut self.steps[self.index];
        if let Some(m) = &mut current.matcher {
            m.reset()
        }
        Some((self.round, self.index, &current.step))
    }

    pub fn poll(&mut self, now: u64, rx: &[u8]) -> Option<StepResult> {
        let elapsed = now.saturating_sub(self.started?);
        let current = &mut self.steps[self.index];
        let pass = match current.step.kind {
            Kind::Text | Kind::Hex => true,
            Kind::Delay if elapsed < current.step.ms => return None,
            Kind::Delay => true,
            Kind::Wait => {
                if elapsed <= current.step.ms && current.matcher.as_mut()?.feed(rx) {
                    true
                } else if elapsed >= current.step.ms {
                    false
                } else {
                    return None;
                }
            }
        };
        self.complete(now, pass)
    }

    pub fn fail(&mut self, now: u64) -> Option<StepResult> {
        self.complete(now, false)
    }

    fn complete(&mut self, now: u64, pass: bool) -> Option<StepResult> {
        let result = StepResult {
            round: self.round,
            index: self.index,
            elapsed_ms: now.saturating_sub(self.started.take()?),
            pass,
        };
        self.index += 1;
        if self.index == self.steps.len() {
            self.index = 0;
            self.round += 1;
        }
        self.finished = !pass || self.round > self.repeat;
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(mode: Mode, pattern: &str) -> Rule {
        Rule {
            enabled: true,
            mode,
            pattern: pattern.into(),
            cooldown_ms: 100,
            action: Action::Alert,
            value: "alert".into(),
        }
    }

    #[test]
    fn triggers_cross_rx_chunks_and_suppress_repeats() {
        let mut disabled = rule(Mode::Text, "A");
        disabled.enabled = false;
        let mut rules = Rules::new(vec![
            rule(Mode::Text, "A."),
            rule(Mode::Regex, "A[0-9]+!"),
            rule(Mode::Hex, "00 FF"),
            disabled,
        ])
        .unwrap();
        let mut matches = |time, data: &[u8]| {
            rules
                .feed(time, data)
                .map(|(index, _)| index)
                .collect::<Vec<_>>()
        };
        assert!(matches(0, b"A").is_empty());
        assert_eq!(matches(1, b"12!\0"), [1]);
        assert_eq!(matches(2, b"\xffA.A.A."), [0, 2]);
        assert!(matches(101, b"A.").is_empty());
        assert!(matches(102, b".").is_empty());
        assert_eq!(matches(103, b"A."), [0]);
    }

    fn step(kind: Kind) -> Step {
        Step {
            kind,
            mode: Mode::Text,
            value: "OK".into(),
            ms: 10,
        }
    }

    #[test]
    fn sequence_passes_twice_and_resets_each_step() {
        let mut seq = Sequence::new(
            vec![step(Kind::Text), step(Kind::Wait), step(Kind::Delay)],
            2,
        )
        .unwrap();
        for round in 1..=2 {
            assert_eq!(seq.begin(0).unwrap().0, round);
            assert!(seq.begin(1).is_none());
            assert!(seq.poll(1, b"").unwrap().pass);
            assert_eq!(seq.begin(2).unwrap().1, 1);
            assert!(seq.poll(5, b"O").is_none());
            assert_eq!(
                seq.poll(8, b"K").unwrap(),
                StepResult {
                    round,
                    index: 1,
                    elapsed_ms: 6,
                    pass: true
                }
            );
            seq.begin(9).unwrap();
            assert!(seq.poll(18, b"").is_none());
            assert!(seq.poll(19, b"").unwrap().pass);
        }
        assert!(seq.finished());
        assert!(seq.begin(21).is_none());
    }

    #[test]
    fn late_response_or_send_error_stops_all_remaining_rounds() {
        let mut seq = Sequence::new(vec![step(Kind::Wait), step(Kind::Text)], 10).unwrap();
        seq.begin(20).unwrap();
        assert!(!seq.poll(31, b"OK").unwrap().pass);
        assert!(seq.finished());
        let mut seq = Sequence::new(vec![step(Kind::Text)], 3).unwrap();
        seq.begin(30).unwrap();
        assert!(!seq.fail(31).unwrap().pass);
        assert!(seq.finished());
    }

    #[test]
    fn invalid_rules_and_sequences_fail_before_any_command() {
        for bad in [
            rule(Mode::Regex, "["),
            rule(Mode::Regex, ".*"),
            rule(Mode::Hex, "ff0"),
            rule(Mode::Text, ""),
        ] {
            assert!(Rules::new(vec![bad]).is_err());
        }
        assert!(Sequence::new(vec![step(Kind::Hex)], 1).is_err());
        assert!(Sequence::new(vec![step(Kind::Wait)], 0).is_err());
        assert!(Sequence::new(vec![step(Kind::Text); 128], 10000).is_err());
    }
}
