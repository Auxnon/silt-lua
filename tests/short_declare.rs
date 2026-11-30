//! `a, b := …` (feature `short-declare`, on by default) declares new locals, as
//! `local a, b = …` would. It used to fail on every use.
#![cfg(feature = "short-declare")]

use silt_lua::{Compiler, ExVal, Lua};

fn run_with(src: &str, implicit: bool) -> Result<ExVal, String> {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new_with_flags(implicit, true, true))
        .map_err(|e| e.to_string())
}
fn run(src: &str) -> Result<ExVal, String> {
    run_with(src, false)
}

#[test]
fn declares_at_any_depth() {
    assert_eq!(run("x := 5 return x"), Ok(ExVal::Integer(5)));
    assert_eq!(run("local function f() x := 5 return x end return f()"), Ok(ExVal::Integer(5)));
    assert_eq!(run("do x := 5 return x end"), Ok(ExVal::Integer(5)));
    assert_eq!(run("if true then y := 2 return y end"), Ok(ExVal::Integer(2)));
    // a local, not a global
    assert_eq!(run("local function f() g := 1 end f() return type(g)"), Ok(ExVal::String("nil".into())));
}

#[test]
fn several_names_and_values() {
    assert_eq!(run("local function f() a, b := 1, 2 return a + b end return f()"), Ok(ExVal::Integer(3)));
    assert_eq!(
        run("local function f() a, b, c := 1 return tostring(b) .. tostring(c) end return f()"),
        Ok(ExVal::String("nilnil".into()))
    );
    assert_eq!(
        run("local function f() a, b := (function() return 3, 4 end)() return a * b end return f()"),
        Ok(ExVal::Integer(12))
    );
    assert_eq!(run("x := 1 y := 2 z := x + y return z"), Ok(ExVal::Integer(3)));
}

#[test]
fn shadows_like_local() {
    assert_eq!(run("x := 1 do x := 2 end return x"), Ok(ExVal::Integer(1)));
    // the right side sees the old x
    assert_eq!(run("x := 1 x := x + 10 return x"), Ok(ExVal::Integer(11)));
    // each loop pass gets its own
    assert_eq!(
        run("local fs = {} for i = 1, 3 do v := i * 10 fs[i] = function() return v end end return fs[1]() + fs[3]()"),
        Ok(ExVal::Integer(40))
    );
}

#[test]
fn only_starts_a_statement() {
    for src in ["local function f(...) end f(x := 1)", "return (x := 1)", "local a = 1 + (x := 2)"] {
        let e = run(src).unwrap_err();
        assert!(e.contains("':=' declares locals, so it can only start a statement"), "{src}: {e}");
    }
    assert!(run("local t = {} t.a := 1").is_err());
}

#[test]
fn implicit_returns_skip_assignments_and_declarations() {
    // these used to return the function itself, the table, or the new value
    for src in [
        "local function f() x := 5 end return f()",
        "local function f() x = 5 end return f()",
        "local function f() local t = {} t.a = 5 end return f()",
        "local function f() local n = 1 n += 5 end return f()",
        "local function f() local t = {a = {}} t.a.b = 5 end return f()",
    ] {
        assert_eq!(run_with(src, true), Ok(ExVal::Nil), "{src}");
    }
    // expressions still return
    assert_eq!(run_with("local function f() local a = 2 a * 3 end return f()", true), Ok(ExVal::Integer(6)));
}

#[cfg(feature = "typing")]
#[test]
fn typed_values_flow_through() {
    let e = run("--!strict\nlocal function f() n := 'x' local m: number = n end").unwrap_err();
    assert!(e.contains("Type 'string' could not be converted into 'number'"), "{e}");
}
