//! `math.atan/asin/acos/exp/log/fmod` and `table.sort`.

use silt_lua::gc_arena::Mutation;
use silt_lua::userdata::InnerResult;
use silt_lua::{Compiler, ExVal, Lua, Value, VM};

fn run(src: &str) -> Result<ExVal, String> {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.run(None, src, &mut comp).map_err(|e| e.to_string())
}
fn num(src: &str) -> f64 {
    match run(src) {
        Ok(ExVal::Number(n)) => n,
        other => panic!("expected a float from {src:?}, got {other:?}"),
    }
}
fn near(src: &str, want: f64) {
    let got = num(src);
    assert!((got - want).abs() < 1e-12, "{src}: got {got}, want {want}");
}
fn string(src: &str, want: &str) {
    assert_eq!(run(src), Ok(ExVal::String(want.to_string())), "{src}");
}
fn err(src: &str) -> String {
    match run(src) {
        Err(e) => e,
        Ok(v) => panic!("expected an error from {src:?}, got {v:?}"),
    }
}

use std::f64::consts::PI;

// ---- math ------------------------------------------------------------------

#[test]
fn atan_one_argument() {
    near("return math.atan(1)", PI / 4.0);
    near("return math.atan(0)", 0.0);
    near("return math.atan(-1)", -PI / 4.0);
}

#[test]
fn atan_two_arguments_picks_the_quadrant() {
    near("return math.atan(1, 1)", PI / 4.0);
    near("return math.atan(1, -1)", 3.0 * PI / 4.0);
    near("return math.atan(-1, -1)", -3.0 * PI / 4.0);
    near("return math.atan(-1, 1)", -PI / 4.0);
    near("return math.atan(1, 0)", PI / 2.0);
    near("return math.atan(0, -1)", PI);
}

#[test]
fn asin_acos() {
    near("return math.asin(1)", PI / 2.0);
    near("return math.asin(0.5)", PI / 6.0);
    near("return math.acos(1)", 0.0);
    near("return math.acos(0)", PI / 2.0);
    near("return math.acos(-1)", PI);
    assert!(num("return math.asin(2)").is_nan());
}

#[test]
fn exp_and_log() {
    near("return math.exp(0)", 1.0);
    near("return math.exp(1)", std::f64::consts::E);
    near("return math.log(1)", 0.0);
    near("return math.log(math.exp(3))", 3.0);
    near("return math.log(8, 2)", 3.0);
    near("return math.log(1000, 10)", 3.0);
    near("return math.log(81, 3)", 4.0);
    assert_eq!(num("return math.log(0)"), f64::NEG_INFINITY);
}

#[test]
fn fmod() {
    // integers stay integers and the result takes the dividend's sign (unlike %)
    assert_eq!(run("return math.fmod(7, 3)"), Ok(ExVal::Integer(1)));
    assert_eq!(run("return math.fmod(-7, 3)"), Ok(ExVal::Integer(-1)));
    assert_eq!(run("return math.fmod(7, -3)"), Ok(ExVal::Integer(1)));
    assert_eq!(run("return -7 % 3"), Ok(ExVal::Integer(2)));
    near("return math.fmod(5.5, 2)", 1.5);
    near("return math.fmod(-5.5, 2)", -1.5);
    assert!(err("return math.fmod(1, 0)").contains("zero"));
    assert!(num("return math.fmod(1.0, 0)").is_nan());
}

#[test]
fn math_argument_errors() {
    for src in [
        "return math.atan()",
        "return math.atan({})",
        "return math.atan(1, {})",
        "return math.asin('x')",
        "return math.log()",
        "return math.log(2, {})",
        "return math.fmod(1)",
        "return math.exp(nil)",
    ] {
        assert!(err(src).contains("number expected"), "{src}");
    }
}

// ---- table.sort --------------------------------------------------------------

#[test]
fn sort_numbers_default_order() {
    string("local t = {5, 2, 8, 1, 9, 3} table.sort(t) return table.concat(t, ',')", "1,2,3,5,8,9");
    string("local t = {3, 1.5, 2, -1, 2.5} table.sort(t) return table.concat(t, ',')", "-1,1.5,2,2.5,3");
}

#[test]
fn sort_strings_default_order() {
    string(
        "local t = {'pear', 'apple', 'fig', 'Zed'} table.sort(t) return table.concat(t, ',')",
        "Zed,apple,fig,pear",
    );
}

#[test]
fn sort_trivial_tables() {
    string("local t = {} table.sort(t) return table.concat(t, ',')", "");
    string("local t = {7} table.sort(t) return table.concat(t, ',')", "7");
    string("local t = {2, 1} table.sort(t) return table.concat(t, ',')", "1,2");
}

#[test]
fn sort_returns_nothing_and_keeps_other_keys() {
    assert_eq!(run("local t = {3, 1, 2, name = 'n'} local r = table.sort(t) return r"), Ok(ExVal::Nil));
    string("local t = {3, 1, 2, name = 'n'} table.sort(t) return t.name .. #t .. t[1] .. t[3]", "n313");
}

#[test]
fn sort_with_closure_comparator() {
    string(
        "local t = {5, 2, 8, 1, 9, 3} table.sort(t, function(a, b) return a > b end)
         return table.concat(t, ',')",
        "9,8,5,3,2,1",
    );
    // arrow function comparator
    string("local t = {5, 2, 8} table.sort(t, (a, b) -> a > b) return table.concat(t, ',')", "8,5,2");
}

#[test]
fn sort_comparator_can_capture_upvalues_and_count_calls() {
    assert_eq!(
        run("local calls = 0
             local key = {a = 3, b = 1, c = 2}
             local t = {'a', 'b', 'c'}
             table.sort(t, function(x, y) calls = calls + 1 return key[x] < key[y] end)
             return (calls > 0) and table.concat(t, '') == 'bca'"),
        Ok(ExVal::Bool(true))
    );
}

#[test]
fn sort_tables_by_field() {
    string(
        "local t = {{n = 'c', v = 3}, {n = 'a', v = 1}, {n = 'b', v = 2}}
         table.sort(t, function(a, b) return a.v < b.v end)
         return t[1].n .. t[2].n .. t[3].n",
        "abc",
    );
}

#[test]
fn sort_is_stable() {
    // equal keys keep their original relative order
    string(
        "local t = {}
         local keys = {2, 1, 2, 1, 3, 1, 2, 3, 1, 2, 2, 1, 3}
         for i = 1, #keys do t[i] = {k = keys[i], i = i} end
         table.sort(t, function(a, b) return a.k < b.k end)
         local out = {}
         for i = 1, #t do out[i] = t[i].k .. ':' .. t[i].i end
         return table.concat(out, ' ')",
        "1:2 1:4 1:6 1:9 1:12 2:1 2:3 2:7 2:10 2:11 3:5 3:8 3:13",
    );
}

#[test]
fn sort_larger_input_matches_expected() {
    assert_eq!(
        run("local t = {}
             local x = 7
             for i = 1, 500 do x = (x * 31 + 11) % 1009 t[i] = x end
             table.sort(t)
             for i = 2, #t do if t[i - 1] > t[i] then return false end end
             return #t == 500"),
        Ok(ExVal::Bool(true))
    );
}

#[test]
fn sort_mixed_types_is_an_error() {
    let e = err("local t = {3, 'a', 1} table.sort(t)");
    assert!(e.contains("string") && e.contains("integer"), "{e}");
    assert!(!err("local t = {{}, {}} table.sort(t)").is_empty());
}

#[test]
fn sort_bad_arguments() {
    assert!(err("table.sort(5)").contains("table expected"));
    assert!(err("table.sort()").contains("table expected"));
    assert!(err("table.sort({2, 1}, 5)").contains("function expected"));
}

#[test]
fn sort_comparator_error_propagates_and_is_catchable() {
    let e = err("local t = {3, 1, 2} table.sort(t, function(a, b) error('boom') end)");
    assert!(e.contains("boom"), "{e}");
    string(
        "local t = {3, 1, 2}
         local ok, msg = pcall(table.sort, t, function(a, b) error('boom') end)
         return tostring(ok) .. ':' .. table.concat(t, ',')",
        "false:3,1,2",
    );
}

#[test]
fn sort_inside_a_function_keeps_the_callers_locals() {
    // the comparator runs on a nested interpreter loop; the caller's stack must survive
    assert_eq!(
        run("local function top(t)
                 local a, b, c = 10, 20, 30
                 table.sort(t, function(x, y) local p, q = x, y return p < q end)
                 return a + b + c + t[1]
             end
             return top({9, 4, 6})"),
        Ok(ExVal::Integer(64))
    );
}

fn descending<'l>(_: &mut VM<'l>, _: &Mutation<'l>, (a, b): (i64, i64)) -> InnerResult<'l> {
    Ok(Value::Bool(a > b))
}

#[test]
fn sort_with_native_comparator() {
    let mut lua = Lua::new_with_standard();
    let mut comp = Compiler::new();
    lua.enter(|vm, mc| vm.register_native_function(mc, "descending", descending));
    assert_eq!(
        lua.run(
            None,
            "local t = {5, 2, 8, 1} table.sort(t, descending) return table.concat(t, ',')",
            &mut comp
        )
        .map_err(|e| e.to_string()),
        Ok(ExVal::String("8,5,2,1".to_string()))
    );
}
