//! A call that ends a list keeps all its results, as in Lua, including at the end
//! of a longer `return` list and of a table constructor. Expected values are
//! from Lua 5.4.

use silt_lua::{Compiler, ExVal, Lua};

fn run(src: &str) -> Result<ExVal, String> {
    Lua::new_with_standard()
        .run(None, src, &mut Compiler::new())
        .map_err(|e| e.to_string())
}

fn s(src: &str) -> String {
    match run(src) {
        Ok(ExVal::String(s)) => s,
        other => panic!("{src}: {other:?}"),
    }
}

const F: &str = "local function f() return 1, 2 end ";

#[test]
fn return_list_ending_in_a_call() {
    assert_eq!(
        s(&format!("{F} local function g() return 0, f() end
             return select('#', g()) .. ':' .. table.concat({{g()}}, ',')")),
        "3:0,1,2"
    );
    // through another level, a method, and recursion
    assert_eq!(s(&format!("{F} local function g() return 0, f() end
             local function w() return 'w', g() end return table.concat({{w()}}, ',')")), "w,0,1,2");
    assert_eq!(s("local o = {v = 7} function o:m() return self.v, self.v * 2 end
             local function g() return 'm', o:m() end return table.concat({g()}, ',')"), "m,7,14");
    assert_eq!(s("local function r(n) if n == 0 then return 'end' end return n, r(n - 1) end
             return table.concat({r(4)}, ',')"), "4,3,2,1,end");
}

#[test]
fn natives_and_varargs_spread_too() {
    assert_eq!(s("local function u() return 'x', table.unpack({1, 2, 3}) end
             return select('#', u()) .. ':' .. table.concat({u()}, ',')"), "4:x,1,2,3");
    assert_eq!(s("local function g() return 'y', string.find('hello', 'l') end
             return table.concat({g()}, ',')"), "y,3,3");
}

#[test]
fn return_varargs() {
    assert_eq!(s("local function v(...) return 'v', ... end return table.concat({v(1, 2, 3)}, ',')"), "v,1,2,3");
    // `return ...` used to return the function itself
    assert_eq!(s("local function a(...) return ... end return table.concat({a(1, 2, 3)}, ',')"), "1,2,3");
    assert_eq!(s("local function c(p, ...) return p, ... end return table.concat({c(1, 2, 3)}, ',')"), "1,2,3");
    assert_eq!(s("local function a(...) return ... end return select('#', a()) .. ''"), "0");
    // not last: one value
    assert_eq!(s("local function d(...) return ..., 'z' end return table.concat({d(1, 2, 3)}, ',')"), "1,z");
    // forwarded through a call's arguments
    assert_eq!(s("local function a(...) return ... end return select('#', a(a(1, nil, 3))) .. ''"), "3");
}

#[test]
fn a_call_before_the_end_still_gives_one() {
    assert_eq!(s(&format!("{F} local a, b, c, d = (function() return 0, f() end)()
             return tostring(d)")), "nil");
    assert_eq!(s(&format!("{F} local function g() local x, y = 0, f() return x, y end
             return select('#', g()) .. ':' .. table.concat({{g()}}, ',')")), "2:0,1");
    assert_eq!(s(&format!("{F} local function g() return f(), 9 end return table.concat({{g()}}, ',')")), "1,9");
}

#[test]
fn constructors_ending_in_a_call() {
    assert_eq!(s(&format!("{F} return #{{f()}} .. #{{0, f()}} .. #{{f(), 9}}")), "232");
    // a trailing separator still ends the list there
    assert_eq!(s(&format!("{F} return #{{f(),}} .. ''")), "2");
    // a keyed field after the call cuts it to one
    assert_eq!(s(&format!("{F} local t = {{f(), x = 1}} return #t .. t.x")), "11");
    assert_eq!(s(&format!("{F} local t = {{{{f()}}, f()}} return #t .. #t[1]")), "32");
}

#[test]
fn constructor_spread_after_a_flush() {
    // 120 values: two batches of 50 are moved in before the call's results
    let body = (1..=120).map(|i| i.to_string()).collect::<Vec<_>>().join(", ");
    let src = format!("{F} local t = {{{body}, f()}} return #t .. ',' .. t[120] .. t[121] .. t[122]");
    assert_eq!(s(&src), "122,12012");
}

#[test]
fn long_spreads() {
    let src = "local big = {} for i = 1, 300 do big[i] = i end
               local function many() return 0, table.unpack(big) end
               local t = {many()}
               return #t .. ',' .. #{0, table.unpack(big)} .. ',' .. t[301]";
    assert_eq!(s(src), "301,301,300");
}

#[test]
fn too_many_arguments_is_a_clear_error() {
    // a call's argument count is still limited to 255
    let e = run("local big = {} for i = 1, 300 do big[i] = i end return select('#', table.unpack(big))")
        .unwrap_err();
    assert!(e.contains("too many arguments to a call (301; at most 255)"), "{e}");
}

#[test]
fn parentheses_cut_to_one_value() {
    // in returns (and `return (f())` is not a tail call), constructors, locals, arguments
    assert_eq!(s(&format!("{F} local function g() return (f()) end return select('#', g()) .. ''")), "1");
    assert_eq!(s(&format!("{F} local function g() return 0, (f()) end return select('#', g()) .. ''")), "2");
    assert_eq!(s(&format!("{F} return #{{(f())}} .. #{{0, (f())}}")), "12");
    assert_eq!(s(&format!("{F} local a, b = (f()) return tostring(b)")), "nil");
    assert_eq!(s(&format!("{F} return select('#', (f())) .. ''")), "1");
    assert_eq!(s("local function v(...) return (...) end return select('#', v(1, 2, 3)) .. ''"), "1");
    assert_eq!(s("local function w(...) return 0, (...) end return select('#', w(1, 2, 3)) .. ''"), "2");
    // still an ordinary value
    assert_eq!(s(&format!("{F} return (f()) + 10 .. ''")), "11");
}

#[test]
fn a_call_on_a_call_takes_one_value() {
    // `f()()`: the inner call is the callee, not a trailing argument
    assert_eq!(
        s("local function f() return function(...) return select('#', ...) end, 5 end
           return f()() .. ''"),
        "0"
    );
}

#[test]
fn a_vararg_before_the_end_gives_one_value() {
    // `g(..., x)` used to be a compile error
    const G: &str = "local function g(...) return select('#', ...) .. ':' .. tostring((...)) .. ',' .. tostring(select(2, ...)) end ";
    assert_eq!(s(&format!("{G} local function h(...) return g(..., 'x') end return h(1, 2, 3)")), "2:1,x");
    assert_eq!(s(&format!("{G} local function h(...) return g(..., 'x') end return h()")), "2:nil,x");
    // twice, and with the last one still spreading
    assert_eq!(
        s("local function h(...) return select('#', ..., ..., ...) end return tostring(h(4, 5))"),
        "4"
    );
    // native callee, and inside an expression list
    assert_eq!(s("local function h(...) return string.format('%s-%s', ..., 'z') end return h('a', 'b')"), "a-z");
    assert_eq!(s("local function h(...) local a, b = ..., 9 return a .. b end return h(3, 4)"), "39");
    // at the top level of a script
    assert_eq!(
        Lua::new_with_standard().run(None, "return select('#', ..., 1)", &mut Compiler::new()).map_err(|e| e.to_string()),
        Ok(ExVal::Integer(2))
    );
}

#[test]
fn returning_a_natives_results() {
    // `return native()` used to keep one value
    assert_eq!(s("local function c() return table.unpack({1, 2, 3}) end return tostring(select('#', c()))"), "3");
    assert_eq!(
        s("local function c(t) return table.unpack(t) end return table.concat({c({4, 5})}, ',')"),
        "4,5"
    );
    // still one when cut, and a Lua callee is unchanged
    assert_eq!(s("local function c() return (table.unpack({1, 2})) end return tostring(select('#', c()))"), "1");
    assert_eq!(s(&format!("{F} local function c() return f() end return tostring(select('#', c()))")), "2");
}
