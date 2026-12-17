//! Base conversions (radices 2..=36) and multi-base subtitle formatting.

use crate::eval::CalcRow;
use crate::format::{format_int_display, format_int_plain, format_prefixed_base, format_radix};
use crate::math::eval_expr;

/// Parses a base name or radix number (`2..=36`).
pub fn parse_base_spec(s: &str) -> Option<u32> {
    let lower: String = s.trim().chars().flat_map(char::to_lowercase).collect();
    if let Some(rest) = lower
        .strip_prefix("base ")
        .or_else(|| lower.strip_prefix("основание "))
        .or_else(|| lower.strip_prefix("с основанием "))
    {
        let r = rest.trim().parse::<u32>().ok()?;
        return (2..=36).contains(&r).then_some(r);
    }

    if let Ok(r) = lower.parse::<u32>() {
        return (2..=36).contains(&r).then_some(r);
    }

    match lower.as_str() {
        "bin" | "binary" => Some(2),
        "oct" | "octal" | "окт" => Some(8),
        "dec" | "decimal" | "дек" => Some(10),
        "hex" | "hexadecimal" | "хекс" | "гекс" => Some(16),
        other => {
            if other.starts_with("двоичн") {
                Some(2)
            } else if other.starts_with("восьмеричн") {
                Some(8)
            } else if other.starts_with("десятичн") {
                Some(10)
            } else if other.starts_with("шестнадцатеричн") {
                Some(16)
            } else {
                None
            }
        }
    }
}

/// Evaluates explicit base conversion queries such as:
/// - `255 to bin`, `255->hex`, `255 => bin`, `255 в двоичную`, `255 в 2`, `255 to base 36`
/// - `101010 bin to dec`, `101010 из 2 в 10`, `ff hex to dec`, `0xff to dec`
/// - Prefix forms: `hex 255`, `bin 255`, `oct 255`, `dec 0xff`, `hex 10+5`, `хекс 255`
pub fn eval_base_conversion(norm: &str) -> Option<CalcRow> {
    let lower: String = norm.chars().flat_map(char::to_lowercase).collect();

    // 1. Connector form: `<expr_or_src> (to|in|into|as|в|во|->|=>|→) <dst>`
    if let Some((lhs, dst_str)) = split_last_connector(&lower) {
        if let Some(dst) = parse_base_spec(dst_str) {
            let lhs = lhs.trim();
            if !lhs.is_empty() {
                if let Some(val) = parse_with_explicit_source_base(lhs)
                    .or_else(|| eval_expr(lhs).and_then(|o| o.val.to_int_exact()))
                {
                    return Some(build_base_row(val, dst));
                }
            }
        }
    }

    // 2. Anchored prefix form: `<base_kw> <int_expr_or_prefixed_num>`
    eval_base_prefix(&lower)
}

fn parse_named_base_prefix(kw: &str) -> Option<u32> {
    match kw {
        "bin" | "binary" | "ишт" => Some(2),
        "oct" | "octal" | "окт" | "щсе" => Some(8),
        "dec" | "decimal" | "дек" | "вус" => Some(10),
        "hex" | "hexadecimal" | "хекс" | "гекс" | "руч" => Some(16),
        other => {
            if other.starts_with("двоичн") {
                Some(2)
            } else if other.starts_with("восьмеричн") {
                Some(8)
            } else if other.starts_with("десятичн") {
                Some(10)
            } else if other.starts_with("шестнадцатеричн") {
                Some(16)
            } else {
                None
            }
        }
    }
}

fn eval_base_prefix(lower: &str) -> Option<CalcRow> {
    let (kw, rhs) = lower.split_once(' ')?;
    let dst = parse_named_base_prefix(kw)?;
    let rhs = rhs.trim();
    if rhs.is_empty() {
        return None;
    }
    let outcome = eval_expr(rhs)?;
    // For `dec <rhs>`, require a base prefix or expression trigger (e.g. `dec 0xff`, `dec 0b1010`)
    // so month-day strings like `dec 15` or `dec 2026` do not false-positive.
    if dst == 10 && !outcome.has_trigger {
        return None;
    }
    let val = outcome.val.to_int_exact()?;
    Some(build_base_row(val, dst))
}

fn split_last_connector(s: &str) -> Option<(&str, &str)> {
    let mut best: Option<(usize, usize)> = None;
    for sep in [
        " to ", " in ", " into ", " as ", " в ", " во ", "->", "=>", "→",
    ] {
        if let Some(pos) = s.rfind(sep) {
            if best.is_none_or(|(b_pos, _)| pos > b_pos) {
                best = Some((pos, sep.len()));
            }
        }
    }
    let (pos, len) = best?;
    Some((&s[..pos], &s[pos + len..]))
}

fn parse_with_explicit_source_base(lhs: &str) -> Option<i128> {
    // `<digits> из <src>` or `<digits> from <src>`
    for sep in [" из ", " from "] {
        if let Some((digits, src_str)) = lhs.rsplit_once(sep) {
            if let Some(src) = parse_base_spec(src_str) {
                return parse_digits_in_base(digits.trim(), src);
            }
        }
    }

    // `<digits> base <N>` or `<digits> основание <N>`
    for kw in [" base ", " основание "] {
        if let Some((digits, r_str)) = lhs.rsplit_once(kw) {
            if let Ok(src) = r_str.trim().parse::<u32>() {
                if (2..=36).contains(&src) {
                    return parse_digits_in_base(digits.trim(), src);
                }
            }
        }
    }

    // `<digits> <named_base>` (e.g. `101010 bin`, `ff hex`, `755 oct`)
    if let Some((digits, src_str)) = lhs.rsplit_once(' ') {
        // Avoid treating numeric tokens like `10 2` as `10` in base 2 unless named!
        if src_str.trim().parse::<u32>().is_err() {
            if let Some(src) = parse_base_spec(src_str) {
                return parse_digits_in_base(digits.trim(), src);
            }
        }
    }

    None
}

fn parse_digits_in_base(raw: &str, radix: u32) -> Option<i128> {
    let s = raw.trim();
    let (neg, rest) = match s.strip_prefix('-') {
        Some(r) => (true, r.trim()),
        None => (false, s),
    };
    let rest = match radix {
        16 => rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")).unwrap_or(rest),
        2 => rest.strip_prefix("0b").or_else(|| rest.strip_prefix("0B")).unwrap_or(rest),
        8 => rest.strip_prefix("0o").or_else(|| rest.strip_prefix("0O")).unwrap_or(rest),
        _ => rest,
    };
    let cleaned: String = rest.chars().filter(|&c| c != '_' && c != ' ').collect();
    if cleaned.is_empty() {
        return None;
    }
    let val = i128::from_str_radix(&cleaned, radix).ok()?;
    if neg { val.checked_neg() } else { Some(val) }
}

fn build_base_row(val: i128, dst: u32) -> CalcRow {
    let dec = format_int_display(val);
    let hex = format_prefixed_base(val, 16);
    let bin = format_prefixed_base(val, 2);
    let oct = format_prefixed_base(val, 8);

    let (title, copy_text, fill_text, subtitle) = match dst {
        2 => (
            bin.clone(),
            bin.clone(),
            Some(bin),
            format!("DEC {dec} · HEX {hex} · OCT {oct}"),
        ),
        8 => (
            oct.clone(),
            oct.clone(),
            Some(oct),
            format!("DEC {dec} · HEX {hex} · BIN {bin}"),
        ),
        10 => {
            let plain = format_int_plain(val);
            (
                dec,
                plain.clone(),
                Some(plain),
                format!("HEX {hex} · BIN {bin} · OCT {oct}"),
            )
        }
        16 => (
            hex.clone(),
            hex.clone(),
            Some(hex),
            format!("DEC {dec} · BIN {bin} · OCT {oct}"),
        ),
        other => {
            let formatted = format_radix(val, other);
            (
                formatted.clone(),
                formatted,
                None,
                format!("BASE {other} · DEC {dec} · HEX {hex} · BIN {bin}"),
            )
        }
    };

    CalcRow {
        id: format!("calc:base:{dst}"),
        title,
        subtitle,
        copy_text,
        fill_text,
    }
}

/// Formats a compact multi-base summary (`0x2A · 0b101010 · 0o52`) for an integer.
pub fn format_multibase_subtitle(val: i128) -> String {
    let hex = format_prefixed_base(val, 16);
    let oct = format_prefixed_base(val, 8);
    if val.unsigned_abs() <= u128::from(u64::MAX) {
        let bin = format_prefixed_base(val, 2);
        format!("{hex} · {bin} · {oct}")
    } else {
        format!("{hex} · {oct}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_and_arrow_base_conversions() {
        assert_eq!(eval_base_conversion("hex 255").unwrap().title, "0xFF");
        assert_eq!(eval_base_conversion("bin 255").unwrap().title, "0b11111111");
        assert_eq!(eval_base_conversion("oct 255").unwrap().title, "0o377");
        assert_eq!(eval_base_conversion("dec 0xff").unwrap().title, "255");
        assert_eq!(eval_base_conversion("dec 0b1010").unwrap().title, "10");
        assert_eq!(eval_base_conversion("hex 10+5").unwrap().title, "0xF");
        assert_eq!(eval_base_conversion("хекс 255").unwrap().title, "0xFF");
        assert_eq!(eval_base_conversion("гекс 255").unwrap().title, "0xFF");
        assert_eq!(eval_base_conversion("окт 255").unwrap().title, "0o377");
        assert_eq!(eval_base_conversion("дек 0xff").unwrap().title, "255");
        assert_eq!(
            eval_base_conversion("двоичная 255").unwrap().title,
            "0b11111111"
        );
        assert_eq!(eval_base_conversion("руч 255").unwrap().title, "0xFF");
        assert_eq!(eval_base_conversion("ишт 255").unwrap().title, "0b11111111");

        assert_eq!(eval_base_conversion("255->hex").unwrap().title, "0xFF");
        assert_eq!(
            eval_base_conversion("255 => bin").unwrap().title,
            "0b11111111"
        );
        assert_eq!(eval_base_conversion("0xff->dec").unwrap().title, "255");

        // False-positive guards.
        assert!(eval_base_conversion("hex editor").is_none());
        assert!(eval_base_conversion("bin folder").is_none());
        assert!(eval_base_conversion("dec 15").is_none());
        assert!(eval_base_conversion("dec 2026").is_none());
    }
}
