//! Priority evaluation pipeline for calculator queries.

use crate::base::{eval_base_conversion, format_multibase_subtitle};
use crate::datetime::eval_datetime;
use crate::extras::{eval_chmod, eval_color, eval_ratio};
use crate::format::NumVal;
use crate::math::{eval_expr, eval_percentage_relation};
use crate::normalize::normalize_math_text;
use crate::subnet::eval_subnet;
use crate::units::{eval_download_time, eval_unit_conversion};

/// A single evaluated calculator result row ready to be mapped to a protocol `SearchItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalcRow {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub copy_text: String,
    pub fill_text: Option<String>,
}

/// Evaluates a raw user query into zero or more calculator rows.
///
/// Handles an explicit leading `=` even without a space (`=42`, `= 42`, `=pi`) by stripping it
/// and enabling scoped mode.
pub fn evaluate(raw: &str, mut scoped: bool) -> Vec<CalcRow> {
    let trimmed = raw.trim();
    let query = if let Some(rest) = trimmed.strip_prefix('=') {
        scoped = true;
        rest.trim()
    } else {
        trimmed
    };

    if query.is_empty() {
        return Vec::new();
    }

    // 1. Colors (`#hex`, `rgb(...)`, `hsl(...)`).
    let color_rows = eval_color(query);
    if !color_rows.is_empty() {
        return color_rows;
    }

    // 2. Chmod (`chmod 755`, `rwxr-xr-x`).
    if let Some(row) = eval_chmod(query) {
        return vec![row];
    }

    // 3. Aspect ratio (`ratio 2560 1440`, `соотношение 2560х1440`).
    if let Some(row) = eval_ratio(query) {
        return vec![row];
    }

    // 4. IPv4 / CIDR (`192.168.1.10/24`, `/26`, `mask ...`, `ip in cidr`, `ip to bin/hex/int`).
    let subnet_rows = eval_subnet(query);
    if !subnet_rows.is_empty() {
        return subnet_rows;
    }

    // 5. Date / Time (`14:30 + 2h 15m`, `18:00 - 14:25`, `now + 45m`, `today + 14 days`, `unix ...`).
    let dt_rows = eval_datetime(query, scoped);
    if !dt_rows.is_empty() {
        return dt_rows;
    }

    // Reject bare ISO dates (`2026-12-17`) so they are not evaluated as `2026 - 12 - 17`.
    if crate::datetime::is_bare_iso_date(query) {
        return Vec::new();
    }

    // 6. Download time (`50 GB / 100 Mbps`, `50 гб при 100 мбит`).
    if let Some(row) = eval_download_time(query) {
        return vec![row];
    }

    let norm = normalize_math_text(query);
    if norm.is_empty() {
        return Vec::new();
    }

    // 7. Human percentage relations (`45 of 180 as %`, `from 120 to 150`).
    if let Some(row) = eval_percentage_relation(&norm) {
        return vec![row];
    }

    // 8. Explicit base conversions (`255 to bin`, `101010 из 2 в 10`, `ff hex to dec`).
    if let Some(row) = eval_base_conversion(&norm) {
        return vec![row];
    }

    // 9. Unit conversions (`100 km to mi`, `25 c to f`, `16 gb to mib`, `10000 sec to h`).
    // Runs on raw `query` so `100 m to cm` does not expand `m` as million.
    if let Some(row) = eval_unit_conversion(query) {
        return vec![row];
    }

    // 10. General exact integer + float math / percentage / bitwise evaluator.
    let Some(outcome) = eval_expr(&norm) else {
        return Vec::new();
    };

    // Strict false-positive guard when not scoped: require at least one operator, function,
    // base prefix (`0x`/`0b`/`0o`), suffix (`%`/`!`), or bitwise unary op.
    if !scoped && !outcome.has_trigger {
        return Vec::new();
    }

    let Some((display, plain)) = outcome.val.format() else {
        return Vec::new();
    };

    let subtitle = match outcome.val {
        NumVal::Int(n) if outcome.is_bare_int && scoped => format_multibase_subtitle(n),
        NumVal::Int(n) if outcome.has_base_or_bitwise => format_multibase_subtitle(n),
        _ => String::new(),
    };

    vec![CalcRow {
        id: "calc:result".to_owned(),
        title: display,
        subtitle,
        copy_text: plain.clone(),
        fill_text: Some(plain),
    }]
}
