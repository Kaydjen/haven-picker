//! Download time / bandwidth calculator and offline unit conversions across 10 categories
//! with English, Russian (including inflections), and wrong-keyboard-layout support.

use std::f64::consts::PI;

use crate::eval::CalcRow;
use crate::format::{format_float, group_digits};
use crate::math::eval_expr;
use crate::normalize::{
    fold_yo, has_cyrillic, normalize_spaces, ru_to_en_layout, strip_thousands_separators,
};

// ---------------------------------------------------------------------------
// Download time / bandwidth calculator
// ---------------------------------------------------------------------------

/// Evaluates download time queries such as:
/// `50 GB / 100 Mbps`, `50 гб при 100 мбит`, `10 GiB @ 50 MB/s`, `500 мб при 20 мбит/с`.
pub fn eval_download_time(query: &str) -> Option<CalcRow> {
    let trimmed = normalize_spaces(query);
    if trimmed.is_empty() {
        return None;
    }

    // Try explicit keyword/symbol separators first (` at `, ` @ `, `@`, ` при `, ` на `, ` фе `).
    let lower: String = trimmed.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);

    for sep in [" at ", " @ ", "@", " при ", " на ", " фе "] {
        if let Some((lhs, rhs)) = lower.split_once(sep) {
            if let Some(row) = try_download_pair(lhs.trim(), rhs.trim()) {
                return Some(row);
            }
        }
    }

    // Try `/` splits from left to right so `50 GB / 50 MB/s` splits at the first `/`.
    for (idx, _) in lower.match_indices('/') {
        let lhs = lower[..idx].trim();
        let rhs = lower[idx + 1..].trim();
        if lhs.is_empty() || rhs.is_empty() {
            continue;
        }
        if let Some(row) = try_download_pair(lhs, rhs) {
            return Some(row);
        }
    }

    None
}

fn try_download_pair(lhs: &str, rhs: &str) -> Option<CalcRow> {
    let (size_val, size_unit_str) = split_value_and_unit(lhs)?;
    let (speed_val, speed_unit_str) = split_value_and_unit(rhs)?;
    if size_val <= 0.0 || speed_val <= 0.0 {
        return None;
    }

    let (bytes_per_size_unit, size_sym) = lookup_data_size_unit(&size_unit_str)?;
    let (bytes_per_sec_unit, speed_sym) = lookup_bandwidth_unit(&speed_unit_str)?;

    let total_bytes = size_val * bytes_per_size_unit;
    let bytes_per_sec = speed_val * bytes_per_sec_unit;
    if bytes_per_sec <= 0.0 {
        return None;
    }

    let secs = total_bytes / bytes_per_sec;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }

    let duration = format_duration(secs);
    let (size_disp, _) = format_float(size_val)?;
    let (speed_disp, _) = format_float(speed_val)?;
    let secs_disp = if secs >= 1.0 && (secs - secs.round()).abs() < 1e-6 {
        group_digits(&(secs.round() as u64).to_string())
    } else {
        format_float(secs).map_or_else(|| format!("{secs:.2}"), |(d, _)| d)
    };

    Some(CalcRow {
        id: "calc:download".to_owned(),
        title: duration.clone(),
        subtitle: format!("{size_disp} {size_sym} at {speed_disp} {speed_sym} · {secs_disp} s"),
        copy_text: duration,
        fill_text: None,
    })
}

fn lookup_data_size_unit(raw: &str) -> Option<(f64, &'static str)> {
    let u = raw.trim().to_lowercase();
    match_data_size_unit(&u).or_else(|| {
        if has_cyrillic(&u) {
            match_data_size_unit(&ru_to_en_layout(&u))
        } else {
            None
        }
    })
}

fn match_data_size_unit(u: &str) -> Option<(f64, &'static str)> {
    Some(match u {
        "b" | "byte" | "bytes" | "б" | "байт" | "байта" | "байтов" => (1.0, "B"),
        "kb" | "кб" => (1e3, "KB"),
        "mb" | "мб" => (1e6, "MB"),
        "gb" | "гб" => (1e9, "GB"),
        "tb" | "тб" => (1e12, "TB"),
        "pb" | "пб" => (1e15, "PB"),
        "kib" | "киб" => (1024.0, "KiB"),
        "mib" | "миб" => (1_048_576.0, "MiB"),
        "gib" | "гиб" => (1_073_741_824.0, "GiB"),
        "tib" | "тиб" => (1_099_511_627_776.0, "TiB"),
        "bit" | "bits" | "бит" | "бита" | "битов" => (0.125, "bit"),
        "kbit" | "kbits" | "кбит" => (125.0, "Kbit"),
        "mbit" | "mbits" | "мбит" => (125_000.0, "Mbit"),
        "gbit" | "gbits" | "гбит" => (125_000_000.0, "Gbit"),
        other => {
            if other.starts_with("килобайт") || other.starts_with("kilobyte") {
                (1e3, "KB")
            } else if other.starts_with("мегабайт") || other.starts_with("megabyte") {
                (1e6, "MB")
            } else if other.starts_with("гигабайт") || other.starts_with("gigabyte") {
                (1e9, "GB")
            } else if other.starts_with("терабайт") || other.starts_with("terabyte") {
                (1e12, "TB")
            } else {
                return None;
            }
        }
    })
}

fn normalize_unit_slash(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    if !lower.contains('/') {
        return lower;
    }
    lower
        .split('/')
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("/")
}

fn lookup_bandwidth_unit(raw: &str) -> Option<(f64, &'static str)> {
    let u = normalize_unit_slash(raw);
    match_bandwidth_unit(&u).or_else(|| {
        if has_cyrillic(&u) {
            match_bandwidth_unit(&ru_to_en_layout(&u))
        } else {
            None
        }
    })
}

fn match_bandwidth_unit(u: &str) -> Option<(f64, &'static str)> {
    Some(match u {
        // Bits per second (1 byte = 8 bits)
        "bps" | "bit/s" | "bits/s" | "b/s_bit" | "бит/с" | "бит/сек" => (0.125, "bps"),
        "kbps" | "kbit/s" | "kbit" | "кбит/с" | "кбит/сек" | "кбит" => (125.0, "Kbps"),
        "mbps" | "mbit/s" | "mbit" | "мбит/с" | "мбит/сек" | "мбит" => (125_000.0, "Mbps"),
        "gbps" | "gbit/s" | "gbit" | "гбит/с" | "гбит/сек" | "гбит" => (125_000_000.0, "Gbps"),
        "tbps" | "tbit/s" | "тбит/с" => (125_000_000_000.0, "Tbps"),
        // Bytes per second (SI)
        "b/s" | "bytes/s" | "б/с" | "байт/с" => (1.0, "B/s"),
        "kb/s" | "кб/с" | "кбайт/с" => (1e3, "KB/s"),
        "mb/s" | "мб/с" | "мбайт/с" => (1e6, "MB/s"),
        "gb/s" | "гб/с" | "гбайт/с" => (1e9, "GB/s"),
        // Bytes per second (IEC)
        "kib/s" | "киб/с" => (1024.0, "KiB/s"),
        "mib/s" | "миб/с" => (1_048_576.0, "MiB/s"),
        "gib/s" | "гиб/с" => (1_073_741_824.0, "GiB/s"),
        _ => return None,
    })
}

/// Formats a positive duration in seconds into a readable `Xd Yh Zm Ws` string.
pub fn format_duration(secs: f64) -> String {
    if secs < 1.0 {
        let ms = (secs * 1000.0).round();
        if ms >= 1.0 {
            return format!("{ms:.0} ms");
        }
        return format!("{secs:.3} s");
    }
    if secs < 60.0 {
        if (secs - secs.round()).abs() < 1e-3 {
            return format!("{:.0} s", secs.round());
        }
        return format!("{secs:.1} s");
    }

    let total = secs.round() as u64;
    let d = total / 86_400;
    let h = (total % 86_400) / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;

    let mut parts = Vec::new();
    if d > 0 {
        parts.push(format!("{d}d"));
    }
    if h > 0 {
        parts.push(format!("{h}h"));
    }
    if m > 0 {
        parts.push(format!("{m}m"));
    }
    if s > 0 || parts.is_empty() {
        parts.push(format!("{s}s"));
    }
    parts.join(" ")
}

// ---------------------------------------------------------------------------
// Offline Unit Conversions (10 categories)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Category {
    Length,
    Mass,
    Temperature,
    Data,
    Time,
    Speed,
    Area,
    Volume,
    Angle,
    Energy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TempScale {
    Celsius,
    Fahrenheit,
    Kelvin,
}

#[derive(Debug, Clone, Copy)]
struct UnitDef {
    category: Category,
    symbol: &'static str,
    /// Factor to convert 1 of this unit into the category's base unit (unused for Temperature).
    factor: f64,
    temp: Option<TempScale>,
}

const fn linear(category: Category, symbol: &'static str, factor: f64) -> UnitDef {
    UnitDef {
        category,
        symbol,
        factor,
        temp: None,
    }
}

const fn temp(symbol: &'static str, scale: TempScale) -> UnitDef {
    UnitDef {
        category: Category::Temperature,
        symbol,
        factor: 1.0,
        temp: Some(scale),
    }
}

/// Evaluates unit conversion queries: `<val> <from_unit> [to|in|into|as|->|=>|в|во|как|ещ|шт] <to_unit>`.
pub fn eval_unit_conversion(query: &str) -> Option<CalcRow> {
    let trimmed = normalize_spaces(query);
    if trimmed.is_empty() {
        return None;
    }
    let lower: String = trimmed.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);

    let (lhs, rhs) = split_conversion_connector(&lower)?;
    let (val, from_unit_str) = split_value_and_unit(lhs.trim())?;
    let to_unit_str = rhs.trim();
    if to_unit_str.is_empty() {
        return None;
    }

    let from_candidates = lookup_units(&from_unit_str);
    let to_candidates = lookup_units(to_unit_str);
    if from_candidates.is_empty() || to_candidates.is_empty() {
        return None;
    }

    // Pair resolution by shared category (disambiguates e.g. Cyrillic `с` = Celsius vs Second).
    let mut matched: Option<(UnitDef, UnitDef)> = None;
    'outer: for &fu in &from_candidates {
        for &tu in &to_candidates {
            if fu.category == tu.category {
                matched = Some((fu, tu));
                break 'outer;
            }
        }
    }
    let (from_u, to_u) = matched?;

    let result = convert_value(val, from_u, to_u);
    let (res_disp, res_plain) = format_float(result)?;
    let (val_disp, _) = format_float(val)?;

    // Human-readable time breakdown when converting smaller time units (ms/s/min) to h/d/w
    // and the result has a fractional part (e.g. `10000 sec to h` -> `2h 46m 40s`).
    if from_u.category == Category::Time
        && from_u.factor <= 60.0
        && to_u.factor >= 3600.0
        && result > 0.0
        && (result - result.round()).abs() > 1e-6
    {
        let total_secs = val * from_u.factor;
        let human = format_duration(total_secs);
        return Some(CalcRow {
            id: "calc:unit".to_owned(),
            title: human.clone(),
            subtitle: format!("{res_disp} {} · {val_disp} {}", to_u.symbol, from_u.symbol),
            copy_text: human,
            fill_text: Some(res_plain),
        });
    }

    Some(CalcRow {
        id: "calc:unit".to_owned(),
        title: format!("{res_disp} {}", to_u.symbol),
        subtitle: format!("{val_disp} {} = {res_disp} {}", from_u.symbol, to_u.symbol),
        copy_text: res_plain.clone(),
        fill_text: Some(res_plain),
    })
}

fn convert_value(val: f64, from: UnitDef, to: UnitDef) -> f64 {
    if let (Some(fs), Some(ts)) = (from.temp, to.temp) {
        let celsius = match fs {
            TempScale::Celsius => val,
            TempScale::Fahrenheit => (val - 32.0) * 5.0 / 9.0,
            TempScale::Kelvin => val - 273.15,
        };
        return match ts {
            TempScale::Celsius => celsius,
            TempScale::Fahrenheit => celsius * 9.0 / 5.0 + 32.0,
            TempScale::Kelvin => celsius + 273.15,
        };
    }
    val * from.factor / to.factor
}

fn split_conversion_connector(s: &str) -> Option<(&str, &str)> {
    let mut best: Option<(usize, usize)> = None;
    for sep in [
        " to ", " in ", " into ", " as ", " в ", " во ", " как ", " ещ ", " шт ", "->", "=>", "→",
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

/// Splits `<number_or_expr> <unit>` or `<number><unit>` (e.g. `100 km`, `100km`, `-40 C`,
/// `10 000 сек`, `(10+5) m`, `1,5 кг`, `25°c`).
fn split_value_and_unit(s: &str) -> Option<(f64, String)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }

    // Case 1: Space-separated `<num_part> <unit_part>` (try last 2 words for `fl oz` / `кв. м`,
    // then last 1 word).
    if let Some((head, tail)) = s.rsplit_once(' ') {
        if let Some(val) = parse_numeric_lhs(head) {
            if !tail.is_empty() && tail.chars().any(|c| c.is_alphabetic() || c == '°') {
                return Some((val, tail.to_owned()));
            }
        }
    }

    // Case 2: Attached `<num><unit>` (e.g. `100km`, `-40c`, `25°c`, `10m2`, `50gb`).
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    if i < chars.len() && matches!(chars[i], '+' | '-' | '−') {
        i += 1;
    }
    let num_start = i;
    let mut has_dot = false;
    while i < chars.len() {
        let c = chars[i];
        if c.is_ascii_digit() || c == '_' {
            i += 1;
        } else if matches!(c, '.' | ',')
            && !has_dot
            && i + 1 < chars.len()
            && chars[i + 1].is_ascii_digit()
        {
            has_dot = true;
            i += 1;
        } else {
            break;
        }
    }
    if i > num_start && i < chars.len() {
        let num_str: String = chars[..i].iter().collect();
        let unit_str: String = chars[i..].iter().collect();
        let unit_trimmed = unit_str.trim();
        if !unit_trimmed.is_empty() && unit_trimmed.chars().any(|c| c.is_alphabetic() || c == '°') {
            if let Some(val) = parse_numeric_lhs(&num_str) {
                return Some((val, unit_trimmed.to_owned()));
            }
        }
    }

    None
}

fn parse_numeric_lhs(raw: &str) -> Option<f64> {
    let cleaned = strip_thousands_separators(raw.trim())
        .replace('−', "-")
        .replace(',', ".");
    if let Ok(v) = cleaned.parse::<f64>() {
        return v.is_finite().then_some(v);
    }
    // Fallback to math evaluator for simple parenthesized/arithmetic LHS like `(10+5)`.
    let outcome = eval_expr(&cleaned)?;
    let v = outcome.val.as_f64();
    v.is_finite().then_some(v)
}

fn lookup_units(raw: &str) -> Vec<UnitDef> {
    let norm = normalize_unit_slash(raw);
    let direct = match_units_exact(&norm);
    if !direct.is_empty() {
        return direct;
    }
    if has_cyrillic(&norm) {
        let mapped = ru_to_en_layout(&norm);
        return match_units_exact(&mapped);
    }
    Vec::new()
}

fn match_units_exact(u: &str) -> Vec<UnitDef> {
    let mut out = Vec::new();

    // Ambiguous Cyrillic single-letter tokens that can belong to more than one category:
    // `с` = Celsius or Second.
    if u == "с" {
        out.push(temp("°C", TempScale::Celsius));
        out.push(linear(Category::Time, "s", 1.0));
        return out;
    }

    // Length (base: meter)
    let len = match u {
        "mm" | "мм" => Some(linear(Category::Length, "mm", 0.001)),
        "cm" | "см" => Some(linear(Category::Length, "cm", 0.01)),
        "m" | "м" => Some(linear(Category::Length, "m", 1.0)),
        "km" | "км" => Some(linear(Category::Length, "km", 1000.0)),
        "in" | "inch" | "inches" => Some(linear(Category::Length, "in", 0.0254)),
        "ft" | "foot" | "feet" => Some(linear(Category::Length, "ft", 0.3048)),
        "yd" | "yard" | "yards" => Some(linear(Category::Length, "yd", 0.9144)),
        "mi" | "mile" | "miles" => Some(linear(Category::Length, "mi", 1609.344)),
        "nmi" => Some(linear(Category::Length, "nmi", 1852.0)),
        other => {
            if other.starts_with("millimeter")
                || other.starts_with("millimetre")
                || other.starts_with("миллиметр")
            {
                Some(linear(Category::Length, "mm", 0.001))
            } else if other.starts_with("centimeter")
                || other.starts_with("centimetre")
                || other.starts_with("сантиметр")
            {
                Some(linear(Category::Length, "cm", 0.01))
            } else if other.starts_with("kilometer")
                || other.starts_with("kilometre")
                || other.starts_with("километр")
            {
                Some(linear(Category::Length, "km", 1000.0))
            } else if other.starts_with("meter")
                || other.starts_with("metre")
                || other.starts_with("метр")
            {
                Some(linear(Category::Length, "m", 1.0))
            } else if other.starts_with("дюйм") {
                Some(linear(Category::Length, "in", 0.0254))
            } else if other.starts_with("фут") {
                Some(linear(Category::Length, "ft", 0.3048))
            } else if other.starts_with("ярд") {
                Some(linear(Category::Length, "yd", 0.9144))
            } else if other.starts_with("мил") && !other.starts_with("милл") {
                Some(linear(Category::Length, "mi", 1609.344))
            } else {
                None
            }
        }
    };
    if let Some(d) = len {
        out.push(d);
    }

    // Mass (base: gram)
    let mass = match u {
        "mg" | "мг" => Some(linear(Category::Mass, "mg", 0.001)),
        "g" | "gr" | "г" | "гр" => Some(linear(Category::Mass, "g", 1.0)),
        "kg" | "кг" => Some(linear(Category::Mass, "kg", 1000.0)),
        "t" | "ton" | "tons" | "т" => Some(linear(Category::Mass, "t", 1_000_000.0)),
        "oz" => Some(linear(Category::Mass, "oz", 28.349_523_125)),
        "lb" | "lbs" => Some(linear(Category::Mass, "lb", 453.592_37)),
        other => {
            if other.starts_with("milligram") || other.starts_with("миллиграмм") {
                Some(linear(Category::Mass, "mg", 0.001))
            } else if other.starts_with("kilogram") || other.starts_with("килограмм") {
                Some(linear(Category::Mass, "kg", 1000.0))
            } else if other.starts_with("gram") || other.starts_with("грамм") {
                Some(linear(Category::Mass, "g", 1.0))
            } else if other.starts_with("tonne") || other.starts_with("тонн") {
                Some(linear(Category::Mass, "t", 1_000_000.0))
            } else if other.starts_with("ounce") || other.starts_with("унц") {
                Some(linear(Category::Mass, "oz", 28.349_523_125))
            } else if other.starts_with("pound") || other.starts_with("фунт") {
                Some(linear(Category::Mass, "lb", 453.592_37))
            } else {
                None
            }
        }
    };
    if let Some(d) = mass {
        out.push(d);
    }

    // Temperature (affine)
    let tmp = match u {
        "c" | "°c" | "celsius" | "ц" | "°с" => Some(temp("°C", TempScale::Celsius)),
        "f" | "°f" | "fahrenheit" | "ф" | "°ф" => Some(temp("°F", TempScale::Fahrenheit)),
        "k" | "kelvin" | "kelvins" | "к" => Some(temp("K", TempScale::Kelvin)),
        other => {
            if other.starts_with("цельс") {
                Some(temp("°C", TempScale::Celsius))
            } else if other.starts_with("фаренг") {
                Some(temp("°F", TempScale::Fahrenheit))
            } else if other.starts_with("кельв") {
                Some(temp("K", TempScale::Kelvin))
            } else {
                None
            }
        }
    };
    if let Some(d) = tmp {
        out.push(d);
    }

    // Data (base: byte)
    let data = match u {
        "bit" | "bits" | "бит" | "бита" | "битов" => Some(linear(Category::Data, "bit", 0.125)),
        "b" | "byte" | "bytes" | "б" | "байт" | "байта" | "байтов" => {
            Some(linear(Category::Data, "B", 1.0))
        }
        "kb" | "кб" => Some(linear(Category::Data, "KB", 1e3)),
        "mb" | "мб" => Some(linear(Category::Data, "MB", 1e6)),
        "gb" | "гб" => Some(linear(Category::Data, "GB", 1e9)),
        "tb" | "тб" => Some(linear(Category::Data, "TB", 1e12)),
        "pb" | "пб" => Some(linear(Category::Data, "PB", 1e15)),
        "kib" | "киб" => Some(linear(Category::Data, "KiB", 1024.0)),
        "mib" | "миб" => Some(linear(Category::Data, "MiB", 1_048_576.0)),
        "gib" | "гиб" => Some(linear(Category::Data, "GiB", 1_073_741_824.0)),
        "tib" | "тиб" => Some(linear(Category::Data, "TiB", 1_099_511_627_776.0)),
        "kbit" | "kbits" | "кбит" => Some(linear(Category::Data, "Kbit", 125.0)),
        "mbit" | "mbits" | "мбит" => Some(linear(Category::Data, "Mbit", 125_000.0)),
        "gbit" | "gbits" | "гбит" => Some(linear(Category::Data, "Gbit", 125_000_000.0)),
        other => {
            if other.starts_with("kilobyte") || other.starts_with("килобайт") {
                Some(linear(Category::Data, "KB", 1e3))
            } else if other.starts_with("megabyte") || other.starts_with("мегабайт") {
                Some(linear(Category::Data, "MB", 1e6))
            } else if other.starts_with("gigabyte") || other.starts_with("гигабайт") {
                Some(linear(Category::Data, "GB", 1e9))
            } else if other.starts_with("terabyte") || other.starts_with("терабайт") {
                Some(linear(Category::Data, "TB", 1e12))
            } else if other.starts_with("petabyte") || other.starts_with("петабайт") {
                Some(linear(Category::Data, "PB", 1e15))
            } else if other.starts_with("kibibyte") || other.starts_with("кибибайт") {
                Some(linear(Category::Data, "KiB", 1024.0))
            } else if other.starts_with("mebibyte") || other.starts_with("мебибайт") {
                Some(linear(Category::Data, "MiB", 1_048_576.0))
            } else if other.starts_with("gibibyte") || other.starts_with("гибибайт") {
                Some(linear(Category::Data, "GiB", 1_073_741_824.0))
            } else if other.starts_with("tebibyte") || other.starts_with("тебибайт") {
                Some(linear(Category::Data, "TiB", 1_099_511_627_776.0))
            } else {
                None
            }
        }
    };
    if let Some(d) = data {
        out.push(d);
    }

    // Time (base: second)
    let time = match u {
        "ms" | "msec" | "мс" | "мсек" => Some(linear(Category::Time, "ms", 0.001)),
        "s" | "sec" | "secs" | "сек" => Some(linear(Category::Time, "s", 1.0)),
        "min" | "mins" | "мин" => Some(linear(Category::Time, "min", 60.0)),
        "h" | "hr" | "hrs" | "ч" => Some(linear(Category::Time, "h", 3600.0)),
        "d" | "д" => Some(linear(Category::Time, "d", 86_400.0)),
        "w" | "wk" | "wks" => Some(linear(Category::Time, "w", 604_800.0)),
        "y" | "yr" | "yrs" | "лет" => Some(linear(Category::Time, "y", 31_536_000.0)),
        other => {
            if other.starts_with("millisecond") || other.starts_with("миллисекунд") {
                Some(linear(Category::Time, "ms", 0.001))
            } else if other.starts_with("second") || other.starts_with("секунд") {
                Some(linear(Category::Time, "s", 1.0))
            } else if other.starts_with("minute") || other.starts_with("минут") {
                Some(linear(Category::Time, "min", 60.0))
            } else if other.starts_with("hour") || other.starts_with("час") {
                Some(linear(Category::Time, "h", 3600.0))
            } else if other.starts_with("day")
                || other.starts_with("дн")
                || other.starts_with("ден")
                || other.starts_with("сут")
            {
                Some(linear(Category::Time, "d", 86_400.0))
            } else if other.starts_with("week") || other.starts_with("нед") {
                Some(linear(Category::Time, "w", 604_800.0))
            } else if other.starts_with("year") || other.starts_with("год") {
                Some(linear(Category::Time, "y", 31_536_000.0))
            } else {
                None
            }
        }
    };
    if let Some(d) = time {
        out.push(d);
    }

    // Speed (base: m/s)
    let speed = match u {
        "m/s" | "mps" | "м/с" => Some(linear(Category::Speed, "m/s", 1.0)),
        "km/h" | "kmh" | "kph" | "км/ч" | "кмч" => {
            Some(linear(Category::Speed, "km/h", 1.0 / 3.6))
        }
        "mph" | "mi/h" | "миль/ч" => Some(linear(Category::Speed, "mph", 0.447_04)),
        "kt" | "kts" | "kn" | "узел" => Some(linear(Category::Speed, "kt", 1852.0 / 3600.0)),
        other => {
            if other.starts_with("knot") || other.starts_with("узл") {
                Some(linear(Category::Speed, "kt", 1852.0 / 3600.0))
            } else {
                None
            }
        }
    };
    if let Some(d) = speed {
        out.push(d);
    }

    // Area (base: m^2)
    let area = match u {
        "mm2" | "mm²" | "мм2" | "мм²" | "кв.мм" | "кв. мм" | "кв мм" => {
            Some(linear(Category::Area, "mm²", 1e-6))
        }
        "cm2" | "cm²" | "см2" | "см²" | "кв.см" | "кв. см" | "кв см" => {
            Some(linear(Category::Area, "cm²", 1e-4))
        }
        "m2" | "m²" | "sqm" | "м2" | "м²" | "кв.м" | "кв. м" | "кв м" => {
            Some(linear(Category::Area, "m²", 1.0))
        }
        "km2" | "km²" | "км2" | "км²" | "кв.км" | "кв. км" | "кв км" => {
            Some(linear(Category::Area, "km²", 1e6))
        }
        "ha" | "га" => Some(linear(Category::Area, "ha", 1e4)),
        "ft2" | "ft²" | "sqft" => Some(linear(Category::Area, "ft²", 0.092_903_04)),
        other => {
            if other.starts_with("hectare") || other.starts_with("гектар") {
                Some(linear(Category::Area, "ha", 1e4))
            } else if other.starts_with("acre") || other.starts_with("акр") {
                Some(linear(Category::Area, "acre", 4_046.856_422_4))
            } else {
                None
            }
        }
    };
    if let Some(d) = area {
        out.push(d);
    }

    // Volume (base: liter)
    let vol = match u {
        "ml" | "мл" => Some(linear(Category::Volume, "ml", 0.001)),
        "l" | "л" => Some(linear(Category::Volume, "L", 1.0)),
        "m3" | "m³" | "м3" | "м³" | "куб.м" | "куб. м" | "куб м" => {
            Some(linear(Category::Volume, "m³", 1000.0))
        }
        "gal" => Some(linear(Category::Volume, "gal", 3.785_411_784)),
        "floz" | "fl.oz" | "fl oz" => Some(linear(Category::Volume, "fl oz", 0.029_573_529_562_5)),
        "tbsp" => Some(linear(Category::Volume, "tbsp", 0.014_786_764_781_25)),
        "tsp" => Some(linear(Category::Volume, "tsp", 0.004_928_921_593_75)),
        other => {
            if other.starts_with("milliliter")
                || other.starts_with("millilitre")
                || other.starts_with("миллилитр")
            {
                Some(linear(Category::Volume, "ml", 0.001))
            } else if other.starts_with("liter")
                || other.starts_with("litre")
                || other.starts_with("литр")
            {
                Some(linear(Category::Volume, "L", 1.0))
            } else if other.starts_with("gallon") || other.starts_with("галлон") {
                Some(linear(Category::Volume, "gal", 3.785_411_784))
            } else if other.starts_with("cup") || other.starts_with("чашк") {
                Some(linear(Category::Volume, "cup", 0.236_588_236_5))
            } else if other.starts_with("tablespoon") {
                Some(linear(Category::Volume, "tbsp", 0.014_786_764_781_25))
            } else if other.starts_with("teaspoon") {
                Some(linear(Category::Volume, "tsp", 0.004_928_921_593_75))
            } else {
                None
            }
        }
    };
    if let Some(d) = vol {
        out.push(d);
    }

    // Angle (base: degree)
    let angle = match u {
        "deg" | "degs" | "°" => Some(linear(Category::Angle, "deg", 1.0)),
        "rad" | "rads" => Some(linear(Category::Angle, "rad", 180.0 / PI)),
        "grad" | "gon" => Some(linear(Category::Angle, "grad", 0.9)),
        "rev" => Some(linear(Category::Angle, "turn", 360.0)),
        other => {
            if other.starts_with("degree") || other.starts_with("град") {
                Some(linear(Category::Angle, "deg", 1.0))
            } else if other.starts_with("radian") || other.starts_with("рад") {
                Some(linear(Category::Angle, "rad", 180.0 / PI))
            } else if other.starts_with("turn") || other.starts_with("оборот") {
                Some(linear(Category::Angle, "turn", 360.0))
            } else {
                None
            }
        }
    };
    if let Some(d) = angle {
        out.push(d);
    }

    // Energy (base: joule)
    let energy = match u {
        "j" | "дж" => Some(linear(Category::Energy, "J", 1.0)),
        "kj" | "кдж" => Some(linear(Category::Energy, "kJ", 1000.0)),
        "wh" | "втч" | "вт·ч" => Some(linear(Category::Energy, "Wh", 3600.0)),
        "kwh" | "квтч" | "квт·ч" => Some(linear(Category::Energy, "kWh", 3_600_000.0)),
        "cal" | "кал" => Some(linear(Category::Energy, "cal", 4.184)),
        "kcal" | "ккал" => Some(linear(Category::Energy, "kcal", 4184.0)),
        "btu" => Some(linear(Category::Energy, "BTU", 1_055.055_852_62)),
        other => {
            if other.starts_with("kilojoule") || other.starts_with("килоджоул") {
                Some(linear(Category::Energy, "kJ", 1000.0))
            } else if other.starts_with("joule") || other.starts_with("джоул") {
                Some(linear(Category::Energy, "J", 1.0))
            } else if other.starts_with("kilocalorie") || other.starts_with("килокалор") {
                Some(linear(Category::Energy, "kcal", 4184.0))
            } else if other.starts_with("calorie") || other.starts_with("калор") {
                Some(linear(Category::Energy, "cal", 4.184))
            } else {
                None
            }
        }
    };
    if let Some(d) = energy {
        out.push(d);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_and_download_spacing_variants() {
        assert_eq!(eval_unit_conversion("25c->f").unwrap().title, "77 °F");
        assert_eq!(eval_unit_conversion("25 c -> f").unwrap().title, "77 °F");
        assert_eq!(eval_unit_conversion("25c=>f").unwrap().title, "77 °F");
        assert_eq!(
            eval_unit_conversion("100 km/h -> mph").unwrap().title,
            "62.1371192237 mph"
        );
        assert_eq!(
            eval_unit_conversion("100km/h->mph").unwrap().title,
            "62.1371192237 mph"
        );
        assert_eq!(
            eval_unit_conversion("100 km / h -> mph").unwrap().title,
            "62.1371192237 mph"
        );
        assert_eq!(
            eval_unit_conversion("10 fl oz -> ml").unwrap().copy_text,
            "295.735295625"
        );

        assert_eq!(eval_download_time("50gb/100mbps").unwrap().title, "1h 6m 40s");
        assert_eq!(
            eval_download_time("50 gb / 100 mbps").unwrap().title,
            "1h 6m 40s"
        );
        assert_eq!(
            eval_download_time("50 gb / 50 mb / s").unwrap().title,
            "16m 40s"
        );
        assert_eq!(
            eval_download_time("50gb@100mbps").unwrap().title,
            "1h 6m 40s"
        );
    }
}
