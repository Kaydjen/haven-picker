//! Date/time arithmetic and Unix timestamp conversions using pure Rust
//! civil calendar math (Howard Hinnant's algorithm). `today` is the date of the computer's own
//! time zone; `now` and Unix timestamps are UTC and say so.

use std::time::{SystemTime, UNIX_EPOCH};

use crate::eval::CalcRow;
use crate::format::group_digits;
use crate::normalize::{fold_yo, has_cyrillic, normalize_spaces, ru_to_en_layout};

const SECS_PER_DAY: i64 = 86_400;
const MS_THRESHOLD: i64 = 100_000_000_000;
/// Results are dates of the years 0 to 9999, as they can be typed.
const YEARS: std::ops::RangeInclusive<i64> = 0..=9999;

/// Evaluates date, time, and Unix timestamp queries using the current system UTC time.
pub fn eval_datetime(query: &str, scoped: bool) -> Vec<CalcRow> {
    let now_utc_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0));
    let local_offset_secs = i64::from(chrono::Local::now().offset().local_minus_utc());
    eval_datetime_at(query, scoped, now_utc_secs, local_offset_secs)
}

/// [`eval_datetime_at`] for a computer whose time zone is UTC.
pub fn eval_datetime_with_now(query: &str, scoped: bool, now_utc_secs: i64) -> Vec<CalcRow> {
    eval_datetime_at(query, scoped, now_utc_secs, 0)
}

/// Deterministic entry point for date/time evaluation with an injected UTC unix timestamp and
/// the distance of the local time from UTC.
pub fn eval_datetime_at(
    query: &str,
    scoped: bool,
    now_utc_secs: i64,
    local_offset_secs: i64,
) -> Vec<CalcRow> {
    let trimmed = normalize_spaces(query);
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. Unix timestamps (`unix 1734450000`, `1734450000 to date`, `unix now`, scoped `= now`/`= unix`).
    if let Some(row) = try_unix(&trimmed, scoped, now_utc_secs) {
        return vec![row];
    }

    // 2. Time arithmetic (`14:30 + 2h 15m`, `18:00 - 14:25`, `now + 45m`).
    if let Some(row) = try_time_arith(&trimmed, now_utc_secs) {
        return vec![row];
    }

    // 3. Date arithmetic & date difference (`today + 14 days`, `2026-12-31 - 2026-12-17`).
    if let Some(row) = try_date_arith(&trimmed, now_utc_secs + local_offset_secs) {
        return vec![row];
    }

    Vec::new()
}

/// Howard Hinnant's civil-to-days algorithm (days since 1970-01-01).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u32;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + i64::from(doe) - 719_468
}

/// Howard Hinnant's days-to-civil algorithm (inverse of `days_from_civil`).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = i64::from(yoe) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d)
}

pub fn is_leap_year(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0)
}

fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(y) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn weekday_short(days: i64) -> &'static str {
    const NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    // 1970-01-01 (day 0) was Thursday (index 4).
    let idx = (days + 4).rem_euclid(7) as usize;
    NAMES[idx]
}

fn format_utc_datetime(secs: i64) -> (String, &'static str) {
    let days = secs.div_euclid(SECS_PER_DAY);
    let rem = secs.rem_euclid(SECS_PER_DAY);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let wd = weekday_short(days);
    (format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02} UTC"), wd)
}

fn try_unix(s: &str, scoped: bool, now_utc_secs: i64) -> Option<CalcRow> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);
    let mapped = if has_cyrillic(&lower) {
        ru_to_en_layout(&lower)
    } else {
        lower.clone()
    };

    let is_now_unix = matches!(
        lower.as_str(),
        "unix now" | "unix сейчас" | "now unix" | "сейчас unix" | "timestamp now"
    ) || matches!(mapped.as_str(), "unix now" | "now unix")
        || (scoped
            && (matches!(lower.as_str(), "now" | "unix" | "сейчас" | "timestamp")
                || matches!(mapped.as_str(), "now" | "unix")));

    if is_now_unix {
        let (utc_str, wd) = format_utc_datetime(now_utc_secs);
        let secs_str = now_utc_secs.to_string();
        return Some(CalcRow {
            id: "calc:datetime:unix_now".to_owned(),
            title: secs_str.clone(),
            subtitle: format!("{utc_str} ({wd})"),
            copy_text: secs_str.clone(),
            fill_text: Some(secs_str),
        });
    }

    // `unix <num>` / `timestamp <num>` / `гтшч <num>`
    let num_str = if let Some((kw, rest)) = lower.split_once(' ') {
        let kw_mapped = if has_cyrillic(kw) {
            ru_to_en_layout(kw)
        } else {
            kw.to_owned()
        };
        if matches!(kw, "unix" | "timestamp" | "ts") || kw_mapped == "unix" {
            Some(rest.trim())
        } else {
            None
        }
    } else {
        None
    };

    // `<num> to date` / `<num> в дату` / `<num> to utc` / `<num> в utc` / `<num>->date`
    let num_str = num_str.or_else(|| {
        for sep in [" to ", "->", "=>", "→", " в ", " ещ "] {
            if let Some((lhs, rhs)) = lower.split_once(sep) {
                let r = rhs.trim();
                let r_mapped = if has_cyrillic(r) {
                    ru_to_en_layout(r)
                } else {
                    r.to_owned()
                };
                if matches!(r, "date" | "datetime" | "utc" | "дату" | "дата" | "время")
                    || matches!(r_mapped.as_str(), "date" | "utc")
                {
                    return Some(lhs.trim());
                }
            }
        }
        None
    })?;

    let cleaned: String = num_str.chars().filter(|&c| c != '_' && c != ' ').collect();
    let raw_val = cleaned.parse::<i64>().ok()?;
    let (secs, ms_part, is_ms) = if raw_val.abs() >= MS_THRESHOLD {
        (raw_val.div_euclid(1000), raw_val.rem_euclid(1000), true)
    } else {
        (raw_val, 0, false)
    };

    // Guard against absurd dates outside [-9999, 9999].
    let days = secs.div_euclid(SECS_PER_DAY);
    let (y, _, _) = civil_from_days(days);
    if !(-9999..=9999).contains(&y) {
        return None;
    }

    let (utc_str, wd) = format_utc_datetime(secs);
    let subtitle = if is_ms {
        if ms_part != 0 {
            format!("{wd} · .{ms_part:03}s · Unix {raw_val} ms")
        } else {
            format!("{wd} · Unix {raw_val} ms")
        }
    } else {
        format!("{wd} · Unix {secs} s")
    };

    Some(CalcRow {
        id: "calc:datetime:unix".to_owned(),
        title: utc_str.clone(),
        subtitle,
        copy_text: utc_str,
        fill_text: None,
    })
}

fn parse_clock_time(s: &str) -> Option<(i64, bool)> {
    let parts: Vec<&str> = s.split(':').collect();
    if parts.len() != 2 && parts.len() != 3 {
        return None;
    }
    if parts[0].is_empty()
        || parts[0].len() > 2
        || parts[1].len() != 2
        || (parts.len() == 3 && parts[2].len() != 2)
    {
        return None;
    }
    let h = parts[0].parse::<i64>().ok()?;
    let m = parts[1].parse::<i64>().ok()?;
    let sec = if parts.len() == 3 {
        parts[2].parse::<i64>().ok()?
    } else {
        0
    };
    if !(0..24).contains(&h) || !(0..60).contains(&m) || !(0..60).contains(&sec) {
        return None;
    }
    Some((h * 3600 + m * 60 + sec, parts.len() == 3))
}

fn consume_op(s: &str) -> Option<(i64, &str)> {
    let s = s.trim_start();
    if let Some(rest) = s.strip_prefix('+') {
        Some((1, rest.trim()))
    } else if let Some(rest) = s
        .strip_prefix('-')
        .or_else(|| s.strip_prefix('−'))
        .or_else(|| s.strip_prefix('–'))
    {
        Some((-1, rest.trim()))
    } else {
        None
    }
}

fn try_time_arith(s: &str, now_utc_secs: i64) -> Option<CalcRow> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);

    // Check `now +/- <duration>` / `сейчас +/- <duration>` / `тщц +/- <duration>`
    for kw in ["now", "сейчас", "тщц"] {
        if let Some(after) = lower.strip_prefix(kw) {
            if after.is_empty() || after.chars().next().is_some_and(char::is_alphabetic) {
                continue;
            }
            let (sign, rhs) = consume_op(after)?;
            let (delta_secs, has_secs) = parse_time_duration_secs(rhs)?;
            let target = now_utc_secs.checked_add(sign * delta_secs)?;
            let days = target.div_euclid(SECS_PER_DAY);
            let rem = target.rem_euclid(SECS_PER_DAY);
            let (y, m, d) = civil_from_days(days);
            if !YEARS.contains(&y) {
                return None;
            }
            let hh = rem / 3600;
            let mm = (rem % 3600) / 60;
            let ss = rem % 60;
            let title = if has_secs || ss != 0 {
                format!("{hh:02}:{mm:02}:{ss:02} UTC")
            } else {
                format!("{hh:02}:{mm:02} UTC")
            };
            let wd = weekday_short(days);
            return Some(CalcRow {
                id: "calc:datetime:now_arith".to_owned(),
                title: title.clone(),
                subtitle: format!("{y:04}-{m:02}-{d:02} ({wd}) · UTC"),
                copy_text: title,
                fill_text: None,
            });
        }
    }

    // Leading clock time `HH:MM[:SS]`
    let head_end = lower
        .find(|c: char| !c.is_ascii_digit() && c != ':')
        .unwrap_or(lower.len());
    let (head, after) = lower.split_at(head_end);
    let (base_secs, base_has_secs) = parse_clock_time(head)?;
    let (sign, rhs) = consume_op(after)?;

    // Case A: `<HH:MM> - <HH:MM>` (time difference)
    if sign == -1 {
        if let Some((rhs_secs, _)) = parse_clock_time(rhs) {
            let diff = base_secs - rhs_secs;
            if diff >= 0 {
                let dur = format_hms_duration(diff);
                let total_mins = diff / 60;
                return Some(CalcRow {
                    id: "calc:datetime:time_diff".to_owned(),
                    title: dur.clone(),
                    subtitle: format!(
                        "{} min · {} s",
                        group_digits(&total_mins.to_string()),
                        group_digits(&diff.to_string())
                    ),
                    copy_text: dur,
                    fill_text: None,
                });
            }
            let wrap = diff + SECS_PER_DAY;
            let wrap_dur = format_hms_duration(wrap);
            let signed_dur = format!("-{}", format_hms_duration(-diff));
            return Some(CalcRow {
                id: "calc:datetime:time_diff".to_owned(),
                title: format!("{wrap_dur} (next day)"),
                subtitle: format!(
                    "{} min · signed {signed_dur}",
                    group_digits(&(wrap / 60).to_string())
                ),
                copy_text: wrap_dur,
                fill_text: None,
            });
        }
    }

    // Case B: `<HH:MM> +/- <duration>`
    let (delta_secs, dur_has_secs) = parse_time_duration_secs(rhs)?;
    let total = base_secs.checked_add(sign * delta_secs)?;
    let day_offset = total.div_euclid(SECS_PER_DAY);
    let rem = total.rem_euclid(SECS_PER_DAY);
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    let clock = if base_has_secs || dur_has_secs || ss != 0 {
        format!("{hh:02}:{mm:02}:{ss:02}")
    } else {
        format!("{hh:02}:{mm:02}")
    };
    let title = match day_offset {
        0 => clock.clone(),
        d if d > 0 => format!("{clock} (+{d}d)"),
        d => format!("{clock} ({d}d)"),
    };
    let sign_char = if sign >= 0 { '+' } else { '-' };
    let delta_fmt = format_hms_duration(delta_secs);

    Some(CalcRow {
        id: "calc:datetime:time_arith".to_owned(),
        title,
        subtitle: format!("{head} {sign_char} {delta_fmt}"),
        copy_text: clock,
        fill_text: None,
    })
}

/// Parses a compound time duration such as `2h 15m`, `2ч 15м`, `95 мин`, `1.5h`, `45m`, `2 hours`.
fn parse_time_duration_secs(s: &str) -> Option<(i64, bool)> {
    let tokens = split_num_unit_pairs(s)?;
    if tokens.is_empty() {
        return None;
    }
    let mut total_secs = 0.0f64;
    let mut has_secs = false;
    for (val, unit_raw) in tokens {
        let unit = unit_raw.to_lowercase();
        let mapped = if has_cyrillic(&unit) {
            ru_to_en_layout(&unit)
        } else {
            unit.clone()
        };
        let mult = match_time_unit_secs(&unit).or_else(|| match_time_unit_secs(&mapped))?;
        if (mult - 1.0).abs() < f64::EPSILON {
            has_secs = true;
        }
        total_secs += val * mult;
    }
    if !total_secs.is_finite() {
        return None;
    }
    Some((total_secs.round() as i64, has_secs))
}

fn match_time_unit_secs(u: &str) -> Option<f64> {
    match u {
        "s" | "sec" | "secs" | "с" | "сек" => Some(1.0),
        "m" | "min" | "mins" | "м" | "мин" => Some(60.0),
        "h" | "hr" | "hrs" | "ч" => Some(3600.0),
        "d" | "д" => Some(86_400.0),
        "w" | "wk" | "wks" => Some(604_800.0),
        other => {
            if other.starts_with("second") || other.starts_with("секунд") {
                Some(1.0)
            } else if other.starts_with("minute") || other.starts_with("минут") {
                Some(60.0)
            } else if other.starts_with("hour") || other.starts_with("час") {
                Some(3600.0)
            } else if other.starts_with("day")
                || other.starts_with("дн")
                || other.starts_with("ден")
                || other.starts_with("сут")
            {
                Some(86_400.0)
            } else if other.starts_with("week") || other.starts_with("нед") {
                Some(604_800.0)
            } else {
                None
            }
        }
    }
}

/// Splits a string like `"2h 15m"` or `"95 мин"` into `Vec<(f64, String)>`.
fn split_num_unit_pairs(s: &str) -> Option<Vec<(f64, String)>> {
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        while i < chars.len() && (chars[i].is_whitespace() || chars[i] == ',') {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let num_start = i;
        let mut has_dot = false;
        while i < chars.len() {
            if chars[i].is_ascii_digit() {
                i += 1;
            } else if matches!(chars[i], '.' | ',')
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
        if i == num_start {
            return None;
        }
        let num_str: String = chars[num_start..i]
            .iter()
            .map(|&c| if c == ',' { '.' } else { c })
            .collect();
        let val = num_str.parse::<f64>().ok()?;

        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        let u_start = i;
        while i < chars.len() && chars[i].is_alphabetic() {
            i += 1;
        }
        if i == u_start {
            return None;
        }
        let unit: String = chars[u_start..i].iter().collect();
        out.push((val, unit));
    }
    Some(out)
}

fn format_hms_duration(total_secs: i64) -> String {
    let total = total_secs.unsigned_abs();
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

#[derive(Debug, Clone, Copy)]
struct CivilDate {
    year: i64,
    month: u32,
    day: u32,
}

impl CivilDate {
    fn from_days(days: i64) -> Self {
        let (year, month, day) = civil_from_days(days);
        Self { year, month, day }
    }

    fn to_days(self) -> i64 {
        days_from_civil(self.year, self.month, self.day)
    }

    fn add_months(self, delta_months: i64) -> Option<Self> {
        let total = self.year * 12 + i64::from(self.month - 1);
        let total = total.checked_add(delta_months)?;
        let new_y = total.div_euclid(12);
        if !YEARS.contains(&new_y) {
            return None;
        }
        let new_m = (total.rem_euclid(12) + 1) as u32;
        let max_d = days_in_month(new_y, new_m);
        Some(Self {
            year: new_y,
            month: new_m,
            day: self.day.min(max_d),
        })
    }

    fn format_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

fn parse_leading_date(s: &str, today_days: i64) -> Option<(CivilDate, &str)> {
    // Keyword dates: `today`, `сегодня`, `tomorrow`, `завтра`, `yesterday`, `вчера`, `ещвфн`
    for &(kw, offset) in &[
        ("today", 0i64),
        ("сегодня", 0),
        ("ещвфн", 0),
        ("tomorrow", 1),
        ("завтра", 1),
        ("yesterday", -1),
        ("вчера", -1),
    ] {
        if let Some(rest) = s.strip_prefix(kw) {
            if rest.is_empty() || !rest.chars().next().is_some_and(char::is_alphabetic) {
                return Some((CivilDate::from_days(today_days + offset), rest));
            }
        }
    }

    // ISO date: `YYYY-MM-DD`
    let bytes = s.as_bytes();
    if bytes.len() >= 10 && s.is_char_boundary(10) && bytes[4] == b'-' && bytes[7] == b'-' {
        let head = &s[..10];
        let rest = &s[10..];
        if rest.is_empty() || !rest.as_bytes()[0].is_ascii_digit() {
            if let Some(d) = parse_iso_date(head) {
                return Some((d, rest));
            }
        }
    }

    // European/RU date: `DD.MM.YYYY`
    if bytes.len() >= 10 && s.is_char_boundary(10) && bytes[2] == b'.' && bytes[5] == b'.' {
        let head = &s[..10];
        let rest = &s[10..];
        if rest.is_empty() || !rest.as_bytes()[0].is_ascii_digit() {
            if let Some(d) = parse_dmy_date(head) {
                return Some((d, rest));
            }
        }
    }

    None
}

/// Returns `true` if `s` is a bare ISO-8601 calendar date (`YYYY-MM-DD`) with no trailing
/// arithmetic, so the math evaluator does not misinterpret it as subtraction (`2026 - 12 - 17`).
pub fn is_bare_iso_date(s: &str) -> bool {
    parse_iso_date(s.trim()).is_some()
}

fn parse_iso_date(s: &str) -> Option<CivilDate> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || !s.is_ascii() || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let y = s[0..4].parse::<i64>().ok()?;
    let m = s[5..7].parse::<u32>().ok()?;
    let d = s[8..10].parse::<u32>().ok()?;
    validate_date(y, m, d)
}

fn parse_dmy_date(s: &str) -> Option<CivilDate> {
    let bytes = s.as_bytes();
    if bytes.len() != 10 || !s.is_ascii() || bytes[2] != b'.' || bytes[5] != b'.' {
        return None;
    }
    let d = s[0..2].parse::<u32>().ok()?;
    let m = s[3..5].parse::<u32>().ok()?;
    let y = s[6..10].parse::<i64>().ok()?;
    validate_date(y, m, d)
}

fn validate_date(y: i64, m: u32, d: u32) -> Option<CivilDate> {
    if !(1..=12).contains(&m) {
        return None;
    }
    let max_d = days_in_month(y, m);
    if !(1..=max_d).contains(&d) {
        return None;
    }
    Some(CivilDate {
        year: y,
        month: m,
        day: d,
    })
}

fn try_date_arith(s: &str, now_local_secs: i64) -> Option<CalcRow> {
    let lower: String = s.chars().flat_map(char::to_lowercase).collect();
    let lower = fold_yo(&lower);
    let today_days = now_local_secs.div_euclid(SECS_PER_DAY);

    let (lhs_date, after) = parse_leading_date(&lower, today_days)?;
    let (sign, rhs) = consume_op(after)?;

    // Case A: `<date1> - <date2>`
    if sign == -1 {
        if let Some((rhs_date, tail)) = parse_leading_date(rhs, today_days) {
            if tail.trim().is_empty() {
                let diff_days = lhs_date.to_days() - rhs_date.to_days();
                let abs_days = diff_days.abs();
                let day_word = if abs_days == 1 { "day" } else { "days" };
                let title = format!("{diff_days} {day_word}");
                let plain = diff_days.to_string();
                let hours = abs_days * 24;
                let weeks_str = if abs_days % 7 == 0 {
                    let w = abs_days / 7;
                    if w == 1 {
                        "1 week".to_owned()
                    } else {
                        format!("{w} weeks")
                    }
                } else {
                    format!("{:.1} weeks", abs_days as f64 / 7.0)
                };
                return Some(CalcRow {
                    id: "calc:datetime:date_diff".to_owned(),
                    title,
                    subtitle: format!(
                        "{weeks_str} · {} hours",
                        group_digits(&hours.to_string())
                    ),
                    copy_text: plain.clone(),
                    fill_text: Some(plain),
                });
            }
        }
    }

    // Case B: `<date> +/- <duration>` (days, weeks, months, years)
    let pairs = split_num_unit_pairs(rhs)?;
    if pairs.is_empty() {
        return None;
    }
    let mut cur = lhs_date;
    let mut day_delta: i64 = 0;
    for (val, unit_raw) in pairs {
        if val.fract() != 0.0 {
            return None;
        }
        let n = (val as i64) * sign;
        let unit = unit_raw.to_lowercase();
        let mapped = if has_cyrillic(&unit) {
            ru_to_en_layout(&unit)
        } else {
            unit.clone()
        };
        let kind = match_date_unit(&unit).or_else(|| match_date_unit(&mapped))?;
        match kind {
            DateUnit::Day => day_delta = day_delta.checked_add(n)?,
            DateUnit::Week => day_delta = day_delta.checked_add(n.checked_mul(7)?)?,
            DateUnit::Month => cur = cur.add_months(n)?,
            DateUnit::Year => cur = cur.add_months(n.checked_mul(12)?)?,
        }
    }
    let final_days = cur.to_days().checked_add(day_delta)?;
    let last_day = days_from_civil(*YEARS.end(), 12, 31);
    if !(days_from_civil(*YEARS.start(), 1, 1)..=last_day).contains(&final_days) {
        return None;
    }
    let final_date = CivilDate::from_days(final_days);
    let iso = final_date.format_iso();
    let wd = weekday_short(final_days);

    Some(CalcRow {
        id: "calc:datetime:date_arith".to_owned(),
        title: format!("{iso} ({wd})"),
        subtitle: format!(
            "{} {} {}",
            lhs_date.format_iso(),
            if sign >= 0 { '+' } else { '-' },
            rhs
        ),
        copy_text: iso,
        fill_text: None,
    })
}

#[derive(Debug, Clone, Copy)]
enum DateUnit {
    Day,
    Week,
    Month,
    Year,
}

fn match_date_unit(u: &str) -> Option<DateUnit> {
    match u {
        "d" | "д" => Some(DateUnit::Day),
        "w" | "wk" | "wks" => Some(DateUnit::Week),
        "mo" | "mon" | "mons" | "мес" => Some(DateUnit::Month),
        "y" | "yr" | "yrs" | "г" | "лет" => Some(DateUnit::Year),
        other => {
            if other.starts_with("day")
                || other.starts_with("дн")
                || other.starts_with("ден")
                || other.starts_with("сут")
            {
                Some(DateUnit::Day)
            } else if other.starts_with("week") || other.starts_with("нед") {
                Some(DateUnit::Week)
            } else if other.starts_with("month") || other.starts_with("месяц") {
                Some(DateUnit::Month)
            } else if other.starts_with("year") || other.starts_with("год") {
                Some(DateUnit::Year)
            } else {
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unspaced_datetime_and_unix_arrows() {
        // 2026-12-17 12:00:00 UTC
        let now = days_from_civil(2026, 12, 17) * SECS_PER_DAY + 12 * 3600;

        assert_eq!(
            eval_datetime_with_now("14:30+2h", false, now)[0].title,
            "16:30"
        );
        assert_eq!(
            eval_datetime_with_now("14:30-45m", false, now)[0].title,
            "13:45"
        );
        assert_eq!(
            eval_datetime_with_now("18:00-14:25", false, now)[0].title,
            "3h 35m"
        );
        assert_eq!(
            eval_datetime_with_now("now+45m", false, now)[0].title,
            "12:45 UTC"
        );
        assert_eq!(
            eval_datetime_with_now("today+7d", false, now)[0].title,
            "2026-12-24 (Thu)"
        );
        assert_eq!(
            eval_datetime_with_now("2026-12-31-2026-12-17", false, now)[0].title,
            "14 days"
        );
        assert_eq!(
            eval_datetime_with_now("1734450000->date", false, now)[0].title,
            "2024-12-17 15:40:00 UTC"
        );
        assert_eq!(
            eval_datetime_with_now("1734450000=>utc", false, now)[0].title,
            "2024-12-17 15:40:00 UTC"
        );

        // Bare date / clock time must remain empty.
        assert_eq!(eval_datetime_with_now("2026-12-17", false, now), Vec::new());
        assert_eq!(eval_datetime_with_now("14:30", false, now), Vec::new());
    }
}
