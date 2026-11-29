//! Number and string literal forms (Interval handoff C1–C4), checked against Lua 5.4.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> ExVal {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
        .unwrap()
}

fn fails(src: &str) -> String {
    match Lua::new_with_standard().run(None, src, &mut Compiler::new()) {
        Ok(v) => panic!("{src} should not compile, got {v:?}"),
        Err(e) => e.to_string(),
    }
}

// ── C1: exponents ────────────────────────────────────────────────────────────

#[test]
fn exponent_literals() {
    assert_eq!(run("return 1e21 == 10^21"), ExVal::Bool(true));
    assert_eq!(run("return 2.5E3"), ExVal::Number(2500.0));
    assert_eq!(run("return 1E+2"), ExVal::Number(100.0));
    assert_eq!(run("return 1e-7 * 1e7"), ExVal::Number(1.0));
    assert_eq!(run("return .5e1"), ExVal::Number(5.0));
}

#[test]
fn malformed_exponents_are_errors() {
    for src in ["return 1e", "return 1e+", "return 3e2x"] {
        assert!(fails(src).contains("Invalid number"), "{src}");
    }
}

// ── C2: hex ──────────────────────────────────────────────────────────────────

#[test]
fn hex_integers() {
    assert_eq!(run("return 0xFF"), ExVal::Integer(255));
    assert_eq!(run("return 0XaB"), ExVal::Integer(171));
    assert_eq!(run("return 0x7FFFFFFFFFFFFFFF"), ExVal::Integer(i64::MAX));
    // wraps past 64 bits, as in Lua
    assert_eq!(run("return 0xFFFFFFFFFFFFFFFF"), ExVal::Integer(-1));
}

#[test]
fn hex_floats() {
    assert_eq!(run("return 0x1p4"), ExVal::Number(16.0));
    assert_eq!(run("return 0x.8"), ExVal::Number(0.5));
    assert_eq!(run("return 0xA.8p1"), ExVal::Number(21.0));
    assert_eq!(run("return 0x1P-2"), ExVal::Number(0.25));
}

#[test]
fn malformed_hex_is_an_error() {
    for src in ["return 0x", "return 0xZ", "return 0x1g"] {
        assert!(fails(src).contains("Invalid number"), "{src}");
    }
}

// ── C3: escapes ──────────────────────────────────────────────────────────────

#[test]
fn decimal_escapes() {
    assert_eq!(run(r#"return "\65\066\0671""#), ExVal::String("ABC1".into()));
    assert_eq!(run(r#"return #"\0\1\127x""#), ExVal::Integer(4));
    assert!(fails(r#"return "\256""#).contains("too large"));
}

#[test]
fn hex_escapes() {
    assert_eq!(run(r#"return "\x41\x62""#), ExVal::String("Ab".into()));
    // bytes that spell UTF-8 make that character
    assert_eq!(run(r#"return "\xE2\x82\xAC" == "€""#), ExVal::Bool(true));
    assert!(fails(r#"return "\x4""#).contains("hexadecimal digit expected"));
}

#[test]
fn unicode_escapes() {
    assert_eq!(run(r#"return "\u{48}\u{20AC}""#), ExVal::String("H€".into()));
    assert!(fails(r#"return "\u{110000}""#).contains("not a valid code point"));
    assert!(fails(r#"return "\u48""#).contains("missing '{'"));
}

#[test]
fn z_skips_whitespace() {
    assert_eq!(run("return \"a\\z\n      b\""), ExVal::String("ab".into()));
    // the line count stays right after a \z that eats a newline
    let e = fails("local s = \"a\\z\n\n  b\"\nlocal x = = 1");
    assert!(e.contains("@4:"), "{e}");
}

#[test]
fn bytes_that_are_not_utf8_are_an_error() {
    // silt strings are UTF-8 text; a lone high byte has no character to be
    assert!(fails(r#"return "\255""#).contains("UTF-8"));
}

#[test]
fn simple_escapes_still_work() {
    assert_eq!(
        run(r#"return "\a\b\f\n\r\t\v\\\"\'\0""#),
        ExVal::String("\u{7}\u{8}\u{c}\n\r\t\u{b}\\\"'\0".into())
    );
}

// ── C4: integers past 64 bits ────────────────────────────────────────────────

#[test]
fn big_decimal_integers_become_floats() {
    assert_eq!(run("return 99999999999999999999"), ExVal::Number(1e20));
    assert_eq!(run("return 9223372036854775807"), ExVal::Integer(i64::MAX));
    assert_eq!(run("return 9223372036854775808"), ExVal::Number(9223372036854775808.0));
}
