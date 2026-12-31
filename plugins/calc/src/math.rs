//! Exact integer + floating-point math, percentage, bitwise, and function evaluator.

use std::f64::consts::{E, PI, TAU};

use crate::eval::CalcRow;
use crate::format::NumVal;

/// Result of evaluating a mathematical expression.
#[derive(Debug, Clone, Copy)]
pub struct EvalOutcome {
    pub val: NumVal,
    /// True if the expression used `0x`/`0b`/`0o` literals or any bitwise operator.
    pub has_base_or_bitwise: bool,
    /// True if the expression had at least one operator, function, base prefix, `%`, or `!`.
    pub has_trigger: bool,
    /// True if the entire expression was a single plain integer literal.
    pub is_bare_int: bool,
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Int(i128, bool), // (value, is_prefixed_base)
    Float(f64),
    Ident(String),
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    Bang,
    Tilde,
    Amp,
    Pipe,
    Shl,
    Shr,
    LParen,
    RParen,
    Comma,
}

fn tokenize(s: &str) -> Option<Vec<Token>> {
    let chars: Vec<char> = s.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }

        // Prefixed integer literals: 0x..., 0b..., 0o...
        if c == '0' && i + 1 < chars.len() && matches!(chars[i + 1], 'x' | 'X' | 'b' | 'B' | 'o' | 'O') {
            let radix = match chars[i + 1] {
                'x' | 'X' => 16,
                'b' | 'B' => 2,
                'o' | 'O' => 8,
                _ => unreachable!(),
            };
            i += 2;
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphanumeric() {
                i += 1;
            }
            if i == start {
                return None;
            }
            let digits: String = chars[start..i].iter().collect();
            let val = i128::from_str_radix(&digits, radix).ok()?;
            tokens.push(Token::Int(val, true));
            continue;
        }

        // Decimal number (integer or float, optional scientific notation e.g. 1e5, 2.5e-3).
        if c.is_ascii_digit() || (c == '.' && i + 1 < chars.len() && chars[i + 1].is_ascii_digit()) {
            let start = i;
            let mut is_float = false;
            while i < chars.len() && chars[i].is_ascii_digit() {
                i += 1;
            }
            if i < chars.len() && chars[i] == '.' {
                is_float = true;
                i += 1;
                // Reject IP-like `192.168.1.1` or trailing double dots.
                if i < chars.len() && chars[i] == '.' {
                    return None;
                }
                while i < chars.len() && chars[i].is_ascii_digit() {
                    i += 1;
                }
                if i < chars.len() && chars[i] == '.' {
                    return None;
                }
            }
            // Scientific notation: `1e5`, `1.5e-3` (only if `e`/`E` is followed by digits or +/-digits).
            if i < chars.len() && matches!(chars[i], 'e' | 'E') {
                let mut k = i + 1;
                if k < chars.len() && matches!(chars[k], '+' | '-') {
                    k += 1;
                }
                if k < chars.len() && chars[k].is_ascii_digit() {
                    is_float = true;
                    i = k;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = chars[start..i].iter().collect();
            if is_float {
                let v = text.parse::<f64>().ok()?;
                if !v.is_finite() {
                    return None;
                }
                tokens.push(Token::Float(v));
            } else if let Ok(v) = text.parse::<i128>() {
                tokens.push(Token::Int(v, false));
            } else {
                let v = text.parse::<f64>().ok()?;
                if !v.is_finite() {
                    return None;
                }
                tokens.push(Token::Float(v));
            }
            continue;
        }

        // Identifiers (must be ASCII alphabetic after normalizer; any remaining Cyrillic or
        // unknown word is rejected cleanly by the parser).
        if c.is_alphabetic() {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let ident: String = chars[start..i]
                .iter()
                .flat_map(|ch| ch.to_lowercase())
                .collect();
            tokens.push(Token::Ident(ident));
            continue;
        }

        // Two-character operators.
        if i + 1 < chars.len() {
            match (c, chars[i + 1]) {
                ('*', '*') => {
                    tokens.push(Token::Caret);
                    i += 2;
                    continue;
                }
                ('<', '<') => {
                    tokens.push(Token::Shl);
                    i += 2;
                    continue;
                }
                ('>', '>') => {
                    tokens.push(Token::Shr);
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }

        let tok = match c {
            '+' => Token::Plus,
            '-' => Token::Minus,
            '*' => Token::Star,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '^' => Token::Caret,
            '!' => Token::Bang,
            '~' => Token::Tilde,
            '&' => Token::Amp,
            '|' => Token::Pipe,
            '(' => Token::LParen,
            ')' => Token::RParen,
            ',' => Token::Comma,
            _ => return None,
        };
        tokens.push(tok);
        i += 1;
    }

    Some(tokens)
}

#[derive(Debug, Clone, Copy)]
struct ParsedVal {
    val: NumVal,
    /// When `Some(raw)`, this value was a postfix percentage `raw%` (e.g. `15%` has
    /// `val = Float(0.15)` and `percent_raw = Some(Int(15))`).
    percent_raw: Option<NumVal>,
}

impl ParsedVal {
    fn plain(val: NumVal) -> Self {
        Self { val, percent_raw: None }
    }
}

struct Parser<'a> {
    tokens: &'a [Token],
    pos: usize,
    has_base_or_bitwise: bool,
    has_trigger: bool,
    depth: usize,
}

/// Brackets and signs inside each other; more would use up the stack.
const MAX_DEPTH: usize = 200;

impl<'a> Parser<'a> {
    fn new(tokens: &'a [Token]) -> Self {
        Self {
            tokens,
            pos: 0,
            has_base_or_bitwise: false,
            has_trigger: false,
            depth: 0,
        }
    }

    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Option<&Token> {
        let tok = self.tokens.get(self.pos)?;
        self.pos += 1;
        Some(tok)
    }

    fn peek_ident(&self, name: &str) -> bool {
        matches!(self.peek(), Some(Token::Ident(s)) if s == name)
    }

    fn parse_expr(&mut self) -> Option<NumVal> {
        self.parse_bit_or()
    }

    fn parse_bit_or(&mut self) -> Option<NumVal> {
        let mut lhs = self.parse_bit_xor()?;
        while matches!(self.peek(), Some(Token::Pipe)) || self.peek_ident("or") {
            self.next();
            self.has_base_or_bitwise = true;
            self.has_trigger = true;
            let rhs = self.parse_bit_xor()?;
            lhs = NumVal::Int(lhs.to_int_exact()? | rhs.to_int_exact()?);
        }
        Some(lhs)
    }

    fn parse_bit_xor(&mut self) -> Option<NumVal> {
        let mut lhs = self.parse_bit_and()?;
        while self.peek_ident("xor") {
            self.next();
            self.has_base_or_bitwise = true;
            self.has_trigger = true;
            let rhs = self.parse_bit_and()?;
            lhs = NumVal::Int(lhs.to_int_exact()? ^ rhs.to_int_exact()?);
        }
        Some(lhs)
    }

    fn parse_bit_and(&mut self) -> Option<NumVal> {
        let mut lhs = self.parse_shift()?;
        while matches!(self.peek(), Some(Token::Amp)) || self.peek_ident("and") {
            self.next();
            self.has_base_or_bitwise = true;
            self.has_trigger = true;
            let rhs = self.parse_shift()?;
            lhs = NumVal::Int(lhs.to_int_exact()? & rhs.to_int_exact()?);
        }
        Some(lhs)
    }

    fn parse_shift(&mut self) -> Option<NumVal> {
        let mut lhs = self.parse_add_sub()?;
        loop {
            let is_shl = matches!(self.peek(), Some(Token::Shl)) || self.peek_ident("shl");
            let is_shr = matches!(self.peek(), Some(Token::Shr)) || self.peek_ident("shr");
            if !is_shl && !is_shr {
                break;
            }
            self.next();
            self.has_base_or_bitwise = true;
            self.has_trigger = true;
            let rhs = self.parse_add_sub()?;
            let a = lhs.to_int_exact()?;
            let b = rhs.to_int_exact()?;
            if !(0..128).contains(&b) {
                return None;
            }
            let shift = u32::try_from(b).ok()?;
            lhs = if is_shl {
                // Bits pushed out at the top would make the answer wrong.
                NumVal::Int(a.checked_shl(shift).filter(|r| r >> shift == a)?)
            } else {
                NumVal::Int(a.checked_shr(shift)?)
            };
        }
        Some(lhs)
    }

    fn parse_add_sub(&mut self) -> Option<NumVal> {
        let first = self.parse_mul_div()?;
        let mut lhs = first.val;
        // Percents added to each other stay percents: `10% + 10% + 5%` is 25%.
        let mut lhs_pct = first.percent_raw;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => '+',
                Some(Token::Minus) => '-',
                _ => break,
            };
            self.next();
            self.has_trigger = true;
            let rhs = self.parse_mul_div()?;
            if let (Some(a), Some(b)) = (lhs_pct, rhs.percent_raw) {
                let sum = if op == '+' { num_add(a, b) } else { num_sub(a, b) };
                lhs = num_div(sum, NumVal::Int(100))?;
                lhs_pct = Some(sum);
                continue;
            }
            lhs_pct = None;
            if let Some(pct_raw) = rhs.percent_raw {
                // Human percentage: `A + B%` -> `A * (1 + B/100)`, `A - B%` -> `A * (1 - B/100)`.
                let delta = num_div(num_mul(lhs, pct_raw), NumVal::Int(100))?;
                lhs = if op == '+' {
                    num_add(lhs, delta)
                } else {
                    num_sub(lhs, delta)
                };
            } else {
                lhs = if op == '+' {
                    num_add(lhs, rhs.val)
                } else {
                    num_sub(lhs, rhs.val)
                };
            }
        }
        Some(lhs)
    }

    fn parse_mul_div(&mut self) -> Option<ParsedVal> {
        let mut lhs = self.parse_unary()?;
        loop {
            match self.peek() {
                Some(Token::Star) => {
                    self.next();
                    self.has_trigger = true;
                    let rhs = self.parse_unary()?;
                    lhs = ParsedVal::plain(num_mul(lhs.val, rhs.val));
                }
                Some(Token::Slash) => {
                    self.next();
                    self.has_trigger = true;
                    let rhs = self.parse_unary()?;
                    lhs = ParsedVal::plain(num_div(lhs.val, rhs.val)?);
                }
                Some(Token::Percent) if self.next_starts_primary(1) => {
                    // Binary modulo: `10 % 3`
                    self.next();
                    self.has_trigger = true;
                    let rhs = self.parse_unary()?;
                    lhs = ParsedVal::plain(num_rem(lhs.val, rhs.val)?);
                }
                // `15% of 200` (already have `lhs.percent_raw`)
                Some(Token::Ident(s)) if s == "of" && lhs.percent_raw.is_some() => {
                    self.next();
                    self.has_trigger = true;
                    let rhs = self.parse_unary()?;
                    let raw_pct = lhs.percent_raw?;
                    lhs = ParsedVal::plain(num_div(num_mul(rhs.val, raw_pct), NumVal::Int(100))?);
                }
                // Implicit multiplication: `2(3+4)`, `(2+3)(4+5)`, `2pi`, `3sqrt(9)`
                Some(tok) if can_start_implicit_mul(tok) => {
                    self.has_trigger = true;
                    let rhs = self.parse_unary()?;
                    lhs = ParsedVal::plain(num_mul(lhs.val, rhs.val));
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    /// Whether a number follows, which makes a `%` before it the remainder. A sign does not count:
    /// in `100 + 10% - 5` the `%` is a percent.
    fn next_starts_primary(&self, offset: usize) -> bool {
        matches!(
            self.tokens.get(self.pos + offset),
            Some(
                Token::Int(..)
                    | Token::Float(_)
                    | Token::LParen
                    | Token::Tilde
            )
        ) || matches!(
            self.tokens.get(self.pos + offset),
            Some(Token::Ident(s)) if !is_binary_keyword(s) && s != "of"
        )
    }

    /// Every nesting goes through here.
    fn parse_unary(&mut self) -> Option<ParsedVal> {
        if self.depth >= MAX_DEPTH {
            return None;
        }
        self.depth += 1;
        let val = self.parse_signed();
        self.depth -= 1;
        val
    }

    fn parse_signed(&mut self) -> Option<ParsedVal> {
        match self.peek() {
            Some(Token::Plus) => {
                self.next();
                // Reject `c++` / `1++` (two consecutive binary/postfix `+` with nothing after).
                self.parse_unary()
            }
            Some(Token::Minus) => {
                self.next();
                let inner = self.parse_unary()?;
                Some(ParsedVal {
                    val: num_neg(inner.val),
                    percent_raw: inner.percent_raw.map(num_neg),
                })
            }
            Some(Token::Tilde) => {
                self.next();
                self.has_base_or_bitwise = true;
                self.has_trigger = true;
                let inner = self.parse_unary()?;
                Some(ParsedVal::plain(NumVal::Int(!inner.val.to_int_exact()?)))
            }
            Some(Token::Ident(s)) if s == "not" => {
                self.next();
                self.has_base_or_bitwise = true;
                self.has_trigger = true;
                let inner = self.parse_unary()?;
                Some(ParsedVal::plain(NumVal::Int(!inner.val.to_int_exact()?)))
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<ParsedVal> {
        let base = self.parse_postfix()?;
        if matches!(self.peek(), Some(Token::Caret)) {
            self.next();
            self.has_trigger = true;
            let exp = self.parse_unary()?;
            return Some(ParsedVal::plain(num_pow(base.val, exp.val)?));
        }
        Some(base)
    }

    fn parse_postfix(&mut self) -> Option<ParsedVal> {
        let mut cur = self.parse_primary()?;
        loop {
            match self.peek() {
                Some(Token::Bang) => {
                    self.next();
                    self.has_trigger = true;
                    cur = ParsedVal::plain(factorial(cur.val)?);
                }
                // Postfix `%` ONLY when not followed by a primary expression (otherwise it's binary modulo).
                Some(Token::Percent) if !self.next_starts_primary(1) => {
                    self.next();
                    self.has_trigger = true;
                    let raw = cur.val;
                    let scaled = num_div(raw, NumVal::Int(100))?;
                    cur = ParsedVal {
                        val: scaled,
                        percent_raw: Some(raw),
                    };
                }
                _ => break,
            }
        }
        Some(cur)
    }

    fn parse_primary(&mut self) -> Option<ParsedVal> {
        match self.next()?.clone() {
            Token::Int(n, prefixed) => {
                if prefixed {
                    self.has_base_or_bitwise = true;
                    self.has_trigger = true;
                }
                Some(ParsedVal::plain(NumVal::Int(n)))
            }
            Token::Float(x) => Some(ParsedVal::plain(NumVal::Float(x))),
            Token::LParen => {
                let inner = self.parse_expr()?;
                // Auto-close unclosed `(` at EOF so `(22+2` evaluates live!
                if matches!(self.peek(), Some(Token::RParen)) {
                    self.next();
                } else if self.peek().is_some() {
                    return None;
                }
                Some(ParsedVal::plain(inner))
            }
            Token::Ident(name) => self.parse_ident(&name),
            _ => None,
        }
    }

    fn parse_ident(&mut self, name: &str) -> Option<ParsedVal> {
        match name {
            "pi" => return Some(ParsedVal::plain(NumVal::Float(PI))),
            "e" => return Some(ParsedVal::plain(NumVal::Float(E))),
            "tau" => return Some(ParsedVal::plain(NumVal::Float(TAU))),
            _ => {}
        }

        if !is_known_function(name) {
            return None;
        }
        self.has_trigger = true;

        // Parenthesized function call: `sqrt(9)`, `min(3, 5)`, `gcd(12, 18)`.
        if matches!(self.peek(), Some(Token::LParen)) {
            self.next();
            let mut args = Vec::new();
            if !matches!(self.peek(), Some(Token::RParen) | None) {
                args.push(self.parse_expr()?);
                while matches!(self.peek(), Some(Token::Comma)) {
                    self.next();
                    args.push(self.parse_expr()?);
                }
            }
            if matches!(self.peek(), Some(Token::RParen)) {
                self.next();
            } else if self.peek().is_some() {
                return None;
            }
            return Some(ParsedVal::plain(eval_function(name, &args)?));
        }

        // Paren-less unary function call: `sqrt 9`, `sin 0`, `√9`.
        if is_unary_function(name) {
            let arg = self.parse_unary()?.val;
            return Some(ParsedVal::plain(eval_function(name, &[arg])?));
        }

        None
    }
}

fn is_binary_keyword(s: &str) -> bool {
    matches!(s, "and" | "or" | "xor" | "shl" | "shr")
}

fn can_start_implicit_mul(tok: &Token) -> bool {
    match tok {
        Token::LParen => true,
        Token::Ident(s) => !is_binary_keyword(s) && s != "of" && (matches!(s.as_str(), "pi" | "e" | "tau") || is_known_function(s)),
        _ => false,
    }
}

fn is_known_function(name: &str) -> bool {
    matches!(
        name,
        "sqrt"
            | "cbrt"
            | "abs"
            | "round"
            | "floor"
            | "ceil"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "ln"
            | "log"
            | "log10"
            | "log2"
            | "exp"
            | "min"
            | "max"
            | "gcd"
            | "lcm"
    )
}

fn is_unary_function(name: &str) -> bool {
    is_known_function(name) && !matches!(name, "min" | "max" | "gcd" | "lcm")
}

fn eval_function(name: &str, args: &[NumVal]) -> Option<NumVal> {
    let one = || -> Option<NumVal> { (args.len() == 1).then(|| args[0]) };
    let val = match name {
        "sqrt" => {
            let x = one()?.as_f64();
            if x < 0.0 {
                return None;
            }
            NumVal::Float(x.sqrt())
        }
        "cbrt" => NumVal::Float(one()?.as_f64().cbrt()),
        "abs" => match one()? {
            NumVal::Int(n) => n.checked_abs().map_or_else(|| NumVal::Float((n as f64).abs()), NumVal::Int),
            NumVal::Float(x) => NumVal::Float(x.abs()),
        },
        "round" => match one()? {
            NumVal::Int(n) => NumVal::Int(n),
            NumVal::Float(x) => float_or_exact_int(x.round()),
        },
        "floor" => match one()? {
            NumVal::Int(n) => NumVal::Int(n),
            NumVal::Float(x) => float_or_exact_int(x.floor()),
        },
        "ceil" => match one()? {
            NumVal::Int(n) => NumVal::Int(n),
            NumVal::Float(x) => float_or_exact_int(x.ceil()),
        },
        "sin" => NumVal::Float(one()?.as_f64().sin()),
        "cos" => NumVal::Float(one()?.as_f64().cos()),
        "tan" => NumVal::Float(one()?.as_f64().tan()),
        "asin" => NumVal::Float(one()?.as_f64().asin()),
        "acos" => NumVal::Float(one()?.as_f64().acos()),
        "atan" => NumVal::Float(one()?.as_f64().atan()),
        "ln" => NumVal::Float(one()?.as_f64().ln()),
        "log" | "log10" => {
            if args.len() == 1 {
                NumVal::Float(args[0].as_f64().log10())
            } else if args.len() == 2 {
                // `log(value, base)`
                NumVal::Float(args[0].as_f64().log(args[1].as_f64()))
            } else {
                return None;
            }
        }
        "log2" => NumVal::Float(one()?.as_f64().log2()),
        "exp" => NumVal::Float(one()?.as_f64().exp()),
        "min" => {
            if args.is_empty() {
                return None;
            }
            let mut best = args[0];
            for &a in &args[1..] {
                if a.as_f64() < best.as_f64() {
                    best = a;
                }
            }
            best
        }
        "max" => {
            if args.is_empty() {
                return None;
            }
            let mut best = args[0];
            for &a in &args[1..] {
                if a.as_f64() > best.as_f64() {
                    best = a;
                }
            }
            best
        }
        "gcd" => {
            if args.len() < 2 {
                return None;
            }
            let mut acc = args[0].to_int_exact()?.unsigned_abs();
            for &a in &args[1..] {
                acc = gcd_u128(acc, a.to_int_exact()?.unsigned_abs());
            }
            NumVal::Int(i128::try_from(acc).ok()?)
        }
        "lcm" => {
            if args.len() < 2 {
                return None;
            }
            let mut acc = args[0].to_int_exact()?.unsigned_abs();
            for &a in &args[1..] {
                let b = a.to_int_exact()?.unsigned_abs();
                let g = gcd_u128(acc, b);
                acc = match acc.checked_div(g) {
                    Some(q) => q.checked_mul(b)?,
                    None => 0,
                };
            }
            NumVal::Int(i128::try_from(acc).ok()?)
        }
        _ => return None,
    };
    val.is_finite().then_some(val)
}

fn gcd_u128(mut a: u128, mut b: u128) -> u128 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn float_or_exact_int(x: f64) -> NumVal {
    if x.is_finite() && x.fract() == 0.0 && x.abs() < 1e18 {
        NumVal::Int(x as i128)
    } else {
        NumVal::Float(x)
    }
}

fn num_add(a: NumVal, b: NumVal) -> NumVal {
    match (a, b) {
        (NumVal::Int(x), NumVal::Int(y)) => {
            x.checked_add(y).map_or(NumVal::Float(x as f64 + y as f64), NumVal::Int)
        }
        _ => NumVal::Float(a.as_f64() + b.as_f64()),
    }
}

fn num_sub(a: NumVal, b: NumVal) -> NumVal {
    match (a, b) {
        (NumVal::Int(x), NumVal::Int(y)) => {
            x.checked_sub(y).map_or(NumVal::Float(x as f64 - y as f64), NumVal::Int)
        }
        _ => NumVal::Float(a.as_f64() - b.as_f64()),
    }
}

fn num_mul(a: NumVal, b: NumVal) -> NumVal {
    match (a, b) {
        (NumVal::Int(x), NumVal::Int(y)) => {
            x.checked_mul(y).map_or(NumVal::Float(x as f64 * y as f64), NumVal::Int)
        }
        _ => NumVal::Float(a.as_f64() * b.as_f64()),
    }
}

fn num_div(a: NumVal, b: NumVal) -> Option<NumVal> {
    if let (NumVal::Int(x), NumVal::Int(y)) = (a, b) {
        if y == 0 {
            return None;
        }
        if x % y == 0 {
            Some(x.checked_div(y).map_or(NumVal::Float(x as f64 / y as f64), NumVal::Int))
        } else {
            Some(NumVal::Float(x as f64 / y as f64))
        }
    } else {
        let d = b.as_f64();
        if d == 0.0 {
            return None;
        }
        let res = a.as_f64() / d;
        res.is_finite().then_some(NumVal::Float(res))
    }
}

fn num_rem(a: NumVal, b: NumVal) -> Option<NumVal> {
    if let (NumVal::Int(x), NumVal::Int(y)) = (a, b) {
        if y == 0 {
            return None;
        }
        x.checked_rem(y).map(NumVal::Int)
    } else {
        let d = b.as_f64();
        if d == 0.0 {
            return None;
        }
        let res = a.as_f64() % d;
        res.is_finite().then_some(NumVal::Float(res))
    }
}

fn num_neg(a: NumVal) -> NumVal {
    match a {
        NumVal::Int(x) => x.checked_neg().map_or(NumVal::Float(-(x as f64)), NumVal::Int),
        NumVal::Float(x) => NumVal::Float(-x),
    }
}

fn num_pow(a: NumVal, b: NumVal) -> Option<NumVal> {
    if let (NumVal::Int(x), NumVal::Int(y)) = (a, b) {
        if y >= 0 {
            if let Ok(exp) = u32::try_from(y) {
                if let Some(exact) = x.checked_pow(exp) {
                    return Some(NumVal::Int(exact));
                }
            }
        }
    }
    let res = a.as_f64().powf(b.as_f64());
    res.is_finite().then_some(NumVal::Float(res))
}

fn factorial(v: NumVal) -> Option<NumVal> {
    let n = v.to_int_exact()?;
    if !(0..=170).contains(&n) {
        return None;
    }
    let mut acc: i128 = 1;
    let mut overflowed = false;
    for k in 2..=n {
        if let Some(next) = acc.checked_mul(k) {
            acc = next;
        } else {
            overflowed = true;
            break;
        }
    }
    if !overflowed {
        return Some(NumVal::Int(acc));
    }
    let mut f: f64 = 1.0;
    for k in 2..=n {
        f *= k as f64;
    }
    f.is_finite().then_some(NumVal::Float(f))
}

/// Evaluates a normalized expression string.
pub fn eval_expr(norm: &str) -> Option<EvalOutcome> {
    let tokens = tokenize(norm)?;
    if tokens.is_empty() {
        return None;
    }
    let is_bare_int = tokens.len() == 1 && matches!(tokens[0], Token::Int(_, false));
    let mut parser = Parser::new(&tokens);
    let val = parser.parse_expr()?;
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }
    Some(EvalOutcome {
        val,
        has_base_or_bitwise: parser.has_base_or_bitwise,
        has_trigger: parser.has_trigger,
        is_bare_int,
    })
}

/// Evaluates human percentage relation queries:
/// - `45 of 180 as %` / `45 от 180 в %` / `45 из 180 в %` -> `25%`
/// - `from 120 to 150` / `с 120 до 150` / `от 120 до 150` -> `+25% (+30)`
pub fn eval_percentage_relation(norm: &str) -> Option<CalcRow> {
    let lower: String = norm.chars().flat_map(char::to_lowercase).collect();

    // Pattern 1: `<X> of/от/из <Y> as/in/в/to %`
    for suffix in [" as %", " in %", " в %", " to %"] {
        if let Some(prefix) = lower.strip_suffix(suffix) {
            for sep in [" of ", " от ", " из "] {
                if let Some((lhs_s, rhs_s)) = prefix.split_once(sep) {
                    let x = eval_expr(lhs_s.trim())?.val;
                    let y = eval_expr(rhs_s.trim())?.val;
                    if y.as_f64() == 0.0 {
                        return None;
                    }
                    let pct = num_div(num_mul(x, NumVal::Int(100)), y)?;
                    let (pct_disp, pct_plain) = pct.format()?;
                    let (x_disp, _) = x.format()?;
                    let (y_disp, _) = y.format()?;
                    return Some(CalcRow {
                        id: "calc:pct-of".to_owned(),
                        title: format!("{pct_disp}%"),
                        subtitle: format!("{x_disp} / {y_disp}"),
                        copy_text: format!("{pct_plain}%"),
                        fill_text: Some(pct_plain),
                    });
                }
            }
        }
    }

    // Pattern 2: `from <A> to <B>` / `с <A> до <B>` / `от <A> до <B>`
    let range_pair = lower
        .strip_prefix("from ")
        .and_then(|r| r.split_once(" to "))
        .or_else(|| lower.strip_prefix("с ").and_then(|r| r.split_once(" до ")))
        .or_else(|| lower.strip_prefix("от ").and_then(|r| r.split_once(" до ")));

    if let Some((a_s, b_s)) = range_pair {
        let a = eval_expr(a_s.trim())?.val;
        let b = eval_expr(b_s.trim())?.val;
        if a.as_f64() == 0.0 {
            return None;
        }
        let diff = num_sub(b, a);
        let pct = num_div(num_mul(diff, NumVal::Int(100)), a)?;
        let (pct_disp, pct_plain) = pct.format()?;
        let (diff_disp, _) = diff.format()?;
        let (a_disp, _) = a.format()?;
        let (b_disp, _) = b.format()?;

        let pct_sign = if pct.as_f64() > 0.0 { "+" } else { "" };
        let diff_sign = if diff.as_f64() > 0.0 { "+" } else { "" };

        return Some(CalcRow {
            id: "calc:pct-change".to_owned(),
            title: format!("{pct_sign}{pct_disp}% ({diff_sign}{diff_disp})"),
            subtitle: format!("{a_disp} -> {b_disp}"),
            copy_text: format!("{pct_sign}{pct_plain}%"),
            fill_text: Some(pct_plain),
        });
    }

    None
}
