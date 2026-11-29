//! Type checks across multiple return values (feature `typing`): a call's
//! declared results are checked wherever they land, by position. Lua's rules
//! decide where that is: a call spreads all its results only as the last of a
//! list (`local a, b = f()`, `g(1, f())`, `return x, f()`); anywhere else it
//! gives one. `...T` declares any number of further `T`s.
#![cfg(feature = "typing")]

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
}
fn ok(src: &str) {
    if let Err(e) = run(src) {
        panic!("expected no error, got: {e}\n{src}");
    }
}
fn type_error(src: &str, needle: &str) {
    match run(src) {
        Err(e) => assert!(
            e.contains("TypeError") && e.contains(needle),
            "expected a TypeError containing {needle:?}, got: {e}\n{src}"
        ),
        Ok(v) => panic!("expected a type error containing {needle:?}, but it ran: {v:?}\n{src}"),
    }
}

const F: &str = "local function f(): (number, string) return 1, 's' end ";

#[test]
fn locals_take_each_result() {
    ok(&format!("{F} local a: number, b: string = f()"));
    type_error(
        &format!("{F} local a: number, b: number = f()"),
        "Type 'string' could not be converted into 'number'",
    );
    // a third local gets nil
    type_error(
        &format!("{F} local a: number, b: string, c: number = f()"),
        "Type 'nil' could not be converted into 'number'",
    );
    // after a leading value the call fills the rest
    ok(&format!("{F} local z: boolean, a: number, b: string = true, f()"));
}

#[test]
fn a_call_before_the_end_gives_one_value() {
    // `f(), 1`: f is cut to its first result, so b gets 1
    type_error(
        &format!("{F} local a: number, b: string = f(), 1"),
        "Type 'number' could not be converted into 'string'",
    );
}

#[test]
fn assignment_takes_each_result() {
    type_error(
        &format!("{F} local a: number, b: number = 0, 0 a, b = f()"),
        "Type 'string' could not be converted into 'number'",
    );
    ok(&format!("{F} local a: number, b: string = 0, '' a, b = f()"));
}

#[test]
fn strict_mode_infers_each_local() {
    type_error(
        &format!("--!strict\n{F} local a, b = f() local n: number = b"),
        "Type 'string' could not be converted into 'number'",
    );
    ok(&format!("--!strict\n{F} local a, b = f() local s: string = b"));
}

#[test]
fn returning_another_functions_results() {
    // used to report "nil (return value 2)": the tail call returns both
    ok(&format!("{F} local function g(): (number, string) return f() end"));
    type_error(
        &format!("{F} local function g(): (number, number) return f() end"),
        "Type 'string' could not be converted into 'number' (return value 2)",
    );
    type_error(
        &format!("{F} local function g(): (number, string, string) return f() end"),
        "Type 'nil' could not be converted into 'string' (return value 3)",
    );
    // after other values too
    ok(&format!("{F} local function g(): (boolean, number, string) return true, f() end"));
    type_error(
        &format!("{F} local function g(): (boolean, number, number) return true, f() end"),
        "Type 'string' could not be converted into 'number' (return value 3)",
    );
    // unknown results: nothing to check, and no false error
    ok("local function u() return 1 end local function g(): (number, string) return u() end");
}

#[test]
fn a_trailing_call_fills_the_arguments() {
    ok(&format!("{F} local function h(a: number, b: string) end h(f())"));
    type_error(
        &format!("{F} local function h(a: number, b: number) end h(f())"),
        "Type 'string' could not be converted into 'number' (argument 2)",
    );
    type_error(
        &format!("{F} local function h(z: string, a: number, b: number) end h('z', f())"),
        "(argument 3)",
    );
    // the earlier arguments are still checked
    type_error(
        &format!("{F} local function h(z: string, a: number, b: string) end h(5, f())"),
        "(argument 1)",
    );
    // a vararg callee still counts them at run time
    assert_eq!(
        run(&format!("{F} local function h(...) return select('#', ...) end return h(f())")),
        Ok(ExVal::Integer(2))
    );
}

#[test]
fn variadic_return_types() {
    ok("local function f(): (number, ...string) return 1, 'a', 'b' end");
    ok("local function f(): (number, ...string) return 1 end");
    type_error(
        "local function f(): (number, ...string) return 1, 'a', 2 end",
        "Type 'number' could not be converted into 'string' (return value 3)",
    );
    ok("local function f(): ...string return 'a', 'b' end local a: string, b: string = f()");
    type_error(
        "local function f(): ...string return 'a' end local a: string, b: number = f()",
        "Type 'string' could not be converted into 'number'",
    );
    // forwarding a `...T`
    ok("local function f(): ...number return 1 end local function g(): ...number return f() end");
    type_error(
        "local function f(): ...number return 1 end local function g(): (string, ...number) return f() end",
        "(return value 1)",
    );
    // spread into arguments
    type_error(
        "local function f(): ...number return 1 end local function h(a: number, b: string) end h(f())",
        "(argument 2)",
    );
}

#[test]
fn function_types_compare_results_by_position() {
    type_error(
        "local cb: () -> (number, string) = function(): (number, number) return 1, 2 end",
        "could not be converted into '() -> (number, string)'",
    );
    ok("local x: (number) -> (number, ...string) = function(n: number): (number, string, string) return n, 'a', 'b' end");
    type_error(
        "local x: (number) -> (number, ...string) = function(n: number): (number, string, number) return n, 'a', 3 end",
        "could not be converted into '(number) -> (number, ...string)'",
    );
    // a fixed slot can be filled from the other side's `...T`
    ok("local x: () -> (number, number) = function(): ...number return 1, 2 end");
}

#[test]
fn signatures_print_their_tails() {
    type_error(
        "local x: () -> (number, ...string) = 5",
        "Type 'number' could not be converted into '() -> (number, ...string)'",
    );
    type_error(
        "local x: () -> ...string = 5",
        "into '() -> (...string)'",
    );
}

#[test]
fn variadic_parameter_types_parse() {
    // `(...number)` used to read `number` as a second parameter
    ok("local f: (...number) -> number = function(...) return 1 end f(1, 2, 3)");
}

#[test]
fn a_tail_must_come_last() {
    assert!(run("local function f(): (...string, number) return 'a' end").is_err());
}
