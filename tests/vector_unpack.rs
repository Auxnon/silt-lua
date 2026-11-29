//! `v:unpack()` / `vec.unpack(v)` (feature `vector`): a vector's components as
//! separate values.
#![cfg(feature = "vector")]

use silt_lua::{Compiler, ExVal, Lua};

fn s(src: &str) -> String {
    match Lua::new_with_standard().run(None, src, &mut Compiler::new()).map_err(|e| e.to_string()) {
        Ok(ExVal::String(s)) => s,
        other => panic!("{src}: {other:?}"),
    }
}

#[test]
fn each_dimension() {
    assert_eq!(s("local x, y, z = vec3(1, 2, 3):unpack() return x .. ',' .. y .. ',' .. z"), "1.0,2.0,3.0");
    assert_eq!(s("return table.concat({vec.unpack(vec2(5, 6))}, ',')"), "5.0,6.0");
    assert_eq!(s("return tostring(select('#', vec4(1, 2, 3, 4):unpack()))"), "4");
}

#[test]
fn follows_lua_value_rules() {
    // cut to one, padded with nil, spread into calls and constructors
    assert_eq!(s("local a = vec3(7, 8, 9):unpack() return tostring(a)"), "7.0");
    assert_eq!(s("local a, b, c, d = vec3(7, 8, 9):unpack() return tostring(d)"), "nil");
    assert_eq!(s("return string.format('%g/%g/%g', vec3(1, 2, 3):unpack())"), "1/2/3");
    assert_eq!(s("return tostring(#{0, vec3(1, 2, 3):unpack()})"), "4");
    assert_eq!(s("local function f(v) return v:unpack() end return tostring(select('#', f(vec2(1, 2))))"), "2");
    // in a loop, many times
    assert_eq!(
        s("local t = 0 for i = 1, 1000 do local x, y, z = vec3(i, 1, 2):unpack() t = t + x + y + z end return tostring(t)"),
        "503500.0"
    );
}

#[test]
fn not_a_vector() {
    let e = Lua::new_with_standard()
        .run(None, "return vec.unpack(5)", &mut Compiler::new())
        .unwrap_err()
        .to_string();
    assert!(e.contains("bad argument #1 to 'unpack' (vector expected)"), "{e}");
}
