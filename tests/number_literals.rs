//! Number literal forms: scientific notation and hex integers.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.run(None, src, &mut comp).map_err(|e| e.to_string())
}
fn float(src: &str, want: f64) {
    assert_eq!(run(src), Ok(ExVal::Number(want)), "{src}");
}
fn int(src: &str, want: i64) {
    assert_eq!(run(src), Ok(ExVal::Integer(want)), "{src}");
}

#[test]
fn scientific_notation_is_a_float() {
    float("return 1e3", 1000.0);
    float("return 1E3", 1000.0);
    float("return 1.5e-3", 0.0015);
    float("return 2E+2", 200.0);
    float("return 5e0", 5.0);
    float("return 12.25e2", 1225.0);
    float("return .5e1", 5.0);
    float("return 1e-2", 0.01);
}

#[test]
fn scientific_notation_in_expressions() {
    float("return 1e3 + 1", 1001.0);
    float("return 2e2*2", 400.0);
    float("local t = {1e1, 2e1} return t[1] + t[2]", 30.0);
    float("return -1e2", -100.0);
    float("local x = 1e3-1 return x", 999.0);
}

#[test]
fn hex_integers() {
    int("return 0xFF", 255);
    int("return 0Xff", 255);
    int("return 0x0", 0);
    int("return 0x10 + 1", 17);
    int("return 0xDEADbeef", 0xDEADBEEF);
    int("return 0x7fffffffffffffff", i64::MAX);
    // wraps like Lua
    int("return 0xffffffffffffffff", -1);
    int("local t = {0x1, 0x2} return t[1] | t[2]", 3);
}

#[test]
fn identifiers_starting_with_e_are_unaffected() {
    int("local e = 2 return e", 2);
    int("local e3 = 4 return e3", 4);
    int("local t = {e = 5} return t.e", 5);
    int("local x = 3 local e = 1 return x+e", 4);
}

#[test]
fn malformed_numbers_are_errors() {
    for src in ["return 1e", "return 1e+", "return 0x", "return 0xG", "return 1e5x", "return 1e2.5", "return 3x"] {
        assert!(run(src).is_err(), "{src} should not compile");
    }
}

#[cfg(feature = "under-number")]
#[test]
fn underscores_still_work() {
    int("return 1_000", 1000);
    int("return 0xFF_FF", 0xFFFF);
}
