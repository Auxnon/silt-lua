//! `recv.name` compiles to one TABLE_GET_BY_CONSTANT: tables (with `__index`),
//! vectors, userdata and the errors must read exactly as CONSTANT + TABLE_GET did.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
}

#[test]
fn tables_and_chains() {
    assert_eq!(run("local t = {x = 1} return t.x"), Ok(ExVal::Integer(1)));
    assert_eq!(run("local t = {n = {m = 2}} return t.n.m"), Ok(ExVal::Integer(2)));
    assert_eq!(run("local t = {} return t.missing"), Ok(ExVal::Nil));
    // on any expression, and mixed with computed keys
    assert_eq!(run("local function f() return {x = 3} end return f().x"), Ok(ExVal::Integer(3)));
    assert_eq!(run("local t = {x = 4} return (t).x"), Ok(ExVal::Integer(4)));
    assert_eq!(run("local t = {n = {m = 5}} return t.n['m'] + t['n'].m"), Ok(ExVal::Integer(10)));
    // in a condition with jumps around it
    assert_eq!(run("local t = {x = 6} local c = true return c and t.x or 0"), Ok(ExVal::Integer(6)));
    // writes are unchanged
    assert_eq!(run("local t = {x = 1, n = {}} t.x = 7 t.n.m = 8 return t.x + t.n.m"), Ok(ExVal::Integer(15)));
}

#[test]
fn index_metatables() {
    assert_eq!(
        run("local base = {k = 9} local t = setmetatable({}, {__index = base}) return t.k"),
        Ok(ExVal::Integer(9))
    );
}

#[test]
fn errors_read_as_before() {
    let e = run("local u = nil return u.x").unwrap_err();
    assert!(e.contains("Cannot perform table operations on a non-table value (nil)"), "{e}");
    let e = run("return (5).x").unwrap_err();
    assert!(e.contains("non-table value (integer)"), "{e}");
}

#[cfg(feature = "vector")]
#[test]
fn vectors() {
    assert_eq!(run("local v = vec3(1, 2, 3) return v.x + v.y + v.z"), Ok(ExVal::Number(6.0)));
    assert_eq!(run("return vec4(1, 2, 3, 4).w"), Ok(ExVal::Number(4.0)));
    assert_eq!(run("local t = {v = vec2(5, 6)} return t.v.y"), Ok(ExVal::Number(6.0)));
    let e = run("return vec3(1, 2, 3).w").unwrap_err();
    assert!(e.contains("'w' is not a field of vec3"), "{e}");
    let e = run("return vec2(1, 2).xy").unwrap_err();
    assert!(e.contains("'xy' is not a field of vec2"), "{e}");
}

#[cfg(feature = "typing")]
#[test]
fn types_follow_the_field() {
    let e = run("local p: {x: number} = {x = 1} local s: string = p.x").unwrap_err();
    assert!(e.contains("Type 'number' could not be converted into 'string'"), "{e}");
    let e = run("local function f(): {x: number} return {x = 1} end local s: string = f().x").unwrap_err();
    assert!(e.contains("Type 'number' could not be converted into 'string'"), "{e}");
}
