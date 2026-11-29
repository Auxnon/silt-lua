//! Floats print as Lua 5.4 writes them (Interval handoff D2): `%.14g`, then `.0`
//! when that reads as an integer.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> ExVal {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
        .unwrap()
}

#[test]
fn tostring_matches_lua() {
    let cases = [
        ("2.0", "2.0"),
        ("100.0", "100.0"),
        ("0.1", "0.1"),
        ("1/3", "0.33333333333333"),
        ("1.5", "1.5"),
        ("1e21", "1e+21"),
        ("1e100", "1e+100"),
        ("1e15", "1e+15"),
        ("1e-5", "1e-05"),
        ("0.0001", "0.0001"),
        ("-0.0", "-0.0"),
        ("123456789012345.0", "1.2345678901234e+14"),
        ("2^53", "9.007199254741e+15"),
        ("1/0", "inf"),
        ("-1/0", "-inf"),
        ("3", "3"),
        ("10 // 3", "3"),
        ("10 / 2", "5.0"),
    ];
    for (expr, want) in cases {
        assert_eq!(run(&format!("return tostring({expr})")), ExVal::String(want.into()), "{expr}");
    }
}

#[test]
fn concatenation_and_table_concat_agree() {
    assert_eq!(run("return 2.0 .. '|' .. 0.5 .. '|' .. 7"), ExVal::String("2.0|0.5|7".into()));
    assert_eq!(run("return table.concat({1.0, 2, 2.5}, ',')"), ExVal::String("1.0,2,2.5".into()));
}
