//! Exact integer and clean floating-point value model and formatting.

/// Numeric value preserving exact 128-bit integers until fractional or transcendental
/// operations require `f64`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumVal {
    Int(i128),
    Float(f64),
}

impl NumVal {
    /// Converts the value to `f64`.
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Int(n) => n as f64,
            Self::Float(x) => x,
        }
    }

    /// Returns an exact `i128` if this value is an integer or a finite whole `f64` within range.
    pub fn to_int_exact(self) -> Option<i128> {
        match self {
            Self::Int(n) => Some(n),
            Self::Float(x) => {
                if x.is_finite()
                    && x.fract() == 0.0
                    && x >= (i128::MIN as f64)
                    && x < (i128::MAX as f64)
                {
                    Some(x as i128)
                } else {
                    None
                }
            }
        }
    }

    /// Returns `true` if the value is finite (always true for `Int`).
    pub fn is_finite(self) -> bool {
        match self {
            Self::Int(_) => true,
            Self::Float(x) => x.is_finite(),
        }
    }

    /// Formats the value as `(display_with_grouping, plain_for_copy)`.
    /// Returns `None` for NaN or Infinity.
    pub fn format(self) -> Option<(String, String)> {
        match self {
            Self::Int(n) => Some((format_int_display(n), format_int_plain(n))),
            Self::Float(x) => format_float(x),
        }
    }
}

/// Inserts space thousands separators into a string of ASCII digits (e.g. `"1234567"` -> `"1 234 567"`).
pub fn group_digits(digits: &str) -> String {
    if digits.len() <= 3 {
        return digits.to_owned();
    }
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    let rem = digits.len() % 3;
    if rem > 0 {
        out.push_str(&digits[..rem]);
    }
    let mut i = rem;
    while i < digits.len() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&digits[i..i + 3]);
        i += 3;
    }
    out
}

/// Formats an exact `i128` with space thousands grouping for display.
pub fn format_int_display(n: i128) -> String {
    let abs_str = n.unsigned_abs().to_string();
    let grouped = group_digits(&abs_str);
    if n < 0 {
        format!("-{grouped}")
    } else {
        grouped
    }
}

/// Formats an exact `i128` without grouping for `copy_text` / `fill_text`.
pub fn format_int_plain(n: i128) -> String {
    n.to_string()
}

/// Formats a floating-point number as `(display, plain)`, suppressing binary float noise
/// (e.g. `0.1 + 0.2 -> 0.3`) and returning `None` for NaN / Inf.
pub fn format_float(x: f64) -> Option<(String, String)> {
    if !x.is_finite() {
        return None;
    }
    if x == 0.0 {
        return Some(("0".to_owned(), "0".to_owned()));
    }

    let abs = x.abs();
    if !(1e-9..1e15).contains(&abs) {
        let raw = format!("{x:.10e}");
        let plain = trim_scientific(&raw);
        return Some((plain.clone(), plain));
    }

    let exp = abs.log10().floor() as i32;
    let decimals = (11 - exp).clamp(0, 15) as usize;
    let mut plain = format!("{x:.decimals$}");
    if plain.contains('.') {
        while plain.ends_with('0') {
            plain.pop();
        }
        if plain.ends_with('.') {
            plain.pop();
        }
    }
    if plain == "-0" {
        "0".clone_into(&mut plain);
    }

    let display = group_decimal_str(&plain);
    Some((display, plain))
}

fn trim_scientific(s: &str) -> String {
    let Some((mantissa, exp)) = s.split_once('e') else {
        return s.to_owned();
    };
    let mut m = mantissa.to_owned();
    if m.contains('.') {
        while m.ends_with('0') {
            m.pop();
        }
        if m.ends_with('.') {
            m.pop();
        }
    }
    format!("{m}e{exp}")
}

fn group_decimal_str(s: &str) -> String {
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let grouped = group_digits(int_part);
    let mut out = String::with_capacity(s.len() + 4);
    if neg {
        out.push('-');
    }
    out.push_str(&grouped);
    if let Some(f) = frac_part {
        out.push('.');
        out.push_str(f);
    }
    out
}

/// Formats an integer in any radix `2..=36` using uppercase digits.
pub fn format_radix(n: i128, radix: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    debug_assert!((2..=36).contains(&radix));
    let mut val = n.unsigned_abs();
    if val == 0 {
        return "0".to_owned();
    }
    let r = u128::from(radix);
    let mut buf = Vec::new();
    while val > 0 {
        let d = (val % r) as usize;
        buf.push(DIGITS[d] as char);
        val /= r;
    }
    if n < 0 {
        buf.push('-');
    }
    buf.into_iter().rev().collect()
}

/// Formats an integer with standard `0x` / `0b` / `0o` prefix for radices 16, 2, 8.
pub fn format_prefixed_base(n: i128, radix: u32) -> String {
    let digits = format_radix_unsigned(n.unsigned_abs(), radix);
    let prefix = match radix {
        2 => "0b",
        8 => "0o",
        16 => "0x",
        _ => "",
    };
    if n < 0 {
        format!("-{prefix}{digits}")
    } else {
        format!("{prefix}{digits}")
    }
}

/// Formats an unsigned 128-bit integer in any radix `2..=36` using uppercase digits.
pub fn format_radix_unsigned(mut val: u128, radix: u32) -> String {
    const DIGITS: &[u8; 36] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
    debug_assert!((2..=36).contains(&radix));
    if val == 0 {
        return "0".to_owned();
    }
    let r = u128::from(radix);
    let mut buf = Vec::new();
    while val > 0 {
        let d = (val % r) as usize;
        buf.push(DIGITS[d] as char);
        val /= r;
    }
    buf.into_iter().rev().collect()
}
