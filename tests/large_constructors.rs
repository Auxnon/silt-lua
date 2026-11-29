//! Table constructors of any size (Interval handoff A1). Positional values are moved
//! into the table every 50 (Lua's LFIELDS_PER_FLUSH), so neither the stack nor the
//! constructor's count operand bounds a constructor; repeated number literals share
//! one constant, so a data file of thousands of `1`s doesn't exhaust the chunk.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> ExVal {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
        .unwrap()
}

fn list(items: impl Iterator<Item = String>) -> String {
    items.collect::<Vec<_>>().join(",\n")
}

#[test]
fn three_thousand_records() {
    let body = list((1..=3000).map(|i| format!("{{a = {i}}}")));
    let src = format!("T = {{{body}}} return #T * 1000000 + T[1].a * 10000 + T[3000].a");
    assert_eq!(run(&src), ExVal::Integer(3000 * 1_000_000 + 10_000 + 3000));
}

#[test]
fn many_distinct_strings() {
    let body = list((1..=270).map(|i| format!("\"s{i}\"")));
    let src = format!("local T = {{{body}}} return T[1] .. T[51] .. T[270] .. #T");
    assert_eq!(run(&src), ExVal::String("s1s51s270270".into()));
}

#[test]
fn every_flush_boundary_keeps_order() {
    // sizes around the 50-value batches
    for n in [49, 50, 51, 99, 100, 101, 255, 256, 257] {
        let body = list((1..=n).map(|i| i.to_string()));
        let src = format!(
            "local t = {{{body}}} for i = 1, #t do if t[i] ~= i then return -i end end return #t"
        );
        assert_eq!(run(&src), ExVal::Integer(n), "{n} values");
    }
}

#[test]
fn keys_and_a_trailing_vararg_across_flushes() {
    let body = list((1..=120).map(|i| i.to_string()));
    let src = format!(
        "function f(...) return {{{body}, x = 5, ...}} end
         local t = f('a', 'b', 'c')
         return #t .. t[120] .. t[121] .. t[123] .. t.x"
    );
    assert_eq!(run(&src), ExVal::String("123120ac5".into()));
}

#[test]
fn a_nil_hole_across_a_flush() {
    let first = list((0..99).map(|_| "x".to_string()));
    let second = list((0..51).map(|_| "x * 2".to_string()));
    let src = format!(
        "local x = 7 local t = {{{first}, nil, {second}}}
         return (t[99] == 7 and t[100] == nil and t[101] == 14 and t[151] == 14)"
    );
    assert_eq!(run(&src), ExVal::Bool(true));
}

#[test]
fn nested_wide_constructors() {
    fn nest(depth: u32) -> String {
        let inner = if depth == 0 { "1".to_string() } else { nest(depth - 1) };
        format!("{{{}}}", vec![inner; 60].join(","))
    }
    let src = format!("local T = {} return #T + #T[60] + T[60][60][60]", nest(2));
    assert_eq!(run(&src), ExVal::Integer(121));
}

#[test]
fn repeated_literals_share_constants() {
    // well past the 65535 constants a chunk can address
    let body = list((0..100_000).map(|_| "1".to_string()));
    let src = format!("local T = {{{body}}} return #T");
    assert_eq!(run(&src), ExVal::Integer(100_000));
}

#[test]
fn shared_constants_keep_distinct_values_apart() {
    let got = run(
        "local c, d = 0.0, -0.0
         return 1 / c > 0 and 1 / d < 0 and 1 / 0.0 > 0 and 1 / -0.0 < 0",
    );
    assert_eq!(got, ExVal::Bool(true));
}
