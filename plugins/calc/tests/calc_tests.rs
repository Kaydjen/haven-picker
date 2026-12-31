//! Comprehensive unit and integration tests for `haven-plugin-calc`.

use calc::evaluate;
use calc::normalize::ru_to_en_layout;

fn eval_one(q: &str) -> calc::CalcRow {
    let rows = evaluate(q, false);
    assert_eq!(rows.len(), 1, "expected 1 row for {q:?}, got {rows:?}");
    rows.into_iter().next().expect("one row")
}

fn eval_scoped(q: &str) -> calc::CalcRow {
    let rows = evaluate(q, true);
    assert_eq!(rows.len(), 1, "expected 1 scoped row for {q:?}, got {rows:?}");
    rows.into_iter().next().expect("one row")
}

#[test]
fn basic_arithmetic_and_precedence() {
    assert_eq!(eval_one("2 + 2").title, "4");
    assert_eq!(eval_one("2 + 3 * 4").title, "14");
    assert_eq!(eval_one("(2 + 3) * 4").title, "20");
    assert_eq!(eval_one("10 / 4").title, "2.5");
    assert_eq!(eval_one("10 % 3").title, "1");

    // Power is right-associative and never XOR!
    assert_eq!(eval_one("2^3^2").title, "512");
    assert_eq!(eval_one("2**10").title, "1 024");
    assert_eq!(eval_one("2**10").copy_text, "1024");
    assert_eq!(eval_one("-2^2").title, "-4");
    assert_eq!(eval_one("(-2)^2").title, "4");
    assert_eq!(eval_one("2^-3").title, "0.125");
}

#[test]
fn float_noise_suppression_and_formatting() {
    let r = eval_one("0.1 + 0.2");
    assert_eq!(r.title, "0.3");
    assert_eq!(r.copy_text, "0.3");
    assert_eq!(r.fill_text.as_deref(), Some("0.3"));

    let big = eval_one("1000000 + 234567");
    assert_eq!(big.title, "1 234 567");
    assert_eq!(big.copy_text, "1234567");
    assert_eq!(big.fill_text.as_deref(), Some("1234567"));

    // Division by zero and invalid domains yield empty.
    assert_eq!(evaluate("10 / 0", false), Vec::new());
    assert_eq!(evaluate("sqrt(-1)", false), Vec::new());
    assert_eq!(evaluate("200!", false), Vec::new());
}

#[test]
fn implicit_multiplication_and_auto_close_parens() {
    assert_eq!(eval_one("2(3+4)").title, "14");
    assert_eq!(eval_one("(2+3)(4+5)").title, "45");
    assert_eq!(eval_one("3sqrt(9)").title, "9");
    assert_eq!(eval_one("2pi").copy_text, "6.28318530718");

    // Unclosed parentheses auto-close on the fly.
    assert_eq!(eval_one("(22+2").title, "24");
    assert_eq!(eval_one("sqrt(81").title, "9");
    assert_eq!(eval_one("((2+3)*4").title, "20");
}

#[test]
fn human_percentages_and_relations() {
    assert_eq!(eval_one("200 + 15%").title, "230");
    assert_eq!(eval_one("200 - 15%").title, "170");
    assert_eq!(eval_one("15% of 200").title, "30");
    assert_eq!(eval_one("15% от 200").title, "30");
    assert_eq!(eval_one("15 процентов от 200").title, "30");
    assert_eq!(eval_one("200 + 15 процентов").title, "230");

    let r1 = eval_one("45 of 180 as %");
    assert_eq!(r1.title, "25%");
    assert_eq!(r1.copy_text, "25%");
    assert_eq!(r1.fill_text.as_deref(), Some("25"));

    let r2 = eval_one("45 от 180 в %");
    assert_eq!(r2.title, "25%");
    let r3 = eval_one("45 из 180 в %");
    assert_eq!(r3.title, "25%");
    let r4 = eval_one("45 из 180 в процентах");
    assert_eq!(r4.title, "25%");

    let ch1 = eval_one("from 120 to 150");
    assert_eq!(ch1.title, "+25% (+30)");
    assert_eq!(ch1.copy_text, "+25%");
    assert_eq!(ch1.fill_text.as_deref(), Some("25"));

    let ch2 = eval_one("с 120 до 150");
    assert_eq!(ch2.title, "+25% (+30)");
    let ch3 = eval_one("от 150 до 120");
    assert_eq!(ch3.title, "-20% (-30)");
    assert_eq!(ch3.copy_text, "-20%");
    assert_eq!(ch3.fill_text.as_deref(), Some("-20"));
}

#[test]
fn functions_constants_and_factorial() {
    assert_eq!(eval_one("sqrt(144)").title, "12");
    assert_eq!(eval_one("cbrt(27)").title, "3");
    assert_eq!(eval_one("abs(-42)").title, "42");
    assert_eq!(eval_one("round(3.6)").title, "4");
    assert_eq!(eval_one("floor(3.9)").title, "3");
    assert_eq!(eval_one("ceil(3.1)").title, "4");
    assert_eq!(eval_one("sin(0)").title, "0");
    assert_eq!(eval_one("cos(0)").title, "1");
    assert_eq!(eval_one("tan(0)").title, "0");
    assert_eq!(eval_one("asin(0)").title, "0");
    assert_eq!(eval_one("acos(1)").title, "0");
    assert_eq!(eval_one("atan(0)").title, "0");
    assert_eq!(eval_one("ln(e)").title, "1");
    assert_eq!(eval_one("log(1000)").title, "3");
    assert_eq!(eval_one("log10(100)").title, "2");
    assert_eq!(eval_one("log2(1024)").title, "10");
    assert_eq!(eval_one("exp(0)").title, "1");
    assert_eq!(eval_one("min(3, 5, 1)").title, "1");
    assert_eq!(eval_one("max(3, 5, 1)").title, "5");
    assert_eq!(eval_one("gcd(12, 18)").title, "6");
    assert_eq!(eval_one("gcd(12,18)").title, "6");
    assert_eq!(eval_one("lcm(12, 18)").title, "36");
    assert_eq!(eval_one("min(1,5; 2,5)").title, "1.5");

    // Exact i128 factorial up to 33!, f64 above up to 170!.
    assert_eq!(eval_one("5!").title, "120");
    assert_eq!(eval_one("0!").title, "1");
    assert_eq!(
        eval_one("33!").copy_text,
        "8683317618811886495518194401280000000"
    );
    assert!(eval_one("34!").copy_text.contains('e'));
    assert!(eval_one("170!").copy_text.contains('e'));

    // Constants in scoped mode.
    assert_eq!(eval_one("=pi").copy_text, "3.14159265359");
    assert_eq!(eval_one("=tau").copy_text, "6.28318530718");
}

#[test]
fn exact_i128_and_bitwise_no_f64_loss() {
    // >53-bit exact integer addition (f64 would lose the +1).
    let r = eval_one("9007199254740992 + 1");
    assert_eq!(r.copy_text, "9007199254740993");

    // 13-digit ms timestamp arithmetic stays exact.
    let ts = eval_one("1700000000000 + 1234567890123");
    assert_eq!(ts.copy_text, "2934567890123");

    // 64-bit bitwise operations stay exact.
    let sh = eval_one("1 << 60");
    assert_eq!(sh.copy_text, "1152921504606846976");
    assert!(sh.subtitle.contains("0x1000000000000000"));

    assert_eq!(eval_one("0xFF & 0x0F").copy_text, "15");
    assert_eq!(eval_one("0xF0 | 0x0F").copy_text, "255");
    assert_eq!(eval_one("0xFF xor 0x0F").copy_text, "240");
    assert_eq!(eval_one("15 and 6").copy_text, "6");
    assert_eq!(eval_one("8 or 4").copy_text, "12");
    assert_eq!(eval_one("16 >> 2").copy_text, "4");
    assert_eq!(eval_one("16 shr 2").copy_text, "4");
    assert_eq!(eval_one("1 shl 8").copy_text, "256");
    assert_eq!(eval_one("~0").copy_text, "-1");
    assert_eq!(eval_one("not 0").copy_text, "-1");

    // Base literal alone triggers when unscoped and includes multi-base subtitle.
    let hex = eval_one("0xff");
    assert_eq!(hex.title, "255");
    assert!(hex.subtitle.contains("0xFF"));
    assert!(hex.subtitle.contains("0b11111111"));
    assert!(hex.subtitle.contains("0o377"));
}

#[test]
fn base_conversions() {
    let b1 = eval_one("255 to bin");
    assert_eq!(b1.title, "0b11111111");
    assert_eq!(b1.copy_text, "0b11111111");
    assert_eq!(b1.fill_text.as_deref(), Some("0b11111111"));
    assert!(b1.subtitle.contains("DEC 255"));
    assert!(b1.subtitle.contains("HEX 0xFF"));
    assert!(b1.subtitle.contains("OCT 0o377"));

    assert_eq!(eval_one("255 в двоичную").title, "0b11111111");
    assert_eq!(eval_one("255 в 2").title, "0b11111111");
    assert_eq!(eval_one("255 в bin").title, "0b11111111");
    assert_eq!(eval_one("255 -> hex").title, "0xFF");
    assert_eq!(eval_one("255 => oct").title, "0o377");
    assert_eq!(eval_one("255 → шестнадцатеричную").title, "0xFF");

    // Source base conversions.
    assert_eq!(eval_one("101010 bin to dec").title, "42");
    assert_eq!(eval_one("101010 из 2 в 10").title, "42");
    assert_eq!(eval_one("ff hex to dec").title, "255");
    assert_eq!(eval_one("0xff to dec").title, "255");

    // Arbitrary base 2..=36.
    let b36 = eval_one("255 to base 36");
    assert_eq!(b36.title, "73");
    assert_eq!(b36.fill_text, None);
    assert_eq!(eval_one("73 base 36 to dec").title, "255");
    assert_eq!(eval_one("255 в основание 36").title, "73");
}

#[test]
fn normalizer_unicode_ru_en_and_wrong_layout() {
    // Thousands separators & decimal commas.
    assert_eq!(eval_one("1 250 000 / 12").copy_text, "104166.666667");
    assert_eq!(eval_one("0b1010_0110").copy_text, "166");
    assert_eq!(eval_one("1,5 + 2,5").title, "4");

    // Unicode operators & x/х multiplication.
    assert_eq!(eval_one("6 × 7").title, "42");
    assert_eq!(eval_one("10 ÷ 2").title, "5");
    assert_eq!(eval_one("10 − 3").title, "7");
    assert_eq!(eval_one("5²").title, "25");
    assert_eq!(eval_one("3³").title, "27");
    assert_eq!(eval_one("√81").title, "9");
    assert_eq!(eval_one("1920x1080").copy_text, "2073600");
    assert_eq!(eval_one("1920х1080").copy_text, "2073600");

    // Russian & English phrasings.
    assert_eq!(eval_one("15 плюс 27").title, "42");
    assert_eq!(eval_one("100 минус 37").title, "63");
    assert_eq!(eval_one("6 умножить на 7").title, "42");
    assert_eq!(eval_one("84 разделить на 2").title, "42");
    assert_eq!(eval_one("2 в степени 8").title, "256");
    assert_eq!(eval_one("5 в квадрате").title, "25");
    assert_eq!(eval_one("3 в кубе").title, "27");
    assert_eq!(eval_one("корень из 144").title, "12");
    assert_eq!(eval_one("квадратный корень из 81").title, "9");
    assert_eq!(eval_one("кубический корень из 27").title, "3");
    assert_eq!(eval_one("половина от 90").title, "45");
    assert_eq!(eval_one("четверть от 100").title, "25");
    assert_eq!(eval_one("треть от 90").title, "30");
    assert_eq!(eval_one("10 plus 5 times 2").title, "20");
    assert_eq!(eval_one("square root of 64").title, "8");
    assert_eq!(eval_one("half of 50").title, "25");

    // Scale suffixes.
    assert_eq!(eval_one("1.5m * 2").copy_text, "3000000");
    assert_eq!(eval_one("1.5м * 2").copy_text, "3000000");
    assert_eq!(eval_one("5k + 500").copy_text, "5500");
    assert_eq!(eval_one("2 тыс + 500").copy_text, "2500");
    assert_eq!(eval_one("1.5 млн / 3").copy_text, "500000");
    assert_eq!(eval_one("10 / 2k").copy_text, "0.005");

    // Wrong keyboard layout (RU -> EN).
    assert_eq!(ru_to_en_layout("ыйке"), "sqrt");
    assert_eq!(eval_one("0чаа").copy_text, "255");
    assert_eq!(eval_one("0чАА").copy_text, "255");
    assert_eq!(eval_one("0и1010").copy_text, "10");
    assert_eq!(eval_one("0щ755").copy_text, "493");
    assert_eq!(eval_one("ыйке(16)").title, "4");
    assert_eq!(eval_one("ышке(16)").title, "4");
    assert_eq!(eval_one("255 ещ ишт").title, "0b11111111");
    assert_eq!(eval_one("255 ещ руч").title, "0xFF");
    assert_eq!(eval_one("15 чщк 10").title, "5");
    assert_eq!(eval_one("ьшт(3, 5)").title, "3");
    assert_eq!(eval_one("ьфч(3, 5)").title, "5");
}

#[test]
fn scoped_and_leading_equals() {
    let r1 = eval_one("=42");
    assert_eq!(r1.title, "42");
    assert_eq!(r1.subtitle, "0x2A · 0b101010 · 0o52");

    let r2 = eval_one("= 42");
    assert_eq!(r2.title, "42");
    assert_eq!(r2.subtitle, "0x2A · 0b101010 · 0o52");

    let r3 = eval_scoped("42");
    assert_eq!(r3.title, "42");
    assert_eq!(r3.subtitle, "0x2A · 0b101010 · 0o52");
}

#[test]
fn strict_false_positive_guard() {
    let rejected = [
        "",
        "   ",
        "=",
        "7zip",
        "notepad-2",
        "win-10",
        "42",
        "chrome",
        "192.168.1.1",
        "notepad++",
        "c++",
        "3d",
        "v2ray",
        "pi",
        "-5",
        "hello world",
        "2+",
    ];
    for q in rejected {
        assert!(
            evaluate(q, false).is_empty(),
            "expected empty result for non-calc query {q:?}, got {:?}",
            evaluate(q, false)
        );
    }
}

#[test]
fn a_percent_before_a_sign_is_a_percent() {
    assert_eq!(eval_one("100 + 10% - 5").title, "105");
    assert_eq!(eval_one("100 - 20% - 10%").title, "72");
    assert_eq!(eval_one("200 - 10% + 3").title, "183");
    assert_eq!(eval_one("50% + 50%").title, "1");
    assert_eq!(eval_one("10% + 10% + 5%").title, "0.25");
    assert_eq!(eval_one("15% + 5").title, "5.15");
    // The remainder stays.
    assert_eq!(eval_one("10 % 3").title, "1");
    assert_eq!(eval_one("10 % (3)").title, "1");
}

#[test]
fn commas_without_spaces_separate_arguments() {
    assert_eq!(eval_one("log(8,2)").title, "3");
    assert_eq!(eval_one("дщп(8,2)").title, "3");
    assert_eq!(eval_one("max(3,5,7)").title, "7");
    assert_eq!(eval_one("min(1,2,3)").title, "1");
    assert_eq!(eval_one("gcd(12,18,24)").title, "6");
    // Decimal commas elsewhere stay.
    assert_eq!(eval_one("sqrt(2,25)").title, "1.5");
    assert_eq!(eval_one("max(1,5; 2,5)").title, "2.5");
    assert_eq!(eval_one("1,5 + 2").title, "3.5");
}

#[test]
fn input_beyond_reason_gives_no_answer() {
    // A build without optimization needs more stack than a test thread has on Windows.
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(|| {
            for q in ["(", "-", "~", "sqrt "] {
                assert!(evaluate(&format!("{}1", q.repeat(5_000)), false).is_empty(), "{q}");
            }
            assert_eq!(eval_one(&format!("{}1 + 1", "(".repeat(50))).title, "2");
        })
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(eval_one("1 << 4").title, "16");
    for q in [
        "255 << 125",
        "1 << 127",
        "today + 99999999999999999999 days",
        "today + 9999999999999 weeks",
        "today - 99999999999999999999 years",
        "2026-12-31 + 99999999 days",
        "14:30 + 99999999999999999999 h",
        "now + 99999999999999999999 h",
    ] {
        assert!(evaluate(q, false).is_empty(), "{q}: {:?}", evaluate(q, false));
    }
}
