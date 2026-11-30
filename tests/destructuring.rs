//! Destructuring: `{x, y = py}` takes fields by name, `[a, b]` takes `t[1]`,
//! `t[2]`. Patterns work after `local`, `:=` and `=`, as `for` variables, and as
//! function and arrow parameters. Each compiles to the field reads it stands for.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
}
fn int(src: &str) -> i64 {
    match run(src) {
        Ok(ExVal::Integer(i)) => i,
        other => panic!("{src}: {other:?}"),
    }
}
fn s(src: &str) -> String {
    match run(src) {
        Ok(ExVal::String(s)) => s,
        other => panic!("{src}: {other:?}"),
    }
}
fn err(src: &str, needle: &str) {
    match run(src) {
        Err(e) => assert!(e.contains(needle), "expected {needle:?}, got: {e}\n{src}"),
        Ok(v) => panic!("expected an error containing {needle:?}, got {v:?}\n{src}"),
    }
}

#[test]
fn local_by_name_and_position() {
    assert_eq!(s("local {name, hp} = {name = 'orc', hp = 7} return name .. hp"), "orc7");
    assert_eq!(int("local {floor, max} = math return floor(max(2.5, 1.5))"), 2);
    assert_eq!(s("local [a, b, c] = {10, 20} return tostring(a) .. tostring(b) .. tostring(c)"), "1020nil");
    // renaming mirrors the constructor: `{key = name}`
    assert_eq!(s("local {name, hp = health} = {name = 'orc', hp = 7} return name .. health"), "orc7");
    // a trailing comma, inside a function, from a call
    assert_eq!(int("local {x, y,} = {x = 1, y = 2} return x + y"), 3);
    assert_eq!(int("local function f() local {x, y} = {x = 1, y = 2} return x * 10 + y end return f()"), 12);
    assert_eq!(int("local function f() return {x = 1, y = 2} end local {x, y} = f() return x + y"), 3);
}

#[test]
fn names_come_into_scope_after_the_statement() {
    // like `local x = x.x`
    assert_eq!(int("local x = {x = 9} local {x} = x return x"), 9);
    // the hidden slot doesn't shift later locals
    assert_eq!(int("local p = {x = 1} local {x} = p local q = 5 return x + q"), 6);
    assert_eq!(
        int("local fs = {} for i = 1, 3 do local {v} = {v = i} fs[i] = function() return v end end return fs[1]() + fs[3]()"),
        4
    );
}

#[cfg(feature = "short-declare")]
#[test]
fn short_declare_and_assignment() {
    assert_eq!(int("local function f() {x, y} := {x = 3, y = 4} return x * 10 + y end return f()"), 34);
    assert_eq!(int("local function f() [a, b] := {5, 6} return a * 10 + b end return f()"), 56);
    // `=` assigns existing variables: locals, globals, upvalues
    assert_eq!(int("local a, b = 0, 0 {a, b} = {a = 7, b = 8} return a * 10 + b"), 78);
    assert_eq!(int("local a, b = 0, 0\n[a, b] = {7, 8} return a * 10 + b"), 78);
    assert_eq!(int("g1 = 1 g2 = 2 {g1, g2} = {g1 = 30, g2 = 40} return g1 + g2"), 70);
    assert_eq!(int("local up = 0 local function f() {up} = {up = 4} end f() return up"), 4);
}

#[test]
fn a_bracket_after_an_expression_still_indexes() {
    // `[` opens a pattern only on a new line, starting with a name, with `=` or
    // `:=` after it
    assert_eq!(int("local t = {}\nt\n[1] = 5 return t[1]"), 5);
    assert_eq!(int("local t = {} local i = 2\nt\n[i + 0] = 5 return t[2]"), 5);
    assert_eq!(int("local t = {5}\nlocal x = t\n[1] return x"), 5);
    // and a `{` statement that isn't followed by `=` is still a constructor
    assert_eq!(int("local function f() {1, 2} end return 1"), 1);
}

#[test]
fn for_loop_variables() {
    assert_eq!(
        int("local pts = {{x = 1, y = 2}, {x = 3, y = 4}} local s = 0 for _, {x, y} in ipairs(pts) do s = s + x * y end return s"),
        14
    );
    assert_eq!(
        int("local pts = {{1, 2}, {3, 4}} local s = 0 for i, [a, b] in ipairs(pts) do s = s + i * (a + b) end return s"),
        17
    );
    assert_eq!(
        int("local t = {a = {n = 1}, b = {n = 2}} local s = 0 for k, {n = count} in pairs(t) do s = s + count end return s"),
        3
    );
    // each pass gets its own names
    assert_eq!(
        int("local fs = {} for i, {v} in ipairs({{v = 10}, {v = 20}}) do fs[i] = function() return v + i end end return fs[1]() + fs[2]()"),
        33
    );
}

#[test]
fn parameters() {
    assert_eq!(int("local function len({x, y}) return x * x + y * y end return len({x = 3, y = 4})"), 25);
    assert_eq!(s("local function f(a, [b, c], d) return a .. b .. c .. d end return f('a', {'b', 'c'}, 'd')"), "abcd");
    assert_eq!(int("local function f({x}, ...) return x + select('#', ...) end return f({x = 1}, 2, 3)"), 3);
    assert_eq!(int("local o = {k = 5} function o:get({d}) return self.k + d end return o:get({d = 2})"), 7);
    assert_eq!(
        int("local function f({x, y}) local z = x + y return function() return z + x end end return f({x = 1, y = 2})()"),
        4
    );
}

#[cfg(feature = "arrow")]
#[test]
fn arrow_parameters() {
    assert_eq!(int("local f = ({x, y}) -> x + y return f({x = 1, y = 2})"), 3);
    assert_eq!(int("local f = (a, {x}) -> a * x return f(3, {x = 4})"), 12);
    assert_eq!(int("local f = ([a, b], c) -> a + b + c return f({1, 2}, 3)"), 6);
    // a parenthesized table is still a value
    assert_eq!(int("local t = ({1, 2}) return #t"), 2);
    assert_eq!(int("return ({x = 1}).x"), 1);
}

#[test]
fn errors() {
    err("local {x, y} = {x = 1}, 2", "a pattern takes apart one value");
    err("local {x, {y}} = {}", "patterns can't be nested yet");
    err("local {} = {}", "expected a pattern of names");
    err("local {x y} = {}", "Expected token: }");
    err("local [a, b} = {}", "Expected token: ]");
}

#[cfg(feature = "vector")]
#[test]
fn vectors() {
    match run("local {x, y, z} = vec3(1, 2, 3) return x + y + z") {
        Ok(ExVal::Number(n)) => assert_eq!(n, 6.0),
        other => panic!("{other:?}"),
    }
    match run("local s = 0 for _, {x, z} in ipairs({vec3(1, 2, 3), vec3(4, 5, 6)}) do s = s + x + z end return s") {
        Ok(ExVal::Number(n)) => assert_eq!(n, 14.0),
        other => panic!("{other:?}"),
    }
    assert!(run("local {w} = vec3(1, 2, 3)").is_err());
}

#[cfg(feature = "typing")]
mod typing {
    use super::*;

    fn type_error(src: &str, needle: &str) {
        match run(src) {
            Err(e) => assert!(e.contains("TypeError") && e.contains(needle), "{needle:?} in: {e}\n{src}"),
            Ok(v) => panic!("expected a type error, ran: {v:?}\n{src}"),
        }
    }

    const P: &str = "local p: {x: number, y: string} = {x = 1, y = 'a'} ";

    #[test]
    fn annotations_on_names() {
        type_error(&format!("{P} local {{y: number}} = p"), "Type 'string' could not be converted into 'number'");
        type_error("local p: {number} = {1, 2} local [a: string] = p", "Type 'number?' could not be converted into 'string'");
        type_error(
            "local function f(): {x: number} return {x = 1} end local {x: string} = f()",
            "Type 'number' could not be converted into 'string'",
        );
        type_error("local {x: number} = {x = 1} local s: string = x", "Type 'number' could not be converted into 'string'");
        err("local a = 0 {a: number} = {a = 1}", "types go on declarations");
    }

    #[test]
    fn strict_infers_from_the_fields() {
        type_error(
            &format!("--!strict\n{P} local {{x, y}} = p local n: number = y"),
            "Type 'string' could not be converted into 'number'",
        );
        type_error(
            &format!("--!strict\n{P} local {{y = name}} = p local n: number = name"),
            "Type 'string' could not be converted into 'number'",
        );
    }

    #[test]
    fn pattern_parameters_count_in_the_signature() {
        type_error(
            "local function f({x}: {x: number}, b: string) return x end f({x = 1}, 5)",
            "(argument 2)",
        );
        type_error(
            "local function f({x}: {x: number}, b: string) return x end f(5, 'a')",
            "Type 'number' could not be converted into '{x: number}' (argument 1)",
        );
    }
}
