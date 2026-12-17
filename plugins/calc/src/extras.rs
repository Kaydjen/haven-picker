//! Specialized extras: color conversions (HEX/RGB/HSL), Unix chmod permissions,
//! and aspect ratio simplification.

use crate::eval::CalcRow;
use crate::normalize::{fold_yo, has_cyrillic, normalize_spaces, ru_to_en_layout};

/// Evaluates color conversion queries:
/// - `#RGB` / `#RRGGBB` -> `rgb(r, g, b)` + `hsl(h, s%, l%)`
/// - `rgb(r, g, b)` (with optional `to hex` / `в hex` / `в хекс`) -> `#RRGGBB`
/// - `hsl(h, s%, l%)` (with optional `to hex` / `в hex` / `в хекс`) -> `#RRGGBB`
pub fn eval_color(query: &str) -> Vec<CalcRow> {
    let trimmed = normalize_spaces(query);
    if trimmed.is_empty() {
        return Vec::new();
    }

    if let Some((r, g, b)) = parse_hex_color(&trimmed) {
        let hex = format!("#{r:02X}{g:02X}{b:02X}");
        let (h, s, l) = rgb_to_hsl(r, g, b);
        let rgb_str = format!("rgb({r}, {g}, {b})");
        let hsl_str = format!("hsl({h}, {s}%, {l}%)");
        return vec![
            CalcRow {
                id: "calc:color:rgb".to_owned(),
                title: rgb_str.clone(),
                subtitle: format!("{hex} · {hsl_str}"),
                copy_text: rgb_str.clone(),
                fill_text: None,
            },
            CalcRow {
                id: "calc:color:hsl".to_owned(),
                title: hsl_str.clone(),
                subtitle: format!("{hex} · {rgb_str}"),
                copy_text: hsl_str,
                fill_text: None,
            },
        ];
    }

    if let Some((r, g, b)) = parse_rgb_color(&trimmed) {
        let hex = format!("#{r:02X}{g:02X}{b:02X}");
        let (h, s, l) = rgb_to_hsl(r, g, b);
        return vec![CalcRow {
            id: "calc:color:hex".to_owned(),
            title: hex.clone(),
            subtitle: format!("rgb({r}, {g}, {b}) · hsl({h}, {s}%, {l}%)"),
            copy_text: hex,
            fill_text: None,
        }];
    }

    if let Some((h, s, l)) = parse_hsl_color(&trimmed) {
        let (r, g, b) = hsl_to_rgb(h, s, l);
        let hex = format!("#{r:02X}{g:02X}{b:02X}");
        let h_disp = h.rem_euclid(360.0).round() as u16 % 360;
        let s_disp = s.round() as u8;
        let l_disp = l.round() as u8;
        return vec![CalcRow {
            id: "calc:color:hex".to_owned(),
            title: hex.clone(),
            subtitle: format!("rgb({r}, {g}, {b}) · hsl({h_disp}, {s_disp}%, {l_disp}%)"),
            copy_text: hex,
            fill_text: None,
        }];
    }

    Vec::new()
}

fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let body = s.strip_prefix('#')?;
    if !body.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match body.len() {
        3 => {
            let r = u8::from_str_radix(&body[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&body[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&body[2..3], 16).ok()? * 17;
            Some((r, g, b))
        }
        6 => {
            let r = u8::from_str_radix(&body[0..2], 16).ok()?;
            let g = u8::from_str_radix(&body[2..4], 16).ok()?;
            let b = u8::from_str_radix(&body[4..6], 16).ok()?;
            Some((r, g, b))
        }
        _ => None,
    }
}

fn is_color_target(t: &str) -> bool {
    let mapped = if has_cyrillic(t) {
        ru_to_en_layout(t)
    } else {
        t.to_owned()
    };
    matches!(t, "hex" | "хекс" | "гекс" | "rgb" | "hsl")
        || matches!(mapped.as_str(), "hex" | "rgb" | "hsl")
}

fn strip_color_conversion_suffix(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Some("");
    }
    let lower: String = trimmed.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);

    if let Some(target) = lower
        .strip_prefix("->")
        .or_else(|| lower.strip_prefix("=>"))
        .or_else(|| lower.strip_prefix('→'))
    {
        return is_color_target(target.trim()).then_some("");
    }

    let mapped = if has_cyrillic(&lower) {
        ru_to_en_layout(&lower)
    } else {
        lower.clone()
    };

    let valid = matches!(
        lower.as_str(),
        "to hex"
            | "in hex"
            | "в hex"
            | "в хекс"
            | "в гекс"
            | "to rgb"
            | "в rgb"
            | "to hsl"
            | "в hsl"
    ) || matches!(mapped.as_str(), "to hex" | "in hex" | "to rgb" | "to hsl");
    valid.then_some("")
}

fn extract_color_args<'a>(lower: &'a str, en_kw: &str, ru_kw: &str) -> Option<&'a str> {
    let rest = lower
        .strip_prefix(en_kw)
        .or_else(|| lower.strip_prefix(ru_kw))?;
    let first = rest.chars().next()?;
    if first != '(' && first != ' ' {
        return None;
    }

    let body = rest.trim_start();
    if let Some(after_open) = body.strip_prefix('(') {
        let (inner, after) = after_open.split_once(')')?;
        strip_color_conversion_suffix(after)?;
        return Some(inner);
    }

    let mut split_pos: Option<usize> = None;
    for sep in ["->", "=>", "→", " to ", " in ", " в ", " ещ ", " шт "] {
        if let Some(pos) = body.find(sep) {
            if split_pos.is_none_or(|best| pos < best) {
                split_pos = Some(pos);
            }
        }
    }
    if let Some(pos) = split_pos {
        strip_color_conversion_suffix(&body[pos..])?;
        Some(&body[..pos])
    } else {
        Some(body)
    }
}

fn parse_rgb_color(s: &str) -> Option<(u8, u8, u8)> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let inner = extract_color_args(&lower, "rgb", "кпи")?;

    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let r = parts[0].parse::<u8>().ok()?;
    let g = parts[1].parse::<u8>().ok()?;
    let b = parts[2].parse::<u8>().ok()?;
    Some((r, g, b))
}

fn parse_hsl_color(s: &str) -> Option<(f64, f64, f64)> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let inner = extract_color_args(&lower, "hsl", "рыд")?;

    let parts: Vec<&str> = inner
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 3 {
        return None;
    }
    let h_str = parts[0]
        .strip_suffix("deg")
        .or_else(|| parts[0].strip_suffix('°'))
        .unwrap_or(parts[0]);
    let s_str = parts[1].strip_suffix('%').unwrap_or(parts[1]);
    let l_str = parts[2].strip_suffix('%').unwrap_or(parts[2]);

    let h = h_str.parse::<f64>().ok()?;
    let sat = s_str.parse::<f64>().ok()?;
    let lig = l_str.parse::<f64>().ok()?;
    if !h.is_finite() || !(0.0..=100.0).contains(&sat) || !(0.0..=100.0).contains(&lig) {
        return None;
    }
    Some((h, sat, lig))
}

fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (u16, u8, u8) {
    let rf = f64::from(r) / 255.0;
    let gf = f64::from(g) / 255.0;
    let bf = f64::from(b) / 255.0;

    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;
    let light = f64::midpoint(max, min);

    let sat = if delta == 0.0 {
        0.0
    } else {
        delta / (1.0 - (2.0 * light - 1.0).abs())
    };

    let h_deg = if delta == 0.0 {
        0.0
    } else if (max - rf).abs() < f64::EPSILON {
        60.0 * (((gf - bf) / delta).rem_euclid(6.0))
    } else if (max - gf).abs() < f64::EPSILON {
        60.0 * ((bf - rf) / delta + 2.0)
    } else {
        60.0 * ((rf - gf) / delta + 4.0)
    };

    let h_out = (h_deg.round() as u16) % 360;
    let s_out = (sat * 100.0).round().clamp(0.0, 100.0) as u8;
    let l_out = (light * 100.0).round().clamp(0.0, 100.0) as u8;
    (h_out, s_out, l_out)
}

fn hsl_to_rgb(hue: f64, sat_pct: f64, light_pct: f64) -> (u8, u8, u8) {
    let hue = hue.rem_euclid(360.0);
    let sat = sat_pct / 100.0;
    let light = light_pct / 100.0;

    let chroma = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let sec = chroma * (1.0 - ((hue / 60.0).rem_euclid(2.0) - 1.0).abs());
    let offset = light - chroma / 2.0;

    let (r1, g1, b1) = if hue < 60.0 {
        (chroma, sec, 0.0)
    } else if hue < 120.0 {
        (sec, chroma, 0.0)
    } else if hue < 180.0 {
        (0.0, chroma, sec)
    } else if hue < 240.0 {
        (0.0, sec, chroma)
    } else if hue < 300.0 {
        (sec, 0.0, chroma)
    } else {
        (chroma, 0.0, sec)
    };

    let to_u8 = |v: f64| ((v + offset) * 255.0).round().clamp(0.0, 255.0) as u8;
    (to_u8(r1), to_u8(g1), to_u8(b1))
}

/// Evaluates Unix chmod queries:
/// - `chmod 755` / `chmod 0755` / `права 755` / `срьщв 755` -> `rwxr-xr-x`
/// - `rwxr-xr-x` (with optional `to chmod` / `в права` / `в число`) -> `755`
pub fn eval_chmod(query: &str) -> Option<CalcRow> {
    let trimmed = normalize_spaces(query);
    if trimmed.is_empty() {
        return None;
    }

    // 1. Keyword-prefixed chmod: octal -> symbolic (`chmod 755`, `права 0755`, `срьщв 644`, `чмод 755`)
    //    or symbolic -> octal (`chmod rwxr-xr-x`, `чмод rwxr-xr-x`).
    if let Some((kw, rest)) = trimmed.split_once(' ') {
        let kw_lower: String = kw.chars().flat_map(char::to_lowercase).collect();
        if matches!(kw_lower.as_str(), "chmod" | "права" | "срьщв" | "чмод") {
            let arg = rest.trim();
            if (arg.len() == 3 || arg.len() == 4) && arg.bytes().all(|b| (b'0'..=b'7').contains(&b))
            {
                let (special, u, g, o) = if arg.len() == 4 {
                    let b = arg.as_bytes();
                    (b[0] - b'0', b[1] - b'0', b[2] - b'0', b[3] - b'0')
                } else {
                    let b = arg.as_bytes();
                    (0, b[0] - b'0', b[1] - b'0', b[2] - b'0')
                };

                let u_sym = triad_symbolic(u, (special & 4) != 0, 's', 'S');
                let g_sym = triad_symbolic(g, (special & 2) != 0, 's', 'S');
                let o_sym = triad_symbolic(o, (special & 1) != 0, 't', 'T');
                let full = format!("{u_sym}{g_sym}{o_sym}");
                let oct4 = format!("{special}{u}{g}{o}");

                return Some(CalcRow {
                    id: "calc:chmod:sym".to_owned(),
                    title: full.clone(),
                    subtitle: format!("chmod {oct4} · owner {u_sym}, group {g_sym}, other {o_sym}"),
                    copy_text: full,
                    fill_text: None,
                });
            }
            if let Some(row) = parse_symbolic_chmod(arg, true) {
                return Some(row);
            }
        }
    }

    // 2. Symbolic -> octal (`rwxr-xr-x`, `rwxr-xr-x to chmod`, `rwxr-xr-x->chmod`, `rwxr-xr-x в права`)
    let (sym, suffix) = split_chmod_sym_and_suffix(&trimmed);

    if !suffix.is_empty() && !is_chmod_target_suffix(suffix) {
        return None;
    }

    parse_symbolic_chmod(sym, !suffix.is_empty())
}

fn split_chmod_sym_and_suffix(s: &str) -> (&str, &str) {
    if let Some((head, tail)) = s.split_once(' ') {
        return (head, tail.trim());
    }
    for arrow in ["->", "=>", "→"] {
        if let Some(pos) = s.find(arrow) {
            return (&s[..pos], &s[pos..]);
        }
    }
    (s, "")
}

fn parse_symbolic_chmod(sym: &str, allow_all_dashes: bool) -> Option<CalcRow> {
    let bytes = sym.as_bytes();
    if bytes.len() != 9 {
        return None;
    }

    let mut has_perm = false;
    let mut digits = [0u8; 3];
    for (idx, chunk) in bytes.chunks_exact(3).enumerate() {
        let mut val = 0u8;
        match chunk[0] {
            b'r' => {
                val |= 4;
                has_perm = true;
            }
            b'-' => {}
            _ => return None,
        }
        match chunk[1] {
            b'w' => {
                val |= 2;
                has_perm = true;
            }
            b'-' => {}
            _ => return None,
        }
        match chunk[2] {
            b'x' => {
                val |= 1;
                has_perm = true;
            }
            b'-' => {}
            _ => return None,
        }
        digits[idx] = val;
    }

    // Standalone `---------` should not false-positive on dashed dividers.
    if !has_perm && !allow_all_dashes {
        return None;
    }

    let oct3 = format!("{}{}{}", digits[0], digits[1], digits[2]);
    Some(CalcRow {
        id: "calc:chmod:oct".to_owned(),
        title: oct3.clone(),
        subtitle: format!("chmod 0{oct3} · {sym}"),
        copy_text: oct3.clone(),
        fill_text: Some(oct3),
    })
}

fn triad_symbolic(bits: u8, special: bool, exec_ch: char, no_exec_ch: char) -> String {
    let mut s = String::with_capacity(3);
    s.push(if (bits & 4) != 0 { 'r' } else { '-' });
    s.push(if (bits & 2) != 0 { 'w' } else { '-' });
    let has_x = (bits & 1) != 0;
    s.push(match (has_x, special) {
        (true, true) => exec_ch,
        (false, true) => no_exec_ch,
        (true, false) => 'x',
        (false, false) => '-',
    });
    s
}

fn is_chmod_target_suffix(suffix: &str) -> bool {
    let lower: String = suffix.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);
    if let Some(target) = lower
        .strip_prefix("->")
        .or_else(|| lower.strip_prefix("=>"))
        .or_else(|| lower.strip_prefix('→'))
    {
        let t = target.trim();
        let t_mapped = if has_cyrillic(t) {
            ru_to_en_layout(t)
        } else {
            t.to_owned()
        };
        return matches!(t, "chmod" | "octal" | "oct" | "права" | "число" | "8" | "чмод")
            || matches!(t_mapped.as_str(), "chmod" | "oct" | "octal");
    }

    let mapped = if has_cyrillic(&lower) {
        ru_to_en_layout(&lower)
    } else {
        lower.clone()
    };

    matches!(
        lower.as_str(),
        "to chmod"
            | "in chmod"
            | "to octal"
            | "to oct"
            | "в chmod"
            | "в права"
            | "в число"
            | "в 8"
    ) || matches!(mapped.as_str(), "to chmod" | "in chmod" | "to oct")
}

/// Evaluates aspect ratio queries:
/// `ratio 2560 1440`, `ratio 2560x1440`, `ratio 2560:1440`, `aspect 1920 1080`,
/// `соотношение 2560 1440`, `соотношение 2560х1440`, `пропорция 1920 1080`, `кфешщ 2560 1440`.
pub fn eval_ratio(query: &str) -> Option<CalcRow> {
    let trimmed = normalize_spaces(query);
    let (kw, rest) = trimmed.split_once(' ')?;
    let kw_lower: String = kw.chars().flat_map(char::to_lowercase).collect();
    let kw_lower = fold_yo(&kw_lower);
    let kw_mapped = if has_cyrillic(&kw_lower) {
        ru_to_en_layout(&kw_lower)
    } else {
        kw_lower.clone()
    };

    let is_ratio_kw = matches!(
        kw_lower.as_str(),
        "ratio" | "aspect" | "соотношение" | "пропорция" | "пропорции"
    ) || matches!(kw_mapped.as_str(), "ratio" | "aspect");
    if !is_ratio_kw {
        return None;
    }

    let rest = if kw_lower == "aspect" || kw_mapped == "aspect" {
        rest.strip_prefix("ratio ")
            .or_else(|| rest.strip_prefix("RATIO "))
            .unwrap_or(rest)
    } else {
        rest
    };

    let parts: Vec<&str> = rest
        .split(['x', 'X', 'х', 'Х', '×', ':', '/', ' '])
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() != 2 {
        return None;
    }

    let w = parts[0].parse::<u64>().ok()?;
    let h = parts[1].parse::<u64>().ok()?;
    if w == 0 || h == 0 {
        return None;
    }

    let g = gcd_u64(w, h);
    let rw = w / g;
    let rh = h / g;
    let ratio_str = format!("{rw}:{rh}");
    let decimal = format_decimal_4(w as f64 / h as f64);

    Some(CalcRow {
        id: "calc:ratio".to_owned(),
        title: ratio_str.clone(),
        subtitle: format!("{w} × {h} · {decimal}:1"),
        copy_text: ratio_str,
        fill_text: None,
    })
}

fn gcd_u64(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn format_decimal_4(x: f64) -> String {
    let mut s = format!("{x:.4}");
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn color_relaxed_rgb_and_hsl_variants() {
        for q in [
            "rgb(255, 0, 128)",
            "rgb (255, 0, 128)",
            "rgb 255 0 128",
            "rgb 255, 0, 128",
            "кпи 255 0 128",
            "кпи (255, 0, 128)",
            "rgb 255 0 128->hex",
            "rgb 255 0 128 => hex",
            "rgb 255, 0, 128 to hex",
            "rgb 255 0 128 в хекс",
            "rgb(255, 0, 128)->hex",
        ] {
            let rows = eval_color(q);
            assert_eq!(rows.len(), 1, "query {q:?}");
            assert_eq!(rows[0].title, "#FF0080", "query {q:?}");
        }

        for q in [
            "hsl(120, 100%, 50%)",
            "hsl (120, 100%, 50%)",
            "hsl 120 100% 50%",
            "hsl 120, 100%, 50%",
            "рыд 120 100% 50%",
            "hsl 120 100% 50%->hex",
            "hsl 120, 100%, 50% в хекс",
        ] {
            let rows = eval_color(q);
            assert_eq!(rows.len(), 1, "query {q:?}");
            assert_eq!(rows[0].title, "#00FF00", "query {q:?}");
        }

        assert_eq!(eval_color("rgb fusion"), Vec::new());
        assert_eq!(eval_color("hsl color"), Vec::new());
    }

    #[test]
    fn chmod_and_ratio_spacing_variants() {
        assert_eq!(eval_chmod("chmod  755").unwrap().title, "rwxr-xr-x");
        assert_eq!(eval_chmod("чмод 755").unwrap().title, "rwxr-xr-x");
        assert_eq!(eval_chmod("chmod rwxr-xr-x").unwrap().title, "755");
        assert_eq!(eval_chmod("чмод rwxr-xr-x").unwrap().title, "755");
        assert_eq!(eval_chmod("rwxr-xr-x->chmod").unwrap().title, "755");
        assert_eq!(eval_chmod("rwxr-xr-x=>oct").unwrap().title, "755");

        assert_eq!(eval_ratio("ratio 1920 x 1080").unwrap().title, "16:9");
        assert_eq!(eval_ratio("ratio 1920 : 1080").unwrap().title, "16:9");
        assert_eq!(eval_ratio("ratio 1920 × 1080").unwrap().title, "16:9");
        assert_eq!(eval_ratio("aspect ratio 1920 1080").unwrap().title, "16:9");
    }
}
