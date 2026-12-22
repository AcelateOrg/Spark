//! Numbers as people type them: `2*5`, `10/3`, `(1+2)*4`, and changes of the current value: `+=5`, `*=2`.

/// What was typed into a number field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Typed {
    Set(f64),
    /// `+`, `-`, `*` or `/` with the operand, for every selected object on its own value.
    Change(char, f64),
}

pub(super) fn change(op: char, old: f64, by: f64) -> f64 {
    match op {
        '+' => old + by,
        '-' => old - by,
        '*' => old * by,
        _ => old / by,
    }
}

struct Reader<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    depth: u8,
}

impl Reader<'_> {
    fn next(&mut self) -> Option<char> {
        while self.rest.next_if(|c| c.is_whitespace()).is_some() {}
        self.rest.peek().copied()
    }

    fn take(&mut self, c: char) -> bool {
        let hit = self.next() == Some(c);
        if hit {
            self.rest.next();
        }
        hit
    }

    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        loop {
            if self.take('+') {
                value += self.product()?;
            } else if self.take('-') {
                value -= self.product()?;
            } else {
                return Some(value);
            }
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut value = self.factor()?;
        loop {
            if self.take('*') {
                value *= self.factor()?;
            } else if self.take('/') {
                value /= self.factor()?;
            } else {
                return Some(value);
            }
        }
    }

    fn factor(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 60 {
            return None;
        }
        let value = if self.take('-') {
            -self.factor()?
        } else if self.take('+') {
            self.factor()?
        } else if self.take('(') {
            let value = self.sum()?;
            if !self.take(')') {
                return None;
            }
            value
        } else {
            self.next();
            let mut text = String::new();
            while let Some(c) = self.rest.next_if(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E')) {
                text.push(c);
                // The sign of an exponent belongs to the number: 1e-3.
                if matches!(c, 'e' | 'E')
                    && let Some(sign) = self.rest.next_if(|c| matches!(c, '+' | '-'))
                {
                    text.push(sign);
                }
            }
            text.parse().ok()?
        };
        self.depth -= 1;
        Some(value)
    }
}

pub(super) fn parse(text: &str) -> Option<Typed> {
    // A comma is a decimal point on a Russian keyboard; `×`, `÷` and `−` come with pasted text.
    let text = text.trim().replace(',', ".").replace('−', "-").replace('×', "*").replace('÷', "/");
    let (op, text) = match text.as_bytes() {
        [op @ (b'+' | b'-' | b'*' | b'/'), b'=', ..] => (Some(*op as char), &text[2..]),
        _ => (None, text.as_str()),
    };
    let mut reader = Reader { rest: text.chars().peekable(), depth: 0 };
    let value = reader.sum().filter(|v| v.is_finite())?;
    if reader.next().is_some() {
        return None;
    }
    Some(op.map_or(Typed::Set(value), |op| Typed::Change(op, value)))
}
