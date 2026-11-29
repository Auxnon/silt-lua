//! A `local` is in scope only after its statement (Interval handoff B4): the
//! right-hand side of `local x = x` reads the `x` that was visible before.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> ExVal {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
        .unwrap()
}

#[test]
fn top_level_local_caches_a_global() {
    assert_eq!(
        run("clock = 42 local clock = clock clock = 7 return clock"),
        ExVal::Integer(7)
    );
    assert_eq!(
        run("clock = 42 local clock = clock return clock"),
        ExVal::Integer(42)
    );
}

#[test]
fn the_global_is_untouched() {
    assert_eq!(
        run("g = 42 do local g = g g = 1 end return g"),
        ExVal::Integer(42)
    );
}

#[test]
fn shadowing_an_outer_local() {
    assert_eq!(
        run("function f() local x = 1 do local x = x + 1 return x end end return f()"),
        ExVal::Integer(2)
    );
    assert_eq!(
        run("local t = {5} local t = t[1] return t"),
        ExVal::Integer(5)
    );
}

#[test]
fn swapping_through_new_locals() {
    assert_eq!(
        run("local a, b = 1, 2 local a, b = b, a return a * 10 + b"),
        ExVal::Integer(21)
    );
}

#[test]
fn a_function_value_does_not_see_its_own_local() {
    // `local g = function ...` (unlike `local function g`) is not recursive in Lua
    assert_eq!(
        run("function f() local g = function() return g end return g() end return f() == nil"),
        ExVal::Bool(true)
    );
}

#[test]
fn local_function_is_still_recursive() {
    assert_eq!(
        run("local function r(n) if n == 0 then return 0 end return n + r(n - 1) end return r(4)"),
        ExVal::Integer(10)
    );
}

#[test]
fn locals_inside_the_right_hand_side_keep_their_own_scope() {
    assert_eq!(
        run(
            "x = 100
             local x = (function() local y = 2 local y = y * 3 return y end)() + x
             return x"
        ),
        ExVal::Integer(106)
    );
}

#[test]
fn later_statements_see_the_new_local() {
    assert_eq!(
        run("x = 1 local x = x + 1 local y = x * 10 return y"),
        ExVal::Integer(20)
    );
}
