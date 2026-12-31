//! Thorough tests for specialized offline calculators:
//! colors, chmod, aspect ratio, IPv4/CIDR subnets, date/time & unix timestamps,
//! download time / bandwidth, and 10-category unit conversions (EN, RU, wrong layout).

use calc::datetime::{civil_from_days, days_from_civil, eval_datetime_with_now, is_leap_year};
use calc::{CalcRow, evaluate};

fn eval_one(q: &str) -> CalcRow {
    let rows = evaluate(q, false);
    assert_eq!(rows.len(), 1, "expected 1 row for {q:?}, got {rows:?}");
    rows.into_iter().next().expect("one row")
}

// ---------------------------------------------------------------------------
// 1. Colors
// ---------------------------------------------------------------------------

#[test]
fn color_hex_rgb_hsl_conversions() {
    let rows = evaluate("#ff3b30", false);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "rgb(255, 59, 48)");
    assert_eq!(rows[0].copy_text, "rgb(255, 59, 48)");
    assert_eq!(rows[0].fill_text, None);
    assert!(rows[0].subtitle.contains("#FF3B30"));
    assert!(rows[0].subtitle.contains("hsl("));
    assert!(rows[1].title.starts_with("hsl("));
    assert_eq!(rows[1].fill_text, None);

    // 3-digit hex expansion
    let short = evaluate("#f30", false);
    assert_eq!(short.len(), 2);
    assert_eq!(short[0].title, "rgb(255, 51, 0)");
    assert!(short[0].subtitle.contains("#FF3300"));

    // rgb(...) with and without target suffix
    for q in [
        "rgb(255, 59, 48)",
        "rgb(255, 59, 48) to hex",
        "rgb(255, 59, 48) в hex",
        "rgb(255, 59, 48) в хекс",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "#FF3B30", "query {q:?}");
        assert_eq!(r.copy_text, "#FF3B30");
        assert_eq!(r.fill_text, None);
        assert!(r.subtitle.contains("rgb(255, 59, 48)"));
    }

    // hsl(...) -> hex
    let h = eval_one("hsl(0, 100%, 50%)");
    assert_eq!(h.title, "#FF0000");
    assert_eq!(h.copy_text, "#FF0000");
    assert_eq!(h.fill_text, None);
    assert!(h.subtitle.contains("rgb(255, 0, 0)"));

    // Invalid hex lengths must not match
    assert_eq!(evaluate("#1234", false), Vec::new());
    assert_eq!(evaluate("#12", false), Vec::new());
}

// ---------------------------------------------------------------------------
// 2. Chmod
// ---------------------------------------------------------------------------

#[test]
fn chmod_octal_and_symbolic() {
    for q in ["chmod 755", "chmod 0755", "права 755", "срьщв 755"] {
        let r = eval_one(q);
        assert_eq!(r.title, "rwxr-xr-x", "query {q:?}");
        assert_eq!(r.copy_text, "rwxr-xr-x");
        assert_eq!(r.fill_text, None);
        assert_eq!(r.subtitle, "chmod 0755 · owner rwx, group r-x, other r-x");
    }

    for q in [
        "rwxr-xr-x",
        "rwxr-xr-x to chmod",
        "rwxr-xr-x в chmod",
        "rwxr-xr-x в права",
        "rwxr-xr-x в число",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "755", "query {q:?}");
        assert_eq!(r.copy_text, "755");
        assert_eq!(r.fill_text.as_deref(), Some("755"));
        assert_eq!(r.subtitle, "chmod 0755 · rwxr-xr-x");
    }

    assert_eq!(eval_one("rw-r--r--").title, "644");

    // Dashed divider `---------` must not false-positive standalone
    assert_eq!(evaluate("---------", false), Vec::new());
    // Out-of-range octal digit 8 must be rejected
    assert_eq!(evaluate("chmod 789", false), Vec::new());
}

// ---------------------------------------------------------------------------
// 3. Aspect Ratio
// ---------------------------------------------------------------------------

#[test]
fn aspect_ratio_variants() {
    for q in [
        "ratio 2560 1440",
        "ratio 2560x1440",
        "ratio 2560:1440",
        "соотношение 2560 1440",
        "соотношение 2560х1440",
        "кфешщ 2560 1440",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "16:9", "query {q:?}");
        assert_eq!(r.copy_text, "16:9");
        assert_eq!(r.fill_text, None);
        assert_eq!(r.subtitle, "2560 × 1440 · 1.7778:1");
    }

    for q in ["aspect 1920 1080", "пропорция 1920 1080"] {
        let r = eval_one(q);
        assert_eq!(r.title, "16:9", "query {q:?}");
        assert_eq!(r.subtitle, "1920 × 1080 · 1.7778:1");
    }

    assert_eq!(eval_one("ratio 1920 1200").title, "8:5");
    assert_eq!(evaluate("ratio 0 1080", false), Vec::new());
}

// ---------------------------------------------------------------------------
// 4. IPv4 / CIDR Subnets
// ---------------------------------------------------------------------------

#[test]
fn subnet_cidr_and_edge_cases() {
    // Standard /24
    let rows = evaluate("192.168.1.10/24", false);
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].title, "192.168.1.1 - 192.168.1.254");
    assert_eq!(rows[0].copy_text, "192.168.1.1 - 192.168.1.254");
    assert_eq!(rows[0].fill_text, None);
    assert!(rows[0].subtitle.contains("254 usable hosts"));
    assert!(rows[0].subtitle.contains("/24"));
    assert!(rows[0].subtitle.contains("private"));

    assert_eq!(rows[1].title, "192.168.1.0 / 192.168.1.255");
    assert_eq!(rows[1].copy_text, "192.168.1.0");
    assert_eq!(rows[1].fill_text, None);

    assert_eq!(rows[2].title, "255.255.255.0");
    assert_eq!(rows[2].copy_text, "255.255.255.0");
    assert_eq!(rows[2].fill_text, None);
    assert!(rows[2].subtitle.contains("0.0.0.255"));
    assert!(rows[2].subtitle.contains("256 addresses"));

    // Edge case /32 (single host)
    let r32 = evaluate("192.168.1.10/32", false);
    assert_eq!(r32.len(), 3);
    assert_eq!(r32[0].title, "192.168.1.10");
    assert!(r32[0].subtitle.contains("1 host"));
    assert_eq!(r32[2].title, "255.255.255.255");

    // Edge case /31 (RFC 3021 point-to-point)
    let r31 = evaluate("192.168.1.10/31", false);
    assert_eq!(r31.len(), 3);
    assert_eq!(r31[0].title, "192.168.1.10 - 192.168.1.11");
    assert!(r31[0].subtitle.contains("2 hosts (point-to-point)"));
    assert_eq!(r31[2].title, "255.255.255.254");

    // Edge case /0
    let r0 = evaluate("0.0.0.0/0", false);
    assert_eq!(r0.len(), 3);
    assert_eq!(r0[0].title, "0.0.0.1 - 255.255.255.254");
    assert_eq!(r0[2].title, "0.0.0.0");

    // Standalone prefix /26
    let p26 = eval_one("/26");
    assert_eq!(p26.title, "255.255.255.192");
    assert_eq!(p26.copy_text, "255.255.255.192");
    assert_eq!(p26.fill_text, None);
    assert!(p26.subtitle.contains("62 usable hosts"));
    assert!(p26.subtitle.contains("0.0.0.63"));

    // Reverse mask (EN, RU, wrong layout)
    for q in [
        "mask 255.255.252.0",
        "маска 255.255.252.0",
        "ьфык 255.255.252.0",
        "ьфылу 255.255.252.0",
    ] {
        let m = eval_one(q);
        assert_eq!(m.title, "/22", "query {q:?}");
        assert_eq!(m.copy_text, "/22");
        assert_eq!(m.fill_text, None);
        assert!(m.subtitle.contains("1 022 usable hosts"));
    }

    // Non-contiguous mask MUST be rejected!
    assert_eq!(evaluate("mask 255.0.255.0", false), Vec::new());
    assert_eq!(evaluate("mask 255.255.1.0", false), Vec::new());

    // Bare IPv4 MUST return empty (no false positive)!
    assert_eq!(evaluate("192.168.1.1", false), Vec::new());
    assert_eq!(evaluate("10.0.0.1", true), Vec::new());
}

#[test]
fn subnet_containment_and_ip_conversions() {
    for q in [
        "192.168.1.50 in 192.168.1.0/26",
        "192.168.1.50 в 192.168.1.0/26",
        "192.168.1.50 шт 192.168.1.0/26",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "Yes (in subnet)", "query {q:?}");
        assert_eq!(r.fill_text, None);
    }

    let out = eval_one("192.168.1.100 in 192.168.1.0/26");
    assert_eq!(out.title, "No (outside subnet)");
    assert_eq!(out.fill_text, None);

    // IP -> bin / hex / int
    for q in [
        "192.168.1.1 to bin",
        "192.168.1.1 в двоичную",
        "192.168.1.1 в 2",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "11000000.10101000.00000001.00000001", "query {q:?}");
        assert_eq!(r.fill_text, None);
    }

    for q in ["192.168.1.1 to hex", "192.168.1.1 в 16"] {
        let r = eval_one(q);
        assert_eq!(r.title, "0xC0A80101", "query {q:?}");
    }

    for q in [
        "192.168.1.1 to int",
        "192.168.1.1 в dec",
        "192.168.1.1 в число",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "3232235777", "query {q:?}");
        assert_eq!(r.copy_text, "3232235777");
        assert_eq!(r.fill_text.as_deref(), Some("3232235777"));
    }
}

// ---------------------------------------------------------------------------
// 5. Date / Time & Unix Timestamps
// ---------------------------------------------------------------------------

#[test]
fn calendar_leap_years_and_hinnant_roundtrip() {
    assert!(is_leap_year(2024));
    assert!(is_leap_year(2000));
    assert!(!is_leap_year(1900));
    assert!(!is_leap_year(2026));

    assert_eq!(days_from_civil(1970, 1, 1), 0);
    assert_eq!(civil_from_days(0), (1970, 1, 1));
    assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
    assert_eq!(civil_from_days(days_from_civil(2026, 12, 31)), (2026, 12, 31));
}

#[test]
fn time_arithmetic_and_rollover() {
    for q in ["14:30 + 2h 15m", "14:30 + 2ч 15м"] {
        let r = eval_one(q);
        assert_eq!(r.title, "16:45", "query {q:?}");
        assert_eq!(r.copy_text, "16:45");
        assert_eq!(r.fill_text, None);
    }

    assert_eq!(eval_one("14:30 + 95 мин").title, "16:05");

    // Midnight rollover
    let roll = eval_one("23:30 + 1h");
    assert_eq!(roll.title, "00:30 (+1d)");
    assert_eq!(roll.copy_text, "00:30");
    assert_eq!(roll.fill_text, None);

    // Time difference
    let diff = eval_one("18:00 - 14:25");
    assert_eq!(diff.title, "3h 35m");
    assert_eq!(diff.copy_text, "3h 35m");
    assert_eq!(diff.fill_text, None);
    assert!(diff.subtitle.contains("215 min"));
    assert!(diff.subtitle.contains("12 900 s"));

    // Midnight wrap difference
    let wrap = eval_one("01:30 - 23:00");
    assert_eq!(wrap.title, "2h 30m (next day)");
    assert_eq!(wrap.copy_text, "2h 30m");
    assert_eq!(wrap.fill_text, None);

    // Deterministic `now + 45m` / `сейчас + 45 мин` / `now - 2 hours`
    // Fixed now: 2024-12-17 15:40:00 UTC (1734450000)
    let fixed_now = 1_734_450_000i64;
    let r1 = eval_datetime_with_now("now + 45m", false, fixed_now);
    assert_eq!(r1.len(), 1);
    assert_eq!(r1[0].title, "16:25 UTC");

    let r2 = eval_datetime_with_now("сейчас + 45 мин", false, fixed_now);
    assert_eq!(r2.len(), 1);
    assert_eq!(r2[0].title, "16:25 UTC");

    let r3 = eval_datetime_with_now("now - 2 hours", false, fixed_now);
    assert_eq!(r3.len(), 1);
    assert_eq!(r3[0].title, "13:40 UTC");
}

#[test]
fn date_arithmetic_leap_years_and_unix() {
    // 2026-12-17 00:00:00 UTC
    let fixed_2026 = days_from_civil(2026, 12, 17) * 86_400;

    for q in ["today + 14 days", "сегодня + 14 дней", "сегодня + 2 недели"] {
        let rows = eval_datetime_with_now(q, false, fixed_2026);
        assert_eq!(rows.len(), 1, "query {q:?}");
        assert_eq!(rows[0].title, "2026-12-31 (Thu)", "query {q:?}");
        assert_eq!(rows[0].copy_text, "2026-12-31");
        assert_eq!(rows[0].fill_text, None);
    }

    // Leap year vs non-leap year
    assert_eq!(eval_one("2024-02-28 + 1 day").copy_text, "2024-02-29");
    assert_eq!(eval_one("2026-02-28 + 1 day").copy_text, "2026-03-01");
    assert_eq!(eval_one("2026-12-17 + 30 days").copy_text, "2027-01-16");

    // Date difference
    let diff = eval_one("2026-12-31 - 2026-12-17");
    assert_eq!(diff.title, "14 days");
    assert_eq!(diff.copy_text, "14");
    assert_eq!(diff.fill_text.as_deref(), Some("14"));
    assert!(diff.subtitle.contains("2 weeks"));
    assert!(diff.subtitle.contains("336 hours"));

    // Unix 10-digit seconds & 13-digit milliseconds
    for q in [
        "unix 1734450000",
        "1734450000 to date",
        "1734450000 в дату",
        "unix 1734450000000",
    ] {
        let r = eval_one(q);
        assert_eq!(r.title, "2024-12-17 15:40:00 UTC", "query {q:?}");
        assert_eq!(r.copy_text, "2024-12-17 15:40:00 UTC");
        assert_eq!(r.fill_text, None);
    }

    // Unix now (unscoped `unix now`, `unix сейчас`, `now unix`, and scoped `now`/`unix`)
    let fixed_now = 1_734_450_000i64;
    for (q, scoped) in [
        ("unix now", false),
        ("unix сейчас", false),
        ("now unix", false),
        ("now", true),
        ("unix", true),
    ] {
        let rows = eval_datetime_with_now(q, scoped, fixed_now);
        assert_eq!(rows.len(), 1, "query {q:?} scoped={scoped}");
        assert_eq!(rows[0].title, "1734450000");
        assert_eq!(rows[0].copy_text, "1734450000");
        assert_eq!(rows[0].fill_text.as_deref(), Some("1734450000"));
        assert!(rows[0].subtitle.contains("2024-12-17 15:40:00 UTC"));
    }
}

// ---------------------------------------------------------------------------
// 6. Download Time / Bandwidth
// ---------------------------------------------------------------------------

#[test]
fn download_time_si_iec_bits_bytes() {
    for q in ["50 GB / 100 Mbps", "50 гб при 100 мбит", "50 GB at 100 Mbps"] {
        let r = eval_one(q);
        assert_eq!(r.title, "1h 6m 40s", "query {q:?}");
        assert_eq!(r.copy_text, "1h 6m 40s");
        assert_eq!(r.fill_text, None);
        assert!(r.subtitle.contains("4 000 s"));
    }

    // 10 GiB (10 * 1024^3 = 10_737_418_240 B) @ 50 MB/s (50_000_000 B/s) = 214.748 s -> 3m 35s
    let r = eval_one("10 GiB @ 50 MB/s");
    assert_eq!(r.title, "3m 35s");
    assert_eq!(r.fill_text, None);

    // 500 MB at 20 Mbps = 4000 Mb / 20 Mbps = 200 s = 3m 20s
    let ru = eval_one("500 мб при 20 мбит/с");
    assert_eq!(ru.title, "3m 20s");
    assert_eq!(ru.fill_text, None);
}

// ---------------------------------------------------------------------------
// 7. Offline Unit Conversions (all 10 categories, EN, RU, wrong layout)
// ---------------------------------------------------------------------------

#[test]
fn unit_conversions_all_categories_and_disambiguation() {
    // 1. Length + disambiguation (`m` = meter here, NOT million!)
    let m_cm = eval_one("100 m to cm");
    assert_eq!(m_cm.title, "10 000 cm");
    assert_eq!(m_cm.fill_text.as_deref(), Some("10000"));

    let ru_m = eval_one("10 м в см");
    assert_eq!(ru_m.title, "1 000 cm");
    assert_eq!(ru_m.fill_text.as_deref(), Some("1000"));

    // Meanwhile `10m + 5m` MUST still evaluate as math (15 million)!
    let math_m = eval_one("10m + 5m");
    assert_eq!(math_m.title, "15 000 000");

    let km_mi = eval_one("100 km to mi");
    assert!(km_mi.copy_text.starts_with("62.1371"));
    assert!(km_mi.fill_text.is_some());

    // Wrong layout: `100 ль ещ ьш` (`km to mi`), `25 с ещ а` (`c to f`), `16 пи ещ ьи` (`gb to mb`)
    assert!(eval_one("100 ль ещ ьш").copy_text.starts_with("62.1371"));
    assert_eq!(eval_one("25 с ещ а").title, "77 °F");
    assert_eq!(eval_one("16 пи ещ ьи").title, "16 000 MB");

    // 2. Mass (EN & RU declensions)
    assert_eq!(eval_one("1 kg to g").title, "1 000 g");
    assert!(eval_one("5 килограммов в фунты").copy_text.starts_with("11.0231"));

    // 3. Temperature (exact -40 C == -40 F, Cyrillic `с` = Celsius!)
    let neg40 = eval_one("-40 C to F");
    assert_eq!(neg40.title, "-40 °F");
    assert_eq!(neg40.fill_text.as_deref(), Some("-40"));

    assert_eq!(eval_one("25 с в ф").title, "77 °F");
    assert_eq!(eval_one("0 C to K").title, "273.15 K");
    assert_eq!(eval_one("100 цельсия в фаренгейты").title, "212 °F");

    // 4. Data (SI vs IEC)
    let gb_mib = eval_one("16 GB to MiB");
    assert!(gb_mib.copy_text.starts_with("15258.789"));
    assert_eq!(eval_one("1 GiB to MiB").title, "1 024 MiB");
    assert_eq!(eval_one("1 GB to MB").title, "1 000 MB");
    assert_eq!(eval_one("1 byte to bit").title, "8 bit");

    // 5. Time (human breakdown for non-integer sec -> h + RU declensions)
    for q in [
        "10000 sec to h",
        "10000 сек в часы",
        "10000 секунд в час",
        "10000 с в часов",
    ] {
        let t = eval_one(q);
        assert_eq!(t.title, "2h 46m 40s", "query {q:?}");
        assert_eq!(t.copy_text, "2h 46m 40s");
        assert!(t.fill_text.as_deref().is_some_and(|s| s.starts_with("2.7777")));
        assert!(t.subtitle.contains("2.7777"));
    }
    assert_eq!(eval_one("120 с в мин").title, "2 min");

    // 6. Speed
    assert_eq!(eval_one("36 km/h to m/s").title, "10 m/s");
    assert_eq!(eval_one("10 м/с в км/ч").title, "36 km/h");

    // 7. Area
    assert_eq!(eval_one("2 ha to m2").title, "20 000 m²");
    assert_eq!(eval_one("1 га в м2").title, "10 000 m²");

    // 8. Volume
    assert_eq!(eval_one("2.5 l to ml").title, "2 500 ml");
    assert_eq!(eval_one("1 м3 в литры").title, "1 000 L");

    // 9. Angle
    assert_eq!(eval_one("180 deg to rad").copy_text, "3.14159265359");
    assert_eq!(eval_one("0.5 оборота в градусы").title, "180 deg");

    // 10. Energy
    assert_eq!(eval_one("1 kWh to kJ").title, "3 600 kJ");
    assert_eq!(eval_one("1 ккал в дж").title, "4 184 J");
}

#[test]
fn today_is_the_local_date() {
    // 2026-12-30 23:30 UTC: already the 31st two hours further east.
    let now = days_from_civil(2026, 12, 30) * 86_400 + 23 * 3600 + 1800;
    let title = |q: &str, hours: i64| {
        calc::datetime::eval_datetime_at(q, false, now, hours * 3600)[0].title.clone()
    };
    assert_eq!(title("today + 1d", 0), "2026-12-31 (Thu)");
    assert_eq!(title("today + 1d", 2), "2027-01-01 (Fri)");
    assert_eq!(title("tomorrow - 1d", 2), "2026-12-31 (Thu)");
    // `now` says that it is UTC.
    assert_eq!(title("now + 10m", 2), "23:40 UTC");
}
