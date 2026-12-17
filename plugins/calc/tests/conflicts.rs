//! Exhaustive conflict matrix test suite for `haven-plugin-calc`.
//!
//! Covers 150+ tricky, borderline, declension, phrasing, wrong-layout,
//! false-positive app-name, and `fill_text` continuability cases.

use calc::{CalcRow, evaluate};

fn eval_one(q: &str) -> CalcRow {
    let rows = evaluate(q, false);
    assert_eq!(rows.len(), 1, "expected 1 row for {q:?}, got {rows:?}");
    rows.into_iter().next().expect("one row")
}

fn assert_empty(q: &str) {
    let rows = evaluate(q, false);
    assert!(
        rows.is_empty(),
        "expected 0 rows for {q:?}, got {rows:?}"
    );
}

// ---------------------------------------------------------------------------
// 1. Colon `:` conflicts (division vs clock time vs time diff vs aspect ratio)
// ---------------------------------------------------------------------------

#[test]
fn colon_conflicts() {
    assert_eq!(eval_one("10:2").title, "5");
    assert_eq!(eval_one("10 : 2").title, "5");
    assert_eq!(eval_one("100:25").title, "4");
    assert_eq!(eval_one("24:12").title, "2");
    assert_eq!(eval_one("14 : 30").title, "0.466666666667");

    // Bare clock times must NOT be evaluated as division.
    assert_empty("14:30");
    assert_empty("09:05");
    assert_empty("14:30:00");

    // Time arithmetic & time difference win over colon division.
    assert_eq!(eval_one("10:30 + 5m").title, "10:35");
    assert_eq!(eval_one("14:30 + 10m").title, "14:40");
    assert_eq!(eval_one("18:00 - 14:25").title, "3h 35m");

    // Aspect ratio wins over colon division.
    assert_eq!(eval_one("ratio 1920:1080").title, "16:9");
}

// ---------------------------------------------------------------------------
// 2. Caret `^` vs `**` vs bitwise XOR
// ---------------------------------------------------------------------------

#[test]
fn caret_power_vs_bitwise_xor() {
    assert_eq!(eval_one("2^8").title, "256");
    assert_eq!(eval_one("2 xor 8").title, "10");
    assert_eq!(eval_one("2**8").title, "256");
    assert_eq!(eval_one("0xff xor 0x0f").title, "240");
    assert_eq!(eval_one("2^3^2").title, "512");
    assert_eq!(eval_one("15 xor 5").title, "10");
}

// ---------------------------------------------------------------------------
// 3. `x` / `х` multiplication vs hex literals
// ---------------------------------------------------------------------------

#[test]
fn multiply_x_vs_hex_literals() {
    assert_eq!(eval_one("1920x1080").title, "2 073 600");
    assert_eq!(eval_one("1920х1080").title, "2 073 600");
    assert_eq!(eval_one("0x1080").title, "4 224");
    assert_eq!(eval_one("0ч1080").title, "4 224");
    assert_eq!(eval_one("0xFF * 2").title, "510");
    assert_eq!(eval_one("0чАА + 1").title, "256");
    assert_eq!(eval_one("0xFF").title, "255");
    assert_eq!(eval_one("0чАА").title, "255");
}

// ---------------------------------------------------------------------------
// 4. IPv4 vs division vs bare IP vs containment vs IP conversion
// ---------------------------------------------------------------------------

#[test]
fn ipv4_vs_division_and_bare_ip() {
    assert_empty("192.168.1.1");

    let sub24 = evaluate("192.168.1.1/24", false);
    assert_eq!(sub24.len(), 3);
    assert_eq!(sub24[0].title, "192.168.1.1 - 192.168.1.254");
    assert_eq!(sub24[2].title, "255.255.255.0");

    let sub8 = evaluate("10.0.0.1/8", false);
    assert_eq!(sub8.len(), 3);
    assert_eq!(sub8[2].title, "255.0.0.0");

    assert_eq!(eval_one("/24").title, "255.255.255.0");
    assert_eq!(eval_one("100/24").title, "4.16666666667");

    assert_eq!(
        eval_one("192.168.1.50 in 192.168.1.0/26").title,
        "Yes (in subnet)"
    );
    assert_eq!(
        eval_one("192.168.1.200 in 192.168.1.0/26").title,
        "No (outside subnet)"
    );
    assert_eq!(eval_one("192.168.1.1 to hex").title, "0xC0A80101");
}

// ---------------------------------------------------------------------------
// 5. Scale suffixes (`m`/`м`/`k`/`к`/`b`) vs Units vs Download time
// ---------------------------------------------------------------------------

#[test]
fn scale_suffixes_vs_units_and_bandwidth() {
    assert_eq!(eval_one("10m + 5m").title, "15 000 000");
    assert_eq!(eval_one("10 m to cm").title, "1 000 cm");
    assert_eq!(eval_one("10 m to cm").copy_text, "1000");
    assert_eq!(eval_one("10 м в см").title, "1 000 cm");
    assert_eq!(eval_one("10m to ft").title, "32.8083989501 ft");

    assert_eq!(eval_one("2k * 3").title, "6 000");
    assert_eq!(eval_one("2 к + 500").title, "2 500");
    assert_eq!(eval_one("300 k to c").title, "26.85 °C");
    assert_eq!(eval_one("300 к в с").title, "26.85 °C");

    assert_eq!(eval_one("50 gb / 100 mbps").title, "1h 6m 40s");
    assert_eq!(eval_one("50 gb to mb").title, "50 000 MB");
    assert_eq!(eval_one("50 gb to mb").copy_text, "50000");
    assert_eq!(eval_one("50 gib to mib").title, "51 200 MiB");
    assert_eq!(eval_one("50 gib to mib").copy_text, "51200");
}

// ---------------------------------------------------------------------------
// 6. Cyrillic single-letter disambiguation (`с`/`в`/`ф`/`к`/`м`)
// ---------------------------------------------------------------------------

#[test]
fn cyrillic_single_letter_disambiguation() {
    assert_eq!(eval_one("25 с в ф").title, "77 °F");
    assert_eq!(eval_one("10000 с в ч").title, "2h 46m 40s");
    assert_eq!(eval_one("с 120 до 150").title, "+25% (+30)");
    assert_eq!(eval_one("0чАА").title, "255");
    assert_eq!(eval_one("100 м в км").title, "0.1 km");
    assert_eq!(eval_one("1000 г в кг").title, "1 kg");
}

// ---------------------------------------------------------------------------
// 7. Russian declensions & diverse natural phrasings
// ---------------------------------------------------------------------------

#[test]
fn russian_unit_declensions() {
    let cases = [
        ("1 километр в метры", "1000"),
        ("5 километров в метрах", "5000"),
        ("2 километра в миллиметры", "2000000"),
        ("100 миль в километры", "160.9344"),
        ("1 миля в километры", "1.609344"),
        ("3 часа в минуты", "180"),
        ("1 час в секундах", "3600"),
        ("5 часов в минутах", "300"),
        ("1 день в часы", "24"),
        ("5 дней в часах", "120"),
        ("2 дня в минутах", "2880"),
    ];
    for (q, expected_copy) in cases {
        let row = eval_one(q);
        assert_eq!(row.copy_text, expected_copy, "query {q:?}");
    }

    assert_eq!(eval_one("10000 секунд в часах").title, "2h 46m 40s");
}

#[test]
fn base_conversion_declensions_and_connectors() {
    let cases = [
        ("255 в двоичную", "0b11111111"),
        ("255 в двоичной", "0b11111111"),
        ("255 в шестнадцатеричную", "0xFF"),
        ("255 в шестнадцатеричной", "0xFF"),
        ("255 в восьмеричную", "0o377"),
        ("255 в 2", "0b11111111"),
        ("255 в 16", "0xFF"),
        ("255 to binary", "0b11111111"),
        ("255 as hex", "0xFF"),
        ("255 into oct", "0o377"),
        ("255 -> bin", "0b11111111"),
    ];
    for (q, expected) in cases {
        let row = eval_one(q);
        assert_eq!(row.title, expected, "query {q:?}");
        assert_eq!(row.copy_text, expected, "query {q:?}");
    }
}

#[test]
fn natural_math_phrasings_ru_and_en() {
    let cases = [
        ("половина от 300", "150"),
        ("половину от 300", "150"),
        ("четверть от 100", "25"),
        ("треть от 90", "30"),
        ("5 в квадрате", "25"),
        ("3 в кубе", "27"),
        ("5 squared", "25"),
        ("3 cubed", "27"),
        ("корень из 144", "12"),
        ("квадратный корень из 81", "9"),
        ("square root of 64", "8"),
        ("200 плюс 15%", "230"),
        ("200 минус 15%", "170"),
        ("15 процентов от 200", "30"),
        ("1 процент от 500", "5"),
        ("2 процента от 500", "10"),
        ("15% of 200", "30"),
        ("15 pct of 200", "30"),
        ("100 разделить на 4", "25"),
        ("100 поделить на 4", "25"),
        ("100 divided by 4", "25"),
        ("100 over 4", "25"),
        ("6 умножить на 7", "42"),
        ("6 times 7", "42"),
        ("6 multiplied by 7", "42"),
        ("2 в степени 10", "1024"),
        ("2 to the power of 10", "1024"),
    ];
    for (q, expected_copy) in cases {
        let row = eval_one(q);
        assert_eq!(row.copy_text, expected_copy, "query {q:?}");
    }
}

// ---------------------------------------------------------------------------
// 8. Wrong keyboard layout (RU -> EN) across all modes
// ---------------------------------------------------------------------------

#[test]
fn wrong_keyboard_layout_all_modes() {
    assert_eq!(eval_one("ыйке(144)").title, "12");
    assert_eq!(eval_one("ышке(144)").title, "12");
    assert_eq!(eval_one("255 ещ руч").title, "0xFF");
    assert_eq!(eval_one("255 ещ ишт").title, "0b11111111");
    assert_eq!(eval_one("0чАА").title, "255");
    assert_eq!(eval_one("0и1010").title, "10");
    assert_eq!(eval_one("100 ль ещ ьш").title, "62.1371192237 mi");
    assert_eq!(eval_one("25 с ещ а").title, "77 °F");
    assert_eq!(eval_one("16 пи ещ ьи").title, "16 000 MB");
    assert_eq!(eval_one("срьщв 755").title, "rwxr-xr-x");
    assert_eq!(eval_one("кфешщ 2560 1440").title, "16:9");
    assert_eq!(eval_one("ьфык 255.255.252.0").title, "/22");
}

// ---------------------------------------------------------------------------
// 9. App names & non-math false-positive rejection (MUST return 0 rows)
// ---------------------------------------------------------------------------

#[test]
fn app_names_and_non_math_return_empty() {
    let non_math = [
        "notepad",
        "notepad++",
        "notepad-2",
        "7zip",
        "7-zip",
        "3d",
        "3d-builder",
        "win-10",
        "win11",
        "c++",
        "v2ray",
        "v2rayN",
        "steam",
        "cs2",
        "dota2",
        "chivalry 2",
        "chrome",
        "firefox",
        "vscode",
        "obs",
        "42",
        "192.168.1.1",
        "localhost",
        "cmd",
        "powershell",
        "calc",
        "limen",
        "nirukta",
        "r2d2",
        "mp3",
        "h264",
        "x64",
        "x86",
        "utf-8",
        "sha-256",
        "md5",
        "a-b",
        "foo/bar",
        r"c:\windows",
        "https://example.com",
        "2026-12-17",
        "14:30",
        "hex editor",
        "bin folder",
        "rgb fusion",
        "hsl color",
        "dec 15",
        "dec 2026",
        "192.168.1.1 192.168.1.2",
        "192.168.1.1/192.168.1.2",
        "chmod",
        "chmod foo",
    ];

    for q in non_math {
        assert_empty(q);
    }

    // Explicit spaces around hyphens remain valid subtraction (not an ISO date).
    assert_eq!(eval_one("2026 - 12 - 17").title, "1 997");
}

// ---------------------------------------------------------------------------
// 10. Continuability (`fill_text`) contract
// ---------------------------------------------------------------------------

#[test]
fn continuability_fill_text_contract() {
    // Scalar numeric / continuable results MUST provide `fill_text: Some(...)`.
    assert_eq!(eval_one("22+2").fill_text.as_deref(), Some("24"));
    let km_mi = eval_one("100 km to mi");
    assert_eq!(km_mi.title, "62.1371192237 mi");
    assert_eq!(km_mi.fill_text.as_deref(), Some("62.1371192237"));
    assert_eq!(eval_one("255 to hex").fill_text.as_deref(), Some("0xFF"));
    assert_eq!(eval_one("rwxr-xr-x").fill_text.as_deref(), Some("755"));
    assert!(eval_one("unix now").fill_text.is_some());

    // Non-continuable formatted results MUST have `fill_text: None`.
    let subnet_rows = evaluate("192.168.1.10/24", false);
    assert_eq!(subnet_rows.len(), 3);
    for row in &subnet_rows {
        assert_eq!(row.fill_text, None, "subnet row {row:?}");
    }

    assert_eq!(eval_one("chmod 755").fill_text, None);

    let color_rows = evaluate("#ff3b30", false);
    assert_eq!(color_rows.len(), 2);
    for row in &color_rows {
        assert_eq!(row.fill_text, None, "color row {row:?}");
    }

    assert_eq!(eval_one("ratio 2560 1440").fill_text, None);
    assert_eq!(eval_one("14:30 + 2h").fill_text, None);
    assert_eq!(eval_one("50 gb / 100 mbps").fill_text, None);
}

// ---------------------------------------------------------------------------
// 11. Relaxed input variations across subnet, color, chmod, ratio, base,
//     datetime, and units (end-to-end through `evaluate`)
// ---------------------------------------------------------------------------

#[test]
fn relaxed_subnet_variations() {
    for q in [
        "192.168.1.10 /24",
        "192.168.1.10 / 24",
        "192.168.1.10/ 24",
        "192.168.1.10 255.255.255.0",
        "192.168.1.10/255.255.255.0",
        "192.168.1.10 / 255.255.255.0",
    ] {
        let rows = evaluate(q, false);
        assert_eq!(rows.len(), 3, "query {q:?}");
        assert_eq!(rows[0].title, "192.168.1.1 - 192.168.1.254", "query {q:?}");
        assert_eq!(rows[2].title, "255.255.255.0", "query {q:?}");
    }

    assert_eq!(eval_one("/ 24").title, "255.255.255.0");
    assert_eq!(
        eval_one("192.168.1.50 in 192.168.1.0 / 26").title,
        "Yes (in subnet)"
    );
    assert_eq!(
        eval_one("192.168.1.50 in 192.168.1.0 255.255.255.192").title,
        "Yes (in subnet)"
    );
    assert_eq!(
        eval_one("192.168.1.1->bin").title,
        "11000000.10101000.00000001.00000001"
    );
    assert_eq!(eval_one("192.168.1.1=>hex").title, "0xC0A80101");
    assert_eq!(eval_one("192.168.1.1->int").title, "3232235777");
}

#[test]
fn relaxed_color_chmod_and_ratio_variations() {
    for q in [
        "rgb 255 0 128",
        "rgb 255, 0, 128",
        "rgb (255, 0, 128)",
        "кпи 255 0 128",
        "кпи (255, 0, 128)",
        "rgb 255 0 128->hex",
        "rgb 255 0 128 to hex",
        "rgb 255, 0, 128 в хекс",
        "rgb(255, 0, 128)=>hex",
    ] {
        assert_eq!(eval_one(q).title, "#FF0080", "query {q:?}");
    }

    for q in [
        "hsl 120 100% 50%",
        "hsl 120, 100%, 50%",
        "hsl (120, 100%, 50%)",
        "рыд 120 100% 50%",
        "hsl 120 100% 50%->hex",
        "hsl 120, 100%, 50% в хекс",
    ] {
        assert_eq!(eval_one(q).title, "#00FF00", "query {q:?}");
    }

    assert_eq!(eval_one("chmod  755").title, "rwxr-xr-x");
    assert_eq!(eval_one("чмод 755").title, "rwxr-xr-x");
    assert_eq!(eval_one("chmod rwxr-xr-x").title, "755");
    assert_eq!(eval_one("чмод rwxr-xr-x").title, "755");
    assert_eq!(eval_one("rwxr-xr-x->chmod").title, "755");

    assert_eq!(eval_one("ratio 1920 x 1080").title, "16:9");
    assert_eq!(eval_one("ratio 1920 : 1080").title, "16:9");
    assert_eq!(eval_one("ratio 1920 × 1080").title, "16:9");
    assert_eq!(eval_one("aspect ratio 1920 1080").title, "16:9");
    // Bare `1920 x 1080` and `10:2` remain math multiplication/division.
    assert_eq!(eval_one("1920 x 1080").title, "2 073 600");
    assert_eq!(eval_one("10:2").title, "5");
}

#[test]
fn relaxed_base_prefix_and_arrow_variations() {
    let cases = [
        ("hex 255", "0xFF"),
        ("bin 255", "0b11111111"),
        ("oct 255", "0o377"),
        ("dec 0xff", "255"),
        ("dec 0b1010", "10"),
        ("hex 10+5", "0xF"),
        ("хекс 255", "0xFF"),
        ("гекс 255", "0xFF"),
        ("окт 255", "0o377"),
        ("дек 0xff", "255"),
        ("двоичная 255", "0b11111111"),
        ("руч 255", "0xFF"),
        ("ишт 255", "0b11111111"),
        ("255->hex", "0xFF"),
        ("255 => bin", "0b11111111"),
        ("0xff->dec", "255"),
    ];
    for (q, expected) in cases {
        assert_eq!(eval_one(q).title, expected, "query {q:?}");
    }
}

#[test]
fn relaxed_datetime_and_unit_variations() {
    assert_eq!(eval_one("14:30+2h").title, "16:30");
    assert_eq!(eval_one("14:30-45m").title, "13:45");
    assert_eq!(eval_one("18:00-14:25").title, "3h 35m");
    assert_eq!(eval_one("2026-12-31-2026-12-17").title, "14 days");
    assert_eq!(eval_one("1734450000->date").title, "2024-12-17 15:40:00 UTC");
    assert_eq!(eval_one("1734450000=>utc").title, "2024-12-17 15:40:00 UTC");
    assert!(eval_one("today+7d").title.contains('-'));

    assert_eq!(eval_one("25c->f").title, "77 °F");
    assert_eq!(eval_one("100 km/h -> mph").title, "62.1371192237 mph");
    assert_eq!(eval_one("100 km / h -> mph").title, "62.1371192237 mph");
    assert_eq!(eval_one("100km/h->mph").title, "62.1371192237 mph");
    assert_eq!(eval_one("50gb/100mbps").title, "1h 6m 40s");
    assert_eq!(eval_one("50 gb / 100 mbps").title, "1h 6m 40s");
    assert_eq!(eval_one("50 gb / 50 mb / s").title, "16m 40s");
}
