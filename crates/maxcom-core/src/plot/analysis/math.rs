//! 有界的算术表达式。解析一次，逐点更新各自的差分和滑动窗口。
use std::collections::VecDeque;

pub(super) enum Expr {
    Number(f64),
    Channel(usize),
    Binary(u8, Box<Expr>, Box<Expr>),
    Abs(Box<Expr>),
    Sqrt(Box<Expr>),
    Diff(Box<Expr>, f64),
    Avg(Box<Expr>, usize, VecDeque<f64>, f64),
}

impl Expr {
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        if !text.is_ascii() || text.len() > 256 {
            return Err("formula");
        }
        let mut parser = Parser { rest: text };
        let result = parser.expression(0, 0).ok_or("formula")?;
        if parser.rest.trim().is_empty() {
            Ok(result)
        } else {
            Err("formula")
        }
    }

    pub(super) fn channels(&self, out: &mut Vec<usize>) {
        match self {
            Self::Number(_) => (),
            Self::Channel(i) => out.push(*i),
            Self::Binary(_, l, r) => {
                l.channels(out);
                r.channels(out);
            }
            Self::Abs(e) | Self::Sqrt(e) | Self::Diff(e, _) | Self::Avg(e, ..) => e.channels(out),
        }
    }

    pub(super) fn eval(&mut self, row: &[f64]) -> f64 {
        let value = match self {
            Self::Number(n) => *n,
            Self::Channel(i) => row.get(*i).copied().unwrap_or(f64::NAN),
            Self::Binary(op, l, r) => {
                let (l, r) = (l.eval(row), r.eval(row));
                match op {
                    b'+' => l + r,
                    b'-' => l - r,
                    b'*' => l * r,
                    _ => l / r,
                }
            }
            Self::Abs(e) => e.eval(row).abs(),
            Self::Sqrt(e) => e.eval(row).sqrt(),
            Self::Diff(e, prev) => {
                let v = e.eval(row);
                v - std::mem::replace(prev, v)
            }
            Self::Avg(e, len, q, sum) => {
                let v = e.eval(row);
                if !v.is_finite() {
                    q.clear();
                    *sum = 0.;
                    return f64::NAN;
                }
                if q.len() == *len {
                    *sum -= q.pop_front().unwrap();
                }
                *sum += v;
                q.push_back(v);
                *sum / q.len() as f64
            }
        };
        if value.is_finite() {
            value
        } else {
            f64::NAN
        }
    }
}

struct Parser<'a> {
    rest: &'a str,
}

impl<'a> Parser<'a> {
    fn eat(&mut self, ch: char) -> bool {
        if let Some(rest) = self.rest.trim_start().strip_prefix(ch) {
            self.rest = rest;
            true
        } else {
            false
        }
    }

    fn token(&mut self, test: impl Fn(char) -> bool) -> &'a str {
        let s = self.rest.trim_start();
        self.rest = s.trim_start_matches(test);
        &s[..s.len() - self.rest.len()]
    }

    fn expression(&mut self, min: u8, depth: usize) -> Option<Expr> {
        if depth > 24 {
            return None;
        }
        let mut e = if self.eat('(') {
            let expr = self.expression(0, depth + 1)?;
            if !self.eat(')') {
                return None;
            }
            expr
        } else if self.eat('-') {
            Expr::Binary(
                b'-',
                Box::new(Expr::Number(0.)),
                Box::new(self.expression(3, depth + 1)?),
            )
        } else {
            let name = self.token(|c| c.is_ascii_alphabetic()).to_ascii_lowercase();
            match name.as_str() {
                "" => {
                    let n = self
                        .token(|c| c.is_ascii_digit() || c == '.')
                        .parse::<f64>()
                        .ok()?;
                    if !n.is_finite() {
                        return None;
                    }
                    Expr::Number(n)
                }
                "ch" => {
                    let n = self.token(|c| c.is_ascii_digit()).parse::<usize>().ok()?;
                    Expr::Channel(n.checked_sub(1)?)
                }
                _ => {
                    if !self.eat('(') {
                        return None;
                    }
                    let e = Box::new(self.expression(0, depth + 1)?);
                    let func = match name.as_str() {
                        "abs" => Expr::Abs(e),
                        "sqrt" => Expr::Sqrt(e),
                        "diff" => Expr::Diff(e, f64::NAN),
                        "avg" if self.eat(',') => {
                            let n = self.token(|c| c.is_ascii_digit()).parse::<usize>().ok()?;
                            if !(1..=8192).contains(&n) {
                                return None;
                            }
                            Expr::Avg(e, n, VecDeque::new(), 0.)
                        }
                        _ => return None,
                    };
                    if !self.eat(')') {
                        return None;
                    }
                    func
                }
            }
        };
        loop {
            self.rest = self.rest.trim_start();
            let Some(&op) = self.rest.as_bytes().first() else {
                break;
            };
            let prec = match op {
                b'+' | b'-' => 1,
                b'*' | b'/' => 2,
                _ => break,
            };
            if prec < min {
                break;
            }
            self.rest = &self.rest[1..];
            e = Expr::Binary(
                op,
                Box::new(e),
                Box::new(self.expression(prec + 1, depth + 1)?),
            );
        }
        Some(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_is_bounded_and_respects_precedence() {
        let mut e = Expr::parse("-2.5 + abs(CH1) * sqrt(ch2) - 6 / (1+2)").unwrap();
        assert_eq!(e.eval(&[-2., 9.]), 1.5);
        for invalid in [
            "ch0",
            "avg(ch1,0)",
            "sqrt(",
            "1,2",
            "foo(1)",
            "a.b",
            "CH1 *",
            "1 2",
            "NaN",
            "π",
        ] {
            assert!(Expr::parse(invalid).is_err(), "{invalid}");
        }
        assert!(Expr::parse(&"(".repeat(300)).is_err());
        assert!(Expr::parse("ch2/0").unwrap().eval(&[1., 2.]).is_nan());
    }

    #[test]
    fn rolling_filter_and_difference_break_at_missing_values() {
        let mut e = Expr::parse("diff(avg(ch1, 2))").unwrap();
        assert!(e.eval(&[2.]).is_nan());
        assert_eq!(e.eval(&[4.]), 1.);
        assert_eq!(e.eval(&[10.]), 4.);
        assert!(e.eval(&[]).is_nan());
        assert!(e.eval(&[12.]).is_nan());
        assert_eq!(e.eval(&[16.]), 2.);
    }
}
